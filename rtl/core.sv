// The hart: RV64I, M, A, F, D, C, Zcb, Zcd, Zcmop, Zba, Zbb, Zbs, Zicond,
// Zfa, Zfhmin, Zimop, Zawrs, Zicbom, Zicboz, Zicsr and Zifencei, with M, S
// and U modes, Sv39 (with Svade, Svpbmt, Svnapot and Svinval), Sstc,
// Sscofpmf, Smstateen, Ssnpm, PMP and interrupts, on a multicycle datapath
// (see the state machine below). Its parts are rtl/rvc_expand.sv,
// rtl/decode.sv, rtl/alu.sv, rtl/muldiv.sv, rtl/fpu.sv, rtl/regfile.sv,
// rtl/fregfile.sv and rtl/csr.sv (with rtl/counters.sv and rtl/pmp.sv),
// with the shared encodings in rtl/core_pkg.sv.
//
// The testbench (rtl/tb/tb.cpp) drives these ports and nothing else -- no
// hierarchical peeking -- so whatever microarchitecture sits behind them, the
// same harness checks it. The contract, port by port:
//
// Clock and reset
//   clk rises once per cycle. rst is synchronous and active high, held for
//   the first few cycles. boot_addr is the ELF's entry point, stable from
//   reset on: the first instruction fetched comes from there, in M-mode.
//
// Instruction and data buses (imem_*, dmem_*)
//   Each is a request channel with a valid/ready handshake and a response
//   channel with no back-pressure. A request is taken in a cycle where both
//   valid and ready are high; its response arrives in a later cycle (one at
//   the least, more with --mem-latency or --mem-stall), responses in request
//   order, and several may be in flight. The core must accept a response in
//   the cycle it is valid. While valid is high and ready low, hold the
//   request steady.
//
//   Both buses carry physical addresses: the core translates first.
//
//   imem: addr is any 2-byte-aligned address; the response is the 32 bits
//   there, little-endian, so a compressed instruction is in rdata[15:0]. err
//   says the address is not memory (an instruction access fault); rdata is
//   then meaningless.
//
//   dmem: addr is any byte address and size the access width in bytes, 1 to
//   8 (a piece of an access that crosses a page can be 3, 5, 6 or 7 bytes;
//   devices take only 1, 2, 4 and 8). It also carries the page-table walk's
//   reads. wdata and rdata are right-aligned: a byte is in [7:0]. A load's
//   response carries the bytes unextended; sign-extend in the core. A store
//   gets a response too, with only err meaningful. The bus model accepts any
//   alignment -- Zicclsm puts misaligned accesses in hardware, and a cache
//   that cannot cross a line will make the core split them at lines, as it
//   now splits them at pages.
//
// Interrupts and time
//   irq_* are the platform's interrupt lines, level-sensitive, in mip's
//   terms: MEIP, MTIP, MSIP, and the interrupt controller's SEIP. mtime is
//   the CLINT's timer, for the time CSR (Zicntr) and, later, Sstc. The
//   testbench drives them from the interpreter's CLINT and PLIC.
//   sleeping is high in the cycles a WFI waits for an interrupt: steps move
//   the testbench's time on, and a wait has no steps, so it counts these
//   cycles instead, as the interpreter counts the idle steps of a WFI.
//
// RVFI (rvfi_*): one record per step
//   A step is an instruction retired, or an exception or interrupt taken in
//   its place. Raise rvfi_valid for exactly one cycle per step, in order, in
//   a cycle by whose end the step's effects are all committed and no later
//   step's are: the testbench reads the debug ports just after that clock
//   edge and expects the register file and CSRs as they stand after this
//   step and before the next.
//
//   order       steps before this one (0, 1, 2, ...)
//   insn        the instruction, 16 or 32 bits (compressed in [15:0]); its
//               length comes from insn[1:0]. Zero for a fetch fault or an
//               interrupt, where nothing was fetched.
//   trap        the step took an exception or interrupt instead of retiring
//   intr        ... and it was an interrupt (trap is high too). Unlike
//               riscv-formal's rvfi_intr, an interrupt is a step of its own.
//   cause, tval what the trap wrote to xcause and xtval
//   mode        privilege the step ran in (3 M, 1 S, 0 U)
//   pc_rdata    where the step began; pc_wdata where the next one begins
//   rd_addr     the x register written, 0 for none; rd_wdata its new value
//   frd_*       the f register written, if frd_we: frd_addr and its new
//               value, frd_wdata (f0 is a register like the rest)
//   mem_*       the data access, if any: addr (virtual) and size, load
//               and/or store (an AMO is both), rdata the bytes loaded and
//               wdata the bytes stored, right-aligned like the bus.
//               mem_paddr is where the access's first byte is in memory
//               (the testbench watches tohost by it).
//   irq         the interrupt lines as the step sampled them, in mip's bit
//               positions (MEIP, SEIP, MTIP, MSIP): what decided whether it took
//               an interrupt and what a read of mip in it returns. The
//               checker hands these to the reference, so the lines may
//               change at any time without the two disagreeing.
//   csr_*       a CSR an instruction wrote (csrrw and friends), at the value
//               an M-mode read would now return. A trap's own CSR writes
//               need not be reported here: the checker compares mstatus,
//               mepc, mcause, mtval and the rest after every step anyway,
//               through the debug port.
//
// Debug reads (dbg_*): architectural state, read combinationally
//   The testbench sets an address and evaluates the model without a clock
//   edge, so these must be pure combinational reads of committed state.
//   dbg_csr_exists is low for a CSR the core lacks; the checker then
//   expects the reference to trap on it too.
//   dbg_priv is the current privilege (after the last step). dbg_f_* reads
//   the f registers as dbg_x_* reads the x registers.
//
// Lint with `make lint`; run with `make rtl-sim <elf>` or `make rtl-tests`.

module core
    import core_pkg::*;
(
    input  logic        clk,
    input  logic        rst,
    input  logic [63:0] boot_addr,

    // Instruction bus
    output logic        imem_req_valid,
    input  logic        imem_req_ready,
    output logic [63:0] imem_req_addr,
    input  logic        imem_rsp_valid,
    input  logic [31:0] imem_rsp_rdata,
    input  logic        imem_rsp_err,

    // Data bus
    output logic        dmem_req_valid,
    input  logic        dmem_req_ready,
    output logic [63:0] dmem_req_addr,
    output logic [3:0]  dmem_req_size,
    output logic        dmem_req_we,
    output logic [63:0] dmem_req_wdata,
    input  logic        dmem_rsp_valid,
    input  logic [63:0] dmem_rsp_rdata,
    input  logic        dmem_rsp_err,

    // Interrupt lines and time
    input  logic        irq_mei,
    input  logic        irq_mti,
    input  logic        irq_msi,
    input  logic        irq_sei,
    input  logic [63:0] mtime,
    output logic        sleeping,

    // Retirement
    output logic        rvfi_valid,
    output logic [63:0] rvfi_order,
    output logic [31:0] rvfi_insn,
    output logic        rvfi_trap,
    output logic        rvfi_intr,
    output logic [63:0] rvfi_cause,
    output logic [63:0] rvfi_tval,
    output logic [1:0]  rvfi_mode,
    output logic [63:0] rvfi_pc_rdata,
    output logic [63:0] rvfi_pc_wdata,
    output logic [4:0]  rvfi_rd_addr,
    output logic [63:0] rvfi_rd_wdata,
    output logic        rvfi_frd_we,
    output logic [4:0]  rvfi_frd_addr,
    output logic [63:0] rvfi_frd_wdata,
    output logic [63:0] rvfi_mem_addr,
    output logic [63:0] rvfi_mem_paddr,
    output logic [3:0]  rvfi_mem_size,
    output logic        rvfi_mem_load,
    output logic        rvfi_mem_store,
    output logic [63:0] rvfi_mem_rdata,
    output logic [63:0] rvfi_mem_wdata,
    output logic [63:0] rvfi_irq,
    output logic        rvfi_csr_we,
    output logic [11:0] rvfi_csr_addr,
    output logic [63:0] rvfi_csr_wdata,

    // Debug reads of architectural state
    input  logic [4:0]  dbg_x_addr,
    output logic [63:0] dbg_x_data,
    input  logic [4:0]  dbg_f_addr,
    output logic [63:0] dbg_f_data,
    input  logic [11:0] dbg_csr_addr,
    output logic [63:0] dbg_csr_data,
    output logic        dbg_csr_exists,
    output logic [1:0]  dbg_priv
);

    // ------------------------------------------------------------------
    // One instruction at a time:
    //
    //   FETCH       the step boundary: take an interrupt if one is due; else,
    //               under translation, walk for pc's page first (WALK); then
    //               request the instruction, unless PMP refuses it
    //   FETCH_WAIT  wait for it; a bus error, or PMP's refusal, is an
    //               instruction access fault. An interrupt retires here.
    //   FETCH2      a 32-bit instruction at pc 2 mod 4 straddles two
    //   FETCH2_WAIT words: fetch its upper half from the next one (walking
    //               first if that is on the next page), where a fault has
    //               mtval = pc + 2
    //
    // Every fetch is of the aligned word holding the parcel wanted, so a
    // fault always belongs to the parcel that needed it: a compressed
    // instruction at the end of memory, or of what PMP allows, does not
    // fault for the word past it.
    //   EXEC        decode and execute; everything but a memory access
    //               retires (or traps) at the end of this cycle
    //   DCHK        a load, store or atomic, once translated (by WALK, or
    //               not at all in Bare or M): PMP and the PMAs for each of
    //               its pieces (two when it crosses a page, each translated
    //               on its own); an SC without its reservation retires here
    //   MEM         request the access (a piece at a time)
    //   MEM_WAIT    wait for it; it retires (or faults) when the last
    //               piece's response comes
    //   AMO_ST      an AMO's store, of what it computed from the value MEM
    //   AMO_ST_WAIT loaded: it retires (or faults) when the response comes
    //   MULDIV      wait for the multiplier/divider (65 cycles, always), then
    //               retire with its result
    //   FPU         wait for the FPU (rtl/fpu.sv: 2 to 60 cycles), then
    //               retire with its result, to an f or an x register
    //   WFI         after a WFI retires, wait until an interrupt is pending
    //               and enabled in mie, as Spike and the interpreter do; the
    //               next FETCH then takes it, or fetches the instruction
    //               after the WFI
    //   WALK        the Sv39 walk, a level per PTE read on the data bus:
    //   WALK_WAIT   WALK checks the PTE's address with PMP (as an S-mode
    //               load) and requests it; WALK_WAIT reads it and goes down
    //               a level, faults, or returns the page to whoever asked
    //
    // There is no TLB: every fetch and every access walks (the walk is the
    // spec's, so there is nothing for SFENCE.VMA to flush).
    //
    // A step retires at one clock edge, where the register file, CSRs, pc
    // and the RVFI registers are all written together, so rvfi_valid is
    // high in the cycle after (the next FETCH) with the state already
    // committed, as the testbench's contract asks. Nothing retires at the
    // edge after that one: the testbench reads the debug ports there.
    // ------------------------------------------------------------------
    typedef enum logic [3:0] {
        S_FETCH, S_FETCH_WAIT, S_FETCH2, S_FETCH2_WAIT, S_EXEC, S_DCHK, S_MEM, S_MEM_WAIT,
        S_AMO_ST, S_AMO_ST_WAIT, S_MULDIV, S_WFI, S_WALK, S_WALK_WAIT, S_FPU
    } state_t;
    state_t state;

    // Who a walk is for, and so where it returns.
    typedef enum logic [1:0] { W_FETCH, W_FETCH2, W_DATA } walk_for_t;

    logic [63:0] pc;
    logic [63:0] fetch_addr;
    logic [31:0] insn;
    logic [63:0] order;
    // The data access, latched in EXEC: its virtual address, the bytes to
    // store, and (under translation) the physical page of each piece.
    logic [63:0] mem_va;
    logic [63:0] mem_wdata;
    logic [43:0] dpage0, dpage1;
    logic        piece;         // DCHK: the piece being checked
    logic        bp;            // MEM: the piece on the bus
    logic [63:0] lo_bytes;      // the first piece's bytes, of a load that crosses a page
    logic [2:0]  cz;            // CBO.ZERO: the doubleword being written
    logic [63:0] mem_raw;       // the address before pointer masking (RVFI's, as Spike logs it)
    logic [63:0] amo_old;       // an AMO's loaded value, extended: its rd
    logic [63:0] amo_raw;       // ... and the bytes as the bus gave them, for RVFI
    // A: the reservation an LR takes and the next SC uses up, on the
    // physical address. It covers the LR's own bytes (the interpreter's
    // choice, as sail's; Spike's is the 64-byte block, and the checker
    // resyncs after an SC whose outcome the two decide differently). An SC
    // matches it by size and doubleword.
    logic        res_valid;
    logic        res_d;         // an LR.D's (8 bytes), else an LR.W's
    logic [63:3] res_dw;
    logic        fetch_denied;  // PMP refused this fetch: FETCH_WAIT faults
    logic        irq_pend;      // FETCH took an interrupt: FETCH_WAIT retires it
    logic [4:0]  irq_cause;     // ... with this cause
    logic        fetch_held;    // FETCH's request is out, waiting for ready
    logic [43:0] ipage;         // the physical page of the word being fetched ...
    logic        fx_ok;         // ... walked for this fetch (FETCH or FETCH2)
    // The walk.
    logic [63:0] wk_va;
    logic [1:0]  wk_lvl;
    logic [43:0] wk_ppn;        // the table being read
    walk_for_t   wk_for;

    // C: a 16-bit instruction (low bits not 11) is expanded to the 32-bit
    // one it stands for; `insn` keeps what was fetched, for mtval and RVFI.
    wire        compressed = insn[1:0] != 2'b11;
    logic [31:0] c_expanded;
    logic        c_legal;
    rvc_expand u_rvc (.in(insn[15:0]), .out(c_expanded), .legal(c_legal));

    decoded_t d;
    decode u_decode (.insn(compressed ? c_expanded : insn), .d(d));

    logic [63:0] rs1v, rs2v;
    logic        rf_we;
    logic [63:0] rf_wdata;
    regfile u_regfile (
        .clk, .rs1(d.rs1), .rs2(d.rs2), .rs1_data(rs1v), .rs2_data(rs2v),
        .we(rf_we), .rd(d.rd), .rd_data(rf_wdata),
        .dbg_addr(dbg_x_addr), .dbg_data(dbg_x_data)
    );

    // F and D: the f registers and the FPU, started from EXEC, which then
    // waits in S_FPU for `fpu_done`.
    logic [63:0] frs1v, frs2v, frs3v;
    logic        frf_we;
    logic [63:0] frf_wdata;
    fregfile u_fregfile (
        .clk, .rst, .rs1(d.rs1), .rs2(d.rs2), .rs3(d.rs3),
        .rs1_data(frs1v), .rs2_data(frs2v), .rs3_data(frs3v),
        .we(frf_we), .rd(d.rd), .rd_data(frf_wdata),
        .dbg_addr(dbg_f_addr), .dbg_data(dbg_f_data)
    );

    logic        fpu_start, fpu_done, fs_off;
    logic [2:0]  frm;
    logic [63:0] fpu_result;
    logic [4:0]  fpu_flags;
    // The rounding mode: the instruction's, or frm for 7 (dynamic). 5 and
    // 6 are reserved, and so is a dynamic one when frm holds 5 to 7: an
    // instruction that rounds is then illegal, as in Spike.
    wire [2:0]  fp_rm  = d.funct3 == 3'd7 ? frm : d.funct3;
    wire        rm_bad = fp_rm > 3'd4;
    fpu u_fpu (
        .clk, .rst, .start(fpu_start), .op(d.fp_op), .fmt(d.fp_fmt), .sfmt(d.fp_sfmt),
        .idx(d.rs1), .rm(fp_rm),
        .funct3(d.funct3), .neg(d.fp_neg), .ity(d.fp_int),
        .a(d.fp_xs1 ? rs1v : frs1v), .b(frs2v), .c(frs3v),
        .done(fpu_done), .result(fpu_result), .flags(fpu_flags)
    );

    logic [63:0] alu_y;
    alu u_alu (
        .op(d.alu_op), .word(d.word), .uw(d.uw), .a(rs1v), .b(d.use_imm ? d.imm : rs2v), .y(alu_y)
    );

    // M: started from EXEC, which then waits in S_MULDIV for `md_done`.
    logic        md_start, md_done;
    logic [63:0] md_result;
    muldiv u_muldiv (
        .clk, .rst, .start(md_start), .op(md_op_t'(d.funct3)), .word(d.word),
        .a(rs1v), .b(rs2v), .done(md_done), .result(md_result)
    );

    // The CBOs: translated and checked as one byte at x[rs1], as Spike
    // does. CBO.ZERO as a store, the others as a load whose faults are a
    // store's; then CBO.ZERO writes the 64-byte block, a doubleword at a time.
    wire        is_cbo   = d.kind == K_CBO;
    wire        cbo_zero = is_cbo && d.rs2[2];
    wire [3:0]  mem_size = is_cbo ? 4'd1 : 4'd1 << d.funct3[1:0];   // a load's or store's width
    // What PMP and the walk check as a store: stores, SCs and AMOs (which
    // need W, and W implies R), so an AMO's faults are all store/AMO faults.
    wire        writes_mem = d.kind == K_STORE || d.kind == K_SC || d.kind == K_AMO || cbo_zero;
    wire        store_fault = writes_mem || is_cbo;    // faults are a store's
    wire        is_atomic  = d.kind == K_LR || d.kind == K_SC || d.kind == K_AMO;
    wire        is_mem     = d.kind == K_LOAD || d.kind == K_STORE || is_atomic || is_cbo;
    // A load's or store's address, pointer-masked (Ssnpm): in U (MPRV
    // applied), unless MXR is set, senvcfg.PMM replaces the top 7 or 16
    // bits with copies of the next one under translation, else zeros.
    wire [63:0] ea_raw     = rs1v + d.imm;
    wire        pm_on      = d_priv == PRIV_U && !mxr && pmm[1];
    logic [63:0] mem_ea;
    always_comb
        if (!pm_on)     mem_ea = ea_raw;
        else if (pmm[0]) mem_ea = satp_sv39 ? {{16{ea_raw[47]}}, ea_raw[47:0]} : {16'b0, ea_raw[47:0]};
        else             mem_ea = satp_sv39 ? {{7{ea_raw[56]}}, ea_raw[56:0]} : {7'b0, ea_raw[56:0]};

    // CSR file, privilege and PMP.
    logic [63:0] csr_rdata, csr_wdata, csr_wresult, trap_base, mepc, sepc;
    logic        csr_exists, csr_denied, csr_we, tw, tsr, tvm, wake, trap, mret, sret;
    logic        retire;     // this edge ends a step (see Retirement below)
    logic        fp_dirty;   // ... and retires an FP instruction that marks FS Dirty
    logic [4:0]  fp_flags;   // ... with these exceptions for fflags
    logic [63:0] trap_cause, trap_tval;
    logic [1:0]  priv, d_priv;
    logic        trap_vec, irq_take, irq_sample;
    logic [4:0]  irq_code;
    logic [63:0] mip_lines;
    logic        satp_sv39, sum, mxr, pbmte, cbcfe_ok, cbie_ok, cbze_ok;
    logic [1:0]  pmm;
    logic [43:0] satp_ppn;
    logic        pmp_i_ok, pmp_d_ok;
    logic [63:0] i_pa, chk_addr;
    logic [3:0]  chk_size;
    logic        chk_store;
    logic [1:0]  chk_priv;
    csr u_csr (
        .clk, .rst,
        .addr(d.csr_addr), .rdata(csr_rdata), .exists(csr_exists),
        .we(csr_we), .wdata(csr_wdata), .wresult(csr_wresult), .denied(csr_denied),
        .retired(retire && !trap), .mtime,
        .trap, .trap_cause, .trap_tval, .trap_epc(pc), .trap_base, .trap_vec,
        .mret, .sret, .mepc_out(mepc), .sepc_out(sepc),
        .irq_mei, .irq_mti, .irq_msi, .irq_sei, .sample(irq_sample), .step(retire),
        .mip_out(mip_lines),
        .priv, .tw, .tsr, .tvm, .d_priv, .satp_sv39, .satp_ppn, .sum, .mxr, .pbmte,
        .cbcfe_ok, .cbie_ok, .cbze_ok, .pmm,
        .wake, .irq_take, .irq_code,
        .fs_off, .frm, .fp_dirty, .fp_flags,
        .i_addr(i_pa), .i_ok(pmp_i_ok),
        .d_addr(chk_addr), .d_size(chk_size), .d_store(chk_store), .d_check_priv(chk_priv),
        .d_ok(pmp_d_ok),
        .dbg_addr(dbg_csr_addr), .dbg_data(dbg_csr_data), .dbg_exists(dbg_csr_exists)
    );
    assign dbg_priv = priv;
    assign sleeping = state == S_WFI;

    // Translation is on for fetches below M, and for loads and stores whose
    // privilege (MPRV applied) is below M, when satp's MODE is Sv39.
    wire xl_i = satp_sv39 && priv != PRIV_M;
    wire xl_d = satp_sv39 && d_priv != PRIV_M;

    // ------------------------------------------------------------------
    // The data access's pieces: one, or two when it crosses a 4 KiB page
    // (Zicclsm), each translated and checked on its own and each its own
    // bus access, with the bytes joined again. (Atomics are aligned, so
    // never cross.)
    // ------------------------------------------------------------------
    wire [12:0] end_off  = {1'b0, mem_va[11:0]} + {9'b0, mem_size};
    wire        crossing = end_off > 13'h1000;
    wire [3:0]  len0     = crossing ? 4'(13'h1000 - {1'b0, mem_va[11:0]}) : mem_size;
    wire [3:0]  len1     = mem_size - len0;
    wire [63:0] va1      = {mem_va[63:12] + 52'd1, 12'b0};
    wire [63:0] pa0      = xl_d ? {8'b0, dpage0, mem_va[11:0]} : mem_va;
    wire [63:0] pa1      = xl_d ? {8'b0, dpage1, 12'b0} : va1;
    wire [63:0] len0_mask = (64'd1 << {len0, 3'b000}) - 64'd1;

    // ------------------------------------------------------------------
    // The walk (Sv39, with Svade, Svpbmt and Svnapot)
    // ------------------------------------------------------------------
    wire        wk_fetch = wk_for != W_DATA;
    wire        wk_store = !wk_fetch && writes_mem;
    wire [1:0]  wk_priv  = wk_fetch ? priv : d_priv;
    wire [8:0]  wk_vpn   = wk_lvl == 2'd2 ? wk_va[38:30] : wk_lvl == 2'd1 ? wk_va[29:21] : wk_va[20:12];
    wire [63:0] pte_addr = {8'b0, wk_ppn, wk_vpn, 3'b000};
    // Bits 63:39 must all equal bit 38.
    wire        canonical = wk_va[63:38] == '0 || wk_va[63:38] == '1;

    /* verilator lint_off UNUSEDSIGNAL */
    wire [63:0] pte   = dmem_rsp_rdata;     // G (5) and the software bits (9:8) unused
    /* verilator lint_on UNUSEDSIGNAL */
    wire [43:0] pte_ppn = pte[53:10];
    wire        pte_v = pte[0], pte_r = pte[1], pte_w = pte[2], pte_x = pte[3];
    wire        pte_u = pte[4], pte_a = pte[6], pte_d = pte[7], pte_n = pte[63];
    wire [1:0]  pte_pbmt = pte[62:61];
    // Reserved bits (60:54), and a PBMT that is reserved or not enabled,
    // fault anywhere.
    wire        pte_bad = pte[60:54] != '0 || (pte_pbmt != 2'd0 && !pbmte) || pte_pbmt == 2'd3;
    wire        pte_table = pte_v && !pte_r && !pte_w && !pte_x;
    // A pointer to the next level: D, A, U, N and PBMT are reserved in one,
    // and there is no level below 0.
    wire        table_bad = pte_d || pte_a || pte_u || pte_n || pte_pbmt != 2'd0 || wk_lvl == 2'd0;
    wire        s_mode    = wk_priv == PRIV_S;
    wire        leaf_bad  =
        // U pages are U's, and S's (with SUM) to load and store but never
        // to execute; other pages are S's alone.
        (pte_u ? s_mode && (wk_fetch || !sum) : !s_mode)
        || !pte_v || (!pte_r && pte_w)
        // Svnapot: only a 64 KiB page at level 0 (PPN[3:0] = 1000).
        || (pte_n && (wk_lvl != 2'd0 || pte_ppn[3:0] != 4'b1000))
        // A superpage's PPN must be aligned to its size.
        || (wk_lvl == 2'd2 && pte_ppn[17:0] != '0) || (wk_lvl == 2'd1 && pte_ppn[8:0] != '0)
        || (wk_fetch ? !pte_x : wk_store ? !pte_w : !(pte_r || (mxr && pte_x)))
        // Svade: A clear, or D clear on a store, faults for software to set.
        || !pte_a || (wk_store && !pte_d);
    wire [43:0] leaf_ppn = wk_lvl == 2'd2 ? {pte_ppn[43:18], wk_va[29:12]}
                         : wk_lvl == 2'd1 ? {pte_ppn[43:9], wk_va[20:12]}
                         : pte_n          ? {pte_ppn[43:4], wk_va[15:12]} : pte_ppn;
    wire [63:0] wk_tval  = wk_for == W_FETCH ? pc : wk_for == W_FETCH2 ? pc + 64'd2 : wk_va;
    wire [63:0] wk_page_cause  = wk_fetch ? CAUSE_FETCH_PAGE : store_fault ? CAUSE_STORE_PAGE : CAUSE_LOAD_PAGE;
    wire [63:0] wk_access_cause = wk_fetch ? CAUSE_FETCH_ACCESS
                                : store_fault ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS;

    // PMP's data port: a PTE read in WALK (an S-mode load, as the spec has
    // it), else the piece DCHK checks.
    always_comb begin
        if (state == S_WALK) begin
            chk_addr  = pte_addr;
            chk_size  = 4'd8;
            chk_store = 1'b0;
            chk_priv  = PRIV_S;
        end else begin
            chk_addr  = piece ? pa1 : pa0;
            chk_size  = piece ? len1 : len0;
            chk_store = writes_mem;
            chk_priv  = d_priv;
        end
    end

    // ------------------------------------------------------------------
    // Execute (combinational, from insn and the registers)
    // ------------------------------------------------------------------
    wire [63:0] pc_next = pc + (compressed ? 64'd2 : 64'd4);

    logic taken;
    always_comb
        case (d.funct3)
            3'b000:  taken = rs1v == rs2v;                      // BEQ
            3'b001:  taken = rs1v != rs2v;                      // BNE
            3'b100:  taken = $signed(rs1v) < $signed(rs2v);     // BLT
            3'b101:  taken = $signed(rs1v) >= $signed(rs2v);    // BGE
            3'b110:  taken = rs1v < rs2v;                       // BLTU
            default: taken = rs1v >= rs2v;                      // BGEU
        endcase

    logic [63:0] target;    // where a jump or taken branch goes
    logic        jumps;
    always_comb begin
        target = pc + d.imm;
        jumps  = 1'b0;
        case (d.kind)
            K_JAL:    jumps = 1'b1;
            K_JALR:   begin jumps = 1'b1; target = (rs1v + d.imm) & ~64'd1; end
            K_BRANCH: jumps = taken;
            default: ;
        endcase
    end

    // CSR instructions. CSRRS/CSRRC with rs1 = x0 (or a zero immediate)
    // only read, so they may touch a read-only CSR; CSRRW always writes.
    wire [63:0] csr_operand = d.csr_imm ? {59'b0, d.rs1} : rs1v;
    wire        csr_writes  = d.csr_op == CSR_RW || d.rs1 != 5'd0;
    always_comb
        case (d.csr_op)
            CSR_RW:  csr_wdata = csr_operand;
            CSR_RS:  csr_wdata = csr_rdata | csr_operand;
            default: csr_wdata = csr_rdata & ~csr_operand;
        endcase
    wire csr_illegal = !csr_exists
                    || priv < d.csr_addr[9:8]                       // too privileged
                    || csr_denied                                   // counteren, TVM
                    || (csr_writes && d.csr_addr[11:10] == 2'b11);  // read-only

    // The exception, if any, this instruction raises in EXEC. Misaligned
    // loads and stores are not exceptions here: Zicclsm, and the bus takes
    // them. Translation and PMP come later (WALK, DCHK).
    logic        exc;
    logic [63:0] exc_cause, exc_tval;
    always_comb begin
        exc       = 1'b0;
        exc_cause = CAUSE_ILLEGAL;
        exc_tval  = {32'b0, insn};
        if (!d.legal || (compressed && !c_legal)
            || (d.kind == K_CSR && csr_illegal)
            || (d.kind == K_MRET && priv != PRIV_M)
            || (d.kind == K_SRET && (priv == PRIV_U || (priv == PRIV_S && tsr)))
            || (d.kind == K_SFENCE_VMA && (priv == PRIV_U || (priv == PRIV_S && tvm)))
            || (d.kind == K_SFENCE_INVAL && priv == PRIV_U)
            // The CBOs need menvcfg's (and in U senvcfg's) enable; WRS.NTO
            // is illegal below M under TW.
            || (is_cbo && (d.rs2[2] ? !cbze_ok : d.rs2 == 5'd0 ? !cbie_ok : !cbcfe_ok))
            || (d.kind == K_WRS && tw && priv != PRIV_M)
            // F and D need FS on, and a valid rounding mode where they round.
            || (d.fp && (fs_off || (d.fp_use_rm && rm_bad)))
            // With S, WFI is always illegal in U; TW makes it so in S too.
            || (d.kind == K_WFI && (priv == PRIV_U || (priv == PRIV_S && tw)))) begin
            exc = 1'b1;
        end else if (d.kind == K_ECALL) begin
            exc       = 1'b1;
            exc_cause = priv == PRIV_M ? CAUSE_ECALL_M : priv == PRIV_S ? CAUSE_ECALL_S : CAUSE_ECALL_U;
            exc_tval  = '0;
        end else if (d.kind == K_EBREAK) begin
            exc       = 1'b1;
            exc_cause = CAUSE_BREAKPOINT;
            exc_tval  = pc;
        end else if (is_atomic && (d.funct3[0] ? mem_ea[2:0] != 3'd0 : mem_ea[1:0] != 2'd0)) begin
            // Zicclsm does not cover A: a misaligned LR, SC or AMO traps,
            // before translation or PMP, as on the interpreter. (Spike
            // raises an access fault instead, which the spec also allows;
            // the checker resyncs after one.)
            exc       = 1'b1;
            exc_cause = d.kind == K_LR ? CAUSE_LOAD_MISALIGNED : CAUSE_STORE_MISALIGNED;
            exc_tval  = mem_ea;
        end
    end

    wire sc_ok = res_valid && res_d == d.funct3[0] && res_dw == pa0[63:3];

    // Loads: the bus returns the bytes right-aligned and unextended; a load
    // that crossed a page has its first piece's bytes in lo_bytes.
    wire [63:0] ld_bytes = bp ? (lo_bytes & len0_mask) | (dmem_rsp_rdata << {len0, 3'b000})
                              : dmem_rsp_rdata;
    logic [63:0] load_value;
    always_comb
        case (d.funct3)
            3'b000:  load_value = {{56{ld_bytes[7]}},  ld_bytes[7:0]};     // LB
            3'b001:  load_value = {{48{ld_bytes[15]}}, ld_bytes[15:0]};    // LH
            3'b010:  load_value = {{32{ld_bytes[31]}}, ld_bytes[31:0]};    // LW
            3'b100:  load_value = {56'b0, ld_bytes[7:0]};                  // LBU
            3'b101:  load_value = {48'b0, ld_bytes[15:0]};                 // LHU
            3'b110:  load_value = {32'b0, ld_bytes[31:0]};                 // LWU
            default: load_value = ld_bytes;                                // LD
        endcase

    wire [63:0] size_mask = d.funct3[1:0] == 2'd3 ? '1 : (64'd1 << (8 * mem_size)) - 64'd1;

    // An AMO's operation, on the value loaded (sign-extended for W) and
    // rs2. For W, rs2 is sign-extended too: signed and unsigned order of
    // the low words are both kept, and only the low word is stored.
    wire [63:0] amo_b = d.funct3[0] ? rs2v : {{32{rs2v[31]}}, rs2v[31:0]};
    logic [63:0] amo_new;
    always_comb
        case (d.amo_op)
            AMO_SWAP: amo_new = amo_b;
            AMO_XOR:  amo_new = load_value ^ amo_b;
            AMO_OR:   amo_new = load_value | amo_b;
            AMO_AND:  amo_new = load_value & amo_b;
            AMO_MIN:  amo_new = $signed(load_value) < $signed(amo_b) ? load_value : amo_b;
            AMO_MAX:  amo_new = $signed(load_value) > $signed(amo_b) ? load_value : amo_b;
            AMO_MINU: amo_new = load_value < amo_b ? load_value : amo_b;
            AMO_MAXU: amo_new = load_value > amo_b ? load_value : amo_b;
            default:  amo_new = load_value + amo_b;     // AMO_ADD
        endcase

    // ------------------------------------------------------------------
    // Interrupts: decided at the step boundary, in FETCH, before anything
    // is fetched -- but only until the fetch request is out, since a request
    // must then be held. The lines are sampled into mip in the same cycles,
    // so the last sample is the one the decision was made on. (A walk for
    // the fetch comes back to FETCH, which decides again.)
    // ------------------------------------------------------------------
    wire take_irq = state == S_FETCH && !fetch_held && irq_take;
    assign irq_sample = state == S_FETCH && !fetch_held;

    // Fetches that need a walk first.
    wire f1_walk = xl_i && !fx_ok;
    wire f2_walk = xl_i && !fx_ok && pc[11:2] == 10'h3FF;   // the next word is on the next page

    // ------------------------------------------------------------------
    // Retirement: what this cycle's edge commits, if anything
    // ------------------------------------------------------------------
    logic [63:0] next_pc;
    // The step retiring now made a data access (RVFI's mem_* fields). Not
    // CBO.ZERO's: Spike logs none for it.
    wire mem_step = (state == S_MEM_WAIT && !is_cbo) || state == S_AMO_ST_WAIT;
    assign md_start  = state == S_EXEC && !exc && d.kind == K_MULDIV;
    assign fpu_start = state == S_EXEC && !exc && d.kind == K_FPU;
    // FS Dirty and fflags, for an FP instruction that retires (not traps):
    // from the FPU, or a load into an f register.
    assign fp_dirty = retire && !trap && d.fp_dirty && (state == S_FPU || state == S_MEM_WAIT);
    assign fp_flags = state == S_FPU ? fpu_flags : 5'b0;
    always_comb begin
        retire     = 1'b0;
        trap       = 1'b0;
        trap_cause = exc_cause;
        trap_tval  = exc_tval;
        mret       = 1'b0;
        sret       = 1'b0;
        csr_we     = 1'b0;
        rf_we      = 1'b0;
        rf_wdata   = alu_y;
        frf_we     = 1'b0;
        frf_wdata  = fpu_result;
        next_pc    = pc_next;

        case (state)
            S_FETCH2_WAIT:
                if (fetch_denied || (imem_rsp_valid && imem_rsp_err)) begin
                    retire     = 1'b1;
                    trap       = 1'b1;
                    trap_cause = CAUSE_FETCH_ACCESS;
                    trap_tval  = pc + 64'd2;
                end
            S_FETCH_WAIT:
                if (irq_pend) begin
                    retire     = 1'b1;
                    trap       = 1'b1;
                    trap_cause = {1'b1, 58'b0, irq_cause};
                    trap_tval  = '0;
                end else if (fetch_denied || (imem_rsp_valid && imem_rsp_err)) begin
                    retire     = 1'b1;
                    trap       = 1'b1;
                    trap_cause = CAUSE_FETCH_ACCESS;
                    trap_tval  = pc;
                end
            S_WALK:
                if (!canonical) begin
                    retire     = 1'b1;
                    trap       = 1'b1;
                    trap_cause = wk_page_cause;
                    trap_tval  = wk_tval;
                end else if (!pmp_d_ok) begin
                    retire     = 1'b1;
                    trap       = 1'b1;
                    trap_cause = wk_access_cause;
                    trap_tval  = wk_tval;
                end
            S_WALK_WAIT:
                if (dmem_rsp_valid && dmem_rsp_err) begin
                    retire     = 1'b1;
                    trap       = 1'b1;
                    trap_cause = wk_access_cause;
                    trap_tval  = wk_tval;
                end else if (dmem_rsp_valid && (pte_bad || (pte_table ? table_bad : leaf_bad))) begin
                    retire     = 1'b1;
                    trap       = 1'b1;
                    trap_cause = wk_page_cause;
                    trap_tval  = wk_tval;
                end
            S_EXEC:
                if (exc) begin
                    retire = 1'b1;
                    trap   = 1'b1;
                end else if (!is_mem && d.kind != K_MULDIV && d.kind != K_FPU) begin
                    retire = 1'b1;
                    if (jumps) next_pc = target;
                    case (d.kind)
                        K_ALU:   rf_we = 1'b1;
                        K_LUI:   begin rf_we = 1'b1; rf_wdata = d.imm; end
                        K_AUIPC: begin rf_we = 1'b1; rf_wdata = pc + d.imm; end
                        K_JAL, K_JALR:
                                 begin rf_we = 1'b1; rf_wdata = pc_next; end
                        K_CSR:   begin rf_we = 1'b1; rf_wdata = csr_rdata; csr_we = csr_writes; end
                        K_MRET:  begin mret = 1'b1; next_pc = mepc; end
                        K_SRET:  begin sret = 1'b1; next_pc = sepc; end
                        // BRANCH, FENCE, the SFENCEs (no TLB), WFI (which
                        // waits in S_WFI)
                        default: ;
                    endcase
                end
            S_DCHK:
                if (!pmp_d_ok) begin
                    retire     = 1'b1;
                    trap       = 1'b1;
                    trap_cause = store_fault ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS;
                    trap_tval  = piece ? va1 : mem_va;
                end else if (is_cbo && pa0 < MEM_BASE) begin
                    // Only memory has blocks to manage, as in Spike.
                    retire     = 1'b1;
                    trap       = 1'b1;
                    trap_cause = CAUSE_STORE_ACCESS;
                    trap_tval  = mem_va;
                end else if (is_cbo && !cbo_zero) begin
                    // CLEAN, FLUSH, INVAL: with no cache, done.
                    retire = 1'b1;
                end else if ((d.kind == K_LR || d.kind == K_SC) && pa0 < MEM_BASE) begin
                    // LR and SC need memory that can be reserved, as in
                    // Spike: on a device they fault without touching it (an
                    // SC even when it would have failed anyway).
                    retire     = 1'b1;
                    trap       = 1'b1;
                    trap_cause = d.kind == K_LR ? CAUSE_LOAD_ACCESS : CAUSE_STORE_ACCESS;
                    trap_tval  = mem_va;
                end else if (d.kind == K_SC && !sc_ok) begin
                    // No reservation: the SC fails, having been translated
                    // and checked as its store, as in Spike.
                    retire   = 1'b1;
                    rf_we    = 1'b1;
                    rf_wdata = 64'd1;
                end
            S_MULDIV:
                if (md_done) begin
                    retire   = 1'b1;
                    rf_we    = 1'b1;
                    rf_wdata = md_result;
                end
            S_FPU:
                if (fpu_done) begin
                    retire   = 1'b1;
                    frf_we   = d.fp_wf;
                    rf_we    = !d.fp_wf;
                    rf_wdata = fpu_result;
                end
            S_MEM_WAIT:
                // An AMO's load goes on to its store, and a crossing
                // access's first piece to its second, unless it faulted.
                if (dmem_rsp_valid && (dmem_rsp_err || (d.kind != K_AMO && (bp || !crossing)
                                                        && !(cbo_zero && cz != 3'd7)))) begin
                    retire = 1'b1;
                    if (dmem_rsp_err) begin
                        trap       = 1'b1;
                        trap_cause = store_fault ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS;
                        trap_tval  = bp ? va1 : mem_va;
                    end else if (d.kind == K_LOAD && d.fp) begin
                        // FLW and FLH NaN-box their value.
                        frf_we    = 1'b1;
                        frf_wdata = d.funct3[1:0] == 2'd3 ? ld_bytes
                                  : d.funct3[1:0] == 2'd2 ? {32'hFFFF_FFFF, ld_bytes[31:0]}
                                                          : {48'hFFFF_FFFF_FFFF, ld_bytes[15:0]};
                    end else if (d.kind == K_LOAD || d.kind == K_LR) begin
                        rf_we    = 1'b1;
                        rf_wdata = load_value;
                    end else if (d.kind == K_SC) begin
                        rf_we    = 1'b1;
                        rf_wdata = '0;
                    end
                end
            S_AMO_ST_WAIT:
                if (dmem_rsp_valid) begin
                    retire = 1'b1;
                    if (dmem_rsp_err) begin
                        trap       = 1'b1;
                        trap_cause = CAUSE_STORE_ACCESS;
                        trap_tval  = mem_va;
                    end else begin
                        rf_we    = 1'b1;
                        rf_wdata = amo_old;
                    end
                end
            default: ;
        endcase
        if (trap) next_pc = trap_base + (irq_pend && trap_vec ? {57'b0, irq_cause, 2'b00} : 64'd0);
    end

    // ------------------------------------------------------------------
    // Buses
    // ------------------------------------------------------------------
    // The aligned word holding pc's parcel, or (FETCH2) the one after, and
    // where it is.
    assign fetch_addr     = {pc[63:2] + {61'b0, state == S_FETCH2}, 2'b00};
    assign i_pa           = xl_i ? {8'b0, ipage, fetch_addr[11:0]} : fetch_addr;
    assign imem_req_valid = ((state == S_FETCH && !take_irq && !f1_walk)
                             || (state == S_FETCH2 && !f2_walk)) && pmp_i_ok;
    assign imem_req_addr  = i_pa;

    wire walk_req = state == S_WALK && canonical && pmp_d_ok;
    assign dmem_req_valid = state == S_MEM || state == S_AMO_ST || walk_req;
    assign dmem_req_addr  = state == S_WALK ? pte_addr : cbo_zero ? {pa0[63:6], cz, 3'b000}
                          : bp ? pa1 : pa0;
    assign dmem_req_size  = state == S_WALK ? 4'd8 : cbo_zero ? 4'd8 : bp ? len1 : len0;
    assign dmem_req_we    = state == S_AMO_ST
                         || (state == S_MEM && (d.kind == K_STORE || d.kind == K_SC || cbo_zero));
    assign dmem_req_wdata = cbo_zero ? '0 : bp ? mem_wdata >> {len0, 3'b000} : mem_wdata;

    // ------------------------------------------------------------------
    // State
    // ------------------------------------------------------------------
    // Starting a walk: the address and who it is for.
    task automatic start_walk(input logic [63:0] va, input walk_for_t who);
        wk_va  <= va;
        wk_lvl <= 2'd2;
        wk_ppn <= satp_ppn;
        wk_for <= who;
        state  <= S_WALK;
    endtask

    always_ff @(posedge clk) begin
        rvfi_valid <= 1'b0;
        if (rst) begin
            state <= S_FETCH;
            pc    <= boot_addr;
            fetch_denied <= 1'b0;
            fetch_held   <= 1'b0;
            irq_pend     <= 1'b0;
            res_valid    <= 1'b0;
            fx_ok        <= 1'b0;
            piece        <= 1'b0;
            bp           <= 1'b0;
            order <= '0;
        end else begin
            case (state)
                // An interrupt, or a fetch PMP refuses, skips the bus and
                // retires in FETCH_WAIT (not here, where the last step's
                // RVFI record is still out).
                S_FETCH: if (take_irq) begin
                    irq_pend   <= 1'b1;
                    irq_cause  <= irq_code;
                    fx_ok      <= 1'b0;
                    state      <= S_FETCH_WAIT;
                end else if (f1_walk) begin
                    start_walk(fetch_addr, W_FETCH);
                end else if (!pmp_i_ok || imem_req_ready) begin
                    fetch_denied <= !pmp_i_ok;
                    fetch_held   <= 1'b0;
                    fx_ok        <= 1'b0;
                    state        <= S_FETCH_WAIT;
                end else begin
                    fetch_held   <= 1'b1;
                end
                S_FETCH_WAIT: if (irq_pend || fetch_denied) begin
                    irq_pend     <= 1'b0;
                    fetch_denied <= 1'b0;
                    state        <= S_FETCH;
                end else if (imem_rsp_valid) begin
                    if (imem_rsp_err) begin
                        state <= S_FETCH;
                    end else if (!pc[1]) begin
                        // A 32-bit instruction, or a 16-bit one in the low half.
                        insn  <= imem_rsp_rdata[1:0] == 2'b11 ? imem_rsp_rdata
                                                              : {16'b0, imem_rsp_rdata[15:0]};
                        state <= S_EXEC;
                    end else if (imem_rsp_rdata[17:16] != 2'b11) begin
                        insn  <= {16'b0, imem_rsp_rdata[31:16]};
                        state <= S_EXEC;
                    end else begin
                        insn  <= {16'b0, imem_rsp_rdata[31:16]};
                        state <= S_FETCH2;
                    end
                end
                S_FETCH2: if (f2_walk) begin
                    start_walk(fetch_addr, W_FETCH2);
                end else if (!pmp_i_ok || imem_req_ready) begin
                    fetch_denied <= !pmp_i_ok;
                    fx_ok        <= 1'b0;
                    state        <= S_FETCH2_WAIT;
                end
                S_FETCH2_WAIT: if (fetch_denied) begin
                    fetch_denied <= 1'b0;
                    state        <= S_FETCH;
                end else if (imem_rsp_valid) begin
                    insn[31:16] <= imem_rsp_rdata[15:0];
                    state       <= imem_rsp_err ? S_FETCH : S_EXEC;
                end
                S_EXEC: if (!exc && is_mem) begin
                    mem_va    <= mem_ea;
                    mem_raw   <= ea_raw;
                    mem_wdata <= (d.fp ? frs2v : rs2v) & size_mask;
                    piece     <= 1'b0;
                    bp        <= 1'b0;
                    cz        <= '0;
                    if (xl_d) start_walk(mem_ea, W_DATA);
                    else      state <= S_DCHK;
                end else if (!exc && d.kind == K_MULDIV) begin
                    state <= S_MULDIV;
                end else if (!exc && d.kind == K_FPU) begin
                    state <= S_FPU;
                end else if (!exc && d.kind == K_WFI && !wake) begin
                    state <= S_WFI;
                end else begin
                    state <= S_FETCH;
                end
                S_DCHK: if (retire) begin
                    state <= S_FETCH;
                end else if (!piece && crossing) begin
                    piece <= 1'b1;
                    if (xl_d) start_walk(va1, W_DATA);
                end else begin
                    state <= S_MEM;
                end
                S_WALK: if (retire) begin
                    state <= S_FETCH;
                end else if (dmem_req_ready) begin
                    state <= S_WALK_WAIT;
                end
                S_WALK_WAIT: if (dmem_rsp_valid) begin
                    if (retire) begin
                        state <= S_FETCH;
                    end else if (pte_table) begin
                        wk_ppn <= pte_ppn;
                        wk_lvl <= wk_lvl - 2'd1;
                        state  <= S_WALK;
                    end else begin
                        case (wk_for)
                            W_FETCH:  begin ipage <= leaf_ppn; fx_ok <= 1'b1; state <= S_FETCH;  end
                            W_FETCH2: begin ipage <= leaf_ppn; fx_ok <= 1'b1; state <= S_FETCH2; end
                            default: begin
                                if (piece) dpage1 <= leaf_ppn;
                                else       dpage0 <= leaf_ppn;
                                state <= S_DCHK;
                            end
                        endcase
                    end
                end
                S_WFI: if (wake) state <= S_FETCH;
                S_MEM: if (dmem_req_ready) state <= S_MEM_WAIT;
                S_MEM_WAIT: if (dmem_rsp_valid) begin
                    if (dmem_rsp_err) begin
                        state <= S_FETCH;
                    end else if (!bp && crossing) begin
                        lo_bytes <= dmem_rsp_rdata;
                        bp       <= 1'b1;
                        state    <= S_MEM;
                    end else if (cbo_zero && cz != 3'd7) begin
                        cz    <= cz + 3'd1;
                        state <= S_MEM;
                    end else if (d.kind == K_AMO) begin
                        amo_old   <= load_value;
                        amo_raw   <= dmem_rsp_rdata & size_mask;
                        mem_wdata <= amo_new & size_mask;
                        state     <= S_AMO_ST;
                    end else begin
                        state     <= S_FETCH;
                    end
                end
                S_AMO_ST: if (dmem_req_ready) state <= S_AMO_ST_WAIT;
                S_AMO_ST_WAIT: if (dmem_rsp_valid) state <= S_FETCH;
                S_MULDIV: if (md_done) state <= S_FETCH;
                S_FPU: if (fpu_done) state <= S_FETCH;
                default: state <= S_FETCH;
            endcase

            // The reservation: an LR that loaded takes it, and any SC that
            // retires (succeeding or failing, not faulting) gives it up.
            if (retire && !trap && d.kind == K_LR && state == S_MEM_WAIT) begin
                res_valid <= 1'b1;
                res_d     <= d.funct3[0];
                res_dw    <= pa0[63:3];
            end else if (retire && !trap && d.kind == K_SC
                         && (state == S_MEM_WAIT || state == S_DCHK)) begin
                res_valid <= 1'b0;
            end

            if (retire) begin
                pc    <= next_pc;
                order <= order + 64'd1;
                fx_ok <= 1'b0;

                rvfi_valid     <= 1'b1;
                rvfi_order     <= order;
                rvfi_insn      <= state == S_FETCH_WAIT || state == S_FETCH2_WAIT
                                  || ((state == S_WALK || state == S_WALK_WAIT) && wk_fetch)
                                  ? 32'd0 : insn;
                rvfi_trap      <= trap;
                rvfi_intr      <= irq_pend;
                rvfi_irq       <= mip_lines;
                rvfi_cause     <= trap ? trap_cause : '0;
                rvfi_tval      <= trap ? trap_tval : '0;
                rvfi_mode      <= priv;
                rvfi_pc_rdata  <= pc;
                rvfi_pc_wdata  <= next_pc;
                rvfi_rd_addr   <= rf_we ? d.rd : '0;
                rvfi_rd_wdata  <= rf_we && d.rd != 5'd0 ? rf_wdata : '0;
                rvfi_frd_we    <= frf_we;
                rvfi_frd_addr  <= frf_we ? d.rd : '0;
                rvfi_frd_wdata <= frf_we ? frf_wdata : '0;
                rvfi_mem_addr  <= mem_step ? mem_raw : '0;
                rvfi_mem_paddr <= mem_step ? pa0 : '0;
                rvfi_mem_size  <= mem_step ? mem_size : '0;
                rvfi_mem_load  <= mem_step && !trap && (d.kind == K_LOAD || d.kind == K_LR
                                                        || d.kind == K_AMO);
                rvfi_mem_store <= mem_step && !trap && writes_mem;
                rvfi_mem_rdata <= state == S_AMO_ST_WAIT ? amo_raw
                                : state == S_MEM_WAIT ? ld_bytes & size_mask : '0;
                rvfi_mem_wdata <= mem_step ? mem_wdata : '0;
                rvfi_csr_we    <= csr_we;
                rvfi_csr_addr  <= d.csr_addr;
                rvfi_csr_wdata <= csr_wresult;
            end
        end
    end

endmodule
