//! Spike (riscv-isa-sim) as the lockstep reference, through `spike_shim.cpp`.

use std::ffi::{CString, c_char, c_int, c_uint};

use crate::Hart;
use crate::commit::{CBO_MASK, CBO_ZERO, Commit, IRQ_LINES, Store, reported_csrs};
use crate::csr::*;
use crate::decode::{FUNCT12_WRS_NTO, OPCODE_AMO, OPCODE_SYSTEM};
use crate::hart::CACHE_BLOCK_SIZE;
use crate::isa::IsaSubset;
use crate::lockstep::{ArchState, Reference, for_each_used_page, is_failed_sc};
use crate::trap::Exception;

/// The hart's extensions as Spike names them. An extension missing here makes
/// Spike trap on its instructions, so add one here when the hart gains it.
const ISA: &str = "rv64imafdcb\
    _zicsr_zifencei_zicntr_zihpm_zicond_zicbom_zicbop_zicboz_zic64b\
    _zimop_zcmop_zihintntl_zihintpause_zawrs_zfa_zfhmin_zba_zbb_zbs_zcb\
    _ziccif_ziccrse_ziccamoa_zicclsm_ziccid_za64rs\
    _svinval_svpbmt_svnapot_svade_svadu_sstc_sscofpmf_smstateen_ssnpm_supm\
    _ssccptr_sstvecd_sstvala_sscounterenw_ssu64xl";

/// `IsaSubset::RTL`.
const RTL: &str = "rv64gcb_zicsr_zifencei_zicntr_zihpm\
    _zicond_zcb_zimop_zcmop_zawrs_zfa_zfhmin\
    _zicbom_zicboz_svinval_svnapot_svpbmt_sstc_ssnpm_sscofpmf\
    _ziccif_ziccrse_ziccamoa_zicclsm_za64rs\
    _svade_ssccptr_sstvecd_sstvala_sscounterenw_ssu64xl";

#[repr(C)]
struct Handle {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Access {
    addr: u64,
    len: u64,
    data: u64,
    store: u8,
}

unsafe extern "C" {
    fn spike_new(
        isa: *const c_char,
        privileges: *const c_char,
        pmp_regions: c_uint,
        cache_block: c_uint,
        counters: u32,
    ) -> *mut Handle;
    fn spike_free(spike: *mut Handle);
    fn spike_add_ram(spike: *mut Handle, base: u64, len: u64);
    fn spike_write_memory(spike: *mut Handle, paddr: u64, data: *const u8, len: u64);
    fn spike_read_state(spike: *mut Handle, out: *mut ArchState);
    fn spike_write_state(spike: *mut Handle, state: *const ArchState);
    fn spike_csr(spike: *mut Handle, addr: c_uint, value: *mut u64) -> bool;
    fn spike_set_csr(spike: *mut Handle, addr: c_uint, value: u64);
    fn spike_remove_csr(spike: *mut Handle, addr: c_uint);
    fn spike_csrs(spike: *mut Handle, out: *mut u16, capacity: usize) -> usize;
    fn spike_clear_reservation(spike: *mut Handle);
    fn spike_step(
        spike: *mut Handle,
        irq_mask: u64,
        irq: u64,
        time: u64,
        stimecmp_line: c_int,
        io: *const Access,
        io_len: usize,
        io_used: *mut usize,
        actual: *mut Access,
    ) -> bool;
    fn spike_csr_writes(spike: *mut Handle, out: *mut u16, capacity: usize) -> usize;
    fn spike_stores(spike: *mut Handle, out: *mut Access, capacity: usize) -> usize;
    fn spike_disassemble(spike: *mut Handle, insn: u32, out: *mut c_char, capacity: usize)
    -> usize;
}

/// The most stores one instruction can make: a doubleword, byte by byte.
const MAX_STORES: usize = 8;

pub struct SpikeReference {
    spike: *mut Handle,
    /// The hart updates PTE A/D bits whatever `menvcfg.ADUE` says, as the xv6
    /// platform has it. Spike has only ADUE, so it is kept set there.
    hw_ad_update: bool,
    /// The block that a CBO.ZERO wrote in the last step. Spike does not log it.
    zeroed_block: Option<u64>,
    /// Where the hart stored in the last step.
    stored: Vec<u64>,
    /// The last step wrote the reserved mode 2 to `mstatus.MPP`.
    reserved_mpp: bool,
    /// The hart is a core with part of the ISA.
    narrowed: bool,
}

impl Drop for SpikeReference {
    fn drop(&mut self) {
        // SAFETY: `spike` came from `spike_new` and is freed only here.
        unsafe { spike_free(self.spike) }
    }
}

// SAFETY of every call below: `self.spike` is valid until `drop`, and buffers
// are passed with their own lengths.
impl SpikeReference {
    /// Starts Spike with the registers, CSRs, and RAM of `hart`.
    pub fn new(hart: &Hart) -> Result<Self, String> {
        match hart.csrs.isa {
            None => Self::with_isa(hart, ISA, "MSU", PMP_COUNT),
            Some(IsaSubset::RTL) => Self::with_isa(hart, RTL, "MSU", 0),
            Some(other) => Err(format!("no Spike ISA string for {other:?}")),
        }
    }

    /// Spike with fewer extensions or modes, for an RTL core that does not have
    /// them all yet: for example `rv64i_zicsr_zifencei` and `M`. CSRs that this
    /// Spike lacks are not compared.
    pub fn with_isa(
        hart: &Hart,
        isa: &str,
        privileges: &str,
        pmp_regions: u16,
    ) -> Result<Self, String> {
        let c_string = |s: &str| CString::new(s).map_err(|e| e.to_string());
        let (isa, privileges) = (c_string(isa)?, c_string(privileges)?);
        let spike = unsafe {
            spike_new(
                isa.as_ptr(),
                privileges.as_ptr(),
                pmp_regions as c_uint,
                CACHE_BLOCK_SIZE as c_uint,
                if hart.csrs.isa.is_some() { 0x1f } else { u32::MAX },
            )
        };
        if spike.is_null() {
            return Err("Spike did not start".to_string());
        }
        let mut this = Self {
            spike,
            hw_ad_update: hart.hw_ad_update,
            zeroed_block: None,
            stored: Vec::new(),
            reserved_mpp: false,
            narrowed: hart.csrs.isa.is_some(),
        };
        for (base, size) in hart.bus.ram_ranges() {
            unsafe { spike_add_ram(spike, base, size) };
        }
        for_each_used_page(hart, |paddr, data| this.write_memory(paddr, data));
        this.write_state(&ArchState::of(hart));
        this.copy_csrs(hart);
        Ok(this)
    }

    fn copy_csrs(&mut self, hart: &Hart) {
        // Spike has debug and trigger CSRs that the hart lacks. Without them it
        // traps where the hart does.
        let mut present = vec![0u16; CSR_REGS];
        let count = unsafe { spike_csrs(self.spike, present.as_mut_ptr(), present.len()) };
        for &addr in &present[..count] {
            if hart.csrs.peek(addr).is_none() {
                unsafe { spike_remove_csr(self.spike, addr as c_uint) };
            }
        }
        for addr in reported_csrs(&hart.csrs) {
            if let Some(value) = hart.csrs.peek(addr)
                && self.csr(addr).is_some_and(|v| v != value)
            {
                self.set_csr(addr, value);
            }
        }
        self.force_adue();
    }

    fn raw_csr(&self, addr: u16) -> Option<u64> {
        let mut value = 0;
        unsafe { spike_csr(self.spike, addr as c_uint, &mut value) }.then_some(value)
    }

    /// Whether the instruction about to run writes mode 2 to `mstatus.MPP`.
    fn writes_reserved_mpp(&self, commit: &Commit) -> bool {
        if commit.csr_operand() != Some(MSTATUS) {
            return false;
        }
        let rs1 = (commit.insn >> 15) as usize & 31;
        let funct3 = (commit.insn >> 12) & 0b111;
        let operand = if funct3 & 0b100 != 0 {
            rs1 as u64
        } else {
            let mut state = ArchState::default();
            self.read_state(&mut state);
            state.x[rs1]
        };
        let old = self.raw_csr(MSTATUS).unwrap_or(0);
        let written = match funct3 & 0b11 {
            0b01 => operand,
            0b10 => old | operand,
            _ => old & !operand,
        };
        written & MSTATUS_MPP_MASK == 0b10 << MSTATUS_MPP_SHIFT
    }

    fn force_adue(&mut self) {
        if self.hw_ad_update
            && let Some(value) = self.raw_csr(MENVCFG)
            && value & MENVCFG_ADUE == 0
        {
            unsafe { spike_set_csr(self.spike, MENVCFG as c_uint, value | MENVCFG_ADUE) };
        }
    }
}

impl Reference for SpikeReference {
    fn step(&mut self, commit: &Commit) -> Result<(), String> {
        // Spike's reservation covers the 64-byte block and the hart's only the
        // bytes of the LR, so Spike's SC can succeed where the hart's failed.
        if is_failed_sc(commit) {
            unsafe { spike_clear_reservation(self.spike) };
        }
        self.force_adue();
        self.stored.clear();
        self.stored.extend(commit.stores.iter().map(|s| s.vaddr));
        self.reserved_mpp = self.writes_reserved_mpp(commit);
        let cbo_zero = (commit.insn & CBO_MASK == CBO_ZERO).then(|| {
            let mut state = ArchState::default();
            self.read_state(&mut state);
            (state.pc, state.x[(commit.insn >> 15) as usize & 31])
        });
        let io: Vec<Access> = commit
            .io
            .iter()
            .map(|a| Access {
                addr: a.paddr,
                len: a.len,
                data: a.data,
                store: a.store as u8,
            })
            .collect();
        let mut used = 0;
        let mut actual = Access::default();
        let same = unsafe {
            spike_step(
                self.spike,
                IRQ_LINES,
                commit.irq,
                commit.time,
                commit.stimecmp_line.map_or(-1, c_int::from),
                io.as_ptr(),
                io.len(),
                &mut used,
                &mut actual,
            )
        };
        self.zeroed_block = cbo_zero.and_then(|(pc, addr)| {
            let mut state = ArchState::default();
            self.read_state(&mut state);
            (state.pc == pc.wrapping_add(4)).then_some(addr & !(CACHE_BLOCK_SIZE - 1))
        });
        if !same {
            let kind = if actual.store != 0 { "write" } else { "read" };
            return Err(format!(
                "device: hart {}, reference {}-byte {kind} of {:#x} at {:#x}",
                commit.io[used], actual.len, actual.data, actual.addr
            ));
        }
        match commit.io.get(used) {
            Some(access) => Err(format!("device: only the hart made a {access}")),
            None => Ok(()),
        }
    }

    fn read_state(&self, state: &mut ArchState) {
        unsafe { spike_read_state(self.spike, state) }
    }

    fn write_state(&mut self, state: &ArchState) {
        unsafe { spike_write_state(self.spike, state) }
    }

    fn csr(&self, addr: u16) -> Option<u64> {
        let value = self.raw_csr(addr)?;
        Some(match addr {
            MENVCFG if self.hw_ad_update => value & !MENVCFG_ADUE,
            _ => value,
        })
    }

    fn set_csr(&mut self, addr: u16, value: u64) {
        unsafe { spike_set_csr(self.spike, addr as c_uint, value) }
        if addr == MENVCFG {
            self.force_adue();
        }
    }

    fn csr_writes(&self) -> Vec<u16> {
        let mut addrs = [0u16; 64];
        let count = unsafe { spike_csr_writes(self.spike, addrs.as_mut_ptr(), addrs.len()) };
        addrs[..count].to_vec()
    }

    fn stores(&self) -> Vec<Store> {
        let mut stores = [Access::default(); MAX_STORES];
        let count = unsafe { spike_stores(self.spike, stores.as_mut_ptr(), stores.len()) };
        let logged = stores[..count]
            .iter()
            .map(|s| Store::new(s.addr, s.len, s.data));
        let zeroed = self.zeroed_block.into_iter().flat_map(|block| {
            (0..CACHE_BLOCK_SIZE)
                .step_by(8)
                .map(move |offset| Store::new(block + offset, 8, 0))
        });
        // Spike logs an address as it was before pointer masking, but goes by the masked
        // one, which it also reports in traps.
        let masked_bits = match self.raw_csr(SENVCFG).unwrap_or(0) & SENVCFG_PMM_MASK {
            SENVCFG_PMM_7 => 7,
            SENVCFG_PMM_16 => 16,
            _ => 0,
        };
        let mut stores: Vec<Store> = logged.chain(zeroed).collect();
        for (store, &hart) in stores.iter_mut().zip(&self.stored) {
            if (store.vaddr ^ hart) << masked_bits == 0 {
                store.vaddr = hart;
            }
        }
        stores
    }

    fn write_memory(&mut self, paddr: u64, data: &[u8]) {
        unsafe { spike_write_memory(self.spike, paddr, data.as_ptr(), data.len() as u64) }
    }

    fn tolerated(&self, addr: u16, hart: u64, reference: u64) -> u64 {
        match addr {
            // Spike says that it is Spike.
            MVENDORID | MARCHID | MIMPID => u64::MAX,
            // The hart lets software delegate instruction-address-misaligned,
            // which cannot happen with C, and software-check, which has no use
            // without Zicfilp or Zicfiss.
            // A smaller core has no hardware-error exception either.
            MEDELEG if self.narrowed => 1 << 19 | 1 << 18 | 1,
            MEDELEG => 1 << 18 | 1,
            // On a write of a reserved mode the hart keeps the old mode, and
            // Spike clears bit 1.
            MTVEC | STVEC => 1,
            // The hart has no event but cycles and retired instructions, and
            // holds zero for the rest. Spike's counters never overflow.
            // Of a core's events only two exist.
            MHPMEVENT3..=MHPMEVENT31 if self.narrowed && addr >= MHPMEVENT3 + 2 => u64::MAX,
            MHPMEVENT3..=MHPMEVENT31 => MHPMEVENT_OF | MHPMEVENT_SELECTOR,
            SCOUNTOVF => u64::MAX,
            // Spike keeps the bits for custom state and for scontext.
            MSTATEEN0 | SSTATEEN0 => 1 << 57 | 1,
            // Plain storage on the hart. Spike has no triggers.
            TDATA2 => u64::MAX,
            MENVCFG if self.hw_ad_update => MENVCFG_ADUE,
            // The hart marks the FP state Dirty when fflags changes, and Spike
            // when it could have changed.
            MSTATUS | SSTATUS
                if reference & MSTATUS_FS_MASK == MSTATUS_FS_DIRTY
                    && hart & MSTATUS_FS_MASK != MSTATUS_FS_OFF =>
            {
                MSTATUS_FS_MASK | MSTATUS_SD
            }
            _ => 0,
        }
    }

    fn may_differ(&self, commit: &Commit) -> bool {
        match commit.csr_operand() {
            // Read-only on the hart. In Spike a write turns extensions off.
            Some(MISA) => return true,
            // When the write sets IR, Spike still counts it in minstret.
            Some(MCOUNTINHIBIT) => return true,
            // The hart keeps the old mode, and Spike writes 0.
            Some(MSTATUS) if self.reserved_mpp => return true,
            _ => {}
        }
        // An access that faults on the second page it touches. Spike makes the
        // access to the first page before it looks at the second, so it may
        // find another fault first.
        if self.narrowed
            && let Some(trap) = commit.trap
            && !trap.interrupt
            && [
                Exception::LoadAccess,
                Exception::StoreAccess,
                Exception::LoadPage,
                Exception::StorePage,
            ]
            .into_iter()
            .any(|cause| trap.cause == cause as u64)
            && trap.tval.is_multiple_of(PAGE_SIZE)
        {
            return true;
        }
        // WRS.NTO may end its wait before mstatus.TW stops it, which the core always does
        // and Spike never.
        if self.narrowed && commit.insn == FUNCT12_WRS_NTO << 20 | OPCODE_SYSTEM {
            return true;
        }
        // A misaligned atomic may raise either exception. The hart checks the
        // address first; Spike translates it and raises an access fault.
        commit.insn & 0x7f == OPCODE_AMO
            && commit.trap.is_some_and(|t| {
                !t.interrupt
                    && (t.cause == Exception::LoadMisalign as u64
                        || t.cause == Exception::StoreMisalign as u64)
            })
    }

    fn disassemble(&self, insn: u32) -> Option<String> {
        if insn == 0 {
            return None;
        }
        let mut text = [0u8; 128];
        let len =
            unsafe { spike_disassemble(self.spike, insn, text.as_mut_ptr().cast(), text.len()) };
        Some(String::from_utf8_lossy(&text[..len]).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Access as BusAccess;
    use crate::lockstep::Lockstep;

    const ENTRY: u64 = 0x8000_0000;

    fn run(program: &[u32], isa: &str, privileges: &str) -> Result<(), String> {
        let mut hart = Hart::new();
        hart.bus.add_ram(ENTRY, 0x1000);
        for (i, &word) in program.iter().enumerate() {
            let paddr = ENTRY + 4 * i as u64;
            hart.bus
                .write(paddr, 4, word as u64, BusAccess::Store)
                .unwrap();
        }
        hart.pc = ENTRY;
        let reference = SpikeReference::with_isa(&hart, isa, privileges, PMP_COUNT)?;
        let mut lockstep = Lockstep::new(&hart, Box::new(reference));
        // This hart is no partial core: its misa and mstatus say so.
        lockstep.checker().ignore_csr_writes();
        for _ in program {
            lockstep.step(&mut hart).map_err(|d| d.to_string())?;
        }
        Ok(())
    }

    #[test]
    fn a_narrower_spike_checks_a_partial_core() {
        const ADDI: u32 = 0x0070_0293; // addi  t0, zero, 7
        const AUIPC: u32 = 0x0000_0317; // auipc t1, 0
        const SD: u32 = 0x0e53_3e23; // sd    t0, 252(t1)
        const CSRW: u32 = 0x3402_9073; // csrw  mscratch, t0
        const MUL: u32 = 0x0252_83b3; // mul   t2, t0, t0
        const ECALL: u32 = 0x0000_0073;

        let base = [ADDI, AUIPC, SD, CSRW, ECALL];
        for privileges in ["M", "MU", "MSU"] {
            run(&base, "rv64i_zicsr_zifencei", privileges).unwrap();
        }
        run(&[ADDI, MUL], "rv64im_zicsr_zifencei", "M").unwrap();
        let report = run(&[ADDI, MUL], "rv64i_zicsr_zifencei", "M").unwrap_err();
        assert!(report.contains("at step 1"), "{report}");
        assert!(report.contains("next pc:"), "{report}");
    }

    #[test]
    fn every_csr_of_the_hart_exists_in_spike() {
        let hart = Hart::new();
        let spike = SpikeReference::new(&hart).unwrap();
        let missing: Vec<u16> = reported_csrs(&hart.csrs)
            .filter(|&addr| spike.csr(addr).is_none())
            .collect();
        assert!(missing.is_empty(), "not compared: {missing:x?}");
    }
}
