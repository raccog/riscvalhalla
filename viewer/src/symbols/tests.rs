use super::*;

#[test]
fn names_addresses_by_the_symbol_before() {
    let symbols = Symbols {
        code: vec![(0x100, 0x20, "main".into()), (0x200, 0, "loop".into())],
        data: vec![(0x300, 8, "count".into())],
        ..Symbols::default()
    };
    assert_eq!(symbols.at(0xff), None);
    assert_eq!(symbols.at(0x100).unwrap(), "main");
    assert_eq!(symbols.at(0x11c).unwrap(), "main+0x1c");
    assert_eq!(symbols.at(0x120), None);
    assert_eq!(symbols.at(0x204).unwrap(), "loop+0x4");
    assert_eq!(symbols.at(0x304).unwrap(), "loop+0x104");
    assert_eq!(symbols.at_any(0x204).unwrap(), "loop+0x4");
    assert_eq!(symbols.at_any(0x304).unwrap(), "count+0x4");
}

#[test]
fn decodes_the_names_of_rust() {
    let encoded = "_RNvNtCseZnUWJHHJB7_6kernel6memory4USED";
    assert_eq!(readable(encoded), "kernel::memory::USED");
    assert_eq!(
        readable(&format!("{encoded}.llvm.11394878223142168010")),
        readable(encoded)
    );
    assert_eq!(
        readable("_RNvCseZnUWJHHJB7_6kernel12CORE_1_IS_UP.0"),
        "kernel::CORE_1_IS_UP.0"
    );
    for other in ["main", "_start", "_R", "jiffies_64", "ratelimit.0"] {
        assert_eq!(readable(other), other);
    }
    let symbols = Symbols {
        code: vec![(0x100, 8, "<fn() -> u8 as kernel::Run>::run".into())],
        data: vec![(0x200, 8, readable(encoded))],
        ..Symbols::default()
    };
    let find = |text: &str| symbols.find_any(text, |_| None);
    assert_eq!(find("<fn() -> u8 as kernel::Run>::run"), Ok(0x100));
    assert_eq!(find("kernel::memory::USED"), Ok(0x200));
    assert_eq!(find("kernel::memory::USED+4"), Ok(0x204));
    assert_eq!(find(encoded), Ok(0x200));
}

#[test]
fn finds_what_someone_typed() {
    let symbols = Symbols {
        code: vec![
            (0x100, 0x20, "main".into()),
            (0x200, 0, "add".into()),
            (0x300, 0, "init".into()),
            (0x400, 0, "init".into()),
        ],
        data: vec![(0x501, 8, "count".into())],
        others: vec![(0x1000, 0, "stack_top".into())],
    };
    assert_eq!(symbols.find(" main "), Ok(0x100));
    assert_eq!(symbols.find("main+0x1c"), Ok(0x11c));
    assert_eq!(symbols.find("add"), Ok(0x200));
    assert_eq!(symbols.find("0x80000010"), Ok(0x8000_0010));
    assert_eq!(symbols.find("80000010"), Ok(0x8000_0010));
    for wrong in ["init", "nothing", "main+x", "101", "", "count", "stack_top"] {
        assert!(symbols.find(wrong).is_err(), "{wrong}");
    }
    let register = |name: &str| (name == "a0").then_some(0x2000);
    let find = |text: &str| symbols.find_any(text, register);
    assert_eq!(find("count"), Ok(0x501));
    assert_eq!(find("main + 1"), Ok(0x101));
    assert_eq!(find("stack_top-0x10"), Ok(0xff0));
    assert_eq!(find("a0+8"), Ok(0x2008));
    // The register, unless it says that it is a number.
    assert_eq!((find("a0"), find("0xa0")), (Ok(0x2000), Ok(0xa0)));
    for wrong in ["init", "nothing", "a0+x", ""] {
        assert!(find(wrong).is_err(), "{wrong}");
    }
}
