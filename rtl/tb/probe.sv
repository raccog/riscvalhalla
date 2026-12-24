// Shows the pipeline to the viewer (viewer/): what is in each stage in a cycle, whether it
// moves on at the end of it, and what holds it up if not. It is bound into each core by the
// Cargo feature `probe`, together with cycles.sv, which works out the reasons. The core knows
// nothing of it, and simulations without the feature do not have it.
//
// Everything is as it is during the cycle, before the clock edge that ends it. A stall can
// be explained only then: it depends on what the caches answer in that cycle.
module probe
  import riscv_pkg::*;
(
    input logic        clk,
    input int   h  // the hart
);
  // In the order of `Stage` in src/rtl/probe.rs.
  localparam int DECODE = 0, EXECUTE = 1, MEMORY = 2, COMMIT = 3, WRITE = 4;

  import "DPI-C" function void probe_fetch(
      input int hart, input longint pc, input int queued, input int in_flight,
      input bit asks, input bit translates, input bit stopped, input bit restarts,
      input longint restart_pc);

  // `ahead` says that the instruction is ready and waits for the next stage. `dropped`, that
  // it goes no further, since an older one sent the program elsewhere.
  import "DPI-C" function void probe_stage(
      input int hart, input int stage, input bit valid, input bit moves, input bit ahead,
      input bit dropped, input bit trap, input int reason, input longint pc, input int insn,
      input int fetched, input longint a, input longint b, input longint result);

  // Where decode gets operands from: 0 for the registers, else 1 + the stage. The first two
  // are integers, and the others floating-point.
  import "DPI-C" function void probe_operand(
      input int hart, input int index, input bit used, input bit waits, input int source,
      input int number, input longint value);

  import "DPI-C" function void probe_trap(
      input int hart, input bit irq, input int cause, input longint tval);

  import "DPI-C" function void probe_registers(
      input int hart, input int priv, input longint x[32], input longint f[32]);

  // ------------------------------------------------------------ operands

  int source[5];

  for (genvar i = 0; i < 2; i++) begin : g_operand
    always_comb begin
      source[i] = 0;
      if (core.x_valid_q && core.x_q.c.rd_we && core.x_q.c.insn[11:7] == core.rs[i])
        source[i] = 1 + EXECUTE;
      else if (core.m_valid_q && core.m_q.c.rd_we && core.m_q.c.insn[11:7] == core.rs[i])
        source[i] = 1 + MEMORY;
      else if (core.c_valid_q && core.c_q.c.rd_we && core.c_q.c.insn[11:7] == core.rs[i])
        source[i] = 1 + COMMIT;
      else if (core.w_we_q && core.w_rd_q == core.rs[i]) source[i] = 1 + WRITE;
    end
  end
  for (genvar i = 0; i < 3; i++) begin : g_foperand
    always_comb begin
      source[2+i] = 0;
      if (core.x_valid_q && core.x_q.c.frd_we && core.x_q.c.insn[11:7] == core.frs[i])
        source[2+i] = 1 + EXECUTE;
      else if (core.m_valid_q && core.m_q.c.frd_we && core.m_q.c.insn[11:7] == core.frs[i])
        source[2+i] = 1 + MEMORY;
      else if (core.c_valid_q && core.c_q.c.frd_we && core.c_q.c.insn[11:7] == core.frs[i])
        source[2+i] = 1 + COMMIT;
      else if ((core.w_fwe_q && core.w_rd_q == core.frs[i])
          || (core.r_fwe_q && core.r_rd_q == core.frs[i])) source[2+i] = 1 + WRITE;
    end
  end

  // ----------------------------------------------------------- registers

  // As the instruction in the write stage and those before it leave them. That one's result
  // reaches the registers at the end of the cycle, and a floating-point one a cycle later.
  longint x_regs[32], f_regs[32];
  always_comb
    for (int i = 0; i < 32; i++) begin
      x_regs[i] = core.regfile.regs[i];
      if (core.w_we_q && core.w_rd_q == 5'(i)) x_regs[i] = core.w_data_q;
      f_regs[i] = core.fregfile.regs[i];
      if (core.r_fwe_q && core.r_rd_q == 5'(i)) f_regs[i] = core.r_fdata_q;
      if (core.w_fwe_q && core.w_rd_q == 5'(i)) f_regs[i] = core.w_fdata;
    end

  // ---------------------------------------------------------- every cycle

  logic x_fp_operands;
  assign x_fp_operands = core.x_q.c.unit == UNIT_FP;

  always_ff @(posedge clk)
    if (!core.rst) begin
      probe_fetch(h, {core.frontend.fetch_pc_q, 1'b0}, 32'(core.frontend.used_q),
                  32'(core.frontend.in_flight_q), core.frontend.accept, core.itlb_miss,
                  core.frontend.stopped_q, core.frontend.restart, core.frontend.restart_pc);

      probe_stage(h, DECODE, core.f_valid, core.d_go, !core.x_ready,
                  core.redirect, core.f_fault, core.cycles.decode, core.f_pc, core.d_insn,
                  core.f_insn, '0, '0, '0);
      probe_stage(h, EXECUTE, core.x_valid_q, core.x_go, core.x_done && !core.m_ready,
                  core.flush, core.x_q.c.trap,
                  core.x_valid_q ? core.cycles.execute : core.cycles.x_why_q,
                  core.x_q.c.pc, core.x_q.c.insn, core.x_q.c.fetched,
                  x_fp_operands ? core.x_q.frs1_data : core.alu_a,
                  x_fp_operands ? core.x_q.frs2_data : core.alu_b,
                  core.x.result);
      probe_stage(h, MEMORY, core.m_valid_q, core.m_go, !core.c_ready,
                  core.flush, core.m.c.trap,
                  core.m_valid_q ? core.cycles.memory : core.cycles.m_why_q,
                  core.m_q.c.pc, core.m_q.c.insn, core.m_q.c.fetched,
                  {core.dtlb_pa, core.m_q.result[2:0]}, core.m_q.rs2_data, core.m_q.result);
      probe_stage(h, COMMIT, core.c_valid_q, core.c_done, 1'b0,
                  1'b0, core.c_trap, core.cycles.commit,
                  core.c_q.c.pc, core.c_q.c.insn, core.c_q.c.fetched,
                  core.c_q.result, core.c_q.rs2_data, core.c_late_result);
      probe_stage(h, WRITE, core.retire_valid, core.retire_valid, 1'b0,
                  1'b0, core.retire_trap, 32'(core.retire_priv),
                  core.retire_pc, '0, core.retire_insn,
                  core.retire_next_pc, '0, core.w_fwe_q ? core.w_fdata : core.w_data_q);
      probe_trap(h, core.retire_trap_irq, 32'(core.retire_trap_cause), core.retire_trap_tval);

      for (int i = 0; i < 2; i++)
        probe_operand(h, i, i == 0 ? core.ctrl.rs1_re : core.ctrl.rs2_re, core.operand_wait[i],
                      source[i], 32'(core.rs[i]), core.operand[i]);
      for (int i = 0; i < 3; i++)
        probe_operand(h, 2 + i, core.ctrl.frs_re[i], core.foperand_wait[i],
                      source[2+i], 32'(core.frs[i]), core.foperand[i]);

      probe_registers(h, 32'(core.priv), x_regs, f_regs);
    end
endmodule

bind core probe probe (.clk, .h(32'(HART_ID)));
