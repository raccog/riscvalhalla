// Sv39 address translation: a TLB, and the page-table walker that fills it.
//
// The core holds `req` and the request until the cycle in which `done` is high.
// A TLB hit answers in the same cycle. A page whose A bit, or for a store D
// bit, is clear faults (Svade); the walker never writes.
module mmu
  import riscv_pkg::*;
#(
    parameter int ENTRIES = 16
) (
    input logic clk,
    input logic rst,

    input logic        sv39,  // satp, sstatus
    input logic [15:0] asid,
    input logic [43:0] root,
    input logic        sum,
    input logic        mxr,

    input  logic        req,
    input  access_t     access,
    input  priv_t       priv,
    input  logic [63:3] va,
    output logic        done,
    output logic        fault,
    output logic        fault_pte,  // the page table could not be read: an access fault
    output logic [63:3] pa,

    // SFENCE.VMA, for one address, one address space, both or neither.
    input logic        fence,
    input logic        fence_by_va,
    input logic [38:12] fence_va,
    input logic        fence_by_asid,
    input logic [15:0] fence_asid,

    // Reads of page-table entries, by the rules of the core's data bus.
    output logic        ptw_valid,
    output logic [63:0] ptw_addr,
    input  logic        ptw_ready,
    /* verilator lint_off UNUSEDSIGNAL */  // bits 9:8 are for software
    input  logic [63:0] ptw_rdata,
    /* verilator lint_on UNUSEDSIGNAL */
    input  logic        ptw_err
);
  typedef struct packed {
    logic [1:0]  level;  // 0 for a 4 KiB page, 1 for 2 MiB, 2 for 1 GiB
    logic [43:0] ppn;
    logic        d, u, x, w, r;
  } leaf_t;

  typedef struct packed {
    logic [15:0] asid;
    logic        g;
    logic [26:0] vpn;
    leaf_t       leaf;
  } entry_t;

  typedef enum logic [1:0] {
    IDLE,
    WALK,
    FAULT
  } state_t;

  localparam int INDEX_BITS = $clog2(ENTRIES);

  entry_t             entries_q[ENTRIES];
  logic [ENTRIES-1:0] valid_q;
  logic [INDEX_BITS-1:0] victim_q;

  state_t      state_q;
  logic [1:0]  level_q;
  logic [43:0] table_q;  // page number of the table being read
  logic        fault_pte_q;

  // ------------------------------------------------------------- lookup

  logic [26:0] vpn;
  assign vpn = va[38:12];

  logic [ENTRIES-1:0]    match, fence_match;
  logic [INDEX_BITS-1:0] match_index;
  leaf_t                 found;

  for (genvar i = 0; i < ENTRIES; i++) begin : g_match
    logic [26:0] mask;
    assign mask = {
      9'h1ff, {9{entries_q[i].leaf.level != 2'd2}}, {9{entries_q[i].leaf.level == 2'd0}}
    };
    assign match[i] = valid_q[i]
        && ((entries_q[i].vpn ^ vpn) & mask) == '0
        && (entries_q[i].g || entries_q[i].asid == asid);
    assign fence_match[i] = (!fence_by_va || ((entries_q[i].vpn ^ fence_va) & mask) == '0)
        && (!fence_by_asid || (!entries_q[i].g && entries_q[i].asid == fence_asid));
  end

  // Software that turns pages into a superpage may leave both here for a while.
  // Either will do, but only one.
  always_comb begin
    match_index = '0;
    for (int i = 0; i < ENTRIES; i++) if (match[i]) match_index = INDEX_BITS'(i);
  end
  assign found = entries_q[match_index].leaf;

  // --------------------------------------------------------- permissions

  // A leaf's permissions are checked both on a hit and at the end of a walk.
  leaf_t pte;
  logic  permitted, d, u, x, w, r;

  assign {d, u, x, w, r} = state_q == WALK
      ? {pte.d, pte.u, pte.x, pte.w, pte.r} : {found.d, found.u, found.x, found.w, found.r};

  always_comb begin
    unique case (access)
      ACCESS_FETCH: permitted = x;
      ACCESS_LOAD:  permitted = r || (mxr && x);
      default:      permitted = w && d;
    endcase
    if (priv == PRIV_U) permitted &= u;
    else if (u) permitted &= sum && access != ACCESS_FETCH;
  end

  // -------------------------------------------------------------- answer

  logic bypass, canonical, hit;
  assign bypass    = !sv39 || priv == PRIV_M;
  assign canonical = va[63:39] == {25{va[38]}};
  // An entry that forbids the access may be out of date, so it is a miss.
  assign hit       = state_q == IDLE && match != '0 && permitted;

  assign done      = req && (bypass || !canonical || hit || state_q == FAULT);
  assign fault     = !bypass && (!canonical || state_q == FAULT);
  assign fault_pte = canonical && fault_pte_q;

  always_comb begin
    pa = {8'b0, found.ppn, va[11:3]};
    if (found.level != 2'd0) pa[20:12] = va[20:12];
    if (found.level == 2'd2) pa[29:21] = va[29:21];
    if (bypass) pa = va[63:3];
  end

  // ---------------------------------------------------------------- walk

  logic [8:0] walk_index;
  logic       pte_leaf, pte_bad;

  always_comb begin
    unique case (level_q)
      2'd2:    walk_index = vpn[26:18];
      2'd1:    walk_index = vpn[17:9];
      default: walk_index = vpn[8:0];
    endcase
  end

  assign ptw_valid = state_q == WALK;
  assign ptw_addr  = {8'b0, table_q, walk_index, 3'b000};

  assign pte = '{
      level: level_q,
      ppn: ptw_rdata[53:10],
      d: ptw_rdata[7],
      u: ptw_rdata[4],
      x: ptw_rdata[3],
      w: ptw_rdata[2],
      r: ptw_rdata[1]
  };
  assign pte_leaf = pte.r || pte.x;

  always_comb begin
    // Not valid, writable but not readable, or using a reserved bit, which N
    // and PBMT are without Svnapot and Svpbmt.
    pte_bad = !ptw_rdata[0] || (pte.w && !pte.r) || ptw_rdata[63:54] != '0;
    if (pte_leaf) begin
      if (level_q != 2'd0 && pte.ppn[8:0] != '0) pte_bad = 1'b1;
      if (level_q == 2'd2 && pte.ppn[17:9] != '0) pte_bad = 1'b1;
      if (!permitted || !ptw_rdata[6]) pte_bad = 1'b1;
    end else begin
      // D, A and U are reserved in a pointer to the next table.
      if (level_q == 2'd0 || ptw_rdata[7:6] != '0 || ptw_rdata[4]) pte_bad = 1'b1;
    end
  end

  logic                  fill;
  logic [INDEX_BITS-1:0] fill_index;
  assign fill       = state_q == WALK && ptw_ready && !ptw_err && !pte_bad && pte_leaf;
  assign fill_index = match != '0 ? match_index : victim_q;

  always_ff @(posedge clk) begin
    if (rst) begin
      state_q  <= IDLE;
      valid_q  <= '0;
      victim_q <= '0;
    end else begin
      unique case (state_q)
        IDLE: if (req && !done) state_q <= WALK;
        WALK:
        if (ptw_ready) begin
          if (ptw_err || pte_bad) state_q <= FAULT;
          else if (pte_leaf) state_q <= IDLE;
        end
        default: state_q <= IDLE;
      endcase

      if (fence) valid_q <= valid_q & ~fence_match;
      if (fill) begin
        valid_q[fill_index] <= 1'b1;
        if (match == '0) victim_q <= victim_q + 1'b1;
      end
    end

    if (state_q == IDLE) begin
      level_q     <= 2'd2;
      table_q     <= root;
      fault_pte_q <= 1'b0;
    end else if (ptw_valid && ptw_ready) begin
      level_q     <= level_q - 2'd1;
      table_q     <= pte.ppn;
      fault_pte_q <= ptw_err;
    end
    if (fill) entries_q[fill_index] <= '{asid: asid, g: ptw_rdata[5], vpn: vpn, leaf: pte};
  end
endmodule
