// Shared encodings for the core: opcodes, the decoded-instruction record the
// decoder hands the datapath, CSR addresses and trap causes.

package core_pkg;

    // Major opcodes (insn[6:0]).
    localparam logic [6:0] OP_LOAD     = 7'b0000011;
    localparam logic [6:0] OP_MISC_MEM = 7'b0001111;
    localparam logic [6:0] OP_IMM      = 7'b0010011;
    localparam logic [6:0] OP_AUIPC    = 7'b0010111;
    localparam logic [6:0] OP_IMM_32   = 7'b0011011;
    localparam logic [6:0] OP_STORE    = 7'b0100011;
    localparam logic [6:0] OP_OP       = 7'b0110011;
    localparam logic [6:0] OP_LUI      = 7'b0110111;
    localparam logic [6:0] OP_OP_32    = 7'b0111011;
    localparam logic [6:0] OP_BRANCH   = 7'b1100011;
    localparam logic [6:0] OP_JALR     = 7'b1100111;
    localparam logic [6:0] OP_JAL      = 7'b1101111;
    localparam logic [6:0] OP_SYSTEM   = 7'b1110011;

    // Privilege levels.
    localparam logic [1:0] PRIV_U = 2'd0;
    localparam logic [1:0] PRIV_M = 2'd3;

    // Exception causes (mcause with the interrupt bit clear).
    localparam logic [63:0] CAUSE_FETCH_MISALIGNED = 64'd0;
    localparam logic [63:0] CAUSE_FETCH_ACCESS     = 64'd1;
    localparam logic [63:0] CAUSE_ILLEGAL          = 64'd2;
    localparam logic [63:0] CAUSE_BREAKPOINT       = 64'd3;
    localparam logic [63:0] CAUSE_LOAD_ACCESS      = 64'd5;
    localparam logic [63:0] CAUSE_STORE_ACCESS     = 64'd7;
    localparam logic [63:0] CAUSE_ECALL_U          = 64'd8;
    localparam logic [63:0] CAUSE_ECALL_M          = 64'd11;

    // CSR addresses.
    localparam logic [11:0] CSR_MSTATUS    = 12'h300;
    localparam logic [11:0] CSR_MISA       = 12'h301;
    localparam logic [11:0] CSR_MIE        = 12'h304;
    localparam logic [11:0] CSR_MTVEC      = 12'h305;
    localparam logic [11:0] CSR_MSCRATCH   = 12'h340;
    localparam logic [11:0] CSR_MEPC       = 12'h341;
    localparam logic [11:0] CSR_MCAUSE     = 12'h342;
    localparam logic [11:0] CSR_MTVAL      = 12'h343;
    localparam logic [11:0] CSR_MIP        = 12'h344;
    localparam logic [11:0] CSR_MVENDORID  = 12'hF11;
    localparam logic [11:0] CSR_MARCHID    = 12'hF12;
    localparam logic [11:0] CSR_MIMPID     = 12'hF13;
    localparam logic [11:0] CSR_MHARTID    = 12'hF14;
    localparam logic [11:0] CSR_MCONFIGPTR = 12'hF15;

    // What the ALU computes. The W forms (ADDW and friends) are the same
    // operations with a 32-bit result sign-extended, selected by `word`.
    typedef enum logic [3:0] {
        ALU_ADD, ALU_SUB, ALU_SLL, ALU_SLT, ALU_SLTU,
        ALU_XOR, ALU_SRL, ALU_SRA, ALU_OR, ALU_AND
    } alu_op_t;

    // What an instruction does, beyond its ALU operation.
    typedef enum logic [3:0] {
        K_ALU,      // rd = alu(rs1, rs2 or imm)
        K_LUI,      // rd = imm
        K_AUIPC,    // rd = pc + imm
        K_JAL,      // rd = pc + 4, pc = pc + imm
        K_JALR,     // rd = pc + 4, pc = (rs1 + imm) & ~1
        K_BRANCH,   // pc = cond ? pc + imm : pc + 4
        K_LOAD,
        K_STORE,
        K_FENCE,    // FENCE and FENCE.I: nothing to order, with no caches
        K_CSR,
        K_ECALL,
        K_EBREAK,
        K_MRET,
        K_WFI       // a NOP until there are interrupts to wait for
    } kind_t;

    typedef enum logic [1:0] { CSR_RW, CSR_RS, CSR_RC } csr_op_t;

    typedef struct packed {
        logic        legal;     // a defined RV64I/Zicsr/Zifencei encoding
        kind_t       kind;
        alu_op_t     alu_op;
        logic        word;      // a W instruction: 32-bit result, sign-extended
        logic        use_imm;   // the ALU's second operand is imm, not rs2
        logic [4:0]  rd;
        logic [4:0]  rs1;
        logic [4:0]  rs2;
        logic [63:0] imm;
        logic [2:0]  funct3;    // branch condition, load/store width and sign
        csr_op_t     csr_op;
        logic        csr_imm;   // CSRR*I: the operand is the rs1 field, zero-extended
        logic [11:0] csr_addr;
    } decoded_t;

endpackage
