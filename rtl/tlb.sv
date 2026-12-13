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
// H: an entry is HS-mode's (or U-mode's) or a guest's (virt), and a lookup
// hits only an entry of its own kind. A guest's entry maps the guest
// virtual page straight to the host physical page, always as a 4 KiB page,
// and keeps both stages' leaf bits: VS-stage's (perm) and G-stage's
// (gperm). Whether either stage was on (vsatp's and hgatp's modes) is not
// kept: writing either empties the TLB.
//
// There are no ASIDs or VMIDs and the G bit is not kept: SFENCE.VMA and
// the HFENCEs (whatever their operands) and every write to satp, vsatp or
// hgatp empty the whole TLB, as Spike empties its own. Replacement is round robin, except that a fill for a page
// already held replaces that entry, so one address never hits twice.

module tlb #(
    parameter int ENTRIES = 16
) (
    input  logic        clk,
    input  logic        rst,
    input  logic        flush,

    // Lookup, combinational. A non-canonical address (bits 63:39 not all
    // equal to bit 38) never hits, so it walks and page-faults; nor, for a
    // guest whose VS-stage is Bare (zext), does one past the 41 bits of a
    // guest physical address.
    /* verilator lint_off UNUSEDSIGNAL */
    input  logic [63:0] va,         // the page offset (11:0) is not looked at
    /* verilator lint_on UNUSEDSIGNAL */
    input  logic        virt,
    input  logic        zext,
    output logic        hit,
    output logic [43:0] ppn,        // va's physical page
    output logic [5:0]  perm,       // the leaf's {D, A, U, X, W, R}
    output logic [5:0]  gperm,      // ... and, for a guest, G-stage's leaf's
    output logic        mtag,       // Zimt: first-stage leaf's MTAG bit (PTE[58])

    // Fill from a walk that succeeded: the page's VPN, the level its leaf
    // was found at (2 for 1 GiB, 1 for 2 MiB, 0 for 4 KiB), the leaf's PPN
    // (for a superpage, as the PTE holds it), and its bits.
    input  logic        fill,
    input  logic        fill_virt,
    input  logic [28:0] fill_vpn,
    input  logic [1:0]  fill_lvl,
    input  logic [43:0] fill_ppn,
    input  logic [5:0]  fill_perm,
    input  logic [5:0]  fill_gperm,
    input  logic        fill_mtag
);

    localparam int IW = ENTRIES > 1 ? $clog2(ENTRIES) : 1;

    logic        valid [ENTRIES];
    logic        gst   [ENTRIES];   // a guest's
    logic [28:0] vpn   [ENTRIES];   // VA bits 40:12 (for a guest with VS Bare, all of a GPA's)
    logic [1:0]  lvl   [ENTRIES];
    logic [43:0] pn    [ENTRIES];
    logic [5:0]  pm    [ENTRIES];
    logic [5:0]  gpm   [ENTRIES];
    logic        mt    [ENTRIES];
    logic [IW-1:0] next;

    // Whether an entry (its kind, VPN and level) covers the page v: the
    // VPN bits above its size. The entry's fields are arguments, not read
    // from the arrays by index inside the function: Vivado's synthesis got
    // the indexed form wrong (lookups missed entries that were there, so
    // every translated access walked again forever on the board).
    function automatic logic covers(logic eg, logic [28:0] ev, logic [1:0] el, logic g, logic [28:0] v);
        if (eg != g) return 1'b0;
        case (el)
            2'd2:    return ev[28:18] == v[28:18];
            2'd1:    return ev[28:9] == v[28:9];
            default: return ev == v;
        endcase
    endfunction

    wire        canonical = zext ? va[63:41] == '0 : va[63:38] == '0 || va[63:38] == '1;
    wire [28:0] va_vpn    = va[40:12];

    logic [IW-1:0] hit_idx;
    always_comb begin
        hit     = 1'b0;
        hit_idx = '0;
        for (int i = ENTRIES - 1; i >= 0; i--)
            if (valid[i] && covers(gst[i], vpn[i], lvl[i], virt, va_vpn)) begin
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
        perm  = pm[hit_idx];
        gperm = gpm[hit_idx];
        mtag  = mt[hit_idx];
    end

    // Where a fill goes: over an entry that already covers its page, else
    // the next in turn.
    logic          fill_old;
    logic [IW-1:0] fill_old_idx;
    always_comb begin
        fill_old     = 1'b0;
        fill_old_idx = '0;
        for (int i = ENTRIES - 1; i >= 0; i--)
            if (valid[i] && covers(gst[i], vpn[i], lvl[i], fill_virt, fill_vpn)) begin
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
            gst[slot]   <= fill_virt;
            gpm[slot]   <= fill_gperm;
            vpn[slot]   <= fill_vpn;
            lvl[slot]   <= fill_lvl;
            pn[slot]    <= fill_ppn;
            pm[slot]    <= fill_perm;
            mt[slot]    <= fill_mtag;
            if (!fill_old) next <= IW'((32'(next) + 1) % ENTRIES);
        end
    end

endmodule
