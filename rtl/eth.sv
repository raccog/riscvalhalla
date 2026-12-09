// LiteEth-compatible RMII 100BASE-TX Ethernet MAC ("litex,liteeth") for the
// Nexys A7-100T (SMSC LAN8720A PHY) and Verilator simulation.
//
// Register and buffer map inside a 16 KiB window (0x1005_0000..0x1005_3fff):
//   0x0000..0x0fff : LiteEth MAC CSRs (aligned 32-bit little-endian words,
//                    matching drivers/net/ethernet/litex/litex_liteeth.c)
//   0x2000..0x2fff : 2 x 2 KiB RX packet buffer slots (4 KiB)
//   0x3000..0x3fff : 2 x 2 KiB TX packet buffer slots (4 KiB)
//
// Clock domains:
//   clk     : SoC / CPU clock (48 MHz on Nexys A7)
//   eth_clk : RMII reference clock (50 MHz on Nexys A7; may equal clk in sim)
//
// Packet payloads cross between domains through 8 byte-lane dual-port BRAMs
// per direction; slot ownership crosses exclusively through 1-bit toggle flags
// synchronized by 2-FF ASYNC_REG chains.
module eth (
    input  logic        clk,
    input  logic        rst,

    input  logic        req_valid,
    input  logic [13:0] req_addr,
    input  logic [3:0]  req_size,
    input  logic        req_we,
    input  logic [63:0] req_wdata,
    output logic        rsp_valid,
    output logic [63:0] rsp_rdata,
    output logic        rsp_err,

    output logic        irq,

    // RMII 100BASE-TX PHY interface (eth_clk = 50 MHz domain)
    input  logic        eth_clk,
    input  logic        eth_rst,
    input  logic        eth_crsdv,
    input  logic [1:0]  eth_rxd,
    input  logic        eth_rxerr,
    output logic        eth_txen,
    output logic [1:0]  eth_txd
);
    // LiteEth MAC CSR offsets (drivers/net/ethernet/litex/litex_liteeth.c)
    localparam logic [11:0] REG_WRITER_SLOT       = 12'h000;
    localparam logic [11:0] REG_WRITER_LENGTH     = 12'h004;
    localparam logic [11:0] REG_WRITER_ERRORS     = 12'h008;
    localparam logic [11:0] REG_WRITER_EV_STATUS  = 12'h00c;
    localparam logic [11:0] REG_WRITER_EV_PENDING = 12'h010;
    localparam logic [11:0] REG_WRITER_EV_ENABLE  = 12'h014;
    localparam logic [11:0] REG_READER_START      = 12'h018;
    localparam logic [11:0] REG_READER_READY      = 12'h01c;
    localparam logic [11:0] REG_READER_LEVEL      = 12'h020;
    localparam logic [11:0] REG_READER_SLOT       = 12'h024;
    localparam logic [11:0] REG_READER_LENGTH     = 12'h028;
    localparam logic [11:0] REG_READER_EV_STATUS  = 12'h02c;
    localparam logic [11:0] REG_READER_EV_PENDING = 12'h030;
    localparam logic [11:0] REG_READER_EV_ENABLE  = 12'h034;
    localparam logic [11:0] REG_PREAMBLE_CRC      = 12'h038;
    localparam logic [11:0] REG_PREAMBLE_ERRORS   = 12'h03c;
    localparam logic [11:0] REG_CRC_ERRORS        = 12'h040;

    localparam logic [31:0] CRC32_INIT    = 32'hffff_ffff;
    localparam logic [31:0] CRC32_RESIDUE = 32'hdebb_20e3;

    // Two-bit-per-cycle reflected IEEE 802.3 CRC-32 (polynomial 0xedb88320).
    function automatic logic [31:0] crc32_dibit(input logic [31:0] c, input logic [1:0] d);
        logic [31:0] t;
        t = (c[0] ^ d[0]) ? ((c >> 1) ^ 32'hedb8_8320) : (c >> 1);
        return (t[0] ^ d[1]) ? ((t >> 1) ^ 32'hedb8_8320) : (t >> 1);
    endfunction

    // ---- Shared declarations (declared before first use) --------------------
    // CPU-domain control & slot ownership
    logic        rx_ev_en;
    logic        tx_ev_en;
    logic        tx_ev_pend;
    logic        tx_slot_reg;
    logic [11:0] tx_len_reg;
    logic        rx_rd_slot;
    logic [1:0]  rx_free_tog;
    logic [1:0]  tx_req_tog;
    logic [11:0] tx_slot_len [2];
    logic [31:0] rx_err_cnt;

    // ETH-domain control & slot ownership
    logic [1:0]  tx_ack_tog;
    logic [1:0]  rx_done_tog;
    logic [11:0] rx_slot_len [2];
    logic        rx_err_tog;

    // 2-FF CDC synchronizers: eth_clk -> clk
    (* ASYNC_REG = "TRUE" *) logic [1:0] tx_ack_s1, tx_ack_s2;
    (* ASYNC_REG = "TRUE" *) logic [1:0] rx_done_s1, rx_done_s2;
    (* ASYNC_REG = "TRUE" *) logic       rx_err_s1, rx_err_s2;
    logic [1:0] tx_ack_prev;
    logic       rx_err_prev;

    // 2-FF CDC synchronizers: clk -> eth_clk
    (* ASYNC_REG = "TRUE" *) logic [1:0] tx_req_s1, tx_req_s2;
    (* ASYNC_REG = "TRUE" *) logic [1:0] rx_free_s1, rx_free_s2;
    (* ASYNC_REG = "TRUE" *) logic       rx_en_s1, rx_en_s2;

    // BRAM interface wires
    wire        is_buf    = req_addr[13];
    wire        is_txbuf  = req_addr[12];
    wire [8:0]  buf_word  = req_addr[11:3];
    wire [2:0]  lane      = req_addr[2:0];
    wire [15:0] size_bits = (16'd1 << req_size) - 16'd1;
    wire [7:0]  bmask     = 8'(size_bits << lane);
    wire [63:0] wshift    = req_wdata << {lane, 3'b000};

    wire csr_ok = !is_buf && (req_size == 4'd4) && (req_addr[1:0] == 2'b00);
    wire buf_ok =  is_buf && (req_size >= 4'd1) && (req_size <= 4'd8) &&
                   ({1'b0, lane} + req_size <= 4'd8);
    wire acc_ok = csr_ok || buf_ok;

    wire csr_wr    = req_valid && csr_ok &&  req_we;
    wire tx_buf_wr = req_valid && buf_ok &&  req_we && is_txbuf;

    // ETH-domain BRAM port signals
    logic        rx_mem_we;
    logic [11:0] rx_mem_waddr;
    logic [7:0]  rx_mem_wdata;
    logic [11:0] tx_mem_raddr;
    logic [2:0]  tx_mem_rbyte_q;

    logic [63:0] rx_cpu_q;
    logic [63:0] tx_cpu_q;
    logic [7:0]  tx_eth_lane_q [8];

    // ---- Dual-port byte-lane packet buffers (4 KiB RX + 4 KiB TX) -----------
    genvar b;
    generate
        for (b = 0; b < 8; b++) begin : g_buf
            (* ram_style = "block" *) logic [7:0] rx_mem [0:511];
            (* ram_style = "block" *) logic [7:0] tx_mem [0:511];

            // RX buffer: written by eth_clk (1 byte), read by clk (64-bit word).
            always_ff @(posedge eth_clk)
                if (rx_mem_we && rx_mem_waddr[2:0] == 3'(b))
                    rx_mem[rx_mem_waddr[11:3]] <= rx_mem_wdata;
            always_ff @(posedge clk)
                rx_cpu_q[8*b +: 8] <= rx_mem[buf_word];

            // TX buffer: written/read by clk (byte-enabled 64-bit), read by eth_clk (1 byte).
            always_ff @(posedge clk) begin
                if (tx_buf_wr && bmask[b])
                    tx_mem[buf_word] <= wshift[8*b +: 8];
                tx_cpu_q[8*b +: 8] <= tx_mem[buf_word];
            end
            always_ff @(posedge eth_clk)
                tx_eth_lane_q[b] <= tx_mem[tx_mem_raddr[11:3]];
        end
    endgenerate

    wire [7:0] tx_eth_rdata = tx_eth_lane_q[tx_mem_rbyte_q];

    // ---- CPU-domain logic (clk) ---------------------------------------------
    wire [1:0] tx_busy_vec = tx_req_tog ^ tx_ack_s2;
    wire [1:0] tx_inflight = {1'b0, tx_busy_vec[0]} + {1'b0, tx_busy_vec[1]};
    // litex_liteeth.c checks READER_READY before updating READER_SLOT to the
    // next ping-pong slot, so report ready whenever either TX slot is free.
    wire       tx_ready    = (tx_busy_vec != 2'b11);
    wire       rx_has_pkt  = (rx_done_s2[rx_rd_slot] != rx_free_tog[rx_rd_slot]);
    wire [11:0] rx_cur_len = rx_slot_len[rx_rd_slot];

    logic [31:0] csr_rdata_q;
    logic        rsp_is_buf_q;
    logic        rsp_is_txbuf_q;
    logic [2:0]  rsp_lane_q;

    always_ff @(posedge clk) begin
        if (rst) begin
            rx_ev_en      <= 1'b0;
            tx_ev_en      <= 1'b0;
            tx_ev_pend    <= 1'b0;
            tx_slot_reg   <= 1'b0;
            tx_len_reg    <= 12'd0;
            rx_rd_slot    <= 1'b0;
            rx_free_tog   <= 2'b00;
            tx_req_tog    <= 2'b00;
            tx_slot_len[0] <= 12'd0;
            tx_slot_len[1] <= 12'd0;
            rx_err_cnt    <= 32'd0;
            tx_ack_s1     <= 2'b00;
            tx_ack_s2     <= 2'b00;
            tx_ack_prev   <= 2'b00;
            rx_done_s1    <= 2'b00;
            rx_done_s2    <= 2'b00;
            rx_err_s1     <= 1'b0;
            rx_err_s2     <= 1'b0;
            rx_err_prev   <= 1'b0;
            irq           <= 1'b0;
            rsp_valid     <= 1'b0;
            rsp_err       <= 1'b0;
            csr_rdata_q   <= 32'd0;
            rsp_is_buf_q  <= 1'b0;
            rsp_is_txbuf_q <= 1'b0;
            rsp_lane_q    <= 3'd0;
        end else begin
            // Synchronize ETH-domain toggles into clk domain
            tx_ack_s1   <= tx_ack_tog;
            tx_ack_s2   <= tx_ack_s1;
            tx_ack_prev <= tx_ack_s2;

            rx_done_s1  <= rx_done_tog;
            rx_done_s2  <= rx_done_s1;

            rx_err_s1   <= rx_err_tog;
            rx_err_s2   <= rx_err_s1;
            rx_err_prev <= rx_err_s2;

            if (rx_err_s2 != rx_err_prev)
                rx_err_cnt <= rx_err_cnt + 32'd1;

            // Any TX slot completion raises READER_EV_PENDING.
            if (tx_ack_s2 != tx_ack_prev)
                tx_ev_pend <= 1'b1;

            // Register writes
            if (csr_wr) begin
                case (req_addr[11:0])
                    REG_WRITER_EV_PENDING: begin
                        if (req_wdata[0]) begin
                            if (!rx_ev_en) begin
                                // Driver clearing stale events on open(): drop any queued slots.
                                rx_free_tog <= rx_done_s2;
                                if ((rx_done_s2[0] ^ rx_free_tog[0]) ^ (rx_done_s2[1] ^ rx_free_tog[1]))
                                    rx_rd_slot <= ~rx_rd_slot;
                            end else if (rx_has_pkt) begin
                                rx_free_tog[rx_rd_slot] <= ~rx_free_tog[rx_rd_slot];
                                rx_rd_slot <= ~rx_rd_slot;
                            end
                        end
                    end
                    REG_WRITER_EV_ENABLE: rx_ev_en    <= req_wdata[0];
                    REG_READER_SLOT:      tx_slot_reg <= req_wdata[0];
                    REG_READER_LENGTH:    tx_len_reg  <= req_wdata[11:0];
                    REG_READER_START: begin
                        if (req_wdata[0] && !tx_busy_vec[tx_slot_reg] && tx_len_reg > 12'd0 && tx_len_reg <= 12'd2048) begin
                            tx_slot_len[tx_slot_reg] <= tx_len_reg;
                            tx_req_tog[tx_slot_reg]  <= ~tx_req_tog[tx_slot_reg];
                        end
                    end
                    REG_READER_EV_PENDING: begin
                        if (req_wdata[0] && (tx_ack_s2 == tx_ack_prev))
                            tx_ev_pend <= 1'b0;
                    end
                    REG_READER_EV_ENABLE: tx_ev_en <= req_wdata[0];
                    default: ;
                endcase
            end

            // Level-triggered PLIC interrupt
            irq <= (rx_ev_en && rx_has_pkt) || (tx_ev_en && tx_ev_pend);

            // Registered response metadata (BRAM read data lands on the same edge)
            rsp_valid      <= req_valid;
            rsp_err        <= !acc_ok;
            rsp_is_buf_q   <= is_buf;
            rsp_is_txbuf_q <= is_txbuf;
            rsp_lane_q     <= lane;

            case (req_addr[11:0])
                REG_WRITER_SLOT:       csr_rdata_q <= {31'd0, rx_rd_slot};
                REG_WRITER_LENGTH:     csr_rdata_q <= {20'd0, rx_cur_len};
                REG_WRITER_ERRORS:     csr_rdata_q <= rx_err_cnt;
                REG_WRITER_EV_STATUS:  csr_rdata_q <= {31'd0, rx_has_pkt};
                REG_WRITER_EV_PENDING: csr_rdata_q <= {31'd0, rx_has_pkt};
                REG_WRITER_EV_ENABLE:  csr_rdata_q <= {31'd0, rx_ev_en};
                REG_READER_READY:      csr_rdata_q <= {31'd0, tx_ready};
                REG_READER_LEVEL:      csr_rdata_q <= {30'd0, tx_inflight};
                REG_READER_SLOT:       csr_rdata_q <= {31'd0, tx_slot_reg};
                REG_READER_LENGTH:     csr_rdata_q <= {20'd0, tx_len_reg};
                REG_READER_EV_STATUS:  csr_rdata_q <= {31'd0, tx_ready};
                REG_READER_EV_PENDING: csr_rdata_q <= {31'd0, tx_ev_pend};
                REG_READER_EV_ENABLE:  csr_rdata_q <= {31'd0, tx_ev_en};
                REG_PREAMBLE_CRC:      csr_rdata_q <= 32'd1;
                REG_PREAMBLE_ERRORS:   csr_rdata_q <= 32'd0;
                REG_CRC_ERRORS:        csr_rdata_q <= rx_err_cnt;
                default:               csr_rdata_q <= 32'd0;
            endcase
        end
    end

    wire [63:0] buf_word_q = rsp_is_txbuf_q ? tx_cpu_q : rx_cpu_q;
    assign rsp_rdata = rsp_is_buf_q ? (buf_word_q >> {rsp_lane_q, 3'b000}) : {32'd0, csr_rdata_q};

    // ---- ETH-domain CDC syncs (eth_clk = 50 MHz) ----------------------------
    always_ff @(posedge eth_clk) begin
        if (eth_rst) begin
            tx_req_s1  <= 2'b00;
            tx_req_s2  <= 2'b00;
            rx_free_s1 <= 2'b00;
            rx_free_s2 <= 2'b00;
            rx_en_s1   <= 1'b0;
            rx_en_s2   <= 1'b0;
        end else begin
            tx_req_s1  <= tx_req_tog;
            tx_req_s2  <= tx_req_s1;
            rx_free_s1 <= rx_free_tog;
            rx_free_s2 <= rx_free_s1;
            rx_en_s1   <= rx_ev_en;
            rx_en_s2   <= rx_en_s1;
        end
    end

    // ---- RMII 100BASE-TX Transmitter (eth_clk) ------------------------------
    typedef enum logic [2:0] {
        TX_IDLE,
        TX_PREAMBLE,
        TX_DATA,
        TX_PAD,
        TX_FCS,
        TX_IFG
    } tx_state_t;

    tx_state_t   tx_state;
    logic        tx_cur_slot;
    logic        tx_rr_slot;
    logic [11:0] tx_len_cur;
    logic [11:0] tx_byte_idx;
    logic [1:0]  tx_dibit;
    logic [5:0]  tx_cnt;
    logic [7:0]  tx_byte_cur;
    logic [31:0] tx_crc;
    logic [31:0] tx_fcs_shift;

    (* IOB = "TRUE" *) logic txen_iob;
    (* IOB = "TRUE" *) logic [1:0] txd_iob;
    assign eth_txen = txen_iob;
    assign eth_txd  = txd_iob;

    wire [1:0] tx_pend_eth = tx_req_s2 ^ tx_ack_tog;

    // Prefetch next TX BRAM byte so it is ready on tx_dibit == 0.
    always_comb begin
        tx_mem_raddr = {tx_cur_slot, tx_byte_idx[10:0]};
        if (tx_state == TX_IDLE) begin
            if (tx_pend_eth[tx_rr_slot])       tx_mem_raddr = { tx_rr_slot, 11'd0};
            else if (tx_pend_eth[~tx_rr_slot]) tx_mem_raddr = {~tx_rr_slot, 11'd0};
        end else if (tx_state == TX_PREAMBLE) begin
            tx_mem_raddr = {tx_cur_slot, 11'd0};
        end else if (tx_state == TX_DATA) begin
            tx_mem_raddr = {tx_cur_slot, 11'(tx_byte_idx + 12'd1)};
        end
    end

    always_ff @(posedge eth_clk) begin
        if (eth_rst) begin
            tx_state       <= TX_IDLE;
            tx_cur_slot    <= 1'b0;
            tx_rr_slot     <= 1'b0;
            tx_len_cur     <= 12'd0;
            tx_byte_idx    <= 12'd0;
            tx_dibit       <= 2'd0;
            tx_cnt         <= 6'd0;
            tx_byte_cur    <= 8'd0;
            tx_crc         <= CRC32_INIT;
            tx_fcs_shift   <= 32'd0;
            tx_ack_tog     <= 2'b00;
            tx_mem_rbyte_q <= 3'd0;
            txen_iob       <= 1'b0;
            txd_iob        <= 2'b00;
        end else begin
            tx_mem_rbyte_q <= tx_mem_raddr[2:0];
            txen_iob       <= 1'b0;
            txd_iob        <= 2'b00;

            case (tx_state)
                TX_IDLE: begin
                    if (tx_pend_eth[tx_rr_slot] || tx_pend_eth[~tx_rr_slot]) begin
                        logic pick;
                        pick = tx_pend_eth[tx_rr_slot] ? tx_rr_slot : ~tx_rr_slot;
                        tx_cur_slot <= pick;
                        tx_rr_slot  <= ~pick;
                        tx_len_cur  <= tx_slot_len[pick];
                        tx_byte_idx <= 12'd0;
                        tx_dibit    <= 2'd0;
                        tx_cnt      <= 6'd0;
                        tx_crc      <= CRC32_INIT;
                        tx_state    <= TX_PREAMBLE;
                    end
                end

                TX_PREAMBLE: begin
                    // 7 bytes 0x55 (28 dibits of 01) + SFD 0xD5 (01, 01, 01, 11) = 32 dibits.
                    txen_iob <= 1'b1;
                    txd_iob  <= (tx_cnt == 6'd31) ? 2'b11 : 2'b01;
                    if (tx_cnt == 6'd31) begin
                        tx_byte_cur <= tx_eth_rdata;
                        tx_byte_idx <= 12'd0;
                        tx_dibit    <= 2'd0;
                        tx_state    <= TX_DATA;
                    end else begin
                        tx_cnt <= tx_cnt + 6'd1;
                    end
                end

                TX_DATA: begin
                    logic [1:0]  d;
                    logic [31:0] next_crc;
                    d        = tx_byte_cur[1:0];
                    next_crc = crc32_dibit(tx_crc, d);
                    txen_iob <= 1'b1;
                    txd_iob  <= d;
                    tx_crc   <= next_crc;

                    if (tx_dibit == 2'd3) begin
                        tx_dibit <= 2'd0;
                        if (tx_byte_idx + 12'd1 >= tx_len_cur) begin
                            if (tx_byte_idx + 12'd1 < 12'd60) begin
                                tx_byte_idx <= tx_byte_idx + 12'd1;
                                tx_state    <= TX_PAD;
                            end else begin
                                tx_fcs_shift <= ~next_crc;
                                tx_cnt       <= 6'd0;
                                tx_state     <= TX_FCS;
                            end
                        end else begin
                            tx_byte_idx <= tx_byte_idx + 12'd1;
                            tx_byte_cur <= tx_eth_rdata;
                        end
                    end else begin
                        tx_dibit    <= tx_dibit + 2'd1;
                        tx_byte_cur <= {2'b00, tx_byte_cur[7:2]};
                    end
                end

                TX_PAD: begin
                    logic [31:0] next_crc;
                    next_crc = crc32_dibit(tx_crc, 2'b00);
                    txen_iob <= 1'b1;
                    txd_iob  <= 2'b00;
                    tx_crc   <= next_crc;
                    if (tx_dibit == 2'd3) begin
                        tx_dibit <= 2'd0;
                        if (tx_byte_idx + 12'd1 >= 12'd60) begin
                            tx_fcs_shift <= ~next_crc;
                            tx_cnt       <= 6'd0;
                            tx_state     <= TX_FCS;
                        end else begin
                            tx_byte_idx <= tx_byte_idx + 12'd1;
                        end
                    end else begin
                        tx_dibit <= tx_dibit + 2'd1;
                    end
                end

                TX_FCS: begin
                    txen_iob     <= 1'b1;
                    txd_iob      <= tx_fcs_shift[1:0];
                    tx_fcs_shift <= {2'b00, tx_fcs_shift[31:2]};
                    if (tx_cnt == 6'd15) begin
                        tx_cnt   <= 6'd0;
                        tx_state <= TX_IFG;
                    end else begin
                        tx_cnt <= tx_cnt + 6'd1;
                    end
                end

                TX_IFG: begin
                    // IEEE 802.3 minimum 96-bit IFG = 48 RMII cycles at 50 MHz.
                    if (tx_cnt == 6'd47) begin
                        tx_ack_tog[tx_cur_slot] <= ~tx_ack_tog[tx_cur_slot];
                        tx_state <= TX_IDLE;
                    end else begin
                        tx_cnt <= tx_cnt + 6'd1;
                    end
                end

                default: tx_state <= TX_IDLE;
            endcase
        end
    end

    // ---- RMII 100BASE-TX Receiver (eth_clk) ---------------------------------
    // IOB input registers capture RMII signals synchronously on eth_clk.
    (* IOB = "TRUE" *) logic       crsdv_iob;
    (* IOB = "TRUE" *) logic [1:0] rxd_iob;
    (* IOB = "TRUE" *) logic       rxerr_iob;

    // 1-cycle lookahead buffer to handle RMII v1.2 CRS_DV EOF toggling cleanly:
    // CRS_DV may drop for 1 cycle while RX_DV is still active (even dibit), so
    // EOF occurs only when CRS_DV is 0 for two consecutive cycles.
    logic       crsdv_d1;
    logic [1:0] rxd_d1;
    logic       rxerr_d1;

    typedef enum logic [1:0] {
        RX_IDLE,
        RX_PREAMBLE,
        RX_DATA,
        RX_DROP
    } rx_state_t;

    rx_state_t   rx_state;
    logic        rx_wr_slot;
    logic [11:0] rx_len;
    logic [1:0]  rx_dibit;
    logic [5:0]  rx_shift;
    logic [31:0] rx_crc;
    logic        rx_had_err;

    wire rx_slot_free = (rx_done_tog[rx_wr_slot] == rx_free_s2[rx_wr_slot]);

    always_ff @(posedge eth_clk) begin
        if (eth_rst) begin
            crsdv_iob     <= 1'b0;
            rxd_iob       <= 2'b00;
            rxerr_iob     <= 1'b0;
            crsdv_d1      <= 1'b0;
            rxd_d1        <= 2'b00;
            rxerr_d1      <= 1'b0;
            rx_state      <= RX_IDLE;
            rx_wr_slot    <= 1'b0;
            rx_len        <= 12'd0;
            rx_dibit      <= 2'd0;
            rx_shift      <= 6'd0;
            rx_crc        <= CRC32_INIT;
            rx_had_err    <= 1'b0;
            rx_done_tog   <= 2'b00;
            rx_slot_len[0] <= 12'd0;
            rx_slot_len[1] <= 12'd0;
            rx_err_tog    <= 1'b0;
            rx_mem_we     <= 1'b0;
            rx_mem_waddr  <= 12'd0;
            rx_mem_wdata  <= 8'd0;
        end else begin
            crsdv_iob <= eth_crsdv;
            rxd_iob   <= eth_rxd;
            rxerr_iob <= eth_rxerr;

            crsdv_d1  <= crsdv_iob;
            rxd_d1    <= rxd_iob;
            rxerr_d1  <= rxerr_iob;

            rx_mem_we <= 1'b0;

            case (rx_state)
                RX_IDLE: begin
                    if (crsdv_d1 && rxd_d1 == 2'b01) begin
                        rx_state <= RX_PREAMBLE;
                    end
                end

                RX_PREAMBLE: begin
                    if (!crsdv_d1 && !crsdv_iob) begin
                        rx_state <= RX_IDLE;
                    end else if (rxd_d1 == 2'b11) begin
                        // SFD (0xD5) end dibit detected; start receiving frame.
                        if (rx_en_s2 && rx_slot_free) begin
                            rx_len     <= 12'd0;
                            rx_dibit   <= 2'd0;
                            rx_shift   <= 6'd0;
                            rx_crc     <= CRC32_INIT;
                            rx_had_err <= 1'b0;
                            rx_state   <= RX_DATA;
                        end else begin
                            if (rx_en_s2) rx_err_tog <= ~rx_err_tog;
                            rx_state <= RX_DROP;
                        end
                    end else if (rxd_d1 != 2'b01) begin
                        rx_state <= RX_DROP;
                    end
                end

                RX_DATA: begin
                    if (!crsdv_d1 && !crsdv_iob) begin
                        // Two consecutive CRS_DV=0 cycles: end of frame.
                        // Strip 4-byte FCS; require valid IEEE 802.3 CRC-32 and 64..1536 wire bytes.
                        if (!rx_had_err && rx_dibit == 2'd0 &&
                            rx_len >= 12'd64 && rx_len <= 12'd1536 &&
                            rx_crc == CRC32_RESIDUE) begin
                            rx_slot_len[rx_wr_slot] <= rx_len - 12'd4;
                            rx_done_tog[rx_wr_slot] <= ~rx_done_tog[rx_wr_slot];
                            rx_wr_slot <= ~rx_wr_slot;
                        end else begin
                            rx_err_tog <= ~rx_err_tog;
                        end
                        rx_state <= RX_IDLE;
                    end else begin
                        logic [7:0] next_byte;
                        next_byte = {rxd_d1, rx_shift};
                        rx_shift <= next_byte[7:2];
                        rx_crc   <= crc32_dibit(rx_crc, rxd_d1);
                        if (rxerr_d1) rx_had_err <= 1'b1;

                        if (rx_dibit == 2'd3) begin
                            rx_dibit <= 2'd0;
                            if (rx_len < 12'd2048) begin
                                rx_mem_we    <= 1'b1;
                                rx_mem_waddr <= {rx_wr_slot, rx_len[10:0]};
                                rx_mem_wdata <= next_byte;
                            end
                            if (rx_len < 12'd2048) rx_len <= rx_len + 12'd1;
                            else rx_had_err <= 1'b1;
                        end else begin
                            rx_dibit <= rx_dibit + 2'd1;
                        end
                    end
                end

                RX_DROP: begin
                    if (!crsdv_d1 && !crsdv_iob) rx_state <= RX_IDLE;
                end

                default: rx_state <= RX_IDLE;
            endcase
        end
    end
endmodule
