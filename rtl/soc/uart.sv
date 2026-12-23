// A 16550A UART with byte-wide registers, as in src/uart.rs, and FIFOs of 16 bytes.
// This half has the registers and FIFOs; uart_phy.sv has the serial line.
//
// Unlike the simulator's, it takes time to send. THRE and its interrupt mean that
// the transmit FIFO is empty, and then a driver may write 16 bytes. Received data
// is reported from the first byte, whatever trigger level FCR asks for, so there is
// no character timeout. Modem status interrupts never come.
module uart (
    input logic clk,
    input logic rst,

    // The port of a device; see peripherals.sv. An access must be of one byte,
    // since reading a register may change it.
    input  logic        req,
    input  logic        we,
    input  logic [11:3] addr,
    input  logic [7:0]  be,
    input  logic [63:0] wdata,
    output logic [63:0] rdata,
    output logic        err,
    output logic        irq,

    output logic [15:0] divisor,
    output logic        tx_valid,
    input  logic        tx_ready,
    output logic [7:0]  tx_data,
    input  logic        tx_busy,   // a byte it took is still going out
    input  logic        rx_valid,
    input  logic [7:0]  rx_data
);
  localparam int IER_RX = 0, IER_THRE = 1, IER_LINE = 2;

  logic [3:0]  ier_q;
  logic [7:0]  lcr_q, scr_q;
  logic [4:0]  mcr_q;
  logic [15:0] divisor_q;
  logic        fifo_q, overrun_q, thre_q;  // thre_q: a THRE interrupt is due

  logic [7:0] tx_fifo[16], rx_fifo[16];
  logic [3:0] tx_head_q, tx_tail_q, rx_head_q, rx_tail_q;
  logic [4:0] tx_count_q, rx_count_q;

  // --------------------------------------------------------------- decode

  logic [2:0] index;
  logic [7:0] value, result;
  logic       ok, in_range, read, write, dlab, loopback;

  always_comb begin
    index = '0;
    value = '0;
    for (int i = 0; i < 8; i++)
      if (be[i]) begin
        index |= 3'(i);
        value |= wdata[8*i+:8];
      end
  end

  assign ok       = $onehot(be) || (we && be == '0);
  assign in_range = addr == '0 && ok && be != '0;
  assign read     = req && !we && in_range;
  assign write    = req && we && in_range;
  assign dlab     = lcr_q[7];
  assign loopback = mcr_q[4];

  // ---------------------------------------------------------------- FIFOs

  logic [4:0] capacity;
  logic       thr_write, fcr_write, fifo_change;
  logic       tx_push, tx_pop, tx_clear, rx_in, rx_push, rx_pop, rx_clear;

  assign capacity    = fifo_q ? 5'd16 : 5'd1;
  assign thr_write   = write && index == 3'd0 && !dlab;
  assign fcr_write   = write && index == 3'd2;
  assign fifo_change = fcr_write && value[0] != fifo_q;

  assign tx_push  = thr_write && !loopback && tx_count_q < capacity;
  assign tx_pop   = tx_valid && tx_ready;
  assign tx_clear = fifo_change || (fcr_write && value[2]);
  assign rx_in    = loopback ? thr_write : rx_valid;
  assign rx_push  = rx_in && rx_count_q < capacity;
  assign rx_pop   = read && index == 3'd0 && !dlab && rx_count_q != '0;
  assign rx_clear = fifo_change || (fcr_write && value[1]);

  assign tx_valid = tx_count_q != '0;
  assign tx_data  = tx_fifo[tx_head_q];
  assign divisor  = divisor_q;

  always_ff @(posedge clk) begin
    if (tx_push) tx_fifo[tx_tail_q] <= value;
    if (rx_push) rx_fifo[rx_tail_q] <= loopback ? value : rx_data;

    if (rst || tx_clear) begin
      tx_head_q  <= '0;
      tx_tail_q  <= '0;
      tx_count_q <= '0;
    end else begin
      tx_head_q  <= tx_head_q + 4'(tx_pop);
      tx_tail_q  <= tx_tail_q + 4'(tx_push);
      tx_count_q <= tx_count_q + 5'(tx_push) - 5'(tx_pop);
    end

    if (rst || rx_clear) begin
      rx_head_q  <= '0;
      rx_tail_q  <= '0;
      rx_count_q <= '0;
    end else begin
      rx_head_q  <= rx_head_q + 4'(rx_pop);
      rx_tail_q  <= rx_tail_q + 4'(rx_push);
      rx_count_q <= rx_count_q + 5'(rx_push) - 5'(rx_pop);
    end
  end

  // ----------------------------------------------------------- interrupts

  logic [3:0] cause;  // as IIR gives it, in the 16550's order of priority

  always_comb begin
    if (ier_q[IER_LINE] && overrun_q) cause = 4'h6;
    else if (ier_q[IER_RX] && rx_count_q != '0) cause = 4'h4;
    else if (ier_q[IER_THRE] && thre_q) cause = 4'h2;
    else cause = 4'h1;
  end

  always_ff @(posedge clk) begin
    irq <= !rst && cause != 4'h1;

    // The interrupt comes when the FIFO empties, and when it is turned on with the
    // FIFO empty, which is how drivers start to send. Reading IIR ends it.
    if (rst || thr_write || (read && index == 3'd2 && cause == 4'h2)) thre_q <= 1'b0;
    if (tx_pop && tx_count_q == 5'd1 && !tx_push) thre_q <= 1'b1;
    if (thr_write && loopback) thre_q <= 1'b1;
    if (write && index == 3'd1 && !dlab && value[1] && !ier_q[IER_THRE] && !tx_valid)
      thre_q <= 1'b1;

    if (rst || (read && index == 3'd5)) overrun_q <= 1'b0;
    if (rx_in && !rx_push) overrun_q <= 1'b1;
  end

  // ------------------------------------------------------------ registers

  always_ff @(posedge clk) begin
    if (write)
      case (index)
        3'd0: if (dlab) divisor_q[7:0] <= value;
        3'd1:
        if (dlab) divisor_q[15:8] <= value;
        else ier_q <= value[3:0];
        3'd2: fifo_q <= value[0];
        3'd3: lcr_q <= value;
        3'd4: mcr_q <= value[4:0];
        3'd7: scr_q <= value;
        default: ;
      endcase
    if (rst) begin
      divisor_q <= '0;
      ier_q     <= '0;
      fifo_q    <= 1'b0;
      lcr_q     <= '0;
      mcr_q     <= '0;
      scr_q     <= '0;
    end
  end

  always_comb
    case (index)
      3'd0: result = dlab ? divisor_q[7:0] : rx_count_q != '0 ? rx_fifo[rx_head_q] : 8'h00;
      3'd1: result = dlab ? divisor_q[15:8] : {4'h0, ier_q};
      3'd2: result = {{2{fifo_q}}, 2'b00, cause};
      3'd3: result = lcr_q;
      3'd4: result = {3'b000, mcr_q};
      3'd5: result = {1'b0, !tx_valid && !tx_busy, !tx_valid, 3'b000, overrun_q, rx_count_q != '0};
      // A peer that is there and ready. Loopback connects MCR here instead, by
      // which drivers tell that there is a UART.
      3'd6: result = loopback ? {mcr_q[3], mcr_q[2], mcr_q[0], mcr_q[1], 4'h0} : 8'hb0;
      3'd7: result = scr_q;
    endcase

  always_ff @(posedge clk) begin
    err   <= !ok;
    rdata <= in_range ? {8{result}} : '0;
  end
endmodule
