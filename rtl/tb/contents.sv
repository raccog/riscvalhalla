// Shows the viewer (viewer/) what the caches, the TLBs and the branch predictor hold, and
// counts what they were good for. It is bound into tb_top.sv by the Cargo feature `probe`.
//
// All of it is far too much to tell in every cycle, so this waits for `probe_show` to rise,
// which it does between cycles. So this is what a cycle leaves behind, while probe.sv has
// what is in the pipeline during one.
/* verilator lint_off BLKSEQ */  // the variables only carry values to the calls
module contents
  import riscv_pkg::*;
#(
    parameter int HARTS = 1,
    parameter int WAYS = 4,
    parameter int L2_SETS = 1024,
    parameter int L2_TLB_ENTRIES = 512
) (
    input logic clk,
    input logic rst,
    input logic show
);
  // In the order of the constants in src/rtl/contents.rs.
  typedef enum int {
    FETCHES,
    FETCH_MISSES,
    ACCESSES,
    ACCESS_MISSES,
    UPGRADES,
    WRITEBACKS,
    ITLB_FILLS,
    DTLB_FILLS,
    L2_TLB_HITS,
    WALKS,
    BRANCHES,
    BRANCHES_WRONG,
    JUMPS,
    JUMPS_WRONG,
    COUNTS
  } count_t;
  typedef enum int {
    L2_READS,
    L2_READ_MISSES,
    L2_READS_AHEAD,
    L2_WRITES,
    L2_COUNTS
  } l2_count_t;

  import "DPI-C" function void contents_counts(input int hart, input longint counts[14]);
  import "DPI-C" function void contents_l2_counts(input int sets, input longint counts[4]);

  // `cache` is 0 for instructions and 1 for data. `victim` is the way that goes next if all
  // are in use.
  import "DPI-C" function void contents_line(
      input int hart, input int cache, input int set, input int way, input int state,
      input bit victim, input longint addr, input longint data[8]);
  import "DPI-C" function void contents_l2_line(
      input int set, input int way, input bit valid, input bit dirty, input bit ahead,
      input bit victim, input longint addr);
  // `tlb` is 0 for instructions, 1 for data and 2 for the second level.
  import "DPI-C" function void contents_translation(
      input int hart, input int tlb, input int index, input bit valid, input bit g,
      input int level, input int may, input int asid, input longint va, input longint pa);
  // `addr` is as much as the entry knows of where the branch ends.
  import "DPI-C" function void contents_branch(
      input int hart, input int index, input bit valid, input int flow, input int addr,
      input longint target);
  // 16 counters in each call.
  import "DPI-C" function void contents_counters(
      input int hart, input int index, input int counters);
  import "DPI-C" function void contents_past(
      input int hart, input int history, input int return_top, input longint returns[8]);

  function automatic longint sign_extend(logic [38:0] va);
    return {{25{va[38]}}, va};
  endfunction

  // ------------------------------------------------------- the shared cache

  localparam int L2_TAG_LOW = 6 + $clog2(L2_SETS);
  longint l2_counts[4];

  always_ff @(posedge clk) begin
    if (memory.l2.up_req_ready && !memory.l2.up_req_we) l2_counts[L2_READS] <= l2_counts[L2_READS] + 1;
    if (memory.l2.u_read_miss && memory.l2.mem_req_ready)
      l2_counts[L2_READ_MISSES] <= l2_counts[L2_READ_MISSES] + 1;
    if (memory.l2.p_read && memory.l2.mem_req_ready)
      l2_counts[L2_READS_AHEAD] <= l2_counts[L2_READS_AHEAD] + 1;
    if (memory.l2.up_req_ready && memory.l2.up_req_we)
      l2_counts[L2_WRITES] <= l2_counts[L2_WRITES] + 1;
    if (rst) l2_counts <= '{default: 0};
  end

  always @(posedge show) contents_l2_counts(L2_SETS, l2_counts);

  for (genvar w = 0; w < WAYS; w++) begin : g_l2_way
    logic                   valid, dirty, ahead;
    logic [30:L2_TAG_LOW]   tag;
    always @(posedge show)
      for (int s = 0; s < L2_SETS; s++) begin
        {valid, dirty, ahead, tag} = memory.l2.g_way[w].tags.mem_q[s];
        contents_l2_line(s, w, valid, dirty, ahead, plru_victim(memory.l2.plru_q[s]) == 2'(w),
                         {CACHEABLE, tag, (L2_TAG_LOW - 6)'(s), 6'b0});
      end
  end

  // -------------------------------------------------------------- each core

  for (genvar h = 0; h < HARTS; h++) begin : g_contents
    longint counts[14];

    always_ff @(posedge clk) begin
      if (memory.g_hart[h].icache.resp_valid && memory.g_hart[h].icache.cacheable)
        counts[FETCHES] <= counts[FETCHES] + 1;
      if (memory.g_hart[h].icache.bus_grant && memory.g_hart[h].icache.cacheable)
        counts[FETCH_MISSES] <= counts[FETCH_MISSES] + 1;
      if (memory.g_hart[h].dcache.resp_valid && memory.g_hart[h].dcache.cacheable)
        counts[ACCESSES] <= counts[ACCESSES] + 1;
      if (memory.g_hart[h].dcache.bus_grant && memory.g_hart[h].dcache.cacheable) begin
        // To write to a line that is here, but shared, is no miss.
        if (memory.g_hart[h].dcache.bus_req.op == BUS_UPGRADE)
          counts[UPGRADES] <= counts[UPGRADES] + 1;
        else counts[ACCESS_MISSES] <= counts[ACCESS_MISSES] + 1;
        if (memory.g_hart[h].dcache.bus_req.evict) counts[WRITEBACKS] <= counts[WRITEBACKS] + 1;
      end

      if (g_hart[h].core.itlb_fill) counts[ITLB_FILLS] <= counts[ITLB_FILLS] + 1;
      if (g_hart[h].core.dtlb_fill) counts[DTLB_FILLS] <= counts[DTLB_FILLS] + 1;
      if (g_hart[h].core.ptw.walked) counts[WALKS] <= counts[WALKS] + 1;
      else if (g_hart[h].core.ptw.fill) counts[L2_TLB_HITS] <= counts[L2_TLB_HITS] + 1;

      if (g_hart[h].core.x_ends) begin
        if (g_hart[h].core.x_q.c.unit == UNIT_BRANCH) begin
          counts[BRANCHES] <= counts[BRANCHES] + 1;
          if (g_hart[h].core.x_mispredicted) counts[BRANCHES_WRONG] <= counts[BRANCHES_WRONG] + 1;
        end
        if (g_hart[h].core.x_q.c.unit inside {UNIT_JAL, UNIT_JALR}) begin
          counts[JUMPS] <= counts[JUMPS] + 1;
          if (g_hart[h].core.x_mispredicted) counts[JUMPS_WRONG] <= counts[JUMPS_WRONG] + 1;
        end
      end
      if (rst) counts <= '{default: 0};
    end

    always @(posedge show) contents_counts(h, counts);

    for (genvar w = 0; w < WAYS; w++) begin : g_way
      longint words[8];
      always @(posedge show)
        for (int s = 0; s < CACHE_SETS; s++) begin
          for (int i = 0; i < 8; i++)
            words[i] = memory.g_hart[h].icache.g_way[w].ram.mem_q[{6'(s), 3'(i)}];
          contents_line(h, 0, s, w, 32'(memory.g_hart[h].icache.g_way[w].present_q[s]),
                        plru_victim(memory.g_hart[h].icache.plru_q[s]) == 2'(w),
                        {CACHEABLE, memory.g_hart[h].icache.g_way[w].tag_q[s], 6'(s), 6'b0}, words);
          for (int i = 0; i < 8; i++)
            words[i] = memory.g_hart[h].dcache.g_data[w].ram.mem_q[{6'(s), 3'(i)}];
          contents_line(h, 1, s, w, 32'(memory.g_hart[h].dcache.g_way[w].line_q[s]),
                        plru_victim(memory.g_hart[h].dcache.plru_q[s]) == 2'(w),
                        {CACHEABLE, memory.g_hart[h].dcache.g_way[w].tag_q[s], 6'(s), 6'b0}, words);
        end
    end

    // As in l2tlb.sv.
    localparam int INDEX_BITS = $clog2(L2_TLB_ENTRIES);
    typedef struct packed {
      logic                   valid;
      logic                   g;
      logic [15:0]            asid;
      logic [26-INDEX_BITS:0] tag;
      logic [43:0]            ppn;
      permissions_t           may;
      logic                   mtag;
      logic                   io;
    } l2_tlb_entry_t;

    // As in btb.sv.
    typedef struct packed {
      logic        valid;
      logic [9:0]  tag;
      flow_t       flow;
      logic [1:0]  offset;
      logic [38:1] target;
    } btb_entry_t;

    /* verilator lint_off UNUSEDSIGNAL */
    l2_tlb_entry_t l2_entry;
    /* verilator lint_on UNUSEDSIGNAL */
    btb_entry_t    branch;
    logic [31:0]   counters;
    longint        returns[RETURNS];

    always @(posedge show) begin
      // These hold only the current address space, whose number they do not know.
      for (int i = 0; i < 16; i++) begin
        contents_translation(h, 0, i, g_hart[h].core.itlb.valid_q[i], 1'b0,
                             32'(g_hart[h].core.itlb.pages_q[i][45:44]),
                             32'(g_hart[h].core.itlb.tags_q[i].may),
                             32'(g_hart[h].core.satp_asid),
                             sign_extend({g_hart[h].core.itlb.tags_q[i].vpn, 12'b0}),
                             {8'b0, g_hart[h].core.itlb.pages_q[i][43:0], 12'b0});
        contents_translation(h, 1, i, g_hart[h].core.dtlb.valid_q[i], 1'b0,
                             32'(g_hart[h].core.dtlb.pages_q[i][45:44]),
                             32'(g_hart[h].core.dtlb.tags_q[i].may),
                             32'(g_hart[h].core.satp_asid),
                             sign_extend({g_hart[h].core.dtlb.tags_q[i].vpn, 12'b0}),
                             {8'b0, g_hart[h].core.dtlb.pages_q[i][43:0], 12'b0});
      end
      for (int i = 0; i < L2_TLB_ENTRIES; i++) begin
        l2_entry = g_hart[h].core.ptw.l2tlb.ram.mem_q[i];
        // While it is being cleared nothing in it is used.
        contents_translation(h, 2, i, l2_entry.valid && !g_hart[h].core.ptw.l2tlb.clearing_q,
                             l2_entry.g, 0, 32'(l2_entry.may), 32'(l2_entry.asid),
                             sign_extend({l2_entry.tag, INDEX_BITS'(i), 12'b0}),
                             {8'b0, l2_entry.ppn, 12'b0});
      end

      for (int i = 0; i < 512; i++) begin
        branch = g_hart[h].core.frontend.btb.entries[i];
        contents_branch(h, i, branch.valid, 32'(branch.flow),
                        {10'b0, branch.tag, 9'(i), branch.offset, 1'b0},
                        sign_extend({branch.target, 1'b0}));
      end
      for (int i = 0; i < 2 ** COUNT_BITS; i += 16) begin
        for (int j = 0; j < 16; j++) counters[2*j+:2] = g_hart[h].core.frontend.btb.counts[i+j];
        contents_counters(h, i, counters);
      end
      for (int i = 0; i < RETURNS; i++)
        returns[i] = sign_extend({g_hart[h].core.frontend.returns_q[i], 1'b0});
      contents_past(h, 32'(g_hart[h].core.frontend.past_q.history),
                    32'(g_hart[h].core.frontend.past_q.return_top), returns);
    end
  end
endmodule
/* verilator lint_on BLKSEQ */

bind tb_top contents #(
    .HARTS(HARTS),
    .WAYS(WAYS),
    .L2_SETS(L2_SETS),
    .L2_TLB_ENTRIES(L2_TLB_ENTRIES)
) contents (.clk, .rst, .show(probe_show));
