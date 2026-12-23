// An SPI controller with the registers of SiFive's, for which Linux has a driver
// (spi-sifive), and one chip select. It has the board's microSD card, which speaks SPI
// if asked to.
//
// It has SPI mode 0 only, one data line each way, and frames of 8 bits, most
// significant first. The registers for the rest read zero and ignore writes, and so do
// those of the delays: chip select moves half a clock of SCK before the first edge.
// The FIFOs hold 8 frames. Unlike SiFive's, this waits to start a frame until there is
// room for what it will receive, so none is lost.
//
// Drivers go on when the transmit FIFO is empty, with a frame still on its way. So a
// change of the clock, direction or chip select waits for that frame to end.
module spi (
    input logic clk,
    input logic rst,

    // The port of a device; see peripherals.sv. An access must be of one aligned word,
    // since a narrower read of rxdata would lose a frame.
    input  logic        req,
    input  logic        we,
    input  logic [11:3] addr,
    input  logic [7:0]  be,
    input  logic [63:0] wdata,
    output logic [63:0] rdata,
    output logic        err,
    output logic        irq,

    // Registers at the pins.
    (* IOB = "TRUE" *) output logic sck,
    (* IOB = "TRUE" *) output logic mosi,
    (* IOB = "TRUE" *) output logic cs_n,
    input logic miso
);
  localparam logic [1:0] CS_AUTO = 2'd0, CS_HOLD = 2'd2;

  logic [11:0] div_q;       // SCK has a period of 2 * (div + 1) clocks
  logic        csdef_q;     // chip select's level when it is not active
  logic [1:0]  csmode_q;
  logic        tx_only_q;   // of fmt.dir: throw away what comes
  logic [2:0]  txmark_q, rxmark_q;
  logic [1:0]  ie_q, ip;

  logic [7:0] tx_fifo[8], rx_fifo[8];
  logic [2:0] tx_head_q, tx_tail_q, rx_head_q, rx_tail_q;
  logic [3:0] tx_count_q, rx_count_q;
  logic [3:0] rx_owed_q;    // frames in the receive FIFO or on their way there

  // --------------------------------------------------------------- decode

  logic [11:0] offset;
  logic [31:0] value, result;
  logic        ok, read, write;

  assign ok     = be inside {8'h0f, 8'hf0} || (we && be == 8'h00);
  assign offset = {addr, be[4], 2'b00};
  assign value  = be[4] ? wdata[63:32] : wdata[31:0];
  assign read   = req && !we && ok;
  assign write  = req && we && ok && be != 8'h00;

  logic unused;
  assign unused = &{1'b0, value[31:12]};

  // --------------------------------------------------------------- frames

  logic        busy_q, sck_q, receive_q;
  logic [2:0]  bit_q;
  logic [7:0]  shift_q;
  logic [11:0] frame_div_q, half_q;
  logic        fall, last, start;

  assign fall  = busy_q && sck_q && half_q == '0;
  assign last  = fall && bit_q == 3'd7;
  assign start = (!busy_q || last) && tx_count_q != '0 && (tx_only_q || rx_owed_q != 4'd8);

  always_ff @(posedge clk) begin
    if (busy_q) begin
      half_q <= half_q - 12'd1;
      if (half_q == '0) begin
        half_q <= frame_div_q;
        sck_q  <= !sck_q;
      end
      if (fall) begin
        shift_q <= {shift_q[6:0], 1'b1};
        bit_q   <= bit_q + 3'd1;
      end
      if (last) busy_q <= 1'b0;
    end
    if (start) begin
      busy_q      <= 1'b1;
      bit_q       <= '0;
      shift_q     <= tx_fifo[tx_head_q];
      receive_q   <= !tx_only_q;
      frame_div_q <= div_q;
      half_q      <= div_q;
    end
    if (rst) begin
      busy_q <= 1'b0;
      sck_q  <= 1'b0;
    end
  end

  // The card changes its data after SCK falls, but that takes most of half a period to
  // get there and back at 24 MHz. So it is sampled not when SCK rises but at the end of
  // the bit, in the cycle in which the pin falls again.
  (* IOB = "TRUE" *) logic miso_q;
  logic       fall_q, sample_q, last_q, push_q;
  logic [6:0] in_q;

  always_ff @(posedge clk) begin
    // The pins are a cycle behind; everything here is, alike.
    sck  <= sck_q && !rst;
    mosi <= shift_q[7] && !rst;
    // Low in reset, when the card has no power, so as not to give it any.
    if (rst) cs_n <= 1'b0;
    else if (!busy_q) cs_n <= csdef_q ^ (csmode_q == CS_HOLD || (csmode_q == CS_AUTO && start));
    miso_q <= miso;

    fall_q   <= fall && !rst;
    last_q   <= last && receive_q && !rst;
    sample_q <= fall_q && !rst;
    push_q   <= last_q && !rst;
    if (sample_q) in_q <= {in_q[5:0], miso_q};
  end

  // ---------------------------------------------------------------- FIFOs

  logic tx_push, rx_pop;

  assign tx_push = write && offset == 12'h048 && tx_count_q != 4'd8;
  assign rx_pop  = read && offset == 12'h04c && rx_count_q != '0;

  always_ff @(posedge clk) begin
    if (tx_push) tx_fifo[tx_tail_q] <= value[7:0];
    if (push_q) rx_fifo[rx_tail_q] <= {in_q, miso_q};
    tx_head_q  <= tx_head_q + 3'(start);
    tx_tail_q  <= tx_tail_q + 3'(tx_push);
    tx_count_q <= tx_count_q + 4'(tx_push) - 4'(start);
    rx_head_q  <= rx_head_q + 3'(rx_pop);
    rx_tail_q  <= rx_tail_q + 3'(push_q);
    rx_count_q <= rx_count_q + 4'(push_q) - 4'(rx_pop);
    rx_owed_q  <= rx_owed_q + 4'(start && !tx_only_q) - 4'(rx_pop);
    if (rst) begin
      {tx_head_q, tx_tail_q, rx_head_q, rx_tail_q} <= '0;
      {tx_count_q, rx_count_q, rx_owed_q}          <= '0;
    end
  end

  // ------------------------------------------------------------ registers

  assign ip = {rx_count_q > {1'b0, rxmark_q}, tx_count_q < {1'b0, txmark_q}};

  always_ff @(posedge clk) begin
    if (write)
      case (offset)
        12'h000: div_q <= value[11:0];
        12'h014: csdef_q <= value[0];
        12'h018: csmode_q <= value[1:0];
        12'h040: tx_only_q <= value[3];
        12'h050: txmark_q <= value[2:0];
        12'h054: rxmark_q <= value[2:0];
        12'h070: ie_q <= value[1:0];
        default: ;
      endcase
    if (rst) begin
      div_q     <= 12'd3;
      csdef_q   <= 1'b1;
      csmode_q  <= CS_AUTO;
      tx_only_q <= 1'b0;
      txmark_q  <= '0;
      rxmark_q  <= '0;
      ie_q      <= '0;
    end
    irq <= !rst && (ie_q & ip) != '0;
  end

  always_comb
    case (offset)
      12'h000: result = 32'(div_q);
      12'h014: result = 32'(csdef_q);
      12'h018: result = 32'(csmode_q);
      12'h040: result = {12'h0, 4'd8, 12'h0, tx_only_q, 3'b000};
      12'h048: result = {tx_count_q == 4'd8, 31'h0};
      12'h04c: result = rx_count_q == '0 ? 32'h8000_0000 : 32'(rx_fifo[rx_head_q]);
      12'h050: result = 32'(txmark_q);
      12'h054: result = 32'(rxmark_q);
      12'h070: result = 32'(ie_q);
      12'h074: result = 32'(ip);
      default: result = '0;
    endcase

  always_ff @(posedge clk) begin
    err   <= !ok;
    rdata <= {2{result}};
  end
endmodule
