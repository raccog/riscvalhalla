// The hart. This file is the core's port list and nothing else yet: every
// output is tied off, so the testbench builds, lints and runs (it times out,
// since nothing retires). Fill it in from milestone 1 on.
//
// The testbench (rtl/tb/tb.cpp) drives these ports and nothing else -- no
// hierarchical peeking -- so whatever microarchitecture sits behind them, the
// same harness checks it. The contract, port by port:
//
// Clock and reset
//   clk rises once per cycle. rst is synchronous and active high, held for
//   the first few cycles. boot_addr is the ELF's entry point, stable from
//   reset on: the first instruction fetched comes from there, in M-mode.
//
// Instruction and data buses (imem_*, dmem_*)
//   Each is a request channel with a valid/ready handshake and a response
//   channel with no back-pressure. A request is taken in a cycle where both
//   valid and ready are high; its response arrives in a later cycle (one at
//   the least, more with --mem-latency or --mem-stall), responses in request
//   order, and several may be in flight. The core must accept a response in
//   the cycle it is valid. While valid is high and ready low, hold the
//   request steady.
//
//   imem: addr is any 2-byte-aligned address; the response is the 32 bits
//   there, little-endian, so a compressed instruction is in rdata[15:0]. err
//   says the address is not memory (an instruction access fault); rdata is
//   then meaningless.
//
//   dmem: addr is any byte address and size the access width in bytes (1, 2,
//   4 or 8). wdata and rdata are right-aligned: a byte is in [7:0]. A load's
//   response carries the bytes unextended; sign-extend in the core. A store
//   gets a response too, with only err meaningful. The bus model accepts any
//   alignment -- Zicclsm puts misaligned accesses in hardware, and a cache
//   that cannot cross a line will make the core split them, but not yet.
//
// Interrupts and time
//   irq_* are the platform's interrupt lines, level-sensitive, in mip's
//   terms: MEIP, MTIP, MSIP, and the interrupt controller's SEIP. mtime is
//   the CLINT's timer, for the time CSR (Zicntr) and, later, Sstc. The
//   testbench ties the lines low for now.
//
// RVFI (rvfi_*): one record per step
//   A step is an instruction retired, or an exception or interrupt taken in
//   its place. Raise rvfi_valid for exactly one cycle per step, in order, in
//   a cycle by whose end the step's effects are all committed and no later
//   step's are: the testbench reads the debug ports just after that clock
//   edge and expects the register file and CSRs as they stand after this
//   step and before the next.
//
//   order       steps before this one (0, 1, 2, ...)
//   insn        the instruction, 16 or 32 bits (compressed in [15:0]); its
//               length comes from insn[1:0]. Zero for a fetch fault or an
//               interrupt, where nothing was fetched.
//   trap        the step took an exception or interrupt instead of retiring
//   intr        ... and it was an interrupt (trap is high too). Unlike
//               riscv-formal's rvfi_intr, an interrupt is a step of its own.
//   cause, tval what the trap wrote to xcause and xtval
//   mode        privilege the step ran in (3 M, 1 S, 0 U)
//   pc_rdata    where the step began; pc_wdata where the next one begins
//   rd_addr     the x register written, 0 for none; rd_wdata its new value
//   mem_*       the data access, if any: addr and size as on dmem, load
//               and/or store (an AMO is both), rdata the bytes loaded and
//               wdata the bytes stored, right-aligned like the bus.
//   csr_*       a CSR an instruction wrote (csrrw and friends), at the value
//               an M-mode read would now return. A trap's own CSR writes
//               need not be reported here: the checker compares mstatus,
//               mepc, mcause, mtval and the rest after every step anyway,
//               through the debug port.
//
// Debug reads (dbg_*): architectural state, read combinationally
//   The testbench sets an address and evaluates the model without a clock
//   edge, so these must be pure combinational reads of committed state.
//   dbg_csr_exists is low for a CSR the core lacks; the checker then
//   expects the reference to trap on it too.
//   dbg_priv is the current privilege (after the last step).
//
// Lint with `make lint`; run with `make rtl-sim <elf>` or `make rtl-tests`.

module core (
    input  logic        clk,
    input  logic        rst,
    input  logic [63:0] boot_addr,

    // Instruction bus
    output logic        imem_req_valid,
    input  logic        imem_req_ready,
    output logic [63:0] imem_req_addr,
    input  logic        imem_rsp_valid,
    input  logic [31:0] imem_rsp_rdata,
    input  logic        imem_rsp_err,

    // Data bus
    output logic        dmem_req_valid,
    input  logic        dmem_req_ready,
    output logic [63:0] dmem_req_addr,
    output logic [3:0]  dmem_req_size,
    output logic        dmem_req_we,
    output logic [63:0] dmem_req_wdata,
    input  logic        dmem_rsp_valid,
    input  logic [63:0] dmem_rsp_rdata,
    input  logic        dmem_rsp_err,

    // Interrupt lines and time
    input  logic        irq_mei,
    input  logic        irq_mti,
    input  logic        irq_msi,
    input  logic        irq_sei,
    input  logic [63:0] mtime,

    // Retirement
    output logic        rvfi_valid,
    output logic [63:0] rvfi_order,
    output logic [31:0] rvfi_insn,
    output logic        rvfi_trap,
    output logic        rvfi_intr,
    output logic [63:0] rvfi_cause,
    output logic [63:0] rvfi_tval,
    output logic [1:0]  rvfi_mode,
    output logic [63:0] rvfi_pc_rdata,
    output logic [63:0] rvfi_pc_wdata,
    output logic [4:0]  rvfi_rd_addr,
    output logic [63:0] rvfi_rd_wdata,
    output logic [63:0] rvfi_mem_addr,
    output logic [3:0]  rvfi_mem_size,
    output logic        rvfi_mem_load,
    output logic        rvfi_mem_store,
    output logic [63:0] rvfi_mem_rdata,
    output logic [63:0] rvfi_mem_wdata,
    output logic        rvfi_csr_we,
    output logic [11:0] rvfi_csr_addr,
    output logic [63:0] rvfi_csr_wdata,

    // Debug reads of architectural state
    input  logic [4:0]  dbg_x_addr,
    output logic [63:0] dbg_x_data,
    input  logic [11:0] dbg_csr_addr,
    output logic [63:0] dbg_csr_data,
    output logic        dbg_csr_exists,
    output logic [1:0]  dbg_priv
);

    // Nothing here yet. Remove these lint waivers as the inputs get used.
    /* verilator lint_off UNUSEDSIGNAL */
    logic unused;
    assign unused = ^{clk, rst, boot_addr, imem_req_ready, imem_rsp_valid, imem_rsp_rdata,
                      imem_rsp_err, dmem_req_ready, dmem_rsp_valid, dmem_rsp_rdata,
                      dmem_rsp_err, irq_mei, irq_mti, irq_msi, irq_sei, mtime,
                      dbg_x_addr, dbg_csr_addr};
    /* verilator lint_on UNUSEDSIGNAL */

    assign imem_req_valid = 1'b0;
    assign imem_req_addr  = '0;

    assign dmem_req_valid = 1'b0;
    assign dmem_req_addr  = '0;
    assign dmem_req_size  = '0;
    assign dmem_req_we    = 1'b0;
    assign dmem_req_wdata = '0;

    assign rvfi_valid     = 1'b0;
    assign rvfi_order     = '0;
    assign rvfi_insn      = '0;
    assign rvfi_trap      = 1'b0;
    assign rvfi_intr      = 1'b0;
    assign rvfi_cause     = '0;
    assign rvfi_tval      = '0;
    assign rvfi_mode      = 2'd3;
    assign rvfi_pc_rdata  = '0;
    assign rvfi_pc_wdata  = '0;
    assign rvfi_rd_addr   = '0;
    assign rvfi_rd_wdata  = '0;
    assign rvfi_mem_addr  = '0;
    assign rvfi_mem_size  = '0;
    assign rvfi_mem_load  = 1'b0;
    assign rvfi_mem_store = 1'b0;
    assign rvfi_mem_rdata = '0;
    assign rvfi_mem_wdata = '0;
    assign rvfi_csr_we    = 1'b0;
    assign rvfi_csr_addr  = '0;
    assign rvfi_csr_wdata = '0;

    assign dbg_x_data     = '0;
    assign dbg_csr_data   = '0;
    assign dbg_csr_exists = 1'b0;
    assign dbg_priv       = 2'd3;

endmodule
