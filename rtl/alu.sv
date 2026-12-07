// The integer ALU, combinational. With `word` set it is the W form: the
// operation on the low 32 bits, its 32-bit result sign-extended (shifts
// then take a 5-bit amount, and SRAW/SRLW shift the low word, not the
// whole register).

module alu
    import core_pkg::*;
(
    input  alu_op_t     op,
    input  logic        word,
    input  logic [63:0] a,
    input  logic [63:0] b,
    output logic [63:0] y
);

    logic [63:0] r;
    logic [31:0] w;
    wire  [5:0]  shamt  = b[5:0];
    wire  [4:0]  shamtw = b[4:0];

    always_comb begin
        case (op)
            ALU_ADD:  r = a + b;
            ALU_SUB:  r = a - b;
            ALU_SLL:  r = a << shamt;
            ALU_SLT:  r = {63'b0, $signed(a) < $signed(b)};
            ALU_SLTU: r = {63'b0, a < b};
            ALU_XOR:  r = a ^ b;
            ALU_SRL:  r = a >> shamt;
            ALU_SRA:  r = $unsigned($signed(a) >>> shamt);
            ALU_OR:   r = a | b;
            default:  r = a & b;
        endcase

        case (op)
            ALU_SUB: w = a[31:0] - b[31:0];
            ALU_SLL: w = a[31:0] << shamtw;
            ALU_SRL: w = a[31:0] >> shamtw;
            ALU_SRA: w = $unsigned($signed(a[31:0]) >>> shamtw);
            default: w = a[31:0] + b[31:0];     // ADDW, ADDIW: the only other W ops
        endcase

        y = word ? {{32{w[31]}}, w} : r;
    end

endmodule
