//! What the probe says of the pipeline must be what the core does: random programs run
//! while a `Timeline` follows every instruction, and what comes out at the end is compared
//! with what the core retires.

use std::collections::{BTreeSet, VecDeque};

#[allow(dead_code)]
#[path = "support/random_program.rs"]
mod random_program;

use random_program::{
    CLINT_BASE, CODE, HANDLER, PLIC_BASE, Rng, UART_BASE, UART_IRQ, random_program,
};
use riscvalhalla::platform::{CLINT_SIZE, DRAM_BASE, DRAM_SIZE, PLIC_SIZE, UART_SIZE};
use riscvalhalla::rtl::contents::{Contents, Count, Flow, LineState, SharedCount};
use riscvalhalla::rtl::probe::{End, Stage, Timeline};
use riscvalhalla::rtl::{RtlCore, RtlOptions};
use riscvalhalla::{Clint, Hart, Plic, Uart16550};

const CYCLES: u64 = 30_000;

/// The caches as `Contents` has them, against the interface that the testbench asks for one
/// doubleword at a time.
fn check_caches(core: &mut RtlCore, contents: &Contents, at: &str, seen: &mut BTreeSet<String>) {
    let model = &mut core.machine.model;
    for index in 0..512 {
        for (i, word) in model.caches(index).into_iter().enumerate() {
            let set = index as usize / 8;
            let line = &contents.harts[word.hart].caches[1][set][i % 4];
            assert_eq!(line.state() as u8, word.state, "{at}");
            assert_eq!(line.addr | (index % 8) << 3, word.addr, "{at}");
            assert_eq!(line.data[index as usize % 8], word.data, "{at}");
            seen.insert(format!("{:?} line", line.state()));
        }
    }
    let mut shared = 0;
    for line in contents
        .shared()
        .lines()
        .iter()
        .flatten()
        .filter(|l| l.valid)
    {
        let found = model.l2(line.addr).map(|(_, dirty)| dirty);
        assert_eq!(found, Some(line.dirty), "{at}: {line:x?}");
        shared += 1;
    }
    // It takes a cycle for each of its sets to come out of reset.
    assert!(shared > 0 || core.cycles() < 2000, "{at}");
    for set in contents.shared().lines() {
        assert_eq!(set.iter().filter(|line| line.victim).count(), 1, "{at}");
    }
    for hart in &contents.harts {
        for line in hart.caches[1].iter().flatten() {
            let alone = matches!(line.state(), LineState::Exclusive | LineState::Modified);
            let holders = (contents.harts.iter())
                .flat_map(|hart| hart.caches[1].iter().flatten())
                .filter(|other| other.is_valid() && other.addr == line.addr);
            assert!(!alone || holders.count() == 1, "{at}: {line:x?}");
        }
    }
}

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
    let mut fetches = vec![0; harts];
    let mut asked = vec![VecDeque::new(); harts];
    // Jumps that the predictor should know when they retire, and those that it did. Others may
    // have taken their entries since they were in execute.
    let (mut jumps, mut known) = (0, 0);
    while core.cycles() < CYCLES {
        core.cycle().unwrap();
        for (hart, count) in fetches.iter_mut().enumerate() {
            let bus = &core.machine.model.harts_out[hart];
            if bus.imem_resp_valid {
                *count += asked[hart].pop_front().unwrap() as u64;
            }
            // Only of memory, as nothing else is cached.
            if bus.imem_req_valid && bus.imem_req_ready {
                asked[hart].push_back(bus.imem_req_addr >> 31 == 1);
            }
        }
        if core.cycles().is_multiple_of(499) && !no_caches {
            let at = format!("seed {seed}, cycle {}", core.cycles());
            let contents = core.machine.model.contents();
            check_caches(&mut core, &contents, &at, &mut seen);
            for (hart, contents) in contents.harts.iter().enumerate() {
                assert_eq!(contents.count(Count::Fetches), fetches[hart], "{at}");
                // One may still wait for its line.
                assert!(contents.count(Count::FetchMisses) <= fetches[hart] + 1, "{at}");
                let (hits, walks) = (
                    contents.count(Count::L2TlbHits),
                    contents.count(Count::Walks),
                );
                let fills = contents.count(Count::ItlbFills) + contents.count(Count::DtlbFills);
                assert!(fills <= hits + walks, "{at}: {fills} of {hits} + {walks}");
            }
            let shared = contents.shared();
            assert!(shared.count(SharedCount::ReadMisses) <= shared.count(SharedCount::Reads));
        }
        for hart in 0..harts {
            let at = format!("seed {seed}, hart {hart}, cycle {}", core.cycles());
            let probe = core.machine.model.probe(hart);
            let timeline = &mut timelines[hart];
            timeline
                .observe(core.cycles(), probe)
                .unwrap_or_else(|e| panic!("{at}: {e}"));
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
        // Where an access was translated to, against the entry that did it.
        if core.cycles().is_multiple_of(7) {
            for hart in 0..harts {
                let memory = core.machine.model.probe(hart).stage(Stage::Memory);
                let (va, pa) = (memory.result, memory.a);
                let accesses = memory.insn & 0x5f == 0x03;
                // Of an access to two doublewords the stage has the second's address in `pa`.
                let translated = va != pa && (va ^ pa) & 0xfff == 0;
                if !(memory.valid && memory.moves && !memory.trap && accesses && translated) {
                    continue;
                }
                let contents = core.machine.model.contents();
                let found = contents.harts[hart].tlbs[1].iter().any(|entry| {
                    let within = entry.size() - 1;
                    entry.valid
                        && entry.va & !within == va & !within
                        && entry.pa & !within | va & within == pa
                });
                let at = format!("seed {seed}, hart {hart}, cycle {}", core.cycles());
                assert!(found, "{at}: {va:x} to {pa:x}");
                seen.insert("Translated".into());
            }
        }
        let mut in_handler = false;
        while let Some(commit) = core.take_retired() {
            let hart = commit.hart;
            // JAL, and only now and then, as it takes long to look.
            if commit.trap.is_none() && commit.insn & 0x7f == 0x6f && commit.order % 8 == 0 {
                let contents = core.machine.model.contents();
                let end = commit.pc + 2;
                let entry = &contents.harts[hart].branches[end as usize >> 3 & 511];
                jumps += 1;
                if entry.valid && entry.likely_addr() == end {
                    known += 1;
                    let links = [1, 5].contains(&(commit.insn >> 7 & 31));
                    assert_eq!(entry.target, commit.next_pc);
                    assert_eq!(entry.flow(), if links { Flow::Call } else { Flow::Jump });
                }
            }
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
    assert!(
        known * 10 >= jumps * 9,
        "seed {seed}: {known} of {jumps} jumps known"
    );
    if jumps > 20 {
        seen.insert("Jumps".into());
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
        "Exclusive line",
        "Execute waits",
        "Invalid line",
        "Jumps",
        "Memory waits",
        "Modified line",
        "Retired",
        "Shared line",
        "Translated",
        "Trapped",
    ];
    assert_eq!(seen, expected.map(String::from).into());
}
