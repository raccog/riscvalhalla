// Physical memory protection: 16 entries at a 4-byte grain (G = 0), so the
// CSRs are pmpcfg0, pmpcfg2 and pmpaddr0-15, as on the interpreter.
//
// CSR rules (WARL), as on the interpreter (AGENTS.md, "PMP"):
//   - reset clears every A and L, so S and U have no memory until M grants
//     some;
//   - cfg bits 6:5 read zero, and the reserved R=0 W=1 becomes no permission
//     at all (sail's choice; Spike drops W alone, which the checker's
//     tolerated() allows);
//   - a locked entry's cfg and address ignore writes, and so does the
//     address below a locked TOR entry;
//   - pmpaddr keeps 54 bits (a 56-bit physical address, as Spike's).
//
// Checks are combinational:
//   - a fetch checks the 4-byte grain of the word it requests;
//   - a load or store checks every grain it touches. The lowest-numbered
//     entry matching any of them decides, and must match all of them; no
//     match allows M alone; M is held only by locked entries. An access
//     that crosses a 4 KiB page the core checks as two pieces, one per
//     page, and a fault names the piece that fails, as Spike splits it. A
//     store is checked whole before any byte is written.

module pmp
    import core_pkg::*;
(
    input  logic        clk,
    input  logic        rst,

    // CSR instructions, as in csr.sv.
    input  logic [11:0] addr,
    output logic [63:0] rdata,
    output logic        exists,
    input  logic [11:0] x_addr,     // and whether this one exists (for EX)
    output logic        x_exists,
    input  logic        we,
    input  logic [63:0] wdata,
    output logic [63:0] wresult,

    input  logic [11:0] dbg_addr,
    output logic [63:0] dbg_data,
    output logic        dbg_exists,

    // Fetch: the instruction at i_addr, run at i_priv.
    /* verilator lint_off UNUSEDSIGNAL */
    input  logic [63:0] i_addr,     // 4-aligned (no C)
    /* verilator lint_on UNUSEDSIGNAL */
    input  logic [1:0]  i_priv,
    output logic        i_ok,
    // ... and the whole page ip_page (address bits 63:12) at i_priv: what
    // it allows, unless ip_part, when the page is not all alike and only
    // i_ok can say.
    input  logic [51:0] ip_page,
    output logic        ip_ok,
    output logic        ip_part,

    // Load or store of d_size bytes at d_addr, within one 4 KiB page, at
    // privilege d_priv (MPRV already applied).
    input  logic [63:0] d_addr,
    input  logic [3:0]  d_size,
    input  logic        d_store,
    input  logic        d_exec,     // H's HLVX: a load that needs X in place of R
    input  logic [1:0]  d_priv,
    output logic        d_ok
);

    localparam int N = 16;
    localparam logic [11:0] CSR_PMPCFG0  = 12'h3A0;
    localparam logic [11:0] CSR_PMPCFG2  = 12'h3A2;
    localparam logic [11:0] CSR_PMPADDR0 = 12'h3B0;

    localparam logic [1:0] A_TOR = 2'd1, A_NA4 = 2'd2, A_NAPOT = 2'd3;

    // cfg: L (7), A (4:3), X (2), W (1), R (0); bits 6:5 are not stored.
    logic [7:0]  cfg [N];
    logic [53:0] paddr [N];

    function automatic logic [7:0] legal_cfg(logic [7:0] c);
        logic [7:0] r;
        r = c & 8'h9F;
        if (!r[0] && r[1]) r[2:0] = 3'b000;
        return r;
    endfunction

    // A write to pmpaddr i lands unless entry i is locked or entry i+1 is a
    // locked TOR (whose base it is).
    function automatic logic addr_writable(int i);
        if (cfg[i][7]) return 1'b0;
        if (i < N - 1 && cfg[i + 1][7] && cfg[i + 1][4:3] == A_TOR) return 1'b0;
        return 1'b1;
    endfunction

    function automatic logic [64:0] read_pmp(logic [11:0] a);   // {exists, value}
        logic [63:0] v;
        if (a == CSR_PMPCFG0 || a == CSR_PMPCFG2) begin
            for (int k = 0; k < 8; k++)
                v[8*k +: 8] = cfg[(a == CSR_PMPCFG2 ? 8 : 0) + k];
            return {1'b1, v};
        end
        if (a[11:4] == CSR_PMPADDR0[11:4])
            return {1'b1, 10'b0, paddr[a[3:0]]};
        return {1'b0, 64'd0};
    endfunction

    logic [64:0] own, own_dbg;
    /* verilator lint_off UNUSEDSIGNAL */
    logic [64:0] own_x;
    /* verilator lint_on UNUSEDSIGNAL */
    assign own        = read_pmp(addr);
    assign own_x      = read_pmp(x_addr);
    assign x_exists   = own_x[64];
    assign own_dbg    = read_pmp(dbg_addr);
    assign exists     = own[64];
    assign rdata      = own[63:0];
    assign dbg_exists = own_dbg[64];
    assign dbg_data   = own_dbg[63:0];

    // What a read returns after writing wdata.
    always_comb begin
        wresult = rdata;
        if (addr == CSR_PMPCFG0 || addr == CSR_PMPCFG2) begin
            for (int k = 0; k < 8; k++) begin
                if (!cfg[{addr == CSR_PMPCFG2, 3'(k)}][7])
                    wresult[8*k +: 8] = legal_cfg(wdata[8*k +: 8]);
            end
        end else if (addr[11:4] == CSR_PMPADDR0[11:4]) begin
            if (addr_writable(int'(addr[3:0]))) wresult = {10'b0, wdata[53:0]};
        end
    end

    always_ff @(posedge clk) begin
        if (rst) begin
            for (int i = 0; i < N; i++) begin
                cfg[i]   <= '0;
                paddr[i] <= '0;
            end
        end else if (we) begin
            if (addr == CSR_PMPCFG0 || addr == CSR_PMPCFG2) begin
                for (int k = 0; k < 8; k++) begin
                    if (!cfg[{addr == CSR_PMPCFG2, 3'(k)}][7])
                        cfg[{addr == CSR_PMPCFG2, 3'(k)}] <= legal_cfg(wdata[8*k +: 8]);
                end
            end else if (addr[11:4] == CSR_PMPADDR0[11:4]) begin
                if (addr_writable(int'(addr[3:0]))) paddr[addr[3:0]] <= wdata[53:0];
            end
        end
    end

    // ------------------------------------------------------------------
    // Matching, on grain numbers (byte address >> 2)
    // ------------------------------------------------------------------
    // Each entry's region: NAPOT's trailing ones of pmpaddr, and the zero
    // above them, give its size; the bits above them its base.
    // a < b, as a tree of 2-bit steps rather than a carry chain: a chain
    // is 62 bits long here, and there are 64 of them.
    function automatic logic lt(logic [61:0] a, logic [61:0] b);
        logic [63:0] l, e;      // over each block: a < b, a == b
        l = {2'b0, ~a & b};
        e = {2'b11, ~(a ^ b)};
        for (int w = 1; w < 64; w *= 2)
            for (int i = 0; i + w < 64; i += 2 * w) begin
                l[i] = l[i + w] | (e[i + w] & l[i]);
                e[i] = e[i + w] & e[i];
            end
        return l[0];
    endfunction
    // The trailing ones of v and the zero above them: v ^ (v + 1), without
    // the adder.
    function automatic logic [61:0] ones_low(logic [61:0] v);
        logic [61:0] r;
        logic        run;
        run = 1'b1;
        for (int b = 0; b < 62; b++) begin
            r[b] = run;
            run  = run & v[b];
        end
        return r;
    endfunction

    // nmask and tor_some are a carry chain each, and depend on the CSRs
    // alone, so they are registered: they lag a pmpaddr write by a cycle.
    // Every CSR instruction flushes, and the core holds fetch one more
    // cycle after one, so no check sees them stale.
    logic [61:0]  a_of [N];
    logic [61:0]  nmask [N];        // the bits a NAPOT region's grains share
    logic [N-1:0] tor_some;         // a TOR region holds a grain: its base is below its top
    always_comb
        for (int i = 0; i < N; i++) a_of[i] = {8'b0, paddr[i]};
    always_ff @(posedge clk)
        for (int i = 0; i < N; i++) begin
            nmask[i]    <= ~ones_low(a_of[i]);
            tor_some[i] <= i == 0 || lt(a_of[i == 0 ? 0 : i - 1], a_of[i]);
        end

    // The lowest entry any grain matches decides: it must match them all,
    // and allow the access (bit 0 load, 1 store, 2 fetch: R, W and X) at
    // privilege p, which M may do in an unlocked one. No match allows M alone.
    function automatic logic decide(logic [N-1:0] any_m, logic [N-1:0] all_m,
                                    logic [2:0] kind, logic [1:0] p);
        for (int i = 0; i < N; i++)
            if (any_m[i])
                return all_m[i] && ((p == PRIV_M && !cfg[i][7]) || (cfg[i][2:0] & kind) != 3'b0);
        return p == PRIV_M;
    endfunction

    // Whether the lowest entry any grain matches fails to match them all.
    function automatic logic split(logic [N-1:0] any_m, logic [N-1:0] all_m);
        for (int i = 0; i < N; i++)
            if (any_m[i]) return !all_m[i];
        return 1'b0;
    endfunction

    // Fetch, a page at a time: a page is grains {P, 10'h000} to {P, 10'h3FF},
    // so its ends are as cheap as a grain's. A NAPOT region and a page are
    // both aligned powers of two: they meet if they agree above the larger
    // one's size, and the region holds the page if it is the larger.
    always_comb begin
        logic [61:0]  first, last;
        logic [N-1:0] f_below, l_below, any_m, all_m;
        first = {ip_page, 10'h000};
        last  = {ip_page, 10'h3FF};
        for (int i = 0; i < N; i++) begin
            f_below[i] = lt(first, a_of[i]);
            l_below[i] = lt(last, a_of[i]);
        end
        for (int i = 0; i < N; i++) begin
            any_m[i] = 1'b0;
            all_m[i] = 1'b0;
            case (cfg[i][4:3])
                A_TOR: begin
                    any_m[i] = f_below[i] && (i == 0 || !l_below[i == 0 ? 0 : i - 1]) && tor_some[i];
                    all_m[i] = l_below[i] && (i == 0 || !f_below[i == 0 ? 0 : i - 1]);
                end
                A_NA4:   any_m[i] = a_of[i][61:10] == ip_page;
                A_NAPOT: begin
                    any_m[i] = ((first ^ a_of[i]) & nmask[i] & ~62'h3FF) == '0;
                    all_m[i] = any_m[i] && nmask[i][9:0] == '0;
                end
                default: ;
            endcase
        end
        ip_ok   = decide(any_m, all_m, 3'b100, i_priv);
        ip_part = split(any_m, all_m);
    end

    // Fetch: one grain. TOR's lower bound is the entry below's upper one,
    // so one compare per entry serves both.
    always_comb begin
        logic [61:0]  g;
        logic [N-1:0] below, m;     // below[i]: g < pmpaddr[i]
        g = i_addr[63:2];
        for (int i = 0; i < N; i++) below[i] = lt(g, a_of[i]);
        for (int i = 0; i < N; i++)
            case (cfg[i][4:3])
                A_TOR:   m[i] = below[i] && (i == 0 || !below[i == 0 ? 0 : i - 1]);
                A_NA4:   m[i] = g == a_of[i];
                A_NAPOT: m[i] = ((g ^ a_of[i]) & nmask[i]) == '0;
                default: m[i] = 1'b0;
            endcase
        i_ok = decide(m, m, 3'b100, i_priv);
    end

    // Data: the grains from the first byte's to the last's, one to three of
    // them, all on one page (the core checks an access that crosses a page
    // as two pieces). A TOR or NAPOT region is a range of grains and the
    // access is one too, so whether it touches some or all of them is a
    // question about its two ends; a NAPOT region has at least two grains,
    // so an access of three cannot surround one. NA4's one grain can be the
    // middle one.
    always_comb begin
        /* verilator lint_off UNUSEDSIGNAL */
        logic [12:0]  lastoff;      // the last byte's offset: 12 never set, 1:0 not grains
        /* verilator lint_on UNUSEDSIGNAL */
        logic [61:0]  first, last, mid;
        logic         three, one;
        logic [N-1:0] f_below, l_below, any_m, all_m;
        logic         f_in, l_in;
        lastoff = {1'b0, d_addr[11:0]} + {9'b0, d_size} - 13'd1;
        first   = d_addr[63:2];
        last    = {d_addr[63:12], lastoff[11:2]};
        mid     = {d_addr[63:12], d_addr[11:2] + 10'd1};
        three   = lastoff[11:2] == d_addr[11:2] + 10'd2;
        one     = lastoff[11:2] == d_addr[11:2];
        for (int i = 0; i < N; i++) begin
            f_below[i] = lt(first, a_of[i]);
            l_below[i] = lt(last, a_of[i]);
        end
        for (int i = 0; i < N; i++) begin
            any_m[i] = 1'b0;
            all_m[i] = 1'b0;
            case (cfg[i][4:3])
                A_TOR: begin
                    // [lo, a): lo is the entry below's address, 0 for entry 0
                    any_m[i] = f_below[i] && (i == 0 || !l_below[i == 0 ? 0 : i - 1]) && tor_some[i];
                    all_m[i] = l_below[i] && (i == 0 || !f_below[i == 0 ? 0 : i - 1]);
                end
                A_NA4: begin
                    any_m[i] = first == a_of[i] || last == a_of[i] || (three && mid == a_of[i]);
                    all_m[i] = one && first == a_of[i];
                end
                A_NAPOT: begin
                    f_in = ((first ^ a_of[i]) & nmask[i]) == '0;
                    l_in = ((last ^ a_of[i]) & nmask[i]) == '0;
                    any_m[i] = f_in || l_in;
                    all_m[i] = f_in && l_in;
                end
                default: ;
            endcase
        end
        d_ok = decide(any_m, all_m, d_store ? 3'b010 : d_exec ? 3'b100 : 3'b001, d_priv);
    end

endmodule
