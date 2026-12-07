// The C extension (Zca) and Zcb, as an expander: each 16-bit encoding
// becomes the 32-bit instruction it stands for, which rtl/decode.sv then
// decodes like any other, so C adds no datapath of its own. With D come
// its loads and stores (Zcd: C.FLD, C.FSD, C.FLDSP, C.FSDSP; RV64 has no
// C.FLW), and Zcmop's C.MOP.n. Every reserved encoding is illegal; HINTs (C.NOP with an
// immediate, C.LI, C.LUI, C.MV, C.ADD, C.SLLI and the shifts with rd or the
// shift amount zero) expand to the harmless instruction they name, as the
// spec allows.
//
// `legal` is low for an illegal encoding, and `out` is then zero, which the
// decoder also rejects; the core reports the 16 bits themselves in mtval.

module rvc_expand
    import core_pkg::*;
(
    input  logic [15:0] in,
    output logic [31:0] out,
    output logic        legal
);

    function automatic logic [31:0] i_type(logic [11:0] imm, logic [4:0] rs1, logic [2:0] f3,
                                           logic [4:0] rd, logic [6:0] op);
        return {imm, rs1, f3, rd, op};
    endfunction
    function automatic logic [31:0] s_type(logic [11:0] imm, logic [4:0] rs2, logic [4:0] rs1,
                                           logic [2:0] f3, logic [6:0] op = OP_STORE);
        return {imm[11:5], rs2, rs1, f3, imm[4:0], op};
    endfunction
    function automatic logic [31:0] r_type(logic [6:0] f7, logic [4:0] rs2, logic [4:0] rs1,
                                           logic [2:0] f3, logic [4:0] rd, logic [6:0] op);
        return {f7, rs2, rs1, f3, rd, op};
    endfunction
    function automatic logic [31:0] b_type(logic [12:1] imm, logic [4:0] rs1, logic [2:0] f3);
        return {imm[12], imm[10:5], 5'd0, rs1, f3, imm[4:1], imm[11], OP_BRANCH};
    endfunction
    function automatic logic [31:0] j_type(logic [20:1] imm, logic [4:0] rd);
        return {imm[20], imm[10:1], imm[11], imm[19:12], rd, OP_JAL};
    endfunction

    // Register fields: full (rd/rs1 at 11:7, rs2 at 6:2) and the primed
    // three-bit ones for x8-x15.
    wire [4:0] rd    = in[11:7];
    wire [4:0] rs2   = in[6:2];
    wire [4:0] rdp   = {2'b01, in[4:2]};    // rd' / rs2' at 4:2
    wire [4:0] rs1p  = {2'b01, in[9:7]};    // rs1' / rd' at 9:7

    // Immediates.
    wire [11:0] imm6     = {{6{in[12]}}, in[12], in[6:2]};                  // CI, signed
    wire [5:0]  shamt    = {in[12], in[6:2]};
    wire [11:0] addi4spn = {2'b0, in[10:7], in[12:11], in[5], in[6], 2'b00};
    wire [11:0] lw_off   = {5'b0, in[5], in[12:10], in[6], 2'b00};
    wire [11:0] ld_off   = {4'b0, in[6:5], in[12:10], 3'b000};
    wire [11:0] lwsp_off = {4'b0, in[3:2], in[12], in[6:4], 2'b00};
    wire [11:0] ldsp_off = {3'b0, in[4:2], in[12], in[6:5], 3'b000};
    wire [11:0] swsp_off = {4'b0, in[8:7], in[12:9], 2'b00};
    wire [11:0] sdsp_off = {3'b0, in[9:7], in[12:10], 3'b000};
    wire [11:0] sp16     = {{3{in[12]}}, in[4:3], in[5], in[2], in[6], 4'b0000};
    wire [20:1] j_off    = {{10{in[12]}}, in[8], in[10:9], in[6], in[7], in[2], in[11], in[5:3]};
    wire [12:1] b_off    = {{5{in[12]}}, in[6:5], in[2], in[11:10], in[4:3]};
    wire [11:0] zcb_b    = {10'b0, in[5], in[6]};       // c.lbu, c.sb
    wire [11:0] zcb_h    = {10'b0, in[5], 1'b0};        // c.lhu, c.lh, c.sh

    always_comb begin
        out   = '0;
        legal = 1'b1;
        case ({in[1:0], in[15:13]})
            // ---- quadrant 0 ----
            5'b00_000:  // C.ADDI4SPN (zero immediate, and so all zeros, reserved)
                if (addi4spn == '0) legal = 1'b0;
                else out = i_type(addi4spn, 5'd2, 3'b000, rdp, OP_IMM);
            5'b00_010: out = i_type(lw_off, rs1p, 3'b010, rdp, OP_LOAD);   // C.LW
            5'b00_001: out = i_type(ld_off, rs1p, 3'b011, rdp, OP_LOAD_FP); // C.FLD
            5'b00_011: out = i_type(ld_off, rs1p, 3'b011, rdp, OP_LOAD);   // C.LD
            5'b00_100:  // Zcb loads and stores
                case (in[12:10])
                    3'b000: out = i_type(zcb_b, rs1p, 3'b100, rdp, OP_LOAD);               // C.LBU
                    3'b001: out = i_type(zcb_h, rs1p, in[6] ? 3'b001 : 3'b101, rdp, OP_LOAD); // C.LH / C.LHU
                    3'b010: out = s_type(zcb_b, rdp, rs1p, 3'b000);                         // C.SB
                    3'b011: if (in[6]) legal = 1'b0;
                            else out = s_type(zcb_h, rdp, rs1p, 3'b001);                    // C.SH
                    default: legal = 1'b0;
                endcase
            5'b00_110: out = s_type(lw_off, rdp, rs1p, 3'b010);    // C.SW
            5'b00_101: out = s_type(ld_off, rdp, rs1p, 3'b011, OP_STORE_FP);   // C.FSD
            5'b00_111: out = s_type(ld_off, rdp, rs1p, 3'b011);    // C.SD

            // ---- quadrant 1 ----
            5'b01_000: out = i_type(imm6, rd, 3'b000, rd, OP_IMM);                 // C.ADDI, C.NOP
            5'b01_001:                                                              // C.ADDIW
                if (rd == 5'd0) legal = 1'b0;
                else out = i_type(imm6, rd, 3'b000, rd, OP_IMM_32);
            5'b01_010: out = i_type(imm6, 5'd0, 3'b000, rd, OP_IMM);               // C.LI
            5'b01_011:
                if (rd == 5'd2) begin                                               // C.ADDI16SP
                    if (sp16 == '0) legal = 1'b0;
                    else out = i_type(sp16, 5'd2, 3'b000, 5'd2, OP_IMM);
                end else begin                                                      // C.LUI
                    // Zcmop's C.MOP.n is C.LUI's reserved zero immediate
                    // with an odd rd below x16; it writes nothing.
                    if (imm6 == '0) begin
                        if (rd[0] && !rd[4]) out = {20'b0, 5'd0, OP_LUI};
                        else legal = 1'b0;
                    end else out = {{8{in[12]}}, imm6, rd, OP_LUI};
                end
            5'b01_100:
                case (in[11:10])
                    2'b00: out = i_type({6'b000000, shamt}, rs1p, 3'b101, rs1p, OP_IMM);   // C.SRLI
                    2'b01: out = i_type({6'b010000, shamt}, rs1p, 3'b101, rs1p, OP_IMM);   // C.SRAI
                    2'b10: out = i_type(imm6, rs1p, 3'b111, rs1p, OP_IMM);                 // C.ANDI
                    default:
                        case ({in[12], in[6:5]})
                            3'b000: out = r_type(7'b0100000, rdp, rs1p, 3'b000, rs1p, OP_OP);   // C.SUB
                            3'b001: out = r_type(7'b0000000, rdp, rs1p, 3'b100, rs1p, OP_OP);   // C.XOR
                            3'b010: out = r_type(7'b0000000, rdp, rs1p, 3'b110, rs1p, OP_OP);   // C.OR
                            3'b011: out = r_type(7'b0000000, rdp, rs1p, 3'b111, rs1p, OP_OP);   // C.AND
                            3'b100: out = r_type(7'b0100000, rdp, rs1p, 3'b000, rs1p, OP_OP_32); // C.SUBW
                            3'b101: out = r_type(7'b0000000, rdp, rs1p, 3'b000, rs1p, OP_OP_32); // C.ADDW
                            3'b110: out = r_type(7'b0000001, rdp, rs1p, 3'b000, rs1p, OP_OP);   // C.MUL
                            default:    // Zcb's one-register forms
                                case (in[4:2])
                                    3'b000: out = i_type(12'h0ff, rs1p, 3'b111, rs1p, OP_IMM);   // C.ZEXT.B
                                    3'b001: out = i_type(12'h604, rs1p, 3'b001, rs1p, OP_IMM);   // C.SEXT.B
                                    3'b010: out = r_type(7'b0000100, 5'd0, rs1p, 3'b100, rs1p, OP_OP_32); // C.ZEXT.H
                                    3'b011: out = i_type(12'h605, rs1p, 3'b001, rs1p, OP_IMM);   // C.SEXT.H
                                    3'b100: out = r_type(7'b0000100, 5'd0, rs1p, 3'b000, rs1p, OP_OP_32); // C.ZEXT.W
                                    3'b101: out = i_type(12'hfff, rs1p, 3'b100, rs1p, OP_IMM);   // C.NOT
                                    default: legal = 1'b0;
                                endcase
                        endcase
                endcase
            5'b01_101: out = j_type(j_off, 5'd0);                  // C.J
            5'b01_110: out = b_type(b_off, rs1p, 3'b000);          // C.BEQZ
            5'b01_111: out = b_type(b_off, rs1p, 3'b001);          // C.BNEZ

            // ---- quadrant 2 ----
            5'b10_000: out = i_type({6'b000000, shamt}, rd, 3'b001, rd, OP_IMM);   // C.SLLI
            5'b10_010:                                                              // C.LWSP
                if (rd == 5'd0) legal = 1'b0;
                else out = i_type(lwsp_off, 5'd2, 3'b010, rd, OP_LOAD);
            5'b10_011:                                                              // C.LDSP
                if (rd == 5'd0) legal = 1'b0;
                else out = i_type(ldsp_off, 5'd2, 3'b011, rd, OP_LOAD);
            5'b10_100:
                if (!in[12]) begin
                    if (rs2 == 5'd0) begin                                          // C.JR
                        if (rd == 5'd0) legal = 1'b0;
                        else out = i_type(12'd0, rd, 3'b000, 5'd0, OP_JALR);
                    end else out = r_type(7'd0, rs2, 5'd0, 3'b000, rd, OP_OP);     // C.MV
                end else begin
                    if (rs2 == 5'd0) begin
                        if (rd == 5'd0) out = 32'h00100073;                         // C.EBREAK
                        else out = i_type(12'd0, rd, 3'b000, 5'd1, OP_JALR);        // C.JALR
                    end else out = r_type(7'd0, rs2, rd, 3'b000, rd, OP_OP);       // C.ADD
                end
            5'b10_110: out = s_type(swsp_off, rs2, 5'd2, 3'b010);  // C.SWSP
            5'b10_111: out = s_type(sdsp_off, rs2, 5'd2, 3'b011);  // C.SDSP
            // f0 is a register like any other: C.FLDSP may load it.
            5'b10_001: out = i_type(ldsp_off, 5'd2, 3'b011, rd, OP_LOAD_FP);      // C.FLDSP
            5'b10_101: out = s_type(sdsp_off, rs2, 5'd2, 3'b011, OP_STORE_FP);    // C.FSDSP

            // Quadrant 3, which is not a 16-bit encoding at all.
            default: legal = 1'b0;
        endcase
        if (!legal) out = '0;
    end

endmodule
