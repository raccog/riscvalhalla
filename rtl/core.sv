// The hart: RV64I, M, A, F, D, C, Zcb, Zcd, Zcmop, Zba, Zbb, Zbs, Zicond,
// Zfa, Zfhmin, V (with Zvfhmin, Zvbb and Zvkb), Zimop, Zawrs, Zicbom, Zicboz, Zicsr and Zifencei, with M, S
// and U modes, Sv39 (with Svade, Svpbmt, Svnapot and Svinval), Sstc,
// Sscofpmf, Smstateen, Ssnpm, PMP, interrupts and H (the hypervisor
// extension: VS and VU modes, two-stage translation), on a seven-stage in-order
// pipeline with a TLB for fetches and one for data (see below). Its parts
// are rtl/rvc_expand.sv, rtl/decode.sv, rtl/alu.sv, rtl/muldiv.sv,
// rtl/fpu.sv, rtl/regfile.sv, rtl/fregfile.sv, rtl/vpu.sv (with
// rtl/vregfile.sv), rtl/tlb.sv and rtl/csr.sv (with rtl/counters.sv and
// rtl/pmp.sv), with the shared encodings in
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
//   ram_top is where RAM (from 0x8000_0000) ends, 4 KiB-aligned, also
//   stable: the core relies on a store between the two not failing (see
//   dmem below).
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
//   gets a response too, with only err meaningful (and one to RAM, below
//   ram_top, must not err: the core retires it as the bus takes it, and
//   drops its response when it comes). The bus model accepts any
//   alignment -- Zicclsm puts misaligned accesses in hardware, and a cache
//   that cannot cross a line will make the core split them at lines, as it
//   now splits them at pages.
//
// Interrupts and time
//   irq_* are the platform's interrupt lines, level-sensitive, in mip's
//   terms: MEIP, MTIP, MSIP, and the interrupt controller's SEIP. mtime is
//   the CLINT's timer, for the time CSR (Zicntr) and Sstc. The
//   SoC (rtl/soc.sv) drives them from its CLINT and PLIC.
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
//   virt        ... and H's V, with it (S is then VS-mode, U VU-mode)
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
// A vector load or store makes many accesses in one step, so those are not
// in mem_*: each element a store writes is pulsed on rvfi_vst_* (valid for
// one cycle, with addr, size and wdata as mem_* has them) as it is made,
// in order, before the step's rvfi_valid, and belongs to the next step to
// retire. (Its loads are not reported: the checker compares stores.)
//
// Debug reads (dbg_*): architectural state, read combinationally
//   The testbench sets an address and evaluates the model without a clock
//   edge, so these must be pure combinational reads of committed state.
//   dbg_csr_exists is low for a CSR the core lacks; the checker then
//   expects the reference to trap on it too.
//   dbg_priv is the current privilege (after the last step), and dbg_virt
//   H's V bit. dbg_f_* reads
//   the f registers as dbg_x_* reads the x registers, and dbg_v_* the
//   vector registers (all 128 bits, element 0's byte 0 in [7:0]).
//
// Lint with `make lint`; run with `make rtl-sim <elf>` or `make rtl-tests`.

module core
    import core_pkg::*;
(
    input  logic        clk,
    input  logic        rst,
    input  logic [63:0] boot_addr,
    /* verilator lint_off UNUSEDSIGNAL */
    input  logic [63:0] ram_top,        // 4 KiB-aligned: bits 11:0 are not looked at
    /* verilator lint_on UNUSEDSIGNAL */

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
    output logic        rvfi_virt,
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
    output logic        rvfi_vst_valid,
    output logic [63:0] rvfi_vst_addr,
    output logic [3:0]  rvfi_vst_size,
    output logic [63:0] rvfi_vst_wdata,

    // Debug reads of architectural state
    input  logic [4:0]  dbg_x_addr,
    output logic [63:0] dbg_x_data,
    input  logic [4:0]  dbg_f_addr,
    output logic [63:0] dbg_f_data,
    input  logic [4:0]  dbg_v_addr,
    output logic [127:0] dbg_v_data,
    input  logic [11:0] dbg_csr_addr,
    output logic [63:0] dbg_csr_data,
    output logic        dbg_csr_exists,
    output logic [1:0]  dbg_priv,
    output logic        dbg_virt
);


    // ------------------------------------------------------------------
    // Seven stages, in order, one instruction in each:
    //
    //   IF   request the next aligned word of the instruction stream, its
    //        page translated by the ITLB and its grain checked by PMP; up
    //        to FQ_DEPTH words are in flight or queued
    //   IA   align: take the next instruction (16 or 32 bits, a 32-bit one
    //        perhaps straddling two words) from the queue of fetched words
    //   ID   decode and read the registers; guess JALs and backward
    //        branches taken, and returns from a return-address stack
    //   EX   the ALU, branches and jumps (checking ID's guess), the
    //        address of a load or store, and the multicycle units (M's
    //        multiplier/divider and the FPU), which hold the stage
    //   A1   a plain load's or store's DTLB lookup; a load from memory
    //        whose address needs no DTLB compare goes to the bus from here,
    //        speculatively
    //   A2   ... and its PMP check; any other such load goes to the bus
    //        from here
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
    // from where the next step begins (but for a CSR instruction that
    // changes nothing they depend on: see m_serial). Prediction is static
    // but for returns: IF runs on sequentially, ID redirects it for a JAL,
    // a backward branch or a return (to the top of the return-address
    // stack), and EX for any other JALR or a guess that was wrong.
    //
    // Interrupts are decided in MEM, in the first cycle an instruction is
    // there, before it does anything: if one is due it is taken in that
    // instruction's place (its pc is the epc). The testbench moves the
    // lines and time only between steps, so they hold still from that
    // decision to the instruction's retirement however long its access
    // takes, and the lines the step reports (rvfi_irq) are the ones the
    // decision saw.
    //
    // Results reach EX from A1, A2 and MEM by forwarding; a load's value,
    // and any result MEM itself produces (CSR reads, atomics), only as it
    // retires, so EX waits for it then -- but for a load whose response
    // came before it reached MEM, which carries its value there. ID reads the register file with
    // the retiring value bypassed in.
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
    // instruction's second cycle, when it writes and retires. VEC is a
    // vector instruction's: the vector unit runs it, and hands MEM each
    // element access, which goes XL, CHK, REQ, WAIT as any other access
    // does and back to VEC (or to FIN, a fault).
    //
    // That is the slow path. A plain load or store that A1 and A2 (below)
    // have already translated and checked arrives in REQ, or, for a load
    // from memory that A2 has already sent to the bus, in SPEC, which
    // retires as its response comes (or has come).
    typedef enum logic [4:0] {
        M_NEW, M_XL, M_WALK, M_CHK, M_FIN, M_REQ, M_WAIT, M_AMO_ST, M_AMO_ST_WAIT, M_CSR, M_SPEC, M_VEC,
        M_TAG_GEN, M_TAG_XL, M_TAG_WALK, M_TAG_CHK, M_TAG_REQ, M_TAG_WAIT, M_TAG_ST_REQ, M_TAG_ST_WAIT
    } mstate_t;
    // The walker: REQ reads a PTE, WAIT waits for it, CHK judges it.
    typedef enum logic [2:0] { WK_IDLE, WK_PMP, WK_REQ, WK_WAIT, WK_CHK } wkstate_t;

    // A fetch fault, as it travels with the parcel that needed it.
    localparam logic [1:0] FLT_NONE = 2'd0, FLT_ACCESS = 2'd1, FLT_PAGE = 2'd2, FLT_GUEST = 2'd3;

    // What an instruction carries from EX on, through A1 and A2 to MEM:
    // EX's verdict (an exception, or its result and where the next step
    // begins), the operands MEM still needs, and a data access's address
    // (pointer-masked; raw is before masking, as RVFI reports it) and the
    // bytes to store.
    typedef struct packed {
        logic [63:0] pc;
        logic [31:0] insn;
        decoded_t    d;
        logic [1:0]  flt;
        logic        exc;
        logic [63:0] exc_cause, exc_tval;
        logic        exc_gva;       // ... and tval is a guest virtual address
        logic [63:0] result;
        logic [4:0]  flags;
        logic [63:0] next_pc;
        logic [63:0] rs1, rs2;
        logic [63:0] va, raw, wdata;
        logic        mtag;          // Zimt: code page PTE.MTAG bit for this instruction
    } stage_t;

    // ------------------------------------------------------------------
    // State the stages share (the CSR file is instantiated further down)
    // ------------------------------------------------------------------
    logic [63:0] csr_rdata, csr_wdata, csr_wresult, trap_base, mepc, sepc;
    logic        x_csr_illegal, x_csr_virtual, csr_we, tw, tsr, tvm, wake, trap, mret, sret;
    logic        virt, vtw, vtsr, vtvm, hu, d_virt_c, d_virt;
    logic        trap_gva;
    logic [63:0] trap_tval2, trap_tinst;
    logic        retire;     // this edge ends a step (see Retirement below)
    logic        m_done;     // ... leaving interrupts out
    logic        fp_dirty;   // ... and retires an FP instruction that marks FS Dirty
    logic [4:0]  fp_flags;   // ... with these exceptions for fflags
    logic [63:0] trap_cause, trap_tval;
    logic [1:0]  priv, d_priv_c, d_priv;
    // The data accesses' privilege (MPRV applied) only changes with a CSR
    // instruction, a trap, MRET or SRET, which all flush: so it is used a
    // cycle late, from a register, and PMP's and translation's checks do
    // not start behind mstatus's logic.
    // So is H's V for them (MPV applied): d_virt.
    always_ff @(posedge clk) begin
        d_priv <= d_priv_c;
        d_virt <= d_virt_c;
    end
    logic        trap_vec, irq_take, irq_sample;
    logic [56:0] trap_base_hi1;
    logic [4:0]  irq_code, vec_code;
    logic [63:0] mip_lines;
    logic        satp_sv39, sum, mxr, pbmte;
    logic        vsatp_sv39, hgatp_on, vsum, vmxr, hpbmte;
    logic [2:0]  cbo_ill, cbo_vir;
    logic [1:0]  h_priv;
    logic [43:0] satp_ppn, vsatp_ppn, hgatp_ppn;
    // Pointer masking and Zimt CSR outputs, registered like d_priv: what
    // changes them flushes.
    logic [1:0]  pm_d_c, pm_h_c, pm_cur_c, pm_d, pm_h, pm_cur;
    logic        pm_d_sext_c, pm_h_sext_c, pm_cur_sext_c, pm_d_sext, pm_h_sext, pm_cur_sext;
    logic [1:0]  mt_d_c, mt_h_c, mt_cur_c, mt_d, mt_h, mt_cur;
    logic        d_mprv_c, mtag_i_d_c, mtag_i_h_c, d_mprv, mtag_i_d, mtag_i_h;
    logic [63:0] vitt_d_c, vitt_h_c, vitt_cur_c, vitt_d, vitt_h, vitt_cur;
    logic [63:0] mtag_excl0_c, mtag_excl1_c, mtag_excl0, mtag_excl1;
    always_ff @(posedge clk) begin
        pm_d <= pm_d_c;      pm_d_sext <= pm_d_sext_c;
        pm_h <= pm_h_c;      pm_h_sext <= pm_h_sext_c;
        pm_cur <= pm_cur_c;  pm_cur_sext <= pm_cur_sext_c;
        mt_d <= mt_d_c;      mt_h <= mt_h_c;      mt_cur <= mt_cur_c;
        d_mprv <= d_mprv_c;  mtag_i_d <= mtag_i_d_c;  mtag_i_h <= mtag_i_h_c;
        vitt_d <= vitt_d_c;  vitt_h <= vitt_h_c;  vitt_cur <= vitt_cur_c;
        mtag_excl0 <= mtag_excl0_c;  mtag_excl1 <= mtag_excl1_c;
    end
    logic        pmp_d_ok, pmp_part;
    logic [63:0] i_pa, chk_addr;
    logic [3:0]  chk_size;
    logic        chk_store;
    logic [1:0]  chk_priv;
    logic        chk_exec, chk_page;
    logic        fs_off;
    logic [2:0]  frm;

    // Translation is on for fetches below M, and for loads and stores whose
    // privilege (MPRV applied) is below M, when satp's MODE is Sv39; for a
    // guest's (V = 1), when either vsatp's or hgatp's mode is not Bare.
    wire gxl  = vsatp_sv39 || hgatp_on;
    wire xl_i = virt ? gxl : satp_sv39 && priv != PRIV_M;
    // xl_d is registered, a cycle behind satp and the privilege, as values
    // derived from CSRs alone are (see the CSR note in AGENTS.md): it picks
    // between virtual and physical addresses ahead of PMP's compares. What
    // changes it (a trap, xRET, a write to satp or mstatus's MPRV or MPP)
    // flushes, so no load or store meets the stale value.
    logic xl_d;
    always_ff @(posedge clk) xl_d <= !rst && (d_virt ? gxl : satp_sv39 && d_priv != PRIV_M);

    // Whether a leaf's {D, A, U, X, W, R} refuse an access, at a privilege
    // (S or not) with SUM and MXR as given: the checks a TLB hit repeats.
    // U pages are U's, and S's (with SUM) to load and store but never to
    // execute; other pages are S's alone. Svade: A clear, or D clear on a
    // store, faults for software to set.
    // HLVX (xonly) reads what X allows, not R.
    function automatic logic perm_bad(logic [5:0] pm, logic fetch, logic xonly, logic store, logic s_mode,
                                      logic sum_, logic mxr_);
        return (pm[3] ? s_mode && (fetch || !sum_) : !s_mode)
            || (fetch || xonly ? !pm[2] : store ? !pm[1] : !(pm[0] || (mxr_ && pm[2])))
            || !pm[4] || (store && !pm[5]);
    endfunction
    // G-stage's: every page is U's (and must say so), a store needs R and
    // W, and only mstatus.MXR counts.
    function automatic logic gperm_bad(logic [5:0] pm, logic fetch, logic xonly, logic store, logic mxr_);
        return !pm[3]
            || (fetch || xonly ? !pm[2] : store ? !(pm[1] && pm[0]) : !(pm[0] || (mxr_ && pm[2])))
            || !pm[4] || (store && !pm[5]);
    endfunction
    // A TLB hit's bits, for an access made as a guest (virt_) or not: a
    // guest's checks each stage that is on.
    function automatic logic tlb_bad(logic [5:0] pm, logic [5:0] gpm, logic virt_, logic fetch,
                                     logic store, logic s_mode);
        if (!virt_) return perm_bad(pm, fetch, 1'b0, store, s_mode, sum, mxr);
        return (vsatp_sv39 && perm_bad(pm, fetch, 1'b0, store, s_mode, vsum, mxr || vmxr))
            || (hgatp_on && gperm_bad(gpm, fetch, 1'b0, store, mxr));
    endfunction

    // a < b, as a tree rather than a carry chain (see "Timing" in AGENTS.md).
    function automatic logic below(logic [51:0] a, logic [51:0] b);
        logic [63:0] l, e;      // over each block: a < b, a == b
        l = {12'b0, ~a & b};
        e = {{12{1'b1}}, ~(a ^ b)};
        for (int w = 1; w < 64; w *= 2)
            for (int i = 0; i + w < 64; i += 2 * w) begin
                l[i] = l[i + w] | (e[i + w] & l[i]);
                e[i] = e[i + w] & e[i];
            end
        return l[0];
    endfunction

    // Which register file an instruction writes, and which operands it reads.
    /* verilator lint_off UNUSEDSIGNAL */
    function automatic logic writes_x(decoded_t t);
        case (t.kind)
            K_ALU, K_LUI, K_AUIPC, K_JAL, K_JALR, K_CSR, K_MULDIV, K_LR, K_SC, K_AMO,
            K_GENTAG, K_ADDTAG: return 1'b1;
            K_LOAD:  return !t.fp;
            K_FPU:   return !t.fp_wf;
            K_VEC:   return t.v_wx;
            default: return 1'b0;
        endcase
    endfunction
    function automatic logic writes_f(decoded_t t);
        return (t.kind == K_FPU && t.fp_wf) || (t.kind == K_LOAD && t.fp) || (t.kind == K_VEC && t.v_wf);
    endfunction
    function automatic logic reads_x1(decoded_t t);
        case (t.kind)
            K_ALU, K_JALR, K_BRANCH, K_LOAD, K_STORE, K_LR, K_SC, K_AMO, K_CBO, K_MULDIV,
            K_ADDTAG, K_SETTAG, K_CHECKTAG: return 1'b1;
            K_CSR:   return !t.csr_imm;
            K_FPU:   return t.fp_xs1;
            K_VEC:   return t.v_rx1;
            default: return 1'b0;
        endcase
    endfunction
    function automatic logic reads_x2(decoded_t t);
        case (t.kind)
            K_BRANCH, K_SC, K_AMO, K_MULDIV: return 1'b1;
            K_ALU:   return !t.use_imm;
            K_STORE: return !t.fp;
            K_VEC:   return t.v_rx2;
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
    logic        wk_ok, wk_fault, wk_fault_page, wk_fault_guest;
    logic        wk_virt;       // a guest's walk: VS-stage (if vsatp is not Bare), then G-stage
    logic        wk_fill;       // the TLB keeps what it finds (not for HLV or HSV)
    logic        wk_g, wk_gfinal, wk_direct, wk_vsbare, wk_hx;     // (see the walk below)
    logic        wk_tag;        // Zimt: tag storage walk (never uses MXR, never fills DTLB)
    logic        wk_vsmtag, wk_vspbmt_io;
    logic [1:0]  wk_priv, wk_glvl;
    logic [63:0] wk_gpa;
    logic [43:0] wk_gppn, wk_hpa;
    logic [43:0] pte_ppn, fill_ppn, leaf_page;
    logic        pte_n, pte_mtag;
    logic [5:0]  pte_perm, wk_vsperm;
    logic [63:0] wk_tval2;      // a guest-page fault's htval/mtval2 ...
    logic        wk_tinst;      // ... and whether it came reading a VS-stage PTE (htinst 0x3000)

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
    logic        f_hold, f_hold_stale, f_hold_mtag;
    logic [63:0] f_hold_addr;
    logic        f_imtag [16];  // code-page MTAG for each in-flight fetch request
    logic [3:0]  f_im_wr, f_im_rd;
    logic        f_stop;        // a fault is queued: request nothing more
    logic        f_blocked;     // the aligner handed out a fault: hand out nothing more
    logic [1:0]  f_pfault;      // a fault for fpc's word, waiting to be queued
    logic [63:0] f_tval2;       // ... a guest-page fault's tval2 and tinst; only one fetch
    logic        f_tinst;       // fault is ever in the pipeline (see f_walk)
    logic        f_settle;      // a CSR instruction just retired: PMP's registered state catches up
                                // (nothing fetches or asks PMP about the page)
    logic [31:0] fq_word [FQ_DEPTH];
    logic [1:0]  fq_flt  [FQ_DEPTH];
    logic        fq_mtag [FQ_DEPTH];
    logic [1:0]  fq_head;
    logic [2:0]  fq_count;

    // Declared before their first use: Vivado takes an identifier used ahead
    // of its declaration for an implicit one-bit net (f_va into the ITLB
    // was one bit wide, so no fetch ever hit once paging was on).
    wire [63:0]  f_va = fpc;
    logic        a1_valid, a2_valid;
    logic        a1_lp;
    logic        itlb_hit, itlb_mtag;
    logic [43:0] itlb_ppn;
    logic [5:0]  itlb_perm, itlb_gperm;
    // A guest's entries are 4 KiB pages, holding both stages' bits.
    wire [1:0]  tfill_lvl   = wk_virt ? 2'd0 : wk_lvl;
    wire [43:0] tfill_ppn   = wk_virt ? leaf_page : fill_ppn;
    wire [5:0]  tfill_perm  = wk_virt && wk_g ? wk_vsperm : pte_perm;
    wire        tfill_mtag  = wk_virt && wk_vsbare ? 1'b0 : (wk_virt && wk_g ? wk_vsmtag : pte_mtag);
    tlb #(.ENTRIES(ITLB_ENTRIES)) u_itlb (
        .clk, .rst, .flush(tlb_flush), .va(f_va), .virt, .zext(virt && !vsatp_sv39),
        .hit(itlb_hit), .ppn(itlb_ppn), .perm(itlb_perm), .gperm(itlb_gperm), .mtag(itlb_mtag),
        .fill(wk_ok && wk_fetch), .fill_virt(wk_virt), .fill_vpn(wk_va[40:12]), .fill_lvl(tfill_lvl),
        .fill_ppn(tfill_ppn), .fill_perm(tfill_perm), .fill_gperm(pte_perm), .fill_mtag(tfill_mtag)
    );
    // IF requests only from fpc, a register: a redirect lands there and is
    // requested in the next cycle, so that what decides a redirect (EX's
    // compare, MEM's trap) never reaches the ITLB, PMP and the bus in the
    // same cycle.
    wire itlb_ok = itlb_hit && !tlb_bad(itlb_perm, itlb_gperm, virt, 1'b1, 1'b0, priv == PRIV_S);
    // The ITLB's answer for fpc's page is kept (ft_*), so that a request
    // goes from registers through PMP alone: a cycle with none (after a
    // redirect to another page, crossing onto the next page, a fetch walk,
    // or anything from MEM) only looks the page up.
    logic        ft_valid, ft_ok, ft_mtag;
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
    wire        in_mtag = flt_push ? 1'b0 : f_imtag[f_im_rd];
    wire [1:0]  fq_tail = fq_head + fq_count[1:0];

    // The aligner, on the two oldest words of the queue with what enters
    // it behind them.
    wire [2:0]  al_count = fq_count + 3'(in_push);
    wire [1:0]  fq_h1 = fq_head + 2'd1;
    wire [31:0] e0  = fq_count != 3'd0 ? fq_word[fq_head] : in_word;
    wire [1:0]  e0f = fq_count != 3'd0 ? fq_flt[fq_head] : in_flt;
    wire        e0m = fq_count != 3'd0 ? fq_mtag[fq_head] : in_mtag;
    wire [15:0] e1  = fq_count >= 3'd2 ? fq_word[fq_h1][15:0] : in_word[15:0];
    wire [1:0]  e1f = fq_count >= 3'd2 ? fq_flt[fq_h1] : in_flt;
    wire        e1m = fq_count >= 3'd2 ? fq_mtag[fq_h1] : in_mtag;
    logic        al_valid, al_pop, al_mtag;
    logic [31:0] al_insn;
    logic [1:0]  al_flt;
    logic [63:0] al_tval, al_npc;
    always_comb begin
        al_valid = 1'b0;
        al_pop   = 1'b0;
        al_insn  = '0;
        al_flt   = FLT_NONE;
        al_mtag  = e0m;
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
                // A 32-bit instruction straddling two words. Rule 5: if it
                // straddles a tagcheck-exempt page and a normal page, treat
                // it as fetched from a normal page (e0m && e1m).
                al_valid = 1'b1;
                al_pop   = 1'b1;
                al_npc   = apc + 64'd4;
                al_mtag  = e0m && e1m;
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
    wire f_walk   = f_miss && f_out == 4'd0 && !d_valid && !x_valid && !a1_valid && !a2_valid
                 && !m_valid && !al_valid && wk_state == WK_IDLE;

    // ------------------------------------------------------------------
    // ID: decode, and read the registers
    // ------------------------------------------------------------------
    // C: a 16-bit instruction (low bits not 11) is expanded to the 32-bit
    // one it stands for; the fetched form travels on, for mtval and RVFI.
    logic [63:0] d_pc, d_ftval;
    logic [31:0] d_insn;
    logic [1:0]  d_flt;
    logic        d_mtag;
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

    // Returns are predicted from a return-address stack, RAS_DEPTH deep
    // and circular (an overflow loses the oldest entry; an underflow
    // predicts garbage, which EX corrects). Calls and returns are told by
    // the link registers, x1 and x5, as the spec's hints have it: a JAL or
    // JALR that links pushes its return address, a JALR through a link
    // register that does not link it again pops, and one that links a
    // different link register pops and pushes (a coroutine swap). The
    // stack moves as an instruction leaves ID (d_go; the write itself
    // comes a cycle later, from EX), which is never on a path that a
    // branch in EX would leave, so only a trap or another flush can leave
    // it out of step with the program, and only for a misprediction or
    // two. Only a return with no offset is predicted, so that EX checks the
    // guess against rs1 without an add.
    localparam int RAS_DEPTH = 8;
    logic [63:0] ras [RAS_DEPTH];
    logic [2:0]  ras_ptr;           // the top entry
    wire d_link_rd  = dd.rd == 5'd1 || dd.rd == 5'd5;
    wire d_link_rs1 = dd.rs1 == 5'd1 || dd.rs1 == 5'd5;
    wire d_jump     = d_good && (dd.kind == K_JAL || dd.kind == K_JALR);
    wire d_push     = d_jump && d_link_rd;
    wire d_pop      = d_jump && dd.kind == K_JALR && d_link_rs1 && !(d_link_rd && dd.rs1 == dd.rd);
    wire d_ret      = d_pop && dd.imm == '0;
    wire d_pred = d_good && (dd.kind == K_JAL || (dd.kind == K_BRANCH && dd.imm[63])) || d_ret;
    assign d_target = d_ret ? ras[ras_ptr] : d_pc + dd.imm;

    // ------------------------------------------------------------------
    // EX
    // ------------------------------------------------------------------
    logic [63:0] x_pc, x_ftval;
    logic [31:0] x_insn;
    decoded_t    xd;
    logic        x_clegal;
    logic [1:0]  x_flt;
    logic        x_mtag;
    logic        x_pred;                        // ID guessed it taken (a return: its target)
    logic        x_push, x_pop, x_ras;          // a call or return, for the stack, which moves now
    /* verilator lint_off UNUSEDSIGNAL */
    logic [63:0] x_ptarget;                     // ... a return's guessed target (bit 0 unused)
    /* verilator lint_on UNUSEDSIGNAL */
    logic [63:0] x_r1, x_r2, x_f1, x_f2, x_f3;  // operands as ID read them, kept current
    logic        x_started, x_done;             // the multicycle unit's progress
    logic [63:0] x_res;
    logic [4:0]  x_flags;

    // Forwarding, of a result EX computed, from the stages ahead (A1, A2
    // and MEM, each holding it in a register), the youngest first. A
    // result MEM computes itself (a load's, an atomic's, a CSR read)
    // exists only in the cycle it retires, which is when EX's operand
    // registers take it (below): EX waits until then, and uses it a cycle
    // later, so that nothing from the data bus reaches EX's adders and
    // compares in the cycle it arrives. The exception is a load whose
    // response came while it was in A1 or A2: it enters MEM with its value
    // registered in m_result (m_ld_fwd), and is forwarded like the rest.
    logic        m_flt_none;
    logic [63:0] m_result;
    logic        m_ld_fwd;      // MEM's load has its value in m_result already
    stage_t      a1, a2;
    /* verilator lint_off UNUSEDSIGNAL */
    function automatic logic made_late(decoded_t t);     // the result is MEM's own
        return t.kind inside {K_LOAD, K_LR, K_SC, K_AMO, K_CSR, K_VEC, K_GENTAG};
    endfunction
    /* verilator lint_on UNUSEDSIGNAL */
    wire a1_wx = a1_valid && a1.flt == FLT_NONE && writes_x(a1.d) && a1.d.rd != 5'd0;
    wire a2_wx = a2_valid && a2.flt == FLT_NONE && writes_x(a2.d) && a2.d.rd != 5'd0;
    wire m_wx  = m_valid && m_flt_none && writes_x(m_d) && m_d.rd != 5'd0;
    wire a1_wf = a1_valid && a1.flt == FLT_NONE && writes_f(a1.d);
    wire a2_wf = a2_valid && a2.flt == FLT_NONE && writes_f(a2.d);
    wire m_wf  = m_valid && m_flt_none && writes_f(m_d);

    // For one operand: which stage, if any, holds its newest value, and
    // whether that value is not there yet.
    typedef struct packed { logic a1, a2, m, late; } fwd_t;
    function automatic fwd_t fwd(logic [4:0] r, logic w1, logic w2, logic wm,
                                 decoded_t d1, decoded_t d2, decoded_t dm);
        fwd_t f;
        f.a1   = w1 && d1.rd == r;
        f.a2   = !f.a1 && w2 && d2.rd == r;
        f.m    = !f.a1 && !f.a2 && wm && dm.rd == r;
        f.late = (f.a1 && made_late(d1)) || (f.a2 && made_late(d2)) || (f.m && made_late(dm) && !m_ld_fwd);
        return f;
    endfunction
    fwd_t fx1, fx2, ff1, ff2, ff3;
    assign fx1 = fwd(xd.rs1, a1_wx, a2_wx, m_wx, a1.d, a2.d, m_d);
    assign fx2 = fwd(xd.rs2, a1_wx, a2_wx, m_wx, a1.d, a2.d, m_d);
    assign ff1 = fwd(xd.rs1, a1_wf, a2_wf, m_wf, a1.d, a2.d, m_d);
    assign ff2 = fwd(xd.rs2, a1_wf, a2_wf, m_wf, a1.d, a2.d, m_d);
    assign ff3 = fwd(xd.rs3, a1_wf, a2_wf, m_wf, a1.d, a2.d, m_d);
    /* verilator lint_off UNUSEDSIGNAL */
    function automatic logic [63:0] pick(fwd_t f, logic [63:0] r1, logic [63:0] r2, logic [63:0] rm,
                                         logic [63:0] held);
        return f.a1 ? r1 : f.a2 ? r2 : f.m ? rm : held;
    endfunction
    /* verilator lint_on UNUSEDSIGNAL */
    wire [63:0] rs1v  = pick(fx1, a1.result, a2.result, m_result, x_r1);
    wire [63:0] rs2v  = pick(fx2, a1.result, a2.result, m_result, x_r2);
    wire [63:0] frs1v = pick(ff1, a1.result, a2.result, m_result, x_f1);
    wire [63:0] frs2v = pick(ff2, a1.result, a2.result, m_result, x_f2);
    wire [63:0] frs3v = pick(ff3, a1.result, a2.result, m_result, x_f3);

    wire x_fp_r1 = (xd.kind == K_FPU && !xd.fp_xs1) || (xd.kind == K_VEC && xd.v_rf1);
    wire x_fp_r2 = xd.kind == K_FPU || (xd.kind == K_STORE && xd.fp);
    wire x_wait_ops = x_flt == FLT_NONE && (
           (reads_x1(xd) && fx1.late)
        || (reads_x2(xd) && fx2.late)
        || (x_fp_r1 && ff1.late)
        || (x_fp_r2 && ff2.late)
        || (xd.kind == K_FPU && ff3.late));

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
    wire x_wrong = x_good && ((xd.kind == K_JALR && !(x_pred && rs1v[63:1] == x_ptarget[63:1]))
                              || (xd.kind == K_JAL && !x_pred)
                              || (xd.kind == K_BRANCH && taken != x_pred));
    assign x_redirect_pc = xd.kind == K_BRANCH && !taken ? x_pc_next : x_target;

    // M and F/D: started once the operands are in, then EX waits for done.
    // The vector unit borrows both units from MEM, one element at a time
    // (v_*): while a vector instruction is in MEM, EX starts nothing, and
    // the vector unit waits for what EX already started.
    wire x_md  = x_good && xd.kind == K_MULDIV;
    wire x_fpu = x_good && xd.kind == K_FPU;
    wire vec_mem = m_valid && m_d.kind == K_VEC;
    logic        md_start, md_done, fpu_start, fpu_done;
    logic [63:0] md_result, fpu_result;
    logic [4:0]  fpu_flags;
    logic        v_md_start, v_md_own, v_fp_start;
    md_op_t      v_md_op;
    logic [63:0] v_md_a, v_md_b, v_fp_a, v_fp_b, v_fp_c;
    fpu_op_t     v_fp_op;
    logic [1:0]  v_fp_fmt, v_fp_sfmt, v_fp_neg, v_fp_ity;
    logic [2:0]  v_fp_rm, v_fp_f3;
    // Not gated by m_flush: the flush kills the unit (kill wins over
    // start) and empties EX, and a flush is late enough in the cycle that
    // it should reach only the units' control, not their operand loads.
    wire x_md_start  = x_valid && x_md && !x_started && !x_wait_ops && !vec_mem;
    wire x_fpu_start = x_valid && x_fpu && !x_started && !x_wait_ops && !vec_mem;
    assign md_start  = x_md_start || v_md_start;
    assign fpu_start = x_fpu_start || v_fp_start;
    wire units_free  = !(x_valid && x_started && !x_done);
    // The units hear a flush a cycle late, from a flop: the flush is among
    // the latest signals in the core, and it reaches every register of an
    // FSM held in one block. Nothing is lost by the wait: the flush empties
    // EX, so no new start comes the next cycle, and nothing takes the
    // abandoned operation's result (x_started is cleared with EX, and the
    // vector unit, killed at once, is idle).
    logic unit_kill;
    always_ff @(posedge clk) unit_kill <= m_flush;

    muldiv u_muldiv (
        .clk, .rst, .start(md_start), .kill(unit_kill),
        .op(v_md_own ? v_md_op : md_op_t'(xd.funct3)), .word(!v_md_own && xd.word),
        .a(v_md_own ? v_md_a : rs1v), .b(v_md_own ? v_md_b : rs2v), .done(md_done), .result(md_result)
    );
    // The rounding mode: the instruction's, or frm for 7 (dynamic). Whether
    // it is legal is MEM's question.
    wire [2:0] x_rm = xd.funct3 == 3'd7 ? frm : xd.funct3;
    fpu u_fpu (
        .clk, .rst, .start(fpu_start), .kill(unit_kill),
        .op(v_fp_start ? v_fp_op : xd.fp_op), .fmt(v_fp_start ? v_fp_fmt : xd.fp_fmt),
        .sfmt(v_fp_start ? v_fp_sfmt : xd.fp_sfmt),
        .idx(xd.rs1), .rm(v_fp_start ? v_fp_rm : x_rm),
        .funct3(v_fp_start ? v_fp_f3 : xd.funct3), .neg(v_fp_start ? v_fp_neg : xd.fp_neg),
        .ity(v_fp_start ? v_fp_ity : xd.fp_int),
        .a(v_fp_start ? v_fp_a : xd.fp_xs1 ? rs1v : frs1v), .b(v_fp_start ? v_fp_b : frs2v),
        .c(v_fp_start ? v_fp_c : frs3v),
        .done(fpu_done), .result(fpu_result), .flags(fpu_flags)
    );
    wire        x_unit_done = x_started && (x_md ? md_done : fpu_done);
    wire [63:0] x_unit_res  = x_done ? x_res : x_md ? md_result : fpu_result;
    wire [4:0]  x_unit_fl   = x_done ? x_flags : x_md ? 5'b0 : fpu_flags;

    // A load's or store's address, pointer-masked (Ssnpm/Smnpm/Smmpm): where
    // the mode it acts at has it on (see rtl/csr.sv), the top 7 or 16 bits
    // become copies of the next one under translation, else zeros. HLVX is
    // never masked; settag and checktag mask under the current mode.
    wire [63:0] ea_raw = rs1v + xd.imm;
    wire        x_tag_op = xd.kind == K_SETTAG || xd.kind == K_CHECKTAG;
    wire [1:0]  x_pm   = x_tag_op ? pm_cur : !xd.hyp ? pm_d : xd.hlvx ? 2'd0 : pm_h;
    wire        x_sext = x_tag_op ? pm_cur_sext : xd.hyp ? pm_h_sext : pm_d_sext;
    logic [63:0] x_ea;
    always_comb
        if (!x_pm[1])    x_ea = ea_raw;
        else if (x_pm[0]) x_ea = x_sext ? {{16{ea_raw[47]}}, ea_raw[47:0]} : {16'b0, ea_raw[47:0]};
        else             x_ea = x_sext ? {{7{ea_raw[56]}}, ea_raw[56:0]} : {7'b0, ea_raw[56:0]};
    wire [3:0]  x_size      = 4'd1 << xd.funct3[1:0];

    // The exception, if any, the instruction raises before it reaches the
    // bus: its fetch fault, or one of its own. It is decided here and
    // carried to MEM, which only acts on it. The CSR state it depends on
    // cannot change before the instruction retires, since anything that
    // changes it (a CSR write, a trap, MRET, SRET) flushes whatever is
    // behind it. Misaligned loads and stores are not exceptions here:
    // Zicclsm, and the bus takes them. Translation and PMP come in MEM.
    //
    // From VS and VU (V = 1), what HS-mode could do is a virtual
    // instruction rather than illegal, as the H spec lists them.
    wire x_cbo = xd.kind == K_CBO;
    wire x_atomic = xd.kind == K_LR || xd.kind == K_SC || xd.kind == K_AMO;
    // CSRRS/CSRRC with rs1 = x0 (or a zero immediate) only read, so they
    // may touch a read-only CSR; CSRRW always writes.
    // Whether the access is allowed is rtl/csr.sv's to say (x_csr_*).
    wire x_csr_writes = xd.csr_op == CSR_RW || xd.rs1 != 5'd0;
    // The rounding mode: 5 and 6 are reserved, and so is a dynamic one
    // when frm holds 5 to 7: an instruction that rounds is then illegal,
    // as in Spike.
    wire x_rm_bad = x_rm > 3'd4;

    // The CBOs' enables, {ZERO, INVAL, CLEAN/FLUSH}, for this one.
    wire [2:0] x_cbo_sel = xd.rs2[2] ? 3'b100 : xd.rs2 == 5'd0 ? 3'b010 : 3'b001;
    // TW makes WFI illegal below M, in V = 1 too. WRS.NTO is not touched by
    // it: it completes at once (ZAWRS_NTO_IS_NOP, as sail and the
    // interpreter), so it never outlasts the time limit TW's trap needs.
    wire x_tw  = tw && priv != PRIV_M;
    wire x_ill = !xd.legal || (x_comp && !x_clegal)
            || (xd.kind == K_CSR && x_csr_illegal)
            || (xd.kind == K_MRET && priv != PRIV_M)
            || (xd.kind == K_SRET && !virt && (priv == PRIV_U || (priv == PRIV_S && tsr)))
            || (xd.kind == K_SFENCE_VMA && !virt && (priv == PRIV_U || (priv == PRIV_S && tvm)))
            || (xd.kind == K_SFENCE_INVAL && !virt && priv == PRIV_U)
            // HFENCE.GVMA is TVM's too; HLV and HSV are U's only with HU.
            || (xd.kind == K_HFENCE && !virt && (priv == PRIV_U || (x_insn[30] && priv == PRIV_S && tvm)))
            || (xd.hyp && !virt && priv == PRIV_U && !hu)
            || (x_cbo && (cbo_ill & x_cbo_sel) != '0)
            // F and D need FS on, and a valid rounding mode where they round.
            || (xd.fp && (fs_off || (xd.fp_use_rm && x_rm_bad)))
            // With S, WFI is always illegal in U.
            || (xd.kind == K_WFI && (x_tw || (!virt && priv == PRIV_U)));
    wire x_vir = (xd.kind == K_CSR && x_csr_virtual)
            || (xd.kind == K_SRET && virt && (priv == PRIV_U || vtsr))
            || (xd.kind == K_SFENCE_VMA && virt && (priv == PRIV_U || vtvm))
            || (xd.kind == K_SFENCE_INVAL && virt && priv == PRIV_U)
            || ((xd.kind == K_HFENCE || xd.hyp) && virt)
            || (x_cbo && (cbo_vir & x_cbo_sel) != '0)
            || (xd.kind == K_WFI && virt && (priv == PRIV_U || vtw));

    logic        x_exc, x_exc_gva;
    logic [63:0] x_exc_cause, x_exc_tval;
    always_comb begin
        x_exc       = 1'b0;
        x_exc_gva   = 1'b0;
        x_exc_cause = CAUSE_ILLEGAL;
        x_exc_tval  = {32'b0, x_insn};
        if (x_flt != FLT_NONE) begin
            x_exc       = 1'b1;
            x_exc_gva   = virt;
            x_exc_cause = x_flt == FLT_PAGE ? CAUSE_FETCH_PAGE : x_flt == FLT_GUEST ? CAUSE_FETCH_GUEST
                        : CAUSE_FETCH_ACCESS;
            x_exc_tval  = x_ftval;
        end else if (x_ill) begin
            x_exc = 1'b1;
        end else if (x_vir) begin
            x_exc       = 1'b1;
            x_exc_cause = CAUSE_VIRTUAL;
        end else if (xd.kind == K_ECALL) begin
            x_exc       = 1'b1;
            x_exc_cause = priv == PRIV_M ? CAUSE_ECALL_M : priv == PRIV_U ? CAUSE_ECALL_U
                        : virt ? CAUSE_ECALL_VS : CAUSE_ECALL_S;
            x_exc_tval  = '0;
        end else if (xd.kind == K_EBREAK) begin
            x_exc       = 1'b1;
            x_exc_gva   = virt;
            x_exc_cause = CAUSE_BREAKPOINT;
            x_exc_tval  = x_pc;
        end else if (x_atomic && (xd.funct3[0] ? x_ea[2:0] != 3'd0 : x_ea[1:0] != 2'd0)) begin
            // Zicclsm does not cover A: a misaligned LR, SC or AMO traps,
            // before translation or PMP, as on the interpreter. (Spike
            // raises an access fault instead, which the spec also allows;
            // the checker resyncs after one.)
            x_exc       = 1'b1;
            x_exc_gva   = d_virt;
            x_exc_cause = xd.kind == K_LR ? CAUSE_LOAD_MISALIGNED : CAUSE_STORE_MISALIGNED;
            x_exc_tval  = x_ea;
        end
    end
    wire [63:0] x_size_mask = xd.funct3[1:0] == 2'd3 ? '1 : ~({64{1'b1}} << (8 * x_size));

    // Zimt addtag: adds imm4 to pointer_tag in-place when enabled, or copies
    // rs1 unchanged when disabled.
    wire [63:0] x_addtag = mt_cur == 2'd0 ? rs1v
                         : mt_cur == 2'd2 ? {rs1v[63:60] + xd.rs2[3:0], rs1v[59:0]}
                                          : {rs1v[63:57] + {3'b0, xd.rs2[3:0]}, rs1v[56:0]};
    logic [63:0] x_result;
    always_comb
        case (xd.kind)
            K_LUI:          x_result = xd.imm;
            K_AUIPC:        x_result = x_pc + xd.imm;
            K_JAL, K_JALR:  x_result = x_pc_next;
            K_MULDIV, K_FPU: x_result = x_unit_res;
            K_VEC:          x_result = frs1v;      // f[rs1], for the vector unit
            K_ADDTAG:       x_result = x_addtag;
            default:        x_result = alu_y;
        endcase

    // EX moves on when its operands are in, its unit (if any) is done, and
    // A1 is free by the edge.
    logic a1_accept;
    wire x_ready  = x_valid && !x_wait_ops && (!(x_md || x_fpu) || x_done || x_unit_done);
    // None of the advances waits on m_flush: a flush takes precedence over
    // every stage's update, and over EX's and ID's redirects, so they need
    // not, and leaving it out keeps the trap and interrupt decisions off
    // the paths that run back through the stages to fetch.
    wire x_go     = x_ready && a1_accept;
    assign x_redirect = x_go && x_wrong;
    wire d_go     = d_valid && (!x_valid || x_go) && !x_redirect;
    assign d_redirect = d_go && d_pred;
    assign d_free = !d_valid || d_go;

    stage_t x_out;
    assign x_out = '{
        pc: x_pc, insn: x_insn, d: xd, flt: x_flt,
        exc: x_exc, exc_cause: x_exc_cause, exc_tval: x_exc_tval, exc_gva: x_exc_gva,
        result: x_result, flags: x_unit_fl, next_pc: x_jumps ? x_target : x_pc_next,
        rs1: rs1v, rs2: rs2v, va: x_ea, raw: ea_raw, wdata: (xd.fp ? frs2v : rs2v) & x_size_mask,
        mtag: x_mtag
    };

    // ------------------------------------------------------------------
    // MEM
    // ------------------------------------------------------------------
    mstate_t     m_state;
    logic [63:0] m_pc, m_next_pc, m_rs1, m_rs2;
    logic [31:0] m_insn;
    logic        m_exc;         // EX's verdict: the step traps with ...
    logic [63:0] m_exc_cause, m_exc_tval;   // ... this cause and tval
    logic        m_exc_gva;
    logic [1:0]  m_flt;
    logic [4:0]  m_flags;
    logic        m_mtag;        // Zimt: code-page MTAG bit of MEM's instruction
    logic        sleep;         // a WFI retired and waits for an interrupt
    logic [63:0] order;
    // The data access: its virtual address (pointer-masked), the address
    // before masking (RVFI's, as Spike logs it), the bytes to store, and
    // (under translation) the physical page of each piece.
    logic [63:0] mem_va, mem_raw, mem_wdata;
    logic [43:0] dpage0, dpage1;
    logic        dleaf0_tag, dleaf1_tag;  // Zimt: piece 0/1 is a tagged-data page
    // Zimt tag engine state (shared by settag, checktag and checked loads/stores).
    logic [63:0] tag_prng;
    logic [63:0] gt_sr;
    logic [23:0] gt_acc;
    logic [7:0]  gt_cnt, gt_lo_cnt, gt_mul, gt_rem;
    logic [6:0]  gt_tag;
    logic [3:0]  gt_step;
    logic [1:0]  gt_ph;
    logic        gt_zero;
    logic        tag_is_set, tag_is_chk, tag_pbmt_io;
    logic [3:0]  tag_idx, tag_cnt;
    logic [63:0] tag_base_va, tag_pa;
    logic [63:0] settag_pa [16];
    logic [6:0]  tag_ptr;
    logic [7:0]  tag_wbyte;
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
    logic [63:0] fin_cause, fin_tval, fin_tval2;
    logic        fin_tinst;
    // V: the vector unit's step (VEC), and the element access it hands
    // MEM: its width (v_size), and whether a fault there ends the
    // instruction instead of trapping it (v_cut: fault-only-first).
    logic        vpu_done, vpu_ill, vpu_wx, vpu_wf, vpu_set_vl, vpu_set_vtype, vpu_new_vill;
    logic        vpu_sat, vpu_fp_used, vpu_ff, vpu_wrote, vpu_mreq, vpu_mcut, vpu_mword, vpu_msame;
    logic        v_word_q;      // the element access in hand is a burst's doubleword ...
    logic [63:0] vpu_xval, vpu_fval, vpu_maddr, vpu_mwdata;
    logic [7:0]  vpu_new_vl, vpu_new_vtype;
    logic [4:0]  vpu_fflags;
    logic [6:0]  vpu_elem;
    logic [3:0]  vpu_msize, v_size;
    logic [6:0]  c_vstart;
    logic [7:0]  c_vl, c_vtype;
    logic        c_vill, vs_off;
    logic [1:0]  c_vxrm;
    // The unit's mcut outlives its instruction (it is cfg's, until the next
    // vector instruction starts), so it counts only while MEM holds a
    // vector step: a scalar step's fault or failed SC after a vle8ff must
    // go to FIN, not to VEC to wait for a unit with nothing to do.
    wire         v_cut = vpu_mcut && m_d.kind == K_VEC;
    // ... which, like v_cut, outlives its instruction: only a vector step reads it.
    wire         v_word = v_word_q && m_d.kind == K_VEC;

    assign m_flt_none = m_flt == FLT_NONE;
    logic        m_new;         // the step has had no live cycle in MEM yet
    wire m_live  = m_valid && !sleep;
    wire m_first = m_live && m_new;
    // The data bus's speculative channel (see A1 and A2 below): A2's load
    // request, held (sp_hold) while the bus has not taken it, as the bus
    // asks, even if the load is flushed meanwhile; sp_out, its response is
    // still to come, or a posted store's is (and d_busy, any response
    // is). The load that owns it is A2's (a2_sp) or MEM's (m_sp); with
    // neither (a posted store's, or a load a flush has orphaned), the
    // response is dropped. A response that comes while the
    // load is still in A2 is kept (a2_sd_*) and goes to MEM with it
    // (m_sd_*).
    logic        sp_hold, sp_out, d_busy, a2_sp, m_sp;
    logic [63:0] sp_haddr;
    logic [3:0]  sp_hsize;
    logic        a2_sd_valid, a2_sd_err, m_sd_valid, m_sd_err;
    logic        a1_sp, a1_sd_valid, a1_sd_err;
    logic [63:0] a1_sd_data;
    logic [63:0] a2_sd_data, m_sd_data;
    wire         rsp_sp = dmem_rsp_valid && sp_out;
    logic        bus_mine;      // MEM and the walker may ask: nothing of A2's or a posted store's is in the way
    logic        m_req;         // MEM asks the bus
    logic        ps_acc;        // ... for a posted store, and the bus takes it: it retires
    logic        ps_go;         // ... the same, leaving interrupts out (see m_done)
    // A SPEC load's response: kept, or arriving now.
    wire         ld_have = m_sd_valid || (m_sp && rsp_sp);
    wire         ld_kept = m_state == M_SPEC && m_sd_valid;
    wire [63:0]  ld_src  = ld_kept ? m_sd_data : dmem_rsp_rdata;
    wire         ld_rsp  = m_state == M_SPEC ? ld_have : dmem_rsp_valid;
    wire         ld_err  = ld_kept ? m_sd_err : dmem_rsp_err;
    assign irq_sample = m_first;
    assign sleeping   = sleep;

    // The CBOs: translated as one byte at x[rs1], as Spike does, and then
    // checked by PMP over the whole 64-byte block (CHK takes a doubleword
    // a cycle), as sail does: Spike checks the byte alone, which with
    // 4-byte grains would let S zero memory PMP denies it. CBO.ZERO as a
    // store, the others as a load whose faults are a store's; then CBO.ZERO
    // writes the block, a doubleword at a time.
    wire        is_cbo   = m_d.kind == K_CBO;
    wire        cbo_zero = is_cbo && m_d.rs2[2];
    wire [3:0]  mem_size = is_cbo ? 4'd1 : 4'd1 << m_d.funct3[1:0];   // a load's or store's width
    // What PMP and the walk check as a store: stores, SCs and AMOs (which
    // need W, and W implies R), so an AMO's faults are all store/AMO faults.
    wire        v_st        = m_d.kind == K_VEC && m_d.v_st;
    wire        writes_mem  = m_d.kind == K_STORE || m_d.kind == K_SC || m_d.kind == K_AMO || cbo_zero || v_st;
    wire        store_fault = writes_mem || is_cbo;    // faults are a store's
    wire        is_atomic   = m_d.kind == K_LR || m_d.kind == K_SC || m_d.kind == K_AMO;
    wire        is_mem      = m_d.kind == K_LOAD || m_d.kind == K_STORE || is_atomic || is_cbo;
    // HLV and HSV act as the guest, at hstatus.SPVP's privilege, and never
    // use the DTLB: they are translated by a walk of their own, and only
    // if vsatp or hgatp is on. Every data access's faults record whether
    // it was a guest's (GVA).
    wire        m_hyp   = m_d.hyp;
    wire        m_virt  = m_hyp || d_virt;
    wire [1:0]  m_priv  = m_hyp ? h_priv : d_priv;
    wire        m_xl    = m_hyp ? gxl : xl_d;

    // ------------------------------------------------------------------
    // The data access's pieces: one, or two when it crosses a 4 KiB page
    // (Zicclsm), each translated and checked on its own and each its own
    // bus access, with the bytes joined again. (Atomics are aligned, so
    // never cross.)
    // ------------------------------------------------------------------
    // These depend on the address and the instruction alone, so A1 works
    // them out (below) and they travel on in registers to MEM.
    logic        crossing;
    logic [3:0]  len0, len1;
    logic [63:0] va1, len0_mask;

    // A CSR instruction reads in its first cycle (into csr_old) and writes
    // and retires in the next (CSR), so that the read's wide mux and the
    // write's legalizing are not one path. Its sample of the interrupt
    // lines is held (rtl/csr.sv), so a read of mip is the step's own.
    logic [63:0] csr_old;
    wire [63:0] csr_operand = m_d.csr_imm ? {59'b0, m_d.rs1} : m_rs1;
    wire        csr_writes  = m_d.csr_op == CSR_RW || m_d.rs1 != 5'd0;
    // CSRRS and CSRRC of mip work from its software-writable SEIP bit, not
    // from the PLIC's line ORed into what they read (and return in rd):
    // otherwise any of them would latch the line into the bit.
    logic        seip_sw;
    wire [63:0] csr_rmw = m_d.csr_addr == CSR_MIP ? {csr_old[63:10], seip_sw, csr_old[8:0]} : csr_old;
    always_comb
        case (m_d.csr_op)
            CSR_RW:  csr_wdata = csr_operand;
            CSR_RS:  csr_wdata = csr_rmw | csr_operand;
            default: csr_wdata = csr_rmw & ~csr_operand;
        endcase

    // The piece in hand, translated by the DTLB (or, on a miss or a hit
    // whose bits refuse it, by a walk). NEW only looks; XL walks.
    wire m_access = m_first && !irq_take && !m_exc && is_mem;
    wire in_xl    = m_live && m_state == M_XL;
    wire in_chk   = m_live && m_state == M_CHK;
    wire [63:0] dchk_va = piece ? va1 : mem_va;
    // The DTLB is MEM's on its slow path (the first piece's lookup, and
    // XL's), and otherwise A1's: A1 waits while MEM has it.
    wire        tlb_mem = m_valid && ((m_state == M_NEW && is_mem) || m_state == M_XL);
    logic        dtlb_hit, dtlb_mtag;
    logic [43:0] dtlb_ppn;
    logic [5:0]  dtlb_perm, dtlb_gperm;
    tlb #(.ENTRIES(DTLB_ENTRIES)) u_dtlb (
        .clk, .rst, .flush(tlb_flush), .va(tlb_mem ? dchk_va : a1.va), .virt(d_virt), .zext(d_virt && !vsatp_sv39),
        .hit(dtlb_hit), .ppn(dtlb_ppn), .perm(dtlb_perm), .gperm(dtlb_gperm), .mtag(dtlb_mtag),
        .fill(wk_ok && !wk_fetch && wk_fill), .fill_virt(wk_virt), .fill_vpn(wk_va[40:12]),
        .fill_lvl(tfill_lvl), .fill_ppn(tfill_ppn), .fill_perm(tfill_perm), .fill_gperm(pte_perm),
        .fill_mtag(tfill_mtag)
    );
    wire dtlb_ok   = !m_hyp && dtlb_hit
                  && !tlb_bad(dtlb_perm, dtlb_gperm, d_virt, 1'b0, writes_mem, d_priv == PRIV_S);
    wire dchk_walk = in_xl && m_xl && !dtlb_ok;
    wire [63:0] pa0      = m_xl ? {8'b0, dpage0, mem_va[11:0]} : mem_va;
    wire [63:0] pa1      = m_xl ? {8'b0, dpage1, 12'b0} : va1;
    // RAM, where blocks and reservations are: from MEM_BASE to ram_top.
    wire in_ram = pa0 >= MEM_BASE && below(pa0[63:12], ram_top[63:12]);

    wire sc_ok = res_valid && res_d == m_d.funct3[0] && res_dw == pa0[63:3];

    // ------------------------------------------------------------------
    // A1 and A2: a load's or store's translation and PMP check, ahead of MEM
    // ------------------------------------------------------------------
    // Every instruction passes through A1 and A2 between EX and MEM; only
    // a plain load or store does anything there. A1 looks its address up
    // in the DTLB (from a register: EX's address add is not in front of
    // it) and works out whether it crosses a page; A2 checks the physical
    // address with PMP, a cycle of its own, as MEM's CHK does. One that
    // passes both, in one piece (fast), goes to MEM's REQ, skipping NEW,
    // XL and CHK; anything else (a miss, a refusal, a crossing, an atomic,
    // a CBO) takes MEM's slow path from NEW, which decides it all again.
    //
    // A load from memory (at or above MEM_BASE, where reads have no
    // effects) is sent to the bus from A1 when its physical address comes
    // from registers (see lp_* below), else from A2, speculatively: older
    // instructions may yet trap or redirect, which only wastes the read.
    // MEM then retires it as its response comes (SPEC), a cycle after it
    // arrives at the least; one that came while the load was in A1 or A2
    // goes to MEM with it, already extended into m_result, from where EX
    // may take it. A load is sent only when nothing else is outstanding
    // on the data bus (or the one outstanding is answered in that cycle),
    // never past an older store in A2, or in MEM that has not gone to the
    // bus, and only when neither MEM nor the walker wants the bus, so the
    // one response outstanding always has one owner (A1's, A2's or MEM's,
    // as the load moves on); A2's own load goes before A1's. Stores,
    // device reads and the rest wait for MEM, which alone is not
    // speculative.
    wire [3:0]  a1_size  = a1.d.kind == K_CBO ? 4'd1 : 4'd1 << a1.d.funct3[1:0];
    // At most 8 bytes, so only an access in a page's last doubleword can
    // cross: that is all the 12-bit sum would say.
    wire [3:0]  a1_end   = {1'b0, a1.va[2:0]} + a1_size;
    wire        a1_cross = a1.va[11:3] == '1 && a1_end > 4'd8;
    wire [3:0]  a1_len0  = a1_cross ? 4'd8 - {1'b0, a1.va[2:0]} : a1_size;
    wire        a1_plain = (a1.d.kind == K_LOAD || a1.d.kind == K_STORE) && !a1.exc && !a1.d.hyp
                        && mt_d == 2'd0;
    wire        a1_fast  = a1_plain && !a1_cross
                        && (!xl_d || a1_lp || (dtlb_hit && !tlb_bad(dtlb_perm, dtlb_gperm, d_virt, 1'b0,
                                                            a1.d.kind == K_STORE, d_priv == PRIV_S)));
    logic        a2_fast, a2_cross;
    logic [43:0] a2_ppn;
    logic [3:0]  a2_len0, a2_len1;
    logic [63:0] a2_va1, a2_len0_mask;
    // A2's physical address is registered from A1's translation, so that
    // what decides whether there is translation at all (the privilege,
    // MPRV, satp's mode) does not lead into PMP's compares; those change
    // only by trap, xRET or a CSR write, which flush A1 and A2.
    logic [63:0] a2_pa;
    // A1 sends a plain load from memory to the bus itself, a cycle before
    // A2 would, when its physical address comes from registers alone:
    // without translation, or on the page of the last access A1 found in
    // the DTLB that a load may use (lp_*), kept so that no DTLB compare
    // leads to the bus. lp_* is forgotten at every flush, which covers
    // everything that changes translation or the privilege it is checked
    // at. A load A1 sends this way takes that page into A2 too, so the
    // address PMP checks is the one on the bus.
    logic        lp_valid;
    logic [51:0] lp_vpn;
    logic [43:0] lp_ppn;
    assign      a1_lp      = lp_valid && a1.d.kind == K_LOAD && a1.va[63:12] == lp_vpn;
    wire [43:0] a1_ppn     = a1_lp ? lp_ppn : dtlb_ppn;
    wire [63:0] a1_pa      = xl_d ? {8'b0, lp_ppn, a1.va[11:0]} : a1.va;
    wire        lp_take    = a1_valid && a1_plain && xl_d && !tlb_mem && dtlb_hit
                          && !tlb_bad(dtlb_perm, dtlb_gperm, d_virt, 1'b0, 1'b0, d_priv == PRIV_S);
    wire        a1_spec_ok = a1_valid && a1_plain && a1.d.kind == K_LOAD && !a1_cross
                          && (!xl_d || a1_lp) && a1_pa[63:31] != '0;
    wire        a2_dev = a2_pa[63:31] == '0;    // below MEM_BASE: a device, whose reads have effects
    wire        a2_spec_ok = a2_valid && a2_fast && a2.d.kind == K_LOAD && !a2_dev;
    // A store to RAM cannot fail on the bus (fast: it is in one page), so
    // MEM retires it as the bus takes it, without its response (posted).
    wire        a2_posted  = a2.d.kind == K_STORE && !a2_dev && below(a2_pa[63:12], ram_top[63:12]);
    logic        m_posted;

    // Loads: the bus returns the bytes right-aligned and unextended; a load
    // that crossed a page has its first piece's bytes in lo_bytes.
    wire [63:0] ld_bytes = bp ? (lo_bytes & len0_mask) | (dmem_rsp_rdata << {len0, 3'b000})
                              : ld_src;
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

    // The value of a load whose response came before it reached MEM, for
    // m_result: the bytes A2 kept, or that arrive as it moves on.
    wire [63:0] a2_ld_bytes = a2_sd_valid ? a2_sd_data : dmem_rsp_rdata;
    logic [63:0] a2_ld_value;
    always_comb
        if (a2.d.fp)
            a2_ld_value = a2.d.funct3[1:0] == 2'd3 ? a2_ld_bytes
                        : a2.d.funct3[1:0] == 2'd2 ? {32'hFFFF_FFFF, a2_ld_bytes[31:0]}
                                                   : {48'hFFFF_FFFF_FFFF, a2_ld_bytes[15:0]};
        else
            case (a2.d.funct3)
                3'b000:  a2_ld_value = {{56{a2_ld_bytes[7]}},  a2_ld_bytes[7:0]};
                3'b001:  a2_ld_value = {{48{a2_ld_bytes[15]}}, a2_ld_bytes[15:0]};
                3'b010:  a2_ld_value = {{32{a2_ld_bytes[31]}}, a2_ld_bytes[31:0]};
                3'b100:  a2_ld_value = {56'b0, a2_ld_bytes[7:0]};
                3'b101:  a2_ld_value = {48'b0, a2_ld_bytes[15:0]};
                3'b110:  a2_ld_value = {32'b0, a2_ld_bytes[31:0]};
                default: a2_ld_value = a2_ld_bytes;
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
    // H: a guest's walk is two-staged. Its VS-stage walks vsatp's Sv39
    // tables (unless vsatp is Bare, when the address is already a guest
    // physical one, a GPA), and every GPA it meets -- each VS-stage PTE's
    // address, and the final address -- G-stage translates by hgatp's
    // Sv39x4 tables (unless hgatp is Bare, when a GPA is the host's
    // address). wk_g says the walker is in G-stage, translating wk_gpa;
    // wk_gfinal that wk_gpa is the final address rather than a PTE's.
    // When G-stage has found a VS-stage PTE's host address (wk_hpa), the
    // walker reads it (wk_direct) and goes on with VS-stage. Any fault in
    // G-stage is a guest-page fault (but for the bus or PMP refusing a
    // PTE read, an access fault, as everywhere).
    wire        wk_sum   = wk_virt ? vsum : sum;
    // Tag loads require --R without relying on MXR.
    wire        wk_mxr   = wk_tag ? 1'b0 : (mxr || (wk_virt && vmxr));
    wire [1:0]  cur_lvl  = wk_g ? wk_glvl : wk_lvl;
    wire [8:0]  wk_vpn   = wk_lvl == 2'd2 ? wk_va[38:30] : wk_lvl == 2'd1 ? wk_va[29:21] : wk_va[20:12];
    // Sv39x4's root index is 11 bits (its root table is 16 KiB, and its
    // PPN's low two bits are zero).
    wire [13:0] g_off    = wk_glvl == 2'd2 ? {wk_gpa[40:30], 3'b000}
                         : {2'b00, wk_glvl == 2'd1 ? wk_gpa[29:21] : wk_gpa[20:12], 3'b000};
    wire [63:0] pte_addr = wk_g      ? {8'b0, wk_gppn[43:2], wk_gppn[1:0] | g_off[13:12], g_off[11:0]}
                         : wk_direct ? {8'b0, wk_hpa, wk_gpa[11:0]}
                                     : {8'b0, wk_ppn, wk_vpn, 3'b000};
    // A VS-stage PTE's address, as a GPA, at the level below the one in
    // hand (for a table pointer just read).
    wire [8:0]  wk_vpn_next = wk_lvl == 2'd2 ? wk_va[29:21] : wk_va[20:12];
    // Bits 63:39 must all equal bit 38 (where there is an S/VS-stage); a
    // GPA must fit in 41 bits.
    wire        canonical = wk_va[63:38] == '0 || wk_va[63:38] == '1;
    wire        canon_bad = !(wk_virt && wk_vsbare) && !canonical;
    wire        grange_bad = wk_g && wk_gpa[63:41] != '0;

    /* verilator lint_off UNUSEDSIGNAL */
    logic [63:0] pte;                       // the PTE read, judged in CHK; G (5) and RSW (9:8) unused
    /* verilator lint_on UNUSEDSIGNAL */
    logic        pte_err;                   // ... or the bus refused the read
    assign pte_ppn  = pte[53:10];
    assign pte_n    = pte[63];
    assign pte_mtag = pte[58];
    wire        pte_v = pte[0], pte_r = pte[1], pte_w = pte[2], pte_x = pte[3];
    wire        pte_u = pte[4], pte_a = pte[6], pte_d = pte[7];
    wire [1:0]  pte_pbmt = pte[62:61];
    assign pte_perm = {pte_d, pte_a, pte_u, pte_x, pte_w, pte_r};
    // What the TLBs hold: a Svnapot leaf as the 4 KiB page walked (see rtl/tlb.sv).
    assign fill_ppn = pte_n ? {pte_ppn[43:4], wk_va[15:12]} : pte_ppn;
    // The 4 KiB page a leaf maps the address in hand to (wk_va's, or in
    // G-stage wk_gpa's).
    /* verilator lint_off UNUSEDSIGNAL */
    wire [63:0] cur_addr = wk_g ? wk_gpa : wk_va;
    /* verilator lint_on UNUSEDSIGNAL */
    assign leaf_page = cur_lvl == 2'd2 ? {pte_ppn[43:18], cur_addr[29:12]}
                     : cur_lvl == 2'd1 ? {pte_ppn[43:9], cur_addr[20:12]}
                     : pte_n ? {pte_ppn[43:4], cur_addr[15:12]} : pte_ppn;
    // Reserved bits: G-stage reserves all of 60:54; first-stage reserves all
    // except bit 58 (Zimt's MTAG, which is still rejected on non-leaf pointers
    // below). PBMT reserved or disabled faults anywhere.
    wire        pbmt_on = wk_virt && !wk_g ? hpbmte : pbmte;
    wire        pte_rsv = wk_g ? (pte[60:54] != '0) : ({pte[60:59], pte[57:54]} != '0);
    wire        pte_bad = pte_rsv || (pte_pbmt != 2'd0 && !pbmt_on) || pte_pbmt == 2'd3;
    wire        pte_table = pte_v && !pte_r && !pte_w && !pte_x;
    // A pointer to the next level: D, A, U, N, MTAG and PBMT are reserved in
    // one, and there is no level below 0.
    wire        table_bad = pte_d || pte_a || pte_u || pte_n || pte_mtag || pte_pbmt != 2'd0 || cur_lvl == 2'd0;
    // G-stage judges a VS-stage PTE's address as a load's, without MXR.
    wire        g_fetch = wk_gfinal && wk_fetch;
    wire        g_store = wk_gfinal && wk_store;
    wire        leaf_bad  =
        (wk_g ? gperm_bad(pte_perm, g_fetch, wk_gfinal && wk_hx, g_store, wk_gfinal && !wk_tag && mxr)
              : perm_bad(pte_perm, wk_fetch, wk_hx, wk_store, wk_priv == PRIV_S, wk_sum, wk_mxr))
        || !pte_v || (!pte_r && pte_w)
        // Svnapot: only a 64 KiB page at level 0 (PPN[3:0] = 1000).
        || (pte_n && (cur_lvl != 2'd0 || pte_ppn[3:0] != 4'b1000))
        // A superpage's PPN must be aligned to its size.
        || (cur_lvl == 2'd2 && pte_ppn[17:0] != '0) || (cur_lvl == 2'd1 && pte_ppn[8:0] != '0);

    wire wk_chk = wk_state == WK_CHK;
    // PMP judges the PTE's address in a cycle of its own (PMP), and the
    // read goes out from registers in the next (REQ), once A2's read or a
    // posted store, if one is outstanding, is answered.
    wire wk_req = wk_state == WK_REQ && bus_mine;
    // A PTE read PMP refuses, or that the bus errors on, is an access fault
    // of the original access's kind; anything wrong with the table itself
    // (or a non-canonical address) is a page fault, or in G-stage (or a
    // GPA too wide) a guest-page fault.
    wire wk_leaf_ok = wk_chk && !pte_err && !pte_bad && !pte_table && !leaf_bad;
    assign wk_fault = (wk_state == WK_PMP && (canon_bad || grange_bad || !pmp_d_ok))
                   || (wk_chk && (pte_err || pte_bad || (pte_table ? table_bad : leaf_bad)));
    assign wk_fault_page  = wk_state == WK_PMP ? canon_bad : !pte_err && !wk_g;
    assign wk_fault_guest = wk_state == WK_PMP ? !canon_bad && grange_bad : !pte_err && wk_g;
    assign wk_tval2 = wk_fault_guest ? {2'b00, wk_gpa[63:2]} : '0;
    assign wk_tinst = wk_fault_guest && !wk_gfinal;
    // Done: the leaf of the last stage there is.
    assign wk_ok = wk_leaf_ok && (wk_g ? wk_gfinal : !(wk_virt && hgatp_on));
    // ------------------------------------------------------------------
    // Zimt / Svatag / Smvatag helpers (VITT address, overlap, gentag)
    // ------------------------------------------------------------------
    function automatic logic [63:0] xorshift64(logic [63:0] x);
        logic [63:0] a, b;
        a = x ^ (x << 13);
        b = a ^ (a >> 7);
        return b ^ (b << 17);
    endfunction

    /* verilator lint_off UNUSEDSIGNAL */
    function automatic logic [63:0] tag_va_calc(logic [63:0] va, logic [63:0] vbase,
                                                logic [1:0] mtm, logic sv39);
        logic [63:0] idx;
        idx = sv39 ? {25'b0, va[38:0]} : va;
        return vbase + (mtm == 2'd2 ? {5'b0, idx[63:5]} : {4'b0, idx[63:4]});
    endfunction

    function automatic logic [64:0] vitt_overlap(logic [63:0] va, logic [63:0] len,
                                                 logic [63:0] vbase, logic [1:0] priv_,
                                                 logic [1:0] mtm, logic sv39);
        logic [63:0] lo, hi, s, e, ae;
        if (len == 64'd0 || !mtm[1]) return 65'd0;
        if (sv39) begin
            lo = priv_ == PRIV_U ? 64'd0 : (64'd1 << 38);
            hi = priv_ == PRIV_U ? ((64'd1 << 38) - 64'd1) : ((64'd1 << 39) - 64'd1);
        end else begin
            lo = BARE_VITT_LOWEST;
            hi = BARE_VITT_HIGHEST;
        end
        s = vbase + (mtm == 2'd2 ? {5'b0, lo[63:5]} : {4'b0, lo[63:4]});
        e = vbase + (mtm == 2'd2 ? {5'b0, hi[63:5]} : {4'b0, hi[63:4]});
        if (e < s) return 65'd0;
        ae = va + len - 64'd1;
        if (ae < va) begin
            if (va <= e || ae >= s) return {1'b1, (va >= s && va <= e) ? va : s};
            return 65'd0;
        end
        if (va <= e && ae >= s) return {1'b1, va >= s ? va : s};
        return 65'd0;
    endfunction

    function automatic logic leaf_is_tagged(logic [5:0] pm, logic mt_bit, logic sv39_, logic [1:0] p_);
        // Bare/M-mode: all pages are tagged-data pages. Under Sv39, supervisor
        // accesses to U-pages (pm[3]) ignore MTAG; otherwise MTAG && !X (pm[2]).
        return !sv39_ || (!(p_ == PRIV_S && pm[3]) && mt_bit && !pm[2]);
    endfunction
    /* verilator lint_on UNUSEDSIGNAL */

    // Effective Zimt parameters for regular loads/stores and for the tag FSM.
    wire [1:0]  m_mt      = m_d.hlvx ? 2'd0 : m_hyp ? mt_h : mt_d;
    wire [63:0] m_vitt    = m_hyp ? vitt_h : vitt_d;
    wire        m_sv39    = m_priv != PRIV_M && (m_virt ? vsatp_sv39 : satp_sv39);
    wire [63:0] m_acc_va  = is_cbo ? {mem_va[63:6], 6'b0} : mem_va;
    wire [63:0] m_acc_len = is_cbo ? 64'd64 : (m_d.kind == K_VEC ? {60'b0, v_size} : {60'b0, mem_size});
    wire        m_exempt     = m_hyp ? mtag_i_h : d_mprv ? mtag_i_d : m_mtag;
    wire        m_sp_exempt  = !m_hyp && m_d.rs1 == 5'd2;
    wire        m_page_tagged = dleaf0_tag || (crossing && dleaf1_tag);
    wire        reg_need_tag  = m_mt != 2'd0 && !m_d.hlvx && !m_exempt && !m_sp_exempt
                             && m_page_tagged && !(is_cbo && !cbo_zero);

    wire        tag_op    = tag_is_set || tag_is_chk;
    wire [1:0]  tag_priv  = tag_op ? priv : m_priv;
    wire        tag_virt  = tag_op ? virt : m_virt;
    wire [1:0]  tag_mt    = tag_op ? mt_cur : m_mt;
    wire [63:0] tag_vitt  = tag_op ? vitt_cur : m_vitt;
    wire        tag_sv39  = tag_priv != PRIV_M && (tag_virt ? vsatp_sv39 : satp_sv39);
    wire        tag_xl    = tag_virt ? gxl : (satp_sv39 && tag_priv != PRIV_M);
    wire [63:0] tag_cur_va  = tag_base_va + {56'b0, tag_idx, 4'b0};
    wire [63:0] tag_cur_tva = tag_va_calc(tag_cur_va, tag_vitt, tag_mt, tag_sv39);
    wire        tag_va_noncanon = tag_sv39 && (tag_cur_va[63:38] != 26'd0 && tag_cur_va[63:38] != 26'h3FF_FFFF);
    wire        vov_tag   = m_state == M_TAG_XL;
    wire [64:0] vitt_ov   = vitt_overlap(vov_tag ? tag_cur_va : m_acc_va,
                                         vov_tag ? 64'd16     : m_acc_len,
                                         vov_tag ? tag_vitt   : m_vitt,
                                         vov_tag ? tag_priv   : m_priv,
                                         vov_tag ? tag_mt     : m_mt,
                                         vov_tag ? tag_sv39   : m_sv39);
    wire        tag_walk_go = m_valid && m_state == M_TAG_XL && wk_state == WK_IDLE
                           && !(tag_op && tag_va_noncanon) && !(tag_is_set && vitt_ov[64]) && tag_xl;
    wire        tag_in_ram  = tag_pa >= MEM_BASE && below(tag_pa[63:12], ram_top[63:12]);
    wire [7:0]  tag_loaded  = tag_mt == 2'd2
                            ? {4'b0, tag_cur_va[4] ? dmem_rsp_rdata[7:4] : dmem_rsp_rdata[3:0]}
                            : dmem_rsp_rdata[7:0];
    wire        tag_mismatch = tag_loaded != {1'b0, tag_ptr};
    wire        tag_is_async = m_d.kind == K_GENTAG && mt_cur != 2'd0
                            || (m_d.kind inside {K_SETTAG, K_CHECKTAG}) && mt_cur != 2'd0;

    // Sequential gentag helper datapath (byte-wise popcount, shift-and-add
    // multiply, bit-by-bit scan): avoids a 64-level combinational chain and
    // keeps rf_wdata registered on retirement.
    wire [63:0] gt_lo_init = mt_cur == 2'd2 ? (~mtag_excl0 & 64'h0000_0000_0000_FFFF) : ~mtag_excl0;
    wire [63:0] gt_hi_init = mt_cur == 2'd2 ? 64'd0 : ~mtag_excl1;
    wire [3:0]  gt_p8      = {3'b0, gt_sr[0]} + {3'b0, gt_sr[1]} + {3'b0, gt_sr[2]} + {3'b0, gt_sr[3]}
                           + {3'b0, gt_sr[4]} + {3'b0, gt_sr[5]} + {3'b0, gt_sr[6]} + {3'b0, gt_sr[7]};
    wire [7:0]  gt_cnt_nxt = gt_cnt + {4'b0, gt_p8};
    /* verilator lint_off UNUSEDSIGNAL */
    wire [24:0] gt_mul_sum = {1'b0, gt_acc} + (gt_mul[0] ? {1'b0, tag_prng[15:0], 8'b0} : 25'd0);
    /* verilator lint_on UNUSEDSIGNAL */
    wire [63:0] gentag_val = gt_zero ? 64'd0
                           : mt_cur == 2'd2 ? {gt_tag[3:0], 60'b0}
                                            : {gt_tag[6:0], 57'b0};

    wire [63:0] wk_start_va   = f_walk ? fpc : tag_walk_go ? tag_cur_tva : dchk_va;
    wire        wk_start_virt = f_walk ? virt : tag_walk_go ? tag_virt : m_virt;

    // Declared ahead of first use (Vivado warns on forward references).
    logic        vb2_chk, vb_done, v_mretry_q;
    logic [63:0] vb2_pa;
    logic [3:0]  vb2_size;

    // Shared PMP port: walker PTE reads, MEM's CHK / TAG_CHK, and vector bursts
    // have priority; otherwise IF borrows it on the rare cycle it needs a new
    // page check (!fp_valid) or a word check on a PMP-split page, holding A2
    // for that single cycle; otherwise A2 checks its access.
    wire pmp_busy    = wk_state == WK_PMP || (m_valid && (m_state == M_CHK || m_state == M_TAG_CHK)) || vb2_chk;
    wire i_pmp_need  = (!xl_i || ft_valid) && !f_settle && (!fp_valid || (fp_part && !fw_valid));
    wire i_pmp_grant = i_pmp_need && !pmp_busy;
    always_comb begin
        chk_page = 1'b0;
        if (wk_state == WK_PMP) begin
            chk_addr  = pte_addr;
            chk_size  = 4'd8;
            chk_store = 1'b0;
            chk_exec  = 1'b0;
            chk_priv  = PRIV_S;
        end else if (m_valid && m_state == M_TAG_CHK) begin
            chk_addr  = tag_pa;
            chk_size  = 4'd1;
            chk_store = tag_is_set;
            chk_exec  = 1'b0;
            chk_priv  = tag_priv;
        end else if (m_valid && m_state == M_CHK) begin
            // A CBO's block is checked a doubleword at a time (cz), all
            // of it before CBO.ZERO writes any.
            chk_addr  = piece ? pa1 : is_cbo ? {pa0[63:6], cz, 3'b000} : pa0;
            chk_size  = piece ? len1 : is_cbo ? 4'd8 : len0;
            chk_store = writes_mem;
            chk_exec  = m_d.hlvx;       // HLVX needs X, as it does of the tables
            chk_priv  = m_priv;
        end else if (vb2_chk) begin
            // A burst's doubleword (see V below).
            chk_addr  = vb2_pa;
            chk_size  = vb2_size;
            chk_store = v_st;
            chk_exec  = 1'b0;
            chk_priv  = m_priv;
        end else if (i_pmp_grant) begin
            chk_addr  = i_pa;
            chk_size  = 4'd4;
            chk_store = 1'b0;
            chk_exec  = 1'b1;
            chk_page  = !fp_valid;
            chk_priv  = priv;
        end else begin
            chk_addr  = a2_pa;
            chk_size  = a2_len0;
            chk_store = a2.d.kind == K_STORE;
            chk_exec  = 1'b0;
            chk_priv  = d_priv;
        end
    end

    // ------------------------------------------------------------------
    // Retirement: what this cycle's edge commits, if anything
    // ------------------------------------------------------------------
    // The step retiring now made a data access (RVFI's mem_* fields). Not
    // CBO.ZERO's: Spike logs none for it.
    wire mem_step = (m_state == M_WAIT && !is_cbo) || m_state == M_AMO_ST_WAIT || m_state == M_SPEC
                 || (m_state == M_REQ && m_posted);
    // FS Dirty and fflags, for an FP instruction that retires (not traps):
    // from the FPU, or a load into an f register.
    assign fp_dirty = retire && !trap && m_d.fp_dirty && (m_d.kind == K_FPU || m_d.kind == K_LOAD);
    assign fp_flags = m_d.kind == K_FPU ? m_flags : 5'b0;
    wire [7:0]  vec_sum       = {1'b0, trap_base[6:0]} + {1'b0, vec_code, 2'b00};
    always_comb begin
        retire     = 1'b0;
        trap       = 1'b0;
        trap_cause = m_exc_cause;
        trap_tval  = m_exc_tval;
        // EX's exception: a guest-page fault on the fetch brings its tval2
        // and tinst; MEM's are the access's, a guest's or not. settag/checktag
        // run in the current execution environment (virt), not MPRV.
        trap_gva   = m_exc ? m_exc_gva : (m_d.kind inside {K_SETTAG, K_CHECKTAG}) ? virt : m_virt;
        trap_tval2 = m_exc && m_flt == FLT_GUEST ? f_tval2 : '0;
        trap_tinst = m_exc && m_flt == FLT_GUEST && f_tinst ? 64'h3000 : '0;
        mret       = 1'b0;
        sret       = 1'b0;
        csr_we     = 1'b0;
        rf_we      = 1'b0;
        rf_wdata   = m_result;
        frf_we     = 1'b0;
        frf_wdata  = m_result;
        next_pc    = m_next_pc;
        irq_now    = 1'b0;

        if (m_first && m_exc) begin
            retire = 1'b1;
            trap   = 1'b1;
        end else if (m_first && !is_mem && m_d.kind != K_CSR && m_d.kind != K_VEC && !tag_is_async) begin
            retire = 1'b1;
            case (m_d.kind)
                K_ALU, K_LUI, K_AUIPC, K_JAL, K_JALR, K_MULDIV, K_ADDTAG:
                         rf_we = 1'b1;
                K_GENTAG: begin rf_we = 1'b1; rf_wdata = 64'd0; end
                K_MRET:  begin mret = 1'b1; next_pc = mepc; end
                K_SRET:  begin sret = 1'b1; next_pc = sepc; end
                K_FPU:   begin frf_we = m_d.fp_wf; rf_we = !m_d.fp_wf; end
                // BRANCH, FENCE, the SFENCEs, WFI, disabled SETTAG/CHECKTAG
                default: ;
            endcase
        end else if (m_valid) begin
            case (m_state)
                M_TAG_GEN: if (gt_ph == 2'd3) begin
                    retire   = 1'b1;
                    rf_we    = 1'b1;
                    rf_wdata = gentag_val;
                end
                M_REQ:
                    // A posted store retires as the bus takes it.
                    if (ps_go) retire = 1'b1;
                M_CSR: begin
                    retire   = 1'b1;
                    rf_we    = 1'b1;
                    rf_wdata = csr_old;
                    csr_we   = csr_writes;
                end
                M_VEC:
                    if (vpu_done) begin
                        retire = 1'b1;
                        if (vpu_ill) begin
                            trap      = 1'b1;
                            trap_cause = CAUSE_ILLEGAL;
                            trap_tval = {32'b0, m_insn};
                            trap_gva  = 1'b0;
                        end else begin
                            rf_we     = vpu_wx;
                            rf_wdata  = vpu_xval;
                            frf_we    = vpu_wf;
                            frf_wdata = vpu_fval;
                        end
                    end
                M_FIN: begin
                    retire = 1'b1;
                    if (fin_trap) begin
                        trap       = 1'b1;
                        trap_cause = fin_cause;
                        trap_tval  = fin_tval;
                        trap_tval2 = fin_tval2;
                        trap_tinst = fin_tinst ? 64'h3000 : '0;
                    end else if (m_d.kind == K_SC) begin
                        rf_we    = 1'b1;
                        rf_wdata = 64'd1;
                    end
                end
                M_WAIT, M_SPEC:
                    // An AMO's load goes on to its store, and a crossing
                    // access's first piece to its second, unless it faulted.
                    // (A vector element goes back to VEC, or its fault to FIN.)
                    if (ld_rsp && m_d.kind != K_VEC
                        && (ld_err || (m_d.kind != K_AMO && (bp || !crossing) && !(cbo_zero && cz != 3'd7)))) begin
                        retire = 1'b1;
                        if (ld_err) begin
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
        // An interrupt is taken in a step's first cycle, in place of
        // whatever the step would have done. It comes last so that m_done,
        // which says when MEM frees up and so how A2, A1, EX and ID move,
        // does not wait on the interrupt decision: when one is taken
        // everything behind MEM is flushed, and a flush takes precedence
        // over every stage's advance.
        m_done = retire;
        if (m_first && irq_take) begin
            retire     = 1'b1;
            trap       = 1'b1;
            irq_now    = 1'b1;
            trap_cause = {1'b1, 58'b0, irq_code};
            trap_tval  = '0;
            trap_gva   = 1'b0;
            trap_tval2 = '0;
            trap_tinst = '0;
            mret       = 1'b0;
            sret       = 1'b0;
            csr_we     = 1'b0;
            rf_we      = 1'b0;
            frf_we     = 1'b0;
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
        end else if (is_cbo && cz != 3'd7) begin
            // The block's next doubleword (see the CBOs above).
            chk_fin  = 1'b0;
            chk_trap = 1'b0;
        end else if (is_cbo && !in_ram) begin
            // Only memory has blocks to manage, as in Spike: below RAM or
            // past its end, CLEAN, FLUSH and INVAL fault as ZERO does.
            chk_cause = CAUSE_STORE_ACCESS;
        end else if (is_cbo && !cbo_zero) begin
            // CLEAN, FLUSH, INVAL: with no cache, done.
            chk_trap = 1'b0;
        end else if ((m_d.kind == K_LR || m_d.kind == K_SC) && !in_ram) begin
            // LR and SC need memory that can be reserved, as in Spike: on
            // a device they fault without touching it (an SC even when it
            // would have failed anyway).
            chk_cause = m_d.kind == K_LR ? CAUSE_LOAD_ACCESS : CAUSE_STORE_ACCESS;
        end else if (m_d.kind == K_SC && !sc_ok && !reg_need_tag) begin
            // No reservation: the SC fails, having been translated and
            // checked as its store (when tag checking is active, the tag check
            // runs first so a bad tag still raises Software Check).
            chk_trap = 1'b0;
        end else begin
            chk_fin  = 1'b0;
            chk_trap = 1'b0;
        end
    end

    // ------------------------------------------------------------------
    // V: the vector unit, run from MEM
    // ------------------------------------------------------------------
    // It starts as the instruction's first cycle in MEM finds no
    // interrupt or exception to take instead; its element accesses are
    // pointer-masked here, as EX masks a load's.
    wire vpu_go = m_first && !irq_take && !m_exc && m_d.kind == K_VEC;
    logic [63:0] v_va;
    always_comb
        if (!pm_d[1])    v_va = vpu_maddr;
        else if (pm_d[0]) v_va = pm_d_sext ? {{16{vpu_maddr[47]}}, vpu_maddr[47:0]} : {16'b0, vpu_maddr[47:0]};
        else             v_va = pm_d_sext ? {{7{vpu_maddr[56]}}, vpu_maddr[56:0]} : {7'b0, vpu_maddr[56:0]};
    wire [3:0] v_end   = {1'b0, v_va[2:0]} + vpu_msize;
    wire       v_cross = v_va[11:3] == '1 && v_end > 4'd8;
    // An element's access ends: done (with a load's bytes), or a fault
    // that fault-only-first turns into the end of the instruction.
    wire v_in    = m_valid && m_d.kind == K_VEC;
    wire v_mdone = v_in && ((m_state == M_WAIT && dmem_rsp_valid && !dmem_rsp_err && (bp || !crossing)) || vb_done);
    wire v_msoft = v_in && v_cut && !v_word
                 && ((m_state == M_XL && !piece && m_mt != 2'd0 && vitt_ov[64])
                     || (m_state == M_WALK && wk_fault) || (m_state == M_CHK && in_chk && chk_fin)
                     || (m_state == M_WAIT && dmem_rsp_valid && dmem_rsp_err)
                     || (m_state == M_TAG_WALK && wk_fault)
                     || (m_state == M_TAG_CHK && !pmp_d_ok)
                     || (m_state == M_TAG_WAIT && dmem_rsp_valid && (dmem_rsp_err || tag_mismatch)));
    // Bursts (rtl/vpu.sv): a unit-stride access's doublewords, offered one
    // a cycle. MEM takes each into VB2 (vb_take), where PMP checks it; one
    // on the page the burst last translated (vpg_*) goes on to VB3, whose
    // request goes out from registers, and is done when the bus takes a
    // store or answers a load: up to one a cycle, with no NEW, XL, CHK.
    // Anything else in VB2 -- a new page, a PMP refusal -- waits there for
    // VB3 and the bus to empty and then goes the slow way, as one access
    // through XL, CHK, REQ and WAIT, which translates its page for those
    // that follow (vpg_*). One that crosses a page, faults in the walk or
    // PMP, is not in RAM, or errs goes back to the vector unit (mretry),
    // which runs its elements one at a time. A load from RAM below ram_top
    // does not err, so VB3's never do.
    //
    // MEM takes a doubleword into a queue of three (vq_*), whose oldest is
    // VB2, while it holds fewer than two: so what the vector unit is told
    // (vb_take) comes from a register, not from PMP's verdict. On a retry
    // the queue empties and the vector unit offers again from the
    // doubleword after the one retried.
    logic        vb3_valid, vb3_st, vb_out, vb_out_ld, vpg_valid;
    logic [63:0] vb3_pa, vb3_raw, vb3_wdata;
    logic [3:0]  vb3_size;
    logic [63:0] vq_va [3], vq_raw [3], vq_wdata [3];
    logic [3:0]  vq_size [3];
    logic        vq_same [3], vq_cross [3];
    logic [1:0]  vq_hd, vq_tl, vq_n;
    wire         vb2_valid = vq_n != 2'd0;
    wire  [63:0] vb2_va    = vq_va[vq_hd];
    wire  [63:0] vb2_raw   = vq_raw[vq_hd];
    wire  [63:0] vb2_wdata = vq_wdata[vq_hd];
    assign       vb2_size  = vq_size[vq_hd];
    wire         vb2_same  = vq_same[vq_hd];
    wire         vb2_cross = vq_cross[vq_hd];
    logic [43:0] vpg_ppn;
    wire        vb_busy  = vb2_valid || vb3_valid || vb_out;
    wire        vb_mvec  = m_valid && m_state == M_VEC && m_d.kind == K_VEC;
    assign      vb2_pa   = m_xl ? {8'b0, vpg_ppn, vb2_va[11:0]} : vb2_va;
    assign      vb2_chk  = vb_mvec && vb2_valid && vb2_same && !vb2_cross && vpg_valid && m_mt == 2'd0;
    wire        vb2_ok   = vb2_chk && pmp_d_ok;
    wire        vb_req   = vb3_valid && bus_mine && wk_state != WK_REQ && (!d_busy || dmem_rsp_valid);
    wire        vb3_go   = vb_req && dmem_req_ready;
    wire        vb2_move = vb2_ok && (!vb3_valid || vb3_go);
    wire        vb_take  = vb_mvec && vpu_mreq && vpu_mword && !v_mretry_q && !vq_n[1];
    // The slow way: VB2's doubleword, or an element's access, once nothing
    // of the burst is ahead of it.
    wire        v_slow   = vb_mvec && !vb3_valid && !vb_out
                        && (vb2_valid ? !vb2_ok : vpu_mreq && !vpu_mword);
    wire        vs_word  = vb2_valid;
    wire [63:0] vs_va    = vb2_valid ? vb2_va    : v_va;
    wire [63:0] vs_raw   = vb2_valid ? vb2_raw   : vpu_maddr;
    wire [63:0] vs_wdata = vb2_valid ? vb2_wdata : vpu_mwdata;
    wire [3:0]  vs_size  = vb2_valid ? vb2_size  : vpu_msize;
    wire        vs_cross = vb2_valid ? vb2_cross : v_cross;
    wire [3:0]  vs_len0  = vs_cross ? 4'd8 - {1'b0, vs_va[2:0]} : vs_size;
    wire v_mretry = v_in && ((v_slow && vs_word && (vs_cross || m_mt != 2'd0))
                             || (v_word && ((m_state == M_WALK && wk_fault)
                                            || (m_state == M_CHK && in_chk && (chk_fin || !in_ram))
                                            || (m_state == M_WAIT && dmem_rsp_valid && dmem_rsp_err))));
    assign vb_done = vb_out && vb_out_ld && dmem_rsp_valid; // VB3's load is answered
    wire vb_pass = vb3_go && vb3_st;                        // VB3's store goes
    wire rvfi_vst_now = (v_mdone && v_st) || vb_pass;
    // The vector unit hears how its access ended a cycle later, from
    // flops: the bus response, the walk's and PMP's verdicts are late, and
    // it has nothing to do in that cycle but wait.
    logic        v_mdone_q, v_msoft_q, v_mpass_q;
    logic [63:0] v_mrdata_q;
    always_ff @(posedge clk) begin
        v_mdone_q  <= !rst && v_mdone;
        v_msoft_q  <= !rst && v_msoft;
        v_mretry_q <= !rst && v_mretry;
        v_mpass_q  <= !rst && vb_pass;
        v_mrdata_q <= vb_done ? dmem_rsp_rdata : ld_bytes;
    end
    vpu u_vpu (
        .clk, .rst, .kill(m_flush), .start(vpu_go), .insn(m_insn), .xs1(m_rs1), .xs2(m_rs2), .fs1(m_result),
        .vstart(c_vstart), .vl(c_vl), .vill(c_vill), .vtype(c_vtype), .vxrm(c_vxrm), .frm, .fs_off, .vs_off,
        .done(vpu_done), .ill(vpu_ill), .wx(vpu_wx), .xval(vpu_xval), .wf(vpu_wf), .fval(vpu_fval),
        .set_vl(vpu_set_vl), .new_vl(vpu_new_vl), .set_vtype(vpu_set_vtype), .new_vill(vpu_new_vill),
        .new_vtype(vpu_new_vtype), .sat(vpu_sat), .fp_used(vpu_fp_used), .fflags(vpu_fflags),
        .mreq(vpu_mreq), .maddr(vpu_maddr), .msize(vpu_msize), .mwdata(vpu_mwdata),
        .mdone(v_mdone_q), .mrdata(v_mrdata_q), .msoft(v_msoft_q), .elem(vpu_elem), .mcut(vpu_mcut), .mword(vpu_mword), .msame(vpu_msame), .mack(vb_take),
        .mpass(v_mpass_q), .mretry(v_mretry_q), .mbusy(vb_busy), .ff(vpu_ff), .wrote(vpu_wrote),
        .units_free,
        .md_start(v_md_start), .md_own(v_md_own), .md_op(v_md_op), .md_a(v_md_a), .md_b(v_md_b),
        .md_done, .md_result,
        .fp_start(v_fp_start), .fp_op(v_fp_op), .fp_fmt(v_fp_fmt), .fp_sfmt(v_fp_sfmt), .fp_rm(v_fp_rm),
        .fp_f3(v_fp_f3), .fp_neg(v_fp_neg), .fp_ity(v_fp_ity), .fp_a(v_fp_a), .fp_b(v_fp_b), .fp_c(v_fp_c),
        .fp_done(fpu_done), .fp_result(fpu_result), .fp_flags(fpu_flags),
        .dbg_addr(dbg_v_addr), .dbg_data(dbg_v_data)
    );

    // The burst's stages and the page it is on.
    always_ff @(posedge clk) begin
        if (rst) begin
            vq_n      <= '0;
            vq_hd     <= '0;
            vq_tl     <= '0;
            vb3_valid <= 1'b0;
            vb_out    <= 1'b0;
            vpg_valid <= 1'b0;
        end else begin
            if (vb3_go) begin
                vb_out    <= 1'b1;
                vb_out_ld <= !vb3_st;
            end else if (dmem_rsp_valid) begin
                vb_out    <= 1'b0;
            end
            if (m_flush) begin
                vq_n      <= '0;
                vq_hd     <= '0;
                vq_tl     <= '0;
                vb3_valid <= 1'b0;
            end else begin
                if (vb3_go) vb3_valid <= 1'b0;
                if (vb2_move) begin
                    vb3_valid <= 1'b1;
                    vb3_pa    <= vb2_pa;
                    vb3_raw   <= vb2_raw;
                    vb3_wdata <= vb2_wdata;
                    vb3_size  <= vb2_size;
                    vb3_st    <= v_st;
                end
                if (v_mretry) begin
                    vq_n  <= '0;
                    vq_hd <= '0;
                    vq_tl <= '0;
                end else begin
                    if (vb_take) begin
                        vq_va[vq_tl]    <= v_va;
                        vq_raw[vq_tl]   <= vpu_maddr;
                        vq_wdata[vq_tl] <= vpu_mwdata;
                        vq_size[vq_tl]  <= vpu_msize;
                        vq_cross[vq_tl] <= v_cross;
                        vq_same[vq_tl]  <= vpu_msame;
                        vq_tl           <= vq_tl == 2'd2 ? 2'd0 : vq_tl + 2'd1;
                    end
                    if (vb2_move || (v_slow && vb2_valid)) vq_hd <= vq_hd == 2'd2 ? 2'd0 : vq_hd + 2'd1;
                    vq_n <= vq_n + {1'b0, vb_take} - {1'b0, vb2_move || (v_slow && vb2_valid)};
                end
            end
            // A doubleword the slow way passes CHK, in RAM: its page serves
            // those after it on the same page.
            if (vpu_go || v_mretry) vpg_valid <= 1'b0;
            else if (m_valid && m_state == M_CHK && in_chk && v_word && !chk_fin && in_ram && !piece) begin
                vpg_valid <= 1'b1;
                vpg_ppn   <= dpage0;
            end
        end
    end

    // What younger instructions were fetched or decided under changes:
    // CSRs (privilege, translation, PMP, frm and the rest), MRET and SRET,
    // FENCE.I (the instructions themselves), SFENCE.VMA (their
    // translation), and WFI, which waits.
    //
    // Not every CSR instruction, though. One that only reads changes
    // nothing; nor does a write to a CSR that is plain storage to the
    // rest of the core (the scratch, epc, cause and tval registers,
    // fflags), or that only the interrupt decision reads (mie, sie, mip,
    // sip, and mstatus's and sstatus's interrupt enables, which is all
    // that the kernel's interrupt masking touches): interrupts are
    // decided in MEM, in the next step's first cycle, on the state as it
    // then stands. Such a CSR instruction retires without a flush.
    // (In V = 1 the S CSRs named are VS-mode's, alike in this.)
    localparam logic [63:0] ST_IE_BITS = 64'hAA;    // SIE, MIE, SPIE, MPIE
    wire [63:0] csr_changed = m_d.csr_op == CSR_RW ? csr_old ^ csr_operand
                            : m_d.csr_op == CSR_RS ? csr_operand & ~csr_old
                                                   : csr_operand & csr_old;
    wire csr_quiet = !csr_writes
        || m_d.csr_addr inside {CSR_MSCRATCH, CSR_SSCRATCH, CSR_MEPC, CSR_SEPC, CSR_MCAUSE,
                                CSR_SCAUSE, CSR_MTVAL, CSR_STVAL, CSR_FFLAGS,
                                CSR_MIE, CSR_SIE, CSR_MIP, CSR_SIP,
                                CSR_VSSCRATCH, CSR_VSEPC, CSR_VSCAUSE, CSR_VSTVAL, CSR_HTVAL, CSR_HTINST,
                                CSR_MTVAL2, CSR_MTINST, CSR_HIE, CSR_HIP, CSR_HVIP, CSR_VSIE, CSR_VSIP}
        || (m_d.csr_addr inside {CSR_MSTATUS, CSR_SSTATUS} && (csr_changed & ~ST_IE_BITS) == '0);
    wire m_serial = m_d.kind inside {K_MRET, K_SRET, K_SFENCE_VMA, K_HFENCE, K_WFI}
                 || (m_d.kind == K_CSR && !csr_quiet)
                 || (m_d.kind == K_FENCE && m_d.funct3[0]);
    assign m_flush   = retire && (trap || m_serial);
    always_ff @(posedge clk) f_settle <= !rst && retire && !trap && m_d.kind == K_CSR && !csr_quiet;
    assign tlb_flush = retire && !trap
                    && (m_d.kind == K_SFENCE_VMA || m_d.kind == K_HFENCE
                        || (csr_we && m_d.csr_addr inside {CSR_SATP, CSR_VSATP, CSR_HGATP,
                                                           CSR_MENVCFG, CSR_HENVCFG}));

    // CSR file, privilege and PMP.
    csr u_csr (
        .clk, .rst,
        .addr(m_d.csr_addr), .rdata(csr_rdata),
        .we(csr_we), .wdata(csr_wdata), .wresult(csr_wresult),
        .x_addr(xd.csr_addr), .x_writes(x_csr_writes), .x_illegal(x_csr_illegal), .x_virtual(x_csr_virtual),
        .retired(retire && !trap), .mtime,
        .trap, .trap_cause, .trap_tval, .trap_epc(m_pc), .trap_gva, .trap_tval2, .trap_tinst,
        .trap_mtag_i(m_mtag),
        .trap_base, .trap_vec, .trap_base_hi1, .vec_code,
        .mret, .sret, .mepc_out(mepc), .sepc_out(sepc),
        .irq_mei, .irq_mti, .irq_msi, .irq_sei, .sample(irq_sample), .step(retire), .sleeping(sleep),
        .mip_out(mip_lines), .seip_sw,
        .priv, .virt, .tw, .tsr, .tvm, .vtw, .vtsr, .vtvm, .hu,
        .d_priv(d_priv_c), .d_virt(d_virt_c), .h_priv,
        .satp_sv39, .satp_ppn, .vsatp_sv39, .vsatp_ppn, .hgatp_on, .hgatp_ppn,
        .sum, .mxr, .vsum, .vmxr, .pbmte, .hpbmte,
        .cbo_ill, .cbo_vir,
        .pm_d(pm_d_c), .pm_d_sext(pm_d_sext_c), .pm_h(pm_h_c), .pm_h_sext(pm_h_sext_c),
        .pm_cur(pm_cur_c), .pm_cur_sext(pm_cur_sext_c),
        .mt_d(mt_d_c), .mt_h(mt_h_c), .mt_cur(mt_cur_c),
        .d_mprv(d_mprv_c), .mtag_i_d(mtag_i_d_c), .mtag_i_h(mtag_i_h_c),
        .vitt_d(vitt_d_c), .vitt_h(vitt_h_c), .vitt_cur(vitt_cur_c),
        .mtag_excl0(mtag_excl0_c), .mtag_excl1(mtag_excl1_c),
        .wake, .irq_take, .irq_code,
        .fs_off, .frm, .fp_dirty, .fp_flags,
        .vs_off, .vstart_o(c_vstart), .vl_o(c_vl), .vill_o(c_vill), .vtype_o(c_vtype), .vxrm_o(c_vxrm),
        .vec_done(retire && !trap && m_d.kind == K_VEC),
        .vec_trap(retire && trap && !irq_now && m_d.kind == K_VEC && m_state == M_FIN),
        .vec_elem(vpu_elem), .vec_vs(!vpu_ff || vpu_wrote),
        .vec_set_vl(vpu_set_vl), .vec_vl(vpu_new_vl), .vec_set_vtype(vpu_set_vtype),
        .vec_vill(vpu_new_vill), .vec_vtype(vpu_new_vtype), .vec_sat(vpu_sat),
        .vec_fp(vpu_fp_used), .vec_flags(vpu_fflags), .vec_fwrite(vpu_wf),
        .pmp_addr(chk_addr), .pmp_size(chk_size), .pmp_store(chk_store), .pmp_exec(chk_exec),
        .pmp_page(chk_page), .pmp_priv(chk_priv), .pmp_ok(pmp_d_ok), .pmp_part(pmp_part),
        .dbg_addr(dbg_csr_addr), .dbg_data(dbg_csr_data), .dbg_exists(dbg_csr_exists)
    );
    assign dbg_priv = priv;
    assign dbg_virt = virt;

    // ------------------------------------------------------------------
    // The data bus: the walker's PTE reads, MEM's access, or A2's load
    // ------------------------------------------------------------------
    // MEM's and the walker's requests wait for A2's to be answered. A
    // step that arrives in REQ asks in its first cycle, unless that cycle
    // takes an interrupt in its place.
    wire m_req_st = m_valid && (m_state inside {M_REQ, M_AMO_ST, M_TAG_REQ, M_TAG_ST_REQ});
    assign bus_mine = !sp_hold && (!sp_out || dmem_rsp_valid);
    assign m_req    = m_req_st && bus_mine && !(m_new && irq_take);
    // A2's load may pass an older store only once the store is on the bus
    // (whose responses, and accesses, are in order).
    wire sp_order = !m_valid || (!writes_mem && m_d.kind != K_SETTAG)
                 || (m_state == M_WAIT && m_d.kind == K_STORE && (bp || !crossing));
    // Nor while a vector step is in MEM, whose bursts keep the bus busy.
    wire v_in_mem = m_valid && m_d.kind == K_VEC;
    wire sp_new   = a2_spec_ok && !a2_sp && !a2_sd_valid && !sp_hold && sp_order && !v_in_mem
                 && !m_req_st && wk_state != WK_REQ && (!d_busy || dmem_rsp_valid);
    // A1's load may go once A2 has none of its own to send, when nothing
    // older that writes memory is in A2 (MEM's is covered by sp_order).
    wire a2_wants = a2_spec_ok && !a2_sp && !a2_sd_valid;
    wire a2_writes = a2_valid && (a2.d.kind inside {K_STORE, K_SC, K_AMO, K_CBO, K_SETTAG}
                                  || (a2.d.kind == K_VEC && a2.d.v_st));
    wire a1_new   = a1_spec_ok && !a1_sp && !a1_sd_valid && !a2_wants && !a2_writes && !sp_hold && !v_in_mem
                 && sp_order && !m_req_st && wk_state != WK_REQ && (!d_busy || dmem_rsp_valid);
    wire sp_req   = sp_hold || sp_new || a1_new;
    // Requests go out from registers alone (REQ, the walker's REQ, A2's
    // registers), never in CHK's or A2's PMP cycle's logic, so that PMP's
    // compares do not lead to the bus.
    wire        m_tag_bus = m_state == M_TAG_REQ || m_state == M_TAG_ST_REQ;
    wire [63:0] m_tag_addr = tag_is_set ? settag_pa[tag_idx] : tag_pa;
    wire [63:0] m_tag_wdata = {56'b0, tag_mt == 2'd2 ? tag_wbyte : {1'b0, tag_ptr}};
    assign dmem_req_valid = wk_req || m_req || sp_req || vb_req;
    assign dmem_req_addr  = sp_hold ? sp_haddr : wk_state == WK_REQ ? pte_addr : vb3_valid ? vb3_pa
                          : !m_req_st ? (a2_wants ? a2_pa : a1_pa)
                          : m_tag_bus ? m_tag_addr
                          : cbo_zero ? {pa0[63:6], cz, 3'b000} : bp ? pa1 : pa0;
    assign dmem_req_size  = sp_hold ? sp_hsize : wk_state == WK_REQ ? 4'd8 : vb3_valid ? vb3_size
                          : !m_req_st ? (a2_wants ? a2_len0 : a1_size)
                          : m_tag_bus ? 4'd1
                          : cbo_zero ? 4'd8 : bp ? len1 : len0;
    assign dmem_req_we    = !sp_hold && wk_state != WK_REQ && (vb3_valid ? vb3_st : m_req_st
                         && (m_state == M_AMO_ST || m_state == M_TAG_ST_REQ
                             || (m_state == M_REQ
                                 && (m_d.kind == K_STORE || m_d.kind == K_SC || cbo_zero || v_st))));
    assign dmem_req_wdata = vb3_valid ? vb3_wdata : m_state == M_TAG_ST_REQ ? m_tag_wdata
                          : cbo_zero ? '0 : bp ? mem_wdata >> {len0, 3'b000} : mem_wdata;
    wire d_acc  = dmem_req_valid && dmem_req_ready;
    wire sp_acc = sp_req && dmem_req_ready;
    assign ps_go  = m_req_st && bus_mine && dmem_req_ready && m_posted && m_state == M_REQ;
    assign ps_acc = ps_go && !(m_new && irq_take);

    // A2 moves into MEM when MEM is free by the edge, and A1 into A2 when
    // A2 is; A1 waits while MEM has the DTLB.
    // Nothing moves into MEM while a WFI waits: what follows it (fetched
    // again after its flush) must not make its access, or retire, before
    // the wakeup.
    wire m_accept  = !m_valid || m_done;
    wire a2_go     = a2_valid && m_accept && !pmp_busy && !i_pmp_grant && !sleep;
    wire a2_accept = !a2_valid || a2_go;
    wire a1_go     = a1_valid && a2_accept && !(tlb_mem && a1_plain);
    assign a1_accept = !a1_valid || a1_go;
    // What MEM takes from A2: fast (translated and checked here) or not.
    wire a2_pass   = a2_fast && pmp_d_ok;

    // ------------------------------------------------------------------
    // State
    // ------------------------------------------------------------------
    always_ff @(posedge clk) begin
        rvfi_valid     <= 1'b0;
        rvfi_vst_valid <= 1'b0;
        if (rvfi_vst_now) begin
            rvfi_vst_valid <= 1'b1;
            rvfi_vst_addr  <= vb_pass ? vb3_raw   : mem_raw;
            rvfi_vst_size  <= vb_pass ? vb3_size  : v_size;
            rvfi_vst_wdata <= vb_pass ? vb3_wdata : mem_wdata;
        end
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
            f_hold_mtag  <= 1'b0;
            f_im_wr      <= '0;
            f_im_rd      <= '0;
            f_stop       <= 1'b0;
            f_blocked    <= 1'b0;
            f_pfault     <= FLT_NONE;
            fq_head      <= '0;
            fq_count     <= '0;
            d_valid      <= 1'b0;
            ras_ptr      <= '0;
            x_ras        <= 1'b0;
            x_valid      <= 1'b0;
            x_started    <= 1'b0;
            x_done       <= 1'b0;
            a1_valid     <= 1'b0;
            a2_valid     <= 1'b0;
            m_valid      <= 1'b0;
            m_state      <= M_NEW;
            m_new        <= 1'b0;
            sp_hold      <= 1'b0;
            sp_out       <= 1'b0;
            d_busy       <= 1'b0;
            a2_sp        <= 1'b0;
            a2_sd_valid  <= 1'b0;
            a1_sp        <= 1'b0;
            a1_sd_valid  <= 1'b0;
            lp_valid     <= 1'b0;
            m_ld_fwd     <= 1'b0;
            m_sp         <= 1'b0;
            m_sd_valid   <= 1'b0;
            wk_state     <= WK_IDLE;
            wk_tag       <= 1'b0;
            sleep        <= 1'b0;
            res_valid    <= 1'b0;
            piece        <= 1'b0;
            bp           <= 1'b0;
            tag_prng     <= 64'h9e37_79b9_7f4a_7c15;
            tag_is_set   <= 1'b0;
            tag_is_chk   <= 1'b0;
            order        <= '0;
        end else begin
            // ---------------- IF and IA ----------------
            f_out  <= f_out + 4'(f_acc) - 4'(imem_rsp_valid);
            f_hold <= imem_req_valid && !imem_req_ready;
            if (imem_req_valid && !imem_req_ready && !f_hold) begin
                f_hold_addr <= imem_req_addr;
                f_hold_mtag <= xl_i && !(virt && !vsatp_sv39) ? ft_mtag : 1'b0;
            end
            if (f_acc) begin
                f_imtag[f_im_wr] <= f_hold ? f_hold_mtag
                                  : (xl_i && !(virt && !vsatp_sv39) ? ft_mtag : 1'b0);
                f_im_wr <= f_im_wr + 4'd1;
            end
            if (imem_rsp_valid) f_im_rd <= f_im_rd + 4'd1;
            // A request held at a redirect, or made in its cycle, is stale.
            f_hold_stale <= imem_req_valid && !imem_req_ready && ((f_hold && f_hold_stale) || redirect);
            if (!ft_valid) begin
                ft_valid <= 1'b1;
                ft_ok    <= itlb_ok;
                ft_ppn   <= itlb_ppn;
                ft_mtag  <= itlb_mtag;
            end
            if (!fp_valid && i_pmp_grant) begin
                fp_valid <= 1'b1;
                fp_ok    <= pmp_d_ok;
                fp_part  <= pmp_part;
            end
            if (redirect || f_adv || (wk_ok && wk_fetch) || f_settle) begin
                fw_valid <= 1'b0;
            end else if (fp_valid && fp_part && !fw_valid && i_pmp_grant) begin
                fw_valid <= 1'b1;
                fw_ok    <= pmp_d_ok;
            end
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
                fq_mtag[fq_tail] <= in_mtag;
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
                if (wk_fault && wk_fetch) begin
                    f_pfault <= wk_fault_page ? FLT_PAGE : wk_fault_guest ? FLT_GUEST : FLT_ACCESS;
                    f_tval2  <= wk_tval2;
                    f_tinst  <= wk_tinst;
                end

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
            // Each stage's valid bit takes a flush or redirect; what it holds
            // loads whenever the stage is free, flush or not (a flushed
            // stage's contents are never used), so that the wide enables
            // do not wait on the trap and redirect decisions.
            if (redirect)    d_valid <= 1'b0;
            else if (d_free) d_valid <= al_deliver;
            // The stack moves a cycle after the call or return left ID, from
            // EX's registers, so that EX's redirect (which d_go waits on)
            // does not lead to its write enables. A return is never in ID
            // within a cycle of the call or return before it: each
            // redirects fetch.
            if (x_ras) begin
                // Pop and push together replace the top.
                if (x_push) ras[!x_pop ? ras_ptr + 3'd1 : ras_ptr] <= x_pc_next;
                ras_ptr <= ras_ptr + 3'(x_push && !x_pop) - 3'(x_pop && !x_push);
            end
            if (d_free) begin
                d_pc    <= apc;
                d_insn  <= al_insn;
                d_flt   <= al_flt;
                d_ftval <= al_tval;
                d_mtag  <= al_mtag;
            end

            // ---------------- EX ----------------
            x_ras <= 1'b0;
            if (m_flush) begin
                x_valid   <= 1'b0;
                x_started <= 1'b0;
                x_done    <= 1'b0;
            end else if (!x_valid || x_go) begin
                x_valid   <= d_go;
                x_ras     <= d_go && (d_push || d_pop);
                x_started <= 1'b0;
                x_done    <= 1'b0;
            end else begin
                if (x_md_start || x_fpu_start) x_started <= 1'b1;
                if (x_unit_done) x_done <= 1'b1;
            end
            if (!x_valid || x_go) begin
                x_pc      <= d_pc;
                x_insn    <= d_insn;
                xd        <= dd;
                x_clegal  <= d_clegal;
                x_flt     <= d_flt;
                x_ftval   <= d_ftval;
                x_mtag    <= d_mtag;
                x_pred    <= d_pred;
                x_ptarget <= d_target;
                x_push    <= d_push;
                x_pop     <= d_pop;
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
                if (x_unit_done) begin
                    x_res   <= x_unit_res;
                    x_flags <= x_unit_fl;
                end
            end

            // ---------------- A1 and A2 ----------------
            if (m_flush)        a1_valid <= 1'b0;
            else if (a1_accept) a1_valid <= x_go;
            if (a1_accept) a1 <= x_out;
            if (m_flush)        a2_valid <= 1'b0;
            else if (a2_accept) a2_valid <= a1_go;
            if (a2_accept) begin
                a2           <= a1;
                a2_fast      <= a1_fast;
                a2_cross     <= a1_cross;
                a2_ppn       <= a1_ppn;
                a2_pa        <= xl_d ? {8'b0, a1_ppn, a1.va[11:0]} : a1.va;
                a2_len0      <= a1_len0;
                a2_len1      <= a1_size - a1_len0;
                a2_va1       <= {a1.va[63:12] + 52'd1, 12'b0};
                a2_len0_mask <= ~({64{1'b1}} << {a1_len0, 3'b000});
            end

            // ---------------- the speculative channel ----------------
            d_busy  <= d_acc || (d_busy && !dmem_rsp_valid);
            sp_out  <= sp_acc || ps_acc || (sp_out && !dmem_rsp_valid);
            sp_hold <= sp_req && !dmem_req_ready;
            if ((sp_new || a1_new) && !dmem_req_ready) begin
                sp_haddr <= sp_new ? a2_pa : a1_pa;
                sp_hsize <= sp_new ? a2_len0 : a1_size;
            end
            // The last page A1 found in the DTLB for a load.
            if (m_flush) lp_valid <= 1'b0;
            else if (lp_take) begin
                lp_valid <= 1'b1;
                lp_vpn   <= a1.va[63:12];
                lp_ppn   <= dtlb_ppn;
            end
            if (m_flush) begin
                a1_sp       <= 1'b0;
                a1_sd_valid <= 1'b0;
                a2_sp       <= 1'b0;
                a2_sd_valid <= 1'b0;
                m_sp        <= 1'b0;
                m_sd_valid  <= 1'b0;
            end else begin
                if (m_accept) begin
                    m_sp       <= a2_go && a2_pass && ((a2_sp && !rsp_sp) || sp_new);
                    m_sd_valid <= a2_go && a2_pass && (a2_sd_valid || (a2_sp && rsp_sp));
                    m_sd_data  <= a2_sd_valid ? a2_sd_data : dmem_rsp_rdata;
                    m_sd_err   <= a2_sd_valid ? a2_sd_err : dmem_rsp_err;
                end else if (m_sp && rsp_sp) begin
                    m_sp       <= 1'b0;
                    m_sd_valid <= 1'b1;
                    m_sd_data  <= dmem_rsp_rdata;
                    m_sd_err   <= dmem_rsp_err;
                end
                // A1's load takes its request, or its response, on to A2.
                if (a2_accept) begin
                    a2_sp       <= a1_go && ((a1_sp && !rsp_sp) || a1_new);
                    a2_sd_valid <= a1_go && (a1_sd_valid || (a1_sp && rsp_sp));
                    a2_sd_data  <= a1_sd_valid ? a1_sd_data : dmem_rsp_rdata;
                    a2_sd_err   <= a1_sd_valid ? a1_sd_err : dmem_rsp_err;
                end else if (a2_sp && rsp_sp) begin
                    a2_sp       <= 1'b0;
                    a2_sd_valid <= 1'b1;
                    a2_sd_data  <= dmem_rsp_rdata;
                    a2_sd_err   <= dmem_rsp_err;
                end else if (sp_new) begin
                    a2_sp       <= 1'b1;
                end
                if (a1_accept) begin
                    a1_sp       <= 1'b0;
                    a1_sd_valid <= 1'b0;
                end else if (a1_sp && rsp_sp) begin
                    a1_sp       <= 1'b0;
                    a1_sd_valid <= 1'b1;
                    a1_sd_data  <= dmem_rsp_rdata;
                    a1_sd_err   <= dmem_rsp_err;
                end else if (a1_new) begin
                    a1_sp       <= 1'b1;
                end
            end

            // ---------------- MEM ----------------
            if (m_flush) begin
                m_valid  <= 1'b0;
                m_ld_fwd <= 1'b0;
            end else if (m_accept) begin
                m_valid <= a2_go;
                // Fast: a load already sent (or answered) waits in SPEC,
                // anything else asks in REQ; the rest starts over in NEW.
                m_state <= !a2_pass ? M_NEW
                         : a2.d.kind == K_LOAD && !a2_dev && (a2_sp || sp_new || a2_sd_valid) ? M_SPEC
                         : M_REQ;
                m_new   <= 1'b1;
                piece   <= 1'b0;
                bp      <= 1'b0;
                cz      <= '0;
                m_pc      <= a2.pc;
                m_insn    <= a2.insn;
                m_d       <= a2.d;
                m_flt     <= a2.flt;
                m_mtag    <= a2.mtag;
                m_exc       <= a2.exc;
                m_exc_cause <= a2.exc_cause;
                m_exc_tval  <= a2.exc_tval;
                m_exc_gva   <= a2.exc_gva;
                // A load whose response is in already carries its value,
                // which EX may then take from MEM (m_ld_fwd).
                m_result  <= a2.d.kind == K_LOAD ? a2_ld_value : a2.result;
                m_ld_fwd  <= a2_go && a2_pass && a2.d.kind == K_LOAD && !a2_dev
                          && (a2_sd_valid || (a2_sp && rsp_sp));
                m_flags   <= a2.flags;
                m_next_pc <= a2.next_pc;
                m_rs1     <= a2.rs1;
                m_rs2     <= a2.rs2;
                mem_va    <= a2.va;
                mem_raw   <= a2.raw;
                mem_wdata <= a2.wdata;
                crossing  <= a2_cross;
                len0      <= a2_len0;
                len1      <= a2_len1;
                va1       <= a2_va1;
                len0_mask <= a2_len0_mask;
                dpage0    <= a2_ppn;
                m_posted  <= a2_pass && a2_posted;  // (only the fast path's REQ is one piece, checked)
            end else begin
                if (m_live) m_new <= 1'b0;
                case (m_state)
                    // The first piece's lookup, which only a hit uses: a
                    // walk waits for XL, once the step is sure to make the
                    // access (no interrupt, no exception).
                    M_NEW: if (m_access) begin
                        if (m_mt != 2'd0 && vitt_ov[64]) begin
                            fin_trap  <= 1'b1;
                            fin_cause <= store_fault ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS;
                            fin_tval  <= is_cbo ? mem_va : vitt_ov[63:0];
                            fin_tval2 <= '0;
                            fin_tinst <= 1'b0;
                            m_state   <= M_FIN;
                        end else begin
                            dpage0     <= dtlb_ppn;
                            dleaf0_tag <= !m_sv39 ? 1'b1 : leaf_is_tagged(dtlb_perm, dtlb_mtag, 1'b1, m_priv);
                            m_state    <= !m_xl || dtlb_ok ? M_CHK : M_XL;
                        end
                    end else if (m_first && !irq_take && !m_exc && m_d.kind == K_CSR) begin
                        csr_old <= csr_rdata;
                        m_state <= M_CSR;
                    end else if (m_first && !irq_take && !m_exc && m_d.kind == K_GENTAG && mt_cur != 2'd0) begin
                        tag_prng  <= xorshift64(tag_prng);
                        gt_ph     <= 2'd0;
                        gt_step   <= 4'd0;
                        gt_sr     <= gt_lo_init;
                        gt_cnt    <= 8'd0;
                        gt_lo_cnt <= 8'd0;
                        gt_zero   <= 1'b0;
                        m_state   <= M_TAG_GEN;
                    end else if (m_first && !irq_take && !m_exc
                                 && (m_d.kind inside {K_SETTAG, K_CHECKTAG}) && mt_cur != 2'd0) begin
                        tag_is_set  <= m_d.kind == K_SETTAG;
                        tag_is_chk  <= m_d.kind == K_CHECKTAG;
                        tag_idx     <= 4'd0;
                        tag_cnt     <= m_d.rs2[3:0];
                        tag_base_va <= {mem_va[63:4], 4'b0};
                        tag_ptr     <= mt_cur == 2'd2 ? {3'b0, mem_raw[63:60]} : mem_raw[63:57];
                        m_state     <= M_TAG_XL;
                    end else if (vpu_go) begin
                        m_state <= M_VEC;
                    end
                    // An element access: worked out as A1 works out a
                    // load's or store's, and on through XL.
                    M_VEC: if (v_slow && !v_mretry) begin
                        v_word_q  <= vs_word;
                        mem_va    <= vs_va;
                        mem_raw   <= vs_raw;
                        mem_wdata <= vs_wdata;
                        v_size    <= vs_size;
                        crossing  <= vs_cross;
                        len0      <= vs_len0;
                        len1      <= vs_size - vs_len0;
                        va1       <= {vs_va[63:12] + 52'd1, 12'b0};
                        len0_mask <= ~({64{1'b1}} << {vs_len0, 3'b000});
                        piece     <= 1'b0;
                        bp        <= 1'b0;
                        m_state   <= M_XL;
                    end
                    M_XL: if (in_xl && !piece && m_d.kind == K_VEC && m_mt != 2'd0 && vitt_ov[64]) begin
                        if (v_cut) begin
                            m_state <= M_VEC;
                        end else begin
                            fin_trap  <= 1'b1;
                            fin_cause <= v_st ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS;
                            fin_tval  <= vitt_ov[63:0];
                            fin_tval2 <= '0;
                            fin_tinst <= 1'b0;
                            m_state   <= M_FIN;
                        end
                    end else if (in_xl && !dchk_walk) begin
                        if (piece) begin
                            dpage1     <= dtlb_ppn;
                            dleaf1_tag <= !m_sv39 ? 1'b1 : leaf_is_tagged(dtlb_perm, dtlb_mtag, 1'b1, m_priv);
                        end else begin
                            dpage0     <= dtlb_ppn;
                            dleaf0_tag <= !m_sv39 ? 1'b1 : leaf_is_tagged(dtlb_perm, dtlb_mtag, 1'b1, m_priv);
                        end
                        m_state <= M_CHK;
                    end else if (dchk_walk) begin
                        m_state <= M_WALK;
                    end
                    // The walk's page is used as it comes: HLV and HSV
                    // leave the DTLB as it was.
                    M_WALK: if (wk_ok) begin
                        if (piece) begin
                            dpage1     <= leaf_page;
                            dleaf1_tag <= !m_sv39 ? 1'b1 : leaf_is_tagged(tfill_perm, tfill_mtag, 1'b1, m_priv);
                        end else begin
                            dpage0     <= leaf_page;
                            dleaf0_tag <= !m_sv39 ? 1'b1 : leaf_is_tagged(tfill_perm, tfill_mtag, 1'b1, m_priv);
                        end
                        m_state <= M_CHK;
                    end else if (wk_fault && (v_cut || v_word)) begin
                        m_state   <= M_VEC;
                    end else if (wk_fault) begin
                        fin_trap  <= 1'b1;
                        fin_cause <= wk_fault_page  ? (store_fault ? CAUSE_STORE_PAGE : CAUSE_LOAD_PAGE)
                                   : wk_fault_guest ? (store_fault ? CAUSE_STORE_GUEST : CAUSE_LOAD_GUEST)
                                                    : (store_fault ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS);
                        fin_tval  <= wk_va;
                        fin_tval2 <= wk_tval2;
                        fin_tinst <= wk_tinst;
                        m_state   <= M_FIN;
                    end
                    M_CHK: if (in_chk) begin
                        if ((chk_fin || !in_ram) && v_word) begin
                            m_state   <= M_VEC;
                        end else if (chk_fin && v_cut) begin
                            m_state   <= M_VEC;
                        end else if (chk_fin) begin
                            fin_trap  <= chk_trap;
                            fin_cause <= chk_cause;
                            fin_tval  <= chk_tval;
                            fin_tval2 <= '0;
                            fin_tinst <= 1'b0;
                            m_state   <= M_FIN;
                        end else if (is_cbo && cz != 3'd7) begin
                            cz      <= cz + 3'd1;
                        end else if (!piece && crossing) begin
                            piece   <= 1'b1;
                            m_state <= M_XL;
                        end else if (reg_need_tag) begin
                            tag_is_set  <= 1'b0;
                            tag_is_chk  <= 1'b0;
                            tag_idx     <= 4'd0;
                            tag_base_va <= {m_acc_va[63:4], 4'b0};
                            tag_cnt     <= cbo_zero ? 4'd3
                                         : (({1'b0, m_acc_va[3:0]} + {1'b0, m_acc_len[3:0]}) > 5'd16 ? 4'd1 : 4'd0);
                            tag_ptr     <= m_mt == 2'd2 ? {3'b0, mem_raw[63:60]} : mem_raw[63:57];
                            m_state     <= M_TAG_XL;
                        end else begin
                            cz      <= '0;      // CBO.ZERO writes from the block's start
                            m_state <= M_REQ;
                        end
                    end
                    // ---------------- Zimt Tag FSM ----------------
                    M_TAG_GEN: case (gt_ph)
                        2'd0: begin
                            gt_cnt <= gt_cnt_nxt;
                            if (gt_step == 4'd7) begin
                                gt_lo_cnt <= gt_cnt_nxt;
                                gt_sr     <= gt_hi_init;
                                gt_step   <= 4'd8;
                            end else if (gt_step == 4'd15) begin
                                if (gt_cnt_nxt == 8'd0) begin
                                    gt_tag  <= 7'd0;
                                    gt_zero <= 1'b1;
                                    gt_ph   <= 2'd3;
                                end else begin
                                    gt_acc  <= 24'd0;
                                    gt_mul  <= gt_cnt_nxt;
                                    gt_step <= 4'd0;
                                    gt_ph   <= 2'd1;
                                end
                            end else begin
                                gt_sr   <= {8'b0, gt_sr[63:8]};
                                gt_step <= gt_step + 4'd1;
                            end
                        end
                        2'd1: begin
                            gt_acc <= gt_mul_sum[24:1];
                            gt_mul <= {1'b0, gt_mul[7:1]};
                            if (gt_step == 4'd7) begin
                                if (gt_mul_sum[24:17] >= gt_lo_cnt) begin
                                    gt_rem <= gt_mul_sum[24:17] - gt_lo_cnt;
                                    gt_sr  <= gt_hi_init;
                                    gt_tag <= 7'd64;
                                end else begin
                                    gt_rem <= gt_mul_sum[24:17];
                                    gt_sr  <= gt_lo_init;
                                    gt_tag <= 7'd0;
                                end
                                gt_ph <= 2'd2;
                            end else begin
                                gt_step <= gt_step + 4'd1;
                            end
                        end
                        2'd2: begin
                            if (gt_sr[0] && gt_rem == 8'd0) begin
                                gt_ph <= 2'd3;
                            end else begin
                                if (gt_sr[0]) gt_rem <= gt_rem - 8'd1;
                                gt_sr  <= {1'b0, gt_sr[63:1]};
                                gt_tag <= gt_tag + 7'd1;
                            end
                        end
                        default: ;
                    endcase
                    M_TAG_XL: begin
                        if (tag_op && tag_va_noncanon) begin
                            fin_trap  <= 1'b1;
                            fin_cause <= tag_is_set ? CAUSE_STORE_PAGE : CAUSE_LOAD_PAGE;
                            fin_tval  <= tag_cur_va;
                            fin_tval2 <= '0;
                            fin_tinst <= 1'b0;
                            m_state   <= M_FIN;
                        end else if (tag_is_set && vitt_ov[64]) begin
                            fin_trap  <= 1'b1;
                            fin_cause <= CAUSE_STORE_ACCESS;
                            fin_tval  <= vitt_ov[63:0];
                            fin_tval2 <= '0;
                            fin_tinst <= 1'b0;
                            m_state   <= M_FIN;
                        end else if (tag_xl) begin
                            if (wk_state == WK_IDLE) m_state <= M_TAG_WALK;
                        end else begin
                            tag_pa      <= tag_cur_tva;
                            tag_pbmt_io <= 1'b0;
                            m_state     <= M_TAG_CHK;
                        end
                    end
                    M_TAG_WALK: if (wk_ok) begin
                        tag_pa      <= {8'b0, leaf_page, tag_cur_tva[11:0]};
                        tag_pbmt_io <= (wk_virt && wk_g ? wk_vspbmt_io : (pte_pbmt == 2'd2))
                                    || (wk_g && pte_pbmt == 2'd2);
                        m_state     <= M_TAG_CHK;
                    end else if (wk_fault) begin
                        if (v_cut && !tag_op) begin
                            m_state <= M_VEC;
                        end else begin
                            fin_trap  <= 1'b1;
                            fin_cause <= wk_fault_page  ? (tag_is_set ? CAUSE_STORE_PAGE : CAUSE_LOAD_PAGE)
                                       : wk_fault_guest ? (tag_is_set ? CAUSE_STORE_GUEST : CAUSE_LOAD_GUEST)
                                                        : (tag_is_set ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS);
                            fin_tval  <= tag_cur_tva;
                            fin_tval2 <= wk_tval2;
                            fin_tinst <= wk_tinst;
                            m_state   <= M_FIN;
                        end
                    end
                    M_TAG_CHK: begin
                        if (!pmp_d_ok || (tag_is_set && (!tag_in_ram || tag_pbmt_io))) begin
                            if (v_cut && !tag_op) begin
                                m_state <= M_VEC;
                            end else begin
                                fin_trap  <= 1'b1;
                                fin_cause <= tag_is_set ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS;
                                fin_tval  <= tag_cur_tva;
                                fin_tval2 <= '0;
                                fin_tinst <= 1'b0;
                                m_state   <= M_FIN;
                            end
                        end else if (tag_is_set) begin
                            settag_pa[tag_idx] <= tag_pa;
                            if (tag_idx != tag_cnt) begin
                                tag_idx <= tag_idx + 4'd1;
                                m_state <= M_TAG_XL;
                            end else begin
                                tag_idx  <= 4'd0;
                                m_state  <= tag_mt == 2'd2 ? M_TAG_REQ : M_TAG_ST_REQ;
                            end
                        end else begin
                            m_state <= M_TAG_REQ;
                        end
                    end
                    M_TAG_REQ: if (m_req && dmem_req_ready) m_state <= M_TAG_WAIT;
                    M_TAG_WAIT: if (dmem_rsp_valid) begin
                        if (dmem_rsp_err) begin
                            if (v_cut && !tag_op) begin
                                m_state <= M_VEC;
                            end else begin
                                fin_trap  <= 1'b1;
                                fin_cause <= tag_is_set ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS;
                                fin_tval  <= tag_cur_tva;
                                fin_tval2 <= '0;
                                fin_tinst <= 1'b0;
                                m_state   <= M_FIN;
                            end
                        end else if (tag_is_set) begin
                            // 4-bit tag RMW: merge the target nibble and write back.
                            tag_wbyte <= tag_cur_va[4]
                                       ? {tag_ptr[3:0], dmem_rsp_rdata[3:0]}
                                       : {dmem_rsp_rdata[7:4], tag_ptr[3:0]};
                            m_state   <= M_TAG_ST_REQ;
                        end else if (tag_mismatch) begin
                            if (v_cut && !tag_op) begin
                                m_state <= M_VEC;
                            end else begin
                                fin_trap  <= 1'b1;
                                fin_cause <= CAUSE_SOFTWARE_CHECK;
                                fin_tval  <= TVAL_MTAG;
                                fin_tval2 <= '0;
                                fin_tinst <= 1'b0;
                                m_state   <= M_FIN;
                            end
                        end else if (tag_idx != tag_cnt) begin
                            tag_idx <= tag_idx + 4'd1;
                            m_state <= M_TAG_XL;
                        end else if (tag_is_chk || (m_d.kind == K_SC && !sc_ok)) begin
                            fin_trap <= 1'b0;
                            m_state  <= M_FIN;
                        end else begin
                            cz      <= '0;
                            m_state <= M_REQ;
                        end
                    end
                    M_TAG_ST_REQ: if (m_req && dmem_req_ready) m_state <= M_TAG_ST_WAIT;
                    M_TAG_ST_WAIT: if (dmem_rsp_valid) begin
                        if (dmem_rsp_err) begin
                            fin_trap  <= 1'b1;
                            fin_cause <= CAUSE_STORE_ACCESS;
                            fin_tval  <= tag_cur_tva;
                            fin_tval2 <= '0;
                            fin_tinst <= 1'b0;
                            m_state   <= M_FIN;
                        end else if (tag_idx != tag_cnt) begin
                            tag_idx <= tag_idx + 4'd1;
                            m_state <= tag_mt == 2'd2 ? M_TAG_REQ : M_TAG_ST_REQ;
                        end else begin
                            fin_trap <= 1'b0;
                            m_state  <= M_FIN;
                        end
                    end
                    M_REQ: if (m_req && dmem_req_ready) m_state <= M_WAIT;
                    M_WAIT: if (dmem_rsp_valid) begin
                        if (m_d.kind == K_VEC && dmem_rsp_err) begin
                            fin_trap  <= 1'b1;
                            fin_cause <= v_st ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS;
                            fin_tval  <= bp ? va1 : mem_va;
                            fin_tval2 <= '0;
                            fin_tinst <= 1'b0;
                            m_state   <= v_cut || v_word ? M_VEC : M_FIN;
                        end else if (!bp && crossing) begin
                            lo_bytes <= dmem_rsp_rdata;
                            bp       <= 1'b1;
                            m_state  <= M_REQ;
                        end else if (cbo_zero && cz != 3'd7) begin
                            cz      <= cz + 3'd1;
                            m_state <= M_REQ;
                        end else if (m_d.kind == K_VEC) begin
                            m_state <= M_VEC;
                        end else begin    // an AMO's load
                            amo_old   <= load_value;
                            amo_raw   <= dmem_rsp_rdata & size_mask;
                            mem_wdata <= amo_new & size_mask;
                            m_state   <= M_AMO_ST;
                        end
                    end
                    M_AMO_ST: if (m_req && dmem_req_ready) m_state <= M_AMO_ST_WAIT;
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
                WK_IDLE: if (f_walk || dchk_walk || tag_walk_go) begin
                    wk_va     <= wk_start_va;
                    wk_lvl    <= 2'd2;
                    wk_ppn    <= wk_start_virt ? vsatp_ppn : satp_ppn;
                    wk_fetch  <= f_walk;
                    wk_tag    <= !f_walk && tag_walk_go;
                    wk_store  <= !f_walk && (tag_walk_go ? tag_is_set : writes_mem);
                    wk_virt   <= wk_start_virt;
                    wk_priv   <= f_walk ? priv : tag_walk_go ? tag_priv : m_priv;
                    wk_hx     <= !f_walk && !tag_walk_go && m_d.hlvx;
                    wk_fill   <= f_walk || (!tag_walk_go && !m_hyp);
                    wk_vsbare <= !vsatp_sv39;
                    wk_vsmtag <= 1'b0;
                    wk_vspbmt_io <= 1'b0;
                    wk_direct <= 1'b0;
                    // A guest starts in G-stage: on its VS-stage root PTE's
                    // address, or (vsatp Bare) on the address itself.
                    wk_g      <= wk_start_virt && hgatp_on;
                    wk_gfinal <= !vsatp_sv39;
                    wk_gpa    <= !vsatp_sv39 ? wk_start_va : {8'b0, vsatp_ppn, wk_start_va[38:30], 3'b000};
                    wk_glvl   <= 2'd2;
                    wk_gppn   <= hgatp_ppn;
                    wk_state  <= WK_PMP;
                end
                WK_PMP: wk_state <= wk_fault ? WK_IDLE : WK_REQ;
                WK_REQ: if (wk_req && dmem_req_ready) wk_state <= WK_WAIT;
                WK_WAIT: if (dmem_rsp_valid) begin
                    pte      <= dmem_rsp_rdata;
                    pte_err  <= dmem_rsp_err;
                    wk_state <= WK_CHK;
                end
                default: begin  // WK_CHK
                    wk_state <= WK_PMP;
                    if (wk_fault || wk_ok) begin
                        wk_state <= WK_IDLE;
                    end else if (wk_g) begin
                        if (pte_table) begin
                            wk_gppn <= pte_ppn;
                            wk_glvl <= wk_glvl - 2'd1;
                        end else begin
                            // A VS-stage PTE's host address: read it.
                            wk_hpa    <= leaf_page;
                            wk_g      <= 1'b0;
                            wk_direct <= 1'b1;
                        end
                    end else if (pte_table) begin
                        wk_ppn    <= pte_ppn;
                        wk_lvl    <= wk_lvl - 2'd1;
                        wk_direct <= 1'b0;
                        // A guest's next VS-stage PTE needs G-stage first.
                        wk_g      <= wk_virt && hgatp_on;
                        wk_gfinal <= 1'b0;
                        wk_gpa    <= {8'b0, pte_ppn, wk_vpn_next, 3'b000};
                        wk_glvl   <= 2'd2;
                        wk_gppn   <= hgatp_ppn;
                    end else begin
                        // VS-stage's leaf: G-stage translates the address.
                        wk_vsperm    <= pte_perm;
                        wk_vsmtag    <= pte_mtag;
                        wk_vspbmt_io <= pte_pbmt == 2'd2;
                        wk_direct    <= 1'b0;
                        wk_g      <= 1'b1;
                        wk_gfinal <= 1'b1;
                        wk_gpa    <= {8'b0, leaf_page, wk_va[11:0]};
                        wk_glvl   <= 2'd2;
                        wk_gppn   <= hgatp_ppn;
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
                rvfi_virt      <= virt;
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
                                : m_state == M_WAIT || m_state == M_SPEC ? ld_bytes & size_mask : '0;
                rvfi_mem_wdata <= mem_step ? mem_wdata : '0;
                rvfi_csr_we    <= csr_we;
                rvfi_csr_addr  <= m_d.csr_addr;
                rvfi_csr_wdata <= csr_wresult;
            end
        end
    end

endmodule
