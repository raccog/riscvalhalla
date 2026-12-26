// The boot ROM and the devices, behind the IO port of memory_system.sv, at the
// addresses in src/platform.rs:
//
//   0x0000_1000  boot ROM, 4 KiB; the only thing here to fetch from
//   0x0010_0000  power control, 4 KiB: a word that takes SiFive's test finisher's codes
//   0x0200_0000  CLINT, 64 KiB
//   0x0c00_0000  PLIC, 4 MiB; the UART is source 10
//   0x1000_0000  UART, 4 KiB
//   0xffff_ffff_ffff_f800  the debug module, 2 KiB, for the programs of a debugger only
//   0x1005_0000  SPI, 4 KiB, for the SD card; it is source 6. Not in the simulator
//   0x1009_0000  Ethernet, 64 KiB, half of it packet memory; source 7. Not there either
//   0x100a_0000  samples of ring oscillators, 4 KiB; entropy.sv. Nor is this
//   0x100b_0000  the board's secret, 32 bytes in the first four doublewords of 4 KiB, to be
//                read only, or zeroes if it has none. Nor is this
//
// An access anywhere else, or of a kind that the device does not take, is answered
// with an error. A write with no bytes enabled is one too if the write could not be.
//
// A request is registered here, then goes to one device. Devices all have the same
// port: `req` is high for one cycle, and `rdata` and `err` are right in the next. An
// answer comes three cycles after its request, and there is one access at a time.
module peripherals #(
    parameter string BOOT_ROM = "",
    // The secret's four words, in hexadecimal. The bitstream then has them, so whoever has that
    // file can pass for this board.
    parameter string SECRET = "",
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
    input  logic uart_rxd,

    output logic spi_sck,
    output logic spi_mosi,
    output logic spi_cs_n,
    input  logic spi_miso,

    // The Ethernet PHY; see ethernet.sv.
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
    // The ring oscillators; see entropy.sv.
    output logic       rings_on,
    input  logic [7:0] rings,
    // To debug_module.sv, which is a device but is not reset with them.
    output logic        debug_req,
    output logic        debug_we,
    output logic [5:3]  debug_addr,
    output logic [7:0]  debug_be,
    output logic [63:0] debug_wdata,
    input  logic [63:0] debug_rdata,
    input  logic        debug_err,

    // A program has asked for these. They stay high until reset.
    output logic restart,
    output logic power_off
);
  localparam int UART_IRQ = 10, SPI_IRQ = 6, ETH_IRQ = 7;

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

  logic at_rom, at_power, at_clint, at_plic, at_uart, at_spi, at_eth, at_entropy, at_secret, at_debug;
  logic rom_q, power_q, clint_q, plic_q, uart_q, spi_q, eth_q, entropy_q, secret_q, debug_q;

  assign at_rom   = addr_q[63:12] == 52'h1;
  assign at_power = !fetch_q && addr_q[63:12] == 52'h100;
  assign at_clint = !fetch_q && addr_q[63:16] == 48'h200;
  assign at_plic  = !fetch_q && addr_q[63:22] == 42'(32'h0c00_0000 >> 22);
  assign at_uart  = !fetch_q && addr_q[63:12] == 52'h1_0000;
  assign at_spi   = !fetch_q && addr_q[63:12] == 52'h1_0050;
  assign at_eth   = !fetch_q && addr_q[63:16] == 48'h1009;
  assign at_entropy = !fetch_q && addr_q[63:12] == 52'h1_00a0;
  assign at_secret = !fetch_q && !we_q && addr_q[63:12] == 52'h1_00b0;
  assign at_debug = addr_q[63:11] == '1;

  assign debug_req   = valid_q && at_debug;
  assign debug_we    = we_q;
  assign debug_addr  = addr_q[5:3];
  assign debug_be    = be_q;
  assign debug_wdata = wdata_q;

  always_ff @(posedge clk)
    {rom_q, power_q, clint_q, plic_q, uart_q, spi_q, eth_q, entropy_q, secret_q, debug_q} <=
        {at_rom && !we_q, at_power, at_clint, at_plic, at_uart, at_spi, at_eth, at_entropy,
         at_secret, at_debug};

  // --------------------------------------------------------------- answer

  logic [63:0] rom_rdata, clint_rdata, plic_rdata, uart_rdata, spi_rdata, eth_rdata, entropy_rdata;
  logic [63:0] secret_rdata;
  logic        plic_err, uart_err, spi_err, eth_err, entropy_err;

  always_ff @(posedge clk) begin
    resp_valid <= answer_q && !rst;
    resp_rdata <= ({64{rom_q}} & rom_rdata) | ({64{clint_q}} & clint_rdata)
        | ({64{plic_q}} & plic_rdata) | ({64{uart_q}} & uart_rdata)
        | ({64{spi_q}} & spi_rdata) | ({64{eth_q}} & eth_rdata)
        | ({64{entropy_q}} & entropy_rdata) | ({64{secret_q}} & secret_rdata)
        | ({64{debug_q}} & debug_rdata);
    resp_err <= !(rom_q || power_q || clint_q || (plic_q && !plic_err)
        || (uart_q && !uart_err) || (spi_q && !spi_err) || (eth_q && !eth_err)
        || (entropy_q && !entropy_err) || secret_q || (debug_q && !debug_err));
  end

  // ------------------------------------------------------------- boot ROM

  (* rom_style = "block" *) logic [63:0] rom[512];

  initial if (BOOT_ROM != "") $readmemh(BOOT_ROM, rom);

  always_ff @(posedge clk) rom_rdata <= rom[addr_q[11:3]];

  // --------------------------------------------------------------- secret

  // Public for the simulation, which writes it there (soc_sim.cpp).
  logic [63:0] secret[4]  /* verilator public_flat_rw */;

  initial begin
    for (int i = 0; i < 4; i++) secret[i] = '0;
    if (SECRET != "") $readmemh(SECRET, secret);
  end

  always_ff @(posedge clk) secret_rdata <= addr_q[11:5] == '0 ? secret[addr_q[4:3]] : '0;

  // ------------------------------------------------------------- devices

  // As src/syscon.rs has it, but that a failure's code goes nowhere. It reads zero.
  always_ff @(posedge clk) begin
    if (valid_q && at_power && we_q && addr_q[11:3] == '0 && be_q[1:0] == 2'b11) begin
      if (wdata_q[15:0] inside {16'h5555, 16'h3333}) power_off <= 1'b1;
      if (wdata_q[15:0] == 16'h7777) restart <= 1'b1;
    end
    if (rst) {power_off, restart} <= '0;
  end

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

  logic        uart_irq, spi_irq, eth_irq;
  logic [15:1] lines;

  always_comb begin
    lines           = '0;
    lines[UART_IRQ] = uart_irq;
    lines[SPI_IRQ]  = spi_irq;
    lines[ETH_IRQ]  = eth_irq;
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

  spi spi (
      .clk,
      .rst,
      .req(valid_q && at_spi),
      .we(we_q),
      .addr(addr_q[11:3]),
      .be(be_q),
      .wdata(wdata_q),
      .rdata(spi_rdata),
      .err(spi_err),
      .irq(spi_irq),
      .sck(spi_sck),
      .mosi(spi_mosi),
      .cs_n(spi_cs_n),
      .miso(spi_miso)
  );

  ethernet ethernet (
      .clk,
      .rst,
      .req(valid_q && at_eth),
      .we(we_q),
      .addr(addr_q[15:3]),
      .be(be_q),
      .wdata(wdata_q),
      .rdata(eth_rdata),
      .err(eth_err),
      .irq(eth_irq),
      .mdc(eth_mdc),
      .mdio_o(eth_mdio_o),
      .mdio_oe(eth_mdio_oe),
      .mdio_i(eth_mdio_i),
      .phy_clk(eth_clk),
      .phy_tx_en(eth_tx_en),
      .phy_txd(eth_txd),
      .phy_crs_dv(eth_crs_dv),
      .phy_rxd(eth_rxd),
      .phy_rx_er(eth_rx_er)
  );

  entropy entropy (
      .clk,
      .rst,
      .req(valid_q && at_entropy),
      .we(we_q),
      .addr(addr_q[11:3]),
      .be(be_q),
      .wdata(wdata_q),
      .rdata(entropy_rdata),
      .err(entropy_err),
      .rings_on,
      .rings
  );
endmodule
