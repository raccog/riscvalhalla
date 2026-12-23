use std::fs;
use std::process::{Command, Stdio};

use riscvalhalla::csr::{
    MEPC, MSTATUS, MSTATUS_MPP_MASK, MSTATUS_MPP_SHIFT, PMPADDR0, PMPCFG0, PMPCFG_A_NAPOT,
    PMPCFG_R, PMPCFG_W, PMPCFG_X, Privilege,
};
use riscvalhalla::fdt::{LinuxDtbConfig, build_linux_dtb};
use riscvalhalla::platform::{
    DRAM_BASE, LINUX_DEFAULT_CMDLINE, LINUX_KERNEL_OFFSET, LINUX_TIMEBASE_FREQ, LinuxLoadConfig,
    SYSCON_BASE, UART_BASE, load_linux,
};
use riscvalhalla::syscon::{FINISHER_PASS, FINISHER_RESET};
use riscvalhalla::uart::UART_REG_RBR_THR_DLL;
use riscvalhalla::{Syscon, SysconAction};

struct Asm {
    words: Vec<u32>,
}

impl Asm {
    fn new() -> Self {
        Self { words: Vec::new() }
    }

    fn emit(&mut self, w: u32) -> usize {
        let idx = self.words.len();
        self.words.push(w);
        idx
    }

    fn lui(&mut self, rd: u32, imm20: u32) {
        self.emit(((imm20 & 0xf_ffff) << 12) | (rd << 7) | 0x37);
    }

    fn addi(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit((((imm as u32) & 0xfff) << 20) | (rs1 << 15) | (rd << 7) | 0x13);
    }

    fn srli(&mut self, rd: u32, rs1: u32, shamt: u32) {
        self.emit(((shamt & 0x3f) << 20) | (rs1 << 15) | (5 << 12) | (rd << 7) | 0x13);
    }

    fn lwu(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit((((imm as u32) & 0xfff) << 20) | (rs1 << 15) | (6 << 12) | (rd << 7) | 0x03);
    }

    fn sb(&mut self, rs1: u32, rs2: u32, imm: i32) {
        let u = imm as u32;
        self.emit((((u >> 5) & 0x7f) << 25) | (rs2 << 20) | (rs1 << 15) | ((u & 0x1f) << 7) | 0x23);
    }

    fn sw(&mut self, rs1: u32, rs2: u32, imm: i32) {
        let u = imm as u32;
        self.emit(
            (((u >> 5) & 0x7f) << 25)
                | (rs2 << 20)
                | (rs1 << 15)
                | (2 << 12)
                | ((u & 0x1f) << 7)
                | 0x23,
        );
    }

    fn bne(&mut self, rs1: u32, rs2: u32, off: i32) -> usize {
        self.emit(encode_branch(1, rs1, rs2, off))
    }

    fn beq(&mut self, rs1: u32, rs2: u32, off: i32) -> usize {
        self.emit(encode_branch(0, rs1, rs2, off))
    }

    fn csrrw(&mut self, rd: u32, csr: u16, rs1: u32) {
        self.emit(((csr as u32) << 20) | (rs1 << 15) | (1 << 12) | (rd << 7) | 0x73);
    }

    fn csrrs(&mut self, rd: u32, csr: u16, rs1: u32) {
        self.emit(((csr as u32) << 20) | (rs1 << 15) | (2 << 12) | (rd << 7) | 0x73);
    }

    fn csrrc(&mut self, rd: u32, csr: u16, rs1: u32) {
        self.emit(((csr as u32) << 20) | (rs1 << 15) | (3 << 12) | (rd << 7) | 0x73);
    }

    fn mret(&mut self) {
        self.emit(0x3020_0073);
    }

    fn wfi(&mut self) {
        self.emit(0x1050_0073);
    }

    fn load_u32(&mut self, rd: u32, val: u32) {
        let lo = (val & 0xfff) as i32;
        let lo_signed = if lo >= 0x800 { lo - 0x1000 } else { lo };
        let hi = val.wrapping_sub(lo_signed as u32) >> 12;
        self.lui(rd, hi);
        if lo_signed != 0 {
            self.addi(rd, rd, lo_signed);
        }
    }

    fn emit_puts(&mut self, uart_reg: u32, tmp: u32, s: &[u8]) {
        for &b in s {
            self.addi(tmp, 0, b as i32);
            self.sb(uart_reg, tmp, UART_REG_RBR_THR_DLL as i32);
        }
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.words.len() * 4);
        for &w in &self.words {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out
    }
}

fn encode_branch(funct3: u32, rs1: u32, rs2: u32, off: i32) -> u32 {
    let u = off as u32;
    let imm12 = (u >> 12) & 1;
    let imm10_5 = (u >> 5) & 0x3f;
    let imm4_1 = (u >> 1) & 0xf;
    let imm11 = (u >> 11) & 1;
    (imm12 << 31)
        | (imm10_5 << 25)
        | (rs2 << 20)
        | (rs1 << 15)
        | (funct3 << 12)
        | (imm4_1 << 8)
        | (imm11 << 7)
        | 0x63
}

/// Builds a minimal M-mode firmware image that validates `a0 == 0` and the FDT
/// magic at `a1`, prints `"SBI\n"`, opens a catch-all PMP region, and `mret`s
/// into S-mode at `DRAM_BASE + LINUX_KERNEL_OFFSET` preserving `a0`/`a1`.
fn build_mini_opensbi() -> Vec<u8> {
    let mut a = Asm::new();
    // Fail spin if a0 != 0.
    a.bne(10, 0, 0);
    // Load first 4 bytes at a1 (FDT_MAGIC in big-endian == 0xedfe0dd0 little-endian).
    a.lwu(5, 11, 0);
    a.load_u32(6, 0xedfe_0dd0);
    // Zero-extend t1 (x6) via masking with srli/slli? load_u32 sign-extends 0xedfe_0dd0;
    // lwu zero-extends, so mask with addi -1 >> 32 instead: shift t1 right 0? No, compare low 32
    // by sign-extending via addiw (addi is 64-bit; emit addiw rd, rs1, 0 = opcode 0x1b).
    a.emit((5 << 15) | (5 << 7) | 0x1b); // addiw t0, t0, 0 (sign-extend t0 to match load_u32)
    a.bne(5, 6, 0);

    a.lui(20, (UART_BASE >> 12) as u32);
    a.emit_puts(20, 5, b"SBI\n");

    // Configure catch-all PMP entry 0 (NAPOT RWX over full 56-bit address space).
    a.addi(5, 0, -1);
    a.srli(5, 5, 10); // 0x003f_ffff_ffff_ffff
    a.csrrw(0, PMPADDR0, 5);
    a.addi(5, 0, (PMPCFG_A_NAPOT | PMPCFG_R | PMPCFG_W | PMPCFG_X) as i32);
    a.csrrw(0, PMPCFG0, 5);

    // Prepare mstatus.MPP = Supervisor (1) and mepc = DRAM_BASE + LINUX_KERNEL_OFFSET.
    a.load_u32(5, MSTATUS_MPP_MASK as u32);
    a.csrrc(0, MSTATUS, 5);
    a.load_u32(5, (1u32) << MSTATUS_MPP_SHIFT);
    a.csrrs(0, MSTATUS, 5);

    let kernel_addr = (DRAM_BASE + LINUX_KERNEL_OFFSET) as u32;
    a.load_u32(5, kernel_addr);
    // Clear upper sign-extended bits from load_u32 since 0x8020_0000 has bit 31 set.
    a.emit(((32u32) << 20) | (5 << 15) | (1 << 12) | (5 << 7) | 0x13); // slli t0, t0, 32
    a.srli(5, 5, 32);
    a.csrrw(0, MEPC, 5);
    a.mret();

    a.to_bytes()
}

/// Builds a minimal S-mode kernel image that checks `a0 == 0` and the FDT magic
/// at `a1`, prints `"LINUX\n"`, and writes `finisher_cmd` to `SYSCON_BASE`.
fn build_mini_kernel(finisher_cmd: u32) -> Vec<u8> {
    let mut a = Asm::new();
    a.bne(10, 0, 0);
    a.lwu(5, 11, 0);
    a.emit((5 << 15) | (5 << 7) | 0x1b); // addiw t0, t0, 0
    a.load_u32(6, 0xedfe_0dd0);
    a.bne(5, 6, 0);

    a.lui(20, (UART_BASE >> 12) as u32);
    a.emit_puts(20, 5, b"LINUX\n");

    a.lui(21, (SYSCON_BASE >> 12) as u32);
    a.load_u32(5, finisher_cmd);
    a.sw(21, 5, 0);

    a.wfi();
    a.beq(0, 0, -4);
    a.to_bytes()
}

#[test]
fn linux_platform_mini_opensbi_and_kernel_boot_and_poweroff() {
    let opensbi = build_mini_opensbi();
    let kernel = build_mini_kernel(FINISHER_PASS);
    let initrd = b"fake-initramfs-payload";

    let (mut hart, dtb_addr) = load_linux(LinuxLoadConfig {
        opensbi: &opensbi,
        kernel: &kernel,
        initrd: Some(initrd),
        dtb: None,
        disk: None,
        cmdline: LINUX_DEFAULT_CMDLINE,
        dram_size: 4 * 1024 * 1024,
        isa: None,
        harts: 1,
    })
    .expect("load_linux");

    assert_eq!(hart.pc, DRAM_BASE);
    assert_eq!(hart.regs.get(10), 0);
    assert_eq!(hart.regs.get(11), dtb_addr);

    for _ in 0..500 {
        hart.step();
        if hart
            .bus
            .device::<Syscon>(SYSCON_BASE)
            .and_then(Syscon::action)
            .is_some()
        {
            break;
        }
    }

    assert_eq!(hart.csrs.privilege, Privilege::Supervisor);
    assert_eq!(hart.bus.uart().unwrap().tx_string(), "SBI\nLINUX\n");
    assert_eq!(
        hart.bus
            .device::<Syscon>(SYSCON_BASE)
            .and_then(Syscon::action),
        Some(SysconAction::Poweroff(0))
    );
}

#[test]
fn linux_binary_boots_mini_stack_and_handles_poweroff_and_reboot() {
    let tmp = std::env::temp_dir().join(format!("riscvalhalla-linux-test-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let sbi_path = tmp.join("fw_jump.bin");
    let kernel_path = tmp.join("Image");
    let reboot_kernel_path = tmp.join("Image.reboot");

    fs::write(&sbi_path, build_mini_opensbi()).unwrap();
    fs::write(&kernel_path, build_mini_kernel(FINISHER_PASS)).unwrap();
    fs::write(&reboot_kernel_path, build_mini_kernel(FINISHER_RESET)).unwrap();

    // Poweroff exits 0 cleanly without hitting --max-steps.
    let output = Command::new(env!("CARGO_BIN_EXE_linux"))
        .arg(&sbi_path)
        .arg(&kernel_path)
        .args(["--dram-mb", "4", "--max-steps", "5000"])
        .output()
        .expect("run linux binary");
    assert!(
        output.status.success(),
        "linux exited with {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "SBI\nLINUX\n");

    // Reboot with --no-reboot exits 0 cleanly after one boot.
    let output = Command::new(env!("CARGO_BIN_EXE_linux"))
        .arg(&sbi_path)
        .arg(&reboot_kernel_path)
        .args(["--dram-mb", "4", "--max-steps", "5000", "--no-reboot"])
        .output()
        .expect("run linux binary with --no-reboot");
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "SBI\nLINUX\n");

    // Without --no-reboot, a rebooting guest boots a second time.
    let output = Command::new(env!("CARGO_BIN_EXE_linux"))
        .arg(&sbi_path)
        .arg(&reboot_kernel_path)
        .args([
            "--dram-mb",
            "4",
            "--max-steps",
            "5000",
            "--until",
            "SBI\nLINUX\nSBI\nLINUX\n",
        ])
        .output()
        .expect("run linux binary reboot loop");
    assert!(output.status.success());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn generated_dtb_decompiles_cleanly_with_dtc_if_installed() {
    let dtc = ["/opt/homebrew/bin/dtc", "dtc"]
        .into_iter()
        .find(|bin| Command::new(bin).arg("--version").output().is_ok());
    let Some(dtc) = dtc else {
        return;
    };

    let dtb = build_linux_dtb(&LinuxDtbConfig {
        dram_base: DRAM_BASE,
        dram_size: 256 * 1024 * 1024,
        timebase_freq: LINUX_TIMEBASE_FREQ,
        cmdline: LINUX_DEFAULT_CMDLINE.to_string(),
        initrd: Some((0x8f00_0000, 0x8f10_0000)),
        has_virtio_blk: true,
        isa: None,
        // Two, so that dtc also checks the names and phandles of the second.
        harts: 2,
    });

    let mut child = Command::new(dtc)
        .args(["-I", "dtb", "-O", "dts", "-q"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn dtc");
    use std::io::Write;
    child.stdin.take().unwrap().write_all(&dtb).unwrap();
    let out = child.wait_with_output().expect("wait dtc");
    assert!(
        out.status.success(),
        "dtc rejected generated DTB: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dts = String::from_utf8_lossy(&out.stdout);
    assert!(dts.contains("ns16550a"), "missing uart in dts:\n{dts}");
    assert!(
        dts.contains("sifive,plic-1.0.0"),
        "missing plic in dts:\n{dts}"
    );
    assert!(
        dts.contains("sifive,clint0"),
        "missing clint in dts:\n{dts}"
    );
    assert!(
        dts.contains("sifive,test1"),
        "missing syscon in dts:\n{dts}"
    );
    assert!(
        dts.contains("virtio,mmio"),
        "missing virtio_mmio in dts:\n{dts}"
    );
    assert!(
        dts.contains("linux,initrd-start"),
        "missing initrd in dts:\n{dts}"
    );
}
