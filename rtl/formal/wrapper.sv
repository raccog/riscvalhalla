// What riscv-formal's test bench holds: `formal_core`, read before by read_slang, with free
// inputs. Yosys reads this file itself, since its own front end knows `anyseq`.
module rvfi_wrapper (
    input clock,
    input reset,
    `RVFI_OUTPUTS
);
  (* keep *) `rvformal_rand_reg imem_ready, imem_resp, imem_err;
  (* keep *) `rvformal_rand_reg dmem_ready, dmem_resp, dmem_err, sc_fail;
  (* keep *) `rvformal_rand_reg [63:0] imem_rdata;
  (* keep *) `rvformal_rand_reg [63:0] dmem_rdata;
  (* keep *) `rvformal_rand_reg [63:0] mtime;
  (* keep *) `rvformal_rand_reg [63:0] reset_pc;
  (* keep *) `rvformal_rand_reg [3:0] irq;
  (* keep *) wire assumed;

  always @* assume (assumed);

  assign rvfi_halt = 1'b0;
  assign rvfi_ixl  = 2'd2;

  formal_core formal_core (
      .clk(clock),
      .rst(reset),
      .reset_pc(reset_pc),
      .free_imem_ready(imem_ready),
      .free_imem_resp(imem_resp),
      .free_imem_rdata(imem_rdata),
      .free_imem_err(imem_err),
      .free_dmem_ready(dmem_ready),
      .free_dmem_resp(dmem_resp),
      .free_dmem_rdata(dmem_rdata),
      .free_dmem_err(dmem_err),
      .free_sc_fail(sc_fail),
      .free_irq(irq),
      .free_mtime(mtime),
      .assumed(assumed),
      .rvfi_valid(rvfi_valid),
      .rvfi_order(rvfi_order),
      .rvfi_insn(rvfi_insn),
      .rvfi_trap(rvfi_trap),
      .rvfi_intr(rvfi_intr),
      .rvfi_mode(rvfi_mode),
      .rvfi_rs1_addr(rvfi_rs1_addr),
      .rvfi_rs2_addr(rvfi_rs2_addr),
      .rvfi_rs1_rdata(rvfi_rs1_rdata),
      .rvfi_rs2_rdata(rvfi_rs2_rdata),
      .rvfi_rd_addr(rvfi_rd_addr),
      .rvfi_rd_wdata(rvfi_rd_wdata),
      .rvfi_pc_rdata(rvfi_pc_rdata),
      .rvfi_pc_wdata(rvfi_pc_wdata),
      .rvfi_mem_addr(rvfi_mem_addr),
      .rvfi_mem_rmask(rvfi_mem_rmask),
      .rvfi_mem_wmask(rvfi_mem_wmask),
      .rvfi_mem_rdata(rvfi_mem_rdata),
      .rvfi_mem_wdata(rvfi_mem_wdata)
  );
endmodule
