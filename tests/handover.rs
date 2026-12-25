//! Programs that begin in the simulator and go on in the RTL core.

#[path = "support/random_program.rs"]
#[allow(dead_code)]
mod random_program;

use std::sync::atomic::{AtomicU64, Ordering};

use random_program::{
    CLINT_BASE, CODE, HANDLER, PLIC_BASE, Rng, UART_BASE, UART_IRQ, random_program,
};
use riscvalhalla::csr::*;
use riscvalhalla::harts::Harts;
use riscvalhalla::isa::IsaSubset;
use riscvalhalla::lockstep::ArchState;
use riscvalhalla::platform::{
    CLINT_SIZE, DRAM_BASE, DRAM_SIZE, PLIC_SIZE, UART_SIZE, setup_linux_platform,
};
use riscvalhalla::rtl::handover::{ROM, hand_over};
use riscvalhalla::rtl::{RtlCore, RtlOptions};
use riscvalhalla::{Access, Clint, Hart, Plic, Uart16550};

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

/// What each core has when it leaves the ROM must be what the hart had.
fn compare(core: &mut RtlCore, harts: &Harts) {
    let count = harts.count();
    let mut states = vec![ArchState::default(); count];
    let mut left = 0;
    while left < count {
        let commit = core.step().unwrap().expect("asleep in the ROM");
        let (id, state) = (commit.hart, &mut states[commit.hart]);
        for &(reg, value) in &commit.x_writes {
            state.x[reg as usize] = value;
        }
        for &(reg, value) in &commit.f_writes {
            state.f[reg as usize] = value;
        }
        if !ROM.contains(&commit.pc) || ROM.contains(&commit.next_pc) {
            continue;
        }
        left += 1;
        if commit.trap.is_some() {
            // An interrupt that the program has not masked. It will come back to the ROM.
            continue;
        }
        let hart = harts.hart(id);
        let want = ArchState::of(hart);
        assert_eq!(commit.next_pc, want.pc);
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
            let in_m = hart.csrs.privilege == Privilege::Machine;
            let differs = match addr {
                // The core reports what software writes, and the last bit with the lines.
                MIP => !(MIP_SSIP | MIP_SEIP | MIP_STIP),
                MEPC if !in_m => u64::MAX,
                MSTATUS if !in_m => MSTATUS_MPP_MASK | MSTATUS_MPIE,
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
            compare(&mut core, &harts);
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
}

/// `tests/soc/smp.c` finds out itself whether two harts work together, and counts what does
/// not in memory.
#[test]
fn two_harts_go_on() {
    const PROGRAM: &[u8] = include_bytes!("support/smp.bin");
    const RESULT: u64 = DRAM_BASE + 8;
    let run = |steps: u64| {
        let mut first = Hart::new();
        setup_linux_platform(&mut first, 2, None);
        let mut harts = load(first, &[(DRAM_BASE, PROGRAM.to_vec())], 2);
        for _ in 0..steps {
            harts.step();
        }
        assert_eq!(
            harts.current().bus.read(RESULT, 8, Access::Load).unwrap(),
            0
        );
        let mut core = go_on(&mut harts).unwrap();
        compare(&mut core, &harts);
        loop {
            let commit = core.step().unwrap_or_else(|e| panic!("{steps}: {e}"));
            let commit = commit.unwrap_or_else(|| panic!("{steps}: both harts sleep"));
            if commit.stores.iter().any(|store| store.vaddr == RESULT) {
                break;
            }
            assert!(core.retired < 10_000_000, "{steps}: this does not end");
        }
        let failures = core
            .machine
            .system
            .bus
            .read(RESULT, 8, Access::Load)
            .unwrap()
            - 1;
        assert_eq!(failures, 0, "{steps}");
    };
    std::thread::scope(|scope| {
        for i in 0..16 {
            scope.spawn(move || run(1000 + 25_000 * i));
        }
    });
}
