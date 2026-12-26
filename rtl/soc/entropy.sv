// Samples of eight free-running ring oscillators, for a program to make random numbers of. The
// rings are not in here, as only the FPGA has them (rtl/fpga/rings.sv). Nor does this improve on
// the samples: a program has to test them, and to hash many into few.
//
//   0x00  CONTROL   bit 0 turns the rings on, and the sampling
//   0x08  INTERVAL  clocks between samples, 16 to 65,535; 8,192 after a reset. What is written
//                   and is out of range becomes the nearest that is not
//   0x10  SELECT    8, as after a reset: a byte of a word has one sample of each ring, ring 0's
//                   in its bit 0. 0 to 7: a word has 64 samples of this ring
//   0x18  STATUS    bit 0: a word is ready. Bit 1: samples were left out as the buffer was full;
//                   writing 1 to it clears it
//   0x20  DATA      the oldest word, which this takes out of the buffer, or 0
//
// The oldest sample of a word is in its lowest bits. The buffer has 32 words. The samples within
// a word are always an interval apart, as some are only left out between two words. A write to one
// of the first three empties the buffer and begins a new word, so none has samples of two kinds.
module entropy (
    input logic clk,
    input logic rst,

    // The port of a device; see peripherals.sv. An access must be of a whole doubleword, since a
    // narrower read of DATA would lose the rest.
    input  logic        req,
    input  logic        we,
    input  logic [11:3] addr,
    input  logic [7:0]  be,
    input  logic [63:0] wdata,
    output logic [63:0] rdata,
    output logic        err,

    output logic       rings_on,
    input  logic [7:0] rings       // in no clock
);
  localparam logic [15:0] SHORTEST = 16'd16, USUAL = 16'd8192;
  localparam logic [3:0]  ALL = 4'd8;

  // --------------------------------------------------------------- decode

  logic        ok, read, write, restart, pop;
  logic [63:0] result;
  logic [15:0] interval_q;
  logic [3:0]  select_q;
  logic        lost_q;

  assign ok      = be == 8'hff || (we && be == 8'h00);
  assign read    = req && !we && ok;
  assign write   = req && we && be == 8'hff;
  assign restart = write && addr inside {9'd0, 9'd1, 9'd2};

  always_ff @(posedge clk) begin
    if (write)
      case (addr)
        9'd0: rings_on <= wdata[0];
        9'd1:
        if (wdata[63:16] != '0) interval_q <= '1;
        else interval_q <= wdata[15:0] < SHORTEST ? SHORTEST : wdata[15:0];
        9'd2: select_q <= wdata < 64'(ALL) ? wdata[3:0] : ALL;
        default: ;
      endcase
    if (rst) begin
      rings_on   <= 1'b0;
      interval_q <= USUAL;
      select_q   <= ALL;
    end
  end

  // -------------------------------------------------------------- samples

  // An edge of a ring often comes as the first of these takes it. The second gives it a clock to
  // become a 0 or a 1.
  (* ASYNC_REG = "TRUE" *) logic [7:0] meta_q, sync_q;

  always_ff @(posedge clk) {sync_q, meta_q} <= {meta_q, rings};

  logic [15:0] wait_q;
  logic [63:0] word_q;
  logic [5:0]  count_q;    // of the samples in the word so far
  logic        due, full, take, last, push_q, restart_q;

  assign due  = rings_on && wait_q == '0;
  assign take = due && !full;
  assign last = count_q == (select_q == ALL ? 6'd7 : 6'd63);

  always_ff @(posedge clk) begin
    // The first is a whole interval after the rings are turned on.
    wait_q <= !rings_on || due ? interval_q - 16'd1 : wait_q - 16'd1;
    if (take) begin
      word_q  <= select_q == ALL ? {sync_q, word_q[63:8]} : {sync_q[select_q[2:0]], word_q[63:1]};
      count_q <= last ? '0 : count_q + 6'd1;
    end
    push_q <= take && last;
    // INTERVAL has its new value only in the clock after a write.
    restart_q <= rst || restart;
    if (restart_q) wait_q <= interval_q - 16'd1;
    if (rst || restart || restart_q) begin
      count_q <= '0;
      push_q  <= 1'b0;
    end
  end

  // --------------------------------------------------------------- buffer

  logic [63:0] buffer[32];
  logic [4:0]  head_q, tail_q;
  logic [5:0]  used_q;

  // An interval is far longer than the clock between `last` and the word's being in there, so
  // this is right again when the next sample is due.
  assign full = used_q == 6'd32;
  assign pop  = read && addr == 9'd4 && used_q != '0;

  always_ff @(posedge clk) begin
    if (push_q) buffer[tail_q] <= word_q;
    tail_q <= tail_q + 5'(push_q);
    head_q <= head_q + 5'(pop);
    used_q <= used_q + 6'(push_q) - 6'(pop);
    if (write && addr == 9'd3 && wdata[1]) lost_q <= 1'b0;
    if (due && full) lost_q <= 1'b1;
    if (rst || restart) begin
      {head_q, tail_q} <= '0;
      used_q           <= '0;
      lost_q           <= 1'b0;
    end
  end

  // --------------------------------------------------------------- answer

  always_comb
    case (addr)
      9'd0: result = 64'(rings_on);
      9'd1: result = 64'(interval_q);
      9'd2: result = 64'(select_q);
      9'd3: result = 64'({lost_q, used_q != '0});
      9'd4: result = used_q != '0 ? buffer[head_q] : '0;
      default: result = '0;
    endcase

  always_ff @(posedge clk) begin
    err   <= !ok;
    rdata <= result;
  end
endmodule
