// Joins the memory port of memory_system.sv, which moves lines in the core's clock,
// to LiteDRAM's native port, which moves doublewords in the controller's.
//
// The native port takes commands, and answers those to one bank in order; a line is
// in one bank, and the port waits before it changes banks. It takes a write's data
// some time after the command, without looking whether it is there, and gives read
// data without asking. So a write is sent on once all of its line is here, and there
// is room for all of the one read that can be under way.
//
// Beyond the end of the RAM a read gives errors, at once. Nothing writes there, as
// caches only write lines that they could read.
module dram_bridge #(
    parameter int SIZE_BITS = 27  // of the RAM's size in bytes
) (
    input logic clk,
    input logic rst,

    input  logic        mem_req_valid,
    output logic        mem_req_ready,
    input  logic        mem_req_we,
    input  logic [30:6] mem_req_line,
    output logic        mem_rvalid,
    output logic [63:0] mem_rdata,
    output logic        mem_rerr,
    input  logic        mem_wvalid,
    output logic        mem_wready,
    input  logic [63:0] mem_wdata,

    input  logic                 dram_clk,
    input  logic                 dram_rst,
    output logic                 dram_cmd_valid,
    input  logic                 dram_cmd_ready,
    output logic                 dram_cmd_we,
    output logic [SIZE_BITS-1:3] dram_cmd_addr,
    output logic                 dram_wdata_valid,
    input  logic                 dram_wdata_ready,
    output logic [63:0]          dram_wdata,
    input  logic                 dram_rdata_valid,
    input  logic [63:0]          dram_rdata
);
  // ------------------------------------------------------ the core's clock

  typedef enum logic [1:0] {
    IDLE,
    READ,
    WRITE,
    REFUSE
  } state_t;

  state_t               state_q;
  logic [2:0]           word_q;
  logic [SIZE_BITS-1:6] line_q;
  logic                 send, send_ready, data_ready, in_range, accept, moved, read_valid;

  assign in_range      = mem_req_line[30:SIZE_BITS] == '0;
  assign mem_req_ready = state_q == IDLE && send_ready;
  assign accept        = mem_req_valid && mem_req_ready;
  assign mem_wready    = state_q == WRITE && data_ready && send_ready;
  assign mem_rvalid    = read_valid || state_q == REFUSE;
  assign mem_rerr      = state_q == REFUSE;
  assign moved         = mem_rvalid || (mem_wvalid && mem_wready);

  // A write goes on with its last word.
  assign send = state_q == IDLE ? accept && !mem_req_we && in_range
                                : mem_wvalid && mem_wready && word_q == '1;

  always_ff @(posedge clk) begin
    if (rst) begin
      state_q <= IDLE;
      word_q  <= '0;
    end else begin
      if (accept) state_q <= mem_req_we ? WRITE : in_range ? READ : REFUSE;
      if (moved) begin
        word_q <= word_q + 3'd1;
        if (word_q == '1) state_q <= IDLE;
      end
    end
    if (accept) line_q <= mem_req_line[SIZE_BITS-1:6];
  end

  // ------------------------------------------------------------- crossings

  logic                 cmd_valid, cmd_done;
  logic [SIZE_BITS-1:6] cmd_line;
  logic [2:0]           cmd_word_q;

  afifo #(
      .WIDTH(1 + SIZE_BITS - 6),
      .DEPTH(4)
  ) commands (
      .wclk(clk),
      .wrst(rst),
      .wvalid(send),
      .wready(send_ready),
      .wdata(state_q == IDLE ? {1'b0, mem_req_line[SIZE_BITS-1:6]} : {1'b1, line_q}),
      .rclk(dram_clk),
      .rrst(dram_rst),
      .rvalid(cmd_valid),
      .rready(cmd_done),
      .rdata({dram_cmd_we, cmd_line})
  );

  afifo #(
      .DEPTH(16)
  ) writes (
      .wclk(clk),
      .wrst(rst),
      .wvalid(mem_wvalid && mem_wready),
      .wready(data_ready),
      .wdata(mem_wdata),
      .rclk(dram_clk),
      .rrst(dram_rst),
      .rvalid(dram_wdata_valid),
      .rready(dram_wdata_ready),
      .rdata(dram_wdata)
  );

  afifo #(
      .DEPTH(8)
  ) reads (
      .wclk(dram_clk),
      .wrst(dram_rst),
      .wvalid(dram_rdata_valid),
      /* verilator lint_off PINCONNECTEMPTY */
      .wready(),  // always: see the top
      /* verilator lint_on PINCONNECTEMPTY */
      .wdata(dram_rdata),
      .rclk(clk),
      .rrst(rst),
      .rvalid(read_valid),
      .rready(1'b1),
      .rdata(mem_rdata)
  );

  // ------------------------------------------------- the controller's clock

  assign dram_cmd_valid = cmd_valid;
  assign dram_cmd_addr  = {cmd_line, cmd_word_q};
  assign cmd_done       = dram_cmd_ready && cmd_word_q == '1;

  always_ff @(posedge dram_clk)
    if (dram_rst) cmd_word_q <= '0;
    else if (cmd_valid && dram_cmd_ready) cmd_word_q <= cmd_word_q + 3'd1;
endmodule
