// The CSR file and privilege state for a hart with M, S and U modes: the
// machine and supervisor trap CSRs, delegation, satp, the envcfg CSRs,
// fcsr (F and D's fflags and frm) with mstatus.FS, the
// read-only ID CSRs, the trigger stubs, the counters (rtl/counters.sv), PMP
// (rtl/pmp.sv), the current privilege, and which interrupt (if any) the core
// should take. Besides counting, it does one thing at a clock edge, at most
// one per step: a CSR instruction's write, a trap's entry, MRET or SRET.
//
// Reads are combinational on two ports, one for the CSR instructions and
// one for the testbench's debug reads. `exists` is low for an address this
// hart does not implement; the core turns an access to one into an
// illegal-instruction trap, which is also what Spike does once the
// testbench has told it which CSRs the core lacks.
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
    output logic        exists,
    input  logic        we,
    input  logic [63:0] wdata,
    output logic [63:0] wresult,    // what a read will return after the write
    output logic        denied,     // exists, but not to this privilege (counteren, TVM)

    // Counting: a step retired an instruction; the platform's timer.
    input  logic        retired,
    input  logic [63:0] mtime,

    // Trap entry. It goes to S when taken below M and delegated (medeleg
    // for an exception, mideleg for an interrupt), else to M; trap_base and
    // trap_vec say where, for the trap_cause presented.
    input  logic        trap,
    input  logic [63:0] trap_cause,
    input  logic [63:0] trap_tval,
    input  logic [63:0] trap_epc,
    output logic [63:0] trap_base,  // the handler's xtvec base ...
    output logic        trap_vec,   // ... plus 4 * cause for an interrupt, in MODE 1

    // MRET (to mstatus.MPP, at mepc) and SRET (to sstatus.SPP, at sepc).
    input  logic        mret,
    input  logic        sret,
    output logic [63:0] mepc_out,
    output logic [63:0] sepc_out,

    // Interrupt lines. mip shows them as `sample` last caught them: the
    // core samples once per step, as it decides whether to take one, so a
    // step reads in mip the lines it was decided on.
    input  logic        irq_mei,
    input  logic        irq_mti,
    input  logic        irq_msi,
    input  logic        irq_sei,
    input  logic        sample,
    input  logic        step,       // a step ends at this edge (retired or trapped)
    output logic [63:0] mip_out,    // the sampled lines, in mip's bit positions

    output logic [1:0]  priv,
    output logic        tw,         // mstatus.TW: WFI is illegal below M
    output logic        tsr,        // mstatus.TSR: SRET is illegal in S
    output logic        tvm,        // mstatus.TVM: satp and SFENCE.VMA are illegal in S
    // What translation needs: the privilege loads and stores act at (MPRV
    // applied), satp, SUM, MXR and Svpbmt's enable.
    output logic [1:0]  d_priv,
    output logic        satp_sv39,  // satp.MODE is Sv39 (else Bare)
    output logic [43:0] satp_ppn,
    output logic        sum,
    output logic        mxr,
    output logic        pbmte,
    output logic        wake,       // an enabled interrupt is pending: WFI is over
    // F and D: FS Off makes their instructions and fcsr illegal; frm is
    // the dynamic rounding mode. A step that retires an FP instruction
    // ORs its exceptions into fflags and, if it is one that does in Spike,
    // marks FS Dirty.
    output logic        fs_off,
    output logic [2:0]  frm,
    input  logic        fp_dirty,
    input  logic [4:0]  fp_flags,
    // On the live lines: an interrupt is pending, enabled in mie, and
    // enabled at this privilege for where it would go; irq_code is its
    // cause, by the spec's priority (MEI, MSI, MTI, SEI, SSI, STI), M's
    // before S's.
    output logic        irq_take,
    output logic [4:0]  irq_code,

    // PMP checks (rtl/pmp.sv): a fetch at the current privilege, and a load,
    // store or page-table read at the privilege the core gives.
    input  logic [63:0] i_addr,
    output logic        i_ok,
    input  logic [63:0] d_addr,
    input  logic [3:0]  d_size,
    input  logic        d_store,
    input  logic [1:0]  d_check_priv,
    output logic        d_ok,

    input  logic [11:0] dbg_addr,
    output logic [63:0] dbg_data,
    output logic        dbg_exists
);

    // mstatus. Stored: SIE, MIE, SPIE, MPIE, SPP, MPP, FS, MPRV, SUM, MXR,
    // TVM, TW, TSR. UXL and SXL read 2 (64-bit); SD is FS == Dirty.
    logic        st_sie, st_mie, st_spie, st_mpie, st_spp;
    logic [1:0]  st_mpp, st_fs;
    logic        st_mprv, st_sum, st_mxr, st_tvm, st_tw, st_tsr;
    logic [63:0] mtvec, mscratch, mepc, mcause, mtval;
    logic [63:0] stvec, sscratch, sepc, scause, stval;
    logic [63:0] medeleg;
    logic [63:0] satp;
    logic [5:0]  mie;                   // MEIE SEIE MTIE STIE MSIE SSIE, packed
    logic [3:0]  lines_q;               // MEIP SEIP MTIP MSIP lines as sampled
    logic [3:0]  lines_ret;             // ... as the last step to end sampled them
    logic        ssip, stip, seip;      // mip's software-writable bits
    logic [2:0]  mideleg;               // SEI, STI, SSI
    logic        menvcfg_fiom, menvcfg_pbmte, senvcfg_fiom;
    logic [63:0] tdata2;
    logic [4:0]  fflags;                // NV DZ OF UF NX

    localparam logic [11:0] CSR_TSELECT = 12'h7A0;
    localparam logic [11:0] CSR_TDATA1  = 12'h7A1;
    localparam logic [11:0] CSR_TDATA2  = 12'h7A2;

    // What can be delegated, as Spike has it with C, an MMU and Zicntr:
    // every exception S can handle (not 0, which cannot happen with C, nor
    // the ECALL from M), and the hardware-error cause 19.
    localparam logic [63:0] MEDELEG_WRITABLE = 64'h8_B3FE;
    // sstatus's view of mstatus: SIE, SPIE, UBE (0), SPP, FS, SUM, MXR, UXL, SD.
    localparam logic [63:0] SSTATUS_MASK = 64'h8000_0003_000C_6122;

    logic [63:0] cnt_rdata, cnt_wresult, cnt_dbg_data;
    logic        cnt_exists, cnt_dbg_exists, cnt_denied;
    counters u_counters (
        .clk, .rst,
        .addr, .rdata(cnt_rdata), .exists(cnt_exists), .denied(cnt_denied), .priv,
        .we(we && !trap && !mret && !sret), .wdata, .wresult(cnt_wresult),
        .retired, .mtime,
        .dbg_addr, .dbg_data(cnt_dbg_data), .dbg_exists(cnt_dbg_exists)
    );

    logic [63:0] pmp_rdata, pmp_wresult, pmp_dbg_data;
    logic        pmp_exists, pmp_dbg_exists;
    /* verilator lint_off UNUSEDSIGNAL */
    logic [63:0] pmp_d_tval;    // the core names the failing piece itself
    /* verilator lint_on UNUSEDSIGNAL */
    pmp u_pmp (
        .clk, .rst,
        .addr, .rdata(pmp_rdata), .exists(pmp_exists),
        .we(we && !trap && !mret && !sret), .wdata, .wresult(pmp_wresult),
        .dbg_addr, .dbg_data(pmp_dbg_data), .dbg_exists(pmp_dbg_exists),
        .i_addr, .i_priv(priv), .i_ok,
        .d_addr, .d_size, .d_store, .d_priv(d_check_priv),
        .d_ok, .d_tval(pmp_d_tval)
    );

    localparam logic [63:0] MISA = (64'd2 << 62)   // MXL = 64
                                 | (64'd1 << 20)   // U
                                 | (64'd1 << 18)   // S
                                 | (64'd1 << 12)   // M
                                 | (64'd1 << 5)    // F
                                 | (64'd1 << 3)    // D
                                 | (64'd1 << 8)    // I
                                 | (64'd1 << 2)    // C (Zca, and Zcb with it)
                                 | (64'd1 << 0)    // A (Zalrsc and Zaamo)
                                 | (64'd1 << 1);   // B: Zba, Zbb and Zbs

    function automatic logic [63:0] mstatus_value(
        logic sie_, logic mie_, logic spie_, logic mpie_, logic spp_, logic [1:0] mpp_,
        logic [1:0] fs_, logic mprv_, logic sum_, logic mxr_, logic tvm_, logic tw_, logic tsr_);
        return ({63'b0, fs_ == 2'b11} << 63) | (64'd2 << 34) | (64'd2 << 32)
             | ({63'b0, tsr_} << 22) | ({63'b0, tw_} << 21) | ({63'b0, tvm_} << 20)
             | ({63'b0, mxr_} << 19) | ({63'b0, sum_} << 18) | ({63'b0, mprv_} << 17)
             | ({62'b0, fs_} << 13) | ({62'b0, mpp_} << 11) | ({63'b0, spp_} << 8)
             | ({63'b0, mpie_} << 7) | ({63'b0, spie_} << 5) | ({63'b0, mie_} << 3)
             | ({63'b0, sie_} << 1);
    endfunction

    wire [63:0] mstatus = mstatus_value(st_sie, st_mie, st_spie, st_mpie, st_spp, st_mpp, st_fs,
                                        st_mprv, st_sum, st_mxr, st_tvm, st_tw, st_tsr);

    // mstatus as a write of `v` leaves it: MPP's reserved 2 becomes U, as
    // Spike's legalize_privilege does.
    /* verilator lint_off UNUSEDSIGNAL */
    function automatic logic [63:0] mstatus_legal(logic [63:0] v);
        return mstatus_value(v[1], v[3], v[5], v[7], v[8], v[12:11] == 2'd2 ? PRIV_U : v[12:11],
                             v[14:13], v[17], v[18], v[19], v[20], v[21], v[22]);
    endfunction
    /* verilator lint_on UNUSEDSIGNAL */
    // The new mstatus for a write to mstatus or sstatus.
    wire [63:0] mstatus_new = mstatus_legal(addr == CSR_SSTATUS
                                            ? (mstatus & ~SSTATUS_MASK) | (wdata & SSTATUS_MASK)
                                            : wdata);

    // mie and mip in their bit positions, from MEI SEI MTI STI MSI SSI.
    function automatic logic [63:0] int_bits(logic [5:0] p);
        return {52'b0, p[5], 1'b0, p[4], 1'b0, p[3], 1'b0, p[2], 1'b0, p[1], 1'b0, p[0], 1'b0};
    endfunction
    /* verilator lint_off UNUSEDSIGNAL */
    function automatic logic [5:0] int_pack(logic [63:0] v);
        return {v[11], v[9], v[7], v[5], v[3], v[1]};
    endfunction
    /* verilator lint_on UNUSEDSIGNAL */
    // mip: the lines (MEIP, MTIP, MSIP, and the controller's SEIP) as
    // sampled, with the software bits; mip.SEIP is the line ORed with its
    // software bit, as in Spike.
    function automatic logic [63:0] ip_bits(logic [3:0] l, logic ss, logic st, logic se);
        return int_bits({l[3], l[2] | se, l[1], st, l[0], ss});
    endfunction
    wire [5:0]  deleg        = {1'b0, mideleg[2], 1'b0, mideleg[1], 1'b0, mideleg[0]};
    wire [63:0] mideleg_bits = int_bits(deleg);

    // satp: MODE is Bare (0) or Sv39 (8), with 16 ASID bits and a 44-bit
    // PPN; a write of any other mode changes nothing, as in Spike.
    wire [63:0] satp_new = wdata[63:60] == 4'd0 || wdata[63:60] == 4'd8 ? wdata : satp;

    function automatic logic [64:0] read_csr(logic [11:0] a, logic [3:0] l);   // {exists, value}
        case (a)
            CSR_MSTATUS:    return {1'b1, mstatus};
            CSR_MISA:       return {1'b1, MISA};
            CSR_MEDELEG:    return {1'b1, medeleg};
            CSR_MIDELEG:    return {1'b1, mideleg_bits};
            CSR_MIE:        return {1'b1, int_bits(mie)};
            CSR_MIP:        return {1'b1, ip_bits(l, ssip, stip, seip)};
            CSR_MTVEC:      return {1'b1, mtvec};
            CSR_MSCRATCH:   return {1'b1, mscratch};
            CSR_MEPC:       return {1'b1, mepc};
            CSR_MCAUSE:     return {1'b1, mcause};
            CSR_MTVAL:      return {1'b1, mtval};
            CSR_MVENDORID, CSR_MARCHID, CSR_MIMPID, CSR_MHARTID, CSR_MCONFIGPTR:
                            return {1'b1, 64'd0};
            // FIOM, and Svpbmt's PBMTE.
            CSR_MENVCFG:    return {1'b1, 1'b0, menvcfg_pbmte, 61'b0, menvcfg_fiom};
            CSR_SSTATUS:    return {1'b1, mstatus & SSTATUS_MASK};
            CSR_SIE:        return {1'b1, int_bits(mie) & mideleg_bits};
            CSR_SIP:        return {1'b1, ip_bits(l, ssip, stip, seip) & mideleg_bits};
            CSR_STVEC:      return {1'b1, stvec};
            CSR_SSCRATCH:   return {1'b1, sscratch};
            CSR_SEPC:       return {1'b1, sepc};
            CSR_SCAUSE:     return {1'b1, scause};
            CSR_STVAL:      return {1'b1, stval};
            CSR_SATP:       return {1'b1, satp};
            CSR_SENVCFG:    return {1'b1, 63'b0, senvcfg_fiom};
            // Sdtrig is not claimed, but riscv-tests' breakpoint test reads
            // tselect and fails if it traps; tdata1 reads zero (no trigger),
            // as on the interpreter.
            CSR_TSELECT, CSR_TDATA1:
                            return {1'b1, 64'd0};
            CSR_TDATA2:     return {1'b1, tdata2};
            CSR_FFLAGS:     return {1'b1, 59'b0, fflags};
            CSR_FRM:        return {1'b1, 61'b0, frm};
            CSR_FCSR:       return {1'b1, 56'b0, frm, fflags};
            default:        return {1'b0, 64'd0};
        endcase
    endfunction

    logic [64:0] own, own_dbg;
    assign own     = read_csr(addr, lines_q);
    // The next step samples before the testbench reads the last one's
    // state, so the debug port shows mip as the last step saw it.
    assign own_dbg = read_csr(dbg_addr, lines_ret);
    assign exists     = own[64] || cnt_exists || pmp_exists;
    assign rdata      = own[64] ? own[63:0] : pmp_exists ? pmp_rdata : cnt_rdata;
    assign dbg_exists = own_dbg[64] || cnt_dbg_exists || pmp_dbg_exists;
    assign dbg_data   = own_dbg[64] ? own_dbg[63:0] : pmp_dbg_exists ? pmp_dbg_data : cnt_dbg_data;
    // satp is M's alone while TVM is set; fcsr is no one's while FS is Off.
    wire   fp_csr     = addr == CSR_FFLAGS || addr == CSR_FRM || addr == CSR_FCSR;
    assign denied     = cnt_denied || (addr == CSR_SATP && priv == PRIV_S && st_tvm)
                     || (fp_csr && st_fs == 2'b00);

    // mie and the software bits of mip after a write; sie and sip reach
    // only what mideleg hands to S, and of sip only SSIP is writable.
    wire [5:0] mie_new = addr == CSR_SIE ? (mie & ~deleg) | (int_pack(wdata) & deleg)
                                         : int_pack(wdata) & 6'b111111;
    wire       ssip_new = addr == CSR_SIP ? (mideleg[0] ? wdata[1] : ssip) : wdata[1];
    wire       stip_new = addr == CSR_SIP ? stip : wdata[5];
    wire       seip_new = addr == CSR_SIP ? seip : wdata[9];

    always_comb begin
        case (addr)
            CSR_MSTATUS:  wresult = mstatus_new;
            CSR_SSTATUS:  wresult = mstatus_new & SSTATUS_MASK;
            CSR_MEDELEG:  wresult = wdata & MEDELEG_WRITABLE;
            CSR_MIDELEG:  wresult = wdata & 64'h222;
            CSR_MIE:      wresult = int_bits(mie_new);
            CSR_SIE:      wresult = int_bits(mie_new) & mideleg_bits;
            CSR_MIP:      wresult = ip_bits(lines_q, ssip_new, stip_new, seip_new);
            CSR_SIP:      wresult = ip_bits(lines_q, ssip_new, stip_new, seip_new) & mideleg_bits;
            CSR_MTVEC, CSR_STVEC:
                          wresult = wdata & ~64'd2;     // MODE 0 or 1; bit 1 is reserved
            CSR_MEPC, CSR_SEPC:
                          wresult = wdata & ~64'd1;
            CSR_MENVCFG:  wresult = wdata & 64'h4000_0000_0000_0001;
            CSR_SENVCFG:  wresult = wdata & 64'd1;
            CSR_SATP:     wresult = satp_new;
            CSR_FFLAGS:   wresult = wdata & 64'h1F;
            CSR_FRM:      wresult = wdata & 64'h7;
            CSR_FCSR:     wresult = wdata & 64'hFF;
            CSR_MSCRATCH, CSR_MCAUSE, CSR_MTVAL, CSR_TDATA2,
            CSR_SSCRATCH, CSR_SCAUSE, CSR_STVAL:
                          wresult = wdata;
            default:      wresult = own[64] ? rdata                 // read-only
                                  : pmp_exists ? pmp_wresult : cnt_wresult;
        endcase
    end

    // Where a trap goes: S when taken below M and delegated.
    wire [5:0] trap_code = trap_cause[5:0];
    wire to_s = priv != PRIV_M
             && (trap_cause[63] ? mideleg_bits[trap_code] : medeleg[trap_code]);
    assign trap_base = to_s ? {stvec[63:2], 2'b00} : {mtvec[63:2], 2'b00};
    assign trap_vec  = to_s ? stvec[0] : mtvec[0];

    always_ff @(posedge clk) begin
        if (rst) begin
            priv     <= PRIV_M;
            st_sie   <= 1'b0;  st_mie  <= 1'b0;  st_spie <= 1'b0;  st_mpie <= 1'b0;
            st_spp   <= 1'b0;  st_mpp  <= PRIV_M; st_fs  <= 2'b00;
            st_mprv  <= 1'b0;  st_sum  <= 1'b0;  st_mxr  <= 1'b0;
            st_tvm   <= 1'b0;  st_tw   <= 1'b0;  st_tsr  <= 1'b0;
            medeleg  <= '0;
            mideleg  <= '0;
            mie      <= '0;
            ssip     <= 1'b0;  stip    <= 1'b0;  seip    <= 1'b0;
            mtvec    <= '0;  mscratch <= '0;  mepc <= '0;  mcause <= '0;  mtval <= '0;
            stvec    <= '0;  sscratch <= '0;  sepc <= '0;  scause <= '0;  stval <= '0;
            satp     <= '0;
            menvcfg_fiom  <= 1'b0;
            menvcfg_pbmte <= 1'b0;
            senvcfg_fiom  <= 1'b0;
            tdata2   <= '0;
            fflags   <= '0;
            frm      <= '0;
        end else if (trap && to_s) begin
            sepc    <= trap_epc;
            scause  <= trap_cause;
            stval   <= trap_tval;
            st_spie <= st_sie;
            st_sie  <= 1'b0;
            st_spp  <= priv[0];
            priv    <= PRIV_S;
        end else if (trap) begin
            mepc    <= trap_epc;
            mcause  <= trap_cause;
            mtval   <= trap_tval;
            st_mpie <= st_mie;
            st_mie  <= 1'b0;
            st_mpp  <= priv;
            priv    <= PRIV_M;
        end else if (mret) begin
            priv    <= st_mpp;
            st_mie  <= st_mpie;
            st_mpie <= 1'b1;
            st_mpp  <= PRIV_U;
            // Leaving M clears MPRV (priv spec 1.12 on).
            if (st_mpp != PRIV_M) st_mprv <= 1'b0;
        end else if (sret) begin
            priv    <= {1'b0, st_spp};
            st_sie  <= st_spie;
            st_spie <= 1'b1;
            st_spp  <= 1'b0;
            st_mprv <= 1'b0;    // SPP is never M
        end else if (we) begin
            case (addr)
                CSR_MSTATUS, CSR_SSTATUS: begin
                    st_sie  <= mstatus_new[1];  st_mie  <= mstatus_new[3];
                    st_spie <= mstatus_new[5];  st_mpie <= mstatus_new[7];
                    st_spp  <= mstatus_new[8];  st_mpp  <= mstatus_new[12:11];
                    st_fs   <= mstatus_new[14:13];
                    st_mprv <= mstatus_new[17]; st_sum  <= mstatus_new[18];
                    st_mxr  <= mstatus_new[19]; st_tvm  <= mstatus_new[20];
                    st_tw   <= mstatus_new[21]; st_tsr  <= mstatus_new[22];
                end
                CSR_MEDELEG:  medeleg  <= wdata & MEDELEG_WRITABLE;
                CSR_MIDELEG:  mideleg  <= {wdata[9], wdata[5], wdata[1]};
                CSR_MIE, CSR_SIE:
                              mie      <= mie_new;
                CSR_MIP, CSR_SIP: begin
                    ssip <= ssip_new;
                    stip <= stip_new;
                    seip <= seip_new;
                end
                CSR_MTVEC:    mtvec    <= wdata & ~64'd2;
                CSR_MSCRATCH: mscratch <= wdata;
                CSR_MEPC:     mepc     <= wdata & ~64'd1;
                CSR_MCAUSE:   mcause   <= wdata;
                CSR_MTVAL:    mtval    <= wdata;
                CSR_STVEC:    stvec    <= wdata & ~64'd2;
                CSR_SSCRATCH: sscratch <= wdata;
                CSR_SEPC:     sepc     <= wdata & ~64'd1;
                CSR_SCAUSE:   scause   <= wdata;
                CSR_STVAL:    stval    <= wdata;
                CSR_SATP:     satp     <= satp_new;
                CSR_MENVCFG:  begin menvcfg_fiom <= wdata[0]; menvcfg_pbmte <= wdata[62]; end
                CSR_SENVCFG:  senvcfg_fiom <= wdata[0];
                CSR_TDATA2:   tdata2   <= wdata;
                // A write to any of fcsr's views marks the FP state Dirty.
                CSR_FFLAGS:   begin fflags <= wdata[4:0]; st_fs <= 2'b11; end
                CSR_FRM:      begin frm    <= wdata[2:0]; st_fs <= 2'b11; end
                CSR_FCSR:     begin {frm, fflags} <= wdata[7:0]; st_fs <= 2'b11; end
                default: ;
            endcase
        end else if (fp_dirty) begin
            st_fs  <= 2'b11;
            fflags <= fflags | fp_flags;
        end
    end

    always_ff @(posedge clk)
        if (rst) begin
            lines_q   <= '0;
            lines_ret <= '0;
        end else begin
            if (sample) lines_q   <= {irq_mei, irq_sei, irq_mti, irq_msi};
            if (step)   lines_ret <= lines_q;
        end

    assign mip_out   = int_bits({lines_q[3], lines_q[2], lines_q[1], 1'b0, lines_q[0], 1'b0});
    assign mepc_out  = mepc;
    assign sepc_out  = sepc;
    assign tw        = st_tw;
    assign fs_off    = st_fs == 2'b00;
    assign tsr       = st_tsr;
    assign tvm       = st_tvm;
    assign d_priv    = priv == PRIV_M && st_mprv ? st_mpp : priv;
    assign satp_sv39 = satp[63:60] == 4'd8;
    assign satp_ppn  = satp[43:0];
    assign sum       = st_sum;
    assign mxr       = st_mxr;
    assign pbmte     = menvcfg_pbmte;

    // Interrupts, on the live lines: pending and enabled in mie; then M's
    // (not delegated) when below M or with MIE, else S's (delegated) when
    // below S or in S with SIE. WFI ends on any of them, whatever the
    // global enables say.
    wire [5:0] live    = {irq_mei, irq_sei | seip, irq_mti, stip, irq_msi, ssip};
    wire [5:0] pending = live & mie;
    wire [5:0] m_ints  = pending & ~deleg & {6{priv != PRIV_M || st_mie}};
    wire [5:0] s_ints  = pending & deleg & {6{priv == PRIV_U || (priv == PRIV_S && st_sie)}};
    wire [5:0] take    = m_ints != '0 ? m_ints : s_ints;
    assign wake     = pending != '0;
    assign irq_take = take != '0;
    // Packed order: [5] MEI 11, [4] SEI 9, [3] MTI 7, [2] STI 5, [1] MSI 3, [0] SSI 1.
    assign irq_code = take[5] ? 5'd11 : take[1] ? 5'd3 : take[3] ? 5'd7
                    : take[4] ? 5'd9  : take[0] ? 5'd1 : 5'd5;

endmodule
