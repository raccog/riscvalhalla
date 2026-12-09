// The board's whole system: the SoC (rtl/soc.sv, the core and its devices)
// over its memory (rtl/mem/memsys.sv: the boot ROM, and RAM through the
// cache to the memory port m_*), starting at the boot ROM. The board top
// (rtl/fpga/nexys_a7.sv) puts the DRAM controller behind m_*, the UART's
// serializer on uart_*, and a timebase on mtime_tick; the testbench's
// "system" model serves m_* from its memory, and checks the core through
// RVFI and the debug ports, which pass through as in rtl/soc.sv.
module system #(
    parameter int    AW = 27,
    parameter string ROM_HEX = "bootrom.hex"
) (
    input  logic        clk,
    input  logic        rst,

    output logic          m_req_valid,
    input  logic          m_req_ready,
    output logic          m_req_we,
    output logic [AW-4:0] m_req_addr,
    output logic [63:0]   m_req_wdata,
    output logic [7:0]    m_req_mask,
    input  logic          m_rsp_valid,
    input  logic [63:0]   m_rsp_rdata,

    input  logic        mtime_tick,
    output logic [63:0] mtime,
    output logic        sleeping,

    output logic        uart_tx_valid,
    output logic [7:0]  uart_tx_data,
    input  logic        uart_tx_ready,
    input  logic        uart_tx_busy,
    input  logic        uart_rx_valid,
    input  logic [7:0]  uart_rx_data,
    output logic        uart_rx_full,
    output logic [15:0] uart_divisor,

    output logic        spi_sck,
    output logic        spi_mosi,
    input  logic        spi_miso,
    output logic        spi_cs_n,

    input  logic        eth_clk,
    input  logic        eth_rst,
    input  logic        eth_crsdv,
    input  logic [1:0]  eth_rxd,
    input  logic        eth_rxerr,
    output logic        eth_txen,
    output logic [1:0]  eth_txd,

    output logic        finisher_valid,
    output logic [31:0] finisher_value,

    output logic        io_valid,
    output logic [63:0] io_addr,
    output logic [3:0]  io_size,
    output logic        io_we,
    output logic [63:0] io_wdata,
    output logic [63:0] io_rdata,
    output logic        io_err,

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
    output logic        rvfi_frd_we,
    output logic [4:0]  rvfi_frd_addr,
    output logic [63:0] rvfi_frd_wdata,
    output logic [63:0] rvfi_mem_addr,
    output logic [63:0] rvfi_mem_paddr,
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
    logic        imem_req_valid, imem_req_ready, imem_rsp_valid, imem_rsp_err;
    logic [63:0] imem_req_addr;
    logic [31:0] imem_rsp_rdata;
    logic        dmem_req_valid, dmem_req_ready, dmem_req_we, dmem_rsp_valid, dmem_rsp_err;
    logic [63:0] dmem_req_addr, dmem_req_wdata, dmem_rsp_rdata;
    logic [3:0]  dmem_req_size;

    soc u_soc (
        .clk, .rst, .boot_addr(64'h1000), .ram_top(64'h8000_0000 + (64'd1 << AW)), .arch_sig(1'b0),
        .imem_req_valid, .imem_req_ready, .imem_req_addr,
        .imem_rsp_valid, .imem_rsp_rdata, .imem_rsp_err,
        .dmem_req_valid, .dmem_req_ready, .dmem_req_addr, .dmem_req_size,
        .dmem_req_we, .dmem_req_wdata, .dmem_rsp_valid, .dmem_rsp_rdata, .dmem_rsp_err,
        .mtime_tick, .mtime, .sleeping,
        .uart_tx_valid, .uart_tx_data, .uart_tx_ready, .uart_tx_busy,
        .uart_rx_valid, .uart_rx_data, .uart_rx_full, .uart_divisor,
        .spi_sck, .spi_mosi, .spi_miso, .spi_cs_n,
        .eth_clk, .eth_rst, .eth_crsdv, .eth_rxd, .eth_rxerr, .eth_txen, .eth_txd,
        .finisher_valid, .finisher_value,
        .io_valid, .io_addr, .io_size, .io_we, .io_wdata, .io_rdata, .io_err,
        .rvfi_valid, .rvfi_order, .rvfi_insn, .rvfi_trap, .rvfi_intr, .rvfi_cause, .rvfi_tval, .rvfi_mode, .rvfi_virt, .rvfi_pc_rdata, .rvfi_pc_wdata, .rvfi_rd_addr, .rvfi_rd_wdata, .rvfi_frd_we, .rvfi_frd_addr, .rvfi_frd_wdata, .rvfi_mem_addr, .rvfi_mem_paddr, .rvfi_mem_size, .rvfi_mem_load, .rvfi_mem_store, .rvfi_mem_rdata, .rvfi_mem_wdata, .rvfi_irq, .rvfi_csr_we, .rvfi_csr_addr, .rvfi_csr_wdata, .rvfi_vst_valid, .rvfi_vst_addr, .rvfi_vst_size, .rvfi_vst_wdata, .dbg_v_addr, .dbg_v_data, .dbg_x_addr, .dbg_x_data, .dbg_f_addr, .dbg_f_data, .dbg_csr_addr, .dbg_csr_data, .dbg_csr_exists, .dbg_priv, .dbg_virt
    );

    memsys #(.AW(AW), .ROM_HEX(ROM_HEX)) u_mem (
        .clk, .rst,
        .imem_req_valid, .imem_req_ready, .imem_req_addr,
        .imem_rsp_valid, .imem_rsp_rdata, .imem_rsp_err,
        .dmem_req_valid, .dmem_req_ready, .dmem_req_addr, .dmem_req_size,
        .dmem_req_we, .dmem_req_wdata, .dmem_rsp_valid, .dmem_rsp_rdata, .dmem_rsp_err,
        .m_req_valid, .m_req_ready, .m_req_we, .m_req_addr, .m_req_wdata, .m_req_mask,
        .m_rsp_valid, .m_rsp_rdata
    );
endmodule
