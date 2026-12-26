//! The names of a program's functions and variables.

use riscvalhalla::Elf;

/// How far past a label that says nothing of its size an address may be.
const REACH: u64 = 0x1_0000;

/// Address, size and name.
type Symbol = (u64, u64, String);

/// By address.
#[derive(Debug, Clone, Default)]
pub struct Symbols {
    code: Vec<Symbol>,
    data: Vec<Symbol>,
    /// What belongs to no section. Those of a linker script may be addresses, but may as well
    /// be sizes, so they do not name an address.
    others: Vec<Symbol>,
}

impl Symbols {
    /// Of a program that is made of several.
    pub fn of_all(elves: &[Elf]) -> Self {
        let mut all = Self::default();
        for elf in elves {
            let one = Self::of(elf);
            all.code.extend(one.code);
            all.data.extend(one.data);
            all.others.extend(one.others);
        }
        all.sorted()
    }

    fn sorted(mut self) -> Self {
        for symbols in [&mut self.code, &mut self.data, &mut self.others] {
            symbols.sort();
        }
        self
    }

    pub fn of(elf: &Elf) -> Self {
        const SHF_ALLOC: u64 = 2;
        const SHF_EXECINSTR: u64 = 4;
        const NOTYPE: u8 = 0;
        const OBJECT: u8 = 1;
        const FUNC: u8 = 2;
        const NO_SECTION: usize = 0xfff1;
        let mut all = Self::default();
        let Some(table) = elf.section(".symtab") else {
            return Self::default();
        };
        let Some(names) = elf.sections.get(table.header.link as usize) else {
            return Self::default();
        };
        for entry in table.data.as_chunks::<24>().0 {
            let word = |at: usize| u64::from_le_bytes(entry[at..at + 8].try_into().unwrap());
            let name_at = u32::from_le_bytes(entry[..4].try_into().unwrap()) as usize;
            let kind = entry[4] & 15;
            let section = u16::from_le_bytes(entry[6..8].try_into().unwrap()) as usize;
            let flags = elf.sections.get(section).map_or(0, |s| s.header.flags);
            let list = match kind {
                NOTYPE | FUNC if flags & SHF_EXECINSTR != 0 => &mut all.code,
                NOTYPE | OBJECT if flags & SHF_ALLOC != 0 => &mut all.data,
                NOTYPE if section == NO_SECTION => &mut all.others,
                _ => continue,
            };
            let name = names.data.get(name_at..).unwrap_or_default();
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            let name = String::from_utf8_lossy(&name[..end]);
            // The assembler marks where code and data begin with `$x` and the like.
            if !name.is_empty() && !name.starts_with(['$', '.']) {
                list.push((word(8), word(16), readable(&name)));
            }
        }
        all.sorted()
    }

    /// `name+0x10`, for the last label or function at or before an address.
    pub fn at(&self, addr: u64) -> Option<String> {
        name(before(&self.code, addr)?)
    }

    /// The same for a variable or function.
    pub fn at_any(&self, addr: u64) -> Option<String> {
        let found = [&self.code, &self.data].map(|symbols| before(symbols, addr));
        name(found.into_iter().flatten().min()?)
    }

    /// The address of code that someone typed: `main`, `main+0x10`, or a number in
    /// hexadecimal. A name comes first, as `add` is both.
    pub fn find(&self, text: &str) -> Result<u64, String> {
        let addr = self.locate(text, &[&self.code], |_| None, "function")?;
        match addr & 1 {
            0 => Ok(addr),
            _ => Err(format!("No instruction can be at {addr:x}, as it is odd.")),
        }
    }

    /// The same for anything in memory. It may be in a register too, of which `register`
    /// gives the value.
    pub fn find_any(
        &self,
        text: &str,
        register: impl Fn(&str) -> Option<u64>,
    ) -> Result<u64, String> {
        let all = [&self.code[..], &self.data, &self.others];
        self.locate(text, &all, register, "register, function or variable")
    }

    fn locate(
        &self,
        text: &str,
        symbols: &[&[Symbol]],
        register: impl Fn(&str) -> Option<u64>,
        what: &str,
    ) -> Result<u64, String> {
        let hex = |text: &str| {
            let digits = text.strip_prefix("0x").unwrap_or(text);
            u64::from_str_radix(digits, 16).map_err(|_| format!("{text} is no number"))
        };
        let text = text.trim();
        let whole = readable(text);
        let is_whole = symbols.iter().copied().flatten().any(|(.., known)| *known == whole);
        let (name, offset) = match text.split_once(['+', '-']) {
            // Those of Rust can have either in them.
            _ if is_whole => (&whole[..], 0),
            Some((name, offset)) => {
                let is_less = text[name.len()..].starts_with('-');
                let offset = hex(offset.trim())?;
                let offset = if is_less {
                    offset.wrapping_neg()
                } else {
                    offset
                };
                (name.trim(), offset)
            }
            None => (text, 0),
        };
        if let Some(value) = register(name) {
            return Ok(value.wrapping_add(offset));
        }
        let as_known = readable(name);
        let mut named: Vec<u64> = (symbols.iter().copied().flatten())
            .filter(|(.., known)| *known == as_known)
            .map(|(start, ..)| *start)
            .collect();
        named.sort();
        named.dedup();
        let start = match named[..] {
            [] => hex(name).map_err(|_| format!("The program has no {what} {name}."))?,
            [start] => start,
            _ => {
                // Linux has some names hundreds of times.
                const LISTED: usize = 6;
                let mut all: Vec<_> = named.iter().map(|start| format!("{start:x}")).collect();
                if all.len() > LISTED {
                    all.truncate(LISTED);
                    all.push("…".into());
                }
                let all = all.join(", ");
                return Err(format!(
                    "There is more than one {name}. Type an address: {all}."
                ));
            }
        };
        Ok(start.wrapping_add(offset))
    }
}

/// A name as it is in the source, if Rust has encoded it: `kernel::memory::USED`. Others stay
/// as they are.
fn readable(name: &str) -> String {
    match rustc_demangle::try_demangle(name) {
        Ok(name) => format!("{name:#}"),
        Err(_) => name.to_string(),
    }
}

/// The last symbol at or before an address that reaches it, with how far after it that is.
fn before(symbols: &[Symbol], addr: u64) -> Option<(u64, &str)> {
    let after = symbols.partition_point(|(start, ..)| *start <= addr);
    let (start, size, name) = symbols[..after].last()?;
    let offset = addr - start;
    let reach = if *size == 0 { REACH } else { *size };
    (offset == 0 || offset < reach).then_some((offset, name))
}

fn name((offset, name): (u64, &str)) -> Option<String> {
    Some(match offset {
        0 => name.to_string(),
        _ => format!("{name}+{offset:#x}"),
    })
}

#[cfg(test)]
mod tests {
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
        assert_eq!(readable(&format!("{encoded}.llvm.11394878223142168010")), readable(encoded));
        assert_eq!(readable("_RNvCseZnUWJHHJB7_6kernel12CORE_1_IS_UP.0"), "kernel::CORE_1_IS_UP.0");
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
}
