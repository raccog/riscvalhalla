// A multicycle RV64IMAC core with M, S and U modes and Sv39: one instruction at
// a time, in the order fetch, execute, memory.
//
// Both buses carry one request at a time. The core holds `valid` and the
// request until the cycle in which `ready` is high; read data and `err` belong
// to that same cycle. Addresses are of aligned doublewords.
module core
  import riscv_pkg::*;
(
    input logic        clk,
    input logic        rst,
    input logic [63:0] reset_pc,  // where to start, read during reset

    output logic        imem_valid,
    output logic [63:0] imem_addr,
    input  logic        imem_ready,
    input  logic [63:0] imem_rdata,
    input  logic        imem_err,

    output logic        dmem_valid,
    output logic        dmem_we,
    output logic [63:0] dmem_addr,
    output logic [7:0]  dmem_be,     // bytes read or written
    output logic [63:0] dmem_wdata,
    input  logic        dmem_ready,
    input  logic [63:0] dmem_rdata,
    input  logic        dmem_err,

    input logic        irq_msi,
    input logic        irq_mti,
    input logic        irq_mei,
    input logic        irq_sei,
    input logic [63:0] mtime,

    // What the core has just done, valid for one cycle per instruction, trap or
    // interrupt. By then the CSRs hold their new values.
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
    output logic        retire_store,
    output logic [63:0] retire_store_addr,
    output logic [3:0]  retire_store_len,
    output logic [63:0] retire_store_data,
    // The interrupt lines (msi, mti, mei, sei) and time the instruction saw.
    output logic [3:0]  retire_irq_lines,
    output logic [63:0] retire_mtime,
    output logic        sleeping           // waiting in WFI
);
  typedef enum logic [3:0] {
    S_START,    // sample the interrupt lines, and translate the PC if the TLB can
    S_FXLATE,   // translate the PC by a page-table walk
    S_FETCH,
    S_FXLATE2,  // translate the upper half of an instruction, on the next page
    S_FETCH2,   // fetch the upper half, from the next doubleword
    S_EXEC,
    S_MULDIV,
    S_XLATE,    // translate the address of a load or store
    S_XLATE2,   // translate the part that is on the next page
    S_PROBE,    // see that both pages can be written, before writing either
    S_PROBE2,
    S_MEM,      // the first or only bus access of a load or store
    S_MEM2,     // the rest of one that crosses a doubleword
    S_AMO,      // the write of an AMO, after S_MEM has read
    S_WFI,
    S_TRAP
  } state_t;

  state_t state_q;
  logic [63:0] pc_q;
  logic [31:0] fetched_q;  // as fetched, 0 before that

  // ------------------------------------------------------ interrupt lines

  // An instruction sees the lines and the time as they were when it began. An
  // instruction that reads mip or time then agrees with the decision to run it
  // rather than take an interrupt. WFI alone watches them live.
  logic [3:0]  irq_in, irq_q, irq_lines;
  logic [63:0] mtime_q;

  assign irq_in = {irq_sei, irq_mei, irq_mti, irq_msi};

  always_ff @(posedge clk)
    if (state_q == S_START) begin
      irq_q   <= irq_in;
      mtime_q <= mtime;
    end

  assign irq_lines = state_q == S_START || state_q == S_WFI ? irq_in : irq_q;

  // --------------------------------------------------- decode and operands

  ctrl_t       ctrl;
  logic [63:0] rs1_data, rs2_data, alu_a, alu_b, alu_result;
  logic        rd_we;
  logic [63:0] rd_data;
  logic        compressed;
  logic [31:0] insn, expanded;
  logic [63:0] sequential_pc;

  assign compressed    = fetched_q[1:0] != 2'b11;
  assign insn          = compressed ? expanded : fetched_q;
  assign sequential_pc = pc_q + (compressed ? 64'd2 : 64'd4);

  rvc_expander rvc_expander (
      .c(fetched_q[15:0]),
      .insn(expanded)
  );

  decoder decoder (
      .insn(insn),
      .ctrl
  );

  regfile regfile (
      .clk,
      .we(rd_we),
      .rd(insn[11:7]),
      .rd_data,
      .rs1(insn[19:15]),
      .rs2(insn[24:20]),
      .rs1_data,
      .rs2_data
  );

  always_comb begin
    unique case (ctrl.a_sel)
      A_PC:    alu_a = pc_q;
      A_ZERO:  alu_a = '0;
      default: alu_a = rs1_data;
    endcase
    alu_b = ctrl.b_imm ? ctrl.imm : rs2_data;
  end

  alu alu (
      .op(ctrl.alu_op),
      .word(ctrl.word),
      .a(alu_a),
      .b(alu_b),
      .result(alu_result)
  );

  logic [2:0] funct3;
  logic       branch_taken;
  assign funct3 = insn[14:12];

  always_comb begin
    unique case (funct3[2:1])
      2'b00:   branch_taken = rs1_data == rs2_data;
      2'b10:   branch_taken = $signed(rs1_data) < $signed(rs2_data);
      default: branch_taken = rs1_data < rs2_data;
    endcase
    if (funct3[0]) branch_taken = !branch_taken;
  end

  logic        muldiv_start, muldiv_done;
  logic [63:0] muldiv_result;

  muldiv muldiv (
      .clk,
      .rst,
      .start(muldiv_start),
      .funct3,
      .word(ctrl.word),
      .a(rs1_data),
      .b(rs2_data),
      .done(muldiv_done),
      .result(muldiv_result)
  );

  // ----------------------------------------------------------------- CSRs

  logic        csr_commit, csr_illegal, trap_commit, mret_commit, sret_commit, done;
  logic [63:0] csr_rdata, trap_vector, epc;
  logic        irq_valid, irq_wake;
  logic [5:0]  irq_cause;
  priv_t       priv, data_priv;
  logic        tvm, tw, tsr, sum, mxr;
  logic        satp_sv39;
  logic [15:0] satp_asid;
  logic [43:0] satp_ppn;

  // The trap being taken, set up by whichever state finds it.
  logic        trap_irq_q;
  logic [5:0]  trap_cause_q;
  logic [63:0] trap_tval_q;

  csr csr (
      .clk,
      .rst,
      .irq_msi(irq_lines[0]),
      .irq_mti(irq_lines[1]),
      .irq_mei(irq_lines[2]),
      .irq_sei(irq_lines[3]),
      .mtime(mtime_q),
      .valid(ctrl.unit == UNIT_CSR),
      .commit(csr_commit),
      .addr(insn[31:20]),
      .op(funct3[1:0]),
      .writes(funct3[1:0] == 2'b01 || insn[19:15] != 5'd0),
      .operand(funct3[2] ? {59'b0, insn[19:15]} : rs1_data),
      .rdata(csr_rdata),
      .illegal(csr_illegal),
      .trap(trap_commit),
      .trap_irq(trap_irq_q),
      .trap_cause(trap_cause_q),
      .trap_tval(trap_tval_q),
      .trap_pc(pc_q),
      .mret(mret_commit),
      .sret(sret_commit),
      .retire(done && !trap_commit),
      .trap_vector,
      .epc,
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
      .satp_sv39,
      .satp_asid,
      .satp_ppn
  );

  // --------------------------------------------------------- translation

  logic        xlate_fetch, xlate_next, xlate_req, xlate_done, xlate_fault, xlate_fault_pte;
  logic        fence_commit;
  access_t     xlate_access;
  logic [63:0] ea_q, xlate_base, next_page, xlate_va;
  logic [63:3] xlate_pa;
  logic        ptw_valid;
  logic [63:0] ptw_addr;

  assign xlate_fetch = state_q inside {S_START, S_FXLATE, S_FXLATE2};
  assign xlate_next  = state_q inside {S_FXLATE2, S_XLATE2, S_PROBE2, S_MEM2};
  assign xlate_req   = (state_q == S_START && !irq_valid)
      || state_q inside {S_FXLATE, S_FXLATE2, S_XLATE, S_XLATE2};
  assign xlate_base  = xlate_fetch ? pc_q : ea_q;
  assign next_page   = {xlate_base[63:12] + 52'd1, 12'b0};
  assign xlate_va    = xlate_next ? next_page : xlate_base;

  always_comb begin
    if (xlate_fetch) xlate_access = ACCESS_FETCH;
    else if (ctrl.unit inside {UNIT_LOAD, UNIT_LR}) xlate_access = ACCESS_LOAD;
    else xlate_access = ACCESS_STORE;
  end

  mmu mmu (
      .clk,
      .rst,
      .sv39(satp_sv39),
      .asid(satp_asid),
      .root(satp_ppn),
      .sum,
      .mxr,
      .req(xlate_req),
      .access(xlate_access),
      .priv(xlate_fetch ? priv : data_priv),
      .va(xlate_va[63:3]),
      .done(xlate_done),
      .fault(xlate_fault),
      .fault_pte(xlate_fault_pte),
      .pa(xlate_pa),
      .fence(fence_commit),
      .fence_by_va(insn[19:15] != 5'd0),
      .fence_va(rs1_data[38:12]),
      .fence_by_asid(insn[24:20] != 5'd0),
      .fence_asid(rs2_data[15:0]),
      .ptw_valid,
      .ptw_addr,
      .ptw_ready(dmem_ready),
      .ptw_rdata(dmem_rdata),
      .ptw_err(dmem_err)
  );

  // The doublewords of the access under way, for either bus. The second is the
  // next one, unless that is on another page and so translated for itself.
  logic [63:3] pa_q, pa_next_q;

  always_ff @(posedge clk)
    if (xlate_req && xlate_done) begin
      if (xlate_next) pa_next_q <= xlate_pa;
      else begin
        pa_q      <= xlate_pa;
        pa_next_q <= {xlate_pa[63:12], xlate_pa[11:3] + 9'd1};
      end
    end

  // ------------------------------------------------------- loads and stores

  // An access is laid out over two doublewords; the second is used only when
  // the address is misaligned enough to reach it.
  logic [63:0]  load_q, store_data;
  logic [15:0]  mem_be;
  logic [127:0] mem_wdata, mem_rdata;
  logic         mem_crosses, mem_crosses_page;
  logic [63:0]  load_data;

  always_comb begin
    mem_be = 16'((16'd1 << (4'd1 << funct3[1:0])) - 16'd1) << ea_q[2:0];
    mem_crosses = mem_be[15:8] != 8'b0;
    mem_crosses_page = mem_crosses && ea_q[11:3] == '1;
    mem_wdata = {64'b0, store_data} << {ea_q[2:0], 3'b000};
    mem_rdata = state_q == S_MEM2 ? {dmem_rdata, load_q} : {64'b0, dmem_rdata};
    load_data = 64'(mem_rdata >> {ea_q[2:0], 3'b000});
    unique case (funct3)
      3'b000:  load_data = {{56{load_data[7]}}, load_data[7:0]};
      3'b001:  load_data = {{48{load_data[15]}}, load_data[15:0]};
      3'b010:  load_data = {{32{load_data[31]}}, load_data[31:0]};
      3'b100:  load_data = {56'b0, load_data[7:0]};
      3'b101:  load_data = {48'b0, load_data[15:0]};
      3'b110:  load_data = {32'b0, load_data[31:0]};
      default: ;
    endcase
  end

  // The value an AMO read is in load_q while it writes.
  logic [63:0] amo_result;

  amo_alu amo_alu (
      .funct5(insn[31:27]),
      .word(!funct3[0]),
      .old(load_q),
      .rs2(rs2_data),
      .result(amo_result)
  );

  assign store_data = state_q == S_AMO ? amo_result : rs2_data;

  // LR reserves the doubleword it reads from. An SC must match its size.
  logic        reserved_q, reserved_double_q, sc_success, access_ok;
  logic [63:3] reserved_addr_q;

  assign sc_success = reserved_q && reserved_double_q == funct3[0] && reserved_addr_q == pa_q;
  assign access_ok  = state_q == S_MEM && dmem_ready && !dmem_err;

  always_ff @(posedge clk) begin
    if (rst) reserved_q <= 1'b0;
    else if (access_ok && ctrl.unit == UNIT_LR) begin
      reserved_q        <= 1'b1;
      reserved_double_q <= funct3[0];
      reserved_addr_q   <= pa_q;
    end else if (access_ok && ctrl.unit == UNIT_SC) reserved_q <= 1'b0;
  end

  // The page-table walker has the bus while an address is translated.
  assign dmem_valid = ptw_valid || state_q inside {S_PROBE, S_PROBE2, S_MEM, S_MEM2, S_AMO};
  assign dmem_we    = !ptw_valid
      && (ctrl.unit == UNIT_STORE || ctrl.unit == UNIT_SC || state_q == S_AMO);
  assign dmem_addr  = ptw_valid ? ptw_addr : {xlate_next ? pa_next_q : pa_q, 3'b000};

  // Writing no bytes asks only whether the address can be written. An SC without
  // its reservation does that, because it must report an access fault all the
  // same.
  always_comb begin
    if (ptw_valid) dmem_be = 8'hff;
    else if (state_q == S_PROBE || state_q == S_PROBE2) dmem_be = 8'b0;
    else if (ctrl.unit == UNIT_SC && !sc_success) dmem_be = 8'b0;
    else dmem_be = state_q == S_MEM2 ? mem_be[15:8] : mem_be[7:0];
  end
  assign dmem_wdata = state_q == S_MEM2 ? mem_wdata[127:64] : mem_wdata[63:0];

  assign imem_valid = state_q == S_FETCH || state_q == S_FETCH2;
  assign imem_addr  = {state_q == S_FETCH2 ? pa_next_q : pa_q, 3'b000};

  logic [31:0] fetch_data;
  logic        fetch_crosses;
  assign fetch_data    = 32'(imem_rdata >> {pc_q[2:1], 4'b0});
  assign fetch_crosses = pc_q[2:1] == 2'b11 && fetch_data[1:0] == 2'b11;

  // --------------------------------------------------------- state machine

  state_t      state_d;
  logic        trap_set;
  logic [5:0]  trap_cause;
  logic [63:0] trap_tval, next_pc;

  always_comb begin
    state_d     = state_q;
    done        = 1'b0;
    rd_we       = 1'b0;
    rd_data     = alu_result;
    next_pc     = sequential_pc;
    csr_commit  = 1'b0;
    mret_commit = 1'b0;
    sret_commit = 1'b0;
    fence_commit = 1'b0;
    trap_commit = 1'b0;
    muldiv_start = 1'b0;
    trap_set    = 1'b0;
    trap_cause  = EXC_ILLEGAL;
    trap_tval   = '0;

    unique case (state_q)
      S_START, S_FXLATE, S_FXLATE2:
      if (state_q == S_START && irq_valid) begin
        trap_set   = 1'b1;
        trap_cause = irq_cause;
      end else if (!xlate_done) begin
        if (state_q == S_START) state_d = S_FXLATE;
      end else begin
        state_d    = state_q == S_FXLATE2 ? S_FETCH2 : S_FETCH;
        trap_set   = xlate_fault;
        trap_cause = xlate_fault_pte ? EXC_INSTR_ACCESS : EXC_INSTR_PAGE;
        trap_tval  = xlate_va;
      end

      S_FETCH, S_FETCH2:
      if (imem_ready) begin
        state_d = S_EXEC;
        if (state_q == S_FETCH && fetch_crosses)
          state_d = pc_q[11:3] == '1 ? S_FXLATE2 : S_FETCH2;
        if (imem_err) begin
          trap_set   = 1'b1;
          trap_cause = EXC_INSTR_ACCESS;
          trap_tval  = state_q == S_FETCH ? pc_q : pc_q + 64'd2;
        end
      end

      S_EXEC: begin
        done  = 1'b1;
        rd_we = ctrl.rd_we;
        // Overridden by the units that trap for another reason.
        trap_tval = {32'b0, fetched_q};

        unique case (ctrl.unit)
          UNIT_ALU: ;
          UNIT_BRANCH: if (branch_taken) next_pc = alu_result;
          UNIT_JAL, UNIT_JALR: begin
            rd_data = sequential_pc;
            next_pc = {alu_result[63:1], 1'b0};
          end
          UNIT_LOAD, UNIT_STORE: begin
            done    = 1'b0;
            rd_we   = 1'b0;
            state_d = S_XLATE;
          end
          UNIT_LR, UNIT_SC, UNIT_AMO: begin
            done       = 1'b0;
            rd_we      = 1'b0;
            state_d    = S_XLATE;
            trap_set   = alu_result[1:0] != 2'b00 || (funct3[0] && alu_result[2]);
            trap_cause = ctrl.unit == UNIT_LR ? EXC_LOAD_MISALIGNED : EXC_STORE_MISALIGNED;
            trap_tval  = alu_result;
          end
          UNIT_MULDIV: begin
            done         = 1'b0;
            rd_we        = 1'b0;
            muldiv_start = 1'b1;
            state_d      = S_MULDIV;
          end
          UNIT_CSR: begin
            rd_data    = csr_rdata;
            csr_commit = 1'b1;
            trap_set   = csr_illegal;
          end
          UNIT_MRET: begin
            next_pc     = epc;
            mret_commit = priv == PRIV_M;
            trap_set    = priv != PRIV_M;
          end
          UNIT_SRET: begin
            next_pc     = epc;
            trap_set    = priv == PRIV_U || (priv == PRIV_S && tsr);
            sret_commit = !trap_set;
          end
          UNIT_SFENCE: begin
            trap_set     = priv == PRIV_U || (priv == PRIV_S && tvm);
            fence_commit = !trap_set;
          end
          // With TW the time S-mode may wait is none at all.
          UNIT_WFI:
          if (priv == PRIV_U || (priv == PRIV_S && tw && !irq_wake)) trap_set = 1'b1;
          else if (!irq_wake) begin
            done    = 1'b0;
            state_d = S_WFI;
          end
          UNIT_ECALL: begin
            trap_set   = 1'b1;
            trap_cause = EXC_ECALL_U | {4'b0, priv};
            trap_tval  = '0;
          end
          UNIT_EBREAK: begin
            trap_set   = 1'b1;
            trap_cause = EXC_BREAKPOINT;
            trap_tval  = pc_q;
          end
          default: trap_set = 1'b1;
        endcase
      end

      S_MULDIV: begin
        done    = muldiv_done;
        rd_we   = muldiv_done;
        rd_data = muldiv_result;
      end

      S_XLATE, S_XLATE2:
      if (xlate_done) begin
        if (state_q == S_XLATE && mem_crosses_page) state_d = S_XLATE2;
        else state_d = state_q == S_XLATE2 && ctrl.unit == UNIT_STORE ? S_PROBE : S_MEM;
        trap_set = xlate_fault;
        if (xlate_fault_pte)
          trap_cause = xlate_access == ACCESS_LOAD ? EXC_LOAD_ACCESS : EXC_STORE_ACCESS;
        else trap_cause = xlate_access == ACCESS_LOAD ? EXC_LOAD_PAGE : EXC_STORE_PAGE;
        trap_tval = xlate_va;
      end

      S_PROBE, S_PROBE2, S_MEM, S_MEM2, S_AMO:
      if (dmem_ready) begin
        if (dmem_err) begin
          trap_set   = 1'b1;
          trap_cause = xlate_access == ACCESS_LOAD ? EXC_LOAD_ACCESS : EXC_STORE_ACCESS;
          trap_tval  = mem_crosses_page ? xlate_va : ea_q;
        end else if (state_q == S_PROBE) begin
          state_d = S_PROBE2;
        end else if (state_q == S_PROBE2) begin
          state_d = S_MEM;
        end else if (state_q == S_MEM && mem_crosses) begin
          state_d = S_MEM2;
        end else if (state_q == S_MEM && ctrl.unit == UNIT_AMO) begin
          state_d = S_AMO;
        end else begin
          done    = 1'b1;
          rd_we   = ctrl.rd_we;
          unique case (ctrl.unit)
            UNIT_SC:  rd_data = {63'b0, !sc_success};
            UNIT_AMO: rd_data = load_q;
            default:  rd_data = load_data;
          endcase
        end
      end

      S_WFI: done = irq_wake;

      S_TRAP: begin
        trap_commit = 1'b1;
        done        = 1'b1;
        next_pc     = trap_vector;
      end

      default: state_d = S_START;
    endcase

    if (done) state_d = S_START;
    if (trap_set) begin
      done    = 1'b0;
      rd_we   = 1'b0;
      state_d = S_TRAP;
    end
  end

  always_ff @(posedge clk) begin
    if (rst) begin
      state_q <= S_START;
      pc_q    <= reset_pc;
    end else begin
      state_q <= state_d;
      if (done) pc_q <= next_pc;
    end

    // Zero stands for "nothing fetched" at the retirement port.
    if (state_q == S_START || (trap_set && state_q inside {S_FXLATE2, S_FETCH, S_FETCH2}))
      fetched_q <= '0;
    else if (state_q == S_FETCH && imem_ready)
      fetched_q <= fetch_data[1:0] == 2'b11 ? fetch_data : {16'b0, fetch_data[15:0]};
    else if (state_q == S_FETCH2 && imem_ready) fetched_q[31:16] <= imem_rdata[15:0];
    if (state_q == S_EXEC) ea_q <= alu_result;
    // Kept for the second half of a crossing load, which wants the bus's
    // doubleword, or for the write of an AMO, which wants the value.
    if (state_q == S_MEM) load_q <= ctrl.unit == UNIT_AMO ? load_data : dmem_rdata;

    if (trap_set) begin
      trap_irq_q   <= state_q == S_START && irq_valid;
      trap_cause_q <= trap_cause;
      trap_tval_q  <= trap_tval;
    end
  end

  // ----------------------------------------------------------- retirement

  always_ff @(posedge clk) begin
    retire_valid      <= done && !rst;
    retire_pc         <= pc_q;
    retire_next_pc    <= next_pc;
    retire_insn       <= fetched_q;
    retire_priv       <= priv;
    retire_trap       <= trap_commit;
    retire_trap_irq   <= trap_irq_q;
    retire_trap_cause <= trap_cause_q;
    retire_trap_tval  <= trap_tval_q;
    retire_rd_we      <= rd_we;
    retire_rd         <= insn[11:7];
    retire_rd_data    <= rd_data;
    retire_store      <= dmem_valid && dmem_we && dmem_be != 8'b0;
    retire_store_addr <= ea_q;
    retire_store_len  <= 4'd1 << funct3[1:0];
    retire_store_data <= store_data;
    retire_irq_lines  <= irq_q;
    retire_mtime      <= mtime_q;
  end

  // The mode changes on the edge that raises retire_valid.
  assign retire_next_priv = priv;
  assign sleeping = state_q == S_WFI;
endmodule
