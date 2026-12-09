// The 32 vector registers (VLEN 128) as 64 doublewords, register r's
// element bytes 0-7 at word 2r and 8-15 at word 2r + 1, so that a group of
// registers is a run of words as it is a run of bytes in the spec. The
// vector unit (rtl/vpu.sv) works an element at a time: three read ports
// for its operands (vs2, vs1 or an index, and vd's old value), one write
// port that changes only the bits `wmask` names (an element, or one bit of
// a mask), and the testbench's debug read of a whole register. v0 is also
// kept in flip-flops, since a masked instruction reads one bit of it for
// every element beside its three operands.
//
// Reads are combinational and a write lands at the edge, so the array is
// LUT RAM. Like the f registers they start at zero: a word not written
// since reset reads as zero (`written`), which leaves the array itself
// without a reset.

module vregfile (
    input  logic         clk,
    input  logic         rst,
    input  logic [5:0]   ra_addr,
    output logic [63:0]  ra_data,
    input  logic [5:0]   rb_addr,
    output logic [63:0]  rb_data,
    input  logic [5:0]   rc_addr,
    output logic [63:0]  rc_data,
    input  logic         we,
    input  logic [5:0]   waddr,
    input  logic [63:0]  wdata,
    input  logic [63:0]  wmask,
    output logic [127:0] v0,
    input  logic [4:0]   dbg_addr,
    output logic [127:0] dbg_data
);

    logic [63:0] words [0:63];
    logic [63:0] written;
    logic [127:0] v0_q;

    // The word being written, as it stands: the write keeps what wmask
    // leaves out.
    wire [63:0] old  = written[waddr] ? words[waddr] : '0;
    wire [63:0] merged = (old & ~wmask) | (wdata & wmask);

    always_ff @(posedge clk)
        if (we) words[waddr] <= merged;

    always_ff @(posedge clk)
        if (rst) begin
            written <= '0;
            v0_q    <= '0;
        end else if (we) begin
            written[waddr] <= 1'b1;
            if (waddr == 6'd0) v0_q[63:0]   <= merged;
            if (waddr == 6'd1) v0_q[127:64] <= merged;
        end

    assign ra_data  = written[ra_addr] ? words[ra_addr] : '0;
    assign rb_data  = written[rb_addr] ? words[rb_addr] : '0;
    assign rc_data  = written[rc_addr] ? words[rc_addr] : '0;
    assign v0       = v0_q;
    wire [5:0] dbg_lo = {dbg_addr, 1'b0};
    wire [5:0] dbg_hi = {dbg_addr, 1'b1};
    assign dbg_data = {written[dbg_hi] ? words[dbg_hi] : 64'd0, written[dbg_lo] ? words[dbg_lo] : 64'd0};

endmodule
