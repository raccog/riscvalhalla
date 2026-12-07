// The CSR file and privilege state for a hart with M and U modes (no S
// yet): the machine trap CSRs, the read-only ID CSRs, and the current
// privilege. It does three things at a clock edge, at most one per step:
// a CSR instruction's write, a trap's entry, or MRET's return.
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

    // Trap entry, into M-mode (no delegation without S).
    input  logic        trap,
    input  logic [63:0] trap_cause,
    input  logic [63:0] trap_tval,
    input  logic [63:0] trap_epc,

    // MRET: back to mstatus.MPP, at mepc.
    input  logic        mret,

    // Interrupt lines, for mip. Nothing takes an interrupt yet.
    input  logic        irq_mei,
    input  logic        irq_mti,
    input  logic        irq_msi,

    output logic [1:0]  priv,
    output logic [63:0] mtvec_base, // where a trap goes (no interrupts, so no vectoring yet)
    output logic [63:0] mepc_out,   // where MRET goes
    output logic        tw,         // mstatus.TW: WFI is illegal below M
    output logic        wake,       // an enabled interrupt is pending: WFI is over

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

    localparam logic [63:0] MISA = (64'd2 << 62)   // MXL = 64
                                 | (64'd1 << 20)   // U
                                 | (64'd1 << 12)   // M
                                 | (64'd1 << 8)    // I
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
            CSR_MIP:        return {1'b1, 52'b0, irq_mei, 3'b0, irq_mti, 3'b0, irq_msi, 3'b0};
            CSR_MTVEC:      return {1'b1, mtvec};
            CSR_MSCRATCH:   return {1'b1, mscratch};
            // Bit 1 reads as zero while IALIGN is 32 (no C).
            CSR_MEPC:       return {1'b1, mepc & ~64'd3};
            CSR_MCAUSE:     return {1'b1, mcause};
            CSR_MTVAL:      return {1'b1, mtval};
            CSR_MVENDORID, CSR_MARCHID, CSR_MIMPID, CSR_MHARTID, CSR_MCONFIGPTR:
                            return {1'b1, 64'd0};
            default:        return {1'b0, 64'd0};
        endcase
    endfunction

    assign {exists, rdata}         = read_csr(addr);
    assign {dbg_exists, dbg_data}  = read_csr(dbg_addr);

    // What each register holds after writing `wdata`, as a read returns it.
    always_comb begin
        case (addr)
            CSR_MSTATUS: wresult = mstatus_value(wdata[3], wdata[7], legal_mpp(wdata[12:11]),
                                                 wdata[17], wdata[21]);
            CSR_MIE:     wresult = wdata & 64'h888;
            CSR_MTVEC:   wresult = wdata & ~64'd2;     // MODE 0 or 1; bit 1 is reserved
            CSR_MEPC:    wresult = wdata & ~64'd3;
            CSR_MSCRATCH, CSR_MCAUSE, CSR_MTVAL:
                         wresult = wdata;
            default:     wresult = rdata;              // read-only: misa, mip, the IDs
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
                default: ;
            endcase
        end
    end

    assign mtvec_base = {mtvec[63:2], 2'b00};
    assign mepc_out   = mepc & ~64'd3;
    assign tw         = mstatus_tw;
    // WFI ends on any interrupt mie enables, whatever mstatus.MIE says.
    assign wake       = (irq_mei && mie[2]) || (irq_mti && mie[1]) || (irq_msi && mie[0]);

endmodule
