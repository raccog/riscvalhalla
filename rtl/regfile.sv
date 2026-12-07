// The 32 x registers: two read ports for the datapath, one for the
// testbench's debug reads, one write port. x0 reads as zero and ignores
// writes. Reads are combinational; a write lands at the clock edge.

module regfile (
    input  logic        clk,
    input  logic [4:0]  rs1,
    input  logic [4:0]  rs2,
    output logic [63:0] rs1_data,
    output logic [63:0] rs2_data,
    input  logic        we,
    input  logic [4:0]  rd,
    input  logic [63:0] rd_data,
    input  logic [4:0]  dbg_addr,
    output logic [63:0] dbg_data
);

    logic [63:0] regs [1:31];

    always_ff @(posedge clk)
        if (we && rd != 5'd0) regs[rd] <= rd_data;

    assign rs1_data = rs1 == 5'd0 ? 64'd0 : regs[rs1];
    assign rs2_data = rs2 == 5'd0 ? 64'd0 : regs[rs2];
    assign dbg_data = dbg_addr == 5'd0 ? 64'd0 : regs[dbg_addr];

endmodule
