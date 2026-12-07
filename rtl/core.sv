// The hart: RV64I, M, A, F, D, C, Zcb, Zcd, Zcmop, Zba, Zbb, Zbs, Zicond,
// Zfa, Zfhmin, Zimop, Zawrs, Zicbom, Zicboz, Zicsr and Zifencei, with M, S
// and U modes, Sv39 (with Svade, Svpbmt, Svnapot and Svinval), Sstc,
// Sscofpmf, Smstateen, Ssnpm, PMP and interrupts, on a five-stage in-order
// pipeline with a TLB for fetches and one for data (see below). Its parts
// are rtl/rvc_expand.sv, rtl/decode.sv, rtl/alu.sv, rtl/muldiv.sv,
// rtl/fpu.sv, rtl/regfile.sv, rtl/fregfile.sv, rtl/tlb.sv and rtl/csr.sv
// (with rtl/counters.sv and rtl/pmp.sv), with the shared encodings in
// rtl/core_pkg.sv.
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
    // Five stages, in order, one instruction in each:
    //
    //   IF   request the next aligned word of the instruction stream, its
    //        page translated by the ITLB and its grain checked by PMP; up
    //        to FQ_DEPTH words are in flight or queued
    //   IA   align: take the next instruction (16 or 32 bits, a 32-bit one
    //        perhaps straddling two words) from the queue of fetched words
    //   ID   decode and read the registers; guess JALs and backward
    //        branches taken
    //   EX   the ALU, branches and jumps (checking ID's guess), the
    //        address of a load or store, and the multicycle units (M's
    //        multiplier/divider and the FPU), which hold the stage
    //   MEM  the commit stage: interrupts, every exception, CSRs, MRET and
    //        SRET, and loads, stores and atomics (translated by the DTLB,
    //        or by a walk, and checked by PMP, a piece at a time, before
    //        they reach the bus). An instruction retires here, in order,
    //        at most one per cycle, and writes the registers as it does.
    //
    // MEM holds the oldest instruction not yet retired, so it alone does
    // anything that cannot be undone: a store, an access to a device (whose
    // reads have effects too), a CSR write. Nothing ahead of it is
    // speculative. A trap, and an instruction that changes what younger
    // ones were fetched or decided under (a CSR instruction, MRET, SRET,
    // FENCE.I, SFENCE.VMA, WFI), flush everything behind it and refetch
    // from where the next step begins. Prediction is static: IF runs on
    // sequentially, ID redirects it for a JAL or a backward branch, and EX
    // for a JALR or a branch ID guessed wrong.
    //
    // Interrupts are decided in MEM, in the first cycle an instruction is
    // there, before it does anything: if one is due it is taken in that
    // instruction's place (its pc is the epc). The testbench moves the
    // lines and time only between steps, so they hold still from that
    // decision to the instruction's retirement however long its access
    // takes, and the lines the step reports (rvfi_irq) are the ones the
    // decision saw.
    //
    // Results reach EX from MEM by forwarding; a load's value, and any
    // result MEM itself produces (CSR reads, atomics), only as it retires,
    // so EX waits for it then. ID reads the register file with the
    // retiring value bypassed in.
    //
    // A step retires at one clock edge, where the register files, CSRs and
    // the RVFI registers are all written together, so rvfi_valid is high
    // in the cycle after with the state already committed, as the
    // testbench's contract asks; another step may retire at the very next
    // edge.
    //
    // Sv39 goes through two TLBs (rtl/tlb.sv), ITLB_ENTRIES for fetches
    // and DTLB_ENTRIES for data, in front of one page-table walker that
    // reads PTEs on the data bus. A data walk runs from MEM, which is
    // never speculative. A fetch walks only once nothing older is left in
    // the pipeline (nothing in ID, EX or MEM, nothing the aligner could
    // still deliver, no fetch in flight), so a walk never runs down a
    // path that a branch would have left -- a wrong-path walk could read
    // a device as a PTE.
    // ------------------------------------------------------------------
    localparam int ITLB_ENTRIES = 16;
    localparam int DTLB_ENTRIES = 16;
    localparam int FQ_DEPTH     = 4;        // the fetch queue's indices are two bits

    // MEM's own sequence, for an access, a piece at a time: the first
    // cycle (NEW) looks the first piece up in the DTLB; XL looks a piece up
    // again (the second piece, or after a walk) and starts a walk on a
    // miss; WALK waits for the walker; CHK checks the translated piece with
    // PMP and, when every piece has passed, goes on to REQ, which requests
    // the access from registers alone and holds the request until the bus
    // takes it; WAIT waits for the response; AMO_ST
    // and AMO_ST_WAIT are an AMO's store. FIN retires what CHK or the walk
    // decided without the bus (a fault, a failed SC, a CBO with nothing to
    // do), a cycle later, so that PMP and the walker's checks never decide
    // a retirement in the cycle they are computed. CSR is a CSR
    // instruction's second cycle, when it writes and retires.
    typedef enum logic [3:0] {
        M_NEW, M_XL, M_WALK, M_CHK, M_FIN, M_REQ, M_WAIT, M_AMO_ST, M_AMO_ST_WAIT, M_CSR
    } mstate_t;
    // The walker: REQ reads a PTE, WAIT waits for it, CHK judges it.
    typedef enum logic [2:0] { WK_IDLE, WK_PMP, WK_REQ, WK_WAIT, WK_CHK } wkstate_t;

    // A fetch fault, as it travels with the parcel that needed it.
    localparam logic [1:0] FLT_NONE = 2'd0, FLT_ACCESS = 2'd1, FLT_PAGE = 2'd2;

    // ------------------------------------------------------------------
    // State the stages share (the CSR file is instantiated further down)
    // ------------------------------------------------------------------
    logic [63:0] csr_rdata, csr_wdata, csr_wresult, trap_base, mepc, sepc;
    logic        x_csr_exists, x_csr_denied, csr_we, tw, tsr, tvm, wake, trap, mret, sret;
    logic        retire;     // this edge ends a step (see Retirement below)
    logic        fp_dirty;   // ... and retires an FP instruction that marks FS Dirty
    logic [4:0]  fp_flags;   // ... with these exceptions for fflags
    logic [63:0] trap_cause, trap_tval;
    logic [1:0]  priv, d_priv_c, d_priv;
    // The data accesses' privilege (MPRV applied) only changes with a CSR
    // instruction, a trap, MRET or SRET, which all flush: so it is used a
    // cycle late, from a register, and PMP's and translation's checks do
    // not start behind mstatus's logic.
    always_ff @(posedge clk) d_priv <= d_priv_c;
    logic        trap_vec, irq_take, irq_sample;
    logic [56:0] trap_base_hi1;
    logic [4:0]  irq_code;
    logic [63:0] mip_lines;
    logic        satp_sv39, sum, mxr, pbmte, cbcfe_ok, cbie_ok, cbze_ok;
    logic [1:0]  pmm;
    logic [43:0] satp_ppn;
    logic        pmp_i_ok, pmp_d_ok, pmp_ip_ok, pmp_ip_part;
    logic [63:0] i_pa, chk_addr;
    logic [3:0]  chk_size;
    logic        chk_store;
    logic [1:0]  chk_priv;
    logic        fs_off;
    logic [2:0]  frm;

    // Translation is on for fetches below M, and for loads and stores whose
    // privilege (MPRV applied) is below M, when satp's MODE is Sv39.
    wire xl_i = satp_sv39 && priv != PRIV_M;
    wire xl_d = satp_sv39 && d_priv != PRIV_M;

    // Whether a leaf's {D, A, U, X, W, R} refuse an access, at a privilege
    // (S or not) with SUM and MXR as given: the checks a TLB hit repeats.
    // U pages are U's, and S's (with SUM) to load and store but never to
    // execute; other pages are S's alone. Svade: A clear, or D clear on a
    // store, faults for software to set.
    function automatic logic perm_bad(logic [5:0] pm, logic fetch, logic store, logic s_mode,
                                      logic sum_, logic mxr_);
        return (pm[3] ? s_mode && (fetch || !sum_) : !s_mode)
            || (fetch ? !pm[2] : store ? !pm[1] : !(pm[0] || (mxr_ && pm[2])))
            || !pm[4] || (store && !pm[5]);
    endfunction

    // Which register file an instruction writes, and which operands it reads.
    /* verilator lint_off UNUSEDSIGNAL */
    function automatic logic writes_x(decoded_t t);
        case (t.kind)
            K_ALU, K_LUI, K_AUIPC, K_JAL, K_JALR, K_CSR, K_MULDIV, K_LR, K_SC, K_AMO: return 1'b1;
            K_LOAD:  return !t.fp;
            K_FPU:   return !t.fp_wf;
            default: return 1'b0;
        endcase
    endfunction
    function automatic logic writes_f(decoded_t t);
        return (t.kind == K_FPU && t.fp_wf) || (t.kind == K_LOAD && t.fp);
    endfunction
    function automatic logic reads_x1(decoded_t t);
        case (t.kind)
            K_ALU, K_JALR, K_BRANCH, K_LOAD, K_STORE, K_LR, K_SC, K_AMO, K_CBO, K_MULDIV: return 1'b1;
            K_CSR:   return !t.csr_imm;
            K_FPU:   return t.fp_xs1;
            default: return 1'b0;
        endcase
    endfunction
    function automatic logic reads_x2(decoded_t t);
        case (t.kind)
            K_BRANCH, K_SC, K_AMO, K_MULDIV: return 1'b1;
            K_ALU:   return !t.use_imm;
            K_STORE: return !t.fp;
            default: return 1'b0;
        endcase
    endfunction
    /* verilator lint_on UNUSEDSIGNAL */

    // Pipeline control, decided further down.
    logic        m_flush;       // MEM retires a trap or a serializing instruction
    logic [63:0] next_pc;       // ... and the next step begins here
    logic        x_redirect;    // EX finds ID's guess wrong (or a JALR) ...
    logic [63:0] x_redirect_pc; // ... and the right path begins here
    logic        d_redirect;    // ID guesses a jump or branch taken ...
    logic [63:0] d_target;      // ... to here
    wire         redirect_xm = m_flush || x_redirect;
    wire         redirect    = redirect_xm || d_redirect;
    wire [63:0]  redirect_pc = m_flush ? next_pc : x_redirect ? x_redirect_pc : d_target;
    logic        d_free;        // ID can take an instruction at this edge
    logic        d_valid, x_valid, m_valid;
    logic        tlb_flush;

    // The walker's side of things.
    wkstate_t    wk_state;
    logic [63:0] wk_va;
    logic [1:0]  wk_lvl;
    logic [43:0] wk_ppn;        // the table being read
    logic        wk_fetch;      // for IF (else for MEM's access)
    logic        wk_store;      // MEM's access writes
    logic        wk_ok, wk_fault, wk_fault_page;
    logic [43:0] pte_ppn, fill_ppn;
    logic        pte_n;
    logic [5:0]  pte_perm;

    // ------------------------------------------------------------------
    // IF: request words; IA: align instructions out of them
    // ------------------------------------------------------------------
    // fpc is the next word to request; apc the pc of the next instruction
    // to hand to ID, in the queue's oldest word. Responses come back in
    // order into the queue (or, when it is empty, straight to the aligner),
    // unless a redirect has made them stale, when f_drop counts them away. A request the bus has not taken is held
    // (f_hold) even across a redirect, as the bus contract asks, and its
    // response then dropped too.
    //
    // A fault belongs to the parcel that needed it: a word the bus refuses
    // comes back marked, and one PMP or the walk refuses is queued marked
    // behind the requests already out (f_pfault), after which IF requests
    // nothing more until a redirect. The aligner faults only when the
    // instruction at apc needs a marked word, with tval apc, or apc + 2
    // for the second half of one that straddles -- so a compressed
    // instruction at the end of memory, or of what PMP allows, runs.
    logic [63:0] fpc, apc;
    logic [3:0]  f_out;         // requests the bus has taken and not answered
    logic [3:0]  f_drop;        // ... of which this many are stale
    logic        f_hold, f_hold_stale;
    logic [63:0] f_hold_addr;
    logic        f_stop;        // a fault is queued: request nothing more
    logic        f_blocked;     // the aligner handed out a fault: hand out nothing more
    logic [1:0]  f_pfault;      // a fault for fpc's word, waiting to be queued
    logic        f_settle;      // a CSR instruction just retired: PMP's registered state catches up
                                // (nothing fetches or asks PMP about the page)
    logic [31:0] fq_word [FQ_DEPTH];
    logic [1:0]  fq_flt  [FQ_DEPTH];
    logic [1:0]  fq_head;
    logic [2:0]  fq_count;

    logic        itlb_hit;
    logic [43:0] itlb_ppn;
    logic [5:0]  itlb_perm;
    tlb #(.ENTRIES(ITLB_ENTRIES)) u_itlb (
        .clk, .rst, .flush(tlb_flush), .va(f_va),
        .hit(itlb_hit), .ppn(itlb_ppn), .perm(itlb_perm),
        .fill(wk_ok && wk_fetch), .fill_vpn(wk_va[38:12]), .fill_lvl(wk_lvl),
        .fill_ppn(fill_ppn), .fill_perm(pte_perm)
    );
    // IF requests only from fpc, a register: a redirect lands there and is
    // requested in the next cycle, so that what decides a redirect (EX's
    // compare, MEM's trap) never reaches the ITLB, PMP and the bus in the
    // same cycle.
    wire [63:0] f_va = fpc;
    wire itlb_ok = itlb_hit && !perm_bad(itlb_perm, 1'b1, 1'b0, priv == PRIV_S, sum, mxr);
    // The ITLB's answer for fpc's page is kept (ft_*), so that a request
    // goes from registers through PMP alone: a cycle with none (after a
    // redirect to another page, crossing onto the next page, a fetch walk,
    // or anything from MEM) only looks the page up.
    logic        ft_valid, ft_ok;
    logic [43:0] ft_ppn;
    wire f_xl_ok = !xl_i || ft_ok;
    assign i_pa  = xl_i ? {8'b0, ft_ppn, f_va[11:0]} : f_va;
    // PMP is asked about the whole page once its address is known, and
    // the answer kept (fp_*) beside the translation, so that a request
    // does not wait on PMP's compares either. A page PMP does not treat
    // alike (fp_part) is checked a word at a time, a cycle ahead (fw_*).
    logic        fp_valid, fp_ok, fp_part;
    logic        fw_valid, fw_ok;
    wire f_pmp_ok = fp_part ? fw_ok : fp_ok;

    // Room in the queue for every response still to come that counts. A
    // request made in a redirect's cycle is for the old path: it is
    // counted stale, which costs a wasted read (fetches only read RAM)
    // rather than a path from the redirect to the bus.
    wire [3:0] f_live = f_out - f_drop;
    wire f_room    = {1'b0, fq_count} + f_live < 4'(FQ_DEPTH);
    wire f_want    = !f_hold && f_out != 4'd15 && !f_stop && f_pfault == FLT_NONE && f_room && !f_settle
                  && (!xl_i || ft_valid) && fp_valid && (!fp_part || fw_valid);
    wire f_new_req = f_want && f_xl_ok && f_pmp_ok;
    wire f_deny    = f_want && f_xl_ok && !f_pmp_ok;
    wire f_miss    = f_want && !f_xl_ok;
    assign imem_req_valid = f_hold || f_new_req;
    assign imem_req_addr  = f_hold ? f_hold_addr : i_pa;
    wire f_acc = imem_req_valid && imem_req_ready;
    wire f_adv = f_acc && !(f_hold && f_hold_stale);    // fpc's word is on its way

    // What enters the queue this cycle: a response that counts, or a
    // fault waiting behind the last of them.
    // (In a redirect's cycle these change nothing: the queue is emptied.)
    wire rsp_push = imem_rsp_valid && f_drop == 4'd0;
    wire flt_push = f_pfault != FLT_NONE && f_out == 4'd0 && fq_count < 3'(FQ_DEPTH);
    wire in_push  = rsp_push || flt_push;
    wire [31:0] in_word = flt_push ? 32'd0 : imem_rsp_rdata;
    wire [1:0]  in_flt  = flt_push ? f_pfault : imem_rsp_err ? FLT_ACCESS : FLT_NONE;
    wire [1:0]  fq_tail = fq_head + fq_count[1:0];

    // The aligner, on the two oldest words of the queue with what enters
    // it behind them.
    wire [2:0]  al_count = fq_count + 3'(in_push);
    wire [1:0]  fq_h1 = fq_head + 2'd1;
    wire [31:0] e0  = fq_count != 3'd0 ? fq_word[fq_head] : in_word;
    wire [1:0]  e0f = fq_count != 3'd0 ? fq_flt[fq_head] : in_flt;
    wire [15:0] e1  = fq_count >= 3'd2 ? fq_word[fq_h1][15:0] : in_word[15:0];
    wire [1:0]  e1f = fq_count >= 3'd2 ? fq_flt[fq_h1] : in_flt;
    logic        al_valid, al_pop;
    logic [31:0] al_insn;
    logic [1:0]  al_flt;
    logic [63:0] al_tval, al_npc;
    always_comb begin
        al_valid = 1'b0;
        al_pop   = 1'b0;
        al_insn  = '0;
        al_flt   = FLT_NONE;
        al_tval  = apc;
        al_npc   = apc + 64'd2;
        if (al_count != 3'd0) begin
            if (e0f != FLT_NONE) begin
                al_valid = 1'b1;
                al_flt   = e0f;
            end else if (!apc[1]) begin
                al_valid = 1'b1;
                if (e0[1:0] != 2'b11) begin
                    al_insn = {16'b0, e0[15:0]};
                end else begin
                    al_insn = e0;
                    al_pop  = 1'b1;
                    al_npc  = apc + 64'd4;
                end
            end else if (e0[17:16] != 2'b11) begin
                al_valid = 1'b1;
                al_insn  = {16'b0, e0[31:16]};
                al_pop   = 1'b1;
            end else if (al_count >= 3'd2) begin
                // A 32-bit instruction straddling two words.
                al_valid = 1'b1;
                al_pop   = 1'b1;
                al_npc   = apc + 64'd4;
                if (e1f != FLT_NONE) begin
                    al_flt  = e1f;
                    al_tval = apc + 64'd2;
                end else begin
                    al_insn = {e1[15:0], e0[31:16]};
                end
            end
        end
    end
    wire al_deliver = al_valid && d_free && !f_blocked;    // (ID drops it on a redirect)

    // A fetch that misses the ITLB walks only when nothing older remains.
    wire f_walk   = f_miss && f_out == 4'd0 && !d_valid && !x_valid && !m_valid && !al_valid
                 && wk_state == WK_IDLE;

    // ------------------------------------------------------------------
    // ID: decode, and read the registers
    // ------------------------------------------------------------------
    // C: a 16-bit instruction (low bits not 11) is expanded to the 32-bit
    // one it stands for; the fetched form travels on, for mtval and RVFI.
    logic [63:0] d_pc, d_ftval;
    logic [31:0] d_insn;
    logic [1:0]  d_flt;
    wire         d_comp = d_insn[1:0] != 2'b11;
    logic [31:0] d_cexp;
    logic        d_clegal;
    rvc_expand u_rvc (.in(d_insn[15:0]), .out(d_cexp), .legal(d_clegal));
    decoded_t dd;
    decode u_decode (.insn(d_comp ? d_cexp : d_insn), .d(dd));

    // MEM's retiring instruction, which writes the register files.
    decoded_t    m_d;
    logic        rf_we, frf_we;
    logic [63:0] rf_wdata, frf_wdata;

    logic [63:0] rf_rs1, rf_rs2, frf_rs1, frf_rs2, frf_rs3;
    regfile u_regfile (
        .clk, .rs1(dd.rs1), .rs2(dd.rs2), .rs1_data(rf_rs1), .rs2_data(rf_rs2),
        .we(rf_we), .rd(m_d.rd), .rd_data(rf_wdata),
        .dbg_addr(dbg_x_addr), .dbg_data(dbg_x_data)
    );
    fregfile u_fregfile (
        .clk, .rst, .rs1(dd.rs1), .rs2(dd.rs2), .rs3(dd.rs3),
        .rs1_data(frf_rs1), .rs2_data(frf_rs2), .rs3_data(frf_rs3),
        .we(frf_we), .rd(m_d.rd), .rd_data(frf_wdata),
        .dbg_addr(dbg_f_addr), .dbg_data(dbg_f_data)
    );
    // The value retiring at this edge, which the register file shows only after it.
    wire [63:0] d_r1 = rf_we && m_d.rd != 5'd0 && m_d.rd == dd.rs1 ? rf_wdata : rf_rs1;
    wire [63:0] d_r2 = rf_we && m_d.rd != 5'd0 && m_d.rd == dd.rs2 ? rf_wdata : rf_rs2;
    wire [63:0] d_f1 = frf_we && m_d.rd == dd.rs1 ? frf_wdata : frf_rs1;
    wire [63:0] d_f2 = frf_we && m_d.rd == dd.rs2 ? frf_wdata : frf_rs2;
    wire [63:0] d_f3 = frf_we && m_d.rd == dd.rs3 ? frf_wdata : frf_rs3;

    // Static prediction: a JAL, and a branch backwards (a loop's), is
    // taken. ID redirects IF to its target as it passes it on; EX checks.
    wire d_good = d_flt == FLT_NONE && dd.legal && (!d_comp || d_clegal);
    wire d_pred = d_good && (dd.kind == K_JAL || (dd.kind == K_BRANCH && dd.imm[63]));
    assign d_target = d_pc + dd.imm;

    // ------------------------------------------------------------------
    // EX
    // ------------------------------------------------------------------
    logic [63:0] x_pc, x_ftval;
    logic [31:0] x_insn;
    decoded_t    xd;
    logic        x_clegal;
    logic [1:0]  x_flt;
    logic        x_pred;                        // ID guessed it taken
    logic [63:0] x_r1, x_r2, x_f1, x_f2, x_f3;  // operands as ID read them, kept current
    logic        x_started, x_done;             // the multicycle unit's progress
    logic [63:0] x_res;
    logic [4:0]  x_flags;

    // Forwarding from MEM, of a result EX computed (m_result, a register).
    // A result MEM computes itself (a load's, an atomic's, a CSR read)
    // exists only in the cycle it retires, which is when EX's operand
    // registers take it (below): EX waits until then, and uses it a cycle
    // later, so that nothing from the data bus reaches EX's adders and
    // compares in the cycle it arrives.
    logic        m_flt_none;
    wire m_wx    = m_valid && m_flt_none && writes_x(m_d) && m_d.rd != 5'd0;
    wire m_wf    = m_valid && m_flt_none && writes_f(m_d);
    wire m_ready = !(m_d.kind inside {K_LOAD, K_LR, K_SC, K_AMO, K_CSR});
    logic [63:0] m_result;
    wire        m_pend_x = m_wx && !m_ready;
    wire        m_pend_f = m_wf && !m_ready;

    wire [63:0] rs1v  = m_wx && m_ready && m_d.rd == xd.rs1 ? m_result : x_r1;
    wire [63:0] rs2v  = m_wx && m_ready && m_d.rd == xd.rs2 ? m_result : x_r2;
    wire [63:0] frs1v = m_wf && m_ready && m_d.rd == xd.rs1 ? m_result : x_f1;
    wire [63:0] frs2v = m_wf && m_ready && m_d.rd == xd.rs2 ? m_result : x_f2;
    wire [63:0] frs3v = m_wf && m_ready && m_d.rd == xd.rs3 ? m_result : x_f3;

    wire x_fp_r1 = xd.kind == K_FPU && !xd.fp_xs1;
    wire x_fp_r2 = xd.kind == K_FPU || (xd.kind == K_STORE && xd.fp);
    wire x_wait_ops = x_flt == FLT_NONE && (
           (reads_x1(xd) && m_pend_x && m_d.rd == xd.rs1)
        || (reads_x2(xd) && m_pend_x && m_d.rd == xd.rs2)
        || (x_fp_r1 && m_pend_f && m_d.rd == xd.rs1)
        || (x_fp_r2 && m_pend_f && m_d.rd == xd.rs2)
        || (xd.kind == K_FPU && m_pend_f && m_d.rd == xd.rs3));

    wire x_comp   = x_insn[1:0] != 2'b11;
    // An instruction EX may act on: fetched, and a legal encoding (the rest
    // trap in MEM, having done nothing here).
    wire x_good   = x_flt == FLT_NONE && xd.legal && (!x_comp || x_clegal);
    wire [63:0] x_pc_next = x_pc + (x_comp ? 64'd2 : 64'd4);

    logic [63:0] alu_y;
    alu u_alu (
        .op(xd.alu_op), .word(xd.word), .uw(xd.uw), .a(rs1v), .b(xd.use_imm ? xd.imm : rs2v), .y(alu_y)
    );

    logic taken;
    always_comb
        case (xd.funct3)
            3'b000:  taken = rs1v == rs2v;                      // BEQ
            3'b001:  taken = rs1v != rs2v;                      // BNE
            3'b100:  taken = $signed(rs1v) < $signed(rs2v);     // BLT
            3'b101:  taken = $signed(rs1v) >= $signed(rs2v);    // BGE
            3'b110:  taken = rs1v < rs2v;                       // BLTU
            default: taken = rs1v >= rs2v;                      // BGEU
        endcase

    logic        jumps;
    logic [63:0] x_target;      // where a jump or taken branch goes
    always_comb begin
        x_target = x_pc + xd.imm;
        jumps    = 1'b0;
        case (xd.kind)
            K_JAL:    jumps = 1'b1;
            K_JALR:   begin jumps = 1'b1; x_target = (rs1v + xd.imm) & ~64'd1; end
            K_BRANCH: jumps = taken;
            default: ;
        endcase
    end
    wire x_jumps = x_good && jumps;
    // Where ID's guess was wrong: a JALR (never guessed), a JAL not guessed
    // (one that was not good in ID cannot be good here), or a branch whose
    // outcome differs.
    wire x_wrong = x_good && (xd.kind == K_JALR || (xd.kind == K_JAL && !x_pred)
                              || (xd.kind == K_BRANCH && taken != x_pred));
    assign x_redirect_pc = xd.kind == K_BRANCH && !taken ? x_pc_next : x_target;

    // M and F/D: started once the operands are in, then EX waits for done.
    wire x_md  = x_good && xd.kind == K_MULDIV;
    wire x_fpu = x_good && xd.kind == K_FPU;
    logic        md_start, md_done, fpu_start, fpu_done;
    logic [63:0] md_result, fpu_result;
    logic [4:0]  fpu_flags;
    assign md_start  = x_valid && x_md && !x_started && !x_wait_ops && !m_flush;
    assign fpu_start = x_valid && x_fpu && !x_started && !x_wait_ops && !m_flush;
    muldiv u_muldiv (
        .clk, .rst, .start(md_start), .kill(m_flush), .op(md_op_t'(xd.funct3)), .word(xd.word),
        .a(rs1v), .b(rs2v), .done(md_done), .result(md_result)
    );
    // The rounding mode: the instruction's, or frm for 7 (dynamic). Whether
    // it is legal is MEM's question.
    wire [2:0] x_rm = xd.funct3 == 3'd7 ? frm : xd.funct3;
    fpu u_fpu (
        .clk, .rst, .start(fpu_start), .kill(m_flush), .op(xd.fp_op), .fmt(xd.fp_fmt), .sfmt(xd.fp_sfmt),
        .idx(xd.rs1), .rm(x_rm),
        .funct3(xd.funct3), .neg(xd.fp_neg), .ity(xd.fp_int),
        .a(xd.fp_xs1 ? rs1v : frs1v), .b(frs2v), .c(frs3v),
        .done(fpu_done), .result(fpu_result), .flags(fpu_flags)
    );
    wire        x_unit_done = x_started && (x_md ? md_done : fpu_done);
    wire [63:0] x_unit_res  = x_done ? x_res : x_md ? md_result : fpu_result;
    wire [4:0]  x_unit_fl   = x_done ? x_flags : x_md ? 5'b0 : fpu_flags;

    // A load's or store's address, pointer-masked (Ssnpm): in U (MPRV
    // applied), unless MXR is set, senvcfg.PMM replaces the top 7 or 16
    // bits with copies of the next one under translation, else zeros.
    wire [63:0] ea_raw = rs1v + xd.imm;
    wire        pm_on  = d_priv == PRIV_U && !mxr && pmm[1];
    logic [63:0] x_ea;
    always_comb
        if (!pm_on)      x_ea = ea_raw;
        else if (pmm[0]) x_ea = satp_sv39 ? {{16{ea_raw[47]}}, ea_raw[47:0]} : {16'b0, ea_raw[47:0]};
        else             x_ea = satp_sv39 ? {{7{ea_raw[56]}}, ea_raw[56:0]} : {7'b0, ea_raw[56:0]};
    wire [3:0]  x_size      = 4'd1 << xd.funct3[1:0];

    // The exception, if any, the instruction raises before it reaches the
    // bus: its fetch fault, or one of its own. It is decided here and
    // carried to MEM, which only acts on it. The CSR state it depends on
    // cannot change before the instruction retires, since anything that
    // changes it (a CSR write, a trap, MRET, SRET) flushes whatever is
    // behind it. Misaligned loads and stores are not exceptions here:
    // Zicclsm, and the bus takes them. Translation and PMP come in MEM.
    wire x_cbo = xd.kind == K_CBO;
    wire x_atomic = xd.kind == K_LR || xd.kind == K_SC || xd.kind == K_AMO;
    // CSRRS/CSRRC with rs1 = x0 (or a zero immediate) only read, so they
    // may touch a read-only CSR; CSRRW always writes.
    wire x_csr_writes = xd.csr_op == CSR_RW || xd.rs1 != 5'd0;
    wire x_csr_illegal = !x_csr_exists
                      || priv < xd.csr_addr[9:8]                         // too privileged
                      || x_csr_denied                                    // counteren, TVM
                      || (x_csr_writes && xd.csr_addr[11:10] == 2'b11);  // read-only
    // The rounding mode: 5 and 6 are reserved, and so is a dynamic one
    // when frm holds 5 to 7: an instruction that rounds is then illegal,
    // as in Spike.
    wire x_rm_bad = x_rm > 3'd4;

    logic        x_exc;
    logic [63:0] x_exc_cause, x_exc_tval;
    always_comb begin
        x_exc       = 1'b0;
        x_exc_cause = CAUSE_ILLEGAL;
        x_exc_tval  = {32'b0, x_insn};
        if (x_flt != FLT_NONE) begin
            x_exc       = 1'b1;
            x_exc_cause = x_flt == FLT_PAGE ? CAUSE_FETCH_PAGE : CAUSE_FETCH_ACCESS;
            x_exc_tval  = x_ftval;
        end else if (!xd.legal || (x_comp && !x_clegal)
            || (xd.kind == K_CSR && x_csr_illegal)
            || (xd.kind == K_MRET && priv != PRIV_M)
            || (xd.kind == K_SRET && (priv == PRIV_U || (priv == PRIV_S && tsr)))
            || (xd.kind == K_SFENCE_VMA && (priv == PRIV_U || (priv == PRIV_S && tvm)))
            || (xd.kind == K_SFENCE_INVAL && priv == PRIV_U)
            // The CBOs need menvcfg's (and in U senvcfg's) enable; WRS.NTO
            // is illegal below M under TW.
            || (x_cbo && (xd.rs2[2] ? !cbze_ok : xd.rs2 == 5'd0 ? !cbie_ok : !cbcfe_ok))
            || (xd.kind == K_WRS && tw && priv != PRIV_M)
            // F and D need FS on, and a valid rounding mode where they round.
            || (xd.fp && (fs_off || (xd.fp_use_rm && x_rm_bad)))
            // With S, WFI is always illegal in U; TW makes it so in S too.
            || (xd.kind == K_WFI && (priv == PRIV_U || (priv == PRIV_S && tw)))) begin
            x_exc = 1'b1;
        end else if (xd.kind == K_ECALL) begin
            x_exc       = 1'b1;
            x_exc_cause = priv == PRIV_M ? CAUSE_ECALL_M : priv == PRIV_S ? CAUSE_ECALL_S : CAUSE_ECALL_U;
            x_exc_tval  = '0;
        end else if (xd.kind == K_EBREAK) begin
            x_exc       = 1'b1;
            x_exc_cause = CAUSE_BREAKPOINT;
            x_exc_tval  = x_pc;
        end else if (x_atomic && (xd.funct3[0] ? x_ea[2:0] != 3'd0 : x_ea[1:0] != 2'd0)) begin
            // Zicclsm does not cover A: a misaligned LR, SC or AMO traps,
            // before translation or PMP, as on the interpreter. (Spike
            // raises an access fault instead, which the spec also allows;
            // the checker resyncs after one.)
            x_exc       = 1'b1;
            x_exc_cause = xd.kind == K_LR ? CAUSE_LOAD_MISALIGNED : CAUSE_STORE_MISALIGNED;
            x_exc_tval  = x_ea;
        end
    end
    wire [63:0] x_size_mask = xd.funct3[1:0] == 2'd3 ? '1 : ~({64{1'b1}} << (8 * x_size));

    logic [63:0] x_result;
    always_comb
        case (xd.kind)
            K_LUI:          x_result = xd.imm;
            K_AUIPC:        x_result = x_pc + xd.imm;
            K_JAL, K_JALR:  x_result = x_pc_next;
            K_MULDIV, K_FPU: x_result = x_unit_res;
            default:        x_result = alu_y;
        endcase

    // EX moves on when its operands are in, its unit (if any) is done, and
    // MEM is free by the edge.
    wire m_accept = !m_valid || retire;
    wire x_ready  = x_valid && !x_wait_ops && (!(x_md || x_fpu) || x_done || x_unit_done);
    wire x_go     = x_ready && m_accept && !m_flush;
    assign x_redirect = x_go && x_wrong;
    wire d_go     = d_valid && (!x_valid || x_go) && !redirect_xm;
    assign d_redirect = d_go && d_pred;
    assign d_free = !d_valid || d_go;

    // ------------------------------------------------------------------
    // MEM
    // ------------------------------------------------------------------
    mstate_t     m_state;
    logic [63:0] m_pc, m_next_pc, m_rs1, m_rs2;
    logic [31:0] m_insn;
    logic        m_exc;         // EX's verdict: the step traps with ...
    logic [63:0] m_exc_cause, m_exc_tval;   // ... this cause and tval
    logic [1:0]  m_flt;
    logic [4:0]  m_flags;
    logic        sleep;         // a WFI retired and waits for an interrupt
    logic [63:0] order;
    // The data access: its virtual address (pointer-masked), the address
    // before masking (RVFI's, as Spike logs it), the bytes to store, and
    // (under translation) the physical page of each piece.
    logic [63:0] mem_va, mem_raw, mem_wdata;
    logic [43:0] dpage0, dpage1;
    logic        piece;         // XL, CHK: the piece being checked
    logic        bp;            // REQ, WAIT: the piece on the bus
    logic [63:0] lo_bytes;      // the first piece's bytes, of a load that crosses a page
    logic [2:0]  cz;            // CBO.ZERO: the doubleword being written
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
    logic        irq_now;       // this step is an interrupt
    // What FIN retires: a trap with this cause and tval, or else a failed
    // SC (rd = 1) or a CBO that is done.
    logic        fin_trap;
    logic [63:0] fin_cause, fin_tval;

    assign m_flt_none = m_flt == FLT_NONE;
    wire m_live  = m_valid && !sleep;
    wire m_first = m_live && m_state == M_NEW;
    assign irq_sample = m_first;
    assign sleeping   = sleep;

    // The CBOs: translated and checked as one byte at x[rs1], as Spike
    // does. CBO.ZERO as a store, the others as a load whose faults are a
    // store's; then CBO.ZERO writes the 64-byte block, a doubleword at a time.
    wire        is_cbo   = m_d.kind == K_CBO;
    wire        cbo_zero = is_cbo && m_d.rs2[2];
    wire [3:0]  mem_size = is_cbo ? 4'd1 : 4'd1 << m_d.funct3[1:0];   // a load's or store's width
    // What PMP and the walk check as a store: stores, SCs and AMOs (which
    // need W, and W implies R), so an AMO's faults are all store/AMO faults.
    wire        writes_mem  = m_d.kind == K_STORE || m_d.kind == K_SC || m_d.kind == K_AMO || cbo_zero;
    wire        store_fault = writes_mem || is_cbo;    // faults are a store's
    wire        is_atomic   = m_d.kind == K_LR || m_d.kind == K_SC || m_d.kind == K_AMO;
    wire        is_mem      = m_d.kind == K_LOAD || m_d.kind == K_STORE || is_atomic || is_cbo;

    // ------------------------------------------------------------------
    // The data access's pieces: one, or two when it crosses a 4 KiB page
    // (Zicclsm), each translated and checked on its own and each its own
    // bus access, with the bytes joined again. (Atomics are aligned, so
    // never cross.)
    // ------------------------------------------------------------------
    // At most 8 bytes, so only an access in a page's last doubleword can
    // cross: that is all the 12-bit sum would say.
    // These depend on mem_va and the instruction alone, and nothing needs
    // them before CHK, so they are registered: from MEM's second cycle on
    // they are the step's own.
    wire [3:0]  end_dw   = {1'b0, mem_va[2:0]} + mem_size;
    wire        cross_c  = mem_va[11:3] == '1 && end_dw > 4'd8;
    wire [3:0]  len0_c   = cross_c ? 4'd8 - {1'b0, mem_va[2:0]} : mem_size;
    logic        crossing;
    logic [3:0]  len0, len1;
    logic [63:0] va1, len0_mask;
    always_ff @(posedge clk) begin
        crossing  <= cross_c;
        len0      <= len0_c;
        len1      <= mem_size - len0_c;
        va1       <= {mem_va[63:12] + 52'd1, 12'b0};
        len0_mask <= ~({64{1'b1}} << {len0_c, 3'b000});
    end

    // A CSR instruction reads in its first cycle (into csr_old) and writes
    // and retires in the next (CSR), so that the read's wide mux and the
    // write's legalizing are not one path. Its sample of the interrupt
    // lines is held (rtl/csr.sv), so a read of mip is the step's own.
    logic [63:0] csr_old;
    wire [63:0] csr_operand = m_d.csr_imm ? {59'b0, m_d.rs1} : m_rs1;
    wire        csr_writes  = m_d.csr_op == CSR_RW || m_d.rs1 != 5'd0;
    always_comb
        case (m_d.csr_op)
            CSR_RW:  csr_wdata = csr_operand;
            CSR_RS:  csr_wdata = csr_old | csr_operand;
            default: csr_wdata = csr_old & ~csr_operand;
        endcase

    // The piece in hand, translated by the DTLB (or, on a miss or a hit
    // whose bits refuse it, by a walk). NEW only looks; XL walks.
    wire m_access = m_first && !irq_take && !m_exc && is_mem;
    wire in_xl    = m_live && m_state == M_XL;
    wire in_chk   = m_live && m_state == M_CHK;
    wire [63:0] dchk_va = piece ? va1 : mem_va;
    logic        dtlb_hit;
    logic [43:0] dtlb_ppn;
    logic [5:0]  dtlb_perm;
    tlb #(.ENTRIES(DTLB_ENTRIES)) u_dtlb (
        .clk, .rst, .flush(tlb_flush), .va(dchk_va),
        .hit(dtlb_hit), .ppn(dtlb_ppn), .perm(dtlb_perm),
        .fill(wk_ok && !wk_fetch), .fill_vpn(wk_va[38:12]), .fill_lvl(wk_lvl),
        .fill_ppn(fill_ppn), .fill_perm(pte_perm)
    );
    wire dtlb_ok   = dtlb_hit && !perm_bad(dtlb_perm, 1'b0, writes_mem, d_priv == PRIV_S, sum, mxr);
    wire dchk_walk = in_xl && xl_d && !dtlb_ok;
    wire [63:0] pa0      = xl_d ? {8'b0, dpage0, mem_va[11:0]} : mem_va;
    wire [63:0] pa1      = xl_d ? {8'b0, dpage1, 12'b0} : va1;

    wire sc_ok = res_valid && res_d == m_d.funct3[0] && res_dw == pa0[63:3];

    // Loads: the bus returns the bytes right-aligned and unextended; a load
    // that crossed a page has its first piece's bytes in lo_bytes.
    wire [63:0] ld_bytes = bp ? (lo_bytes & len0_mask) | (dmem_rsp_rdata << {len0, 3'b000})
                              : dmem_rsp_rdata;
    logic [63:0] load_value;
    always_comb
        case (m_d.funct3)
            3'b000:  load_value = {{56{ld_bytes[7]}},  ld_bytes[7:0]};     // LB
            3'b001:  load_value = {{48{ld_bytes[15]}}, ld_bytes[15:0]};    // LH
            3'b010:  load_value = {{32{ld_bytes[31]}}, ld_bytes[31:0]};    // LW
            3'b100:  load_value = {56'b0, ld_bytes[7:0]};                  // LBU
            3'b101:  load_value = {48'b0, ld_bytes[15:0]};                 // LHU
            3'b110:  load_value = {32'b0, ld_bytes[31:0]};                 // LWU
            default: load_value = ld_bytes;                                // LD
        endcase

    wire [63:0] size_mask = m_d.funct3[1:0] == 2'd3 ? '1 : ~({64{1'b1}} << (8 * mem_size));

    // An AMO's operation, on the value loaded (sign-extended for W) and
    // rs2. For W, rs2 is sign-extended too: signed and unsigned order of
    // the low words are both kept, and only the low word is stored.
    wire [63:0] amo_b = m_d.funct3[0] ? m_rs2 : {{32{m_rs2[31]}}, m_rs2[31:0]};
    logic [63:0] amo_new;
    always_comb
        case (m_d.amo_op)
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
    // The walk (Sv39, with Svade, Svpbmt and Svnapot), for either TLB
    // ------------------------------------------------------------------
    wire [1:0]  wk_priv  = wk_fetch ? priv : d_priv;
    wire [8:0]  wk_vpn   = wk_lvl == 2'd2 ? wk_va[38:30] : wk_lvl == 2'd1 ? wk_va[29:21] : wk_va[20:12];
    wire [63:0] pte_addr = {8'b0, wk_ppn, wk_vpn, 3'b000};
    // Bits 63:39 must all equal bit 38.
    wire        canonical = wk_va[63:38] == '0 || wk_va[63:38] == '1;

    /* verilator lint_off UNUSEDSIGNAL */
    logic [63:0] pte;                       // the PTE read, judged in CHK; G (5) and RSW (9:8) unused
    /* verilator lint_on UNUSEDSIGNAL */
    logic        pte_err;                   // ... or the bus refused the read
    assign pte_ppn = pte[53:10];
    assign pte_n   = pte[63];
    wire        pte_v = pte[0], pte_r = pte[1], pte_w = pte[2], pte_x = pte[3];
    wire        pte_u = pte[4], pte_a = pte[6], pte_d = pte[7];
    wire [1:0]  pte_pbmt = pte[62:61];
    assign pte_perm = {pte_d, pte_a, pte_u, pte_x, pte_w, pte_r};
    // What the TLBs hold: a Svnapot leaf as the 4 KiB page walked (see rtl/tlb.sv).
    assign fill_ppn = pte_n ? {pte_ppn[43:4], wk_va[15:12]} : pte_ppn;
    // Reserved bits (60:54), and a PBMT that is reserved or not enabled,
    // fault anywhere.
    wire        pte_bad = pte[60:54] != '0 || (pte_pbmt != 2'd0 && !pbmte) || pte_pbmt == 2'd3;
    wire        pte_table = pte_v && !pte_r && !pte_w && !pte_x;
    // A pointer to the next level: D, A, U, N and PBMT are reserved in one,
    // and there is no level below 0.
    wire        table_bad = pte_d || pte_a || pte_u || pte_n || pte_pbmt != 2'd0 || wk_lvl == 2'd0;
    wire        leaf_bad  =
        perm_bad(pte_perm, wk_fetch, wk_store, wk_priv == PRIV_S, sum, mxr)
        || !pte_v || (!pte_r && pte_w)
        // Svnapot: only a 64 KiB page at level 0 (PPN[3:0] = 1000).
        || (pte_n && (wk_lvl != 2'd0 || pte_ppn[3:0] != 4'b1000))
        // A superpage's PPN must be aligned to its size.
        || (wk_lvl == 2'd2 && pte_ppn[17:0] != '0) || (wk_lvl == 2'd1 && pte_ppn[8:0] != '0);

    wire wk_chk = wk_state == WK_CHK;
    // PMP judges the PTE's address in a cycle of its own (PMP), and the
    // read goes out from registers in the next (REQ).
    wire wk_req = wk_state == WK_REQ;
    // A PTE read PMP refuses, or that the bus errors on, is an access fault
    // of the original access's kind; anything wrong with the table itself
    // (or a non-canonical address) is a page fault.
    assign wk_fault = (wk_state == WK_PMP && (!canonical || !pmp_d_ok))
                   || (wk_chk && (pte_err || pte_bad || (pte_table ? table_bad : leaf_bad)));
    assign wk_fault_page = wk_state == WK_PMP ? !canonical : !pte_err;
    assign wk_ok = wk_chk && !pte_err && !pte_bad && !pte_table && !leaf_bad;

    // PMP's data port: a PTE read (an S-mode load, as the spec has it),
    // else the piece CHK checks.
    always_comb begin
        if (wk_state == WK_PMP) begin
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
    // Retirement: what this cycle's edge commits, if anything
    // ------------------------------------------------------------------
    // The step retiring now made a data access (RVFI's mem_* fields). Not
    // CBO.ZERO's: Spike logs none for it.
    wire mem_step = (m_state == M_WAIT && !is_cbo) || m_state == M_AMO_ST_WAIT;
    // FS Dirty and fflags, for an FP instruction that retires (not traps):
    // from the FPU, or a load into an f register.
    assign fp_dirty = retire && !trap && m_d.fp_dirty && (m_d.kind == K_FPU || m_d.kind == K_LOAD);
    assign fp_flags = m_d.kind == K_FPU ? m_flags : 5'b0;
    wire [7:0]  vec_sum       = {1'b0, trap_base[6:0]} + {1'b0, irq_code, 2'b00};
    always_comb begin
        retire     = 1'b0;
        trap       = 1'b0;
        trap_cause = m_exc_cause;
        trap_tval  = m_exc_tval;
        mret       = 1'b0;
        sret       = 1'b0;
        csr_we     = 1'b0;
        rf_we      = 1'b0;
        rf_wdata   = m_result;
        frf_we     = 1'b0;
        frf_wdata  = m_result;
        next_pc    = m_next_pc;
        irq_now    = 1'b0;

        if (m_first && irq_take) begin
            retire     = 1'b1;
            trap       = 1'b1;
            irq_now    = 1'b1;
            trap_cause = {1'b1, 58'b0, irq_code};
            trap_tval  = '0;
        end else if (m_first && m_exc) begin
            retire = 1'b1;
            trap   = 1'b1;
        end else if (m_first && !is_mem && m_d.kind != K_CSR) begin
            retire = 1'b1;
            case (m_d.kind)
                K_ALU, K_LUI, K_AUIPC, K_JAL, K_JALR, K_MULDIV:
                         rf_we = 1'b1;
                K_MRET:  begin mret = 1'b1; next_pc = mepc; end
                K_SRET:  begin sret = 1'b1; next_pc = sepc; end
                K_FPU:   begin frf_we = m_d.fp_wf; rf_we = !m_d.fp_wf; end
                // BRANCH, FENCE, the SFENCEs, WFI (which then waits)
                default: ;
            endcase
        end else if (m_valid) begin
            case (m_state)
                M_CSR: begin
                    retire   = 1'b1;
                    rf_we    = 1'b1;
                    rf_wdata = csr_old;
                    csr_we   = csr_writes;
                end
                M_FIN: begin
                    retire = 1'b1;
                    if (fin_trap) begin
                        trap       = 1'b1;
                        trap_cause = fin_cause;
                        trap_tval  = fin_tval;
                    end else if (m_d.kind == K_SC) begin
                        rf_we    = 1'b1;
                        rf_wdata = 64'd1;
                    end
                end
                M_WAIT:
                    // An AMO's load goes on to its store, and a crossing
                    // access's first piece to its second, unless it faulted.
                    if (dmem_rsp_valid && (dmem_rsp_err || (m_d.kind != K_AMO && (bp || !crossing)
                                                            && !(cbo_zero && cz != 3'd7)))) begin
                        retire = 1'b1;
                        if (dmem_rsp_err) begin
                            trap       = 1'b1;
                            trap_cause = store_fault ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS;
                            trap_tval  = bp ? va1 : mem_va;
                        end else if (m_d.kind == K_LOAD && m_d.fp) begin
                            // FLW and FLH NaN-box their value.
                            frf_we    = 1'b1;
                            frf_wdata = m_d.funct3[1:0] == 2'd3 ? ld_bytes
                                      : m_d.funct3[1:0] == 2'd2 ? {32'hFFFF_FFFF, ld_bytes[31:0]}
                                                                : {48'hFFFF_FFFF_FFFF, ld_bytes[15:0]};
                        end else if (m_d.kind == K_LOAD || m_d.kind == K_LR) begin
                            rf_we    = 1'b1;
                            rf_wdata = load_value;
                        end else if (m_d.kind == K_SC) begin
                            rf_we    = 1'b1;
                            rf_wdata = '0;
                        end
                    end
                M_AMO_ST_WAIT:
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
        end
        // The vector's offset is under 128, so the add is 8 bits wide and
        // the base's upper bits, plus one, are ready before any trap is.
        if (trap) next_pc = irq_now && trap_vec
                          ? {vec_sum[7] ? trap_base_hi1 : trap_base[63:7], vec_sum[6:0]}
                          : trap_base;
    end

    // CHK: what PMP and the rest decide for the piece in hand. Anything but
    // a request goes through FIN.
    logic        chk_fin, chk_trap;
    logic [63:0] chk_cause, chk_tval;
    always_comb begin
        chk_fin   = 1'b1;
        chk_trap  = 1'b1;
        chk_cause = store_fault ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS;
        chk_tval  = mem_va;
        if (!pmp_d_ok) begin
            chk_tval = piece ? va1 : mem_va;
        end else if (is_cbo && pa0 < MEM_BASE) begin
            // Only memory has blocks to manage, as in Spike.
            chk_cause = CAUSE_STORE_ACCESS;
        end else if (is_cbo && !cbo_zero) begin
            // CLEAN, FLUSH, INVAL: with no cache, done.
            chk_trap = 1'b0;
        end else if ((m_d.kind == K_LR || m_d.kind == K_SC) && pa0 < MEM_BASE) begin
            // LR and SC need memory that can be reserved, as in Spike: on
            // a device they fault without touching it (an SC even when it
            // would have failed anyway).
            chk_cause = m_d.kind == K_LR ? CAUSE_LOAD_ACCESS : CAUSE_STORE_ACCESS;
        end else if (m_d.kind == K_SC && !sc_ok) begin
            // No reservation: the SC fails, having been translated and
            // checked as its store, as in Spike.
            chk_trap = 1'b0;
        end else begin
            chk_fin  = 1'b0;
            chk_trap = 1'b0;
        end
    end

    // What younger instructions were fetched or decided under changes:
    // CSRs (privilege, translation, PMP, interrupts, frm and the rest),
    // MRET and SRET, FENCE.I (the instructions themselves), SFENCE.VMA
    // (their translation), and WFI, which waits.
    wire m_serial = m_d.kind inside {K_CSR, K_MRET, K_SRET, K_SFENCE_VMA, K_WFI}
                 || (m_d.kind == K_FENCE && m_d.funct3[0]);
    assign m_flush   = retire && (trap || m_serial);
    always_ff @(posedge clk) f_settle <= !rst && retire && !trap && m_d.kind == K_CSR;
    assign tlb_flush = retire && !trap
                    && (m_d.kind == K_SFENCE_VMA || (csr_we && m_d.csr_addr == CSR_SATP));

    // CSR file, privilege and PMP.
    csr u_csr (
        .clk, .rst,
        .addr(m_d.csr_addr), .rdata(csr_rdata),
        .we(csr_we), .wdata(csr_wdata), .wresult(csr_wresult),
        .x_addr(xd.csr_addr), .x_exists(x_csr_exists), .x_denied(x_csr_denied),
        .retired(retire && !trap), .mtime,
        .trap, .trap_cause, .trap_tval, .trap_epc(m_pc), .trap_base, .trap_vec, .trap_base_hi1,
        .mret, .sret, .mepc_out(mepc), .sepc_out(sepc),
        .irq_mei, .irq_mti, .irq_msi, .irq_sei, .sample(irq_sample), .step(retire),
        .mip_out(mip_lines),
        .priv, .tw, .tsr, .tvm, .d_priv(d_priv_c), .satp_sv39, .satp_ppn, .sum, .mxr, .pbmte,
        .cbcfe_ok, .cbie_ok, .cbze_ok, .pmm,
        .wake, .irq_take, .irq_code,
        .fs_off, .frm, .fp_dirty, .fp_flags,
        .i_addr(i_pa), .i_ok(pmp_i_ok), .ip_page(i_pa[63:12]), .ip_ok(pmp_ip_ok), .ip_part(pmp_ip_part),
        .d_addr(chk_addr), .d_size(chk_size), .d_store(chk_store), .d_check_priv(chk_priv),
        .d_ok(pmp_d_ok),
        .dbg_addr(dbg_csr_addr), .dbg_data(dbg_csr_data), .dbg_exists(dbg_csr_exists)
    );
    assign dbg_priv = priv;

    // ------------------------------------------------------------------
    // The data bus: the walker's PTE reads, or MEM's access
    // ------------------------------------------------------------------
    wire m_req = m_valid && (m_state == M_REQ || m_state == M_AMO_ST);
    // Requests go out from registers alone (REQ), never in CHK's cycle,
    // so that PMP's compares do not lead to the bus.
    assign dmem_req_valid = wk_req || m_req;
    assign dmem_req_addr  = wk_state == WK_REQ ? pte_addr : cbo_zero ? {pa0[63:6], cz, 3'b000}
                          : bp ? pa1 : pa0;
    assign dmem_req_size  = wk_state == WK_REQ ? 4'd8 : cbo_zero ? 4'd8 : bp ? len1 : len0;
    assign dmem_req_we    = wk_state != WK_REQ
                         && (m_state == M_AMO_ST
                             || (m_state == M_REQ
                                 && (m_d.kind == K_STORE || m_d.kind == K_SC || cbo_zero)));
    assign dmem_req_wdata = cbo_zero ? '0 : bp ? mem_wdata >> {len0, 3'b000} : mem_wdata;

    // ------------------------------------------------------------------
    // State
    // ------------------------------------------------------------------
    always_ff @(posedge clk) begin
        rvfi_valid <= 1'b0;
        if (rst) begin
            fpc          <= {boot_addr[63:2], 2'b00};
            ft_valid     <= 1'b0;
            fp_valid     <= 1'b0;
            fw_valid     <= 1'b0;
            apc          <= boot_addr;
            f_out        <= '0;
            f_drop       <= '0;
            f_hold       <= 1'b0;
            f_hold_stale <= 1'b0;
            f_stop       <= 1'b0;
            f_blocked    <= 1'b0;
            f_pfault     <= FLT_NONE;
            fq_head      <= '0;
            fq_count     <= '0;
            d_valid      <= 1'b0;
            x_valid      <= 1'b0;
            x_started    <= 1'b0;
            x_done       <= 1'b0;
            m_valid      <= 1'b0;
            m_state      <= M_NEW;
            wk_state     <= WK_IDLE;
            sleep        <= 1'b0;
            res_valid    <= 1'b0;
            piece        <= 1'b0;
            bp           <= 1'b0;
            order        <= '0;
        end else begin
            // ---------------- IF and IA ----------------
            f_out  <= f_out + 4'(f_acc) - 4'(imem_rsp_valid);
            f_hold <= imem_req_valid && !imem_req_ready;
            if (imem_req_valid && !imem_req_ready && !f_hold) f_hold_addr <= imem_req_addr;
            // A request held at a redirect, or made in its cycle, is stale.
            f_hold_stale <= imem_req_valid && !imem_req_ready && ((f_hold && f_hold_stale) || redirect);
            if (!ft_valid) begin
                ft_valid <= 1'b1;
                ft_ok    <= itlb_ok;
                ft_ppn   <= itlb_ppn;
            end
            if (!fp_valid && (!xl_i || ft_valid) && !f_settle) begin
                fp_valid <= 1'b1;
                fp_ok    <= pmp_ip_ok;
                fp_part  <= pmp_ip_part;
            end
            fw_ok    <= pmp_i_ok;
            fw_valid <= (!xl_i || ft_valid) && !f_settle && !f_adv && !redirect && !(wk_ok && wk_fetch);
            if (wk_ok && wk_fetch) begin
                ft_valid <= 1'b0;
                fp_valid <= 1'b0;
            end
            // The queue's tail slot is written even in a redirect's cycle,
            // when the count empties and nothing reads it, so that the
            // write does not wait on what decides a redirect.
            if (in_push) begin
                fq_word[fq_tail] <= in_word;
                fq_flt[fq_tail]  <= in_flt;
            end
            if (redirect) begin
                // A jump or branch within the page keeps its translation;
                // anything from MEM may have changed the privilege, satp
                // or the TLB. Each target is compared on its own, so that
                // what decides a trap does not lead into the compare.
                if (m_flush || (x_redirect ? x_redirect_pc[63:12] != fpc[63:12]
                                           : d_target[63:12] != fpc[63:12])) begin
                    ft_valid <= 1'b0;
                    fp_valid <= 1'b0;
                end
                fpc       <= {redirect_pc[63:2], 2'b00};
                apc       <= redirect_pc;
                f_drop    <= f_out + 4'(f_acc) - 4'(imem_rsp_valid);
                f_stop    <= 1'b0;
                f_blocked <= 1'b0;
                f_pfault  <= FLT_NONE;
                fq_count  <= '0;
            end else begin
                if (f_adv) fpc <= fpc + 64'd4;
                if (f_adv && fpc[11:2] == '1) begin
                    ft_valid <= 1'b0;
                    fp_valid <= 1'b0;
                end
                f_drop <= f_drop - 4'(imem_rsp_valid && f_drop != 4'd0) + 4'(f_acc && f_hold && f_hold_stale);
                if (f_deny) f_pfault <= FLT_ACCESS;
                if (wk_fault && wk_fetch) f_pfault <= wk_fault_page ? FLT_PAGE : FLT_ACCESS;

                if (flt_push) begin
                    f_pfault <= FLT_NONE;
                    f_stop   <= 1'b1;
                end
                fq_head  <= fq_head + 2'(al_deliver && al_pop);
                fq_count <= fq_count + 3'(in_push) - 3'(al_deliver && al_pop);
                if (al_deliver) begin
                    apc <= al_npc;
                    if (al_flt != FLT_NONE) f_blocked <= 1'b1;
                end
            end

            // ---------------- ID ----------------
            if (redirect) begin
                d_valid <= 1'b0;
            end else if (d_free) begin
                d_valid <= al_deliver;
                d_pc    <= apc;
                d_insn  <= al_insn;
                d_flt   <= al_flt;
                d_ftval <= al_tval;
            end

            // ---------------- EX ----------------
            if (m_flush) begin
                x_valid   <= 1'b0;
                x_started <= 1'b0;
                x_done    <= 1'b0;
            end else if (!x_valid || x_go) begin
                x_valid   <= d_go;
                x_started <= 1'b0;
                x_done    <= 1'b0;
                x_pc      <= d_pc;
                x_insn    <= d_insn;
                xd        <= dd;
                x_clegal  <= d_clegal;
                x_flt     <= d_flt;
                x_ftval   <= d_ftval;
                x_pred    <= d_pred;
                x_r1      <= d_r1;
                x_r2      <= d_r2;
                x_f1      <= d_f1;
                x_f2      <= d_f2;
                x_f3      <= d_f3;
            end else begin
                // EX holds: keep its operands current with what retires.
                if (rf_we && m_d.rd != 5'd0) begin
                    if (m_d.rd == xd.rs1) x_r1 <= rf_wdata;
                    if (m_d.rd == xd.rs2) x_r2 <= rf_wdata;
                end
                if (frf_we) begin
                    if (m_d.rd == xd.rs1) x_f1 <= frf_wdata;
                    if (m_d.rd == xd.rs2) x_f2 <= frf_wdata;
                    if (m_d.rd == xd.rs3) x_f3 <= frf_wdata;
                end
                if (md_start || fpu_start) x_started <= 1'b1;
                if (x_unit_done) begin
                    x_done  <= 1'b1;
                    x_res   <= x_unit_res;
                    x_flags <= x_unit_fl;
                end
            end

            // ---------------- MEM ----------------
            if (m_flush) begin
                m_valid <= 1'b0;
            end else if (retire || !m_valid) begin
                m_valid <= x_go;
                m_state <= M_NEW;
                piece   <= 1'b0;
                bp      <= 1'b0;
                cz      <= '0;
                m_pc      <= x_pc;
                m_insn    <= x_insn;
                m_d       <= xd;
                m_flt     <= x_flt;
                m_exc       <= x_exc;
                m_exc_cause <= x_exc_cause;
                m_exc_tval  <= x_exc_tval;
                m_result  <= x_result;
                m_flags   <= x_unit_fl;
                m_next_pc <= x_jumps ? x_target : x_pc_next;
                m_rs1     <= rs1v;
                m_rs2     <= rs2v;
                mem_va    <= x_ea;
                mem_raw   <= ea_raw;
                mem_wdata <= (xd.fp ? frs2v : rs2v) & x_size_mask;
            end else begin
                case (m_state)
                    // The first piece's lookup, which only a hit uses: a
                    // walk waits for XL, once the step is sure to make the
                    // access (no interrupt, no exception).
                    M_NEW: if (m_access) begin
                        dpage0  <= dtlb_ppn;
                        m_state <= !xl_d || dtlb_ok ? M_CHK : M_XL;
                    end else if (m_first && !irq_take && !m_exc && m_d.kind == K_CSR) begin
                        csr_old <= csr_rdata;
                        m_state <= M_CSR;
                    end
                    M_XL: if (in_xl && !dchk_walk) begin
                        if (piece) dpage1 <= dtlb_ppn;
                        else       dpage0 <= dtlb_ppn;
                        m_state <= M_CHK;
                    end else if (dchk_walk) begin
                        m_state <= M_WALK;
                    end
                    M_WALK: if (wk_ok) begin
                        m_state <= M_XL;
                    end else if (wk_fault) begin
                        fin_trap  <= 1'b1;
                        fin_cause <= wk_fault_page ? (store_fault ? CAUSE_STORE_PAGE : CAUSE_LOAD_PAGE)
                                                   : (store_fault ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS);
                        fin_tval  <= wk_va;
                        m_state   <= M_FIN;
                    end
                    M_CHK: if (in_chk) begin
                        if (chk_fin) begin
                            fin_trap  <= chk_trap;
                            fin_cause <= chk_cause;
                            fin_tval  <= chk_tval;
                            m_state   <= M_FIN;
                        end else if (!piece && crossing) begin
                            piece   <= 1'b1;
                            m_state <= M_XL;
                        end else begin
                            m_state <= M_REQ;
                        end
                    end
                    M_REQ: if (dmem_req_ready) m_state <= M_WAIT;
                    M_WAIT: if (dmem_rsp_valid) begin
                        if (!bp && crossing) begin
                            lo_bytes <= dmem_rsp_rdata;
                            bp       <= 1'b1;
                            m_state  <= M_REQ;
                        end else if (cbo_zero && cz != 3'd7) begin
                            cz      <= cz + 3'd1;
                            m_state <= M_REQ;
                        end else begin    // an AMO's load
                            amo_old   <= load_value;
                            amo_raw   <= dmem_rsp_rdata & size_mask;
                            mem_wdata <= amo_new & size_mask;
                            m_state   <= M_AMO_ST;
                        end
                    end
                    M_AMO_ST: if (dmem_req_ready) m_state <= M_AMO_ST_WAIT;
                    default: ;
                endcase
            end

            // A retired WFI waits until an interrupt is pending and enabled
            // in mie, as Spike and the interpreter do; the next instruction
            // to reach MEM then takes it, or runs.
            if (retire && !trap && m_d.kind == K_WFI && !wake) sleep <= 1'b1;
            else if (wake) sleep <= 1'b0;

            // ---------------- the walker ----------------
            case (wk_state)
                WK_IDLE: if (f_walk || dchk_walk) begin
                    wk_va    <= f_walk ? fpc : dchk_va;
                    wk_lvl   <= 2'd2;
                    wk_ppn   <= satp_ppn;
                    wk_fetch <= f_walk;
                    wk_store <= !f_walk && writes_mem;
                    wk_state <= WK_PMP;
                end
                WK_PMP: wk_state <= wk_fault ? WK_IDLE : WK_REQ;
                WK_REQ: if (dmem_req_ready) wk_state <= WK_WAIT;
                WK_WAIT: if (dmem_rsp_valid) begin
                    pte      <= dmem_rsp_rdata;
                    pte_err  <= dmem_rsp_err;
                    wk_state <= WK_CHK;
                end
                default: begin  // WK_CHK
                    if (wk_fault || wk_ok) begin
                        wk_state <= WK_IDLE;
                    end else begin
                        wk_ppn   <= pte_ppn;
                        wk_lvl   <= wk_lvl - 2'd1;
                        wk_state <= WK_PMP;
                    end
                end
            endcase

            // The reservation: an LR that loaded takes it, and any SC that
            // retires (succeeding or failing, not faulting) gives it up.
            if (retire && !trap && m_d.kind == K_LR && m_state == M_WAIT) begin
                res_valid <= 1'b1;
                res_d     <= m_d.funct3[0];
                res_dw    <= pa0[63:3];
            end else if (retire && !trap && m_d.kind == K_SC && (m_state == M_WAIT || m_state == M_FIN)) begin
                res_valid <= 1'b0;
            end

            if (retire) begin
                order <= order + 64'd1;

                rvfi_valid     <= 1'b1;
                rvfi_order     <= order;
                rvfi_insn      <= irq_now || !m_flt_none ? 32'd0 : m_insn;
                rvfi_trap      <= trap;
                rvfi_intr      <= irq_now;
                rvfi_irq       <= mip_lines;
                rvfi_cause     <= trap ? trap_cause : '0;
                rvfi_tval      <= trap ? trap_tval : '0;
                rvfi_mode      <= priv;
                rvfi_pc_rdata  <= m_pc;
                rvfi_pc_wdata  <= next_pc;
                rvfi_rd_addr   <= rf_we ? m_d.rd : '0;
                rvfi_rd_wdata  <= rf_we && m_d.rd != 5'd0 ? rf_wdata : '0;
                rvfi_frd_we    <= frf_we;
                rvfi_frd_addr  <= frf_we ? m_d.rd : '0;
                rvfi_frd_wdata <= frf_we ? frf_wdata : '0;
                rvfi_mem_addr  <= mem_step ? mem_raw : '0;
                rvfi_mem_paddr <= mem_step ? pa0 : '0;
                rvfi_mem_size  <= mem_step ? mem_size : '0;
                rvfi_mem_load  <= mem_step && !trap && (m_d.kind == K_LOAD || m_d.kind == K_LR
                                                        || m_d.kind == K_AMO);
                rvfi_mem_store <= mem_step && !trap && writes_mem;
                rvfi_mem_rdata <= m_state == M_AMO_ST_WAIT ? amo_raw
                                : m_state == M_WAIT ? ld_bytes & size_mask : '0;
                rvfi_mem_wdata <= mem_step ? mem_wdata : '0;
                rvfi_csr_we    <= csr_we;
                rvfi_csr_addr  <= m_d.csr_addr;
                rvfi_csr_wdata <= csr_wresult;
            end
        end
    end

endmodule
