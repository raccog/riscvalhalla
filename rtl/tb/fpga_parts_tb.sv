`timescale 1ns / 1ps

// A self-checking test of the board's parts the system model does not
// reach (it serves the cache's memory port directly and speaks bytes to the
// UART): rtl/fpga/dram_bridge.sv across two unrelated clocks, against a
// model of LiteDRAM's native port that takes commands and data when it
// likes and answers reads after a random delay; and rtl/fpga/uart_phy.sv
// looped back on itself.
//
//   make rtl-fpga-parts-test
module fpga_parts_tb;
    logic clk = 0, dclk = 0, eth_clk = 0, rst = 1, drst = 1, eth_rst = 1;
    always #10.4 clk = !clk;        // 48 MHz
    always #6.67 dclk = !dclk;      // 75 MHz
    always #10.0 eth_clk = !eth_clk; // 50 MHz RMII

    // ---- dram_bridge ---------------------------------------------------
    logic        m_req_valid = 0, m_req_ready, m_req_we = 0, m_rsp_valid;
    logic [23:0] m_req_addr = 0;
    logic [63:0] m_req_wdata = 0, m_rsp_rdata;
    logic [7:0]  m_req_mask = 0;
    logic        cmd_valid, cmd_ready, cmd_we, wdata_valid, wdata_ready, rdata_valid, rdata_ready;
    logic [23:0] cmd_addr;
    logic [63:0] wdata_data, rdata_data;
    logic [7:0]  wdata_we;

    dram_bridge #(.AW(24)) dut (
        .clk, .rst, .m_req_valid, .m_req_ready, .m_req_we, .m_req_addr, .m_req_wdata,
        .m_req_mask, .m_rsp_valid, .m_rsp_rdata,
        .dclk, .drst, .cmd_valid, .cmd_ready, .cmd_we, .cmd_addr,
        .wdata_valid, .wdata_ready, .wdata_data, .wdata_we,
        .rdata_valid, .rdata_ready, .rdata_data
    );

    // The native port's model: 256 doublewords, ready at random, reads
    // answered in order 3 to 10 cycles after their command.
    logic [63:0] dram [256];
    logic [63:0] rq_data [$];
    int          rq_due [$];
    int          dcycle = 0;
    logic        want_wdata = 0;
    logic [23:0] w_addr;
    logic r_cmd = 0, r_wdata = 0;   // drawn each cycle, not each evaluation
    assign cmd_ready   = !want_wdata && r_cmd;
    assign wdata_ready = want_wdata && r_wdata;
    always @(posedge dclk) begin
        dcycle <= dcycle + 1;
        r_cmd   <= $urandom % 3 != 0;
        r_wdata <= $urandom % 2 == 0;
        rdata_valid <= 0;
        if (!drst) begin
            if (cmd_valid && cmd_ready) begin
                if (cmd_we) begin
                    want_wdata <= 1;
                    w_addr <= cmd_addr;
                end else begin
                    rq_data.push_back(dram[cmd_addr[7:0]]);
                    rq_due.push_back(dcycle + 3 + $urandom % 8);
                end
            end
            if (wdata_valid && wdata_ready) begin
                for (int b = 0; b < 8; b++)
                    if (wdata_we[b]) dram[w_addr[7:0]][8*b +: 8] <= wdata_data[8*b +: 8];
                want_wdata <= 0;
            end
            if (rq_due.size() != 0 && rq_due[0] <= dcycle && rdata_ready) begin
                rdata_valid <= 1;
                rdata_data  <= rq_data.pop_front();
                void'(rq_due.pop_front());
            end
        end
    end

    // The cache's side: random writes and reads, one at a time (as the
    // cache's store does) or four reads at once (as its fill does), checked
    // against a copy of what memory should hold.
    logic [63:0] shadow [256];
    int          errors = 0;
    // Driven and sampled at the falling edge, so nothing races the rising
    // one the design acts on.
    task automatic request(input logic we, input logic [7:0] a, input logic [63:0] d, input logic [7:0] m);
        m_req_valid = 1; m_req_we = we; m_req_addr = {16'd0, a}; m_req_wdata = d; m_req_mask = m;
        while (!m_req_ready) @(negedge clk);
        @(negedge clk);
        m_req_valid = 0;
    endtask
    task automatic response(output logic [63:0] d);
        while (!m_rsp_valid) @(negedge clk);
        d = m_rsp_rdata;
        @(negedge clk);
    endtask

    // ---- uart_phy, looped back -------------------------------------------
    logic       tx_valid = 0, tx_ready, tx_busy, line, rx_valid;
    logic [7:0] tx_data = 0, rx_data;
    uart_phy uphy (
        .clk, .rst, .divisor(16'd3), .tx_valid, .tx_data, .tx_ready, .tx_busy, .txd(line),
        .rxd(line), .rx_valid, .rx_data
    );
    logic [7:0] sent [$];
    always @(posedge clk)
        if (rx_valid) begin
            if (sent.size() == 0 || rx_data != sent[0]) begin
                $display("uart_phy: received %02x, expected %02x", rx_data, sent.size() ? sent[0] : 8'hxx);
                errors++;
            end
            if (sent.size()) void'(sent.pop_front());
        end

    // ---- spi, looped back ------------------------------------------------
    logic        spi_req_valid = 0, spi_req_we = 0, spi_rsp_valid, spi_rsp_err;
    logic [11:0] spi_req_addr = 0;
    logic [3:0]  spi_req_size = 4'd4;
    logic [31:0] spi_req_wdata = 0;
    logic [63:0] spi_rsp_rdata;
    logic        spi_sck, spi_mosi, spi_cs_n, spi_irq;
    spi uspi (
        .clk, .rst,
        .req_valid(spi_req_valid), .req_addr(spi_req_addr), .req_size(spi_req_size),
        .req_we(spi_req_we), .req_wdata(spi_req_wdata),
        .rsp_valid(spi_rsp_valid), .rsp_rdata(spi_rsp_rdata), .rsp_err(spi_rsp_err),
        .spi_sck, .spi_mosi, .spi_miso(spi_mosi), .spi_cs_n, .irq(spi_irq)
    );
    task automatic spi_wr(input logic [11:0] a, input logic [31:0] d);
        spi_req_valid = 1; spi_req_we = 1; spi_req_addr = a; spi_req_size = 4'd4; spi_req_wdata = d;
        @(negedge clk);
        spi_req_valid = 0;
        while (!spi_rsp_valid) @(negedge clk);
        if (spi_rsp_err) begin $display("spi: write err at %03x", a); errors++; end
    endtask
    task automatic spi_rd(input logic [11:0] a, output logic [31:0] d);
        spi_req_valid = 1; spi_req_we = 0; spi_req_addr = a; spi_req_size = 4'd4; spi_req_wdata = 0;
        @(negedge clk);
        spi_req_valid = 0;
        while (!spi_rsp_valid) @(negedge clk);
        if (spi_rsp_err) begin $display("spi: read err at %03x", a); errors++; end
        d = spi_rsp_rdata[31:0];
    endtask

    // ---- eth (LiteEth RMII MAC, 48 MHz CPU <-> 50 MHz RMII loopback) ---
    logic        eth_req_valid = 0, eth_req_we = 0, eth_rsp_valid, eth_rsp_err;
    logic [13:0] eth_req_addr = 0;
    logic [3:0]  eth_req_size = 4'd4;
    logic [63:0] eth_req_wdata = 0, eth_rsp_rdata;
    logic        eth_irq, eth_txen, eth_corrupt = 0;
    logic [1:0]  eth_txd;
    eth ueth (
        .clk, .rst,
        .req_valid(eth_req_valid), .req_addr(eth_req_addr), .req_size(eth_req_size),
        .req_we(eth_req_we), .req_wdata(eth_req_wdata),
        .rsp_valid(eth_rsp_valid), .rsp_rdata(eth_rsp_rdata), .rsp_err(eth_rsp_err),
        .irq(eth_irq),
        .eth_clk, .eth_rst,
        .eth_crsdv(eth_txen), .eth_rxd(eth_txd ^ {1'b0, eth_corrupt}),
        .eth_rxerr(1'b0), .eth_txen, .eth_txd
    );
    task automatic eth_wr(input logic [13:0] a, input logic [3:0] sz, input logic [63:0] d);
        eth_req_valid = 1; eth_req_we = 1; eth_req_addr = a; eth_req_size = sz; eth_req_wdata = d;
        @(negedge clk);
        eth_req_valid = 0;
        while (!eth_rsp_valid) @(negedge clk);
        if (eth_rsp_err) begin $display("eth: write err at %04x size %0d", a, sz); errors++; end
    endtask
    task automatic eth_rd(input logic [13:0] a, input logic [3:0] sz, output logic [63:0] d);
        eth_req_valid = 1; eth_req_we = 0; eth_req_addr = a; eth_req_size = sz; eth_req_wdata = 0;
        @(negedge clk);
        eth_req_valid = 0;
        while (!eth_rsp_valid) @(negedge clk);
        if (eth_rsp_err) begin $display("eth: read err at %04x size %0d", a, sz); errors++; end
        d = eth_rsp_rdata;
    endtask

    initial begin
        for (int i = 0; i < 256; i++) begin
            dram[i] = 64'(i) * 64'h0101_0101_0101_0101;
            shadow[i] = dram[i];
        end
        repeat (5) @(posedge dclk);
        drst = 0;
        repeat (5) @(posedge eth_clk);
        eth_rst = 0;
        repeat (5) @(posedge clk);
        rst = 0;
        @(negedge clk);

        for (int t = 0; t < 2000; t++) begin
            if ($urandom % 2) begin
                logic [7:0] a, m;
                logic [63:0] d, ack;
                a = 8'($urandom);
                d = {$urandom, $urandom};
                m = 8'($urandom);
                request(1, a, d, m);
                response(ack);
                for (int b = 0; b < 8; b++) if (m[b]) shadow[a][8*b +: 8] = d[8*b +: 8];
            end else begin
                logic [7:0] base;
                base = 8'($urandom) & 8'hfc;
                for (int k = 0; k < 4; k++) request(0, base + 8'(k), '0, '0);
                for (int k = 0; k < 4; k++) begin
                    logic [63:0] got;
                    response(got);
                    if (got != shadow[base + 8'(k)]) begin
                        $display("dram_bridge: read %02x gave %016x, expected %016x",
                                 base + 8'(k), got, shadow[base + 8'(k)]);
                        errors++;
                    end
                end
            end
        end

        for (int i = 0; i < 64; i++) begin
            tx_valid = 1; tx_data = 8'($urandom);
            while (!tx_ready) @(negedge clk);
            sent.push_back(tx_data);
            @(negedge clk);
            tx_valid = 0;
        end
        while (sent.size() != 0 && errors < 10) @(posedge clk);

        // Test rtl/spi.sv: CS auto-probe, all 4 CPOL/CPHA modes, 8-byte burst
        // loopback with RXWM watermark interrupt and TX-only fmt.dir suppression.
        begin
            logic [31:0] v;
            spi_wr(12'h014, 32'hffff_ffff);
            spi_rd(12'h014, v);
            if (v != 32'd1) begin $display("spi: csdef probe got %08x, exp 1", v); errors++; end
            spi_wr(12'h000, 32'd1);   // sckdiv = 1
            spi_wr(12'h018, 32'd2);   // csmode = HOLD
            for (int mode = 0; mode < 4; mode++) begin
                logic [7:0] pat [8];
                spi_wr(12'h004, 32'(mode));
                spi_wr(12'h040, 32'h0008_0000); // 8-bit MSB-first, full duplex
                spi_wr(12'h054, 32'd7);         // rxmark = 7 -> RXWM when 8 bytes arrive
                spi_wr(12'h070, 32'd2);         // enable RXWM irq
                for (int k = 0; k < 8; k++) begin
                    pat[k] = 8'($urandom);
                    spi_wr(12'h048, {24'd0, pat[k]});
                end
                while (!spi_irq) @(negedge clk);
                spi_wr(12'h070, 32'd0);
                for (int k = 0; k < 8; k++) begin
                    spi_rd(12'h04c, v);
                    if (v[31] || v[7:0] != pat[k]) begin
                        $display("spi: mode %0d byte %0d got %08x, exp %02x", mode, k, v, pat[k]);
                        errors++;
                    end
                end
                spi_rd(12'h04c, v);
                if (!v[31]) begin $display("spi: rx fifo not empty after drain"); errors++; end
            end
            // TX-only mode (fmt.dir=1) must not push into RX FIFO.
            spi_wr(12'h004, 32'd0);
            spi_wr(12'h040, 32'h0008_0008);
            spi_wr(12'h050, 32'd1);
            spi_wr(12'h070, 32'd1);
            spi_wr(12'h048, 32'h5a);
            while (!spi_irq) @(negedge clk);
            spi_rd(12'h04c, v);
            if (!v[31]) begin $display("spi: fmt.dir=1 pushed into rx fifo"); errors++; end
            spi_wr(12'h018, 32'd0);
        end

        // Test rtl/eth.sv: async 48 MHz <-> 50 MHz RMII loopback, auto-padding
        // of short frames (<60B), back-to-back 2-slot ping-pong, and bad-FCS drop.
        begin
            logic [63:0] v;
            logic [7:0]  frame [0:127];
            // Clear pending events & enable RX/TX IRQs (same sequence as litex_liteeth.c).
            eth_wr(14'h0010, 4'd4, 64'd1);
            eth_wr(14'h0030, 4'd4, 64'd1);
            eth_wr(14'h0014, 4'd4, 64'd1);
            eth_wr(14'h0034, 4'd4, 64'd1);

            // Frame 0 (42 bytes, e.g. ARP -> hardware pads to 60 bytes + 4B FCS).
            // Frame 1 (100 bytes, sent immediately into TX slot 1 while slot 0 transmits).
            for (int i = 0; i < 128; i++) frame[i] = 8'(i * 7 + 8'h21);
            for (int i = 0; i < 42; i++) eth_wr(14'h3000 + 14'(i), 4'd1, {56'd0, frame[i]});
            eth_wr(14'h0024, 4'd4, 64'd0);   // READER_SLOT = 0
            eth_wr(14'h0028, 4'd4, 64'd42);  // READER_LENGTH = 42
            eth_wr(14'h0018, 4'd4, 64'd1);   // READER_START

            // Slot 1 must still be ready immediately!
            eth_rd(14'h001c, 4'd4, v);
            if (!v[0]) begin $display("eth: READER_READY 0 with slot 1 free"); errors++; end
            for (int i = 0; i < 100; i += 4)
                eth_wr(14'h3800 + 14'(i), 4'd4,
                       {32'd0, frame[i+3], frame[i+2], frame[i+1], frame[i]});
            eth_wr(14'h0024, 4'd4, 64'd1);   // READER_SLOT = 1
            eth_wr(14'h0028, 4'd4, 64'd100); // READER_LENGTH = 100
            eth_wr(14'h0018, 4'd4, 64'd1);   // READER_START

            // Receive both frames in order (slot 0 = 60B padded, slot 1 = 100B).
            for (int f = 0; f < 2; f++) begin
                int exp_len, exp_pay;
                logic [13:0] rx_base;
                exp_len = (f == 0) ? 60 : 100;
                exp_pay = (f == 0) ? 42 : 100;
                while (1) begin
                    eth_rd(14'h0010, 4'd4, v);
                    if (v[0]) break;
                    @(negedge clk);
                end
                eth_rd(14'h0000, 4'd4, v);
                if (v[0] != f[0]) begin $display("eth: frame %0d slot %0d", f, v[0]); errors++; end
                rx_base = v[0] ? 14'h2800 : 14'h2000;
                eth_rd(14'h0004, 4'd4, v);
                if (v[11:0] != 12'(exp_len)) begin
                    $display("eth: frame %0d len %0d, exp %0d", f, v[11:0], exp_len);
                    errors++;
                end
                for (int i = 0; i < exp_len; i++) begin
                    logic [7:0] exp_b;
                    exp_b = (i < exp_pay) ? frame[i] : 8'h00;
                    eth_rd(rx_base + 14'(i), 4'd1, v);
                    if (v[7:0] != exp_b) begin
                        $display("eth: frame %0d byte %0d got %02x, exp %02x", f, i, v[7:0], exp_b);
                        errors++;
                    end
                end
                eth_wr(14'h0010, 4'd4, 64'd1); // pop RX slot
                eth_wr(14'h0030, 4'd4, 64'd1); // ack TX event
            end

            // Corrupted frame must be dropped and increment WRITER_ERRORS.
            eth_corrupt = 1'b1;
            eth_wr(14'h0024, 4'd4, 64'd0);
            eth_wr(14'h0028, 4'd4, 64'd64);
            eth_wr(14'h0018, 4'd4, 64'd1);
            while (1) begin
                eth_rd(14'h0030, 4'd4, v);
                if (v[0]) break;
                @(negedge clk);
            end
            eth_wr(14'h0030, 4'd4, 64'd1);
            repeat (16) @(negedge clk);
            eth_corrupt = 1'b0;
            eth_rd(14'h0010, 4'd4, v);
            if (v[0]) begin $display("eth: corrupted frame was accepted"); errors++; end
            eth_rd(14'h0008, 4'd4, v);
            if (v == 0) begin $display("eth: WRITER_ERRORS did not increment"); errors++; end
        end

        if (errors) begin
            $display("fpga-parts: FAIL (%0d errors)", errors);
            $fatal(1);
        end
        $display("fpga-parts: PASS (2000 bridge transactions, 64 UART bytes, 32 SPI loopback bytes, 2 RMII frames)");
        $finish;
    end
    initial begin
        #50ms $display("fpga-parts: TIMEOUT"); $fatal(1);
    end
endmodule
