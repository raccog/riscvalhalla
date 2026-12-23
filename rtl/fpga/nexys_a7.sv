// The top level for Digilent's Nexys A7-100T: rtl/soc/soc.sv at 48 MHz, on the
// USB-UART and the board's 128 MiB of DDR2. The pins are in nexys_a7.xdc.
//
// 48 MHz is 16 times 3 Mbaud, the boot ROM's rate, and four times mtime's 12 MHz. It
// also makes 115200 baud to within 0.2%, with divisor 26.
//
// LiteDRAM (litedram/) drives the DDR2, with a clock of its own of 75 MHz. A small
// CPU in it sets the DDR2 up after a reset, which takes a second or so, and writes
// what it finds to the UART at 115200 baud. The core starts after that.
//
// HARTS is the number of cores; `make fpga HARTS=2` sets it.
//
// LEDs: 0 is lit out of reset, 1 blinks with the clock, 2 is lit while any core
// finishes instructions, and 3 and 4 while the UART sends and receives. 5 is lit when
// the DDR2 is ready, and 6 if it could not be set up.
module nexys_a7 #(
    parameter int HARTS = 1
) (
    input  logic       clk100,
    input  logic       cpu_resetn,    // the red button
    input  logic       uart_txd_in,   // from the host; the names are Digilent's
    output logic       uart_rxd_out,
    output logic [6:0] led,

    // The microSD slot, in SPI mode. The names are Digilent's.
    output logic       sd_reset,   // takes the card's power away
    output logic       sd_sck,
    output logic       sd_cmd,     // data to the card
    input  logic [2:0] sd_dat,     // 0 is data from it; 1 and 2 only have to be pulled up
    output logic       sd_dat3,    // its chip select

    output logic [12:0] ddram_a,
    output logic [2:0]  ddram_ba,
    output logic        ddram_ras_n,
    output logic        ddram_cas_n,
    output logic        ddram_we_n,
    output logic        ddram_cs_n,
    output logic [1:0]  ddram_dm,
    inout  wire  [15:0] ddram_dq,
    inout  wire  [1:0]  ddram_dqs_p,
    inout  wire  [1:0]  ddram_dqs_n,
    output logic        ddram_clk_p,
    output logic        ddram_clk_n,
    output logic        ddram_cke,
    output logic        ddram_odt
);
  // The oscillator's 100 MHz * 12 / 25.
  logic clk, clk_mmcm, feedback, locked;

  MMCME2_BASE #(
      .CLKIN1_PERIOD(10.0),
      .CLKFBOUT_MULT_F(12.0),
      .CLKOUT0_DIVIDE_F(25.0)
  ) mmcm (
      .CLKIN1(clk100),
      .CLKFBIN(feedback),
      .CLKFBOUT(feedback),
      .CLKFBOUTB(),
      .CLKOUT0(clk_mmcm),
      .CLKOUT0B(),
      .CLKOUT1(),
      .CLKOUT1B(),
      .CLKOUT2(),
      .CLKOUT2B(),
      .CLKOUT3(),
      .CLKOUT3B(),
      .CLKOUT4(),
      .CLKOUT5(),
      .CLKOUT6(),
      .LOCKED(locked),
      .PWRDWN(1'b0),
      .RST(1'b0)
  );
  BUFG bufg (.I(clk_mmcm), .O(clk));

  // ---------------------------------------------------------------- DDR2

  logic        dram_clk, dram_rst, dram_done, dram_error, dram_txd;
  logic        dram_cmd_valid, dram_cmd_ready, dram_cmd_we;
  logic [26:3] dram_cmd_addr;
  logic        dram_wdata_valid, dram_wdata_ready, dram_rdata_valid;
  logic [63:0] dram_wdata, dram_rdata;
  logic        restarting_q = 1'b0;  // see below

  litedram_core litedram (
      .clk(clk100),
      .rst(!cpu_resetn || restarting_q),
      .ddram_a,
      .ddram_ba,
      .ddram_ras_n,
      .ddram_cas_n,
      .ddram_we_n,
      .ddram_cs_n,
      .ddram_dm,
      .ddram_dq,
      .ddram_dqs_p,
      .ddram_dqs_n,
      .ddram_clk_p,
      .ddram_clk_n,
      .ddram_cke,
      .ddram_odt,
      .ddram_reset_n(),  // DDR2 has none
      .init_done(dram_done),
      .init_error(dram_error),
      .pll_locked(),
      .uart_rx(1'b1),
      .uart_tx(dram_txd),
      .user_clk(dram_clk),
      .user_rst(dram_rst),
      .user_port_native_0_cmd_valid(dram_cmd_valid),
      .user_port_native_0_cmd_ready(dram_cmd_ready),
      .user_port_native_0_cmd_we(dram_cmd_we),
      .user_port_native_0_cmd_addr(dram_cmd_addr),
      .user_port_native_0_wdata_valid(dram_wdata_valid),
      .user_port_native_0_wdata_ready(dram_wdata_ready),
      .user_port_native_0_wdata_data(dram_wdata),
      .user_port_native_0_wdata_we(8'hff),
      .user_port_native_0_rdata_valid(dram_rdata_valid),
      .user_port_native_0_rdata_ready(1'b1),
      .user_port_native_0_rdata_data(dram_rdata)
  );

  // Its outputs, in the core's clock.
  (* ASYNC_REG = "TRUE" *)logic [2:0] dram_meta_q, dram_sync_q;
  logic done_q, error_q, dram_txd_q;

  always_ff @(posedge clk) {dram_sync_q, dram_meta_q} <= {dram_meta_q, dram_done, dram_error, dram_txd};
  assign {done_q, error_q, dram_txd_q} = dram_sync_q;

  // --------------------------------------------------------------- reset

  // Reset begins at once and ends in step with the clock, a while after the button
  // stops bouncing, when the DDR2 is ready.
  //
  // A program's request for a reset does what the button does, the DDR2 included, for
  // 1.4 ms. What counts that must not be reset itself. A program can also turn the
  // board off, as far as that goes: it is held in reset until the button is pressed.
  logic reset_async, rst_q, restart, power_off;
  logic off_q = 1'b0;
  logic [15:0] restart_count_q = '0;
  (* ASYNC_REG = "TRUE" *)logic [1:0] reset_sync_q;

  always_ff @(posedge clk) begin
    if (restart && !rst_q) restart_count_q <= '1;
    else if (restart_count_q != '0) restart_count_q <= restart_count_q - 16'd1;
    restarting_q <= restart_count_q != '0;
    off_q        <= !reset_sync_q[1] && (off_q || (power_off && !rst_q));
  end

  logic [15:0] reset_count_q;

  assign reset_async = !cpu_resetn || !locked || restarting_q;
  always_ff @(posedge clk or posedge reset_async)
    if (reset_async) reset_sync_q <= '1;
    else reset_sync_q <= {reset_sync_q[0], 1'b0};

  always_ff @(posedge clk) begin
    if (reset_sync_q[1]) reset_count_q <= '1;
    else if (reset_count_q != '0) reset_count_q <= reset_count_q - 16'd1;
    rst_q <= reset_sync_q[1] || reset_count_q != '0 || !done_q || error_q || off_q;
  end

  logic retire, soc_txd;

  soc #(
      .BOOT_ROM("bootrom.hex"),
      .CLOCKS_PER_TICK(4),
      .HARTS(HARTS)
  ) soc (
      .clk,
      .rst(rst_q),
      .uart_txd(soc_txd),
      .uart_rxd(uart_txd_in),
      .retire,
      .spi_sck(sd_sck),
      .spi_mosi(sd_cmd),
      .spi_cs_n(sd_dat3),
      .spi_miso(sd_dat[0]),
      .restart,
      .power_off,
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

  always_ff @(posedge clk) uart_rxd_out <= rst_q ? dram_txd_q : soc_txd;

  // The card starts afresh too, as only a loss of power can make sure of. Reset lasts
  // for as long as the DDR2 takes, far more than the millisecond a card needs.
  always_ff @(posedge clk) sd_reset <= rst_q;

  // An event shows for a 45th of a second or more.
  logic [24:0] beat_q;
  logic [19:0] retire_q, tx_q, rx_q;
  logic [1:0]  rxd_q;

  always_ff @(posedge clk) begin
    beat_q   <= beat_q + 25'd1;
    rxd_q    <= {rxd_q[0], uart_txd_in};
    retire_q <= retire ? '1 : retire_q - 20'(retire_q != '0);
    tx_q     <= !uart_rxd_out ? '1 : tx_q - 20'(tx_q != '0);
    rx_q     <= !rxd_q[1] ? '1 : rx_q - 20'(rx_q != '0);
    led      <= {error_q, done_q, rx_q != '0, tx_q != '0, retire_q != '0, beat_q[24], !rst_q};
  end
endmodule
