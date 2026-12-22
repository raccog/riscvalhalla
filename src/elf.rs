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

        if elf.header.phnum > 0 {
            let phoff = elf.header.phoff as usize;
            let phentsize = elf.header.phentsize as usize;
            let phnum = elf.header.phnum as usize;
            if elf.header.phoff < HEADER_SIZE as u64
                || phentsize < 56
                || buf.len().saturating_sub(phoff) / phentsize < phnum
            {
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
                if filesz > 0 {
                    let end = file_off
                        .checked_add(filesz)
                        .ok_or(ElfError::Invalid("segment data out of bounds"))?;
                    let src = buf
                        .get(file_off..end)
                        .ok_or(ElfError::Invalid("segment data out of bounds"))?;
                    data[..filesz].copy_from_slice(src);
                }
                elf.segments.push(Segment { header: ph, data });
            }
        }

        if elf.header.shnum > 0 {
            let shoff = elf.header.shoff as usize;
            let shentsize = elf.header.shentsize as usize;
            let shnum = elf.header.shnum as usize;
            if elf.header.shoff < HEADER_SIZE as u64
                || shentsize < 64
                || buf.len().saturating_sub(shoff) / shentsize < shnum
            {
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

    fn minimal_elf64_header() -> Vec<u8> {
        let mut buf = vec![0u8; HEADER_SIZE];
        buf[0..4].copy_from_slice(b"\x7fELF");
        buf[4] = ELFCLASS64;
        buf[5] = ELFDATA2LSB;
        buf[16..18].copy_from_slice(&ET_EXEC.to_le_bytes());
        buf[18..20].copy_from_slice(&EM_RISCV.to_le_bytes());
        buf[24..32].copy_from_slice(&0x8000_0000u64.to_le_bytes());
        buf
    }

    #[test]
    fn validates_header_fields_and_segment_bounds() {
        // Bad magic, 32-bit class, and big-endian are rejected.
        let mut bad_magic = minimal_elf64_header();
        bad_magic[0] = 0;
        assert!(matches!(Elf::parse(&bad_magic), Err(ElfError::Invalid(_))));

        let mut elf32 = minimal_elf64_header();
        elf32[4] = 1;
        assert!(matches!(Elf::parse(&elf32), Err(ElfError::Invalid(_))));

        let mut big_endian = minimal_elf64_header();
        big_endian[5] = 2;
        assert!(matches!(Elf::parse(&big_endian), Err(ElfError::Invalid(_))));

        // phnum == 0 with phoff >= 64 and phentsize == 0 is valid (no segments).
        let mut zero_ph = minimal_elf64_header();
        zero_ph[32..40].copy_from_slice(&64u64.to_le_bytes());
        assert!(Elf::parse(&zero_ph).is_ok());

        // phnum > 0 with phentsize < 56 is rejected.
        let mut bad_phent = minimal_elf64_header();
        bad_phent[32..40].copy_from_slice(&64u64.to_le_bytes());
        bad_phent[54..56].copy_from_slice(&32u16.to_le_bytes());
        bad_phent[56..58].copy_from_slice(&1u16.to_le_bytes());
        bad_phent.resize(128, 0);
        assert!(matches!(Elf::parse(&bad_phent), Err(ElfError::Invalid(_))));

        // Valid PT_LOAD with filesz < memsz zero-pads BSS; truncated filesz errors.
        let mut valid = minimal_elf64_header();
        let phoff = 64u64;
        let data_off = 120u64;
        valid[32..40].copy_from_slice(&phoff.to_le_bytes());
        valid[54..56].copy_from_slice(&56u16.to_le_bytes());
        valid[56..58].copy_from_slice(&1u16.to_le_bytes());
        valid.resize(data_off as usize + 4, 0);
        valid[64..68].copy_from_slice(&PT_LOAD.to_le_bytes());
        valid[72..80].copy_from_slice(&data_off.to_le_bytes()); // offset
        valid[80..88].copy_from_slice(&0x8000_0000u64.to_le_bytes()); // vaddr
        valid[88..96].copy_from_slice(&0x8000_0000u64.to_le_bytes()); // paddr
        valid[96..104].copy_from_slice(&4u64.to_le_bytes()); // filesz
        valid[104..112].copy_from_slice(&16u64.to_le_bytes()); // memsz
        valid[data_off as usize..data_off as usize + 4].copy_from_slice(&[0x13, 0x00, 0x00, 0x00]);

        let parsed = Elf::parse(&valid).unwrap();
        assert_eq!(parsed.segments.len(), 1);
        assert_eq!(parsed.segments[0].data.len(), 16);
        assert_eq!(&parsed.segments[0].data[..4], &[0x13, 0x00, 0x00, 0x00]);
        assert_eq!(&parsed.segments[0].data[4..], &[0u8; 12]);

        // Truncate payload by 1 byte -> must error rather than zero-fill silently.
        valid.pop();
        assert!(matches!(Elf::parse(&valid), Err(ElfError::Invalid(_))));
    }

    #[test]
    fn loads_rv64ui_add_if_built() {
        let path = Path::new("riscv-tests/isa/rv64ui-p-add");
        if path.exists() {
            let elf = Elf::load(path).expect("should parse rv64ui-p-add");
            assert_eq!(elf.header.kind, ET_EXEC);
            assert_eq!(elf.header.machine, EM_RISCV);
            assert!(elf.section(".tohost").is_some());
        }
    }
}
