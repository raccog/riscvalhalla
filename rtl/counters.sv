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
// Sscofpmf: mhpmevent's MINH, SINH and UINH (with H, VSINH and VUINH for
// VS and VU) stop a counter in that mode, and a counter that wraps sets its
// OF bit and, if OF was clear, raises LCOFIP (`overflow`, which rtl/csr.sv
// holds); scountovf shows the OF bits to S (and VS).
//
// H: hcounteren, the third gate on the user counters (rtl/csr.sv decides
// who may read them, from the three counteren registers), and the guest's
// time, which VS and VU read as mtime plus htimedelta.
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
    input  logic        virt,
    input  logic [63:0] htimedelta,
    // Whether x_addr exists: asked for the instruction in EX.
    input  logic [11:0] x_addr,
    output logic        x_exists,
    // The counter-enable registers, for rtl/csr.sv's access checks.
    output logic [31:0] mcounteren,
    output logic [31:0] scounteren,
    output logic [31:0] hcounteren,
    input  logic        we,         // a CSR instruction writes `addr`
    input  logic [63:0] wdata,
    output logic [63:0] wresult,

    input  logic        retired,    // this edge retires an instruction (not a trap)
    input  logic [63:0] mtime,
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
    // OF (63), MINH, SINH, UINH (60), VSINH, VUINH (58), and a 32-bit selector.
    localparam logic [63:0] EVENT_WRITABLE   = 64'hfc00_0000_ffff_ffff;
    localparam logic [63:0] EVENT_CYCLES     = 64'd1;
    localparam logic [63:0] EVENT_INSTRET    = 64'd2;

    logic [63:0] mcycle, minstret;
    logic [31:0] mcountinhibit;

    // The 29 HPM counters (3..31) are split into 7-bit FF low counters and a
    // 32x57 distributed RAM for the upper 57 bits, updated by a 1-per-cycle
    // round-robin carry sweeper (29-cycle period << 128-cycle low wrap).
    // hi_all1[i] tracks whether hpm_hi[i] == '1 so Sscofpmf overflow fires on
    // the exact wrap cycle. Each event's 32-bit selector lives in a 32x32
    // distributed RAM; only OF, the 5 mode-inhibit bits, and decoded
    // cycle/instret flags stay in FFs.
    logic [6:0]  hpm_lo     [3:31];
    logic [31:3] carry_pend;
    logic [31:3] hi_all1;
    logic [31:3] hpm_valid;
    (* ram_style = "distributed" *) logic [56:0] hpm_hi [0:31];

    logic [31:3] ev_of;
    logic [4:0]  ev_inh     [3:31];     // {MINH, SINH, UINH, VSINH, VUINH}
    logic [31:3] ev_cyc;
    logic [31:3] ev_ins;
    logic [31:3] ev_valid;
    (* ram_style = "distributed" *) logic [31:0] ev_sel [0:31];

    logic [4:0]  sw_idx;                // round-robin sweeper index (3..31)

    // Exact 64-bit HPM counter value: add any pending carry into the upper
    // 57 bits from LUTRAM.
    wire [4:0]  rd_n     = addr[4:0];
    wire [56:0] rd_hi    = (rd_n >= 5'd3 && hpm_valid[rd_n]) ? hpm_hi[rd_n] : 57'd0;
    wire [56:0] rd_hi_c  = rd_hi + {56'b0, (rd_n >= 5'd3) && carry_pend[rd_n]};
    wire [63:0] rd_hpm   = {rd_hi_c, rd_n >= 5'd3 ? hpm_lo[rd_n] : 7'd0};
    wire [63:0] rd_event = rd_n >= 5'd3
                         ? {ev_of[rd_n], ev_inh[rd_n], 26'b0, ev_valid[rd_n] ? ev_sel[rd_n] : 32'd0}
                         : 64'd0;

    wire [4:0]  dbg_n     = dbg_addr[4:0];
    wire [56:0] dbg_hi    = (dbg_n >= 5'd3 && hpm_valid[dbg_n]) ? hpm_hi[dbg_n] : 57'd0;
    wire [56:0] dbg_hi_c  = dbg_hi + {56'b0, (dbg_n >= 5'd3) && carry_pend[dbg_n]};
    wire [63:0] dbg_hpm   = {dbg_hi_c, dbg_n >= 5'd3 ? hpm_lo[dbg_n] : 7'd0};
    wire [63:0] dbg_event = dbg_n >= 5'd3
                          ? {ev_of[dbg_n], ev_inh[dbg_n], 26'b0, ev_valid[dbg_n] ? ev_sel[dbg_n] : 32'd0}
                          : 64'd0;

    wire [31:0] of_bits = {ev_of, 3'b000};

    // The counter behind a CSR address: 0 mcycle, 2 minstret, 3-31 hpm;
    // time is the guest's in VS and VU (v), never for a debug read.
    function automatic logic [63:0] counter(logic [4:0] n, logic v, logic [63:0] hpm_v);
        case (n)
            5'd0:    return mcycle;
            5'd1:    return v ? mtime + htimedelta : mtime;
            5'd2:    return minstret;
            default: return hpm_v;
        endcase
    endfunction

    function automatic logic [64:0] read_csr(logic [11:0] a, logic v,
                                             logic [63:0] hpm_v, logic [63:0] ev_v);
        if (a == CSR_MCOUNTEREN)    return {1'b1, 32'b0, mcounteren};
        if (a == CSR_SCOUNTEREN)    return {1'b1, 32'b0, scounteren};
        if (a == CSR_HCOUNTEREN)    return {1'b1, 32'b0, hcounteren};
        if (a == CSR_MCOUNTINHIBIT) return {1'b1, 32'b0, mcountinhibit};
        // Below M, only the counters mcounteren hands down, and in VS and
        // VU only those hcounteren does too.
        if (a == CSR_SCOUNTOVF)     return {1'b1, 32'b0, of_bits & (priv == PRIV_M ? '1 : mcounteren)
                                                         & (v ? hcounteren : '1)};
        if (a >= CSR_MHPMEVENT3 && a <= CSR_MHPMEVENT31)
            return {1'b1, ev_v};
        // mcycle, minstret, mhpmcounterN (there is no mtime CSR: 0xB01)
        if (a >= CSR_MCYCLE && a <= CSR_MHPMCOUNTER31 && a[4:0] != 5'd1)
            return {1'b1, counter(a[4:0], 1'b0, hpm_v)};
        // cycle, time, instret, hpmcounterN
        if (a >= CSR_CYCLE && a <= CSR_HPMCOUNTER31)
            return {1'b1, counter(a[4:0], v, hpm_v)};
        return {1'b0, 64'd0};
    endfunction

    // The inhibit bit for this mode: MINH 4, SINH 3, UINH 2, VSINH 1, VUINH 0.
    wire [2:0] inh_bit = priv == PRIV_M ? 3'd4 : priv == PRIV_S ? (virt ? 3'd1 : 3'd3)
                                                                : (virt ? 3'd0 : 3'd2);

    assign {exists, rdata}        = read_csr(addr, virt, rd_hpm, rd_event);
    assign {dbg_exists, dbg_data} = read_csr(dbg_addr, 1'b0, dbg_hpm, dbg_event);
    assign x_exists = (x_addr == CSR_MCOUNTEREN || x_addr == CSR_SCOUNTEREN
                    || x_addr == CSR_HCOUNTEREN || x_addr == CSR_MCOUNTINHIBIT
                    || x_addr == CSR_SCOUNTOVF
                    || (x_addr >= CSR_MHPMEVENT3 && x_addr <= CSR_MHPMEVENT31)
                    || (x_addr >= CSR_MCYCLE && x_addr <= CSR_MHPMCOUNTER31 && x_addr[4:0] != 5'd1)
                    || (x_addr >= CSR_CYCLE && x_addr <= CSR_HPMCOUNTER31));

    always_comb begin
        if (addr == CSR_MCOUNTINHIBIT)                         wresult = wdata & {32'b0, INHIBIT_WRITABLE};
        else if (addr == CSR_MCOUNTEREN || addr == CSR_SCOUNTEREN || addr == CSR_HCOUNTEREN)
                                                               wresult = {32'b0, wdata[31:0]};
        else if (addr >= CSR_MHPMEVENT3 && addr <= CSR_MHPMEVENT31) wresult = wdata & EVENT_WRITABLE;
        else if (addr >= CSR_MCYCLE && addr <= CSR_MHPMCOUNTER31)   wresult = wdata;
        else                                                   wresult = rdata;
    end

    // What mcountinhibit is for this edge's counting: a write to it counts
    // already (so a write setting IR does not count itself).
    wire [31:0] inhibit = we && addr == CSR_MCOUNTINHIBIT ? wdata[31:0] & INHIBIT_WRITABLE
                                                          : mcountinhibit;
    wire writes_counter = we && addr >= CSR_MCYCLE && addr <= CSR_MHPMCOUNTER31;
    wire writes_hpm     = writes_counter && addr[4:0] >= 5'd3;
    wire writes_event   = we && addr >= CSR_MHPMEVENT3 && addr <= CSR_MHPMEVENT31;

    // Which hpm counters count at this edge.
    logic [31:0] counts;
    always_comb begin
        counts = '0;
        for (int i = 3; i <= 31; i++)
            counts[i] = !inhibit[i] && !ev_inh[i][inh_bit]
                     && (ev_cyc[i] || (ev_ins[i] && retired));
    end

    // Single write port for hpm_hi LUTRAM (CSR write preempts the sweeper).
    wire        sw_do    = !writes_hpm && carry_pend[sw_idx];
    wire [56:0] sw_cur   = hpm_valid[sw_idx] ? hpm_hi[sw_idx] : 57'd0;
    wire [56:0] sw_next  = sw_cur + 57'd1;
    wire        hi_we    = !rst && (writes_hpm || sw_do);
    wire [4:0]  hi_waddr = writes_hpm ? addr[4:0] : sw_idx;
    wire [56:0] hi_wdata = writes_hpm ? wdata[63:7] : sw_next;

    always_ff @(posedge clk)
        if (hi_we) hpm_hi[hi_waddr] <= hi_wdata;

    always_ff @(posedge clk)
        if (!rst && writes_event) ev_sel[addr[4:0]] <= wdata[31:0];

    always_ff @(posedge clk) begin
        if (rst) begin
            mcycle        <= '0;
            overflow      <= 1'b0;
            minstret      <= '0;
            mcounteren    <= '0;
            scounteren    <= '0;
            hcounteren    <= '0;
            mcountinhibit <= '0;
            carry_pend    <= '0;
            hi_all1       <= '0;
            hpm_valid     <= '0;
            ev_of         <= '0;
            ev_cyc        <= '0;
            ev_ins        <= '0;
            ev_valid      <= '0;
            sw_idx        <= 5'd3;
            for (int i = 3; i <= 31; i++) begin
                hpm_lo[i] <= '0;
                ev_inh[i] <= '0;
            end
        end else begin
            if (writes_counter && addr[4:0] == 5'd0) mcycle <= wdata;
            else if (!inhibit[0])                    mcycle <= mcycle + 64'd1;

            if (writes_counter && addr[4:0] == 5'd2) minstret <= wdata;
            else if (retired && !inhibit[2])         minstret <= minstret + 64'd1;

            if (!writes_hpm) begin
                sw_idx <= sw_idx == 5'd31 ? 5'd3 : sw_idx + 5'd1;
                if (sw_do) begin
                    hpm_valid[sw_idx]  <= 1'b1;
                    carry_pend[sw_idx] <= 1'b0;
                    hi_all1[sw_idx]    <= (sw_next == '1);
                end
            end

            overflow <= 1'b0;
            for (int i = 3; i <= 31; i++) begin
                if (writes_hpm && addr[4:0] == 5'(i)) begin
                    hpm_lo[i]     <= wdata[6:0];
                    hpm_valid[i]  <= 1'b1;
                    carry_pend[i] <= 1'b0;
                    hi_all1[i]    <= (wdata[63:7] == '1);
                end else if (counts[i]) begin
                    hpm_lo[i] <= hpm_lo[i] + 7'd1;
                    if (hpm_lo[i] == 7'h7F) begin
                        carry_pend[i] <= 1'b1;
                        if (hi_all1[i]) begin
                            hi_all1[i] <= 1'b0;
                            ev_of[i]   <= 1'b1;
                            if (!ev_of[i]) overflow <= 1'b1;
                        end
                    end
                end
            end

            if (we && addr == CSR_MCOUNTEREN)    mcounteren    <= wdata[31:0];
            if (we && addr == CSR_SCOUNTEREN)    scounteren    <= wdata[31:0];
            if (we && addr == CSR_HCOUNTEREN)    hcounteren    <= wdata[31:0];
            if (we && addr == CSR_MCOUNTINHIBIT) mcountinhibit <= wdata[31:0] & INHIBIT_WRITABLE;
            if (writes_event) begin
                ev_of[addr[4:0]]    <= wdata[63];
                ev_inh[addr[4:0]]   <= wdata[62:58];
                ev_cyc[addr[4:0]]   <= (wdata[31:0] == EVENT_CYCLES[31:0]);
                ev_ins[addr[4:0]]   <= (wdata[31:0] == EVENT_INSTRET[31:0]);
                ev_valid[addr[4:0]] <= 1'b1;
            end
        end
    end

endmodule
