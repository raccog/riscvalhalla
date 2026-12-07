// The integer ALU, combinational: RV64I, Zba, Zbb, Zbs and Zicond. With
// `word` set it is the W form: the operation on the low 32 bits, its 32-bit
// result sign-extended (shifts and rotates then take a 5-bit amount, and
// SRLW, SRAW, CLZW and the like see only the low word). With `uw` set,
// rs1's low word is zero-extended first (ADD.UW, SHnADD.UW, SLLI.UW).

module alu
    import core_pkg::*;
(
    input  alu_op_t     op,
    input  logic        word,
    input  logic        uw,
    input  logic [63:0] a,
    input  logic [63:0] b,
    output logic [63:0] y
);

    // Counts over 64 bits. The W forms pass the low word padded with ones
    // on the side the count must not run past, so 32 comes out for zero.
    // Each is a tree, six levels deep: a loop that scans bit by bit
    // synthesizes as a chain 64 deep.
    function automatic logic [63:0] clz64(logic [63:0] v);
        logic [5:0] c [64];
        logic       z [64];     // the block starting here is all zero
        for (int i = 0; i < 64; i++) begin
            z[i] = !v[63 - i];
            c[i] = '0;
        end
        // Join neighbouring blocks of w bits: the count is the upper one's,
        // or, when that is all zero, w plus the lower one's (which is below
        // w, so OR adds it).
        for (int w = 1; w < 64; w = w * 2)
            for (int i = 0; i < 64; i = i + 2 * w) begin
                c[i] = z[i] ? c[i + w] | 6'(w) : c[i];
                z[i] = z[i] && z[i + w];
            end
        return z[0] ? 64'd64 : {58'b0, c[0]};
    endfunction
    function automatic logic [63:0] ctz64(logic [63:0] v);
        logic [63:0] r;
        for (int i = 0; i < 64; i++) r[i] = v[63 - i];
        return clz64(r);
    endfunction
    function automatic logic [63:0] cpop64(logic [63:0] v);
        logic [6:0] n [64];
        for (int i = 0; i < 64; i++) n[i] = {6'b0, v[i]};
        for (int w = 1; w < 64; w = w * 2)
            for (int i = 0; i < 64; i = i + 2 * w)
                n[i] = n[i] + n[i + w];
        return {57'b0, n[0]};
    endfunction

    wire [63:0] ax     = uw ? {32'b0, a[31:0]} : a;
    wire [5:0]  shamt  = b[5:0];
    wire [4:0]  shamtw = b[4:0];
    wire [31:0] aw     = a[31:0];

    logic [63:0] r;
    logic [31:0] w;

    always_comb begin
        r = '0;
        case (op)
            ALU_ADD:    r = ax + b;
            ALU_SUB:    r = a - b;
            ALU_SLL:    r = ax << shamt;
            ALU_SLT:    r = {63'b0, $signed(a) < $signed(b)};
            ALU_SLTU:   r = {63'b0, a < b};
            ALU_XOR:    r = a ^ b;
            ALU_SRL:    r = a >> shamt;
            ALU_SRA:    r = $unsigned($signed(a) >>> shamt);
            ALU_OR:     r = a | b;
            ALU_AND:    r = a & b;
            ALU_ANDN:   r = a & ~b;
            ALU_ORN:    r = a | ~b;
            ALU_XNOR:   r = ~(a ^ b);
            ALU_CLZ:    r = clz64(a);
            ALU_CTZ:    r = ctz64(a);
            ALU_CPOP:   r = cpop64(a);
            ALU_MAX:    r = $signed(a) < $signed(b) ? b : a;
            ALU_MAXU:   r = a < b ? b : a;
            ALU_MIN:    r = $signed(a) < $signed(b) ? a : b;
            ALU_MINU:   r = a < b ? a : b;
            ALU_SEXTB:  r = {{56{a[7]}}, a[7:0]};
            ALU_SEXTH:  r = {{48{a[15]}}, a[15:0]};
            ALU_ZEXTH:  r = {48'b0, a[15:0]};
            // A shift by the full width gives zero, so a rotate by 0 needs
            // no special case.
            ALU_ROL:    r = (a << shamt) | (a >> (7'd64 - {1'b0, shamt}));
            ALU_ROR:    r = (a >> shamt) | (a << (7'd64 - {1'b0, shamt}));
            ALU_ORCB:   for (int i = 0; i < 8; i++) r[8*i +: 8] = |a[8*i +: 8] ? 8'hff : 8'h00;
            ALU_REV8:   for (int i = 0; i < 8; i++) r[8*i +: 8] = a[8*(7-i) +: 8];
            ALU_SH1ADD: r = (ax << 1) + b;
            ALU_SH2ADD: r = (ax << 2) + b;
            ALU_SH3ADD: r = (ax << 3) + b;
            ALU_BCLR:   r = a & ~(64'd1 << shamt);
            ALU_BEXT:   r = {63'b0, a[shamt]};
            ALU_BINV:   r = a ^ (64'd1 << shamt);
            ALU_BSET:   r = a | (64'd1 << shamt);
            ALU_CZEQZ:  r = b == 64'd0 ? 64'd0 : a;
            ALU_CZNEZ:  r = b != 64'd0 ? 64'd0 : a;
            default: ;
        endcase

        case (op)
            ALU_SUB:  w = aw - b[31:0];
            ALU_SLL:  w = aw << shamtw;
            ALU_SRL:  w = aw >> shamtw;
            ALU_SRA:  w = $unsigned($signed(aw) >>> shamtw);
            ALU_CLZ:  w = 32'(clz64({aw, 32'hffffffff}));
            ALU_CTZ:  w = 32'(ctz64({32'hffffffff, aw}));
            ALU_CPOP: w = 32'(cpop64({32'b0, aw}));
            ALU_ROL:  w = (aw << shamtw) | (aw >> (6'd32 - {1'b0, shamtw}));
            ALU_ROR:  w = (aw >> shamtw) | (aw << (6'd32 - {1'b0, shamtw}));
            default:  w = aw + b[31:0];     // ADDW, ADDIW
        endcase

        y = word ? {{32{w[31]}}, w} : r;
    end

endmodule
