// Combinational decoder: one 32-bit instruction in, a decoded_t out. It
// claims RV64I, Zicsr, Zifencei and the M-mode SYSTEM instructions (MRET,
// WFI); anything else is `legal == 0`, which the core turns into an
// illegal-instruction trap. Spike, the lockstep reference, is configured
// with the same set, so an encoding this calls legal and Spike does not (or
// the other way round) shows up as a divergence.

module decode
    import core_pkg::*;
(
    input  logic [31:0] insn,
    output decoded_t    d
);

    wire [6:0] opcode = insn[6:0];
    wire [2:0] funct3 = insn[14:12];
    wire [6:0] funct7 = insn[31:25];

    wire [63:0] imm_i = {{52{insn[31]}}, insn[31:20]};
    wire [63:0] imm_s = {{52{insn[31]}}, insn[31:25], insn[11:7]};
    wire [63:0] imm_b = {{52{insn[31]}}, insn[7], insn[30:25], insn[11:8], 1'b0};
    wire [63:0] imm_u = {{32{insn[31]}}, insn[31:12], 12'b0};
    wire [63:0] imm_j = {{44{insn[31]}}, insn[19:12], insn[20], insn[30:21], 1'b0};

    // funct3 to ALU operation for OP and OP-IMM; bit 30 picks SUB and SRA.
    function automatic alu_op_t alu_from_funct3(logic [2:0] f3, logic alt);
        case (f3)
            3'b000:  return alt ? ALU_SUB : ALU_ADD;
            3'b001:  return ALU_SLL;
            3'b010:  return ALU_SLT;
            3'b011:  return ALU_SLTU;
            3'b100:  return ALU_XOR;
            3'b101:  return alt ? ALU_SRA : ALU_SRL;
            3'b110:  return ALU_OR;
            default: return ALU_AND;
        endcase
    endfunction

    always_comb begin
        d          = '0;
        d.kind     = K_ALU;
        d.alu_op   = ALU_ADD;
        d.csr_op   = CSR_RW;
        d.rd       = insn[11:7];
        d.rs1      = insn[19:15];
        d.rs2      = insn[24:20];
        d.funct3   = funct3;
        d.csr_addr = insn[31:20];

        // Without C, a 16-bit encoding (bits 1:0 not 11) is illegal, and so
        // is every longer one (bits 4:2 = 111).
        if (insn[1:0] == 2'b11 && insn[4:2] != 3'b111) begin
            case (opcode)
                OP_LUI: begin
                    d.legal = 1'b1;
                    d.kind  = K_LUI;
                    d.imm   = imm_u;
                end
                OP_AUIPC: begin
                    d.legal = 1'b1;
                    d.kind  = K_AUIPC;
                    d.imm   = imm_u;
                end
                OP_JAL: begin
                    d.legal = 1'b1;
                    d.kind  = K_JAL;
                    d.imm   = imm_j;
                end
                OP_JALR: begin
                    d.legal = funct3 == 3'b000;
                    d.kind  = K_JALR;
                    d.imm   = imm_i;
                end
                OP_BRANCH: begin
                    d.legal = funct3 != 3'b010 && funct3 != 3'b011;
                    d.kind  = K_BRANCH;
                    d.imm   = imm_b;
                end
                OP_LOAD: begin
                    d.legal = funct3 != 3'b111;     // no LDU
                    d.kind  = K_LOAD;
                    d.imm   = imm_i;
                end
                OP_STORE: begin
                    d.legal = !funct3[2];
                    d.kind  = K_STORE;
                    d.imm   = imm_s;
                end
                OP_IMM: begin
                    d.use_imm = 1'b1;
                    d.imm     = imm_i;
                    // Shifts by up to 63: shamt is insn[25:20], and the
                    // bits above it (31:26) pick SRAI or must be zero.
                    case (funct3)
                        3'b001:  d.legal = insn[31:26] == 6'b000000;
                        3'b101:  d.legal = insn[31:26] == 6'b000000 || insn[31:26] == 6'b010000;
                        default: d.legal = 1'b1;
                    endcase
                    d.alu_op = alu_from_funct3(funct3, funct3 == 3'b101 && insn[30]);
                end
                OP_IMM_32: begin
                    d.use_imm = 1'b1;
                    d.word    = 1'b1;
                    d.imm     = imm_i;
                    case (funct3)
                        3'b000:  d.legal = 1'b1;
                        3'b001:  d.legal = funct7 == 7'b0000000;
                        3'b101:  d.legal = funct7 == 7'b0000000 || funct7 == 7'b0100000;
                        default: d.legal = 1'b0;
                    endcase
                    d.alu_op = alu_from_funct3(funct3, funct3 == 3'b101 && insn[30]);
                end
                OP_OP: begin
                    // funct7 0100000 is only SUB and SRA; 0000001 (M) is not here yet.
                    d.legal  = funct7 == 7'b0000000
                            || (funct7 == 7'b0100000 && (funct3 == 3'b000 || funct3 == 3'b101));
                    d.alu_op = alu_from_funct3(funct3, insn[30]);
                end
                OP_OP_32: begin
                    d.word   = 1'b1;
                    d.legal  = (funct7 == 7'b0000000
                                && (funct3 == 3'b000 || funct3 == 3'b001 || funct3 == 3'b101))
                            || (funct7 == 7'b0100000 && (funct3 == 3'b000 || funct3 == 3'b101));
                    d.alu_op = alu_from_funct3(funct3, insn[30]);
                end
                OP_MISC_MEM: begin
                    // FENCE (funct3 0) and FENCE.I (1); their other fields
                    // are reserved for future use and ignored, as Spike does.
                    d.legal = funct3 == 3'b000 || funct3 == 3'b001;
                    d.kind  = K_FENCE;
                end
                OP_SYSTEM: begin
                    if (funct3 == 3'b000) begin
                        // The whole word is the encoding: rd and rs1 are zero.
                        case (insn)
                            32'h00000073: begin d.legal = 1'b1; d.kind = K_ECALL;  end
                            32'h00100073: begin d.legal = 1'b1; d.kind = K_EBREAK; end
                            32'h30200073: begin d.legal = 1'b1; d.kind = K_MRET;   end
                            32'h10500073: begin d.legal = 1'b1; d.kind = K_WFI;    end
                            default:      d.legal = 1'b0;
                        endcase
                    end else if (funct3 != 3'b100) begin
                        d.legal   = 1'b1;
                        d.kind    = K_CSR;
                        d.csr_imm = funct3[2];
                        d.csr_op  = funct3[1:0] == 2'b01 ? CSR_RW
                                  : funct3[1:0] == 2'b10 ? CSR_RS : CSR_RC;
                    end
                end
                default: d.legal = 1'b0;
            endcase
        end
    end

endmodule
