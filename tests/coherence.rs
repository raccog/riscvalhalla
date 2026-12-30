//! Three harts' caches at once. `Machine` checks every answer that a cache gives
//! against the last write to that address by any hart, in the cycle it is given,
//! so these tests have only to make the caches busy with each other.

use riscvalhalla::SingleHart;
use riscvalhalla::platform::{DRAM_BASE, DRAM_SIZE};
use riscvalhalla::rtl::{
    DMEM_AMO, DMEM_LR, DMEM_PLAIN, DMEM_SC, Machine, MachineOptions, Mode, is_cacheable,
};

#[allow(dead_code)]
#[path = "support/random_program.rs"]
mod random_program;
use random_program::Rng;

const HARTS: usize = 3;
const LINE: u64 = 64;
const WAY: u64 = 4096;

/// No access waits longer than this for its answer, whatever the others do. Each
/// can be there first once, and memory stalls at random.
const MAX_WAIT: u64 = 1000;

fn machine(system: SingleHart, mode: Mode, stall_seed: Option<u64>, latency: u64) -> Machine {
    let options = MachineOptions {
        harts: HARTS,
        mode,
        stall_seed,
        latency,
        zimt: false,
        check_code: true,
        vcd: None,
    };
    Machine::new(system, &options).unwrap()
}

/// Runs `test` with each of the seeds in `COHERENCE_SEEDS=first..last`, or the
/// default ones, on all processors.
fn for_seeds(default: std::ops::Range<u64>, test: impl Fn(u64) + Sync) {
    let seeds = std::env::var("COHERENCE_SEEDS").map_or(default, |seeds| {
        let (first, last) = seeds.split_once("..").expect("COHERENCE_SEEDS=first..last");
        first.parse().unwrap()..last.parse().unwrap()
    });
    let next = std::sync::atomic::AtomicU64::new(seeds.start);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if seed >= seeds.end {
                        return;
                    }
                    test(seed);
                }
            });
        }
    });
}

// ---------------------------------------------------------------- traffic

/// Uncached RAM, a line for each hart.
const IO_BASE: u64 = 0x1000;

/// More lines than ways in each of these sets, so that they push each other out, and
/// one beyond the end of RAM. In the tiny L2 cache of this machine, which has 16 sets,
/// they are only two sets, so lines leave that all the time. They are next to each
/// other, as the L2 cache reads the line after one that is asked for.
const SETS: [u64; 4] = [3, 4, 19, 20];
const TAGS: u64 = 6;

#[derive(Clone, Copy, Default)]
struct Access {
    write: bool,
    op: u8,
    addr: u64,
    bytes: u8,
    data: u64,
}

/// What drives one hart's buses, by the rules in core.sv.
#[derive(Default)]
struct Driver {
    /// The access that is asked for, or under way if `taken`.
    access: Option<Access>,
    taken: bool,
    since: u64,
    /// The write that must follow an AMO's read, and the number of writes to its line
    /// by others at that time.
    amo: Option<(Access, u64)>,
    /// The doubleword and size of the last LR, and the same number.
    reservation: Option<(u64, u8, u64)>,
    /// The last address in RAM it used, near which it often stays.
    last: u64,
    /// What this hart has last written to its uncached doublewords.
    io: [u64; 8],
}

#[derive(Default)]
struct Counts {
    sc_success: u64,
    sc_lost: u64,
    amos: u64,
    errors: u64,
    io: u64,
    longest_access: u64,
    longest_fetch: u64,
}

fn size_mask(rng: &mut Rng) -> u8 {
    let size = 1 << (rng.next() % 4);
    let offset = rng.next() % 8 / size * size;
    (((1u32 << size) - 1) << offset) as u8
}

fn random_set(rng: &mut Rng, hot: bool) -> u64 {
    SETS[(rng.next() % if hot { 2 } else { 4 }) as usize]
}

fn random_access(rng: &mut Rng, hart: usize, driver: &Driver, hot: bool, slow_sc: bool) -> Access {
    let mut access = Access {
        op: DMEM_PLAIN,
        bytes: size_mask(rng),
        data: rng.next(),
        ..Access::default()
    };
    let tag = if hot {
        rng.next() % 2
    } else {
        rng.next() % TAGS
    };
    let word = rng.next() % if hot { 2 } else { 8 };
    access.addr = DRAM_BASE + tag * WAY + random_set(rng, hot) * LINE + 8 * word;
    if driver.last != 0 && rng.next() % 2 == 0 {
        access.addr = driver.last & !(LINE - 1) | (8 * word);
    }
    match rng.next() % 32 {
        0 => access.addr += DRAM_SIZE,
        1 | 2 => access.addr = IO_BASE + LINE * hart as u64 + 8 * word,
        _ => {}
    }
    match rng.next() % 16 {
        0..5 => {}
        5..9 => access.write = true,
        9 => {
            access.write = true;
            access.bytes = 0;
        }
        10 | 11 => {
            access.op = DMEM_AMO;
            access.bytes = if access.bytes & 1 != 0 { 0xff } else { 0xf0 };
        }
        12 | 13 if driver.reservation.is_none() => {
            access.op = DMEM_LR;
            access.bytes = if access.bytes & 1 != 0 { 0xff } else { 0x0f };
        }
        _ if slow_sc && driver.reservation.is_some() && rng.next() % 8 != 0 => {}
        _ => {
            access.op = DMEM_SC;
            access.write = true;
            // The core knows if the address or size is not that of the LR.
            match driver.reservation {
                Some((addr, bytes, _)) if rng.next() % 8 != 0 => {
                    access.addr = addr;
                    access.bytes = bytes;
                }
                _ => access.bytes = 0,
            }
        }
    }
    access
}

fn traffic(seed: u64, cycles: u64) -> Counts {
    let mut rng = Rng::new(seed);
    let mut system = SingleHart::new();
    system.bus.init_dram(DRAM_BASE, DRAM_SIZE);
    system.bus.insert_ram(IO_BASE, vec![0; 0x1000]);
    for set in SETS {
        for word in 0..TAGS * 8 {
            let addr = DRAM_BASE + word / 8 * WAY + set * LINE + word % 8 * 8;
            let bytes = rng.next().to_le_bytes();
            system.bus.load_bytes_into_dram(addr, &bytes).unwrap();
        }
    }
    let stall_seed = (seed % 3 != 0).then_some(seed);
    let latency = [1, 1, 2, 16][(seed % 4) as usize];
    let mut machine = machine(system, Mode::Driven, stall_seed, latency);
    let mut drivers: [Driver; HARTS] = Default::default();
    // How often each hart has written to each line.
    let mut writes = std::collections::HashMap::<u64, [u64; HARTS]>::new();
    let mut counts = Counts::default();
    // Few addresses at some seeds; long pauses, in which others finish, at others.
    let hot = seed % 2 == 0;
    // Time for a reserved line to be pushed out of the cache before the SC.
    let slow_sc = seed / 2 % 2 == 0;
    let fence_one_in = [64, 12, 64, 4000][(seed / 8 % 4) as usize];
    let mut fetching_since = [0; HARTS];
    let pause = [0, 1, 4, 30][(seed / 4 % 4) as usize];
    let mut io_sent = 0;

    for cycle in 0..cycles {
        for (hart, driver) in drivers.iter_mut().enumerate() {
            if driver.access.is_none() && rng.next() % (pause + 1) == 0 {
                driver.access = Some(match driver.amo {
                    Some((write, _)) => write,
                    None => random_access(&mut rng, hart, driver, hot, slow_sc),
                });
                driver.taken = false;
                driver.since = cycle;
            } else if driver.amo.is_none() && !driver.taken && rng.next() % 8 == 0 {
                // What is not yet taken may go away.
                driver.access = None;
            }
            // An AMO's write does not wait, whatever the pause.
            if driver.access.is_none()
                && let Some((write, _)) = driver.amo
            {
                driver.access = Some(write);
                driver.taken = false;
                driver.since = cycle;
            }
            let access = driver.access.unwrap_or_default();
            if (DRAM_BASE..DRAM_BASE + DRAM_SIZE).contains(&access.addr) {
                driver.last = access.addr;
            }
            // Code is often near data that is being changed, or no FENCE.I would matter.
            let near = driver.last != 0 && rng.next() % 2 == 0;
            let base = if near {
                driver.last & !(LINE - 1)
            } else {
                let tags = if hot { 2 } else { TAGS };
                DRAM_BASE + rng.next() % tags * WAY + random_set(&mut rng, hot) * LINE
            };
            let fetch_addr = base + 8 * (rng.next() % if hot { 2 } else { 8 });
            let fetching = rng.next() % 2 == 0;
            let fence = rng.next() % fence_one_in == 0;
            let bus = machine.harts_in(hart);
            bus.dmem_req_valid = driver.access.is_some() && !driver.taken;
            bus.dmem_req_we = access.write;
            bus.dmem_req_op = access.op;
            bus.dmem_req_addr = access.addr;
            bus.dmem_req_be = access.bytes;
            bus.dmem_req_wdata = access.data;
            bus.imem_req_valid = fetching;
            bus.imem_req_addr = fetch_addr;
            bus.fence_i = fence;
        }

        machine
            .cycle()
            .unwrap_or_else(|e| panic!("FAIL traffic {seed}: {e}"));
        let fail = |hart: usize, what: &str| -> ! {
            panic!(
                "FAIL traffic {seed}: hart {hart}, cycle {}: {what}",
                cycle + 1
            )
        };

        // Reads first: a write in this cycle is after them, or to another line.
        for hart in 0..HARTS {
            let Some((request, response)) = machine.answered(hart) else {
                continue;
            };
            let line = request.addr / LINE;
            let by_others = |writes: &std::collections::HashMap<u64, [u64; HARTS]>| {
                writes
                    .get(&line)
                    .map_or(0, |w| w.iter().sum::<u64>() - w[hart])
            };
            let others = by_others(&writes);
            let driver = &mut drivers[hart];
            driver.access = None;
            driver.taken = false;
            counts.errors += response.error as u64;
            if !is_cacheable(request.addr) {
                counts.io += 1;
                let word = (request.addr % LINE / 8) as usize;
                let mask = (0..8)
                    .filter(|i| request.bytes >> i & 1 != 0)
                    .fold(0, |mask, i| mask | 0xff << (8 * i));
                if request.write {
                    driver.io[word] = driver.io[word] & !mask | request.data & mask;
                } else if (driver.io[word] ^ response.data) & mask != 0 {
                    fail(hart, "wrong data from an uncached address");
                }
            }
            match request.op {
                DMEM_AMO if request.write => {
                    let (_, before) = driver.amo.take().unwrap();
                    if before != others {
                        fail(hart, "a write came between the two halves of an AMO");
                    }
                    counts.amos += 1;
                }
                DMEM_AMO if !response.error => {
                    let write = Access {
                        write: true,
                        op: DMEM_AMO,
                        addr: request.addr,
                        bytes: request.bytes,
                        data: response.data.wrapping_add(0x0000_0001_0000_0001),
                    };
                    driver.amo = Some((write, others));
                }
                DMEM_LR if !response.error => {
                    driver.reservation = Some((request.addr, request.bytes, others));
                }
                DMEM_SC if !response.error => {
                    let reservation = driver.reservation.take();
                    if request.bytes != 0 {
                        let lost = reservation.unwrap().2 != others;
                        if lost != response.sc_fail {
                            fail(hart, "an SC succeeded or failed wrongly");
                        }
                        counts.sc_lost += lost as u64;
                        counts.sc_success += !lost as u64;
                    }
                }
                _ => {}
            }
        }
        for hart in 0..HARTS {
            if let Some((request, response)) = machine.answered(hart)
                && request.write
                && request.bytes != 0
                && !response.error
                && !(request.op == DMEM_SC && response.sc_fail)
            {
                writes.entry(request.addr / LINE).or_default()[hart] += 1;
            }
            let bus = *machine.harts_out(hart);
            if bus.dmem_req_valid && bus.dmem_req_ready {
                drivers[hart].taken = true;
                io_sent += !is_cacheable(bus.dmem_req_addr) as u64;
            }
            if bus.fence_i {
                machine.fence_i(hart);
            }
            if bus.imem_req_ready || bus.fence_i {
                // A FENCE.I during a miss makes the cache start again.
                fetching_since[hart] = cycle;
            }
            if cycle - fetching_since[hart] > MAX_WAIT {
                fail(hart, "a fetch has had no answer");
            }
            counts.longest_fetch = counts.longest_fetch.max(cycle - fetching_since[hart]);
            if drivers[hart].access.is_some() {
                counts.longest_access = counts.longest_access.max(cycle - drivers[hart].since);
            }
            if drivers[hart].access.is_some() && cycle - drivers[hart].since > MAX_WAIT {
                fail(hart, "an access has had no answer");
            }
        }
        if cycle % 4 == 0 {
            for set in SETS {
                if let Err(message) = machine.check_set(set) {
                    panic!("FAIL traffic {seed}: {message}");
                }
            }
        }
    }
    let waiting = |d: &&Driver| d.taken && d.access.is_some_and(|a| !is_cacheable(a.addr));
    let under_way = drivers.iter().filter(waiting).count() as u64;
    // One access to a device for each that a hart makes.
    let made = machine.io_accesses;
    assert!(
        (counts.io..=io_sent).contains(&made) && io_sent - counts.io == under_way,
        "FAIL traffic {seed}: {made} uncached accesses for {io_sent}"
    );
    counts
}

#[test]
fn random_traffic() {
    let total = std::sync::Mutex::new(Counts::default());
    for_seeds(0..400, |seed| {
        let counts = traffic(seed, 20_000);
        let mut total = total.lock().unwrap();
        total.sc_success += counts.sc_success;
        total.sc_lost += counts.sc_lost;
        total.amos += counts.amos;
        total.errors += counts.errors;
        total.io += counts.io;
        total.longest_access = total.longest_access.max(counts.longest_access);
        total.longest_fetch = total.longest_fetch.max(counts.longest_fetch);
    });
    let t = total.into_inner().unwrap();
    println!(
        "{} AMOs, {} SCs succeeded and {} lost their reservation, {} errors, {} uncached",
        t.amos, t.sc_success, t.sc_lost, t.errors, t.io
    );
    println!(
        "longest waits: {} cycles for data, {} for code",
        t.longest_access, t.longest_fetch
    );
    assert!(t.amos > 0 && t.sc_success > 0 && t.sc_lost > 0 && t.errors > 0 && t.io > 0);
}

// ------------------------------------------------------------------ cores

/// `support/contention.S`, assembled.
const CONTENTION: [u32; 68] = [
    0xf140_2473,
    0x8001_04b7,
    0x0204_9493,
    0x0204_d493,
    0x03c0_0913,
    0x0010_0993,
    0x0030_0d93,
    0x0134_b02f,
    0x0084_8293,
    0x1002_a32f,
    0x0013_0313,
    0x1862_a3af,
    0xfe03_9ae3,
    0x0404_8293,
    0x0d32_a32f,
    0xfe03_1ee3,
    0x0082_b303,
    0x4002_b383,
    0x0873_1c63,
    0x0013_0313,
    0x0062_b423,
    0x4062_b023,
    0x0310_000f,
    0x0002_a023,
    0x0804_8293,
    0x0082_82b3,
    0x0002_c303,
    0x0013_0313,
    0x0062_8023,
    0x0c04_8293,
    0x1004_8e13,
    0x0204_1463,
    0x0149_1313,
    0x0000_03b7,
    0x5133_8393,
    0x0073_6333,
    0x0000_0397,
    0x0703_8393,
    0x0063_a023,
    0x0110_000f,
    0x0122_a023,
    0x0002_a303,
    0xff23_1ee3,
    0x0220_000f,
    0x0000_100f,
    0x04c0_00ef,
    0x0325_1463,
    0x013e_202f,
    0x4129_8eb3,
    0x03ce_8e93,
    0x03be_8eb3,
    0x000e_2303,
    0xffd3_1ee3,
    0xfff9_0913,
    0xf409_12e3,
    0x00c0_006f,
    0x1804_8293,
    0x0132_a02f,
    0x1404_8293,
    0x0132_a02f,
    0x0000_006f,
    0x0000_0013,
    0x0000_0013,
    0x0000_0013,
    0x0000_0513,
    0x0000_8067,
    0x0000_0013,
    0x0000_0013,
];
const ROUNDS: u64 = 60;
const SHARED: u64 = DRAM_BASE + 0x1_0000;

/// Loads RAM and runs three cores from its start until each has added 1 to the
/// word at `finished`.
fn run_cores(seed: u64, name: &str, memory: &[(u64, Vec<u8>)], finished: u64) -> Machine {
    let mut system = SingleHart::new();
    system.bus.init_dram(DRAM_BASE, DRAM_SIZE);
    for (addr, bytes) in memory {
        system.bus.load_bytes_into_dram(*addr, bytes).unwrap();
    }
    system.pc = DRAM_BASE;
    let stall_seed = (seed % 3 != 0).then_some(seed);
    let latency = [1, 2, 7, 16][(seed % 4) as usize];
    let mut machine = machine(system, Mode::Cached, stall_seed, latency);
    let mut last_retired = [0; HARTS];
    while read(&mut machine, finished, 4) != HARTS as u64 {
        machine
            .cycle()
            .unwrap_or_else(|e| panic!("FAIL {name} {seed}: {e}"));
        for (hart, last) in last_retired.iter_mut().enumerate() {
            let out = *machine.harts_out(hart);
            if out.retire_valid {
                *last = machine.cycles;
                assert!(
                    !out.retire_trap,
                    "FAIL {name} {seed}: hart {hart} trapped at {:#x}, cause {}",
                    out.retire_pc, out.retire_trap_cause
                );
            }
            assert!(
                machine.cycles - *last < MAX_WAIT,
                "FAIL {name} {seed}: hart {hart} has hung"
            );
            if out.fence_i {
                machine.fence_i(hart);
            }
        }
        assert!(machine.cycles < 3_000_000, "FAIL {name} {seed}: no end");
        if machine.cycles % 64 == 0 {
            for set in [0, 1, 2, 3, 4, 5, 17] {
                if let Err(message) = machine.check_set(set) {
                    panic!("FAIL {name} {seed}: {message}");
                }
            }
        }
    }
    machine
}

fn read(machine: &mut Machine, addr: u64, len: u64) -> u64 {
    let bus = &mut machine.system.bus;
    bus.read(addr, len, riscvalhalla::Access::Load).unwrap()
}

fn image(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// Real cores, which count with AMOs, LR/SC and a lock, write to bytes of the same
/// line, and change code that the others run.
#[test]
fn cores_share_memory() {
    for_seeds(0..48, |seed| {
        let memory = [(DRAM_BASE, image(&CONTENTION))];
        let mut machine = run_cores(seed, "cores", &memory, SHARED + 320);
        let all = ROUNDS * HARTS as u64;
        let expected = [
            (384, 4, 0),
            (0, 8, all),
            (8, 4, all),
            (72, 8, all),
            (64 + 1024, 8, all),
            (128, 4, ROUNDS << 16 | ROUNDS << 8 | ROUNDS),
        ];
        for (offset, len, value) in expected {
            let found = read(&mut machine, SHARED + offset, len);
            assert_eq!(found, value, "FAIL cores {seed}: at offset {offset}");
        }
    });
}

/// `support/walks.S`, assembled: what runs first, and what is on each page.
const WALKS: [u32; 24] = [
    0xf140_2473,
    0x8001_04b7,
    0x0204_9493,
    0x0204_d493,
    0x0010_0993,
    0x1f40_0913,
    0x0000_0a93,
    0x0000_4b37,
    0x009b_0b33,
    0x0064_1a13,
    0x0010_0293,
    0x03f2_9293,
    0x8001_2337,
    0x0203_1313,
    0x02c3_5313,
    0x0062_e2b3,
    0x1802_9073,
    0x1200_0073,
    0x0000_12b7,
    0x8002_8293,
    0x3002_a073,
    0x4000_02b7,
    0x3412_9073,
    0x3020_0073,
];
const WALKS_PAGE: [u32; 17] = [
    0x014b_0333,
    0x0003_3383,
    0x0073_3023,
    0x040a_0a13,
    0x1ffa_7a13,
    0xfff9_0913,
    0x0134_b02f,
    0x0009_0e63,
    0x001a_8a93,
    0x03fa_fa93,
    0x000a_8463,
    0x7d50_006f,
    0x4000_02b7,
    0x0002_8067,
    0x0404_8293,
    0x0132_b02f,
    0x0000_006f,
];

/// A walk for a speculative fetch must not come between the halves of an AMO. It
/// could wait for a transaction of another core, which waits for the AMO's line.
#[test]
fn walks_do_not_deadlock_with_amos() {
    const ROOT: u64 = SHARED + 0x2000;
    const MIDDLE: u64 = SHARED + 0x3000;
    const TABLE: u64 = SHARED + 0x4000;
    const PAGES: u64 = DRAM_BASE + 0x2_0000;
    const POINTER: u64 = 0x1;
    const LEAF: u64 = 0xcf;
    let mut memory = vec![(DRAM_BASE, image(&WALKS))];
    let mut entry = |at: u64, to: u64, bits: u64| {
        memory.push((at, (to >> 2 | bits).to_le_bytes().to_vec()));
    };
    entry(ROOT + 8, MIDDLE, POINTER);
    entry(ROOT + 16, DRAM_BASE, LEAF);
    entry(MIDDLE, TABLE, POINTER);
    for page in 0..64 {
        entry(TABLE + 8 * page, PAGES + 0x1000 * page, LEAF);
    }
    for page in 0..64 {
        memory.push((PAGES + 0x1000 * page, image(&WALKS_PAGE)));
    }
    for_seeds(0..48, |seed| {
        let mut machine = run_cores(seed, "walks", &memory, SHARED + 64);
        let count = read(&mut machine, SHARED, 8);
        assert_eq!(count, 500 * HARTS as u64, "FAIL walks {seed}");
    });
}
