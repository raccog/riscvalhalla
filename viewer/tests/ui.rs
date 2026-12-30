//! Drives the window without a screen: presses its buttons and keys, and looks at what it
//! says.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use eframe::egui::accesskit::Role;
use eframe::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, TouchPhase, vec2,
};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use riscvalhalla::SingleHart;
use riscvalhalla::csr::*;
use riscvalhalla::isa::IsaSubset;
use riscvalhalla::rtl::contents::{Count, LineState};
use riscvalhalla::rtl::probe::{Reason, Stage};
use viewer::app::App;
use viewer::costs::Part;
use viewer::csrs;
use viewer::disasm::csr_name;
use viewer::names::Names;
use viewer::paging::{Space, Table};
use viewer::program::{Place, Program, Skip, Source};
use viewer::sim::trace::Trace;
use viewer::sim::{Back, Change, Config, Ended, Goal, Registers, Search, Sim, Watch};
use viewer::traps::{Kind, Kinds};

mod programs;

const BASE: u64 = 0x8000_0000;

/// Sums an array of three through a loop with a load, then passes.
const SUM: [u32; 19] = [
    0x0000_0517, // auipc a0,0
    0x0405_0513, // addi  a0,a0,64
    0x0030_0593, // li    a1,3
    0x0000_0613, // li    a2,0
    0x0005_2683, // loop: lw a3,0(a0)
    0x00d6_0633, // add   a2,a2,a3
    0x0045_0513, // addi  a0,a0,4
    0xfff5_8593, // addi  a1,a1,-1
    0xfe05_98e3, // bnez  a1,loop
    0x0000_0297, // auipc t0,0
    0x0342_8293, // addi  t0,t0,52
    0x0010_0313, // li    t1,1
    0x0062_b023, // sd    t1,0(t0)
    0x0000_006f, // j     .
    0,
    0,
    5, // the array
    6,
    7,
];

/// Sends back what comes in at the console, and counts, in a place further on each time.
const ECHO: [u32; 14] = [
    0x1000_0537, // lui a0,0x10000
    0x0001_0597, // auipc a1,0x10
    0x0000_0613, // li a2,0
    0x0055_4683, // lbu a3,5(a0)
    0x0016_f693, // andi a3,a3,1
    0x0006_8663, // beqz a3,none
    0x0005_4703, // lbu a4,0(a0)
    0x00e5_0023, // sb a4,0(a0)
    0x0016_0613, // addi a2,a2,1
    0x0316_1793, // slli a5,a2,0x31
    0x02e7_d793, // srli a5,a5,0x2e
    0x00b7_87b3, // add a5,a5,a1
    0x00c7_b023, // sd a2,0(a5)
    0xfd9f_f06f, // j loop
];

/// Makes a page table of two pages of 1 GiB, each for the start of RAM: the one at 0 is for
/// data. Then, in supervisor mode, it stores through that, makes it read-only, and only then
/// tells the TLB.
const PAGED: [u32; 21] = [
    0x0001_0297, // auipc t0,0x10
    0x2000_0337, // lui t1,0x20000
    0x0cf3_031b, // addiw t1,t1,0xcf
    0x0062_b823, // sd t1,16(t0)
    0xb023_1361, // addi t1,t1,-8; sd t1,0(t0)
    0x43a1_0062, // li t2,8
    0xde13_13f2, // slli t2,t2,60; srli t3,t0,12
    0xe3b3_00c2, // or t2,t2,t3
    0x9073_01c3, // csrw satp,t2
    0x4e05_1803, // li t3,1
    0x1073_0e2e, // slli t3,t3,11; csrw mstatus,t3
    0x0e97_300e, // auipc t4,0
    0x0eb9_0000, // addi t4,t4,14
    0x341e_9073, // csrw mepc,t4
    0x3020_0073, // mret
    0x0001_1137, // lui sp,0x11
    0x0610_0513, // li a0,0x61
    0x1371_e42a, // sd a0,8(sp); addi t1,t1,-4
    0x0062_b023, // sd t1,0(t0)
    0x1200_0073, // sfence.vma
    0x0000_a001, // j .
];

/// The least of an ELF file that has a program and `.tohost`, which is where the programs
/// here expect it, or behind one that is longer.
fn write_elf(name: &str, program: &[u32]) -> PathBuf {
    let mut memory: Vec<u8> = program.iter().flat_map(|word| word.to_le_bytes()).collect();
    let tohost = memory.len().next_multiple_of(8).max(0x58);
    memory.resize(tohost + 8, 0);

    let names = b"\0.shstrtab\0.tohost\0";
    let (names_at, memory_at) = (0x78u64, 0x100u64);
    let sections_at = memory_at + memory.len() as u64;
    let mut elf = b"\x7fELF\x02\x01\x01".to_vec();
    elf.resize(16, 0);
    let half = |elf: &mut Vec<u8>, value: u16| elf.extend(value.to_le_bytes());
    let word = |elf: &mut Vec<u8>, value: u32| elf.extend(value.to_le_bytes());
    let long = |elf: &mut Vec<u8>, value: u64| elf.extend(value.to_le_bytes());
    half(&mut elf, 2);
    half(&mut elf, 243);
    word(&mut elf, 1);
    long(&mut elf, BASE);
    long(&mut elf, 64);
    long(&mut elf, sections_at);
    word(&mut elf, 0);
    for value in [64, 56, 1, 64, 3, 1] {
        half(&mut elf, value);
    }
    // The one segment.
    word(&mut elf, 1);
    word(&mut elf, 7);
    let size = memory.len() as u64;
    for value in [memory_at, BASE, BASE, size, size, 0x1000] {
        long(&mut elf, value);
    }
    assert_eq!(elf.len() as u64, names_at);
    elf.extend(names);
    elf.resize(memory_at as usize, 0);
    elf.extend(memory);
    // None, .shstrtab and .tohost.
    for (name, kind, addr, offset, size) in [
        (0, 0, 0, 0, 0),
        (1, 3, 0, names_at, names.len() as u64),
        (11, 1, BASE + tohost as u64, memory_at + tohost as u64, 8),
    ] {
        word(&mut elf, name);
        word(&mut elf, kind);
        for value in [0, addr, offset, size, 0, 0, 0] {
            long(&mut elf, value);
        }
    }
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, elf).unwrap();
    path
}

fn window(app: App) -> Harness<'static, App> {
    Harness::builder()
        .with_size(vec2(1440.0, 860.0))
        .build_eframe(|_| app)
}

fn load(path: &Path) -> Sim {
    let program = Program::load(&Source::Elf(path.into())).unwrap();
    Sim::new(Rc::new(program), &Config::default()).unwrap()
}

/// Linux from a directory with its images and `vmlinux`.
fn linux(images: &Path, harts: usize) -> Source {
    let suffix = if harts > 1 { "-smp" } else { "" };
    Source::Linux {
        opensbi: images.join("fw_jump.bin"),
        kernel: images.join(format!("Image{suffix}")),
        initrd: Some(images.join("initramfs.cpio.gz")),
        symbols: vec![images.join(format!("build/kernel{suffix}/vmlinux"))],
    }
}

fn sim<'a>(harness: &'a Harness<'_, App>) -> &'a Sim {
    harness.state().sim.as_ref().unwrap()
}

#[test]
fn steps_by_cycle_and_instruction() {
    let path = write_elf("steps.elf", &SUM);
    let mut harness = window(App::new(
        Config::default(),
        Some(Source::Elf(path.clone())),
        None,
    ));
    harness.run();
    let start = sim(&harness).cycles();
    assert_eq!(sim(&harness).probe(0).stage(Stage::Decode).pc, BASE);

    harness.get_by_label("Step cycle").click();
    harness.run();
    assert_eq!(sim(&harness).cycles(), start + 1);
    harness.key_press(Key::ArrowRight);
    harness.run();
    assert_eq!(sim(&harness).cycles(), start + 2);

    // The third instruction gives a1 its value, and nothing else has changed since the
    // second.
    for finished in 1..=3 {
        harness.get_by_label("Step instruction").click();
        harness.run();
        assert_eq!(sim(&harness).finished(0), finished);
    }
    let now = sim(&harness).registers(0);
    let before = sim(&harness).before(0);
    let changed: Vec<usize> = (0..32).filter(|&i| now.x[i] != before.x[i]).collect();
    assert_eq!((changed, now.x[11]), (vec![11], 3));
    let write = sim(&harness).probe(0).stage(Stage::Write);
    assert_eq!(write.pc, BASE + 8);
    harness.get_by_label("0000000000000003");
}

/// The field for an address. The other one is the console's, below it.
fn target<'a>(harness: &'a Harness<'_, App>) -> egui_kittest::Node<'a> {
    (harness.get_all_by_role(Role::TextInput))
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
}

#[test]
fn runs_to_an_address() {
    let path = write_elf("address.elf", &SUM);
    let mut harness = window(App::new(
        Config::default(),
        Some(Source::Elf(path.clone())),
        None,
    ));
    harness.run();
    let mut run_to = |text: &str| {
        let field = target(&harness);
        field.focus();
        harness.run();
        harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
        target(&harness).type_text(text);
        harness.run();
        harness.key_press(Key::Enter);
        for _ in 0..200 {
            harness.step();
            if !harness.state().is_running() {
                break;
            }
        }
        harness.run();
        let sim = sim(&harness);
        let commit = sim.probe(0).stage(Stage::Commit);
        (commit.pc, sim.registers(0).x[12], sim.ended.clone())
    };
    // The add in the loop, each time before it has added its element to the sum.
    for sum in [0, 5, 11] {
        assert_eq!(run_to("80000014"), (BASE + 0x14, sum, None));
    }
    // It does not come there again.
    assert_eq!(run_to("0x80000014").2, Some(Ended::Passed));
}

#[test]
fn says_what_is_wrong_with_an_address() {
    let path = write_elf("wrong.elf", &SUM);
    let mut harness = window(App::new(
        Config::default(),
        Some(Source::Elf(path.clone())),
        None,
    ));
    harness.run();
    target(&harness).focus();
    harness.run();
    target(&harness).type_text("nowhere");
    harness.run();
    harness.get_by_label("Run to").click();
    harness.run();
    harness.get_by_label("The program has no function nowhere.");
    assert!(!harness.state().is_running());
}

/// To the add in the loop: the simulator gets there as the RTL core does, which then goes on.
#[test]
fn skips_to_an_address() {
    let path = write_elf("skips.elf", &SUM);
    let source = Source::Elf(path.clone());
    let mut slow = load(&path);
    let goal = Goal::Address {
        hart: 0,
        addr: BASE + 0x14,
    };
    slow.run(goal, Duration::MAX);

    for config in [
        Config::default(),
        Config {
            check: true,
            ..Config::default()
        },
    ] {
        let mut harness = window(App::new(config, Some(source.clone()), None));
        harness.run();
        target(&harness).focus();
        harness.run();
        target(&harness).type_text("80000014");
        harness.run();
        harness.get_by_label("Skip from start").click();
        harness.run();
        let began = sim(&harness).cycles();
        assert_eq!(sim(&harness).probe(0).stage(Stage::Decode).pc, BASE + 0x14);
        assert_eq!(sim(&harness).finished(0), 0);
        assert!(!sim(&harness).can_go_back());
        let there = slow.registers(0);
        let now = sim(&harness).registers(0);
        assert_eq!((now.x, now.privilege), (there.x, there.privilege));

        // It starts there again too, and that is as far as it goes back.
        harness.key_press(Key::R);
        harness.run();
        assert_eq!(sim(&harness).cycles(), began);
        for _ in 0..30 {
            harness.key_press(Key::ArrowRight);
            harness.run();
        }
        assert!(sim(&harness).finished(0) > 0);
        for _ in 0..40 {
            harness.key_press(Key::ArrowUp);
            harness.run();
        }
        assert_eq!(sim(&harness).cycles(), began);
        assert_eq!(sim(&harness).registers(0).x, there.x);
        harness.key_press(Key::Space);
        harness.run();
        assert_eq!(sim(&harness).ended, Some(Ended::Passed));
        assert_eq!(sim(&harness).registers(0).x[12], 18);
    }
}

/// Presses "Skip to" for an address, and waits until it is there or has said why not.
fn skip_to(harness: &mut Harness<'_, App>, text: &str) {
    target(harness).focus();
    harness.run();
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    target(harness).type_text(text);
    harness.run();
    harness.get_by_label("Skip to").click();
    harness.step();
    let start = std::time::Instant::now();
    while harness.state().skip().is_some() {
        harness.step();
        assert!(start.elapsed().as_secs() < 600, "{text}");
    }
    harness.run();
}

/// Around the loop by skips, from where the program is each time, and all the way back.
#[test]
fn skips_ahead_and_back() {
    let path = write_elf("ahead.elf", &SUM);
    for config in [
        Config::default(),
        Config {
            check: true,
            ..Config::default()
        },
        Config {
            harts: 2,
            ..Config::default()
        },
        Config {
            caches: false,
            ..Config::default()
        },
    ] {
        let mut harness = window(App::new(
            config.clone(),
            Some(Source::Elf(path.clone())),
            None,
        ));
        harness.run();
        // What the last button or key has left is not to press "Skip to" again.
        let press = |harness: &mut Harness<'_, App>, key: Key| {
            harness.key_press(key);
            harness.run();
            assert!(!harness.state().is_running());
        };
        for _ in 0..3 {
            press(&mut harness, Key::ArrowDown);
        }
        let mut way = Vec::new();
        // With two cores both add up the array, and each comes there.
        for sum in [0, 5, 11] {
            skip_to(&mut harness, "80000014");
            let now = look(sim(&harness));
            let hart = harness.state().hart();
            let decode = sim(&harness).probe(hart).stage(Stage::Decode);
            assert_eq!(decode.pc, BASE + 0x14, "{config:?}");
            if config.harts == 1 {
                assert_eq!(sim(&harness).registers(0).x[12], sum, "{config:?}");
            }
            way.push(now);
        }
        if config.harts == 1 {
            skip_to(&mut harness, "80000014");
            harness.get_by_label("The program ended before it got to 80000014.");
            assert!(look(sim(&harness)) == way[2], "{config:?}");
        }
        // A little further, so that the first way back is within the last part.
        press(&mut harness, Key::ArrowRight);
        press(&mut harness, Key::ArrowRight);
        for there in way.iter().rev() {
            while look(sim(&harness)).cycle > there.cycle {
                press(&mut harness, Key::ArrowLeft);
            }
            assert!(look(sim(&harness)) == *there, "{config:?}");
            // To before the skip.
            press(&mut harness, Key::ArrowLeft);
        }
        // That was at the start, and there are still the first steps to undo.
        assert!(sim(&harness).finished(0) >= 3);
        while sim(&harness).can_go_back() {
            press(&mut harness, Key::ArrowUp);
        }
        assert_eq!(sim(&harness).registers(0).x[10], 0, "{config:?}");
        press(&mut harness, Key::Space);
        for _ in 0..200 {
            harness.step();
        }
        assert_eq!(sim(&harness).ended, Some(Ended::Passed), "{config:?}");
    }
}

/// To what a program does with what has been typed, more often than it can go back.
#[test]
fn skips_with_what_was_typed() {
    let path = write_elf("typed.elf", &ECHO);
    let mut harness = window(App::new(
        Config::default(),
        Some(Source::Elf(path.clone())),
        None,
    ));
    harness.run();
    let letters = "abcdefgh";
    for letter in letters.chars() {
        let sim = harness.state_mut().sim.as_mut().unwrap();
        sim.send(&letter.to_string());
        // The store that sends it back.
        skip_to(&mut harness, "8000001c");
        assert_eq!(self::sim(&harness).registers(0).x[14], letter as u64);
        assert_eq!(self::sim(&harness).console.len(), letter as usize - 97);
    }
    let sim = harness.state_mut().sim.as_mut().unwrap();
    sim.run(Goal::Cycles(1000), Duration::MAX);
    assert_eq!(sim.console, letters);
    let way = sim.go_back(Back::Cycles(u64::MAX)).unwrap();
    assert_eq!(sim.run(way, Duration::MAX), None);
    // Four skips can be undone. The next one was made where the core began.
    for back in ["abcdefg", "abcdef", "abcde", "abcd", "abc"] {
        assert_eq!(sim.cycles(), sim.began);
        assert_eq!(sim.console, back);
        assert_eq!(sim.can_go_back(), back != "abc");
        sim.go_back(Back::Cycles(1)).unwrap();
    }
    assert_eq!(sim.console, "abc");
}

/// Nobody gets to an address where there is no code.
#[test]
fn cancels_a_skip() {
    let path = write_elf("cancel.elf", &ECHO);
    let mut harness = window(App::new(
        Config::default(),
        Some(Source::Elf(path.clone())),
        None,
    ));
    harness.run();
    for _ in 0..20 {
        harness.key_press(Key::ArrowDown);
        harness.run();
    }
    target(&harness).focus();
    harness.run();
    target(&harness).type_text("80000050");
    harness.run();
    harness.get_by_label("Skip to").click();
    harness.step();
    harness.step();
    let there = look(sim(&harness));
    for _ in 0..10 {
        harness.step();
    }
    assert!(harness.state().skip().unwrap().steps > 0);
    // Neither the buttons nor the keys do anything to what waits.
    harness.key_press(Key::ArrowRight);
    harness.key_press(Key::Space);
    harness.step();
    harness.get_by_label("Cancel").click();
    harness.step();
    harness.run();
    assert!(harness.state().skip().is_none());
    assert!(look(sim(&harness)) == there);
    harness.key_press(Key::ArrowDown);
    harness.run();
    assert!(look(sim(&harness)).cycle > there.cycle);
}

#[test]
fn says_that_it_does_not_get_there() {
    let source = Source::Elf(write_elf("never.elf", &SUM));
    let place = Place::Code("80000040".into());
    let mut harness = window(App::new(Config::default(), Some(source), Some(place)));
    harness.run();
    harness.get_by_label("The program ended before it got to 80000040.");
    // It is at its start instead.
    assert_eq!(sim(&harness).probe(0).stage(Stage::Decode).pc, BASE);
}

#[test]
fn says_what_decode_waits_for() {
    let path = write_elf("waits.elf", &SUM);
    let mut harness = window(App::new(
        Config::default(),
        Some(Source::Elf(path.clone())),
        None,
    ));
    for _ in 0..500 {
        harness.key_press(Key::ArrowRight);
        harness.run();
        let decode = sim(&harness).probe(0).stage(Stage::Decode);
        if decode.valid && !decode.moves && !decode.ahead && !decode.dropped {
            assert_eq!(decode.pc, BASE + 0x14);
            assert_eq!(decode.reason(), Reason::UseLoad);
            harness.get_by_label_contains("Waits for a3: the result of a load, now in");
            return;
        }
    }
    panic!("decode never waited");
}

#[test]
fn runs_to_the_end_and_starts_again() {
    let path = write_elf("runs.elf", &SUM);
    for config in [
        Config::default(),
        Config {
            check: true,
            ..Config::default()
        },
        Config {
            harts: 2,
            ..Config::default()
        },
    ] {
        let mut harness = window(App::new(config, Some(Source::Elf(path.clone())), None));
        harness.key_press(Key::Space);
        for _ in 0..200 {
            harness.step();
            if sim(&harness).ended.is_some() {
                break;
            }
        }
        assert_eq!(sim(&harness).ended, Some(Ended::Passed));
        assert!(!harness.state().is_running());
        harness.run();
        harness.get_by_label("The program passed.");
        harness.key_press(Key::R);
        harness.run();
        assert_eq!(sim(&harness).ended, None);
        assert_eq!(sim(&harness).cycles(), sim(&harness).began);
    }
}

#[test]
fn shows_what_the_caches_and_predictor_hold() {
    let path = write_elf("contents.elf", &SUM);
    let mut harness = window(App::new(
        Config::default(),
        Some(Source::Elf(path.clone())),
        None,
    ));
    harness.key_press(Key::Space);
    for _ in 0..200 {
        harness.step();
    }
    let hart = &sim(&harness).contents().harts[0];
    // The loop's branch, and the jump to itself after it. What is known is where the last two
    // bytes of each are.
    let known = hart.branches.iter().filter(|branch| branch.valid);
    let ends: Vec<_> = known.map(|b| (b.likely_addr(), b.target)).collect();
    let expected = [(BASE + 0x22, BASE + 0x10), (BASE + 0x36, BASE + 0x34)];
    assert_eq!(ends, expected);
    assert_eq!(hart.count(Count::Branches), 3);
    // The array, and `tohost`, which was written to, are in one line or two.
    let line = |addr: u64| {
        let mut lines = hart.caches[1].iter().flatten();
        lines
            .find(|l| l.is_valid() && l.addr == addr & !63)
            .unwrap()
    };
    assert_eq!(line(BASE + 0x40).data[0], 6 << 32 | 5);
    assert_eq!(line(BASE + 0x58).state(), LineState::Modified);

    for (view, says) in [
        ("Data cache", "misses"),
        ("Instruction cache", "fetches of 8 bytes"),
        ("Shared cache", "lines read by the cores"),
        ("TLBs", "Data: 0 of 16"),
        ("Branch predictor", "Knows 2 branches"),
    ] {
        harness.get_by_label(view).click();
        harness.run();
        assert!(
            harness.query_all_by_label_contains(says).count() > 0,
            "{view}"
        );
    }
}

/// Whether a text with this in it is on the screen.
fn click(harness: &mut Harness<'_, App>, pos: eframe::egui::Pos2) {
    harness.hover_at(pos);
    harness.run();
    harness.drag_at(pos);
    harness.run();
    harness.drop_at(pos);
    harness.run();
}

fn says(harness: &Harness<'_, App>, text: &str) -> bool {
    harness.query_all_by_label_contains(text).count() > 0
}

#[test]
fn shows_memory_through_the_page_table() {
    const TABLE: u64 = BASE + 0x1_0000;
    let path = write_elf("paged.elf", &PAGED);
    for config in [
        Config::default(),
        // This goes back by starting again.
        Config {
            check: true,
            ..Config::default()
        },
        Config {
            caches: false,
            ..Config::default()
        },
    ] {
        let mut harness = window(App::new(
            config.clone(),
            Some(Source::Elf(path.clone())),
            None,
        ));
        harness.run();
        // Not the card of the stage.
        harness
            .get_by_role_and_label(Role::Button, "Memory")
            .click();
        harness.run();
        let step = |harness: &mut Harness<'_, App>, key: Key, count: u32| {
            for _ in 0..count {
                harness.key_press(key);
                harness.run();
            }
        };
        assert!(says(&harness, "Machine mode uses physical addresses."));
        assert!(says(&harness, "no memory"));

        // The store of 0x61 at sp+8.
        step(&mut harness, Key::ArrowDown, 21);
        let place = "11000 is at 80011000, in a page of 1 GiB: rw---ad";
        assert!(says(&harness, place), "{config:?}");
        assert!(says(&harness, "0000000000000061"));
        assert!(says(&harness, "........a......."));
        // How a doubleword was before the last step, and is.
        let old_and_new = |harness: &Harness<'_, App>, addr: u64| {
            let (mut old, mut new) = ([0; 8], [0; 8]);
            assert!(sim(harness).read_ram_before(addr, &mut old));
            assert!(sim(harness).read_ram(addr, &mut new));
            (u64::from_le_bytes(old), u64::from_le_bytes(new))
        };
        let stored = BASE + 0x1_1008;
        assert_eq!(old_and_new(&harness, stored), (0, 0x61), "{config:?}");
        step(&mut harness, Key::ArrowUp, 1);
        assert_eq!(old_and_new(&harness, stored), (0x61, 0), "{config:?}");
        step(&mut harness, Key::ArrowDown, 2);
        assert_eq!(old_and_new(&harness, stored), (0x61, 0x61), "{config:?}");

        // The page is read-only now, but not to the TLB.
        step(&mut harness, Key::ArrowDown, 1);
        assert!(says(&harness, "in a page of 1 GiB: r----ad"));
        let outdated = "The data TLB still has 80011000 rw--d for it";
        assert!(says(&harness, outdated), "{config:?}");
        let (old, new) = (0x2000_00c7, 0x2000_00c3);
        assert_eq!(old_and_new(&harness, TABLE), (old, new));
        step(&mut harness, Key::ArrowDown, 2);
        assert!(!says(&harness, outdated));

        // From the entry to its table, and back.
        harness.get_by_label_contains("in a page of 1 GiB").click();
        harness.run();
        harness.get_by_label("Show table").click();
        harness.run();
        assert!(says(&harness, "These are physical addresses."));
        assert!(says(&harness, "  0 80000000 r----ad"));
        assert!(says(&harness, "  2 80000000 rwx--ad"));
        assert!(says(
            &harness,
            "510 of the 512 entries are 0, and left out."
        ));
        harness.get_by_label("Previous place").click();
        harness.run();
        assert!(says(&harness, "in a page of 1 GiB"));

        // An address that nothing is mapped at, and one that cannot be.
        for (text, answer) in [
            (
                "40000000",
                "is not mapped: the entry of level 2 is not valid.",
            ),
            (
                "8000000000",
                "is not mapped: bits 63 to 39 are not all the same as bit 38.",
            ),
            ("t0", "80010000 is at 80010000"),
            (
                "nowhere",
                "The program has no register, function or variable nowhere.",
            ),
        ] {
            harness.state_mut().memory.go(text);
            harness.run();
            assert!(says(&harness, answer), "{text}");
        }
    }
}

/// What traps, in which mode and what is said of it.
#[rustfmt::skip]
const REASONS: [(&str, &str, &str); 26] = [
    ("ecall from machine mode", "machine", "Machine mode calls itself."),
    ("load page fault", "supervisor", "40000000 is not mapped: the entry of level 2 is not valid."),
    ("store page fault", "supervisor", "80000000 is mapped to 80000000, but it may not be written, as its W bit is off."),
    ("load page fault", "supervisor", "c0000000 is mapped to 80000000, but its U bit is on, and"),
    ("load page fault", "supervisor", "100000000 is mapped to 80000000, but its A bit is off,"),
    ("load page fault", "supervisor", "10000000000 is not mapped: bits 63 to 39 are not all the same"),
    ("load access fault", "supervisor", "neither memory nor a device at the physical address 40000000."),
    ("misaligned load", "supervisor", "need a multiple of 8 for their address, not 4."),
    ("instruction page fault", "supervisor", "10 is mapped to 80000010, but it is not for code, as its X bit is off. So close to 0, it may"),
    ("ecall from supervisor mode", "supervisor", "asks the firmware for the SBI's probe_extension (extension BASE)."),
    ("breakpoint", "supervisor", "The program has an EBREAK here."),
    ("illegal instruction", "supervisor", "mhartid is for machine mode, and this is supervisor mode."),
    ("illegal instruction", "supervisor", "cycle can only be read."),
    ("illegal instruction", "supervisor", "Bit 0 of mcounteren does not let supervisor mode read cycle."),
    ("illegal instruction", "supervisor", "The core has no CSR 0x5c0."),
    ("illegal instruction", "supervisor", "It is for machine mode, and this is supervisor mode."),
    ("illegal instruction", "supervisor", "Floating point is off, as mstatus.FS is 0."),
    ("illegal instruction", "supervisor", "menvcfg or senvcfg does not let supervisor mode use it."),
    ("illegal instruction", "supervisor", "There are only zeros here, which is no instruction."),
    ("illegal instruction", "supervisor", "The core has no such instruction."),
    ("supervisor software interrupt", "supervisor", "sip.SSIP is on."),
    ("supervisor timer interrupt", "supervisor", "The time has got to 0, which is in stimecmp."),
    ("supervisor external interrupt", "supervisor", "The PLIC has source 10, the UART, for this core to claim."),
    ("ecall from user mode", "user", "The program asks the kernel for system call 93, as a7 says."),
    ("load page fault", "user", "80000000 is mapped to 80000000, but it is not for user mode, as its U bit is off."),
    ("illegal instruction", "user", "It is for the kernel, and this is user mode."),
];

#[test]
fn explains_what_traps() {
    let path = write_elf("traps.elf", &programs::TRAPS);
    for config in [
        Config {
            harts: 2,
            ..Config::default()
        },
        Config {
            harts: 2,
            check: true,
            ..Config::default()
        },
    ] {
        let mut harness = window(App::new(
            config.clone(),
            Some(Source::Elf(path.clone())),
            None,
        ));
        harness.run();
        let run_to_trap = |harness: &mut Harness<'_, App>| {
            harness.key_press(Key::T);
            harness.step();
            for _ in 0..200 {
                if !harness.state().is_running() {
                    break;
                }
                harness.step();
            }
            harness.run();
            assert!(!harness.state().is_running(), "{config:?}");
        };
        let mut cycles = Vec::new();
        for (i, (name, mode, why)) in REASONS.iter().enumerate() {
            if name.contains("external") {
                harness.state_mut().sim.as_mut().unwrap().send("x");
            }
            run_to_trap(&mut harness);
            let now = sim(&harness);
            let trap = now.traps(0).back().unwrap();
            assert_eq!(trap.name(), *name, "{config:?}: {i}");
            assert!(trap.why.contains(why), "{config:?}: {i}: {}", trap.why);
            assert!(says(&harness, why), "{config:?}: {i}");
            let cycle = now.cycles();
            assert_eq!((now.traps(0).len(), trap.cycle), (i + 1, cycle));
            assert!(says(
                &harness,
                &format!("in {mode} mode, in cycle {}", now.number(cycle))
            ));
            // The handler finds what is shown.
            let (epc, cause, value) = match trap.to {
                3 => (MEPC, MCAUSE, MTVAL),
                _ => (SEPC, SCAUSE, STVAL),
            };
            let registers = now.registers(0);
            let given = [epc, cause, value].map(|csr| registers.csr(csr));
            let bits = (trap.interrupt as u64) << 63 | trap.cause as u64;
            assert_eq!(given, [trap.pc, bits, trap.value]);
            assert_eq!(registers.privilege, trap.to);
            assert!(says(&harness, &csr_name(cause as u32)));
            cycles.push(cycle);
        }
        // There are no more.
        harness.key_press(Key::T);
        harness.run_steps(5);
        assert!(harness.state().is_running());
        assert!(says(&harness, "Running to the next trap"));
        harness.key_press(Key::Space);
        harness.run();

        // An earlier one, and what is at its address.
        let calls = |harness: &Harness<'_, App>| {
            let number = sim(harness).number(cycles[cycles.len() - 3]);
            let heading = format!("in user mode, in cycle {number}");
            says(harness, &heading)
        };
        assert!(!calls(&harness));
        harness.get_by_label("Ecall from user mode").click();
        harness.run();
        assert!(calls(&harness));
        // Each part of a row does it, and so does the empty space behind it.
        let last = cycles.len() - 1;
        // Where the row is now, as the details above it differ in height.
        let row = |harness: &Harness<'_, App>, i: usize| {
            let text = format!("{:>10}", sim(harness).number(cycles[i]));
            harness.get_by_label(&text).rect()
        };
        for (i, other) in [(last, last - 1), (last - 1, last), (last - 2, last)] {
            let number = sim(&harness).number(cycles[i]);
            let trap = sim(&harness).traps(0)[i].clone();
            let (pc, why) = (format!("{:x}", trap.pc), trap.why.clone());
            let expected = format!("mode, in cycle {number}");
            for part in ["cycle", "address", "reason", "space"] {
                let away = row(&harness, other).center();
                click(&mut harness, away);
                assert!(!says(&harness, &expected));
                let cell = row(&harness, i);
                let y = cell.center().y;
                let x = match part {
                    "cycle" => cell.center().x,
                    "address" => {
                        let name = harness.get_all_by_label_contains(&pc);
                        let mut rects = name.map(|node| node.rect());
                        let pc = rects
                            .find(|rect| rect.y_range().contains(y) && rect.left() > cell.right());
                        pc.unwrap().center().x
                    }
                    "reason" => {
                        let mut rects = harness.get_all_by_label(&why).map(|node| node.rect());
                        let text = rects.find(|rect| rect.y_range().contains(y));
                        text.unwrap().left() + 10.0
                    }
                    _ => 1100.0,
                };
                click(&mut harness, eframe::egui::pos2(x, y));
                assert!(says(&harness, &expected), "{i}, {part}");
            }
        }
        harness.get_by_label("Misaligned load").scroll_to_me();
        harness.run_steps(20);
        harness.get_by_label("Misaligned load").click();
        harness.run();
        harness.get_by_label("Show in Memory").click();
        harness.run();
        assert!(says(&harness, "4 is at 80000004, in a page of 1 GiB"));

        // Back over the last one, which is forgotten until it comes again.
        harness.get_by_label("Traps").click();
        let last = cycles.len() - 1;
        // In one go, as there may be thousands of instructions since.
        let now = harness.state_mut().sim.as_mut().unwrap();
        let since = now.cycles() - cycles[last];
        let way = now.go_back(Back::Cycles(since + 1)).unwrap();
        assert_eq!(now.run(way, Duration::MAX), None);
        harness.run();
        assert_eq!(sim(&harness).traps(0).len(), last);
        run_to_trap(&mut harness);
        assert_eq!(sim(&harness).cycles(), cycles[last]);
    }
}

#[test]
fn runs_to_the_traps_that_were_chosen() {
    let path = write_elf("kinds.elf", &programs::TRAPS);
    let mut harness = window(App::new(
        Config::default(),
        Some(Source::Elf(path.clone())),
        None,
    ));
    harness.run();
    harness.get_by_value("Any trap").click();
    harness.run();
    for kind in ["Page faults", "Interrupts", "Other exceptions"] {
        harness.get_by_label(kind).click();
        harness.run();
    }
    harness.get_by_value("2 kinds");
    harness.key_press(Key::Escape);
    harness.run();
    for name in ["ecall from supervisor mode", "ecall from user mode"] {
        if name.contains("user") {
            harness.state_mut().sim.as_mut().unwrap().send("x");
        }
        harness.get_by_label("Run to trap").click();
        harness.step();
        for _ in 0..200 {
            harness.step();
        }
        assert!(!harness.state().is_running());
        assert_eq!(sim(&harness).traps(0).back().unwrap().name(), name);
    }
}

/// To what a register that was clicked on points to, and to what that points to.
#[test]
fn follows_registers_and_pointers() {
    let path = write_elf("follows.elf", &SUM);
    let mut harness = window(App::new(
        Config::default(),
        Some(Source::Elf(path.clone())),
        None,
    ));
    harness.run();
    for _ in 0..2 {
        harness.key_press(Key::ArrowDown);
        harness.run();
    }
    harness.get_by_label("0000000080000040").click();
    harness.run();
    assert!(says(&harness, "80000040"));
    assert!(says(&harness, "0000000600000005"));
    // It moves with the register, by four each time.
    for _ in 0..5 {
        harness.key_press(Key::ArrowDown);
        harness.run();
    }
    assert_eq!(sim(&harness).registers(0).x[10], BASE + 0x44);
    harness.get_by_label("4 bytes").click();
    harness.run();
    assert!(says(&harness, "80000044"));
    harness.get_by_label("00000006");
    harness.get_by_label("Bytes").click();
    harness.run();
    assert!(harness.query_all_by_label("06").count() == 1);

    // Scrolling, by a page and with the wheel, and back. The first row says where it is: only its
    // address has a space after it.
    let first = |harness: &Harness<'_, App>| {
        let rows = harness.query_all_by_label_contains("80000");
        let addrs = rows.filter_map(|row| {
            let text = NodeT::accesskit_node(&row).value()?;
            u64::from_str_radix(text.strip_suffix(' ')?, 16).ok()
        });
        addrs.min().unwrap()
    };
    let start = first(&harness);
    assert_eq!(start, BASE + 0x44);
    harness.get_by_label("Page down").click();
    harness.run();
    let page = first(&harness) - start;
    assert!(page > 0 && page.is_multiple_of(16), "{page:x}");
    harness.key_press(Key::PageUp);
    harness.run();
    assert_eq!(first(&harness), start);
    harness.get_by_label("06").hover();
    harness.event(Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0.0, -3.0),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: MouseWheelSource::Wheel,
    });
    harness.run_steps(10);
    assert!(first(&harness) > start);
    harness.get_by_label("Unscroll").click();
    harness.run_steps(10);
    assert_eq!(first(&harness), start);

    // With the next load, the line of the first has long come. The mouse has to come from
    // somewhere else, and be still for longer than `run` takes.
    for _ in 0..5 {
        harness.key_press(Key::ArrowDown);
        harness.run();
    }
    harness.get_by_label("Page up").hover();
    harness.run_steps(1);
    harness.get_by_label("07").hover();
    harness.run_steps(10);
    assert!(says(&harness, "In core 0's data cache, exclusive."));
}

/// The sum shows that the core got the program's data.
#[test]
fn sums() {
    let path = write_elf("sums.elf", &SUM);
    let mut harness = window(App::new(
        Config::default(),
        Some(Source::Elf(path.clone())),
        None,
    ));
    harness.key_press(Key::Space);
    for _ in 0..200 {
        harness.step();
    }
    assert_eq!(sim(&harness).registers(0).x[12], 5 + 6 + 7);
}

/// What there is to see of a machine.
#[derive(PartialEq)]
struct Look {
    cycle: u64,
    /// Of each hart, its registers, pipeline and last instructions.
    harts: Vec<(Registers, String, String)>,
    console: String,
    ended: Option<Ended>,
}

fn look(sim: &Sim) -> Look {
    let hart = |hart| {
        let pipeline = format!("{:?}", sim.probe(hart));
        let traced = format!("{} {:?}", sim.finished(hart), sim.timeline(hart).traced());
        (sim.registers(hart), pipeline, traced)
    };
    Look {
        cycle: sim.cycles(),
        harts: (0..sim.config.harts).map(hart).collect(),
        console: sim.console.clone(),
        ended: sim.ended.clone(),
    }
}

#[test]
fn goes_back_the_way_it_came() {
    let path = write_elf("back.elf", &SUM);
    for config in [
        Config::default(),
        // This starts again, as the simulator that it is compared with cannot go back.
        Config {
            check: true,
            ..Config::default()
        },
        Config {
            harts: 2,
            ..Config::default()
        },
        Config {
            caches: false,
            ..Config::default()
        },
    ] {
        for (there, back) in [
            (Key::ArrowRight, Key::ArrowLeft),
            (Key::ArrowDown, Key::ArrowUp),
        ] {
            let mut harness = window(App::new(
                config.clone(),
                Some(Source::Elf(path.clone())),
                None,
            ));
            harness.run();
            let mut press = |key: Key| {
                harness.key_press(key);
                harness.run();
                assert!(!harness.state().is_running());
                (look(sim(&harness)), sim(&harness).contents().clone())
            };
            // Nothing is before the start.
            let mut way = vec![press(back)];
            while way.last().unwrap().0.ended.is_none() {
                way.push(press(there));
            }
            assert_eq!(way.last().unwrap().0.ended, Some(Ended::Passed));
            assert!(way.len() > 10);
            for i in (0..way.len() - 1).rev() {
                assert!(press(back) == way[i], "{config:?}, {back:?} to {i}");
            }
            assert!(press(back) == way[0]);
            for (i, step) in way.iter().enumerate().skip(1) {
                assert!(press(there) == *step, "{config:?}, {there:?} to {i}");
            }
        }
    }
}

#[test]
fn goes_back_a_long_way() {
    const LONG: Duration = Duration::from_secs(600);
    let path = write_elf("echo.elf", &ECHO);
    let mut sim = load(&path);
    let run_to = |sim: &mut Sim, cycle: u64| {
        let left = sim.run(Goal::Cycles(cycle - sim.cycles()), LONG);
        assert_eq!((left, sim.cycles()), (None, cycle));
        look(sim)
    };
    let go_back = |sim: &mut Sim, back: Back| {
        let goal = sim.go_back(back).unwrap();
        assert_eq!(sim.run(goal, LONG), None);
        look(sim)
    };
    run_to(&mut sim, 5_000);
    sim.send("one ");
    let early = run_to(&mut sim, 9_000);
    run_to(&mut sim, 20_000);
    sim.send("two ");
    let middle = run_to(&mut sim, 20_123);
    let late = run_to(&mut sim, 150_000);
    assert_eq!(late.console, "one two ");

    assert_eq!(go_back(&mut sim, Back::Cycles(1)).cycle, 149_999);
    assert!(run_to(&mut sim, 150_000) == late);
    assert!(go_back(&mut sim, Back::Cycles(150_000 - 20_123)) == middle);
    assert!(go_back(&mut sim, Back::Cycles(20_123 - 9_000)) == early);
    assert_eq!(early.console, "one ");
    // What was typed comes again when it did.
    assert!(run_to(&mut sim, 20_123) == middle);
    assert!(run_to(&mut sim, 150_000) == late);

    // Until something else is typed.
    let finished = sim.finished(0);
    let there = go_back(
        &mut sim,
        Back::Instructions {
            hart: 0,
            count: finished - 1_000,
        },
    );
    assert_eq!((sim.finished(0), there.console.as_str()), (1_000, ""));
    sim.send("three ");
    assert_eq!(run_to(&mut sim, 150_000).console, "three ");
    let start = go_back(&mut sim, Back::Cycles(u64::MAX));
    assert_eq!((start.cycle, sim.can_go_back()), (sim.began, false));
}

/// Follows the addresses that the TLBs of a core have through the page table. Returns how many
/// there are, and for how many the TLB has something else.
fn follow_tlbs(sim: &Sim, hart: usize) -> (usize, usize) {
    let table = Table::of(&sim.registers(hart), Space::Paged).unwrap();
    let core = &sim.contents().harts[hart];
    let entries = (core.tlbs.iter().flatten()).chain(&core.l2_tlb);
    let walks = entries.filter(|entry| entry.valid).map(|entry| {
        let va = entry.va & !(entry.size() - 1);
        let walk = table.walk(va, |addr| {
            let mut bytes = [0; 8];
            (sim.read_ram(addr, &mut bytes)).then_some(u64::from_le_bytes(bytes))
        });
        !table.outdated(va, &walk, core).is_empty()
    });
    let walks: Vec<bool> = walks.collect();
    (
        walks.len(),
        walks.iter().filter(|outdated| **outdated).count(),
    )
}

/// The names that Linux's variables have by their physical addresses are those that they have
/// by the virtual ones, which its page table leads to.
fn names_what_linux_has(sim: &Sim) {
    let names = Names::of(sim);
    let find = |name: &str| sim.program.symbols.find_any(name, |_| None).unwrap();
    let table = Table::of(&sim.registers(0), Space::Paged).unwrap();
    let read = |addr| {
        let mut bytes = [0; 8];
        let is_there = sim.read_ram(addr, &mut bytes);
        is_there.then_some(u64::from_le_bytes(bytes))
    };
    let physical = |va| table.walk(va, read).end.unwrap().pa;
    let image = sim.program.linux.clone().unwrap();
    let freed = find("__init_begin")..find("__init_end");
    let mut named = 0;
    for va in image.step_by(64).filter(|va| !freed.contains(va)) {
        let name = names.at(physical(va));
        assert_eq!(name, sim.program.symbols.at_any(va), "{va:x}");
        named += name.is_some() as usize;
    }
    assert!(named > 10_000, "{named}");
    // It gives the memory of what only the start needs to others.
    assert_eq!(names.at(physical(freed.start)), None);
    assert_eq!(names.physical(0, find("jiffies")), Some(physical(find("jiffies"))));

    // Each core has its own of these, and works on it more than the others do.
    let queues = find("runqueues");
    let place = |hart| names.physical(hart, queues + 8).unwrap();
    assert_ne!(place(0), place(1));
    for hart in 0..sim.config.harts {
        let name = names.at(place(hart)).unwrap();
        assert_eq!(name, format!("core {hart}'s runqueues+0x8"));
    }
    let mut asked = [[0; 2]; 2];
    for happening in sim.lines().all().flat_map(|(_, all)| all) {
        let name = names.at(happening.access.addr).unwrap_or_default();
        for (of, asked) in asked.iter_mut().enumerate() {
            let is_its = name.starts_with(&format!("core {of}'s "));
            asked[happening.access.hart] += is_its as usize;
        }
    }
    println!("accesses by core to what is core 0's and 1's: {asked:?}");
    assert!(asked[0][0] > asked[0][1] && asked[1][1] > asked[1][0]);
}

/// Needs the images: VIEWER_LINUX is the directory. With VIEWER_CHECK every instruction is
/// compared with the simulator.
#[test]
#[ignore = "boots Linux"]
fn linux_takes_commands() {
    let images = std::env::var("VIEWER_LINUX").expect("VIEWER_LINUX is not set");
    let harts = 2;
    let config = Config {
        harts,
        check: std::env::var("VIEWER_CHECK").is_ok(),
        ..Config::default()
    };
    let prompt = Place::Text("/ # ".into());
    let source = linux(Path::new(&images), harts);
    let mut harness = window(App::new(config, Some(source), Some(prompt)));
    let wait = |harness: &mut Harness<'_, App>, text: &str| {
        let start = std::time::Instant::now();
        while !(harness.state().sim.as_ref()).is_some_and(|sim| sim.console.contains(text)) {
            harness.step();
            let sim = harness.state().sim.as_ref();
            assert_eq!(sim.and_then(|sim| sim.ended.clone()), None);
            let console = sim.map(|sim| &sim.console);
            assert!(start.elapsed().as_secs() < 600, "{console:?}");
        }
        let cycles = sim(harness).cycles();
        println!(
            "{harts} cores, {text:?}: {cycles} cycles, {:?}",
            start.elapsed()
        );
    };
    wait(&mut harness, "/ # ");
    harness.key_press(Key::Space);
    let mut say = |text: &str| harness.state_mut().sim.as_mut().unwrap().send(text);
    // What it answers must not be in what is typed, as that is sent back.
    say("echo a$((6 * 7))b $(grep -c ^processor /proc/cpuinfo)c\n");
    wait(&mut harness, &format!("a42b {harts}c"));
    names_what_linux_has(sim(&harness));

    harness.key_press(Key::Space);
    harness.run();
    let there = look(sim(&harness));
    // The counts are those of the core, and an idle prompt does not make it look slower.
    for hart in 0..harts {
        let now = sim(&harness);
        let all = now.earlier(hart) + now.finished(hart);
        assert!(now.earlier(hart) > 10_000_000);
        assert!(now.registers(hart).csr(MINSTRET).abs_diff(all) <= 1);
    }
    let average = |sim: &Sim| {
        let awake = sim.cycles() - sim.began - sim.slept(0);
        awake as f64 / sim.finished(0) as f64
    };
    let (busy, slept) = (average(sim(&harness)), sim(&harness).slept(0));
    let sim = harness.state_mut().sim.as_mut().unwrap();
    assert_eq!(
        sim.run(Goal::Cycles(1_000_000), Duration::from_secs(600)),
        None
    );
    assert!(sim.slept(0) > slept + 500_000);
    assert!(
        (average(sim) - busy).abs() < 0.5,
        "{busy} to {}",
        average(sim)
    );
    println!(
        "{harts} cores: {busy:.2} to {:.2} cycles each",
        average(sim)
    );
    let way = sim.go_back(Back::Cycles(1_000_000)).unwrap();
    assert_eq!(sim.run(way, Duration::from_secs(600)), None);
    assert!(look(sim) == there);
    for (back, count) in [(Back::Cycles(3000), 3000), (Back::Cycles(1), 1)] {
        let way = sim.go_back(back).unwrap();
        assert_eq!(sim.run(way, Duration::from_secs(600)), None);
        assert!(look(sim) != there);
        assert_eq!(sim.run(Goal::Cycles(count), Duration::from_secs(600)), None);
        assert!(look(sim) == there);
    }
    // Back to where it began, where the console has the boot.
    let way = sim.go_back(Back::Cycles(u64::MAX)).unwrap();
    assert_eq!(sim.run(way, Duration::from_secs(600)), None);
    assert_eq!(sim.cycles(), sim.began);
    assert!(sim.console.contains("Welcome") && sim.console.ends_with("/ # "));

    // To a kernel function that only a command gets to, and on from there.
    sim.send("mkdir /new; echo made$((1 + 1))\n");
    let there = look(sim);
    let start = std::time::Instant::now();
    skip_to(&mut harness, "vfs_mkdir");
    let (now, hart) = (self::sim(&harness), harness.state().hart());
    let decode = now.probe(hart).stage(Stage::Decode);
    assert_eq!(now.program.symbols.at(decode.pc).unwrap(), "vfs_mkdir");
    println!("{harts} cores, vfs_mkdir: {:?}", start.elapsed());
    // Its first argument is a variable of the kernel.
    assert_eq!(now.registers(hart).privilege, 1);
    harness
        .get_by_role_and_label(Role::Button, "Memory")
        .click();
    harness.state_mut().memory.go("a0");
    harness.run();
    assert!(says(&harness, "(nop_mnt_idmap) is at 80"));
    harness.key_press(Key::Space);
    wait(&mut harness, "made2");
    harness.key_press(Key::Space);
    harness.run();
    // And from where the RTL cores have run Linux for a while.
    let sim = harness.state_mut().sim.as_mut().unwrap();
    sim.send("rmdir /new; echo gone$((1 + 1))\n");
    skip_to(&mut harness, "vfs_rmdir");
    harness.key_press(Key::Space);
    wait(&mut harness, "gone2");
    harness.key_press(Key::Space);
    harness.run();
    // The last command was one of the shell's own programs, so there were system calls.
    adds_up(self::sim(&harness));
    // Whatever Linux and OpenSBI have put into the CSRs is explained.
    for hart in 0..harts {
        let now = self::sim(&harness);
        for (&addr, &value) in &now.registers(hart).csrs {
            let csr = csrs::describe(addr).unwrap();
            let described = csr.fields.iter().fold(0, |all, field| all | field.mask());
            assert_eq!(value & !described, 0, "{}", csr.title);
            let meanings = csrs::meanings(now, hart, csr);
            for (field, (value, text)) in csr.fields.iter().zip(meanings) {
                println!(
                    "{hart} {}.{} {value:x}: {text}",
                    csr_name(addr as u32),
                    field.name
                );
                assert!(!text.is_empty());
            }
        }
    }
    let traps: Vec<_> = (0..harts)
        .flat_map(|hart| self::sim(&harness).traps(hart))
        .collect();
    assert!(traps.iter().all(|trap| !trap.why.is_empty()));
    let exits = |why: &str| why == "The program asks the kernel for exit_group, system call 94.";
    assert!(traps.iter().any(|trap| exits(&trap.why)));
    for hart in 0..harts {
        let (count, outdated) = follow_tlbs(self::sim(&harness), hart);
        println!("core {hart}: {outdated} of {count} in the TLBs are outdated");
        // Linux may be late to tell a TLB that a page can do more, but that is rare.
        assert!(count > 0 && outdated * 10 <= count);
    }
    // Back over both skips.
    let sim = harness.state_mut().sim.as_mut().unwrap();
    for _ in 0..2 {
        let way = sim.go_back(Back::Cycles(u64::MAX)).unwrap();
        assert_eq!(sim.run(way, Duration::from_secs(600)), None);
        sim.go_back(Back::Cycles(1)).unwrap();
    }
    // The cores have gone on a little to where the simulator could take over.
    let now = look(sim);
    assert!(now.cycle - there.cycle < 1000);
    assert_eq!(now.console, there.console);
}

/// Pictures of a program after some instructions and then cycles, with something open:
/// VIEWER_ELF, VIEWER_STEPS, VIEWER_CYCLES and VIEWER_VIEW, which is what to click on, with
/// commas between, and where to put them, VIEWER_OUT. VIEWER_AT is for the view of memory,
/// and VIEWER_LINE for that of a line.
/// All that is after it began at VIEWER_FROM or VIEWER_AFTER, got VIEWER_TYPE, skipped to
/// VIEWER_SKIP, took VIEWER_TRAPS traps, of the kind VIEWER_KIND if there is one, and ran to
/// VIEWER_TO. VIEWER_WATCH finds the last change to the named register or memory value.
/// VIEWER_TRACE traces its inputs instead. VIEWER_BREAK clicks a visible source
/// line and runs to it. This needs a GPU or a software Vulkan.
#[test]
#[ignore = "makes pictures, not a test"]
fn pictures() {
    use eframe::egui::Theme;
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let out = var("VIEWER_OUT");
    let steps: u64 = var("VIEWER_STEPS").parse().unwrap();
    let harts = std::env::var("VIEWER_HARTS").map_or(2, |n| n.parse().unwrap());
    let size = std::env::var("VIEWER_WIDTH").map_or(1440.0, |n| n.parse().unwrap());
    for theme in [Theme::Light, Theme::Dark] {
        let config = Config {
            harts,
            ..Config::default()
        };
        // Linux from a directory, or a program.
        let source = match std::env::var("VIEWER_LINUX") {
            Ok(images) => linux(Path::new(&images), harts),
            Err(_) => Source::Elf(var("VIEWER_ELF").into()),
        };
        let place = match (std::env::var("VIEWER_FROM"), std::env::var("VIEWER_AFTER")) {
            (Ok(code), _) => Some(Place::Code(code)),
            (_, Ok(text)) => Some(Place::Text(text)),
            _ => None,
        };
        let mut app = App::new(config, Some(source), place);
        if let Some(mut skip) = app.take_skip() {
            while !skip.run(Duration::from_secs(1)).unwrap() {}
            app.sim = Some(Sim::after(skip).unwrap());
        }
        let mut sim = app.sim.as_mut().expect("the program does not load");
        if let Ok(line) = std::env::var("VIEWER_TYPE") {
            sim.send(&format!("{line}\n"));
        }
        let mut hart = 0;
        if let Ok(to) = std::env::var("VIEWER_SKIP") {
            let mut skip = Skip::onward(sim, &Place::Code(to)).unwrap();
            while !skip.run(Duration::from_secs(1)).unwrap() {}
            hart = skip.harts.current().id;
            let mut next = Sim::after(skip).unwrap();
            next.keep_earlier(Box::new(app.sim.take().unwrap()));
            sim = app.sim.insert(next);
        }
        // As many traps on, of any kind or of the one of this number.
        if let Ok(traps) = std::env::var("VIEWER_TRAPS") {
            let kind = std::env::var("VIEWER_KIND").map(|n| Kind::ALL[n.parse::<usize>().unwrap()]);
            let kinds = kind.map_or(Kinds::ANY, Kinds::only);
            for _ in 0..traps.parse().unwrap() {
                sim.run(Goal::Trap { hart, kinds }, Duration::from_secs(600));
            }
        }
        if let Ok(to) = std::env::var("VIEWER_TO") {
            let goal = Goal::Address {
                hart,
                addr: sim.program.symbols.find(&to).unwrap(),
            };
            sim.run(goal, std::time::Duration::from_secs(600));
        }
        let goal = Goal::instructions(hart, steps.saturating_sub(1));
        if steps > 0 {
            sim.run(goal, std::time::Duration::from_secs(600));
        }
        if let Ok(at) = std::env::var("VIEWER_AT") {
            app.memory.go_to_register(&at);
        }
        if let Ok(at) = std::env::var("VIEWER_LINE") {
            let addr = sim.program.symbols.find_any(&at, |_| None).unwrap();
            let there = Names::of(sim).physical(hart, addr);
            app.line.choose(there.unwrap_or(addr));
        }
        let mut harness = Harness::builder()
            .with_size(vec2(size, 860.0))
            .with_pixels_per_point(2.0)
            .with_theme(theme)
            .wgpu()
            .build_eframe(|_| app);
        if steps > 0 {
            harness.key_press(Key::ArrowDown);
            harness.step();
            while harness.state().is_running() {
                harness.step();
            }
        }
        for _ in 0..std::env::var("VIEWER_CYCLES").map_or(0, |n| n.parse().unwrap()) {
            harness.key_press(Key::ArrowRight);
            harness.run();
        }
        if let Ok(view) = std::env::var("VIEWER_VIEW") {
            for label in view.split(',') {
                // A button rather than a text that says the same.
                (harness.get_all_by_label_contains(label))
                    .min_by_key(|node| NodeT::accesskit_node(node).role() == Role::Label)
                    .unwrap()
                    .click();
                harness.run();
            }
        }
        if let Ok(label) = std::env::var("VIEWER_WATCH") {
            find_last_change(&mut harness, &label);
        }
        if let Ok(label) = std::env::var("VIEWER_TRACE") {
            trace_value(&mut harness, &label);
            if let Ok(node) = std::env::var("VIEWER_NODE") {
                visit_writer(&mut harness, &node);
            }
        }
        if let Ok(line) = std::env::var("VIEWER_BREAK") {
            harness
                .get_all_by_label_contains(&line)
                .next()
                .unwrap()
                .click();
            harness.run();
            harness.get_by_label("Run").click();
            harness.run_steps(6);
            assert!(!harness.state().is_running(), "did not reach {line}");
        }
        let picture = harness.render().unwrap();
        picture
            .save(format!("{out}-{theme:?}.png").to_lowercase())
            .unwrap();
    }
}

/// The bits that a program can change in the simulator, which is as the core is, are the
/// bits that are described, but for those that are always the same.
#[test]
fn describes_the_bits_that_csrs_have() {
    // UXL and SXL, SD that follows FS, and the interrupts that only devices ask for.
    let fixed = |csr| match csr {
        SSTATUS => MSTATUS_UXL_MASK | MSTATUS_SD,
        MSTATUS => MSTATUS_UXL_MASK | MSTATUS_SXL_MASK | MSTATUS_SD,
        MIP => MIP_MSIP | MIP_MTIP | MIP_MEIP,
        MISA => u64::MAX,
        // Parts of a field that are always 0: of modes that there are not, and of addresses.
        STVEC | MTVEC => 2,
        SATP => 7 << SATP_MODE_SHIFT,
        SEPC | MEPC => 1,
        _ => 0,
    };
    let path = write_elf("fields.elf", &SUM);
    let program = Rc::new(Program::load(&Source::Elf(path)).unwrap());
    let sim = Sim::new(program, &Config::default()).unwrap();
    let mut invented = Vec::new();
    for &addr in sim.registers(0).csrs.keys() {
        let name = csr_name(addr as u32);
        let csr = csrs::describe(addr).unwrap_or_else(|| panic!("{name} is not described"));
        let mut described = 0;
        for field in csr.fields {
            assert_eq!(described & field.mask(), 0, "{name}.{}", field.name);
            described |= field.mask();
        }
        let mut hart = SingleHart::new();
        hart.csrs.narrow(IsaSubset::RTL);
        // Without floating point there is no fcsr.
        hart.csrs.write(MSTATUS, MSTATUS_FS_INITIAL).unwrap();
        let (mut on, mut off) = (0, 0);
        let ones = (0..64).map(|bit| 1 << bit);
        // satp takes nothing with a mode that there is not.
        for value in ones.chain([0, u64::MAX, 3 << 11, SATP_MODE_SV39 << 60 | u64::MAX >> 4]) {
            let _ = hart.csrs.write(addr, value);
            let now = hart.csrs.peek(addr).unwrap();
            on |= now;
            off |= !now;
        }
        let changes = on & off;
        let missing = changes & !described;
        assert_eq!(missing, 0, "{name} has {missing:x}, which is not described");
        let extra = described & !changes & !fixed(addr);
        if extra != 0 {
            invented.push(format!("{name} {extra:x}"));
        }
        assert_eq!(sim.registers(0).csr(addr) & !described, 0, "{name}");
    }
    assert_eq!(invented, [""; 0]);
}

#[test]
fn explains_a_csr() {
    let path = write_elf("csrs.elf", &programs::TRAPS);
    let config = Config {
        harts: 2,
        ..Config::default()
    };
    let mut app = App::new(config, Some(Source::Elf(path)), None);
    let faults = Goal::Trap {
        hart: 0,
        kinds: Kinds::only(Kind::PageFault),
    };
    let sim = app.sim.as_mut().unwrap();
    assert_eq!(sim.run(faults, Duration::from_secs(60)), None);
    let (fault, registers) = (sim.traps(0).back().unwrap().clone(), sim.registers(0));
    let mut harness = window(app);
    harness.run();
    harness.get_by_label("CSRs").click();
    harness.run();
    for (csr, says_so) in [
        (SCAUSE, "Load page fault.".to_string()),
        (SCAUSE, "An exception, which an instruction caused.".into()),
        (
            STVAL,
            format!("The address that it is about: {:x}", fault.value),
        ),
        (SEPC, format!("SRET goes to {:x}", fault.pc)),
        (SATP, "Sv39: three levels".into()),
        (
            STVEC,
            format!("Traps to supervisor mode go to {:x}", fault.handler),
        ),
        (SSTATUS, "SRET goes to supervisor mode.".into()),
        (MSTATUS, "Machine interrupt enable".into()),
        (
            MEDELEG,
            "Load page fault: supervisor mode handles it".into(),
        ),
    ] {
        // By its name, its number and its value, of which there may be more than one.
        let name = csr_name(csr as u32);
        for part in 0..3 {
            harness.get_by_label("Last cycles").click();
            harness.run();
            assert!(!says(&harness, &says_so), "{name}");
            let number = harness.get_by_label(&format!("{csr:#05x}")).rect();
            let x = [
                number.left() - 40.0,
                number.center().x,
                number.right() + 40.0,
            ][part];
            // The names are as wide as the longest, and only the text can be clicked.
            let at = match part {
                0 => harness.get_by_label(&name).rect().center(),
                _ => eframe::egui::pos2(x, number.center().y),
            };
            click(&mut harness, at);
            assert!(says(&harness, &says_so), "{name}, {part}: {says_so}");
        }
    }
    assert_eq!(registers.csr(SCAUSE), 13);

    // To the page table that satp has.
    let number = harness
        .get_by_label(&format!("{SATP:#05x}"))
        .rect()
        .center();
    click(&mut harness, number);
    harness.get_by_label("Show in Memory").click();
    harness.run();
    let table = viewer::paging::root(registers.csr(SATP));
    assert!(says(&harness, &format!("{table:x}")));
    assert!(!says(&harness, "Sv39: three levels"));
}

/// Every cycle went to something, and those that finished an instruction are as many.
fn adds_up(sim: &Sim) {
    let now = sim.cycles() - sim.began;
    for hart in 0..sim.config.harts {
        let costs = sim.costs(hart);
        assert_eq!(costs.all(), now);
        assert!(costs.of(Reason::Retired).abs_diff(sim.finished(hart)) <= 1);
        let parts = sim.cost_parts(hart, 0, now, 100);
        let sum = |of: fn(&Part) -> u64| parts.iter().map(of).sum::<u64>();
        assert_eq!(sum(|part| part.costs.all()), now);
        assert_eq!(sum(|part| part.costs.finished), sim.finished(hart));
        assert!(
            parts
                .iter()
                .all(|part| part.costs.all() == part.end - part.start)
        );
    }
}

#[test]
fn shows_what_cycles_went_to() {
    let path = write_elf("costs.elf", &programs::TRAPS);
    for check in [false, true] {
        let config = Config {
            harts: 2,
            check,
            ..Config::default()
        };
        let source = Source::Elf(path.clone());
        let mut harness = window(App::new(config, Some(source), None));
        harness.run();
        harness.get_by_label("Performance").click();
        harness.run();
        harness.get_by_label("Nothing has run yet.");
        let sim = harness.state_mut().sim.as_mut().unwrap();
        let long = Duration::from_secs(60);
        assert_eq!(sim.run(Goal::Cycles(6_000), long), None);
        adds_up(sim);
        let parts =
            |sim: &Sim| [0, 1].map(|hart| format!("{:?}", sim.cost_parts(hart, 0, u64::MAX, 100)));
        let there = parts(sim);
        // The same again after the way back, and nothing of what has not come yet.
        let way = sim.go_back(Back::Cycles(3_333)).unwrap();
        assert_eq!(sim.run(way, long), None);
        adds_up(sim);
        assert_eq!(sim.run(Goal::Cycles(3_333), long), None);
        assert_eq!(parts(sim), there);

        let each = [0, 1].map(|hart| sim.costs(hart).per_instruction().unwrap());
        harness.run();
        for (hart, each) in each.iter().enumerate() {
            harness.get_by_label(&format!("Core {hart}: {each:.2} on average"));
        }
        harness.get_by_label("Where the cycles of core 0 went");
        harness.get_by_label("Wrong branch guesses");
        // The mouse on each graph says more of the cycles there.
        for heading in ["Cycles per instruction", "Where the cycles of core 0 went"] {
            assert!(!says(&harness, "Cycles 3"));
            let at = harness.get_by_label(heading).rect().left_bottom() + vec2(480.0, 60.0);
            harness.hover_at(at);
            harness.run_steps(60);
            assert!(says(&harness, " to "), "{heading}");
            harness.hover_at(eframe::egui::pos2(5.0, 5.0));
            harness.run_steps(60);
        }
        // The shares are those of the cycles that the graphs show.
        let shares = |harness: &Harness<'_, App>| {
            let labels = harness.query_all_by_label_contains("%");
            let texts = labels.filter_map(|node| NodeT::accesskit_node(&node).value());
            texts.collect::<Vec<_>>()
        };
        let all = shares(&harness);
        assert!(all.len() >= 9, "{all:?}");
        let heading = harness.get_by_label("Cycles per instruction").rect();
        let at = heading.left_bottom() + vec2(100.0, 60.0);
        harness.hover_at(at);
        harness.run_steps(5);
        harness.event(Event::Zoom(4.0));
        harness.run_steps(60);
        assert_ne!(shares(&harness), all);
        // A frame of the test takes 0.25 s: too long for a double-click otherwise.
        let options = |options: &mut eframe::egui::Options| {
            options.input_options.max_double_click_delay = 1.0;
        };
        harness.ctx.options_mut(options);
        for pressed in [true, false, true, false] {
            harness.event(Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            harness.step();
        }
        harness.hover_at(eframe::egui::pos2(5.0, 5.0));
        harness.run_steps(60);
        assert_eq!(shares(&harness), all);
    }
}

#[test]
fn source_without_debug_info_shows_the_instructions() {
    let elf = Source::Elf(write_elf("source.elf", &SUM));
    let mut harness = window(App::new(Config::default(), Some(elf), None));
    harness.run();
    harness.get_by_label("Source").click();
    harness.run();
    harness.get_by_label_contains("No line information");
    harness.get_by_label_contains("80000000  auipc");
    let sim = harness.state_mut().sim.as_mut().unwrap();
    sim.run(Goal::instructions(0, 6), Duration::MAX);
    harness.run();
    harness.get_by_label("80000000");
    harness.get_by_label("80000004");
}

/// `make viewer-tests` builds tests/debug/target.S with line information. Both cores
/// run its loop, but do not reach the same instructions at the same time.
#[test]
fn source_follows_both_cores_and_goes_back() {
    let Ok(elf) = std::env::var("VIEWER_DEBUG_ELF") else {
        return;
    };
    let config = Config {
        harts: 2,
        ..Config::default()
    };
    let mut harness = window(App::new(config, Some(Source::Elf(elf.into())), None));
    harness.run();
    harness.get_by_label("Source").click();
    harness.run();
    let source = include_str!("../../tests/debug/target.S");
    let location = |code: &str| {
        let line = source.lines().position(|s| s.trim() == code).unwrap() + 1;
        format!("target.S:{line}")
    };
    let start = location("csrr  s0, mhartid");
    harness.get_by_label(&start);

    let work = location("slli  a0, a0, 1");
    for hart in [0, 1] {
        let sim = harness.state_mut().sim.as_mut().unwrap();
        let addr = sim.program.symbols.find("work").unwrap();
        assert_eq!(
            sim.run(Goal::Address { hart, addr }, Duration::from_secs(1)),
            None
        );
        assert_eq!(sim.probe(hart).stage(Stage::Commit).pc, addr);
        harness.run();
        let mut panes: Vec<_> = harness.get_all_by_label_contains("target.S:").collect();
        panes.sort_by(|a, b| a.rect().left().total_cmp(&b.rect().left()));
        assert_eq!(panes.len(), 2);
        assert_eq!(panes[hart].rect(), harness.get_by_label(&work).rect());
        assert!(says(&harness, "slli  a0, a0, 1"));
    }
    // Selecting the other pane changes the pipeline above it.
    harness.get_all_by_label("Core 1").last().unwrap().click();
    harness.run();
    assert_eq!(harness.state().hart(), 1);

    let sim = harness.state_mut().sim.as_mut().unwrap();
    let back = sim.go_back(Back::Cycles(u64::MAX)).unwrap();
    sim.run(back, Duration::MAX);
    harness.run();
    harness.get_by_label(&start);
    assert!(harness.query_by_label(&work).is_none());
}

fn last_change(sim: &mut Sim, watch: Watch, previous: bool) -> Option<Change> {
    let mut search = Search::new(sim, watch, previous).unwrap();
    while !search.advance(sim, Duration::from_millis(5)).unwrap() {}
    if let Some(change) = search.change() {
        assert_eq!(sim.cycles(), change.cycle);
    }
    search.change()
}

#[test]
fn goes_back_to_register_changes() {
    let path = write_elf("changes.elf", &SUM);
    for config in [
        Config::default(),
        Config {
            check: true,
            ..Config::default()
        },
        Config {
            caches: false,
            ..Config::default()
        },
    ] {
        let program = Program::load(&Source::Elf(path.clone())).unwrap();
        let mut sim = Sim::new(Rc::new(program), &config).unwrap();
        sim.run(Goal::Forever, Duration::from_secs(1));
        let end = look(&sim);
        assert_eq!(end.ended, Some(Ended::Passed));
        let watch = Watch::Integer { hart: 0, reg: 12 };
        for (before, after) in [(11, 18), (5, 11), (0, 5)] {
            let change = last_change(&mut sim, watch, after != 18).unwrap();
            assert_eq!((change.before, change.after), (before, after));
            assert_eq!(sim.before(0).x[12], before);
            assert_eq!(sim.registers(0).x[12], after);
            assert_eq!(sim.probe(0).stage(Stage::Write).pc, BASE + 20);
        }
        let first = look(&sim);
        assert_eq!(last_change(&mut sim, watch, true), None);
        assert!(first == look(&sim));
        sim.run(Goal::Forever, Duration::from_secs(1));
        assert!(look(&sim) == end);
        // The store which ended the program is itself a possible answer.
        let tohost = Watch::Memory {
            pa: BASE + 0x58,
            size: 8,
        };
        let change = last_change(&mut sim, tohost, false).unwrap();
        assert_eq!((change.cycle, change.after), (end.cycle, 1));
        assert!(look(&sim) == end);
    }
}

#[test]
fn goes_back_to_a_float_change() {
    let path = write_elf(
        "float-change.elf",
        &[
            0x0000_22b7,
            0x3002_a073, // enable floating point
            0xfff0_0313,
            0xf203_0553,
            0xf203_0553, // move -1 to fa0 twice
            0x0000_006f,
        ],
    );
    let mut sim = load(&path);
    sim.run(Goal::Cycles(200), Duration::MAX);
    let watch = Watch::Float { hart: 0, reg: 10 };
    // The trace follows the second writer even though only the first changed fa0.
    let mut trace = Trace::new(&sim, watch).unwrap();
    finish_trace(&mut trace, &mut sim);
    assert_eq!(trace.nodes[0].writer.unwrap().pc, BASE + 16);
    let source = &trace.nodes[trace.nodes[0].inputs[0]];
    assert_eq!(source.watch, Watch::Integer { hart: 0, reg: 6 });
    assert_eq!(source.writer.unwrap().pc, BASE + 8);
    let change = last_change(&mut sim, watch, false).unwrap();
    assert_eq!(change.after, u64::MAX);
    assert_eq!(sim.probe(0).stage(Stage::Write).pc, BASE + 12);
}

const STORES: [u32; 9] = [
    0xf140_22f3,
    0x0002_8e63, // core 0 goes to the loop
    0x0000_0517,
    0x0050_0313, // a0 = BASE + 8, t1 = 5
    0x0265_0ca3,
    0x0265_0ca3, // store 5 at BASE + 65, twice
    0x0265_0d23,
    0x0205_0ca3, // store 5 next to it, then clear it
    0x0000_006f, // loop
];

#[test]
fn goes_back_to_the_core_that_changed_a_byte() {
    let elf = Source::Elf(write_elf("byte-changes.elf", &STORES));
    let config = Config {
        harts: 2,
        ..Config::default()
    };
    let mut sim = Sim::new(Rc::new(Program::load(&elf).unwrap()), &config).unwrap();
    sim.run(Goal::Cycles(12_345), Duration::MAX);
    let end = look(&sim);
    let watch = Watch::Memory {
        pa: BASE + 65,
        size: 1,
    };
    let mut search = Search::new(&sim, watch, false).unwrap();
    assert!(!search.advance(&mut sim, Duration::ZERO).unwrap());
    search.cancel();
    assert!(search.advance(&mut sim, Duration::MAX).unwrap());
    assert!(look(&sim) == end);

    let change = last_change(&mut sim, watch, false).unwrap();
    assert_eq!((change.hart, change.before, change.after), (1, 5, 0));
    assert_eq!(sim.probe(1).stage(Stage::Commit).pc, BASE + 28);
    let change = last_change(&mut sim, watch, true).unwrap();
    assert_eq!((change.hart, change.before, change.after), (1, 0, 5));
    assert_eq!(sim.probe(1).stage(Stage::Commit).pc, BASE + 16);
    sim.run(Goal::ToCycle(end.cycle), Duration::MAX);
    assert!(look(&sim) == end);
}

/// Waits until what a button has begun is over.
fn settle(harness: &mut Harness<'_, App>) {
    harness.step();
    let start = std::time::Instant::now();
    while harness.state().is_running() {
        harness.step();
        assert!(start.elapsed().as_secs() < 60);
    }
    harness.run();
}

/// Counts in memory for ever.
const COUNTS: [u32; 5] = [
    0x0000_0517, // auipc a0,0
    0x0405_2583, // loop: lw a1,64(a0)
    0x0015_8593, // addi a1,a1,1
    0x04b5_2023, // sw a1,64(a0)
    0xff5f_f06f, // j loop
];

/// Both cores store to one line, again and again. The view follows it from change to change
/// and back, and says why each came.
#[test]
fn follows_a_line_between_the_cores() {
    let path = write_elf("line.elf", &COUNTS);
    let config = Config {
        harts: 2,
        ..Config::default()
    };
    let mut harness = window(App::new(config, Some(Source::Elf(path)), None));
    harness.run();
    let states = |sim: &Sim| -> Vec<LineState> {
        let holds = |hart: usize| {
            let mut lines = sim.contents().harts[hart].caches[1].iter().flatten();
            let found = lines.find(|l| l.is_valid() && l.addr == BASE + 64);
            found.map_or(LineState::Invalid, |l| l.state())
        };
        (0..2).map(holds).collect()
    };
    let press = |harness: &mut Harness<'_, App>, label: &str| {
        harness.get_by_label(label).click();
        settle(harness);
    };
    press(&mut harness, "Line between cores");
    assert!(says(&harness, "No core has taken a line from the other yet"));
    harness.state_mut().line.choose(BASE + 65);
    harness.run();
    assert!(says(&harness, "80000040 to 8000007f"));

    let mut way = vec![(sim(&harness).cycles(), states(sim(&harness)))];
    for _ in 0..12 {
        press(&mut harness, "Next change");
        let now = (sim(&harness).cycles(), states(sim(&harness)));
        let before = way.last().unwrap();
        assert!(now.0 > before.0 && now.1 != before.1, "{now:?} after {before:?}");
        way.push(now);
    }
    assert!(says(&harness, "has it modified, so it sends the line and keeps it as shared."));
    assert!(says(&harness, "sw a1,64(a0)"));
    let all: Vec<_> = sim(&harness).lines().of(BASE + 64).cloned().collect();
    let end = sim(&harness).cycles();
    for there in way.iter().rev().skip(1).take(10) {
        press(&mut harness, "Previous change");
        assert_eq!((sim(&harness).cycles(), states(sim(&harness))), *there);
    }
    while sim(&harness).cycles() < end {
        press(&mut harness, "Next change");
    }
    assert!(sim(&harness).lines().of(BASE + 64).eq(&all));

    // A click on what happened goes back to it.
    let rows = harness.query_all_by_label_contains("gives it up.");
    // Not the first, of which only the end may be in view.
    let mut at: Vec<_> = rows.map(|row| row.rect().center()).collect();
    at.sort_by(|a, b| a.y.total_cmp(&b.y));
    click(&mut harness, at[1]);
    settle(&mut harness);
    let now = (sim(&harness).cycles(), states(sim(&harness)));
    assert!(now.0 < end && way.contains(&now), "{now:?} of {way:?}");

    press(&mut harness, "Choose a line");
    harness.get_by_role_and_label(Role::Link, "80000040").click();
    harness.run();
    assert!(says(&harness, "80000040 to 8000007f"));
}

fn find_last_change(harness: &mut Harness<'_, App>, label: &str) {
    harness.get_by_label(label).click_secondary();
    harness.run();
    harness.get_by_label("Find last change").click();
    harness.run();
}

#[test]
fn finds_the_writer_from_the_register_and_memory_panels() {
    let elf = Source::Elf(write_elf("watch-reg.elf", &SUM));
    let mut harness = window(App::new(Config::default(), Some(elf), None));
    harness
        .state_mut()
        .sim
        .as_mut()
        .unwrap()
        .run(Goal::Forever, Duration::from_secs(1));
    harness.run();
    find_last_change(&mut harness, "a2");
    harness.get_by_label("000000000000000b → 0000000000000012");
    harness.get_by_label("80000014  add a2,a2,a3");
    harness.get_by_label("Previous change").click();
    harness.run();
    harness.get_by_label("0000000000000005 → 000000000000000b");
    for _ in 0..2 {
        harness.get_by_label("Previous change").click();
        harness.run();
    }
    harness.get_by_label("No earlier change in this RTL run.");
    harness.get_by_label("0000000000000000 → 0000000000000005");
    harness.get_by_label("80000014  add a2,a2,a3");
    assert_eq!(sim(&harness).before(0).x[12], 0);
    harness.key_press(Key::ArrowRight);
    harness.run();
    assert!(!says(&harness, "No earlier change"));

    let config = Config {
        harts: 2,
        ..Config::default()
    };
    let elf = Source::Elf(write_elf("watch-ram.elf", &STORES));
    let mut harness = window(App::new(config, Some(elf), None));
    harness
        .state_mut()
        .sim
        .as_mut()
        .unwrap()
        .run(Goal::Cycles(200), Duration::MAX);
    harness.state_mut().memory.go("80000040");
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Memory")
        .click();
    harness.run();
    find_last_change(&mut harness, "0000000000050000");
    assert_eq!(harness.state().hart(), 1);
    harness.get_by_label("Physical 80000040 · 8 bytes");
    harness.get_by_label("0000000000050500 → 0000000000050000");
    assert!(says(&harness, "Core 1 · 8000001c"));
    harness.get_by_label("Previous change").click();
    harness.run();
    assert!(says(&harness, "Core 1 · 80000018"));
}

#[test]
fn finds_the_store_through_a_virtual_address() {
    let elf = Source::Elf(write_elf("watch-paged.elf", &PAGED));
    let mut harness = window(App::new(Config::default(), Some(elf), None));
    harness
        .state_mut()
        .sim
        .as_mut()
        .unwrap()
        .run(Goal::instructions(0, 25), Duration::MAX);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Memory")
        .click();
    harness.run();
    assert!(says(&harness, "11000 is at 80011000"));
    // a0 has the same value in the register pane.
    harness.get_by_label("Floating point").click();
    harness.run();
    find_last_change(&mut harness, "0000000000000061");
    harness.get_by_label("Physical 80011008 · 8 bytes");
    assert_eq!(sim(&harness).probe(0).stage(Stage::Commit).pc, BASE + 68);
}

#[test]
fn searches_only_since_the_last_skip() {
    let elf = Source::Elf(write_elf("watch-skip.elf", &SUM));
    let mut harness = window(App::new(Config::default(), Some(elf), None));
    harness.run();
    skip_to(&mut harness, "80000014");
    skip_to(&mut harness, "80000014");
    let sim = harness.state_mut().sim.as_mut().unwrap();
    assert_eq!(sim.registers(0).x[12], 5);
    sim.run(Goal::instructions(0, 2), Duration::MAX);
    let watch = Watch::Integer { hart: 0, reg: 12 };
    let change = last_change(sim, watch, false).unwrap();
    assert_eq!((change.before, change.after), (5, 11));
    let mut trace = Trace::new(sim, watch).unwrap();
    finish_trace(&mut trace, sim);
    let input = &trace.nodes[trace.nodes[0].inputs[0]];
    assert_eq!(input.value, 5);
    assert_eq!(input.note, Some("At start of RTL run"));
    assert_eq!(last_change(sim, watch, true), None);
    assert_eq!(sim.cycles(), change.cycle);
}

// Core 1 stores 40 twice. Core 0 waits, reads the byte, adds two and overwrites
// it in RAM. Tracing the sum must find the second store, even though it changed
// nothing, and must ignore the store after the load.
const SHARED_SUM: [u32; 16] = [
    0xf140_22f3, // csrr t0,mhartid
    0x0000_0517, // auipc a0,0
    0x0002_8a63, // beqz t0,reader
    0x0280_0313, // li t1,40
    0x0265_0e23, // sb t1,60(a0)
    0x0265_0e23, // sb t1,60(a0)
    0x0000_006f, // j .
    0x2000_0393, // reader: li t2,512
    0xfff3_8393, // addi t2,t2,-1
    0xfe03_9ee3, // bnez t2,-4
    0x03c5_4503, // lbu a0,60(a0)
    0x0020_0593, // li a1,2
    0x00b5_0633, // add a2,a0,a1
    0x0000_0e17, // auipc t3,0
    0x000e_0623, // sb zero,12(t3)
    0x0000_006f, // j .
];

fn finish_trace(trace: &mut Trace, sim: &mut Sim) {
    while !trace.advance(sim, Duration::from_millis(5)).unwrap() {}
}

#[test]
fn traces_the_value_a_load_actually_read() {
    let elf = Source::Elf(write_elf("shared-sum.elf", &SHARED_SUM));
    let config = Config {
        harts: 2,
        ..Config::default()
    };
    let mut sim = Sim::new(Rc::new(Program::load(&elf).unwrap()), &config).unwrap();
    sim.run(Goal::Cycles(12_345), Duration::MAX);
    let origin = look(&sim);
    assert_eq!(sim.registers(0).x[12], 42);
    let mut byte = [1];
    assert!(sim.read_ram(BASE + 64, &mut byte));
    assert_eq!(byte, [0]);
    let mut trace = Trace::new(&sim, Watch::Integer { hart: 0, reg: 12 }).unwrap();
    finish_trace(&mut trace, &mut sim);
    assert!(look(&sim) == origin);
    let root = &trace.nodes[0];
    assert_eq!(root.value, 42);
    assert_eq!(root.writer.unwrap().pc, BASE + 48);
    let inputs: Vec<_> = root.inputs.iter().map(|&i| trace.nodes[i].value).collect();
    assert_eq!(inputs, [40, 2], "{:#?}", trace.nodes);
    let load = &trace.nodes[root.inputs[0]];
    assert_eq!(load.writer.unwrap().pc, BASE + 40);
    let store = load.inputs[0];
    assert_eq!(
        trace.nodes[store].watch,
        Watch::Memory {
            pa: BASE + 64,
            size: 1
        }
    );
    let writer = trace.nodes[store].writer.unwrap();
    assert_eq!((writer.hart, writer.pc), (1, BASE + 20));
    assert_eq!(trace.nodes[load.inputs[1]].value, BASE + 4);
    let data = trace.nodes[store].inputs[1];
    assert_eq!(trace.nodes[data].value, 40);
    assert_eq!(trace.nodes[data].writer.unwrap().pc, BASE + 12);
    for i in [store, 0, data] {
        trace.jump(Some(i));
        finish_trace(&mut trace, &mut sim);
        let at = trace.nodes[i].writer.unwrap();
        assert_eq!(sim.cycles(), at.cycle);
        assert_eq!(sim.timeline(at.hart).at(at.stage).unwrap().pc, at.pc);
    }
    trace.jump(None);
    finish_trace(&mut trace, &mut sim);
    assert!(look(&sim) == origin);
}

fn finish_replay(harness: &mut Harness<'_, App>) {
    harness.step();
    while harness.state().is_running() {
        harness.step();
    }
    harness.run_steps(32);
}

fn trace_value(harness: &mut Harness<'_, App>, label: &str) {
    harness.get_by_label(label).click_secondary();
    harness.run();
    harness.get_by_label("Trace value").click();
    finish_replay(harness);
}

fn visit_writer(harness: &mut Harness<'_, App>, label: &str) {
    harness.get_by_label_contains(label).click();
    finish_replay(harness);
}

#[test]
fn visits_a_value_trace_across_the_cores() {
    let elf = Source::Elf(write_elf("trace-window.elf", &SHARED_SUM));
    let config = Config {
        harts: 2,
        ..Config::default()
    };
    let mut harness = window(App::new(config, Some(elf), None));
    let sim = harness.state_mut().sim.as_mut().unwrap();
    sim.run(Goal::Cycles(2700), Duration::MAX);
    let origin = look(sim);
    harness.run();
    trace_value(&mut harness, "a2");
    harness.get_by_label("Value trace");
    assert!(says(&harness, "a2 = 0x2a"));
    assert!(says(&harness, "a1 = 0x2"));
    visit_writer(&mut harness, "[80000040] 1 B = 0x28");
    assert_eq!(harness.state().hart(), 1);
    harness.get_by_label("80000014  sb t1,60(a0)");
    visit_writer(&mut harness, "a2 = 0x2a");
    assert_eq!(harness.state().hart(), 0);
    harness.get_by_label("80000030  add a2,a0,a1");
    visit_writer(&mut harness, "Back to cycle 2700");
    assert!(look(self::sim(&harness)) == origin);
    harness.get_by_label("Close trace").click();
    harness.run();
    harness.get_by_label("Registers");
}

#[test]
fn traces_individual_bytes_and_both_halves_of_a_load() {
    let elf = Source::Elf(write_elf(
        "trace-split.elf",
        &[
            0x0000_0517, // auipc a0,0
            0x02a0_0313, // li t1,42
            0x0465_00a3, // sb t1,65(a0)
            0x0465_0423, // sb t1,72(a0)
            0x0415_3603, // ld a2,65(a0)
            0x0000_006f,
        ],
    ));
    for config in [
        Config::default(),
        Config {
            check: true,
            ..Config::default()
        },
        Config {
            caches: false,
            ..Config::default()
        },
    ] {
        let mut sim = Sim::new(Rc::new(Program::load(&elf).unwrap()), &config).unwrap();
        sim.run(Goal::Cycles(500), Duration::MAX);
        let mut trace = Trace::new(&sim, Watch::Integer { hart: 0, reg: 12 }).unwrap();
        finish_trace(&mut trace, &mut sim);
        let root = &trace.nodes[0];
        assert_eq!(root.value, 42 | (42 << 56));
        let low = &trace.nodes[root.inputs[0]];
        let high = &trace.nodes[root.inputs[1]];
        assert_eq!(
            low.watch,
            Watch::Memory {
                pa: BASE + 65,
                size: 7
            }
        );
        assert_eq!(low.value, 42);
        assert_eq!(trace.nodes[low.inputs[0]].writer.unwrap().pc, BASE + 8);
        assert_eq!(trace.nodes[low.inputs[1]].note, Some("At start of RTL run"));
        assert_eq!(
            high.watch,
            Watch::Memory {
                pa: BASE + 72,
                size: 1
            }
        );
        assert_eq!(high.value, 42);
        assert_eq!(high.writer.unwrap().pc, BASE + 12);
    }
}

#[test]
fn traces_a_memory_cell_and_cancels_replay() {
    let elf = Source::Elf(write_elf("trace-ram.elf", &STORES));
    let config = Config {
        harts: 2,
        ..Config::default()
    };
    let mut sim = Sim::new(Rc::new(Program::load(&elf).unwrap()), &config).unwrap();
    sim.run(Goal::Cycles(2100), Duration::MAX);
    let origin = look(&sim);
    let watch = Watch::Memory {
        pa: BASE + 64,
        size: 8,
    };
    let mut trace = Trace::new(&sim, watch).unwrap();
    assert!(!trace.advance(&mut sim, Duration::ZERO).unwrap());
    assert!(sim.cycles() < origin.cycle);
    trace.cancel();
    finish_trace(&mut trace, &mut sim);
    assert!(look(&sim) == origin);

    let mut trace = Trace::new(&sim, watch).unwrap();
    finish_trace(&mut trace, &mut sim);
    let parts: Vec<_> = trace.nodes[0]
        .inputs
        .iter()
        .map(|&i| {
            let n = &trace.nodes[i];
            (n.value, n.writer.map(|w| w.pc))
        })
        .collect();
    assert_eq!(
        parts,
        [
            (0, None),
            (0, Some(BASE + 28)),
            (5, Some(BASE + 24)),
            (0, None)
        ]
    );
}

#[test]
fn a_source_breakpoint_stops_each_core_once_per_line() {
    let Ok(elf) = std::env::var("VIEWER_DEBUG_ELF") else {
        return;
    };
    let config = Config {
        harts: 2,
        ..Config::default()
    };
    let mut harness = window(App::new(config, Some(Source::Elf(elf.into())), None));
    harness.run();
    harness.get_by_label("Source").click();
    harness.run();
    harness.get_by_label_contains(".globl _start").click();
    harness.run();
    assert!(says(&harness, "No instruction at target.S:"));
    // la expands to two instructions. Continue must reach the other core.
    harness.get_by_label_contains("la    sp, stacks").click();
    harness.run();
    harness.get_by_label("Breakpoints (1)");
    harness.get_by_label("Restart").click();
    harness.run();
    let mut seen = [false; 2];
    for _ in 0..2 {
        harness.get_by_label("Run").click();
        harness.run_steps(6);
        assert!(!harness.state().is_running());
        let hart = harness.state().hart();
        assert!(says(
            &harness,
            &format!("Breakpoint · Core {hart} · target.S:")
        ));
        let sim = sim(&harness);
        let start = sim.program.symbols.find("_start").unwrap();
        assert_eq!(sim.probe(hart).stage(Stage::Commit).pc, start + 4);
        seen[hart] = true;
    }
    assert_eq!(seen, [true, true]);
    harness
        .get_all_by_label_contains("la    sp, stacks")
        .last()
        .unwrap()
        .click();
    harness.run();
    assert!(!says(&harness, "Breakpoints ("));
}

#[test]
fn assembly_breakpoints_work_without_line_tables() {
    let elf = Source::Elf(write_elf("breakpoints.elf", &SUM));
    let mut harness = window(App::new(Config::default(), Some(elf), None));
    harness.run();
    harness.get_by_label("Source").click();
    harness.run();
    harness.get_all_by_label("80000000").last().unwrap().click();
    harness.run();
    harness.get_by_label("Breakpoints (1)");
    harness.get_by_label("Run").click();
    harness.run();
    assert!(says(&harness, "Breakpoint · Core 0 · 80000000"));
    assert_eq!(sim(&harness).probe(0).stage(Stage::Commit).pc, BASE);
    harness.get_by_label("Breakpoints (1)").click();
    harness.run();
    harness.get_by_label("Clear all").click();
    harness.run();
    assert!(!says(&harness, "Breakpoints ("));
    harness.get_by_label("Run").click();
    harness.run();
    assert_eq!(sim(&harness).ended, Some(Ended::Passed));
}

#[test]
fn os_inspection_without_kernel_symbols() {
    let path = write_elf("no-kernel.elf", &SUM);
    let mut harness = window(App::new(Config::default(), Some(Source::Elf(path)), None));
    harness.run();
    harness.get_by_label("OS inspection").click();
    harness.run();
    harness.get_by_label_contains("OS inspection needs a microkernel ELF");
}

#[test]
#[ignore = "make kernel-simulated first"]
fn inspects_the_microkernel() {
    let config = Config {
        harts: 2,
        ..Config::default()
    };
    let source = Source::Elf("../target/kernel-simulated.elf".into());
    let place = Place::Text("by way of the console server".into());
    let mut app = App::new(config, Some(source), Some(place));
    let mut skip = app.take_skip().unwrap();
    assert!(skip.run(Duration::from_secs(10)).unwrap());
    let mut sim = Sim::after(skip).unwrap();
    sim.run(Goal::Cycles(20_000), Duration::MAX);
    app.sim = Some(sim);
    let mut harness = window(app);
    harness.run();
    for (tab, heading) in [
        ("OS inspection", "Core / wait object"),
        ("Address spaces", "Physical memory capabilities"),
        ("Capabilities", "Holder [slot]"),
        ("IPC", "Waiting callers"),
        ("Scheduler", "Decision"),
        ("Memory tags and allocations", "Memory tagging is off"),
    ] {
        harness.get_by_label(tab).click();
        harness.run();
        harness.get_by_label_contains(heading);
    }
}

#[test]
#[ignore = "make kernel-simulated first"]
fn source_explorer_inspects_the_microkernel() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("source-breaks-{}.json", std::process::id()));
    let open = || {
        let mut app = App::new(Config::default(), None, None);
        app.breakpoint_file(path.clone());
        app.open(Source::Elf("../target/kernel-simulated.elf".into()), None);
        let mut harness = window(app);
        harness.run();
        harness.get_by_label("Source").click();
        harness.run();
        harness.get_by_label("Expand source").click();
        harness.run();
        harness
    };
    let mut harness = open();
    for (file, line) in [
        ("syscall.rs", "thread.context.pc.set(pc + 4)"),
        ("trap.rs", "let external = usize::from"),
    ] {
        harness.get_by_label_contains(file).click();
        harness.run();
        harness.get_by_label_contains(line).click();
        harness.run();
    }
    harness.get_by_label("Breakpoints (2)");
    // The file appears both in the explorer and as a tab.
    let tabs: Vec<_> = harness.get_all_by_label_contains("syscall.rs").collect();
    assert_eq!(tabs.len(), 2);
    tabs.last().unwrap().click();
    harness.run();
    harness.get_by_label_contains("thread.context.pc.set(pc + 4)");
    harness.get_all_by_label("×").next().unwrap().click();
    harness.run();
    harness.get_by_label_contains("let external = usize::from");
    harness.get_by_label("Breakpoints (2)");
    drop(harness);

    let mut harness = open();
    harness.get_by_label("Breakpoints (2)").click();
    harness.run();
    harness.get_by_label_contains("syscall.rs:").click();
    harness.run();
    harness
        .get_by_label_contains("thread.context.pc.set(pc + 4)")
        .click();
    harness.run();
    harness.get_by_label("Breakpoints (1)");
    drop(harness);

    let mut harness = open();
    harness.get_by_label("Breakpoints (1)").click();
    harness.run();
    harness.get_by_label_contains("trap.rs:");
    harness.get_by_label("Clear all").click();
    harness.run();
    drop(harness);
    assert!(!says(&open(), "Breakpoints ("));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn source_tabs_and_saved_breakpoints_follow_the_program() {
    let Ok(elf) = std::env::var("VIEWER_DEBUG_ELF") else {
        return;
    };
    let debug = Source::Elf(elf.into());
    let raw = Source::Elf(write_elf("raw-stops.elf", &SUM));
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("program-breaks-{}.json", std::process::id()));
    let open = |source| {
        let mut app = App::new(Config::default(), None, None);
        app.breakpoint_file(path.clone());
        app.open(source, None);
        let mut harness = window(app);
        harness.run();
        harness.get_by_label("Source").click();
        harness.run();
        harness
    };
    let mut harness = open(debug.clone());
    harness.get_by_label("Expand source").click();
    harness.run();
    harness.get_by_label_contains("target.S:").click();
    harness.run();
    harness.get_by_label_contains("la    sp, stacks").click();
    harness.run();
    let search = harness
        .get_all_by_role(Role::TextInput)
        .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap();
    search.focus();
    harness.run();
    harness.event(Event::Text(":37".into()));
    harness.run();
    harness.get_by_label("Next").click();
    harness.run();
    assert!(says(&harness, "Line 37 /"));
    assert!(says(&harness, "slli  a0, a0, 1"));
    harness.get_by_label("Restart").click();
    harness.run();
    harness.get_by_label("×");
    harness.get_by_label("Breakpoints (1)");
    harness.state_mut().open(raw.clone(), None);
    harness.run();
    assert!(!says(&harness, "Breakpoints ("));
    harness.get_all_by_label("80000000").last().unwrap().click();
    harness.run();
    harness.get_by_label("Breakpoints (1)");
    drop(harness);

    let mut harness = open(debug);
    harness.get_by_label("Breakpoints (1)");
    harness.get_by_label("Run").click();
    harness.run();
    assert!(says(&harness, "Breakpoint · Core 0 · target.S:"));
    assert_eq!(sim(&harness).probe(0).stage(Stage::Commit).pc, BASE + 4);
    let mut harness = open(raw);
    harness.get_by_label("Run").click();
    harness.run();
    assert!(says(&harness, "Breakpoint · Core 0 · 80000000"));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn source_steps_stop_at_calls_and_return_to_the_caller() {
    let Ok(elf) = std::env::var("VIEWER_DEBUG_ELF") else {
        return;
    };
    let mut harness = window(App::new(
        Config::default(),
        Some(Source::Elf(elf.into())),
        None,
    ));
    harness.run();
    harness.get_by_label("Source").click();
    harness.run();
    harness.get_by_label("Expand source").click();
    harness.run();
    let work = sim(&harness).program.symbols.find("work").unwrap();
    let call = sim(&harness).program.symbols.find("loop").unwrap() + 12;
    let pc = |h: &Harness<'_, App>| sim(h).probe(0).stage(Stage::Commit).pc;
    // The call takes two instructions. A temporary stop leaves no breakpoint.
    harness
        .get_by_label_contains("call  work")
        .click_secondary();
    harness.run();
    harness.get_by_label("Run to cursor").click();
    harness.run();
    assert_eq!(pc(&harness), call);
    assert!(!says(&harness, "Breakpoints ("));
    harness.get_by_label("Step into").click();
    harness.run();
    assert_eq!(pc(&harness), work);
    harness.get_by_label_contains("#1   loop").click();
    harness.run();
    harness.get_by_label("Frame #1");
    harness.get_by_label("Step out").click();
    harness.run();
    assert_eq!(pc(&harness), call + 8);
    harness.get_by_label("Frame #0");
    harness.state_mut().sim.as_mut().unwrap().run(
        Goal::Address {
            hart: 0,
            addr: call,
        },
        Duration::from_secs(1),
    );
    harness.run();
    harness.key_press(Key::F10);
    harness.run();
    assert_eq!(pc(&harness), call + 8);
    // A permanent breakpoint in the callee takes priority over stepping over.
    harness.state_mut().sim.as_mut().unwrap().run(
        Goal::Address {
            hart: 0,
            addr: call,
        },
        Duration::from_secs(1),
    );
    harness.run();
    harness.get_by_label_contains("slli  a0, a0, 1").click();
    harness.run();
    harness.get_by_label("Step over").click();
    harness.run();
    assert_eq!(pc(&harness), work);
    assert!(says(&harness, "Breakpoint · Core 0"));
}

#[test]
#[ignore = "make kernel-simulated first"]
fn debugger_inspects_the_microkernel() {
    let config = Config {
        harts: 2,
        ..Config::default()
    };
    let source = Source::Elf("../target/kernel-simulated.elf".into());
    let place = Place::Text("by way of the console server".into());
    let mut app = App::new(config, Some(source), Some(place));
    let mut skip = app.take_skip().unwrap();
    assert!(skip.run(Duration::from_secs(10)).unwrap());
    let mut machine = Sim::after(skip).unwrap();
    let addr = machine
        .program
        .symbols
        .find("<capability::thread::Queue>::push")
        .unwrap();
    assert_eq!(
        machine.run(Goal::Address { hart: 0, addr }, Duration::from_secs(2)),
        None
    );
    let queue = machine.registers(0).x[10];
    let thread = machine.registers(0).x[11];
    let ra = machine.registers(0).x[1];
    app.sim = Some(machine);
    let mut harness = window(app);
    harness.run();
    harness.get_by_label("Source").click();
    harness.run();
    harness.get_by_label("Expand source").click();
    harness.run();
    // The first load belongs to an inlined replace. Walk back out of its
    // inline frames, staying within push, before returning to its caller.
    for _ in 0..4 {
        if says(&harness, "#0   push") {
            break;
        }
        harness.get_by_label_contains("#0   ");
        harness.get_by_label("Step out").click();
        harness.run();
    }
    harness.get_by_label_contains("#0   push");
    harness.get_by_label("Arguments");
    harness.get_by_label(&format!("0x{queue:x}"));
    harness.get_by_label(&format!("0x{thread:x}"));
    harness.get_by_label_contains("#1   end_turn").click();
    harness.run();
    harness.get_by_label("Frame #1");
    harness.get_by_label_contains("make_ready(thread)");
    harness.get_by_label("Step out").click();
    harness.run();
    assert_eq!(sim(&harness).probe(0).stage(Stage::Commit).pc, ra);
    harness.get_by_label("Frame #0");
}

#[test]
fn source_variables_follow_the_selected_stack_frame() {
    let Ok(elf) = std::env::var("VIEWER_LOCALS_ELF") else {
        return;
    };
    let mut app = App::new(Config::default(), Some(Source::Elf(elf.into())), None);
    let machine = app.sim.as_mut().unwrap();
    let addr = machine.program.symbols.find("inspect_locals").unwrap();
    assert_eq!(
        machine.run(Goal::Address { hart: 0, addr }, Duration::from_secs(1)),
        None
    );
    let mut harness = window(app);
    harness.run();
    harness.get_by_label("Source").click();
    harness.run();
    harness.get_by_label("Expand source").click();
    harness.run();
    harness.get_by_label_contains("#0   inner");
    harness.get_by_label("adjustment");
    harness.get_by_label("-12");
    harness.get_by_label("result");
    harness.get_by_label("43");
    harness.get_by_label_contains("#1   outer").click();
    harness.run();
    harness.get_by_label("bias");
    harness.get_by_label("-12");
    harness.get_by_label("inputs");
    harness.get_by_label_contains(" ·  pair").click();
    harness.run();
    harness.get_by_label("left");
    harness.get_by_label("right");
    harness.get_by_label("17");
    harness.get_by_label("38");
    assert!(harness.query_by_label("result").is_none());
    harness.key_press_modifiers(Modifiers::SHIFT, Key::F11);
    harness.run();
    harness.get_by_label_contains("#0   outer");
}
