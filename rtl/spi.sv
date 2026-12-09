// SiFive-compatible SPI master ("sifive,spi0") for the Nexys A7 microSD slot
// (and Verilator SPI-mode SDHC model). Implements the register set driven by
// Linux's drivers/spi/spi-sifive.c (8-byte TX/RX FIFOs, 1 chip select, all
// four CPOL/CPHA modes, MSB/LSB-first, AUTO/HOLD/OFF chip-select control,
// TX/RX watermarks and PLIC IRQ).
//
// All registers are aligned 32-bit words in a 4 KiB window (0x1004_0000);
// other widths or misaligned offsets return rsp_err.
module spi (
    input  logic        clk,
    input  logic        rst,

    input  logic        req_valid,
    input  logic [11:0] req_addr,
    input  logic [3:0]  req_size,
    input  logic        req_we,
    /* verilator lint_off UNUSEDSIGNAL */
    input  logic [31:0] req_wdata,
    /* verilator lint_on UNUSEDSIGNAL */
    output logic        rsp_valid,
    output logic [63:0] rsp_rdata,
    output logic        rsp_err,

    output logic        spi_sck,
    output logic        spi_mosi,
    input  logic        spi_miso,
    output logic        spi_cs_n,

    output logic        irq
);
    // Register offsets (matching drivers/spi/spi-sifive.c)
    localparam logic [11:0] REG_SCKDIV  = 12'h000;
    localparam logic [11:0] REG_SCKMODE = 12'h004;
    localparam logic [11:0] REG_CSID    = 12'h010;
    localparam logic [11:0] REG_CSDEF   = 12'h014;
    localparam logic [11:0] REG_CSMODE  = 12'h018;
    localparam logic [11:0] REG_DELAY0  = 12'h028;
    localparam logic [11:0] REG_DELAY1  = 12'h02c;
    localparam logic [11:0] REG_FMT     = 12'h040;
    localparam logic [11:0] REG_TXDATA  = 12'h048;
    localparam logic [11:0] REG_RXDATA  = 12'h04c;
    localparam logic [11:0] REG_TXMARK  = 12'h050;
    localparam logic [11:0] REG_RXMARK  = 12'h054;
    localparam logic [11:0] REG_FCTRL   = 12'h060;
    localparam logic [11:0] REG_IE      = 12'h070;
    localparam logic [11:0] REG_IP      = 12'h074;

    // Control registers
    logic [11:0] sckdiv;
    logic [1:0]  sckmode;   // [1] = CPOL, [0] = CPHA
    logic        csdef;     // inactive CS0 polarity (1 = active-low)
    logic [1:0]  csmode;    // 0 = AUTO, 2 = HOLD, 3 = OFF
    logic [23:0] delay0, delay1;
    logic [1:0]  fmt_proto;
    logic        fmt_lsb;   // 0 = MSB first, 1 = LSB first
    logic        fmt_dir;   // 1 = TX-only (suppress RX FIFO push)
    logic [3:0]  fmt_len;
    logic [2:0]  txmark, rxmark;
    logic        fctrl;
    logic [1:0]  ie;

    // 8-byte TX and RX FIFOs
    logic [7:0] txq [8];
    logic [7:0] rxq [8];
    logic [2:0] tx_head, tx_tail, rx_head, rx_tail;
    logic [3:0] tx_count, rx_count;

    // Shifter state
    logic        active;
    logic        half_phase;    // 0 = waiting for leading edge, 1 = waiting for trailing edge
    logic [2:0]  bit_idx;
    logic [11:0] div_cnt;
    logic [7:0]  tx_shift, rx_shift;
    logic        sh_dir, sh_lsb;

    wire cpol     = sckmode[1];
    wire cpha     = sckmode[0];
    wire tx_full  = tx_count == 4'd8;
    wire tx_empty = tx_count == 4'd0;
    wire rx_full  = rx_count == 4'd8;
    wire rx_empty = rx_count == 4'd0;

    // Watermark interrupts: when txmark == 1 (TX-only transfer wait in
    // spi-sifive.c), also wait for the active byte to finish shifting so the
    // driver does not deassert CS mid-frame.
    wire tx_wm = (tx_count < {1'b0, txmark}) && !(txmark == 3'd1 && active);
    wire rx_wm = rx_count > {1'b0, rxmark};

    wire ok = (req_size == 4'd4) && (req_addr[1:0] == 2'b00);
    wire rd = req_valid && ok && !req_we;
    wire wr = req_valid && ok &&  req_we;

    wire tx_push = wr && (req_addr == REG_TXDATA) && !tx_full;
    wire rx_pop  = rd && (req_addr == REG_RXDATA) && !rx_empty;

    // Shifter events
    wire tick       = active && (div_cnt == 12'd0);
    wire trail_edge = tick &&  half_phase;
    wire byte_done  = trail_edge && (bit_idx == 3'd7);

    wire start_first = !active && !tx_empty;
    wire start_next  = byte_done && !tx_empty;
    wire tx_pop      = start_first || start_next;

    wire [7:0] next_tx_byte = txq[tx_head];
    wire [7:0] rx_shifted   = sh_lsb ? {spi_miso, rx_shift[7:1]} : {rx_shift[6:0], spi_miso};
    wire [7:0] rx_done_byte = cpha ? rx_shifted : rx_shift;
    wire       rx_push      = byte_done && !sh_dir && !rx_full;

    // CS output: HOLD asserts (!csdef), OFF deasserts (csdef), AUTO asserts
    // while active or TX FIFO has bytes waiting.
    wire cs_level = (csmode == 2'd2) ? !csdef :
                    (csmode == 2'd3) ?  csdef :
                    (active || !tx_empty) ? !csdef : csdef;

    always_ff @(posedge clk) begin
        if (rst) begin
            sckdiv     <= 12'd3;
            sckmode    <= 2'd0;
            csdef      <= 1'b1;
            csmode     <= 2'd0;
            delay0     <= 24'h01_00_01;
            delay1     <= 24'h00_00_01;
            fmt_proto  <= 2'd0;
            fmt_lsb    <= 1'b0;
            fmt_dir    <= 1'b0;
            fmt_len    <= 4'd8;
            txmark     <= 3'd0;
            rxmark     <= 3'd0;
            fctrl      <= 1'b0;
            ie         <= 2'd0;
            tx_head    <= 3'd0;
            tx_tail    <= 3'd0;
            tx_count   <= 4'd0;
            rx_head    <= 3'd0;
            rx_tail    <= 3'd0;
            rx_count   <= 4'd0;
            active     <= 1'b0;
            half_phase <= 1'b0;
            bit_idx    <= 3'd0;
            div_cnt    <= 12'd0;
            tx_shift   <= 8'hff;
            rx_shift   <= 8'h00;
            sh_dir     <= 1'b0;
            sh_lsb     <= 1'b0;
            spi_sck    <= 1'b0;
            spi_mosi   <= 1'b1;
            spi_cs_n   <= 1'b1;
        end else begin
            // ---- FIFO updates -----------------------------------------------
            if (tx_push) begin
                txq[tx_tail] <= req_wdata[7:0];
                tx_tail      <= tx_tail + 3'd1;
            end
            if (tx_pop) tx_head <= tx_head + 3'd1;
            tx_count <= tx_count + 4'(tx_push) - 4'(tx_pop);

            if (rx_push) begin
                rxq[rx_tail] <= rx_done_byte;
                rx_tail      <= rx_tail + 3'd1;
            end
            if (rx_pop) rx_head <= rx_head + 3'd1;
            rx_count <= rx_count + 4'(rx_push) - 4'(rx_pop);

            // ---- Register writes --------------------------------------------
            if (wr) case (req_addr)
                REG_SCKDIV:  sckdiv  <= req_wdata[11:0];
                REG_SCKMODE: sckmode <= req_wdata[1:0];
                REG_CSDEF:   csdef   <= req_wdata[0];
                REG_CSMODE:  csmode  <= req_wdata[1:0];
                REG_DELAY0:  delay0  <= {req_wdata[23:16], 8'd0, req_wdata[7:0]};
                REG_DELAY1:  delay1  <= {req_wdata[23:16], 8'd0, req_wdata[7:0]};
                REG_FMT: begin
                    fmt_proto <= req_wdata[1:0];
                    fmt_lsb   <= req_wdata[2];
                    fmt_dir   <= req_wdata[3];
                    fmt_len   <= req_wdata[19:16];
                end
                REG_TXMARK:  txmark  <= req_wdata[2:0];
                REG_RXMARK:  rxmark  <= req_wdata[2:0];
                REG_FCTRL:   fctrl   <= req_wdata[0];
                REG_IE:      ie      <= req_wdata[1:0];
                default: ;
            endcase

            // ---- SPI serial engine ------------------------------------------
            spi_cs_n <= cs_level;
            if (!active) begin
                spi_sck <= cpol;
                if (start_first) begin
                    active     <= 1'b1;
                    half_phase <= 1'b0;
                    bit_idx    <= 3'd0;
                    div_cnt    <= sckdiv;
                    tx_shift   <= next_tx_byte;
                    rx_shift   <= 8'h00;
                    sh_dir     <= fmt_dir;
                    sh_lsb     <= fmt_lsb;
                    if (!cpha) spi_mosi <= fmt_lsb ? next_tx_byte[0] : next_tx_byte[7];
                end else begin
                    spi_mosi <= 1'b1;
                end
            end else if (div_cnt != 12'd0) begin
                div_cnt <= div_cnt - 12'd1;
            end else begin
                div_cnt <= sckdiv;
                if (!half_phase) begin
                    // Leading edge of SCK
                    spi_sck    <= !cpol;
                    half_phase <= 1'b1;
                    if (!cpha) rx_shift <= rx_shifted;
                    else       spi_mosi <= sh_lsb ? tx_shift[0] : tx_shift[7];
                end else begin
                    // Trailing edge of SCK
                    spi_sck <= cpol;
                    if (cpha) rx_shift <= rx_shifted;
                    if (bit_idx == 3'd7) begin
                        if (start_next) begin
                            half_phase <= 1'b0;
                            bit_idx    <= 3'd0;
                            tx_shift   <= next_tx_byte;
                            rx_shift   <= 8'h00;
                            sh_dir     <= fmt_dir;
                            sh_lsb     <= fmt_lsb;
                            if (!cpha) spi_mosi <= fmt_lsb ? next_tx_byte[0] : next_tx_byte[7];
                        end else begin
                            active   <= 1'b0;
                            spi_mosi <= 1'b1;
                        end
                    end else begin
                        half_phase <= 1'b0;
                        bit_idx    <= bit_idx + 3'd1;
                        if (sh_lsb) begin
                            tx_shift <= {1'b1, tx_shift[7:1]};
                            if (!cpha) spi_mosi <= tx_shift[1];
                        end else begin
                            tx_shift <= {tx_shift[6:0], 1'b1};
                            if (!cpha) spi_mosi <= tx_shift[6];
                        end
                    end
                end
            end
        end
    end

    always_ff @(posedge clk)
        irq <= !rst && ((ie[0] && tx_wm) || (ie[1] && rx_wm));

    always_ff @(posedge clk) begin
        logic [31:0] r;
        rsp_valid <= req_valid && !rst;
        rsp_err   <= !ok;
        case (req_addr)
            REG_SCKDIV:  r = {20'd0, sckdiv};
            REG_SCKMODE: r = {30'd0, sckmode};
            REG_CSID:    r = 32'd0;
            REG_CSDEF:   r = {31'd0, csdef};
            REG_CSMODE:  r = {30'd0, csmode};
            REG_DELAY0:  r = {8'd0, delay0};
            REG_DELAY1:  r = {8'd0, delay1};
            REG_FMT:     r = {12'd0, fmt_len, 12'd0, fmt_dir, fmt_lsb, fmt_proto};
            REG_TXDATA:  r = {tx_full, 31'd0};
            REG_RXDATA:  r = {rx_empty, 23'd0, rx_empty ? 8'h00 : rxq[rx_head]};
            REG_TXMARK:  r = {29'd0, txmark};
            REG_RXMARK:  r = {29'd0, rxmark};
            REG_FCTRL:   r = {31'd0, fctrl};
            REG_IE:      r = {30'd0, ie};
            REG_IP:      r = {30'd0, rx_wm, tx_wm};
            default:     r = 32'd0;
        endcase
        rsp_rdata <= {32'd0, r};
    end
endmodule
