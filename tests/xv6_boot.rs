use std::fs;
use std::process::Command;

use riscvalhalla::csr::*;
use riscvalhalla::elf::{ELFCLASS64, ELFDATA2LSB, EM_RISCV, ET_EXEC, PT_LOAD};
use riscvalhalla::platform::{DRAM_BASE, PLIC_BASE, UART_BASE, UART_IRQ, VIRTIO0_BASE, VIRTIO0_IRQ};
use riscvalhalla::uart::{IER_ERBFI, IER_ETBEI, UART_REG_IIR_FCR, UART_REG_LCR, UART_REG_RBR_THR_DLL};
use riscvalhalla::virtio::*;
use riscvalhalla::{Elf, platform::load_xv6};

// Minimal RV64I/Zicsr assembler for building a realistic S-mode mini-kernel ELF.
struct Asm {
    words: Vec<u32>,
}

impl Asm {
    fn new() -> Self {
        Self { words: Vec::new() }
    }

    fn pc(&self, base: u64) -> u64 {
        base + (self.words.len() as u64) * 4
    }

    fn emit(&mut self, w: u32) -> usize {
        let idx = self.words.len();
        self.words.push(w);
        idx
    }

    fn lui(&mut self, rd: u32, imm20: u32) {
        self.emit(((imm20 & 0xf_ffff) << 12) | (rd << 7) | 0x37);
    }

    fn auipc(&mut self, rd: u32, imm20: u32) {
        self.emit(((imm20 & 0xf_ffff) << 12) | (rd << 7) | 0x17);
    }

    fn addi(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit((((imm as u32) & 0xfff) << 20) | (rs1 << 15) | (rd << 7) | 0x13);
    }

    fn slli(&mut self, rd: u32, rs1: u32, shamt: u32) {
        self.emit(((shamt & 0x3f) << 20) | (rs1 << 15) | (1 << 12) | (rd << 7) | 0x13);
    }

    fn srli(&mut self, rd: u32, rs1: u32, shamt: u32) {
        self.emit(((shamt & 0x3f) << 20) | (rs1 << 15) | (5 << 12) | (rd << 7) | 0x13);
    }

    fn add(&mut self, rd: u32, rs1: u32, rs2: u32) {
        self.emit((rs2 << 20) | (rs1 << 15) | (rd << 7) | 0x33);
    }

    fn or(&mut self, rd: u32, rs1: u32, rs2: u32) {
        self.emit((rs2 << 20) | (rs1 << 15) | (6 << 12) | (rd << 7) | 0x33);
    }

    fn lbu(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit((((imm as u32) & 0xfff) << 20) | (rs1 << 15) | (4 << 12) | (rd << 7) | 0x03);
    }

    fn lw(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit((((imm as u32) & 0xfff) << 20) | (rs1 << 15) | (2 << 12) | (rd << 7) | 0x03);
    }

    fn ld(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit((((imm as u32) & 0xfff) << 20) | (rs1 << 15) | (3 << 12) | (rd << 7) | 0x03);
    }

    fn sb(&mut self, rs1: u32, rs2: u32, imm: i32) {
        let u = imm as u32;
        self.emit((((u >> 5) & 0x7f) << 25) | (rs2 << 20) | (rs1 << 15) | ((u & 0x1f) << 7) | 0x23);
    }

    fn sh(&mut self, rs1: u32, rs2: u32, imm: i32) {
        let u = imm as u32;
        self.emit(
            (((u >> 5) & 0x7f) << 25)
                | (rs2 << 20)
                | (rs1 << 15)
                | (1 << 12)
                | ((u & 0x1f) << 7)
                | 0x23,
        );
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

    fn sd(&mut self, rs1: u32, rs2: u32, imm: i32) {
        let u = imm as u32;
        self.emit(
            (((u >> 5) & 0x7f) << 25)
                | (rs2 << 20)
                | (rs1 << 15)
                | (3 << 12)
                | ((u & 0x1f) << 7)
                | 0x23,
        );
    }

    fn beq(&mut self, rs1: u32, rs2: u32, off: i32) -> usize {
        self.emit(encode_branch(0, rs1, rs2, off))
    }

    fn bne(&mut self, rs1: u32, rs2: u32, off: i32) -> usize {
        self.emit(encode_branch(1, rs1, rs2, off))
    }

    fn patch_branch(&mut self, idx: usize, target_idx: usize) {
        let off = ((target_idx as i32) - (idx as i32)) * 4;
        let old = self.words[idx];
        let funct3 = (old >> 12) & 0x7;
        let rs1 = (old >> 15) & 0x1f;
        let rs2 = (old >> 20) & 0x1f;
        self.words[idx] = encode_branch(funct3, rs1, rs2, off);
    }

    fn csrrw(&mut self, rd: u32, csr: u16, rs1: u32) {
        self.emit(((csr as u32) << 20) | (rs1 << 15) | (1 << 12) | (rd << 7) | 0x73);
    }

    fn csrrs(&mut self, rd: u32, csr: u16, rs1: u32) {
        self.emit(((csr as u32) << 20) | (rs1 << 15) | (2 << 12) | (rd << 7) | 0x73);
    }

    fn csrrsi(&mut self, rd: u32, csr: u16, uimm: u32) {
        self.emit(((csr as u32) << 20) | ((uimm & 0x1f) << 15) | (6 << 12) | (rd << 7) | 0x73);
    }

    fn mret(&mut self) {
        self.emit(0x3020_0073);
    }

    fn sret(&mut self) {
        self.emit(0x1020_0073);
    }

    fn wfi(&mut self) {
        self.emit(0x1050_0073);
    }

    fn sfence_vma(&mut self) {
        self.emit(0x1200_0073);
    }

    /// Load an arbitrary 64-bit constant into `rd` using `li32` halves + shift.
    fn li64(&mut self, rd: u32, tmp: u32, val: u64) {
        if (val as i64) >= -2048 && (val as i64) <= 2047 {
            self.addi(rd, 0, val as i32);
            return;
        }
        let hi = (val >> 32) as u32;
        let lo = val as u32;
        if hi == 0 && (lo as i32) >= 0 {
            self.li32(rd, lo);
            return;
        }
        self.li32(rd, hi);
        self.slli(rd, rd, 32);
        if lo != 0 {
            // Load unsigned 32-bit `lo` into `tmp` without sign-extension contamination.
            self.li32(tmp, lo);
            self.slli(tmp, tmp, 32);
            self.srli(tmp, tmp, 32);
            self.or(rd, rd, tmp);
        }
    }

    fn li32(&mut self, rd: u32, val: u32) {
        let lo = (val & 0xfff) as i32;
        let lo_sext = if lo >= 0x800 { lo - 0x1000 } else { lo };
        let hi = ((val as i32).wrapping_sub(lo_sext) as u32) >> 12;
        if hi != 0 {
            self.lui(rd, hi);
            if lo_sext != 0 {
                self.addi(rd, rd, lo_sext);
            }
        } else {
            self.addi(rd, 0, lo_sext);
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
    let b12 = (u >> 12) & 1;
    let b11 = (u >> 11) & 1;
    let b10_5 = (u >> 5) & 0x3f;
    let b4_1 = (u >> 1) & 0xf;
    (b12 << 31)
        | (b10_5 << 25)
        | (rs2 << 20)
        | (rs1 << 15)
        | (funct3 << 12)
        | (b4_1 << 8)
        | (b11 << 7)
        | 0x63
}

/// Wrap raw RV64 machine code loaded at `DRAM_BASE` in a minimal valid ELF64.
fn wrap_elf64(entry: u64, code: &[u8]) -> Vec<u8> {
    let ehdr_size = 64usize;
    let phdr_size = 56usize;
    let code_off = (ehdr_size + phdr_size) as u64;
    let mut buf = vec![0u8; code_off as usize + code.len()];

    // e_ident
    buf[0..4].copy_from_slice(b"\x7fELF");
    buf[4] = ELFCLASS64;
    buf[5] = ELFDATA2LSB;
    buf[6] = 1;
    // e_type, e_machine, e_version
    buf[16..18].copy_from_slice(&ET_EXEC.to_le_bytes());
    buf[18..20].copy_from_slice(&EM_RISCV.to_le_bytes());
    buf[20..24].copy_from_slice(&1u32.to_le_bytes());
    // e_entry, e_phoff
    buf[24..32].copy_from_slice(&entry.to_le_bytes());
    buf[32..40].copy_from_slice(&(ehdr_size as u64).to_le_bytes());
    // e_ehsize, e_phentsize, e_phnum
    buf[52..54].copy_from_slice(&(ehdr_size as u16).to_le_bytes());
    buf[54..56].copy_from_slice(&(phdr_size as u16).to_le_bytes());
    buf[56..58].copy_from_slice(&1u16.to_le_bytes());

    // Program header: single PT_LOAD at entry
    let p = ehdr_size;
    buf[p..p + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
    buf[p + 4..p + 8].copy_from_slice(&7u32.to_le_bytes()); // PF_R|W|X
    buf[p + 8..p + 16].copy_from_slice(&code_off.to_le_bytes());
    buf[p + 16..p + 24].copy_from_slice(&entry.to_le_bytes());
    buf[p + 24..p + 32].copy_from_slice(&entry.to_le_bytes());
    let sz = code.len() as u64;
    buf[p + 32..p + 40].copy_from_slice(&sz.to_le_bytes());
    buf[p + 40..p + 48].copy_from_slice(&sz.to_le_bytes());
    buf[p + 48..p + 56].copy_from_slice(&0x1000u64.to_le_bytes());

    buf[code_off as usize..].copy_from_slice(code);
    buf
}

/// Builds a miniature xv6-style kernel ELF that exercises every xv6 hardware
/// path: M-mode PMP + Sstc + delegation + `mret` to S-mode, Sv39 paging with
/// A=0/D=0 PTEs, PLIC S-mode external interrupts, 16550 UART TX/RX, VirtIO-blk
/// v2 read + write DMA with IRQ completion, and Sstc supervisor timer ticks.
fn build_xv6_smoke_kernel_elf() -> Vec<u8> {
    let base = DRAM_BASE;
    // Physical page layout above code page (0x8000_0000):
    let root_pt = base + 0x1000;
    let desc_base = base + 0x2000;
    let avail_base = base + 0x3000;
    let used_base = base + 0x4000;
    let req_addr = base + 0x5000;
    let data_addr = base + 0x6000;
    let status_addr = base + 0x7000;
    let flags_addr = base + 0x8000; // [0]=disk_done, [8]=timer_done

    let mut a = Asm::new();

    // --- M-mode start() (mirroring xv6-riscv kernel/start.c) ---
    // Unlock physical memory via PMP CSRs.
    a.li64(5, 6, 0x003f_ffff_ffff_ffff);
    a.csrrw(0, PMPADDR0, 5);
    a.addi(5, 0, 0xf);
    a.csrrw(0, PMPCFG0, 5);

    // Delegate all exceptions and supervisor interrupts to S-mode.
    a.li32(5, 0xffff);
    a.csrrw(0, MEDELEG, 5);
    a.csrrw(0, MIDELEG, 5);

    // Enable SEIE and STIE in sie.
    a.li32(5, (MIP_SEIP | MIP_STIP) as u32);
    a.csrrs(0, SIE, 5);

    // Enable Sstc (menvcfg.STCE) and mcounteren.TM, then arm stimecmp.
    a.li64(5, 6, MENVCFG_STCE);
    a.csrrs(0, MENVCFG, 5);
    a.addi(5, 0, 2);
    a.csrrs(0, MCOUNTEREN, 5);
    a.csrrs(5, TIME, 0);
    a.addi(5, 5, 800);
    a.csrrw(0, STIMECMP, 5);

    // Set mstatus.MPP = Supervisor (1 << 11) and mepc = s_main (patched below).
    a.li32(5, (1 << MSTATUS_MPP_SHIFT) as u32);
    a.csrrw(0, MSTATUS, 5);
    let patch_mepc_auipc = a.words.len();
    a.auipc(5, 0);
    a.addi(5, 5, 0);
    a.csrrw(0, MEPC, 5);
    a.mret();

    // --- S-mode trap handler (stvec target) ---
    let trap_pc = a.pc(base);
    a.csrrs(10, SCAUSE, 0); // a0 = scause
    a.li64(11, 12, (1u64 << 63) | 5); // SupervisorTimer
    let br_not_timer = a.bne(10, 11, 0);
    // Timer interrupt: re-arm stimecmp far ahead and set flags[8] = 1.
    a.li64(11, 12, 0x000f_ffff);
    a.csrrs(12, TIME, 0);
    a.add(11, 11, 12);
    a.csrrw(0, STIMECMP, 11);
    a.li64(11, 12, flags_addr);
    a.addi(12, 0, 1);
    a.sd(11, 12, 8);
    a.sret();

    let not_timer_idx = a.words.len();
    a.patch_branch(br_not_timer, not_timer_idx);

    // External interrupt: claim from PLIC S-mode context (0x0c20_1004).
    a.li32(11, (PLIC_BASE + 0x0020_1004) as u32);
    a.lw(12, 11, 0); // a2 = claimed irq

    // If irq == VIRTIO0_IRQ (1): ack virtio interrupt and set flags[0] = 1.
    a.addi(13, 0, VIRTIO0_IRQ as i32);
    let br_not_virtio = a.bne(12, 13, 0);
    a.li32(14, VIRTIO0_BASE as u32);
    a.lw(15, 14, VIRTIO_MMIO_INTERRUPT_STATUS as i32);
    a.sw(14, 15, VIRTIO_MMIO_INTERRUPT_ACK as i32);
    a.li64(14, 15, flags_addr);
    a.addi(15, 0, 1);
    a.sd(14, 15, 0);
    let not_virtio_idx = a.words.len();
    a.patch_branch(br_not_virtio, not_virtio_idx);

    // If irq == UART_IRQ (10): read IIR to ack THRE/RDA.
    a.addi(13, 0, UART_IRQ as i32);
    let br_not_uart = a.bne(12, 13, 0);
    a.li32(14, UART_BASE as u32);
    a.lbu(15, 14, UART_REG_IIR_FCR as i32);
    let not_uart_idx = a.words.len();
    a.patch_branch(br_not_uart, not_uart_idx);

    // Complete IRQ at PLIC S-mode claim/complete register.
    a.sw(11, 12, 0);
    a.sret();

    // --- S-mode s_main() ---
    let s_main_idx = a.words.len();
    // Patch PC-relative auipc+addi for mepc = s_main.
    {
        let delta = ((s_main_idx as i32) - (patch_mepc_auipc as i32)) * 4;
        a.words[patch_mepc_auipc + 1] =
            (((delta as u32) & 0xfff) << 20) | (5 << 15) | (5 << 7) | 0x13;
    }

    // Build Sv39 gigapage identity maps with A=0, D=0 (matching xv6 mappages):
    //   VPN[2]=0 (0x0000_0000..0x4000_0000): MMIO (V|R|W)
    //   VPN[2]=2 (0x8000_0000..0xC000_0000): RAM  (V|R|W|X)
    a.li64(5, 7, root_pt);
    a.li64(6, 7, PTE_V | PTE_R | PTE_W);
    a.sd(5, 6, 0); // entry 0
    a.li64(
        6,
        7,
        ((0x8000_0000u64 >> PAGE_SHIFT) << PTE_PPN_SHIFT) | PTE_V | PTE_R | PTE_W | PTE_X,
    );
    a.sd(5, 6, 16); // entry 2

    // Enable Sv39 paging + sfence.vma.
    a.li64(6, 7, (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (root_pt >> PAGE_SHIFT));
    a.csrrw(0, SATP, 6);
    a.sfence_vma();

    // Install S-mode trap vector.
    a.li64(5, 7, trap_pc);
    a.csrrw(0, STVEC, 5);

    // Configure PLIC priorities and S-mode enables for UART (10) and VIRTIO0 (1).
    a.li32(5, PLIC_BASE as u32);
    a.addi(6, 0, 1);
    a.sw(5, 6, (4 * UART_IRQ) as i32);
    a.sw(5, 6, (4 * VIRTIO0_IRQ) as i32);
    a.li32(5, (PLIC_BASE + 0x2080) as u32);
    a.li32(6, (1 << UART_IRQ) | (1 << VIRTIO0_IRQ));
    a.sw(5, 6, 0);
    a.li32(5, (PLIC_BASE + 0x0020_1000) as u32);
    a.sw(5, 0, 0); // threshold = 0

    // Initialize 16550 UART (8N1, FIFO enable+reset, RX+TX interrupts).
    a.li32(20, UART_BASE as u32); // s4 = UART_BASE
    a.addi(6, 0, 0x03);
    a.sb(20, 6, UART_REG_LCR as i32);
    a.addi(6, 0, 0x07);
    a.sb(20, 6, UART_REG_IIR_FCR as i32);
    a.addi(6, 0, (IER_ERBFI | IER_ETBEI) as i32);
    a.sb(20, 6, 1);

    // Initialize VirtIO-blk v2 at VIRTIO0_BASE.
    a.li32(21, VIRTIO0_BASE as u32); // s5 = VIRTIO0_BASE
    a.sw(21, 0, VIRTIO_MMIO_STATUS as i32);
    a.addi(6, 0, (VIRTIO_CONFIG_S_ACKNOWLEDGE | VIRTIO_CONFIG_S_DRIVER | VIRTIO_CONFIG_S_FEATURES_OK) as i32);
    a.sw(21, 6, VIRTIO_MMIO_STATUS as i32);
    a.sw(21, 0, VIRTIO_MMIO_QUEUE_SEL as i32);
    a.addi(6, 0, 8);
    a.sw(21, 6, VIRTIO_MMIO_QUEUE_NUM as i32);
    a.li64(6, 7, desc_base);
    a.sw(21, 6, VIRTIO_MMIO_QUEUE_DESC_LOW as i32);
    a.sw(21, 0, VIRTIO_MMIO_QUEUE_DESC_HIGH as i32);
    a.li64(6, 7, avail_base);
    a.sw(21, 6, VIRTIO_MMIO_QUEUE_DRIVER_LOW as i32);
    a.sw(21, 0, VIRTIO_MMIO_QUEUE_DRIVER_HIGH as i32);
    a.li64(6, 7, used_base);
    a.sw(21, 6, VIRTIO_MMIO_QUEUE_DEVICE_LOW as i32);
    a.sw(21, 0, VIRTIO_MMIO_QUEUE_DEVICE_HIGH as i32);
    a.addi(6, 0, 1);
    a.sw(21, 6, VIRTIO_MMIO_QUEUE_READY as i32);
    a.addi(
        6,
        0,
        (VIRTIO_CONFIG_S_ACKNOWLEDGE
            | VIRTIO_CONFIG_S_DRIVER
            | VIRTIO_CONFIG_S_FEATURES_OK
            | VIRTIO_CONFIG_S_DRIVER_OK) as i32,
    );
    a.sw(21, 6, VIRTIO_MMIO_STATUS as i32);

    // --- Step 1: VirtIO-blk READ sector 1 (512 bytes) ---
    a.li64(22, 7, req_addr); // s6 = req_addr
    a.sw(22, 0, 0); // type = VIRTIO_BLK_T_IN (0)
    a.sw(22, 0, 4);
    a.addi(6, 0, 1);
    a.sd(22, 6, 8); // sector = 1

    a.li64(23, 7, desc_base); // s7 = desc_base
    // desc[0]: header
    a.sd(23, 22, 0);
    a.addi(6, 0, 16);
    a.sw(23, 6, 8);
    a.addi(6, 0, VRING_DESC_F_NEXT as i32);
    a.sh(23, 6, 12);
    a.addi(6, 0, 1);
    a.sh(23, 6, 14);
    // desc[1]: data buffer (device-writable)
    a.li64(6, 7, data_addr);
    a.sd(23, 6, 16);
    a.addi(6, 0, 512);
    a.sw(23, 6, 24);
    a.addi(6, 0, (VRING_DESC_F_NEXT | VRING_DESC_F_WRITE) as i32);
    a.sh(23, 6, 28);
    a.addi(6, 0, 2);
    a.sh(23, 6, 30);
    // desc[2]: status byte
    a.li64(6, 7, status_addr);
    a.sd(23, 6, 32);
    a.addi(6, 0, 1);
    a.sw(23, 6, 40);
    a.addi(6, 0, VRING_DESC_F_WRITE as i32);
    a.sh(23, 6, 44);
    a.sh(23, 0, 46);

    // Submit avail[0] = 0, avail.idx = 1, notify queue 0.
    a.li64(24, 7, avail_base); // s8 = avail_base
    a.sh(24, 0, 4);
    a.addi(6, 0, 1);
    a.sh(24, 6, 2);
    a.sw(21, 0, VIRTIO_MMIO_QUEUE_NOTIFY as i32);

    // Enable S-mode interrupts (sstatus.SIE = 1 << 1) and wait for disk IRQ.
    a.csrrsi(0, SSTATUS, MSTATUS_SIE as u32);
    a.li64(25, 7, flags_addr); // s9 = flags_addr
    let wait_read_idx = a.words.len();
    a.ld(6, 25, 0);
    let br_read_done = a.bne(6, 0, 0);
    a.wfi();
    let br_wait_read = a.beq(0, 0, 0);
    a.patch_branch(br_wait_read, wait_read_idx);
    let read_done_idx = a.words.len();
    a.patch_branch(br_read_done, read_done_idx);

    // Print NUL-terminated string read from sector 1 to UART TX.
    a.li64(7, 6, data_addr);
    let print_loop_idx = a.words.len();
    a.lbu(6, 7, 0);
    let br_print_done = a.beq(6, 0, 0);
    a.sb(20, 6, UART_REG_RBR_THR_DLL as i32);
    a.addi(7, 7, 1);
    let br_print_next = a.beq(0, 0, 0);
    a.patch_branch(br_print_next, print_loop_idx);
    let print_done_idx = a.words.len();
    a.patch_branch(br_print_done, print_done_idx);

    // --- Step 2: VirtIO-blk WRITE modified tag to sector 2 ---
    a.sd(25, 0, 0); // clear disk_done
    a.li64(7, 6, data_addr);
    a.li32(6, u32::from_le_bytes(*b"XV6!"));
    a.sw(7, 6, 0);
    a.addi(6, 0, VIRTIO_BLK_T_OUT as i32);
    a.sw(22, 6, 0);
    a.addi(6, 0, 2);
    a.sd(22, 6, 8); // sector = 2
    // Clear VRING_DESC_F_WRITE on desc[1] for OUT request.
    a.addi(6, 0, VRING_DESC_F_NEXT as i32);
    a.sh(23, 6, 28);
    a.sh(24, 0, 6); // avail.ring[1] = 0
    a.addi(6, 0, 2);
    a.sh(24, 6, 2); // avail.idx = 2
    a.sw(21, 0, VIRTIO_MMIO_QUEUE_NOTIFY as i32);

    let wait_write_idx = a.words.len();
    a.ld(6, 25, 0);
    let br_write_done = a.bne(6, 0, 0);
    a.wfi();
    let br_wait_write = a.beq(0, 0, 0);
    a.patch_branch(br_wait_write, wait_write_idx);
    let write_done_idx = a.words.len();
    a.patch_branch(br_write_done, write_done_idx);

    // --- Step 3: Wait for Sstc supervisor timer interrupt, then print "TICK\n" ---
    let wait_timer_idx = a.words.len();
    a.ld(6, 25, 8);
    let br_timer_done = a.bne(6, 0, 0);
    a.wfi();
    let br_wait_timer = a.beq(0, 0, 0);
    a.patch_branch(br_wait_timer, wait_timer_idx);
    let timer_done_idx = a.words.len();
    a.patch_branch(br_timer_done, timer_done_idx);

    for &b in b"TICK\n" {
        a.addi(6, 0, b as i32);
        a.sb(20, 6, UART_REG_RBR_THR_DLL as i32);
    }

    // Idle forever in WFI.
    let idle_idx = a.words.len();
    a.wfi();
    let br_idle = a.beq(0, 0, 0);
    a.patch_branch(br_idle, idle_idx);

    wrap_elf64(base, &a.to_bytes())
}

#[test]
fn xv6_platform_end_to_end_boot_sequence() {
    let elf_bytes = build_xv6_smoke_kernel_elf();
    let elf = Elf::parse(&elf_bytes).expect("valid ELF64");

    let mut disk = vec![0u8; 4096];
    let msg = b"HELLO_XV6_DISK\n\0";
    disk[512..512 + msg.len()].copy_from_slice(msg);

    let mut hart = load_xv6(&elf, disk, 0x0010_0000).expect("load_xv6");
    for _ in 0..5000 {
        hart.step();
        if hart
            .bus
            .uart()
            .is_some_and(|u| u.tx_string().contains("TICK\n"))
        {
            break;
        }
    }

    let out = hart.bus.uart().unwrap().tx_string();
    assert_eq!(out, "HELLO_XV6_DISK\nTICK\n");

    // Verify sector 2 write reached the virtio-blk backing image.
    let disk_after = hart.bus.virtio().unwrap().disk();
    assert_eq!(&disk_after[1024..1028], b"XV6!");

    // Verify Sv39 hardware A/D bit updates were written back to the root PTEs.
    let ram_pte = hart
        .bus
        .read(DRAM_BASE + 0x1010, 8, riscvalhalla::Access::Load)
        .unwrap();
    assert_eq!(ram_pte & (PTE_A | PTE_D), PTE_A | PTE_D);
}

#[test]
fn xv6_binary_boots_smoke_kernel_and_persists_disk() {
    let tmp = std::env::temp_dir().join(format!("riscvalhalla-xv6-test-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let elf_path = tmp.join("kernel");
    let disk_path = tmp.join("fs.img");

    fs::write(&elf_path, build_xv6_smoke_kernel_elf()).unwrap();
    let mut disk = vec![0u8; 4096];
    let msg = b"BOOT_OK\n\0";
    disk[512..512 + msg.len()].copy_from_slice(msg);
    fs::write(&disk_path, &disk).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_xv6"))
        .arg(&elf_path)
        .arg(&disk_path)
        .args(["--dram-mb", "1", "--max-steps", "10000", "--until", "TICK\n", "--persist"])
        .output()
        .expect("run xv6 binary");

    assert!(
        output.status.success(),
        "xv6 exited with {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "BOOT_OK\nTICK\n");

    let persisted = fs::read(&disk_path).unwrap();
    assert_eq!(&persisted[1024..1028], b"XV6!");

    let _ = fs::remove_dir_all(&tmp);
}
