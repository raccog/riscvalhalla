use super::*;

#[test]
fn missing_file_errors() {
    assert!(Elf::load("nonexistent_elf_path").is_err());
}

#[test]
fn rejects_short_buffer() {
    assert!(matches!(
        Elf::parse(b"too short"),
        Err(ElfError::Invalid(_))
    ));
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
