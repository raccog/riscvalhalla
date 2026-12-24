// Decodes a 32-bit instruction. Every reserved encoding must come out as
// UNIT_ILLEGAL, because lockstep compares illegal-instruction traps too.
module decoder
  import riscv_pkg::*;
(
    input  logic [31:0] insn,
    input  logic        fp_on,  // mstatus.FS lets floating-point instructions run
    input  logic [2:0]  frm,
    output ctrl_t       ctrl
);
  logic [6:0] opcode;
  logic [2:0] funct3;
  logic [6:0] funct7;
  logic [63:0] imm_i, imm_s, imm_b, imm_u, imm_j;

  assign opcode = insn[6:0];
  assign funct3 = insn[14:12];
  assign funct7 = insn[31:25];

  assign imm_i = {{52{insn[31]}}, insn[31:20]};
  assign imm_s = {{52{insn[31]}}, insn[31:25], insn[11:7]};
  assign imm_b = {{51{insn[31]}}, insn[31], insn[7], insn[30:25], insn[11:8], 1'b0};
  assign imm_u = {{32{insn[31]}}, insn[31:12], 12'b0};
  assign imm_j = {{43{insn[31]}}, insn[31], insn[19:12], insn[20], insn[30:21], 1'b0};

  // What an instruction with a rounding mode in funct3 uses. The modes from 5 up are
  // reserved, also for an operation that is always exact.
  logic [2:0] rm;
  logic       rm_legal;
  assign rm       = funct3 == 3'b111 ? frm : funct3;
  assign rm_legal = rm <= 3'd4;

  always_comb begin
    ctrl = '{
        unit: UNIT_ILLEGAL,
        alu_op: ALU_ADD,
        word: 1'b0,
        a_sel: A_RS1,
        b_imm: 1'b1,
        rs1_re: 1'b1,
        rs2_re: 1'b0,
        rd_we: 1'b0,
        frs_re: 3'b000,
        frd_we: 1'b0,
        fpu: '{op: FP_ADD, dbl: insn[25], variant: funct3[1:0], rm: rm},
        serial: 1'b0,
        imm: imm_i
    };

    unique case (opcode)
      OP_LUI: begin
        ctrl.rs1_re = 1'b0;
        ctrl.unit  = UNIT_ALU;
        ctrl.a_sel = A_ZERO;
        ctrl.imm   = imm_u;
        ctrl.rd_we = 1'b1;
      end

      OP_AUIPC: begin
        ctrl.rs1_re = 1'b0;
        ctrl.unit  = UNIT_ALU;
        ctrl.a_sel = A_PC;
        ctrl.imm   = imm_u;
        ctrl.rd_we = 1'b1;
      end

      // Jumps and branches use the ALU for the target address.
      OP_JAL: begin
        ctrl.rs1_re = 1'b0;
        ctrl.unit  = UNIT_JAL;
        ctrl.a_sel = A_PC;
        ctrl.imm   = imm_j;
        ctrl.rd_we = 1'b1;
      end

      OP_JALR:
      if (funct3 == 3'b000) begin
        ctrl.unit  = UNIT_JALR;
        ctrl.rd_we = 1'b1;
      end

      OP_BRANCH:
      if (funct3[2:1] != 2'b01) begin
        ctrl.unit  = UNIT_BRANCH;
        ctrl.a_sel = A_PC;
        ctrl.imm   = imm_b;
        ctrl.rs2_re = 1'b1;
      end

      OP_LOAD:
      if (funct3 != 3'b111) begin
        ctrl.unit  = UNIT_LOAD;
        ctrl.rd_we = 1'b1;
      end

      OP_STORE:
      if (!funct3[2]) begin
        ctrl.unit = UNIT_STORE;
        ctrl.imm  = imm_s;
        ctrl.rs2_re = 1'b1;
      end

      OP_LOAD_FP:
      if (fp_on && funct3 inside {3'b010, 3'b011}) begin
        ctrl.unit   = UNIT_LOAD;
        ctrl.frd_we = 1'b1;
      end

      OP_STORE_FP:
      if (fp_on && funct3 inside {3'b010, 3'b011}) begin
        ctrl.unit   = UNIT_STORE;
        ctrl.imm    = imm_s;
        ctrl.frs_re = 3'b010;
      end

      OP_MADD, OP_MSUB, OP_NMSUB, OP_NMADD: begin
        ctrl.rs1_re      = 1'b0;
        ctrl.frs_re      = 3'b111;
        ctrl.frd_we      = 1'b1;
        ctrl.fpu.op      = FP_FMA;
        ctrl.fpu.variant = opcode[3:2];
        if (fp_on && !insn[26] && rm_legal) ctrl.unit = UNIT_FP;
      end

      OP_FP: begin
        ctrl.rs1_re = 1'b0;
        ctrl.frs_re = 3'b011;
        ctrl.frd_we = 1'b1;
        ctrl.unit   = UNIT_FP;
        unique case (funct7[6:2])
          5'b00000, 5'b00001: begin
            ctrl.fpu.op      = FP_ADD;
            ctrl.fpu.variant = {1'b0, funct7[2]};
            if (!rm_legal) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b00010: begin
            ctrl.fpu.op = FP_MUL;
            if (!rm_legal) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b00011: begin
            ctrl.fpu.op = FP_DIV;
            if (!rm_legal) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b01011: begin
            ctrl.fpu.op = FP_SQRT;
            ctrl.frs_re = 3'b001;
            if (!rm_legal || insn[24:20] != 5'd0) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b00100: begin
            ctrl.fpu.op = FP_SIGN;
            if (funct3 > 3'd2) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b00101: begin
            ctrl.fpu.op = FP_MINMAX;
            if (funct3 > 3'd1) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b10100: begin
            ctrl.fpu.op = FP_COMPARE;
            ctrl.rd_we  = 1'b1;
            ctrl.frd_we = 1'b0;
            if (funct3 > 3'd2) ctrl.unit = UNIT_ILLEGAL;
          end
          // From the other of the two formats.
          5'b01000: begin
            ctrl.fpu.op = FP_CONVERT;
            ctrl.frs_re = 3'b001;
            if (!rm_legal || insn[24:20] != {4'b0, !insn[25]}) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b11000: begin
            ctrl.fpu.op      = FP_TO_INT;
            ctrl.fpu.variant = insn[21:20];
            ctrl.frs_re      = 3'b001;
            ctrl.rd_we       = 1'b1;
            ctrl.frd_we      = 1'b0;
            if (!rm_legal || insn[24:22] != 3'd0) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b11010: begin
            ctrl.fpu.op      = FP_FROM_INT;
            ctrl.fpu.variant = insn[21:20];
            ctrl.frs_re      = 3'b000;
            ctrl.rs1_re      = 1'b1;
            if (!rm_legal || insn[24:22] != 3'd0) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b11100: begin
            ctrl.fpu.op = funct3[0] ? FP_CLASS : FP_TO_X;
            ctrl.frs_re = 3'b001;
            ctrl.rd_we  = 1'b1;
            ctrl.frd_we = 1'b0;
            if (funct3 > 3'd1 || insn[24:20] != 5'd0) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b11110: begin
            ctrl.fpu.op = FP_FROM_X;
            ctrl.frs_re = 3'b000;
            ctrl.rs1_re = 1'b1;
            if (funct3 != 3'd0 || insn[24:20] != 5'd0) ctrl.unit = UNIT_ILLEGAL;
          end
          default: ctrl.unit = UNIT_ILLEGAL;
        endcase
        // Half and quad precision.
        if (!fp_on || insn[26]) ctrl.unit = UNIT_ILLEGAL;
      end

      OP_IMM, OP_IMM_32: begin
        ctrl.unit  = UNIT_ALU;
        ctrl.word  = opcode == OP_IMM_32;
        ctrl.rd_we = 1'b1;
        unique case (funct3)
          3'b000: ctrl.alu_op = ALU_ADD;
          3'b010: ctrl.alu_op = ALU_SLT;
          3'b011: ctrl.alu_op = ALU_SLTU;
          3'b100: ctrl.alu_op = ALU_XOR;
          3'b110: ctrl.alu_op = ALU_OR;
          3'b111: ctrl.alu_op = ALU_AND;
          3'b001: begin
            ctrl.alu_op = ALU_SLL;
            if (insn[31:26] != 6'b0) ctrl.unit = UNIT_ILLEGAL;
          end
          3'b101: begin
            ctrl.alu_op = insn[30] ? ALU_SRA : ALU_SRL;
            if ({insn[31], insn[29:26]} != 5'b0) ctrl.unit = UNIT_ILLEGAL;
          end
        endcase
        // Only ADDIW, SLLIW, SRLIW and SRAIW exist, with 5-bit shift amounts.
        if (ctrl.word) begin
          if (!(funct3 inside {3'b000, 3'b001, 3'b101})) ctrl.unit = UNIT_ILLEGAL;
          if (funct3 != 3'b000 && insn[25]) ctrl.unit = UNIT_ILLEGAL;
        end
      end

      OP_REG, OP_REG_32: begin
        ctrl.unit  = UNIT_ALU;
        ctrl.word  = opcode == OP_REG_32;
        ctrl.b_imm = 1'b0;
        ctrl.rs2_re = 1'b1;
        ctrl.rd_we = 1'b1;
        unique case ({funct7, funct3})
          {7'b0000000, 3'b000} : ctrl.alu_op = ALU_ADD;
          {7'b0100000, 3'b000} : ctrl.alu_op = ALU_SUB;
          {7'b0000000, 3'b001} : ctrl.alu_op = ALU_SLL;
          {7'b0000000, 3'b010} : ctrl.alu_op = ALU_SLT;
          {7'b0000000, 3'b011} : ctrl.alu_op = ALU_SLTU;
          {7'b0000000, 3'b100} : ctrl.alu_op = ALU_XOR;
          {7'b0000000, 3'b101} : ctrl.alu_op = ALU_SRL;
          {7'b0100000, 3'b101} : ctrl.alu_op = ALU_SRA;
          {7'b0000000, 3'b110} : ctrl.alu_op = ALU_OR;
          {7'b0000000, 3'b111} : ctrl.alu_op = ALU_AND;
          default: ctrl.unit = UNIT_ILLEGAL;
        endcase
        if (ctrl.word && !(funct3 inside {3'b000, 3'b001, 3'b101})) ctrl.unit = UNIT_ILLEGAL;
        // Only the high halves of a product have no W form.
        if (funct7 == 7'b0000001)
          ctrl.unit = ctrl.word && funct3 inside {3'b001, 3'b010, 3'b011} ? UNIT_ILLEGAL
              : funct3[2] ? UNIT_DIV : UNIT_MUL;
      end

      OP_AMO: begin
        ctrl.rd_we = 1'b1;
        ctrl.imm   = '0;
        ctrl.rs2_re = 1'b1;
        if (funct3[2:1] == 2'b01)
          unique case (insn[31:27])
            5'b00010: if (insn[24:20] == 5'd0) ctrl.unit = UNIT_LR;
            5'b00011: ctrl.unit = UNIT_SC;
            5'b00001, 5'b00000, 5'b00100, 5'b01100, 5'b01000,
            5'b10000, 5'b10100, 5'b11000, 5'b11100: ctrl.unit = UNIT_AMO;
            default: ;
          endcase
      end

      // FENCE has nothing to order in a core that finishes each access before it
      // starts the next. The unused fields of both fences are reserved for
      // finer-grain ones and must be ignored.
      OP_MISC_MEM: begin
        ctrl.rs1_re = 1'b0;
        if (funct3 == 3'b000) ctrl.unit = UNIT_ALU;
        if (funct3 == 3'b001) begin
          ctrl.unit   = UNIT_FENCE_I;
          ctrl.serial = 1'b1;
        end
      end

      // The ALU passes on rs1, for the CSR operand or the address to fence.
      OP_SYSTEM: begin
        ctrl.imm    = '0;
        ctrl.serial = 1'b1;
        if (funct3 == 3'b000) begin
          if (insn[31:25] == 7'b0001001 && insn[11:7] == 5'b0) begin
            ctrl.unit   = UNIT_SFENCE;
            ctrl.rs2_re = 1'b1;
          end
          if (insn[19:7] == 13'b0)
            unique case (insn[31:20])
              12'h000: ctrl.unit = UNIT_ECALL;
              12'h001: ctrl.unit = UNIT_EBREAK;
              12'h102: ctrl.unit = UNIT_SRET;
              12'h302: ctrl.unit = UNIT_MRET;
              12'h105: ctrl.unit = UNIT_WFI;
              default: ;
            endcase
        end else if (funct3 != 3'b100) begin
          ctrl.unit   = UNIT_CSR;
          ctrl.rd_we  = 1'b1;
          ctrl.rs1_re = !funct3[2];
        end
      end

      default: ;
    endcase
  end
endmodule
