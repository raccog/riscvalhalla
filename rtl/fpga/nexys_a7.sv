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
// A debugger gets in over the USB cable that programs the board: OpenOCD, with
// tools/openocd/nexys_a7.cfg.
//
// HARTS is the number of cores; `make fpga` sets it, to 2 without HARTS=1.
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

    // The Ethernet PHY, a LAN8720A. Its interrupt goes nowhere: Linux polls it.
    output logic       eth_rstn,
    output logic       eth_refclk,
    output logic       eth_mdc,
    inout  wire        eth_mdio,
    output logic       eth_txen,
    output logic [1:0] eth_txd,
    input  logic       eth_crsdv,
    input  logic [1:0] eth_rxd,
    input  logic       eth_rxerr,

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
  // The oscillator's 100 MHz * 12 / 25, and * 12 / 24 twice for the Ethernet PHY: the
  // clock of our side, and the one that it gets, 16.5 ns later (or 3.5 ns earlier).
  //
  // Both sides change what they drive after a rising edge of their own clock and look at
  // it at the next. The PHY's data comes up to 14 ns after its edge, to which the way out
  // and back adds 5 or so, so its clock has to be early for us to have the data in time.
  // Any earlier than this and its data goes too soon for us, and any later and ours does
  // for the PHY: Vivado finds 0.4 ns to spare for each.
  logic clk, clk_mmcm, feedback, locked;
  logic eth_clk, eth_clk_mmcm, eth_ref, eth_ref_mmcm;

  MMCME2_BASE #(
      .CLKIN1_PERIOD(10.0),
      .CLKFBOUT_MULT_F(12.0),
      .CLKOUT0_DIVIDE_F(25.0),
      .CLKOUT1_DIVIDE(24),
      .CLKOUT2_DIVIDE(24),
      .CLKOUT2_PHASE(296.25)
  ) mmcm (
      .CLKIN1(clk100),
      .CLKFBIN(feedback),
      .CLKFBOUT(feedback),
      .CLKFBOUTB(),
      .CLKOUT0(clk_mmcm),
      .CLKOUT0B(),
      .CLKOUT1(eth_clk_mmcm),
      .CLKOUT1B(),
      .CLKOUT2(eth_ref_mmcm),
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
  BUFG bufg_eth (.I(eth_clk_mmcm), .O(eth_clk));
  BUFG bufg_eth_ref (.I(eth_ref_mmcm), .O(eth_ref));

  // The PHY's clock leaves by the same kind of register as the data.
  ODDR #(
      .DDR_CLK_EDGE("SAME_EDGE")
  ) eth_refclk_oddr (
      .C(eth_ref),
      .CE(1'b1),
      .D1(1'b1),
      .D2(1'b0),
      .R(1'b0),
      .S(1'b0),
      .Q(eth_refclk)
  );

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
  // 1.4 ms. What counts that must not be reset itself. So does a debugger's. A program can also turn the
  // board off, as far as that goes: it is held in reset until the button is pressed.
  logic reset_async, rst_q, restart, power_off, ndmreset;
  logic off_q = 1'b0;
  logic [15:0] restart_count_q = '0;
  (* ASYNC_REG = "TRUE" *)logic [1:0] reset_sync_q;

  always_ff @(posedge clk) begin
    if ((restart && !rst_q) || ndmreset) restart_count_q <= '1;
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

  // --------------------------------------------------------------- debug

  // Two instructions of the FPGA's own JTAG port, which share all but `SEL`.
  logic tck_pin, tck, test_reset, sel_dtmcs, sel_dmi, capture, shift, update, tdi, tdo;

  BSCANE2 #(
      .JTAG_CHAIN(3)
  ) bscan_dtmcs (
      .TCK(tck_pin),
      .RESET(test_reset),
      .SEL(sel_dtmcs),
      .CAPTURE(capture),
      .SHIFT(shift),
      .UPDATE(update),
      .TDI(tdi),
      .TDO(tdo),
      .TMS(),
      .DRCK(),
      .RUNTEST()
  );
  BSCANE2 #(
      .JTAG_CHAIN(4)
  ) bscan_dmi (
      .TCK(),
      .RESET(),
      .SEL(sel_dmi),
      .CAPTURE(),
      .SHIFT(),
      .UPDATE(),
      .TDI(),
      .TDO(tdo),
      .TMS(),
      .DRCK(),
      .RUNTEST()
  );
  BUFG bufg_tck (.I(tck_pin), .O(tck));

  logic retire, soc_txd;
  logic eth_mdio_o, eth_mdio_oe;
  logic rings_on;
  logic [7:0] rings;

  rings ring_oscillators (.on(rings_on), .out(rings));

  soc #(
      .BOOT_ROM("bootrom.hex"),
      .SECRET("secret.hex"),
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
      .eth_mdc,
      .eth_mdio_o,
      .eth_mdio_oe,
      .eth_mdio_i(eth_mdio),
      .eth_clk,
      .eth_tx_en(eth_txen),
      .eth_txd,
      .eth_crs_dv(eth_crsdv),
      .eth_rxd,
      .eth_rx_er(eth_rxerr),
      .rings_on,
      .rings,
      .jtag_tck(tck),
      .jtag_test_reset(test_reset),
      .jtag_sel_dtmcs(sel_dtmcs),
      .jtag_sel_dmi(sel_dmi),
      .jtag_capture(capture),
      .jtag_shift(shift),
      .jtag_update(update),
      .jtag_tdi(tdi),
      .jtag_tdo(tdo),
      .ndmreset,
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

  // As reset ends the PHY takes its settings from pins that it drives later: their
  // pull-ups there tell it to agree on a speed with the other end.
  always_ff @(posedge clk) eth_rstn <= !rst_q;
  assign eth_mdio = eth_mdio_oe ? eth_mdio_o : 1'bz;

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
