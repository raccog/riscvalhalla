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
    function automatic logic [63:0] cpop64(logic [63:0] v);
        logic [6:0] n [64];
        for (int i = 0; i < 64; i++) n[i] = {6'b0, v[i]};
        for (int w = 1; w < 64; w = w * 2)
            for (int i = 0; i < 64; i = i + 2 * w)
                n[i] = n[i] + n[i + w];
        return {57'b0, n[0]};
    endfunction
    function automatic logic [63:0] rev64(logic [63:0] v);
        logic [63:0] r;
        for (int i = 0; i < 64; i++) r[i] = v[63 - i];
        return r;
    endfunction
    function automatic logic [31:0] rev32(logic [31:0] v);
        logic [31:0] r;
        for (int i = 0; i < 32; i++) r[i] = v[31 - i];
        return r;
    endfunction

    wire [63:0] ax     = uw ? {32'b0, a[31:0]} : a;
    wire [5:0]  shamt  = word ? {1'b0, b[4:0]} : b[5:0];
    wire [31:0] aw     = a[31:0];

    // Single shared 64-bit add/sub unit for ADD(W), SUB(W), SHnADD(.UW),
    // SLT(U), and MIN/MAX(U).
    wire is_sub = op inside {ALU_SUB, ALU_SLT, ALU_SLTU, ALU_MIN, ALU_MAX, ALU_MINU, ALU_MAXU};
    logic [63:0] add_a;
    always_comb
        case (op)
            ALU_SH1ADD: add_a = ax << 1;
            ALU_SH2ADD: add_a = ax << 2;
            ALU_SH3ADD: add_a = ax << 3;
            ALU_ADD:    add_a = ax;
            default:    add_a = a;
        endcase
    wire [64:0] add_full = {1'b0, add_a} + {1'b0, is_sub ? ~b : b} + {64'b0, is_sub};
    wire [63:0] add_y    = add_full[63:0];
    wire        ltu      = !add_full[64];
    wire        lts      = (a[63] != b[63]) ? a[63] : add_y[63];

    // Single shared funnel right-shifter for SLL/SRL/SRA/ROL/ROR (64-bit and
    // W forms) and BEXT. Left shifts and rotates bit-reverse in and out.
    wire        sh_left = op == ALU_SLL || op == ALU_ROL;
    wire        sh_rot  = op == ALU_ROL || op == ALU_ROR;
    wire        sh_arith = op == ALU_SRA;
    logic [63:0] sh_lo, sh_hi;
    always_comb begin
        if (sh_left) begin
            sh_lo = word && sh_rot ? {rev32(aw), rev32(aw)} : rev64(ax);
            sh_hi = sh_rot ? sh_lo : 64'd0;
        end else begin
            sh_lo = word ? (sh_rot ? {aw, aw} : sh_arith ? {{32{aw[31]}}, aw} : {32'd0, aw}) : a;
            sh_hi = sh_rot ? sh_lo : sh_arith ? {64{word ? aw[31] : a[63]}} : 64'd0;
        end
    end
    /* verilator lint_off UNUSEDSIGNAL */
    wire [127:0] sh_shifted = {sh_hi, sh_lo} >> shamt;
    /* verilator lint_on UNUSEDSIGNAL */
    wire [63:0]  sh_y       = sh_left ? rev64(sh_shifted[63:0]) : sh_shifted[63:0];

    // Single shared clz64 and cpop64 trees (CTZ bit-reverses the input; W
    // forms pad the unused half with ones for CLZ/CTZ or zeros for CPOP).
    wire [63:0] clz_in  = op == ALU_CTZ ? (word ? {rev32(aw), 32'hFFFF_FFFF} : rev64(a))
                                        : (word ? {aw, 32'hFFFF_FFFF} : a);
    wire [63:0] clz_y   = clz64(clz_in);
    wire [63:0] cpop_y  = cpop64(word ? {32'b0, aw} : a);
    wire [63:0] bit_m   = 64'd1 << b[5:0];
    wire        b_zero  = b == 64'd0;

    logic [63:0] r;
    always_comb begin
        r = '0;
        case (op)
            ALU_ADD, ALU_SUB, ALU_SH1ADD, ALU_SH2ADD, ALU_SH3ADD:
                        r = add_y;
            ALU_SLL, ALU_SRL, ALU_SRA, ALU_ROL, ALU_ROR:
                        r = sh_y;
            ALU_SLT:    r = {63'b0, lts};
            ALU_SLTU:   r = {63'b0, ltu};
            ALU_XOR:    r = a ^ b;
            ALU_OR:     r = a | b;
            ALU_AND:    r = a & b;
            ALU_ANDN:   r = a & ~b;
            ALU_ORN:    r = a | ~b;
            ALU_XNOR:   r = ~(a ^ b);
            ALU_CLZ, ALU_CTZ:
                        r = clz_y;
            ALU_CPOP:   r = cpop_y;
            ALU_MAX:    r = lts ? b : a;
            ALU_MAXU:   r = ltu ? b : a;
            ALU_MIN:    r = lts ? a : b;
            ALU_MINU:   r = ltu ? a : b;
            ALU_SEXTB:  r = {{56{a[7]}}, a[7:0]};
            ALU_SEXTH:  r = {{48{a[15]}}, a[15:0]};
            ALU_ZEXTH:  r = {48'b0, a[15:0]};
            ALU_ORCB:   for (int i = 0; i < 8; i++) r[8*i +: 8] = |a[8*i +: 8] ? 8'hff : 8'h00;
            ALU_REV8:   for (int i = 0; i < 8; i++) r[8*i +: 8] = a[8*(7-i) +: 8];
            ALU_BCLR:   r = a & ~bit_m;
            ALU_BEXT:   r = {63'b0, sh_y[0]};
            ALU_BINV:   r = a ^ bit_m;
            ALU_BSET:   r = a | bit_m;
            ALU_CZEQZ:  r = b_zero ? 64'd0 : a;
            ALU_CZNEZ:  r = !b_zero ? 64'd0 : a;
            default: ;
        endcase
        y = word ? {{32{r[31]}}, r[31:0]} : r;
    end

endmodule
