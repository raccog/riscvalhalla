// A small asynchronous FIFO, for crossing between the core's clock and the
// DRAM controller's: Gray-coded pointers, each synchronized into the other
// domain through two flip-flops, so a pointer seen across is always one
// that was really held, if late (empty and full are conservative). The
// storage is written in the write domain and read asynchronously (LUT RAM).
// Each side has its own reset; reset both together.
module afifo #(
    parameter int W  = 64,
    parameter int LG = 3        // 2^LG entries
) (
    input  logic         wclk,
    input  logic         wrst,
    input  logic         wvalid,
    output logic         wready,
    input  logic [W-1:0] wdata,

    input  logic         rclk,
    input  logic         rrst,
    output logic         rvalid,
    input  logic         rready,
    output logic [W-1:0] rdata
);
    logic [W-1:0] mem [1 << LG];
    logic [LG:0]  wbin, wgray, rbin, rgray;
    (* ASYNC_REG = "TRUE" *) logic [LG:0] wgray_r1, wgray_r2;   // in rclk
    (* ASYNC_REG = "TRUE" *) logic [LG:0] rgray_r1, rgray_r2;   // in wclk

    function automatic logic [LG:0] gray(input logic [LG:0] b);
        return b ^ (b >> 1);
    endfunction

    // Full when the write pointer is a lap ahead of the read pointer: in
    // Gray code, the top two bits inverted and the rest equal.
    assign wready = wgray != {~rgray_r2[LG:LG-1], rgray_r2[LG-2:0]};
    wire   wtake  = wvalid && wready;
    always_ff @(posedge wclk) begin
        if (wtake) mem[wbin[LG-1:0]] <= wdata;
        if (wrst) begin
            wbin <= '0; wgray <= '0; rgray_r1 <= '0; rgray_r2 <= '0;
        end else begin
            {rgray_r2, rgray_r1} <= {rgray_r1, rgray};
            if (wtake) begin
                wbin  <= wbin + 1'b1;
                wgray <= gray(wbin + 1'b1);
            end
        end
    end

    assign rvalid = rgray != wgray_r2;
    assign rdata  = mem[rbin[LG-1:0]];
    always_ff @(posedge rclk) begin
        if (rrst) begin
            rbin <= '0; rgray <= '0; wgray_r1 <= '0; wgray_r2 <= '0;
        end else begin
            {wgray_r2, wgray_r1} <= {wgray_r1, wgray};
            if (rvalid && rready) begin
                rbin  <= rbin + 1'b1;
                rgray <= gray(rbin + 1'b1);
            end
        end
    end
endmodule
