// The core with the port that riscv-formal checks (RVFI): one report for each instruction,
// with the registers and the memory it used. `core.sv` knows nothing of it. What the
// retirement port does not tell is followed here through the pipeline by looking into it.
//
// Memory is reported as it was on the data bus and not as commit says, so that an access to
// the wrong bytes shows. Operands are those that decode gave to execute.
//
// What comes in at `free_*` may be anything in any cycle, but for what is assumed at the end.
module formal_core
  import riscv_pkg::*;
(
    input logic        clk,
    input logic        rst,
    input logic [63:0] reset_pc,

    input logic        free_imem_ready,
    input logic        free_imem_resp,
    input logic [63:0] free_imem_rdata,
    input logic        free_imem_err,
    input logic        free_dmem_ready,
    input logic        free_dmem_resp,
    input logic [63:0] free_dmem_rdata,
    input logic        free_dmem_err,
    input logic        free_sc_fail,
    input logic [3:0]  free_irq,
    input logic [63:0] free_mtime,

    output logic        assumed,  // must always be 1

    output logic        rvfi_valid,
    output logic [63:0] rvfi_order,
    output logic [31:0] rvfi_insn,
    output logic        rvfi_trap,
    output logic        rvfi_intr,
    output logic [1:0]  rvfi_mode,
    output logic [4:0]  rvfi_rs1_addr,
    output logic [4:0]  rvfi_rs2_addr,
    output logic [63:0] rvfi_rs1_rdata,
    output logic [63:0] rvfi_rs2_rdata,
    output logic [4:0]  rvfi_rd_addr,
    output logic [63:0] rvfi_rd_wdata,
    output logic [63:0] rvfi_pc_rdata,
    output logic [63:0] rvfi_pc_wdata,
    output logic [63:0] rvfi_mem_addr,
    output logic [7:0]  rvfi_mem_rmask,
    output logic [7:0]  rvfi_mem_wmask,
    output logic [63:0] rvfi_mem_rdata,
    output logic [63:0] rvfi_mem_wdata
);
  logic        imem_req_valid, imem_resp_valid;
  logic        dmem_req_valid, dmem_req_we, dmem_resp_valid;
  logic [63:0] dmem_req_addr, dmem_req_wdata;
  logic [7:0]  dmem_req_be;

  logic        retire_valid, retire_trap, retire_trap_irq, retire_rd_we;
  logic [63:0] retire_pc, retire_next_pc, retire_rd_data;
  logic [31:0] retire_insn;
  logic [4:0]  retire_rd;
  priv_t       retire_priv;

  /* verilator lint_off PINCONNECTEMPTY */
  core core (
      .clk,
      .rst,
      .reset_pc,
      .zimt(1'b0),
      .imem_req_valid,
      .imem_req_ready(free_imem_ready),
      .imem_req_addr(),
      .imem_resp_valid,
      .imem_resp_rdata(free_imem_rdata),
      .imem_resp_err(free_imem_err),
      .dmem_req_valid,
      .dmem_req_ready(free_dmem_ready),
      .dmem_req_we,
      .dmem_req_op(),
      .dmem_req_addr,
      .dmem_req_be,
      .dmem_req_wdata,
      .dmem_resp_valid,
      .dmem_resp_rdata(free_dmem_rdata),
      .dmem_resp_err(free_dmem_err),
      .dmem_resp_sc_fail(free_sc_fail),
      .fence_i(),
      .irq_msi(free_irq[0]),
      .irq_mti(free_irq[1]),
      .irq_mei(free_irq[2]),
      .irq_sei(free_irq[3]),
      .mtime(free_mtime),
      .debug_halt(1'b0),
      .debug_halt_cause(3'd0),
      .debug_go(1'b0),
      .debug_resume(1'b0),
      .debug_mode(),
      .debug_idle(),
      .debug_exception(),
      .retire_valid,
      .retire_pc,
      .retire_next_pc,
      .retire_insn,
      .retire_priv,
      .retire_next_priv(),
      .retire_trap,
      .retire_trap_irq,
      .retire_trap_cause(),
      .retire_trap_tval(),
      .retire_rd_we,
      .retire_rd,
      .retire_rd_data,
      .retire_frd_we(),
      .retire_frd_data(),
      .retire_store(),
      .retire_store_addr(),
      .retire_store_len(),
      .retire_store_data(),
      .retire_irq_lines(),
      .retire_mtime(),
      .sleeping()
  );
  /* verilator lint_on PINCONNECTEMPTY */

  // ------------------------------------------------------------- memory

  // Answers come in order, each at least a cycle after its request, and after any wait.
  logic [2:0] imem_waiting_q;
  logic       dmem_waiting_q;

  assign imem_resp_valid = free_imem_resp && imem_waiting_q != '0;
  assign dmem_resp_valid = free_dmem_resp && dmem_waiting_q;

  always_ff @(posedge clk) begin
    if (rst) begin
      imem_waiting_q <= '0;
      dmem_waiting_q <= 1'b0;
    end else begin
      imem_waiting_q <= imem_waiting_q + 3'(imem_req_valid && free_imem_ready)
          - 3'(imem_resp_valid);
      dmem_waiting_q <= core.accepted || (dmem_waiting_q && !dmem_resp_valid);
    end
  end

  // ----------------------------------------------------------- operands

  typedef struct packed {
    logic [4:0]  rs1;   // 0 if it reads none
    logic [4:0]  rs2;
    logic [63:0] rs1_data;
    logic [63:0] rs2_data;
  } operands_t;

  operands_t x_q, m_q, c_q;

  always_ff @(posedge clk) begin
    if (core.x_ready) begin
      x_q <= '0;
      if (core.ctrl.rs1_re && !core.f_fault) begin
        x_q.rs1      <= core.rs[0];
        x_q.rs1_data <= core.operand[0];
      end
      if (core.ctrl.rs2_re && !core.f_fault) begin
        x_q.rs2      <= core.rs[1];
        x_q.rs2_data <= core.operand[1];
      end
    end
    if (core.m_ready) m_q <= x_q;
    if (core.c_ready) c_q <= m_q;
  end

  // ----------------------------------------------------------- accesses

  // The bytes that the instruction in commit has read and written so far, over the
  // doubleword of its first request and the next one.
  typedef struct packed {
    logic         any;
    logic [63:3]  first;
    logic         upper;   // the last request was for the second doubleword
    logic         wild;    // or for neither
    logic         reads;   // the last request was to read
    logic [7:0]   be;
    logic [15:0]  rmask;
    logic [15:0]  wmask;
    logic [127:0] rdata;
    logic [127:0] wdata;
  } accesses_t;

  function automatic accesses_t requested(accesses_t past, logic [63:0] addr, logic we,
                                          logic [7:0] be, logic [63:0] wdata);
    accesses_t now;
    now = past;
    if (!past.any) now.first = addr[63:3];
    now.any   = 1'b1;
    now.upper = addr[63:3] != now.first;
    if ((now.upper && addr[63:3] != now.first + 61'd1) || addr[2:0] != 3'd0) now.wild = 1'b1;
    now.reads = !we;
    now.be    = be;
    if (we) begin
      now.wmask[8*now.upper+:8] = now.wmask[8*now.upper+:8] | be;
      for (int i = 0; i < 8; i++)
        if (be[i]) now.wdata[64*now.upper+8*i+:8] = wdata[8*i+:8];
    end
    return now;
  endfunction

  accesses_t a_q, a_answered;
  logic      ours, ours_q;  // a request, and that being answered, are not the walker's

  assign ours = core.accepted && !core.ptw_accept;

  always_comb begin
    a_answered = a_q;
    if (dmem_resp_valid && ours_q && a_q.reads && !free_dmem_err) begin
      a_answered.rmask[8*a_q.upper+:8]  = a_q.rmask[8*a_q.upper+:8] | a_q.be;
      a_answered.rdata[64*a_q.upper+:64] = free_dmem_rdata;
    end
  end

  always_ff @(posedge clk) begin
    if (core.accepted) ours_q <= ours;
    a_q <= a_answered;
    // A request of the memory stage's goes with its instruction into commit.
    if (core.c_ready) a_q <= ours ? requested('0, dmem_req_addr, dmem_req_we, dmem_req_be, dmem_req_wdata) : '0;
    else if (ours)
      a_q <= requested(a_answered, dmem_req_addr, dmem_req_we, dmem_req_be, dmem_req_wdata);
    if (rst) a_q <= '0;
  end

  // -------------------------------------------------------- the report

  operands_t r_q;
  accesses_t a_r_q;
  logic [2:0] offset_q;

  always_ff @(posedge clk) begin
    r_q      <= c_q;
    a_r_q    <= a_answered;
    offset_q <= core.c_q.result[2:0];
  end

  // An interrupt is no instruction, but the next one is the first of its handler.
  logic interrupted_q;
  logic [63:0] order_q;

  assign rvfi_valid = retire_valid && !(retire_trap && retire_trap_irq);
  assign rvfi_order = order_q;
  assign rvfi_intr  = interrupted_q;

  always_ff @(posedge clk) begin
    if (rst) begin
      interrupted_q <= 1'b0;
      order_q       <= '0;
    end else if (retire_valid) begin
      interrupted_q <= !rvfi_valid;
      order_q       <= order_q + 64'(rvfi_valid);
    end
  end

  logic memory;
  assign memory = a_r_q.any && !a_r_q.wild && !retire_trap;

  always_comb begin
    rvfi_insn      = retire_insn;
    rvfi_trap      = retire_trap;
    rvfi_mode      = retire_priv;
    rvfi_pc_rdata  = retire_pc;
    rvfi_pc_wdata  = retire_next_pc;
    rvfi_rs1_addr  = r_q.rs1;
    rvfi_rs2_addr  = r_q.rs2;
    rvfi_rs1_rdata = r_q.rs1_data;
    rvfi_rs2_rdata = r_q.rs2_data;
    rvfi_rd_addr   = retire_rd_we ? retire_rd : '0;
    rvfi_rd_wdata  = retire_rd_we ? retire_rd_data : '0;
    rvfi_mem_addr  = memory ? {a_r_q.first, offset_q} : '0;
    rvfi_mem_rmask = memory ? 8'(a_r_q.rmask >> offset_q) : '0;
    rvfi_mem_wmask = memory ? 8'(a_r_q.wmask >> offset_q) : '0;
    rvfi_mem_rdata = 64'(a_r_q.rdata >> {offset_q, 3'b000});
    rvfi_mem_wdata = 64'(a_r_q.wdata >> {offset_q, 3'b000});
    // Bytes below the address, or more than 8 above it, belong to no plain access.
    if (((a_r_q.rmask | a_r_q.wmask) & ~(16'h00ff << offset_q)) != '0) begin
      rvfi_mem_rmask = '0;
      rvfi_mem_wmask = '0;
    end
  end

  // ---------------------------------------------------------- assumptions

  // No translation and no pointer masking, which riscv-formal has no model of. x0 is 0, as the
  // register file makes it; the other registers start with anything.
  //
  // The pipeline too starts with anything, as if the reset came in the middle of a program. A
  // trap that is being entered then still saves its address, which in a program is even.
  assign assumed = !core.satp_sv39 && core.pmm == 2'd0 && !free_dmem_err
      && core.regfile.regs[0] == '0 && !reset_pc[0] && !(rst && core.c_q.c.pc[0]);
endmodule
