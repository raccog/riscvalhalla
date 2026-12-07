// The UART's line side for the board: 8N1 frames from and to the bytes of
// rtl/uart.sv, at the 16550's rate of one bit per 16 * divisor clocks (the
// divisor latch, DLL and DLM; zero counts as one). The receiver samples
// each bit in its middle, timed from the start bit's falling edge, and
// drops a frame whose stop bit is low.
module uart_phy (
    input  logic        clk,
    input  logic        rst,
    input  logic [15:0] divisor,

    input  logic        tx_valid,
    input  logic [7:0]  tx_data,
    output logic        tx_ready,
    output logic        tx_busy,
    output logic        txd,

    input  logic        rxd,
    output logic        rx_valid,
    output logic [7:0]  rx_data
);
    wire [19:0] bit_clks = {divisor == 0 ? 16'd1 : divisor, 4'b0000};

    // Transmit: start bit, eight data bits LSB first, stop bit.
    logic [9:0]  tx_shift;
    logic [3:0]  tx_bits;
    logic [19:0] tx_count;
    assign tx_busy  = tx_bits != 0;
    assign tx_ready = !tx_busy && !rst;
    always_ff @(posedge clk) begin
        if (rst) begin
            tx_bits <= '0;
            txd     <= 1'b1;
        end else if (tx_valid && tx_ready) begin
            tx_shift <= {1'b1, tx_data, 1'b0};
            tx_bits  <= 4'd10;
            tx_count <= '0;
        end else if (tx_busy) begin
            txd <= tx_shift[0];
            if (tx_count == bit_clks - 20'd1) begin
                tx_count <= '0;
                tx_shift <= {1'b1, tx_shift[9:1]};
                tx_bits  <= tx_bits - 4'd1;
            end else begin
                tx_count <= tx_count + 20'd1;
            end
        end
    end

    // Receive.
    (* ASYNC_REG = "TRUE" *) logic rxd_r1, rxd_r2;
    logic        rx_busy;
    logic [3:0]  rx_bits;
    logic [19:0] rx_count;
    logic [7:0]  rx_shift;
    always_ff @(posedge clk) begin
        {rxd_r2, rxd_r1} <= {rxd_r1, rxd};
        rx_valid <= 1'b0;
        if (rst) begin
            rx_busy <= 1'b0;
            rxd_r1  <= 1'b1;
            rxd_r2  <= 1'b1;
        end else if (!rx_busy) begin
            if (!rxd_r2) begin
                rx_busy  <= 1'b1;
                rx_bits  <= '0;
                rx_count <= {1'b0, bit_clks[19:1]};     // to mid-bit
            end
        end else if (rx_count == 0) begin
            rx_count <= bit_clks - 20'd1;
            if (rx_bits == 0 && rxd_r2) begin
                rx_busy <= 1'b0;                        // a glitch, not a start bit
            end else if (rx_bits == 4'd9) begin
                rx_busy <= 1'b0;
                rx_valid <= rxd_r2;
                rx_data  <= rx_shift;
            end else begin
                if (rx_bits != 0) rx_shift <= {rxd_r2, rx_shift[7:1]};
                rx_bits  <= rx_bits + 4'd1;
            end
        end else begin
            rx_count <= rx_count - 20'd1;
        end
    end
endmodule
