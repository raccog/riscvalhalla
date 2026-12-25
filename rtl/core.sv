// A pipelined core with M, S and U modes and Sv39, for RVA22. Instructions issue
// and finish in order:
//
//   fetch    (frontend.sv) predict, translate the PC and ask for a doubleword,
//            then queue what comes back
//   decode   expand, decode, and read registers, or take results on their way there
//   execute  ALU, branches, dividers
//   memory   translate the address of a load or store, and send its request
//   commit   take the answer; do everything that changes CSRs, traps included
//   write    the register files
//
// Floating-point operations (fpu.sv) go through the same stages, and have their results
// in the last.
//
// Nothing changes outside the core or in its CSRs before commit, except that a
// load or store in memory sends its request, which it does only when the
// instruction in commit is finishing without a trap. Decode holds back what
// follows a `serial` instruction, so commit can change CSRs with nothing behind
// it but fetches.
//
// Both buses take a request in a cycle with `req_valid` and `req_ready`, and answer
// each in order with `resp_valid`, in a later cycle. A request not yet taken may
// change or go away. Addresses are of aligned doublewords. A memory with
// synchronous reads can look itself up as the request arrives: bits 11:3 of an
// address come early in the cycle, and the rest, from a TLB, late. Fetches are
// speculative and so must have no side effects; up to four are under way at
// once. The data bus has one access under way at a time, never a speculative
// one, except that the page-table walker reads there for speculative fetches.
//
// Other cores may use the same memory; `dmem_req_op` tells a cache what it has to
// know for that. An AMO's write is the next request after its read. An SC writes
// only if the core still has the reservation and the cache has not seen another
// core write to the line: `dmem_resp_sc_fail` says that it has.
//
// With `zimt` the core has memory tagging for U-mode (the draft Zimt, see src/tagging.rs).
// While that is on, a load or store of U-mode's stays in the memory stage while its pages,
// the tag table and then its tags are looked at. Tags are read over the data bus, once
// commit is empty, so never for an instruction that may not be reached. After that the access
// is made as if nothing had been. SETTAG finds its addresses in the same way and writes in
// commit, like an AMO.
//
// A debugger (rtl/soc/debug_module.sv) can put the core into debug mode, which is entered
// in place of an instruction, like an interrupt, but writes no CSRs that a program sees.
// There the core waits, with decode giving out nothing, until it is told to resume or to run
// a program of the debugger's, which it does in M-mode and until the first trap: EBREAK, if
// all is well. What it does in debug mode does not show on the retirement port.
module core
  import riscv_pkg::*;
#(
    parameter logic [63:0] HART_ID = 64'd0,
    parameter int L2_TLB_ENTRIES = 512
) (
    input logic        clk,
    input logic        rst,
    input logic [63:0] reset_pc,  // where to start, read during reset
    input logic        zimt,      // constant: whether there is memory tagging

    output logic        imem_req_valid,
    input  logic        imem_req_ready,
    output logic [63:0] imem_req_addr,
    input  logic        imem_resp_valid,
    input  logic [63:0] imem_resp_rdata,
    input  logic        imem_resp_err,

    output logic        dmem_req_valid,
    input  logic        dmem_req_ready,
    output logic        dmem_req_we,
    output dmem_op_t    dmem_req_op,
    output logic [63:0] dmem_req_addr,
    output logic [7:0]  dmem_req_be,     // bytes read or written
    output logic [63:0] dmem_req_wdata,
    input  logic        dmem_resp_valid,  // for writes too
    input  logic [63:0] dmem_resp_rdata,
    input  logic        dmem_resp_err,
    input  logic        dmem_resp_sc_fail,

    output logic        fence_i,  // the instruction cache must forget everything

    input logic        irq_msi,
    input logic        irq_mti,
    input logic        irq_mei,
    input logic        irq_sei,
    input logic [63:0] mtime,

    // Debug mode. `debug_halt` is held until the core is there; the other two last a cycle,
    // and do something only while it is idle there.
    input  logic       debug_halt,
    input  logic [2:0] debug_halt_cause,
    input  logic       debug_go,         // run the program at DEBUG_PROGRAM
    input  logic       debug_resume,
    output logic       debug_mode,
    output logic       debug_idle,       // in debug mode, and no program is running
    output logic       debug_exception,  // the last program did not end with its EBREAK

    // What the core has just done, valid for one cycle per instruction, trap or
    // interrupt, in program order. In that cycle the CSRs hold the values that it
    // left, whatever is behind it in the pipeline.
    output logic        retire_valid,
    output logic [63:0] retire_pc,
    output logic [63:0] retire_next_pc,
    output logic [31:0] retire_insn,       // 0 if nothing was fetched
    output priv_t       retire_priv,
    output priv_t       retire_next_priv,
    output logic        retire_trap,
    output logic        retire_trap_irq,
    output logic [5:0]  retire_trap_cause,
    output logic [63:0] retire_trap_tval,
    output logic        retire_rd_we,
    output logic [4:0]  retire_rd,
    output logic [63:0] retire_rd_data,
    output logic        retire_frd_we,
    output logic [63:0] retire_frd_data,   // for the register `retire_rd`
    output logic        retire_store,
    output logic [63:0] retire_store_addr,
    output logic [3:0]  retire_store_len,
    output logic [63:0] retire_store_data,
    // The interrupt lines (bit 0 up: msi, mti, mei, sei, sti by stimecmp, lcofi) and time
    // it saw.
    output logic [5:0]  retire_irq_lines,
    output logic [63:0] retire_mtime,
    output logic        sleeping           // waiting in WFI
);
  // ------------------------------------------------------------- pipeline

  // What stays with an instruction from execute to commit.
  typedef struct packed {
    logic [63:0] pc;
    logic [63:0] next_pc;   // of the next instruction to run
    logic [31:0] fetched;   // 0 if nothing was fetched
    logic [31:0] insn;      // expanded if compressed
    unit_t       unit;
    logic        serial;
    logic        memory;    // it is a load, a store or an atomic
    logic        rd_we;     // never for x0
    logic        frd_we;
    logic        trap;      // it has trapped, and does nothing more
    logic [5:0]  cause;
    logic [63:0] tval;
  } common_t;

  typedef struct packed {
    common_t     c;
    alu_op_t     alu_op;
    bits_op_t    bits_op;
    logic        word;
    logic        a_word;
    logic [1:0]  a_shift;
    logic        b_invert;
    alu_a_t      a_sel;
    logic        b_imm;
    logic [63:0] imm;
    logic [63:0] rs1_data;
    logic [63:0] rs2_data;
    fpu_ctrl_t   fpu;
    logic [63:0] frs1_data;
    logic [63:0] frs2_data;
    logic [63:0] frs3_data;
    logic        exempt;     // from pages with MTAG, so its accesses are not checked
    prediction_t prediction;
  } execute_t;

  typedef struct packed {
    common_t     c;
    logic        irq;        // the trap is an interrupt
    logic        halt;       // it is no trap, but enters debug mode
    logic [2:0]  halt_cause;
    logic [5:0]  irq_lines;  // as they were when it was decided whether to interrupt
    logic        final_;     // `result` is what rd gets
    logic [63:0] result;     // or the address of a load or store
    logic [63:0] rs2_data;
    logic [3:0]  tag;        // of the pointer, which `result` has lost
  } memory_t;

  // A multi-access instruction makes its accesses from commit.
  typedef enum logic [2:0] {
    P_PROBE,   // see that both pages, or a whole block, can be written, before writing any
    P_PROBE2,
    P_MEM,     // the first or only access; for CBO.ZERO all of them
    P_MEM2,    // the rest of one that crosses a doubleword
    P_AMO,     // the write of an AMO or SETTAG, after P_MEM has read
    P_AMO2     // and of SETTAG after P_MEM2
  } phase_t;

  function automatic logic is_memory(unit_t unit);
    return unit inside {UNIT_LOAD, UNIT_STORE, UNIT_LR, UNIT_SC, UNIT_AMO, UNIT_CBO, UNIT_CBO_ZERO,
        UNIT_SETTAG, UNIT_CHECKTAG};
  endfunction

  function automatic logic is_store(unit_t unit);
    return unit inside {UNIT_STORE, UNIT_SC, UNIT_AMO, UNIT_CBO_ZERO, UNIT_SETTAG};
  endfunction

  logic     x_valid_q, m_valid_q, c_valid_q;
  execute_t x_q;
  memory_t  m_q, c_q;

  // A stage's instruction moves on when `_go`; a stage can take one when `_ready`.
  logic d_go, x_go, m_go, c_done;
  logic x_ready, m_ready, c_ready;

  // Commit ends what is behind it: at a trap, and again in the next cycle, when
  // the trap is entered; and after an instruction that changes how fetches work.
  // The same goes for the start of what follows a wait in debug mode, but that there is
  // nothing to end.
  logic c_trap, c_refetch, trap_q, debug_launch, flush;
  assign flush = c_trap || c_refetch || trap_q || debug_launch;

  // The interrupt lines come in through a register.
  logic [5:0]  irq_q;
  logic        lcofip;
  logic [63:0] mtime_q, stimecmp;

  // A write to stimecmp shows a little later in `irq_q`, which is allowed.
  always_ff @(posedge clk) begin
    irq_q   <= {lcofip, mtime_q >= stimecmp, irq_sei, irq_mei, irq_mti, irq_msi};
    mtime_q <= mtime;
  end

  // ---------------------------------------------------------------- fetch

  logic        f_valid, f_fault, f_fault_page, f_mtag, itlb_mtag;
  logic [63:0] f_pc, f_next_pc, f_fault_addr;
  logic [31:0] f_insn;
  prediction_t f_prediction;

  logic        redirect, x_redirect;
  logic [63:0] redirect_pc, x_next_pc, csr_target;

  logic        itlb_req, itlb_hit, itlb_miss, itlb_fault, itlb_fill;
  logic [63:3] itlb_va, itlb_pa;
  logic        fetch_walk_fault, walk_fault_pte, walk_cancel;

  logic                  train_q, train_keep_q, train_count_q;
  logic [63:1]           train_next_q, train_addr;
  flow_t                 train_flow_q;
  logic [63:0]           train_target_q;
  logic [COUNT_BITS-1:0] train_index_q;
  logic [1:0]            train_new_q;
  past_t                 x_past;
  logic                  x_call;

  assign redirect = flush || x_redirect;

  always_comb begin
    if (trap_q || debug_launch || (flush && c_q.c.unit inside {UNIT_MRET, UNIT_SRET}))
      redirect_pc = csr_target;
    else redirect_pc = flush ? c_q.c.next_pc : x_next_pc;
  end

  frontend frontend (
      .clk,
      .rst,
      .reset_pc,
      .redirect,
      .redirect_pc,
      .imem_req_valid,
      .imem_req_ready,
      .imem_req_addr,
      .imem_resp_valid,
      .imem_resp_rdata,
      .imem_resp_err,
      .tlb_req(itlb_req),
      .tlb_va(itlb_va),
      .tlb_hit(itlb_hit),
      .tlb_fault(itlb_fault),
      .tlb_pa(itlb_pa),
      .tlb_mtag(itlb_mtag),
      .walk_fault(fetch_walk_fault),
      .walk_fault_pte,
      .walk_cancel,
      .valid(f_valid),
      .ready(d_go),
      .pc(f_pc),
      .next_pc(f_next_pc),
      .insn(f_insn),
      .prediction(f_prediction),
      .mtag(f_mtag),
      .fault(f_fault),
      .fault_page(f_fault_page),
      .fault_addr(f_fault_addr),
      .train(train_q),
      .train_keep(train_keep_q),
      .train_addr,
      .train_flow(train_flow_q),
      .train_target(train_target_q),
      .train_count(train_count_q),
      .train_index(train_index_q),
      .train_new(train_new_q),
      .repair(x_redirect && !flush),
      .repair_past(x_past),
      .repair_call(x_call),
      .repair_return(x_q.c.next_pc[38:1])
  );

  // --------------------------------------------------------------- decode

  ctrl_t       ctrl;
  logic [31:0] d_insn, expanded;
  logic        serial_ahead, store_ahead;
  execute_t    d;

  assign d_insn = f_insn[1:0] == 2'b11 ? f_insn : expanded;

  rvc_expander rvc_expander (
      .c(f_insn[15:0]),
      .insn(expanded)
  );

  logic       fp_on;
  logic [2:0] cbo_on;
  logic [2:0] frm;
  logic       tags_on;

  decoder decoder (
      .insn(d_insn),
      .fp_on,
      .frm,
      .cbo_on,
      .zimt,
      .tags_on,
      .ctrl
  );

  logic        w_we_q;
  logic [4:0]  w_rd_q;
  logic [63:0] w_data_q;
  logic [63:0] file_rs1, file_rs2;

  regfile regfile (
      .clk,
      .we(w_we_q),
      .rd(w_rd_q),
      .rd_data(w_data_q),
      .rs1(d_insn[19:15]),
      .rs2(d_insn[24:20]),
      .rs1_data(file_rs1),
      .rs2_data(file_rs2)
  );

  // Operands come from the youngest instruction ahead that writes the register.
  // All are complete when an instruction leaves decode.
  logic        x_final, c_final;
  logic [63:0] x_result, c_result;
  logic [4:0]  rs[2];
  logic [63:0] file_data[2], operand[2];
  logic [1:0]  operand_wait;
  logic [31:0] pending, pending_c, fpending;
  logic        w_fwe_q, w_fp_rounded_q;

  assign rs        = '{d_insn[19:15], d_insn[24:20]};
  assign file_data = '{file_rs1, file_rs2};

  // What comes from registers is chosen from first, and then the two that come late.
  for (genvar i = 0; i < 2; i++) begin : g_operand
    logic        in_x, in_m, in_c, in_w;
    logic [63:0] early;
    assign in_x = x_valid_q && x_q.c.rd_we && x_q.c.insn[11:7] == rs[i];
    assign in_m = m_valid_q && m_q.c.rd_we && m_q.c.insn[11:7] == rs[i];
    assign in_c = c_valid_q && c_q.c.rd_we && c_q.c.insn[11:7] == rs[i] && !in_m;
    assign in_w = w_we_q && w_rd_q == rs[i];
    assign early      = in_m ? m_q.result : in_w ? w_data_q : file_data[i];
    assign operand[i] = in_x ? x_result : in_c ? c_result : early;
    assign operand_wait[i] = pending[rs[i]] || (pending_c[rs[i]] && !c_final);
  end

  // Which registers an instruction has to wait for. The number of the register is known
  // last, after a compressed instruction has been expanded, and all of fetch waits for
  // the answer. So it is worked out for every register first and the number only looks it
  // up. Whether the result in commit is there comes from the data cache, late too, and
  // is kept apart.
  always_comb begin
    pending   = '0;
    pending_c = '0;
    fpending  = '0;
    if (c_valid_q && c_q.c.rd_we) pending_c[c_q.c.insn[11:7]] = 1'b1;
    if (m_valid_q && m_q.c.rd_we) begin
      pending[m_q.c.insn[11:7]]   = !m_q.final_;
      pending_c[m_q.c.insn[11:7]] = 1'b0;
    end
    if (x_valid_q && x_q.c.rd_we) begin
      pending[x_q.c.insn[11:7]]   = !x_final;
      pending_c[x_q.c.insn[11:7]] = 1'b0;
    end

    if (w_fwe_q) fpending[w_rd_q] = w_fp_rounded_q;
    if (c_valid_q && c_q.c.frd_we) fpending[c_q.c.insn[11:7]] = !c_q.final_;
    if (m_valid_q && m_q.c.frd_we) fpending[m_q.c.insn[11:7]] = 1'b1;
    if (x_valid_q && x_q.c.frd_we) fpending[x_q.c.insn[11:7]] = 1'b1;
  end

  // The same for the floating-point registers, but only from results that are in a
  // register, so that the answer of the data cache and the FPU's rounding have no more to
  // drive. For the latter the registers are written a cycle after the write stage, from
  // `r_*`, when an operand can be had at the latest. Nor do they come from the memory stage,
  // where only the operations that round nothing would have one: with four places to take an
  // operand from, each of its bits is one LUT of an FPGA.
  logic        r_fwe_q;
  logic [4:0]  r_rd_q;
  logic [63:0] w_fdata, w_early_fdata, r_fdata_q;
  logic [63:0] file_frs1, file_frs2, file_frs3;
  logic [4:0]  frs[3];
  logic [63:0] ffile_data[3], foperand[3];
  logic [2:0]  foperand_wait;

  fregfile fregfile (
      .clk,
      .we(r_fwe_q),
      .rd(r_rd_q),
      .rd_data(r_fdata_q),
      .rs1(d_insn[19:15]),
      .rs2(d_insn[24:20]),
      .rs3(d_insn[31:27]),
      .rs1_data(file_frs1),
      .rs2_data(file_frs2),
      .rs3_data(file_frs3)
  );

  assign frs        = '{d_insn[19:15], d_insn[24:20], d_insn[31:27]};
  assign ffile_data = '{file_frs1, file_frs2, file_frs3};

  for (genvar i = 0; i < 3; i++) begin : g_foperand
    logic [1:0] from;
    always_comb begin
      from = 2'd0;
      if (c_valid_q && c_q.c.frd_we && c_q.c.insn[11:7] == frs[i]) from = 2'd3;
      else if (w_fwe_q && w_rd_q == frs[i]) from = 2'd2;
      else if (r_fwe_q && r_rd_q == frs[i]) from = 2'd1;
      unique case (from)
        2'd3:    foperand[i] = c_q.result;
        2'd2:    foperand[i] = w_early_fdata;
        2'd1:    foperand[i] = r_fdata_q;
        default: foperand[i] = ffile_data[i];
      endcase
    end
    assign foperand_wait[i] = fpending[frs[i]];
  end

  assign serial_ahead = (x_valid_q && x_q.c.serial) || (m_valid_q && m_q.c.serial)
      || (c_valid_q && c_q.c.serial) || debug_idle;

  // A store may be to a device and change an interrupt line. The spec promises
  // nothing about when that is seen, but programs that clear a timer and then
  // enable its interrupt, or change the CSRs their handler relies on, are better
  // off if a CSR instruction waits to see it.
  assign store_ahead = (x_valid_q && is_store(x_q.c.unit)) || (m_valid_q && is_store(m_q.c.unit))
      || (c_valid_q && is_store(c_q.c.unit));

  assign d_go = f_valid && x_ready && !serial_ahead && !(ctrl.serial && store_ahead)
      && (f_fault || (!(ctrl.rs1_re && operand_wait[0]) && !(ctrl.rs2_re && operand_wait[1])
          && (ctrl.frs_re & foperand_wait) == '0));

  always_comb begin
    d.c = '{
        pc: f_pc,
        next_pc: f_next_pc,
        fetched: f_fault ? '0 : f_insn,
        insn: d_insn,
        unit: f_fault ? UNIT_ALU : ctrl.unit,
        serial: ctrl.serial && !f_fault,
        memory: is_memory(ctrl.unit) && !f_fault,
        rd_we: ctrl.rd_we && ctrl.unit != UNIT_ILLEGAL && d_insn[11:7] != 5'd0 && !f_fault,
        frd_we: ctrl.frd_we && ctrl.unit != UNIT_ILLEGAL && !f_fault,
        trap: f_fault,
        cause: f_fault_page ? EXC_INSTR_PAGE : EXC_INSTR_ACCESS,
        // Or what an illegal instruction reports, if it is one.
        tval: f_fault ? f_fault_addr : {32'b0, f_insn}
    };
    d.alu_op     = ctrl.alu_op;
    d.bits_op    = ctrl.bits_op;
    d.word       = ctrl.word;
    d.a_word     = ctrl.a_word;
    d.a_shift    = ctrl.a_shift;
    d.b_invert   = ctrl.b_invert;
    d.a_sel      = ctrl.a_sel;
    d.b_imm      = ctrl.b_imm;
    d.imm        = ctrl.imm;
    d.rs1_data   = operand[0];
    d.rs2_data   = operand[1];
    d.fpu        = ctrl.fpu;
    d.frs1_data  = foperand[0];
    d.frs2_data  = foperand[1];
    d.frs3_data  = foperand[2];
    d.exempt     = f_mtag;
    d.prediction = f_prediction;
  end

  assign x_ready = !x_valid_q || x_go;

  always_ff @(posedge clk) begin
    if (rst || flush) x_valid_q <= 1'b0;
    else if (x_ready) x_valid_q <= d_go && !x_redirect;
    if (x_ready) x_q <= d;
  end

  // -------------------------------------------------------------- execute

  logic [63:0] alu_a, alu_b, alu_result, x_target;
  logic [2:0]  x_funct3;
  logic        x_first_q;  // the first cycle an instruction is here

  assign x_funct3 = x_q.c.insn[14:12];

  always_ff @(posedge clk) x_first_q <= x_ready;

  always_comb begin
    unique case (x_q.a_sel)
      A_PC:    alu_a = x_q.c.pc;
      A_ZERO:  alu_a = '0;
      default: alu_a = x_q.rs1_data;
    endcase
    alu_b = x_q.b_imm ? x_q.imm : x_q.rs2_data;
  end

  alu alu (
      .op(x_q.alu_op),
      .word(x_q.word),
      .a_word(x_q.a_word),
      .a_shift(x_q.a_shift),
      .b_invert(x_q.b_invert),
      .a(alu_a),
      .b(alu_b),
      .result(alu_result)
  );

  // For branches, and to find the smaller or the greater, where both are registers too. The
  // bit that says which numbers have no sign is not the same.
  logic x_unsigned, x_less;
  assign x_unsigned = x_q.c.unit == UNIT_BRANCH ? x_funct3[1] : x_funct3[0];
  assign x_less = {x_q.rs1_data[63] ^ !x_unsigned, x_q.rs1_data[62:0]}
      < {x_q.rs2_data[63] ^ !x_unsigned, x_q.rs2_data[62:0]};

  logic [63:0] bits_result;

  bitmanip bitmanip (
      .op(x_q.bits_op),
      .word(x_q.word),
      .a(x_q.rs1_data),
      .b(alu_b),
      .less(x_less),
      .result(bits_result)
  );

  // Every instruction is checked against its prediction, since the predictor may
  // take anything for a branch.
  logic branch_condition, x_taken, x_mispredicted;

  always_comb begin
    branch_condition = x_funct3[2] ? x_less : x_q.rs1_data == x_q.rs2_data;
    if (x_funct3[0]) branch_condition = !branch_condition;
  end

  // Whether a + b == sum, without a carry chain: each bit of the sum tells what
  // was carried into it, and the bits below tell what should have been.
  function automatic logic sum_is(logic [63:0] a, logic [63:0] b, logic [63:0] sum);
    logic [63:0] carry_in, carry_out, shifted;
    carry_in  = a ^ b ^ sum;
    carry_out = (a & b) | ((a | b) & ~sum);
    shifted   = carry_out << 1;
    return carry_in == shifted;
  endfunction

  logic x_target_right;
  assign x_target_right = sum_is(alu_a, alu_b,
                                 {x_q.prediction.target[63:1], alu_a[0] ^ alu_b[0]});

  assign x_taken = x_q.c.unit inside {UNIT_JAL, UNIT_JALR}
      || (x_q.c.unit == UNIT_BRANCH && branch_condition);
  assign x_target       = {alu_result[63:1], 1'b0};
  assign x_next_pc      = x_taken ? x_target : x_q.c.next_pc;
  assign x_mispredicted = x_taken
      ? !x_q.prediction.taken || !x_target_right : x_q.prediction.taken;
  assign x_redirect     = x_valid_q && x_first_q && !x_q.c.trap && x_mispredicted;

  flow_t x_flow;
  logic  x_links, x_returns;
  assign x_links   = x_q.c.insn[11:7] inside {5'd1, 5'd5};
  assign x_returns = x_q.c.insn[19:15] inside {5'd1, 5'd5} && x_q.c.insn[11:7] == 5'd0;

  always_comb begin
    if (x_q.c.unit == UNIT_BRANCH) x_flow = FLOW_BRANCH;
    else if (x_links) x_flow = FLOW_CALL;
    else if (x_q.c.unit == UNIT_JALR && x_returns) x_flow = FLOW_RETURN;
    else x_flow = FLOW_JUMP;
  end

  // What fetch should have made of it. This is used only if the prediction was wrong.
  assign x_call = x_taken && x_flow == FLOW_CALL;
  always_comb begin
    x_past = x_q.prediction.past;
    if (x_q.c.unit == UNIT_BRANCH) x_past.history = {x_past.history[HISTORY-2:0], x_taken};
    if (x_call) x_past.return_top = x_past.return_top + 1'b1;
    if (x_taken && x_flow == FLOW_RETURN) x_past.return_top = x_past.return_top - 1'b1;
  end

  // A branch or jump that is taken gets an entry. A branch that is not has nothing to
  // learn unless it has one. An entry that says something is always taken when it is not
  // is another program's, and goes.
  logic x_ends, x_not_its_own;
  assign x_ends = x_valid_q && x_first_q && !x_q.c.trap;
  assign x_not_its_own = x_q.prediction.taken && !x_taken
      && (x_q.c.unit != UNIT_BRANCH || !x_q.prediction.count[1]);

  always_ff @(posedge clk) begin
    train_q        <= !rst && x_ends && (x_taken || x_not_its_own);
    train_keep_q   <= x_taken;
    train_next_q   <= x_q.c.next_pc[63:1];
    train_flow_q   <= x_flow;
    train_target_q <= x_target;
    train_count_q  <= !rst && x_ends && x_q.c.unit == UNIT_BRANCH && (x_taken || x_q.prediction.hit);
    train_index_q  <= x_q.prediction.index;
    if (!x_q.prediction.hit) train_new_q <= 2'd2;
    else if (x_taken) train_new_q <= x_q.prediction.count + 2'(x_q.prediction.count != 2'd3);
    else train_new_q <= x_q.prediction.count - 2'(x_q.prediction.count != 2'd0);
  end
  assign train_addr = train_next_q - 63'd1;

  logic        div_done;
  logic [63:0] div_result, mul_result;

  divider divider (
      .clk,
      .rst,
      .start(x_valid_q && x_first_q && x_q.c.unit == UNIT_DIV),
      .funct3(x_funct3[1:0]),
      .word(x_q.word),
      .a(x_q.rs1_data),
      .b(x_q.rs2_data),
      .done(div_done),
      .result(div_result)
  );

  multiplier multiplier (
      .clk,
      .operands_en(x_go),
      .funct3(x_funct3[1:0]),
      .word(x_q.word),
      .a(x_q.rs1_data),
      .b(x_q.rs2_data),
      .product_en(m_go),
      .result_funct3(c_q.c.insn[13:12]),
      .result_word(c_q.c.insn[3]),
      .result(mul_result)
  );

  logic        x_done, x_is_fp, fpu_done, x_fp_final;
  logic [63:0] fpu_x_result, fpu_int_result, fpu_w_result;
  logic [4:0]  fpu_flags;

  assign x_is_fp    = x_q.c.unit == UNIT_FP;
  assign x_fp_final = x_is_fp
      && !(x_q.fpu.op inside {FP_ADD, FP_MUL, FP_FMA, FP_DIV, FP_SQRT, FP_CONVERT, FP_FROM_INT,
          FP_TO_INT});

  // It counts on this: a floating-point operation always leaves commit after one cycle.
  fpu fpu (
      .clk,
      .rst,
      .x_start(x_valid_q && x_first_q && x_is_fp),
      .x_ctrl(x_q.fpu),
      .x_a(x_q.frs1_data),
      .x_b(x_q.frs2_data),
      .x_c(x_q.frs3_data),
      .x_int(x_q.rs1_data),
      .x_imm(x_q.c.insn[19:15]),
      .x_done(fpu_done),
      .x_result(fpu_x_result),
      .x_go,
      .c_int_result(fpu_int_result),
      .w_result(fpu_w_result),
      .w_flags(fpu_flags)
  );

  always_comb begin
    unique case (x_q.c.unit)
      UNIT_DIV: x_done = div_done && !x_first_q;
      UNIT_FP:  x_done = fpu_done;
      default:  x_done = 1'b1;
    endcase
  end

  assign x_final = x_done && x_q.c.unit inside {UNIT_ALU, UNIT_JAL, UNIT_JALR, UNIT_DIV};
  assign x_go    = x_valid_q && x_done && m_ready;

  always_comb begin
    unique case (x_q.c.unit)
      UNIT_JAL, UNIT_JALR: x_result = x_q.c.next_pc;
      UNIT_DIV:            x_result = div_result;
      default:             x_result = alu_result;
    endcase
  end

  // An instruction is interrupted, or not, as it enters the memory stage. The
  // lines it saw then go along, so that if it reads mip it agrees.
  memory_t     x;
  logic        irq_valid;
  logic [5:0]  irq_cause;

  // Pointer masking (Ssnpm) replaces the upper 7 or 16 bits of an address by the one below
  // them, or with no translation by zeros. What it depends on changes only with nothing
  // else in the pipeline, long enough before the next access to come from registers.
  logic [1:0]  pmm, pmm_user, pmm_q, pmm_user_q, x_pmm;
  logic        pmm_signed_q;
  logic [63:0] x_address;

  always_ff @(posedge clk) begin
    pmm_q        <= pmm;
    pmm_signed_q <= satp_sv39;
    pmm_user_q   <= pmm_user;
    tags_check_q <= tags_check;
  end

  // MXR stops masking for loads and stores, but not for the instructions about tags.
  logic x_is_tag;
  assign x_is_tag = x_q.c.unit inside {UNIT_SETTAG, UNIT_CHECKTAG};
  assign x_pmm    = x_is_tag ? pmm_user_q : pmm_q;

  always_comb begin
    x_address = alu_result;
    if (x_pmm == 2'b10) x_address[63:57] = {7{pmm_signed_q && alu_result[56]}};
    if (x_pmm == 2'b11) x_address[63:48] = {16{pmm_signed_q && alu_result[47]}};
  end

  // Debug mode is entered in the same way, and goes first.
  logic                    debug_halts, step_q, stepped_q;
  logic                    debug_ebreak, debug_step;
  trigger_t [TRIGGERS-1:0] triggers;
  logic     [TRIGGERS-1:0] trigger_mode, x_trigger, m_trigger;

  for (genvar i = 0; i < TRIGGERS; i++) begin : g_trigger
    assign trigger_mode[i] = !debug_mode && ((priv == PRIV_M && triggers[i].m)
        || (priv == PRIV_S && triggers[i].s) || (priv == PRIV_U && triggers[i].u));
    assign x_trigger[i] = trigger_mode[i] && triggers[i].execute && triggers[i].address == x_q.c.pc;
  end
  assign debug_halts = !debug_mode && (debug_halt || stepped_q || x_trigger != '0);

  always_comb begin
    x.c         = x_q.c;
    x.c.next_pc = x_next_pc;
    x.irq       = irq_valid && !debug_halts;
    x.halt      = debug_halts;
    x.halt_cause = x_trigger != '0 ? HALT_TRIGGER : debug_halt ? debug_halt_cause : HALT_STEP;
    x.irq_lines = irq_q;
    // Decode does not take the results of the FPU and `bitmanip` from here, but from the
    // next stage.
    x.final_    = x_final || x_fp_final || x_q.c.unit == UNIT_BITS;
    unique case (x_q.c.unit)
      UNIT_FP:   x.result = fpu_x_result;
      UNIT_BITS: x.result = bits_result;
      default:   x.result = x_q.c.memory ? x_address : x_result;
    endcase
    x.rs2_data  = x_q.c.insn[6:0] == OP_STORE_FP ? x_q.frs2_data : x_q.rs2_data;
    if (x_q.c.unit == UNIT_CBO_ZERO) x.rs2_data = '0;
    x.tag       = alu_result[63:60];
    if (irq_valid || debug_halts) begin
      x.c.trap    = 1'b1;
      x.c.cause   = irq_cause;
      x.c.fetched = '0;
    end
  end

  assign m_ready = !m_valid_q || m_go;

  always_ff @(posedge clk) begin
    if (rst || flush) m_valid_q <= 1'b0;
    else if (m_ready) m_valid_q <= x_go;
    if (m_ready) m_q <= x;
    else if (m_watches && m_trigger != '0) begin
      m_q.c.trap     <= 1'b1;
      m_q.halt       <= 1'b1;
      m_q.halt_cause <= HALT_TRIGGER;
    end
  end

  // --------------------------------------------------------------- memory

  // An access is laid out over two doublewords; the second is used only when
  // the address is misaligned enough to reach it.
  function automatic logic [15:0] byte_enables(logic [1:0] size, logic [2:0] offset);
    return 16'((16'd1 << (4'd1 << size)) - 16'd1) << offset;
  endfunction

  logic        m_block;        // it is for a whole cache block, wherever in it the address is
  logic        m_access, m_misaligned, m_crosses, m_straddles, m_crosses_page, m_simple, m_request;
  logic        m_second_q;     // translating the second page of an access across two
  logic [63:0] m_va_q;         // the address to translate
  logic [15:0] m_be;
  access_t     m_access_type;
  logic        m_loads;
  logic        dtlb_hit, dtlb_miss, dtlb_fault, dtlb_fill, data_walk_fault, m_fault;
  logic [63:3] dtlb_pa;
  priv_t       priv, data_priv;

  assign m_block        = m_q.c.unit inside {UNIT_CBO, UNIT_CBO_ZERO};
  assign m_be           = byte_enables(m_q.c.insn[13:12], m_q.result[2:0]);
  assign m_crosses      = m_be[15:8] != 8'b0 && !m_block && !m_is_tag;
  // Whether the data are on two pages. The pipeline moves on this and not on
  // m_crosses_page, which is late: by the time that a tag instruction may leave, all of its
  // pages have been translated.
  assign m_straddles    = m_crosses && m_q.result[11:3] == '1;
  always_comb begin
    m_crosses_page = m_straddles;
    // First that of the chunks, and then that of their tags.
    if (m_is_tag) m_crosses_page = m_tag_state_q == TAG_PAGES ? m_chunks_cross
        : m_tag_crosses && m_tag_ends_page;
  end
  // Atomics must be aligned. Loads and stores need not be.
  assign m_misaligned = m_crosses || (m_q.c.insn[12] ? m_q.result[2:0] != '0 : m_q.result[1:0] != '0);
  assign m_access = m_valid_q && !m_q.c.trap && m_q.c.memory
      && (m_q.c.unit inside {UNIT_LOAD, UNIT_STORE} || m_block || m_is_tag || !m_misaligned);
  // The CBOs but CBO.ZERO may be used on what can be read, but their faults are those of
  // stores.
  assign m_loads       = m_q.c.unit inside {UNIT_LOAD, UNIT_LR, UNIT_CHECKTAG}
      || (m_tag_lookup && m_q.c.unit != UNIT_SETTAG);
  // While the pages are looked at, whether the access is to the tag table comes first.
  assign m_fault       = (dtlb_fault && !m_tag_pages) || data_walk_fault;

  // While there are watchpoints, every access spends a cycle here being compared with them
  // before anything is done about it.
  logic watching_q, watched_q, m_watches;
  assign m_watches = m_access && watching_q && !watched_q;

  for (genvar i = 0; i < TRIGGERS; i++) begin : g_watch
    assign m_trigger[i] = trigger_mode[i] && triggers[i].address == m_va_q
        && ((triggers[i].load && (m_loads || m_q.c.unit == UNIT_AMO))
            || (triggers[i].store && is_store(m_q.c.unit)));
  end

  always_ff @(posedge clk) begin
    watching_q <= 1'b0;
    for (int i = 0; i < TRIGGERS; i++)
      if (!debug_mode && (triggers[i].load || triggers[i].store)) watching_q <= 1'b1;
    watched_q <= !m_ready;
  end

  // One access that needs nothing else is sent from here. The rest wait for
  // commit, where they have the bus to themselves.
  assign m_simple  = m_q.c.unit inside {UNIT_LOAD, UNIT_STORE} && !m_crosses && !m_tag_busy;
  assign m_request = (m_access && m_simple && dtlb_hit && c_ready) || m_tag_request;

  // Whether to go is known last from the bus: from the answer that ends commit, and
  // from the cache, which takes a request if it can answer the one before. So all else
  // is worked out beside those.
  logic m_sends, m_goes_alone;

  assign m_sends      = m_access && m_simple && dtlb_hit && !c_request && !ptw_request;
  assign m_goes_alone = m_valid_q && ((!m_access && !m_tag_busy) || m_fault || m_tag_ends
      || (!m_simple && !m_tag_busy && dtlb_hit && (!m_straddles || m_second_q)));
  assign m_go         = c_ready && (m_goes_alone || (m_sends && dmem_free && dmem_req_ready));

  logic [63:3] m_first_pa_q;
  logic [63:0] m_va_next;

  // The next page, or for tags the next doubleword, which is where the next page starts too
  // if that is needed.
  assign m_va_next = {{m_va_q[63:12], m_tag_pages ? 9'h1ff : m_va_q[11:3]} + 61'd1, 3'b000};

  always_ff @(posedge clk) begin
    if (m_ready) begin
      m_second_q <= 1'b0;
      // An SFENCE.VMA in commit has its address looked up from here, and nothing behind it.
      if (x_valid_q) m_va_q <= x_address;
    end else if (m_tag_busy) begin
      if (m_tag_second) begin
        m_second_q   <= 1'b1;
        m_first_pa_q <= dtlb_pa;
      end
      if (m_tag_to_table || m_tag_to_data) m_second_q <= 1'b0;
      if (m_tag_second || m_tag_to_half) m_va_q <= m_va_next;
      if (m_tag_to_table) m_va_q <= m_tag_va;
      if (m_tag_to_data) m_va_q <= m_q.result;
    end else if (m_access && dtlb_hit && m_straddles && !m_second_q) begin
      m_second_q   <= 1'b1;
      m_va_q       <= m_va_next;
      m_first_pa_q <= dtlb_pa;
    end
  end

  memory_t m;
  always_comb begin
    m = m_q;
    if (m_valid_q && !m_q.c.trap && m_q.c.memory) begin
      m.c.tval = m_va_q;
      if (!m_access) begin
        m.c.trap  = 1'b1;
        m.c.cause = m_q.c.unit == UNIT_LR ? EXC_LOAD_MISALIGNED : EXC_STORE_MISALIGNED;
      end else if (m_tag_state_q == TAG_TRAP) begin
        m.c.trap  = 1'b1;
        m.c.cause = m_tag_cause_q;
        if (m_tag_cause_q == EXC_SOFTWARE_CHECK) m.c.tval = TAG_MISMATCH;
      end else if (m_fault) begin
        m.c.trap = 1'b1;
        if (!dtlb_fault && walk_fault_pte)
          m.c.cause = m_loads ? EXC_LOAD_ACCESS : EXC_STORE_ACCESS;
        else m.c.cause = m_loads ? EXC_LOAD_PAGE : EXC_STORE_PAGE;
      end
      if (m_q.c.unit == UNIT_CHECKTAG) m.c.memory = 1'b0;
      if (m_q.c.unit == UNIT_SETTAG) m.result = m_tag_va;
    end
    if (m_q.c.unit == UNIT_GENTAG) begin
      m.result = {tag_random_q[3:0], 60'b0};
      m.final_ = 1'b1;
    end
  end

  // ----------------------------------------------------------------- tags

  // The first tag and the 31 after it, of which an instruction needs up to 17, or 16
  // that start in the second half of a byte: a mask over two doublewords of tags. It says
  // which are the instruction's own.
  function automatic logic [31:0] tag_mask(logic [3:0] first, logic [3:0] more);
    return 32'((32'd2 << more) - 32'd1) << first;
  endfunction

  logic         tags_check, tags_check_q, tags_skip;
  logic [63:12] tag_table;
  logic [15:0]  tags_excluded;
  logic         m_is_tag, m_draws, m_tag_skip_q;
  logic         m_tag_pages, m_tag_lookup, m_tag_busy, m_tag_request, m_tag_ends;
  logic         m_tag_second, m_tag_to_table, m_tag_to_half, m_tag_to_data;
  logic         m_has_va;  // there is an address to translate in this state

  always_ff @(posedge clk) if (m_ready) m_is_tag <= x_is_tag;
  assign m_draws  = m_valid_q && !m_q.c.trap && m_q.c.unit == UNIT_GENTAG;

  typedef enum logic [2:0] {
    TAG_DONE,     // or nothing to do
    TAG_PAGES,    // translate the address, to see if the tags count, and keep out of the table
    TAG_LOOKUP,   // translate that of the tags, and ask for them
    TAG_WAIT,
    TAG_COMPARE,
    TAG_TRAP,
    TAG_DRAW      // for GENTAG
  } tag_state_t;

  tag_state_t m_tag_state_q, m_tag_state_d;
  logic [5:0] m_tag_cause_q, m_tag_cause_d;

  assign m_tag_pages  = m_tag_state_q == TAG_PAGES;
  assign m_tag_busy   = m_tag_state_q != TAG_DONE && (m_access || m_draws);
  assign m_tag_ends   = m_access && (m_tag_state_q == TAG_TRAP
      || (m_tag_state_q == TAG_DONE && m_q.c.unit == UNIT_CHECKTAG));

  // Which tags: of the chunks from `m_tag_first` on. A plain access touches one or two.
  /* verilator lint_off UNUSEDSIGNAL */
  logic [63:0]  m_tag_first;
  logic [51:0]  m_from_table;
  /* verilator lint_on UNUSEDSIGNAL */
  logic [3:0]   m_tag_more;
  logic [31:0]  m_tags;
  logic [63:0]  m_tag_va;
  logic         m_chunks_cross, m_tag_crosses, m_tag_ends_page, m_in_table, m_upper;

  always_comb begin
    m_tag_first = m_q.result;
    m_tag_more  = {3'b0, m_crosses && m_q.result[3]};
    if (m_is_tag) m_tag_more = m_q.c.insn[23:20];
    if (m_block) {m_tag_first[5:4], m_tag_more} = {2'd0, 4'd3};
  end
  assign m_tag_va       = {tag_table + 52'(m_tag_first[63:17]), m_tag_first[16:5]};
  assign m_tag_crosses  = m_tags[31:16] != '0;
  // Not right yet in the first cycle of an instruction, when TAG_PAGES has no use for them.
  always_ff @(posedge clk) begin
    m_tags          <= tag_mask(m_tag_first[7:4], m_tag_more);
    m_tag_ends_page <= m_tag_va[11:3] == '1;
  end
  assign m_chunks_cross = 9'(m_q.result[11:4]) + 9'(m_tag_more) > 9'd255;

  // The table is as large as its part of the address space needs: the lower half of
  // Sv39's, or without paging the 2 GiB of RAM. It starts on a page, so each page of an access
  // is in it or not.
  assign m_from_table = m_va_q[63:12] - tag_table;
  assign m_in_table   = satp_sv39 ? m_from_table[51:21] == '0 : m_from_table[51:14] == 38'd1;
  assign m_upper      = satp_sv39 && m_va_q[63:38] != '0;

  logic        dtlb_mtag, dtlb_io, m_tagged, m_tagged_q, m_upper_q, m_second_half_q;
  logic        m_tag_answer, m_tag_err_q, m_tag_differs;
  logic [15:0] m_tags_now;
  logic [63:0] tag_data_q;  // tags as they were read, here or for SETTAG

  // One page with MTAG is enough.
  assign m_tagged = m_tagged_q || !satp_sv39 || dtlb_mtag;

  assign m_tag_request = m_access && m_tag_lookup && m_q.c.unit != UNIT_SETTAG && dtlb_hit
      && dtlb_pa[63:31] == CACHEABLE && !dtlb_io && !c_valid_q;
  assign m_tag_answer  = m_tag_state_q == TAG_WAIT && dmem_resp_valid && !dmem_for_ptw_q;

  assign m_tags_now = m_second_half_q ? m_tags[31:16] : m_tags[15:0];
  always_comb begin
    m_tag_differs = 1'b0;
    for (int i = 0; i < 16; i++)
      if (m_tags_now[i] && tag_data_q[4*i+:4] != m_q.tag) m_tag_differs = 1'b1;
  end

  always_comb begin
    m_tag_state_d  = m_tag_state_q;
    m_tag_cause_d  = m_loads ? EXC_LOAD_PAGE : EXC_STORE_PAGE;
    m_tag_second   = 1'b0;
    m_tag_to_table = 1'b0;
    m_tag_to_half  = 1'b0;
    m_tag_to_data  = 1'b0;
    unique case (m_tag_state_q)
      TAG_PAGES:
      if (m_watches) ;
      else if (m_in_table && m_q.c.unit != UNIT_CHECKTAG) begin
        m_tag_state_d = TAG_TRAP;
        m_tag_cause_d = m_loads ? EXC_LOAD_ACCESS : EXC_STORE_ACCESS;
      end else if (dtlb_fault || (m_is_tag && m_upper)) m_tag_state_d = TAG_TRAP;
      else if (m_is_tag || dtlb_hit) begin
        if (m_crosses_page && !m_second_q) m_tag_second = 1'b1;
        else if (!m_is_tag && (m_tag_skip_q || !m_tagged)) m_tag_state_d = TAG_DONE;
        else if (!m_is_tag && (m_upper || m_upper_q)) begin
          m_tag_state_d = TAG_TRAP;
          m_tag_to_data = 1'b1;
        end else begin
          m_tag_state_d  = TAG_LOOKUP;
          m_tag_to_table = 1'b1;
        end
      end
      TAG_LOOKUP:
      // Whole doublewords are read, also to write half a byte, which only RAM allows.
      if (dtlb_hit && (dtlb_pa[63:31] != CACHEABLE || dtlb_io)) begin
        m_tag_state_d = TAG_TRAP;
        m_tag_cause_d = m_loads ? EXC_LOAD_ACCESS : EXC_STORE_ACCESS;
      end else if (m_q.c.unit == UNIT_SETTAG) begin
        if (dtlb_hit) begin
          if (m_crosses_page && !m_second_q) m_tag_second = 1'b1;
          else m_tag_state_d = TAG_DONE;
        end
      end else if (m_tag_request && !ptw_request && accepted) m_tag_state_d = TAG_WAIT;
      TAG_WAIT: if (m_tag_answer) m_tag_state_d = TAG_COMPARE;
      TAG_COMPARE:
      if (m_tag_err_q || m_tag_differs) begin
        m_tag_state_d = TAG_TRAP;
        m_tag_cause_d = m_tag_err_q ? EXC_LOAD_ACCESS : EXC_SOFTWARE_CHECK;
      end else if (m_tag_crosses && !m_second_half_q) begin
        m_tag_state_d = TAG_LOOKUP;
        m_tag_to_half = 1'b1;
      end else begin
        m_tag_state_d = TAG_DONE;
        m_tag_to_data = 1'b1;
      end
      // What is drawn cannot be put back, so this must be the instruction to run.
      TAG_DRAW: if (!c_valid_q && !tags_excluded[tag_random_d[3:0]]) m_tag_state_d = TAG_DONE;
      // Commit may not be ready for the trap yet.
      TAG_TRAP: m_tag_cause_d = m_tag_cause_q;
      default: ;
    endcase
  end

  always_ff @(posedge clk) begin
    if (rst) m_tag_state_q <= TAG_DONE;
    else if (m_ready) begin
      if (x_q.c.unit == UNIT_GENTAG) m_tag_state_q <= TAG_DRAW;
      else if (x_is_tag || (tags_check_q && x_q.c.memory)) m_tag_state_q <= TAG_PAGES;
      else m_tag_state_q <= TAG_DONE;
      // Accesses relative to sp are taken to be to the frame of the function that makes them.
      // Where U-mode's accesses are not its own, they are M-mode's under MPRV.
      m_tag_skip_q    <= x_q.c.insn[19:15] == 5'd2 || x_q.c.unit == UNIT_CBO
          || (priv == PRIV_U ? x_q.exempt : tags_skip);
      m_tagged_q      <= 1'b0;
      m_upper_q       <= 1'b0;
      m_second_half_q <= 1'b0;
    end else if (m_tag_busy) begin
      m_tag_state_q <= m_tag_state_d;
      m_tag_cause_q <= m_tag_cause_d;
      if (m_tag_second) begin
        m_tagged_q <= m_tagged;
        m_upper_q  <= m_upper;
      end
      if (m_tag_to_half) m_second_half_q <= 1'b1;
    end
    if (dmem_resp_valid && !dmem_for_ptw_q) begin
      tag_data_q  <= dmem_resp_rdata;
      m_tag_err_q <= dmem_resp_err;
    end
  end

  // What the TLB is asked goes on through it to the stalls and to fetch in the same cycle, so
  // none of it is worked out from the state there.
  always_ff @(posedge clk) begin
    if (m_ready) begin
      m_tag_lookup  <= 1'b0;
      m_has_va      <= !x_is_tag;
      m_access_type <= x_q.c.unit inside {UNIT_LOAD, UNIT_LR, UNIT_CHECKTAG, UNIT_CBO}
          ? ACCESS_LOAD : ACCESS_STORE;
    end else if (m_tag_busy) begin
      m_tag_lookup <= m_tag_state_d == TAG_LOOKUP;
      m_has_va     <= m_tag_state_d == TAG_LOOKUP || (m_tag_state_d == TAG_PAGES && !m_is_tag)
          || (m_tag_state_d == TAG_DONE && m_q.c.unit != UNIT_CHECKTAG);
      if (m_tag_to_table && m_q.c.unit != UNIT_SETTAG) m_access_type <= ACCESS_LOAD;
      if (m_tag_to_data)
        m_access_type <= m_q.c.unit inside {UNIT_LOAD, UNIT_LR, UNIT_CHECKTAG, UNIT_CBO}
            ? ACCESS_LOAD : ACCESS_STORE;
    end
  end

  // Random tags come from a shift register that goes on by four bits for each, until one
  // is not excluded: x^64 + x^63 + x^61 + x^60 + 1. The simulator has the same.
  logic [63:0] tag_random_q, tag_random_d;
  assign tag_random_d = {tag_random_q[59:0], tag_random_q[63:60] ^ tag_random_q[62:59]
      ^ tag_random_q[60:57] ^ tag_random_q[59:56]};

  always_ff @(posedge clk)
    if (rst) tag_random_q <= 64'h9e37_79b9_7f4a_7c15;
    else if (m_tag_state_q == TAG_DRAW && m_draws && !c_valid_q) tag_random_q <= tag_random_d;

  // --------------------------------------------------------------- commit

  phase_t      phase_q, phase_d;
  logic        sent_q;                   // the request of this phase
  logic [63:3] c_pa_q, c_second_pa_q;
  logic [2:0]  c_word_q;                 // of the block that CBO.ZERO writes
  logic [15:0] c_be_q;
  logic [31:0] c_tags_q;                 // which tags SETTAG writes
  logic        c_second;                 // this phase is at the second address
  logic        c_crosses_q, c_access, c_load, c_request, c_answer, c_last;
  logic        c_traps_alone, c_ends_alone;

  assign c_ready = !c_valid_q || c_done;

  always_ff @(posedge clk) begin
    if (rst || flush) c_valid_q <= 1'b0;
    else if (c_ready) c_valid_q <= m_go;
    if (c_ready) begin
      c_q     <= m;
      sent_q  <= m_simple;
      phase_q <= (m_q.c.unit inside {UNIT_STORE, UNIT_SETTAG} && m_crosses_page)
          || m_q.c.unit == UNIT_CBO_ZERO
          ? P_PROBE : P_MEM;
      c_word_q <= '0;
      c_be_q   <= m_be;
      c_crosses_q <= m_is_tag ? m_tag_crosses : m_crosses;
      c_tags_q <= m_tags;
      c_pa_q  <= m_second_q ? m_first_pa_q : dtlb_pa;
      // On the same page unless that has been translated for itself.
      c_second_pa_q <= m_second_q ? dtlb_pa : {dtlb_pa[63:12], dtlb_pa[11:3] + 9'd1};
    end else if (c_answer) begin
      sent_q  <= 1'b0;
      phase_q <= phase_d;
      if (phase_q == P_MEM) c_word_q <= c_word_q + 3'd1;
      // Only RAM can be zeroed. The request that would find that out comes too late.
      if (phase_q == P_PROBE && c_q.c.unit == UNIT_CBO_ZERO && c_pa_q[63:31] != CACHEABLE
          && !dmem_resp_err) begin
        c_q.c.trap  <= 1'b1;
        c_q.c.cause <= EXC_STORE_ACCESS;
      end
    end else if (c_accept) sent_q <= 1'b1;
  end

  assign c_access       = c_valid_q && !c_q.c.trap && c_q.c.memory;
  assign c_load         = c_q.c.unit inside {UNIT_LOAD, UNIT_LR};
  assign c_request      = c_access && !sent_q;

  always_comb begin
    c_last  = 1'b0;
    phase_d = P_MEM;
    unique case (phase_q)
      P_PROBE:  phase_d = c_q.c.unit == UNIT_CBO_ZERO ? P_MEM : P_PROBE2;
      P_PROBE2: phase_d = P_MEM;
      P_MEM: begin
        c_last  = !c_crosses_q && !(c_q.c.unit inside {UNIT_AMO, UNIT_SETTAG});
        phase_d = c_crosses_q && c_q.c.unit != UNIT_SETTAG ? P_MEM2 : P_AMO;
        if (c_q.c.unit == UNIT_CBO_ZERO) begin
          c_last  = c_word_q == '1;
          phase_d = P_MEM;
        end
      end
      P_MEM2: begin
        c_last  = c_q.c.unit != UNIT_SETTAG;
        phase_d = P_AMO2;
      end
      P_AMO: begin
        c_last  = !c_crosses_q;  // which an AMO never does
        phase_d = P_MEM2;
      end
      default: c_last = 1'b1;
    endcase
  end
  assign c_second = phase_q inside {P_PROBE2, P_MEM2, P_AMO2};

  // The bytes that a load got from its first doubleword, in their places, or the value an AMO
  // read. An access is brought into place, and a store's bytes out of it, by rotation: of
  // one that crosses a doubleword each half then has its bytes where they belong, among others
  // that do not count.
  logic [63:0] load_q, load_data, store_data;
  logic [7:0]  c_have;  // which bytes those are

  assign c_have = phase_q == P_MEM2 ? 8'hff >> c_q.result[2:0] : 8'h00;

  always_comb begin
    for (int i = 0; i < 8; i++)
      load_data[8*i+:8] = c_have[i] ? load_q[8*i+:8]
          : dmem_resp_rdata[{3'(i) + c_q.result[2:0], 3'b000}+:8];
    unique case (c_q.c.insn[14:12])
      3'b000:  load_data = {{56{load_data[7]}}, load_data[7:0]};
      3'b001:  load_data = {{48{load_data[15]}}, load_data[15:0]};
      3'b010:  load_data = {{32{load_data[31]}}, load_data[31:0]};
      3'b100:  load_data = {56'b0, load_data[7:0]};
      3'b101:  load_data = {48'b0, load_data[15:0]};
      3'b110:  load_data = {32'b0, load_data[31:0]};
      default: ;
    endcase
  end

  always_ff @(posedge clk)
    if (c_answer && phase_q == P_MEM) load_q <= load_data;

  amo_alu amo_alu (
      .amo(c_q.c.unit == UNIT_AMO),
      .funct5(c_q.c.insn[31:27]),
      .word(!c_q.c.insn[12]),
      .old(load_q),
      .rs2(c_q.rs2_data),
      .result(store_data)
  );


  // LR reserves the doubleword it reads from. An SC must match its size. Whether
  // another core has written there in between is for the cache to say, in the
  // cycle that it makes the write.
  logic        reserved_q, reserved_double_q, sc_allowed, sc_success;
  logic [63:3] reserved_addr_q;

  assign sc_allowed = reserved_q && reserved_double_q == c_q.c.insn[12] && reserved_addr_q == c_pa_q;
  assign sc_success = sc_allowed && !dmem_resp_sc_fail;

  always_ff @(posedge clk) begin
    if (rst) reserved_q <= 1'b0;
    else if (c_valid_q && c_answer && !dmem_resp_err && c_q.c.unit == UNIT_LR) begin
      reserved_q        <= 1'b1;
      reserved_double_q <= c_q.c.insn[12];
      reserved_addr_q   <= c_pa_q;
    end else if (c_valid_q && c_answer && !dmem_resp_err && c_q.c.unit == UNIT_SC) reserved_q <= 1'b0;
  end

  // CSRs and the other SYSTEM instructions. These take one cycle to see if they
  // are legal and act in the next, which keeps the CSRs' read path out of the one
  // that starts at a trap and stops the whole pipeline.
  logic        csr_illegal, irq_wake, tvm, tw, tsr, c_illegal, waiting_q;
  logic        checked_q, illegal_q;
  logic [63:0] csr_rdata;
  logic [5:0]  c_cause;
  logic [63:0] c_tval;

  always_comb begin
    c_illegal = 1'b0;
    unique case (c_q.c.unit)
      UNIT_CSR:    c_illegal = csr_illegal;
      UNIT_MRET:   c_illegal = priv != PRIV_M;
      UNIT_SFENCE_ORDER: c_illegal = priv == PRIV_U;
      UNIT_SRET:   c_illegal = priv == PRIV_U || (priv == PRIV_S && tsr);
      UNIT_SFENCE: c_illegal = priv == PRIV_U || (priv == PRIV_S && tvm);
      // With TW the time S-mode may wait is none at all.
      UNIT_WFI:    c_illegal = priv == PRIV_U || (priv == PRIV_S && tw && !irq_wake);
      default: ;
    endcase
  end

  always_ff @(posedge clk) begin
    checked_q <= c_valid_q && c_q.c.serial && !flush && !c_done;
    if (!checked_q) illegal_q <= c_illegal;
  end

  // Traps and ends that no answer from the bus is needed for.
  always_comb begin
    c_traps_alone = 1'b0;
    c_cause       = c_q.c.cause;
    c_tval        = c_q.c.tval;
    if (c_q.c.trap) begin
      c_traps_alone = 1'b1;
      if (c_q.irq) c_tval = '0;
    end else if (c_q.c.memory) begin
      // The memory stage has left the last address that it translated: that of the second
      // page if there are two.
      c_cause = c_load ? EXC_LOAD_ACCESS : EXC_STORE_ACCESS;
      if (!c_second) c_tval = c_q.result;
    end else if (c_q.c.unit == UNIT_ECALL) begin
      c_traps_alone = 1'b1;
      c_cause       = EXC_ECALL_U | {4'b0, priv};
      c_tval        = '0;
    end else if (c_q.c.unit == UNIT_EBREAK) begin
      c_traps_alone = 1'b1;
      c_cause       = EXC_BREAKPOINT;
      c_tval        = c_q.c.pc;
    end else begin
      c_traps_alone = c_q.c.unit == UNIT_ILLEGAL || (checked_q && illegal_q);
      c_cause       = EXC_ILLEGAL;
    end
    if (!c_valid_q) c_traps_alone = 1'b0;
  end

  always_comb begin
    c_ends_alone = c_valid_q && !c_traps_alone && !c_access;
    if (c_q.c.serial) c_ends_alone = c_ends_alone && checked_q;
    // Whoever reads the lines here sees those of the first cycle, but WFI goes
    // on watching.
    if (c_q.c.unit == UNIT_WFI)
      c_ends_alone = c_ends_alone && (irq_wake || debug_halt || debug_mode || step_q);
  end

  // The answer comes late, and the whole pipeline waits to hear of it.
  assign c_trap = c_traps_alone || (c_access && c_answer && dmem_resp_err);
  assign c_done = c_ends_alone
      || (c_access && c_last && !dmem_for_ptw_q && dmem_resp_valid && !dmem_resp_err);

  always_ff @(posedge clk)
    waiting_q <= !rst && c_valid_q && !c_trap && !c_done && checked_q
        && c_q.c.unit == UNIT_WFI;

  assign c_refetch = c_done && (c_q.c.unit inside {UNIT_MRET, UNIT_SRET, UNIT_SFENCE, UNIT_FENCE_I}
      || (c_q.c.unit == UNIT_CSR && c_q.c.insn[31:20] == CSR_SATP));

  assign c_final = c_q.final_ || c_q.c.unit == UNIT_MUL || (c_access && c_answer && c_last);

  always_comb begin
    unique case (c_q.c.unit)
      UNIT_MUL:           c_result = mul_result;
      UNIT_LOAD, UNIT_LR: c_result = load_data;
      UNIT_SC:            c_result = {63'b0, !sc_success};
      UNIT_AMO:           c_result = load_q;
      default:            c_result = c_q.result;
    endcase
  end

  // Results that decode does not take from here.
  logic [63:0] c_late_result;
  always_comb begin
    unique case (c_q.c.unit)
      UNIT_CSR: c_late_result = csr_rdata;
      UNIT_FP:  c_late_result = c_q.final_ ? c_q.result : fpu_int_result;
      default:  c_late_result = c_result;
    endcase
  end

  logic w_fp_q, w_narrow_load_q, w_half_load_q;

  always_ff @(posedge clk) begin
    w_we_q   <= !rst && c_done && c_q.c.rd_we;
    w_rd_q   <= c_q.c.insn[11:7];
    w_data_q <= c_late_result;
    w_fwe_q  <= !rst && c_done && c_q.c.frd_we;
    w_fp_q   <= !rst && c_done && c_q.c.unit == UNIT_FP;
    w_fp_rounded_q <= c_q.c.unit == UNIT_FP && !c_q.final_;
    w_narrow_load_q <= c_q.c.unit == UNIT_LOAD && c_q.c.insn[13:12] != 2'b11;
    w_half_load_q   <= c_q.c.unit == UNIT_LOAD && !c_q.c.insn[13];
  end

  // A single or a half is NaN-boxed.
  always_comb begin
    w_early_fdata = w_data_q;
    if (w_narrow_load_q) w_early_fdata[63:32] = '1;
    if (w_half_load_q) w_early_fdata[31:16] = '1;
    w_fdata = w_fp_rounded_q ? fpu_w_result : w_early_fdata;
  end

  always_ff @(posedge clk) begin
    r_fwe_q   <= !rst && w_fwe_q;
    r_rd_q    <= w_rd_q;
    r_fdata_q <= w_fdata;
  end

  // A trap is entered in the cycle after it is found. The rest of what it needs
  // stays in `c_q`.
  logic [5:0]  trap_cause_q;
  logic [63:0] trap_tval_q;

  always_ff @(posedge clk) begin
    trap_q <= !rst && c_trap;
    if (rst) trap_cause_q <= '0;
    else if (c_trap) begin
      trap_cause_q <= c_cause;
      trap_tval_q  <= c_tval;
    end
  end

  // Or debug mode is, by what halts the core, by an EBREAK that the debugger has put
  // somewhere, and again by any trap in a program of the debugger's.
  logic c_ebreak, debug_trap_q, debug_ebreak_q;
  assign c_ebreak     = c_q.c.unit == UNIT_EBREAK && !c_q.c.trap;
  assign debug_launch = debug_idle && (debug_go || debug_resume);

  always_ff @(posedge clk) begin
    debug_trap_q   <= !rst && c_trap && (debug_mode || c_q.halt || (c_ebreak && debug_ebreak));
    debug_ebreak_q <= c_ebreak;

    if (debug_launch) begin
      debug_idle <= 1'b0;
      if (debug_resume) debug_mode <= 1'b0;
    end
    if (debug_trap_q) begin
      debug_mode      <= 1'b1;
      debug_idle      <= 1'b1;
      debug_exception <= !debug_ebreak_q;
    end

    // A step ends at the instruction after the first that gets as far as the memory stage.
    // If that traps, it is the handler's first.
    if (debug_launch) step_q <= debug_resume && debug_step;
    if (step_q && x_go) stepped_q <= 1'b1;
    if (debug_trap_q) {step_q, stepped_q} <= '0;

    if (rst) {debug_mode, debug_idle, debug_exception, step_q, stepped_q} <= '0;
  end

  logic        sum, mxr, pbmte, satp_sv39;
  logic [15:0] satp_asid;
  logic [43:0] satp_ppn;
  logic [2:0]  c_funct3;
  assign c_funct3 = c_q.c.insn[14:12];

  csr #(
      .HART_ID(HART_ID)
  ) csr (
      .clk,
      .rst,
      .zimt,
      .irq_lines(irq_q),
      .irq_lines_seen(waiting_q ? irq_q : c_q.irq_lines),
      .mtime(mtime_q),
      .valid(c_q.c.unit == UNIT_CSR),
      .commit(c_done && c_q.c.unit == UNIT_CSR),
      .addr(c_q.c.insn[31:20]),
      .op(c_funct3[1:0]),
      .writes(c_funct3[1:0] == 2'b01 || c_q.c.insn[19:15] != 5'd0),
      .operand(c_funct3[2] ? {59'b0, c_q.c.insn[19:15]} : c_q.result),
      .rdata(csr_rdata),
      .illegal(csr_illegal),
      .trap(trap_q && !debug_trap_q),
      .trap_irq(c_q.irq),
      .trap_cause(trap_cause_q),
      .trap_tval(trap_tval_q),
      .trap_pc(c_q.c.pc),
      .mret(c_done && c_q.c.unit == UNIT_MRET),
      .sret(c_done && c_q.c.unit == UNIT_SRET),
      .retire(c_done && !debug_mode),
      .debug_mode,
      .debug_enter(debug_trap_q && !debug_mode),
      .debug_cause(c_q.halt ? c_q.halt_cause : HALT_EBREAK),
      .debug_launch,
      .debug_resume,
      .irq_off(debug_mode || step_q),
      .debug_ebreak,
      .debug_step,
      .triggers,
      .fp_flags(w_fp_q ? fpu_flags : 5'b0),
      .fp_written(w_fwe_q),
      .fp_on,
      .frm,
      .target(csr_target),
      .privilege(priv),
      .irq_valid,
      .irq_cause,
      .irq_wake,
      .tvm,
      .tw,
      .tsr,
      .data_priv,
      .sum,
      .mxr,
      .pbmte,
      .cbo_on,
      .pmm,
      .pmm_user,
      .tags_on,
      .tags_check,
      .tags_skip,
      .tag_table,
      .tags_excluded,
      .stimecmp,
      .lcofip,
      .satp_sv39,
      .satp_asid,
      .satp_ppn
  );

  // --------------------------------------------------------- translation

  /* verilator lint_off UNUSEDSIGNAL */  // the ASID is for the second-level TLB
  tlb_entry_t  fill_entry;
  /* verilator lint_on UNUSEDSIGNAL */
  logic        fence, fence_by_va, tlb_flush, tlb_flush_va;
  logic        ptw_valid, ptw_accept, ptw_answer;
  logic [63:0] ptw_addr;

  // A write to menvcfg may change what PTEs mean. Software has to fence after that, but
  // tests are simpler if it need not.
  logic fence_all;
  assign fence_all     = c_q.c.unit == UNIT_CSR && c_q.c.insn[31:20] == CSR_MENVCFG;
  assign fence         = c_done && (c_q.c.unit == UNIT_SFENCE || fence_all);
  assign fence_i       = c_done && c_q.c.unit == UNIT_FENCE_I;
  assign fence_by_va   = c_q.c.insn[19:15] != 5'd0 && !fence_all;

  // The TLBs also forget everything when satp changes. For one address in one address space
  // the rest may stay, but only the TLB for data can look that up; `m_va_q` still has it.
  assign tlb_flush    = (fence && !fence_by_va) || (c_refetch && c_q.c.unit == UNIT_CSR);
  assign tlb_flush_va = fence && fence_by_va;

  tlb itlb (
      .clk,
      .rst,
      .sv39(satp_sv39),
      .sum,
      .mxr,
      .req(itlb_req),
      .access(ACCESS_FETCH),
      .priv,
      .va(itlb_va),
      .hit(itlb_hit),
      .miss(itlb_miss),
      .fault(itlb_fault),
      .pa(itlb_pa),
      .mtag(itlb_mtag),
      /* verilator lint_off PINCONNECTEMPTY */
      .io(),
      /* verilator lint_on PINCONNECTEMPTY */
      .fill(itlb_fill),
      .fill_vpn(fill_entry.vpn),
      .fill_leaf(fill_entry.leaf),
      .flush(tlb_flush || tlb_flush_va),
      .flush_va(1'b0)
  );

  // MTAG on a page of code says something else, and nothing about loads from it.
  leaf_t data_leaf;
  always_comb begin
    data_leaf      = fill_entry.leaf;
    data_leaf.mtag = fill_entry.leaf.mtag && !fill_entry.leaf.may.x;
  end

  logic m_translates;
  assign m_translates = m_access && !m_watches && m_has_va;

  tlb dtlb (
      .clk,
      .rst,
      .sv39(satp_sv39),
      .sum,
      .mxr(mxr && !m_tag_lookup),
      .req(m_translates),
      .access(m_access_type),
      .priv(data_priv),
      .va(m_va_q[63:3]),
      .hit(dtlb_hit),
      .miss(dtlb_miss),
      .fault(dtlb_fault),
      .pa(dtlb_pa),
      .mtag(dtlb_mtag),
      .io(dtlb_io),
      .fill(dtlb_fill),
      .fill_vpn(fill_entry.vpn),
      .fill_leaf(data_leaf),
      .flush(tlb_flush),
      .flush_va(tlb_flush_va)
  );

  // A walk for data waits until commit is empty: by then nothing can stop the
  // access, and earlier stores to the page tables have been made.
  ptw #(
      .L2_ENTRIES(L2_TLB_ENTRIES)
  ) ptw (
      .clk,
      .rst,
      .asid(satp_asid),
      .root(satp_ppn),
      .sum,
      .mxr(mxr && !m_tag_lookup),
      .pbmte,
      .zimt,
      // Not for what must not be accessed, as nobody would wait for the end of the walk.
      .data_req(dtlb_miss && !c_valid_q && !(m_tag_pages && m_in_table)),
      .data_access(m_access_type),
      .data_priv,
      .data_vpn(m_va_q[38:12]),
      .fetch_req(itlb_miss),
      .fetch_priv(priv),
      .fetch_vpn(itlb_va[38:12]),
      .data_fill(dtlb_fill),
      .data_fault(data_walk_fault),
      .fetch_fill(itlb_fill),
      .fetch_fault(fetch_walk_fault),
      .fault_pte(walk_fault_pte),
      .fill_entry,
      .fetch_cancel(walk_cancel),
      .abort(fence || (c_refetch && c_q.c.unit == UNIT_CSR)),
      .fence,
      .fence_by_va,
      .fence_va(c_q.result[38:12]),
      .mem_valid(ptw_valid),
      .mem_addr(ptw_addr),
      .mem_accept(ptw_accept),
      .mem_resp(ptw_answer),
      .mem_rdata(dmem_resp_rdata),
      .mem_err(dmem_resp_err)
  );

  // ------------------------------------------------------------- data bus

  logic dmem_busy_q, dmem_for_ptw_q, dmem_free, accepted, c_accept;
  logic ptw_request;
  logic amo_open;  // an AMO has not yet asked to write

  // A walk between the two halves of an AMO could need a line from a core that
  // waits for the one the AMO holds.
  assign amo_open = c_access && ((c_q.c.unit == UNIT_AMO && phase_q == P_MEM)
      || (c_q.c.unit == UNIT_SETTAG && phase_q inside {P_MEM, P_MEM2}));

  assign dmem_free      = !dmem_busy_q || dmem_resp_valid;
  // The memory stage comes last, since whether it has a request is known only once
  // its address is translated. Who else has one is known early, and so is the lower
  // part of the address.
  assign ptw_request    = ptw_valid && !amo_open;
  assign dmem_req_valid = dmem_free && (c_request || ptw_request || m_request);
  assign accepted       = dmem_req_valid && dmem_req_ready;
  assign c_accept       = accepted && c_request;
  assign ptw_accept     = accepted && !c_request && ptw_request;
  assign c_answer       = dmem_resp_valid && !dmem_for_ptw_q;
  assign ptw_answer     = dmem_resp_valid && dmem_for_ptw_q;

  always_ff @(posedge clk) begin
    if (rst) dmem_busy_q <= 1'b0;
    else dmem_busy_q <= accepted || !dmem_free;
    if (accepted) dmem_for_ptw_q <= ptw_accept;
  end

  // What is stored, by whichever of the two stages has a request. The bytes that are not
  // enabled are of no meaning.
  logic [63:0] to_store;
  logic [2:0]  store_offset;
  logic [15:0] c_tags;   // which tags SETTAG writes in this doubleword
  logic [7:0]  c_tag_be;
  assign c_tags = c_second ? c_tags_q[31:16] : c_tags_q[15:0];
  always_comb begin
    to_store     = c_request ? store_data : m_q.rs2_data;
    store_offset = c_request ? c_q.result[2:0] : m_q.result[2:0];
    for (int i = 0; i < 8; i++) c_tag_be[i] = c_tags[2*i+:2] != 2'b00;
    if (c_request && c_q.c.unit == UNIT_SETTAG) begin
      store_offset = 3'd0;
      for (int i = 0; i < 16; i++) to_store[4*i+:4] = c_tags[i] ? c_q.tag : tag_data_q[4*i+:4];
    end
  end
  always_comb
    for (int i = 0; i < 8; i++)
      dmem_req_wdata[8*i+:8] = to_store[{3'(i) - store_offset, 3'b000}+:8];

  // Writing no bytes asks only whether the address can be written. An SC without
  // its reservation does that, because it must report an access fault all the
  // same.
  always_comb begin
    dmem_req_we    = m_q.c.unit == UNIT_STORE;
    dmem_req_op    = DMEM_PLAIN;
    dmem_req_addr  = {dtlb_pa, 3'b000};
    dmem_req_be    = m_be[7:0];
    if (m_tag_lookup) {dmem_req_we, dmem_req_be} = {1'b0, 8'hff};
    if (c_request) begin
      dmem_req_we   = c_q.c.unit inside {UNIT_STORE, UNIT_SC, UNIT_CBO, UNIT_CBO_ZERO}
          || phase_q inside {P_AMO, P_AMO2, P_PROBE, P_PROBE2};
      unique case (c_q.c.unit)
        UNIT_LR:  dmem_req_op = DMEM_LR;
        UNIT_SC:  dmem_req_op = DMEM_SC;
        UNIT_AMO: dmem_req_op = DMEM_AMO;
        UNIT_SETTAG: if (!(phase_q inside {P_PROBE, P_PROBE2})) dmem_req_op = DMEM_AMO;
        default:  ;
      endcase
      dmem_req_addr = {c_second ? c_second_pa_q : c_pa_q, 3'b000};
      if (c_q.c.unit == UNIT_CBO_ZERO) dmem_req_addr[5:3] = c_word_q;
      dmem_req_be   = phase_q == P_MEM2 ? c_be_q[15:8] : c_be_q[7:0];
      if (c_q.c.unit == UNIT_CBO_ZERO) dmem_req_be = 8'hff;
      if (c_q.c.unit == UNIT_SETTAG) dmem_req_be = dmem_req_we ? c_tag_be : 8'hff;
      // The CBOs that manage caches have nothing to do in coherent ones, but must fault.
      if (phase_q inside {P_PROBE, P_PROBE2} || c_q.c.unit == UNIT_CBO || (c_q.c.unit == UNIT_SC && !sc_allowed))
        dmem_req_be = 8'b0;
    end else if (ptw_request) begin
      dmem_req_we   = 1'b0;
      dmem_req_addr = ptw_addr;
      dmem_req_be   = 8'hff;
    end
  end

  // ----------------------------------------------------------- retirement

  always_ff @(posedge clk) begin
    retire_valid      <= !rst && ((c_done && !debug_mode) || (trap_q && !debug_trap_q));
    retire_pc         <= c_q.c.pc;
    retire_next_pc    <= redirect_pc;
    if (!flush) retire_next_pc <= c_q.c.next_pc;
    retire_insn       <= c_q.c.fetched;
    retire_priv       <= priv;
    retire_trap       <= trap_q;
    retire_trap_irq   <= c_q.irq;
    retire_trap_cause <= trap_cause_q;
    retire_trap_tval  <= trap_tval_q;
    retire_rd_we      <= c_done && c_q.c.rd_we;
    retire_rd         <= c_q.c.insn[11:7];
    retire_rd_data    <= c_late_result;
    retire_store      <= c_done && (c_q.c.unit inside {UNIT_STORE, UNIT_AMO, UNIT_CBO_ZERO, UNIT_SETTAG}
        || (c_q.c.unit == UNIT_SC && sc_success));
    retire_store_addr <= c_q.result;
    retire_store_len  <= 4'd1 << c_funct3[1:0];
    retire_store_data <= store_data;
    retire_irq_lines  <= c_q.irq_lines;
    retire_mtime      <= mtime_q;
  end

  // The mode changes on the edge that raises retire_valid.
  assign retire_next_priv = priv;
  // An instruction is in the write stage then.
  assign retire_frd_we    = w_fwe_q;
  assign retire_frd_data  = w_fdata;
  assign sleeping         = waiting_q;
endmodule
