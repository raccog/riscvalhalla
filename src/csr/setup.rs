use super::*;

fn legalize_mhpmevent(_old: u64, written: u64) -> u64 {
    let selector = written & MHPMEVENT_SELECTOR;
    match selector {
        HPM_CYCLES | HPM_INSTRET => (written & MHPMEVENT_CONTROL) | selector,
        _ => written & MHPMEVENT_CONTROL,
    }
}

// satp.MODE is WARL and must reject unsupported modes whole rather than
// coercing them, because software probes for Sv39 by writing it and reading back.
fn legalize_satp(old: u64, written: u64) -> u64 {
    let mode = written >> SATP_MODE_SHIFT;
    if mode != SATP_MODE_BARE && mode != SATP_MODE_SV39 {
        old
    } else {
        written
    }
}

// MPP is a 2-bit WARL field; 0b10 is reserved and must not be stored.
fn legalize_mstatus(old: u64, written: u64) -> u64 {
    let mpp = (written & MSTATUS_MPP_MASK) >> MSTATUS_MPP_SHIFT;
    if Privilege::from_bits(mpp).is_none() {
        (written & !MSTATUS_MPP_MASK) | (old & MSTATUS_MPP_MASK)
    } else {
        written
    }
}

// Direct (0) and Vectored (1) are the only supported trap-vector modes; writing
// a reserved mode retains the previous mode bits.
fn legalize_tvec(old: u64, written: u64) -> u64 {
    if (written & 0b11) >= 2 {
        (written & !0b11) | (old & 0b11)
    } else {
        written
    }
}

// CBIE (bits 5:4) is WARL; writing reserved 0b10 clears it to 0b00
// (matching `xenvcfg_cbie: "Xenvcfg_ClearPermissions"` in sail.json).
fn legalize_envcfg(_old: u64, written: u64) -> u64 {
    if ((written & ENVCFG_CBIE_MASK) >> ENVCFG_CBIE_SHIFT) == ENVCFG_CBIE_RESERVED {
        written & !ENVCFG_CBIE_MASK
    } else {
        written
    }
}

fn legalize_senvcfg(old: u64, written: u64) -> u64 {
    let mut written = legalize_envcfg(old, written);
    // 01 is reserved, and that 11 does not stick says that there are no 7-bit tags.
    if !matches!(written & SENVCFG_MT_MODE_MASK, 0 | SENVCFG_MT_MODE_4) {
        written = (written & !SENVCFG_MT_MODE_MASK) | (old & SENVCFG_MT_MODE_MASK);
    }
    // Sail retains the previous PMM for reserved encoding 01.
    if written & SENVCFG_PMM_MASK == SENVCFG_PMM_RESERVED {
        (written & !SENVCFG_PMM_MASK) | (old & SENVCFG_PMM_MASK)
    } else {
        written
    }
}

/// GENTAG needs at least one tag that it may give.
fn legalize_tag_exclusion(_old: u64, written: u64) -> u64 {
    if written & TAG_EXCLUSION_MASK == TAG_EXCLUSION_MASK {
        written & !1
    } else {
        written
    }
}

impl Csrs {
    pub fn new() -> Self {
        let mut csrs = Self {
            regs: [0; CSR_REGS],
            hw_mip: 0,
            privilege: Privilege::Machine,
            instret_written: false,
            active_hpm: 0,
            step_events: None,
            table: BTreeMap::new(),
            stimecmp_line: None,
            isa: None,
            zimt: false,
        };

        // Unprivileged floating-point CSRs (fflags and frm are sub-fields of fcsr)
        csrs.implement(CsrEntry::new(FFLAGS, 0, FFLAGS_MASK, FFLAGS_MASK).alias(FCSR));
        csrs.implement(
            CsrEntry::new(FRM, 0, FRM_MASK, FRM_MASK)
                .alias(FCSR)
                .shift(FRM_SHIFT),
        );
        csrs.implement(CsrEntry::new(FCSR, 0, FCSR_MASK, FCSR_MASK));

        // Unprivileged read-only counters (Zicntr + Zihpm)
        csrs.implement(CsrEntry::new(CYCLE, 0, 0, u64::MAX).alias(MCYCLE));
        csrs.implement(CsrEntry::new(TIME, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(INSTRET, 0, 0, u64::MAX).alias(MINSTRET));
        for i in 0..HPM_CSRS {
            csrs.implement(CsrEntry::new(HPMCOUNTER3 + i, 0, 0, u64::MAX).alias(MHPMCOUNTER3 + i));
        }

        // Supervisor trap setup, handling & translation
        csrs.implement(
            CsrEntry::new(SSTATUS, 0, SSTATUS_WRITE_MASK, SSTATUS_READ_MASK).alias(MSTATUS),
        );
        csrs.implement(CsrEntry::new(SIE, 0, S_INT_MASK, S_INT_MASK).alias(MIE));
        csrs.implement(CsrEntry::new(STVEC, 0, u64::MAX, u64::MAX).legalize(legalize_tvec));
        csrs.implement(CsrEntry::new(SCOUNTOVF, 0, 0, HPM_MASK));
        csrs.implement(CsrEntry::new(SCOUNTEREN, 0, COUNTEREN_MASK, COUNTEREN_MASK));
        csrs.implement(
            CsrEntry::new(SENVCFG, 0, SENVCFG_WRITE_MASK, u64::MAX).legalize(legalize_senvcfg),
        );
        csrs.implement(CsrEntry::new(SSCRATCH, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(SEPC, 0, !1, u64::MAX));
        csrs.implement(CsrEntry::new(SCAUSE, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(STVAL, 0, u64::MAX, u64::MAX));
        // STIP and SEIP are read-only in S-mode.
        csrs.implement(CsrEntry::new(SIP, 0, SIP_WRITE_MASK, S_INT_MASK).alias(MIP));
        // Reset stimecmp to u64::MAX so enabling menvcfg.STCE never fires a spurious STIP.
        csrs.implement(CsrEntry::new(STIMECMP, u64::MAX, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(SATP, 0, SATP_WRITE_MASK, u64::MAX).legalize(legalize_satp));

        // Machine information, trap setup & handling
        csrs.implement(CsrEntry::new(MVENDORID, 0, 0, u64::MAX));
        // Matches ARCH_ID_VALUE / platform.archid in config/riscvalhalla-rv64gc/.
        csrs.implement(CsrEntry::new(MARCHID, 1, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MIMPID, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MHARTID, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MCONFIGPTR, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MISA, MISA_VAL, 0, u64::MAX));
        csrs.implement(
            CsrEntry::new(
                MSTATUS,
                MSTATUS_RESET,
                MSTATUS_WRITE_MASK,
                MSTATUS_READ_MASK,
            )
            .legalize(legalize_mstatus),
        );
        csrs.implement(CsrEntry::new(MEDELEG, 0, MEDELEG_MASK, MEDELEG_MASK));
        csrs.implement(CsrEntry::new(MIDELEG, 0, S_INT_MASK, S_INT_MASK));
        csrs.implement(CsrEntry::new(MIE, 0, ALL_INT_MASK, ALL_INT_MASK));
        csrs.implement(CsrEntry::new(MTVEC, 0, u64::MAX, u64::MAX).legalize(legalize_tvec));
        csrs.implement(CsrEntry::new(MCOUNTEREN, 0, COUNTEREN_MASK, COUNTEREN_MASK));
        // FIOM, Zicbom (CBIE, CBCFE), Zicboz (CBZE), Svpbmt (PBMTE), and Sstc (STCE).
        csrs.implement(
            CsrEntry::new(MENVCFG, 0, MENVCFG_WRITE_MASK, u64::MAX).legalize(legalize_envcfg),
        );
        csrs.implement(CsrEntry::new(MSCRATCH, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MEPC, 0, !1, u64::MAX));
        csrs.implement(CsrEntry::new(MCAUSE, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MTVAL, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MIP, 0, S_INT_MASK, ALL_INT_MASK));
        csrs.implement(CsrEntry::new(MCYCLE, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MINSTRET, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(
            MCOUNTINHIBIT,
            0,
            MCOUNTINHIBIT_MASK,
            MCOUNTINHIBIT_MASK,
        ));
        for i in 0..HPM_CSRS {
            let mask = if i < HPM_COUNT { u64::MAX } else { 0 };
            csrs.implement(CsrEntry::new(MHPMCOUNTER3 + i, 0, mask, mask));
            csrs.implement(
                CsrEntry::new(MHPMEVENT3 + i, 0, mask, mask).legalize(legalize_mhpmevent),
            );
        }
        csrs.implement(CsrEntry::new(TSELECT, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(TDATA1, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(TDATA2, 0, u64::MAX, u64::MAX));

        csrs.reset();
        csrs.enable_zimt();
        csrs
    }

    pub fn implement(&mut self, entry: CsrEntry) {
        self.table.insert(entry.addr, entry);
    }

    /// Leaves only the CSRs and fields of `isa`, and resets them all.
    pub fn narrow(&mut self, isa: IsaSubset) {
        let was_zimt = self.zimt;
        // cycle, time and instret, and with Sscofpmf the hpmcounters.
        let counters: u64 = if isa.b { COUNTEREN_MASK } else { 0b111 };
        let mut mstatus = MSTATUS_MIE | MSTATUS_MPIE | MSTATUS_MPP_MASK | MSTATUS_MPRV | MSTATUS_TW;
        let mut mstatus_fixed = MSTATUS_UXL_MASK;
        let mut interrupts = MIP_MSIP | MIP_MTIP | MIP_MEIP;
        let mut s_interrupts = MIP_SSIP | MIP_STIP | MIP_SEIP;
        if isa.b {
            s_interrupts |= MIP_LCOFIP;
        }
        let mut sstatus = MSTATUS_SIE | MSTATUS_SPIE | MSTATUS_SPP | MSTATUS_SUM | MSTATUS_MXR;
        if isa.f {
            mstatus |= MSTATUS_FS_MASK;
            mstatus_fixed |= MSTATUS_SD;
            sstatus |= MSTATUS_FS_MASK;
        }
        if isa.s {
            mstatus |= sstatus | MSTATUS_TVM | MSTATUS_TSR;
            mstatus_fixed |= MSTATUS_SXL_MASK;
            interrupts |= s_interrupts;
        }

        self.isa = Some(isa);
        self.table.retain(|&addr, entry| {
            let (write, read) = match addr {
                MSTATUS => (mstatus, mstatus | mstatus_fixed),
                MIE => (interrupts, interrupts),
                MIP if isa.s => (s_interrupts, interrupts),
                MIP => (0, interrupts),
                MHPMCOUNTER3..=MHPMCOUNTER31
                | MHPMEVENT3..=MHPMEVENT31
                | HPMCOUNTER3..=HPMCOUNTER31
                    if isa.b =>
                {
                    (entry.write_mask, entry.read_mask)
                }
                MCOUNTEREN => (counters, counters),
                MCOUNTINHIBIT => (counters & !2, counters & !2),
                MENVCFG if isa.b => {
                    let mask = ENVCFG_WRITE_MASK | MENVCFG_PBMTE | MENVCFG_STCE;
                    (mask, u64::MAX)
                }
                MENVCFG => (MENVCFG_FIOM, u64::MAX),
                MEPC if isa.c => (!1, u64::MAX),
                MEPC => (!3, u64::MAX),
                MHPMCOUNTER3..=MHPMCOUNTER31 | MHPMEVENT3..=MHPMEVENT31 => (0, 0),
                CYCLE | TIME | INSTRET | MVENDORID | MARCHID | MIMPID | MHARTID | MCONFIGPTR
                | MISA | MTVEC | MSCRATCH | MCAUSE | MTVAL | MCYCLE | MINSTRET => {
                    (entry.write_mask, entry.read_mask)
                }
                FFLAGS | FRM | FCSR if isa.f => (entry.write_mask, entry.read_mask),
                _ if !isa.s => return false,
                SSTATUS => (sstatus, sstatus | mstatus_fixed & !MSTATUS_SXL_MASK),
                SIE => (s_interrupts, s_interrupts),
                SIP => (s_interrupts & SIP_WRITE_MASK, s_interrupts),
                SCOUNTOVF if isa.b => (entry.write_mask, entry.read_mask),
                SCOUNTEREN => (counters, counters),
                SENVCFG if !isa.b => (MENVCFG_FIOM, u64::MAX),
                STIMECMP if !isa.b => return false,
                MIDELEG => (s_interrupts, s_interrupts),
                // No software-check or hardware-error exception.
                MEDELEG => (0xb3ff, 0xb3ff),
                STVEC | SSCRATCH | SEPC | SCAUSE | STVAL | SATP | SENVCFG | STIMECMP => {
                    (entry.write_mask, entry.read_mask)
                }
                _ => return false,
            };
            (entry.write_mask, entry.read_mask) = (write, read);
            match addr {
                MISA => entry.reset_value = isa.misa(),
                MSTATUS => entry.reset_value &= mstatus_fixed,
                _ => {}
            }
            true
        });
        if !isa.s {
            // MPP can then hold only U and M.
            self.table.get_mut(&MSTATUS).unwrap().legalize = Some(|old, written| {
                if matches!(written & MSTATUS_MPP_MASK, 0 | MSTATUS_MPP_MASK) {
                    written
                } else {
                    (written & !MSTATUS_MPP_MASK) | (old & MSTATUS_MPP_MASK)
                }
            });
        }
        self.reset();
        self.zimt = false;
        if was_zimt && isa.s {
            self.enable_zimt();
        }
    }

    /// Adds memory tagging for U-mode, with 4-bit tags. On by default in `Csrs::new`; call
    /// `disable_zimt` when running Zimop arch tests or lockstep against Spike.
    pub fn enable_zimt(&mut self) {
        self.zimt = true;
        self.implement(CsrEntry::new(SVITTU, 0, !(PAGE_SIZE - 1), u64::MAX));
        self.implement(
            CsrEntry::new(SENVMTAGEXCLUDE0, 0, TAG_EXCLUSION_MASK, u64::MAX)
                .legalize(legalize_tag_exclusion),
        );
        // For tags that only 7 bits can hold.
        self.implement(CsrEntry::new(SENVMTAGEXCLUDE1, 0, 0, u64::MAX));
        for (addr, bits) in [
            (SENVCFG, SENVCFG_MT_MODE_MASK),
            (MSTATUS, MSTATUS_MTAG_I),
            (MEDELEG, 1 << Exception::SoftwareCheck as u64),
        ] {
            let entry = self.table.get_mut(&addr).expect("Zimt needs S-mode");
            entry.write_mask |= bits;
            entry.read_mask |= bits;
        }
    }

    /// Removes memory tagging CSRs and fields (for Zimop arch tests and Spike lockstep).
    pub fn disable_zimt(&mut self) {
        self.zimt = false;
        for addr in [SVITTU, SENVMTAGEXCLUDE0, SENVMTAGEXCLUDE1] {
            self.table.remove(&addr);
            self.regs[addr as usize] = 0;
        }
        for (addr, bits) in [
            (SENVCFG, SENVCFG_MT_MODE_MASK),
            (MSTATUS, MSTATUS_MTAG_I),
            (MEDELEG, 1 << Exception::SoftwareCheck as u64),
        ] {
            if let Some(entry) = self.table.get_mut(&addr) {
                entry.write_mask &= !bits;
                entry.read_mask &= !bits;
            }
            self.regs[addr as usize] &= !bits;
        }
    }
}
