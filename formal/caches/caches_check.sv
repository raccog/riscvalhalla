// The rules that the coherent caches must keep, for a model checker, or for random
// simulation (sim.cpp). Every input is arbitrary in every cycle; what is made of them here
// is anything that cores may do by the rules in core.sv, and nothing else.
//
// One bit of memory is watched. Which one is an input too, taken during reset, so what holds
// for it holds for all. An output of `bad` that rises is a rule broken.
module caches_check
  import riscv_pkg::*;
#(
    parameter int HARTS = 2,
    parameter int WAYS = 4,
    // Watches the bit BIT of the doubleword WORD in the set SET, instead of one that the
    // inputs name. The line's tag is still an input.
    parameter bit FIXED = 1'b0,
    parameter int SET = 0,
    parameter int WORD = 0,
    parameter int BIT = 0
) (
    input logic clk,
    input logic rst,

    input logic [30:3] in_watch,
    input logic [5:0]  in_watch_bit,
    input logic        in_exists,   // whether there is memory at the line watched
    input logic        in_initial,  // the bit

    input logic     [HARTS-1:0]       in_valid,
    input logic     [HARTS-1:0]       in_we,
    input dmem_op_t [HARTS-1:0]       in_op,
    input logic     [HARTS-1:0][63:3] in_addr,
    input logic     [HARTS-1:0][7:0]  in_be,
    input logic     [HARTS-1:0][63:0] in_wdata,
    input logic     [HARTS-1:0]       in_fetch_valid,
    input logic     [HARTS-1:0][63:3] in_fetch_addr,
    input logic     [HARTS-1:0]       in_fence_i,

    input logic        in_mem_ready,
    input logic        in_mem_rvalid,
    input logic        in_mem_wready,
    input logic        in_mem_rerr,
    input logic [63:0] in_mem_data,
    input logic        in_io_ready,
    input logic        in_io_valid,
    input logic        in_io_err,
    input logic [63:0] in_io_data,

    output logic [9:0] bad,
    output logic [31:0] lemma,  // 0 if one of the facts below that help the proof is wrong
    output logic       consistent,  // see `evicts_own` below
    output logic [7:0] reached  // what must be possible, or the rules would say nothing
);
  // ---------------------------------------------------------- what is watched

  logic [30:3] watch_q, watch_new;
  logic [5:0]  watch_bit_q;
  logic        exists_q;
  logic        latest_q;  // the bit as the last write by any core left it

  assign watch_new = FIXED ? {in_watch[30:12], 6'(SET), 3'(WORD)} : in_watch;

  logic [30:12] watch_tag_q;
  always_ff @(posedge clk)
    if (rst) begin
      watch_tag_q <= in_watch[30:12];
      exists_q    <= in_exists;
    end

  if (FIXED) begin : g_fixed
    assign watch_q     = {watch_tag_q, 6'(SET), 3'(WORD)};
    assign watch_bit_q = 6'(BIT);
  end else begin : g_any
    logic [11:3] low_q;
    always_ff @(posedge clk) if (rst) {low_q, watch_bit_q} <= {in_watch[11:3], in_watch_bit};
    assign watch_q = {watch_tag_q, low_q};
  end

  // --------------------------------------------------------------- the cores

  logic     [HARTS-1:0]       d_valid, d_ready, d_we, d_resp, d_err, d_sc_fail;
  dmem_op_t [HARTS-1:0]       d_op;
  logic     [HARTS-1:0][63:0] d_addr, d_rdata;
  logic     [HARTS-1:0][7:0]  d_be;
  logic     [HARTS-1:0]       i_ready, i_resp, i_err;
  logic     [HARTS-1:0][63:0] i_addr, i_rdata;

  logic     [HARTS-1:0]       busy_q, we_q, amo_q, reserved_q;
  dmem_op_t [HARTS-1:0]       op_q;
  logic     [HARTS-1:0][63:3] addr_q, reserved_addr_q;
  logic     [HARTS-1:0][7:0]  be_q;
  logic     [HARTS-1:0]       wbit_q;

  // What an answer in this cycle means.
  logic [HARTS-1:0] on_line, on_word, writes_line, writes_bit, reads_bit;

  for (genvar h = 0; h < HARTS; h++) begin : g_core
    logic amo_read_answered;
    assign amo_read_answered = d_resp[h] && op_q[h] == DMEM_AMO && !we_q[h] && !d_err[h];

    always_comb begin
      d_valid[h] = in_valid[h] && (!busy_q[h] || d_resp[h]) && !amo_read_answered;
      d_op[h]    = in_op[h];
      d_addr[h]  = {in_addr[h], 3'b0};
      d_be[h]    = in_be[h];
      unique case (in_op[h])
        DMEM_PLAIN: d_we[h] = in_we[h];
        DMEM_LR:    d_we[h] = 1'b0;
        DMEM_SC: begin
          d_we[h] = 1'b1;
          // The core sends an SC from its commit stage, so when an LR has left that.
          if (!reserved_q[h] || reserved_addr_q[h] != in_addr[h]
              || (d_resp[h] && op_q[h] inside {DMEM_LR, DMEM_SC})) d_be[h] = '0;
        end
        DMEM_AMO:   d_we[h] = 1'b0;
      endcase
      // The write of an AMO is the next access after its read.
      if (amo_q[h]) begin
        d_op[h]   = DMEM_AMO;
        d_we[h]   = 1'b1;
        d_addr[h] = {addr_q[h], 3'b0};
        d_be[h]   = in_be[h] == '0 ? '1 : in_be[h];  // and it does write
      end
    end

    always_ff @(posedge clk) begin
      if (d_resp[h]) begin
        busy_q[h] <= 1'b0;
        amo_q[h]  <= amo_read_answered;
        if (!d_err[h] && op_q[h] == DMEM_LR) begin
          reserved_q[h]      <= 1'b1;
          reserved_addr_q[h] <= addr_q[h];
        end else if (!d_err[h] && op_q[h] == DMEM_SC) reserved_q[h] <= 1'b0;
      end
      if (d_valid[h] && d_ready[h]) begin
        busy_q[h] <= 1'b1;
        amo_q[h]  <= 1'b0;
        we_q[h]   <= d_we[h];
        op_q[h]   <= d_op[h];
        addr_q[h] <= d_addr[h][63:3];
        be_q[h]   <= d_be[h];
        wbit_q[h] <= in_wdata[h][watch_bit_q];
      end
      if (rst) begin
        busy_q[h]     <= 1'b0;
        amo_q[h]      <= 1'b0;
        reserved_q[h] <= 1'b0;
      end
    end

    assign on_line[h]     = d_resp[h] && addr_q[h][63:6] == {CACHEABLE, watch_q[30:6]};
    assign on_word[h]     = on_line[h] && addr_q[h][5:3] == watch_q[5:3];
    assign writes_line[h] = on_line[h] && we_q[h] && be_q[h] != '0 && !d_err[h]
        && !(op_q[h] == DMEM_SC && d_sc_fail[h]);
    assign writes_bit[h]  = writes_line[h] && on_word[h] && be_q[h][watch_bit_q[5:3]];
    assign reads_bit[h]   = on_word[h] && !we_q[h] && !d_err[h];
  end

  // Reads in a cycle come before the write that may be in the same one.
  always_ff @(posedge clk) begin
    for (int h = 0; h < HARTS; h++) if (writes_bit[h]) latest_q <= wbit_q[h];
    if (rst) latest_q <= in_initial;
  end

  // ------------------------------------------- atomics, by who writes to the line

  logic [HARTS-1:0] amo_broken_q, lost_q, others_write;
  always_comb
    for (int h = 0; h < HARTS; h++)
      others_write[h] = (writes_line & ~(HARTS'(1) << h)) != '0;

  always_ff @(posedge clk)
    for (int h = 0; h < HARTS; h++) begin
      if (d_resp[h] && op_q[h] == DMEM_AMO && !we_q[h]) amo_broken_q[h] <= others_write[h];
      else if (others_write[h]) amo_broken_q[h] <= 1'b1;
      if (d_resp[h] && !d_err[h] && op_q[h] == DMEM_LR) lost_q[h] <= others_write[h];
      else if (others_write[h]) lost_q[h] <= 1'b1;
    end

  // ----------------------------------------------------------------- fetches

  // A fetch may give any value that the bit has had since the last FENCE.I before it.
  logic [HARTS-1:0]       fetching_q, abandoned_q;
  logic [HARTS-1:0][63:3] fetch_addr_q;
  logic [HARTS-1:0][1:0]  had_q;  // the values that it has had
  logic [HARTS-1:0]       on_fetch_line, on_fetch;
  logic [1:0]             has;

  always_comb begin
    has = 2'b01 << latest_q;
    for (int h = 0; h < HARTS; h++) if (writes_bit[h]) has[wbit_q[h]] = 1'b1;
  end

  for (genvar h = 0; h < HARTS; h++) begin : g_fetch
    assign i_addr[h] = {in_fetch_addr[h], 3'b0};
    assign on_fetch_line[h] = i_resp[h] && fetch_addr_q[h][63:6] == {CACHEABLE, watch_q[30:6]};
    assign on_fetch[h] = on_fetch_line[h] && fetch_addr_q[h][5:3] == watch_q[5:3];

    always_ff @(posedge clk) begin
      if (i_resp[h]) fetching_q[h] <= 1'b0;
      if (in_fetch_valid[h] && i_ready[h]) begin
        fetching_q[h]   <= 1'b1;
        fetch_addr_q[h] <= i_addr[h][63:3];
        abandoned_q[h]  <= 1'b0;
      end
      // The core drops what it asked for before, and in the same cycle.
      if (in_fence_i[h]) abandoned_q[h] <= 1'b1;
      had_q[h] <= (in_fence_i[h] ? 2'b00 : had_q[h]) | has;
      if (rst) begin
        fetching_q[h] <= 1'b0;
        had_q[h]      <= 2'b01 << in_initial;
      end
    end
  end

  // ----------------------------------------------------------------- devices

  logic io_req, io_busy_q;
  always_ff @(posedge clk)
    if (rst) io_busy_q <= 1'b0;
    else if (io_req && in_io_ready) io_busy_q <= 1'b1;
    else if (io_busy_q && in_io_valid) io_busy_q <= 1'b0;

  // -------------------------------------------------------------- the caches

  memory_system #(
      .HARTS(HARTS),
      .WAYS(WAYS)
  ) ms (
      .clk,
      .rst,
      .fence_i(in_fence_i),
      .imem_req_valid(in_fetch_valid),
      .imem_req_ready(i_ready),
      .imem_req_addr(i_addr),
      .imem_resp_valid(i_resp),
      .imem_resp_rdata(i_rdata),
      .imem_resp_err(i_err),
      .dmem_req_valid(d_valid),
      .dmem_req_ready(d_ready),
      .dmem_req_we(d_we),
      .dmem_req_op(d_op),
      .dmem_req_addr(d_addr),
      .dmem_req_be(d_be),
      .dmem_req_wdata(in_wdata),
      .dmem_resp_valid(d_resp),
      .dmem_resp_rdata(d_rdata),
      .dmem_resp_err(d_err),
      .dmem_resp_sc_fail(d_sc_fail),
      .mem_req_valid(),
      .mem_req_ready(1'b0),
      .mem_req_addr(),
      .mem_rvalid(1'b0),
      .mem_rdata('0),
      .mem_rerr(1'b0),
      .mem_wvalid(),
      .mem_wready(1'b0),
      .mem_waddr(),
      .mem_wdata(),
      .io_req_valid(io_req),
      .io_req_ready(in_io_ready),
      .io_req_fetch(),
      .io_req_we(),
      .io_req_addr(),
      .io_req_be(),
      .io_req_wdata(),
      .io_resp_valid(io_busy_q && in_io_valid),
      .io_resp_rdata(in_io_data),
      .io_resp_err(in_io_err),
      .idle()
  );

  assign ms.l2.free_ready    = in_mem_ready;
  assign ms.l2.free_rvalid   = in_mem_rvalid;
  assign ms.l2.free_wready   = in_mem_wready;
  assign ms.l2.free_rerr     = in_mem_rerr;
  assign ms.l2.free_data     = in_mem_data;
  assign ms.l2.watch         = rst ? watch_new : watch_q;
  assign ms.l2.watch_bit     = watch_bit_q;
  assign ms.l2.watch_exists  = exists_q;
  assign ms.l2.watch_initial = in_initial;

  // ------------------------------------------- the states of the line watched

  logic [HARTS-1:0][WAYS-1:0] held, owned, dirty, uncleared, in_use;
  logic [HARTS-1:0]           holds, owns, twice;
  for (genvar h = 0; h < HARTS; h++) begin : g_states
    for (genvar w = 0; w < WAYS; w++) begin : g_way
      line_state_t state;
      assign state = ms.g_hart[h].dcache.g_way[w].line_q[watch_q[11:6]];
      assign in_use[h][w] = state != LINE_INVALID;
      assign held[h][w] = !ms.g_hart[h].dcache.init_q && state != LINE_INVALID
          && ms.g_hart[h].dcache.g_way[w].tag_q[watch_q[11:6]] == watch_q[30:12];
      // The set watched has been cleared if its turn is over.
      assign uncleared[h][w] = ms.g_hart[h].dcache.init_q && state != LINE_INVALID
          && ms.g_hart[h].dcache.init_set_q > watch_q[11:6];
      assign dirty[h][w] = held[h][w] && state == LINE_MODIFIED;
      assign owned[h][w] = held[h][w] && state inside {LINE_EXCLUSIVE, LINE_MODIFIED};
    end
    assign holds[h] = held[h] != '0;
    assign owns[h]  = owned[h] != '0;
    assign twice[h] = (held[h] & (held[h] - 1'b1)) != '0;
  end

  // --------------------------------------------------------------- the rules

  logic [HARTS-1:0] wrong_read, wrong_err, wrong_amo, wrong_sc, needless_sc, wrong_fetch, no_req;
  logic             shared_owned, several_write;
  always_comb begin
    shared_owned  = 1'b0;
    several_write = 1'b0;
    for (int h = 0; h < HARTS; h++) begin
      wrong_read[h]  = reads_bit[h] && d_rdata[h][watch_bit_q] != latest_q;
      wrong_err[h]   = (on_line[h] && d_err[h] == exists_q)
          || (on_fetch_line[h] && i_err[h] == exists_q);
      wrong_amo[h]   = writes_line[h] && op_q[h] == DMEM_AMO && amo_broken_q[h];
      wrong_sc[h]    = writes_line[h] && op_q[h] == DMEM_SC && lost_q[h];
      needless_sc[h] = on_line[h] && op_q[h] == DMEM_SC && be_q[h] != '0 && !d_err[h]
          && d_sc_fail[h] && !lost_q[h];
      wrong_fetch[h] = on_fetch[h] && !i_err[h] && !abandoned_q[h] && !in_fence_i[h]
          && !had_q[h][i_rdata[h][watch_bit_q]];
      no_req[h]      = (d_resp[h] && !busy_q[h]) || (i_resp[h] && !fetching_q[h]);
      if (owns[h] && (holds & ~(HARTS'(1) << h)) != '0) shared_owned = 1'b1;
      if (writes_line[h] && others_write[h]) several_write = 1'b1;
    end
  end

  always_comb begin
    bad = '0;
    if (!rst) begin
      bad[0] = shared_owned;          // a copy that may be written to is not the only one
      bad[1] = wrong_read != '0;      // a read does not give the last write
      bad[2] = several_write;         // two cores write to a line in one cycle
      bad[3] = twice != '0;           // a line is in two ways of a cache
      bad[4] = wrong_amo != '0;       // a write came between the two halves of an AMO
      bad[5] = wrong_sc != '0;        // an SC writes though another core has since the LR
      bad[6] = needless_sc != '0;     // an SC fails without that; allowed, but not meant
      bad[7] = wrong_err != '0;       // an access fault where there is memory, or none where not
      bad[8] = wrong_fetch != '0;     // a fetch gives what FENCE.I should have done away with
      bad[9] = no_req != '0;          // an answer that nobody waits for
    end
  end

  // ------------------------------------------------------- steps of the proof

  // None of this is a rule of its own. It says how the caches come to keep the rules, and is
  // proved as they are, after which the model checker may start from it.
  // The states of coherent_bus.sv and dcache.sv, by their numbers: the reader of
  // SystemVerilog cannot take the names from there.
  localparam logic [2:0] BUS_IDLE = 3'd0, BUS_SNOOP = 3'd1, BUS_MEM_READ = 3'd2,
      BUS_DATA = 3'd3, BUS_IO_WAIT = 3'd5, BUS_MEM_WRITE = 3'd6, BUS_WRITE_DATA = 3'd7;
  localparam logic [1:0] CACHE_WAIT = 2'd2;

  logic [HARTS-1:0] ram_bits_wrong, waits_wrong, fill_wrong, in_modified;
  logic [HARTS-1:0] evict_wrong, supply_wrong, order_wrong, starts_wrong, fills_wrong, output_wrong;
  logic             bus_busy, bus_done, bus_on_line, memory_old, evicting, for_fetch;
  logic             read_wrong, memory_steps_wrong, copies_wrong;
  logic [2:0]       bus_state;
  logic [2*HARTS-1:0] port;

  assign port        = ms.coherent_bus.port_q;
  assign bus_busy    = ms.coherent_bus.state_q != BUS_IDLE;
  assign bus_state   = ms.coherent_bus.state_q;
  assign evicting    = bus_busy && ms.coherent_bus.evict_q
      && ms.coherent_bus.req_q.victim == watch_q[30:6];
  // An instruction cache's copy may get old while it comes: its owner can go on writing.
  assign for_fetch   = ms.coherent_bus.req_q.op == BUS_FETCH;
  assign bus_done    = ms.done != '0;
  assign bus_on_line = ms.coherent_bus.req_q.op != BUS_IO
      && ms.coherent_bus.req_q.addr[30:6] == watch_q[30:6];

  for (genvar h = 0; h < HARTS; h++) begin : g_lemma
    logic [WAYS-1:0] ram_bit;
    logic            waits, under_way;
    for (genvar w = 0; w < WAYS; w++) begin : g_way
      assign ram_bit[w] = ms.g_hart[h].dcache.g_data[w].ram.mem_q[watch_q[11:3]][watch_bit_q];
    end
    // What is in a cache is the last write.
    assign ram_bits_wrong[h] = (held[h] & (ram_bit ^ {WAYS{latest_q}})) != '0;
    assign in_modified[h]    = dirty[h] != '0;

    // A cache waits exactly as long as the bus works for it.
    assign waits     = ms.g_hart[h].dcache.state_q == CACHE_WAIT;
    assign under_way = ms.done[h] || (port[h] && ms.coherent_bus.state_q inside {[BUS_SNOOP:BUS_IO_WAIT]});
    assign waits_wrong[h] = waits != under_way;
    // Both mean the same line, or neither means one.
    assign fill_wrong[h]  = waits
        && (ms.g_hart[h].dcache.fill_io_q != (ms.coherent_bus.req_q.op == BUS_IO)
            || ms.g_hart[h].dcache.fill_line_q != ms.coherent_bus.req_q.addr[30:6]
            || !port[h]);

    // A line on its way out: words leave the RAM in turn (`out_word_q`), spend a cycle in its
    // output, and are then with the bus. Wherever the word watched is, it is the last write.
    logic [2:0] out_word, out_count, since;
    logic       out_active, out_valid, to_read, in_output, out_bit, kept_bit;
    logic       supplies;
    assign out_word   = ms.g_hart[h].dcache.out_word_q;
    assign out_count  = ms.g_hart[h].dcache.out_count_q;
    assign out_active = ms.g_hart[h].dcache.out_active_q;
    assign out_valid  = ms.out_valid[h];
    assign out_bit    = ms.out_data[h][watch_bit_q];
    assign kept_bit   = (ram_bit & ms.g_hart[h].dcache.out_way_q) != '0;
    assign since      = watch_q[5:3] - out_word;
    assign to_read    = out_active && {1'b0, since} + {1'b0, out_count} < 4'd8;
    assign in_output  = out_valid && watch_q[5:3] == out_word - 3'd1;

    assign evict_wrong[h] = evicting && port[h]
        && (to_read ? kept_bit != latest_q : in_output ? out_bit != latest_q
            : ms.coherent_bus.evict_data[watch_q[5:3]][watch_bit_q] != latest_q);

    // The same for a line that was modified here and that another cache has asked for.
    assign supplies = bus_on_line && !port[h] && ms.snoop_dirty[h]
        && (bus_state == BUS_SNOOP ? ms.snoop_done[h]
            : bus_state == BUS_DATA && ms.coherent_bus.from_cache_q);
    assign supply_wrong[h] = supplies
        && (ms.g_hart[h].dcache.out_way_q == '0
            || (ms.g_hart[h].dcache.out_way_q & (ms.g_hart[h].dcache.out_way_q - 1'b1)) != '0
            // It keeps the line if it may, and else its way stays empty meanwhile.
            || (ms.coherent_bus.req_q.op == BUS_READ && held[h] != ms.g_hart[h].dcache.out_way_q)
            || (ms.coherent_bus.req_q.op == BUS_WRITE
                && (in_use[h] & ms.g_hart[h].dcache.out_way_q) != '0)
            || (for_fetch && (dirty[h] == '0 || dirty[h] != ms.g_hart[h].dcache.out_way_q))  // it keeps what an instruction cache reads
            || (to_read || !(out_active || out_valid) || ms.g_hart[h].dcache.send_q
            ? (ms.g_hart[h].dcache.send_q || out_active || ms.snoop_done[h]) && kept_bit != latest_q
            : in_output && !for_fetch && out_bit != latest_q));

    // It begins once all have been snooped, and nothing else is sent till then.
    assign starts_wrong[h] = (bus_state == BUS_DATA && ms.coherent_bus.from_cache_q
            && !port[h] && ms.snoop_dirty[h]
            && (ms.snoop_dirty & ~port[HARTS-1:0] & ~(HARTS'(1) << h)) != '0)
        || (ms.g_hart[h].dcache.send_q
            && (out_active || out_valid || port[h] || out_count != '0
                || out_word != ms.coherent_bus.req_q.addr[5:3]
                || ms.g_hart[h].dcache.out_set_q != ms.coherent_bus.req_q.addr[11:6] || !ms.snoop_dirty[h] || !ms.snoop_done[h]
                || !(bus_state == BUS_SNOOP || (bus_state == BUS_DATA
                     && ms.coherent_bus.from_cache_q && ms.coherent_bus.words_q == '0))))
        || (bus_state == BUS_SNOOP && !port[h] && ms.snoop_done[h]
            && ms.snoop_dirty[h] && !ms.snoop_shared[h])
        || (past_snoop && bus_on_line && ms.coherent_bus.from_cache_q && !ms.coherent_bus.shared_q)
        || (bus_state == BUS_SNOOP && !port[h] && ms.snoop_done[h]
            && ms.snoop_dirty[h] != ms.g_hart[h].dcache.send_q)
        || (bus_state == BUS_DATA && ms.coherent_bus.from_cache_q && !port[h]
            && ms.snoop_dirty[h] != (ms.g_hart[h].dcache.send_q || out_active || out_valid));

    // Words are counted alike on both sides, and what comes in stays behind what leaves.
    assign order_wrong[h] = (!out_active && out_count != '0
            && !(ms.g_hart[h].dcache.init_q && ms.g_hart[h].dcache.init_set_q == '0))
        || (out_active && out_valid != (out_count != '0))
        || ((out_active || out_valid) && port[h]
            && (!bus_busy || !ms.coherent_bus.evict_q
                || ms.coherent_bus.evict_word_q != out_word - 3'(out_valid)
                || ms.g_hart[h].dcache.out_way_q != ms.g_hart[h].dcache.fill_way_q
                || ms.g_hart[h].dcache.out_set_q != ms.coherent_bus.req_q.victim[11:6]
                || (out_active && out_word != ms.coherent_bus.req_q.addr[5:3] + out_count)
                || (out_active && bus_state inside {BUS_MEM_READ, BUS_DATA}
                    && {1'b0, ms.coherent_bus.words_q} + 4'd2 > {1'b0, out_count})
                || (out_active && bus_state == BUS_SNOOP && out_count == '0
                    && (ms.snoop_done & ~port[HARTS-1:0]) != '0)
                || !(bus_state inside {BUS_SNOOP, BUS_MEM_READ, BUS_DATA})))
        || ((out_active || out_valid) && !port[h]
            && (bus_state != BUS_DATA || !ms.coherent_bus.from_cache_q
                || ms.g_hart[h].dcache.out_set_q != ms.coherent_bus.req_q.addr[11:6]
                || ms.coherent_bus.word_q != out_word - 3'(out_valid)
                || ms.coherent_bus.words_q != out_count - 3'(out_valid)
                || (out_active && out_word != ms.coherent_bus.req_q.addr[5:3] + out_count)));

    // A line on its way in.
    logic fills, came, has_passed;
    logic [2:0] position;
    assign came  = ms.g_hart[h].dcache.came_q[watch_q[5:3]];
    assign fills = waits && bus_on_line && ms.coherent_bus.req_q.op != BUS_UPGRADE;
    assign position = watch_q[5:3] - ms.coherent_bus.req_q.addr[5:3];
    assign has_passed = ms.done[h] || {1'b0, position} < {1'b0, ms.coherent_bus.words_q};
    assign fills_wrong[h] = fills
        && (came != (has_passed && !(ms.fill_valid[h] && ms.fill_word == watch_q[5:3]))
            || (exists_q && came && ((ram_bit & ms.g_hart[h].dcache.fill_way_q) != '0) != latest_q)
            || (exists_q && ms.fill_valid[h] && ms.fill_word == watch_q[5:3]
                && ms.fill_data[watch_bit_q] != latest_q)
            || (ms.g_hart[h].dcache.came_q != '0 && !ms.done[h] && ms.coherent_bus.words_q == '0)
            || holds[h]);

    // What the RAMs have read for a load is the last write, if the load may use it.
    logic [WAYS-1:0] output_bit;
    for (genvar w = 0; w < WAYS; w++) begin : g_output
      assign output_bit[w] = ms.g_hart[h].dcache.way_rdata[w][watch_bit_q];
    end
    assign output_wrong[h] = busy_q[h] && !we_q[h]
        && addr_q[h] == {CACHEABLE, watch_q} && ms.g_hart[h].dcache.data_ok
        && ((held[h] & (output_bit ^ {WAYS{latest_q}})) != '0
            || (exists_q && fills && ((output_bit & ms.g_hart[h].dcache.fill_way_q) != '0) != latest_q));
  end
  // A cache evicts nothing for a line that it has. No cache finds a line modified that
  // another has shared and asks to write to, nor do two find it modified. This is proved for
  // the set and the line watched, and so holds for all of them; formal_top.sv then uses it
  // for those of which mem_abstract.v remembers nothing.
  logic [HARTS-1:0] evicts_own, in_set, finds_modified;
  logic             finds_wrong;
  for (genvar h = 0; h < HARTS; h++) begin : g_evicts
    assign evicts_own[h]     = ms.bus_valid[h] && ms.bus_req[h].evict && ms.bus_req[h].op == BUS_UPGRADE;
    assign in_set[h]         = ms.bus_req[h].addr[11:6] == watch_q[11:6];
    assign finds_modified[h] = ms.snoop_valid[h]
        && (ms.g_hart[h].dcache.snoop_now ? ms.g_hart[h].dcache.snoop_modified != '0
            : ms.snoop_done[h] && ms.snoop_dirty[h]);
  end
  assign finds_wrong = (finds_modified != '0 && ms.snoop_op == BUS_UPGRADE)
      || (finds_modified & (finds_modified - 1'b1)) != '0;
  assign consistent = rst || (evicts_own == '0 && !finds_wrong);

  // How a transaction goes. `past_snoop`: the others have answered.
  logic             past_snoop, pulses_wrong;
  logic [HARTS-1:0] mirror_wrong, state_wrong, grants_wrong, snoops_wrong, reserves_wrong;
  logic             first_cycle;  // after reset
  assign first_cycle  = ms.g_hart[0].dcache.init_q && ms.g_hart[0].dcache.init_set_q == '0;
  assign past_snoop   = bus_done || (bus_busy && bus_state != BUS_SNOOP);
  assign pulses_wrong =
      (ms.done != '0 && (ms.done != port || !(bus_state inside {BUS_IDLE, BUS_MEM_WRITE})))
      // It may be anything in the cycle after reset, while nothing takes it.
      || (ms.fill_valid != '0 && !first_cycle && (ms.fill_valid != port
          || ms.coherent_bus.req_q.op inside {BUS_UPGRADE, BUS_IO}
          || ms.fill_word != ms.coherent_bus.word_q - 3'd1
          || !(bus_state == BUS_DATA ? ms.coherent_bus.words_q != '0
              : bus_state inside {BUS_IDLE, BUS_MEM_WRITE} && ms.done != '0
                && ms.coherent_bus.words_q == '0)))
      || (bus_state inside {BUS_SNOOP, BUS_MEM_READ} && ms.coherent_bus.words_q != '0)
      || (bus_state == BUS_MEM_READ && ms.coherent_bus.from_cache_q)
      || (bus_state == BUS_IDLE && ms.done != '0
          && (ms.coherent_bus.evict_q || ms.coherent_bus.copy_q))
      || (ms.done != '0 && (port & (port - 1'b1)) != '0)
      || ((bus_state == BUS_DATA
           || (bus_state inside {BUS_MEM_WRITE, BUS_WRITE_DATA} && ms.coherent_bus.evict_q) || (ms.done != '0 && ms.coherent_bus.req_q.op == BUS_READ))
          && ms.coherent_bus.copy_q
              != (ms.coherent_bus.from_cache_q && ms.coherent_bus.req_q.op == BUS_READ))
      // Who asked for a line to write to it has it modified before that is over.
      || (bus_state inside {BUS_MEM_WRITE, BUS_WRITE_DATA} && ms.done == '0 && bus_on_line
          && exists_q && ms.coherent_bus.req_q.op == BUS_WRITE && in_modified == '0)
      || (bus_state == BUS_DATA && ms.coherent_bus.req_q.op == BUS_UPGRADE)
      || (bus_state == BUS_MEM_READ && ms.coherent_bus.req_q.op == BUS_UPGRADE)
      || (bus_state inside {BUS_MEM_WRITE, BUS_WRITE_DATA} && !ms.coherent_bus.evict_q
          && !ms.coherent_bus.copy_q)
      || (bus_state == BUS_MEM_WRITE && ms.coherent_bus.write_word_q != '0)
      || (bus_state inside {[BUS_SNOOP:BUS_IO_WAIT]} && ms.coherent_bus.write_word_q != '0)
      || (bus_state inside {[BUS_MEM_READ:BUS_WRITE_DATA]} && ms.coherent_bus.copy_q
          && (ms.coherent_bus.req_q.op != BUS_READ || !ms.coherent_bus.from_cache_q))
      || (bus_busy && (ms.coherent_bus.req_q.op == BUS_IO) != (bus_state inside {3'd4, 3'd5}))
      || (bus_busy && ms.coherent_bus.evict_q
          && (ms.coherent_bus.req_q.victim[11:6] != ms.coherent_bus.req_q.addr[11:6]
              || ms.coherent_bus.req_q.op inside {BUS_UPGRADE, BUS_IO, BUS_FETCH}))
      || (evicting && bus_on_line)
      || ((bus_busy || bus_done) && ms.coherent_bus.req_q.op > BUS_IO)
      || (bus_state inside {BUS_MEM_WRITE, BUS_WRITE_DATA} && ms.coherent_bus.words_q != '0)
      || (ms.done != '0 && ms.coherent_bus.req_q.op != BUS_IO && ms.coherent_bus.words_q != '0)
      || (bus_state inside {[BUS_SNOOP:BUS_DATA]}
          && ms.coherent_bus.word_q != ms.coherent_bus.req_q.addr[5:3] + ms.coherent_bus.words_q)
      || ((bus_busy || bus_done) && ms.coherent_bus.req_q.op != BUS_IO
          && for_fetch != (port[HARTS-1:0] == '0));

  // Where there is no memory, that is known from the first word on.
  logic errors_wrong;
  assign errors_wrong = bus_on_line
      && ((bus_state == BUS_DATA
           && (ms.coherent_bus.from_cache_q ? !exists_q || ms.done_err
               : ms.done_err != (!exists_q && ms.coherent_bus.words_q != '0)))
          || (bus_state inside {BUS_SNOOP, BUS_MEM_READ} && ms.done_err)
          || (bus_state == BUS_SNOOP && (ms.snoop_done & ms.snoop_dirty) != '0 && !exists_q)
          || (ms.done != '0 && ms.done_err != !exists_q));

  for (genvar h = 0; h < HARTS; h++) begin : g_steps
    logic [1:0] state;
    logic       other_owns, other_holds, other_done, other_shared, missed, wants_line;
    assign state = ms.g_hart[h].dcache.state_q;
    assign missed = ms.g_hart[h].dcache.missed_q;
    // What the cache has to do is what the core asked for.
    assign mirror_wrong[h] = ms.g_hart[h].dcache.valid_q != busy_q[h]
        || (busy_q[h] && (ms.g_hart[h].dcache.addr_q != addr_q[h] || ms.g_hart[h].dcache.we_q != we_q[h]
            || ms.g_hart[h].dcache.op_q != op_q[h] || ms.g_hart[h].dcache.be_q != be_q[h]
            || ms.g_hart[h].dcache.wdata_q[watch_bit_q] != wbit_q[h]))
        || (ms.g_hart[h].dcache.init_q
            && (busy_q[h] || state != 2'd0 || ms.g_hart[h].dcache.send_q || ms.snoop_done[h]
                || ms.g_hart[h].dcache.out_active_q || ms.out_valid[h]
                || ((bus_busy || bus_done) && port[h])))
        || (first_cycle && (bus_busy || bus_done || ms.g_hart[h].icache.state_q != 2'd0))
        || ms.g_hart[h].dcache.init_q != ms.g_hart[0].dcache.init_q
        || ms.g_hart[h].dcache.init_set_q != ms.g_hart[0].dcache.init_set_q;
    assign state_wrong[h] = state == 2'd3 || (state == 2'd1 && !busy_q[h])
        || (state == 2'd1 && addr_q[h][63:6] == {CACHEABLE, watch_q[30:6]}
            && (ms.g_hart[h].dcache.owns ? owns[h] : holds[h]))
        // A load is answered with the first word to come.
        || (missed && exists_q && op_q[h] == DMEM_PLAIN && !we_q[h]
            && addr_q[h] == {CACHEABLE, watch_q} && ms.g_hart[h].dcache.came_q[watch_q[5:3]])
        || (missed && (state != CACHE_WAIT || !busy_q[h]
            || (!ms.g_hart[h].dcache.fill_io_q
                && (addr_q[h][30:6] != ms.g_hart[h].dcache.fill_line_q || !ms.g_hart[h].dcache.cacheable))
            || (ms.g_hart[h].dcache.fill_io_q && ms.g_hart[h].dcache.cacheable)));

    // The cache has a reservation only if the core has, and that is what an SC is for.
    assign reserves_wrong[h] = (ms.g_hart[h].dcache.reserved_q
            && (!reserved_q[h] || ms.g_hart[h].dcache.reserved_line_q != reserved_addr_q[h][31:6]))
        || (busy_q[h] && op_q[h] == DMEM_SC
            && (!we_q[h] || (be_q[h] != '0 && (!reserved_q[h] || addr_q[h] != reserved_addr_q[h]))))
        || (busy_q[h] && op_q[h] == DMEM_LR && we_q[h]);

    // The way that a line comes to is kept free for it, or has it, if it is shared.
    assign wants_line = state == CACHE_WAIT && bus_on_line;
    assign grants_wrong[h] = wants_line
        && (ms.g_hart[h].dcache.fill_way_q == '0
            || (ms.g_hart[h].dcache.fill_way_q & (ms.g_hart[h].dcache.fill_way_q - 1'b1)) != '0
            || (ms.coherent_bus.req_q.op == BUS_UPGRADE ? held[h] != ms.g_hart[h].dcache.fill_way_q || owns[h]
                : held[h] != '0))
        || (state == CACHE_WAIT && ms.coherent_bus.req_q.op != BUS_IO && !bus_on_line
            && ms.coherent_bus.req_q.addr[11:6] == watch_q[11:6]
            && (held[h] & ms.g_hart[h].dcache.fill_way_q) != '0);

    // Once snooped, the others have given up what the request needs.
    assign other_owns   = (owns & ~(HARTS'(1) << h)) != '0;
    assign other_holds  = (holds & ~(HARTS'(1) << h)) != '0;
    assign other_done   = (ms.snoop_done | (HARTS'(1) << h)) == '1;
    assign other_shared = past_snoop ? ms.coherent_bus.shared_q
        : (ms.snoop_shared & ~(HARTS'(1) << h)) != '0;
    assign snoops_wrong[h] = wants_line && (past_snoop || (bus_state == BUS_SNOOP && other_done))
        && (ms.coherent_bus.req_q.op == BUS_READ ? other_owns || (other_holds && !other_shared)
            : other_holds);
  end

  // Between the halves of an AMO, and while there is a reservation, nobody else may write.
  logic [HARTS-1:0] locks_wrong, watches_wrong;
  logic             going_on;  // past the snoop, and who asked does not have it yet
  assign going_on = bus_done || bus_state inside {[BUS_MEM_READ:BUS_IO_WAIT]};
  for (genvar h = 0; h < HARTS; h++) begin : g_atomics
    logic open, other_owns, reserved_here, other_wants;
    assign open       = (amo_q[h] || (busy_q[h] && op_q[h] == DMEM_AMO && we_q[h]))
        && addr_q[h][63:6] == {CACHEABLE, watch_q[30:6]};
    assign other_owns = (owns & ~(HARTS'(1) << h)) != '0;
    assign locks_wrong[h] = (amo_q[h] && busy_q[h])
        || (open && (!owns[h] || amo_broken_q[h] || !ms.g_hart[h].dcache.locked_q));
    assign reserved_here = ms.g_hart[h].dcache.reserved_q
        && reserved_addr_q[h][63:6] == {CACHEABLE, watch_q[30:6]};
    // Another data cache has asked for the line, and this one has answered.
    assign other_wants = bus_on_line && !for_fetch && !port[h]
        && (going_on || (bus_state == BUS_SNOOP && ms.snoop_done[h]));
    assign watches_wrong[h] = reserved_here
        && (lost_q[h] || other_owns || (other_wants && (ms.coherent_bus.req_q.op != BUS_READ
            || !(going_on ? ms.coherent_bus.shared_q : ms.snoop_shared[h]))));
  end

  // The instruction caches: the same steps, but what they have need only have been the last
  // write at some time since the last FENCE.I.
  logic [HARTS-1:0] fetch_steps_wrong, fetched_wrong, fetch_source_wrong;
  for (genvar h = 0; h < HARTS; h++) begin : g_icache
    logic [WAYS-1:0] ram_bit, output_bit, has_line, fill_way;
    logic [1:0]      had;
    logic            waits, under_way, flushed, came, on_watch, filling, position_passed;
    logic [2:0]      position;
    for (genvar w = 0; w < WAYS; w++) begin : g_way
      assign ram_bit[w]    = ms.g_hart[h].icache.g_way[w].ram.mem_q[watch_q[11:3]][watch_bit_q];
      assign output_bit[w] = ms.g_hart[h].icache.way_rdata[w][watch_bit_q];
      assign has_line[w]   = ms.g_hart[h].icache.g_way[w].present_q[watch_q[11:6]]
          && ms.g_hart[h].icache.g_way[w].tag_q[watch_q[11:6]] == watch_q[30:12];
    end
    assign had       = had_q[h];
    assign fill_way  = ms.g_hart[h].icache.fill_way_q;
    assign flushed   = ms.g_hart[h].icache.flushed_q;
    assign came      = ms.g_hart[h].icache.came_q[watch_q[5:3]];
    assign waits     = ms.g_hart[h].icache.state_q == CACHE_WAIT;
    assign under_way = ms.done[HARTS+h]
        || (port[HARTS+h] && bus_state inside {[BUS_SNOOP:BUS_IO_WAIT]});
    assign on_watch  = fetching_q[h] && fetch_addr_q[h] == {CACHEABLE, watch_q};
    assign filling   = waits && bus_on_line;
    assign position        = watch_q[5:3] - ms.coherent_bus.req_q.addr[5:3];
    assign position_passed = ms.done[HARTS+h]
        || {1'b0, position} < {1'b0, ms.coherent_bus.words_q};

    assign fetch_steps_wrong[h] = waits != under_way
        || ms.g_hart[h].icache.state_q == 2'd3
        || ms.g_hart[h].icache.valid_q != fetching_q[h]
        || (fetching_q[h] && ms.g_hart[h].icache.addr_q != fetch_addr_q[h])
        || (ms.g_hart[h].icache.state_q == 2'd1 && !fetching_q[h])
        || (waits && (ms.g_hart[h].icache.fill_io_q != (ms.coherent_bus.req_q.op == BUS_IO)
            || ms.g_hart[h].icache.fill_line_q != ms.coherent_bus.req_q.addr[30:6]))
        || (ms.g_hart[h].icache.missed_q && (!waits || !fetching_q[h]
            || ms.g_hart[h].icache.fill_io_q == ms.g_hart[h].icache.cacheable
            || (!ms.g_hart[h].icache.fill_io_q
                && fetch_addr_q[h][30:6] != ms.g_hart[h].icache.fill_line_q)))
        || had == '0 || !had[latest_q]
        || (has_line != '0 && (!exists_q || first_cycle || filling
            || (ms.g_hart[h].icache.state_q == 2'd1
                && fetch_addr_q[h][63:6] == {CACHEABLE, watch_q[30:6]})))
        || (filling && (fill_way == '0 || (fill_way & (fill_way - 1'b1)) != '0
            || came != (position_passed
                && !(ms.fill_valid[HARTS+h] && ms.fill_word == watch_q[5:3]))
            || (ms.g_hart[h].icache.came_q != '0 && !ms.done[HARTS+h]
                && ms.coherent_bus.words_q == '0)));

    // What is in the cache, or has come, or has been read from the RAMs to be used.
    assign fetched_wrong[h] = exists_q
        && ((has_line & ram_bit) != '0 && !had[1]
            || (has_line & ~ram_bit) != '0 && !had[0]
            || (waits && ms.coherent_bus.req_q.op == BUS_FETCH && !bus_on_line
                && ms.coherent_bus.req_q.addr[11:6] == watch_q[11:6] && (has_line & fill_way) != '0)

            || (filling && !flushed && came && !had[(ram_bit & fill_way) != '0])
            || (filling && !flushed && ms.fill_valid[HARTS+h] && ms.fill_word == watch_q[5:3]
                && !had[ms.fill_data[watch_bit_q]])
            || (on_watch && ms.g_hart[h].icache.data_ready_q
                && (ms.g_hart[h].icache.read_came_q || !ms.g_hart[h].icache.in_fill)
                && ((has_line & output_bit) != '0 && !had[1]
                    || (has_line & ~output_bit) != '0 && !had[0]
                    || (filling && !flushed && !had[(output_bit & fill_way) != '0]))));

    // Where it comes from: memory, if no data cache said that it has it modified.
    logic [HARTS-1:0] may_supply;
    assign may_supply = ms.coherent_bus.state_q == BUS_SNOOP ? dirty_in & ~(ms.snoop_done & ~ms.snoop_dirty)
        : {HARTS{ms.coherent_bus.from_cache_q}} & ms.snoop_dirty;
    logic [HARTS-1:0] dirty_in, output_old;
    for (genvar d = 0; d < HARTS; d++) begin : g_from
      assign dirty_in[d]   = dirty[d] != '0;
      assign output_old[d] = g_lemma[d].supplies && g_lemma[d].in_output && !had[g_lemma[d].out_bit];
    end
    assign fetch_source_wrong[h] = exists_q && filling && !flushed
        && (output_old != '0
            || (may_supply == '0 && !ms.done[HARTS+h] && !had[ms.l2.bit_q]));
  end

  // Memory has the last write, but for a line that is modified or on its way there.
  assign memory_old = in_modified == '0 && !((bus_busy || bus_done) && bus_on_line && !for_fetch)
      && !evicting && exists_q && ms.l2.bit_q != latest_q;
  // Memory is read only if it has the last write, and is told of words in the order in which
  // the bus counts them.
  assign read_wrong = exists_q && bus_on_line && !for_fetch && ms.l2.bit_q != latest_q
      && ((past_snoop && !ms.coherent_bus.from_cache_q && in_modified == '0)
          || (bus_state == BUS_SNOOP && in_modified == '0
              && (ms.snoop_done & ms.snoop_dirty & ~port[HARTS-1:0]) == '0));
  assign memory_steps_wrong =
      ms.l2.reading_q != (bus_state == BUS_DATA && !ms.coherent_bus.from_cache_q)
      || ms.l2.writing_q != (bus_state == BUS_WRITE_DATA)
      || (ms.l2.reading_q && ms.l2.addr_q != {ms.coherent_bus.req_q.addr[30:6], ms.coherent_bus.word_q})
      || (ms.l2.reading_q && ms.l2.count_q != ms.coherent_bus.words_q)
      || (ms.l2.writing_q && ms.l2.addr_q != {ms.coherent_bus.evict_q ? ms.coherent_bus.req_q.victim
              : ms.coherent_bus.req_q.addr[30:6], ms.coherent_bus.write_word_q})
      || (ms.l2.writing_q && ms.l2.count_q != ms.coherent_bus.write_word_q)
      || (bus_state == BUS_DATA
          && ms.coherent_bus.word_q != ms.coherent_bus.req_q.addr[5:3] + ms.coherent_bus.words_q);
  // A line that memory is still to get is the last write, and nobody can change it.
  assign copies_wrong = (evicting && holds != '0)
      || (bus_busy && bus_state inside {[BUS_DATA:BUS_WRITE_DATA]} && ms.coherent_bus.copy_q && bus_on_line
          && ((holds & owns) != '0
              || ((bus_state inside {BUS_MEM_WRITE, BUS_WRITE_DATA}
                   || (3'(watch_q[5:3] - ms.coherent_bus.req_q.addr[5:3]) < ms.coherent_bus.words_q))
                  && ms.coherent_bus.copy_data[watch_q[5:3]][watch_bit_q] != latest_q)));
  // While a line is written, memory has the words before `write_word_q`.
  logic written_wrong;
  assign written_wrong = exists_q && ms.l2.writing_q && ms.l2.addr_q[30:6] == watch_q[30:6]
      && ms.coherent_bus.write_word_q > watch_q[5:3] && ms.l2.bit_q != latest_q;

  always_comb begin
    lemma = '1;
    if (!rst) begin
      lemma[0] = ram_bits_wrong == '0;
      lemma[1] = !memory_old;
      lemma[2] = !bus_busy || (port != '0 && (port & (port - 1'b1)) == '0);
      lemma[3] = waits_wrong == '0;
      lemma[4] = fill_wrong == '0;
      lemma[5] = exists_q || holds == '0;
      lemma[6] = evict_wrong == '0;
      lemma[7] = supply_wrong == '0;
      lemma[8] = order_wrong == '0 && starts_wrong == '0;
      lemma[9] = fills_wrong == '0;
      lemma[10] = output_wrong == '0;
      lemma[11] = !read_wrong;
      lemma[12] = !memory_steps_wrong;
      lemma[13] = !copies_wrong;
      lemma[14] = !written_wrong;
      lemma[16] = uncleared == '0;
      lemma[17] = !pulses_wrong;
      lemma[18] = mirror_wrong == '0;
      lemma[19] = state_wrong == '0;
      lemma[20] = grants_wrong == '0;
      lemma[21] = snoops_wrong == '0;
      lemma[22] = !errors_wrong;
      lemma[23] = reserves_wrong == '0;
      lemma[24] = locks_wrong == '0;
      lemma[25] = watches_wrong == '0;
      lemma[26] = fetch_steps_wrong == '0;
      lemma[27] = fetched_wrong == '0;
      lemma[28] = fetch_source_wrong == '0;
      lemma[15] = (evicts_own & in_set) == '0
          && !(finds_wrong && ms.snoop_addr[30:6] == watch_q[30:6]);
    end
  end

  // A core reads what another has written, and so on.
  logic [HARTS-1:0] written_q;  // who wrote the bit last
  logic             flipped_q;
  always_ff @(posedge clk) begin
    if (rst) {written_q, flipped_q} <= '0;
    else if (writes_bit != '0) begin
      written_q <= writes_bit;
      for (int h = 0; h < HARTS; h++) if (writes_bit[h] && wbit_q[h] != latest_q) flipped_q <= 1'b1;
    end
  end
  always_comb begin
    reached = '0;
    if (!rst) begin
      reached[0] = flipped_q && (reads_bit & ~written_q) != '0 && written_q != '0;
      reached[1] = &holds;
      for (int h = 0; h < HARTS; h++) begin
        if (writes_line[h] && op_q[h] == DMEM_SC) reached[2] = 1'b1;
        if (on_line[h] && op_q[h] == DMEM_SC && d_sc_fail[h] && be_q[h] != '0) reached[3] = 1'b1;
        if (writes_line[h] && op_q[h] == DMEM_AMO) reached[4] = 1'b1;
        if (on_fetch[h] && !i_err[h] && !abandoned_q[h] && flipped_q) reached[5] = 1'b1;
        if (on_line[h] && d_err[h]) reached[6] = 1'b1;
        if (reads_bit[h] && written_q[h] && !holds[h]) reached[7] = 1'b1;
      end
    end
  end
endmodule
