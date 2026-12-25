// The Sv39 page-table walker that fills both TLBs. A page whose A bit, or for a
// store D bit, is clear faults (Svade); the walker never writes.
//
// It looks in the second-level TLB (l2tlb.sv) first. An entry there that forbids the access
// may be out of date, as in tlb.sv, and gives way to a walk.
//
// Walks for fetches are speculative, which the ISA allows: they read only what
// valid page tables point to.
module ptw
  import riscv_pkg::*;
#(
    parameter int L2_ENTRIES = 512
) (
    input logic clk,
    input logic rst,

    input logic [15:0] asid,  // satp, sstatus
    input logic [43:0] root,
    input logic        sum,
    input logic        mxr,
    input logic        pbmte,
    input logic        zimt,  // leaves may have MTAG

    // Requests, held until `fill` or `fault`. Data goes first.
    input logic         data_req,
    input access_t      data_access,
    input priv_t        data_priv,
    input logic [38:12] data_vpn,
    input logic         fetch_req,
    input priv_t        fetch_priv,
    input logic [38:12] fetch_vpn,

    // One cycle, for the TLB or requester concerned.
    output logic       data_fill,
    output logic       data_fault,
    output logic       fetch_fill,
    output logic       fetch_fault,
    output logic       fault_pte,  // the page table could not be read: an access fault
    output tlb_entry_t fill_entry,

    // The fetch asking has gone elsewhere: its fault must not reach the next.
    input logic fetch_cancel,
    // The page tables or address space have changed: forget what has been read.
    input logic abort,
    // SFENCE.VMA, for the second-level TLB. `abort` comes with it.
    input logic         fence,
    input logic         fence_by_va,
    input logic [38:12] fence_va,

    output logic        mem_valid,
    output logic [63:0] mem_addr,
    input  logic        mem_accept,
    input  logic        mem_resp,
    input  logic [63:0] mem_rdata,
    input  logic        mem_err
);
  typedef enum logic [2:0] {
    IDLE,
    LOOKUP,
    FOUND,
    REQUEST,
    WAIT,
    CHECK
  } state_t;

  state_t       state_q;
  logic         for_fetch_q, cancelled_q, aborted_q, err_q;
  access_t      access_q;
  priv_t        priv_q;
  logic [38:12] vpn_q;
  logic [1:0]   level_q;
  logic [43:0]  table_q;  // page number of the table being read
  /* verilator lint_off UNUSEDSIGNAL */  // bits 9:8 are for software
  logic [63:0]  pte_q;
  /* verilator lint_on UNUSEDSIGNAL */

  logic [8:0] index;
  always_comb begin
    unique case (level_q)
      2'd2:    index = vpn_q[38:30];
      2'd1:    index = vpn_q[29:21];
      default: index = vpn_q[20:12];
    endcase
  end

  assign mem_valid = state_q == REQUEST;
  assign mem_addr  = {8'b0, table_q, index, 3'b000};

  leaf_t pte;
  logic  is_leaf, bad, napot;

  // One of the 16 PTEs of a 64 KiB page (Svnapot). It makes an entry for its own 4 KiB.
  assign napot = pte_q[63];

  assign pte = '{
      level: level_q,
      ppn: {pte_q[53:14], napot ? vpn_q[15:12] : pte_q[13:10]},
      may: '{d: pte_q[7], u: pte_q[4], x: pte_q[3], w: pte_q[2], r: pte_q[1]},
      mtag: pte_q[58],
      io: pte_q[62:61] == 2'b10
  };
  assign is_leaf = pte.may.r || pte.may.x;

  always_comb begin
    // Not valid, writable but not readable, or using a reserved bit.
    bad = err_q || !pte_q[0] || (pte.may.w && !pte.may.r)
        || {pte_q[60:59], pte_q[57:54]} != '0 || (pte_q[58] && !zimt);
    if (is_leaf) begin
      // Svpbmt's memory types make no difference to a core that makes its accesses one
      // at a time, and whose devices are never cached.
      if (pte_q[62:61] != '0 && (!pbmte || pte_q[62:61] == 2'b11)) bad = 1'b1;
      if (napot && (level_q != 2'd0 || pte_q[13:10] != 4'b1000)) bad = 1'b1;
      if (level_q != 2'd0 && pte.ppn[8:0] != '0) bad = 1'b1;
      if (level_q == 2'd2 && pte.ppn[17:9] != '0) bad = 1'b1;
      if (!permits(pte.may, access_q, priv_q, sum, mxr) || !pte_q[6]) bad = 1'b1;
    end else begin
      // These, D, A and U are reserved in a pointer to the next table.
      if (level_q == 2'd0 || pte_q[63:61] != '0 || pte_q[58] || pte_q[7:6] != '0 || pte_q[4]) bad = 1'b1;
    end
  end

  // `abort` comes from an instruction in commit, which is empty during a walk for
  // data. Keep it out of `data_fault`, which would lead it from the end of commit
  // back to the memory stage, late in the cycle.
  logic  fill, walked, fault, l2_found, l2_g, l2_usable;
  leaf_t l2_leaf;
  assign l2_usable   = l2_found && permits(l2_leaf.may, access_q, priv_q, sum, mxr);
  assign walked      = state_q == CHECK && !bad && is_leaf;
  assign fill        = walked || (state_q == FOUND && l2_usable);
  assign fault       = state_q == CHECK && bad;
  assign data_fill   = fill && !for_fetch_q;
  assign fetch_fill  = fill && for_fetch_q && !abort;
  assign data_fault  = fault && !for_fetch_q;
  assign fetch_fault = fault && for_fetch_q && !cancelled_q && !abort;
  assign fault_pte   = err_q;

  tlb_entry_t walk_entry;
  assign walk_entry = '{asid: asid, g: pte_q[5], vpn: vpn_q, leaf: pte};
  assign fill_entry = state_q == FOUND
      ? '{asid: asid, g: l2_g, vpn: vpn_q, leaf: l2_leaf} : walk_entry;

  l2tlb #(
      .ENTRIES(L2_ENTRIES)
  ) l2tlb (
      .clk,
      .rst,
      .vpn(vpn_q),
      .asid,
      .found(l2_found),
      .leaf(l2_leaf),
      .g(l2_g),
      .fill(walked && !aborted_q && !abort),
      .fill_entry(walk_entry),
      .fence,
      .fence_by_va,
      .fence_va
  );

  always_ff @(posedge clk) begin
    if (rst) state_q <= IDLE;
    else
      unique case (state_q)
        IDLE:
        if (!abort && (data_req || (fetch_req && !fetch_cancel))) state_q <= LOOKUP;
        LOOKUP: state_q <= abort ? IDLE : FOUND;
        FOUND: state_q <= l2_usable || abort ? IDLE : REQUEST;
        REQUEST:
        if (mem_accept) state_q <= WAIT;
        else if (abort) state_q <= IDLE;
        WAIT: if (mem_resp) state_q <= aborted_q || abort ? IDLE : CHECK;
        CHECK: state_q <= bad || is_leaf || abort ? IDLE : REQUEST;
      endcase

    if (state_q == IDLE) begin
      for_fetch_q <= !data_req;
      access_q    <= data_req ? data_access : ACCESS_FETCH;
      priv_q      <= data_req ? data_priv : fetch_priv;
      vpn_q       <= data_req ? data_vpn : fetch_vpn;
      level_q     <= 2'd2;
      table_q     <= root;
      cancelled_q <= 1'b0;
      aborted_q   <= 1'b0;
    end else begin
      if (fetch_cancel) cancelled_q <= 1'b1;
      if (abort) aborted_q <= 1'b1;
    end
    if (state_q == CHECK) begin
      level_q <= level_q - 2'd1;
      table_q <= pte.ppn;
    end
    if (mem_resp) begin
      pte_q <= mem_rdata;
      err_q <= mem_err;
    end
  end
endmodule
