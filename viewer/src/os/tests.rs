use super::*;
use crate::program::{Place, Program, Skip, Source};
use crate::sim::{Back, Config, Goal, Sim};
use std::{rc::Rc, time::Duration};

#[test]
#[ignore = "make target/kernel-heap.elf first"]
fn tagged_heap_on_two_cores() {
    let program = Rc::new(Program::load(&Source::Elf("../target/kernel-heap.elf".into())).unwrap());
    assert!(program.kernel.is_some());
    let mut sim = Sim::new(
        program,
        &Config {
            harts: 2,
            zimt: true,
            latency: 1,
            ..Config::default()
        },
    )
    .unwrap();
    let fault_count = |s: &Sim| (0..2).map(|i| s.events(i).faults.len()).sum::<usize>();
    sim.run_until(Goal::Cycles(12_000_000), Duration::MAX, |s| {
        fault_count(s) == 2
    });
    assert_eq!(fault_count(&sim), 2, "{}", sim.console);
    let s = Snapshot::new(sim.program.kernel.as_ref().unwrap(), sim.bus());
    let mappings = s.mappings();
    assert!(mappings.iter().any(|m| m.entry.0 & PTE_MTAG != 0));
    assert!(mappings.iter().any(|m| m.va >= TAGS));
    let faults: Vec<_> = (0..2).flat_map(|h| sim.events(h).faults.iter()).collect();
    let tags: Vec<_> = (0..2).flat_map(|h| sim.events(h).tags.iter()).collect();
    for fault in faults {
        let p = fault.pointer.unwrap();
        let address = p & ((1 << 57) - 1);
        let tag = p >> 60;
        assert_ne!(tag, 0);
        assert_eq!(fault.mismatch, Some((address & !15, 0)));
        // T3 uses a freed pointer. T1 writes just past its 48-byte block.
        assert!(tags.iter().any(|t| t.thread == fault.thread
            && t.cycle < fault.cycle
            && match fault.thread {
                3 => t.address == address && t.tag == 0,
                1 => t.tag == tag && t.bytes == 48 && t.address + t.bytes == address,
                _ => false,
            }));
    }
    for h in 0..2 {
        assert!(!sim.events(h).choices.is_empty());
    }
    assert!((0..2).any(|h| {
        sim.events(h)
            .choices
            .iter()
            .any(|e| e.from.is_some_and(|id| id != 0 && id != e.to) && e.to != 0)
    }));
    let goal = sim.go_back(Back::Cycles(1)).unwrap();
    sim.run(goal, Duration::MAX);
    assert_eq!(fault_count(&sim), 1);
    sim.run(Goal::Cycles(1), Duration::MAX);
    assert_eq!(fault_count(&sim), 2);
}

#[test]
#[ignore = "make kernel-simulated first"]
fn shell_at_the_prompt() {
    let program =
        Rc::new(Program::load(&Source::Elf("../target/kernel-simulated.elf".into())).unwrap());
    let config = Config {
        harts: 2,
        ..Config::default()
    };
    let place = Place::Text("by way of the console server".into());
    let mut skip = Skip::new(program.clone(), &config, &place).unwrap();
    assert!(skip.run(Duration::from_secs(10)).unwrap());
    let mut sim = Sim::after(skip).unwrap();
    let k = program.kernel.as_ref().unwrap();
    let s = Snapshot::new(k, sim.bus());
    assert!(s.threads.len() >= 7);
    assert!(s.spaces.len() >= 7);
    for h in 0..2 {
        let t = s.running(h);
        if t != 0 {
            assert_eq!(s.state(t), "Running");
        }
    }
    for t in s.queue(k.scheduler, k.ready) {
        assert_eq!(s.state(t), "Ready");
    }
    let caps = s.capabilities();
    // Init's capability to the console thread, then the console's copy.
    assert!(caps.windows(2).any(|pair| {
        let [parent, child] = pair else {
            unreachable!()
        };
        parent.kind == "Thread"
            && s.id(parent.target) == 2
            && child.target == parent.target
            && child.depth == parent.depth + 1
            && s.slot_name(child.slot) == "T2[3]"
    }));
    let ranges = s.mappings();
    assert!(
        ranges
            .iter()
            .any(|m| m.pa == 0x1000_0000 && m.owners == BTreeSet::from([2]))
    );
    assert!(
        ranges
            .iter()
            .any(|m| m.pages == 16 && m.owners == BTreeSet::from([3, 4]))
    );
    assert!(!s.partial.get());

    sim.run_until(Goal::Cycles(800_000), Duration::MAX, |s| {
        s.console.ends_with("> ")
    });
    assert!(sim.console.ends_with("> "), "{}", sim.console);
    sim.run(Goal::Cycles(40_000), Duration::MAX);
    let s = Snapshot::new(k, sim.bus());
    let init = s.threads[0];
    assert_eq!(s.state(init), "Receiving");
    let ep = s.cap(s.get(init, k.through)).unwrap();
    assert_eq!(ep.kind, "Endpoint");
    assert!(s.queue(ep.target, k.receivers).contains(&init));
    let waiter = s
        .threads
        .iter()
        .copied()
        .find(|&t| s.state(t) == "AwaitingReply")
        .unwrap();
    let reply = s.cap(s.get(waiter, k.answer)).unwrap();
    assert_eq!(reply.kind, "Reply");
    assert_eq!(reply.target, waiter);
    assert!((0..2).any(|h| {
        sim.events(h)
            .allocations
            .iter()
            .any(|e| e.kind == "Thread" && e.pages == 1 && e.pa == waiter)
    }));
}
