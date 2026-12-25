// A fully associative TLB for Sv39 pages of all sizes. It answers in the cycle it
// is asked. On a miss the core has the walker (ptw.sv) fill it, and asks again.
//
// It holds translations of the current address space only. The core empties it whenever
// that may change, as the second-level TLB behind the walker, which knows of others, brings
// back in a few cycles what is still wanted. So entries need no ASID, which would have to be
// compared in each.
module tlb
  import riscv_pkg::*;
#(
    parameter int ENTRIES = 16
) (
    input logic clk,
    input logic rst,

    input logic sv39,  // satp, sstatus
    input logic sum,
    input logic mxr,

    input  logic        req,
    input  access_t     access,
    input  priv_t       priv,
    input  logic [63:3] va,
    output logic        hit,    // `pa` is valid, and the access allowed
    output logic        miss,   // needs a walk
    output logic        fault,  // a page fault that needs no walk
    output logic [63:3] pa,
    output logic        mtag,   // of the page, or 0 without paging
    output logic        io,

    input logic        fill,
    input logic [38:12] fill_vpn,
    input leaf_t       fill_leaf,

    // Forget everything, or what translates `va`.
    input logic flush,
    input logic flush_va
);
  localparam int INDEX_BITS = $clog2(ENTRIES);

  // What every entry is asked for at once is in registers. The rest is only read from the
  // entry that is found, and so can be in LUT RAM.
  typedef struct packed {
    logic [26:0]  vpn;
    logic         below_1g;  // the page is smaller than that
    logic         below_2m;
    permissions_t may;
  } tag_t;

  tag_t                  tags_q[ENTRIES];
  (* ram_style = "distributed" *)logic [47:0] pages_q[ENTRIES];
  logic [ENTRIES-1:0]    valid_q, match, usable;
  logic [INDEX_BITS-1:0] victim_q, match_index;
  logic [1:0]            level;
  logic [43:0]           ppn;

  for (genvar i = 0; i < ENTRIES; i++) begin : g_match
    logic [26:0] mask;
    assign mask = {9'h1ff, {9{tags_q[i].below_1g}}, {9{tags_q[i].below_2m}}};
    assign match[i] = valid_q[i] && ((tags_q[i].vpn ^ va[38:12]) & mask) == '0;
    // An entry that forbids the access may be out of date, so it is a miss. This is
    // asked of every entry because there is no time to pick one first.
    assign usable[i] = match[i] && permits(tags_q[i].may, access, priv, sum, mxr);
  end

  // Software that turns pages into a superpage may leave both here for a while.
  // Either will do, but only one.
  always_comb begin
    match_index = '0;
    for (int i = 0; i < ENTRIES; i++) if (usable[i]) match_index = INDEX_BITS'(i);
  end
  logic page_mtag, page_io;
  assign {page_mtag, page_io, level, ppn} = pages_q[match_index];

  logic bypass, canonical;
  assign bypass    = !sv39 || priv == PRIV_M;
  assign canonical = va[63:39] == {25{va[38]}};

  assign hit   = req && (bypass || (canonical && usable != '0));
  assign miss  = req && !bypass && canonical && usable == '0;
  assign fault = req && !bypass && !canonical;
  assign mtag  = page_mtag && !bypass;
  assign io    = page_io && !bypass;

  always_comb begin
    pa = {8'b0, ppn, va[11:3]};
    if (level != 2'd0) pa[20:12] = va[20:12];
    if (level == 2'd2) pa[29:21] = va[29:21];
    if (bypass) pa = va;
  end

  always_ff @(posedge clk) begin
    if (rst) begin
      valid_q  <= '0;
      victim_q <= '0;
    end else begin
      // The entry a miss found was no use, and the walk brings another.
      if (miss || flush_va) valid_q <= valid_q & ~match;
      if (fill) begin
        valid_q[victim_q] <= 1'b1;
        victim_q          <= victim_q + 1'b1;
      end
      if (flush) valid_q <= '0;
    end
  end

  always_ff @(posedge clk)
    if (fill) begin
      tags_q[victim_q] <= '{
          vpn: fill_vpn,
          below_1g: fill_leaf.level != 2'd2,
          below_2m: fill_leaf.level == 2'd0,
          may: fill_leaf.may
      };
      pages_q[victim_q] <= {fill_leaf.mtag, fill_leaf.io, fill_leaf.level, fill_leaf.ppn};
    end
endmodule
