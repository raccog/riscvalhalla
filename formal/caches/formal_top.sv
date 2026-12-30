// caches_check.sv for a model checker: reset in the first cycle and never again, all else
// starting with any value, and an output for each thing that can go wrong. check.py asks for
// them one at a time.
module formal_top
  import riscv_pkg::*;
#(
    parameter int HARTS = 2,
    parameter int SET = 0,
    parameter int WORD = 0,
    parameter int BIT = 0,
    // A step of a proof by induction. Instead of reset, start in any state in which all rules
    // and lemmas hold, and fail only in the cycle after. If that cannot be, they always hold,
    // if they do in the first cycle after reset.
    parameter bit INDUCTION = 1'b0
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
    // Rules broken, lemmas that are wrong, and what can be reached, as in caches_check.sv.
    output logic [9:0]  fail_rule,
    output logic [28:0] fail_lemma,
    output logic [7:0]  reach
);
  logic running_q = 1'b0;
  always_ff @(posedge clk) running_q <= 1'b1;

  logic [9:0]  bad;
  logic [31:0] lemma;
  logic [7:0]  reached;
  logic        consistent;
  caches_check #(
      .HARTS(HARTS),
      .FIXED(1'b1),
      .SET(SET),
      .WORD(WORD),
      .BIT(BIT)
  ) check (
      .rst(INDUCTION ? in_reset : !running_q),
      .in_watch_bit('0),
      .*
  );

  if (INDUCTION) begin : g_induction
    always_comb begin
      // There is no reset, but Yosys must not know: it would take registers that only a
      // reset sets for ones without a value.
      assume (!in_reset);
      // Rule 6 is not one that must hold. `consistent` is lemma 15 for every line, not only
      // the one watched: the proof is the same for each.
      if (!running_q) assume ((bad & ~10'h40) == '0 && lemma == '1 && consistent);
    end
  end

  assign fail_rule  = running_q ? bad : '0;
  assign fail_lemma = running_q ? ~lemma[28:0] : '0;
  assign reach      = running_q ? reached : '0;
endmodule
