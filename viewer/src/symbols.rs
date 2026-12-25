//! The names of a program's functions.

use riscvalhalla::Elf;

/// How far past a label that says nothing of its size an address may be.
const REACH: u64 = 0x1_0000;

#[derive(Debug, Clone, Default)]
pub struct Symbols {
    /// Address, size and name, by address.
    all: Vec<(u64, u64, String)>,
}

impl Symbols {
    /// Of a program that is made of several.
    pub fn of_all(elves: &[Elf]) -> Self {
        let mut all: Vec<_> = elves.iter().flat_map(|elf| Self::of(elf).all).collect();
        all.sort();
        Self { all }
    }

    pub fn of(elf: &Elf) -> Self {
        const SHF_EXECINSTR: u64 = 4;
        const NOTYPE: u8 = 0;
        const FUNC: u8 = 2;
        let mut all = Vec::new();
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
            let is_code = elf
                .sections
                .get(section)
                .is_some_and(|s| s.header.flags & SHF_EXECINSTR != 0);
            if !is_code || !matches!(kind, NOTYPE | FUNC) {
                continue;
            }
            let name = names.data.get(name_at..).unwrap_or_default();
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            let name = String::from_utf8_lossy(&name[..end]).into_owned();
            // The assembler marks where code and data begin with `$x` and the like.
            if !name.is_empty() && !name.starts_with(['$', '.']) {
                all.push((word(8), word(16), name));
            }
        }
        all.sort();
        Self { all }
    }

    /// `name+0x10`, for the last symbol at or before an address.
    pub fn at(&self, addr: u64) -> Option<String> {
        let after = self.all.partition_point(|(start, ..)| *start <= addr);
        let (start, size, name) = self.all[..after].last()?;
        let offset = addr - start;
        let reach = if *size == 0 { REACH } else { *size };
        match offset {
            0 => Some(name.clone()),
            _ if offset < reach => Some(format!("{name}+{offset:#x}")),
            _ => None,
        }
    }

    /// The address that someone typed: `main`, `main+0x10`, or a number in hexadecimal. A
    /// name comes first, as `add` is both.
    pub fn find(&self, text: &str) -> Result<u64, String> {
        let hex = |text: &str| u64::from_str_radix(text.strip_prefix("0x").unwrap_or(text), 16);
        let text = text.trim();
        let (name, offset) = match text.split_once('+') {
            Some((name, offset)) => {
                let offset = hex(offset.trim()).map_err(|_| format!("{offset} is no number"))?;
                (name.trim(), offset)
            }
            None => (text, 0),
        };
        let mut named: Vec<u64> = (self.all.iter())
            .filter(|(.., known)| known == name)
            .map(|(start, ..)| *start)
            .collect();
        named.dedup();
        let start = match named[..] {
            [] => hex(name).map_err(|_| format!("The program has no function {name}."))?,
            [start] => start,
            _ => {
                let all: Vec<_> = named.iter().map(|start| format!("{start:x}")).collect();
                let all = all.join(", ");
                return Err(format!(
                    "There is more than one {name}. Type an address: {all}."
                ));
            }
        };
        let addr = start.wrapping_add(offset);
        match addr & 1 {
            0 => Ok(addr),
            _ => Err(format!("No instruction can be at {addr:x}, as it is odd.")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_addresses_by_the_symbol_before() {
        let symbols = Symbols {
            all: vec![(0x100, 0x20, "main".into()), (0x200, 0, "loop".into())],
        };
        assert_eq!(symbols.at(0xff), None);
        assert_eq!(symbols.at(0x100).unwrap(), "main");
        assert_eq!(symbols.at(0x11c).unwrap(), "main+0x1c");
        assert_eq!(symbols.at(0x120), None);
        assert_eq!(symbols.at(0x204).unwrap(), "loop+0x4");
    }

    #[test]
    fn finds_what_someone_typed() {
        let symbols = Symbols {
            all: vec![
                (0x100, 0x20, "main".into()),
                (0x200, 0, "add".into()),
                (0x300, 0, "init".into()),
                (0x400, 0, "init".into()),
            ],
        };
        assert_eq!(symbols.find(" main "), Ok(0x100));
        assert_eq!(symbols.find("main+0x1c"), Ok(0x11c));
        assert_eq!(symbols.find("add"), Ok(0x200));
        assert_eq!(symbols.find("0x80000010"), Ok(0x8000_0010));
        assert_eq!(symbols.find("80000010"), Ok(0x8000_0010));
        for wrong in ["init", "nothing", "main+x", "101", ""] {
            assert!(symbols.find(wrong).is_err(), "{wrong}");
        }
    }
}
