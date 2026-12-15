use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

pub const ET_EXEC: u16 = 2;
pub const PT_LOAD: u32 = 1;
pub const EI_NIDENT: usize = 16;
pub const ELFCLASS64: u8 = 2;
pub const ELFDATA2LSB: u8 = 1;
pub const EM_RISCV: u16 = 243;

const HEADER_SIZE: usize = 64;
const SHT_STRTAB: u32 = 3;

#[derive(Debug)]
pub enum ElfError {
    Io(io::Error),
    Invalid(&'static str),
}

impl From<io::Error> for ElfError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl fmt::Display for ElfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "failed to read ELF file: {e}"),
            Self::Invalid(msg) => write!(f, "invalid ELF: {msg}"),
        }
    }
}

impl std::error::Error for ElfError {}

#[derive(Debug, Clone, Default)]
pub struct ElfHeader {
    pub ident: [u8; EI_NIDENT],
    pub kind: u16,
    pub machine: u16,
    pub version: u32,
    pub entry: u64,
    pub phoff: u64,
    pub shoff: u64,
    pub flags: u32,
    pub ehsize: u16,
    pub phentsize: u16,
    pub phnum: u16,
    pub shentsize: u16,
    pub shnum: u16,
    pub shstrndx: u16,
}

#[derive(Debug, Clone, Default)]
pub struct ProgramHeader {
    pub kind: u32,
    pub flags: u32,
    pub offset: u64,
    pub vaddr: u64,
    pub paddr: u64,
    pub filesz: u64,
    pub memsz: u64,
    pub align: u64,
}

#[derive(Debug, Clone)]
pub struct Segment {
    pub header: ProgramHeader,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct SectionHeader {
    pub name: u32,
    pub kind: u32,
    pub flags: u64,
    pub addr: u64,
    pub offset: u64,
    pub size: u64,
    pub link: u32,
    pub info: u32,
    pub addralign: u64,
    pub entsize: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Section {
    pub header: SectionHeader,
    pub name: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct Elf {
    pub header: ElfHeader,
    pub segments: Vec<Segment>,
    pub sections: Vec<Section>,
    pub strtab: Section,
    pub shstrtab: Section,
}

fn read_u16(buf: &[u8], off: usize) -> Result<u16, ElfError> {
    let bytes: [u8; 2] = buf
        .get(off..off + 2)
        .ok_or(ElfError::Invalid("truncated u16"))?
        .try_into()
        .unwrap();
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32(buf: &[u8], off: usize) -> Result<u32, ElfError> {
    let bytes: [u8; 4] = buf
        .get(off..off + 4)
        .ok_or(ElfError::Invalid("truncated u32"))?
        .try_into()
        .unwrap();
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64(buf: &[u8], off: usize) -> Result<u64, ElfError> {
    let bytes: [u8; 8] = buf
        .get(off..off + 8)
        .ok_or(ElfError::Invalid("truncated u64"))?
        .try_into()
        .unwrap();
    Ok(u64::from_le_bytes(bytes))
}

fn read_cstr(table: &[u8], start: usize) -> String {
    let Some(slice) = table.get(start..) else {
        return String::new();
    };
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).into_owned()
}

impl Elf {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ElfError> {
        let buf = fs::read(path)?;
        Self::parse(&buf)
    }

    pub fn parse(buf: &[u8]) -> Result<Self, ElfError> {
        if buf.len() < HEADER_SIZE {
            return Err(ElfError::Invalid("file smaller than ELF64 header"));
        }

        let mut ident = [0u8; EI_NIDENT];
        ident.copy_from_slice(&buf[..EI_NIDENT]);
        if &ident[0..4] != b"\x7fELF" {
            return Err(ElfError::Invalid("bad ELF magic"));
        }
        if ident[4] != ELFCLASS64 {
            return Err(ElfError::Invalid("not a 64-bit ELF"));
        }
        if ident[5] != ELFDATA2LSB {
            return Err(ElfError::Invalid("not a little-endian ELF"));
        }

        let header = ElfHeader {
            ident,
            kind: read_u16(buf, 16)?,
            machine: read_u16(buf, 18)?,
            version: read_u32(buf, 20)?,
            entry: read_u64(buf, 24)?,
            phoff: read_u64(buf, 32)?,
            shoff: read_u64(buf, 40)?,
            flags: read_u32(buf, 48)?,
            ehsize: read_u16(buf, 52)?,
            phentsize: read_u16(buf, 54)?,
            phnum: read_u16(buf, 56)?,
            shentsize: read_u16(buf, 58)?,
            shnum: read_u16(buf, 60)?,
            shstrndx: read_u16(buf, 62)?,
        };

        let mut elf = Elf {
            header,
            ..Default::default()
        };

        if elf.header.phoff >= HEADER_SIZE as u64 {
            let phoff = elf.header.phoff as usize;
            let phentsize = elf.header.phentsize as usize;
            let phnum = elf.header.phnum as usize;
            if phentsize == 0 || buf.len().saturating_sub(phoff) / phentsize < phnum {
                return Err(ElfError::Invalid("segment table out of bounds"));
            }
            for i in 0..phnum {
                let off = phoff + i * phentsize;
                let ph = ProgramHeader {
                    kind: read_u32(buf, off)?,
                    flags: read_u32(buf, off + 4)?,
                    offset: read_u64(buf, off + 8)?,
                    vaddr: read_u64(buf, off + 16)?,
                    paddr: read_u64(buf, off + 24)?,
                    filesz: read_u64(buf, off + 32)?,
                    memsz: read_u64(buf, off + 40)?,
                    align: read_u64(buf, off + 48)?,
                };
                let len = ph.memsz.max(ph.filesz) as usize;
                let mut data = vec![0u8; len];
                let file_off = ph.offset as usize;
                let filesz = ph.filesz as usize;
                if let Some(src) = buf.get(file_off..file_off.saturating_add(filesz)) {
                    data[..filesz].copy_from_slice(src);
                }
                elf.segments.push(Segment { header: ph, data });
            }
        }

        if elf.header.shoff >= HEADER_SIZE as u64 {
            let shoff = elf.header.shoff as usize;
            let shentsize = elf.header.shentsize as usize;
            let shnum = elf.header.shnum as usize;
            if shentsize == 0 || buf.len().saturating_sub(shoff) / shentsize < shnum {
                return Err(ElfError::Invalid("section table out of bounds"));
            }
            for i in 0..shnum {
                let off = shoff + i * shentsize;
                let sh = SectionHeader {
                    name: read_u32(buf, off)?,
                    kind: read_u32(buf, off + 4)?,
                    flags: read_u64(buf, off + 8)?,
                    addr: read_u64(buf, off + 16)?,
                    offset: read_u64(buf, off + 24)?,
                    size: read_u64(buf, off + 32)?,
                    link: read_u32(buf, off + 40)?,
                    info: read_u32(buf, off + 44)?,
                    addralign: read_u64(buf, off + 48)?,
                    entsize: read_u64(buf, off + 56)?,
                };
                let mut data = vec![0u8; sh.size as usize];
                let file_off = sh.offset as usize;
                let size = sh.size as usize;
                if let Some(src) = buf.get(file_off..file_off.saturating_add(size)) {
                    data.copy_from_slice(src);
                }
                let section = Section {
                    header: sh,
                    name: String::new(),
                    data,
                };
                if section.header.kind == SHT_STRTAB {
                    if i == elf.header.shstrndx as usize {
                        elf.shstrtab = section.clone();
                    } else {
                        elf.strtab = section.clone();
                    }
                }
                elf.sections.push(section);
            }
            for section in &mut elf.sections {
                section.name = read_cstr(&elf.shstrtab.data, section.header.name as usize);
            }
        }

        Ok(elf)
    }

    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_errors() {
        assert!(Elf::load("nonexistent_elf_path").is_err());
    }

    #[test]
    fn rejects_short_buffer() {
        assert!(matches!(Elf::parse(b"too short"), Err(ElfError::Invalid(_))));
    }

    #[test]
    fn loads_rv64ui_add_if_built() {
        let path = Path::new("../riscv-tests/isa/rv64ui-p-add");
        if path.exists() {
            let elf = Elf::load(path).expect("should parse rv64ui-p-add");
            assert_eq!(elf.header.kind, ET_EXEC);
            assert_eq!(elf.header.machine, EM_RISCV);
            assert!(elf.section(".tohost").is_some());
        }
    }
}
