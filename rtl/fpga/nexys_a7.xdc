# Pins and timing for rtl/fpga/nexys_a7.sv on the Nexys A7-100T. The pins
# are Digilent's (the same as litex-boards' digilent_nexys4ddr): the 100 MHz
# oscillator, CPU_RESET, the USB-UART, the LEDs and the DDR2 (bank 34,
# SSTL18_II, with the inputs' split termination).
set_property -dict {PACKAGE_PIN E3 IOSTANDARD LVCMOS33} [get_ports {clk100}]
set_property -dict {PACKAGE_PIN C12 IOSTANDARD LVCMOS33} [get_ports {cpu_resetn}]
set_property -dict {PACKAGE_PIN C4 IOSTANDARD LVCMOS33} [get_ports {uart_txd_in}]
set_property -dict {PACKAGE_PIN D4 IOSTANDARD LVCMOS33} [get_ports {uart_rxd_out}]
set_property -dict {PACKAGE_PIN H17 IOSTANDARD LVCMOS33} [get_ports {led[0]}]
set_property -dict {PACKAGE_PIN K15 IOSTANDARD LVCMOS33} [get_ports {led[1]}]
set_property -dict {PACKAGE_PIN J13 IOSTANDARD LVCMOS33} [get_ports {led[2]}]
set_property -dict {PACKAGE_PIN N14 IOSTANDARD LVCMOS33} [get_ports {led[3]}]
set_property -dict {PACKAGE_PIN R18 IOSTANDARD LVCMOS33} [get_ports {led[4]}]
set_property -dict {PACKAGE_PIN V17 IOSTANDARD LVCMOS33} [get_ports {led[5]}]
set_property -dict {PACKAGE_PIN U17 IOSTANDARD LVCMOS33} [get_ports {led[6]}]
set_property -dict {PACKAGE_PIN U16 IOSTANDARD LVCMOS33} [get_ports {led[7]}]
set_property -dict {PACKAGE_PIN V16 IOSTANDARD LVCMOS33} [get_ports {led[8]}]
set_property -dict {PACKAGE_PIN T15 IOSTANDARD LVCMOS33} [get_ports {led[9]}]
set_property -dict {PACKAGE_PIN U14 IOSTANDARD LVCMOS33} [get_ports {led[10]}]
set_property -dict {PACKAGE_PIN T16 IOSTANDARD LVCMOS33} [get_ports {led[11]}]
set_property -dict {PACKAGE_PIN V15 IOSTANDARD LVCMOS33} [get_ports {led[12]}]
set_property -dict {PACKAGE_PIN V14 IOSTANDARD LVCMOS33} [get_ports {led[13]}]
set_property -dict {PACKAGE_PIN V12 IOSTANDARD LVCMOS33} [get_ports {led[14]}]
set_property -dict {PACKAGE_PIN V11 IOSTANDARD LVCMOS33} [get_ports {led[15]}]
# microSD connector (SPI mode): sd_reset is active-low power enable.
set_property -dict {PACKAGE_PIN E2 IOSTANDARD LVCMOS33} [get_ports {sd_reset}]
set_property -dict {PACKAGE_PIN A1 IOSTANDARD LVCMOS33 PULLUP true} [get_ports {sd_cd}]
set_property -dict {PACKAGE_PIN B1 IOSTANDARD LVCMOS33} [get_ports {sd_sck}]
set_property -dict {PACKAGE_PIN C1 IOSTANDARD LVCMOS33} [get_ports {sd_cmd}]
set_property -dict {PACKAGE_PIN C2 IOSTANDARD LVCMOS33 PULLUP true} [get_ports {sd_dat0}]
set_property -dict {PACKAGE_PIN E1 IOSTANDARD LVCMOS33} [get_ports {sd_dat1}]
set_property -dict {PACKAGE_PIN F1 IOSTANDARD LVCMOS33} [get_ports {sd_dat2}]
set_property -dict {PACKAGE_PIN D2 IOSTANDARD LVCMOS33} [get_ports {sd_dat3}]
# SMSC LAN8720A RMII Ethernet PHY (50 MHz REF_CLK driven +45 deg from MMCM).
set_property -dict {PACKAGE_PIN C9 IOSTANDARD LVCMOS33} [get_ports {eth_mdc}]
set_property -dict {PACKAGE_PIN B3 IOSTANDARD LVCMOS33} [get_ports {eth_rstn}]
set_property -dict {PACKAGE_PIN D9 IOSTANDARD LVCMOS33} [get_ports {eth_crsdv}]
set_property -dict {PACKAGE_PIN C10 IOSTANDARD LVCMOS33} [get_ports {eth_rxerr}]
set_property -dict {PACKAGE_PIN C11 IOSTANDARD LVCMOS33} [get_ports {eth_rxd[0]}]
set_property -dict {PACKAGE_PIN D10 IOSTANDARD LVCMOS33} [get_ports {eth_rxd[1]}]
set_property -dict {PACKAGE_PIN B9 IOSTANDARD LVCMOS33} [get_ports {eth_txen}]
set_property -dict {PACKAGE_PIN A10 IOSTANDARD LVCMOS33} [get_ports {eth_txd[0]}]
set_property -dict {PACKAGE_PIN A8 IOSTANDARD LVCMOS33} [get_ports {eth_txd[1]}]
set_property -dict {PACKAGE_PIN D5 IOSTANDARD LVCMOS33} [get_ports {eth_refclk}]
# The board routes DDR2 signals (ddram_dq[7], ddram_clk_n) through bank 34's
# VREF pins, so the bank's SSTL18 reference has to be internal: VCCO/2 = 0.9 V.
set_property INTERNAL_VREF 0.900 [get_iobanks 34]
set_property -dict {PACKAGE_PIN M4 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[0]}]
set_property -dict {PACKAGE_PIN P4 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[1]}]
set_property -dict {PACKAGE_PIN M6 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[2]}]
set_property -dict {PACKAGE_PIN T1 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[3]}]
set_property -dict {PACKAGE_PIN L3 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[4]}]
set_property -dict {PACKAGE_PIN P5 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[5]}]
set_property -dict {PACKAGE_PIN M2 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[6]}]
set_property -dict {PACKAGE_PIN N1 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[7]}]
set_property -dict {PACKAGE_PIN L4 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[8]}]
set_property -dict {PACKAGE_PIN N5 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[9]}]
set_property -dict {PACKAGE_PIN R2 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[10]}]
set_property -dict {PACKAGE_PIN K5 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[11]}]
set_property -dict {PACKAGE_PIN N6 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_a[12]}]
set_property -dict {PACKAGE_PIN P2 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_ba[0]}]
set_property -dict {PACKAGE_PIN P3 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_ba[1]}]
set_property -dict {PACKAGE_PIN R1 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_ba[2]}]
set_property -dict {PACKAGE_PIN N4 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_ras_n}]
set_property -dict {PACKAGE_PIN L1 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_cas_n}]
set_property -dict {PACKAGE_PIN N2 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_we_n}]
set_property -dict {PACKAGE_PIN M1 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_cke}]
set_property -dict {PACKAGE_PIN M3 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_odt}]
set_property -dict {PACKAGE_PIN K6 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_cs_n}]
set_property -dict {PACKAGE_PIN T6 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_dm[0]}]
set_property -dict {PACKAGE_PIN U1 IOSTANDARD SSTL18_II SLEW FAST} [get_ports {ddram_dm[1]}]
set_property -dict {PACKAGE_PIN R7 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[0]}]
set_property -dict {PACKAGE_PIN V6 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[1]}]
set_property -dict {PACKAGE_PIN R8 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[2]}]
set_property -dict {PACKAGE_PIN U7 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[3]}]
set_property -dict {PACKAGE_PIN V7 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[4]}]
set_property -dict {PACKAGE_PIN R6 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[5]}]
set_property -dict {PACKAGE_PIN U6 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[6]}]
set_property -dict {PACKAGE_PIN R5 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[7]}]
set_property -dict {PACKAGE_PIN T5 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[8]}]
set_property -dict {PACKAGE_PIN U3 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[9]}]
set_property -dict {PACKAGE_PIN V5 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[10]}]
set_property -dict {PACKAGE_PIN U4 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[11]}]
set_property -dict {PACKAGE_PIN V4 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[12]}]
set_property -dict {PACKAGE_PIN T4 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[13]}]
set_property -dict {PACKAGE_PIN V1 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[14]}]
set_property -dict {PACKAGE_PIN T3 IOSTANDARD SSTL18_II SLEW FAST IN_TERM UNTUNED_SPLIT_50} [get_ports {ddram_dq[15]}]
set_property -dict {PACKAGE_PIN U9 IOSTANDARD DIFF_SSTL18_II SLEW FAST} [get_ports {ddram_dqs_p[0]}]
set_property -dict {PACKAGE_PIN V9 IOSTANDARD DIFF_SSTL18_II SLEW FAST} [get_ports {ddram_dqs_n[0]}]
set_property -dict {PACKAGE_PIN U2 IOSTANDARD DIFF_SSTL18_II SLEW FAST} [get_ports {ddram_dqs_p[1]}]
set_property -dict {PACKAGE_PIN V2 IOSTANDARD DIFF_SSTL18_II SLEW FAST} [get_ports {ddram_dqs_n[1]}]
set_property -dict {PACKAGE_PIN L6 IOSTANDARD DIFF_SSTL18_II SLEW FAST} [get_ports {ddram_clk_p}]
set_property -dict {PACKAGE_PIN L5 IOSTANDARD DIFF_SSTL18_II SLEW FAST} [get_ports {ddram_clk_n}]

set_property CFGBVS VCCO [current_design]
set_property CONFIG_VOLTAGE 3.3 [current_design]
set_property BITSTREAM.CONFIG.SPI_BUSWIDTH 4 [current_design]
set_property BITSTREAM.GENERAL.COMPRESS TRUE [current_design]

create_clock -name clk100 -period 10.0 [get_ports clk100]

# The core's clock (the MMCM's) and LiteDRAM's (its PLL's) meet only in the
# DRAM bridge's asynchronous FIFOs, whose pointers cross in Gray code
# through ASYNC_REG synchronizers, and in the reset and status
# synchronizers: no timing between the two groups. Vivado derives both
# groups' clocks from clk100.
set_clock_groups -asynchronous \
    -group [get_clocks -of_objects [get_pins u_mmcm/CLKOUT0]] \
    -group [get_clocks -of_objects [get_pins u_mmcm/CLKOUT1]] \
    -group [get_clocks -of_objects [get_pins -hierarchical -filter {NAME =~ u_dram/*PLLE2_ADV*/CLKOUT*}]]

# Inputs and outputs nothing times against.
set_false_path -from [get_ports {cpu_resetn uart_txd_in sd_cd sd_dat0 eth_crsdv eth_rxerr eth_rxd[*]}]
set_false_path -to [get_ports {uart_rxd_out led[*] sd_reset sd_sck sd_cmd sd_dat1 sd_dat2 sd_dat3 eth_rstn eth_mdc eth_txen eth_txd[*]}]

# LiteDRAM's own (from the generator's litedram_core.xdc, whose pin lines are
# placeholders): its reset synchronizers.
set_false_path -quiet -through [get_nets -hierarchical -filter {mr_ff == TRUE}]
set_false_path -quiet -to [get_pins -filter {REF_PIN_NAME == PRE} -of_objects [get_cells -hierarchical -filter {ars_ff1 == TRUE || ars_ff2 == TRUE}]]
set_max_delay 2 -quiet -from [get_pins -filter {REF_PIN_NAME == C} -of_objects [get_cells -hierarchical -filter {ars_ff1 == TRUE}]] -to [get_pins -filter {REF_PIN_NAME == D} -of_objects [get_cells -hierarchical -filter {ars_ff2 == TRUE}]]
# The PLL's RST comes through an eight-flop chain clocked by clk100 (FDCE ..
# FDCE_7) from cpu_resetn and the BIOS's soft reset (the CSR logic around
# litedramcore_reset_storage, in LiteDRAM's sys clock): everything into its
# first flop is an asynchronous crossing.
set_false_path -to [get_pins u_dram/FDCE/D]
