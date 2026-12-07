// The hart: RV64I, M, C, Zcb, Zba, Zbb, Zbs, Zicond, Zicsr and Zifencei,
// with M and U modes, PMP and M-mode interrupts, on a multicycle datapath
// (see the state machine below). Its parts are rtl/rvc_expand.sv,
// rtl/decode.sv, rtl/alu.sv, rtl/muldiv.sv, rtl/regfile.sv and rtl/csr.sv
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
//   imem: addr is any 2-byte-aligned address; the response is the 32 bits
//   there, little-endian, so a compressed instruction is in rdata[15:0]. err
//   says the address is not memory (an instruction access fault); rdata is
//   then meaningless.
//
//   dmem: addr is any byte address and size the access width in bytes (1, 2,
//   4 or 8). wdata and rdata are right-aligned: a byte is in [7:0]. A load's
//   response carries the bytes unextended; sign-extend in the core. A store
//   gets a response too, with only err meaningful. The bus model accepts any
//   alignment -- Zicclsm puts misaligned accesses in hardware, and a cache
//   that cannot cross a line will make the core split them, but not yet.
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
//   mem_*       the data access, if any: addr and size as on dmem, load
//               and/or store (an AMO is both), rdata the bytes loaded and
//               wdata the bytes stored, right-aligned like the bus.
//   irq         the interrupt lines as the step sampled them, in mip's bit
//               positions (MEIP, MTIP, MSIP): what decided whether it took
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
//   dbg_priv is the current privilege (after the last step).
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
    output logic [63:0] rvfi_mem_addr,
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
    input  logic [11:0] dbg_csr_addr,
    output logic [63:0] dbg_csr_data,
    output logic        dbg_csr_exists,
    output logic [1:0]  dbg_priv
);

    // Supervisor interrupts come with S-mode.
    /* verilator lint_off UNUSEDSIGNAL */
    logic unused;
    assign unused = irq_sei;
    /* verilator lint_on UNUSEDSIGNAL */

    // ------------------------------------------------------------------
    // One instruction at a time:
    //
    //   FETCH       the step boundary: take an interrupt if one is due, else
    //               request the instruction at pc, unless PMP refuses it
    //   FETCH_WAIT  wait for it; a bus error, or PMP's refusal, is an
    //               instruction access fault. An interrupt retires here.
    //   FETCH2      a 32-bit instruction at pc 2 mod 4 straddles two
    //   FETCH2_WAIT words: fetch its upper half from the next one, where a
    //               bus error or PMP's refusal faults with mtval = pc + 2
    //
    // Every fetch is of the aligned word holding the parcel wanted, so a
    // fault always belongs to the parcel that needed it: a compressed
    // instruction at the end of memory, or of what PMP allows, does not
    // fault for the word past it.
    //   EXEC        decode and execute; everything but a load or store
    //               retires (or traps) at the end of this cycle
    //   MEM         request the load or store
    //   MEM_WAIT    wait for it; it retires (or faults) when the response comes
    //   AMO_ST      an AMO's store, of what it computed from the value MEM
    //   AMO_ST_WAIT loaded: it retires (or faults) when the response comes
    //   MULDIV      wait for the multiplier/divider (65 cycles, always), then
    //               retire with its result
    //   WFI         after a WFI retires, wait until an interrupt is pending
    //               and enabled in mie, as Spike and the interpreter do; the
    //               next FETCH then takes it, or (with mstatus.MIE clear in
    //               M) fetches the instruction after the WFI
    //
    // A step retires at one clock edge, where the register file, CSRs, pc
    // and the RVFI registers are all written together, so rvfi_valid is
    // high in the cycle after (the next FETCH) with the state already
    // committed, as the testbench's contract asks.
    // ------------------------------------------------------------------
    typedef enum logic [3:0] {
        S_FETCH, S_FETCH_WAIT, S_FETCH2, S_FETCH2_WAIT, S_EXEC, S_MEM, S_MEM_WAIT,
        S_AMO_ST, S_AMO_ST_WAIT, S_MULDIV, S_WFI
    } state_t;
    state_t state;

    logic [63:0] pc;
    logic [63:0] fetch_addr;
    logic [31:0] insn;
    logic [63:0] order;
    // The data access, latched in EXEC for MEM and MEM_WAIT.
    logic [63:0] mem_addr;
    logic [63:0] mem_wdata;
    logic [63:0] amo_old;       // an AMO's loaded value, extended: its rd
    logic [63:0] amo_raw;       // ... and the bytes as the bus gave them, for RVFI
    // A: the reservation an LR takes and the next SC uses up. It covers the
    // LR's own bytes (the interpreter's choice, as sail's; Spike's is the
    // 64-byte block, and the checker resyncs after an SC whose outcome the
    // two decide differently). An SC matches it by size and doubleword.
    logic        res_valid;
    logic        res_d;         // an LR.D's (8 bytes), else an LR.W's
    logic [63:3] res_dw;
    logic        fetch_denied;  // PMP refused this fetch: FETCH_WAIT faults
    logic        irq_pend;      // FETCH took an interrupt: FETCH_WAIT retires it
    logic [4:0]  irq_cause;     // ... with this cause
    logic        fetch_held;    // FETCH's request is out, waiting for ready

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

    wire [3:0]  mem_size = 4'd1 << d.funct3[1:0];   // a load's or store's width
    // What PMP checks as a store: stores, SCs and AMOs (which need W, and W
    // implies R), so an AMO's faults are all store/AMO faults.
    wire        writes_mem = d.kind == K_STORE || d.kind == K_SC || d.kind == K_AMO;
    wire        is_atomic  = d.kind == K_LR || d.kind == K_SC || d.kind == K_AMO;
    wire [63:0] mem_ea     = rs1v + d.imm;          // a load's or store's address

    // CSR file, privilege and PMP.
    logic [63:0] csr_rdata, csr_wdata, csr_wresult, mtvec_base, mepc;
    logic        csr_exists, csr_denied, csr_we, tw, wake, trap, mret;
    logic        retire;     // this edge ends a step (see Retirement below)
    logic [63:0] trap_cause, trap_tval;
    logic [1:0]  priv;
    logic        mtvec_vec, irq_take, irq_sample;
    logic [4:0]  irq_code;
    logic [63:0] mip_lines;
    logic        pmp_i_ok, pmp_d_ok;
    logic [63:0] pmp_d_tval;
    csr u_csr (
        .clk, .rst,
        .addr(d.csr_addr), .rdata(csr_rdata), .exists(csr_exists),
        .we(csr_we), .wdata(csr_wdata), .wresult(csr_wresult), .denied(csr_denied),
        .retired(retire && !trap), .mtime,
        .trap, .trap_cause, .trap_tval, .trap_epc(pc),
        .mret,
        .irq_mei, .irq_mti, .irq_msi, .sample(irq_sample), .step(retire), .mip_out(mip_lines),
        .priv, .mtvec_base, .mtvec_vec, .mepc_out(mepc), .tw, .wake, .irq_take, .irq_code,
        .i_addr(fetch_addr), .i_ok(pmp_i_ok),
        .d_addr(mem_ea), .d_size(mem_size), .d_store(writes_mem),
        .d_ok(pmp_d_ok), .d_tval(pmp_d_tval),
        .dbg_addr(dbg_csr_addr), .dbg_data(dbg_csr_data), .dbg_exists(dbg_csr_exists)
    );
    assign dbg_priv = priv;
    assign sleeping = state == S_WFI;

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
                    || csr_denied                                   // a counter mcounteren hides
                    || (csr_writes && d.csr_addr[11:10] == 2'b11);  // read-only

    // The exception, if any, this instruction raises in EXEC. Misaligned
    // loads and stores are not exceptions here: Zicclsm, and the bus takes
    // them.
    logic        exc;
    logic [63:0] exc_cause, exc_tval;
    always_comb begin
        exc       = 1'b0;
        exc_cause = CAUSE_ILLEGAL;
        exc_tval  = {32'b0, insn};
        if (!d.legal || (compressed && !c_legal)
            || (d.kind == K_CSR && csr_illegal)
            || (d.kind == K_MRET && priv != PRIV_M)
            || (d.kind == K_WFI && priv != PRIV_M && tw)) begin
            exc = 1'b1;
        end else if (d.kind == K_ECALL) begin
            exc       = 1'b1;
            exc_cause = priv == PRIV_M ? CAUSE_ECALL_M : CAUSE_ECALL_U;
            exc_tval  = '0;
        end else if (d.kind == K_EBREAK) begin
            exc       = 1'b1;
            exc_cause = CAUSE_BREAKPOINT;
            exc_tval  = pc;
        end else if (is_atomic && (d.funct3[0] ? mem_ea[2:0] != 3'd0 : mem_ea[1:0] != 2'd0)) begin
            // Zicclsm does not cover A: a misaligned LR, SC or AMO traps,
            // before PMP is asked, as on the interpreter. (Spike raises an
            // access fault instead, which the spec also allows; the checker
            // resyncs after one.)
            exc       = 1'b1;
            exc_cause = d.kind == K_LR ? CAUSE_LOAD_MISALIGNED : CAUSE_STORE_MISALIGNED;
            exc_tval  = mem_ea;
        end else if ((d.kind == K_LOAD || d.kind == K_STORE || is_atomic) && !pmp_d_ok) begin
            // PMP refuses the access before it reaches the bus. An SC is
            // checked as its store even when its reservation has gone.
            exc       = 1'b1;
            exc_cause = writes_mem ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS;
            exc_tval  = pmp_d_tval;
        end else if ((d.kind == K_LR || d.kind == K_SC) && mem_ea < MEM_BASE) begin
            // LR and SC need memory that can be reserved, as in Spike: on a
            // device they fault without touching it (an SC even when it
            // would have failed anyway).
            exc       = 1'b1;
            exc_cause = d.kind == K_LR ? CAUSE_LOAD_ACCESS : CAUSE_STORE_ACCESS;
            exc_tval  = mem_ea;
        end
    end

    wire        sc_ok      = res_valid && res_d == d.funct3[0] && res_dw == mem_ea[63:3];

    // Loads: the bus returns the bytes right-aligned and unextended.
    logic [63:0] load_value;
    always_comb
        case (d.funct3)
            3'b000:  load_value = {{56{dmem_rsp_rdata[7]}},  dmem_rsp_rdata[7:0]};    // LB
            3'b001:  load_value = {{48{dmem_rsp_rdata[15]}}, dmem_rsp_rdata[15:0]};   // LH
            3'b010:  load_value = {{32{dmem_rsp_rdata[31]}}, dmem_rsp_rdata[31:0]};   // LW
            3'b100:  load_value = {56'b0, dmem_rsp_rdata[7:0]};                       // LBU
            3'b101:  load_value = {48'b0, dmem_rsp_rdata[15:0]};                      // LHU
            3'b110:  load_value = {32'b0, dmem_rsp_rdata[31:0]};                      // LWU
            default: load_value = dmem_rsp_rdata;                                     // LD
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
    // so the last sample is the one the decision was made on.
    // ------------------------------------------------------------------
    wire take_irq = state == S_FETCH && !fetch_held && irq_take;
    assign irq_sample = state == S_FETCH && !fetch_held;

    // ------------------------------------------------------------------
    // Retirement: what this cycle's edge commits, if anything
    // ------------------------------------------------------------------
    logic [63:0] next_pc;
    logic        is_mem;        // EXEC goes on to MEM
    // The step retiring now made a data access (RVFI's mem_* fields).
    wire mem_step = state == S_MEM_WAIT || state == S_AMO_ST_WAIT;
    assign md_start = state == S_EXEC && !exc && d.kind == K_MULDIV;
    always_comb begin
        retire     = 1'b0;
        trap       = 1'b0;
        trap_cause = exc_cause;
        trap_tval  = exc_tval;
        mret       = 1'b0;
        csr_we     = 1'b0;
        rf_we      = 1'b0;
        rf_wdata   = alu_y;
        next_pc    = pc_next;
        is_mem     = d.kind == K_LOAD || d.kind == K_STORE || d.kind == K_LR
                  || d.kind == K_AMO || (d.kind == K_SC && sc_ok);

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
            S_EXEC:
                if (exc) begin
                    retire = 1'b1;
                    trap   = 1'b1;
                end else if (!is_mem && d.kind != K_MULDIV) begin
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
                        K_SC:    begin rf_we = 1'b1; rf_wdata = 64'd1; end  // no reservation: fails
                        default: ;  // BRANCH, FENCE, WFI (which waits in S_WFI)
                    endcase
                end
            S_MULDIV:
                if (md_done) begin
                    retire   = 1'b1;
                    rf_we    = 1'b1;
                    rf_wdata = md_result;
                end
            S_MEM_WAIT:
                // An AMO's load goes on to its store, unless it faulted.
                if (dmem_rsp_valid && (d.kind != K_AMO || dmem_rsp_err)) begin
                    retire = 1'b1;
                    if (dmem_rsp_err) begin
                        trap       = 1'b1;
                        trap_cause = writes_mem ? CAUSE_STORE_ACCESS : CAUSE_LOAD_ACCESS;
                        trap_tval  = mem_addr;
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
                        trap_tval  = mem_addr;
                    end else begin
                        rf_we    = 1'b1;
                        rf_wdata = amo_old;
                    end
                end
            default: ;
        endcase
        if (trap) next_pc = mtvec_base + (irq_pend && mtvec_vec ? {57'b0, irq_cause, 2'b00} : 64'd0);
    end

    // ------------------------------------------------------------------
    // Buses
    // ------------------------------------------------------------------
    // The aligned word holding pc's parcel, or (FETCH2) the one after.
    assign fetch_addr     = {pc[63:2] + {61'b0, state == S_FETCH2}, 2'b00};
    assign imem_req_valid = ((state == S_FETCH && !take_irq) || state == S_FETCH2) && pmp_i_ok;
    assign imem_req_addr  = fetch_addr;

    assign dmem_req_valid = state == S_MEM || state == S_AMO_ST;
    assign dmem_req_addr  = mem_addr;
    assign dmem_req_size  = mem_size;
    assign dmem_req_we    = state == S_AMO_ST || d.kind == K_STORE || d.kind == K_SC;
    assign dmem_req_wdata = mem_wdata;

    // ------------------------------------------------------------------
    // State
    // ------------------------------------------------------------------
    always_ff @(posedge clk) begin
        rvfi_valid <= 1'b0;
        if (rst) begin
            state <= S_FETCH;
            pc    <= boot_addr;
            fetch_denied <= 1'b0;
            fetch_held   <= 1'b0;
            irq_pend     <= 1'b0;
            res_valid    <= 1'b0;
            order <= '0;
        end else begin
            case (state)
                // An interrupt, or a fetch PMP refuses, skips the bus and
                // retires in FETCH_WAIT (not here, where the last step's
                // RVFI record is still out).
                S_FETCH: if (take_irq) begin
                    irq_pend   <= 1'b1;
                    irq_cause  <= irq_code;
                    state      <= S_FETCH_WAIT;
                end else if (!pmp_i_ok || imem_req_ready) begin
                    fetch_denied <= !pmp_i_ok;
                    fetch_held   <= 1'b0;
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
                S_FETCH2: if (!pmp_i_ok || imem_req_ready) begin
                    fetch_denied <= !pmp_i_ok;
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
                    mem_addr  <= mem_ea;
                    mem_wdata <= rs2v & size_mask;
                    state     <= S_MEM;
                end else if (!exc && d.kind == K_MULDIV) begin
                    state <= S_MULDIV;
                end else if (!exc && d.kind == K_WFI && !wake) begin
                    state <= S_WFI;
                end else begin
                    state <= S_FETCH;
                end
                S_WFI: if (wake) state <= S_FETCH;
                S_MEM: if (dmem_req_ready) state <= S_MEM_WAIT;
                S_MEM_WAIT: if (dmem_rsp_valid) begin
                    if (d.kind == K_AMO && !dmem_rsp_err) begin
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
                default: state <= S_FETCH;
            endcase

            // The reservation: an LR that loaded takes it, and any SC that
            // retires (succeeding or failing, not faulting) gives it up.
            if (retire && !trap && d.kind == K_LR && state == S_MEM_WAIT) begin
                res_valid <= 1'b1;
                res_d     <= d.funct3[0];
                res_dw    <= mem_addr[63:3];
            end else if (retire && !trap && d.kind == K_SC
                         && (state == S_MEM_WAIT || state == S_EXEC)) begin
                res_valid <= 1'b0;
            end

            if (retire) begin
                pc    <= next_pc;
                order <= order + 64'd1;

                rvfi_valid     <= 1'b1;
                rvfi_order     <= order;
                rvfi_insn      <= state == S_FETCH_WAIT || state == S_FETCH2_WAIT ? 32'd0 : insn;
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
                rvfi_mem_addr  <= mem_step ? mem_addr : '0;
                rvfi_mem_size  <= mem_step ? mem_size : '0;
                rvfi_mem_load  <= mem_step && !trap && (d.kind == K_LOAD || d.kind == K_LR
                                                        || d.kind == K_AMO);
                rvfi_mem_store <= mem_step && !trap && writes_mem;
                rvfi_mem_rdata <= state == S_AMO_ST_WAIT ? amo_raw
                                : state == S_MEM_WAIT ? dmem_rsp_rdata & size_mask : '0;
                rvfi_mem_wdata <= mem_step ? mem_wdata : '0;
                rvfi_csr_we    <= csr_we;
                rvfi_csr_addr  <= d.csr_addr;
                rvfi_csr_wdata <= csr_wresult;
            end
        end
    end

endmodule
