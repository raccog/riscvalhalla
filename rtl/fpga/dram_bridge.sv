// The cache's memory port (rtl/mem/cache.sv, in the core's clock) onto
// LiteDRAM's native user port (in the controller's clock), through an
// asynchronous FIFO each way (rtl/mem/afifo.sv). A read is a command; its
// data comes back on rdata. A write is a command and then its data, with a
// byte mask; once the controller has taken the data the bridge answers it
// with an acknowledgement, so the cache sees a response for every request,
// in order, as the testbench gives it. LiteDRAM keeps one port's accesses
// to a bank in order, so a store is never overtaken by a later miss on its
// line.
//
// The cache has at most four reads (a fill) or one write outstanding, and
// never both, so the response FIFO (eight entries) never fills and rdata is
// always ready.
module dram_bridge #(
    parameter int AW = 24       // doubleword address bits
) (
    input  logic          clk,          // the core's
    input  logic          rst,
    input  logic          m_req_valid,
    output logic          m_req_ready,
    input  logic          m_req_we,
    input  logic [AW-1:0] m_req_addr,
    input  logic [63:0]   m_req_wdata,
    input  logic [7:0]    m_req_mask,
    output logic          m_rsp_valid,
    output logic [63:0]   m_rsp_rdata,

    input  logic          dclk,         // LiteDRAM's user_clk
    input  logic          drst,         // and user_rst
    output logic          cmd_valid,
    input  logic          cmd_ready,
    output logic          cmd_we,
    output logic [AW-1:0] cmd_addr,
    output logic          wdata_valid,
    input  logic          wdata_ready,
    output logic [63:0]   wdata_data,
    output logic [7:0]    wdata_we,
    input  logic          rdata_valid,
    output logic          rdata_ready,
    input  logic [63:0]   rdata_data
);
    localparam int RW = 1 + AW + 64 + 8;

    logic          q_valid, q_ready;
    logic [RW-1:0] q_data;
    afifo #(.W(RW), .LG(2)) u_req (
        .wclk(clk), .wrst(rst), .wvalid(m_req_valid), .wready(m_req_ready),
        .wdata({m_req_we, m_req_addr, m_req_wdata, m_req_mask}),
        .rclk(dclk), .rrst(drst), .rvalid(q_valid), .rready(q_ready), .rdata(q_data)
    );
    wire          q_we    = q_data[RW-1];
    wire [AW-1:0] q_addr  = q_data[RW-2 -: AW];
    wire [63:0]   q_wdata = q_data[8 +: 64];
    wire [7:0]    q_mask  = q_data[7:0];

    // A write's command, then its data.
    logic sent;
    assign cmd_valid   = q_valid && !sent;
    assign cmd_we      = q_we;
    assign cmd_addr    = q_addr;
    assign wdata_valid = q_valid && q_we && sent;
    assign wdata_data  = q_wdata;
    assign wdata_we    = q_mask;
    assign q_ready     = q_we ? sent && wdata_ready : cmd_ready && !sent;
    always_ff @(posedge dclk)
        if (drst) sent <= 1'b0;
        else if (q_valid && q_we && !sent && cmd_ready) sent <= 1'b1;
        else if (q_valid && q_we && sent && wdata_ready) sent <= 1'b0;

    wire ack = q_valid && q_we && sent && wdata_ready;
    assign rdata_ready = 1'b1;
    logic rsp_room;     // always: see the top
    afifo #(.W(64), .LG(3)) u_rsp (
        .wclk(dclk), .wrst(drst), .wvalid(rdata_valid || ack), .wready(rsp_room),
        .wdata(rdata_valid ? rdata_data : 64'd0),
        .rclk(clk), .rrst(rst), .rvalid(m_rsp_valid), .rready(1'b1), .rdata(m_rsp_rdata)
    );
    wire unused = rsp_room;
endmodule
