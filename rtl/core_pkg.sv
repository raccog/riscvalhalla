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
    localparam logic [6:0] OP_AMO      = 7'b0101111;
    localparam logic [6:0] OP_OP       = 7'b0110011;
    localparam logic [6:0] OP_LUI      = 7'b0110111;
    localparam logic [6:0] OP_OP_32    = 7'b0111011;
    localparam logic [6:0] OP_BRANCH   = 7'b1100011;
    localparam logic [6:0] OP_JALR     = 7'b1100111;
    localparam logic [6:0] OP_JAL      = 7'b1101111;
    localparam logic [6:0] OP_SYSTEM   = 7'b1110011;
    // F and D
    localparam logic [6:0] OP_LOAD_FP  = 7'b0000111;
    localparam logic [6:0] OP_STORE_FP = 7'b0100111;
    localparam logic [6:0] OP_MADD     = 7'b1000011;
    localparam logic [6:0] OP_MSUB     = 7'b1000111;
    localparam logic [6:0] OP_NMSUB    = 7'b1001011;
    localparam logic [6:0] OP_NMADD    = 7'b1001111;
    localparam logic [6:0] OP_FP       = 7'b1010011;
    // V: arithmetic and vset (its loads and stores share LOAD-FP and STORE-FP)
    localparam logic [6:0] OP_V        = 7'b1010111;

    // Physical memory attributes: the platform's map (src/platform.h, as
    // QEMU's virt board) puts RAM from here up and devices below, so this
    // is where LR and SC may reserve. (A device has no reservation to keep.)
    localparam logic [63:0] MEM_BASE = 64'h8000_0000;

    // Privilege levels.
    localparam logic [1:0] PRIV_U = 2'd0;
    localparam logic [1:0] PRIV_S = 2'd1;
    localparam logic [1:0] PRIV_M = 2'd3;

    // Exception causes (mcause with the interrupt bit clear).
    // 0, instruction address misaligned, cannot happen with C (IALIGN 16).
    localparam logic [63:0] CAUSE_FETCH_ACCESS     = 64'd1;
    localparam logic [63:0] CAUSE_ILLEGAL          = 64'd2;
    localparam logic [63:0] CAUSE_BREAKPOINT       = 64'd3;
    localparam logic [63:0] CAUSE_LOAD_MISALIGNED  = 64'd4;     // LR only (Zicclsm)
    localparam logic [63:0] CAUSE_LOAD_ACCESS      = 64'd5;
    localparam logic [63:0] CAUSE_STORE_MISALIGNED = 64'd6;     // SC and the AMOs only
    localparam logic [63:0] CAUSE_STORE_ACCESS     = 64'd7;
    localparam logic [63:0] CAUSE_ECALL_U          = 64'd8;
    localparam logic [63:0] CAUSE_ECALL_S          = 64'd9;
    localparam logic [63:0] CAUSE_ECALL_M          = 64'd11;
    localparam logic [63:0] CAUSE_FETCH_PAGE       = 64'd12;
    localparam logic [63:0] CAUSE_LOAD_PAGE        = 64'd13;
    localparam logic [63:0] CAUSE_STORE_PAGE       = 64'd15;
    // Zimt: Software Check exception (memory tag mismatch reports tval = 4).
    localparam logic [63:0] CAUSE_SOFTWARE_CHECK   = 64'd18;
    localparam logic [63:0] TVAL_MTAG              = 64'd4;
    // H's own: VS-mode's ECALL, the guest-page faults (a G-stage refusal)
    // and the virtual-instruction exception.
    localparam logic [63:0] CAUSE_ECALL_VS         = 64'd10;
    localparam logic [63:0] CAUSE_FETCH_GUEST      = 64'd20;
    localparam logic [63:0] CAUSE_LOAD_GUEST       = 64'd21;
    localparam logic [63:0] CAUSE_VIRTUAL          = 64'd22;
    localparam logic [63:0] CAUSE_STORE_GUEST      = 64'd23;

    // CSR addresses.
    localparam logic [11:0] CSR_FFLAGS     = 12'h001;
    localparam logic [11:0] CSR_FRM        = 12'h002;
    localparam logic [11:0] CSR_FCSR       = 12'h003;
    localparam logic [11:0] CSR_MSTATUS    = 12'h300;
    localparam logic [11:0] CSR_MISA       = 12'h301;
    localparam logic [11:0] CSR_MIE        = 12'h304;
    localparam logic [11:0] CSR_MTVEC      = 12'h305;
    localparam logic [11:0] CSR_MSCRATCH   = 12'h340;
    localparam logic [11:0] CSR_MEPC       = 12'h341;
    localparam logic [11:0] CSR_MCAUSE     = 12'h342;
    localparam logic [11:0] CSR_MTVAL      = 12'h343;
    localparam logic [11:0] CSR_MIP        = 12'h344;
    localparam logic [11:0] CSR_MEDELEG    = 12'h302;
    localparam logic [11:0] CSR_MIDELEG    = 12'h303;
    localparam logic [11:0] CSR_MENVCFG    = 12'h30A;
    localparam logic [11:0] CSR_SSTATUS    = 12'h100;
    localparam logic [11:0] CSR_SIE        = 12'h104;
    localparam logic [11:0] CSR_STVEC      = 12'h105;
    localparam logic [11:0] CSR_SCOUNTEREN = 12'h106;
    localparam logic [11:0] CSR_SENVCFG    = 12'h10A;
    localparam logic [11:0] CSR_SSCRATCH   = 12'h140;
    localparam logic [11:0] CSR_SEPC       = 12'h141;
    localparam logic [11:0] CSR_SCAUSE     = 12'h142;
    localparam logic [11:0] CSR_STVAL      = 12'h143;
    localparam logic [11:0] CSR_SIP        = 12'h144;
    localparam logic [11:0] CSR_SATP       = 12'h180;
    // Svatag / Smvatag / Zimt CSRs (provisional unallocated addresses,
    // matching src/rv64gc.h; mseccfg 0x747 is standard Smmpm/Zimt).
    localparam logic [11:0] CSR_SVITTU           = 12'h182;
    localparam logic [11:0] CSR_SVITTS           = 12'h183;
    localparam logic [11:0] CSR_SENVMTAGEXCLUDE0 = 12'h184;
    localparam logic [11:0] CSR_SENVMTAGEXCLUDE1 = 12'h185;
    localparam logic [11:0] CSR_VSVITTU          = 12'h282;
    localparam logic [11:0] CSR_VSVITTS          = 12'h283;
    localparam logic [11:0] CSR_MVITT            = 12'h382;
    localparam logic [11:0] CSR_HENVMTAGEXCLUDE0 = 12'h684;
    localparam logic [11:0] CSR_HENVMTAGEXCLUDE1 = 12'h685;
    localparam logic [11:0] CSR_MSECCFG          = 12'h747;
    localparam logic [11:0] CSR_MMTAGEXCLUDE0    = 12'h748;
    localparam logic [11:0] CSR_MMTAGEXCLUDE1    = 12'h749;
    localparam logic [11:0] CSR_MENVMTAGEXCLUDE0 = 12'h74A;
    localparam logic [11:0] CSR_MENVMTAGEXCLUDE1 = 12'h74B;
    // Implementation-defined VITT range in Bare/M-mode (matching src/rv64gc.h).
    localparam logic [63:0] BARE_VITT_LOWEST     = 64'h0000_0000_8000_0000;
    localparam logic [63:0] BARE_VITT_HIGHEST    = 64'h0000_0000_FFFF_FFFF;
    // H: the hypervisor's CSRs, the VS-mode stand-ins and M's two additions.
    localparam logic [11:0] CSR_HSTATUS    = 12'h600;
    localparam logic [11:0] CSR_HEDELEG    = 12'h602;
    localparam logic [11:0] CSR_HIDELEG    = 12'h603;
    localparam logic [11:0] CSR_HIE        = 12'h604;
    localparam logic [11:0] CSR_HTIMEDELTA = 12'h605;
    localparam logic [11:0] CSR_HCOUNTEREN = 12'h606;
    localparam logic [11:0] CSR_HGEIE      = 12'h607;
    localparam logic [11:0] CSR_HENVCFG    = 12'h60A;
    localparam logic [11:0] CSR_HSTATEEN0  = 12'h60C;
    localparam logic [11:0] CSR_HSTATEEN3  = 12'h60F;
    localparam logic [11:0] CSR_HTVAL      = 12'h643;
    localparam logic [11:0] CSR_HIP        = 12'h644;
    localparam logic [11:0] CSR_HVIP       = 12'h645;
    localparam logic [11:0] CSR_HTINST     = 12'h64A;
    localparam logic [11:0] CSR_HGATP      = 12'h680;
    localparam logic [11:0] CSR_HGEIP      = 12'hE12;
    localparam logic [11:0] CSR_VSSTATUS   = 12'h200;
    localparam logic [11:0] CSR_VSIE       = 12'h204;
    localparam logic [11:0] CSR_VSTVEC     = 12'h205;
    localparam logic [11:0] CSR_VSSCRATCH  = 12'h240;
    localparam logic [11:0] CSR_VSEPC      = 12'h241;
    localparam logic [11:0] CSR_VSCAUSE    = 12'h242;
    localparam logic [11:0] CSR_VSTVAL     = 12'h243;
    localparam logic [11:0] CSR_VSIP       = 12'h244;
    localparam logic [11:0] CSR_VSTIMECMP  = 12'h24D;
    localparam logic [11:0] CSR_VSATP      = 12'h280;
    localparam logic [11:0] CSR_MTINST     = 12'h34A;
    localparam logic [11:0] CSR_MTVAL2     = 12'h34B;
    localparam logic [11:0] CSR_MVENDORID  = 12'hF11;
    localparam logic [11:0] CSR_MARCHID    = 12'hF12;
    localparam logic [11:0] CSR_MIMPID     = 12'hF13;
    localparam logic [11:0] CSR_MHARTID    = 12'hF14;
    localparam logic [11:0] CSR_MCONFIGPTR = 12'hF15;

    // What the ALU computes: RV64I's operations, then Zbb's, Zba's, Zbs's
    // and Zicond's. The W forms (ADDW, CLZW, RORW and the rest) are the same
    // operations on the low word with the 32-bit result sign-extended,
    // selected by `word`; the .UW forms of Zba zero-extend rs1's low word
    // first, selected by `uw`.
    typedef enum logic [5:0] {
        ALU_ADD, ALU_SUB, ALU_SLL, ALU_SLT, ALU_SLTU,
        ALU_XOR, ALU_SRL, ALU_SRA, ALU_OR, ALU_AND,
        // Zbb
        ALU_ANDN, ALU_ORN, ALU_XNOR,
        ALU_CLZ, ALU_CTZ, ALU_CPOP,
        ALU_MAX, ALU_MAXU, ALU_MIN, ALU_MINU,
        ALU_SEXTB, ALU_SEXTH, ALU_ZEXTH,
        ALU_ROL, ALU_ROR, ALU_ORCB, ALU_REV8,
        // Zba: rs1 shifted left by 1, 2 or 3, plus rs2
        ALU_SH1ADD, ALU_SH2ADD, ALU_SH3ADD,
        // Zbs: on the bit of rs1 that rs2 (or the immediate) names
        ALU_BCLR, ALU_BEXT, ALU_BINV, ALU_BSET,
        // Zicond: rs1, or zero when rs2 is (EQZ) or is not (NEZ) zero
        ALU_CZEQZ, ALU_CZNEZ
    } alu_op_t;

    // The M extension's operations, in funct3 order: the multiplier and
    // divider take funct3 as it stands.
    typedef enum logic [2:0] {
        MD_MUL, MD_MULH, MD_MULHSU, MD_MULHU, MD_DIV, MD_DIVU, MD_REM, MD_REMU
    } md_op_t;

    // What an instruction does, beyond its ALU operation.
    typedef enum logic [4:0] {
        K_ALU,      // rd = alu(rs1, rs2 or imm)
        K_LUI,      // rd = imm
        K_AUIPC,    // rd = pc + imm
        K_JAL,      // rd = pc + 4, pc = pc + imm
        K_JALR,     // rd = pc + 4, pc = (rs1 + imm) & ~1
        K_BRANCH,   // pc = cond ? pc + imm : pc + 4
        K_LOAD,
        K_STORE,
        K_FENCE,    // FENCE (nothing to order, with no caches) and FENCE.I (flushes the pipeline)
        K_CSR,
        K_ECALL,
        K_EBREAK,
        K_MRET,
        K_SRET,
        K_SFENCE_VMA,   // SFENCE.VMA, SINVAL.VMA: empty the TLBs
        K_SFENCE_INVAL, // SFENCE.W.INVAL, SFENCE.INVAL.IR (Svinval): only the privilege checks
        K_WFI,      // retires, then waits for an enabled interrupt
        K_MULDIV,   // M: in the multicycle unit, rd = its result
        K_LR,       // A: rd = the load, and take a reservation
        K_SC,       // A: store if the reservation holds; rd = 0 if it did, 1 if not
        K_AMO,      // A: rd = the load, then store amo_op(it, rs2)
        K_FPU,      // F, D: in the FPU (rtl/fpu.sv), rd (f or x) = its result
        K_CBO,      // Zicbom, Zicboz: rs2 (the selector) 0 INVAL, 1 CLEAN, 2 FLUSH, 4 ZERO
        K_WRS,      // Zawrs's WRS.NTO: a NOP, in every mode, whatever TW (WRS.STO is a FENCE)
        K_HFENCE,   // H: HFENCE.VVMA/GVMA, HINVAL.VVMA/GVMA (funct7[5] for G): empty the TLBs
        K_VEC,      // V: the vector unit (rtl/vpu.sv) runs it all in MEM, legality too
        K_GENTAG,   // Zimt: gentag rd (MOP.RR.1, rs1=0, imm4=0, rd!=0)
        K_ADDTAG,   // Zimt: addtag rd, rs1, #imm4 (MOP.RR.1, imm4!=0, rd!=0)
        K_SETTAG,   // Zimt: settag rs1, #chunk_count (MOP.RR.0, rd=0)
        K_CHECKTAG  // Zimt: checktag rs1, #chunk_count (MOP.RR.1, rd=0)
    } kind_t;

    // What the FPU does. FMA covers FMADD, FMSUB, FNMSUB and FNMADD (with
    // `fp_neg`); ADD covers FSUB too. F2I and I2F are the FCVTs between
    // float and integer, F2F those between S and D; MV_XF is FMV.X.W/D,
    // MV_FX FMV.W/D.X. Zfa adds FLI (a constant), ROUND (FROUND and
    // FROUNDNX) and CVTMOD (FCVTMOD.W.D); its FMINM/FMAXM and FLEQ/FLTQ
    // are MINMAX and CMP with funct3 bit 1 or 2 set.
    typedef enum logic [4:0] {
        FP_FMA, FP_ADD, FP_MUL, FP_DIV, FP_SQRT, FP_SGNJ, FP_MINMAX, FP_CMP,
        FP_F2I, FP_I2F, FP_F2F, FP_MV_XF, FP_MV_FX, FP_CLASS,
        FP_FLI, FP_ROUND, FP_CVTMOD
    } fpu_op_t;

    // Floating-point formats, as in the instructions' fmt field.
    localparam logic [1:0] FMT_S = 2'd0, FMT_D = 2'd1, FMT_H = 2'd2;

    // The AMOs, by funct5 (insn[31:27]).
    typedef enum logic [4:0] {
        AMO_ADD  = 5'b00000, AMO_SWAP = 5'b00001, AMO_XOR  = 5'b00100,
        AMO_OR   = 5'b01000, AMO_AND  = 5'b01100, AMO_MIN  = 5'b10000,
        AMO_MAX  = 5'b10100, AMO_MINU = 5'b11000, AMO_MAXU = 5'b11100
    } amo_op_t;

    typedef enum logic [1:0] { CSR_RW, CSR_RS, CSR_RC } csr_op_t;

    typedef struct packed {
        logic        legal;     // a defined encoding of an extension the core has
        kind_t       kind;
        alu_op_t     alu_op;
        logic        word;      // a W instruction: 32-bit result, sign-extended
        logic        uw;        // Zba's .UW: rs1's low word, zero-extended
        logic        use_imm;   // the ALU's second operand is imm, not rs2
        logic [4:0]  rd;
        logic [4:0]  rs1;
        logic [4:0]  rs2;
        logic [63:0] imm;
        logic [2:0]  funct3;    // branch condition, load/store width and sign
        amo_op_t     amo_op;
        csr_op_t     csr_op;
        logic        csr_imm;   // CSRR*I: the operand is the rs1 field, zero-extended
        logic [11:0] csr_addr;
        // F and D
        logic        fp;        // an F or D instruction: illegal while mstatus.FS is Off
        fpu_op_t     fp_op;
        logic [1:0]  fp_fmt;    // FMT_S, FMT_D or FMT_H; for F2F, the destination's
        logic [1:0]  fp_sfmt;   // F2F's source format
        logic        fp_use_rm; // rounds: the rm field (or frm) must be valid
        logic [1:0]  fp_neg;    // FMA: negate {the product, the addend}; ADD: {0, FSUB}
        logic [1:0]  fp_int;    // FCVT's integer: 0 W, 1 WU, 2 L, 3 LU
        logic        fp_wf;     // the result goes to f[rd] (else x[rd])
        logic        fp_xs1;    // the operand is x[rs1] (I2F, MV_FX), else f[rs1]
        logic        fp_dirty;  // retiring marks mstatus.FS Dirty, as Spike does
        logic [4:0]  rs3;
        // H: HLV, HLVX and HSV are a K_LOAD or K_STORE made as the guest
        // (V = 1, at hstatus.SPVP); HLVX reads with X in place of R.
        logic        hyp;
        logic        hlvx;
        // V: which scalar registers the vector unit reads (x[rs1], x[rs2],
        // f[rs1]) and writes (x[rd]: a vset, vmv.x.s, vcpop.m, vfirst.m;
        // f[rd]: vfmv.f.s), and whether it stores.
        logic        v_rx1, v_rx2, v_rf1, v_wx, v_wf, v_st;
    } decoded_t;

    // The vector unit's word path (rtl/vsimd.sv): what it does to a
    // doubleword of elements.
    typedef enum logic [5:0] {
        SW_NONE,
        SW_ADD, SW_SUB, SW_RSUB, SW_MINU, SW_MIN, SW_MAXU, SW_MAX, SW_AND, SW_OR, SW_XOR, SW_MERGE,
        SW_SEQ, SW_SNE, SW_SLTU, SW_SLT, SW_SLEU, SW_SLE, SW_SGTU, SW_SGT,
        SW_SADDU, SW_SADD, SW_SSUBU, SW_SSUB,
        SW_MANDN, SW_MAND, SW_MOR, SW_MXOR, SW_MORN, SW_MNAND, SW_MNOR, SW_MXNOR,
        SW_CNT,
        SW_MUL, SW_MULH, SW_MACC, SW_NMSAC, SW_MADD, SW_NMSUB, SW_WMUL, SW_WMACC
    } sw_op_t;

endpackage
