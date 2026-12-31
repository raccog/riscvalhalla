//! ISA tests on the SystemVerilog core, each in lockstep with the simulator.
//! `build.rs` picks the tests that the core's extensions allow.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

#[allow(dead_code)]
#[path = "support/elf_discovery.rs"]
mod elf_discovery;
#[path = "support/random_program.rs"]
mod random_program;

use elf_discovery::{ARCH_RTL_TESTS_DIR, RISCV_TESTS_DIR};
use random_program::{
    CLINT_BASE, CODE, HANDLER, PLIC_BASE, Rng, UART_BASE, UART_IRQ, random_program,
    random_tagging_program, settag_before_page, straddling_load, tag_race,
};
use riscvalhalla::commit::Commit;
use riscvalhalla::platform::{self, CLINT_SIZE, DRAM_BASE, DRAM_SIZE, PLIC_SIZE, UART_SIZE};
use riscvalhalla::rtl::{RtlCore, RtlOptions, add_boot_rom, run_elf};
use riscvalhalla::{Access, Clint, Elf, Plic, SingleHart, Uart16550};

const MAX_STEPS: u64 = 500_000;

/// RTL_REFERENCE=spike checks against Spike instead of the simulator.
fn with_spike() -> bool {
    std::env::var("RTL_REFERENCE").is_ok_and(|name| name == "spike")
}

fn options(no_caches: bool, stall_seed: Option<u64>) -> RtlOptions {
    RtlOptions {
        no_caches,
        stall_seed,
        spike: with_spike(),
        // Arch tests check Zimop's MOP.RR.1 == 0 and Spike lacks Zimt; tagging tests set true.
        zimt: false,
        ..RtlOptions::default()
    }
}

/// Runs a test with caches and without, each with memory that answers at once and
/// with memory that stalls at random.
fn run(tests_dir: &str, name: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(tests_dir)
        .join(name);
    let elf = Elf::load(&path).unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
    for no_caches in [false, true] {
        for stall_seed in [None, Some(1)] {
            let options = options(no_caches, stall_seed);
            if let Err(message) = run_elf(&elf, MAX_STEPS, &options, |_| {}) {
                panic!(
                    "FAIL {name} (no caches: {no_caches}, stall seed {stall_seed:?})\n{message}"
                );
            }
        }
    }
}

#[allow(dead_code)]
mod riscv_tests {
    fn run_riscv_test(name: &str) {
        super::run(super::RISCV_TESTS_DIR, name);
    }

    include!(concat!(env!("OUT_DIR"), "/rtl_riscv_tests_gen.rs"));
}

#[allow(dead_code)]
mod arch_tests {
    fn run_arch_test(rel_path: &str) {
        // Writes the reserved value 2 to mstatus.MPP, which Spike turns into 0.
        // The core keeps the old value.
        if super::with_spike() && rel_path == "priv/Sm/Sm_mcsr_walk-00.elf" {
            return;
        }
        super::run(super::ARCH_RTL_TESTS_DIR, rel_path);
    }

    include!(concat!(env!("OUT_DIR"), "/arch_rtl_tests_gen.rs"));
}

#[test]
fn boot_rom_enters_firmware_with_its_arguments() {
    const FIRMWARE: u64 = DRAM_BASE + 0x100;
    const DEVICE_TREE: u64 = DRAM_BASE + 0x20_0000;
    let mut system = SingleHart::new();
    system.bus.init_dram(DRAM_BASE, DRAM_SIZE);
    system.pc = FIRMWARE;
    system.regs.set(11, DEVICE_TREE);
    add_boot_rom(&mut system);
    let mut core = RtlCore::new(system, &options(false, Some(1))).unwrap();
    let mut x = [None; 32];
    for _ in 0..8 {
        let commit = core.step().unwrap().expect("asleep in the boot ROM");
        assert!(commit.trap.is_none(), "{commit}");
        for (rd, value) in commit.x_writes {
            x[rd as usize] = Some(value);
        }
        if commit.next_pc == FIRMWARE {
            assert_eq!((x[10], x[11]), (Some(0), Some(DEVICE_TREE)));
            return;
        }
    }
    panic!("the boot ROM did not reach the firmware");
}

/// Runs a program from the start of DRAM, in lockstep, with memory that answers
/// at once and that stalls in various ways, with caches and without. `memory` is
/// 64-bit words to load beside it. Returns the last value each register was given.
fn run_program(code: &[u32], memory: &[(u64, u64)], steps: u64) -> [u64; 32] {
    let mut x = [0; 32];
    // Some faults show only when the stalls fall just so.
    for seed in 0..128 {
        let no_caches = seed % 2 == 1;
        let stall_seed = (seed > 1).then_some(seed | 1);
        let mut system = SingleHart::new();
        system.bus.init_dram(DRAM_BASE, DRAM_SIZE);
        let code: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
        system.bus.load_bytes_into_dram(DRAM_BASE, &code).unwrap();
        for (addr, word) in memory {
            let bytes = word.to_le_bytes();
            system.bus.load_bytes_into_dram(*addr, &bytes).unwrap();
        }
        system.pc = DRAM_BASE;
        let mut core = RtlCore::new(system, &options(no_caches, stall_seed)).unwrap();
        for _ in 0..steps {
            let commit = core.step().unwrap_or_else(|message| panic!("{message}"));
            for (rd, value) in commit.expect("asleep").x_writes {
                x[rd as usize] = value;
            }
        }
    }
    x
}

/// A walk for a predicted jump reads a pointer to a table, the program changes
/// the pointer and fences, and the walk must not go on with the old one.
#[test]
fn fence_stops_a_speculative_walk() {
    const CODE: [u32; 27] = [
        0x0008_02b7, // lui x5,0x80
        0x0102_829b, // addiw x5,x5,16
        0x0080_0313, // li x6,8
        0x03c3_1313, // slli x6,x6,0x3c
        0x0062_e2b3, // or x5,x5,x6
        0x1802_9073, // csrw satp,x5
        0x0000_12b7, // lui x5,0x1
        0x8002_829b, // addiw x5,x5,-2048
        0x3002_a073, // csrs mstatus,x5
        0x0000_0297, // auipc x5,0x0
        0x0102_8293, // addi x5,x5,16
        0x3412_9073, // csrw mepc,x5
        0x3020_0073, // mret
        0x8001_13b7, // lui x7,0x80011
        0x0203_9393, // slli x7,x7,0x20
        0x0203_d393, // srli x7,x7,0x20
        0x0000_1e37, // lui x28,0x1
        0x12c0_0413, // li x8,300
        0x1200_0073, // sfence.vma
        0x0003_b303, // ld x6,0(x7)
        0x4003_4313, // xori x6,x6,1024
        0x0063_b023, // sd x6,0(x7)
        0x1200_0073, // sfence.vma
        0x000e_00e7, // jalr x28
        0xfff4_0413, // addi x8,x8,-1
        0xfe04_12e3, // bnez x8,48
        0x0000_006f, // j 68
    ];
    // Two tables map the page at 0x1000 to code that returns different values.
    const ROOT: u64 = DRAM_BASE + 0x1_0000;
    const MIDDLE: u64 = DRAM_BASE + 0x1_1000;
    const TABLES: [u64; 2] = [DRAM_BASE + 0x1_2000, DRAM_BASE + 0x1_3000];
    const PAGES: [u64; 2] = [DRAM_BASE + 0x2_0000, DRAM_BASE + 0x2_1000];
    const POINTER: u64 = 0x1;
    const LEAF: u64 = 0xcf;
    let mut memory = vec![
        (ROOT, MIDDLE >> 2 | POINTER),
        (ROOT + 16, DRAM_BASE >> 2 | LEAF),
        (MIDDLE, TABLES[0] >> 2 | POINTER),
    ];
    for i in 0..2 {
        memory.push((TABLES[i] + 8, PAGES[i] >> 2 | LEAF));
        // li a0, 1 or 2; ret
        memory.push((PAGES[i], 0x0000_8067_0010_0513 + ((i as u64) << 20)));
    }
    // Ten instructions a turn. An even number of turns ends on the first page.
    let x = run_program(&CODE, &memory, 17 + 300 * 10);
    assert_eq!((x[8], x[10]), (0, 1));
}

/// Lockstep takes the counters' values from the core, so this is what checks them.
#[test]
fn hpmcounters_count_and_overflow() {
    const CODE: [u32; 73] = [
        0x0010_0293, // addi t0,zero,1
        0x3232_9073, // csrrw zero,mhpmevent3,t0
        0x0020_0293, // addi t0,zero,2
        0x3242_9073, // csrrw zero,mhpmevent4,t0
        0x01d0_0293, // addi t0,zero,29
        0x3202_9073, // csrrw zero,mcountinhibit,t0
        0xb000_1073, // csrrw zero,mcycle,zero
        0xb020_1073, // csrrw zero,minstret,zero
        0xb030_1073, // csrrw zero,mhpmcounter3,zero
        0xb040_1073, // csrrw zero,mhpmcounter4,zero
        0x3200_1073, // csrrw zero,mcountinhibit,zero
        0x0050_0313, // addi t1,zero,5
        0x0000_0a97, // auipc s5,0x0
        0x000a_b383, // ld t2,0(s5)
        0x0263_c3b3, // div t2,t2,t1
        0xfff3_0313, // addi t1,t1,-1
        0xfe03_1ae3, // bne t1,zero,80000034
        0x3202_9073, // csrrw zero,mcountinhibit,t0
        0xb000_2573, // csrrs a0,mcycle,zero
        0xb030_25f3, // csrrs a1,mhpmcounter3,zero
        0xb020_2673, // csrrs a2,minstret,zero
        0xb040_26f3, // csrrs a3,mhpmcounter4,zero
        0x40b5_0533, // sub a0,a0,a1
        0x40d6_0633, // sub a2,a2,a3
        0x0030_0293, // addi t0,zero,3
        0x03d2_9293, // slli t0,t0,0x3d
        0x0022_8293, // addi t0,t0,2
        0x3242_9073, // csrrw zero,mhpmevent4,t0
        0xffd0_0293, // addi t0,zero,-3
        0xb042_9073, // csrrw zero,mhpmcounter4,t0
        0x0000_0317, // auipc t1,0x0
        0x0703_0313, // addi t1,t1,112
        0x3053_1073, // csrrw zero,mtvec,t1
        0x0000_0317, // auipc t1,0x0
        0x0243_0313, // addi t1,t1,36
        0x3413_1073, // csrrw zero,mepc,t1
        0x0000_22b7, // lui t0,0x2
        0x3042_9073, // csrrw zero,mie,t0
        0x0100_0293, // addi t0,zero,16
        0x3062_9073, // csrrw zero,mcounteren,t0
        0x3200_1073, // csrrw zero,mcountinhibit,zero
        0x3020_0073, // mret
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x0000_0013, // addi zero,zero,0
        0x3420_2773, // csrrs a4,mcause,zero
        0x3410_27f3, // csrrs a5,mepc,zero
        0x0000_0317, // auipc t1,0x0
        0xfb83_0313, // addi t1,t1,-72
        0x4067_87b3, // sub a5,a5,t1
        0x0027_d793, // srli a5,a5,0x2
        0xb040_2873, // csrrs a6,mhpmcounter4,zero
        0x4107_87b3, // sub a5,a5,a6
        0xda00_28f3, // csrrs a7,scountovf,zero
        0x3240_2973, // csrrs s2,mhpmevent4,zero
        0x3440_29f3, // csrrs s3,mip,zero
        0x0000_22b7, // lui t0,0x2
        0x3442_b073, // csrrc zero,mip,t0
        0x3440_2a73, // csrrs s4,mip,zero
        0x0000_006f, // jal zero,80000120
    ];
    // More than it takes to get to the loop at the end.
    let x = run_program(&CODE, &[], 200);
    assert_eq!(
        (x[10], x[12]),
        (0, 0),
        "cycle and instret against hpmcounter 3 and 4"
    );
    assert_eq!(x[14], 1 << 63 | 13);
    assert_eq!(x[15], 3, "instructions before the overflow");
    assert_eq!(x[17], 1 << 4);
    assert_eq!(x[18], 0b111 << 61 | 2);
    assert_eq!((x[19], x[20]), (1 << 13, 0));
}

/// The time that `support/zkt.S` takes must not depend on its operands.
#[test]
fn zkt_instructions_take_the_same_time_for_any_operands() {
    let mut system = SingleHart::new();
    system.bus.init_dram(DRAM_BASE, DRAM_SIZE);
    let program = include_bytes!("support/zkt.bin");
    system.bus.load_bytes_into_dram(DRAM_BASE, program).unwrap();
    system.pc = DRAM_BASE;
    let mut core = RtlCore::new(system, &options(false, None)).unwrap();
    let mut x = [0; 32];
    for _ in 0..3000 {
        let commit = core.step().unwrap_or_else(|message| panic!("{message}"));
        for (rd, value) in commit.expect("asleep").x_writes {
            x[rd as usize] = value;
        }
    }
    let [rounds_left, cycles, difference] = [x[19], x[21], x[18]];
    assert_eq!((rounds_left, difference), (0, 0));
    assert!(cycles > 60, "{cycles} cycles");
}

/// `support/tlb.S` changes page tables in every way that the second-level TLB has to hear
/// of.
#[test]
fn fences_reach_the_second_level_tlb() {
    for seed in 0..8 {
        let mut system = SingleHart::new();
        system.bus.init_dram(DRAM_BASE, DRAM_SIZE);
        let program = include_bytes!("support/tlb.bin");
        system.bus.load_bytes_into_dram(DRAM_BASE, program).unwrap();
        system.pc = DRAM_BASE;
        let stall_seed = (seed > 1).then_some(seed | 1);
        let mut core = RtlCore::new(system, &options(seed % 2 == 1, stall_seed)).unwrap();
        let mut done = 0;
        for _ in 0..60_000 {
            let commit = core.step().unwrap_or_else(|message| panic!("{message}"));
            for (rd, value) in commit.expect("asleep").x_writes {
                if rd == 27 {
                    done = value;
                }
            }
            if done != 0 {
                break;
            }
        }
        assert_eq!(done, 1);
    }
}

/// The second page of the store does not exist, so nothing may reach the first.
#[test]
fn store_that_faults_on_its_second_page_writes_nothing() {
    // Spike does write the first page, which the ISA allows.
    if with_spike() {
        return;
    }
    const CODE: [u32; 9] = [
        0x0000_0317, // auipc x6,0x0
        0x0203_0313, // addi x6,x6,32
        0x3053_1073, // csrw mtvec,x6
        0x8040_02b7, // lui x5,0x80400
        0x0202_9293, // slli x5,x5,0x20
        0x0202_d293, // srli x5,x5,0x20
        0xfff0_0393, // li x7,-1
        0xfe72_be23, // sd x7,-4(x5)
        0xff82_b383, // ld x7,-8(x5)
    ];
    let x = run_program(&CODE, &[], CODE.len() as u64);
    assert_eq!(x[7], 0);
}

/// Runs one random program and returns how often it trapped, by cause.
fn run_random(seed: u64, no_caches: bool, harts: usize, steps: u64) -> Traps {
    // A store that faults on its second page has already written the first in
    // Spike, and changes nothing here. The ISA allows either.
    let program = random_program(&mut Rng::new(seed), !with_spike(), harts as u64);
    let mut traps = BTreeMap::new();
    let options = RtlOptions {
        harts,
        ..options(no_caches, (seed % 2 == 1).then_some(seed))
    };
    run_pieces(&program, &options, seed, steps, |_, commit| {
        if let Some(trap) = commit.trap {
            *traps.entry((trap.interrupt, trap.cause)).or_default() += 1;
        }
    });
    traps
}

/// Runs a random program until it has destroyed its handler, or for `steps`.
fn run_pieces(
    program: &[(u64, Vec<u8>)],
    options: &RtlOptions,
    seed: u64,
    steps: u64,
    mut watch: impl FnMut(&RtlCore, &Commit),
) {
    let harts = options.harts;
    let mut system = SingleHart::new();
    system.bus.init_dram(DRAM_BASE, DRAM_SIZE);
    system
        .bus
        .attach(CLINT_BASE, CLINT_SIZE, Box::new(Clint::with_harts(harts)));
    system
        .bus
        .attach(PLIC_BASE, PLIC_SIZE, Box::new(Plic::with_harts(harts)));
    system
        .bus
        .attach_with_irq(UART_BASE, UART_SIZE, UART_IRQ, Box::new(Uart16550::new()));
    for (addr, bytes) in program {
        system.bus.load_bytes_into_dram(*addr, bytes).unwrap();
    }
    system.pc = DRAM_BASE;
    let mut core = RtlCore::new(system, options).unwrap_or_else(|message| panic!("{message}"));
    while core.retired < steps {
        match core.step() {
            // Interrupts may all be disabled; then the program is over.
            Ok(None) => break,
            Ok(Some(commit)) => {
                watch(&core, &commit);
                if commit.trap.is_some() && (HANDLER..CODE).contains(&commit.pc) {
                    break;
                }
            }
            Err(message) => {
                panic!(
                    "FAIL random program {seed} (no caches: {}, zimt: {}, harts: {harts})\n{message}",
                    options.no_caches, options.zimt
                )
            }
        }
    }
}

/// What a program with memory tagging did, by name.
type Events = BTreeMap<&'static str, u64>;

/// The kinds of thing that programs with memory tagging are for. Each has to come up.
fn tagging_events(core: &RtlCore, commit: &Commit) -> Vec<&'static str> {
    const TABLES: std::ops::Range<u64> = 0x10_0000_0000..0x12_0000_0000;
    let made = core.machine.made(commit.hart);
    let tags = made.iter().filter(|m| m.response.tag).count();
    let is_mop = |funct7: u32| commit.insn & 0xff00_707f == funct7 << 25 | 0x4073;
    let (settag, other) = (is_mop(0x41), is_mop(0x43));
    let checktag = other && commit.insn >> 7 & 31 == 0;
    let gentag = other && commit.insn >> 15 & 0x3ff == 0 && commit.insn >> 7 & 31 != 0;
    if let Some(trap) = commit.trap {
        let of_table = TABLES.contains(&trap.tval);
        return match trap.cause {
            _ if trap.interrupt => vec![],
            18 if checktag => vec!["checktag mismatch"],
            18 if tags == 2 => vec!["mismatch in the second doubleword"],
            18 => vec!["mismatch"],
            13 if checktag => vec!["checktag page fault"],
            13 if of_table => vec!["page fault at a tag"],
            5 if of_table => vec!["access fault at a tag"],
            15 if settag && of_table => vec!["settag page fault"],
            7 if settag => vec!["settag access fault"],
            _ => vec![],
        };
    }
    let mut events = Vec::new();
    let mut add = |name, happened| {
        if happened {
            events.push(name);
        }
    };
    let data = made.iter().filter(|m| !m.response.tag);
    let (data, writes) = (data.clone().count(), data.filter(|m| m.is_store()).count());
    add("checked load", tags > 0 && data > 0 && writes == 0);
    add("checked store", tags > 0 && writes > 0);
    add("checked cbo.zero", tags > 0 && writes == 8);
    add("checktag", checktag && tags > 0);
    add("long checktag", checktag && tags == 2);
    add("settag", settag && writes == 1);
    add("long settag", settag && writes == 2);
    add("settag on two pages", settag && data > 2 * writes);
    add("gentag", gentag && commit.x_writes.iter().any(|w| w.1 != 0));
    events
}

/// Programs that use memory tagging, on one core and on two. RTL_SEEDS is as above, and RTL_HARTS=2
/// leaves out the runs on one.
#[test]
fn random_tagging_programs() {
    if with_spike() {
        return;
    }
    let only_harts: Option<usize> = std::env::var("RTL_HARTS")
        .ok()
        .map(|n| n.parse().expect("RTL_HARTS"));
    let events = for_random_programs(|seed, events: &mut Events| {
        for (harts, no_caches) in [(1, false), (1, true), (2, false)] {
            if only_harts.is_some_and(|only| only != harts) {
                continue;
            }
            let program = random_tagging_program(&mut Rng::new(seed), harts as u64);
            let options = RtlOptions {
                harts,
                zimt: true,
                ..options(no_caches, (seed % 2 == 1).then_some(seed))
            };
            run_pieces(&program, &options, seed, 100_000, |core, commit| {
                for event in tagging_events(core, commit) {
                    *events.entry(event).or_default() += 1;
                }
            });
        }
    });
    if std::env::var("RTL_SEEDS").is_err() {
        assert_eq!(events.len(), 17, "some of what should happen did not");
    }
}

/// RTL_SEEDS=first..last runs other programs than the usual ones.
#[test]
fn random_programs() {
    for_random_programs(|seed, traps| {
        for no_caches in [false, true] {
            for (cause, count) in run_random(seed, no_caches, 1, 100_000) {
                *traps.entry(cause).or_insert(0) += count;
            }
        }
    });
}

/// An instruction is exempt only if all of it is from pages with MTAG, and MXR does not help
/// to read tags. Random programs come to this too seldom.
#[test]
fn tagging_and_instructions_on_two_pages() {
    if with_spike() {
        return;
    }
    for (seed, exempt) in [[true, true], [true, false], [false, true], [false, false]]
        .into_iter()
        .cycle()
        .take(16)
        .enumerate()
    {
        let seed = seed as u64 / 4;
        let options = RtlOptions {
            harts: 2,
            zimt: true,
            ..options(false, (seed != 0).then_some(seed))
        };
        let mut causes = [Vec::new(), Vec::new()];
        run_pieces(
            &straddling_load(exempt),
            &options,
            seed,
            400,
            |_, commit| {
                causes[commit.hart].extend(commit.trap.map(|trap| trap.cause));
            },
        );
        let expected = if exempt == [true, true] { 8 } else { 18 };
        // The harts change one PTE, so the second may find the tag there at once.
        for causes in causes {
            assert_eq!(causes.last(), Some(&expected), "{exempt:?}: {causes:?}");
        }
    }
}

/// The cache keeps the line that SETTAG reads until it writes there, so no walk may come
/// between, which `Machine` checks.
#[test]
fn walks_wait_for_settag() {
    if with_spike() {
        return;
    }
    for after in 0..32 {
        let options = RtlOptions {
            harts: 2,
            zimt: true,
            latency: after % 3 * 8,
            ..options(false, None)
        };
        run_pieces(
            &settag_before_page(after),
            &options,
            after,
            1_500,
            |_, commit| {
                // Only the ECALL.
                assert!(
                    commit.trap.is_none_or(|trap| trap.cause == 8),
                    "{after}: {commit}"
                );
            },
        );
    }
}

/// Half a byte is written by reading the other half, which must not lose what another hart
/// writes there.
#[test]
fn harts_set_tags_in_one_byte() {
    if with_spike() {
        return;
    }
    for seed in 0..4 {
        let options = RtlOptions {
            harts: 2,
            zimt: true,
            latency: 5 * seed,
            ..options(false, (seed % 2 == 1).then_some(seed))
        };
        run_pieces(&tag_race(), &options, seed, 20_000, |_, commit| {
            assert!(commit.trap.is_none(), "{seed}: {commit}");
        });
    }
}

/// The harts overwrite each other's code, data and page tables.
#[test]
fn random_programs_on_several_harts() {
    if with_spike() {
        return;
    }
    for_random_programs(|seed, traps| {
        let harts = if seed % 4 == 3 { 3 } else { 2 };
        for (cause, count) in run_random(seed, false, harts, 200_000) {
            *traps.entry(cause).or_insert(0) += count;
        }
    });
}

type Traps = BTreeMap<(bool, u64), u64>;

/// Returns what `run` counted.
fn for_random_programs<K: Ord + Send + std::fmt::Debug>(
    run: impl Fn(u64, &mut BTreeMap<K, u64>) + Sync,
) -> BTreeMap<K, u64> {
    let seeds = std::env::var("RTL_SEEDS").unwrap_or("0..40".to_string());
    let (first, last) = seeds.split_once("..").expect("RTL_SEEDS=first..last");
    let last: u64 = last.parse().unwrap();
    let next = AtomicU64::new(first.parse().unwrap());
    let run_some = || {
        let mut traps = BTreeMap::new();
        loop {
            let seed = next.fetch_add(1, Ordering::Relaxed);
            if seed >= last {
                return traps;
            }
            run(seed, &mut traps);
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut traps = BTreeMap::new();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(run_some)).collect();
        for worker in workers {
            // The worker has already printed why it failed.
            for (cause, count) in worker.join().expect("a random program failed") {
                *traps.entry(cause).or_insert(0) += count;
            }
        }
    });
    println!("this happened (traps by whether they are interrupts, and cause): {traps:?}");
    traps
}

/// `tests/soc/smp.c` on two harts, with memory of different speeds.
#[test]
fn two_harts() {
    if with_spike() {
        return;
    }
    const PROGRAM: &[u8] = include_bytes!("support/smp.bin");
    /// Where start.S leaves 1 more than the number of failures.
    const RESULT: u64 = DRAM_BASE + 8;
    let run = |seed: u64| {
        let mut system = SingleHart::new();
        let bus = &mut system.bus;
        bus.init_dram(DRAM_BASE, DRAM_SIZE);
        let clint = Box::new(Clint::with_harts(2));
        bus.attach(platform::CLINT_BASE, CLINT_SIZE, clint);
        let plic = Box::new(Plic::with_harts(2));
        bus.attach(platform::PLIC_BASE, PLIC_SIZE, plic);
        let uart = Box::new(Uart16550::new());
        bus.attach_with_irq(platform::UART_BASE, UART_SIZE, UART_IRQ, uart);
        bus.load_bytes_into_dram(DRAM_BASE, PROGRAM).unwrap();
        system.pc = DRAM_BASE;
        let options = RtlOptions {
            harts: 2,
            latency: 7 * seed,
            ..options(false, (seed != 0).then_some(seed))
        };
        let mut core = RtlCore::new(system, &options).unwrap();
        loop {
            let commit = core
                .step()
                .unwrap_or_else(|message| panic!("{seed}: {message}"));
            let commit = commit.unwrap_or_else(|| panic!("{seed}: both harts sleep"));
            if commit.stores.iter().any(|store| store.vaddr == RESULT) {
                break;
            }
            assert!(core.retired < 10_000_000, "{seed}: this does not end");
        }
        let bus = &mut core.machine.system.bus;
        let failures = bus.read(RESULT, 8, Access::Load).unwrap() - 1;
        let output = bus.uart().map_or(String::new(), |uart| uart.tx_string());
        assert_eq!(failures, 0, "{seed}: {output}");
    };
    std::thread::scope(|scope| {
        for seed in 0..4 {
            scope.spawn(move || run(seed));
        }
    });
}
