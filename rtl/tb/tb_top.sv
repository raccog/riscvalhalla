// What the testbenches run: a core or several, with caches or without. The CSRs
// and cache states are read by hierarchical reference, so that the design carries
// no debug logic.
//
// `hart_mode` says who is on each side of a core's two buses:
//   BARE (0)    the core and the testbench, which is its memory; no caches
//   CACHED (1)  the core and its caches
//   DRIVEN (2)  the testbench, in place of the core, and the caches
// The testbench sees the buses in every mode.
module tb_top
  import riscv_pkg::*;
#(
    parameter int HARTS = 1,
    parameter int L2_SETS = 1024,
    parameter int L2_TLB_ENTRIES = 512,
    localparam int WAYS = 4
) (
    input logic        clk,
    input logic        rst,
    input logic [63:0] reset_pc,
    input logic [1:0]  hart_mode,
    input logic        zimt,       // the cores have memory tagging

    // From the testbench: requests if DRIVEN, answers if BARE.
    input logic        tb_fence_i[HARTS],
    input logic        tb_imem_req_valid[HARTS],
    input logic [63:0] tb_imem_req_addr[HARTS],
    input logic        tb_imem_req_ready[HARTS],
    input logic        tb_imem_resp_valid[HARTS],
    input logic [63:0] tb_imem_resp_rdata[HARTS],
    input logic        tb_imem_resp_err[HARTS],
    input logic        tb_dmem_req_valid[HARTS],
    input logic        tb_dmem_req_we[HARTS],
    input logic [1:0]  tb_dmem_req_op[HARTS],
    input logic [63:0] tb_dmem_req_addr[HARTS],
    input logic [7:0]  tb_dmem_req_be[HARTS],
    input logic [63:0] tb_dmem_req_wdata[HARTS],
    input logic        tb_dmem_req_ready[HARTS],
    input logic        tb_dmem_resp_valid[HARTS],
    input logic [63:0] tb_dmem_resp_rdata[HARTS],
    input logic        tb_dmem_resp_err[HARTS],

    // The buses, whoever drives them.
    output logic        imem_req_valid[HARTS],
    output logic        imem_req_ready[HARTS],
    output logic [63:0] imem_req_addr[HARTS],
    output logic        imem_resp_valid[HARTS],
    output logic [63:0] imem_resp_rdata[HARTS],
    output logic        imem_resp_err[HARTS],
    output logic        dmem_req_valid[HARTS],
    output logic        dmem_req_ready[HARTS],
    output logic        dmem_req_we[HARTS],
    output logic [1:0]  dmem_req_op[HARTS],
    output logic [63:0] dmem_req_addr[HARTS],
    output logic [7:0]  dmem_req_be[HARTS],
    output logic [63:0] dmem_req_wdata[HARTS],
    output logic        dmem_resp_valid[HARTS],
    output logic [63:0] dmem_resp_rdata[HARTS],
    output logic        dmem_resp_err[HARTS],
    output logic        dmem_resp_sc_fail[HARTS],
    output logic        dmem_resp_walk[HARTS],     // for the page-table walker
    output logic        dmem_resp_tag[HARTS],      // to look at tags
    output logic        fence_i[HARTS],

    input logic        irq_msi[HARTS],
    input logic        irq_mti[HARTS],
    input logic        irq_mei[HARTS],
    input logic        irq_sei[HARTS],
    input logic [63:0] mtime,

    output logic         retire_valid[HARTS],
    output logic [63:0] retire_pc[HARTS],
    output logic [63:0] retire_next_pc[HARTS],
    output logic [31:0] retire_insn[HARTS],
    output logic [1:0]  retire_priv[HARTS],
    output logic [1:0]  retire_next_priv[HARTS],
    output logic         retire_trap[HARTS],
    output logic         retire_trap_irq[HARTS],
    output logic [5:0]  retire_trap_cause[HARTS],
    output logic [63:0] retire_trap_tval[HARTS],
    output logic         retire_rd_we[HARTS],
    output logic [4:0]  retire_rd[HARTS],
    output logic [63:0] retire_rd_data[HARTS],
    output logic         retire_frd_we[HARTS],
    output logic [63:0] retire_frd_data[HARTS],
    output logic         retire_store[HARTS],
    output logic [63:0] retire_store_addr[HARTS],
    output logic [3:0]  retire_store_len[HARTS],
    output logic [63:0] retire_store_data[HARTS],
    output logic [5:0]  retire_irq_lines[HARTS],
    output logic [63:0] retire_mtime[HARTS],
    output logic        sleeping[HARTS],

    output logic        mem_req_valid,
    input  logic        mem_req_ready,
    output logic [63:0] mem_req_addr,
    input  logic        mem_rvalid,
    input  logic [63:0] mem_rdata,
    input  logic        mem_rerr,
    output logic        mem_wvalid,
    input  logic        mem_wready,
    output logic [63:0] mem_waddr,
    output logic [63:0] mem_wdata,
    output logic        io_req_valid,
    input  logic        io_req_ready,
    output logic        io_req_fetch,
    output logic        io_req_we,
    output logic [63:0] io_req_addr,
    output logic [7:0]  io_req_be,
    output logic [63:0] io_req_wdata,
    input  logic        io_resp_valid,
    input  logic [63:0] io_resp_rdata,
    input  logic        io_resp_err,
    output logic        idle,

    // Selects a CSR for the testbench to read. `csr_addr` is 0 past the end.
    input  logic [5:0]  csr_index,
    output logic [11:0] csr_addr[HARTS],
    output logic [63:0] csr_value[HARTS],

    // Selects a doubleword of every way of the data caches, by address bits 11:3.
    input  logic [8:0]   cache_index,
    output logic [1:0]   cache_state[HARTS*WAYS],
    output logic [30:12] cache_tag[HARTS*WAYS],
    output logic [63:0]  cache_data[HARTS*WAYS],

    // Selects a doubleword of memory, and says whether the shared cache has it.
    input  logic [30:3]  l2_addr,
    output logic         l2_present,
    output logic         l2_dirty,
    output logic [63:0]  l2_data,

    // Has contents.sv, if it is there, tell what the caches and predictors hold.
    /* verilator lint_off UNUSEDSIGNAL */
    input  logic         probe_show
    /* verilator lint_on UNUSEDSIGNAL */
);
  localparam logic [1:0] BARE = 2'd0;
  localparam logic [1:0] DRIVEN = 2'd2;

  logic     [HARTS-1:0]       c_fence_i;
  logic     [HARTS-1:0]       ci_req_valid, ci_req_ready, ci_resp_valid, ci_resp_err;
  logic     [HARTS-1:0][63:0] ci_req_addr, ci_resp_rdata;
  logic     [HARTS-1:0]       cd_req_valid, cd_req_ready, cd_req_we;
  logic     [HARTS-1:0]       cd_resp_valid, cd_resp_err, cd_resp_sc_fail;
  dmem_op_t [HARTS-1:0]       cd_req_op;
  logic     [HARTS-1:0][63:0] cd_req_addr, cd_req_wdata, cd_resp_rdata;
  logic     [HARTS-1:0][7:0]  cd_req_be;

  memory_system #(
      .HARTS(HARTS),
      .WAYS(WAYS),
      .L2_SETS(L2_SETS)
  ) memory (
      .clk,
      .rst,
      .fence_i(c_fence_i),
      .imem_req_valid(ci_req_valid),
      .imem_req_ready(ci_req_ready),
      .imem_req_addr(ci_req_addr),
      .imem_resp_valid(ci_resp_valid),
      .imem_resp_rdata(ci_resp_rdata),
      .imem_resp_err(ci_resp_err),
      .dmem_req_valid(cd_req_valid),
      .dmem_req_ready(cd_req_ready),
      .dmem_req_we(cd_req_we),
      .dmem_req_op(cd_req_op),
      .dmem_req_addr(cd_req_addr),
      .dmem_req_be(cd_req_be),
      .dmem_req_wdata(cd_req_wdata),
      .dmem_resp_valid(cd_resp_valid),
      .dmem_resp_rdata(cd_resp_rdata),
      .dmem_resp_err(cd_resp_err),
      .dmem_resp_sc_fail(cd_resp_sc_fail),
      .*
  );

  localparam int L2_SET_BITS = $clog2(L2_SETS);
  logic [L2_SET_BITS-1:0] l2_set;
  logic [WAYS-1:0]        l2_match, l2_modified;
  logic [63:0]            l2_words[WAYS];
  assign l2_set = l2_addr[6+:L2_SET_BITS];
  for (genvar w = 0; w < WAYS; w++) begin : g_l2_way
    logic                    valid, dirty;
    /* verilator lint_off UNUSEDSIGNAL */
    logic                    ahead;
    /* verilator lint_on UNUSEDSIGNAL */
    logic [30:6+L2_SET_BITS] tag;
    assign {valid, dirty, ahead, tag} = memory.l2.g_way[w].tags.mem_q[l2_set];
    assign l2_match[w]    = valid && tag == l2_addr[30:6+L2_SET_BITS];
    assign l2_modified[w] = l2_match[w] && dirty;
    assign l2_words[w]    = memory.l2.data.mem_q[{2'(w), l2_set, l2_addr[5:3]}];
  end
  assign l2_present = l2_match != '0;
  assign l2_dirty   = l2_modified != '0;
  always_comb begin
    l2_data = '0;
    for (int w = 0; w < WAYS; w++) if (l2_match[w]) l2_data = l2_data | l2_words[w];
  end

  for (genvar h = 0; h < HARTS; h++) begin : g_hart
    logic        core_fence_i, core_imem_valid, core_dmem_valid, core_dmem_we;
    logic [63:0] core_imem_addr, core_dmem_addr, core_dmem_wdata;
    logic [7:0]  core_dmem_be;
    dmem_op_t    core_dmem_op;
    logic        bare, driven;

    assign bare   = hart_mode == BARE;
    assign driven = hart_mode == DRIVEN;

    core #(
        .HART_ID(64'(h)),
        .L2_TLB_ENTRIES(L2_TLB_ENTRIES)
    ) core (
        .clk,
        .rst(rst || driven),
        .reset_pc,
        .zimt,
        .fence_i(core_fence_i),
        .imem_req_valid(core_imem_valid),
        .imem_req_ready(imem_req_ready[h]),
        .imem_req_addr(core_imem_addr),
        .imem_resp_valid(imem_resp_valid[h]),
        .imem_resp_rdata(imem_resp_rdata[h]),
        .imem_resp_err(imem_resp_err[h]),
        .dmem_req_valid(core_dmem_valid),
        .dmem_req_ready(dmem_req_ready[h]),
        .dmem_req_we(core_dmem_we),
        .dmem_req_op(core_dmem_op),
        .dmem_req_addr(core_dmem_addr),
        .dmem_req_be(core_dmem_be),
        .dmem_req_wdata(core_dmem_wdata),
        .dmem_resp_valid(dmem_resp_valid[h]),
        .dmem_resp_rdata(dmem_resp_rdata[h]),
        .dmem_resp_err(dmem_resp_err[h]),
        .dmem_resp_sc_fail(dmem_resp_sc_fail[h]),
        .irq_msi(irq_msi[h]),
        .irq_mti(irq_mti[h]),
        .irq_mei(irq_mei[h]),
        .irq_sei(irq_sei[h]),
        .mtime,
        .debug_halt(1'b0),
        .debug_halt_cause('0),
        .debug_go(1'b0),
        .debug_resume(1'b0),
        /* verilator lint_off PINCONNECTEMPTY */
        .debug_mode(),
        .debug_idle(),
        .debug_exception(),
        /* verilator lint_on PINCONNECTEMPTY */
        .retire_valid(retire_valid[h]),
        .retire_pc(retire_pc[h]),
        .retire_next_pc(retire_next_pc[h]),
        .retire_insn(retire_insn[h]),
        .retire_priv(retire_priv[h]),
        .retire_next_priv(retire_next_priv[h]),
        .retire_trap(retire_trap[h]),
        .retire_trap_irq(retire_trap_irq[h]),
        .retire_trap_cause(retire_trap_cause[h]),
        .retire_trap_tval(retire_trap_tval[h]),
        .retire_rd_we(retire_rd_we[h]),
        .retire_rd(retire_rd[h]),
        .retire_rd_data(retire_rd_data[h]),
        .retire_frd_we(retire_frd_we[h]),
        .retire_frd_data(retire_frd_data[h]),
        .retire_store(retire_store[h]),
        .retire_store_addr(retire_store_addr[h]),
        .retire_store_len(retire_store_len[h]),
        .retire_store_data(retire_store_data[h]),
        .retire_irq_lines(retire_irq_lines[h]),
        .retire_mtime(retire_mtime[h]),
        .sleeping(sleeping[h])
    );

    assign imem_req_valid[h] = driven ? tb_imem_req_valid[h] : core_imem_valid;
    assign imem_req_addr[h]  = driven ? tb_imem_req_addr[h] : core_imem_addr;
    assign dmem_req_valid[h] = driven ? tb_dmem_req_valid[h] : core_dmem_valid;
    assign dmem_req_we[h]    = driven ? tb_dmem_req_we[h] : core_dmem_we;
    assign dmem_req_op[h]    = driven ? tb_dmem_req_op[h] : core_dmem_op;
    assign dmem_req_addr[h]  = driven ? tb_dmem_req_addr[h] : core_dmem_addr;
    assign dmem_req_be[h]    = driven ? tb_dmem_req_be[h] : core_dmem_be;
    assign dmem_req_wdata[h] = driven ? tb_dmem_req_wdata[h] : core_dmem_wdata;

    assign fence_i[h]      = driven ? tb_fence_i[h] : core_fence_i;
    assign c_fence_i[h]    = fence_i[h];
    assign ci_req_valid[h] = !bare && imem_req_valid[h];
    assign ci_req_addr[h]  = imem_req_addr[h];
    assign cd_req_valid[h] = !bare && dmem_req_valid[h];
    assign cd_req_we[h]    = dmem_req_we[h];
    assign cd_req_op[h]    = dmem_op_t'(dmem_req_op[h]);
    assign cd_req_addr[h]  = dmem_req_addr[h];
    assign cd_req_be[h]    = dmem_req_be[h];
    assign cd_req_wdata[h] = dmem_req_wdata[h];

    assign imem_req_ready[h]    = bare ? tb_imem_req_ready[h] : ci_req_ready[h];
    assign imem_resp_valid[h]   = bare ? tb_imem_resp_valid[h] : ci_resp_valid[h];
    assign imem_resp_rdata[h]   = bare ? tb_imem_resp_rdata[h] : ci_resp_rdata[h];
    assign imem_resp_err[h]     = bare ? tb_imem_resp_err[h] : ci_resp_err[h];
    assign dmem_req_ready[h]    = bare ? tb_dmem_req_ready[h] : cd_req_ready[h];
    assign dmem_resp_valid[h]   = bare ? tb_dmem_resp_valid[h] : cd_resp_valid[h];
    assign dmem_resp_rdata[h]   = bare ? tb_dmem_resp_rdata[h] : cd_resp_rdata[h];
    assign dmem_resp_err[h]     = bare ? tb_dmem_resp_err[h] : cd_resp_err[h];
    assign dmem_resp_sc_fail[h] = !bare && cd_resp_sc_fail[h];
    assign dmem_resp_walk[h]    = core.dmem_for_ptw_q;
    assign dmem_resp_tag[h]     = core.m_tag_answer;

    // mstatus and sstatus as the last instruction to finish left them, which their
    // registers show a cycle later.
    logic [63:0] fs_mask, fs_now;
    assign fs_mask = 64'h8000_0000_0000_6000;
    assign fs_now  = {core.csr.fs_now == 2'd3, 48'b0, core.csr.fs_now, 13'b0};

    // The same for what a trap writes in the two cycles after it.
    /* verilator lint_off UNUSEDSIGNAL */  // some are not there, and dpc is not looked at
    logic [15:0][63:0] saved;
    /* verilator lint_on UNUSEDSIGNAL */
    always_comb begin
      for (int i = 0; i < 16; i++) saved[i] = core.csr.saved_q[i];
      if (core.csr.save_q == core.csr.SAVE_CAUSE)
        saved[{core.csr.save_m_q, core.csr.CAUSE}] =
            {core.csr.save_irq_q, 57'b0, core.csr.trap_cause};
      if (core.csr.save_q != core.csr.SAVE_NONE)
        saved[{core.csr.save_m_q, core.csr.TVAL}] = core.csr.trap_tval;
    end

    logic [11:0] addr;
    logic [63:0] value;
    assign csr_addr[h]  = addr;
    assign csr_value[h] = value;

    always_comb begin
      addr  = '0;
      value = '0;
      case (csr_index)
        0: {addr, value} = {CSR_MISA, core.csr.MISA};
        1: {addr, value} = {CSR_MSTATUS, (core.csr.mstatus & ~fs_mask) | fs_now};
        2: {addr, value} = {CSR_MIE, core.csr.mie_reg_q};
        3: {addr, value} = {CSR_MTVEC, saved[12]};
        4: {addr, value} = {CSR_MCOUNTEREN, core.csr.mcounteren_q};
        5: {addr, value} = {CSR_MENVCFG, core.csr.menvcfg};
        6: {addr, value} = {CSR_MCOUNTINHIBIT, core.csr.mcountinhibit_q};
        7: {addr, value} = {CSR_MSCRATCH, saved[8]};
        8: {addr, value} = {CSR_MEPC, saved[9]};
        9: {addr, value} = {CSR_MCAUSE, saved[10]};
        10: {addr, value} = {CSR_MTVAL, saved[11]};
        11: {addr, value} = {CSR_MINSTRET, core.csr.minstret_q};
        12: {addr, value} = {CSR_SSTATUS, (core.csr.sstatus & ~fs_mask) | fs_now};
        13: {addr, value} = {CSR_STVEC, saved[4]};
        14: {addr, value} = {CSR_SCOUNTEREN, core.csr.scounteren_q};
        15: {addr, value} = {CSR_SENVCFG, core.csr.senvcfg};
        16: {addr, value} = {CSR_SSCRATCH, saved[0]};
        17: {addr, value} = {CSR_SEPC, saved[1]};
        18: {addr, value} = {CSR_SCAUSE, saved[2]};
        19: {addr, value} = {CSR_STVAL, saved[3]};
        20: {addr, value} = {CSR_SATP, core.csr.satp};
        21: {addr, value} = {CSR_MEDELEG, core.csr.medeleg_q};
        22: {addr, value} = {CSR_MIDELEG, core.csr.mideleg_q};
        23: {addr, value} = {CSR_MIP, core.csr.mip_stored};
        24: {addr, value} = {CSR_FCSR, 56'b0, core.csr.frm_q, core.csr.fflags_now};
        25: {addr, value} = {CSR_STIMECMP, core.csr.stimecmp_q};
        26: {addr, value} = {CSR_MHPMEVENT3, core.csr.event_csr(core.csr.event_q[0])};
        27: {addr, value} = {CSR_MHPMEVENT3 + 12'd1, core.csr.event_csr(core.csr.event_q[1])};
        28: if (zimt) {addr, value} = {CSR_SVITTU, core.csr.svittu_q, 12'b0};
        29: if (zimt) {addr, value} = {CSR_SENVMTAGEXCLUDE0, 48'b0, core.csr.exclude_q};
        // A list of its own, as nothing can be compared with counts of cycles. The counters
        // of events are a cycle late, and here they have caught up.
        32: {addr, value} = {CSR_MCYCLE, core.csr.mcycle_q};
        33: {addr, value} = {CSR_MHPMCOUNTER3, core.csr.hpm[0] + 64'(core.csr.tick_q[0])};
        34: {addr, value} = {CSR_MHPMCOUNTER3 + 12'd1, core.csr.hpm[1] + 64'(core.csr.tick_q[1])};
        35: {addr, value} = {CSR_MHPMEVENT3, core.csr.event_csr(core.csr.event_q[0])
            | {core.csr.overflows[0], 63'b0}};
        36: {addr, value} = {CSR_MHPMEVENT3 + 12'd1, core.csr.event_csr(core.csr.event_q[1])
            | {core.csr.overflows[1], 63'b0}};
        37: {addr, value} = {CSR_MIP, core.csr.mip_stored
            | 64'(core.csr.lcofip_q || core.csr.overflows != '0) << IRQ_LCOFI};
        default: ;
      endcase
    end

    for (genvar w = 0; w < WAYS; w++) begin : g_way
      assign cache_state[h*WAYS+w] = memory.g_hart[h].dcache.g_way[w].line_q[cache_index[8:3]];
      assign cache_tag[h*WAYS+w]   = memory.g_hart[h].dcache.g_way[w].tag_q[cache_index[8:3]];
      assign cache_data[h*WAYS+w]  = memory.g_hart[h].dcache.g_data[w].ram.mem_q[cache_index];
    end
  end
endmodule
