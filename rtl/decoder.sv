// Decodes a 32-bit instruction. Every reserved encoding must come out as
// UNIT_ILLEGAL, because lockstep compares illegal-instruction traps too.
module decoder
  import riscv_pkg::*;
(
    input  logic [31:0] insn,
    input  logic        fp_on,  // mstatus.FS lets floating-point instructions run
    input  logic [2:0]  frm,
    // Whether the envcfg CSRs let these run: CBO.ZERO, CBO.CLEAN and CBO.FLUSH, CBO.INVAL.
    input  logic [2:0]  cbo_on,
    input  logic        zimt,     // the core has memory tagging
    input  logic        tags_on,  // and it is on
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
        bits_op: BITS_CLZ,
        word: 1'b0,
        a_word: 1'b0,
        a_shift: 2'd0,
        b_invert: 1'b0,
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
      if (fp_on && funct3 inside {3'b001, 3'b010, 3'b011}) begin
        ctrl.unit   = UNIT_LOAD;
        ctrl.frd_we = 1'b1;
      end

      OP_STORE_FP:
      if (fp_on && funct3 inside {3'b001, 3'b010, 3'b011}) begin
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
            if (funct3 > 3'd3) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b10100: begin
            ctrl.fpu.op = FP_COMPARE;
            ctrl.fpu.rm = funct3;
            ctrl.rd_we  = 1'b1;
            ctrl.frd_we = 1'b0;
            if (funct3 inside {3'd3, 3'd6, 3'd7}) ctrl.unit = UNIT_ILLEGAL;
          end
          // Between formats, and to integers in the same format.
          5'b01000: begin
            ctrl.frs_re = 3'b001;
            unique case ({insn[26:25], insn[24:20]})
              {2'b00, 5'd1}, {2'b01, 5'd0} : ctrl.fpu.op = FP_CONVERT;
              {2'b00, 5'd2}, {2'b01, 5'd2} : ctrl.fpu.op = FP_FROM_HALF;
              {2'b10, 5'd0}, {2'b10, 5'd1} : begin
                ctrl.fpu.op  = FP_TO_HALF;
                ctrl.fpu.dbl = insn[20];
              end
              {2'b00, 5'd4}, {2'b01, 5'd4}, {2'b00, 5'd5}, {2'b01, 5'd5} : begin
                ctrl.fpu.op      = FP_ROUND;
                ctrl.fpu.variant = insn[21:20];
              end
              default: ctrl.unit = UNIT_ILLEGAL;
            endcase
            if (!rm_legal) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b11000: begin
            ctrl.fpu.op      = FP_TO_INT;
            ctrl.fpu.variant = insn[21:20];
            ctrl.frs_re      = 3'b001;
            ctrl.rd_we       = 1'b1;
            ctrl.frd_we      = 1'b0;
            if (!rm_legal || insn[24:22] != 3'd0) ctrl.unit = UNIT_ILLEGAL;
            // Its rounding mode has to be there, and to be toward zero.
            if (insn[25:20] == {1'b1, 5'd8} && funct3 == 3'd1) begin
              ctrl.unit   = UNIT_FP;
              ctrl.fpu.op = FP_MOD_INT;
            end
          end
          5'b11010: begin
            ctrl.fpu.op      = FP_FROM_INT;
            ctrl.fpu.variant = insn[21:20];
            ctrl.frs_re      = 3'b000;
            ctrl.rs1_re      = 1'b1;
            if (!rm_legal || insn[24:22] != 3'd0) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b11100: begin
            ctrl.fpu.op      = funct3[0] ? FP_CLASS : FP_TO_X;
            ctrl.fpu.variant = {1'b0, insn[26]};
            ctrl.frs_re      = 3'b001;
            ctrl.rd_we       = 1'b1;
            ctrl.frd_we      = 1'b0;
            if (funct3 > 3'd1 || insn[24:20] != 5'd0) ctrl.unit = UNIT_ILLEGAL;
          end
          5'b11110: begin
            ctrl.fpu.op      = insn[20] ? FP_LOAD_IMM : FP_FROM_X;
            ctrl.fpu.variant = {1'b0, insn[26]};
            ctrl.frs_re      = 3'b000;
            ctrl.rs1_re      = !insn[20];
            if (funct3 != 3'd0 || insn[24:21] != 4'd0) ctrl.unit = UNIT_ILLEGAL;
          end
          default: ctrl.unit = UNIT_ILLEGAL;
        endcase
        // Of half precision only conversions and moves exist, and of quad nothing.
        if (insn[26] && (insn[25] || !(ctrl.fpu.op inside {FP_TO_HALF, FP_TO_X, FP_FROM_X})))
          ctrl.unit = UNIT_ILLEGAL;
        if (!fp_on) ctrl.unit = UNIT_ILLEGAL;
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
            unique case (insn[31:26])
              6'b000000: ;
              6'b001010: {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_SET};
              6'b010010: {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_CLR};
              6'b011010: {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_INV};
              6'b011000: begin
                ctrl.unit = UNIT_BITS;
                unique case (insn[25:20])
                  6'd0:    ctrl.bits_op = BITS_CLZ;
                  6'd1:    ctrl.bits_op = BITS_CTZ;
                  6'd2:    ctrl.bits_op = BITS_CPOP;
                  6'd4:    ctrl.bits_op = BITS_SEXT_B;
                  6'd5:    ctrl.bits_op = BITS_SEXT_H;
                  default: ctrl.unit = UNIT_ILLEGAL;
                endcase
              end
              default:   ctrl.unit = UNIT_ILLEGAL;
            endcase
          end
          3'b101: begin
            ctrl.alu_op = insn[30] ? (insn[29] ? ALU_ROR : ALU_SRA) : ALU_SRL;
            unique case (insn[31:26])
              6'b000000, 6'b010000, 6'b011000: ;
              6'b010010: {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_EXT};
              6'b001010: begin
                {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_ORC_B};
                if (insn[25:20] != 6'h07) ctrl.unit = UNIT_ILLEGAL;
              end
              6'b011010: begin
                {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_REV8};
                if (insn[25:20] != 6'h38) ctrl.unit = UNIT_ILLEGAL;
              end
              default: ctrl.unit = UNIT_ILLEGAL;
            endcase
          end
        endcase
        // The W forms: additions, shifts and rotations by 5-bit amounts, and counts.
        if (ctrl.word) begin
          if (!(funct3 inside {3'b000, 3'b001, 3'b101})) ctrl.unit = UNIT_ILLEGAL;
          if (funct3 != 3'b000 && insn[25]) ctrl.unit = UNIT_ILLEGAL;
          if (ctrl.unit == UNIT_BITS && !(ctrl.bits_op inside {BITS_CLZ, BITS_CTZ, BITS_CPOP}))
            ctrl.unit = UNIT_ILLEGAL;
          // SLLI.UW has a 64-bit result and a 6-bit amount.
          if (funct3 == 3'b001 && insn[31:26] == 6'b000010) begin
            ctrl.unit   = UNIT_ALU;
            ctrl.word   = 1'b0;
            ctrl.a_word = 1'b1;
          end
        end
      end

      OP_REG: begin
        ctrl.unit   = UNIT_ALU;
        ctrl.b_imm  = 1'b0;
        ctrl.rs2_re = 1'b1;
        ctrl.rd_we  = 1'b1;
        unique casez ({funct7, funct3})
          {7'b0000000, 3'b000} : ctrl.alu_op = ALU_ADD;
          {7'b0100000, 3'b000} : ctrl.alu_op = ALU_SUB;
          {7'b0000000, 3'b001} : ctrl.alu_op = ALU_SLL;
          {7'b0000000, 3'b010} : ctrl.alu_op = ALU_SLT;
          {7'b0000000, 3'b011} : ctrl.alu_op = ALU_SLTU;
          {7'b0000000, 3'b101} : ctrl.alu_op = ALU_SRL;
          {7'b0100000, 3'b101} : ctrl.alu_op = ALU_SRA;
          {7'b0110000, 3'b001} : ctrl.alu_op = ALU_ROL;
          {7'b0110000, 3'b101} : ctrl.alu_op = ALU_ROR;
          // The other of each pair inverts rs2.
          {7'b0?00000, 3'b100} : {ctrl.alu_op, ctrl.b_invert} = {ALU_XOR, funct7[5]};
          {7'b0?00000, 3'b110} : {ctrl.alu_op, ctrl.b_invert} = {ALU_OR, funct7[5]};
          {7'b0?00000, 3'b111} : {ctrl.alu_op, ctrl.b_invert} = {ALU_AND, funct7[5]};
          {7'b0010000, 3'b010}, {7'b0010000, 3'b100}, {7'b0010000, 3'b110} : ctrl.a_shift = funct3[2:1];
          {7'b0000001, 3'b???} : ctrl.unit = funct3[2] ? UNIT_DIV : UNIT_MUL;
          {7'b0000101, 3'b100} : {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_MIN};
          {7'b0000101, 3'b101} : {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_MINU};
          {7'b0000101, 3'b110} : {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_MAX};
          {7'b0000101, 3'b111} : {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_MAXU};
          {7'b0000111, 3'b101} : {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_ZERO_EQZ};
          {7'b0000111, 3'b111} : {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_ZERO_NEZ};
          {7'b0010100, 3'b001} : {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_SET};
          {7'b0100100, 3'b001} : {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_CLR};
          {7'b0110100, 3'b001} : {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_INV};
          {7'b0100100, 3'b101} : {ctrl.unit, ctrl.bits_op} = {UNIT_BITS, BITS_EXT};
          default: ctrl.unit = UNIT_ILLEGAL;
        endcase
      end

      OP_REG_32: begin
        ctrl.unit   = UNIT_ALU;
        ctrl.word   = 1'b1;
        ctrl.b_imm  = 1'b0;
        ctrl.rs2_re = 1'b1;
        ctrl.rd_we  = 1'b1;
        unique case ({funct7, funct3})
          {7'b0000000, 3'b000} : ctrl.alu_op = ALU_ADD;
          {7'b0100000, 3'b000} : ctrl.alu_op = ALU_SUB;
          {7'b0000000, 3'b001} : ctrl.alu_op = ALU_SLL;
          {7'b0000000, 3'b101} : ctrl.alu_op = ALU_SRL;
          {7'b0100000, 3'b101} : ctrl.alu_op = ALU_SRA;
          {7'b0110000, 3'b001} : ctrl.alu_op = ALU_ROL;
          {7'b0110000, 3'b101} : ctrl.alu_op = ALU_ROR;
          // ADD.UW and SH1ADD.UW to SH3ADD.UW, with 64-bit results.
          {7'b0000100, 3'b000},
          {7'b0010000, 3'b010}, {7'b0010000, 3'b100}, {7'b0010000, 3'b110} : begin
            ctrl.word    = 1'b0;
            ctrl.a_word  = 1'b1;
            ctrl.a_shift = funct3[2:1];
          end
          // ZEXT.H
          {7'b0000100, 3'b100} : begin
            ctrl.alu_op = ALU_AND;
            ctrl.word   = 1'b0;
            ctrl.b_imm  = 1'b1;
            ctrl.imm    = 64'hffff;
            if (insn[24:20] != 5'd0) ctrl.unit = UNIT_ILLEGAL;
          end
          // Only the high halves of a product have no W form.
          {7'b0000001, 3'b000} : ctrl.unit = UNIT_MUL;
          {7'b0000001, 3'b100}, {7'b0000001, 3'b101},
          {7'b0000001, 3'b110}, {7'b0000001, 3'b111} : ctrl.unit = UNIT_DIV;
          default: ctrl.unit = UNIT_ILLEGAL;
        endcase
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
        if (funct3 == 3'b010 && insn[11:7] == 5'd0) begin
          ctrl.rs1_re = 1'b1;
          ctrl.imm    = '0;
          unique case (insn[31:20])
            12'd0:        if (cbo_on[0]) ctrl.unit = UNIT_CBO;
            12'd1, 12'd2: if (cbo_on[1]) ctrl.unit = UNIT_CBO;
            12'd4:        if (cbo_on[2]) ctrl.unit = UNIT_CBO_ZERO;
            default: ;
          endcase
        end
      end

      // The ALU passes on rs1, for the CSR operand or the address to fence.
      OP_SYSTEM: begin
        ctrl.imm    = '0;
        ctrl.serial = 1'b1;
        if (funct3 == 3'b000) begin
          // SFENCE.VMA, or Svinval's SINVAL.VMA, which does the same here. So the fences that
          // go around that have nothing left to do.
          if (insn[31:25] inside {7'b0001001, 7'b0001011} && insn[11:7] == 5'b0) begin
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
              12'h180, 12'h181: ctrl.unit = UNIT_SFENCE_ORDER;
              // WRS.NTO and WRS.STO may end their wait for any reason, and here they do
              // at once. So mstatus.TW never has to stop one.
              12'h00d, 12'h01d: begin
                ctrl.unit   = UNIT_ALU;
                ctrl.serial = 1'b0;
              end
              default: ;
            endcase
        end else if (funct3 == 3'b100) begin
          // Zimop's MOP.R.n and MOP.RR.n, which write zero, but for what Zimt makes of some.
          ctrl.serial = 1'b0;
          ctrl.a_sel  = A_ZERO;
          ctrl.rs1_re = 1'b0;
          ctrl.rd_we  = 1'b1;
          if (insn[31] && insn[29:28] == 2'b00 && (insn[25] || insn[24:22] == 3'b111))
            ctrl.unit = UNIT_ALU;
          if (zimt && {insn[31:26], insn[25:24]} == 8'b1000_0010 && insn[11:7] == 5'd0 && tags_on) begin
            ctrl.unit   = UNIT_SETTAG;
            ctrl.a_sel  = A_RS1;
            ctrl.rs1_re = 1'b1;
          end
          if (zimt && {insn[31:26], insn[25:24]} == 8'b1000_0110) begin
            if (insn[11:7] == 5'd0) begin
              if (tags_on) ctrl.unit = UNIT_CHECKTAG;
              ctrl.a_sel  = A_RS1;
              ctrl.rs1_re = 1'b1;
            end else if (insn[23:20] != 4'd0) begin
              // ADDTAG, which copies the pointer even while tagging is off.
              ctrl.a_sel       = A_RS1;
              ctrl.rs1_re      = 1'b1;
              ctrl.imm[63:60]  = tags_on ? insn[23:20] : 4'd0;
            end else if (insn[19:15] == 5'd0 && tags_on) ctrl.unit = UNIT_GENTAG;
          end
        end else begin
          ctrl.unit   = UNIT_CSR;
          ctrl.rd_we  = 1'b1;
          ctrl.rs1_re = !funct3[2];
        end
      end

      default: ;
    endcase
  end
endmodule
