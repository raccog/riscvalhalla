// The harness's own self-test, not a CPU to build on: a multicycle core
// with just enough of RV64I (LUI, AUIPC, ADDI, SW, SD, JAL) to run
// tests/rtl/smoke.S through every part of the testbench -- both buses,
// RVFI, the debug ports, HTIF and the Spike lockstep check. `make
// rtl-selftest` runs it, and again built with SMOKE_BUG, which breaks ADDI
// into t0 so that the lockstep check has something to catch. Same ports and
// contract as rtl/core.sv.
//
// Anything else it fetches is an illegal-instruction trap to address 0,
// which is where Spike's mtvec points at reset; it has no CSRs.

module smoke_core (
    input  logic        clk,
    input  logic        rst,
    input  logic [63:0] boot_addr,
    /* verilator lint_off UNUSEDSIGNAL */
    input  logic [63:0] ram_top,        // it has no posted stores
    /* verilator lint_on UNUSEDSIGNAL */

    output logic        imem_req_valid,
    input  logic        imem_req_ready,
    output logic [63:0] imem_req_addr,
    input  logic        imem_rsp_valid,
    input  logic [31:0] imem_rsp_rdata,
    input  logic        imem_rsp_err,

    output logic        dmem_req_valid,
    input  logic        dmem_req_ready,
    output logic [63:0] dmem_req_addr,
    output logic [3:0]  dmem_req_size,
    output logic        dmem_req_we,
    output logic [63:0] dmem_req_wdata,
    input  logic        dmem_rsp_valid,
    input  logic [63:0] dmem_rsp_rdata,
    input  logic        dmem_rsp_err,

    input  logic        irq_mei,
    input  logic        irq_mti,
    input  logic        irq_msi,
    input  logic        irq_sei,
    input  logic [63:0] mtime,
    output logic        sleeping,

    output logic        rvfi_valid,
    output logic [63:0] rvfi_order,
    output logic [31:0] rvfi_insn,
    output logic        rvfi_trap,
    output logic        rvfi_intr,
    output logic [63:0] rvfi_cause,
    output logic [63:0] rvfi_tval,
    output logic [1:0]  rvfi_mode,
    output logic        rvfi_virt,
    output logic [63:0] rvfi_pc_rdata,
    output logic [63:0] rvfi_pc_wdata,
    output logic [4:0]  rvfi_rd_addr,
    output logic [63:0] rvfi_rd_wdata,
    output logic        rvfi_frd_we,        // no F: never
    output logic [4:0]  rvfi_frd_addr,
    output logic [63:0] rvfi_frd_wdata,
    output logic [63:0] rvfi_mem_addr,
    output logic [63:0] rvfi_mem_paddr,     // = rvfi_mem_addr: no translation
    output logic [3:0]  rvfi_mem_size,
    output logic        rvfi_mem_load,
    output logic        rvfi_mem_store,
    output logic [63:0] rvfi_mem_rdata,
    output logic [63:0] rvfi_mem_wdata,
    output logic [63:0] rvfi_irq,
    output logic        rvfi_csr_we,
    output logic [11:0] rvfi_csr_addr,
    output logic [63:0] rvfi_csr_wdata,
    output logic        rvfi_vst_valid,
    output logic [63:0] rvfi_vst_addr,
    output logic [3:0]  rvfi_vst_size,
    output logic [63:0] rvfi_vst_wdata,

    input  logic [4:0]  dbg_x_addr,
    output logic [63:0] dbg_x_data,
    input  logic [4:0]  dbg_f_addr,
    output logic [63:0] dbg_f_data,
    input  logic [4:0]  dbg_v_addr,
    output logic [127:0] dbg_v_data,
    input  logic [11:0] dbg_csr_addr,
    output logic [63:0] dbg_csr_data,
    output logic        dbg_csr_exists,
    output logic [1:0]  dbg_priv,
    output logic        dbg_virt
);

    /* verilator lint_off UNUSEDSIGNAL */
    logic unused;
    assign unused = ^{imem_rsp_err, dmem_rsp_rdata, dmem_rsp_err, irq_mei, irq_mti, irq_msi,
                      irq_sei, mtime, dbg_csr_addr, dbg_f_addr, dbg_v_addr};
    /* verilator lint_on UNUSEDSIGNAL */

    typedef enum logic [2:0] { FETCH, IWAIT, EXEC, DREQ, DWAIT, RETIRE } state_t;
    state_t state;

    logic [63:0] pc, regs [32];
    logic [31:0] insn;
    logic [63:0] order;

    wire [6:0]  opcode = insn[6:0];
    wire [4:0]  rd     = insn[11:7];
    wire [2:0]  funct3 = insn[14:12];
    wire [63:0] rs1v   = regs[insn[19:15]];
    wire [63:0] rs2v   = regs[insn[24:20]];
    wire [63:0] imm_i  = {{52{insn[31]}}, insn[31:20]};
    wire [63:0] imm_s  = {{52{insn[31]}}, insn[31:25], insn[11:7]};
    wire [63:0] imm_u  = {{32{insn[31]}}, insn[31:12], 12'b0};
    wire [63:0] imm_j  = {{44{insn[31]}}, insn[19:12], insn[20], insn[30:21], 1'b0};

    wire is_lui   = opcode == 7'b0110111;
    wire is_auipc = opcode == 7'b0010111;
    wire is_addi  = opcode == 7'b0010011 && funct3 == 3'b000;
    wire is_jal   = opcode == 7'b1101111;
    wire is_store = opcode == 7'b0100011 && (funct3 == 3'b010 || funct3 == 3'b011);

    logic [63:0] addi_result;
    always_comb begin
        addi_result = rs1v + imm_i;
`ifdef SMOKE_BUG
        if (rd == 5'd5) addi_result = addi_result + 64'd1;
`endif
    end

    assign imem_req_valid = state == FETCH;
    assign imem_req_addr  = pc;

    assign dmem_req_valid = state == DREQ;
    assign dmem_req_addr  = rs1v + imm_s;
    assign dmem_req_size  = funct3 == 3'b011 ? 4'd8 : 4'd4;
    assign dmem_req_we    = 1'b1;
    assign dmem_req_wdata = funct3 == 3'b011 ? rs2v : {32'b0, rs2v[31:0]};

    always_ff @(posedge clk) begin
        rvfi_valid <= 1'b0;
        if (rst) begin
            state <= FETCH;
            pc    <= boot_addr;
            order <= '0;
            for (int i = 0; i < 32; i++) regs[i] <= '0;
        end else begin
            case (state)
                FETCH: if (imem_req_ready) state <= IWAIT;
                IWAIT: if (imem_rsp_valid) begin
                    insn  <= imem_rsp_rdata;
                    state <= EXEC;
                end
                EXEC: begin
                    rvfi_order     <= order;
                    rvfi_insn      <= insn;
                    rvfi_trap      <= 1'b0;
                    rvfi_intr      <= 1'b0;
                    rvfi_cause     <= '0;
                    rvfi_tval      <= '0;
                    rvfi_mode      <= 2'd3;
                    rvfi_virt      <= 1'b0;
                    rvfi_pc_rdata  <= pc;
                    rvfi_pc_wdata  <= pc + 64'd4;
                    rvfi_rd_addr   <= '0;
                    rvfi_rd_wdata  <= '0;
                    rvfi_mem_addr  <= '0;
                    rvfi_mem_paddr <= '0;
                    rvfi_mem_size  <= '0;
                    rvfi_mem_load  <= 1'b0;
                    rvfi_mem_store <= 1'b0;
                    rvfi_mem_rdata <= '0;
                    rvfi_mem_wdata <= '0;
                    rvfi_csr_we    <= 1'b0;
                    rvfi_irq       <= '0;
                    rvfi_csr_addr  <= '0;
                    rvfi_csr_wdata <= '0;
                    if (is_lui || is_auipc || is_addi || is_jal) begin
                        logic [63:0] result;
                        result = is_lui ? imm_u : is_auipc ? pc + imm_u : is_jal ? pc + 64'd4
                                                                       : addi_result;
                        if (rd != 0) begin
                            regs[rd]      <= result;
                            rvfi_rd_addr  <= rd;
                            rvfi_rd_wdata <= result;
                        end
                        if (is_jal) begin
                            pc            <= pc + imm_j;
                            rvfi_pc_wdata <= pc + imm_j;
                        end else begin
                            pc <= pc + 64'd4;
                        end
                        state <= RETIRE;
                    end else if (is_store) begin
                        state <= DREQ;
                    end else begin
                        rvfi_trap     <= 1'b1;
                        rvfi_cause    <= 64'd2;
                        rvfi_tval     <= {32'b0, insn};
                        rvfi_pc_wdata <= '0;
                        pc            <= '0;
                        state         <= RETIRE;
                    end
                end
                DREQ: if (dmem_req_ready) begin
                    rvfi_mem_addr  <= dmem_req_addr;
                    rvfi_mem_paddr <= dmem_req_addr;
                    rvfi_mem_size  <= dmem_req_size;
                    rvfi_mem_store <= 1'b1;
                    rvfi_mem_wdata <= dmem_req_wdata;
                    state          <= DWAIT;
                end
                DWAIT: if (dmem_rsp_valid) begin
                    pc    <= pc + 64'd4;
                    state <= RETIRE;
                end
                RETIRE: begin
                    rvfi_valid <= 1'b1;
                    order      <= order + 64'd1;
                    state      <= FETCH;
                end
                default: state <= FETCH;
            endcase
        end
    end

    assign dbg_x_data     = regs[dbg_x_addr];
    assign dbg_f_data     = '0;
    assign dbg_v_data     = '0;
    assign rvfi_vst_valid = 1'b0;
    assign rvfi_vst_addr  = '0;
    assign rvfi_vst_size  = '0;
    assign rvfi_vst_wdata = '0;
    assign rvfi_frd_we    = 1'b0;
    assign rvfi_frd_addr  = '0;
    assign rvfi_frd_wdata = '0;
    assign dbg_csr_data   = '0;
    assign dbg_csr_exists = 1'b0;
    assign dbg_priv       = 2'd3;
    assign dbg_virt       = 1'b0;
    assign sleeping       = 1'b0;

endmodule
