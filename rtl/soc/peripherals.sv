// The boot ROM and the devices, behind one data port and one fetch port with the
// core's bus rules (core.sv), at the addresses in src/platform.rs:
//
//   0x0000_1000  boot ROM, 4 KiB; the only thing here to fetch from
//   0x0200_0000  CLINT, 64 KiB
//   0x0c00_0000  PLIC, 4 MiB; the UART is source 10
//   0x1000_0000  UART, 4 KiB
//
// An access anywhere else, or of a kind that the device does not take, is answered
// with an error. A write with no bytes enabled is one too if the write could not be.
//
// A request is registered here, then goes to one device. Devices all have the same
// port: `req` is high for one cycle, and `rdata` and `err` are right in the next. An
// answer comes three cycles after its request, and there is one access at a time.
module peripherals #(
    parameter string BOOT_ROM = "",
    // Of the core's clock, for each tick of mtime.
    parameter int CLOCKS_PER_TICK = 4
) (
    input logic clk,
    input logic rst,

    input  logic        imem_req_valid,
    input  logic [63:0] imem_req_addr,
    output logic        imem_resp_valid,
    output logic [63:0] imem_resp_rdata,
    output logic        imem_resp_err,

    input  logic        dmem_req_valid,
    input  logic        dmem_req_we,
    input  logic [63:0] dmem_req_addr,
    input  logic [7:0]  dmem_req_be,
    input  logic [63:0] dmem_req_wdata,
    output logic        dmem_resp_valid,
    output logic [63:0] dmem_resp_rdata,
    output logic        dmem_resp_err,

    output logic        irq_msi,
    output logic        irq_mti,
    output logic        irq_mei,
    output logic        irq_sei,
    output logic [63:0] mtime,

    output logic uart_txd,
    input  logic uart_rxd
);
  localparam int UART_IRQ = 10;

  // -------------------------------------------------------------- request

  logic        valid_q, we_q, answer_q;
  logic [63:3] addr_q;
  logic [7:0]  be_q;
  logic [63:0] wdata_q;

  always_ff @(posedge clk) begin
    valid_q  <= dmem_req_valid && !rst;
    we_q     <= dmem_req_we;
    addr_q   <= dmem_req_addr[63:3];
    be_q     <= dmem_req_be;
    wdata_q  <= dmem_req_wdata;
    answer_q <= valid_q && !rst;
  end

  logic at_rom, at_clint, at_plic, at_uart;
  logic rom_q, clint_q, plic_q, uart_q;

  assign at_rom   = addr_q[63:12] == 52'h1;
  assign at_clint = addr_q[63:16] == 48'h200;
  assign at_plic  = addr_q[63:22] == 42'(32'h0c00_0000 >> 22);
  assign at_uart  = addr_q[63:12] == 52'h1_0000;

  always_ff @(posedge clk) {rom_q, clint_q, plic_q, uart_q} <= {at_rom && !we_q, at_clint, at_plic, at_uart};

  // --------------------------------------------------------------- answer

  logic [63:0] rom_rdata, clint_rdata, plic_rdata, uart_rdata;
  logic        plic_err, uart_err;

  always_ff @(posedge clk) begin
    dmem_resp_valid <= answer_q && !rst;
    dmem_resp_rdata <= ({64{rom_q}} & rom_rdata) | ({64{clint_q}} & clint_rdata)
        | ({64{plic_q}} & plic_rdata) | ({64{uart_q}} & uart_rdata);
    dmem_resp_err <= !(rom_q || clint_q || (plic_q && !plic_err) || (uart_q && !uart_err));
  end

  // ------------------------------------------------------------- boot ROM

  logic fetch_rom_q;

  bram #(
      .WORDS(512),
      .INIT (BOOT_ROM)
  ) rom (
      .clk,
      .a_en(imem_req_valid),
      .a_addr(imem_req_addr[11:3]),
      .a_rdata(imem_resp_rdata),
      .b_en(valid_q),
      .b_we('0),
      .b_addr(addr_q[11:3]),
      .b_wdata('0),
      .b_rdata(rom_rdata)
  );

  always_ff @(posedge clk) begin
    imem_resp_valid <= imem_req_valid && !rst;
    fetch_rom_q     <= imem_req_addr[63:12] == 52'h1;
  end

  assign imem_resp_err = !fetch_rom_q;

  // ------------------------------------------------------------- devices

  localparam int TICK_BITS = $clog2(CLOCKS_PER_TICK + 1);
  logic [TICK_BITS-1:0] tick_q;
  logic                 tick;

  assign tick = tick_q == TICK_BITS'(CLOCKS_PER_TICK - 1);
  always_ff @(posedge clk) tick_q <= rst || tick ? '0 : tick_q + 1'b1;

  clint clint (
      .clk,
      .rst,
      .tick,
      .req(valid_q && at_clint),
      .we(we_q),
      .addr(addr_q[15:3]),
      .be(be_q),
      .wdata(wdata_q),
      .rdata(clint_rdata),
      .mtime,
      .irq_msi,
      .irq_mti
  );

  logic        uart_irq;
  logic [15:1] lines;

  always_comb begin
    lines           = '0;
    lines[UART_IRQ] = uart_irq;
  end

  plic #(
      .SOURCES(16)
  ) plic (
      .clk,
      .rst,
      .lines,
      .req(valid_q && at_plic),
      .we(we_q),
      .addr(addr_q[21:3]),
      .be(be_q),
      .wdata(wdata_q),
      .rdata(plic_rdata),
      .err(plic_err),
      .irq_mei,
      .irq_sei
  );

  logic [15:0] divisor;
  logic        tx_valid, tx_ready, tx_busy, rx_valid;
  logic [7:0]  tx_data, rx_data;

  uart uart (
      .clk,
      .rst,
      .req(valid_q && at_uart),
      .we(we_q),
      .addr(addr_q[11:3]),
      .be(be_q),
      .wdata(wdata_q),
      .rdata(uart_rdata),
      .err(uart_err),
      .irq(uart_irq),
      .divisor,
      .tx_valid,
      .tx_ready,
      .tx_data,
      .tx_busy,
      .rx_valid,
      .rx_data
  );

  uart_phy uart_phy (
      .clk,
      .rst,
      .divisor,
      .tx_valid,
      .tx_ready,
      .tx_data,
      .tx_busy,
      .txd(uart_txd),
      .rxd(uart_rxd),
      .rx_valid,
      .rx_data
  );

  logic unused;
  assign unused = &{1'b0, imem_req_addr[2:0], dmem_req_addr[2:0]};
endmodule
