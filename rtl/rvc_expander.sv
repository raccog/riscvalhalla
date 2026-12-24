// Rewrites a 16-bit instruction (Zca, Zcd, Zcb and Zcmop) as the 32-bit one it stands for, so that
// nothing after fetch has to know about C. Reserved encodings become the all-zero word, which is illegal.
module rvc_expander
  import riscv_pkg::*;
(
    input  logic [15:0] c,
    output logic [31:0] insn
);
  localparam logic [4:0] X0 = 5'd0, RA = 5'd1, SP = 5'd2;

  // The full register fields, and the three-bit ones that name x8 to x15.
  logic [4:0] rd, rs2, rd_short, rs1_short, rs2_short;
  assign rd        = c[11:7];
  assign rs2       = c[6:2];
  assign rs1_short = {2'b01, c[9:7]};
  assign rs2_short = {2'b01, c[4:2]};
  assign rd_short  = rs2_short;

  logic [11:0] imm, uimm_word, uimm_double, uimm_word_sp, uimm_double_sp, uimm_4spn, imm_16sp;
  logic [11:0] store_word_sp, store_double_sp;
  logic [12:1] imm_branch;
  logic [20:1] imm_jump;
  assign imm             = {{7{c[12]}}, c[6:2]};
  assign uimm_word       = {5'b0, c[5], c[12:10], c[6], 2'b0};
  assign uimm_double     = {4'b0, c[6:5], c[12:10], 3'b0};
  assign uimm_word_sp    = {4'b0, c[3:2], c[12], c[6:4], 2'b0};
  assign uimm_double_sp  = {3'b0, c[4:2], c[12], c[6:5], 3'b0};
  assign store_word_sp   = {4'b0, c[8:7], c[12:9], 2'b0};
  assign store_double_sp = {3'b0, c[9:7], c[12:10], 3'b0};
  assign uimm_4spn       = {2'b0, c[10:7], c[12:11], c[5], c[6], 2'b0};
  assign imm_16sp        = {{3{c[12]}}, c[4:3], c[5], c[2], c[6], 4'b0};
  assign imm_branch      = {{5{c[12]}}, c[6:5], c[2], c[11:10], c[4:3]};
  assign imm_jump        = {{10{c[12]}}, c[8], c[10:9], c[6], c[7], c[2], c[11], c[5:3]};

  function automatic logic [31:0] i_type(logic [11:0] i, logic [4:0] rs1, logic [2:0] funct3,
                                         logic [4:0] dest, logic [6:0] opcode);
    return {i, rs1, funct3, dest, opcode};
  endfunction

  function automatic logic [31:0] s_type(logic [11:0] i, logic [4:0] src, logic [4:0] rs1,
                                         logic [2:0] funct3, logic [6:0] opcode);
    return {i[11:5], src, rs1, funct3, i[4:0], opcode};
  endfunction

  // Zcb's, for a byte. A halfword uses only the upper bit.
  logic [11:0] uimm_byte, uimm_half;
  assign uimm_byte = {10'b0, c[5], c[6]};
  assign uimm_half = {10'b0, c[5], 1'b0};

  function automatic logic [31:0] r_type(logic alternate, logic [4:0] src, logic [4:0] rs1,
                                         logic [2:0] funct3, logic [6:0] opcode);
    return {1'b0, alternate, 5'b0, src, rs1, funct3, rs1, opcode};
  endfunction

  always_comb begin
    insn = '0;
    unique case ({c[1:0], c[15:13]})
      // ------------------------------------------------------- quadrant 0
      {2'b00, 3'b000}: if (uimm_4spn != '0) insn = i_type(uimm_4spn, SP, 3'b000, rd_short, OP_IMM);
      {2'b00, 3'b001}: insn = i_type(uimm_double, rs1_short, 3'b011, rd_short, OP_LOAD_FP);
      {2'b00, 3'b010}: insn = i_type(uimm_word, rs1_short, 3'b010, rd_short, OP_LOAD);
      {2'b00, 3'b011}: insn = i_type(uimm_double, rs1_short, 3'b011, rd_short, OP_LOAD);
      {2'b00, 3'b100}:
      unique case (c[12:10])
        3'b000: insn = i_type(uimm_byte, rs1_short, 3'b100, rd_short, OP_LOAD);
        3'b001: insn = i_type(uimm_half, rs1_short, {!c[6], 2'b01}, rd_short, OP_LOAD);
        3'b010: insn = s_type(uimm_byte, rs2_short, rs1_short, 3'b000, OP_STORE);
        3'b011: if (!c[6]) insn = s_type(uimm_half, rs2_short, rs1_short, 3'b001, OP_STORE);
        default: ;
      endcase
      {2'b00, 3'b101}: insn = s_type(uimm_double, rs2_short, rs1_short, 3'b011, OP_STORE_FP);
      {2'b00, 3'b110}: insn = s_type(uimm_word, rs2_short, rs1_short, 3'b010, OP_STORE);
      {2'b00, 3'b111}: insn = s_type(uimm_double, rs2_short, rs1_short, 3'b011, OP_STORE);

      // ------------------------------------------------------- quadrant 1
      {2'b01, 3'b000}: insn = i_type(imm, rd, 3'b000, rd, OP_IMM);
      {2'b01, 3'b001}: if (rd != X0) insn = i_type(imm, rd, 3'b000, rd, OP_IMM_32);
      {2'b01, 3'b010}: insn = i_type(imm, X0, 3'b000, rd, OP_IMM);
      {2'b01, 3'b011}:
      if (imm != '0) begin
        if (rd == SP) insn = i_type(imm_16sp, SP, 3'b000, SP, OP_IMM);
        else insn = {{8{imm[11]}}, imm, rd, OP_LUI};
      end else if (!rd[4] && rd[0]) insn = i_type('0, X0, 3'b000, X0, OP_IMM);  // c.mop.n
      {2'b01, 3'b100}:
      unique case (c[11:10])
        2'b00: insn = i_type({6'b000000, c[12], c[6:2]}, rs1_short, 3'b101, rs1_short, OP_IMM);
        2'b01: insn = i_type({6'b010000, c[12], c[6:2]}, rs1_short, 3'b101, rs1_short, OP_IMM);
        2'b10: insn = i_type(imm, rs1_short, 3'b111, rs1_short, OP_IMM);
        default:
        unique case ({c[12], c[6:5]})
          3'b000:  insn = r_type(1'b1, rs2_short, rs1_short, 3'b000, OP_REG);     // sub
          3'b001:  insn = r_type(1'b0, rs2_short, rs1_short, 3'b100, OP_REG);     // xor
          3'b010:  insn = r_type(1'b0, rs2_short, rs1_short, 3'b110, OP_REG);     // or
          3'b011:  insn = r_type(1'b0, rs2_short, rs1_short, 3'b111, OP_REG);     // and
          3'b100:  insn = r_type(1'b1, rs2_short, rs1_short, 3'b000, OP_REG_32);  // subw
          3'b101:  insn = r_type(1'b0, rs2_short, rs1_short, 3'b000, OP_REG_32);  // addw
          3'b110:  insn = {7'b0000001, rs2_short, rs1_short, 3'b000, rs1_short, OP_REG};  // mul
          3'b111:
          unique case (c[4:2])
            3'b000: insn = i_type(12'h0ff, rs1_short, 3'b111, rs1_short, OP_IMM);     // zext.b
            3'b001: insn = i_type(12'h604, rs1_short, 3'b001, rs1_short, OP_IMM);     // sext.b
            3'b010: insn = i_type(12'h080, rs1_short, 3'b100, rs1_short, OP_REG_32);  // zext.h
            3'b011: insn = i_type(12'h605, rs1_short, 3'b001, rs1_short, OP_IMM);     // sext.h
            3'b100: insn = i_type(12'h080, rs1_short, 3'b000, rs1_short, OP_REG_32);  // zext.w
            3'b101: insn = i_type('1, rs1_short, 3'b100, rs1_short, OP_IMM);          // not
            default: ;
          endcase
          default: ;
        endcase
      endcase
      {2'b01, 3'b101}:
      insn = {imm_jump[20], imm_jump[10:1], imm_jump[11], imm_jump[19:12], X0, OP_JAL};
      {2'b01, 3'b110}, {2'b01, 3'b111}:
      insn = {
        imm_branch[12], imm_branch[10:5], X0, rs1_short, 2'b00, c[13],
        imm_branch[4:1], imm_branch[11], OP_BRANCH
      };

      // ------------------------------------------------------- quadrant 2
      {2'b10, 3'b000}: insn = i_type({6'b0, c[12], c[6:2]}, rd, 3'b001, rd, OP_IMM);
      {2'b10, 3'b001}: insn = i_type(uimm_double_sp, SP, 3'b011, rd, OP_LOAD_FP);
      {2'b10, 3'b010}: if (rd != X0) insn = i_type(uimm_word_sp, SP, 3'b010, rd, OP_LOAD);
      {2'b10, 3'b011}: if (rd != X0) insn = i_type(uimm_double_sp, SP, 3'b011, rd, OP_LOAD);
      {2'b10, 3'b100}:
      if (rs2 != X0) insn = {7'b0, rs2, c[12] ? rd : X0, 3'b000, rd, OP_REG};    // add, mv
      else if (rd != X0) insn = i_type('0, rd, 3'b000, c[12] ? RA : X0, OP_JALR);
      else if (c[12]) insn = 32'h0010_0073;                                     // ebreak
      {2'b10, 3'b101}: insn = s_type(store_double_sp, rs2, SP, 3'b011, OP_STORE_FP);
      {2'b10, 3'b110}: insn = s_type(store_word_sp, rs2, SP, 3'b010, OP_STORE);
      {2'b10, 3'b111}: insn = s_type(store_double_sp, rs2, SP, 3'b011, OP_STORE);
      default: ;
    endcase
  end
endmodule
