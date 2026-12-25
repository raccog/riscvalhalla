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
  localparam logic [6:0] OP_LOAD_FP   = 7'b0000111;
  localparam logic [6:0] OP_STORE_FP  = 7'b0100111;
  localparam logic [6:0] OP_FP        = 7'b1010011;
  localparam logic [6:0] OP_MADD      = 7'b1000011;
  localparam logic [6:0] OP_MSUB      = 7'b1000111;
  localparam logic [6:0] OP_NMSUB     = 7'b1001011;
  localparam logic [6:0] OP_NMADD     = 7'b1001111;

  // What the pipeline has to do with an instruction. Anything that only needs
  // the ALU and a register write is UNIT_ALU.
  typedef enum logic [4:0] {
    UNIT_ALU,
    UNIT_BITS,
    UNIT_BRANCH,
    UNIT_JAL,
    UNIT_JALR,
    UNIT_LOAD,
    UNIT_STORE,
    UNIT_MUL,
    UNIT_DIV,
    UNIT_FP,
    UNIT_LR,
    UNIT_SC,
    UNIT_AMO,
    UNIT_CBO,       // CBO.CLEAN, CBO.FLUSH and CBO.INVAL
    UNIT_CBO_ZERO,
    UNIT_SETTAG,    // Zimt's, which are the other only while tagging is on
    UNIT_CHECKTAG,
    UNIT_GENTAG,
    UNIT_CSR,
    UNIT_ECALL,
    UNIT_EBREAK,
    UNIT_MRET,
    UNIT_SRET,
    UNIT_SFENCE,
    UNIT_SFENCE_ORDER,  // SFENCE.W.INVAL and SFENCE.INVAL.IR
    UNIT_FENCE_I,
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
    ALU_AND,
    ALU_ROL,
    ALU_ROR
  } alu_op_t;

  typedef enum logic [4:0] {
    BITS_CLZ,
    BITS_CTZ,
    BITS_CPOP,
    BITS_MIN,
    BITS_MINU,
    BITS_MAX,
    BITS_MAXU,
    BITS_ORC_B,
    BITS_REV8,
    BITS_SEXT_B,
    BITS_SEXT_H,
    BITS_SET,
    BITS_CLR,
    BITS_INV,
    BITS_EXT,
    BITS_ZERO_EQZ,  // czero.eqz: zero if the condition is
    BITS_ZERO_NEZ
  } bits_op_t;

  typedef enum logic [1:0] {
    A_RS1,
    A_PC,
    A_ZERO
  } alu_a_t;

  typedef enum logic [4:0] {
    FP_ADD,
    FP_MUL,
    FP_FMA,
    FP_DIV,
    FP_SQRT,
    FP_CONVERT,   // between single and double
    FP_FROM_INT,
    FP_TO_INT,
    FP_SIGN,      // the operations below round nothing
    FP_MINMAX,
    FP_COMPARE,
    FP_CLASS,
    FP_TO_X,
    FP_FROM_X,
    FP_LOAD_IMM,
    FP_ROUND,     // to an integer in the same format; this and the rest are in fpu_misc.sv
    FP_TO_HALF,
    FP_FROM_HALF,
    FP_MOD_INT    // FCVTMOD.W.D
  } fpu_op_t;

  typedef struct packed {
    fpu_op_t    op;
    logic       dbl;      // the result is a double, or the operand if the result is an
                          // integer or in half precision
    logic [1:0] variant;  // funct3 of FP_SIGN, FP_MINMAX and FP_COMPARE; the integer type,
                          // W, WU, L or LU; what to negate, the product and the addend;
                          // for FP_TO_X and FP_FROM_X, 1 in half precision; for FP_ROUND,
                          // 1 to report inexact results
    logic [2:0] rm;       // never dynamic; for FP_COMPARE, 4 or more if it is quiet
  } fpu_ctrl_t;

  localparam logic [2:0] RM_RNE = 3'd0, RM_RDN = 3'd2, RM_RUP = 3'd3, RM_RMM = 3'd4;

  // Whether to round a magnitude up, by its last bit, the one after, and whether
  // there is anything below that.
  function automatic logic rounds_up(logic [2:0] rm, logic sign, logic last, logic guard,
                                     logic sticky);
    unique case (rm)
      RM_RNE:  return guard && (last || sticky);
      RM_RDN:  return sign && (guard || sticky);
      RM_RUP:  return !sign && (guard || sticky);
      RM_RMM:  return guard;
      default: return 1'b0;
    endcase
  endfunction

  typedef struct packed {
    unit_t       unit;
    alu_op_t     alu_op;
    bits_op_t    bits_op;
    logic        word;     // 32-bit operation with a sign-extended result
    logic        a_word;   // as the ALU's inputs of the same names
    logic [1:0]  a_shift;
    logic        b_invert;
    alu_a_t      a_sel;
    logic        b_imm;
    logic        rs1_re;   // reads the register, and so may have to wait for it
    logic        rs2_re;
    logic        rd_we;
    logic [2:0]  frs_re;   // the same for the floating-point registers
    logic        frd_we;
    fpu_ctrl_t   fpu;
    logic        serial;   // nothing younger may leave decode until it is done
    logic [63:0] imm;
  } ctrl_t;

  // A leaf page-table entry, as the TLBs keep it. MTAG and whether the memory is I/O are
  // for Zimt alone.
  typedef struct packed {
    logic d, u, x, w, r;
  } permissions_t;

  typedef struct packed {
    logic [1:0]   level;  // 0 for a 4 KiB page, 1 for 2 MiB, 2 for 1 GiB
    logic [43:0]  ppn;
    permissions_t may;
    logic         mtag;
    logic         io;
  } leaf_t;

  typedef struct packed {
    logic [15:0] asid;
    logic        g;
    logic [26:0] vpn;
    leaf_t       leaf;
  } tlb_entry_t;

  function automatic logic permits(permissions_t may, access_t access, priv_t priv, logic sum,
                                   logic mxr);
    logic permitted;
    unique case (access)
      ACCESS_FETCH: permitted = may.x;
      ACCESS_LOAD:  permitted = may.r || (mxr && may.x);
      default:      permitted = may.w && may.d;
    endcase
    if (priv == PRIV_U) return permitted && may.u;
    return permitted && (!may.u || (sum && access != ACCESS_FETCH));
  endfunction

  // How control leaves an instruction, for the branch predictor. The calling convention
  // has x1 or x5 for the return address.
  typedef enum logic [1:0] {
    FLOW_BRANCH,
    FLOW_JUMP,
    FLOW_CALL,
    FLOW_RETURN
  } flow_t;

  localparam int COUNT_BITS = 11;       // 2048 counters
  localparam int HISTORY = 8;           // branches
  localparam int RETURNS = 8;           // return addresses
  localparam int RETURN_BITS = $clog2(RETURNS);

  // What the predictor had seen before it came to a doubleword.
  typedef struct packed {
    logic [HISTORY-1:0]     history;    // which branches were taken, the last in bit 0
    logic [RETURN_BITS-1:0] return_top; // where the last return address is
  } past_t;

  // What the branch predictor said about an instruction.
  typedef struct packed {
    logic                  hit;     // it is the branch or jump of an entry
    logic                  taken;
    logic [63:0]           target;
    logic [COUNT_BITS-1:0] index;   // of the counter for a branch in its doubleword
    logic [1:0]            count;
    past_t                 past;
  } prediction_t;

  // What a request on the core's data bus is part of, where that matters to a
  // cache that has others beside it.
  typedef enum logic [1:0] {
    DMEM_PLAIN,
    DMEM_LR,     // a read that makes a reservation
    DMEM_SC,     // a write that needs it; one of no bytes only gives it up
    DMEM_AMO     // a read and then a write, with nothing of anyone's between them
  } dmem_op_t;

  // The caches. Lines are 64 bytes and ways 4 KiB, so that a cache can look itself
  // up with address bits that translation does not change.
  localparam int LINE_WORDS = 8;
  localparam int CACHE_SETS = 64;

  typedef enum logic [1:0] {
    LINE_INVALID,
    LINE_SHARED,
    LINE_EXCLUSIVE,  // in no other data cache, and the same as memory
    LINE_MODIFIED    // in no other data cache, and newer than memory
  } line_state_t;

  // The transactions of the interconnect.
  typedef enum logic [2:0] {
    BUS_FETCH,    // read a line for an instruction cache, which nobody tracks
    BUS_READ,     // read a line to share it, or have it alone if nobody else does
    BUS_WRITE,    // read a line to write to it
    BUS_UPGRADE,  // write to a line that is here in the shared state
    BUS_IO        // one access that no cache may answer
  } bus_op_t;

  // RAM is in the 2 GiB from here. Elsewhere there may be devices.
  localparam logic [63:31] CACHEABLE = 33'd1;

  // For BUS_IO `addr` is a doubleword's, and `be` its bytes. Otherwise `addr` is
  // in the line wanted, and if `evict` is set the sender has to get rid of the
  // modified line `victim` to make room.
  typedef struct packed {
    bus_op_t      op;
    logic [63:3]  addr;
    logic         we;
    logic [7:0]   be;
    logic [63:0]  wdata;
    logic         evict;
    logic [30:6]  victim;
  } bus_req_t;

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
  localparam logic [5:0] EXC_SOFTWARE_CHECK   = 6'd18;

  // What a software-check exception for a wrong tag has in xtval.
  localparam logic [63:0] TAG_MISMATCH = 64'd4;

  // What a debugger can have the core stop at (Sdtrig): an instruction at `address`, or a
  // load or store there, in the modes given.
  localparam int TRIGGERS = 2;
  typedef struct packed {
    logic        m, s, u;
    logic        execute, store, load;
    logic [63:0] address;
  } trigger_t;

  // Why the core has halted, for dcsr.
  localparam logic [2:0] HALT_EBREAK = 3'd1;
  localparam logic [2:0] HALT_TRIGGER = 3'd2;
  localparam logic [2:0] HALT_STEP = 3'd4;

  // Where a debugger's programs begin; see debug_module.sv.
  localparam logic [63:0] DEBUG_PROGRAM = 64'hffff_ffff_ffff_f838;

  // Interrupt bit positions in mip and mie, which are also their cause codes.
  localparam int IRQ_SSI = 1;
  localparam int IRQ_MSI = 3;
  localparam int IRQ_STI = 5;
  localparam int IRQ_MTI = 7;
  localparam int IRQ_SEI = 9;
  localparam int IRQ_LCOFI = 13;
  localparam int IRQ_MEI = 11;

  localparam logic [11:0] CSR_FFLAGS        = 12'h001;
  localparam logic [11:0] CSR_FRM           = 12'h002;
  localparam logic [11:0] CSR_FCSR          = 12'h003;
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
  localparam logic [11:0] CSR_STIMECMP      = 12'h14d;
  localparam logic [11:0] CSR_SCOUNTOVF     = 12'hda0;
  localparam logic [11:0] CSR_MHPMEVENT3    = 12'h323;
  localparam logic [11:0] CSR_MHPMCOUNTER3  = 12'hb03;
  localparam logic [11:0] CSR_HPMCOUNTER3   = 12'hc03;
  localparam logic [11:0] CSR_SSCRATCH      = 12'h140;
  localparam logic [11:0] CSR_SEPC          = 12'h141;
  localparam logic [11:0] CSR_SCAUSE        = 12'h142;
  localparam logic [11:0] CSR_STVAL         = 12'h143;
  localparam logic [11:0] CSR_SIP           = 12'h144;
  localparam logic [11:0] CSR_SATP          = 12'h180;
  // Zimt's have no numbers yet, so these are custom ones; see src/csr.rs.
  localparam logic [11:0] CSR_SVITTU           = 12'h5c0;
  localparam logic [11:0] CSR_SENVMTAGEXCLUDE0 = 12'h5c1;
  localparam logic [11:0] CSR_SENVMTAGEXCLUDE1 = 12'h5c2;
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
  localparam logic [11:0] CSR_TSELECT       = 12'h7a0;
  localparam logic [11:0] CSR_TDATA1        = 12'h7a1;
  localparam logic [11:0] CSR_TDATA2        = 12'h7a2;
  localparam logic [11:0] CSR_TINFO         = 12'h7a4;
  localparam logic [11:0] CSR_DCSR          = 12'h7b0;
  localparam logic [11:0] CSR_DPC           = 12'h7b1;
  localparam logic [11:0] CSR_MCYCLE        = 12'hb00;
  localparam logic [11:0] CSR_MINSTRET      = 12'hb02;

  /* verilator lint_off UNUSEDSIGNAL */  // each has a bit that says nothing new
  // Which of four ways to give up: about the least recently used, from three bits that
  // are a tree. Bit 0 is set if that is in ways 2 and 3, bit 1 if it is way 1 rather
  // than 0, and bit 2 if it is way 3 rather than 2. Any value is a valid state.
  function automatic logic [1:0] plru_victim(logic [2:0] tree);
    return tree[0] ? {1'b1, tree[2]} : {1'b0, tree[1]};
  endfunction

  function automatic logic [2:0] plru_touch(logic [2:0] tree, logic [1:0] way);
    return way[1] ? {!way[0], tree[1], 1'b0} : {tree[2], !way[0], 1'b1};
  endfunction

  function automatic logic [1:0] onehot4_index(logic [3:0] onehot);
    return {onehot[3] | onehot[2], onehot[3] | onehot[1]};
  endfunction
  /* verilator lint_on UNUSEDSIGNAL */

endpackage
