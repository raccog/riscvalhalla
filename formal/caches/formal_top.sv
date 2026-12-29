// caches_check.sv for a model checker: reset in the first cycle and never again, all else
// starting with any value, and one output that is 1 when a rule chosen by RULES is broken.
module formal_top
  import riscv_pkg::*;
#(
    parameter int HARTS = 2,
    parameter int SET = 0,
    parameter int WORD = 0,
    parameter int BIT = 0,
    parameter int TAG_BITS = 19,  // how many of a tag's bits may be 1; 19 is all
    parameter logic [9:0] RULES = '1,
    parameter logic [31:0] LEMMAS = '0,  // or one of these steps of the proof is wrong
    parameter logic [7:0] REACH = '0,   // or one of these is reached
    // What has been proved already, and may be used.
    parameter logic [9:0] KNOWN_RULES = '0,
    parameter logic [31:0] KNOWN_LEMMAS = '0,
    parameter bit CONSISTENT = 1'b0,  // lemma 15, for all sets
    // Instead of reset, start in any state from which the KNOWN ones hold for this many
    // cycles, and fail only in the one after. If that cannot be, they always hold, if they
    // do in the first cycles after reset.
    parameter int INDUCTION = 0
) (
    input logic clk,
    input logic in_reset,  // for INDUCTION only
    input logic [30:3] in_watch,
    input logic        in_exists,
    input logic        in_initial,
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
    output logic fail
);
  logic running_q = 1'b0;
  always_ff @(posedge clk) running_q <= 1'b1;

  // Then there is no reset, but Yosys must not know: it would take registers that only a
  // reset sets for ones without a value.
  if (INDUCTION != 0) always_comb assume (!in_reset);

  logic [3:0] step_q = 4'd0;
  logic       starts, may_fail;
  always_ff @(posedge clk) if (step_q != 4'(INDUCTION)) step_q <= step_q + 4'd1;
  assign may_fail = step_q == 4'(INDUCTION);
  assign starts   = INDUCTION != 0 && !may_fail;

  logic [9:0] bad;
  logic [31:0] lemma;
  logic [7:0] reached;
  logic       consistent;
  // Bits 63:32 only tell devices from memory, so fewer tags means none of these either.
  localparam logic [63:3] USED = TAG_BITS == 19 ? '1 : 61'({1'b1, 31'(1 << (12 + TAG_BITS)) - 31'd1} >> 3);
  logic [HARTS-1:0][63:3] data_addr, fetch_addr;
  for (genvar h = 0; h < HARTS; h++) begin : g_addr
    assign data_addr[h]  = in_addr[h] & USED;
    assign fetch_addr[h] = in_fetch_addr[h] & USED;
  end

  caches_check #(
      .HARTS(HARTS),
      .FIXED(1'b1),
      .SET(SET),
      .WORD(WORD),
      .BIT(BIT)
  ) check (
      .rst(INDUCTION == 0 ? !running_q : in_reset),
      .in_watch(in_watch & USED[30:3]),
      .in_watch_bit('0),
      .in_addr(data_addr),
      .in_fetch_addr(fetch_addr),
      .*
  );
  if (KNOWN_RULES != '0 || KNOWN_LEMMAS != '0)
    always_comb assume ((INDUCTION != 0 && !starts) || (bad & KNOWN_RULES) == '0 && (~lemma & KNOWN_LEMMAS) == '0);

  if (CONSISTENT) always_comb assume (consistent);

  assign fail = may_fail
      && ((bad & RULES) != '0 || (~lemma & LEMMAS) != '0 || (reached & REACH) != '0);
endmodule
