//! Drives the window without a screen: presses its buttons and keys, and looks at what it
//! says.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use eframe::egui::accesskit::Role;
use eframe::egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use riscvalhalla::rtl::contents::{Count, LineState};
use riscvalhalla::rtl::probe::{Reason, Stage};
use viewer::app::App;
use viewer::program::{Place, Program, Skip, Source};
use viewer::sim::{Back, Config, Ended, Goal, Registers, Sim};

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

/// The least of an ELF file that has a program and `.tohost`.
fn write_elf(name: &str, program: &[u32]) -> PathBuf {
    const TOHOST: u64 = BASE + 0x58;
    let mut memory: Vec<u8> = program.iter().flat_map(|word| word.to_le_bytes()).collect();
    assert!(memory.len() <= 0x58);
    memory.resize(0x60, 0);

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
        (11, 1, TOHOST, memory_at + 0x58, 8),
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
    while harness.state().skip.is_some() {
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
    assert!(harness.state().skip.as_ref().unwrap().steps > 0);
    // Neither the buttons nor the keys do anything to what waits.
    harness.key_press(Key::ArrowRight);
    harness.key_press(Key::Space);
    harness.step();
    harness.get_by_label("Cancel").click();
    harness.step();
    harness.run();
    assert!(harness.state().skip.is_none());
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

/// Needs the images: VIEWER_LINUX is the directory. With VIEWER_CHECK every instruction is
/// compared with the simulator.
#[test]
#[ignore = "boots Linux"]
fn linux_takes_commands() {
    let images = std::env::var("VIEWER_LINUX").expect("VIEWER_LINUX is not set");
    for harts in [1, 2] {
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

        harness.key_press(Key::Space);
        harness.run();
        let there = look(sim(&harness));
        let sim = harness.state_mut().sim.as_mut().unwrap();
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
}

/// Pictures of a program after some instructions and then cycles, with something open:
/// VIEWER_ELF, VIEWER_STEPS, VIEWER_CYCLES and VIEWER_VIEW, and where to put them, VIEWER_OUT.
/// All that is after it began at VIEWER_FROM or VIEWER_AFTER, got VIEWER_TYPE, skipped to
/// VIEWER_SKIP and ran to VIEWER_TO. This needs a GPU or a software Vulkan.
#[test]
#[ignore = "makes pictures, not a test"]
fn pictures() {
    use eframe::egui::Theme;
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let out = var("VIEWER_OUT");
    let steps: u64 = var("VIEWER_STEPS").parse().unwrap();
    let harts = std::env::var("VIEWER_HARTS").map_or(1, |n| n.parse().unwrap());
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
        if let Some(mut skip) = app.skip.take() {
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
        if let Ok(to) = std::env::var("VIEWER_TO") {
            let goal = Goal::Address {
                hart,
                addr: sim.program.symbols.find(&to).unwrap(),
            };
            sim.run(goal, std::time::Duration::from_secs(600));
        }
        let goal = Goal::instructions(hart, steps.saturating_sub(1));
        sim.run(goal, std::time::Duration::from_secs(600));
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
            harness.get_by_label(&view).click();
            harness.run();
        }
        let picture = harness.render().unwrap();
        picture
            .save(format!("{out}-{theme:?}.png").to_lowercase())
            .unwrap();
    }
}
