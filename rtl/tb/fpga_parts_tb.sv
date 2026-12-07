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
    logic clk = 0, dclk = 0, rst = 1, drst = 1;
    always #10.4 clk = !clk;        // 48 MHz
    always #6.67 dclk = !dclk;      // 75 MHz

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

    initial begin
        for (int i = 0; i < 256; i++) begin
            dram[i] = 64'(i) * 64'h0101_0101_0101_0101;
            shadow[i] = dram[i];
        end
        repeat (5) @(posedge dclk);
        drst = 0;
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

        if (errors) begin
            $display("fpga-parts: FAIL (%0d errors)", errors);
            $fatal(1);
        end
        $display("fpga-parts: PASS (2000 bridge transactions, 64 UART bytes)");
        $finish;
    end
    initial begin
        #50ms $display("fpga-parts: TIMEOUT"); $fatal(1);
    end
endmodule
