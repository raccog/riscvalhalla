// The core with its caches, boot ROM and devices, and a port to DRAM. The DRAM is at
// 0x8000_0000 and has a clock of its own; peripherals.sv has everything else. The
// core starts in the boot ROM.
module soc
  import riscv_pkg::*;
#(
    parameter string BOOT_ROM        = "",
    parameter int    CLOCKS_PER_TICK = 4,
    parameter int    DRAM_BITS       = 27  // of its size in bytes: 128 MiB
) (
    input  logic clk,
    input  logic rst,
    output logic uart_txd,
    input  logic uart_rxd,
    output logic retire,   // the core has finished an instruction

    // LiteDRAM's native port, 64 bits wide; see dram_bridge.sv. Reset has to be on in
    // both clocks at once.
    input  logic                 dram_clk,
    input  logic                 dram_rst,
    output logic                 dram_cmd_valid,
    input  logic                 dram_cmd_ready,
    output logic                 dram_cmd_we,
    output logic [DRAM_BITS-1:3] dram_cmd_addr,
    output logic                 dram_wdata_valid,
    input  logic                 dram_wdata_ready,
    output logic [63:0]          dram_wdata,
    input  logic                 dram_rdata_valid,
    input  logic [63:0]          dram_rdata
);
  logic        fence_i;
  logic        imem_req_valid, imem_req_ready, imem_resp_valid, imem_resp_err;
  logic [63:0] imem_req_addr, imem_resp_rdata;
  logic        dmem_req_valid, dmem_req_ready, dmem_req_we, dmem_resp_valid, dmem_resp_err;
  logic        dmem_resp_sc_fail;
  dmem_op_t    dmem_req_op;
  logic [63:0] dmem_req_addr, dmem_req_wdata, dmem_resp_rdata;
  logic [7:0]  dmem_req_be;
  logic        irq_msi, irq_mti, irq_mei, irq_sei;
  logic [63:0] mtime;

  core core (
      .clk,
      .rst,
      .reset_pc(64'h1000),
      .fence_i,
      .imem_req_valid,
      .imem_req_ready,
      .imem_req_addr,
      .imem_resp_valid,
      .imem_resp_rdata,
      .imem_resp_err,
      .dmem_req_valid,
      .dmem_req_ready,
      .dmem_req_we,
      .dmem_req_op,
      .dmem_req_addr,
      .dmem_req_be,
      .dmem_req_wdata,
      .dmem_resp_valid,
      .dmem_resp_rdata,
      .dmem_resp_err,
      .dmem_resp_sc_fail,
      .irq_msi,
      .irq_mti,
      .irq_mei,
      .irq_sei,
      .mtime,
      .retire_valid(retire),
      /* verilator lint_off PINCONNECTEMPTY */
      .retire_pc(),
      .retire_next_pc(),
      .retire_insn(),
      .retire_priv(),
      .retire_next_priv(),
      .retire_trap(),
      .retire_trap_irq(),
      .retire_trap_cause(),
      .retire_trap_tval(),
      .retire_rd_we(),
      .retire_rd(),
      .retire_rd_data(),
      .retire_store(),
      .retire_store_addr(),
      .retire_store_len(),
      .retire_store_data(),
      .retire_irq_lines(),
      .retire_mtime(),
      .sleeping()
      /* verilator lint_on PINCONNECTEMPTY */
  );

  // -------------------------------------------------------------- caches

  logic        mem_req_valid, mem_req_ready, mem_req_we;
  logic        mem_rvalid, mem_rerr, mem_wvalid, mem_wready;
  logic [63:0] mem_req_addr, mem_rdata, mem_wdata;
  logic        io_req_valid, io_req_fetch, io_req_we, io_resp_valid, io_resp_err;
  logic [63:0] io_req_addr, io_req_wdata, io_resp_rdata;
  logic [7:0]  io_req_be;

  memory_system #(
      .HARTS(1)
  ) memory_system (
      .clk,
      .rst,
      .fence_i,
      .imem_req_valid,
      .imem_req_ready,
      .imem_req_addr,
      .imem_resp_valid,
      .imem_resp_rdata,
      .imem_resp_err,
      .dmem_req_valid,
      .dmem_req_ready,
      .dmem_req_we,
      .dmem_req_op,
      .dmem_req_addr,
      .dmem_req_be,
      .dmem_req_wdata,
      .dmem_resp_valid,
      .dmem_resp_rdata,
      .dmem_resp_err,
      .dmem_resp_sc_fail,
      .mem_req_valid,
      .mem_req_ready,
      .mem_req_we,
      .mem_req_addr,
      .mem_rvalid,
      .mem_rdata,
      .mem_rerr,
      .mem_wvalid,
      .mem_wready,
      .mem_wdata,
      .io_req_valid,
      .io_req_ready(1'b1),
      .io_req_fetch,
      .io_req_we,
      .io_req_addr,
      .io_req_be,
      .io_req_wdata,
      .io_resp_valid,
      .io_resp_rdata,
      .io_resp_err,
      /* verilator lint_off PINCONNECTEMPTY */
      .idle()
      /* verilator lint_on PINCONNECTEMPTY */
  );

  // ----------------------------------------------------- DRAM and devices

  dram_bridge #(
      .SIZE_BITS(DRAM_BITS)
  ) dram_bridge (
      .clk,
      .rst,
      .mem_req_valid,
      .mem_req_ready,
      .mem_req_we,
      .mem_req_line(mem_req_addr[30:6]),
      .mem_rvalid,
      .mem_rdata,
      .mem_rerr,
      .mem_wvalid,
      .mem_wready,
      .mem_wdata,
      .dram_clk,
      .dram_rst,
      .dram_cmd_valid,
      .dram_cmd_ready,
      .dram_cmd_we,
      .dram_cmd_addr,
      .dram_wdata_valid,
      .dram_wdata_ready,
      .dram_wdata,
      .dram_rdata_valid,
      .dram_rdata
  );

  peripherals #(
      .BOOT_ROM(BOOT_ROM),
      .CLOCKS_PER_TICK(CLOCKS_PER_TICK)
  ) peripherals (
      .clk,
      .rst,
      .req_valid(io_req_valid),
      .req_fetch(io_req_fetch),
      .req_we(io_req_we),
      .req_addr(io_req_addr[63:3]),
      .req_be(io_req_be),
      .req_wdata(io_req_wdata),
      .resp_valid(io_resp_valid),
      .resp_rdata(io_resp_rdata),
      .resp_err(io_resp_err),
      .irq_msi,
      .irq_mti,
      .irq_mei,
      .irq_sei,
      .mtime,
      .uart_txd,
      .uart_rxd
  );

  // The bridge gets RAM addresses only, and both buses only doublewords'.
  logic unused;
  assign unused = &{1'b0, mem_req_addr[63:31], mem_req_addr[5:0], io_req_addr[2:0]};
endmodule
