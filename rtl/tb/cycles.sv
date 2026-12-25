// Says for every cycle of a core what it went to: an instruction that finished, or the
// one thing that kept commit from finishing any. It is bound into each core of the
// simulated board by `make soc-cycles`, and tb/cycles.cpp adds it up.
//
// A stage that takes no instruction takes a bubble, and notes why there was none. The
// reason travels with the bubble. So a cycle is charged to what commit was short of, and
// not to what happened to wait elsewhere at the time: bubbles that vanish behind a cache
// miss cost nothing, and the miss is charged for all of it.
module cycles
  import riscv_pkg::*;
(
    input logic clk
);
  // The same as `kReasons` in cycles.cpp.
  typedef enum int {
    RETIRED,
    BRANCH_WRONG,     // a branch that the predictor knew went the other way
    BRANCH_UNKNOWN,   // one that it did not know was taken
    JUMP_UNKNOWN,     // the same for JAL
    RETURN_WRONG,     // JALR by ra, to somewhere other than predicted, or not predicted
    INDIRECT_WRONG,   // other JALRs
    MISPLACED,        // something else was taken for a branch
    FETCH,            // the queue is empty for no other reason
    ICACHE,
    ITLB,
    USE_LOAD,         // an operand is not there yet, and comes from a load that hits
    USE_MUL,
    USE_BITS,
    USE_FP,
    USE_OTHER,
    SERIAL,           // waiting behind a CSR instruction, or before one for a store
    DIVIDE,
    FPU,              // in execute
    DTLB,
    MISALIGNED,
    DCACHE_BUSY,      // the cache does not take the access yet
    LOAD_MISS,
    STORE_MISS,
    ATOMIC,
    DEVICE,
    SYSTEM,           // the second cycle of a CSR instruction in commit
    REFETCH,          // after an instruction that empties the pipeline
    TRAP,
    SLEEP
  } reason_t;

  import "DPI-C" context function void cycles_tick(
      input int reason, input longint pc, input int insn, input int priv,
      input longint address);

  // --------------------------------------------------------------- fetch

  // Since when the queue has been empty: from a restart, whose reason holds until an
  // instruction comes, or by itself.
  reason_t restart_q, front, wrong;
  logic    restarted_q, missed_q, fetch_waits;

  assign fetch_waits = core.frontend.in_flight_q != '0 && !core.imem_resp_valid;

  always_comb begin
    if (core.itlb_miss) front = ITLB;
    else if (fetch_waits) front = ICACHE;
    else if (core.frontend.misplaced) front = MISPLACED;
    else if (restarted_q) front = restart_q;
    else if (missed_q) front = ICACHE;
    else front = FETCH;
  end

  always_comb begin
    unique case (core.x_q.c.unit)
      UNIT_JAL:  wrong = JUMP_UNKNOWN;
      UNIT_JALR: wrong = core.x_q.c.insn[19:15] == 5'd1 && core.x_q.c.insn[11:7] == 5'd0
          ? RETURN_WRONG : INDIRECT_WRONG;
      UNIT_BRANCH: wrong = core.x_q.prediction.hit ? BRANCH_WRONG : BRANCH_UNKNOWN;
      default:   wrong = MISPLACED;
    endcase
  end

  reason_t emptied;
  assign emptied = core.trap_q || core.c_trap ? TRAP : REFETCH;

  always_ff @(posedge clk) begin
    if (core.flush || core.x_redirect || core.frontend.restart) begin
      restarted_q <= 1'b1;
      restart_q   <= core.flush ? emptied : core.x_redirect ? wrong : MISPLACED;
      missed_q    <= 1'b0;
    end else if (core.f_valid) begin
      restarted_q <= 1'b0;
      missed_q    <= 1'b0;
    end else if (fetch_waits) missed_q <= 1'b1;
  end

  // -------------------------------------------------------------- decode

  function automatic reason_t producer(unit_t unit);
    unique case (unit)
      UNIT_LOAD: return USE_LOAD;
      UNIT_MUL:  return USE_MUL;
      UNIT_BITS: return USE_BITS;
      UNIT_FP:   return USE_FP;
      default:   return USE_OTHER;
    endcase
  endfunction

  reason_t of_x[2], of_f[3], decode;

  for (genvar i = 0; i < 2; i++) begin : g_operand
    always_comb begin
      of_x[i] = producer(core.c_q.c.unit);
      if (core.x_valid_q && core.x_q.c.rd_we && core.x_q.c.insn[11:7] == core.rs[i])
        of_x[i] = producer(core.x_q.c.unit);
      else if (core.m_valid_q && core.m_q.c.rd_we && core.m_q.c.insn[11:7] == core.rs[i])
        of_x[i] = producer(core.m_q.c.unit);
    end
  end
  for (genvar i = 0; i < 3; i++) begin : g_foperand
    always_comb begin
      of_f[i] = USE_FP;
      if (core.x_valid_q && core.x_q.c.frd_we && core.x_q.c.insn[11:7] == core.frs[i])
        of_f[i] = producer(core.x_q.c.unit);
      else if (core.m_valid_q && core.m_q.c.frd_we && core.m_q.c.insn[11:7] == core.frs[i])
        of_f[i] = producer(core.m_q.c.unit);
      else if (core.c_valid_q && core.c_q.c.frd_we && core.c_q.c.insn[11:7] == core.frs[i])
        of_f[i] = producer(core.c_q.c.unit);
    end
  end

  always_comb begin
    decode = SERIAL;
    if (!core.f_valid) decode = front;
    else if (core.serial_ahead || (core.ctrl.serial && core.store_ahead)) decode = SERIAL;
    else if (core.ctrl.rs1_re && core.operand_wait[0]) decode = of_x[0];
    else if (core.ctrl.rs2_re && core.operand_wait[1]) decode = of_x[1];
    else
      for (int i = 0; i < 3; i++)
        if (core.ctrl.frs_re[i] && core.foperand_wait[i]) decode = of_f[i];
    if (core.x_redirect) decode = wrong;
  end

  // ----------------------------------------------------- execute to commit

  reason_t x_why_q, m_why_q, c_why_q, execute, memory, commit;

  assign execute = !core.x_valid_q ? x_why_q : core.x_q.c.unit == UNIT_DIV ? DIVIDE : FPU;

  always_comb begin
    if (!core.m_valid_q) memory = m_why_q;
    else if (core.m_tag_busy && !core.m_translates) memory = DCACHE_BUSY;  // reading tags
    else if (core.m_access && !core.dtlb_hit) memory = DTLB;
    else if (core.m_crosses) memory = MISALIGNED;
    else if (core.ptw_request || (core.dmem_busy_q && core.dmem_for_ptw_q)) memory = ITLB;
    else memory = DCACHE_BUSY;
  end

  always_ff @(posedge clk) begin
    if (core.flush) {x_why_q, m_why_q, c_why_q} <= {emptied, emptied, emptied};
    else begin
      if (core.x_ready) x_why_q <= decode;
      if (core.m_ready) m_why_q <= execute;
      if (core.c_ready) c_why_q <= memory;
    end
  end

  always_comb begin
    commit = SYSTEM;
    if (core.trap_q || core.c_trap) commit = TRAP;
    else if (core.c_done) commit = RETIRED;
    else if (!core.c_valid_q) commit = c_why_q;
    else if (core.c_q.c.unit == UNIT_WFI) commit = SLEEP;
    else if (core.c_access) begin
      if (core.c_pa_q[63:31] != CACHEABLE) commit = DEVICE;
      else if (core.c_crosses_q) commit = MISALIGNED;
      else if (core.c_q.c.unit == UNIT_LOAD) commit = LOAD_MISS;
      else if (core.c_q.c.unit inside {UNIT_STORE, UNIT_CBO_ZERO}) commit = STORE_MISS;
      else commit = ATOMIC;
    end
  end

  always_ff @(posedge clk)
    if (!core.rst)
      cycles_tick(commit, core.c_q.c.pc, core.c_q.c.fetched, 32'(core.priv), core.c_q.result);
endmodule

bind core cycles cycles (.clk);
