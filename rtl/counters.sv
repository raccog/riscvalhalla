// Zicntr and Zihpm: mcycle, minstret and the 29 hpm counters, their
// user-level read-only views (cycle, time, instret, hpmcounterN), and the
// CSRs that control them -- mcounteren, mcountinhibit and mhpmevent3-31.
// rtl/csr.sv puts these behind its own read and write ports.
//
// Counting follows the interpreter (and sail): mcycle counts clock cycles;
// minstret counts steps that retire an instruction rather than trap. A CSR
// instruction's write to a counter takes the place of that step's
// increment, and one that sets mcountinhibit.IR stops its own count, as on
// the interpreter. An hpm counter counts what its mhpmevent selects: 1 is
// cycles, 2 is instructions retired, anything else counts nothing.
//
// Sscofpmf: mhpmevent's MINH, SINH and UINH stop a counter in that mode, and
// a counter that wraps sets its OF bit and, if OF was clear, raises LCOFIP
// (`overflow`, which rtl/csr.sv holds); scountovf shows the OF bits to S.
//
// Lockstep: Spike is handed whatever the core reads from mcycle and the hpm
// counters (it cannot know the cycle count), but minstret and instret are
// compared, so they must agree with Spike to the step.

module counters
    import core_pkg::*;
(
    input  logic        clk,
    input  logic        rst,

    input  logic [11:0] addr,
    output logic [63:0] rdata,
    output logic        exists,
    input  logic [1:0]  priv,
    // Whether x_addr exists, and is a user-level counter that mcounteren
    // (or, in U, scounteren) hides: asked for the instruction in EX.
    input  logic [11:0] x_addr,
    output logic        x_exists,
    output logic        x_denied,
    input  logic        we,         // a CSR instruction writes `addr`
    input  logic [63:0] wdata,
    output logic [63:0] wresult,

    input  logic        retired,    // this edge retires an instruction (not a trap)
    input  logic [63:0] mtime,
    output logic        mcounteren_tm,  // Sstc: stimecmp below M needs it
    output logic        overflow,       // a counter wrapped with its OF clear

    input  logic [11:0] dbg_addr,
    output logic [63:0] dbg_data,
    output logic        dbg_exists
);

    localparam logic [11:0] CSR_MCOUNTEREN   = 12'h306;
    localparam logic [11:0] CSR_MCOUNTINHIBIT = 12'h320;
    localparam logic [11:0] CSR_MHPMEVENT3   = 12'h323;
    localparam logic [11:0] CSR_MHPMEVENT31  = 12'h33F;
    localparam logic [11:0] CSR_MCYCLE       = 12'hB00;
    localparam logic [11:0] CSR_MHPMCOUNTER31 = 12'hB1F;
    localparam logic [11:0] CSR_CYCLE        = 12'hC00;
    localparam logic [11:0] CSR_HPMCOUNTER31 = 12'hC1F;
    localparam logic [11:0] CSR_SCOUNTOVF    = 12'hDA0;

    // mcountinhibit's TM (bit 1) does not exist: time is not this hart's.
    localparam logic [31:0] INHIBIT_WRITABLE = 32'hfffffffd;
    // OF (63), MINH, SINH, UINH (60), and a 32-bit selector.
    localparam logic [63:0] EVENT_WRITABLE   = 64'hf000_0000_ffff_ffff;
    localparam logic [63:0] EVENT_CYCLES     = 64'd1;
    localparam logic [63:0] EVENT_INSTRET    = 64'd2;

    logic [63:0] mcycle, minstret;
    logic [63:0] hpm   [3:31];
    logic [63:0] event_[3:31];
    logic [31:0] mcounteren, scounteren, mcountinhibit;

    // The counter behind a CSR address: 0 mcycle, 2 minstret, 3-31 hpm.
    function automatic logic [63:0] counter(logic [4:0] n);
        case (n)
            5'd0:    return mcycle;
            5'd1:    return mtime;
            5'd2:    return minstret;
            default: return hpm[n];
        endcase
    endfunction

    logic [31:0] of_bits;       // overflow bits, for scountovf (set below)

    function automatic logic [64:0] read_csr(logic [11:0] a);   // {exists, value}
        if (a == CSR_MCOUNTEREN)    return {1'b1, 32'b0, mcounteren};
        if (a == CSR_SCOUNTEREN)   return {1'b1, 32'b0, scounteren};
        if (a == CSR_MCOUNTINHIBIT) return {1'b1, 32'b0, mcountinhibit};
        // Below M, only the counters mcounteren hands down.
        if (a == CSR_SCOUNTOVF)     return {1'b1, 32'b0, of_bits & (priv == PRIV_M ? '1 : mcounteren)};
        if (a >= CSR_MHPMEVENT3 && a <= CSR_MHPMEVENT31)
            return {1'b1, event_[a[4:0]]};
        // mcycle, minstret, mhpmcounterN (there is no mtime CSR: 0xB01)
        if (a >= CSR_MCYCLE && a <= CSR_MHPMCOUNTER31 && a[4:0] != 5'd1)
            return {1'b1, counter(a[4:0])};
        // cycle, time, instret, hpmcounterN
        if (a >= CSR_CYCLE && a <= CSR_HPMCOUNTER31)
            return {1'b1, counter(a[4:0])};
        return {1'b0, 64'd0};
    endfunction

    always_comb begin
        of_bits = '0;
        for (int i = 3; i <= 31; i++) of_bits[i] = event_[i][63];
    end
    // The inhibit bit for this privilege: MINH 62, SINH 61, UINH 60.
    wire [5:0] inh_bit = priv == PRIV_M ? 6'd62 : priv == PRIV_S ? 6'd61 : 6'd60;

    assign mcounteren_tm = mcounteren[1];
    assign {exists, rdata}        = read_csr(addr);
    assign {dbg_exists, dbg_data} = read_csr(dbg_addr);
    /* verilator lint_off UNUSEDSIGNAL */
    logic [63:0] x_unused;
    /* verilator lint_on UNUSEDSIGNAL */
    assign {x_exists, x_unused}   = read_csr(x_addr);
    assign x_denied = x_addr >= CSR_CYCLE && x_addr <= CSR_HPMCOUNTER31
                   && ((priv != PRIV_M && !mcounteren[x_addr[4:0]])
                       || (priv == PRIV_U && !scounteren[x_addr[4:0]]));

    always_comb begin
        if (addr == CSR_MCOUNTINHIBIT)                         wresult = wdata & {32'b0, INHIBIT_WRITABLE};
        else if (addr == CSR_MCOUNTEREN || addr == CSR_SCOUNTEREN) wresult = {32'b0, wdata[31:0]};
        else if (addr >= CSR_MHPMEVENT3 && addr <= CSR_MHPMEVENT31) wresult = wdata & EVENT_WRITABLE;
        else if (addr >= CSR_MCYCLE && addr <= CSR_MHPMCOUNTER31)   wresult = wdata;
        else                                                   wresult = rdata;
    end

    // What mcountinhibit is for this edge's counting: a write to it counts
    // already (so a write setting IR does not count itself).
    wire [31:0] inhibit = we && addr == CSR_MCOUNTINHIBIT ? wdata[31:0] & INHIBIT_WRITABLE
                                                          : mcountinhibit;
    wire writes_counter = we && addr >= CSR_MCYCLE && addr <= CSR_MHPMCOUNTER31;
    // Which hpm counters count at this edge.
    logic [31:0] counts;
    always_comb begin
        counts = '0;
        for (int i = 3; i <= 31; i++) begin
            logic [31:0] sel;
            sel = event_[i][31:0];
            counts[i] = !inhibit[i] && !event_[i][inh_bit]
                     && (sel == EVENT_CYCLES[31:0] || (sel == EVENT_INSTRET[31:0] && retired));
        end
    end

    always_ff @(posedge clk) begin
        if (rst) begin
            mcycle        <= '0;
            overflow      <= 1'b0;
            minstret      <= '0;
            mcounteren    <= '0;
            scounteren    <= '0;
            mcountinhibit <= '0;
            for (int i = 3; i <= 31; i++) begin
                hpm[i]    <= '0;
                event_[i] <= '0;
            end
        end else begin
            if (writes_counter && addr[4:0] == 5'd0) mcycle <= wdata;
            else if (!inhibit[0])                    mcycle <= mcycle + 64'd1;

            if (writes_counter && addr[4:0] == 5'd2) minstret <= wdata;
            else if (retired && !inhibit[2])         minstret <= minstret + 64'd1;

            overflow <= 1'b0;
            for (int i = 3; i <= 31; i++) begin
                if (writes_counter && addr[4:0] == 5'(i))
                    hpm[i] <= wdata;
                else if (counts[i]) begin
                    hpm[i] <= hpm[i] + 64'd1;
                    if (hpm[i] == '1) begin
                        event_[i][63] <= 1'b1;
                        if (!event_[i][63]) overflow <= 1'b1;
                    end
                end
            end

            if (we && addr == CSR_MCOUNTEREN)    mcounteren    <= wdata[31:0];
            if (we && addr == CSR_SCOUNTEREN)   scounteren    <= wdata[31:0];
            if (we && addr == CSR_MCOUNTINHIBIT) mcountinhibit <= wdata[31:0] & INHIBIT_WRITABLE;
            if (we && addr >= CSR_MHPMEVENT3 && addr <= CSR_MHPMEVENT31)
                event_[addr[4:0]] <= wdata & EVENT_WRITABLE;
        end
    end

endmodule
