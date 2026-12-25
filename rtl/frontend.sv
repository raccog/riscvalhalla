// Instruction fetch: predicts where the program goes, fetches doublewords along
// that path into a queue, and cuts them into instructions.
//
// Everything here is speculative until `redirect` says otherwise.
module frontend
  import riscv_pkg::*;
(
    input logic        clk,
    input logic        rst,
    input logic [63:0] reset_pc,

    // Drops everything fetched and starts again at `redirect_pc`.
    input logic        redirect,
    input logic [63:0] redirect_pc,

    output logic        imem_req_valid,
    input  logic        imem_req_ready,
    output logic [63:0] imem_req_addr,
    input  logic        imem_resp_valid,
    input  logic [63:0] imem_resp_rdata,
    input  logic        imem_resp_err,

    // The instruction TLB.
    output logic        tlb_req,
    output logic [63:3] tlb_va,
    input  logic        tlb_hit,
    input  logic        tlb_fault,
    input  logic [63:3] tlb_pa,
    input  logic        tlb_mtag,
    // Its walk ended in a fault, of either kind.
    input  logic        walk_fault,
    input  logic        walk_fault_pte,
    output logic        walk_cancel,

    // One instruction, which leaves in the cycle that `ready` is high.
    output logic        valid,
    input  logic        ready,
    output logic [63:0] pc,
    output logic [63:0] next_pc,     // of the instruction after it in memory
    output logic [31:0] insn,        // the upper half is 0 if compressed
    output prediction_t prediction,
    output logic        mtag,        // all of it is from pages with MTAG
    output logic        fault,       // it could not be fetched
    output logic        fault_page,  // a page fault rather than an access fault
    output logic [63:0] fault_addr,

    // What execute learned of a branch or jump that was taken, and where it went, and of
    // whether one was taken.
    input logic                  train,
    input logic                  train_keep,   // or there is none here: forget it
    input logic [63:1]           train_addr,
    input flow_t                 train_flow,
    input logic [63:0]           train_target,
    input logic                  train_count,
    input logic [COUNT_BITS-1:0] train_index,
    input logic [1:0]            train_new,

    // With a `redirect` for a wrong prediction: what the predictor should have seen of
    // the program by then, and, for a call, its return address.
    input logic        repair,
    input past_t       repair_past,
    input logic        repair_call,
    input logic [38:1] repair_return
);
  localparam int DEPTH = 4;
  // Requests whose answers are still to come, wanted or not.
  localparam int MAX_IN_FLIGHT = 4;

  // Room is taken in the queue when a doubleword is requested.
  typedef struct packed {
    logic        done;
    logic        fault;
    logic        fault_page;
    logic        branch;   // the predictor knows a branch here, ending at `offset`
    logic        taken;    // and what follows it in the queue is its target
    logic [1:0]  offset;
    logic [63:0] target;
    logic [COUNT_BITS-1:0] index;
    logic [1:0]  count;
    past_t       past;
    logic        mtag;
    logic [63:0] data;
  } entry_t;

  entry_t     queue_q[DEPTH];
  logic [1:0] head_q, tail_q, fill_q;
  logic [2:0] used_q;
  logic [2:0] in_flight_q, unwanted_q;

  // ---------------------------------------------------------------- fetch

  logic [63:1] fetch_pc_q, fetch_pc_next;
  logic        stopped_q;  // after a fault there is nothing to fetch
  logic        accept, response, push, push_fault, restart;

  assign tlb_req        = !stopped_q && used_q != 3'(DEPTH);
  assign tlb_va         = fetch_pc_q[63:3];
  assign imem_req_valid = tlb_hit && in_flight_q != 3'(MAX_IN_FLIGHT);
  assign imem_req_addr  = {tlb_pa, 3'b000};
  assign accept         = imem_req_valid && imem_req_ready;
  assign push_fault     = tlb_req && (tlb_fault || walk_fault);
  assign push           = accept || push_fault;
  assign response       = imem_resp_valid && unwanted_q == '0;

  logic                  btb_hit, btb_here, btb_taken, btb_write;
  flow_t                 btb_flow;
  logic [1:0]            btb_offset, btb_count;
  logic [COUNT_BITS-1:0] btb_index;
  logic [63:0]           btb_target, target;

  assign btb_here  = btb_hit && btb_offset >= fetch_pc_q[2:1];
  assign btb_taken = btb_here && (btb_flow != FLOW_BRANCH || btb_count[1]);

  // Calls that are fetched leave their return addresses on a small stack, which wraps
  // round, and returns take them off. Both may turn out not to be on the program's way.
  // Then execute puts the top back where it was, though not what has been written over.
  past_t       past_q, past_next, past_after;  // the second is after this fetch
  logic [38:1] returns_q[RETURNS];
  logic [38:1] return_top;
  logic [38:1] after_call;

  assign return_top = returns_q[past_q.return_top];
  assign target     = btb_flow == FLOW_RETURN ? {{25{return_top[38]}}, return_top, 1'b0} : btb_target;
  assign after_call = {fetch_pc_q[38:3] + 36'(btb_offset == 2'd3), btb_offset + 2'd1};

  always_comb begin
    past_after = past_q;
    if (btb_here && btb_flow == FLOW_BRANCH)
      past_after.history = {past_q.history[HISTORY-2:0], btb_taken};
    if (btb_here && btb_flow == FLOW_CALL) past_after.return_top = past_q.return_top + 1'b1;
    if (btb_here && btb_flow == FLOW_RETURN) past_after.return_top = past_q.return_top - 1'b1;

    past_next = past_q;
    if (repair) past_next = repair_past;
    else if (accept && !restart) past_next = past_after;
    if (rst) past_next = '0;
  end

  always_ff @(posedge clk) begin
    past_q <= past_next;
    if (repair ? repair_call : accept && !restart && btb_here && btb_flow == FLOW_CALL)
      returns_q[repair ? repair_past.return_top : past_after.return_top]
          <= repair ? repair_return : after_call;
  end

  // A misplaced prediction (below) is removed, or it would be made again.
  logic misplaced;

  btb btb (
      .clk,
      .lookup_next(fetch_pc_next[63:3]),
      .history_next(past_next.history),
      .lookup_addr(fetch_pc_q[63:3]),
      .history(past_q.history),
      .hit(btb_hit),
      .flow(btb_flow),
      .offset(btb_offset),
      .target(btb_target),
      .index(btb_index),
      .count(btb_count),
      .write(btb_write),
      .write_valid(train && train_keep),
      .write_addr(train ? train_addr : pc[63:1]),
      .write_flow(train_flow),
      .write_target(train_target),
      .count_write(train_count),
      .count_index(train_index),
      .count_new(train_new)
  );

  // --------------------------------------------------------- instructions

  // `pc_q` is the address of the next instruction, which starts in the entry at
  // the head and may end in the one after.
  logic [63:0] pc_q;
  entry_t      head, second;
  logic        wide, split, pop_head, pop_second;
  logic [1:0]  first_half, last_half;
  logic [15:0] low, high;

  assign head       = queue_q[head_q];
  assign second     = queue_q[head_q+2'd1];
  assign first_half = pc_q[2:1];
  assign low        = head.data[{first_half, 4'b0}+:16];
  assign wide       = low[1:0] == 2'b11;
  assign split      = wide && first_half == 2'd3;
  assign last_half  = first_half + 2'(wide);
  assign high       = split ? second.data[15:0] : head.data[{first_half + 2'd1, 4'b0}+:16];

  // The predictor was wrong about where the instructions are, and what follows
  // in the queue is not the second half of this one.
  assign misplaced = used_q != '0 && head.done && !head.fault && head.taken
      && head.offset == first_half && wide;
  assign btb_write = train || misplaced;

  assign valid = used_q != '0 && head.done && !misplaced
      && (head.fault || !split || (used_q != 3'd1 && second.done));
  assign fault      = head.fault || (split && second.fault);
  assign fault_page = head.fault ? head.fault_page : second.fault_page;
  assign fault_addr = head.fault ? pc_q : pc_q + 64'd2;

  assign pc      = pc_q;
  assign next_pc = pc_q + (wide ? 64'd4 : 64'd2);
  assign insn    = {wide ? high : 16'b0, low};
  assign mtag    = head.mtag && (!split || second.mtag);

  /* verilator lint_off UNUSEDSIGNAL */
  entry_t last;  // which has the end of it
  /* verilator lint_on UNUSEDSIGNAL */
  assign last       = split ? second : head;
  assign prediction = '{
      hit: last.branch && last.offset == last_half,
      taken: last.taken && last.offset == last_half,
      target: last.target,
      index: last.index,
      count: last.count,
      past: last.past
  };

  assign pop_head   = valid && ready && (split || last_half == 2'd3 || prediction.taken);
  assign pop_second = pop_head && split && prediction.taken;

  // -------------------------------------------------------------- control

  logic [63:0] restart_pc;
  logic [2:0]  in_flight_next;

  // Training has the predictor's write port first; the misplaced prediction is
  // still there in the next cycle.
  assign restart        = redirect || (misplaced && !train);
  assign restart_pc     = redirect ? redirect_pc : pc_q;
  assign walk_cancel    = restart;
  assign in_flight_next = in_flight_q + 3'(accept) - 3'(imem_resp_valid);

  always_comb begin
    fetch_pc_next = fetch_pc_q;
    if (rst) fetch_pc_next = reset_pc[63:1];
    else if (restart) fetch_pc_next = restart_pc[63:1];
    else if (accept) fetch_pc_next = btb_taken ? target[63:1] : {fetch_pc_q[63:3] + 61'd1, 2'b00};
  end

  always_ff @(posedge clk) begin
    fetch_pc_q <= fetch_pc_next;

    if (rst) begin
      in_flight_q <= '0;
      unwanted_q  <= '0;
    end else begin
      in_flight_q <= in_flight_next;
      if (restart) unwanted_q <= in_flight_next;
      else if (imem_resp_valid && unwanted_q != '0) unwanted_q <= unwanted_q - 3'd1;
    end

    if (rst || restart) begin
      pc_q       <= rst ? reset_pc : restart_pc;
      stopped_q  <= 1'b0;
      head_q     <= '0;
      tail_q     <= '0;
      fill_q     <= '0;
      used_q     <= '0;
    end else begin
      if (push_fault) stopped_q <= 1'b1;
      if (push) tail_q <= tail_q + 2'd1;
      if (response) fill_q <= fill_q + 2'd1;
      if (valid && ready) pc_q <= prediction.taken ? prediction.target : next_pc;
      head_q <= head_q + 2'(pop_head) + 2'(pop_second);
      used_q <= used_q + 3'(push) - 3'(pop_head) - 3'(pop_second);
    end

    if (push)
      queue_q[tail_q] <= '{
          done: push_fault,
          fault: push_fault,
          fault_page: tlb_fault || !walk_fault_pte,
          branch: btb_hit,
          taken: btb_taken,
          offset: btb_offset,
          target: target,
          index: btb_index,
          count: btb_count,
          past: past_q,
          mtag: tlb_mtag,
          data: '0
      };
    if (response) begin
      queue_q[fill_q].done       <= 1'b1;
      queue_q[fill_q].fault      <= imem_resp_err;
      queue_q[fill_q].fault_page <= 1'b0;
      queue_q[fill_q].data       <= imem_resp_rdata;
    end
  end
endmodule
