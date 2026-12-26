// One core or more with their caches, boot ROM and devices, and a port to DRAM. The DRAM
// is at 0x8000_0000 and has a clock of its own; peripherals.sv has everything else. The
// cores all start in the boot ROM.
module soc
  import riscv_pkg::*;
#(
    parameter string BOOT_ROM        = "",
    parameter string SECRET          = "",  // a file; see peripherals.sv
    parameter int    CLOCKS_PER_TICK = 4,
    parameter int    DRAM_BITS       = 27,  // of its size in bytes: 128 MiB
    parameter int    HARTS           = 1,
    parameter bit    ZIMT            = 1'b1   // memory tagging
) (
    input  logic clk,
    input  logic rst,
    output logic uart_txd,
    input  logic uart_rxd,
    output logic retire,   // a core has finished an instruction

    // The SD card's pins, in SPI mode; see spi.sv.
    output logic spi_sck,
    output logic spi_mosi,
    output logic spi_cs_n,
    input  logic spi_miso,

    // The Ethernet PHY's: its registers, and RMII with its 50 MHz clock; see ethernet.sv.
    output logic       eth_mdc,
    output logic       eth_mdio_o,
    output logic       eth_mdio_oe,
    input  logic       eth_mdio_i,
    input  logic       eth_clk,
    output logic       eth_tx_en,
    output logic [1:0] eth_txd,
    input  logic       eth_crs_dv,
    input  logic [1:0] eth_rxd,
    input  logic       eth_rx_er,

    // The ring oscillators for random numbers; see entropy.sv.
    output logic       rings_on,
    input  logic [7:0] rings,

    // JTAG, from the FPGA's state machine; see debug_transport.sv. A debugger can have all
    // but itself reset, for as long as `ndmreset` is high, and `rst` must not reset the FPGA's.
    input  logic jtag_tck,
    input  logic jtag_test_reset,
    input  logic jtag_sel_dtmcs,
    input  logic jtag_sel_dmi,
    input  logic jtag_capture,
    input  logic jtag_shift,
    input  logic jtag_update,
    input  logic jtag_tdi,
    output logic jtag_tdo,
    output logic ndmreset,

    // A program has asked for a reset, or for the power to go off. High until reset.
    output logic restart,
    output logic power_off,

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
  logic     [HARTS-1:0]       fence_i, retire_valid;
  logic     [HARTS-1:0]       imem_req_valid, imem_req_ready, imem_resp_valid, imem_resp_err;
  logic     [HARTS-1:0][63:0] imem_req_addr, imem_resp_rdata;
  logic     [HARTS-1:0]       dmem_req_valid, dmem_req_ready, dmem_req_we;
  logic     [HARTS-1:0]       dmem_resp_valid, dmem_resp_err, dmem_resp_sc_fail;
  dmem_op_t [HARTS-1:0]       dmem_req_op;
  logic     [HARTS-1:0][63:0] dmem_req_addr, dmem_req_wdata, dmem_resp_rdata;
  logic     [HARTS-1:0][7:0]  dmem_req_be;
  logic     [HARTS-1:0]       irq_msi, irq_mti, irq_mei, irq_sei;
  logic     [63:0]            mtime;

  logic     [HARTS-1:0]       debug_halt, debug_go, debug_resume;
  logic     [HARTS-1:0]       debug_mode, debug_idle, debug_exception;
  logic     [HARTS-1:0][2:0]  debug_halt_cause;

  assign retire = |retire_valid;

  for (genvar h = 0; h < HARTS; h++) begin : g_hart
    core #(
        .HART_ID(64'(h))
    ) core (
        .clk,
        .rst,
        .reset_pc(64'h1000),
        .zimt(ZIMT),
        .fence_i(fence_i[h]),
        .imem_req_valid(imem_req_valid[h]),
        .imem_req_ready(imem_req_ready[h]),
        .imem_req_addr(imem_req_addr[h]),
        .imem_resp_valid(imem_resp_valid[h]),
        .imem_resp_rdata(imem_resp_rdata[h]),
        .imem_resp_err(imem_resp_err[h]),
        .dmem_req_valid(dmem_req_valid[h]),
        .dmem_req_ready(dmem_req_ready[h]),
        .dmem_req_we(dmem_req_we[h]),
        .dmem_req_op(dmem_req_op[h]),
        .dmem_req_addr(dmem_req_addr[h]),
        .dmem_req_be(dmem_req_be[h]),
        .dmem_req_wdata(dmem_req_wdata[h]),
        .dmem_resp_valid(dmem_resp_valid[h]),
        .dmem_resp_rdata(dmem_resp_rdata[h]),
        .dmem_resp_err(dmem_resp_err[h]),
        .dmem_resp_sc_fail(dmem_resp_sc_fail[h]),
        .irq_msi(irq_msi[h]),
        .irq_mti(irq_mti[h]),
        .irq_mei(irq_mei[h]),
        .irq_sei(irq_sei[h]),
        .mtime,
        .debug_halt(debug_halt[h]),
        .debug_halt_cause(debug_halt_cause[h]),
        .debug_go(debug_go[h]),
        .debug_resume(debug_resume[h]),
        .debug_mode(debug_mode[h]),
        .debug_idle(debug_idle[h]),
        .debug_exception(debug_exception[h]),
        .retire_valid(retire_valid[h]),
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
        .retire_frd_we(),
        .retire_frd_data(),
        .retire_store(),
        .retire_store_addr(),
        .retire_store_len(),
        .retire_store_data(),
        .retire_irq_lines(),
        .retire_mtime(),
        .sleeping()
        /* verilator lint_on PINCONNECTEMPTY */
    );
  end

  // -------------------------------------------------------------- caches

  logic        mem_req_valid, mem_req_ready;
  logic        mem_rvalid, mem_rerr, mem_wvalid, mem_wready;
  logic [63:0] mem_req_addr, mem_rdata, mem_waddr, mem_wdata;
  logic        io_req_valid, io_req_fetch, io_req_we, io_resp_valid, io_resp_err;
  logic [63:0] io_req_addr, io_req_wdata, io_resp_rdata;
  logic [7:0]  io_req_be;

  memory_system #(
      .HARTS(HARTS)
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
      .mem_req_addr,
      .mem_rvalid,
      .mem_rdata,
      .mem_rerr,
      .mem_wvalid,
      .mem_wready,
      .mem_waddr,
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

  logic        debug_req, debug_we, debug_err;
  logic [5:3]  debug_addr;
  logic [7:0]  debug_be;
  logic [63:0] debug_wdata, debug_rdata;

  dram_bridge #(
      .SIZE_BITS(DRAM_BITS)
  ) dram_bridge (
      .clk,
      .rst,
      .mem_req_valid,
      .mem_req_ready,
      .mem_req_addr(mem_req_addr[30:3]),
      .mem_rvalid,
      .mem_rdata,
      .mem_rerr,
      .mem_wvalid,
      .mem_wready,
      .mem_wline(mem_waddr[DRAM_BITS-1:6]),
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
      .SECRET(SECRET),
      .CLOCKS_PER_TICK(CLOCKS_PER_TICK),
      .HARTS(HARTS)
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
      .uart_rxd,
      .spi_sck,
      .spi_mosi,
      .spi_cs_n,
      .spi_miso,
      .eth_mdc,
      .eth_mdio_o,
      .eth_mdio_oe,
      .eth_mdio_i,
      .eth_clk,
      .eth_tx_en,
      .eth_txd,
      .eth_crs_dv,
      .eth_rxd,
      .eth_rx_er,
      .rings_on,
      .rings,
      .debug_req,
      .debug_we,
      .debug_addr,
      .debug_be,
      .debug_wdata,
      .debug_rdata,
      .debug_err,
      .restart,
      .power_off
  );

  // --------------------------------------------------------------- debug

  logic        dmi_req, dmi_we;
  logic [6:0]  dmi_addr;
  logic [31:0] dmi_wdata, dmi_rdata;

  debug_transport debug_transport (
      .tck(jtag_tck),
      .test_reset(jtag_test_reset),
      .sel_dtmcs(jtag_sel_dtmcs),
      .sel_dmi(jtag_sel_dmi),
      .capture(jtag_capture),
      .shift(jtag_shift),
      .update(jtag_update),
      .tdi(jtag_tdi),
      .tdo(jtag_tdo),
      .clk,
      .req(dmi_req),
      .we(dmi_we),
      .addr(dmi_addr),
      .wdata(dmi_wdata),
      .rdata(dmi_rdata)
  );

  debug_module #(
      .HARTS(HARTS)
  ) debug_module (
      .clk,
      .dmi_req,
      .dmi_we,
      .dmi_addr,
      .dmi_wdata,
      .dmi_rdata,
      .harts_rst(rst),
      .halt(debug_halt),
      .halt_cause(debug_halt_cause),
      .go(debug_go),
      .resume(debug_resume),
      .halted(debug_mode),
      .idle(debug_idle),
      .exception(debug_exception),
      .ndmreset,
      .req(debug_req),
      .we(debug_we),
      .addr(debug_addr),
      .be(debug_be),
      .wdata(debug_wdata),
      .rdata(debug_rdata),
      .err(debug_err)
  );

  // The bridge gets RAM addresses only, and both buses only doublewords'.
  logic unused;
  assign unused = &{1'b0, mem_req_addr[63:31], mem_req_addr[2:0], mem_waddr[63:DRAM_BITS], mem_waddr[5:0], io_req_addr[2:0]};
endmodule
