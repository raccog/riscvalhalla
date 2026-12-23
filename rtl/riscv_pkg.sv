// Types and encodings shared by the core's modules.
package riscv_pkg;

  typedef enum logic [1:0] {
    PRIV_U = 2'b00,
    PRIV_S = 2'b01,
    PRIV_M = 2'b11
  } priv_t;

  typedef enum logic [1:0] {
    ACCESS_FETCH,
    ACCESS_LOAD,
    ACCESS_STORE  // and AMOs, even for their read
  } access_t;

  localparam logic [6:0] OP_LUI       = 7'b0110111;
  localparam logic [6:0] OP_AUIPC     = 7'b0010111;
  localparam logic [6:0] OP_JAL       = 7'b1101111;
  localparam logic [6:0] OP_JALR      = 7'b1100111;
  localparam logic [6:0] OP_BRANCH    = 7'b1100011;
  localparam logic [6:0] OP_LOAD      = 7'b0000011;
  localparam logic [6:0] OP_STORE     = 7'b0100011;
  localparam logic [6:0] OP_IMM       = 7'b0010011;
  localparam logic [6:0] OP_IMM_32    = 7'b0011011;
  localparam logic [6:0] OP_AMO       = 7'b0101111;
  localparam logic [6:0] OP_REG       = 7'b0110011;
  localparam logic [6:0] OP_REG_32    = 7'b0111011;
  localparam logic [6:0] OP_MISC_MEM  = 7'b0001111;
  localparam logic [6:0] OP_SYSTEM    = 7'b1110011;

  // What the core's state machine has to do with an instruction. Anything that
  // only needs the ALU and a register write is UNIT_ALU.
  typedef enum logic [4:0] {
    UNIT_ALU,
    UNIT_BRANCH,
    UNIT_JAL,
    UNIT_JALR,
    UNIT_LOAD,
    UNIT_STORE,
    UNIT_MULDIV,
    UNIT_LR,
    UNIT_SC,
    UNIT_AMO,
    UNIT_CSR,
    UNIT_ECALL,
    UNIT_EBREAK,
    UNIT_MRET,
    UNIT_SRET,
    UNIT_SFENCE,
    UNIT_WFI,
    UNIT_ILLEGAL
  } unit_t;

  typedef enum logic [3:0] {
    ALU_ADD,
    ALU_SUB,
    ALU_SLL,
    ALU_SLT,
    ALU_SLTU,
    ALU_XOR,
    ALU_SRL,
    ALU_SRA,
    ALU_OR,
    ALU_AND
  } alu_op_t;

  typedef enum logic [1:0] {
    A_RS1,
    A_PC,
    A_ZERO
  } alu_a_t;

  typedef struct packed {
    unit_t       unit;
    alu_op_t     alu_op;
    logic        word;     // 32-bit operation with a sign-extended result
    alu_a_t      a_sel;
    logic        b_imm;
    logic        rd_we;
    logic [63:0] imm;
  } ctrl_t;

  // Exception codes (mcause with the interrupt bit clear).
  localparam logic [5:0] EXC_INSTR_ACCESS     = 6'd1;
  localparam logic [5:0] EXC_ILLEGAL          = 6'd2;
  localparam logic [5:0] EXC_BREAKPOINT       = 6'd3;
  localparam logic [5:0] EXC_LOAD_MISALIGNED  = 6'd4;
  localparam logic [5:0] EXC_LOAD_ACCESS      = 6'd5;
  localparam logic [5:0] EXC_STORE_MISALIGNED = 6'd6;
  localparam logic [5:0] EXC_STORE_ACCESS     = 6'd7;
  localparam logic [5:0] EXC_ECALL_U          = 6'd8;
  localparam logic [5:0] EXC_INSTR_PAGE       = 6'd12;
  localparam logic [5:0] EXC_LOAD_PAGE        = 6'd13;
  localparam logic [5:0] EXC_STORE_PAGE       = 6'd15;

  // Interrupt bit positions in mip and mie, which are also their cause codes.
  localparam int IRQ_SSI = 1;
  localparam int IRQ_MSI = 3;
  localparam int IRQ_STI = 5;
  localparam int IRQ_MTI = 7;
  localparam int IRQ_SEI = 9;
  localparam int IRQ_MEI = 11;

  localparam logic [11:0] CSR_CYCLE         = 12'hc00;
  localparam logic [11:0] CSR_TIME          = 12'hc01;
  localparam logic [11:0] CSR_INSTRET       = 12'hc02;
  localparam logic [11:0] CSR_MVENDORID     = 12'hf11;
  localparam logic [11:0] CSR_MARCHID       = 12'hf12;
  localparam logic [11:0] CSR_MIMPID        = 12'hf13;
  localparam logic [11:0] CSR_MHARTID       = 12'hf14;
  localparam logic [11:0] CSR_MCONFIGPTR    = 12'hf15;
  localparam logic [11:0] CSR_SSTATUS       = 12'h100;
  localparam logic [11:0] CSR_SIE           = 12'h104;
  localparam logic [11:0] CSR_STVEC         = 12'h105;
  localparam logic [11:0] CSR_SCOUNTEREN    = 12'h106;
  localparam logic [11:0] CSR_SENVCFG       = 12'h10a;
  localparam logic [11:0] CSR_SSCRATCH      = 12'h140;
  localparam logic [11:0] CSR_SEPC          = 12'h141;
  localparam logic [11:0] CSR_SCAUSE        = 12'h142;
  localparam logic [11:0] CSR_STVAL         = 12'h143;
  localparam logic [11:0] CSR_SIP           = 12'h144;
  localparam logic [11:0] CSR_SATP          = 12'h180;
  localparam logic [11:0] CSR_MSTATUS       = 12'h300;
  localparam logic [11:0] CSR_MISA          = 12'h301;
  localparam logic [11:0] CSR_MEDELEG       = 12'h302;
  localparam logic [11:0] CSR_MIDELEG       = 12'h303;
  localparam logic [11:0] CSR_MIE           = 12'h304;
  localparam logic [11:0] CSR_MTVEC         = 12'h305;
  localparam logic [11:0] CSR_MCOUNTEREN    = 12'h306;
  localparam logic [11:0] CSR_MENVCFG       = 12'h30a;
  localparam logic [11:0] CSR_MCOUNTINHIBIT = 12'h320;
  localparam logic [11:0] CSR_MSCRATCH      = 12'h340;
  localparam logic [11:0] CSR_MEPC          = 12'h341;
  localparam logic [11:0] CSR_MCAUSE        = 12'h342;
  localparam logic [11:0] CSR_MTVAL         = 12'h343;
  localparam logic [11:0] CSR_MIP           = 12'h344;
  localparam logic [11:0] CSR_MCYCLE        = 12'hb00;
  localparam logic [11:0] CSR_MINSTRET      = 12'hb02;

endpackage
