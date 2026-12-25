//! Programs that begin in the simulator, go on in the RTL core, and go back and forth.

#[path = "support/random_program.rs"]
#[allow(dead_code)]
mod random_program;

use std::sync::atomic::{AtomicU64, Ordering};

use random_program::{
    CLINT_BASE, CODE, HANDLER, PLIC_BASE, Rng, UART_BASE, UART_IRQ, random_program,
};
use riscvalhalla::commit::Commit;
use riscvalhalla::csr::*;
use riscvalhalla::harts::Harts;
use riscvalhalla::isa::IsaSubset;
use riscvalhalla::lockstep::ArchState;
use riscvalhalla::platform::{
    CLINT_SIZE, DRAM_BASE, DRAM_SIZE, PLIC_SIZE, UART_SIZE, setup_linux_platform,
};
use riscvalhalla::rtl::handover::{ROM, can_hand_back, ends_with_mret, hand_back, hand_over};
use riscvalhalla::rtl::{RtlCore, RtlOptions};
use riscvalhalla::{Access, Bus, Clint, Hart, Plic, Uart16550};

/// Devices are where the random programs look for them.
fn load_random(rng: &mut Rng, count: usize) -> Harts {
    let mut first = Hart::new();
    let bus = &mut first.bus;
    bus.attach(CLINT_BASE, CLINT_SIZE, Box::new(Clint::with_harts(count)));
    bus.attach(PLIC_BASE, PLIC_SIZE, Box::new(Plic::with_harts(count)));
    bus.attach_with_irq(UART_BASE, UART_SIZE, UART_IRQ, Box::new(Uart16550::new()));
    load(first, &random_program(rng, true, count as u64), count)
}

fn load(mut first: Hart, pieces: &[(u64, Vec<u8>)], count: usize) -> Harts {
    first.bus.init_dram(DRAM_BASE, DRAM_SIZE);
    for (addr, bytes) in pieces {
        first.bus.load_bytes_into_dram(*addr, bytes).unwrap();
    }
    first.csrs.narrow(IsaSubset::RTL);
    first.pc = DRAM_BASE;
    Harts::new(first, count)
}

fn go_on(harts: &mut Harts) -> Result<RtlCore, String> {
    let options = RtlOptions {
        harts: harts.count(),
        ..RtlOptions::default()
    };
    RtlCore::new(hand_over(harts)?, &options)
}

/// What the instructions that have retired say is in the registers.
fn follow(state: &mut ArchState, commit: &Commit) {
    state.pc = commit.next_pc;
    state.privilege = commit.next_privilege;
    for &(reg, value) in &commit.x_writes {
        state.x[reg as usize] = value;
    }
    for &(reg, value) in &commit.f_writes {
        state.f[reg as usize] = value;
    }
}

/// What each core has when it leaves the ROM must be what the hart had. Returns what they have
/// when the last one has.
fn compare(core: &mut RtlCore, harts: &Harts) -> Vec<ArchState> {
    let count = harts.count();
    let mut states = vec![ArchState::default(); count];
    let mut left = 0;
    while left < count {
        let commit = core.step().unwrap().expect("asleep in the ROM");
        let (id, state) = (commit.hart, &mut states[commit.hart]);
        follow(state, &commit);
        if !ROM.contains(&commit.pc) {
            assert!(!ROM.contains(&commit.next_pc), "back in the ROM");
            continue;
        }
        assert_eq!(commit.trap, None, "in the ROM");
        if ROM.contains(&commit.next_pc) {
            continue;
        }
        left += 1;
        let hart = harts.hart(id);
        let want = ArchState::of(hart);
        assert_eq!(commit.next_pc, want.pc);
        assert!(
            commit.time >= hart.csrs.regs[TIME as usize],
            "time goes back"
        );
        assert_eq!(commit.next_privilege, want.privilege);
        assert_eq!((state.x, state.f), (want.x, want.f), "registers");
        // The last few instructions of the ROM can make one overflow.
        let counters = [MHPMCOUNTER3, MHPMCOUNTER4].map(|addr| hart.csrs.regs[addr as usize]);
        let overflows = counters.iter().any(|&count| count > u64::MAX - 1000);
        let overflow = |mip: u64| mip & MIP_LCOFIP != 0;
        if !overflows {
            assert_eq!(overflow(commit.irq), overflow(hart.csrs.regs[MIP as usize]));
        }
        for (&addr, &got) in core.csrs(id) {
            let by_mret = ends_with_mret(hart);
            let differs = match addr {
                // The core reports what software writes, and the last bit with the lines.
                MIP => !(MIP_SSIP | MIP_SEIP | MIP_STIP),
                MEPC if by_mret => u64::MAX,
                MSTATUS if by_mret => MSTATUS_MPP_MASK | MSTATUS_MPIE,
                MHPMEVENT3 | MHPMEVENT4 if overflows => MHPMEVENT_OF,
                MCYCLE | MHPMCOUNTER3 | MHPMCOUNTER4 => u64::MAX,
                _ => 0,
            };
            let want = match addr {
                MIP => hart.csrs.regs[MIP as usize],
                _ => hart.csrs.peek(addr).unwrap(),
            };
            assert_eq!(got & !differs, want & !differs, "CSR {addr:#x}");
        }
    }
    states
}

/// Runs the core for some instructions, and then has harts of the simulator go on. They must
/// be where the core is. None if the core has come to rest before.
fn go_back(core: &mut RtlCore, mut states: Vec<ArchState>, count: u64) -> Option<Harts> {
    let (end, start) = (core.retired + count, core.cycles());
    while core.retired < end || !can_hand_back(core) {
        core.cycle().unwrap();
        while let Some(commit) = core.take_retired() {
            follow(&mut states[commit.hart], &commit);
        }
        if core.cycles() - start > 100_000 {
            return None;
        }
    }
    let harts = hand_back(core).unwrap();
    for (id, state) in states.iter().enumerate() {
        let hart = harts.hart(id);
        assert_eq!(ArchState::of(hart), *state, "hart {id}");
        for (&addr, &value) in core.csrs(id) {
            let counted = matches!(addr, MHPMEVENT3 | MHPMEVENT4);
            // It is in no instruction's report when a counter has overflowed.
            let unseen = if counted { MHPMEVENT_OF } else { 0 };
            let got = match addr {
                MIP => hart.csrs.regs[MIP as usize] & !MIP_LCOFIP,
                _ => hart.csrs.peek(addr).unwrap(),
            };
            assert_eq!(got & !unseen, value & !unseen, "hart {id}, CSR {addr:#x}");
        }
        for (addr, value) in core.machine.model.counters(id) {
            let got = match addr {
                MIP => hart.csrs.regs[MIP as usize],
                _ => hart.csrs.peek(addr).unwrap(),
            };
            assert_eq!(got, value, "hart {id}, CSR {addr:#x}");
        }
    }
    let time = |bus: &Bus| bus.clint().unwrap().mtime();
    assert_eq!(time(&core.machine.system.bus), time(&harts.hart(0).bus));
    let mut now = [0; 4096];
    let mut then = [0; 4096];
    for page in (DRAM_BASE..DRAM_BASE + (4 << 20)).step_by(4096) {
        let ours = &core.machine.system.bus;
        ours.dma_read_bytes(page, &mut now).unwrap();
        harts.hart(0).bus.dma_read_bytes(page, &mut then).unwrap();
        assert!(now == then, "memory at {page:x}");
    }
    Some(harts)
}

/// Steps until a program breaks its own trap handler, after which it only traps.
fn life(harts: &mut Harts) -> u64 {
    for steps in 0..50_000 {
        let (id, pc) = (harts.current().id, harts.current().pc);
        harts.step();
        if harts.hart(id).trapped && (HANDLER..CODE).contains(&pc) {
            return steps;
        }
    }
    50_000
}

#[test]
fn random_programs_go_on() {
    const PROGRAMS: u64 = 400;
    let next = AtomicU64::new(0);
    let refused = AtomicU64::new(0);
    let turns = AtomicU64::new(0);
    let run_some = || {
        loop {
            let seed = next.fetch_add(1, Ordering::Relaxed);
            if seed >= PROGRAMS {
                return;
            }
            let count = 1 + seed as usize % 2;
            let mut rng = Rng::new(seed);
            let life = life(&mut load_random(&mut Rng::new(seed), count));
            let mut harts = load_random(&mut rng, count);
            for _ in 0..rng.next() % life.max(1) {
                harts.step();
            }
            println!("program {seed}");
            let mut core = match go_on(&mut harts) {
                Ok(core) => core,
                // Some leave MPRV set for good.
                Err(_) if refused.fetch_add(1, Ordering::Relaxed) < PROGRAMS / 50 => continue,
                Err(message) => panic!("program {seed}: {message}"),
            };
            let mut states = compare(&mut core, &harts);
            for _ in 0..4 {
                let retired = rng.next() % 400;
                let Some(mut harts) = go_back(&mut core, states, retired) else {
                    break;
                };
                for _ in 0..rng.next() % 1000 {
                    harts.step();
                }
                core = match go_on(&mut harts) {
                    Ok(core) => core,
                    Err(_) => break,
                };
                turns.fetch_add(1, Ordering::Relaxed);
                states = compare(&mut core, &harts);
            }
            for _ in 0..5000 {
                match core.step() {
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(message) => panic!("program {seed}: {message}"),
                }
            }
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(run_some);
        }
    });
    let (turns, refused) = (turns.into_inner(), refused.into_inner());
    println!("{turns} turns, {refused} programs refused");
    assert!(turns > 2 * PROGRAMS);
}

/// Whether a check of `tests/soc/smp.c` fails if the program is slow in between. The cores take
/// 500 ticks to load their registers, and time does not stand still.
fn depends_on_speed(line: usize) -> bool {
    let lines: Vec<&str> = include_str!("soc/smp.c").lines().collect();
    let (before, check) = (lines[line - 2], lines[line - 1]);
    check.contains("now - stamp < 1000") || before.contains("= MTIME + 100;")
}

/// `tests/soc/smp.c` finds out itself whether two harts work together, and counts what does
/// not in memory. Here they go back and forth until it has ended.
#[test]
fn two_harts_go_on() {
    const PROGRAM: &[u8] = include_bytes!("support/smp.bin");
    const RESULT: u64 = DRAM_BASE + 8;
    let run = |seed: u64| {
        let mut rng = Rng::new(seed);
        let mut first = Hart::new();
        setup_linux_platform(&mut first, 2, None);
        let mut harts = load(first, &[(DRAM_BASE, PROGRAM.to_vec())], 2);
        let mut turns = 0;
        let mut result;
        loop {
            for _ in 0..rng.next() % 20_000 {
                harts.step();
            }
            let bus = &mut harts.current().bus;
            result = bus.read(RESULT, 8, Access::Load).unwrap();
            if result != 0 {
                break;
            }
            let mut core = go_on(&mut harts).unwrap();
            let states = compare(&mut core, &harts);
            harts = go_back(&mut core, states, rng.next() % 3000).unwrap();
            turns += 1;
            assert!(turns < 1000, "{seed}: this does not end");
        }
        let output = harts.current().bus.uart().unwrap().tx_string();
        println!("{seed}: {turns} turns, {output}");
        assert!(turns > 10);
        let failed = output.lines().filter_map(|l| l.strip_prefix("FAIL line "));
        assert_eq!(result, 1 + failed.clone().count() as u64);
        for line in failed {
            let number = line.split(' ').next().unwrap().parse().unwrap();
            assert!(depends_on_speed(number), "{seed}: {output}");
        }
    };
    std::thread::scope(|scope| {
        for seed in 0..16 {
            scope.spawn(move || run(seed));
        }
    });
}
