// Combinational decoder: one 32-bit instruction in, a decoded_t out. It
// claims RV64I, M, A, F, D, Zfa, Zfhmin, V (handed whole to the vector unit, which
// decides itself which of its encodings are legal), Zba, Zbb, Zbs, Zicond, Zicsr, Zifencei,
// Zicbom, Zicboz, Zimop, Zawrs and the
// privileged SYSTEM instructions (MRET, SRET, WFI, the SFENCEs); anything else is `legal == 0`, which the
// core turns into an illegal-instruction trap. Spike, the lockstep reference, is configured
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
        d.rs3      = insn[31:27];
        d.fp_op    = FP_FMA;
        d.fp_fmt   = insn[26:25];
        d.fp_sfmt  = insn[21:20];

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
                OP_AMO: begin
                    // A: W (010) and D (011); aq and rl (insn[26:25]) order
                    // nothing with one hart and no caches. LR's rs2 must be 0.
                    d.amo_op = amo_op_t'(insn[31:27]);
                    d.imm    = '0;
                    d.legal  = funct3 == 3'b010 || funct3 == 3'b011;
                    case (insn[31:27])
                        5'b00010: begin d.kind = K_LR; d.legal = d.legal && insn[24:20] == 5'd0; end
                        5'b00011: d.kind = K_SC;
                        5'b00000, 5'b00001, 5'b00100, 5'b01000, 5'b01100,
                        5'b10000, 5'b10100, 5'b11000, 5'b11100:
                                  d.kind = K_AMO;
                        default:  d.legal = 1'b0;
                    endcase
                end
                OP_IMM: begin
                    d.use_imm = 1'b1;
                    d.imm     = imm_i;
                    d.legal   = 1'b1;
                    // Shifts and the Zbs bit operations take a 6-bit amount
                    // in insn[25:20], under a 6-bit selector in insn[31:26];
                    // Zbb's unary operations use all of insn[31:20].
                    case (funct3)
                        3'b001: casez (insn[31:20])
                            12'b000000??????: d.alu_op = ALU_SLL;
                            12'b001010??????: d.alu_op = ALU_BSET;
                            12'b010010??????: d.alu_op = ALU_BCLR;
                            12'b011010??????: d.alu_op = ALU_BINV;
                            12'h600:          d.alu_op = ALU_CLZ;
                            12'h601:          d.alu_op = ALU_CTZ;
                            12'h602:          d.alu_op = ALU_CPOP;
                            12'h604:          d.alu_op = ALU_SEXTB;
                            12'h605:          d.alu_op = ALU_SEXTH;
                            default:          d.legal  = 1'b0;
                        endcase
                        3'b101: casez (insn[31:20])
                            12'b000000??????: d.alu_op = ALU_SRL;
                            12'b010000??????: d.alu_op = ALU_SRA;
                            12'b010010??????: d.alu_op = ALU_BEXT;
                            12'b011000??????: d.alu_op = ALU_ROR;
                            12'h287:          d.alu_op = ALU_ORCB;
                            12'h6b8:          d.alu_op = ALU_REV8;
                            default:          d.legal  = 1'b0;
                        endcase
                        default: d.alu_op = alu_from_funct3(funct3, 1'b0);
                    endcase
                end
                OP_IMM_32: begin
                    d.use_imm = 1'b1;
                    d.word    = 1'b1;
                    d.imm     = imm_i;
                    d.legal   = 1'b1;
                    case (funct3)
                        3'b000: d.alu_op = ALU_ADD;
                        3'b001: casez (insn[31:20])
                            12'b0000000?????: d.alu_op = ALU_SLL;
                            // SLLI.UW: a 64-bit result, so not a W form.
                            12'b000010??????: begin d.alu_op = ALU_SLL; d.word = 1'b0; d.uw = 1'b1; end
                            12'h600:          d.alu_op = ALU_CLZ;
                            12'h601:          d.alu_op = ALU_CTZ;
                            12'h602:          d.alu_op = ALU_CPOP;
                            default:          d.legal  = 1'b0;
                        endcase
                        3'b101: case (funct7)
                            7'b0000000: d.alu_op = ALU_SRL;
                            7'b0100000: d.alu_op = ALU_SRA;
                            7'b0110000: d.alu_op = ALU_ROR;
                            default:    d.legal  = 1'b0;
                        endcase
                        default: d.legal = 1'b0;
                    endcase
                end
                OP_OP: begin
                    d.legal = 1'b1;
                    if (funct7 == 7'b0000000) begin
                        d.alu_op = alu_from_funct3(funct3, 1'b0);
                    end else if (funct7 == 7'b0000001) begin
                        d.kind = K_MULDIV;
                    end else begin
                        case ({funct7, funct3})
                            {7'b0100000, 3'b000}: d.alu_op = ALU_SUB;
                            {7'b0100000, 3'b101}: d.alu_op = ALU_SRA;
                            {7'b0100000, 3'b111}: d.alu_op = ALU_ANDN;
                            {7'b0100000, 3'b110}: d.alu_op = ALU_ORN;
                            {7'b0100000, 3'b100}: d.alu_op = ALU_XNOR;
                            {7'b0010000, 3'b010}: d.alu_op = ALU_SH1ADD;
                            {7'b0010000, 3'b100}: d.alu_op = ALU_SH2ADD;
                            {7'b0010000, 3'b110}: d.alu_op = ALU_SH3ADD;
                            {7'b0000101, 3'b100}: d.alu_op = ALU_MIN;
                            {7'b0000101, 3'b101}: d.alu_op = ALU_MINU;
                            {7'b0000101, 3'b110}: d.alu_op = ALU_MAX;
                            {7'b0000101, 3'b111}: d.alu_op = ALU_MAXU;
                            {7'b0110000, 3'b001}: d.alu_op = ALU_ROL;
                            {7'b0110000, 3'b101}: d.alu_op = ALU_ROR;
                            {7'b0100100, 3'b001}: d.alu_op = ALU_BCLR;
                            {7'b0100100, 3'b101}: d.alu_op = ALU_BEXT;
                            {7'b0110100, 3'b001}: d.alu_op = ALU_BINV;
                            {7'b0010100, 3'b001}: d.alu_op = ALU_BSET;
                            {7'b0000111, 3'b101}: d.alu_op = ALU_CZEQZ;
                            {7'b0000111, 3'b111}: d.alu_op = ALU_CZNEZ;
                            default:              d.legal  = 1'b0;
                        endcase
                    end
                end
                OP_OP_32: begin
                    d.word  = 1'b1;
                    d.legal = 1'b1;
                    case ({funct7, funct3})
                        {7'b0000000, 3'b000}: d.alu_op = ALU_ADD;
                        {7'b0000000, 3'b001}: d.alu_op = ALU_SLL;
                        {7'b0000000, 3'b101}: d.alu_op = ALU_SRL;
                        {7'b0100000, 3'b000}: d.alu_op = ALU_SUB;
                        {7'b0100000, 3'b101}: d.alu_op = ALU_SRA;
                        {7'b0110000, 3'b001}: d.alu_op = ALU_ROL;
                        {7'b0110000, 3'b101}: d.alu_op = ALU_ROR;
                        // MULW, DIVW, DIVUW, REMW, REMUW
                        {7'b0000001, 3'b000}, {7'b0000001, 3'b100}, {7'b0000001, 3'b101},
                        {7'b0000001, 3'b110}, {7'b0000001, 3'b111}:
                            d.kind = K_MULDIV;
                        // Zba's .UW forms and ZEXT.H give a 64-bit result.
                        {7'b0000100, 3'b000}: begin d.alu_op = ALU_ADD;    d.word = 1'b0; d.uw = 1'b1; end
                        {7'b0010000, 3'b010}: begin d.alu_op = ALU_SH1ADD; d.word = 1'b0; d.uw = 1'b1; end
                        {7'b0010000, 3'b100}: begin d.alu_op = ALU_SH2ADD; d.word = 1'b0; d.uw = 1'b1; end
                        {7'b0010000, 3'b110}: begin d.alu_op = ALU_SH3ADD; d.word = 1'b0; d.uw = 1'b1; end
                        {7'b0000100, 3'b100}: begin
                            d.alu_op = ALU_ZEXTH;
                            d.word   = 1'b0;
                            d.legal  = insn[24:20] == 5'd0;
                        end
                        default: d.legal = 1'b0;
                    endcase
                end
                // F, D, Zfa and Zfhmin. fmt (insn[26:25]) is S, D or H,
                // H (Zfhmin) only for loads, stores, moves and conversions;
                // Q is not claimed. Whether mstatus.FS allows them, and
                // whether the rounding mode is valid, the core decides.
                OP_LOAD_FP, OP_STORE_FP:
                    if (funct3 == 3'b001 || funct3 == 3'b010 || funct3 == 3'b011) begin
                        // FLH, FLW, FLD; FSH, FSW, FSD
                        d.legal = 1'b1;
                        d.fp    = 1'b1;
                        if (opcode == OP_LOAD_FP) begin
                            d.kind     = K_LOAD;
                            d.imm      = imm_i;
                            d.fp_wf    = 1'b1;
                            d.fp_dirty = 1'b1;
                        end else begin
                            d.kind = K_STORE;
                            d.imm  = imm_s;
                        end
                    end else if (funct3 == 3'b000 || (funct3[2] && funct3 != 3'b100)) begin
                        // V's loads and stores (widths 8, 16, 32, 64): the
                        // base in x[rs1], a stride in x[rs2]. 100 is Q's
                        // FLQ/FSQ, which this hart lacks: illegal.
                        d.legal = 1'b1;
                        d.kind  = K_VEC;
                        d.v_rx1 = 1'b1;
                        d.v_rx2 = insn[27:26] == 2'b10;
                        d.v_st  = opcode == OP_STORE_FP;
                    end
                OP_V: begin
                    // Every encoding goes to the vector unit, which decides
                    // whether it is one. Here only what it reads and writes
                    // of the scalar registers.
                    d.legal = 1'b1;
                    d.kind  = K_VEC;
                    case (funct3)
                        3'b111: begin                       // vsetvli, vsetivli, vsetvl
                            d.v_wx  = 1'b1;
                            d.v_rx1 = insn[31:30] != 2'b11;
                            d.v_rx2 = insn[31:30] == 2'b10;
                        end
                        3'b100, 3'b110: d.v_rx1 = 1'b1;     // OPIVX, OPMVX
                        3'b101: d.v_rf1 = 1'b1;             // OPFVF
                        // vmv.x.s, vcpop.m, vfirst.m; vfmv.f.s
                        3'b010: d.v_wx = insn[31:26] == 6'b010000;
                        3'b001: d.v_wf = insn[31:26] == 6'b010000;
                        default: ;
                    endcase
                end
                OP_MADD, OP_MSUB, OP_NMSUB, OP_NMADD: begin
                    d.legal     = !insn[26];
                    d.kind      = K_FPU;
                    d.fp        = 1'b1;
                    d.fp_op     = FP_FMA;
                    // FMSUB negates the addend, FNMSUB the product, FNMADD both.
                    d.fp_neg    = {insn[3], insn[2]};
                    d.fp_use_rm = 1'b1;
                    d.fp_wf     = 1'b1;
                    d.fp_dirty  = 1'b1;
                end
                OP_FP: begin
                    logic sd;       // fmt S or D (else H or Q)
                    sd          = !insn[26];
                    d.kind      = K_FPU;
                    d.fp        = 1'b1;
                    d.fp_wf     = 1'b1;
                    d.fp_dirty  = 1'b1;
                    d.fp_int    = insn[21:20];
                    d.legal     = sd;
                    case (insn[31:27])
                        5'b00000, 5'b00001: begin
                            d.fp_op     = FP_ADD;
                            d.fp_neg    = {1'b0, insn[27]};     // FSUB
                            d.fp_use_rm = 1'b1;
                        end
                        5'b00010: begin d.fp_op = FP_MUL; d.fp_use_rm = 1'b1; end
                        5'b00011: begin d.fp_op = FP_DIV; d.fp_use_rm = 1'b1; end
                        5'b01011: begin
                            d.fp_op     = FP_SQRT;
                            d.fp_use_rm = 1'b1;
                            if (insn[24:20] != 5'd0) d.legal = 1'b0;
                        end
                        5'b00100: begin
                            d.fp_op = FP_SGNJ;
                            if (funct3 > 3'b010) d.legal = 1'b0;
                        end
                        5'b00101: begin
                            // FMIN, FMAX; Zfa's FMINM, FMAXM
                            d.fp_op = FP_MINMAX;
                            if (funct3 > 3'b011) d.legal = 1'b0;
                        end
                        5'b01000: begin
                            d.fp_use_rm = 1'b1;
                            if (insn[24:21] == 4'b0010) begin
                                // Zfa's FROUND (rs2 4) and FROUNDNX (5)
                                d.fp_op = FP_ROUND;
                            end else begin
                                // FCVT between formats: fmt the destination,
                                // rs2 the source (Zfhmin's H either side)
                                d.fp_op = FP_F2F;
                                d.legal = insn[26:25] != 2'b11 && insn[24:22] == 3'b0
                                       && insn[21:20] != 2'b11 && insn[21:20] != insn[26:25];
                            end
                        end
                        5'b10100: begin
                            // FLE, FLT, FEQ; Zfa's FLEQ, FLTQ
                            d.fp_op = FP_CMP;
                            d.fp_wf = 1'b0;
                            if (funct3 == 3'b011 || funct3 > 3'b101) d.legal = 1'b0;
                        end
                        5'b11000: begin
                            d.fp_op     = FP_F2I;
                            d.fp_wf     = 1'b0;
                            d.fp_use_rm = 1'b1;
                            if (insn[24:20] == 5'b01000 && insn[26:25] == 2'b01 && funct3 == 3'b001) begin
                                // Zfa's FCVTMOD.W.D: its rm is fixed (RTZ)
                                d.fp_op     = FP_CVTMOD;
                                d.fp_use_rm = 1'b0;
                            end else if (insn[24:22] != 3'b0) d.legal = 1'b0;
                        end
                        5'b11010: begin
                            d.fp_op     = FP_I2F;
                            d.fp_xs1    = 1'b1;
                            d.fp_use_rm = 1'b1;
                            if (insn[24:22] != 3'b0) d.legal = 1'b0;
                        end
                        5'b11100: begin
                            // FMV.X.H/W/D and FCLASS: neither writes an f
                            // register or fflags, so FS stays as it is.
                            d.fp_op    = funct3[0] ? FP_CLASS : FP_MV_XF;
                            d.fp_wf    = 1'b0;
                            d.fp_dirty = 1'b0;
                            d.legal    = (sd || (insn[26:25] == FMT_H && funct3 == 3'b000))
                                      && insn[24:20] == 5'd0 && funct3 <= 3'b001;
                        end
                        5'b11110: begin
                            if (insn[24:20] == 5'd1) begin
                                // Zfa's FLI: the constant indexed by rs1
                                d.fp_op = FP_FLI;
                                d.legal = sd && funct3 == 3'b000;
                            end else begin
                                // FMV.H/W/D.X
                                d.fp_op  = FP_MV_FX;
                                d.fp_xs1 = 1'b1;
                                d.legal  = insn[26:25] != 2'b11 && insn[24:20] == 5'd0 && funct3 == 3'b000;
                            end
                        end
                        default: d.legal = 1'b0;
                    endcase
                end
                OP_MISC_MEM: begin
                    // FENCE (funct3 0) and FENCE.I (1); their other fields
                    // are reserved for future use and ignored, as Spike does.
                    d.legal = funct3 == 3'b000 || funct3 == 3'b001;
                    d.kind  = K_FENCE;
                    // The CBOs (funct3 2): CBO.INVAL, CLEAN, FLUSH, ZERO
                    // (insn[24:20] 0, 1, 2, 4) on the block holding x[rs1].
                    if (funct3 == 3'b010) begin
                        d.kind  = K_CBO;
                        d.imm   = '0;
                        d.legal = insn[31:25] == '0 && insn[11:7] == '0
                               && (insn[24:20] <= 5'd2 || insn[24:20] == 5'd4);
                    end
                end
                OP_SYSTEM: begin
                    if (funct3 == 3'b000) begin
                        // The whole word is the encoding: rd and rs1 are zero.
                        case (insn)
                            32'h00000073: begin d.legal = 1'b1; d.kind = K_ECALL;  end
                            32'h00100073: begin d.legal = 1'b1; d.kind = K_EBREAK; end
                            32'h30200073: begin d.legal = 1'b1; d.kind = K_MRET;   end
                            32'h10200073: begin d.legal = 1'b1; d.kind = K_SRET;   end
                            32'h10500073: begin d.legal = 1'b1; d.kind = K_WFI;    end
                            // Zawrs: with one hart, waiting has nothing to wait for.
                            32'h00d00073: begin d.legal = 1'b1; d.kind = K_WRS;    end
                            32'h01d00073: begin d.legal = 1'b1; d.kind = K_FENCE;  end
                            // Svinval's fences around SINVAL.VMA: with one
                            // hart and SINVAL.VMA emptying the TLBs at
                            // once, there is nothing to order.
                            32'h18000073, 32'h18100073:
                                          begin d.legal = 1'b1; d.kind = K_SFENCE_INVAL; end
                            default:
                                // SFENCE.VMA and Svinval's SINVAL.VMA: any
                                // rs1 and rs2, rd zero.
                                if ((insn[31:25] == 7'b0001001 || insn[31:25] == 7'b0001011)
                                    && insn[11:7] == 5'd0) begin
                                    d.legal = 1'b1;
                                    d.kind  = K_SFENCE_VMA;
                                end else if ((insn[31:25] == 7'b0010001 || insn[31:25] == 7'b0010011
                                              || insn[31:25] == 7'b0110001 || insn[31:25] == 7'b0110011)
                                             && insn[11:7] == 5'd0) begin
                                    // H: HFENCE.VVMA, HINVAL.VVMA, HFENCE.GVMA and
                                    // HINVAL.GVMA (insn[30] the G-stage's).
                                    d.legal = 1'b1;
                                    d.kind  = K_HFENCE;
                                end else begin
                                    d.legal = 1'b0;
                                end
                        endcase
                    end else if (funct3 == 3'b100) begin
                        // Zimt carves settag out of MOP.RR.0 and gentag/addtag/checktag
                        // out of MOP.RR.1 (all with insn[24] == 0); remaining Zimop
                        // MOP.R.n / MOP.RR.n write rd = 0.
                        if (insn[31:25] == 7'b1000001 && insn[11:7] == 5'd0 && !insn[24]) begin
                            d.legal = 1'b1;
                            d.kind  = K_SETTAG;
                            d.imm   = '0;
                        end else if (insn[31:25] == 7'b1000011 && !insn[24]) begin
                            d.legal = 1'b1;
                            d.imm   = '0;
                            if (insn[11:7] == 5'd0)
                                d.kind = K_CHECKTAG;
                            else if (insn[23:20] == 4'd0 && insn[19:15] == 5'd0)
                                d.kind = K_GENTAG;
                            else if (insn[23:20] != 4'd0)
                                d.kind = K_ADDTAG;
                            else
                                d.kind = K_LUI;
                        end else if (insn[31] && insn[29:28] == 2'b00 && (insn[25] || insn[24:22] == 3'b111)) begin
                            d.legal = 1'b1;
                            d.kind  = K_LUI;
                            d.imm   = '0;
                        end else if (insn[31:28] == 4'b0110) begin
                            // H's loads and stores as the guest: insn[26:25] the
                            // size, insn[25] set for a store (HSV, rd zero,
                            // rs2 the data); HLV's rs2 is 0 (signed), 1
                            // (unsigned) or, for HLVX.HU and HLVX.WU, 3. No
                            // offset. funct3 becomes the load's or store's own.
                            d.imm = '0;
                            d.hyp = 1'b1;
                            if (insn[25]) begin
                                d.legal  = insn[11:7] == 5'd0;
                                d.kind   = K_STORE;
                                d.funct3 = {1'b0, insn[27:26]};
                            end else begin
                                d.kind   = K_LOAD;
                                d.funct3 = {insn[20], insn[27:26]};
                                d.hlvx   = insn[21];
                                d.legal  = insn[24:20] == 5'd0 || (insn[24:20] == 5'd1 && insn[27:26] != 2'd3)
                                        || (insn[24:20] == 5'd3 && (insn[27:26] == 2'd1 || insn[27:26] == 2'd2));
                            end
                        end
                    end else begin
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
