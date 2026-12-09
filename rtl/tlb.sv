// A fully associative TLB for Sv39: the core has two, one for fetches and
// one for loads and stores, filled by the one page-table walker in
// rtl/core.sv. An entry holds a leaf the walk found good for the access
// that asked: its page (4 KiB, or a 2 MiB or 1 GiB superpage), its PPN, and the PTE bits a later access must be checked
// against (D, A, U, X, W, R). A Svnapot leaf is held as the one 4 KiB page
// that was walked, as Spike holds it: software that gives the pages of a
// 64 KiB range PTEs that disagree (which the spec leaves unspecified) then
// sees each page's own. A hit hands the core those bits, and the core
// checks them for the access in hand, at the privilege, SUM and MXR in
// force now; an access they do not allow walks again rather than faulting
// from here, so a fault is always the table's verdict as memory holds it,
// and a PTE software has just fixed (Svade's A and D, say) needs no
// SFENCE.VMA to be seen. Only leaves that passed are cached, never faults.
//
// There are no ASIDs and the G bit is not kept: SFENCE.VMA (whatever its
// operands) and every write to satp empty the whole TLB, as Spike empties
// its own. Replacement is round robin, except that a fill for a page
// already held replaces that entry, so one address never hits twice.

module tlb #(
    parameter int ENTRIES = 16
) (
    input  logic        clk,
    input  logic        rst,
    input  logic        flush,

    // Lookup, combinational. A non-canonical address (bits 63:39 not all
    // equal to bit 38) never hits, so it walks and page-faults.
    /* verilator lint_off UNUSEDSIGNAL */
    input  logic [63:0] va,         // the page offset (11:0) is not looked at
    /* verilator lint_on UNUSEDSIGNAL */
    output logic        hit,
    output logic [43:0] ppn,        // va's physical page
    output logic [5:0]  perm,       // the leaf's {D, A, U, X, W, R}

    // Fill from a walk that succeeded: the page's VPN, the level its leaf
    // was found at (2 for 1 GiB, 1 for 2 MiB, 0 for 4 KiB), the leaf's PPN
    // (for a superpage, as the PTE holds it), and its bits.
    input  logic        fill,
    input  logic [26:0] fill_vpn,
    input  logic [1:0]  fill_lvl,
    input  logic [43:0] fill_ppn,
    input  logic [5:0]  fill_perm
);

    localparam int IW = ENTRIES > 1 ? $clog2(ENTRIES) : 1;

    logic        valid [ENTRIES];
    logic [26:0] vpn   [ENTRIES];
    logic [1:0]  lvl   [ENTRIES];
    logic [43:0] pn    [ENTRIES];
    logic [5:0]  pm    [ENTRIES];
    logic [IW-1:0] next;

    // Whether an entry at level l holding page e covers the page v: the VPN
    // bits above its size. The entry's fields are arguments, not read from
    // the arrays by index inside the function: Vivado's synthesis got the
    // indexed form wrong (lookups missed entries that were there, so every
    // translated access walked again forever on the board).
    function automatic logic covers(logic [1:0] l, logic [26:0] e, logic [26:0] v);
        case (l)
            2'd2:    return e[26:18] == v[26:18];
            2'd1:    return e[26:9] == v[26:9];
            default: return e == v;
        endcase
    endfunction

    wire        canonical = va[63:38] == '0 || va[63:38] == '1;
    wire [26:0] va_vpn    = va[38:12];

    logic [IW-1:0] hit_idx;
    always_comb begin
        hit     = 1'b0;
        hit_idx = '0;
        for (int i = ENTRIES - 1; i >= 0; i--)
            if (valid[i] && covers(lvl[i], vpn[i], va_vpn)) begin
                hit     = canonical;
                hit_idx = IW'(i);
            end
    end

    // A superpage's low PPN bits come from the address.
    always_comb begin
        case (lvl[hit_idx])
            2'd2:    ppn = {pn[hit_idx][43:18], va[29:12]};
            2'd1:    ppn = {pn[hit_idx][43:9], va[20:12]};
            default: ppn = pn[hit_idx];
        endcase
        perm = pm[hit_idx];
    end

    // Where a fill goes: over an entry that already covers its page, else
    // the next in turn.
    logic          fill_old;
    logic [IW-1:0] fill_old_idx;
    always_comb begin
        fill_old     = 1'b0;
        fill_old_idx = '0;
        for (int i = ENTRIES - 1; i >= 0; i--)
            if (valid[i] && covers(lvl[i], vpn[i], fill_vpn)) begin
                fill_old     = 1'b1;
                fill_old_idx = IW'(i);
            end
    end
    wire [IW-1:0] slot = fill_old ? fill_old_idx : next;

    always_ff @(posedge clk) begin
        if (rst || flush) begin
            for (int i = 0; i < ENTRIES; i++) valid[i] <= 1'b0;
            next <= '0;
        end else if (fill) begin
            valid[slot] <= 1'b1;
            vpn[slot]   <= fill_vpn;
            lvl[slot]   <= fill_lvl;
            pn[slot]    <= fill_ppn;
            pm[slot]    <= fill_perm;
            if (!fill_old) next <= IW'((32'(next) + 1) % ENTRIES);
        end
    end

endmodule
