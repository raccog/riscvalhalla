// The branch predictor: a direct-mapped table with one branch or jump for each
// doubleword of code, and a table of two-bit counters that say whether the branch there
// is taken, looked up by its address and the way the last branches went. It may be wrong
// in any way, even about where there are branches, so execute checks every prediction.
// Hence partial tags, and no reset, which lets an FPGA use block RAM.
//
// Both are read for the next cycle's address, which is why that is asked for too.
module btb
  import riscv_pkg::*;
#(
    parameter int ENTRIES  = 512,
    parameter int TAG_BITS = 10
) (
    input logic clk,

    /* verilator lint_off UNUSEDSIGNAL */  // the tag is partial
    input  logic [63:3]           lookup_next,  // `lookup_addr` in the next cycle
    input  logic [HISTORY-1:0]    history_next,
    input  logic [63:3]           lookup_addr,
    input  logic [HISTORY-1:0]    history,
    output logic                  hit,
    output flow_t                 flow,
    output logic [1:0]            offset,   // the halfword the branch ends in
    output logic [63:0]           target,
    output logic [COUNT_BITS-1:0] index,    // of the counter
    output logic [1:0]            count,    // 2 and 3 predict taken

    input logic        write,
    input logic        write_valid,  // or remove the entry
    input logic [63:1] write_addr,   // the last halfword of the branch
    input flow_t       write_flow,
    input logic [63:0] write_target,
    /* verilator lint_on UNUSEDSIGNAL */

    input logic                  count_write,
    input logic [COUNT_BITS-1:0] count_index,
    input logic [1:0]            count_new
);
  localparam int INDEX_BITS = $clog2(ENTRIES);
  localparam int TAG_LOW = 3 + INDEX_BITS;

  // Sv39 addresses are 39 bits, sign-extended. Others are never predicted right.
  typedef struct packed {
    logic                valid;
    logic [TAG_BITS-1:0] tag;
    flow_t               flow;
    logic [1:0]          offset;
    logic [38:1]         target;
  } entry_t;

  (* ram_style = "block" *)logic [$bits(entry_t)-1:0] entries[ENTRIES];
  (* ram_style = "block" *)logic [1:0] counts[2**COUNT_BITS];
  entry_t found, written;
  logic   removed_q;

  initial begin
    for (int i = 0; i < ENTRIES; i++) entries[i] = '0;
    for (int i = 0; i < 2 ** COUNT_BITS; i++) counts[i] = 2'd1;
  end

  // The history goes to the upper bits, where addresses near each other are the same.
  function automatic logic [COUNT_BITS-1:0] count_at(logic [COUNT_BITS-1:0] addr,
                                                     logic [HISTORY-1:0] past);
    return addr ^ {past, {COUNT_BITS - HISTORY{1'b0}}};
  endfunction

  // Reading an entry that is being written gives the old one. That must not be used if the
  // entry is being removed, or a prediction that fetch has just removed would be made again
  // for ever. Otherwise it does no harm, and in a short loop it is mostly the same as the
  // new one. Nor does an old count.
  assign hit    = found.valid && !removed_q && found.tag == lookup_addr[TAG_LOW+:TAG_BITS];
  assign flow   = found.flow;
  assign offset = found.offset;
  assign target = {{25{found.target[38]}}, found.target, 1'b0};
  assign index  = count_at(lookup_addr[3+:COUNT_BITS], history);

  assign written = '{
      valid: write_valid,
      tag: write_addr[TAG_LOW+:TAG_BITS],
      flow: write_flow,
      offset: write_addr[2:1],
      target: write_target[38:1]
  };

  always_ff @(posedge clk) begin
    found     <= entries[lookup_next[3+:INDEX_BITS]];
    count     <= counts[count_at(lookup_next[3+:COUNT_BITS], history_next)];
    removed_q <= write && !write_valid && write_addr[3+:INDEX_BITS] == lookup_next[3+:INDEX_BITS];
    if (write) entries[write_addr[3+:INDEX_BITS]] <= written;
    if (count_write) counts[count_index] <= count_new;
  end
endmodule
