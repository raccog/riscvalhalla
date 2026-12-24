//! What the probe says of the pipeline must be what the core does: random programs run
//! while a `Timeline` follows every instruction, and what comes out at the end is compared
//! with what the core retires.

use std::collections::BTreeSet;

#[allow(dead_code)]
#[path = "support/random_program.rs"]
mod random_program;

use random_program::{
    CLINT_BASE, CODE, HANDLER, PLIC_BASE, Rng, UART_BASE, UART_IRQ, random_program,
};
use riscvalhalla::platform::{CLINT_SIZE, DRAM_BASE, DRAM_SIZE, PLIC_SIZE, UART_SIZE};
use riscvalhalla::rtl::probe::{End, Stage, Timeline};
use riscvalhalla::rtl::{RtlCore, RtlOptions};
use riscvalhalla::{Clint, Hart, Plic, Uart16550};

const CYCLES: u64 = 30_000;

/// Returns the ways that instructions ended, and the stages that something waited in.
fn run(seed: u64, harts: usize, no_caches: bool) -> BTreeSet<String> {
    let mut system = Hart::new();
    let bus = &mut system.bus;
    bus.init_dram(DRAM_BASE, DRAM_SIZE);
    bus.attach(CLINT_BASE, CLINT_SIZE, Box::new(Clint::with_harts(harts)));
    bus.attach(PLIC_BASE, PLIC_SIZE, Box::new(Plic::with_harts(harts)));
    bus.attach_with_irq(UART_BASE, UART_SIZE, UART_IRQ, Box::new(Uart16550::new()));
    for (addr, bytes) in random_program(&mut Rng::new(seed), true, harts as u64) {
        bus.load_bytes_into_dram(addr, &bytes).unwrap();
    }
    system.pc = DRAM_BASE;
    let options = RtlOptions {
        harts,
        no_caches,
        unchecked: true,
        stall_seed: (seed % 2 == 1).then_some(seed),
        ..RtlOptions::default()
    };
    let mut core = RtlCore::new(system, &options).unwrap();

    let mut seen = BTreeSet::new();
    let mut timelines = vec![Timeline::new(64); harts];
    // As the instructions retired so far leave them.
    let mut x = vec![[0; 32]; harts];
    let mut f = vec![[0; 32]; harts];
    let mut retired = vec![None; harts];
    while core.cycles() < CYCLES {
        core.cycle().unwrap();
        for hart in 0..harts {
            let at = format!("seed {seed}, hart {hart}, cycle {}", core.cycles());
            let probe = core.machine.model.probe(hart);
            let timeline = &mut timelines[hart];
            timeline.observe(core.cycles(), probe).unwrap_or_else(|e| panic!("{at}: {e}"));
            assert_eq!(probe.x, x[hart], "{at}");
            assert_eq!(probe.f, f[hart], "{at}");
            // What the core retired at the end of the last cycle is now in write.
            let written = timeline.at(Stage::Write).map(|traced| {
                let trapped = traced.end == Some(End::Trapped);
                (traced.pc, trapped, probe.privilege)
            });
            assert_eq!(written, retired[hart].take(), "{at}");

            for traced in timeline.traced() {
                if let Some(end) = traced.end {
                    seen.insert(format!("{end:?}"));
                }
                for pair in traced.spans.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    // A trap is entered in the cycle between.
                    let gap = (traced.end == Some(End::Trapped) && b.stage == Stage::Write) as u64;
                    assert_eq!(a.stage as u8 + 1, b.stage as u8, "{at}: {traced:x?}");
                    assert_eq!(a.last + 1 + gap, b.first, "{at}: {traced:x?}");
                }
                for span in traced.spans.iter().filter(|span| span.last > span.first) {
                    seen.insert(format!("{:?} waits", span.stage));
                }
            }
        }
        let mut in_handler = false;
        while let Some(commit) = core.take_retired() {
            let hart = commit.hart;
            for (rd, value) in commit.x_writes {
                x[hart][rd as usize] = value;
            }
            for (rd, value) in commit.f_writes {
                f[hart][rd as usize] = value;
            }
            retired[hart] = Some((commit.pc, commit.trap.is_some(), commit.next_privilege));
            in_handler |= commit.trap.is_some() && (HANDLER..CODE).contains(&commit.pc);
        }
        if in_handler {
            break;
        }
    }
    seen
}

#[test]
fn the_probe_shows_what_the_core_does() {
    let mut seen = BTreeSet::new();
    for seed in 0..12 {
        seen.extend(run(seed, 1, false));
        seen.extend(run(seed, 1, true));
        seen.extend(run(seed, 2, false));
    }
    let expected = [
        "Commit waits",
        "Decode waits",
        "Dropped",
        "Execute waits",
        "Memory waits",
        "Retired",
        "Trapped",
    ];
    assert_eq!(seen, expected.map(String::from).into());
}
