// A 100 Mbit/s full-duplex Ethernet controller for a PHY with an RMII interface. It has
// the registers of the OpenCores Ethernet MAC, for which Linux has a driver (ethoc).
//
//   0x0000  registers, a word each
//   0x0400  buffer descriptors, 32 of them
//   0x8000  32 KiB of packet memory
//
// The real one reads and writes main memory. This one has only its own packet memory to
// keep frames in, so there is no DMA to be incoherent with the caches: the CPU copies.
// The driver allows for that, given the memory's address as its second region. It takes
// eight buffers of 1536 bytes to send from and thirteen to receive into.
//
// What differs from the real one:
//
// - The address in a descriptor counts modulo 32 KiB. A receive buffer has to be aligned
//   to 8 bytes, and up to 7 bytes after a frame are overwritten.
// - There are no collisions, pause frames or loopback (the PHY has a loopback). Lengths
//   are as PACKETLEN is after a reset: frames under 64 bytes are dropped unless RECSMALL
//   is set, and those over 1536 are marked as too long. The registers for the rest read
//   zero, or as they are after a reset.
// - Clearing RXEN or TXEN drops what is under way, and the descriptors start over.
//
// The clock of the PHY has no relation to `clk`. Frames cross as bytes, and everything
// but the pins' side of that (rmii.sv) runs on `clk`, which must be fast enough to make
// a byte in every 80 ns with a few cycles to spare in every eight.
module ethernet (
    input logic clk,
    input logic rst,

    // The port of a device; see peripherals.sv. Outside of the packet memory an access
    // must be of one aligned word.
    input  logic        req,
    input  logic        we,
    input  logic [15:3] addr,
    input  logic [7:0]  be,
    input  logic [63:0] wdata,
    output logic [63:0] rdata,
    output logic        err,
    output logic        irq,

    output logic mdc,
    output logic mdio_o,
    output logic mdio_oe,
    input  logic mdio_i,

    input  logic       phy_clk,     // 50 MHz
    output logic       phy_tx_en,
    output logic [1:0] phy_txd,
    input  logic       phy_crs_dv,
    input  logic [1:0] phy_rxd,
    input  logic       phy_rx_er
);
  // Of MODER.
  localparam int RXEN = 0, TXEN = 1, NO_BROADCAST = 3, PROMISCUOUS = 5, CRCEN = 13, PAD = 15, RECSMALL = 16;
  // Of INT_SOURCE.
  localparam int TXB = 0, RXB = 2, RXE = 3, BUSY = 4;
  // Of a descriptor.
  localparam int WRAP = 13, IRQ = 14, READY = 15;  // READY is EMPTY for receiving
  localparam int TX_CRC = 11, TX_PAD = 12;

  localparam int MAX_FRAME = 1536, MIN_FRAME = 64;

  // One byte more of a CRC, least significant bit first, as Ethernet sends bytes.
  function automatic logic [31:0] crc_step(input logic [31:0] crc, input logic [7:0] data);
    logic [31:0] c;
    c = crc ^ 32'(data);
    for (int i = 0; i < 8; i++) c = (c >> 1) ^ (c[0] ? 32'hedb8_8320 : 32'h0);
    return c;
  endfunction
  // What it comes to over a frame with its own CRC.
  localparam logic [31:0] CRC_GOOD = 32'hdebb_20e3;

  // --------------------------------------------------------------- decode

  logic [11:0] offset;
  logic [31:0] value;
  logic        ok, in_memory, write, at_bd;

  assign in_memory = addr[15];
  assign ok        = in_memory || be inside {8'h0f, 8'hf0} || (we && be == 8'h00);
  assign offset    = {addr[11:3], be[4], 2'b00};
  assign value     = be[4] ? wdata[63:32] : wdata[31:0];
  assign write     = req && we && ok && !in_memory && addr[14:12] == '0 && be != 8'h00;
  assign at_bd     = offset[11:8] == 4'h4;

  // ------------------------------------------------------------ registers

  logic [16:0] moder_q;
  logic [6:0]  int_source_q, int_mask_q, events;
  logic [7:0]  tx_bd_num_q;
  logic [47:0] mac_q;    // the first byte on the wire is the most significant
  logic [63:0] hash_q;

  logic [7:0]  mii_div_q;
  logic [4:0]  mii_phy_q, mii_reg_q;
  logic [15:0] mii_tx_q, mii_rx_q;
  logic        mii_busy_q;

  always_ff @(posedge clk) begin
    int_source_q <= int_source_q | events;
    if (write)
      case (offset)
        12'h000: moder_q <= value[16:0];
        // An event in the cycle in which it is cleared is a new one.
        12'h004: int_source_q <= (int_source_q & ~value[6:0]) | events;
        12'h008: int_mask_q <= value[6:0];
        12'h020: tx_bd_num_q <= value[7:0];
        12'h028: mii_div_q <= value[7:0];
        12'h030: {mii_reg_q, mii_phy_q} <= {value[12:8], value[4:0]};
        12'h034: mii_tx_q <= value[15:0];
        12'h040: mac_q[31:0] <= value;
        12'h044: mac_q[47:32] <= value[15:0];
        12'h048: hash_q[31:0] <= value;
        12'h04c: hash_q[63:32] <= value;
        default: ;
      endcase
    if (rst) begin
      moder_q      <= 17'h0a000;
      int_source_q <= '0;
      int_mask_q   <= '0;
      tx_bd_num_q  <= 8'h40;
      mii_div_q    <= 8'h64;
      {mii_reg_q, mii_phy_q, mii_tx_q} <= '0;
      mac_q        <= '0;
      hash_q       <= '0;
    end
    irq <= !rst && (int_source_q & int_mask_q) != '0;
  end

  // ---------------------------------------------------------- descriptors

  // Three places look at them, and one at a time writes: the CPU first, then the
  // receiver, then the sender. `bd_status` has the length too.
  logic [31:0] bd_status[32], bd_address[32];
  logic [4:0]  tx_index_q, rx_index_q, bd_windex;
  logic        cpu_bd_write, rx_bd_write, tx_bd_write, rx_bd_done, tx_bd_done;
  logic [31:0] bd_wstatus, tx_wstatus, rx_wstatus, tx_status, rx_status;

  assign cpu_bd_write = write && at_bd && !offset[2];
  assign rx_bd_done   = rx_bd_write && !cpu_bd_write;
  assign tx_bd_done   = tx_bd_write && !cpu_bd_write && !rx_bd_write;
  assign bd_windex    = cpu_bd_write ? offset[7:3] : rx_bd_write ? rx_index_q : tx_index_q;
  assign bd_wstatus   = cpu_bd_write ? value : rx_bd_write ? rx_wstatus : tx_wstatus;
  assign tx_status    = bd_status[tx_index_q];
  assign rx_status    = bd_status[rx_index_q];

  always_ff @(posedge clk) begin
    if (cpu_bd_write || rx_bd_write || tx_bd_write) bd_status[bd_windex] <= bd_wstatus;
    if (write && at_bd && offset[2]) bd_address[offset[7:3]] <= value;
  end

  // -------------------------------------------------------- packet memory

  // One port for the CPU, and one for the receiver, which goes first, and the sender.
  // What the sender has read stays there until it reads again.
  logic [63:0] cpu_rdata, tx_word, rx_word;
  logic        rx_store, tx_load;
  logic [14:3] rx_waddr, tx_raddr, mac_addr;

  assign mac_addr = rx_store ? rx_waddr : tx_raddr;

  // A lane is a RAM of its own, for Vivado to see two ports with a byte's enable each.
  // It needs a process for each port, which always_ff does not allow.
  for (genvar b = 0; b < 8; b++) begin : g_lane
    (* ram_style = "block" *) logic [7:0] ram[4096];
    logic [7:0] cpu_byte_q, tx_byte_q;

    /* verilator lint_off MULTIDRIVEN */
    always @(posedge clk)
      if (req && in_memory) begin
        if (we && be[b]) ram[addr[14:3]] <= wdata[8*b+:8];
        cpu_byte_q <= ram[addr[14:3]];
      end
    always @(posedge clk)
      if (rx_store) ram[mac_addr] <= rx_word[8*b+:8];
      else if (tx_load) tx_byte_q <= ram[mac_addr];
    /* verilator lint_on MULTIDRIVEN */

    assign cpu_rdata[8*b+:8] = cpu_byte_q;
    assign tx_word[8*b+:8]   = tx_byte_q;
  end

  // ----------------------------------------------------------------- send

  typedef enum logic [2:0] {
    TX_IDLE,
    TX_PREAMBLE,
    TX_DATA,
    TX_ZEROS,
    TX_SUM,
    TX_DONE
  } tx_state_t;

  tx_state_t   tx_state_q;
  logic        tx_live_q;           // not switched off since the frame began
  logic        tx_word_q;           // tx_word has the next byte
  logic [15:0] tx_count_q;          // bytes sent of this part of the frame, or of data and zeros
  logic [15:0] tx_length_q;
  logic [14:0] tx_base_q;
  logic        tx_pad_q, tx_sum_q;
  logic [14:0] tx_at;
  logic [31:0] tx_crc_q;
  logic        tx_push, tx_ready, tx_last;
  logic [7:0]  tx_byte;

  assign tx_at    = tx_base_q + tx_count_q[14:0];
  assign tx_raddr = tx_at[14:3];
  assign tx_load  = tx_state_q == TX_DATA && !tx_word_q && !rx_store;

  // Whether nothing comes after this byte.
  logic tx_data_end, tx_zeros_end;
  assign tx_data_end  = tx_count_q + 16'd1 >= tx_length_q;
  assign tx_zeros_end = !tx_pad_q || tx_count_q + 16'd1 >= 16'(MIN_FRAME - 4);

  always_comb begin
    tx_push = 1'b1;
    tx_last = 1'b0;
    tx_byte = 8'h00;
    case (tx_state_q)
      TX_PREAMBLE: tx_byte = tx_count_q == 16'd7 ? 8'hd5 : 8'h55;
      TX_DATA: begin
        tx_push = tx_word_q;
        tx_byte = tx_word[8*tx_at[2:0]+:8];
        tx_last = tx_data_end && tx_zeros_end && !tx_sum_q;
      end
      TX_ZEROS: tx_last = tx_zeros_end && !tx_sum_q;
      TX_SUM: begin
        // The CPU may have changed a frame that it switched off, so spoil that.
        tx_byte = tx_crc_q[7:0] ^ {8{tx_live_q}};
        tx_last = tx_count_q[1:0] == 2'd3;
      end
      default: tx_push = 1'b0;
    endcase
  end

  assign tx_bd_write = tx_state_q == TX_DONE && tx_live_q;
  assign tx_wstatus  = tx_status & ~32'h0000_81ff;

  always_ff @(posedge clk) begin
    if (tx_load) tx_word_q <= 1'b1;
    if (tx_push && tx_ready) begin
      tx_count_q <= tx_count_q + 16'd1;
      if (tx_state_q == TX_SUM) tx_crc_q <= tx_crc_q >> 8;
      else if (tx_state_q != TX_PREAMBLE) tx_crc_q <= crc_step(tx_crc_q, tx_byte);
    end

    case (tx_state_q)
      TX_IDLE:
      if (moder_q[TXEN] && tx_status[READY]) begin
        tx_state_q  <= TX_PREAMBLE;
        tx_live_q   <= 1'b1;
        tx_length_q <= tx_status[31:16];
        tx_base_q   <= bd_address[tx_index_q][14:0];
        tx_pad_q    <= tx_status[TX_PAD] || moder_q[PAD];
        tx_sum_q    <= tx_status[TX_CRC] || moder_q[CRCEN];
      end
      TX_PREAMBLE:
      if (tx_ready && tx_count_q == 16'd7) begin
        tx_state_q <= tx_length_q == '0 ? TX_ZEROS : TX_DATA;
        tx_count_q <= '0;
      end
      TX_DATA:
      if (tx_push && tx_ready) begin
        if (tx_at[2:0] == 3'd7) tx_word_q <= 1'b0;
        if (tx_data_end) begin
          tx_state_q <= !tx_zeros_end ? TX_ZEROS : tx_sum_q ? TX_SUM : TX_DONE;
          if (tx_zeros_end) tx_count_q <= '0;
        end
      end
      TX_ZEROS:
      if (tx_ready && tx_zeros_end) begin
        tx_state_q <= tx_sum_q ? TX_SUM : TX_DONE;
        tx_count_q <= '0;
      end
      TX_SUM: if (tx_ready && tx_last) tx_state_q <= TX_DONE;
      default:  // TX_DONE
      if (tx_bd_done || !tx_live_q) begin
        tx_state_q <= TX_IDLE;
        if (tx_live_q) tx_index_q <= tx_status[WRAP] ? '0 : tx_index_q + 5'd1;
      end
    endcase

    if (tx_state_q inside {TX_IDLE, TX_DONE}) begin
      tx_count_q <= '0;
      tx_word_q  <= 1'b0;
      tx_crc_q   <= '1;
    end
    if (!moder_q[TXEN]) begin
      tx_live_q  <= 1'b0;
      tx_index_q <= '0;
    end
    if (rst) tx_state_q <= TX_IDLE;
  end

  // -------------------------------------------------------------- receive

  typedef enum logic [1:0] {
    RX_IDLE,
    RX_START,
    RX_DATA,
    RX_DONE
  } rx_state_t;

  rx_state_t   rx_state_q;
  logic        rx_live_q;           // not switched off since the frame began
  logic        rx_room_q;           // the descriptor was free
  logic        rx_error_q;
  logic [11:0] rx_count_q;          // sticks at its largest
  logic [14:3] rx_base_q;
  logic [55:0] rx_bytes_q;
  logic [47:0] rx_target_q;         // the address that the frame is for
  logic [31:0] rx_crc_q;
  logic [5:0]  rx_hash_q;
  logic        rx_valid, rx_pop, rx_end, rx_take;
  logic [7:0]  rx_byte;

  assign rx_pop  = rx_state_q == RX_DATA;
  assign rx_take = rx_pop && rx_valid && !rx_end;

  // Eight bytes at a time, and what is left at the end, moved to its place.
  logic [2:0] rx_lane;
  assign rx_lane  = rx_count_q[2:0];
  assign rx_waddr = rx_base_q + 12'(rx_count_q[11:3]);
  assign rx_store = rx_pop && rx_valid && rx_live_q && rx_room_q && rx_count_q < 12'(MAX_FRAME)
      && (rx_end ? rx_lane != 3'd0 : rx_lane == 3'd7);
  assign rx_word  = rx_end ? {8'h0, rx_bytes_q >> (6'd56 - {rx_lane, 3'd0})} : {rx_byte, rx_bytes_q};

  logic rx_group, rx_match, rx_short, rx_long, rx_bad, rx_wanted;
  assign rx_group = rx_target_q[40];
  assign rx_match = rx_target_q == '1 ? !moder_q[NO_BROADCAST]
      : rx_group ? hash_q[rx_hash_q] : rx_target_q == mac_q;
  assign rx_short  = rx_count_q < 12'(MIN_FRAME);
  assign rx_long   = rx_count_q > 12'(MAX_FRAME);
  assign rx_bad    = rx_error_q || rx_crc_q != CRC_GOOD;
  assign rx_wanted = rx_state_q == RX_DONE && rx_live_q && (rx_match || moder_q[PROMISCUOUS])
      && (!rx_short || (moder_q[RECSMALL] && rx_count_q >= 12'd6));

  // The PHY's errors count as a wrong CRC as well, since the driver ignores their bit.
  assign rx_bd_write = rx_wanted && rx_room_q;
  assign rx_wstatus  = {4'h0, rx_count_q, rx_status[15:0] & 16'h6000}
      | {24'h0, !rx_match, 1'b0, rx_error_q, 1'b0, rx_long, rx_short, rx_bad, 1'b0};

  always_ff @(posedge clk) begin
    case (rx_state_q)
      RX_IDLE: if (rx_valid) rx_state_q <= RX_START;
      RX_START: begin
        rx_state_q <= RX_DATA;
        rx_live_q  <= 1'b1;
        rx_room_q  <= rx_status[READY];
        rx_base_q  <= bd_address[rx_index_q][14:3];
        rx_count_q <= '0;
        rx_crc_q   <= '1;
      end
      RX_DATA: if (rx_valid && rx_end) rx_state_q <= RX_DONE;
      default:  // RX_DONE
      if (!rx_bd_write || rx_bd_done) begin
        rx_state_q <= RX_IDLE;
        // The first to receive into is the first after those to send from.
        if (rx_bd_write) rx_index_q <= rx_status[WRAP] ? tx_bd_num_q[4:0] : rx_index_q + 5'd1;
      end
    endcase

    if (rx_take) begin
      if (rx_count_q != '1) rx_count_q <= rx_count_q + 12'd1;
      rx_bytes_q <= {rx_byte, rx_bytes_q[55:8]};
      rx_crc_q   <= crc_step(rx_crc_q, rx_byte);
      if (rx_count_q < 12'd6) rx_target_q <= {rx_target_q[39:0], rx_byte};
    end
    // The driver's hash is the top six bits of the CRC the other way round.
    if (rx_count_q == 12'd6) rx_hash_q <= {<<{rx_crc_q[5:0]}};
    if (rx_pop && rx_valid && rx_end) rx_error_q <= rx_byte[0];

    if (!moder_q[RXEN]) begin
      rx_live_q  <= 1'b0;
      rx_index_q <= tx_bd_num_q[4:0];
    end
    if (rst) rx_state_q <= RX_IDLE;
  end

  // -------------------------------------------------------------- the PHY

  logic phy_rst, phy_rst_meta_q, phy_rst_q;
  logic phy_tx_valid, phy_tx_ready, phy_tx_last;
  logic phy_rx_valid, phy_rx_ready, phy_rx_end;
  logic [7:0] phy_tx_data, phy_rx_data;

  always_ff @(posedge phy_clk) {phy_rst_q, phy_rst_meta_q} <= {phy_rst_meta_q, rst};
  assign phy_rst = phy_rst_q;

  afifo #(
      .WIDTH(9),
      .DEPTH(16)
  ) tx_bytes (
      .wclk(clk),
      .wrst(rst),
      .wvalid(tx_push),
      .wready(tx_ready),
      .wdata({tx_last, tx_byte}),
      .rclk(phy_clk),
      .rrst(phy_rst),
      .rvalid(phy_tx_valid),
      .rready(phy_tx_ready),
      .rdata({phy_tx_last, phy_tx_data})
  );

  afifo #(
      .WIDTH(9),
      .DEPTH(16)
  ) rx_bytes (
      .wclk(phy_clk),
      .wrst(phy_rst),
      .wvalid(phy_rx_valid),
      .wready(phy_rx_ready),
      .wdata({phy_rx_end, phy_rx_data}),
      .rclk(clk),
      .rrst(rst),
      .rvalid(rx_valid),
      .rready(rx_pop),
      .rdata({rx_end, rx_byte})
  );

  rmii rmii (
      .clk(phy_clk),
      .rst(phy_rst),
      .tx_valid(phy_tx_valid),
      .tx_ready(phy_tx_ready),
      .tx_last(phy_tx_last),
      .tx_data(phy_tx_data),
      .rx_valid(phy_rx_valid),
      .rx_ready(phy_rx_ready),
      .rx_end(phy_rx_end),
      .rx_data(phy_rx_data),
      .phy_tx_en,
      .phy_txd,
      .phy_crs_dv,
      .phy_rxd,
      .phy_rx_er
  );

  // ----------------------------------------------- the PHY's registers

  // A frame is 64 bits, of which 32 are ones. Each side changes the line after an edge of
  // MDC on which the other does not look: this one after it falls, the PHY after it rises.
  // The PHY takes up to 300 ns, so its bit is taken as late as can be, when MDC rises
  // again.
  logic [31:0] mii_shift_q;
  logic [6:0]  mii_bits_q;     // left to do
  logic [7:0]  mii_clock_q;
  logic        mii_read_q, mii_half, mii_start;
  logic [1:0]  mdio_sync_q;

  assign mii_half  = mii_clock_q == '0;
  assign mii_start = write && offset == 12'h02c && value[2:1] != '0 && !mii_busy_q;

  always_ff @(posedge clk) begin
    mdio_sync_q <= {mdio_sync_q[0], mdio_i};
    mii_clock_q <= mii_half ? (mii_div_q[7:1] == '0 ? 8'd0 : 8'(mii_div_q[7:1]) - 8'd1)
        : mii_clock_q - 8'd1;
    if (mii_busy_q && mii_half) begin
      mdc <= !mdc;
      if (!mdc) mii_rx_q <= mii_read_q ? {mii_rx_q[14:0], mdio_sync_q[1]} : mii_rx_q;
      else begin
        mii_bits_q <= mii_bits_q - 7'd1;
        if (mii_bits_q <= 7'd32) mii_shift_q <= mii_shift_q << 1;
        // In a read the PHY has the line from the two bits before the data on.
        mdio_oe <= mii_bits_q != 7'd1 && !(mii_read_q && mii_bits_q <= 7'd19);
        if (mii_bits_q == 7'd1) mii_busy_q <= 1'b0;
      end
    end
    if (mii_start) begin
      mii_busy_q  <= 1'b1;
      mii_read_q  <= !value[2];
      mii_shift_q <= {2'b01, value[2] ? 2'b01 : 2'b10, mii_phy_q, mii_reg_q, 2'b10, mii_tx_q};
      mii_bits_q  <= 7'd64;
      mii_clock_q <= 8'(mii_div_q[7:1]);
      mdio_oe     <= 1'b1;
    end
    if (rst) begin
      mii_busy_q <= 1'b0;
      mdc        <= 1'b0;
      mdio_oe    <= 1'b0;
      mii_rx_q   <= '0;
    end
  end

  assign mdio_o = mii_bits_q > 7'd32 || mii_shift_q[31];

  // --------------------------------------------------------------- answer

  always_comb begin
    events      = '0;
    events[TXB] = tx_bd_done && tx_status[IRQ];
    if (rx_bd_done && rx_status[IRQ]) begin
      events[RXB] = !(rx_bad || rx_short || rx_long);
      events[RXE] = rx_bad || rx_short || rx_long;
    end
    events[BUSY] = rx_wanted && !rx_room_q;
  end

  logic [31:0] result, result_q;
  logic        memory_q;

  always_comb
    case (offset)
      12'h000: result = 32'(moder_q);
      12'h004: result = 32'(int_source_q);
      12'h008: result = 32'(int_mask_q);
      12'h018: result = {16'(MIN_FRAME), 16'(MAX_FRAME)};
      12'h020: result = 32'(tx_bd_num_q);
      12'h028: result = 32'(mii_div_q);
      12'h030: result = {19'h0, mii_reg_q, 3'h0, mii_phy_q};
      12'h034: result = 32'(mii_tx_q);
      12'h038: result = 32'(mii_rx_q);
      12'h03c: result = {30'h0, mii_busy_q, 1'b0};
      12'h040: result = mac_q[31:0];
      12'h044: result = 32'(mac_q[47:32]);
      12'h048: result = hash_q[31:0];
      12'h04c: result = hash_q[63:32];
      default: result = !at_bd ? '0 : offset[2] ? bd_address[offset[7:3]] : bd_status[offset[7:3]];
    endcase

  always_ff @(posedge clk) begin
    err      <= !ok;
    result_q <= addr[14:12] == '0 ? result : '0;
    memory_q <= in_memory;
  end

  assign rdata = memory_q ? cpu_rdata : {2{result_q}};
endmodule
