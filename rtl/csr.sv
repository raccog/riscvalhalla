// The CSR file and privilege state for a hart with M, S and U modes and H:
// the machine and supervisor trap CSRs, delegation, satp, the envcfg CSRs
// (with Zicbom's and Zicboz's enables, Sstc's STCE and Ssnpm's PMM), Sstc's
// stimecmp, Smstateen's and Ssstateen's xstateenN, Sscofpmf's LCOFI,
// fcsr (F and D's fflags and frm) with mstatus.FS, V's CSRs (vstart, vxsat,
// vxrm, vcsr, vl, vtype, vlenb) with mstatus.VS, the
// read-only ID CSRs, the trigger stubs, the counters (rtl/counters.sv), PMP
// (rtl/pmp.sv), the current privilege and H's V bit, the hypervisor's CSRs
// and VS-mode's, and which interrupt (if any) the core should take. Besides
// counting, it does one thing at a clock edge, at most one per step: a CSR
// instruction's write, a trap's entry, MRET or SRET.
//
// Reads are combinational on two ports, one for the CSR instructions and
// one for the testbench's debug reads. The instruction port sees the CSRs
// as the current mode does: in V = 1, sstatus, sie, stvec, sscratch, sepc,
// scause, stval, sip, stimecmp and satp are VS-mode's stand-ins (vsstatus
// and the rest). The debug port reads as M-mode, with no stand-ins. The
// core asks (x_*) while a CSR instruction is in EX whether it may make the
// access: an illegal instruction for a CSR this hart lacks or one the mode
// may not reach, or (from VS and VU) a virtual instruction for one that
// HS-mode could reach. That is also what Spike does, once the testbench
// has told it which CSRs the core lacks.
//
// Each register keeps only the bits that can be written; the rest of what
// a read returns is fixed here. Where the spec leaves a choice (WARL),
// these follow Spike's choices so lockstep comparison holds.

module csr
    import core_pkg::*;
(
    input  logic        clk,
    input  logic        rst,

    // CSR instructions: read, then (if `we`) write `wdata` -- the value
    // CSRRW/S/C computed from what was read -- at the edge.
    input  logic [11:0] addr,
    output logic [63:0] rdata,
    input  logic        we,
    input  logic [63:0] wdata,
    output logic [63:0] wresult,    // what a read will return after the write

    // Whether a CSR instruction may access x_addr (writing it if x_writes):
    // the core asks while the instruction is in EX. x_illegal: an illegal
    // instruction; x_virtual: from VS or VU, a virtual instruction.
    input  logic [11:0] x_addr,
    input  logic        x_writes,
    output logic        x_illegal,
    output logic        x_virtual,

    // Counting: a step retired an instruction; the platform's timer.
    input  logic        retired,
    input  logic [63:0] mtime,

    // Trap entry. From V = 1 it goes to VS when hedeleg (or hideleg, for an
    // interrupt) and medeleg delegate it; else below M to HS when medeleg
    // (or mideleg) does; else to M. trap_base and trap_vec say where, for
    // the trap_cause presented; vec_code is the cause an interrupt's vector
    // is taken by (VS's interrupts arrive one below their H number).
    // trap_gva says tval holds a guest virtual address; tval2 and tinst go
    // to htval and htinst, or mtval2 and mtinst.
    input  logic        trap,
    input  logic [63:0] trap_cause,
    input  logic [63:0] trap_tval,
    input  logic [63:0] trap_epc,
    input  logic        trap_gva,
    input  logic [63:0] trap_tval2,
    input  logic [63:0] trap_tinst,
    input  logic        trap_mtag_i,
    output logic [63:0] trap_base,  // the handler's xtvec base ...
    output logic        trap_vec,   // ... plus 4 * cause for an interrupt, in MODE 1
    output logic [56:0] trap_base_hi1,  // trap_base[63:7] + 1, for that sum's carry
    output logic [4:0]  vec_code,

    // MRET (to mstatus.MPP and MPV, at mepc) and SRET (in V = 1 by vsstatus
    // at vsepc; else to sstatus.SPP and hstatus.SPV, at sepc).
    input  logic        mret,
    input  logic        sret,
    output logic [63:0] mepc_out,
    output logic [63:0] sepc_out,

    // Interrupt lines. mip shows them as `sample` last caught them: the
    // core samples once per step, as it decides whether to take one, so a
    // step reads in mip the lines it was decided on. In a cycle that
    // samples, reads (and mip_out) already show the live lines, since the
    // step may read mip and retire in that same cycle.
    input  logic        irq_mei,
    input  logic        irq_mti,
    input  logic        irq_msi,
    input  logic        irq_sei,
    input  logic        sample,
    input  logic        step,       // a step ends at this edge (retired or trapped)
    input  logic        sleeping,   // a WFI waits: no step is under way
    output logic [63:0] mip_out,    // the sampled lines, in mip's bit positions
    output logic        seip_sw,    // mip.SEIP's software-writable bit alone

    output logic [1:0]  priv,
    output logic        virt,       // H's V: priv S is VS-mode, U VU-mode
    output logic        tw,         // mstatus.TW: WFI is illegal below M
    output logic        tsr,        // mstatus.TSR: SRET is illegal in S
    output logic        tvm,        // mstatus.TVM: satp and SFENCE.VMA are illegal in S
    output logic        vtw,        // hstatus.VTW, VTSR, VTVM: the same for VS-mode,
    output logic        vtsr,       // as virtual instructions
    output logic        vtvm,
    output logic        hu,         // hstatus.HU: U-mode may use HLV and HSV
    // What translation needs: the privilege and V loads and stores act at
    // (MPRV and MPV applied), and HLV's and HSV's (hstatus.SPVP); satp,
    // vsatp and hgatp; SUM and MXR of mstatus and vsstatus; Svpbmt's
    // enables for each stage.
    output logic [1:0]  d_priv,
    output logic        d_virt,
    output logic [1:0]  h_priv,
    output logic        satp_sv39,  // satp.MODE is Sv39 (else Bare)
    output logic [43:0] satp_ppn,
    output logic        vsatp_sv39,
    output logic [43:0] vsatp_ppn,
    output logic        hgatp_on,   // hgatp.MODE is Sv39x4 (else Bare)
    output logic [43:0] hgatp_ppn,
    output logic        sum,
    output logic        mxr,
    output logic        vsum,
    output logic        vmxr,
    output logic        pbmte,
    output logic        hpbmte,
    // Zicbom and Zicboz: whether this mode may run CBO.ZERO, CBO.INVAL and
    // CBO.CLEAN/FLUSH ({ZERO, INVAL, CLEAN}): illegal, or (VS, VU) virtual.
    output logic [2:0]  cbo_ill,
    output logic [2:0]  cbo_vir,
    // Pointer masking (Ssnpm/Smnpm/Smmpm) and Zimt memory tagging outputs.
    output logic [1:0]  pm_d,
    output logic        pm_d_sext,
    output logic [1:0]  pm_h,
    output logic        pm_h_sext,
    output logic [1:0]  pm_cur,
    output logic        pm_cur_sext,
    output logic [1:0]  mt_d,
    output logic [1:0]  mt_h,
    output logic [1:0]  mt_cur,
    output logic        d_mprv,
    output logic        mtag_i_d,
    output logic        mtag_i_h,
    output logic [63:0] vitt_d,
    output logic [63:0] vitt_h,
    output logic [63:0] vitt_cur,
    output logic [63:0] mtag_excl0,
    output logic [63:0] mtag_excl1,
    output logic        wake,       // an enabled interrupt is pending: WFI is over
    // F and D: FS Off (mstatus's, or in V vsstatus's) makes their
    // instructions and fcsr illegal; frm is the dynamic rounding mode. A
    // step that retires an FP instruction ORs its exceptions into fflags
    // and, if it is one that does in Spike, marks FS Dirty.
    output logic        fs_off,
    output logic [2:0]  frm,
    input  logic        fp_dirty,
    input  logic [4:0]  fp_flags,
    // V: VS Off (mstatus's, or in V vsstatus's) makes the vector
    // instructions and CSRs illegal; the vector unit reads the rest. A
    // vector instruction that retires leaves vstart 0 and VS Dirty, and
    // may set vl and vtype (a vset; fault-only-first cuts vl), vxsat, and
    // (an FP one) accrue fflags, FS going Dirty only if that adds a flag
    // or f[rd] is written. One that traps at an element's access leaves
    // vstart at that element, and VS Dirty if an element had started.
    output logic        vs_off,
    output logic [6:0]  vstart_o,
    output logic [7:0]  vl_o,
    output logic        vill_o,
    output logic [7:0]  vtype_o,
    output logic [1:0]  vxrm_o,
    input  logic        vec_done,
    input  logic        vec_trap,
    input  logic [6:0]  vec_elem,
    input  logic        vec_vs,
    input  logic        vec_set_vl,
    input  logic [7:0]  vec_vl,
    input  logic        vec_set_vtype,
    input  logic        vec_vill,
    input  logic [7:0]  vec_vtype,
    input  logic        vec_sat,
    input  logic        vec_fp,
    input  logic [4:0]  vec_flags,
    input  logic        vec_fwrite,
    // On the live lines: an interrupt is pending, enabled in mie, and
    // enabled where it would go; irq_code is its cause, by the spec's
    // priority (MEI, MSI, MTI, SEI, SSI, STI, SGEI, VSEI, VSSI, VSTI, LCOFI),
    // M's before HS's before VS's.
    output logic        irq_take,
    output logic [4:0]  irq_code,

    // Shared PMP check (rtl/pmp.sv): fetch (whole-page or word), load, store
    // or page-table read at the privilege the core gives.
    input  logic [63:0] pmp_addr,
    input  logic [3:0]  pmp_size,
    input  logic        pmp_store,
    input  logic        pmp_exec,
    input  logic        pmp_page,
    input  logic [1:0]  pmp_priv,
    output logic        pmp_ok,
    output logic        pmp_part,

    input  logic [11:0] dbg_addr,
    output logic [63:0] dbg_data,
    output logic        dbg_exists
);

    // mstatus. Stored: SIE, MIE, SPIE, MPIE, SPP, MPP, FS, VS, MPRV, SUM,
    // MXR, TVM, TW, TSR, and H's GVA and MPV. UXL and SXL read 2 (64-bit);
    // SD is FS or VS Dirty.
    logic        st_sie, st_mie, st_spie, st_mpie, st_spp;
    logic [1:0]  st_mpp, st_fs, st_vs;
    logic        st_mprv, st_sum, st_mxr, st_tvm, st_tw, st_tsr, st_gva, st_mpv, st_mtag_i;
    logic [63:0] mtvec, mscratch, mepc, mcause, mtval;
    logic [63:0] stvec, sscratch, sepc, scause, stval;
    logic [63:0] medeleg;
    logic [63:0] satp;
    // mie, in its own bit positions: SSIE, VSSIE, MSIE, STIE, VSTIE, MTIE,
    // SEIE, VSEIE, MEIE, SGEIE, LCOFIE.
    logic [13:0] mie;
    logic [3:0]  lines_q;               // MEIP SEIP MTIP MSIP lines as sampled
    logic [3:0]  lines_ret;             // ... as the last step to end sampled them
    logic        lcof_q, lcof_ret;      // LCOFIP, likewise
    logic        ssip, stip, seip;      // mip's software-writable bits
    logic        vssip;                 // ... and H's (hip's and hvip's VSSIP)
    logic        lcofip;                // Sscofpmf's overflow bit (software clears it)
    logic        lcof_pend;             // an overflow, for lcofip at the step's end
    logic [3:0]  mideleg;               // LCOFI, SEI, STI, SSI
    // envcfg: FIOM, CBIE (2 bits), CBCFE, CBZE; menvcfg's PBMTE, STCE, PMM,
    // MT_MODE; senvcfg's PMM, MT_MODE; mseccfg's PMM, MT_MODE.
    logic        menvcfg_fiom, menvcfg_pbmte, menvcfg_stce, senvcfg_fiom;
    logic [1:0]  menvcfg_cbie, menvcfg_pmm, menvcfg_mt_mode;
    logic [1:0]  senvcfg_cbie, senvcfg_pmm, senvcfg_mt_mode;
    logic [1:0]  mseccfg_pmm, mseccfg_mt_mode;
    logic        menvcfg_cbcfe, menvcfg_cbze, senvcfg_cbcfe, senvcfg_cbze;
    logic [63:0] stimecmp;
    logic        mstateen0_se, mstateen0_envcfg, mstateen0_mt;
    logic [3:1]  mstateen_se;           // SE (bit 63) of mstateen1-3: with H, writable
    // Svatag / Smvatag VITT base addresses (4 KiB aligned: bits 63:12 stored).
    logic [63:12] svittu_q, svitts_q, vsvittu_q, vsvitts_q, mvitt_q;
    // Zimt 128-bit tag generation exclusion masks (per execution environment).
    logic [63:0] mmtagexcl0, mmtagexcl1, menvmtagexcl0, menvmtagexcl1;
    logic [63:0] senvmtagexcl0, senvmtagexcl1, henvmtagexcl0, henvmtagexcl1;
    logic [63:0] tdata2;
    logic [4:0]  fflags;                // NV DZ OF UF NX
    // V's state. vl and vtype only a vset writes (vtype: vma, vta, vsew,
    // vlmul, with vill apart); vlenb is 16.
    logic [6:0]  vstart;
    logic        vxsat;
    logic [1:0]  vxrm;
    logic [7:0]  vl, vtype;
    logic        vill;

    // H. hstatus: GVA, SPV, SPVP, HU, MTAG_I, VTVM, VTW, VTSR, HUPMM, VUMT_MODE; VSXL reads 2.
    logic        hs_gva, hs_spv, hs_spvp, hs_hu, hs_mtag_i, hs_vtvm, hs_vtw, hs_vtsr;
    logic [1:0]  hs_hupmm, hs_vumt_mode;
    logic [63:0] hedeleg;
    logic [2:0]  hideleg;               // VSEI, VSTI, VSSI
    logic        hvip_vstip, hvip_vseip;
    logic [63:0] htval, htinst, mtval2, mtinst, htimedelta;
    // hgatp: MODE (Bare or Sv39x4), a 14-bit VMID and the root's PPN (whose
    // low two bits are zero: the Sv39x4 root is 16 KiB).
    logic        hgatp_mode;
    logic [13:0] hgatp_vmid;
    logic [43:0] hgatp_ppn_q;
    logic        henvcfg_fiom, henvcfg_cbcfe, henvcfg_cbze, henvcfg_pbmte_q, henvcfg_stce_q;
    logic [1:0]  henvcfg_cbie, henvcfg_pmm, henvcfg_mt_mode;
    logic        hstateen0_se, hstateen0_envcfg, hstateen0_mt;
    logic [3:1]  hstateen_se;           // ... and of hstateen1-3
    // The VS CSRs. vsstatus: SIE, SPIE, SPP, FS, VS, SUM, MXR; UXL reads 2.
    logic        vs_sie, vs_spie, vs_spp, vs_sum, vs_mxr;
    logic [1:0]  vs_fs, vs_vs;
    logic [63:0] vstvec, vsscratch, vsepc, vscause, vstval, vsatp, vstimecmp;

    localparam logic [11:0] CSR_TSELECT = 12'h7A0;
    localparam logic [11:0] CSR_TDATA1  = 12'h7A1;
    localparam logic [11:0] CSR_TDATA2  = 12'h7A2;
    localparam logic [11:0] CSR_STIMECMP  = 12'h14D;
    localparam logic [11:0] CSR_MSTATEEN0 = 12'h30C;
    localparam logic [11:0] CSR_MSTATEEN3 = 12'h30F;
    localparam logic [11:0] CSR_SSTATEEN0 = 12'h10C;
    localparam logic [11:0] CSR_SSTATEEN3 = 12'h10F;
    localparam logic [11:0] CSR_CYCLE     = 12'hC00;
    localparam logic [11:0] CSR_VSTART    = 12'h008;
    localparam logic [11:0] CSR_VXSAT     = 12'h009;
    localparam logic [11:0] CSR_VXRM      = 12'h00A;
    localparam logic [11:0] CSR_VCSR      = 12'h00F;
    localparam logic [11:0] CSR_VL        = 12'hC20;
    localparam logic [11:0] CSR_VTYPE     = 12'hC21;
    localparam logic [11:0] CSR_VLENB     = 12'hC22;
    localparam logic [11:0] CSR_HPMCOUNTER31 = 12'hC1F;

    // What can be delegated, as Spike has it with C, an MMU, Zicntr and H:
    // every exception S can handle (not 0, which cannot happen with C, nor
    // the ECALL from M), the hardware-error cause 19, and H's own (the
    // ECALL from VS, the guest-page faults and the virtual instruction).
    // What can be delegated: includes software-check (cause 18) for Zimt.
    localparam logic [63:0] MEDELEG_WRITABLE = 64'hFC_B7FE;
    // What HS-mode may hand on to VS-mode, as Spike has it: misaligned
    // fetches (which cannot happen) through U's ECALL, the page faults, and
    // the software-check and hardware-error causes 18 and 19.
    localparam logic [63:0] HEDELEG_WRITABLE = 64'hC_B1FF;
    // sstatus's view of mstatus: SIE, SPIE, UBE (0), SPP, VS, FS, SUM, MXR, UXL, SD.
    localparam logic [63:0] SSTATUS_MASK = 64'h8000_0003_000C_6722;
    // H's interrupts: VSSI, VSTI, VSEI and SGEI, which mideleg hands HS for good.
    localparam logic [13:0] H_INTS  = 14'h1444;
    localparam logic [13:0] VS_INTS = 14'h0444;

    logic [63:0] cnt_rdata, cnt_wresult, cnt_dbg_data;
    /* verilator lint_off UNUSEDSIGNAL */
    logic        cnt_exists;    // the read mux falls through to the counters
    /* verilator lint_on UNUSEDSIGNAL */
    logic        cnt_dbg_exists, cnt_x_exists, overflow;
    logic [31:0] mcounteren, scounteren, hcounteren;
    counters u_counters (
        .clk, .rst,
        .addr, .rdata(cnt_rdata), .exists(cnt_exists), .priv, .virt, .htimedelta,
        .x_addr, .x_exists(cnt_x_exists), .mcounteren, .scounteren, .hcounteren,
        .we, .wdata, .wresult(cnt_wresult),
        .retired, .mtime, .overflow,
        .dbg_addr, .dbg_data(cnt_dbg_data), .dbg_exists(cnt_dbg_exists)
    );

    logic [63:0] pmp_rdata, pmp_wresult, pmp_dbg_data;
    logic        pmp_exists, pmp_dbg_exists, pmp_x_exists;
    pmp u_pmp (
        .clk, .rst,
        .addr, .rdata(pmp_rdata), .exists(pmp_exists), .x_addr, .x_exists(pmp_x_exists),
        .we, .wdata, .wresult(pmp_wresult),
        .dbg_addr, .dbg_data(pmp_dbg_data), .dbg_exists(pmp_dbg_exists),
        .chk_addr(pmp_addr), .chk_size(pmp_size), .chk_store(pmp_store),
        .chk_exec(pmp_exec), .chk_page(pmp_page), .chk_priv(pmp_priv),
        .chk_ok(pmp_ok), .chk_part(pmp_part)
    );

    localparam logic [63:0] MISA = (64'd2 << 62)   // MXL = 64
                                 | (64'd1 << 21)   // V
                                 | (64'd1 << 20)   // U
                                 | (64'd1 << 18)   // S
                                 | (64'd1 << 12)   // M
                                 | (64'd1 << 7)    // H
                                 | (64'd1 << 5)    // F
                                 | (64'd1 << 3)    // D
                                 | (64'd1 << 8)    // I
                                 | (64'd1 << 2)    // C (Zca, and Zcb with it)
                                 | (64'd1 << 0)    // A (Zalrsc and Zaamo)
                                 | (64'd1 << 1);   // B: Zba, Zbb and Zbs

    function automatic logic [63:0] mstatus_value(
        logic sie_, logic mie_, logic spie_, logic mpie_, logic spp_, logic [1:0] mpp_,
        logic [1:0] fs_, logic [1:0] vs_, logic mprv_, logic sum_, logic mxr_, logic tvm_, logic tw_,
        logic tsr_, logic gva_, logic mpv_, logic mtag_i_);
        return ({63'b0, fs_ == 2'b11 || vs_ == 2'b11} << 63) | ({63'b0, mtag_i_} << 40)
             | ({63'b0, mpv_} << 39) | ({63'b0, gva_} << 38)
             | (64'd2 << 34) | (64'd2 << 32)
             | ({63'b0, tsr_} << 22) | ({63'b0, tw_} << 21) | ({63'b0, tvm_} << 20)
             | ({63'b0, mxr_} << 19) | ({63'b0, sum_} << 18) | ({63'b0, mprv_} << 17)
             | ({62'b0, fs_} << 13) | ({62'b0, mpp_} << 11) | ({62'b0, vs_} << 9) | ({63'b0, spp_} << 8)
             | ({63'b0, mpie_} << 7) | ({63'b0, spie_} << 5) | ({63'b0, mie_} << 3)
             | ({63'b0, sie_} << 1);
    endfunction

    wire [63:0] mstatus = mstatus_value(st_sie, st_mie, st_spie, st_mpie, st_spp, st_mpp, st_fs, st_vs,
                                        st_mprv, st_sum, st_mxr, st_tvm, st_tw, st_tsr,
                                        st_gva, st_mpv, st_mtag_i);
    // vsstatus has sstatus's fields, its own.
    wire [63:0] vsstatus = mstatus_value(vs_sie, 1'b0, vs_spie, 1'b0, vs_spp, 2'b0, vs_fs, vs_vs,
                                         1'b0, vs_sum, vs_mxr, 1'b0, 1'b0, 1'b0, 1'b0, 1'b0, 1'b0)
                           & SSTATUS_MASK;

    // In V = 1 the supervisor CSRs are VS-mode's stand-ins.
    function automatic logic [11:0] valias(logic [11:0] a, logic v);
        if (!v) return a;
        case (a)
            CSR_SSTATUS:  return CSR_VSSTATUS;
            CSR_SIE:      return CSR_VSIE;
            CSR_STVEC:    return CSR_VSTVEC;
            CSR_SSCRATCH: return CSR_VSSCRATCH;
            CSR_SEPC:     return CSR_VSEPC;
            CSR_SCAUSE:   return CSR_VSCAUSE;
            CSR_STVAL:    return CSR_VSTVAL;
            CSR_SIP:      return CSR_VSIP;
            CSR_STIMECMP: return CSR_VSTIMECMP;
            CSR_SATP:     return CSR_VSATP;
            CSR_SVITTU:   return CSR_VSVITTU;
            CSR_SVITTS:   return CSR_VSVITTS;
            default:      return a;
        endcase
    endfunction
    wire [11:0] a_eff = valias(addr, virt);

    // mstatus as a write of `v` leaves it: MPP's reserved 2 becomes U, as
    // Spike's legalize_privilege does.
    /* verilator lint_off UNUSEDSIGNAL */
    function automatic logic [63:0] mstatus_legal(logic [63:0] v);
        return mstatus_value(v[1], v[3], v[5], v[7], v[8], v[12:11] == 2'd2 ? PRIV_U : v[12:11],
                             v[14:13], v[10:9], v[17], v[18], v[19], v[20], v[21], v[22], v[38], v[39], v[40]);
    endfunction
    /* verilator lint_on UNUSEDSIGNAL */
    // The new mstatus for a write to mstatus or sstatus, and vsstatus for
    // one to vsstatus (or sstatus from V = 1).
    wire [63:0] mstatus_new = mstatus_legal(a_eff == CSR_SSTATUS
                                            ? (mstatus & ~SSTATUS_MASK) | (wdata & SSTATUS_MASK)
                                            : wdata);
    wire [63:0] vsstatus_new = mstatus_value(wdata[1], 1'b0, wdata[5], 1'b0, wdata[8], 2'b0, wdata[14:13],
                                             wdata[10:9], 1'b0, wdata[18], wdata[19], 1'b0, 1'b0, 1'b0, 1'b0, 1'b0, 1'b0)
                               & SSTATUS_MASK;

    // Sstc: with menvcfg.STCE, STIP is the comparison of time against
    // stimecmp (and software cannot write it); without, it is mip's own bit.
    assign      seip_sw  = seip;
    wire        stip_cmp = mtime >= stimecmp;
    wire        stip_eff = menvcfg_stce ? stip_cmp : stip;
    // henvcfg's PBMTE and STCE read zero while menvcfg's are clear.
    wire        henvcfg_pbmte = henvcfg_pbmte_q && menvcfg_pbmte;
    wire        henvcfg_stce  = henvcfg_stce_q && menvcfg_stce;
    logic       vstip_cmp;      // the guest's Sstc compare (see below)
    // mip, in its bit positions: the lines (MEIP, MTIP, MSIP, and the
    // controller's SEIP) as sampled, with the software bits; mip.SEIP is the
    // line ORed with its software bit, as in Spike. VSTIP is hvip's, ORed
    // with the guest's Sstc compare under henvcfg.STCE; VSEIP is hvip's.
    function automatic logic [13:0] ip_bits(logic [3:0] l, logic ss, logic st, logic se, logic lc,
                                            logic vss, logic vst, logic vse);
        return {lc, 1'b0, l[3], vse, l[2] | se, 1'b0, l[1], vst, st, 1'b0, l[0], vss, ss, 1'b0};
    endfunction
    wire        vstip_eff = hvip_vstip || (henvcfg_stce && vstip_cmp);
    // The debug port (lockstep's view after each step) compares at once:
    // the pipelined compare lags a write to vstimecmp or htimedelta by two
    // cycles, which no instruction sees (CSR writes flush) but the
    // testbench, reading straight after the write's step, would.
    wire [63:0] gtime_dbg = mtime + htimedelta;
    wire        vstip_dbg = hvip_vstip || (henvcfg_stce && gtime_dbg >= vstimecmp);
    wire [13:0] mideleg_s    = {mideleg[3], 3'b0, mideleg[2], 3'b0, mideleg[1], 3'b0, mideleg[0], 1'b0};
    wire [13:0] mideleg_all  = mideleg_s | H_INTS;
    wire [13:0] hideleg_bits = {3'b0, hideleg[2], 3'b0, hideleg[1], 3'b0, hideleg[0], 2'b0};

    // satp and vsatp: MODE is Bare (0) or Sv39 (8), with 16 ASID bits and a
    // 44-bit PPN. A satp write of any other mode changes nothing, as in
    // Spike, and so does one to satp from VS-mode (vsatp); a write to
    // vsatp by name keeps its old mode and takes the rest.
    wire        satp_mode_ok = wdata[63:60] == 4'd0 || wdata[63:60] == 4'd8;
    wire [63:0] satp_new  = satp_mode_ok ? wdata : satp;
    wire [63:0] vsatp_new = addr == CSR_SATP ? (satp_mode_ok ? wdata : vsatp)
                                             : {satp_mode_ok ? wdata[63:60] : vsatp[63:60], wdata[59:0]};
    wire [63:0] hgatp      = {hgatp_mode ? 4'd8 : 4'd0, 2'b0, hgatp_vmid, hgatp_ppn_q};
    wire        hgatp_mode_new = satp_mode_ok ? wdata[63] : hgatp_mode;
    wire [63:0] hstatus = {12'b0, hs_vumt_mode, hs_hupmm, 14'b0, 2'd2, 9'b0, hs_vtsr, hs_vtw, hs_vtvm,
                           9'b0, hs_mtag_i, hs_hu, hs_spvp, hs_spv, hs_gva, 6'b0};
    wire [63:0] henvcfg = {henvcfg_stce, henvcfg_pbmte, 26'b0, henvcfg_mt_mode, henvcfg_pmm, 24'b0,
                           henvcfg_cbze, henvcfg_cbcfe, henvcfg_cbie, 3'b0, henvcfg_fiom};
    wire [63:0] mseccfg = {28'b0, mseccfg_mt_mode, mseccfg_pmm, 32'b0};
    wire [63:0] hstateen0 = {hstateen0_se && mstateen0_se, hstateen0_envcfg && mstateen0_envcfg,
                             6'b0, hstateen0_mt && mstateen0_mt, 55'b0};

    // A read: {exists, value}, of the CSR at `a` (stand-ins already applied).
    function automatic logic [64:0] read_csr(logic [11:0] a, logic [3:0] l, logic lc, logic vst);
        logic [63:0] ip, ie;
        ip = {50'b0, ip_bits(l, ssip, stip_eff, seip, lc, vssip, vst, hvip_vseip)};
        ie = {50'b0, mie};
        case (a)
            CSR_MSTATUS:    return {1'b1, mstatus};
            CSR_MISA:       return {1'b1, MISA};
            CSR_MEDELEG:    return {1'b1, medeleg};
            CSR_MIDELEG:    return {1'b1, 50'b0, mideleg_all};
            CSR_MIE:        return {1'b1, ie};
            CSR_MIP:        return {1'b1, ip};
            CSR_MTVEC:      return {1'b1, mtvec};
            CSR_MSCRATCH:   return {1'b1, mscratch};
            CSR_MEPC:       return {1'b1, mepc};
            CSR_MCAUSE:     return {1'b1, mcause};
            CSR_MTVAL:      return {1'b1, mtval};
            CSR_MTVAL2:     return {1'b1, mtval2};
            CSR_MTINST:     return {1'b1, mtinst};
            CSR_MVENDORID, CSR_MARCHID, CSR_MIMPID, CSR_MHARTID, CSR_MCONFIGPTR:
                            return {1'b1, 64'd0};
            CSR_MENVCFG:    return {1'b1, menvcfg_stce, menvcfg_pbmte, 26'b0, menvcfg_mt_mode, menvcfg_pmm,
                                        24'b0, menvcfg_cbze, menvcfg_cbcfe, menvcfg_cbie, 3'b0, menvcfg_fiom};
            CSR_MSECCFG:    return {1'b1, mseccfg};
            CSR_STIMECMP:   return {1'b1, stimecmp};
            CSR_MSTATEEN0:  return {1'b1, mstateen0_se, mstateen0_envcfg, 6'b0, mstateen0_mt, 55'b0};
            12'h30D, 12'h30E, CSR_MSTATEEN3:
                            return {1'b1, mstateen_se[a[1:0]], 63'd0};
            CSR_SSTATEEN0, 12'h10D, 12'h10E, CSR_SSTATEEN3:
                            return {1'b1, 64'd0};
            CSR_SSTATUS:    return {1'b1, mstatus & SSTATUS_MASK};
            CSR_SIE:        return {1'b1, ie & {50'b0, mideleg_s}};
            CSR_SIP:        return {1'b1, ip & {50'b0, mideleg_s}};
            CSR_STVEC:      return {1'b1, stvec};
            CSR_SSCRATCH:   return {1'b1, sscratch};
            CSR_SEPC:       return {1'b1, sepc};
            CSR_SCAUSE:     return {1'b1, scause};
            CSR_STVAL:      return {1'b1, stval};
            CSR_SATP:       return {1'b1, satp};
            CSR_SENVCFG:    return {1'b1, 28'b0, senvcfg_mt_mode, senvcfg_pmm, 24'b0, senvcfg_cbze,
                                        senvcfg_cbcfe, senvcfg_cbie, 3'b0, senvcfg_fiom};
            // Svatag / Smvatag / Zimt CSRs
            CSR_SVITTU:           return {1'b1, svittu_q, 12'b0};
            CSR_SVITTS:           return {1'b1, svitts_q, 12'b0};
            CSR_VSVITTU:          return {1'b1, vsvittu_q, 12'b0};
            CSR_VSVITTS:          return {1'b1, vsvitts_q, 12'b0};
            CSR_MVITT:            return {1'b1, mvitt_q, 12'b0};
            CSR_SENVMTAGEXCLUDE0: return {1'b1, senvmtagexcl0};
            CSR_SENVMTAGEXCLUDE1: return {1'b1, senvmtagexcl1};
            CSR_HENVMTAGEXCLUDE0: return {1'b1, henvmtagexcl0};
            CSR_HENVMTAGEXCLUDE1: return {1'b1, henvmtagexcl1};
            CSR_MMTAGEXCLUDE0:    return {1'b1, mmtagexcl0};
            CSR_MMTAGEXCLUDE1:    return {1'b1, mmtagexcl1};
            CSR_MENVMTAGEXCLUDE0: return {1'b1, menvmtagexcl0};
            CSR_MENVMTAGEXCLUDE1: return {1'b1, menvmtagexcl1};
            // H
            CSR_HSTATUS:    return {1'b1, hstatus};
            CSR_HEDELEG:    return {1'b1, hedeleg};
            CSR_HIDELEG:    return {1'b1, 50'b0, hideleg_bits};
            CSR_HIE:        return {1'b1, ie & {50'b0, H_INTS}};
            CSR_HIP:        return {1'b1, ip & {50'b0, H_INTS}};
            CSR_HVIP:       return {1'b1, ip & {50'b0, VS_INTS} & ~64'h40 | {57'b0, hvip_vstip, 6'b0}};
            CSR_HTIMEDELTA: return {1'b1, htimedelta};
            CSR_HGEIE, CSR_HGEIP:
                            return {1'b1, 64'd0};
            12'h60D, 12'h60E, CSR_HSTATEEN3:
                            return {1'b1, hstateen_se[a[1:0]] && mstateen_se[a[1:0]], 63'd0};
            CSR_HENVCFG:    return {1'b1, henvcfg};
            CSR_HSTATEEN0:  return {1'b1, hstateen0};
            CSR_HTVAL:      return {1'b1, htval};
            CSR_HTINST:     return {1'b1, htinst};
            CSR_HGATP:      return {1'b1, hgatp};
            CSR_VSSTATUS:   return {1'b1, vsstatus};
            CSR_VSIE:       return {1'b1, (ie & {50'b0, hideleg_bits}) >> 1};
            CSR_VSIP:       return {1'b1, (ip & {50'b0, hideleg_bits}) >> 1};
            CSR_VSTVEC:     return {1'b1, vstvec};
            CSR_VSSCRATCH:  return {1'b1, vsscratch};
            CSR_VSEPC:      return {1'b1, vsepc};
            CSR_VSCAUSE:    return {1'b1, vscause};
            CSR_VSTVAL:     return {1'b1, vstval};
            CSR_VSTIMECMP:  return {1'b1, vstimecmp};
            CSR_VSATP:      return {1'b1, vsatp};
            // Sdtrig is not claimed, but riscv-tests' breakpoint test reads
            // tselect and fails if it traps; tdata1 reads zero (no trigger),
            // as on the interpreter.
            CSR_TSELECT, CSR_TDATA1:
                            return {1'b1, 64'd0};
            CSR_TDATA2:     return {1'b1, tdata2};
            CSR_FFLAGS:     return {1'b1, 59'b0, fflags};
            CSR_FRM:        return {1'b1, 61'b0, frm};
            CSR_FCSR:       return {1'b1, 56'b0, frm, fflags};
            CSR_VSTART:     return {1'b1, 57'b0, vstart};
            CSR_VXSAT:      return {1'b1, 63'b0, vxsat};
            CSR_VXRM:       return {1'b1, 62'b0, vxrm};
            CSR_VCSR:       return {1'b1, 61'b0, vxrm, vxsat};
            CSR_VL:         return {1'b1, 56'b0, vl};
            CSR_VTYPE:      return {1'b1, vill, 55'b0, vtype};
            CSR_VLENB:      return {1'b1, 64'd16};
            default:        return {1'b0, 64'd0};
        endcase
    endfunction

    // The lines as this cycle's step sees them: live while it samples.
    wire [3:0]  lines_live = {irq_mei, irq_sei, irq_mti, irq_msi};
    wire [3:0]  lines_now  = sample ? lines_live : lines_q;
    wire        lcof_now   = sample ? lcofip : lcof_q;

    logic [64:0] own, own_dbg;
    /* verilator lint_off UNUSEDSIGNAL */
    logic [64:0] own_x;     // only its exists bit
    /* verilator lint_on UNUSEDSIGNAL */
    assign own     = read_csr(a_eff, lines_now, lcofip, vstip_eff);
    assign own_x   = read_csr(x_addr, lines_now, lcofip, vstip_eff);
    // The next step samples before the testbench reads the last one's
    // state, so the debug port shows mip as the last step saw it.
    assign own_dbg = read_csr(dbg_addr, lines_ret, lcof_ret, vstip_dbg);
    wire   x_exists   = own_x[64] || cnt_x_exists || pmp_x_exists;
    assign rdata      = own[64] ? own[63:0] : pmp_exists ? pmp_rdata : cnt_rdata;
    assign dbg_exists = own_dbg[64] || cnt_dbg_exists || pmp_dbg_exists;
    assign dbg_data   = own_dbg[64] ? own_dbg[63:0] : pmp_dbg_exists ? pmp_dbg_data : cnt_dbg_data;

    // ------------------------------------------------------------------
    // Access checks, for the CSR instruction in EX
    // ------------------------------------------------------------------
    // Bits 9:8 of the address name the lowest privilege that may reach it:
    // U, S, HS (the hypervisor's and the VS CSRs) or M, HS-mode ranking
    // between S and M, which keeps VS-mode out. Below that, from VS or VU,
    // one that HS-mode could reach (its own gates passing) is a virtual
    // instruction, anything else illegal. Then each CSR's gates, made at
    // the mode itself: illegal for M's gates, virtual for H's.
    //
    // The gates at privilege p, V = v: {illegal, virtual}.
    wire [3:0] mse_all = {mstateen_se, mstateen0_se};
    wire [3:0] hse_all = {hstateen_se & mstateen_se, hstateen0_se};
    // `tvm_on` is mstatus.TVM as it counts: not at all when asking whether
    // HS-mode could make an access a V = 1 mode may not (the H spec's
    // "assuming mstatus.TVM=0"), which decides virtual against illegal.
    function automatic logic [1:0] gates(logic [11:0] a, logic [1:0] p, logic v, logic tvm_on);
        logic ill, vir;
        logic [31:0] bit_;
        ill = 1'b0;
        vir = 1'b0;
        bit_ = 32'd1 << a[4:0];
        if (a == CSR_SATP) begin
            // TVM keeps HS-mode's satp, VTVM VS-mode's (which is vsatp).
            if (v) vir = hs_vtvm;
            else   ill = p == PRIV_S && tvm_on;
        end else if (a == CSR_HGATP) begin
            ill = !v && p == PRIV_S && tvm_on;
        end else if (a == CSR_STIMECMP || a == CSR_VSTIMECMP) begin
            // Below M, (v)stimecmp needs menvcfg.STCE and mcounteren.TM;
            // from VS-mode henvcfg.STCE and hcounteren.TM too.
            ill = p != PRIV_M && (!menvcfg_stce || !mcounteren[1]);
            vir = v && (!hcounteren[1] || !henvcfg_stce);
        end else if (a == CSR_SENVCFG) begin
            ill = p != PRIV_M && !mstateen0_envcfg;
            vir = v && !(hstateen0_envcfg && mstateen0_envcfg);
        end else if (a == CSR_HENVCFG) begin
            ill = p != PRIV_M && !mstateen0_envcfg;
        end else if (a inside {CSR_SVITTU, CSR_SVITTS, CSR_SENVMTAGEXCLUDE0, CSR_SENVMTAGEXCLUDE1}) begin
            ill = p != PRIV_M && !mstateen0_mt;
            vir = v && !(hstateen0_mt && mstateen0_mt);
        end else if (a inside {CSR_VSVITTU, CSR_VSVITTS, CSR_HENVMTAGEXCLUDE0, CSR_HENVMTAGEXCLUDE1}) begin
            ill = p != PRIV_M && !mstateen0_mt;
        end else if (a >= CSR_SSTATEEN0 && a <= CSR_SSTATEEN3) begin
            // mstateenN's SE gates sstateenN and hstateenN, hstateenN's
            // sstateenN from VS.
            ill = p != PRIV_M && !mse_all[a[1:0]];
            vir = v && !hse_all[a[1:0]];
        end else if (a >= CSR_HSTATEEN0 && a <= CSR_HSTATEEN3) begin
            ill = p != PRIV_M && !mse_all[a[1:0]];
        end else if (a >= CSR_CYCLE && a <= CSR_HPMCOUNTER31) begin
            // Below M, only if mcounteren enables the counter; in VS and VU
            // only if hcounteren does too; in U and VU only if scounteren
            // does as well.
            ill = (p != PRIV_M && (mcounteren & bit_) == '0)
               || (p == PRIV_U && !v && (scounteren & bit_) == '0);
            vir = v && ((hcounteren & bit_) == '0 || (p == PRIV_U && (scounteren & bit_) == '0));
        end else if (a == CSR_FFLAGS || a == CSR_FRM || a == CSR_FCSR) begin
            // FS Off makes them no one's, vsstatus's too in V = 1.
            ill = st_fs == 2'b00 || (v && vs_fs == 2'b00);
        end else if (a inside {CSR_VSTART, CSR_VXSAT, CSR_VXRM, CSR_VCSR, CSR_VL, CSR_VTYPE, CSR_VLENB}) begin
            // VS Off likewise for V's.
            ill = st_vs == 2'b00 || (v && vs_vs == 2'b00);
        end
        return {ill, !ill && vir};
    endfunction
    wire [1:0] have      = priv == PRIV_M ? 2'd3 : priv == PRIV_S ? (virt ? 2'd1 : 2'd2) : 2'd0;
    wire       x_low     = have < x_addr[9:8];
    wire [1:0] x_gates   = gates(x_addr, priv, virt, st_tvm);
    /* verilator lint_off UNUSEDSIGNAL */
    wire [1:0] x_gates_hs = gates(x_addr, PRIV_S, 1'b0, 1'b0);  // (HS-mode is never virtual)
    /* verilator lint_on UNUSEDSIGNAL */
    always_comb begin
        x_illegal = 1'b0;
        x_virtual = 1'b0;
        if (!x_exists || (x_writes && x_addr[11:10] == 2'b11))
            x_illegal = 1'b1;
        else if (x_low) begin
            if (virt && x_addr[9:8] != 2'd3 && !x_gates_hs[1]) x_virtual = 1'b1;
            else                                               x_illegal = 1'b1;
        end else begin
            x_illegal = x_gates[1];
            x_virtual = x_gates[0];
        end
    end

    // ------------------------------------------------------------------
    // Writes
    // ------------------------------------------------------------------
    // mie and the software bits of mip after a write; sie and sip reach
    // only what mideleg hands to S, and of sip only SSIP and LCOFIP are
    // writable. Under STCE, STIP is not software's. hie reaches H's bits,
    // vsie the VS bits hideleg hands VS (one place up); of hip, hvip and
    // vsip only VSSIP is writable (vsip's, if hideleg hands it).
    function automatic logic [13:0] ie_new(logic [11:0] a, logic [13:0] w);
        case (a)
            CSR_SIE:  return (mie & ~mideleg_s) | (w[13:0] & mideleg_s);
            CSR_HIE:  return (mie & ~H_INTS) | (w[13:0] & H_INTS);
            CSR_VSIE: return (mie & ~hideleg_bits) | ({w[12:0], 1'b0} & hideleg_bits);
            default:  return w[13:0] & 14'h3EEE;   // MIE: every interrupt there is
        endcase
    endfunction
    wire [13:0] mie_new  = ie_new(a_eff, wdata[13:0]);
    wire       ssip_new = a_eff == CSR_SIP ? (mideleg[0] ? wdata[1] : ssip) : wdata[1];
    wire       stip_new = a_eff == CSR_SIP || menvcfg_stce ? stip : wdata[5];
    wire       seip_new = a_eff == CSR_SIP ? seip : wdata[9];
    wire       lcof_new = a_eff == CSR_SIP ? (mideleg[3] ? wdata[13] : lcofip) : wdata[13];
    wire       vssip_new = a_eff == CSR_VSIP ? (hideleg[0] ? wdata[1] : vssip) : wdata[2];
    // envcfg / mseccfg / hstatus WARL: CBIE's reserved 2 becomes 0; PMM,
    // MT_MODE, HUPMM and VUMT_MODE keep their old value on reserved 1.
    function automatic logic [1:0] warl_2(logic [1:0] old_v, logic [1:0] new_v);
        return new_v == 2'd1 ? old_v : new_v;
    endfunction
    function automatic logic [63:0] legal_excl0(logic [63:0] v);
        return v[15:0] == 16'hFFFF ? (v & ~64'd1) : v;
    endfunction
    wire [1:0] cbie_new = wdata[5:4] == 2'd2 ? 2'd0 : wdata[5:4];
    wire [1:0] mpmm_new  = warl_2(menvcfg_pmm, wdata[33:32]);
    wire [1:0] mmt_new   = warl_2(menvcfg_mt_mode, wdata[35:34]);
    wire [1:0] spmm_new  = warl_2(senvcfg_pmm, wdata[33:32]);
    wire [1:0] smt_new   = warl_2(senvcfg_mt_mode, wdata[35:34]);
    wire [1:0] hpmm_new  = warl_2(henvcfg_pmm, wdata[33:32]);
    wire [1:0] hmt_new   = warl_2(henvcfg_mt_mode, wdata[35:34]);
    wire [1:0] sec_pmm_new = warl_2(mseccfg_pmm, wdata[33:32]);
    wire [1:0] sec_mt_new  = warl_2(mseccfg_mt_mode, wdata[35:34]);
    wire [1:0] hupmm_new = warl_2(hs_hupmm, wdata[49:48]);
    wire [1:0] vumt_new  = warl_2(hs_vumt_mode, wdata[51:50]);
    // LCOFIP as this step leaves it, before any overflow lands.
    wire       lcof_step = we && (a_eff == CSR_MIP || a_eff == CSR_SIP)
                         ? lcof_new : lcofip;
    wire [63:0] ip_new_bits = {50'b0, ip_bits(lines_now, ssip_new, menvcfg_stce ? stip_cmp : stip_new,
                                              seip_new, lcof_new, a_eff == CSR_MIP ? wdata[2] : vssip,
                                              vstip_eff, hvip_vseip)};
    wire [63:0] ip_vs_bits  = {50'b0, ip_bits(lines_now, ssip, stip_eff, seip, lcofip,
                                              vssip_new, vstip_eff, hvip_vseip)};
    // hvip reads its own VSTIP bit alone (the Sstc compare is ORed in mip
    // and hip, not here).
    wire [63:0] hvip_new    = {53'b0, wdata[10], 3'b0, wdata[6], 3'b0, wdata[2], 2'b0};
    // henvcfg's PBMTE and STCE take a write only while menvcfg's are set.
    wire        hpbmte_new = menvcfg_pbmte ? wdata[62] : henvcfg_pbmte_q;
    wire        hstce_new  = menvcfg_stce ? wdata[63] : henvcfg_stce_q;

    always_comb begin
        case (a_eff)
            CSR_MSTATUS:  wresult = mstatus_new;
            CSR_SSTATUS:  wresult = mstatus_new & SSTATUS_MASK;
            CSR_VSSTATUS: wresult = vsstatus_new;
            CSR_MEDELEG:  wresult = wdata & MEDELEG_WRITABLE;
            CSR_MIDELEG:  wresult = (wdata & 64'h2222) | {50'b0, H_INTS};
            CSR_HEDELEG:  wresult = wdata & HEDELEG_WRITABLE;
            CSR_HIDELEG:  wresult = wdata & {50'b0, VS_INTS};
            CSR_MIE:      wresult = {50'b0, mie_new};
            CSR_SIE:      wresult = {50'b0, mie_new & mideleg_s};
            CSR_HIE:      wresult = {50'b0, mie_new & H_INTS};
            CSR_VSIE:     wresult = {51'b0, mie_new[13:1] & hideleg_bits[13:1]};
            CSR_MIP:      wresult = ip_new_bits;
            CSR_SIP:      wresult = ip_new_bits & {50'b0, mideleg_s};
            CSR_HIP:      wresult = {ip_new_bits[63:3], wdata[2], ip_new_bits[1:0]} & {50'b0, H_INTS};
            CSR_HVIP:     wresult = hvip_new;
            CSR_VSIP:     wresult = (ip_vs_bits & {50'b0, hideleg_bits}) >> 1;
            CSR_MTVEC, CSR_STVEC, CSR_VSTVEC:
                          wresult = wdata & ~64'd2;     // MODE 0 or 1; bit 1 is reserved
            CSR_MEPC, CSR_SEPC, CSR_VSEPC:
                          wresult = wdata & ~64'd1;
            CSR_MENVCFG:  wresult = {wdata[63:62], 26'b0, mmt_new, mpmm_new, 24'b0, wdata[7:6],
                                     cbie_new, 3'b0, wdata[0]};
            CSR_SENVCFG:  wresult = {28'b0, smt_new, spmm_new, 24'b0, wdata[7:6], cbie_new, 3'b0, wdata[0]};
            CSR_HENVCFG:  wresult = {hstce_new && menvcfg_stce, hpbmte_new && menvcfg_pbmte, 26'b0,
                                     hmt_new, hpmm_new, 24'b0, wdata[7:6], cbie_new, 3'b0, wdata[0]};
            CSR_MSECCFG:  wresult = {28'b0, sec_mt_new, sec_pmm_new, 32'b0};
            CSR_SVITTU, CSR_SVITTS, CSR_VSVITTU, CSR_VSVITTS, CSR_MVITT:
                          wresult = {wdata[63:12], 12'b0};
            CSR_SENVMTAGEXCLUDE0, CSR_HENVMTAGEXCLUDE0, CSR_MMTAGEXCLUDE0, CSR_MENVMTAGEXCLUDE0:
                          wresult = legal_excl0(wdata);
            CSR_SENVMTAGEXCLUDE1, CSR_HENVMTAGEXCLUDE1, CSR_MMTAGEXCLUDE1, CSR_MENVMTAGEXCLUDE1:
                          wresult = wdata;
            CSR_STIMECMP, CSR_VSTIMECMP:
                          wresult = wdata;
            CSR_MSTATEEN0: wresult = wdata & 64'hC080_0000_0000_0000;
            CSR_HSTATEEN0: wresult = wdata & {mstateen0_se, mstateen0_envcfg, 6'b0, mstateen0_mt, 55'b0};
            12'h30D, 12'h30E, CSR_MSTATEEN3:
                           wresult = wdata & 64'h8000_0000_0000_0000;
            12'h60D, 12'h60E, CSR_HSTATEEN3:
                           wresult = wdata & {mstateen_se[a_eff[1:0]], 63'b0};
            CSR_SATP:     wresult = satp_new;
            CSR_VSATP:    wresult = vsatp_new;
            CSR_HGATP:    wresult = {hgatp_mode_new ? 4'd8 : 4'd0, 2'b0, wdata[57:44], wdata[43:2], 2'b0};
            CSR_HSTATUS:  wresult = {12'b0, vumt_new, hupmm_new, 14'b0, 2'd2, 9'b0, wdata[22:20],
                                     9'b0, wdata[10:6], 6'b0};
            CSR_FFLAGS:   wresult = wdata & 64'h1F;
            CSR_FRM:      wresult = wdata & 64'h7;
            CSR_FCSR:     wresult = wdata & 64'hFF;
            CSR_VSTART:   wresult = wdata & 64'h7F;
            CSR_VXSAT:    wresult = wdata & 64'h1;
            CSR_VXRM:     wresult = wdata & 64'h3;
            CSR_VCSR:     wresult = wdata & 64'h7;
            CSR_MSCRATCH, CSR_MCAUSE, CSR_MTVAL, CSR_TDATA2,
            CSR_SSCRATCH, CSR_SCAUSE, CSR_STVAL,
            CSR_VSSCRATCH, CSR_VSCAUSE, CSR_VSTVAL,
            CSR_HTVAL, CSR_HTINST, CSR_MTVAL2, CSR_MTINST, CSR_HTIMEDELTA:
                          wresult = wdata;
            default:      wresult = own[64] ? rdata                 // read-only
                                  : pmp_exists ? pmp_wresult : cnt_wresult;
        endcase
    end

    // ------------------------------------------------------------------
    // Where a trap goes: VS from V = 1 when delegated twice, HS below M
    // when delegated, else M.
    // ------------------------------------------------------------------
    wire [5:0] trap_code = trap_cause[5:0];
    wire       trap_int  = trap_cause[63];
    wire to_vs = virt && (trap_int ? trap_code < 6'd14 && hideleg_bits[trap_code[3:0]]
                                   : medeleg[trap_code] && hedeleg[trap_code]);
    wire to_hs = !to_vs && priv != PRIV_M
              && (trap_int ? trap_code < 6'd14 && mideleg_all[trap_code[3:0]] : medeleg[trap_code]);
    // VS-mode's interrupts arrive as S-mode's: VSSI as SSI, and so on.
    wire [5:0] vs_code = trap_int ? trap_code - 6'd1 : trap_code;
    assign trap_base = to_vs ? {vstvec[63:2], 2'b00} : to_hs ? {stvec[63:2], 2'b00} : {mtvec[63:2], 2'b00};
    assign trap_vec  = to_vs ? vstvec[0] : to_hs ? stvec[0] : mtvec[0];
    assign vec_code  = to_vs ? irq_code - 5'd1 : irq_code;
    // The increments come from registers alone; only the choice waits for
    // the cause. They are registered too, a cycle behind xtvec: as wires,
    // Yosys shares the adders behind the choice, which puts a 57-bit carry
    // chain after the interrupt decision. xtvec is written only by CSR
    // instructions, which flush, so no trap meets the stale value.
    logic [56:0] stvec_hi1, mtvec_hi1, vstvec_hi1;
    always_ff @(posedge clk) begin
        stvec_hi1  <= stvec[63:7] + 57'd1;
        mtvec_hi1  <= mtvec[63:7] + 57'd1;
        vstvec_hi1 <= vstvec[63:7] + 57'd1;
    end
    assign trap_base_hi1 = to_vs ? vstvec_hi1 : to_hs ? stvec_hi1 : mtvec_hi1;

    always_ff @(posedge clk) begin
        if (rst) begin
            priv     <= PRIV_M;
            virt     <= 1'b0;
            st_sie   <= 1'b0;  st_mie  <= 1'b0;  st_spie <= 1'b0;  st_mpie <= 1'b0;
            st_spp   <= 1'b0;  st_mpp  <= PRIV_U; st_fs  <= 2'b00;   // MPP U, as Spike resets it
            st_vs    <= 2'b00;
            vstart   <= '0;  vxsat <= 1'b0;  vxrm <= '0;
            // vill until the first vset, as Spike resets it.
            vl       <= '0;  vtype <= '0;  vill <= 1'b1;
            st_mprv  <= 1'b0;  st_sum  <= 1'b0;  st_mxr  <= 1'b0;
            st_tvm   <= 1'b0;  st_tw   <= 1'b0;  st_tsr  <= 1'b0;
            st_gva   <= 1'b0;  st_mpv  <= 1'b0;  st_mtag_i <= 1'b0;
            medeleg  <= '0;
            mideleg  <= '0;
            mie      <= '0;
            ssip     <= 1'b0;  stip    <= 1'b0;  seip    <= 1'b0;  lcofip <= 1'b0;
            vssip    <= 1'b0;
            menvcfg_stce  <= 1'b0;
            menvcfg_cbie  <= '0;  menvcfg_cbcfe <= 1'b0;  menvcfg_cbze <= 1'b0;
            menvcfg_pmm   <= '0;  menvcfg_mt_mode <= '0;
            senvcfg_cbie  <= '0;  senvcfg_cbcfe <= 1'b0;  senvcfg_cbze <= 1'b0;
            senvcfg_pmm   <= '0;  senvcfg_mt_mode <= '0;
            mseccfg_pmm   <= '0;  mseccfg_mt_mode <= '0;
            // No architectural reset value: all ones keeps STIP low until
            // software arms it, as on the interpreter.
            stimecmp <= '1;
            mstateen0_se <= 1'b0;  mstateen0_envcfg <= 1'b0;  mstateen0_mt <= 1'b0;  mstateen_se <= '0;
            svittu_q <= '0;  svitts_q <= '0;  vsvittu_q <= '0;  vsvitts_q <= '0;  mvitt_q <= '0;
            mmtagexcl0 <= '0;  mmtagexcl1 <= '0;  menvmtagexcl0 <= '0;  menvmtagexcl1 <= '0;
            senvmtagexcl0 <= '0;  senvmtagexcl1 <= '0;  henvmtagexcl0 <= '0;  henvmtagexcl1 <= '0;
            mtvec    <= '0;  mscratch <= '0;  mepc <= '0;  mcause <= '0;  mtval <= '0;
            stvec    <= '0;  sscratch <= '0;  sepc <= '0;  scause <= '0;  stval <= '0;
            satp     <= '0;
            menvcfg_fiom  <= 1'b0;
            menvcfg_pbmte <= 1'b0;
            senvcfg_fiom  <= 1'b0;
            tdata2   <= '0;
            fflags   <= '0;
            frm      <= '0;
            hs_gva   <= 1'b0;  hs_spv  <= 1'b0;  hs_spvp <= 1'b0;  hs_hu   <= 1'b0;
            hs_mtag_i <= 1'b0;
            hs_vtvm  <= 1'b0;  hs_vtw  <= 1'b0;  hs_vtsr <= 1'b0;  hs_hupmm <= '0;  hs_vumt_mode <= '0;
            hedeleg  <= '0;
            hideleg  <= '0;
            hvip_vstip <= 1'b0;  hvip_vseip <= 1'b0;
            htval    <= '0;  htinst <= '0;  mtval2 <= '0;  mtinst <= '0;  htimedelta <= '0;
            hgatp_mode <= 1'b0;  hgatp_vmid <= '0;  hgatp_ppn_q <= '0;
            henvcfg_fiom <= 1'b0;  henvcfg_cbcfe <= 1'b0;  henvcfg_cbze <= 1'b0;
            henvcfg_pbmte_q <= 1'b0;  henvcfg_stce_q <= 1'b0;
            henvcfg_cbie <= '0;  henvcfg_pmm <= '0;  henvcfg_mt_mode <= '0;
            hstateen0_se <= 1'b0;  hstateen0_envcfg <= 1'b0;  hstateen0_mt <= 1'b0;  hstateen_se <= '0;
            vs_sie   <= 1'b0;  vs_spie <= 1'b0;  vs_spp <= 1'b0;  vs_sum <= 1'b0;  vs_mxr <= 1'b0;
            vs_fs    <= 2'b00;
            vs_vs    <= 2'b00;
            vstvec   <= '0;  vsscratch <= '0;  vsepc <= '0;  vscause <= '0;  vstval <= '0;
            vsatp    <= '0;
            vstimecmp <= '1;
        end else begin
            // A CSR instruction's write never shares a step with a trap,
            // MRET or SRET (rtl/core.sv writes in a cycle of its own), so
            // the two need no priority between them.
            if (we) begin
                case (a_eff)
                    CSR_MSTATUS, CSR_SSTATUS: begin
                        st_sie  <= mstatus_new[1];  st_mie  <= mstatus_new[3];
                        st_spie <= mstatus_new[5];  st_mpie <= mstatus_new[7];
                        st_spp  <= mstatus_new[8];  st_mpp  <= mstatus_new[12:11];
                        st_fs   <= mstatus_new[14:13];
                        st_vs   <= mstatus_new[10:9];
                        st_mprv <= mstatus_new[17]; st_sum  <= mstatus_new[18];
                        st_mxr  <= mstatus_new[19]; st_tvm  <= mstatus_new[20];
                        st_tw   <= mstatus_new[21]; st_tsr  <= mstatus_new[22];
                        st_gva  <= mstatus_new[38]; st_mpv  <= mstatus_new[39];
                        st_mtag_i <= mstatus_new[40];
                    end
                    CSR_VSSTATUS: begin
                        vs_sie  <= wdata[1];   vs_spie <= wdata[5];   vs_spp <= wdata[8];
                        vs_fs   <= wdata[14:13];
                        vs_vs   <= wdata[10:9];
                        vs_sum  <= wdata[18];  vs_mxr  <= wdata[19];
                    end
                    CSR_MEDELEG:  medeleg  <= wdata & MEDELEG_WRITABLE;
                    CSR_MIDELEG:  mideleg  <= {wdata[13], wdata[9], wdata[5], wdata[1]};
                    CSR_HEDELEG:  hedeleg  <= wdata & HEDELEG_WRITABLE;
                    CSR_HIDELEG:  hideleg  <= {wdata[10], wdata[6], wdata[2]};
                    CSR_MIE, CSR_SIE, CSR_HIE, CSR_VSIE:
                                  mie      <= mie_new;
                    CSR_MIP, CSR_SIP: begin
                        ssip   <= ssip_new;
                        stip   <= stip_new;
                        seip   <= seip_new;
                        lcofip <= lcof_new;
                        if (a_eff == CSR_MIP) vssip <= wdata[2];
                    end
                    CSR_HIP:      vssip    <= wdata[2];
                    CSR_VSIP:     vssip    <= vssip_new;
                    CSR_HVIP: begin
                        vssip      <= wdata[2];
                        hvip_vstip <= wdata[6];
                        hvip_vseip <= wdata[10];
                    end
                    CSR_MTVEC:    mtvec    <= wdata & ~64'd2;
                    CSR_MSCRATCH: mscratch <= wdata;
                    CSR_MEPC:     mepc     <= wdata & ~64'd1;
                    CSR_MCAUSE:   mcause   <= wdata;
                    CSR_MTVAL:    mtval    <= wdata;
                    CSR_MTVAL2:   mtval2   <= wdata;
                    CSR_MTINST:   mtinst   <= wdata;
                    CSR_STVEC:    stvec    <= wdata & ~64'd2;
                    CSR_SSCRATCH: sscratch <= wdata;
                    CSR_SEPC:     sepc     <= wdata & ~64'd1;
                    CSR_SCAUSE:   scause   <= wdata;
                    CSR_STVAL:    stval    <= wdata;
                    CSR_SATP:     satp     <= satp_new;
                    CSR_MENVCFG:  begin
                        menvcfg_fiom  <= wdata[0];   menvcfg_cbie <= cbie_new;
                        menvcfg_cbcfe <= wdata[6];   menvcfg_cbze <= wdata[7];
                        menvcfg_pmm   <= mpmm_new;   menvcfg_mt_mode <= mmt_new;
                        menvcfg_pbmte <= wdata[62];  menvcfg_stce <= wdata[63];
                    end
                    CSR_SENVCFG:  begin
                        senvcfg_fiom  <= wdata[0];   senvcfg_cbie <= cbie_new;
                        senvcfg_cbcfe <= wdata[6];   senvcfg_cbze <= wdata[7];
                        senvcfg_pmm   <= spmm_new;   senvcfg_mt_mode <= smt_new;
                    end
                    CSR_MSECCFG:  begin
                        mseccfg_pmm     <= sec_pmm_new;
                        mseccfg_mt_mode <= sec_mt_new;
                    end
                    CSR_SVITTU:   svittu_q  <= wdata[63:12];
                    CSR_SVITTS:   svitts_q  <= wdata[63:12];
                    CSR_VSVITTU:  vsvittu_q <= wdata[63:12];
                    CSR_VSVITTS:  vsvitts_q <= wdata[63:12];
                    CSR_MVITT:    mvitt_q   <= wdata[63:12];
                    CSR_SENVMTAGEXCLUDE0: senvmtagexcl0 <= legal_excl0(wdata);
                    CSR_SENVMTAGEXCLUDE1: senvmtagexcl1 <= wdata;
                    CSR_HENVMTAGEXCLUDE0: henvmtagexcl0 <= legal_excl0(wdata);
                    CSR_HENVMTAGEXCLUDE1: henvmtagexcl1 <= wdata;
                    CSR_MMTAGEXCLUDE0:    mmtagexcl0    <= legal_excl0(wdata);
                    CSR_MMTAGEXCLUDE1:    mmtagexcl1    <= wdata;
                    CSR_MENVMTAGEXCLUDE0: menvmtagexcl0 <= legal_excl0(wdata);
                    CSR_MENVMTAGEXCLUDE1: menvmtagexcl1 <= wdata;
                    CSR_STIMECMP: stimecmp <= wdata;
                    CSR_MSTATEEN0: begin
                        mstateen0_se <= wdata[63];  mstateen0_envcfg <= wdata[62];
                        mstateen0_mt <= wdata[55];
                    end
                    CSR_TDATA2:   tdata2   <= wdata;
                    // H
                    CSR_HSTATUS: begin
                        hs_gva  <= wdata[6];   hs_spv  <= wdata[7];   hs_spvp <= wdata[8];
                        hs_hu   <= wdata[9];   hs_mtag_i <= wdata[10];
                        hs_vtvm <= wdata[20];  hs_vtw  <= wdata[21];  hs_vtsr <= wdata[22];
                        hs_hupmm <= hupmm_new; hs_vumt_mode <= vumt_new;
                    end
                    CSR_HTIMEDELTA: htimedelta <= wdata;
                    CSR_HTVAL:    htval    <= wdata;
                    CSR_HTINST:   htinst   <= wdata;
                    CSR_HGATP: begin
                        hgatp_mode  <= hgatp_mode_new;
                        hgatp_vmid  <= wdata[57:44];
                        hgatp_ppn_q <= {wdata[43:2], 2'b0};
                    end
                    CSR_HENVCFG: begin
                        henvcfg_fiom  <= wdata[0];   henvcfg_cbie <= cbie_new;
                        henvcfg_cbcfe <= wdata[6];   henvcfg_cbze <= wdata[7];
                        henvcfg_pmm   <= hpmm_new;   henvcfg_mt_mode <= hmt_new;
                        henvcfg_pbmte_q <= hpbmte_new;  henvcfg_stce_q <= hstce_new;
                    end
                    CSR_HSTATEEN0: begin
                        if (mstateen0_se)     hstateen0_se     <= wdata[63];
                        if (mstateen0_envcfg) hstateen0_envcfg <= wdata[62];
                        if (mstateen0_mt)     hstateen0_mt     <= wdata[55];
                    end
                    12'h30D, 12'h30E, CSR_MSTATEEN3:
                        mstateen_se[a_eff[1:0]] <= wdata[63];
                    12'h60D, 12'h60E, CSR_HSTATEEN3:
                        if (mstateen_se[a_eff[1:0]]) hstateen_se[a_eff[1:0]] <= wdata[63];
                    CSR_VSTVEC:   vstvec    <= wdata & ~64'd2;
                    CSR_VSSCRATCH: vsscratch <= wdata;
                    CSR_VSEPC:    vsepc     <= wdata & ~64'd1;
                    CSR_VSCAUSE:  vscause   <= wdata;
                    CSR_VSTVAL:   vstval    <= wdata;
                    CSR_VSATP:    vsatp     <= vsatp_new;
                    CSR_VSTIMECMP: vstimecmp <= wdata;
                    // A write to any of fcsr's views marks the FP state
                    // Dirty, vsstatus's too in V = 1.
                    CSR_FFLAGS:   begin fflags <= wdata[4:0]; st_fs <= 2'b11; if (virt) vs_fs <= 2'b11; end
                    CSR_FRM:      begin frm    <= wdata[2:0]; st_fs <= 2'b11; if (virt) vs_fs <= 2'b11; end
                    CSR_FCSR:     begin {frm, fflags} <= wdata[7:0]; st_fs <= 2'b11; if (virt) vs_fs <= 2'b11; end
                    // So does one to vstart or vcsr (vxsat and vxrm are
                    // vcsr's fields) for the vector state.
                    CSR_VSTART:   begin vstart <= wdata[6:0]; st_vs <= 2'b11; if (virt) vs_vs <= 2'b11; end
                    CSR_VXSAT:    begin vxsat  <= wdata[0];   st_vs <= 2'b11; if (virt) vs_vs <= 2'b11; end
                    CSR_VXRM:     begin vxrm   <= wdata[1:0]; st_vs <= 2'b11; if (virt) vs_vs <= 2'b11; end
                    CSR_VCSR:     begin {vxrm, vxsat} <= wdata[2:0]; st_vs <= 2'b11; if (virt) vs_vs <= 2'b11; end
                    default: ;
                endcase
            end else if (fp_dirty) begin
                st_fs  <= 2'b11;
                if (virt) vs_fs <= 2'b11;
                fflags <= fflags | fp_flags;
            end
            // A vector step never shares its edge with a CSR instruction's
            // write, and its trap changes none of this.
            if (vec_done) begin
                vstart <= '0;
                st_vs  <= 2'b11;
                if (virt) vs_vs <= 2'b11;
                if (vec_set_vl) vl <= vec_vl;
                if (vec_set_vtype) begin
                    vill  <= vec_vill;
                    vtype <= vec_vtype;
                end
                if (vec_sat) vxsat <= 1'b1;
                if (vec_fp) begin
                    fflags <= fflags | vec_flags;
                    if ((vec_flags & ~fflags) != '0 || vec_fwrite) begin
                        st_fs <= 2'b11;
                        if (virt) vs_fs <= 2'b11;
                    end
                end
            end else if (vec_trap) begin
                vstart <= vec_elem;
                if (vec_vs) begin
                    st_vs <= 2'b11;
                    if (virt) vs_vs <= 2'b11;
                end
            end
            if (trap && to_vs) begin
                vsepc   <= trap_epc;
                vscause <= {trap_int, 57'b0, vs_code};
                vstval  <= trap_tval;
                vs_spie <= vs_sie;
                vs_sie  <= 1'b0;
                vs_spp  <= priv[0];
                priv    <= PRIV_S;
            end else if (trap && to_hs) begin
                sepc    <= trap_epc;
                scause  <= trap_cause;
                stval   <= trap_tval;
                htval   <= trap_tval2;
                htinst  <= trap_tinst;
                st_spie <= st_sie;
                st_sie  <= 1'b0;
                st_spp  <= priv[0];
                hs_spv  <= virt;
                if (virt) hs_spvp <= priv[0];
                hs_gva  <= trap_gva;
                if (trap_tinst != '0) hs_mtag_i <= trap_mtag_i;
                priv    <= PRIV_S;
                virt    <= 1'b0;
            end else if (trap) begin
                mepc    <= trap_epc;
                mcause  <= trap_cause;
                mtval   <= trap_tval;
                mtval2  <= trap_tval2;
                mtinst  <= trap_tinst;
                st_mpie <= st_mie;
                st_mie  <= 1'b0;
                st_mpp  <= priv;
                st_mpv  <= virt;
                st_gva  <= trap_gva;
                if (trap_tinst != '0) st_mtag_i <= trap_mtag_i;
                priv    <= PRIV_M;
                virt    <= 1'b0;
            end else if (mret) begin
                priv    <= st_mpp;
                virt    <= st_mpp != PRIV_M && st_mpv;
                st_mie  <= st_mpie;
                st_mpie <= 1'b1;
                st_mpp  <= PRIV_U;
                st_mpv  <= 1'b0;
                // Leaving M clears MPRV (priv spec 1.12 on).
                if (st_mpp != PRIV_M) st_mprv <= 1'b0;
            end else if (sret && virt) begin
                // VS-mode's own return, by vsstatus.
                priv    <= {1'b0, vs_spp};
                vs_sie  <= vs_spie;
                vs_spie <= 1'b1;
                vs_spp  <= 1'b0;
            end else if (sret) begin
                priv    <= {1'b0, st_spp};
                virt    <= hs_spv;
                hs_spv  <= 1'b0;
                st_sie  <= st_spie;
                st_spie <= 1'b1;
                st_spp  <= 1'b0;
                st_mprv <= 1'b0;    // SPP is never M
            end
        end
        if (!rst) begin
            // Under STCE, STIP tracks the comparison, so that clearing STCE
            // leaves software the value it last had (as in Spike).
            if (menvcfg_stce) stip <= stip_cmp;
            // An overflow's LCOFIP lands at the end of the step it came in
            // (after what the step itself wrote), so that the next step
            // samples it and Spike, which is handed it, sees it from there.
            // While a WFI waits there is no step: it lands at once, so the
            // instruction after the WFI it wakes sees it.
            if (step || sleeping) begin
                lcofip    <= lcof_step | lcof_pend | overflow;
                lcof_pend <= 1'b0;
            end else if (overflow) begin
                lcof_pend <= 1'b1;
            end
        end else begin
            lcof_pend <= 1'b0;
        end
    end

    always_ff @(posedge clk)
        if (rst) begin
            lines_q   <= '0;
            lines_ret <= '0;
            lcof_q    <= 1'b0;
            lcof_ret  <= 1'b0;
        end else begin
            if (sample) begin
                lines_q <= lines_live;
                lcof_q  <= lcofip;
            end
            if (step) begin
                lines_ret <= lines_now;
                lcof_ret  <= lcof_step;
            end
        end

    // The lines a step sampled, and LCOFIP as it stood then (Spike is
    // handed it: its counters do not count).
    assign mip_out   = {50'b0, lcof_now, 1'b0, lines_now[3], 1'b0, lines_now[2], 1'b0, lines_now[1],
                        3'b0, lines_now[0], 3'b0};
    assign mepc_out  = mepc;
    assign sepc_out  = virt ? vsepc : sepc;
    assign tw        = st_tw;
    assign fs_off    = st_fs == 2'b00 || (virt && vs_fs == 2'b00);
    assign vs_off    = st_vs == 2'b00 || (virt && vs_vs == 2'b00);
    assign vstart_o  = vstart;
    assign vl_o      = vl;
    assign vill_o    = vill;
    assign vtype_o   = vtype;
    assign vxrm_o    = vxrm;
    assign tsr       = st_tsr;
    assign tvm       = st_tvm;
    assign vtw       = hs_vtw;
    assign vtsr      = hs_vtsr;
    assign vtvm      = hs_vtvm;
    assign hu        = hs_hu;
    // Loads and stores: in M with MPRV, at MPP, and as the guest if MPV
    // (and MPP is not M).
    assign d_priv    = priv == PRIV_M && st_mprv ? st_mpp : priv;
    assign d_virt    = priv == PRIV_M ? st_mprv && st_mpp != PRIV_M && st_mpv : virt;
    assign h_priv    = {1'b0, hs_spvp};
    assign satp_sv39 = satp[63:60] == 4'd8;
    assign satp_ppn  = satp[43:0];
    assign vsatp_sv39 = vsatp[63:60] == 4'd8;
    assign vsatp_ppn = vsatp[43:0];
    assign hgatp_on  = hgatp_mode;
    assign hgatp_ppn = hgatp_ppn_q;
    assign sum       = st_sum;
    assign mxr       = st_mxr;
    assign vsum      = vs_sum;
    assign vmxr      = vs_mxr;
    assign pbmte     = menvcfg_pbmte;
    assign hpbmte    = henvcfg_pbmte;

    // The CBOs: illegal below M without menvcfg's enable and in U without
    // senvcfg's; in VS and VU a virtual instruction without henvcfg's, or
    // (VU) senvcfg's. Packed {ZERO, INVAL, CLEAN/FLUSH}.
    wire [2:0] m_cbo = {menvcfg_cbze, menvcfg_cbie != '0, menvcfg_cbcfe};
    wire [2:0] s_cbo = {senvcfg_cbze, senvcfg_cbie != '0, senvcfg_cbcfe};
    wire [2:0] h_cbo = {henvcfg_cbze, henvcfg_cbie != '0, henvcfg_cbcfe};
    assign cbo_ill = (priv != PRIV_M ? ~m_cbo : 3'b0) | (priv == PRIV_U && !virt ? ~s_cbo : 3'b0);
    assign cbo_vir = ~cbo_ill & (virt ? ~h_cbo | (priv == PRIV_U ? ~s_cbo : 3'b0) : 3'b0);

    // Pointer masking (Ssnpm/Smnpm/Smmpm) and Zimt memory tagging.
    // MXR below M suppresses pointer masking (and therefore memory tagging) on
    // regular loads/stores; M-mode is always Bare and unaffected.
    wire       d_mxr = st_mxr || (d_virt && vs_mxr);
    assign pm_d      = d_priv == PRIV_M ? mseccfg_pmm
                     : d_mxr ? 2'd0
                     : d_priv == PRIV_S ? (d_virt ? henvcfg_pmm : menvcfg_pmm) : senvcfg_pmm;
    assign pm_d_sext = d_priv != PRIV_M && (d_virt ? vsatp_sv39 : satp_sv39);
    assign pm_h      = st_mxr || vs_mxr ? 2'd0 : hs_spvp ? henvcfg_pmm
                     : priv == PRIV_U ? hs_hupmm : senvcfg_pmm;
    assign pm_h_sext = vsatp_sv39;
    assign pm_cur    = priv == PRIV_M ? mseccfg_pmm
                     : priv == PRIV_S ? (virt ? henvcfg_pmm : menvcfg_pmm) : senvcfg_pmm;
    assign pm_cur_sext = priv != PRIV_M && (virt ? vsatp_sv39 : satp_sv39);

    wire [1:0] mt_d_raw   = d_priv == PRIV_M ? mseccfg_mt_mode
                          : d_priv == PRIV_S ? (d_virt ? henvcfg_mt_mode : menvcfg_mt_mode) : senvcfg_mt_mode;
    wire [1:0] mt_h_raw   = hs_spvp ? henvcfg_mt_mode
                          : priv == PRIV_U ? hs_vumt_mode : senvcfg_mt_mode;
    wire [1:0] mt_cur_raw = priv == PRIV_M ? mseccfg_mt_mode
                          : priv == PRIV_S ? (virt ? henvcfg_mt_mode : menvcfg_mt_mode) : senvcfg_mt_mode;
    // Memory tagging requires pointer masking to be enabled in the same mode.
    assign mt_d      = pm_d[1] && mt_d_raw[1] ? mt_d_raw : 2'd0;
    assign mt_h      = pm_h[1] && mt_h_raw[1] ? mt_h_raw : 2'd0;
    assign mt_cur    = pm_cur[1] && mt_cur_raw[1] ? mt_cur_raw : 2'd0;
    assign d_mprv    = priv == PRIV_M && st_mprv;
    assign mtag_i_d  = st_mtag_i;
    assign mtag_i_h  = hs_mtag_i;
    assign vitt_d    = d_priv == PRIV_M ? {mvitt_q, 12'b0}
                     : d_virt ? (d_priv == PRIV_S ? {vsvitts_q, 12'b0} : {vsvittu_q, 12'b0})
                              : (d_priv == PRIV_S ? {svitts_q, 12'b0}  : {svittu_q, 12'b0});
    assign vitt_h    = hs_spvp ? {vsvitts_q, 12'b0} : {vsvittu_q, 12'b0};
    assign vitt_cur  = priv == PRIV_M ? {mvitt_q, 12'b0}
                     : virt ? (priv == PRIV_S ? {vsvitts_q, 12'b0} : {vsvittu_q, 12'b0})
                            : (priv == PRIV_S ? {svitts_q, 12'b0}  : {svittu_q, 12'b0});
    assign mtag_excl0 = priv == PRIV_M ? mmtagexcl0
                      : priv == PRIV_S ? (virt ? henvmtagexcl0 : menvmtagexcl0) : senvmtagexcl0;
    assign mtag_excl1 = priv == PRIV_M ? mmtagexcl1
                      : priv == PRIV_S ? (virt ? henvmtagexcl1 : menvmtagexcl1) : senvmtagexcl1;

    // ------------------------------------------------------------------
    // Interrupts
    // ------------------------------------------------------------------
    // Interrupts, on the live lines: pending and enabled in mie; then M's
    // (not delegated) when below M or with MIE, else HS's (delegated by
    // mideleg, not by hideleg) when in V, below S or in S with SIE, else
    // (only in V) VS's (delegated by hideleg) in VU or with vsstatus.SIE.
    // WFI ends on any of them, whatever the global enables say.
    // Sstc's compare is registered, so that a 64-bit carry chain does not
    // lead into MEM's trap logic, yet the decision must use this cycle's
    // time, which Spike is handed with the step: mtime ticks right after a
    // retirement, so the next step's first cycle in MEM can be the first
    // with the new time. mtime moves by at most one a cycle, so STIP for
    // both is registered, for time (stip_now_q) and for time + 1, which is
    // the same or time == stimecmp - 1 (an equality, no carry chain; with
    // stimecmp 0 the wrap does not matter, as time >= 0 already holds),
    // and bit 0 having flipped picks the second: with STCE and the
    // software STIP, six inputs, one LUT before the decision as before.
    // stimecmp and STCE change by CSR instructions, which flush, so
    // stimecmp_m1's extra cycles reach no decision. (The software STIP
    // is not registered: a write to mip does not flush. A store to mtime
    // itself, which nothing here makes, would be seen a cycle late, as
    // irq_mti is.)
    logic [63:0] stimecmp_m1;
    logic [31:0] m1_lo;
    logic        m1_borrow, stip_now_q, stip_next_q, mtime0_q;
    always_ff @(posedge clk) begin
        // In two 32-bit halves, a cycle apart: nothing here is in a hurry.
        {m1_borrow, m1_lo} <= {1'b0, stimecmp[31:0]} - 33'd1;
        stimecmp_m1 <= {stimecmp[63:32] - {31'd0, m1_borrow}, m1_lo};
        stip_now_q  <= stip_cmp;
        stip_next_q <= stip_cmp || mtime == stimecmp_m1;
        mtime0_q    <= mtime[0];
    end
    wire       stip_irq = !menvcfg_stce ? stip
                        : mtime[0] != mtime0_q ? stip_next_q : stip_now_q;
    // The guest's Sstc compare, time + htimedelta >= vstimecmp, has an add
    // in front of it, so it runs a cycle further behind: gtime_q is the
    // guest's time a cycle ago, and the compares registered from it give
    // the answer for that time and for it plus one and two; how far mtime
    // has moved in the two cycles since picks one. htimedelta, vstimecmp
    // and henvcfg.STCE change by CSR instructions, which flush, so no
    // decision sees these registers catch up.
    logic [63:0] gtime_q, vcmp_m1, vcmp_m2;
    logic        vge0_q, vge1_q, vge2_q;
    logic [1:0]  mtime_d1, mtime_d2;
    always_ff @(posedge clk) begin
        gtime_q  <= mtime + htimedelta;
        vcmp_m1  <= vstimecmp - 64'd1;
        vcmp_m2  <= vstimecmp - 64'd2;
        vge0_q   <= gtime_q >= vstimecmp;
        vge1_q   <= gtime_q >= vstimecmp || gtime_q == vcmp_m1;
        vge2_q   <= gtime_q >= vstimecmp || gtime_q == vcmp_m1 || gtime_q == vcmp_m2;
        mtime_d1 <= mtime[1:0];
        mtime_d2 <= mtime_d1;
    end
    wire [1:0] gt_moved = mtime[1:0] - mtime_d2;
    assign vstip_cmp = gt_moved == 2'd0 ? vge0_q : gt_moved == 2'd1 ? vge1_q : vge2_q;

    wire [13:0] live    = {lcofip, 1'b0, irq_mei, hvip_vseip, irq_sei | seip, 1'b0, irq_mti, vstip_eff,
                           stip_irq, 1'b0, irq_msi, vssip, ssip, 1'b0};
    wire [13:0] pending = live & mie;
    wire [13:0] m_ints  = pending & ~mideleg_all & {14{priv != PRIV_M || st_mie}};
    wire [13:0] hs_ints = pending & mideleg_all & ~hideleg_bits
                        & {14{virt || priv == PRIV_U || (priv == PRIV_S && st_sie)}};
    wire [13:0] vs_ints = pending & hideleg_bits & {14{virt && (priv == PRIV_U || vs_sie)}};
    wire [13:0] take    = m_ints != '0 ? m_ints : hs_ints != '0 ? hs_ints : vs_ints;
    // An overflow waiting for the step's end ends a WFI too.
    assign wake     = pending != '0 || (lcof_pend && mie[13]);
    assign irq_take = take != '0;
    assign irq_code = take[11] ? 5'd11 : take[3] ? 5'd3 : take[7] ? 5'd7
                    : take[9] ? 5'd9 : take[1] ? 5'd1 : take[5] ? 5'd5
                    : take[12] ? 5'd12 : take[10] ? 5'd10 : take[2] ? 5'd2 : take[6] ? 5'd6 : 5'd13;

endmodule
