// The branch predictor: a direct-mapped table with one branch or jump for each
// doubleword of code, and a two-bit counter. It may be wrong in any way, even
// about where there are branches, so execute checks every prediction. Hence
// partial tags, and no reset, which lets an FPGA use LUT RAM.
module btb #(
    parameter int ENTRIES = 128,
    parameter int TAG_BITS = 10
) (
    input logic clk,

    /* verilator lint_off UNUSEDSIGNAL */  // the tag is partial
    input  logic [63:3] lookup_addr,
    output logic        hit,
    output logic [1:0]  offset,   // the halfword the branch ends in
    output logic [1:0]  count,    // 2 and 3 predict taken
    output logic [63:0] target,

    input logic        write,
    input logic [63:1] write_addr,  // the last halfword of the branch
    input logic [1:0]  write_count,
    input logic [63:0] write_target
    /* verilator lint_on UNUSEDSIGNAL */
);
  localparam int INDEX_BITS = $clog2(ENTRIES);
  localparam int TAG_LOW = 3 + INDEX_BITS;

  // Sv39 addresses are 39 bits, sign-extended. Others are never predicted right.
  typedef struct packed {
    logic [TAG_BITS-1:0] tag;
    logic [1:0]          offset;
    logic [1:0]          count;
    logic [38:1]         target;
  } entry_t;

  entry_t entries[ENTRIES];
  entry_t found;

  initial for (int i = 0; i < ENTRIES; i++) entries[i] = '0;

  assign found  = entries[lookup_addr[3+:INDEX_BITS]];
  assign hit    = found.tag == lookup_addr[TAG_LOW+:TAG_BITS];
  assign offset = found.offset;
  assign count  = found.count;
  assign target = {{25{found.target[38]}}, found.target, 1'b0};

  always_ff @(posedge clk)
    if (write)
      entries[write_addr[3+:INDEX_BITS]] <= '{
          tag: write_addr[TAG_LOW+:TAG_BITS],
          offset: write_addr[2:1],
          count: write_count,
          target: write_target[38:1]
      };
endmodule
