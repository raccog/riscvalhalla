// The core with its boot ROM, devices and on-chip RAM. The RAM is at 0x8000_0000,
// where DRAM will be, and answers in the next cycle; everything else is in
// peripherals.sv. The core starts in the boot ROM.
module soc
  import riscv_pkg::*;
#(
    parameter string BOOT_ROM        = "",
    parameter int    CLOCKS_PER_TICK = 4,
    parameter int    RAM_WORDS       = 16384  // of 64 bits: 128 KiB
) (
    input  logic clk,
    input  logic rst,
    output logic uart_txd,
    input  logic uart_rxd,
    output logic retire    // the core has finished an instruction
);
  localparam int INDEX_BITS = $clog2(RAM_WORDS);
  localparam logic [63:0] RAM_BASE = 64'h8000_0000;

  logic        imem_req_valid, imem_resp_valid, imem_resp_err;
  logic [63:0] imem_req_addr, imem_resp_rdata;
  logic        dmem_req_valid, dmem_req_we, dmem_resp_valid, dmem_resp_err;
  logic [63:0] dmem_req_addr, dmem_req_wdata, dmem_resp_rdata;
  logic [7:0]  dmem_req_be;
  logic        irq_msi, irq_mti, irq_mei, irq_sei;
  logic [63:0] mtime;

  core core (
      .clk,
      .rst,
      .reset_pc(64'h1000),
      .imem_req_valid,
      .imem_req_ready(1'b1),
      .imem_req_addr,
      .imem_resp_valid,
      .imem_resp_rdata,
      .imem_resp_err,
      .dmem_req_valid,
      .dmem_req_ready(1'b1),
      .dmem_req_we,
      .dmem_req_addr,
      .dmem_req_be,
      .dmem_req_wdata,
      .dmem_resp_valid,
      .dmem_resp_rdata,
      .dmem_resp_err,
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

  // ----------------------------------------------------------------- RAM

  logic        imem_at_ram, dmem_at_ram, fetch_ram_q, data_ram_q;
  logic [63:0] ram_fetched, ram_rdata;

  assign imem_at_ram = imem_req_addr[63:INDEX_BITS+3] == RAM_BASE[63:INDEX_BITS+3];
  assign dmem_at_ram = dmem_req_addr[63:INDEX_BITS+3] == RAM_BASE[63:INDEX_BITS+3];

  bram #(
      .WORDS(RAM_WORDS)
  ) ram (
      .clk,
      .a_en(imem_req_valid),
      .a_addr(imem_req_addr[3+:INDEX_BITS]),
      .a_rdata(ram_fetched),
      .b_en(dmem_req_valid),
      .b_we(dmem_req_be & {8{dmem_req_we && dmem_at_ram}}),
      .b_addr(dmem_req_addr[3+:INDEX_BITS]),
      .b_wdata(dmem_req_wdata),
      .b_rdata(ram_rdata)
  );

  always_ff @(posedge clk) begin
    fetch_ram_q <= imem_at_ram;
    data_ram_q  <= dmem_req_valid && dmem_at_ram && !rst;
  end

  // --------------------------------------------------------- the rest

  logic        peripheral_imem_err, peripheral_dmem_valid, peripheral_dmem_err;
  logic [63:0] peripheral_fetched, peripheral_rdata;

  // Every fetch goes to both, since both answer in the next cycle: that keeps the
  // answers in order. A data access goes to one, and there is only one at a time.
  assign imem_resp_rdata = fetch_ram_q ? ram_fetched : peripheral_fetched;
  assign imem_resp_err   = !fetch_ram_q && peripheral_imem_err;
  assign dmem_resp_valid = data_ram_q || peripheral_dmem_valid;
  assign dmem_resp_rdata = data_ram_q ? ram_rdata : peripheral_rdata;
  assign dmem_resp_err   = !data_ram_q && peripheral_dmem_err;

  peripherals #(
      .BOOT_ROM(BOOT_ROM),
      .CLOCKS_PER_TICK(CLOCKS_PER_TICK)
  ) peripherals (
      .clk,
      .rst,
      .imem_req_valid,
      .imem_req_addr,
      .imem_resp_valid,
      .imem_resp_rdata(peripheral_fetched),
      .imem_resp_err(peripheral_imem_err),
      .dmem_req_valid(dmem_req_valid && !dmem_at_ram),
      .dmem_req_we,
      .dmem_req_addr,
      .dmem_req_be,
      .dmem_req_wdata,
      .dmem_resp_valid(peripheral_dmem_valid),
      .dmem_resp_rdata(peripheral_rdata),
      .dmem_resp_err(peripheral_dmem_err),
      .irq_msi,
      .irq_mti,
      .irq_mei,
      .irq_sei,
      .mtime,
      .uart_txd,
      .uart_rxd
  );
endmodule
