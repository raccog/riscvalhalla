// Joins the memory port of memory_system.sv, which moves lines in the core's clock,
// to LiteDRAM's native port, which moves doublewords in the controller's.
//
// The native port takes commands, and answers them in order: a line is in one bank, and
// the port waits before it changes banks. It takes a write's data some time after the
// command, without looking whether it is there, and gives read data without asking. So
// a write is sent on once all of its line is here, and there is room for all of the two
// reads that can be under way.
//
// Beyond the end of the RAM a read gives errors, once the reads before it are done.
// Nothing writes there, as caches only write lines that they could read.
module dram_bridge #(
    parameter int SIZE_BITS = 27  // of the RAM's size in bytes
) (
    input logic clk,
    input logic rst,

    input  logic        mem_req_valid,
    output logic        mem_req_ready,
    input  logic [30:3] mem_req_addr,
    output logic        mem_rvalid,
    output logic [63:0] mem_rdata,
    output logic        mem_rerr,
    input  logic        mem_wvalid,
    output logic        mem_wready,
    input  logic [SIZE_BITS-1:6] mem_wline,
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

  logic [1:0] reads_q;                 // under way, with one that is refused
  logic       refusing_q;
  logic [2:0] read_word_q, write_word_q;
  logic       in_range, accept, read_valid, read_done, write_last, write_done;
  logic       send, send_ready, data_ready;

  assign in_range      = mem_req_addr[30:SIZE_BITS] == '0;
  assign mem_req_ready = send_ready && !reads_q[1] && !refusing_q && (in_range || reads_q == '0);
  assign accept        = mem_req_valid && mem_req_ready;
  assign mem_rvalid    = read_valid || refusing_q;
  assign mem_rerr      = refusing_q;
  assign read_done     = mem_rvalid && read_word_q == '1;

  // A write goes on with its last word, and lets a read go first.
  assign write_last = write_word_q == '1;
  assign mem_wready = data_ready && (!write_last || (send_ready && !mem_req_valid));
  assign write_done = mem_wvalid && mem_wready && write_last;
  assign send       = (accept && in_range) || write_done;

  always_ff @(posedge clk) begin
    if (rst) begin
      reads_q      <= '0;
      refusing_q   <= 1'b0;
      read_word_q  <= '0;
      write_word_q <= '0;
    end else begin
      reads_q <= reads_q + 2'(accept) - 2'(read_done);
      if (accept && !in_range) refusing_q <= 1'b1;
      else if (read_done) refusing_q <= 1'b0;
      if (mem_rvalid) read_word_q <= read_word_q + 3'd1;
      if (mem_wvalid && mem_wready) write_word_q <= write_word_q + 3'd1;
    end
  end

  // ------------------------------------------------------------- crossings

  logic                 cmd_valid, cmd_done;
  logic [SIZE_BITS-1:6] cmd_line;
  logic [2:0]           cmd_first, cmd_word_q;

  afifo #(
      .WIDTH(1 + SIZE_BITS - 3),
      .DEPTH(4)
  ) commands (
      .wclk(clk),
      .wrst(rst),
      .wvalid(send),
      .wready(send_ready),
      .wdata(write_done ? {1'b1, mem_wline, 3'b0} : {1'b0, mem_req_addr[SIZE_BITS-1:3]}),
      .rclk(dram_clk),
      .rrst(dram_rst),
      .rvalid(cmd_valid),
      .rready(cmd_done),
      .rdata({dram_cmd_we, cmd_line, cmd_first})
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
      .DEPTH(16)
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
  assign dram_cmd_addr  = {cmd_line, cmd_first + cmd_word_q};
  assign cmd_done       = dram_cmd_ready && cmd_word_q == '1;

  always_ff @(posedge dram_clk)
    if (dram_rst) cmd_word_q <= '0;
    else if (cmd_valid && dram_cmd_ready) cmd_word_q <= cmd_word_q + 3'd1;
endmodule
