use super::*;

#[test]
fn misa_advertises_s_and_u_and_is_read_only() {
    let mut csrs = Csrs::new();
    let misa = csrs.read(MISA).unwrap();
    assert_ne!(misa & MISA_A, 0);
    assert_ne!(misa & MISA_B, 0);
    assert_ne!(misa & MISA_C, 0);
    assert_ne!(misa & MISA_D, 0);
    assert_ne!(misa & MISA_F, 0);
    assert_ne!(misa & MISA_S, 0);
    assert_ne!(misa & MISA_U, 0);
    csrs.write(MISA, 0).unwrap();
    assert_eq!(csrs.read(MISA).unwrap(), misa);
}

#[test]
fn mstatus_and_sstatus_aliasing_and_warl_fields() {
    let mut csrs = Csrs::new();
    assert_eq!(csrs.read(MSTATUS).unwrap(), MSTATUS_RESET);
    assert_eq!(csrs.read(SSTATUS).unwrap(), 2 << MSTATUS_UXL_SHIFT);

    // Reserved MPP=0b10 retains prior MPP while applying other writable bits.
    csrs.write(MSTATUS, MSTATUS_MIE | (3 << MSTATUS_MPP_SHIFT))
        .unwrap();
    csrs.write(
        MSTATUS,
        MSTATUS_SIE | (0b10 << MSTATUS_MPP_SHIFT) | MSTATUS_MPRV,
    )
    .unwrap();
    let mstatus = csrs.read(MSTATUS).unwrap();
    assert_eq!(
        (mstatus & MSTATUS_MPP_MASK) >> MSTATUS_MPP_SHIFT,
        Privilege::Machine as u64
    );
    assert_ne!(mstatus & MSTATUS_SIE, 0);
    assert_ne!(mstatus & MSTATUS_MPRV, 0);
    assert_eq!(mstatus & MSTATUS_MIE, 0);
    // SXL and UXL remain read-only 2.
    assert_eq!(
        mstatus & (MSTATUS_SXL_MASK | MSTATUS_UXL_MASK),
        MSTATUS_RESET
    );

    // Writing through sstatus cannot modify M-only bits (e.g. MIE, MPP, MPRV),
    // and setting FS=Dirty sets the read-only SD summary bit.
    csrs.privilege = Privilege::Supervisor;
    csrs.write(SSTATUS, u64::MAX).unwrap();
    assert_eq!(
        csrs.read(SSTATUS).unwrap(),
        SSTATUS_WRITE_MASK | (2 << MSTATUS_UXL_SHIFT) | MSTATUS_SD
    );
    csrs.privilege = Privilege::Machine;
    assert_eq!(csrs.read(MSTATUS).unwrap() & MSTATUS_MIE, 0);
    assert_ne!(csrs.read(MSTATUS).unwrap() & MSTATUS_MPRV, 0);
    assert_eq!(
        (csrs.read(MSTATUS).unwrap() & MSTATUS_MPP_MASK) >> MSTATUS_MPP_SHIFT,
        Privilege::Machine as u64
    );
}

#[test]
fn delegation_and_interrupt_masks() {
    let mut csrs = Csrs::new();
    csrs.write(MEDELEG, u64::MAX).unwrap();
    assert_eq!(csrs.read(MEDELEG).unwrap() & (1 << 11), 0);
    assert_eq!(csrs.read(MEDELEG).unwrap(), MEDELEG_MASK);

    // Undelegated interrupts are read-only zero in sie and sip.
    csrs.write(MIE, ALL_INT_MASK).unwrap();
    assert_eq!(csrs.read(SIE).unwrap(), 0);
    csrs.write(SIE, 0).unwrap();
    assert_eq!(csrs.read(MIE).unwrap(), ALL_INT_MASK);
    csrs.write(SIP, S_INT_MASK).unwrap();
    assert_eq!(csrs.read(MIP).unwrap(), 0);
    assert_eq!(csrs.read(SIP).unwrap(), 0);

    csrs.write(MIDELEG, u64::MAX).unwrap();
    assert_eq!(csrs.read(MIDELEG).unwrap(), S_INT_MASK);

    csrs.write(MIE, u64::MAX).unwrap();
    assert_eq!(csrs.read(MIE).unwrap(), ALL_INT_MASK);
    assert_eq!(csrs.read(SIE).unwrap(), S_INT_MASK);

    // Only SSIP and LCOFIP are writable through sip.
    csrs.write(MIP, ALL_INT_MASK).unwrap();
    assert_eq!(csrs.read(MIP).unwrap(), S_INT_MASK);
    csrs.privilege = Privilege::Supervisor;
    assert_eq!(csrs.read(SIP).unwrap(), S_INT_MASK);
    csrs.write(SIP, 0).unwrap();
    assert_eq!(csrs.read(SIP).unwrap(), S_INT_MASK & !SIP_WRITE_MASK);

    // menvcfg exposes FIOM, CBIE, CBCFE, CBZE, and STCE and ignores unimplemented fields.
    csrs.privilege = Privilege::Machine;
    csrs.write(MENVCFG, u64::MAX).unwrap();
    assert_eq!(csrs.read(MENVCFG).unwrap(), MENVCFG_WRITE_MASK);
}

#[test]
fn satp_legalizes_mode_and_tvm_traps_in_s_mode() {
    let mut csrs = Csrs::new();
    let sv39 = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (0x1234 << SATP_ASID_SHIFT) | 0x8_0000;
    csrs.write(SATP, sv39).unwrap();
    // MODE, 16-bit ASID, and PPN all stick.
    assert_eq!(csrs.read(SATP).unwrap(), sv39);

    // Unsupported mode (Sv48 = 9) rejects the entire write without changing ASID or PPN.
    let sv48 = (9 << SATP_MODE_SHIFT) | 0x1_2345;
    csrs.write(SATP, sv48).unwrap();
    assert_eq!(csrs.read(SATP).unwrap(), sv39);

    // TVM traps satp access in S-mode, not in M-mode or on other S CSRs.
    csrs.bitset(MSTATUS, MSTATUS_TVM).unwrap();
    assert!(csrs.read(SATP).is_ok());
    csrs.privilege = Privilege::Supervisor;
    assert_eq!(
        csrs.read(SATP),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
    assert_eq!(
        csrs.write(SATP, 0),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
    assert!(csrs.read(SSCRATCH).is_ok());
}

#[test]
fn privilege_and_counteren_gating() {
    let mut csrs = Csrs::new();
    csrs.tick_counters(true, true);
    assert_eq!(csrs.read(CYCLE).unwrap(), 1);
    assert_eq!(csrs.read(TIME).unwrap(), 1);
    assert_eq!(csrs.read(INSTRET).unwrap(), 1);

    // Read-only CSRs reject writes even via bitset/bitclear with mask 0.
    assert_eq!(
        csrs.bitset(CYCLE, 0),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );

    // The counteren bits of CY, TM, IR, HPM3 and HPM4 are writable;
    // reset is 0 so lower modes trap until enabled.
    csrs.privilege = Privilege::Supervisor;
    assert_eq!(
        csrs.read(MSTATUS),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
    assert_eq!(
        csrs.read(CYCLE),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );

    // Enabling bit 0 in mcounteren lets S-mode read cycle, while U-mode
    // still needs scounteren bit 0 as well.
    csrs.privilege = Privilege::Machine;
    csrs.write(MCOUNTEREN, u64::MAX).unwrap();
    assert_eq!(csrs.read(MCOUNTEREN).unwrap(), COUNTEREN_MASK);
    csrs.write(MCOUNTEREN, 1).unwrap();
    csrs.privilege = Privilege::Supervisor;
    assert_eq!(csrs.read(CYCLE).unwrap(), 1);
    assert_eq!(
        csrs.read(INSTRET),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );

    csrs.privilege = Privilege::User;
    assert_eq!(
        csrs.read(SSTATUS),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
    assert_eq!(
        csrs.read(CYCLE),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
    csrs.privilege = Privilege::Supervisor;
    csrs.write(SCOUNTEREN, u64::MAX).unwrap();
    assert_eq!(csrs.read(SCOUNTEREN).unwrap(), COUNTEREN_MASK);
    csrs.write(SCOUNTEREN, 1).unwrap();
    csrs.privilege = Privilege::User;
    assert_eq!(csrs.read(CYCLE).unwrap(), 1);
}

#[test]
fn zihpm_counters_events_and_gating() {
    let mut csrs = Csrs::new();

    // mcountinhibit exposes CY, IR, HPM3 and HPM4; bit 1 (time) stays 0.
    csrs.write(MCOUNTINHIBIT, u64::MAX).unwrap();
    assert_eq!(csrs.read(MCOUNTINHIBIT).unwrap(), MCOUNTINHIBIT_MASK);

    for i in 0..HPM_COUNT {
        let mhpm = MHPMCOUNTER3 + i;
        let hpm = HPMCOUNTER3 + i;
        let event = MHPMEVENT3 + i;
        let bit = 1u64 << (i + 3);
        let pattern = 0x1234_5678_9abc_0000u64 | (i as u64);

        // M-mode: mhpmcounter is 64-bit R/W and shadowed by hpmcounter;
        // hpmcounter rejects writes; unsupported selectors leave the control bits intact.
        csrs.privilege = Privilege::Machine;
        csrs.write(mhpm, pattern).unwrap();
        assert_eq!(csrs.read(mhpm).unwrap(), pattern);
        assert_eq!(csrs.read(hpm).unwrap(), pattern);
        assert_eq!(
            csrs.write(hpm, 0),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        csrs.write(event, u64::MAX).unwrap();
        assert_eq!(csrs.read(event).unwrap(), MHPMEVENT_CONTROL);

        // S-mode: trapped until mcounteren[i+3] is set; M-only HPM CSRs always trap.
        csrs.write(MCOUNTEREN, 0).unwrap();
        csrs.write(SCOUNTEREN, 0).unwrap();
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            csrs.read(mhpm),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.read(event),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.read(hpm),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );

        csrs.privilege = Privilege::Machine;
        csrs.write(MCOUNTEREN, bit).unwrap();
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(csrs.read(hpm).unwrap(), pattern);
        assert_eq!(
            csrs.write(hpm, 0),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );

        // U-mode: requires both mcounteren[i+3] and scounteren[i+3].
        csrs.privilege = Privilege::User;
        assert_eq!(
            csrs.read(hpm),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        csrs.privilege = Privilege::Supervisor;
        csrs.write(SCOUNTEREN, bit).unwrap();
        csrs.privilege = Privilege::User;
        assert_eq!(csrs.read(hpm).unwrap(), pattern);
        assert_eq!(
            csrs.write(hpm, 0),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
    }

    // The other counters exist in M-mode, but are zero. Below it they trap, since
    // mcounteren has no bits for them.
    for i in HPM_COUNT..HPM_CSRS {
        csrs.privilege = Privilege::Machine;
        csrs.write(MCOUNTEREN, u64::MAX).unwrap();
        csrs.write(SCOUNTEREN, u64::MAX).unwrap();
        for addr in [MHPMCOUNTER3 + i, MHPMEVENT3 + i] {
            csrs.write(addr, u64::MAX).unwrap();
            assert_eq!(csrs.read(addr), Ok(0));
        }
        csrs.tick_counters(true, true);
        assert_eq!(csrs.read(MHPMCOUNTER3 + i), Ok(0));
        assert_eq!(csrs.read(HPMCOUNTER3 + i), Ok(0));
        for privilege in [Privilege::Supervisor, Privilege::User] {
            csrs.privilege = privilege;
            assert_eq!(
                csrs.read(HPMCOUNTER3 + i),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );
        }
    }
    csrs.privilege = Privilege::Machine;
    assert_eq!(csrs.read(SCOUNTOVF), Ok(HPM_MASK));

    // RV32-only high-half HPM CSRs must trap on RV64.
    for addr in (0xb83..=0xb9f).chain(0xc83..=0xc9f) {
        assert_eq!(
            csrs.read(addr),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
    }
}

#[test]
fn sscofpmf_scountovf_shadows_only_visible_counters() {
    let mut csrs = Csrs::new();
    let illegal = Trap::exception(Exception::IllegalInstr, 0);
    csrs.write(MHPMEVENT3, MHPMEVENT_OF).unwrap();
    csrs.write(MHPMEVENT4, MHPMEVENT_OF).unwrap();
    csrs.write(MCOUNTEREN, 1 << 4).unwrap();
    assert_eq!(csrs.read(SCOUNTOVF), Ok((1 << 4) | (1 << 3)));
    assert_eq!(csrs.write(SCOUNTOVF, 0), Err(illegal));
    assert_eq!(csrs.read(MIP), Ok(0));

    csrs.privilege = Privilege::Supervisor;
    assert_eq!(csrs.read(SCOUNTOVF), Ok(1 << 4));
    csrs.write(SCOUNTEREN, u64::MAX).unwrap();
    assert_eq!(csrs.read(SCOUNTOVF), Ok(1 << 4));
    assert_eq!(csrs.write(SCOUNTOVF, 0), Err(illegal));
    csrs.privilege = Privilege::User;
    assert_eq!(csrs.read(SCOUNTOVF), Err(illegal));
}

#[test]
fn sscofpmf_filters_cycles_and_retirement_by_mode() {
    let mut csrs = Csrs::new();
    for (mode, filter) in [
        (Privilege::Machine, MHPMEVENT_MINH),
        (Privilege::Supervisor, MHPMEVENT_SINH),
        (Privilege::User, MHPMEVENT_UINH),
    ] {
        csrs.reset();
        csrs.write(MHPMEVENT3, HPM_CYCLES | filter).unwrap();
        csrs.write(MHPMEVENT4, HPM_INSTRET | filter).unwrap();
        for privilege in [Privilege::Machine, Privilege::Supervisor, Privilege::User] {
            csrs.privilege = privilege;
            csrs.tick_counters(false, true);
            csrs.tick_counters(true, true);
            assert_eq!(
                csrs.regs[MHPMCOUNTER3 as usize],
                if privilege == mode { 0 } else { 2 }
            );
            assert_eq!(
                csrs.regs[MHPMCOUNTER4 as usize],
                u64::from(privilege != mode)
            );
            csrs.privilege = Privilege::Machine;
            csrs.write(MHPMCOUNTER3, 0).unwrap();
            csrs.write(MHPMCOUNTER4, 0).unwrap();
        }
    }
    csrs.write(MCOUNTINHIBIT, 1 << 4).unwrap();
    csrs.tick_counters(true, true);
    assert_eq!(csrs.read(MHPMCOUNTER3), Ok(1));
    assert_eq!(csrs.read(MHPMCOUNTER4), Ok(0));
}

#[test]
fn sscofpmf_overflow_acknowledgement_and_rearm_are_independent() {
    let mut csrs = Csrs::new();
    csrs.write(MHPMEVENT3, HPM_CYCLES).unwrap();
    csrs.write(MHPMCOUNTER3, u64::MAX).unwrap();
    assert_eq!(csrs.read(MIP), Ok(0));
    csrs.tick_counters(false, true);
    assert_eq!(csrs.read(HPMCOUNTER3), Ok(0));
    assert_eq!(csrs.read(MHPMEVENT3), Ok(HPM_CYCLES | MHPMEVENT_OF));
    assert_eq!(csrs.read(MIP), Ok(MIP_LCOFIP));

    csrs.bitclear(MIP, MIP_LCOFIP).unwrap();
    csrs.write(MHPMCOUNTER3, u64::MAX).unwrap();
    csrs.tick_counters(true, true);
    csrs.tick_counters(true, true);
    assert_eq!(csrs.read(HPMCOUNTER3), Ok(1));
    assert_eq!(csrs.read(SCOUNTOVF), Ok(1 << 3));
    assert_eq!(csrs.read(MIP), Ok(0));

    csrs.bitclear(MHPMEVENT3, MHPMEVENT_OF).unwrap();
    csrs.write(MHPMCOUNTER3, u64::MAX).unwrap();
    csrs.tick_counters(true, true);
    csrs.write(MHPMEVENT3, 0).unwrap();
    assert_eq!(csrs.read(SCOUNTOVF), Ok(0));
    assert_eq!(csrs.read(MIP), Ok(MIP_LCOFIP));
}

#[test]
fn sscounterenw_all_counter_bits_writable_in_s_mode() {
    let mut csrs = Csrs::new();
    csrs.privilege = Privilege::Supervisor;

    // Sscounterenw requires scounteren bits for all non-RO-zero counters
    // (CY/TM/IR + HPM3 and HPM4) to be writable; the rest stay 0.
    for bit in 0..64u32 {
        let mask = 1u64 << bit;
        let expected = mask & COUNTEREN_MASK;
        csrs.write(SCOUNTEREN, 0).unwrap();
        csrs.bitset(SCOUNTEREN, mask).unwrap();
        assert_eq!(csrs.read(SCOUNTEREN).unwrap(), expected);

        csrs.write(SCOUNTEREN, u64::MAX).unwrap();
        csrs.bitclear(SCOUNTEREN, mask).unwrap();
        assert_eq!(csrs.read(SCOUNTEREN).unwrap(), COUNTEREN_MASK & !mask);
    }

    csrs.privilege = Privilege::User;
    assert_eq!(
        csrs.read(SCOUNTEREN),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
    assert_eq!(
        csrs.write(SCOUNTEREN, 0),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
}

#[test]
fn fp_csrs_alias_fcsr_and_respect_fs_and_sd() {
    let mut csrs = Csrs::new();

    // FS resets to Off; every FP CSR access traps in M, S, and U modes.
    assert_eq!(
        csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
        0
    );
    for priv_mode in [Privilege::Machine, Privilege::Supervisor, Privilege::User] {
        csrs.privilege = priv_mode;
        for addr in [FFLAGS, FRM, FCSR] {
            assert_eq!(
                csrs.read(addr),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );
            assert_eq!(
                csrs.write(addr, 0),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );
        }
    }

    // SD is read-only: writing SD=1 with non-Dirty FS still reads SD=0, while
    // FS=Dirty sets SD=1 in both mstatus and sstatus.
    csrs.privilege = Privilege::Machine;
    for (fs, expect_sd) in [
        (MSTATUS_FS_OFF, false),
        (MSTATUS_FS_INITIAL, false),
        (MSTATUS_FS_CLEAN, false),
        (MSTATUS_FS_DIRTY, true),
    ] {
        csrs.write(MSTATUS, MSTATUS_SD | fs).unwrap();
        let expected = fs | if expect_sd { MSTATUS_SD } else { 0 };
        assert_eq!(
            csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            expected
        );
        assert_eq!(
            csrs.read(SSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            expected
        );
    }

    // Enable FP via sstatus with FS=Initial; reads must not dirty FS.
    csrs.privilege = Privilege::Supervisor;
    csrs.write(SSTATUS, MSTATUS_FS_INITIAL).unwrap();
    assert_eq!(csrs.read(FCSR).unwrap(), 0);
    assert_eq!(csrs.read(FFLAGS).unwrap(), 0);
    assert_eq!(csrs.read(FRM).unwrap(), 0);
    assert_eq!(
        csrs.read(SSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
        MSTATUS_FS_INITIAL
    );

    // Writes through fflags, frm, and fcsr mask reserved upper bits, preserve
    // sibling fields, allow all 3-bit frm encodings (including reserved 5..=7),
    // and transition FS to Dirty (setting SD=1).
    csrs.privilege = Privilege::User;
    csrs.write(FFLAGS, u64::MAX).unwrap();
    assert_eq!(csrs.read(FFLAGS).unwrap(), FFLAGS_MASK);
    assert_eq!(csrs.read(FRM).unwrap(), 0);
    assert_eq!(csrs.read(FCSR).unwrap(), FFLAGS_MASK);

    csrs.privilege = Privilege::Machine;
    assert_eq!(
        csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
        MSTATUS_FS_DIRTY | MSTATUS_SD
    );

    // Reset FS to Clean; writing frm dirties FS without disturbing fflags.
    csrs.write(MSTATUS, MSTATUS_FS_CLEAN).unwrap();
    csrs.write(FRM, 0b111).unwrap();
    assert_eq!(csrs.read(FRM).unwrap(), 0b111);
    assert_eq!(csrs.read(FFLAGS).unwrap(), FFLAGS_MASK);
    assert_eq!(csrs.read(FCSR).unwrap(), FCSR_MASK);
    assert_eq!(
        csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
        MSTATUS_FS_DIRTY | MSTATUS_SD
    );

    // Writing fcsr updates both fields and ignores bits 63:8; writing even a
    // same-valued 0 from Clean still marks FS Dirty.
    csrs.write(FCSR, 0xdead_beef_0000_00a5).unwrap();
    assert_eq!(csrs.read(FCSR).unwrap(), 0xa5);
    assert_eq!(csrs.read(FFLAGS).unwrap(), 0x05);
    assert_eq!(csrs.read(FRM).unwrap(), 0x5);

    csrs.write(FCSR, 0).unwrap();
    csrs.write(MSTATUS, MSTATUS_FS_CLEAN).unwrap();
    csrs.write(FCSR, 0).unwrap();
    assert_eq!(
        csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
        MSTATUS_FS_DIRTY | MSTATUS_SD
    );
}

#[test]
fn hw_mip_ors_external_seip_without_latching_on_rmw() {
    let mut csrs = Csrs::new();
    csrs.write(MIDELEG, S_INT_MASK).unwrap();
    csrs.write(MIP, MIP_SSIP).unwrap();

    // Hardware asserts MEIP, MTIP, MSIP, and external SEIP.
    csrs.set_hw_mip(MIP_MEIP | MIP_MTIP | MIP_MSIP | MIP_SEIP);
    assert_eq!(
        csrs.read(MIP).unwrap(),
        MIP_SSIP | MIP_MSIP | MIP_MTIP | MIP_SEIP | MIP_MEIP
    );
    assert_eq!(csrs.read(SIP).unwrap(), MIP_SSIP | MIP_SEIP);

    // Clearing SSIP via CSRRC returns the OR'd SEIP in rd, but must NOT
    // latch external SEIP into the software-writable mip.SEIP bit.
    let old = csrs.bitclear(MIP, MIP_SSIP).unwrap();
    assert_ne!(old & MIP_SEIP, 0);
    csrs.set_hw_mip(0);
    assert_eq!(csrs.read(MIP).unwrap(), 0);
    assert_eq!(csrs.read(SIP).unwrap(), 0);
}

#[test]
fn sstc_gating_and_hardware_stip_semantics() {
    let mut csrs = Csrs::new();
    // Sstc is always implemented: stimecmp resets to u64::MAX and menvcfg.STCE resets to 0.
    assert_eq!(csrs.read(STIMECMP).unwrap(), u64::MAX);
    assert_eq!(csrs.read(MENVCFG).unwrap() & MENVCFG_STCE, 0);
    csrs.write(MIDELEG, S_INT_MASK).unwrap();

    // RV32-only stimecmph (0x15d) must trap as illegal instruction on RV64 in all modes.
    for priv_mode in [Privilege::Machine, Privilege::Supervisor, Privilege::User] {
        csrs.privilege = priv_mode;
        assert_eq!(
            csrs.read(0x15d),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.write(0x15d, 0),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
    }

    // M-mode can always access stimecmp regardless of menvcfg.STCE and mcounteren.TM.
    csrs.privilege = Privilege::Machine;
    csrs.write(STIMECMP, 42).unwrap();
    assert_eq!(csrs.read(STIMECMP).unwrap(), 42);

    // When menvcfg.STCE=0, mip.STIP ignores time >= stimecmp and remains software R/W.
    csrs.regs[TIME as usize] = 100;
    assert_eq!(csrs.read(MIP).unwrap() & MIP_STIP, 0);
    csrs.write(MIP, MIP_STIP).unwrap();
    assert_ne!(csrs.read(MIP).unwrap() & MIP_STIP, 0);
    csrs.write(MIP, 0).unwrap();
    assert_eq!(csrs.read(MIP).unwrap() & MIP_STIP, 0);

    // In S-mode, stimecmp read/write traps unless both menvcfg.STCE and mcounteren.TM are set.
    csrs.write(STIMECMP, u64::MAX).unwrap();
    csrs.privilege = Privilege::Supervisor;
    assert_eq!(
        csrs.read(STIMECMP),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
    assert_eq!(
        csrs.write(STIMECMP, 0),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
    csrs.privilege = Privilege::Machine;
    csrs.write(MENVCFG, MENVCFG_STCE).unwrap();
    csrs.privilege = Privilege::Supervisor;
    assert_eq!(
        csrs.read(STIMECMP),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
    csrs.privilege = Privilege::Machine;
    csrs.write(MENVCFG, 0).unwrap();
    csrs.write(MCOUNTEREN, 1 << 1).unwrap();
    csrs.privilege = Privilege::Supervisor;
    assert_eq!(
        csrs.read(STIMECMP),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );

    // With both menvcfg.STCE and mcounteren.TM set (even with scounteren=0 and TVM=1),
    // S-mode can access stimecmp; U-mode still traps even with scounteren.TM=1.
    csrs.privilege = Privilege::Machine;
    csrs.write(MENVCFG, MENVCFG_STCE).unwrap();
    csrs.bitset(MSTATUS, MSTATUS_TVM).unwrap();
    csrs.privilege = Privilege::Supervisor;
    assert_eq!(csrs.read(STIMECMP).unwrap(), u64::MAX);
    csrs.write(SCOUNTEREN, 1 << 1).unwrap();
    csrs.privilege = Privilege::User;
    assert_eq!(
        csrs.read(STIMECMP),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
    assert_eq!(
        csrs.write(STIMECMP, 0),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );

    // When STCE=1, mip.STIP is driven exclusively by unsigned time >= stimecmp and is RO.
    csrs.privilege = Privilege::Supervisor;
    csrs.regs[TIME as usize] = 100;
    csrs.write(STIMECMP, 105).unwrap();
    assert_eq!(csrs.read(SIP).unwrap() & MIP_STIP, 0);

    csrs.privilege = Privilege::Machine;
    csrs.write(MIP, MIP_STIP).unwrap();
    assert_eq!(csrs.read(MIP).unwrap() & MIP_STIP, 0);

    csrs.regs[TIME as usize] = 105;
    assert_ne!(csrs.read(MIP).unwrap() & MIP_STIP, 0);
    assert_ne!(csrs.effective_mip() & MIP_STIP, 0);

    // CSRRS/CSRRC on mip while STCE=1 must not latch comparator STIP into software mip.
    let old = csrs.bitset(MIP, MIP_SSIP).unwrap();
    assert_ne!(old & MIP_STIP, 0);
    csrs.write(MENVCFG, 0).unwrap();
    assert_eq!(csrs.read(MIP).unwrap() & MIP_STIP, 0);
    assert_ne!(csrs.read(MIP).unwrap() & MIP_SSIP, 0);
    csrs.write(MIP, 0).unwrap();
    csrs.write(MENVCFG, MENVCFG_STCE).unwrap();
    assert_ne!(csrs.read(MIP).unwrap() & MIP_STIP, 0);

    // Re-arming stimecmp clears STIP immediately, including across high-bit unsigned values.
    csrs.privilege = Privilege::Supervisor;
    csrs.write(STIMECMP, 200).unwrap();
    assert_eq!(csrs.read(SIP).unwrap() & MIP_STIP, 0);
    csrs.regs[TIME as usize] = u64::MAX;
    csrs.write(STIMECMP, 0x8000_0000_0000_0000).unwrap();
    assert_ne!(csrs.read(SIP).unwrap() & MIP_STIP, 0);
    csrs.regs[TIME as usize] = 0;
    assert_eq!(csrs.read(SIP).unwrap() & MIP_STIP, 0);
}

#[test]
fn tvec_epc_mpp_rmw_and_counteren_edge_cases() {
    let mut csrs = Csrs::new();

    // mtvec/stvec retain previous mode bits on reserved modes (2, 3) while updating base.
    for tvec in [MTVEC, STVEC] {
        csrs.write(tvec, 0x8000_0101).unwrap(); // Vectored (1)
        assert_eq!(csrs.read(tvec).unwrap(), 0x8000_0101);
        csrs.write(tvec, 0x8000_0202).unwrap(); // Reserved mode 2 -> retains mode 1
        assert_eq!(csrs.read(tvec).unwrap(), 0x8000_0201);
        csrs.write(tvec, 0x8000_0303).unwrap(); // Reserved mode 3 -> retains mode 1
        assert_eq!(csrs.read(tvec).unwrap(), 0x8000_0301);
        csrs.write(tvec, 0x8000_0400).unwrap(); // Direct (0)
        assert_eq!(csrs.read(tvec).unwrap(), 0x8000_0400);
        csrs.bitset(tvec, 0b11).unwrap(); // Reserved mode 3 -> retains mode 0
        assert_eq!(csrs.read(tvec).unwrap(), 0x8000_0400);
    }

    // mepc/sepc mask bit 0 to 0 while preserving bit 1 (IALIGN=16 with C extension).
    for epc in [MEPC, SEPC] {
        csrs.write(epc, 0x8000_0003).unwrap();
        assert_eq!(csrs.read(epc).unwrap(), 0x8000_0002);
    }

    // bitclear on mstatus producing reserved MPP=0b10 retains prior MPP=Machine (0b11).
    csrs.write(MSTATUS, 3 << MSTATUS_MPP_SHIFT).unwrap();
    csrs.bitclear(MSTATUS, 1 << MSTATUS_MPP_SHIFT).unwrap();
    assert_eq!(
        (csrs.read(MSTATUS).unwrap() & MSTATUS_MPP_MASK) >> MSTATUS_MPP_SHIFT,
        Privilege::Machine as u64
    );

    // U-mode counter access requires BOTH mcounteren and scounteren bits.
    csrs.write(MCOUNTEREN, 0).unwrap();
    csrs.write(SCOUNTEREN, COUNTEREN_MASK).unwrap();
    csrs.privilege = Privilege::User;
    assert_eq!(
        csrs.read(TIME),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );

    // Unimplemented CSR traps in M-mode.
    csrs.privilege = Privilege::Machine;
    assert_eq!(
        csrs.read(0x3ff),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
}

#[test]
fn ssnpm_pmm_warl_is_local_to_senvcfg() {
    let mut csrs = Csrs::new();
    csrs.write(MENVCFG, SENVCFG_PMM_MASK).unwrap();
    assert_eq!(csrs.read(MENVCFG), Ok(0));

    csrs.privilege = Privilege::Supervisor;
    for pmm in [0, 0b10 << 32, 0b11 << 32] {
        csrs.write(SENVCFG, pmm).unwrap();
        assert_eq!(csrs.read(SENVCFG), Ok(pmm));
        // PMM and CBIE can both receive reserved values in the same write.
        let reserved = (0b01 << 32) | (0b10 << ENVCFG_CBIE_SHIFT);
        csrs.write(SENVCFG, reserved | ENVCFG_CBZE).unwrap();
        assert_eq!(csrs.read(SENVCFG), Ok(pmm | ENVCFG_CBZE));
    }
    csrs.bitclear(SENVCFG, 0b10 << 32).unwrap();
    assert_eq!(csrs.read(SENVCFG), Ok(SENVCFG_PMM_16 | ENVCFG_CBZE));
    csrs.reset();
    assert_eq!(csrs.read(SENVCFG), Ok(0));
}

#[test]
fn envcfg_cbo_fields_cbie_warl_and_privilege_checks() {
    let mut csrs = Csrs::new();
    assert_eq!(csrs.read(MENVCFG).unwrap(), 0);
    assert_eq!(csrs.read(SENVCFG).unwrap(), 0);

    for (csr, expected_mask) in [(MENVCFG, MENVCFG_WRITE_MASK), (SENVCFG, SENVCFG_WRITE_MASK)] {
        csrs.write(csr, u64::MAX).unwrap();
        assert_eq!(csrs.read(csr).unwrap(), expected_mask);

        // Valid CBIE values (0b00, 0b01, 0b11) stick.
        for cbie in [0b00u64, 0b01, 0b11] {
            let val = MENVCFG_FIOM | (cbie << ENVCFG_CBIE_SHIFT) | ENVCFG_CBCFE | ENVCFG_CBZE;
            csrs.write(csr, val).unwrap();
            assert_eq!(csrs.read(csr).unwrap(), val);
        }

        // Reserved CBIE=0b10 clears CBIE to 0b00 while keeping sibling fields.
        let with_reserved = MENVCFG_FIOM | (0b10 << ENVCFG_CBIE_SHIFT) | ENVCFG_CBZE;
        csrs.write(csr, with_reserved).unwrap();
        assert_eq!(csrs.read(csr).unwrap(), MENVCFG_FIOM | ENVCFG_CBZE);

        // CSRRS/CSRRC producing CBIE=0b10 also legalize CBIE to 0b00.
        csrs.write(csr, ENVCFG_CBCFE).unwrap();
        csrs.bitset(csr, 0b10 << ENVCFG_CBIE_SHIFT).unwrap();
        assert_eq!(csrs.read(csr).unwrap(), ENVCFG_CBCFE);

        csrs.write(csr, (0b11 << ENVCFG_CBIE_SHIFT) | ENVCFG_CBCFE)
            .unwrap();
        csrs.bitclear(csr, 0b01 << ENVCFG_CBIE_SHIFT).unwrap();
        assert_eq!(csrs.read(csr).unwrap(), ENVCFG_CBCFE);
    }

    // Privilege checks: senvcfg is R/W in S-mode (even when TVM=1),
    // traps in U-mode; menvcfg traps in S-mode and U-mode.
    csrs.bitset(MSTATUS, MSTATUS_TVM).unwrap();
    csrs.privilege = Privilege::Supervisor;
    assert_eq!(
        csrs.read(MENVCFG),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
    csrs.write(SENVCFG, ENVCFG_CBZE).unwrap();
    assert_eq!(csrs.read(SENVCFG).unwrap(), ENVCFG_CBZE);

    csrs.privilege = Privilege::User;
    assert_eq!(
        csrs.read(SENVCFG),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );
    assert_eq!(
        csrs.write(SENVCFG, 0),
        Err(Trap::exception(Exception::IllegalInstr, 0))
    );

    // Sstc and Svpbmt bits remain writable alongside CBIE legalization on menvcfg, and
    // without Svadu ADUE (bit 61) is zero.
    csrs.privilege = Privilege::Machine;
    csrs.write(
        MENVCFG,
        MENVCFG_STCE | MENVCFG_PBMTE | 1 << 61 | (0b10 << ENVCFG_CBIE_SHIFT) | ENVCFG_CBZE,
    )
    .unwrap();
    assert_eq!(
        csrs.read(MENVCFG).unwrap(),
        MENVCFG_STCE | MENVCFG_PBMTE | ENVCFG_CBZE
    );
}
// Software that probes for these extensions must find nothing of them.
#[test]
fn csrs_of_absent_extensions_trap() {
    let mut csrs = Csrs::new();
    let illegal = Err(Trap::exception(Exception::IllegalInstr, 0));
    // vstart..vcsr, vl..vlenb, the VS-mode CSRs, the HS-mode ones, mtinst, mtval2
    // and hgeip.
    let absent = [0x008..=0x00f, 0xc20..=0xc22, 0x200..=0x2ff, 0x600..=0x6ff];
    for addr in absent.into_iter().flatten().chain([0x34a, 0x34b, 0xe12]) {
        assert_eq!(csrs.read(addr), illegal, "{addr:#x}");
    }
    // PMP, and sstateen0..3, mstateen0..3 and mstateen0h..3h.
    for addr in [0x3a0..=0x3ef, 0x10c..=0x10f, 0x30c..=0x30f, 0x31c..=0x31f] {
        for addr in addr {
            assert_eq!(csrs.read(addr), illegal, "{addr:#x}");
        }
    }
    // mstatus.VS, GVA and MPV, and the bits of misa.
    csrs.write(MSTATUS, u64::MAX).unwrap();
    assert_eq!(csrs.read(MSTATUS).unwrap() & (0b11 << 9 | 0b11 << 38), 0);
    assert_eq!(csrs.read(MISA).unwrap() & (1 << 7 | 1 << 21), 0);
    // The VS-level interrupts, ecall from VS-mode and the guest-page faults.
    for addr in [MIDELEG, MIE, MIP] {
        csrs.write(addr, u64::MAX).unwrap();
        assert_eq!(csrs.read(addr).unwrap() & 0x1444, 0);
    }
    csrs.write(MEDELEG, u64::MAX).unwrap();
    assert_eq!(csrs.read(MEDELEG).unwrap() & (1 << 10 | 0xf << 20), 0);
}
