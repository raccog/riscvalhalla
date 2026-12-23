// The boot ROM and the devices, behind the IO port of memory_system.sv, at the
// addresses in src/platform.rs:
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
    parameter int CLOCKS_PER_TICK = 4,
    parameter int HARTS = 1
) (
    input logic clk,
    input logic rst,

    input  logic        req_valid,
    input  logic        req_fetch,
    input  logic        req_we,
    input  logic [63:3] req_addr,
    input  logic [7:0]  req_be,
    input  logic [63:0] req_wdata,
    output logic        resp_valid,
    output logic [63:0] resp_rdata,
    output logic        resp_err,

    output logic [HARTS-1:0] irq_msi,
    output logic [HARTS-1:0] irq_mti,
    output logic [HARTS-1:0] irq_mei,
    output logic [HARTS-1:0] irq_sei,
    output logic [63:0]      mtime,

    output logic uart_txd,
    input  logic uart_rxd
);
  localparam int UART_IRQ = 10;

  // -------------------------------------------------------------- request

  logic        valid_q, fetch_q, we_q, answer_q;
  logic [63:3] addr_q;
  logic [7:0]  be_q;
  logic [63:0] wdata_q;

  always_ff @(posedge clk) begin
    valid_q  <= req_valid && !rst;
    fetch_q  <= req_fetch;
    we_q     <= req_we;
    addr_q   <= req_addr;
    be_q     <= req_be;
    wdata_q  <= req_wdata;
    answer_q <= valid_q && !rst;
  end

  logic at_rom, at_clint, at_plic, at_uart;
  logic rom_q, clint_q, plic_q, uart_q;

  assign at_rom   = addr_q[63:12] == 52'h1;
  assign at_clint = !fetch_q && addr_q[63:16] == 48'h200;
  assign at_plic  = !fetch_q && addr_q[63:22] == 42'(32'h0c00_0000 >> 22);
  assign at_uart  = !fetch_q && addr_q[63:12] == 52'h1_0000;

  always_ff @(posedge clk) {rom_q, clint_q, plic_q, uart_q} <= {at_rom && !we_q, at_clint, at_plic, at_uart};

  // --------------------------------------------------------------- answer

  logic [63:0] rom_rdata, clint_rdata, plic_rdata, uart_rdata;
  logic        plic_err, uart_err;

  always_ff @(posedge clk) begin
    resp_valid <= answer_q && !rst;
    resp_rdata <= ({64{rom_q}} & rom_rdata) | ({64{clint_q}} & clint_rdata)
        | ({64{plic_q}} & plic_rdata) | ({64{uart_q}} & uart_rdata);
    resp_err <= !(rom_q || clint_q || (plic_q && !plic_err) || (uart_q && !uart_err));
  end

  // ------------------------------------------------------------- boot ROM

  (* rom_style = "block" *) logic [63:0] rom[512];

  initial if (BOOT_ROM != "") $readmemh(BOOT_ROM, rom);

  always_ff @(posedge clk) rom_rdata <= rom[addr_q[11:3]];

  // ------------------------------------------------------------- devices

  localparam int TICK_BITS = $clog2(CLOCKS_PER_TICK + 1);
  logic [TICK_BITS-1:0] tick_q;
  logic                 tick;

  assign tick = tick_q == TICK_BITS'(CLOCKS_PER_TICK - 1);
  always_ff @(posedge clk) tick_q <= rst || tick ? '0 : tick_q + 1'b1;

  clint #(
      .HARTS(HARTS)
  ) clint (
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
      .SOURCES(16),
      .HARTS(HARTS)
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
endmodule
