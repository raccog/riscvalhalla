// The CSR file and privilege state for a hart with M and U modes (no S
// yet): the machine trap CSRs, the read-only ID CSRs, menvcfg, the trigger
// stubs, the counters (rtl/counters.sv), PMP (rtl/pmp.sv), the current
// privilege, and which interrupt (if any) the core should take. Besides
// counting, it does three things at a clock edge, at most one per step: a
// CSR instruction's write, a trap's entry, or MRET's return.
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
    output logic        denied,     // exists, but not to this privilege (mcounteren)

    // Counting: a step retired an instruction; the platform's timer.
    input  logic        retired,
    input  logic [63:0] mtime,

    // Trap entry, into M-mode (no delegation without S).
    input  logic        trap,
    input  logic [63:0] trap_cause,
    input  logic [63:0] trap_tval,
    input  logic [63:0] trap_epc,

    // MRET: back to mstatus.MPP, at mepc.
    input  logic        mret,

    // Interrupt lines. mip shows them as `sample` last caught them: the
    // core samples once per step, as it decides whether to take one, so a
    // step reads in mip the lines it was decided on.
    input  logic        irq_mei,
    input  logic        irq_mti,
    input  logic        irq_msi,
    input  logic        sample,
    input  logic        step,       // a step ends at this edge (retired or trapped)
    output logic [63:0] mip_out,    // the sampled lines, in mip's bit positions

    output logic [1:0]  priv,
    output logic [63:0] mtvec_base, // where a trap goes ...
    output logic        mtvec_vec,  // ... plus 4 * cause for an interrupt, in MODE 1
    output logic [63:0] mepc_out,   // where MRET goes
    output logic        tw,         // mstatus.TW: WFI is illegal below M
    output logic        wake,       // an enabled interrupt is pending: WFI is over
    // On the live lines: an interrupt is pending, enabled in mie and not
    // masked by mstatus.MIE (which only masks M's own), so the core takes
    // it at this step boundary; irq_code is its cause, by the spec's
    // priority, MEI then MSI then MTI.
    output logic        irq_take,
    output logic [4:0]  irq_code,

    // PMP checks (rtl/pmp.sv): a fetch at the current privilege, and a
    // load or store at the effective one (MPRV).
    input  logic [63:0] i_addr,
    output logic        i_ok,
    input  logic [63:0] d_addr,
    input  logic [3:0]  d_size,
    input  logic        d_store,
    output logic        d_ok,
    output logic [63:0] d_tval,

    input  logic [11:0] dbg_addr,
    output logic [63:0] dbg_data,
    output logic        dbg_exists
);

    // mstatus: MIE, MPIE, MPP, MPRV and TW are stored; UXL reads 2 (U is
    // 64-bit); everything S, F, V and endianness-related reads 0.
    logic        mstatus_mie, mstatus_mpie, mstatus_mprv, mstatus_tw;
    logic [1:0]  mstatus_mpp;
    logic [63:0] mtvec, mscratch, mepc, mcause, mtval;
    logic [2:0]  mie;                   // MEIE, MTIE, MSIE, packed
    logic [2:0]  mip_q;                 // MEIP, MTIP, MSIP as sampled, packed
    logic [2:0]  mip_ret;               // ... as the last step to end sampled them
    logic [63:0] tdata2;

    localparam logic [11:0] CSR_MENVCFG = 12'h30A;
    localparam logic [11:0] CSR_TSELECT = 12'h7A0;
    localparam logic [11:0] CSR_TDATA1  = 12'h7A1;
    localparam logic [11:0] CSR_TDATA2  = 12'h7A2;

    logic [63:0] cnt_rdata, cnt_wresult, cnt_dbg_data;
    logic        cnt_exists, cnt_dbg_exists;
    counters u_counters (
        .clk, .rst,
        .addr, .rdata(cnt_rdata), .exists(cnt_exists), .denied, .priv,
        .we(we && !trap && !mret), .wdata, .wresult(cnt_wresult),
        .retired, .mtime,
        .dbg_addr, .dbg_data(cnt_dbg_data), .dbg_exists(cnt_dbg_exists)
    );

    logic [63:0] pmp_rdata, pmp_wresult, pmp_dbg_data;
    logic        pmp_exists, pmp_dbg_exists;
    pmp u_pmp (
        .clk, .rst,
        .addr, .rdata(pmp_rdata), .exists(pmp_exists),
        .we(we && !trap && !mret), .wdata, .wresult(pmp_wresult),
        .dbg_addr, .dbg_data(pmp_dbg_data), .dbg_exists(pmp_dbg_exists),
        .i_addr, .i_priv(priv), .i_ok,
        .d_addr, .d_size, .d_store,
        // MPRV: M-mode loads and stores act at MPP's privilege.
        .d_priv(priv == PRIV_M && mstatus_mprv ? mstatus_mpp : priv),
        .d_ok, .d_tval
    );

    localparam logic [63:0] MISA = (64'd2 << 62)   // MXL = 64
                                 | (64'd1 << 20)   // U
                                 | (64'd1 << 12)   // M
                                 | (64'd1 << 8)    // I
                                 | (64'd1 << 2)    // C (Zca, and Zcb with it)
                                 | (64'd1 << 0)    // A (Zalrsc and Zaamo)
                                 | (64'd1 << 1);   // B: Zba, Zbb and Zbs

    function automatic logic [63:0] mstatus_value(logic mie_, logic mpie_, logic [1:0] mpp_,
                                                  logic mprv_, logic tw_);
        return (64'd2 << 32) | ({63'b0, tw_} << 21) | ({63'b0, mprv_} << 17)
             | ({62'b0, mpp_} << 11) | ({63'b0, mpie_} << 7) | ({63'b0, mie_} << 3);
    endfunction

    // MPP holds only modes that exist: S (1) and the reserved 2 become U,
    // as Spike's legalize_privilege does.
    function automatic logic [1:0] legal_mpp(logic [1:0] mpp_);
        return mpp_ == PRIV_M ? PRIV_M : PRIV_U;
    endfunction

    function automatic logic [64:0] read_csr(logic [11:0] a);   // {exists, value}
        case (a)
            CSR_MSTATUS:    return {1'b1, mstatus_value(mstatus_mie, mstatus_mpie, mstatus_mpp,
                                                        mstatus_mprv, mstatus_tw)};
            CSR_MISA:       return {1'b1, MISA};
            CSR_MIE:        return {1'b1, 52'b0, mie[2], 3'b0, mie[1], 3'b0, mie[0], 3'b0};
            CSR_MIP:        return {1'b1, 52'b0, mip_q[2], 3'b0, mip_q[1], 3'b0, mip_q[0], 3'b0};
            CSR_MTVEC:      return {1'b1, mtvec};
            CSR_MSCRATCH:   return {1'b1, mscratch};
            CSR_MEPC:       return {1'b1, mepc};
            CSR_MCAUSE:     return {1'b1, mcause};
            CSR_MTVAL:      return {1'b1, mtval};
            CSR_MVENDORID, CSR_MARCHID, CSR_MIMPID, CSR_MHARTID, CSR_MCONFIGPTR:
                            return {1'b1, 64'd0};
            // No field of menvcfg exists without S, Zicbo*, Svpbmt or Sstc.
            CSR_MENVCFG:    return {1'b1, 64'd0};
            // Sdtrig is not claimed, but riscv-tests' breakpoint test reads
            // tselect and fails if it traps; tdata1 reads zero (no trigger),
            // as on the interpreter.
            CSR_TSELECT, CSR_TDATA1:
                            return {1'b1, 64'd0};
            CSR_TDATA2:     return {1'b1, tdata2};
            default:        return {1'b0, 64'd0};
        endcase
    endfunction

    logic [64:0] own, own_dbg;
    assign own     = read_csr(addr);
    assign own_dbg = read_csr(dbg_addr);
    assign exists     = own[64] || cnt_exists || pmp_exists;
    assign rdata      = own[64] ? own[63:0] : pmp_exists ? pmp_rdata : cnt_rdata;
    assign dbg_exists = own_dbg[64] || cnt_dbg_exists || pmp_dbg_exists;
    assign dbg_data   = dbg_addr == CSR_MIP
                        ? {52'b0, mip_ret[2], 3'b0, mip_ret[1], 3'b0, mip_ret[0], 3'b0}
                      : own_dbg[64] ? own_dbg[63:0]
                      : pmp_dbg_exists ? pmp_dbg_data : cnt_dbg_data;

    // What each register holds after writing `wdata`, as a read returns it.
    always_comb begin
        case (addr)
            CSR_MSTATUS: wresult = mstatus_value(wdata[3], wdata[7], legal_mpp(wdata[12:11]),
                                                 wdata[17], wdata[21]);
            CSR_MIE:     wresult = wdata & 64'h888;
            CSR_MTVEC:   wresult = wdata & ~64'd2;     // MODE 0 or 1; bit 1 is reserved
            CSR_MEPC:    wresult = wdata & ~64'd1;
            CSR_MSCRATCH, CSR_MCAUSE, CSR_MTVAL, CSR_TDATA2:
                         wresult = wdata;
            default:     wresult = own[64] ? rdata                  // read-only
                                 : pmp_exists ? pmp_wresult : cnt_wresult;
        endcase
    end

    always_ff @(posedge clk) begin
        if (rst) begin
            priv         <= PRIV_M;
            mstatus_mie  <= 1'b0;
            mstatus_mpie <= 1'b0;
            mstatus_mpp  <= PRIV_M;
            mstatus_mprv <= 1'b0;
            mstatus_tw   <= 1'b0;
            mie          <= '0;
            mtvec        <= '0;
            mscratch     <= '0;
            mepc         <= '0;
            mcause       <= '0;
            mtval        <= '0;
            tdata2       <= '0;
        end else if (trap) begin
            mepc         <= trap_epc;
            mcause       <= trap_cause;
            mtval        <= trap_tval;
            mstatus_mpie <= mstatus_mie;
            mstatus_mie  <= 1'b0;
            mstatus_mpp  <= priv;
            priv         <= PRIV_M;
        end else if (mret) begin
            priv         <= mstatus_mpp;
            mstatus_mie  <= mstatus_mpie;
            mstatus_mpie <= 1'b1;
            mstatus_mpp  <= PRIV_U;
            // Leaving M clears MPRV (priv spec 1.12 on).
            if (mstatus_mpp != PRIV_M) mstatus_mprv <= 1'b0;
        end else if (we) begin
            case (addr)
                CSR_MSTATUS: begin
                    mstatus_mie  <= wdata[3];
                    mstatus_mpie <= wdata[7];
                    mstatus_mpp  <= legal_mpp(wdata[12:11]);
                    mstatus_mprv <= wdata[17];
                    mstatus_tw   <= wdata[21];
                end
                CSR_MIE:      mie      <= {wdata[11], wdata[7], wdata[3]};
                CSR_MTVEC:    mtvec    <= wdata & ~64'd2;
                CSR_MSCRATCH: mscratch <= wdata;
                CSR_MEPC:     mepc     <= wdata & ~64'd1;
                CSR_MCAUSE:   mcause   <= wdata;
                CSR_MTVAL:    mtval    <= wdata;
                CSR_TDATA2:   tdata2   <= wdata;
                default: ;
            endcase
        end
    end

    // The next step samples before the testbench reads the last one's state,
    // so the debug port shows mip as the last step saw it.
    always_ff @(posedge clk)
        if (rst) begin
            mip_q   <= '0;
            mip_ret <= '0;
        end else begin
            if (sample) mip_q   <= {irq_mei, irq_mti, irq_msi};
            if (step)   mip_ret <= mip_q;
        end

    assign mip_out    = {52'b0, mip_q[2], 3'b0, mip_q[1], 3'b0, mip_q[0], 3'b0};
    assign mtvec_base = {mtvec[63:2], 2'b00};
    assign mtvec_vec  = mtvec[0];
    assign mepc_out   = mepc;
    assign tw         = mstatus_tw;
    // WFI ends on any interrupt mie enables, whatever mstatus.MIE says.
    assign wake       = (irq_mei && mie[2]) || (irq_mti && mie[1]) || (irq_msi && mie[0]);
    assign irq_take   = wake && (priv != PRIV_M || mstatus_mie);
    assign irq_code   = irq_mei && mie[2] ? 5'd11 : irq_msi && mie[0] ? 5'd3 : 5'd7;

endmodule
