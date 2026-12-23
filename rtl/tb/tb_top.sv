// The core as the lockstep testbench sees it: its ports, plus the CSRs, which
// are read by hierarchical reference so that the core carries no debug logic.
module tb_top
  import riscv_pkg::*;
(
    input logic        clk,
    input logic        rst,
    input logic [63:0] reset_pc,

    output logic        imem_req_valid,
    input  logic        imem_req_ready,
    output logic [63:0] imem_req_addr,
    input  logic        imem_resp_valid,
    input  logic [63:0] imem_resp_rdata,
    input  logic        imem_resp_err,

    output logic        dmem_req_valid,
    input  logic        dmem_req_ready,
    output logic        dmem_req_we,
    output logic [63:0] dmem_req_addr,
    output logic [7:0]  dmem_req_be,
    output logic [63:0] dmem_req_wdata,
    input  logic        dmem_resp_valid,
    input  logic [63:0] dmem_resp_rdata,
    input  logic        dmem_resp_err,

    input logic        irq_msi,
    input logic        irq_mti,
    input logic        irq_mei,
    input logic        irq_sei,
    input logic [63:0] mtime,

    output logic        retire_valid,
    output logic [63:0] retire_pc,
    output logic [63:0] retire_next_pc,
    output logic [31:0] retire_insn,
    output logic [1:0]  retire_priv,
    output logic [1:0]  retire_next_priv,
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

    output logic [3:0]  retire_irq_lines,
    output logic [63:0] retire_mtime,
    output logic        sleeping,

    // Selects a CSR for the testbench to read. `csr_addr` is 0 past the end.
    input  logic [5:0]  csr_index,
    output logic [11:0] csr_addr,
    output logic [63:0] csr_value
);
  core core (.*);

  always_comb begin
    csr_addr  = '0;
    csr_value = '0;
    case (csr_index)
      0: {csr_addr, csr_value} = {CSR_MISA, core.csr.MISA};
      1: {csr_addr, csr_value} = {CSR_MSTATUS, core.csr.mstatus};
      2: {csr_addr, csr_value} = {CSR_MIE, core.csr.mie_reg_q};
      3: {csr_addr, csr_value} = {CSR_MTVEC, core.csr.mtvec_q};
      4: {csr_addr, csr_value} = {CSR_MCOUNTEREN, core.csr.mcounteren_q};
      5: {csr_addr, csr_value} = {CSR_MENVCFG, core.csr.menvcfg};
      6: {csr_addr, csr_value} = {CSR_MCOUNTINHIBIT, core.csr.mcountinhibit_q};
      7: {csr_addr, csr_value} = {CSR_MSCRATCH, core.csr.mscratch_q};
      8: {csr_addr, csr_value} = {CSR_MEPC, core.csr.mepc_q};
      9: {csr_addr, csr_value} = {CSR_MCAUSE, core.csr.mcause_q};
      10: {csr_addr, csr_value} = {CSR_MTVAL, core.csr.mtval_q};
      11: {csr_addr, csr_value} = {CSR_MINSTRET, core.csr.minstret_q};
      12: {csr_addr, csr_value} = {CSR_SSTATUS, core.csr.sstatus};
      13: {csr_addr, csr_value} = {CSR_STVEC, core.csr.stvec_q};
      14: {csr_addr, csr_value} = {CSR_SCOUNTEREN, core.csr.scounteren_q};
      15: {csr_addr, csr_value} = {CSR_SENVCFG, core.csr.senvcfg};
      16: {csr_addr, csr_value} = {CSR_SSCRATCH, core.csr.sscratch_q};
      17: {csr_addr, csr_value} = {CSR_SEPC, core.csr.sepc_q};
      18: {csr_addr, csr_value} = {CSR_SCAUSE, core.csr.scause_q};
      19: {csr_addr, csr_value} = {CSR_STVAL, core.csr.stval_q};
      20: {csr_addr, csr_value} = {CSR_SATP, core.csr.satp};
      21: {csr_addr, csr_value} = {CSR_MEDELEG, core.csr.medeleg_q};
      22: {csr_addr, csr_value} = {CSR_MIDELEG, core.csr.mideleg_q};
      23: {csr_addr, csr_value} = {CSR_MIP, core.csr.mip_stored};
      default: ;
    endcase
  end
endmodule
