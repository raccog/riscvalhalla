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
    parameter int WAYS = 4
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
    output logic [7:0] reached  // what must be possible, or the rules would say nothing
);
  // ---------------------------------------------------------- what is watched

  logic [30:3] watch_q;
  logic [5:0]  watch_bit_q;
  logic        exists_q;
  logic        latest_q;  // the bit as the last write by any core left it

  always_ff @(posedge clk)
    if (rst) begin
      watch_q     <= in_watch;
      watch_bit_q <= in_watch_bit;
      exists_q    <= in_exists;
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
        d_be[h]   = in_be[h];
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
  assign ms.l2.watch         = rst ? in_watch : watch_q;
  assign ms.l2.watch_bit     = watch_bit_q;
  assign ms.l2.watch_exists  = exists_q;
  assign ms.l2.watch_initial = in_initial;

  // ------------------------------------------- the states of the line watched

  logic [HARTS-1:0][WAYS-1:0] held, owned;
  logic [HARTS-1:0]           holds, owns, twice;
  for (genvar h = 0; h < HARTS; h++) begin : g_states
    for (genvar w = 0; w < WAYS; w++) begin : g_way
      line_state_t state;
      assign state = ms.g_hart[h].dcache.g_way[w].line_q[watch_q[11:6]];
      assign held[h][w] = !ms.g_hart[h].dcache.init_q && state != LINE_INVALID
          && ms.g_hart[h].dcache.g_way[w].tag_q[watch_q[11:6]] == watch_q[30:12];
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
