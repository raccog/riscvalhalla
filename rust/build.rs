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
        if !name.starts_with("rv64") {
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

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let isa_dir = manifest_dir.join("../riscv-tests/isa");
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
            writeln!(out, "    fn {fn_name}() {{").unwrap();
            writeln!(out, "        super::run_riscv_test({name:?});").unwrap();
            writeln!(out, "    }}").unwrap();
        }
        writeln!(out, "}}").unwrap();
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    fs::write(out_dir.join("riscv_tests_gen.rs"), out).unwrap();
}
