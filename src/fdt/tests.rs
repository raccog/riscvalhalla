use super::*;
use crate::platform::DRAM_BASE;

fn read_be_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_be_bytes(buf[off..off + 4].try_into().unwrap())
}

#[test]
fn builds_valid_fdt_header_and_blocks() {
    let dtb = build_linux_dtb(&LinuxDtbConfig {
        dram_base: DRAM_BASE,
        dram_size: 256 * 1024 * 1024,
        timebase_freq: 10_000_000,
        cmdline: "console=ttyS0 earlycon=sbi".to_string(),
        initrd: Some((0x8f00_0000, 0x8f10_0000)),
        isa: None,
        harts: 1,
        has_virtio_blk: true,
    });

    assert_eq!(read_be_u32(&dtb, 0), FDT_MAGIC);
    let totalsize = read_be_u32(&dtb, 4) as usize;
    assert_eq!(totalsize, dtb.len());
    assert_eq!(totalsize % 8, 0);

    let off_struct = read_be_u32(&dtb, 8) as usize;
    let off_strings = read_be_u32(&dtb, 12) as usize;
    let off_rsvmap = read_be_u32(&dtb, 16) as usize;
    let version = read_be_u32(&dtb, 20);
    let last_comp = read_be_u32(&dtb, 24);
    let size_strings = read_be_u32(&dtb, 32) as usize;
    let size_struct = read_be_u32(&dtb, 36) as usize;

    assert_eq!(off_rsvmap, HEADER_SIZE);
    assert_eq!(off_struct, HEADER_SIZE + RSVMAP_SIZE);
    assert_eq!(off_strings, off_struct + size_struct);
    assert!(off_strings + size_strings <= totalsize);
    assert_eq!(version, FDT_VERSION);
    assert_eq!(last_comp, FDT_LAST_COMP_VERSION);

    // Structure block begins with root node and ends with FDT_END.
    assert_eq!(read_be_u32(&dtb, off_struct), FDT_BEGIN_NODE);
    assert_eq!(read_be_u32(&dtb, off_struct + size_struct - 4), FDT_END);

    // Strings block contains expected property names.
    let strings = &dtb[off_strings..off_strings + size_strings];
    let strings_str = String::from_utf8_lossy(strings);
    assert!(strings_str.contains("bootargs\0"));
    assert!(strings_str.contains("linux,initrd-start\0"));
    assert!(strings_str.contains("timebase-frequency\0"));
    assert!(strings_str.contains("riscv,isa-extensions\0"));

    // Linux and OpenSBI go by these names.
    let structure = String::from_utf8_lossy(&dtb[off_struct..off_struct + size_struct]);
    assert!(structure.contains("rv64imafdcb_"));
    for absent in ["\0v\0", "\0h\0", "zv", "svadu", "stateen"] {
        assert!(!structure.contains(absent), "{absent:?} in the device tree");
    }
}

#[test]
fn narrowed_hart_is_described_without_what_it_lacks() {
    let isa = IsaSubset::from_name("rtl").unwrap();
    assert_eq!(isa, Some(IsaSubset::RTL));
    let dtb = build_linux_dtb(&LinuxDtbConfig {
        dram_base: DRAM_BASE,
        dram_size: 256 * 1024 * 1024,
        timebase_freq: 10_000_000,
        cmdline: String::new(),
        initrd: None,
        isa,
        harts: 1,
        has_virtio_blk: false,
    });
    let text = String::from_utf8_lossy(&dtb);
    assert!(text.contains("rv64imafdcb_"));
    for present in ["\0zifencei\0", "\0zfa\0", "\0sstc\0", "cbom-block-size"] {
        assert!(text.contains(present), "no {present:?} in the device tree");
    }
    for absent in ["\0v\0", "\0h\0", "\0svadu\0", "stateen"] {
        assert!(!text.contains(absent), "{absent:?} in the device tree");
    }
}

#[test]
fn omits_optional_initrd_and_virtio_when_disabled() {
    let dtb = build_linux_dtb(&LinuxDtbConfig {
        dram_base: DRAM_BASE,
        dram_size: 128 * 1024 * 1024,
        timebase_freq: 10_000_000,
        cmdline: "console=ttyS0".to_string(),
        initrd: None,
        isa: None,
        harts: 1,
        has_virtio_blk: false,
    });
    let text = String::from_utf8_lossy(&dtb);
    assert!(!text.contains("linux,initrd-start"));
    assert!(!text.contains("virtio_mmio"));
}
