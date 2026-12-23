// The top level for Digilent's Nexys A7-100T: rtl/soc/soc.sv at 48 MHz, on the
// USB-UART. The pins are in nexys_a7.xdc.
//
// 48 MHz is 16 times 3 Mbaud, the boot ROM's rate, and four times mtime's 12 MHz. It
// also makes 115200 baud to within 0.2%, with divisor 26.
//
// LEDs: 0 is lit out of reset, 1 blinks with the clock, 2 is lit while the core
// finishes instructions, and 3 and 4 while the UART sends and receives.
module nexys_a7 (
    input  logic       clk100,
    input  logic       cpu_resetn,    // the red button
    input  logic       uart_txd_in,   // from the host; the names are Digilent's
    output logic       uart_rxd_out,
    output logic [4:0] led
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

  // Reset begins at once and ends in step with the clock, a while after the button
  // stops bouncing.
  logic reset_async, rst_q;
  (* ASYNC_REG = "TRUE" *)logic [1:0] reset_sync_q;
  logic [15:0] reset_count_q;

  assign reset_async = !cpu_resetn || !locked;
  always_ff @(posedge clk or posedge reset_async)
    if (reset_async) reset_sync_q <= '1;
    else reset_sync_q <= {reset_sync_q[0], 1'b0};

  always_ff @(posedge clk) begin
    if (reset_sync_q[1]) reset_count_q <= '1;
    else if (reset_count_q != '0) reset_count_q <= reset_count_q - 16'd1;
    rst_q <= reset_sync_q[1] || reset_count_q != '0;
  end

  logic retire;

  soc #(
      .BOOT_ROM("bootrom.hex"),
      .CLOCKS_PER_TICK(4)
  ) soc (
      .clk,
      .rst(rst_q),
      .uart_txd(uart_rxd_out),
      .uart_rxd(uart_txd_in),
      .retire
  );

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
    led      <= {rx_q != '0, tx_q != '0, retire_q != '0, beat_q[24], !rst_q};
  end
endmodule
