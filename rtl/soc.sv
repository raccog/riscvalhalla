// The hart with its platform devices: rtl/core.sv, and the CLINT, PLIC and
// 16550 UART (rtl/clint.sv, rtl/plic.sv, rtl/uart.sv) at the addresses of
// src/platform.h (QEMU's virt board), the UART on PLIC source 10, and the
// SiFive test finisher, which only reports what was written to it. The
// devices sit on the core's data bus; everything else on it, and the whole
// instruction bus, goes out on imem_* and dmem_* to memory -- the
// testbench's, or the board's (rtl/fpga). Those keep the contract at the top
// of rtl/core.sv, which this module passes through along with RVFI and the
// debug ports.
//
// Outside it needs only:
//   mtime_tick  one mtime count per cycle it is high (see rtl/clint.sv for
//               why the testbench drives it from steps and the board from
//               a divided clock)
//   uart_*      the UART's bytes (rtl/uart.sv)
//   finisher_*  a pulse for each finisher request: a write of at least 4
//               bytes at its offset 0 whose low half is 0x3333 (fail, code
//               in the upper half), 0x5555 (pass, poweroff) or 0x7777
//               (reset). The testbench ends the run; a board halts or resets.
//   io_*        a record of each device access as it is answered: what the
//               testbench hands Spike for the step, since Spike has no
//               devices of its own. A board leaves it open.
//   arch_sig    high while running an arch test: sail's Simple Interrupt
//               Generator then takes the PLIC's first 32 bytes (see below).
//               A board ties it low, and the generator goes away.
//
// The self-test builds this around its stand-in core with CORE_MODULE.
`ifndef CORE_MODULE
`define CORE_MODULE core
`endif

module soc (
    input  logic        clk,
    input  logic        rst,
    input  logic [63:0] boot_addr,
    input  logic [63:0] ram_top,
    input  logic        arch_sig,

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
    localparam int UART_IRQ = 10;
    localparam int SPI_IRQ  = 11;
    localparam int ETH_IRQ  = 12;

    logic        c_req_valid, c_req_ready, c_req_we, c_rsp_valid, c_rsp_err;
    logic [63:0] c_req_addr, c_req_wdata, c_rsp_rdata;
    logic [3:0]  c_req_size;
    logic        irq_mei, irq_mti, irq_msi, irq_sei;
    logic        plic_mei, plic_sei;

    `CORE_MODULE u_core (
        .clk, .rst, .boot_addr, .ram_top,
        .imem_req_valid, .imem_req_ready, .imem_req_addr,
        .imem_rsp_valid, .imem_rsp_rdata, .imem_rsp_err,
        .dmem_req_valid(c_req_valid), .dmem_req_ready(c_req_ready),
        .dmem_req_addr(c_req_addr), .dmem_req_size(c_req_size),
        .dmem_req_we(c_req_we), .dmem_req_wdata(c_req_wdata),
        .dmem_rsp_valid(c_rsp_valid), .dmem_rsp_rdata(c_rsp_rdata), .dmem_rsp_err(c_rsp_err),
        .irq_mei, .irq_mti, .irq_msi, .irq_sei, .mtime, .sleeping,
        .rvfi_valid, .rvfi_order, .rvfi_insn, .rvfi_trap, .rvfi_intr, .rvfi_cause,
        .rvfi_tval, .rvfi_mode, .rvfi_virt, .rvfi_pc_rdata, .rvfi_pc_wdata, .rvfi_rd_addr,
        .rvfi_rd_wdata, .rvfi_frd_we, .rvfi_frd_addr, .rvfi_frd_wdata, .rvfi_mem_addr,
        .rvfi_mem_paddr, .rvfi_mem_size, .rvfi_mem_load, .rvfi_mem_store,
        .rvfi_mem_rdata, .rvfi_mem_wdata, .rvfi_irq, .rvfi_csr_we, .rvfi_csr_addr,
        .rvfi_csr_wdata, .rvfi_vst_valid, .rvfi_vst_addr, .rvfi_vst_size, .rvfi_vst_wdata,
        .dbg_v_addr, .dbg_v_data,
        .dbg_x_addr, .dbg_x_data, .dbg_f_addr, .dbg_f_data, .dbg_csr_addr,
        .dbg_csr_data, .dbg_csr_exists, .dbg_priv, .dbg_virt
    );

    // Which device, if any, the data request is for.
    wire hit_clint = c_req_addr[63:16] == 48'h0200;
    // sail's Simple Interrupt Generator sits where the PLIC does, at
    // 0xC000000 (sail.json's simple_interrupt_generator); in an arch test it
    // answers there instead, the PLIC (with no source wired to it there)
    // keeping the rest.
    wire hit_sig   = arch_sig && c_req_addr[63:5] == 59'(64'hC000000 >> 5);
    wire hit_plic  = c_req_addr[63:26] == 38'h3 && !hit_sig;
    wire hit_uart  = c_req_addr[63:8]  == 56'h10_0000;
    wire hit_spi   = c_req_addr[63:12] == 52'h1_0040;
    wire hit_eth   = c_req_addr[63:14] == 50'h4014;
    wire hit_fin   = c_req_addr[63:12] == 52'h100;
    wire hit_dev   = hit_clint || hit_sig || hit_plic || hit_uart || hit_spi || hit_eth || hit_fin;

    // Responses come back in request order: a device answers in the next
    // cycle, memory whenever it likes. So a device request waits until no
    // memory request is outstanding, and a memory request until no device
    // answer is due.
    logic [1:0] ext_pending;
    logic       dev_pending;
    wire dev_take = c_req_valid && hit_dev && ext_pending == 0;
    assign dmem_req_valid = c_req_valid && !hit_dev && !dev_pending;
    assign dmem_req_addr  = c_req_addr;
    assign dmem_req_size  = c_req_size;
    assign dmem_req_we    = c_req_we;
    assign dmem_req_wdata = c_req_wdata;
    assign c_req_ready = hit_dev ? ext_pending == 0 : dmem_req_ready && !dev_pending;
    wire ext_take = dmem_req_valid && dmem_req_ready;

    always_ff @(posedge clk) begin
        if (rst) begin
            ext_pending <= '0;
            dev_pending <= 1'b0;
        end else begin
            ext_pending <= ext_pending + 2'(ext_take) - 2'(dmem_rsp_valid);
            dev_pending <= dev_take;
        end
    end

    logic        clint_rv, plic_rv, plic_err, uart_rv, uart_err, uart_irq;
    logic        spi_rv, spi_err, spi_irq;
    logic        eth_rv, eth_err, eth_irq;
    logic [63:0] clint_rd, plic_rd, uart_rd, spi_rd, eth_rd;

    clint u_clint (
        .clk, .rst, .tick(mtime_tick),
        .req_valid(dev_take && hit_clint), .req_addr(c_req_addr[15:0]), .req_size(c_req_size),
        .req_we(c_req_we), .req_wdata(c_req_wdata),
        .rsp_valid(clint_rv), .rsp_rdata(clint_rd),
        .mtime, .irq_mti, .irq_msi
    );

    plic #(.NSRC(32)) u_plic (
        .clk, .rst, .src((32'(uart_irq) << UART_IRQ) | (32'(spi_irq) << SPI_IRQ) | (32'(eth_irq) << ETH_IRQ)),
        .req_valid(dev_take && hit_plic), .req_addr(c_req_addr[25:0]), .req_size(c_req_size),
        .req_we(c_req_we), .req_wdata(c_req_wdata[31:0]),
        .rsp_valid(plic_rv), .rsp_rdata(plic_rd), .rsp_err(plic_err),
        .irq_mei(plic_mei), .irq_sei(plic_sei)
    );

    // The Simple Interrupt Generator (sail's doc/SimpleInterruptGenerator.md,
    // v1.1), as tests/simulate.cpp has it for the interpreter: the arch tests'
    // RVMODEL_SET/CLR_{MEXT,SEXT}_INT write its `platform` word (offset 4),
    // bit 31 set or clear and a mask of SSI (1), MSI (3), SEI (9) and MEI
    // (11); any other bit is an error. MEI and SEI are levels, ORed into the
    // PLIC's lines. SSI and MSI land on mip once in the interpreter; the core
    // has no input for that (the CLINT owns MSIP, and the model header raises
    // MSI there), and no arch test raises SSI here, so those writes are taken
    // and do nothing. `guest` (offset 8) names an hgeip bit, and with GEILEN 0
    // there is none: always an error. Offset 0 reads the version. Only
    // aligned words.
    logic       sig_rv, sig_err, sig_mei, sig_sei;
    logic [63:0] sig_rd;
    wire [4:0]  sig_off = c_req_addr[4:0];
    wire [31:0] sig_word = c_req_wdata[31:0];
    always_ff @(posedge clk) begin
        sig_rv <= dev_take && hit_sig && !rst;
        if (rst || !arch_sig) begin
            sig_mei <= 1'b0;
            sig_sei <= 1'b0;
        end else if (dev_take && hit_sig) begin
            sig_err <= c_req_size != 4'd4 || sig_off >= 5'd12 || sig_off[1:0] != 2'd0
                    || (c_req_we && (sig_off == 5'd8 || (sig_off == 5'd4 && (sig_word & ~32'h8000_0a0a) != 0)));
            sig_rd  <= sig_off == 5'd0 ? 64'h0001_0001 : 64'd0;
            if (c_req_we && c_req_size == 4'd4 && sig_off == 5'd4 && (sig_word & ~32'h8000_0a0a) == 0) begin
                if (sig_word[11]) sig_mei <= sig_word[31];
                if (sig_word[9])  sig_sei <= sig_word[31];
            end
        end
    end
    assign irq_mei = plic_mei || sig_mei;
    assign irq_sei = plic_sei || sig_sei;

    uart u_uart (
        .clk, .rst,
        .req_valid(dev_take && hit_uart), .req_addr(c_req_addr[7:0]), .req_size(c_req_size),
        .req_we(c_req_we), .req_wdata(c_req_wdata[7:0]),
        .rsp_valid(uart_rv), .rsp_rdata(uart_rd), .rsp_err(uart_err),
        .tx_valid(uart_tx_valid), .tx_data(uart_tx_data), .tx_ready(uart_tx_ready),
        .tx_busy(uart_tx_busy), .rx_valid(uart_rx_valid), .rx_data(uart_rx_data),
        .rx_full(uart_rx_full), .divisor(uart_divisor), .irq(uart_irq)
    );

    spi u_spi (
        .clk, .rst,
        .req_valid(dev_take && hit_spi), .req_addr(c_req_addr[11:0]), .req_size(c_req_size),
        .req_we(c_req_we), .req_wdata(c_req_wdata[31:0]),
        .rsp_valid(spi_rv), .rsp_rdata(spi_rd), .rsp_err(spi_err),
        .spi_sck, .spi_mosi, .spi_miso, .spi_cs_n, .irq(spi_irq)
    );

    eth u_eth (
        .clk, .rst,
        .req_valid(dev_take && hit_eth), .req_addr(c_req_addr[13:0]), .req_size(c_req_size),
        .req_we(c_req_we), .req_wdata(c_req_wdata),
        .rsp_valid(eth_rv), .rsp_rdata(eth_rd), .rsp_err(eth_err),
        .irq(eth_irq),
        .eth_clk, .eth_rst, .eth_crsdv, .eth_rxd, .eth_rxerr, .eth_txen, .eth_txd
    );

    // The finisher reads zero and takes any write, as QEMU's sifive_test
    // and the interpreter's do; only the codes above at offset 0 count.
    logic fin_rv;
    wire  [15:0] fin_code = c_req_wdata[15:0];
    always_ff @(posedge clk) begin
        fin_rv <= dev_take && hit_fin && !rst;
        finisher_valid <= dev_take && hit_fin && c_req_we && !rst && c_req_addr[11:0] == '0
                       && c_req_size >= 4'd4
                       && (fin_code == 16'h3333 || fin_code == 16'h5555 || fin_code == 16'h7777);
        finisher_value <= c_req_wdata[31:0];
    end

    wire dev_rv = clint_rv || sig_rv || plic_rv || uart_rv || spi_rv || eth_rv || fin_rv;
    wire [63:0] dev_rd = clint_rv ? clint_rd : sig_rv ? sig_rd : plic_rv ? plic_rd : uart_rv ? uart_rd
                       : spi_rv ? spi_rd : eth_rv ? eth_rd : '0;
    wire dev_err = (sig_rv && sig_err) || (plic_rv && plic_err) || (uart_rv && uart_err) || (spi_rv && spi_err) || (eth_rv && eth_err);
    assign c_rsp_valid = dmem_rsp_valid || dev_rv;
    assign c_rsp_rdata = dev_rv ? dev_rd : dmem_rsp_rdata;
    assign c_rsp_err   = dev_rv ? dev_err : dmem_rsp_err;

    // The record of the device access being answered: the request as it was
    // taken, beside the device's answer.
    always_ff @(posedge clk)
        if (dev_take) begin
            io_addr  <= c_req_addr;
            io_size  <= c_req_size;
            io_we    <= c_req_we;
            io_wdata <= c_req_wdata;
        end
    assign io_valid = dev_rv;
    assign io_rdata = dev_rd;
    assign io_err   = dev_err;
endmodule
