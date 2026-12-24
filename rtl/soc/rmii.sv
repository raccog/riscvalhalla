// The two halves of an Ethernet controller that run on the PHY's 50 MHz clock: they turn
// bytes into RMII's pairs of bits and back. 100 Mbit/s and full duplex only, so carrier
// sense and collisions mean nothing here. ethernet.sv has the rest.
//
// To send, `tx_data` has whole frames, from the preamble to the CRC. It has to keep up
// until `tx_last`: a frame cannot pause. The gap between frames is made here.
//
// What is received has no preamble. After the last byte of a frame comes `rx_end`, with
// no byte but, in bit 0 of the data, whether the PHY saw an error. `rx_ready` low in a
// frame counts as one.
module rmii (
    input logic clk,
    input logic rst,

    input  logic       tx_valid,
    output logic       tx_ready,
    input  logic       tx_last,
    input  logic [7:0] tx_data,

    output logic       rx_valid,
    input  logic       rx_ready,
    output logic       rx_end,
    output logic [7:0] rx_data,

    // Registers at the pins.
    (* IOB = "TRUE" *) output logic       phy_tx_en,
    (* IOB = "TRUE" *) output logic [1:0] phy_txd,
    input logic       phy_crs_dv,
    input logic [1:0] phy_rxd,
    input logic       phy_rx_er
);
  // ----------------------------------------------------------------- send

  localparam logic [5:0] GAP = 6'd48;  // 96 bits

  logic [1:0] tx_pair_q;
  logic [5:0] gap_q;
  logic       sending;

  assign sending  = tx_valid && gap_q == '0;
  assign tx_ready = gap_q == '0 && tx_pair_q == 2'd3;

  always_ff @(posedge clk) begin
    phy_tx_en <= sending && !rst;
    phy_txd   <= sending && !rst ? tx_data[2*tx_pair_q+:2] : 2'b00;
    if (sending) tx_pair_q <= tx_pair_q + 2'd1;
    if (gap_q != '0) gap_q <= gap_q - 6'd1;
    if (sending && tx_pair_q == 2'd3 && tx_last) gap_q <= GAP;
    if (rst) begin
      tx_pair_q <= '0;
      gap_q     <= GAP;
    end
  end

  // -------------------------------------------------------------- receive

  typedef enum logic [1:0] {
    IDLE,
    PREAMBLE,
    DATA,
    SKIP       // what did not begin as a frame does
  } state_t;

  (* IOB = "TRUE" *) logic       dv_pin_q, er_pin_q;
  (* IOB = "TRUE" *) logic [1:0] rxd_pin_q;

  state_t     state_q;
  logic       dv_q, er_q, bad_q, carrier, lost;
  logic [1:0] rxd_q, rx_pair_q;
  logic [5:0] shift_q;

  // At its end a frame may still be coming out of the PHY when the carrier has gone.
  // CRS_DV then goes low for the first pair of each four bits and high for the second.
  // So only two lows in a row are the end. The one that comes before the other does
  // no harm, as it cannot fill a byte.
  assign carrier = dv_q || dv_pin_q;

  assign rx_end   = !carrier;
  assign rx_valid = state_q == DATA && (!carrier || rx_pair_q == 2'd3);
  assign rx_data  = carrier ? {rxd_q, shift_q} : {7'h0, bad_q || er_q};
  assign lost     = rx_valid && !rx_ready;

  always_ff @(posedge clk) begin
    {dv_pin_q, er_pin_q, rxd_pin_q} <= {phy_crs_dv, phy_rx_er, phy_rxd};
    {dv_q, er_q, rxd_q}             <= {dv_pin_q, er_pin_q, rxd_pin_q};

    shift_q   <= {rxd_q, shift_q[5:2]};
    rx_pair_q <= rx_pair_q + 2'd1;
    bad_q     <= bad_q || er_q || lost;

    case (state_q)
      // CRS_DV comes before the data, which are zeros until then.
      IDLE: if (dv_q && rxd_q != 2'b00) state_q <= rxd_q == 2'b01 ? PREAMBLE : SKIP;
      PREAMBLE: begin
        rx_pair_q <= '0;
        bad_q     <= 1'b0;
        if (rxd_q != 2'b01) state_q <= rxd_q == 2'b11 ? DATA : SKIP;
      end
      default: ;
    endcase
    // An end that finds no room is tried again.
    if (!carrier && !(state_q == DATA && lost)) state_q <= IDLE;
    if (rst) begin
      state_q <= IDLE;
      {dv_pin_q, dv_q} <= '0;
    end
  end
endmodule
