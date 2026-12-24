// The caches of all cores, the one that they share, and what joins them to each other,
// to memory and to devices. For the buses see core.sv and coherent_bus.sv.
module memory_system
  import riscv_pkg::*;
#(
    parameter int HARTS = 1,
    parameter int WAYS = 4,       // of each core's caches, of 4 KiB
    parameter int L2_SETS = 1024  // of the shared one, of 256 bytes
) (
    /* verilator lint_off UNUSEDSIGNAL */  // bits 2:0 of the addresses are 0
    input logic clk,
    input logic rst,

    input  logic     [HARTS-1:0]       fence_i,
    input  logic     [HARTS-1:0]       imem_req_valid,
    output logic     [HARTS-1:0]       imem_req_ready,
    input  logic     [HARTS-1:0][63:0] imem_req_addr,
    output logic     [HARTS-1:0]       imem_resp_valid,
    output logic     [HARTS-1:0][63:0] imem_resp_rdata,
    output logic     [HARTS-1:0]       imem_resp_err,

    input  logic     [HARTS-1:0]       dmem_req_valid,
    output logic     [HARTS-1:0]       dmem_req_ready,
    input  logic     [HARTS-1:0]       dmem_req_we,
    input  dmem_op_t [HARTS-1:0]       dmem_req_op,
    input  logic     [HARTS-1:0][63:0] dmem_req_addr,
    input  logic     [HARTS-1:0][7:0]  dmem_req_be,
    input  logic     [HARTS-1:0][63:0] dmem_req_wdata,
    output logic     [HARTS-1:0]       dmem_resp_valid,
    output logic     [HARTS-1:0][63:0] dmem_resp_rdata,
    output logic     [HARTS-1:0]       dmem_resp_err,
    output logic     [HARTS-1:0]       dmem_resp_sc_fail,

    // Memory. A request reads a line, and is answered with its eight doublewords, from
    // the one at the address on and round, each with `mem_rerr` if there is no memory.
    // Two lines can be under way, and come in the order in which they were asked for.
    // Lines are written in order from the first doubleword on, with the address beside
    // the data. A read may overtake a write that has not taken its last word. The
    // cache never has both for one line.
    output logic        mem_req_valid,
    input  logic        mem_req_ready,
    output logic [63:0] mem_req_addr,
    input  logic        mem_rvalid,
    input  logic [63:0] mem_rdata,
    input  logic        mem_rerr,
    output logic        mem_wvalid,
    input  logic        mem_wready,
    output logic [63:0] mem_waddr,
    output logic [63:0] mem_wdata,

    output logic        io_req_valid,
    input  logic        io_req_ready,
    output logic        io_req_fetch,
    output logic        io_req_we,
    output logic [63:0] io_req_addr,
    output logic [7:0]  io_req_be,
    output logic [63:0] io_req_wdata,
    input  logic        io_resp_valid,
    input  logic [63:0] io_resp_rdata,
    input  logic        io_resp_err,

    output logic idle  // nothing is under way outside the cores' own caches
    /* verilator lint_on UNUSEDSIGNAL */
);
  // The data caches come first, then the instruction caches.
  logic        [2*HARTS-1:0]    bus_valid, bus_grant, fill_valid, done;
  bus_req_t    [2*HARTS-1:0]    bus_req;
  logic        [2:0]            fill_word;
  logic        [63:0]           fill_data;
  logic                         done_err;
  line_state_t                  done_state;
  logic        [HARTS-1:0]      snoop_valid, snoop_done, snoop_shared, snoop_dirty, out_valid;
  bus_op_t                      snoop_op;
  logic        [30:3]           snoop_addr;
  logic        [HARTS-1:0][63:0] out_data;

  logic        l2_req_valid, l2_req_ready, l2_req_we, l2_rvalid, l2_rerr, l2_wvalid, l2_wready;
  logic [30:3] l2_req_addr;
  logic [63:0] l2_rdata, l2_wdata;
  logic        bus_idle, l2_quiet;

  for (genvar h = 0; h < HARTS; h++) begin : g_hart
    dcache #(
        .WAYS(WAYS)
    ) dcache (
        .clk,
        .rst,
        .req_valid(dmem_req_valid[h]),
        .req_ready(dmem_req_ready[h]),
        .req_we(dmem_req_we[h]),
        .req_op(dmem_req_op[h]),
        .req_addr(dmem_req_addr[h][63:3]),
        .req_be(dmem_req_be[h]),
        .req_wdata(dmem_req_wdata[h]),
        .resp_valid(dmem_resp_valid[h]),
        .resp_rdata(dmem_resp_rdata[h]),
        .resp_err(dmem_resp_err[h]),
        .resp_sc_fail(dmem_resp_sc_fail[h]),
        .bus_valid(bus_valid[h]),
        .bus_req(bus_req[h]),
        .bus_grant(bus_grant[h]),
        .fill_valid(fill_valid[h]),
        .fill_word,
        .fill_data,
        .done(done[h]),
        .done_err,
        .done_state,
        .snoop_valid(snoop_valid[h]),
        .snoop_op,
        .snoop_addr,
        .snoop_done(snoop_done[h]),
        .snoop_shared(snoop_shared[h]),
        .snoop_dirty(snoop_dirty[h]),
        .out_valid(out_valid[h]),
        .out_data(out_data[h])
    );

    icache #(
        .WAYS(WAYS)
    ) icache (
        .clk,
        .rst,
        .flush(fence_i[h]),
        .req_valid(imem_req_valid[h]),
        .req_ready(imem_req_ready[h]),
        .req_addr(imem_req_addr[h][63:3]),
        .resp_valid(imem_resp_valid[h]),
        .resp_rdata(imem_resp_rdata[h]),
        .resp_err(imem_resp_err[h]),
        .bus_valid(bus_valid[HARTS+h]),
        .bus_req(bus_req[HARTS+h]),
        .bus_grant(bus_grant[HARTS+h]),
        .fill_valid(fill_valid[HARTS+h]),
        .fill_word,
        .fill_data,
        .done(done[HARTS+h]),
        .done_err
    );
  end

  coherent_bus #(
      .HARTS(HARTS)
  ) coherent_bus (
      .clk,
      .rst,
      .req_valid(bus_valid),
      .req(bus_req),
      .grant(bus_grant),
      .fill_valid,
      .fill_word,
      .fill_data,
      .done,
      .done_err,
      .done_state,
      .snoop_valid,
      .snoop_op,
      .snoop_addr,
      .snoop_done,
      .snoop_shared,
      .snoop_dirty,
      .out_valid,
      .out_data,
      .mem_req_valid(l2_req_valid),
      .mem_req_ready(l2_req_ready),
      .mem_req_we(l2_req_we),
      .mem_req_addr(l2_req_addr),
      .mem_rvalid(l2_rvalid),
      .mem_rdata(l2_rdata),
      .mem_rerr(l2_rerr),
      .mem_wvalid(l2_wvalid),
      .mem_wready(l2_wready),
      .mem_wdata(l2_wdata),
      .io_req_valid,
      .io_req_ready,
      .io_req_fetch,
      .io_req_we,
      .io_req_addr,
      .io_req_be,
      .io_req_wdata,
      .io_resp_valid,
      .io_resp_rdata,
      .io_resp_err,
      .idle(bus_idle)
  );

  l2cache #(
      .SETS(L2_SETS)
  ) l2 (
      .clk,
      .rst,
      .up_req_valid(l2_req_valid),
      .up_req_ready(l2_req_ready),
      .up_req_we(l2_req_we),
      .up_req_addr(l2_req_addr),
      .up_rvalid(l2_rvalid),
      .up_rdata(l2_rdata),
      .up_rerr(l2_rerr),
      .up_wvalid(l2_wvalid),
      .up_wready(l2_wready),
      .up_wdata(l2_wdata),
      .mem_req_valid,
      .mem_req_ready,
      .mem_req_addr(mem_req_addr[30:3]),
      .mem_rvalid,
      .mem_rdata,
      .mem_rerr,
      .mem_wvalid,
      .mem_wready,
      .mem_wline(mem_waddr[30:6]),
      .mem_wdata,
      .quiet(l2_quiet)
  );

  assign mem_req_addr[63:31] = CACHEABLE;
  assign mem_req_addr[2:0]   = '0;
  assign mem_waddr[63:31]    = CACHEABLE;
  assign mem_waddr[5:0]      = '0;
  assign idle                = bus_idle && l2_quiet;
endmodule
