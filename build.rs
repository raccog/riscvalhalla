use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[allow(dead_code)]
#[path = "tests/support/elf_discovery.rs"]
mod elf_discovery;

use elf_discovery::{
    ARCH_RTL_TESTS_DIR, ARCH_TESTS_DIR, RISCV_TESTS_DIR, discover_arch_tests, discover_riscv_tests,
};

fn split_suite_and_case(name: &str) -> Option<(&str, &str)> {
    let p = name.find("-p-");
    let v = name.find("-v-");
    let idx = match (p, v) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    Some((&name[..idx + 2], &name[idx + 3..]))
}

fn sanitize_ident(raw: &str) -> String {
    let mut ident: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();

    if ident.is_empty()
        || ident.as_bytes()[0].is_ascii_digit()
        || matches!(ident.as_str(), "self" | "super" | "crate" | "Self")
    {
        ident.insert_str(0, "t_");
        return ident;
    }

    // Raw identifiers let test names like `rv64ud-p-move` keep their exact stem.
    const KEYWORDS: &[&str] = &[
        "as", "async", "await", "break", "const", "continue", "dyn", "else", "enum", "extern",
        "false", "fn", "for", "gen", "if", "impl", "in", "let", "loop", "match", "mod", "move",
        "mut", "pub", "ref", "return", "static", "struct", "trait", "true", "try", "type",
        "unsafe", "use", "where", "while", "abstract", "become", "box", "do", "final", "macro",
        "override", "priv", "typeof", "unsized", "virtual", "yield",
    ];
    if KEYWORDS.contains(&ident.as_str()) {
        ident.insert_str(0, "r#");
    }
    ident
}

// Cargo reruns this script only when a watched path is newer than the last run.
// ELFs that appear later with older timestamps (`cp -p`, `rsync -a`) would
// be missed, so while there are none, watch a path that never exists: Cargo
// treats that as always changed.
//
// The same goes for a test directory that is missing, as in a fresh clone. The
// viewer runs none of the tests, and would build the core again at every start.
fn watch_elfs(dir: &Path, found: bool, out_dir: &Path, make: &str) {
    if !found && env::var_os("CARGO_FEATURE_PROBE").is_some() {
        return;
    }
    println!("cargo::rerun-if-changed={}", dir.display());
    if found {
        return;
    }
    println!(
        "cargo::rerun-if-changed={}",
        out_dir.join("no-elfs-found").display()
    );
    println!(
        "cargo::warning=no built ELFs found in {} (run `{make}` first)",
        dir.display()
    );
}

// The test binaries compare this list with the ELFs on disk.
fn write_generated_list(out: &mut String, elfs: &[String]) {
    writeln!(out, "const GENERATED_FOR: &[&str] = &{elfs:#?};").unwrap();
}

// Suites whose extensions are implemented in the hart. Everything else in
// riscv-tests/isa still gets a generated #[test] marked #[ignore] so it can be
// run on demand (`cargo test --test riscv_tests -- <suite> --ignored`) while
// keeping default `cargo test` green.
const ENABLED_RISCV_TEST_SUITES: &[&str] = &[
    "rv64ui-p",
    "rv64ui-v",
    "rv64um-p",
    "rv64um-v",
    "rv64ua-p",
    "rv64ua-v",
    "rv64uc-p",
    "rv64uc-v",
    "rv64uf-p",
    "rv64uf-v",
    "rv64ud-p",
    "rv64ud-v",
    "rv64uzba-p",
    "rv64uzba-v",
    "rv64uzbb-p",
    "rv64uzbb-v",
    "rv64uzbs-p",
    "rv64uzbs-v",
    "rv64uzicond-p",
    "rv64uzicond-v",
    "rv64si-p",
    "rv64ssvnapot-p",
    "rv64mi-p",
    "rv64mzicbo-p",
    "hypervisor-p",
    "hypervisor-svadu-p",
];

// Individual tests within an enabled suite that depend on optional features
// not yet implemented.
const IGNORED_RISCV_TESTS: &[(&str, &str)] = &[];

// Arch tests whose golden signatures come from Sail 0.13.1, which does not
// implement the H extension and therefore expects non-H mideleg/mie/mip masks.
const IGNORED_ARCH_TESTS: &[(&str, &str)] = &[
    (
        "priv/Sm/Sm_mcsr_access-00.elf",
        "Sail 0.13.1 reference lacks H extension (mideleg/mie/mip masks)",
    ),
    (
        "priv/Sm/Sm_mcsr_walk-00.elf",
        "Sail 0.13.1 reference lacks H extension (mideleg mask)",
    ),
    (
        "priv/Sm/Sm_mcsr_walk-01.elf",
        "Sail 0.13.1 reference lacks H extension (mie mask)",
    ),
    (
        "priv/Sm/Sm_mcsr_walk-02.elf",
        "Sail 0.13.1 reference lacks H extension (mip mask)",
    ),
];

// Sail 0.13.1 makes mhpmcounter3-31 and mhpmevent3-31 part of Zihpm, so without
// it these expect traps. They belong to M-mode, and read as zero if unused.
const IGNORED_ARCH_RTL_TESTS: &[&str] = &[
    "priv/Sm/Sm_mcsr_access-00.elf",
    "priv/Sm/Sm_mcsr_cntr-00.elf",
    "priv/Sm/Sm_mcsr_walk-03.elf",
    "priv/Sm/Sm_mcsr_walk-04.elf",
    "priv/Sm/Sm_mcsr_walk-05.elf",
    "priv/Sm/Sm_mcsr_walk-06.elf",
    "priv/Sm/Sm_mcsr_walk-07.elf",
    "priv/Sm/Sm_mcsr_walk-08.elf",
    "priv/Sm/Sm_mcsr_walk-09.elf",
    "priv/Sm/Sm_mcsr_walk-10.elf",
];

// What the RTL core runs (tests/rtl.rs). Suites for extensions it lacks get no
// tests at all.
const RTL_RISCV_TEST_SUITES: &[&str] = &[
    "rv64ui-p",
    "rv64um-p",
    "rv64ua-p",
    "rv64uf-p",
    "rv64ud-p",
    "rv64uc-p",
    "rv64mi-p",
    "rv64si-p",
    "rv64ui-v",
    "rv64um-v",
    "rv64ua-v",
    "rv64uf-v",
    "rv64ud-v",
    "rv64uc-v",
    "rv64uzba-p",
    "rv64uzbb-p",
    "rv64uzbs-p",
    "rv64uzicond-p",
    "rv64uzba-v",
    "rv64uzbb-v",
    "rv64uzbs-v",
    "rv64uzicond-v",
    "rv64mzicbo-p",
    "rv64ssvnapot-p",
];
const RTL_SKIPPED_TESTS: &[&str] = &[
    // Fails rather than skips on a core with no trigger registers.
    "rv64mi-p-breakpoint",
    // Tests PMP.
    "rv64mi-p-pmpaddr",
];

fn arch_ignore_reason(rel_path: &str) -> Option<&'static str> {
    IGNORED_ARCH_TESTS
        .iter()
        .find_map(|&(test, reason)| (test == rel_path).then_some(reason))
}

fn arch_rtl_ignore_reason(rel_path: &str) -> Option<&'static str> {
    IGNORED_ARCH_RTL_TESTS
        .contains(&rel_path)
        .then_some("Sail 0.13.1 reference traps on the unused mhpmcounter and mhpmevent CSRs")
}

fn ignore_reason(suite: &str, name: &str) -> Option<&'static str> {
    if !ENABLED_RISCV_TEST_SUITES.contains(&suite) {
        return Some("extension not implemented");
    }
    IGNORED_RISCV_TESTS
        .iter()
        .find_map(|&(test, reason)| (test == name).then_some(reason))
}

fn generate_riscv_tests(manifest_dir: &Path, out_dir: &Path) {
    let isa_dir = manifest_dir.join(RISCV_TESTS_DIR);
    let elfs = discover_riscv_tests(&isa_dir);
    watch_elfs(&isa_dir, !elfs.is_empty(), out_dir, "make riscv-tests");

    write_riscv_tests(&out_dir.join("riscv_tests_gen.rs"), &elfs, ignore_reason);
    let rtl_elfs = elfs
        .into_iter()
        .filter(|name| {
            RTL_RISCV_TEST_SUITES.contains(&split_suite_and_case(name).unwrap().0)
                && !RTL_SKIPPED_TESTS.contains(&name.as_str())
        })
        .collect::<Vec<_>>();
    write_riscv_tests(
        &out_dir.join("rtl_riscv_tests_gen.rs"),
        &rtl_elfs,
        |_, _| None,
    );
}

fn write_riscv_tests(
    path: &Path,
    elfs: &[String],
    ignore_reason: fn(&str, &str) -> Option<&'static str>,
) {
    let mut suites: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for name in elfs {
        let (suite, _) = split_suite_and_case(name).unwrap();
        suites.entry(suite).or_default().push(name);
    }

    let mut out = String::new();
    write_generated_list(&mut out, elfs);
    for (suite, cases) in suites {
        let mod_name = sanitize_ident(suite);
        writeln!(out, "mod {mod_name} {{").unwrap();
        for name in cases {
            let (_, case) = split_suite_and_case(name).unwrap();
            let fn_name = sanitize_ident(case);
            writeln!(out, "    #[test]").unwrap();
            if let Some(reason) = ignore_reason(suite, name) {
                writeln!(out, "    #[ignore = {reason:?}]").unwrap();
            }
            writeln!(out, "    fn {fn_name}() {{").unwrap();
            writeln!(out, "        super::run_riscv_test({name:?});").unwrap();
            writeln!(out, "    }}").unwrap();
        }
        writeln!(out, "}}").unwrap();
    }

    fs::write(path, out).unwrap();
}

fn generate_arch_tests(manifest_dir: &Path, out_dir: &Path) {
    let arch_dir = manifest_dir.join(ARCH_TESTS_DIR);
    let elfs = discover_arch_tests(&arch_dir);
    watch_elfs(&arch_dir, !elfs.is_empty(), out_dir, "make riscv-arch-test");
    write_arch_tests(
        &out_dir.join("arch_tests_gen.rs"),
        &elfs,
        arch_ignore_reason,
    );

    // These are optional, so their absence must not make Cargo rerun this
    // script every time. If they appear unnoticed, `every_built_elf_has_a_test`
    // says so.
    let arch_dir = manifest_dir.join(ARCH_RTL_TESTS_DIR);
    let elfs = discover_arch_tests(&arch_dir);
    if !elfs.is_empty() {
        println!("cargo::rerun-if-changed={}", arch_dir.display());
    } else if env::var_os("CARGO_FEATURE_RTL").is_some()
        && env::var_os("CARGO_FEATURE_PROBE").is_none()
    {
        println!(
            "cargo::warning=the RTL core will run no arch tests: none in {} (run `make riscv-arch-test ISA=rtl` first)",
            arch_dir.display()
        );
    }
    write_arch_tests(
        &out_dir.join("arch_rtl_tests_gen.rs"),
        &elfs,
        arch_rtl_ignore_reason,
    );
}

fn write_arch_tests(path: &Path, elfs: &[String], ignore_reason: fn(&str) -> Option<&'static str>) {
    let mut suites: BTreeMap<&str, BTreeMap<&str, Vec<&str>>> = BTreeMap::new();
    for rel_path in elfs {
        let mut parts = rel_path.splitn(3, '/');
        let (suite, group, file_name) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        suites
            .entry(suite)
            .or_default()
            .entry(group)
            .or_default()
            .push(file_name);
    }

    let mut out = String::new();
    write_generated_list(&mut out, elfs);
    for (suite, groups) in suites {
        let suite_mod = sanitize_ident(suite);
        writeln!(out, "#[allow(non_snake_case)]").unwrap();
        writeln!(out, "mod {suite_mod} {{").unwrap();
        for (group, elfs) in groups {
            let group_mod = sanitize_ident(group);
            writeln!(out, "    mod {group_mod} {{").unwrap();
            for file_name in elfs {
                let stem = file_name.strip_suffix(".elf").unwrap_or(file_name);
                let fn_name = sanitize_ident(stem);
                let rel_path = format!("{suite}/{group}/{file_name}");
                writeln!(out, "        #[test]").unwrap();
                if let Some(reason) = ignore_reason(&rel_path) {
                    writeln!(out, "        #[ignore = {reason:?}]").unwrap();
                }
                writeln!(out, "        fn {fn_name}() {{").unwrap();
                writeln!(
                    out,
                    "            super::super::run_arch_test({rel_path:?});"
                )
                .unwrap();
                writeln!(out, "        }}").unwrap();
            }
            writeln!(out, "    }}").unwrap();
        }
        writeln!(out, "}}").unwrap();
    }

    fs::write(path, out).unwrap();
}

/// Compiles `spike_shim.cpp` and links it with libriscv, for the `spike`
/// feature.
fn build_spike_shim(manifest_dir: &Path, out_dir: &Path) {
    println!("cargo::rerun-if-env-changed=SPIKE");
    println!("cargo::rerun-if-env-changed=CXX");
    let source = manifest_dir.join("src/spike_shim.cpp");
    println!("cargo::rerun-if-changed={}", source.display());

    let spike = env::var_os("SPIKE").map_or_else(
        || PathBuf::from(env::var_os("HOME").unwrap_or_default()).join("riscv/spike"),
        PathBuf::from,
    );
    let header = spike.join("include/riscv/processor.h");
    assert!(
        header.exists(),
        "{} not found: set SPIKE to where riscv-isa-sim is installed",
        header.display()
    );
    println!("cargo::rerun-if-changed={}", header.display());

    let run = |command: &mut Command| {
        let status = command
            .status()
            .unwrap_or_else(|e| panic!("cannot run {command:?}: {e}"));
        assert!(status.success(), "{command:?} failed");
    };
    let object = out_dir.join("spike_shim.o");
    let library = out_dir.join("libspike_shim.a");
    run(Command::new(env::var_os("CXX").unwrap_or("c++".into()))
        .args(["-std=c++20", "-O2", "-fPIC", "-c", "-isystem"])
        .arg(spike.join("include"))
        .arg(&source)
        .arg("-o")
        .arg(&object));
    let _ = fs::remove_file(&library);
    run(Command::new("ar").arg("crs").arg(&library).arg(&object));

    let lib_dir = spike.join("lib");
    println!("cargo::rustc-link-search=native={}", out_dir.display());
    println!("cargo::rustc-link-search=native={}", lib_dir.display());
    println!("cargo::rustc-link-lib=static=spike_shim");
    println!("cargo::rustc-link-lib=dylib=riscv");
    let macos = env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos");
    let cxx_runtime = if macos { "c++" } else { "stdc++" };
    println!("cargo::rustc-link-lib=dylib={cxx_runtime}");
    println!("cargo::rustc-link-arg=-Wl,-rpath,{}", lib_dir.display());
}

/// The sizes of machine to build: one core, two, and enough to test coherence with.
/// The last has a tiny shared cache, so that lines have to leave it.
const RTL_HARTS: [u32; 3] = [1, 2, 3];

/// Verilates `rtl/`, compiles `rtl/tb/dut.cpp`, and links both, for the `rtl`
/// feature.
fn build_rtl(manifest_dir: &Path, out_dir: &Path) {
    println!("cargo::rerun-if-env-changed=VERILATOR");
    println!("cargo::rerun-if-env-changed=CXX");
    let rtl = manifest_dir.join("rtl");
    println!("cargo::rerun-if-changed={}", rtl.display());

    let run = |command: &mut Command| {
        let output = command
            .output()
            .unwrap_or_else(|e| panic!("cannot run {command:?}: {e}"));
        assert!(
            output.status.success(),
            "{command:?} failed:\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let verilator = env::var_os("VERILATOR").unwrap_or("verilator".into());

    // The package has to come first.
    let package = rtl.join("riscv_pkg.sv");
    let mut sources: Vec<PathBuf> = fs::read_dir(&rtl)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "sv") && *path != package)
        .collect();
    sources.sort();
    sources.insert(0, package);
    sources.push(rtl.join("tb/tb_top.sv"));
    let probe = env::var_os("CARGO_FEATURE_PROBE").is_some();
    if probe {
        // The probe uses what cycles.sv works out.
        sources.push(rtl.join("tb/cycles.sv"));
        sources.push(rtl.join("tb/probe.sv"));
        sources.push(rtl.join("tb/contents.sv"));
    }

    let root = run(Command::new(&verilator).args(["--getenv", "VERILATOR_ROOT"]));
    let include = Path::new(root.trim()).join("include");
    for harts in RTL_HARTS {
        let obj = out_dir.join(format!("rtl{harts}"));
        let _ = fs::remove_dir_all(&obj);
        let model = format!("Vtb_top{harts}");
        run(Command::new(&verilator)
            .args(["--cc", "--build", "-j", "0", "-O3", "--trace", "-Wno-fatal"])
            .args(["-CFLAGS", "-O2 -std=c++20"])
            .args(probe.then_some("--savable"))
            .args(["--top-module", "tb_top", "--prefix", &model, "--Mdir"])
            .arg(&obj)
            .arg(format!("-GHARTS={harts}"))
            .arg(format!("-GL2_SETS={}", if harts == 3 { 16 } else { 1024 }))
            .arg(format!("-GL2_TLB_ENTRIES={}", if harts == 3 { 16 } else { 512 }))
            .args(&sources));

        let object = obj.join("dut.o");
        run(Command::new(env::var_os("CXX").unwrap_or("c++".into()))
            .args(["-std=c++20", "-O2", "-fPIC", "-DVM_TRACE=1", "-c"])
            .arg(format!("-DHARTS={harts}"))
            .arg(format!("-DPROBE={}", probe as u32))
            .arg(format!("-DMODEL={model}"))
            .arg(format!("-DHEADER=\"{model}.h\""))
            .arg("-isystem")
            .arg(&include)
            .arg("-isystem")
            .arg(include.join("vltstd"))
            .arg("-I")
            .arg(&obj)
            .arg(rtl.join("tb/dut.cpp"))
            .arg("-o")
            .arg(&object));
        run(Command::new("ar")
            .arg("crs")
            .arg(obj.join(format!("libdut{harts}.a")))
            .arg(&object));

        println!("cargo::rustc-link-search=native={}", obj.display());
        println!("cargo::rustc-link-lib=static=dut{harts}");
        println!("cargo::rustc-link-lib=static={model}");
    }
    if probe {
        let object = out_dir.join("probe.o");
        run(Command::new(env::var_os("CXX").unwrap_or("c++".into()))
            .args(["-std=c++20", "-O2", "-fPIC", "-c"])
            .arg(rtl.join("tb/probe.cpp"))
            .arg("-o")
            .arg(&object));
        let library = out_dir.join("libprobe.a");
        let _ = fs::remove_file(&library);
        run(Command::new("ar").arg("crs").arg(&library).arg(&object));
        println!("cargo::rustc-link-search=native={}", out_dir.display());
        println!("cargo::rustc-link-lib=static=probe");
    }
    println!("cargo::rustc-link-lib=static=verilated");
    let macos = env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos");
    let cxx_runtime = if macos { "c++" } else { "stdc++" };
    println!("cargo::rustc-link-lib=dylib={cxx_runtime}");
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    generate_riscv_tests(&manifest_dir, &out_dir);
    generate_arch_tests(&manifest_dir, &out_dir);
    if env::var_os("CARGO_FEATURE_SPIKE").is_some() {
        build_spike_shim(&manifest_dir, &out_dir);
    }
    if env::var_os("CARGO_FEATURE_RTL").is_some() {
        build_rtl(&manifest_dir, &out_dir);
    }
}
