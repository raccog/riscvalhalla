use super::*;

#[test]
fn short_forms() {
    let cases = [
        (0x0000_0013, "nop"),
        (0x0050_0513, "li a0,5"),
        (0x0005_8513, "mv a0,a1"),
        (0x00b0_0533, "mv a0,a1"),
        (0x0000_8067, "ret"),
        (0xfe05_1ee3, "bnez a0,80000ffc"),
        (0x0100_006f, "j 80001010"),
        (0x3412_9073, "csrw mepc,t0"),
        (0xf140_2573, "csrr a0,mhartid"),
        (0x00b5_0533, "add a0,a0,a1"),
        (0xffff_ffff, "illegal 0xffffffff"),
    ];
    for (insn, text) in cases {
        assert_eq!(disassemble(insn, 0x8000_1000), text);
    }
}

/// Compares with binutils on every program in DISASM_ELFS, a list of paths. `make
/// viewer-tests` sets it to all of riscv-tests.
#[test]
fn agrees_with_objdump() {
    let Ok(elfs) = std::env::var("DISASM_ELFS") else {
        return;
    };
    let objdump = std::env::var("OBJDUMP").unwrap_or("riscv64-elf-objdump".into());
    let output = std::process::Command::new(objdump)
        .args(["-d", "-M", "no-aliases"])
        .args(elfs.split_whitespace())
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let mut names = std::collections::BTreeSet::new();
    let mut wrong = std::collections::BTreeMap::new();
    for line in text.lines() {
        // "    80000000:\t04c0006f          \tjal\tzero,8000004c <reset_vector>"
        let parts: Vec<&str> = line.split('\t').collect();
        let [pc, code, name, rest @ ..] = parts.as_slice() else {
            continue;
        };
        let (Ok(pc), Ok(insn)) = (
            u64::from_str_radix(pc.trim().trim_end_matches(':'), 16),
            u32::from_str_radix(code.trim(), 16),
        ) else {
            continue;
        };
        if code.trim().len() != 8 || name.starts_with('.') || *name == "unimp" {
            continue;
        }
        let operands = rest
            .first()
            .map_or("", |r| r.split([' ', '#']).next().unwrap());
        let operands = operands.trim_end_matches(",dyn");
        let theirs = format!("{name} {operands}");
        let ours = plain(insn, pc);
        names.insert(name.to_string());
        // CSRs that the core lacks go by number here.
        let numbered = name.starts_with("csrr") && ours.contains(",0x");
        if ours.trim() != theirs.trim() && !numbered {
            wrong.insert(name.to_string(), format!("{insn:#010x} at {pc:#x}: {ours}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(
        names.len() > 150,
        "only {} instructions compared",
        names.len()
    );
}
