// Synthesis harness for rtl/core.sv: every core input comes from a serial
// shift chain and every kept output is folded into one registered pin, so
// nothing is optimized away and the design needs a handful of IOs. RVFI and
// the debug ports are left unconnected (an FPGA build would not have them).
module fpga_top (
    input  logic clk,
    input  logic rst,
    input  logic sin,
    output logic sout
);
    localparam int NIN = 1 + 1 + 32 + 1 + 1 + 1 + 64 + 1 + 4 + 64;
    logic [NIN-1:0] sh;
    always_ff @(posedge clk) sh <= {sh[NIN-2:0], sin};

    logic        imem_req_valid, dmem_req_valid, dmem_req_we, sleeping;
    logic [63:0] imem_req_addr, dmem_req_addr, dmem_req_wdata;
    logic [3:0]  dmem_req_size;

    core u_core (
        .clk, .rst, .boot_addr(64'h8000_0000), .ram_top(64'h8800_0000),
        .imem_req_valid, .imem_req_ready(sh[0]), .imem_req_addr,
        .imem_rsp_valid(sh[1]), .imem_rsp_rdata(sh[33:2]), .imem_rsp_err(sh[34]),
        .dmem_req_valid, .dmem_req_ready(sh[35]), .dmem_req_addr, .dmem_req_size,
        .dmem_req_we, .dmem_req_wdata,
        .dmem_rsp_valid(sh[36]), .dmem_rsp_rdata(sh[100:37]), .dmem_rsp_err(sh[101]),
        .irq_mei(sh[102]), .irq_mti(sh[103]), .irq_msi(sh[104]), .irq_sei(sh[105]),
        .mtime(sh[169:106]), .sleeping,
        .rvfi_valid(), .rvfi_order(), .rvfi_insn(), .rvfi_trap(), .rvfi_intr(),
        .rvfi_cause(), .rvfi_tval(), .rvfi_mode(), .rvfi_virt(), .rvfi_pc_rdata(), .rvfi_pc_wdata(),
        .rvfi_rd_addr(), .rvfi_rd_wdata(), .rvfi_frd_we(), .rvfi_frd_addr(),
        .rvfi_frd_wdata(), .rvfi_mem_addr(), .rvfi_mem_paddr(), .rvfi_mem_size(),
        .rvfi_mem_load(), .rvfi_mem_store(), .rvfi_mem_rdata(), .rvfi_mem_wdata(),
        .rvfi_irq(), .rvfi_csr_we(), .rvfi_csr_addr(), .rvfi_csr_wdata(),
        .rvfi_vst_valid(), .rvfi_vst_addr(), .rvfi_vst_size(), .rvfi_vst_wdata(),
        .dbg_v_addr(5'd0), .dbg_v_data(),
        .dbg_x_addr(5'd0), .dbg_x_data(), .dbg_f_addr(5'd0), .dbg_f_data(),
        .dbg_csr_addr(12'd0), .dbg_csr_data(), .dbg_csr_exists(), .dbg_priv(), .dbg_virt()
    );

    // Register the outputs, then fold them to one pin.
    logic [199:0] o;
    always_ff @(posedge clk)
        o <= {imem_req_addr, dmem_req_addr, dmem_req_wdata, dmem_req_size,
              imem_req_valid, dmem_req_valid, dmem_req_we, sleeping};
    always_ff @(posedge clk) sout <= ^o;
endmodule
