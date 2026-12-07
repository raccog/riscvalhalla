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
//   - a fetch checks the 4-byte grain at pc (no C, so pc is 4-aligned and
//     the instruction's two halves share it);
//   - a load or store checks every grain it touches. The lowest-numbered
//     entry matching any of them decides, and must match all of them; no
//     match allows M alone; M is held only by locked entries. An access
//     that crosses a 4 KiB page is checked as two pieces, one per page, and
//     a fault names the piece that fails, as Spike splits it. A store is
//     checked whole before any byte is written.

module pmp
    import core_pkg::*;
(
    input  logic        clk,
    input  logic        rst,

    // CSR instructions, as in csr.sv.
    input  logic [11:0] addr,
    output logic [63:0] rdata,
    output logic        exists,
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

    // Load or store of d_size bytes at d_addr, at privilege d_priv (MPRV
    // already applied). On a refusal d_tval is the failing piece's address.
    input  logic [63:0] d_addr,
    input  logic [3:0]  d_size,
    input  logic        d_store,
    input  logic [1:0]  d_priv,
    output logic        d_ok,
    output logic [63:0] d_tval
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
    assign own        = read_pmp(addr);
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
    function automatic logic grain_match(int i, logic [61:0] g);
        logic [61:0] a, lo;
        a  = {8'b0, paddr[i]};
        lo = i == 0 ? '0 : {8'b0, paddr[i - 1]};
        case (cfg[i][4:3])
            A_TOR:   return g >= lo && g < a;
            A_NA4:   return g == a;
            // The trailing ones of pmpaddr, and the zero above them, give
            // the region's size; the bits above them its base.
            A_NAPOT: return ((g ^ a) & ~(a ^ (a + 62'd1))) == '0;
            default: return 1'b0;
        endcase
    endfunction

    // Whether the grains g[k] with mask[k] set may be accessed as `kind`
    // (bit 0 load, 1 store, 2 fetch: R, W and X) at privilege p.
    function automatic logic grains_ok(logic [61:0] g [3], logic [2:0] mask,
                                       logic [2:0] kind, logic [1:0] p);
        for (int i = 0; i < N; i++) begin
            logic any_m, all_m;
            any_m = 1'b0;
            all_m = 1'b1;
            for (int k = 0; k < 3; k++)
                if (mask[k]) begin
                    any_m = any_m | grain_match(i, g[k]);
                    all_m = all_m & grain_match(i, g[k]);
                end
            if (any_m)
                return all_m && ((p == PRIV_M && !cfg[i][7]) || (cfg[i][2:0] & kind) != 3'b0);
        end
        return p == PRIV_M;
    endfunction

    // Fetch: one grain.
    always_comb begin
        logic [61:0] g [3];
        g[0] = i_addr[63:2];
        g[1] = '0;
        g[2] = '0;
        i_ok = grains_ok(g, 3'b001, 3'b100, i_priv);
    end

    // Data: up to three grains (8 bytes from offset 3), split by page.
    always_comb begin
        /* verilator lint_off UNUSEDSIGNAL */
        logic [63:0] last;          // bits 1:0 unused: grains
        /* verilator lint_on UNUSEDSIGNAL */
        logic [61:0] g [3];
        logic [2:0]  used, page0;
        logic        ok0, ok1;
        last = d_addr + {60'b0, d_size} - 64'd1;
        for (int k = 0; k < 3; k++) begin
            g[k]     = d_addr[63:2] + 62'(k);
            used[k]  = g[k] <= last[63:2];
            page0[k] = g[k][61:10] == d_addr[63:12];
        end
        ok0 = grains_ok(g, used & page0, d_store ? 3'b010 : 3'b001, d_priv);
        ok1 = (used & ~page0) == 3'b0
           || grains_ok(g, used & ~page0, d_store ? 3'b010 : 3'b001, d_priv);
        d_ok   = ok0 && ok1;
        d_tval = ok0 ? {last[63:12], 12'b0} : d_addr;
    end

endmodule
