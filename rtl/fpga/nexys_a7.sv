// The top level for Digilent's Nexys A7-100T (xc7a100tcsg324-1): the system
// (rtl/mem/system.sv: the core, its devices, the cache and the boot ROM) at
// 48 MHz, over the board's 128 MiB of DDR2 through LiteDRAM
// (rtl/fpga/litedram, a generated core with its own PLL at 75 MHz), the
// USB-UART, and the LEDs. Pins and timing are in rtl/fpga/nexys_a7.xdc; the
// Vivado build is rtl/fpga/vivado/build.tcl.
//
// Clocks: the 100 MHz oscillator feeds LiteDRAM's PLL and the MMCM here,
// whose 48 MHz is the core's clock. 48 MHz divides evenly into the UART's
// rates (16 x 3 Mbaud for the boot ROM's loader, divisor 26 for 115200)
// and into the 12 MHz timebase (mtime counts every fourth cycle; the board's
// device tree, dts/nexys-a7.dts, says so). The two domains meet only in the
// DRAM bridge's asynchronous FIFOs (rtl/fpga/dram_bridge.sv).
//
// Reset and start: CPU_RESET (the red button) resets everything, LiteDRAM
// included. The core is held in reset until the MMCM locks and LiteDRAM has
// initialized and calibrated the DRAM, which its own small CPU does, talking
// on the UART meanwhile (so its log is the first thing on the console). Then
// the core starts in the boot ROM. The SiFive test finisher's requests
// (rtl/soc.sv) act here: pass (poweroff) or fail halts the core, reset
// restarts it in the boot ROM (DRAM keeps its contents).
//
// LEDs: 0 DRAM ready, 1 DRAM calibration failed, 2 core running, 3 halted by
// poweroff, 4 halted by a failure, 5 a heartbeat from the core's clock;
// 15:8 the last byte the UART sent, or after a failure the low byte of its
// code.
module nexys_a7 #(
    parameter string ROM_HEX = "bootrom.hex"
) (
    input  logic        clk100,
    input  logic        cpu_resetn,
    input  logic        uart_txd_in,    // from the host (C4)
    output logic        uart_rxd_out,   // to the host (D4)
    output logic [15:0] led,

    // microSD slot in SPI mode: sd_reset is active-low power enable (0 = on).
    output logic        sd_reset,       // E2
    input  logic        sd_cd,          // A1
    output logic        sd_sck,         // B1
    output logic        sd_cmd,         // C1 (MOSI)
    input  logic        sd_dat0,        // C2 (MISO)
    output logic        sd_dat1,        // E1 (unused in SPI mode, held high)
    output logic        sd_dat2,        // F1 (unused in SPI mode, held high)
    output logic        sd_dat3,        // D2 (CS_N)

    // SMSC LAN8720A RMII Ethernet PHY (hardware-strapped for 100BASE-TX auto-neg).
    output logic        eth_refclk,     // D5 (50 MHz +45 deg)
    output logic        eth_rstn,       // B3 (active-low PHY reset)
    output logic        eth_mdc,        // C9 (unused, held low)
    input  logic        eth_crsdv,      // D9
    input  logic        eth_rxerr,      // C10
    input  logic [1:0]  eth_rxd,        // C11, D10
    output logic        eth_txen,       // B9
    output logic [1:0]  eth_txd,        // A10, A8

    output logic [12:0] ddram_a,
    output logic [2:0]  ddram_ba,
    output logic        ddram_ras_n,
    output logic        ddram_cas_n,
    output logic        ddram_we_n,
    output logic        ddram_cs_n,
    output logic [1:0]  ddram_dm,
    inout  wire  [15:0] ddram_dq,
    inout  wire  [1:0]  ddram_dqs_p,
    inout  wire  [1:0]  ddram_dqs_n,
    output logic        ddram_clk_p,
    output logic        ddram_clk_n,
    output logic        ddram_cke,
    output logic        ddram_odt
);
    // ---- LiteDRAM ------------------------------------------------------
    logic        dclk, drst, init_done, init_error, dram_locked, dram_uart_tx;
    logic        cmd_valid, cmd_ready, cmd_we, wdata_valid, wdata_ready, rdata_valid, rdata_ready;
    logic [23:0] cmd_addr;
    logic [63:0] wdata_data, rdata_data;
    logic [7:0]  wdata_we;
    logic        ddram_reset_n;     // DDR3's; DDR2 has none

    litedram_core u_dram (
        .clk(clk100), .rst(!cpu_resetn),
        .ddram_a, .ddram_ba, .ddram_cas_n, .ddram_cke, .ddram_clk_n, .ddram_clk_p,
        .ddram_cs_n, .ddram_dm, .ddram_dq, .ddram_dqs_n, .ddram_dqs_p, .ddram_odt,
        .ddram_ras_n, .ddram_reset_n, .ddram_we_n,
        .init_done, .init_error, .pll_locked(dram_locked),
        .uart_rx(1'b1), .uart_tx(dram_uart_tx),
        .user_clk(dclk), .user_rst(drst),
        .user_port_native_0_cmd_addr(cmd_addr), .user_port_native_0_cmd_ready(cmd_ready),
        .user_port_native_0_cmd_valid(cmd_valid), .user_port_native_0_cmd_we(cmd_we),
        .user_port_native_0_rdata_data(rdata_data), .user_port_native_0_rdata_ready(rdata_ready),
        .user_port_native_0_rdata_valid(rdata_valid),
        .user_port_native_0_wdata_data(wdata_data), .user_port_native_0_wdata_ready(wdata_ready),
        .user_port_native_0_wdata_valid(wdata_valid), .user_port_native_0_wdata_we(wdata_we)
    );

    // ---- The core's and Ethernet PHY's clocks ---------------------------
    // VCO 100 MHz * 12 / 1 = 1200 MHz:
    //   CLKOUT0 / 25 = 48.0 MHz (CPU / SoC / UART / SPI)
    //   CLKOUT1 / 24 = 50.0 MHz (internal RMII MAC clock, 0 deg)
    //   CLKOUT2 / 24 = 50.0 MHz +45 deg (external LAN8720A ETH_REFCLK via ODDR)
    logic clk, clk_fb, clk_unbuf, eth_clk, eth_clk_unbuf, eth_refclk_unbuf, eth_refclk_buf, locked;
    MMCME2_BASE #(
        .CLKIN1_PERIOD(10.0), .DIVCLK_DIVIDE(1), .CLKFBOUT_MULT_F(12.0),
        .CLKOUT0_DIVIDE_F(25.0),
        .CLKOUT1_DIVIDE(24), .CLKOUT1_PHASE(0.0),
        .CLKOUT2_DIVIDE(24), .CLKOUT2_PHASE(45.0)
    ) u_mmcm (
        .CLKIN1(clk100), .CLKFBIN(clk_fb), .CLKFBOUT(clk_fb),
        .CLKOUT0(clk_unbuf), .CLKOUT1(eth_clk_unbuf), .CLKOUT2(eth_refclk_unbuf),
        .LOCKED(locked), .RST(!cpu_resetn), .PWRDWN(1'b0),
        .CLKFBOUTB(), .CLKOUT0B(), .CLKOUT1B(), .CLKOUT2B(),
        .CLKOUT3(), .CLKOUT3B(), .CLKOUT4(), .CLKOUT5(), .CLKOUT6()
    );
    BUFG u_bufg     (.I(clk_unbuf),        .O(clk));
    BUFG u_bufg_eth (.I(eth_clk_unbuf),    .O(eth_clk));
    BUFG u_bufg_ref (.I(eth_refclk_unbuf), .O(eth_refclk_buf));
    ODDR #(.DDR_CLK_EDGE("SAME_EDGE")) u_oddr_eth_refclk (
        .Q(eth_refclk), .C(eth_refclk_buf), .CE(1'b1), .D1(1'b1), .D2(1'b0), .R(1'b0), .S(1'b0)
    );

    // ---- Resets --------------------------------------------------------
    // rst_hard: the button, the clock, or DRAM not ready; it also resets the
    // bridge's side of its FIFOs. rst: rst_hard, a halt, or a finisher reset,
    // which holds the system (not the bridge) for 1024 cycles so that a fill
    // the cache had outstanding drains away before it starts again.
    (* ASYNC_REG = "TRUE" *) logic [2:0] ready_sync;
    always_ff @(posedge clk or negedge locked)
        if (!locked) ready_sync <= '0;
        else ready_sync <= {ready_sync[1:0], cpu_resetn && init_done && !init_error};
    wire rst_hard = !ready_sync[2];

    logic        fin_valid, halted_pass, halted_fail;
    logic [31:0] fin_value;
    logic [7:0]  fail_code;
    logic [10:0] soft_count;
    logic        rst;
    always_ff @(posedge clk) begin
        if (rst_hard) begin
            halted_pass <= 1'b0;
            halted_fail <= 1'b0;
            soft_count  <= '0;
        end else if (fin_valid) begin
            case (fin_value[15:0])
                16'h5555: halted_pass <= 1'b1;
                16'h3333: begin
                    halted_fail <= 1'b1;
                    fail_code   <= fin_value[23:16];
                end
                default:  soft_count  <= 11'd1024;      // 0x7777
            endcase
        end else if (soft_count != 0) begin
            soft_count <= soft_count - 11'd1;
        end
        rst <= rst_hard || halted_pass || halted_fail || soft_count != 0;
    end

    // Synchronize system reset into eth_clk and hold LAN8720A nRST low for
    // ~42 ms (2^21 cycles at 50 MHz) once clocks are locked so the PHY resets
    // cleanly with REF_CLK running.
    (* ASYNC_REG = "TRUE" *) logic [2:0] eth_rst_sync;
    logic [20:0] eth_phy_cnt;
    always_ff @(posedge eth_clk or negedge locked) begin
        if (!locked) eth_rst_sync <= 3'b111;
        else         eth_rst_sync <= {eth_rst_sync[1:0], rst};
    end
    wire eth_rst = eth_rst_sync[2];
    always_ff @(posedge eth_clk or negedge locked) begin
        if (!locked)                        eth_phy_cnt <= '0;
        else if (!cpu_resetn)               eth_phy_cnt <= '0;
        else if (eth_phy_cnt != 21'h1fffff) eth_phy_cnt <= eth_phy_cnt + 21'd1;
    end
    assign eth_rstn = (eth_phy_cnt == 21'h1fffff);
    assign eth_mdc  = 1'b0;

    // ---- The system ----------------------------------------------------
    logic        m_req_valid, m_req_ready, m_req_we, m_rsp_valid;
    logic [23:0] m_req_addr;
    logic [63:0] m_req_wdata, m_rsp_rdata;
    logic [7:0]  m_req_mask;
    logic        tx_valid, tx_ready, tx_busy, rx_valid, rx_full, soc_txd;
    logic [7:0]  tx_data, rx_data;
    logic [15:0] divisor;
    logic [1:0]  tick_div;
    always_ff @(posedge clk) tick_div <= rst ? '0 : tick_div + 2'd1;

    system #(.AW(27), .ROM_HEX(ROM_HEX)) u_sys (
        .clk, .rst,
        .m_req_valid, .m_req_ready, .m_req_we, .m_req_addr, .m_req_wdata, .m_req_mask,
        .m_rsp_valid, .m_rsp_rdata,
        .mtime_tick(tick_div == 2'd3), .mtime(), .sleeping(),
        .uart_tx_valid(tx_valid), .uart_tx_data(tx_data), .uart_tx_ready(tx_ready),
        .uart_tx_busy(tx_busy), .uart_rx_valid(rx_valid), .uart_rx_data(rx_data),
        .uart_rx_full(rx_full), .uart_divisor(divisor),
        .spi_sck(sd_sck), .spi_mosi(sd_cmd), .spi_miso(sd_dat0), .spi_cs_n(sd_dat3),
        .eth_clk, .eth_rst, .eth_crsdv, .eth_rxd, .eth_rxerr, .eth_txen, .eth_txd,
        .finisher_valid(fin_valid), .finisher_value(fin_value),
        .io_valid(), .io_addr(), .io_size(), .io_we(), .io_wdata(), .io_rdata(), .io_err(),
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

    dram_bridge #(.AW(24)) u_bridge (
        .clk, .rst(rst_hard),
        .m_req_valid, .m_req_ready, .m_req_we, .m_req_addr, .m_req_wdata, .m_req_mask,
        .m_rsp_valid, .m_rsp_rdata,
        .dclk, .drst, .cmd_valid, .cmd_ready, .cmd_we, .cmd_addr,
        .wdata_valid, .wdata_ready, .wdata_data, .wdata_we,
        .rdata_valid, .rdata_ready, .rdata_data
    );

    uart_phy u_uart (
        .clk, .rst, .divisor,
        .tx_valid, .tx_data, .tx_ready, .tx_busy, .txd(soc_txd),
        .rxd(uart_txd_in), .rx_valid, .rx_data
    );
    // Power the microSD slot once the board leaves hard reset; unused SD data
    // lines stay high in SPI mode.
    assign sd_reset = rst_hard;
    assign sd_dat1  = 1'b1;
    assign sd_dat2  = 1'b1;

    // The receive FIFO's level is the 16550's to judge (an overrun); the
    // line cannot be paused.
    wire unused = rx_full ^ ddram_reset_n ^ dram_locked ^ sd_cd ^ (^fin_value[31:24]);

    // LiteDRAM's log until the DRAM is ready, the system's after. Its UART
    // runs in its own clock: resynchronize before it leaves.
    logic dram_tx_r1, dram_tx_r2;
    always_ff @(posedge clk) begin
        dram_tx_r1   <= dram_uart_tx;
        dram_tx_r2   <= dram_tx_r1;
        uart_rxd_out <= rst_hard ? dram_tx_r2 : soc_txd;
    end

    // ---- LEDs ----------------------------------------------------------
    logic [23:0] beat;
    logic [7:0]  last_tx;
    always_ff @(posedge clk) begin
        beat <= beat + 24'd1;
        if (tx_valid && tx_ready) last_tx <= tx_data;
    end
    assign led = {halted_fail ? fail_code : last_tx, 2'b00, beat[23], halted_fail, halted_pass, !rst, init_error, init_done};
endmodule
