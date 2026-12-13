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

    // Single shared PMP check port: either a whole 4 KiB page fetch
    // (chk_page = 1, using chk_addr[63:12]), a single 4-byte fetch
    // (chk_exec = 1, chk_size = 4), or a data access of chk_size bytes
    // within one 4 KiB page, at privilege chk_priv.
    input  logic [63:0] chk_addr,
    input  logic [3:0]  chk_size,
    input  logic        chk_store,
    input  logic        chk_exec,   // fetch, or H's HLVX (needs X in place of R)
    input  logic        chk_page,   // check the whole 4 KiB page holding chk_addr
    input  logic [1:0]  chk_priv,
    output logic        chk_ok,
    output logic        chk_part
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

    // Precomputed NAPOT masks and TOR ordering, updated one cycle after a
    // pmpaddr write (shared adder/comparators). Every CSR instruction flushes,
    // and the core holds fetch one more cycle after one, so no check sees
    // them stale. Bits 61:55 of the 62-bit grain mask are always 1 because
    // paddr is 54 bits; bit 54 is 0 only when paddr is all ones (57-bit span).
    logic [54:0]  nmask [N];        // bits 54:0 of the NAPOT grain mask
    logic [N-1:0] nmask_pg;         // nmask[i][9:0] == 0 (NAPOT covers a full 4 KiB page)
    logic [N-1:0] pa_lo_nz;         // paddr[i][9:0] != 0
    logic [N-1:0] tor_some;         // TOR region non-empty: base < top
    logic         upd_pend;
    logic [3:0]   upd_idx;

    wire [54:0] upd_pa    = {1'b0, paddr[upd_idx]};
    wire [54:0] upd_nmask = ~(upd_pa ^ (upd_pa + 55'd1));
    wire        upd_gt_lo = paddr[upd_idx == 4'd0 ? 4'd0 : upd_idx - 4'd1] < paddr[upd_idx];
    wire        upd_lt_hi = paddr[upd_idx] < paddr[upd_idx == 4'd15 ? 4'd15 : upd_idx + 4'd1];

    always_ff @(posedge clk) begin
        if (rst) begin
            for (int i = 0; i < N; i++) begin
                cfg[i]      <= '0;
                paddr[i]    <= '0;
                nmask[i]    <= ~55'd1;
                nmask_pg[i] <= 1'b0;
                pa_lo_nz[i] <= 1'b0;
                tor_some[i] <= (i == 0);
            end
            upd_pend <= 1'b0;
            upd_idx  <= '0;
        end else begin
            upd_pend <= 1'b0;
            if (we) begin
                if (addr == CSR_PMPCFG0 || addr == CSR_PMPCFG2) begin
                    for (int k = 0; k < 8; k++) begin
                        if (!cfg[{addr == CSR_PMPCFG2, 3'(k)}][7])
                            cfg[{addr == CSR_PMPCFG2, 3'(k)}] <= legal_cfg(wdata[8*k +: 8]);
                    end
                end else if (addr[11:4] == CSR_PMPADDR0[11:4]) begin
                    if (addr_writable(int'(addr[3:0]))) begin
                        paddr[addr[3:0]] <= wdata[53:0];
                        upd_pend         <= 1'b1;
                        upd_idx          <= addr[3:0];
                    end
                end
            end
            if (upd_pend) begin
                nmask[upd_idx]    <= upd_nmask;
                nmask_pg[upd_idx] <= (upd_nmask[9:0] == 10'd0);
                pa_lo_nz[upd_idx] <= (paddr[upd_idx][9:0] != 10'd0);
                if (upd_idx != 4'd0)  tor_some[upd_idx]        <= upd_gt_lo;
                if (upd_idx != 4'd15) tor_some[upd_idx + 4'd1] <= upd_lt_hi;
            end
        end
    end

    // ------------------------------------------------------------------
    // Matching, on grain numbers (byte address >> 2)
    // ------------------------------------------------------------------
    // paddr is 54 bits (grain bits 53:0), so bits 61:54 of a_of are always 0.
    // Factoring each check into its 44-bit page number [55:12] and 10-bit
    // in-page grain [11:2] shares one 44-bit compare across ip_page and i_ok
    // (which always inspect the same i_addr) and across first/last of d_addr.

    // The lowest entry any grain matches decides: it must match them all,
    // and allow the access (bit 0 load, 1 store, 2 fetch: R, W and X) at
    // privilege p (is_m = M-mode), which M may do in an unlocked one. No
    // match allows M alone.
    function automatic logic decide(logic [N-1:0] any_m, logic [N-1:0] all_m,
                                    logic [2:0] kind, logic is_m);
        for (int i = 0; i < N; i++)
            if (any_m[i])
                return all_m[i] && ((is_m && !cfg[i][7]) || (cfg[i][2:0] & kind) != 3'b0);
        return is_m;
    endfunction

    // Whether the lowest entry any grain matches fails to match them all.
    function automatic logic split(logic [N-1:0] any_m, logic [N-1:0] all_m);
        for (int i = 0; i < N; i++)
            if (any_m[i]) return !all_m[i];
        return 1'b0;
    endfunction

    // Shared PMP check: handles whole-page fetch (chk_page), single-word
    // fetch, and 1..8 byte data accesses (one to three grains on one 4 KiB
    // page). First, mid and last share chk_addr[63:12].
    always_comb begin
        /* verilator lint_off UNUSEDSIGNAL */
        logic [12:0]  lastoff;      // the last byte's offset: 12 never set, 1:0 not grains
        /* verilator lint_on UNUSEDSIGNAL */
        logic         hi_zero, nap_top, three, one, is_m;
        logic [9:0]   f_lo, l_lo, m_lo;
        logic [N-1:0] pg_lt, pg_eq, f_below, l_below, any_m, all_m;
        logic         nap_hi, f_in, l_in;
        lastoff = {1'b0, chk_addr[11:0]} + {9'b0, chk_size} - 13'd1;
        hi_zero = chk_addr[63:56] == 8'd0;
        nap_top = chk_addr[63:57] == 7'd0;
        is_m    = chk_priv == PRIV_M;
        f_lo    = chk_addr[11:2];
        l_lo    = lastoff[11:2];
        m_lo    = chk_addr[11:2] + 10'd1;
        three   = l_lo == chk_addr[11:2] + 10'd2;
        one     = l_lo == f_lo;
        for (int i = 0; i < N; i++) begin
            pg_lt[i]   = hi_zero && (chk_addr[55:12] <  paddr[i][53:10]);
            pg_eq[i]   = hi_zero && (chk_addr[55:12] == paddr[i][53:10]);
            f_below[i] = pg_lt[i] || (pg_eq[i] && (chk_page ? pa_lo_nz[i] : (f_lo < paddr[i][9:0])));
            l_below[i] = pg_lt[i] || (!chk_page && pg_eq[i] && (l_lo < paddr[i][9:0]));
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
                    if (chk_page) begin
                        any_m[i] = pg_eq[i];
                    end else begin
                        any_m[i] = pg_eq[i] && (f_lo == paddr[i][9:0] || l_lo == paddr[i][9:0]
                                                || (three && m_lo == paddr[i][9:0]));
                        all_m[i] = one && pg_eq[i] && (f_lo == paddr[i][9:0]);
                    end
                end
                A_NAPOT: begin
                    nap_hi = nap_top && (({chk_addr[56:12] ^ {1'b0, paddr[i][53:10]}} & nmask[i][54:10]) == 45'd0);
                    if (chk_page) begin
                        any_m[i] = nap_hi;
                        all_m[i] = nap_hi && nmask_pg[i];
                    end else begin
                        f_in     = nap_hi && (((f_lo ^ paddr[i][9:0]) & nmask[i][9:0]) == 10'd0);
                        l_in     = nap_hi && (((l_lo ^ paddr[i][9:0]) & nmask[i][9:0]) == 10'd0);
                        any_m[i] = f_in || l_in;
                        all_m[i] = f_in && l_in;
                    end
                end
                default: ;
            endcase
        end
        chk_ok   = decide(any_m, all_m, chk_store ? 3'b010 : chk_exec ? 3'b100 : 3'b001, is_m);
        chk_part = split(any_m, all_m);
    end

endmodule
