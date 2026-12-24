use std::collections::BTreeMap;

use crate::isa::IsaSubset;
use crate::platform::{
    CLINT_BASE, CLINT_SIZE, PLIC_BASE, PLIC_SIZE, SYSCON_BASE, SYSCON_SIZE, UART_BASE, UART_IRQ,
    VIRTIO0_BASE, VIRTIO0_IRQ, VIRTIO0_SIZE,
};

pub const FDT_MAGIC: u32 = 0xd00d_feed;
const FDT_VERSION: u32 = 17;
const FDT_LAST_COMP_VERSION: u32 = 16;

const FDT_BEGIN_NODE: u32 = 0x0000_0001;
const FDT_END_NODE: u32 = 0x0000_0002;
const FDT_PROP: u32 = 0x0000_0003;
const FDT_END: u32 = 0x0000_0009;

const HEADER_SIZE: usize = 40;
// Empty memory reservation block: one 16-byte {address=0, size=0} terminator.
const RSVMAP_SIZE: usize = 16;

const PHANDLE_PLIC: u32 = 2;
const PHANDLE_SYSCON: u32 = 3;

/// The phandle of a hart's interrupt controller.
fn cpu_intc_phandle(hart: usize) -> u32 {
    if hart == 0 { 1 } else { 3 + hart as u32 }
}

/// Minimal Devicetree Blob (FDT v17) serializer.
#[derive(Debug, Default)]
pub struct FdtBuilder {
    struct_buf: Vec<u8>,
    strings_buf: Vec<u8>,
    strings_index: BTreeMap<String, u32>,
}

impl FdtBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    fn pad4(&mut self) {
        while !self.struct_buf.len().is_multiple_of(4) {
            self.struct_buf.push(0);
        }
    }

    fn intern_string(&mut self, name: &str) -> u32 {
        if let Some(&off) = self.strings_index.get(name) {
            return off;
        }
        let off = self.strings_buf.len() as u32;
        self.strings_buf.extend_from_slice(name.as_bytes());
        self.strings_buf.push(0);
        self.strings_index.insert(name.to_string(), off);
        off
    }

    pub fn begin_node(&mut self, name: &str) {
        self.struct_buf
            .extend_from_slice(&FDT_BEGIN_NODE.to_be_bytes());
        self.struct_buf.extend_from_slice(name.as_bytes());
        self.struct_buf.push(0);
        self.pad4();
    }

    pub fn end_node(&mut self) {
        self.struct_buf
            .extend_from_slice(&FDT_END_NODE.to_be_bytes());
    }

    pub fn prop_bytes(&mut self, name: &str, data: &[u8]) {
        let nameoff = self.intern_string(name);
        self.struct_buf.extend_from_slice(&FDT_PROP.to_be_bytes());
        self.struct_buf
            .extend_from_slice(&(data.len() as u32).to_be_bytes());
        self.struct_buf.extend_from_slice(&nameoff.to_be_bytes());
        self.struct_buf.extend_from_slice(data);
        self.pad4();
    }

    pub fn prop_empty(&mut self, name: &str) {
        self.prop_bytes(name, &[]);
    }

    pub fn prop_u32(&mut self, name: &str, val: u32) {
        self.prop_bytes(name, &val.to_be_bytes());
    }

    pub fn prop_u64(&mut self, name: &str, val: u64) {
        self.prop_bytes(name, &val.to_be_bytes());
    }

    pub fn prop_u32_array(&mut self, name: &str, vals: &[u32]) {
        let mut buf = Vec::with_capacity(vals.len() * 4);
        for &v in vals {
            buf.extend_from_slice(&v.to_be_bytes());
        }
        self.prop_bytes(name, &buf);
    }

    pub fn prop_reg64(&mut self, name: &str, base: u64, size: u64) {
        let mut buf = [0u8; 16];
        buf[0..8].copy_from_slice(&base.to_be_bytes());
        buf[8..16].copy_from_slice(&size.to_be_bytes());
        self.prop_bytes(name, &buf);
    }

    pub fn prop_str(&mut self, name: &str, val: &str) {
        let mut buf = Vec::with_capacity(val.len() + 1);
        buf.extend_from_slice(val.as_bytes());
        buf.push(0);
        self.prop_bytes(name, &buf);
    }

    pub fn prop_str_list(&mut self, name: &str, vals: &[&str]) {
        let total_len: usize = vals.iter().map(|s| s.len() + 1).sum();
        let mut buf = Vec::with_capacity(total_len);
        for s in vals {
            buf.extend_from_slice(s.as_bytes());
            buf.push(0);
        }
        self.prop_bytes(name, &buf);
    }

    pub fn finish(mut self) -> Vec<u8> {
        self.struct_buf.extend_from_slice(&FDT_END.to_be_bytes());

        let off_mem_rsvmap = HEADER_SIZE as u32;
        let off_dt_struct = (HEADER_SIZE + RSVMAP_SIZE) as u32;
        let size_dt_struct = self.struct_buf.len() as u32;
        let off_dt_strings = off_dt_struct + size_dt_struct;
        let size_dt_strings = self.strings_buf.len() as u32;
        let totalsize = (off_dt_strings + size_dt_strings + 7) & !7;

        let mut out = Vec::with_capacity(totalsize as usize);
        for field in [
            FDT_MAGIC,
            totalsize,
            off_dt_struct,
            off_dt_strings,
            off_mem_rsvmap,
            FDT_VERSION,
            FDT_LAST_COMP_VERSION,
            0, // boot_cpuid_phys
            size_dt_strings,
            size_dt_struct,
        ] {
            out.extend_from_slice(&field.to_be_bytes());
        }
        out.resize(HEADER_SIZE + RSVMAP_SIZE, 0);
        out.extend_from_slice(&self.struct_buf);
        out.extend_from_slice(&self.strings_buf);
        out.resize(totalsize as usize, 0);
        out
    }
}

/// Parameters controlling the generated RISC-V Linux devicetree.
#[derive(Debug, Clone)]
pub struct LinuxDtbConfig {
    pub dram_base: u64,
    pub dram_size: u64,
    pub timebase_freq: u32,
    pub cmdline: String,
    pub initrd: Option<(u64, u64)>,
    pub has_virtio_blk: bool,
    /// The part of the ISA the hart is narrowed to, if any.
    pub isa: Option<IsaSubset>,
    pub harts: usize,
}

const ISA_STRING: &str = "rv64imafdcbvh_zicbom_zicboz_zicbop_zic64b_zicntr_zicsr_zifencei_zihintntl_zihintpause_zihpm_zfa_zfhmin_zba_zbb_zbs_zicond_zimop_zcmop_zawrs_zvbb_zvkb_zvfhmin_smstateen_ssstateen_sstc_svadu_svinval_svnapot_svpbmt_sscofpmf";

const ISA_EXTENSIONS: &[&str] = &[
    "i",
    "m",
    "a",
    "f",
    "d",
    "c",
    "b",
    "v",
    "h",
    "zic64b",
    "zicbom",
    "zicbop",
    "zicboz",
    "zicntr",
    "zicond",
    "zicsr",
    "zifencei",
    "zihintntl",
    "zihintpause",
    "zihpm",
    "zimop",
    "zcmop",
    "zfa",
    "zfhmin",
    "zba",
    "zbb",
    "zbs",
    "zawrs",
    "zvbb",
    "zvkb",
    "zvfhmin",
    // Not optional: OpenSBI probes Smstateen from the CSR and opens mstateen0, but
    // KVM only opens hstateen0 if it is listed here. Without it a guest's first
    // senvcfg write traps and KVM reflects it as an illegal instruction.
    "smstateen",
    "ssstateen",
    "sscofpmf",
    "sstc",
    "svadu",
    "svinval",
    "svnapot",
    "svpbmt",
];

/// The devicetree's names for a narrowed hart: single letters, then the rest.
fn narrowed_isa(isa: IsaSubset) -> (String, Vec<&'static str>) {
    let letters = [
        (true, "i"),
        (isa.m, "m"),
        (isa.a, "a"),
        (isa.f, "f"),
        (isa.d, "d"),
        (isa.c, "c"),
    ];
    let mut names: Vec<&str> = letters
        .into_iter()
        .filter_map(|(present, name)| present.then_some(name))
        .collect();
    if isa.b {
        names.push("b");
    }
    let mut string = format!("rv64{}", names.concat());
    let mut multi = vec!["zicntr", "zicsr", "zifencei"];
    if isa.b {
        // All but V, H and what needs them or PMP and hardware A/D updates.
        multi.extend(ISA_EXTENSIONS.iter().filter(|name| {
            name.len() > 1
                && !name.starts_with("zv")
                && !["zicntr", "zicsr", "zifencei"].contains(name)
                && !["smstateen", "ssstateen", "svadu"].contains(name)
        }));
    }
    for name in &multi {
        string.push('_');
        string.push_str(name);
    }
    names.extend(multi);
    (string, names)
}

/// Builds a QEMU-virt-compatible Flattened Device Tree for booting OpenSBI and
/// Linux on riscvalhalla.
pub fn build_linux_dtb(cfg: &LinuxDtbConfig) -> Vec<u8> {
    let mut fdt = FdtBuilder::new();
    fdt.begin_node("");
    fdt.prop_u32("#address-cells", 2);
    fdt.prop_u32("#size-cells", 2);
    fdt.prop_str("compatible", "riscv-virtio");
    fdt.prop_str("model", "riscv-virtio,riscvalhalla");

    // /chosen
    fdt.begin_node("chosen");
    fdt.prop_str("bootargs", &cfg.cmdline);
    fdt.prop_str("stdout-path", &format!("/soc/serial@{UART_BASE:x}"));
    if let Some((start, end)) = cfg.initrd {
        fdt.prop_u64("linux,initrd-start", start);
        fdt.prop_u64("linux,initrd-end", end);
    }
    fdt.end_node();

    // /memory@<dram_base>
    fdt.begin_node(&format!("memory@{:x}", cfg.dram_base));
    fdt.prop_str("device_type", "memory");
    fdt.prop_reg64("reg", cfg.dram_base, cfg.dram_size);
    fdt.end_node();

    // /cpus
    fdt.begin_node("cpus");
    fdt.prop_u32("#address-cells", 1);
    fdt.prop_u32("#size-cells", 0);
    fdt.prop_u32("timebase-frequency", cfg.timebase_freq);

    for hart in 0..cfg.harts {
        fdt.begin_node(&format!("cpu@{hart:x}"));
        fdt.prop_str("device_type", "cpu");
        fdt.prop_u32("reg", hart as u32);
        fdt.prop_str("status", "okay");
        fdt.prop_str("compatible", "riscv");
        fdt.prop_str("riscv,isa-base", "rv64i");
        if let Some(isa) = cfg.isa {
            let (string, names) = narrowed_isa(isa);
            fdt.prop_str("riscv,isa", &string);
            fdt.prop_str_list("riscv,isa-extensions", &names);
        } else {
            fdt.prop_str("riscv,isa", ISA_STRING);
            fdt.prop_str_list("riscv,isa-extensions", ISA_EXTENSIONS);
        }
        if cfg.isa.is_none_or(|isa| isa.b) {
            fdt.prop_u32("riscv,cbom-block-size", 64);
            fdt.prop_u32("riscv,cboz-block-size", 64);
            fdt.prop_u32("riscv,cbop-block-size", 64);
        }
        fdt.prop_str("mmu-type", "riscv,sv39");

        fdt.begin_node("interrupt-controller");
        fdt.prop_u32("#interrupt-cells", 1);
        fdt.prop_empty("interrupt-controller");
        fdt.prop_str("compatible", "riscv,cpu-intc");
        fdt.prop_u32("phandle", cpu_intc_phandle(hart));
        fdt.end_node();

        fdt.end_node(); // cpu
    }
    fdt.end_node(); // cpus

    // /soc
    fdt.begin_node("soc");
    fdt.prop_u32("#address-cells", 2);
    fdt.prop_u32("#size-cells", 2);
    fdt.prop_str("compatible", "simple-bus");
    fdt.prop_empty("ranges");

    // SiFive test/finisher syscon for OpenSBI SRST poweroff/reboot.
    fdt.begin_node(&format!("test@{SYSCON_BASE:x}"));
    fdt.prop_u32("phandle", PHANDLE_SYSCON);
    fdt.prop_str_list("compatible", &["sifive,test1", "sifive,test0", "syscon"]);
    fdt.prop_reg64("reg", SYSCON_BASE, SYSCON_SIZE);
    fdt.end_node();

    // OpenSBI v1.9 `fdt_reset_syscon` binds `syscon-poweroff` and `syscon-reboot`
    // via `regmap` to implement SBI SRST shutdown and reboot.
    fdt.begin_node("poweroff");
    fdt.prop_str("compatible", "syscon-poweroff");
    fdt.prop_u32("regmap", PHANDLE_SYSCON);
    fdt.prop_u32("offset", 0);
    fdt.prop_u32("value", crate::syscon::FINISHER_PASS);
    fdt.end_node();

    fdt.begin_node("reboot");
    fdt.prop_str("compatible", "syscon-reboot");
    fdt.prop_u32("regmap", PHANDLE_SYSCON);
    fdt.prop_u32("offset", 0);
    fdt.prop_u32("value", crate::syscon::FINISHER_RESET);
    fdt.end_node();

    // Two interrupts of each hart, in order of hart.
    let hart_irqs = |first: u32, second: u32| -> Vec<u32> {
        (0..cfg.harts)
            .map(cpu_intc_phandle)
            .flat_map(|intc| [intc, first, intc, second])
            .collect()
    };

    // SiFive CLINT (M-mode software IRQ 3 and M-mode timer IRQ 7).
    fdt.begin_node(&format!("clint@{CLINT_BASE:x}"));
    fdt.prop_str_list("compatible", &["sifive,clint0", "riscv,clint0"]);
    fdt.prop_reg64("reg", CLINT_BASE, CLINT_SIZE);
    fdt.prop_u32_array("interrupts-extended", &hart_irqs(3, 7));
    fdt.end_node();

    // SiFive PLIC (contexts in this order: M-external IRQ 11, then S-external IRQ 9).
    fdt.begin_node(&format!("plic@{PLIC_BASE:x}"));
    fdt.prop_u32("phandle", PHANDLE_PLIC);
    fdt.prop_u32("riscv,ndev", 63);
    fdt.prop_reg64("reg", PLIC_BASE, PLIC_SIZE);
    fdt.prop_u32_array("interrupts-extended", &hart_irqs(11, 9));
    fdt.prop_empty("interrupt-controller");
    fdt.prop_str_list("compatible", &["sifive,plic-1.0.0", "riscv,plic0"]);
    fdt.prop_u32("#interrupt-cells", 1);
    fdt.prop_u32("#address-cells", 0);
    fdt.end_node();

    // NS16550A UART (1-byte register stride, PLIC IRQ 10).
    fdt.begin_node(&format!("serial@{UART_BASE:x}"));
    fdt.prop_u32("interrupts", UART_IRQ);
    fdt.prop_u32("interrupt-parent", PHANDLE_PLIC);
    fdt.prop_u32("clock-frequency", 3_686_400);
    fdt.prop_reg64("reg", UART_BASE, 0x100);
    fdt.prop_str("compatible", "ns16550a");
    fdt.end_node();

    if cfg.has_virtio_blk {
        fdt.begin_node(&format!("virtio_mmio@{VIRTIO0_BASE:x}"));
        fdt.prop_u32("interrupts", VIRTIO0_IRQ);
        fdt.prop_u32("interrupt-parent", PHANDLE_PLIC);
        fdt.prop_reg64("reg", VIRTIO0_BASE, VIRTIO0_SIZE);
        fdt.prop_str("compatible", "virtio,mmio");
        fdt.end_node();
    }

    fdt.end_node(); // soc
    fdt.end_node(); // root
    fdt.finish()
}

#[cfg(test)]
mod tests {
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

        // KVM needs both to run a guest on this hart.
        let structure = String::from_utf8_lossy(&dtb[off_struct..off_struct + size_struct]);
        assert!(structure.contains("\0h\0"));
        assert!(structure.contains("\0smstateen\0"));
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
        for absent in ["\0zvbb\0", "\0v\0", "\0h\0", "\0svadu\0", "stateen"] {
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
}
