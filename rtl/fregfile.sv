// The 32 f registers (F and D, FLEN 64; single-precision values are
// NaN-boxed in them): three read ports for the datapath (an FMA reads
// three), one for the testbench's debug reads, one write port. f0 is a
// register like the rest. Reads are combinational; a write lands at the
// clock edge. They start at zero.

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

    always_ff @(posedge clk)
        if (rst) begin
            for (int i = 0; i < 32; i++) regs[i] <= '0;
        end else if (we) begin
            regs[rd] <= rd_data;
        end

    assign rs1_data = regs[rs1];
    assign rs2_data = regs[rs2];
    assign rs3_data = regs[rs3];
    assign dbg_data = regs[dbg_addr];

endmodule
