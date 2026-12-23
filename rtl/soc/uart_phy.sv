// The UART's serial line: 8N1, at one bit per 16 * divisor clocks. A divisor of 0
// counts as 1. A byte received without its stop bit is dropped.
module uart_phy (
    input logic        clk,
    input logic        rst,
    input logic [15:0] divisor,

    input  logic       tx_valid,
    output logic       tx_ready,
    input  logic [7:0] tx_data,
    output logic       tx_busy,
    output logic       txd,

    input  logic       rxd,
    output logic       rx_valid,
    output logic [7:0] rx_data
);
  logic [19:0] bit_clocks;
  assign bit_clocks = {divisor == '0 ? 16'd1 : divisor, 4'b0000};

  // ------------------------------------------------------------- transmit

  logic [9:0]  tx_shift_q;  // from the start bit to the stop bit
  logic [3:0]  tx_bits_q;
  logic [19:0] tx_clock_q;

  assign tx_busy  = tx_bits_q != '0;
  assign tx_ready = !tx_busy;

  always_ff @(posedge clk) begin
    txd <= rst || !tx_busy || tx_shift_q[0];
    if (rst) begin
      tx_bits_q <= '0;
    end else if (tx_valid && tx_ready) begin
      tx_shift_q <= {1'b1, tx_data, 1'b0};
      tx_bits_q  <= 4'd10;
      tx_clock_q <= bit_clocks - 20'd1;
    end else if (tx_busy) begin
      tx_clock_q <= tx_clock_q - 20'd1;
      if (tx_clock_q == '0) begin
        tx_shift_q <= {1'b1, tx_shift_q[9:1]};
        tx_bits_q  <= tx_bits_q - 4'd1;
        tx_clock_q <= bit_clocks - 20'd1;
      end
    end
  end

  // -------------------------------------------------------------- receive

  // Each bit is sampled in its middle, counting from the edge of the start bit.
  (* ASYNC_REG = "TRUE" *)logic [1:0]  sync_q;
  logic        rx_busy_q;
  logic [3:0]  rx_bits_q;
  logic [19:0] rx_clock_q;

  always_ff @(posedge clk) begin
    sync_q   <= {sync_q[0], rxd};
    rx_valid <= 1'b0;
    if (rst) begin
      sync_q    <= '1;
      rx_busy_q <= 1'b0;
    end else if (!rx_busy_q) begin
      rx_busy_q  <= !sync_q[1];
      rx_bits_q  <= '0;
      rx_clock_q <= {1'b0, bit_clocks[19:1]} - 20'd1;
    end else if (rx_clock_q != '0) begin
      rx_clock_q <= rx_clock_q - 20'd1;
    end else begin
      rx_clock_q <= bit_clocks - 20'd1;
      rx_bits_q  <= rx_bits_q + 4'd1;
      if (rx_bits_q == 4'd0) begin
        if (sync_q[1]) rx_busy_q <= 1'b0;  // a glitch, not a start bit
      end else if (rx_bits_q == 4'd9) begin
        rx_busy_q <= 1'b0;
        rx_valid  <= sync_q[1];
      end else begin
        rx_data <= {sync_q[1], rx_data[7:1]};
      end
    end
  end
endmodule
