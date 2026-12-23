use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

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

fn discover_tests(isa_dir: &Path) -> BTreeMap<String, Vec<String>> {
    let mut suites: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Ok(entries) = fs::read_dir(isa_dir) else {
        return suites;
    };

    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        if path.extension().is_some() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("rv64") && !name.starts_with("hypervisor-") {
            continue;
        }
        if let Some((suite, _)) = split_suite_and_case(name) {
            suites
                .entry(suite.to_string())
                .or_default()
                .push(name.to_string());
        }
    }

    for cases in suites.values_mut() {
        cases.sort();
    }
    suites
}

fn discover_arch_tests(arch_dir: &Path) -> BTreeMap<String, BTreeMap<String, Vec<String>>> {
    let mut suites: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();

    for suite in ["rv64i", "priv"] {
        let suite_dir = arch_dir.join(suite);
        if !suite_dir.is_dir() {
            continue;
        }
        println!("cargo::rerun-if-changed={}", suite_dir.display());

        let Ok(group_entries) = fs::read_dir(&suite_dir) else {
            continue;
        };
        for group_entry in group_entries.flatten() {
            if !group_entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let group_path = group_entry.path();
            let Some(group_name) = group_path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            println!("cargo::rerun-if-changed={}", group_path.display());

            let Ok(elf_entries) = fs::read_dir(&group_path) else {
                continue;
            };
            let mut elfs = Vec::new();
            for elf_entry in elf_entries.flatten() {
                if !elf_entry.file_type().is_ok_and(|t| t.is_file()) {
                    continue;
                }
                let path = elf_entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("elf") {
                    continue;
                }
                let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                elfs.push(file_name.to_string());
            }
            if !elfs.is_empty() {
                elfs.sort();
                suites
                    .entry(suite.to_string())
                    .or_default()
                    .insert(group_name.to_string(), elfs);
            }
        }
    }

    suites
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
];

// Individual tests within an enabled suite that depend on optional features
// not yet implemented.
const IGNORED_RISCV_TESTS: &[(&str, &str)] = &[("rv64mi-p-pmpaddr", "PMP is not implemented")];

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

fn arch_ignore_reason(rel_path: &str) -> Option<&'static str> {
    IGNORED_ARCH_TESTS
        .iter()
        .find_map(|&(test, reason)| (test == rel_path).then_some(reason))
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
    let isa_dir = manifest_dir.join("riscv-tests/isa");
    println!("cargo::rerun-if-changed={}", isa_dir.display());

    let suites = discover_tests(&isa_dir);
    if suites.is_empty() {
        println!(
            "cargo::warning=no built rv64 ELFs found in {} (run `make riscv-tests` first)",
            isa_dir.display()
        );
    }

    let mut out = String::new();
    for (suite, cases) in suites {
        let mod_name = sanitize_ident(&suite);
        writeln!(out, "mod {mod_name} {{").unwrap();
        for name in cases {
            let (_, case) = split_suite_and_case(&name).unwrap();
            let fn_name = sanitize_ident(case);
            writeln!(out, "    #[test]").unwrap();
            if let Some(reason) = ignore_reason(&suite, &name) {
                writeln!(out, "    #[ignore = {reason:?}]").unwrap();
            }
            writeln!(out, "    fn {fn_name}() {{").unwrap();
            writeln!(out, "        super::run_riscv_test({name:?});").unwrap();
            writeln!(out, "    }}").unwrap();
        }
        writeln!(out, "}}").unwrap();
    }

    fs::write(out_dir.join("riscv_tests_gen.rs"), out).unwrap();
}

fn generate_arch_tests(manifest_dir: &Path, out_dir: &Path) {
    let arch_dir = manifest_dir.join("riscv-arch-test/work/riscvalhalla-rv64gc/elfs");
    println!("cargo::rerun-if-changed={}", arch_dir.display());

    let suites = discover_arch_tests(&arch_dir);
    if suites.is_empty() {
        println!(
            "cargo::warning=no built riscv-arch-test ELFs found in {} (run `make riscv-arch-test` first)",
            arch_dir.display()
        );
    }

    let mut out = String::new();
    for (suite, groups) in suites {
        let suite_mod = sanitize_ident(&suite);
        writeln!(out, "#[allow(non_snake_case)]").unwrap();
        writeln!(out, "mod {suite_mod} {{").unwrap();
        for (group, elfs) in groups {
            let group_mod = sanitize_ident(&group);
            writeln!(out, "    mod {group_mod} {{").unwrap();
            for file_name in elfs {
                let stem = file_name.strip_suffix(".elf").unwrap_or(&file_name);
                let fn_name = sanitize_ident(stem);
                let rel_path = format!("{suite}/{group}/{file_name}");
                writeln!(out, "        #[test]").unwrap();
                if let Some(reason) = arch_ignore_reason(&rel_path) {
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

    fs::write(out_dir.join("arch_tests_gen.rs"), out).unwrap();
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    generate_riscv_tests(&manifest_dir, &out_dir);
    generate_arch_tests(&manifest_dir, &out_dir);
}
