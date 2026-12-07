// The 32 f registers (F and D, FLEN 64; single-precision values are
// NaN-boxed in them): three read ports for the datapath (an FMA reads
// three), one for the testbench's debug reads, one write port. f0 is a
// register like the rest. Reads are combinational; a write lands at the
// clock edge. They start at zero: a register not written since reset reads
// as zero (`written`), so the array itself needs no reset and can be LUT RAM.

module fregfile (
    input  logic        clk,
    input  logic        rst,
    input  logic [4:0]  rs1,
    input  logic [4:0]  rs2,
    input  logic [4:0]  rs3,
    output logic [63:0] rs1_data,
    output logic [63:0] rs2_data,
    output logic [63:0] rs3_data,
    input  logic        we,
    input  logic [4:0]  rd,
    input  logic [63:0] rd_data,
    input  logic [4:0]  dbg_addr,
    output logic [63:0] dbg_data
);

    logic [63:0] regs [0:31];
    logic [31:0] written;

    always_ff @(posedge clk)
        if (we) regs[rd] <= rd_data;

    always_ff @(posedge clk)
        if (rst)     written     <= '0;
        else if (we) written[rd] <= 1'b1;

    assign rs1_data = written[rs1] ? regs[rs1] : '0;
    assign rs2_data = written[rs2] ? regs[rs2] : '0;
    assign rs3_data = written[rs3] ? regs[rs3] : '0;
    assign dbg_data = written[dbg_addr] ? regs[dbg_addr] : '0;

endmodule
