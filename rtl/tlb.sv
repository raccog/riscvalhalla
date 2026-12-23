// A fully associative TLB for Sv39 pages of all sizes. It answers in the cycle it
// is asked. On a miss the core has the walker (ptw.sv) fill it, and asks again.
module tlb
  import riscv_pkg::*;
#(
    parameter int ENTRIES = 16
) (
    input logic clk,
    input logic rst,

    input logic        sv39,  // satp, sstatus
    input logic [15:0] asid,
    input logic        sum,
    input logic        mxr,

    input  logic        req,
    input  access_t     access,
    input  priv_t       priv,
    input  logic [63:3] va,
    output logic        hit,    // `pa` is valid, and the access allowed
    output logic        miss,   // needs a walk
    output logic        fault,  // a page fault that needs no walk
    output logic [63:3] pa,

    input logic       fill,
    input tlb_entry_t fill_entry,

    // SFENCE.VMA, for one address, one address space, both or neither.
    input logic         fence,
    input logic         fence_by_va,
    input logic [38:12] fence_va,
    input logic         fence_by_asid,
    input logic [15:0]  fence_asid
);
  localparam int INDEX_BITS = $clog2(ENTRIES);

  tlb_entry_t            entries_q[ENTRIES];
  logic [ENTRIES-1:0]    valid_q, match, usable, fence_match;
  logic [INDEX_BITS-1:0] victim_q, match_index;
  /* verilator lint_off UNUSEDSIGNAL */  // `usable` has seen to `may`
  leaf_t                 found;
  /* verilator lint_on UNUSEDSIGNAL */

  for (genvar i = 0; i < ENTRIES; i++) begin : g_match
    logic [26:0] mask;
    assign mask = {
      9'h1ff, {9{entries_q[i].leaf.level != 2'd2}}, {9{entries_q[i].leaf.level == 2'd0}}
    };
    assign match[i] = valid_q[i]
        && ((entries_q[i].vpn ^ va[38:12]) & mask) == '0
        && (entries_q[i].g || entries_q[i].asid == asid);
    // An entry that forbids the access may be out of date, so it is a miss. This is
    // asked of every entry because there is no time to pick one first.
    assign usable[i] = match[i] && permits(entries_q[i].leaf.may, access, priv, sum, mxr);
    assign fence_match[i] = (!fence_by_va || ((entries_q[i].vpn ^ fence_va) & mask) == '0)
        && (!fence_by_asid || (!entries_q[i].g && entries_q[i].asid == fence_asid));
  end

  // Software that turns pages into a superpage may leave both here for a while.
  // Either will do, but only one.
  always_comb begin
    match_index = '0;
    for (int i = 0; i < ENTRIES; i++) if (usable[i]) match_index = INDEX_BITS'(i);
  end
  assign found = entries_q[match_index].leaf;

  logic bypass, canonical;
  assign bypass    = !sv39 || priv == PRIV_M;
  assign canonical = va[63:39] == {25{va[38]}};

  assign hit   = req && (bypass || (canonical && usable != '0));
  assign miss  = req && !bypass && canonical && usable == '0;
  assign fault = req && !bypass && !canonical;

  always_comb begin
    pa = {8'b0, found.ppn, va[11:3]};
    if (found.level != 2'd0) pa[20:12] = va[20:12];
    if (found.level == 2'd2) pa[29:21] = va[29:21];
    if (bypass) pa = va;
  end

  always_ff @(posedge clk) begin
    if (rst) begin
      valid_q  <= '0;
      victim_q <= '0;
    end else begin
      // The entry a miss found was no use, and the walk brings another.
      if (miss) valid_q <= valid_q & ~match;
      if (fill) begin
        valid_q[victim_q] <= 1'b1;
        victim_q          <= victim_q + 1'b1;
      end
      if (fence) valid_q <= valid_q & ~fence_match;
    end
    if (fill) entries_q[victim_q] <= fill_entry;
  end
endmodule
