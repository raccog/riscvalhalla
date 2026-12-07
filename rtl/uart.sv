// A 16550A ("ns16550a", reg-shift 0, byte registers) with the interpreter's
// register behaviour (src/uart.h), and 16-byte transmit and receive FIFOs.
// It speaks bytes, not bits: the transmit FIFO's head goes out on tx_* and
// received bytes come in on rx_*. On the board rtl/fpga/uart_phy.sv
// serializes them at the divisor latch's rate; the testbench takes and gives
// bytes directly, so a byte leaves the FIFO the cycle after it is written.
// A request is taken whenever it is valid and answered in the next cycle.
//
// Where the interpreter's UART transmits instantly, this one has a FIFO, so
// THRE (and the THRE interrupt) means the FIFO has drained: Linux's 8250
// driver writes up to 16 bytes each time THRE is set, and the board's line
// takes about 87 us a byte at 115200 baud. As in the interpreter, received
// data is reported as soon as one byte waits (no trigger level or character
// timeout), the THRE interrupt is an event that an IIR read reporting it
// clears, and modem status interrupts never fire.
//
// Every register is a byte, so a wider access gets err (an access fault)
// rather than popping RBR or acknowledging IIR as a side effect of touching a
// neighbour. Past the eight registers the 256-byte window reads zero.
module uart (
    input  logic        clk,
    input  logic        rst,

    input  logic        req_valid,
    input  logic [7:0]  req_addr,
    input  logic [3:0]  req_size,
    input  logic        req_we,
    input  logic [7:0]  req_wdata,
    output logic        rsp_valid,
    output logic [63:0] rsp_rdata,
    output logic        rsp_err,

    output logic        tx_valid,
    output logic [7:0]  tx_data,
    input  logic        tx_ready,
    input  logic        tx_busy,    // the line is still sending a byte taken
    input  logic        rx_valid,   // a byte arrived; lost (overrun) if full
    input  logic [7:0]  rx_data,
    output logic        rx_full,

    output logic [15:0] divisor,
    output logic        irq
);
    localparam logic [7:0] IER_ERBFI = 8'h01, IER_ETBEI = 8'h02, IER_ELSI = 8'h04;
    localparam logic [7:0] LCR_DLAB = 8'h80;
    localparam logic [7:0] MCR_LOOP = 8'h10;

    logic [7:0] ier, lcr, mcr, scr, dll, dlm;
    logic       fifo_en, overrun, thre_event;

    logic [7:0] txq [16];
    logic [7:0] rxq [16];
    logic [3:0] tx_head, tx_tail, rx_head, rx_tail;
    logic [4:0] tx_count, rx_count;

    wire [4:0] cap = fifo_en ? 5'd16 : 5'd1;
    assign tx_valid = tx_count != 0;
    assign tx_data  = txq[tx_head];
    assign rx_full  = rx_count >= cap;
    assign divisor  = {dlm, dll};

    wire       dlab = (lcr & LCR_DLAB) != 0;
    wire [2:0] reg_i = req_addr[2:0];
    wire       in_regs = req_addr < 8'd8;
    wire       ok = !in_regs || req_size == 4'd1;
    wire       rd = req_valid && ok && in_regs && !req_we;
    wire       wr = req_valid && ok && in_regs && req_we;

    // In the 16550's priority order.
    logic [3:0] iid;
    always_comb begin
        iid = 4'h1;
        if ((ier & IER_ELSI) != 0 && overrun) iid = 4'h6;
        else if ((ier & IER_ERBFI) != 0 && rx_count != 0) iid = 4'h4;
        else if ((ier & IER_ETBEI) != 0 && thre_event) iid = 4'h2;
    end
    wire [7:0] iir = {fifo_en, fifo_en, 2'b00, iid};
    wire       thre = tx_count == 0;
    wire [7:0] lsr = {1'b0, thre && !tx_busy, thre, 3'b000, overrun, rx_count != 0};
    // Outside loopback the modem lines read as a ready, connected peer; in
    // loopback the 16550 wires MCR back onto them, which drivers probe for.
    wire [7:0] msr = (mcr & MCR_LOOP) == 0 ? 8'hb0
                   : {mcr[3], mcr[2], mcr[0], mcr[1], 4'h0};

    wire tx_pop    = tx_valid && tx_ready;
    wire thr_write = wr && reg_i == 3'd0 && !dlab;
    wire loop      = (mcr & MCR_LOOP) != 0;
    wire tx_push   = thr_write && !loop && tx_count < cap;
    wire rx_in     = (thr_write && loop) || (rx_valid && !loop);
    wire [7:0] rx_byte = loop ? req_wdata : rx_data;
    wire rx_push   = rx_in && !rx_full;
    wire rx_pop    = rd && reg_i == 3'd0 && !dlab && rx_count != 0;
    wire fcr_write = wr && reg_i == 3'd2;
    wire fifo_reset = fcr_write && (req_wdata[0] != fifo_en);
    wire rx_clear  = fifo_reset || (fcr_write && req_wdata[1]);
    wire tx_clear  = fifo_reset || (fcr_write && req_wdata[2]);

    always_ff @(posedge clk) begin
        if (rst) begin
            ier <= '0; lcr <= '0; mcr <= '0; scr <= '0; dll <= '0; dlm <= '0;
            fifo_en <= 1'b0; overrun <= 1'b0; thre_event <= 1'b0;
            tx_head <= '0; tx_tail <= '0; tx_count <= '0;
            rx_head <= '0; rx_tail <= '0; rx_count <= '0;
        end else begin
            if (tx_clear) begin
                tx_head <= '0; tx_tail <= '0; tx_count <= '0;
            end else begin
                if (tx_push) begin
                    txq[tx_tail] <= req_wdata;
                    tx_tail <= tx_tail + 4'd1;
                end
                if (tx_pop) tx_head <= tx_head + 4'd1;
                tx_count <= tx_count + 5'(tx_push) - 5'(tx_pop);
            end
            if (rx_clear) begin
                rx_head <= '0; rx_tail <= '0; rx_count <= '0;
            end else begin
                if (rx_push) begin
                    rxq[rx_tail] <= rx_byte;
                    rx_tail <= rx_tail + 4'd1;
                end
                if (rx_pop) rx_head <= rx_head + 4'd1;
                rx_count <= rx_count + 5'(rx_push) - 5'(rx_pop);
            end

            // THRE's event: raised when the FIFO drains (in loopback a write
            // never fills it, so the write itself counts), and when ETBEI is
            // enabled with it empty, which drivers count on to start sending;
            // cleared by a write to THR or an IIR read that reports it.
            if ((tx_pop && tx_count == 5'd1 && !tx_push) || (thr_write && loop))
                thre_event <= 1'b1;
            else if (thr_write)
                thre_event <= 1'b0;
            else if (rd && reg_i == 3'd2 && iid == 4'h2)
                thre_event <= 1'b0;
            if (wr && reg_i == 3'd1 && !dlab && req_wdata[1] && (ier & IER_ETBEI) == 0 && thre)
                thre_event <= 1'b1;

            if (rx_in && rx_full) overrun <= 1'b1;
            else if (rd && reg_i == 3'd5) overrun <= 1'b0;

            if (wr) case (reg_i)
                3'd0: if (dlab) dll <= req_wdata;
                3'd1: if (dlab) dlm <= req_wdata; else ier <= req_wdata & 8'h0f;
                3'd2: fifo_en <= req_wdata[0];
                3'd3: lcr <= req_wdata;
                3'd4: mcr <= req_wdata & 8'h1f;
                3'd7: scr <= req_wdata;
                default: ;
            endcase
        end
    end

    always_ff @(posedge clk) irq <= !rst && iid != 4'h1;

    always_ff @(posedge clk) begin
        logic [7:0] r;
        rsp_valid <= req_valid && !rst;
        rsp_err   <= !ok;
        case (reg_i)
            3'd0: r = dlab ? dll : rx_count != 0 ? rxq[rx_head] : 8'h00;
            3'd1: r = dlab ? dlm : ier;
            3'd2: r = iir;
            3'd3: r = lcr;
            3'd4: r = mcr;
            3'd5: r = lsr;
            3'd6: r = msr;
            default: r = scr;
        endcase
        rsp_rdata <= {56'd0, in_regs ? r : 8'h00};
    end
endmodule
