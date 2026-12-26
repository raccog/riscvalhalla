# Pins and timing of nexys_a7.sv on the Nexys A7-100T.
set_property -dict {PACKAGE_PIN E3 IOSTANDARD LVCMOS33} [get_ports clk100]
set_property -dict {PACKAGE_PIN C12 IOSTANDARD LVCMOS33} [get_ports cpu_resetn]
set_property -dict {PACKAGE_PIN C4 IOSTANDARD LVCMOS33} [get_ports uart_txd_in]
set_property -dict {PACKAGE_PIN D4 IOSTANDARD LVCMOS33} [get_ports uart_rxd_out]
set_property -dict {PACKAGE_PIN H17 IOSTANDARD LVCMOS33} [get_ports {led[0]}]
set_property -dict {PACKAGE_PIN K15 IOSTANDARD LVCMOS33} [get_ports {led[1]}]
set_property -dict {PACKAGE_PIN J13 IOSTANDARD LVCMOS33} [get_ports {led[2]}]
set_property -dict {PACKAGE_PIN N14 IOSTANDARD LVCMOS33} [get_ports {led[3]}]
set_property -dict {PACKAGE_PIN R18 IOSTANDARD LVCMOS33} [get_ports {led[4]}]
set_property -dict {PACKAGE_PIN V17 IOSTANDARD LVCMOS33} [get_ports {led[5]}]
set_property -dict {PACKAGE_PIN U17 IOSTANDARD LVCMOS33} [get_ports {led[6]}]

# The microSD slot. The pull-ups keep the lines of an absent card high.
set_property -dict {PACKAGE_PIN E2 IOSTANDARD LVCMOS33} [get_ports sd_reset]
set_property -dict {PACKAGE_PIN B1 IOSTANDARD LVCMOS33 SLEW FAST} [get_ports sd_sck]
set_property -dict {PACKAGE_PIN C1 IOSTANDARD LVCMOS33 SLEW FAST} [get_ports sd_cmd]
set_property -dict {PACKAGE_PIN C2 IOSTANDARD LVCMOS33 PULLUP TRUE} [get_ports {sd_dat[0]}]
set_property -dict {PACKAGE_PIN E1 IOSTANDARD LVCMOS33 PULLUP TRUE} [get_ports {sd_dat[1]}]
set_property -dict {PACKAGE_PIN F1 IOSTANDARD LVCMOS33 PULLUP TRUE} [get_ports {sd_dat[2]}]
set_property -dict {PACKAGE_PIN D2 IOSTANDARD LVCMOS33 SLEW FAST} [get_ports sd_dat3]

# The Ethernet PHY.
set_property -dict {PACKAGE_PIN B3 IOSTANDARD LVCMOS33} [get_ports eth_rstn]
set_property -dict {PACKAGE_PIN D5 IOSTANDARD LVCMOS33 SLEW FAST} [get_ports eth_refclk]
set_property -dict {PACKAGE_PIN C9 IOSTANDARD LVCMOS33} [get_ports eth_mdc]
set_property -dict {PACKAGE_PIN A9 IOSTANDARD LVCMOS33 PULLUP TRUE} [get_ports eth_mdio]
set_property -dict {PACKAGE_PIN B9 IOSTANDARD LVCMOS33 SLEW FAST} [get_ports eth_txen]
set_property -dict {PACKAGE_PIN A10 IOSTANDARD LVCMOS33 SLEW FAST} [get_ports {eth_txd[0]}]
set_property -dict {PACKAGE_PIN A8 IOSTANDARD LVCMOS33 SLEW FAST} [get_ports {eth_txd[1]}]
set_property -dict {PACKAGE_PIN D9 IOSTANDARD LVCMOS33} [get_ports eth_crsdv]
set_property -dict {PACKAGE_PIN C11 IOSTANDARD LVCMOS33} [get_ports {eth_rxd[0]}]
set_property -dict {PACKAGE_PIN D10 IOSTANDARD LVCMOS33} [get_ports {eth_rxd[1]}]
set_property -dict {PACKAGE_PIN C10 IOSTANDARD LVCMOS33} [get_ports eth_rxerr]

# The DDR2 uses some of bank 34's VREF pins for signals, so the reference is internal.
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
set_property BITSTREAM.GENERAL.COMPRESS TRUE [current_design]

# Vivado derives the core's clock and LiteDRAM's from this.
create_clock -name clk100 -period 10.0 [get_ports clk100]

# Nothing times these. The inputs go through synchronizers.
set_false_path -from [get_ports {cpu_resetn uart_txd_in}]
set_false_path -to [get_ports {uart_rxd_out led[*]}]
set_false_path -to [get_pins {reset_sync_q_reg[*]/PRE}]

# The card's clock is made by a register beside those of its data, all of them in the
# pins, so what matters is the same from build to build: at 24 MHz a bit has 41.7 ns to
# go out as a clock and come back as data, of which a card may take 14.
set_false_path -to [get_ports {sd_reset sd_sck sd_cmd sd_dat3}]
set_false_path -from [get_ports {sd_dat[*]}]

# RMII, against the clock as it arrives at the PHY, which wants data from 4 ns before its
# edge to 1.5 ns after, and changes its own 3 to 14 ns after. A nanosecond is for the
# board.
create_generated_clock -name eth_refclk -source [get_pins eth_refclk_oddr/C] -divide_by 1 [get_ports eth_refclk]
set_output_delay -clock eth_refclk -max 5.0 [get_ports {eth_txen eth_txd[*]}]
set_output_delay -clock eth_refclk -min -2.5 [get_ports {eth_txen eth_txd[*]}]
set_input_delay -clock eth_refclk -max 15.0 [get_ports {eth_crsdv eth_rxd[*] eth_rxerr}]
set_input_delay -clock eth_refclk -min 3.0 [get_ports {eth_crsdv eth_rxd[*] eth_rxerr}]
# That clock comes 16.5 ns after ours and takes a while to get out, so what it brings is for
# the edge after next.
set_multicycle_path -setup 2 -from [get_clocks eth_refclk] -to [get_clocks -of_objects [get_pins mmcm/CLKOUT1]]
# Its registers are slow: MDC has 416 ns.
set_false_path -to [get_ports {eth_rstn eth_mdc eth_mdio}]
set_false_path -from [get_ports eth_mdio]

# These clocks are taken as unrelated: what crosses goes through synchronizers or waits
# for them (afifo.sv). But Gray code only works if its bits arrive within a cycle.
set core_clk [get_clocks -of_objects [get_pins mmcm/CLKOUT0]]
set dram_clk [get_clocks -of_objects [get_nets dram_clk]]
set_max_delay -datapath_only 13.0 -from $core_clk -to $dram_clk
set_max_delay -datapath_only 13.0 -from $dram_clk -to $core_clk
set eth_clk [get_clocks -of_objects [get_pins mmcm/CLKOUT1]]
set_max_delay -datapath_only 13.0 -from $core_clk -to $eth_clk
set_max_delay -datapath_only 13.0 -from $eth_clk -to $core_clk

# The debugger's JTAG clock, at most 30 MHz. What crosses to the core's is held still until
# a synchronizer has said that it is there (debug_transport.sv).
create_clock -name jtag_tck -period 33.0 [get_pins bscan_dtmcs/TCK]
set_max_delay -datapath_only 15.0 -from [get_clocks jtag_tck] -to $core_clk
set_max_delay -datapath_only 15.0 -from $core_clk -to [get_clocks jtag_tck]

# LiteDRAM's reset synchronizers, as its generator has them, and the start of the
# chain that its PLL's reset goes through.
set_false_path -quiet -through [get_nets -hierarchical -filter {mr_ff == TRUE}]
set_false_path -quiet -to [get_pins -filter {REF_PIN_NAME == PRE} -of_objects [get_cells -hierarchical -filter {ars_ff1 == TRUE || ars_ff2 == TRUE}]]
set_max_delay 2 -quiet -from [get_pins -filter {REF_PIN_NAME == C} -of_objects [get_cells -hierarchical -filter {ars_ff1 == TRUE}]] -to [get_pins -filter {REF_PIN_NAME == D} -of_objects [get_cells -hierarchical -filter {ars_ff2 == TRUE}]]
set_false_path -to [get_pins litedram/FDCE/D]

# The ring oscillators (rings.sv) are loops, which is an error for all other logic. What they
# drive is in no clock, and goes to synchronizers. Each of these has to find something: Vivado
# only warns if one does not, so look for that in its log. Not tried yet.
set_property ALLOW_COMBINATORIAL_LOOPS TRUE [get_nets {ring_oscillators/g_ring[*].ring/stage[*]}]
set_disable_timing -from I0 -to O [get_cells {ring_oscillators/g_ring[*].ring/gate}]
set_false_path -to [get_pins {soc/peripherals/entropy/meta_q_reg[*]/D}]
