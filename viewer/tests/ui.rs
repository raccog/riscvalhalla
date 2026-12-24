//! Drives the window without a screen: presses its buttons and keys, and looks at what it
//! says.

use std::path::{Path, PathBuf};

use eframe::egui::accesskit::Role;
use eframe::egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use riscvalhalla::rtl::contents::{Count, LineState};
use riscvalhalla::rtl::probe::{Reason, Stage};
use viewer::app::App;
use viewer::sim::{Config, Ended, Sim};

const BASE: u64 = 0x8000_0000;

/// Sums an array of three through a loop with a load, then passes.
const SUM: [u32; 17] = [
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
    5, // the array: 5, 6, 7
];

/// The least of an ELF file that has the program and `.tohost`.
fn write_elf(name: &str) -> PathBuf {
    const TOHOST: u64 = BASE + 0x58;
    let mut memory: Vec<u8> = SUM.iter().flat_map(|word| word.to_le_bytes()).collect();
    memory.extend([6u32, 7].iter().flat_map(|word| word.to_le_bytes()));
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

fn sim<'a>(harness: &'a Harness<'_, App>) -> &'a Sim {
    harness.state().sim.as_ref().unwrap()
}

#[test]
fn steps_by_cycle_and_instruction() {
    let path = write_elf("steps.elf");
    let mut harness = window(App::new(Config::default(), Some(&path)));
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
    let path = write_elf("address.elf");
    let mut harness = window(App::new(Config::default(), Some(&path)));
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
    let path = write_elf("wrong.elf");
    let mut harness = window(App::new(Config::default(), Some(&path)));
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

#[test]
fn says_what_decode_waits_for() {
    let path = write_elf("waits.elf");
    let mut harness = window(App::new(Config::default(), Some(&path)));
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
    let path = write_elf("runs.elf");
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
        let mut harness = window(App::new(config, Some(&path)));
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
    let path = write_elf("contents.elf");
    let mut harness = window(App::new(Config::default(), Some(&path)));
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
    let path = write_elf("sums.elf");
    let mut harness = window(App::new(Config::default(), Some(&path)));
    harness.key_press(Key::Space);
    for _ in 0..200 {
        harness.step();
    }
    assert_eq!(sim(&harness).registers(0).x[12], 5 + 6 + 7);
}

/// Pictures of a program after some instructions and then cycles: VIEWER_ELF, VIEWER_STEPS,
/// VIEWER_CYCLES, all after running to VIEWER_TO, and with VIEWER_VIEW open, and where to put them, VIEWER_OUT. This needs a GPU or a software Vulkan.
#[test]
#[ignore = "makes pictures, not a test"]
fn pictures() {
    use eframe::egui::Theme;
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let (elf, out) = (var("VIEWER_ELF"), var("VIEWER_OUT"));
    let steps: u64 = var("VIEWER_STEPS").parse().unwrap();
    let harts = std::env::var("VIEWER_HARTS").map_or(1, |n| n.parse().unwrap());
    let size = std::env::var("VIEWER_WIDTH").map_or(1440.0, |n| n.parse().unwrap());
    for theme in [Theme::Light, Theme::Dark] {
        let config = Config {
            harts,
            ..Config::default()
        };
        let mut app = App::new(config, Some(Path::new(&elf)));
        let sim = app.sim.as_mut().expect("the program does not load");
        if let Ok(to) = std::env::var("VIEWER_TO") {
            let goal = viewer::sim::Goal::Address {
                hart: 0,
                addr: sim.symbols.find(&to).unwrap(),
            };
            sim.run(goal, std::time::Duration::from_secs(600));
        }
        let goal = viewer::sim::Goal::instructions(0, steps.saturating_sub(1));
        sim.run(goal, std::time::Duration::from_secs(600));
        let mut harness = Harness::builder()
            .with_size(vec2(size, 860.0))
            .with_pixels_per_point(2.0)
            .with_theme(theme)
            .wgpu()
            .build_eframe(|_| app);
        if steps > 0 {
            harness.key_press(Key::ArrowDown);
            harness.run();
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
