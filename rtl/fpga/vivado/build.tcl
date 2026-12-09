# Builds the Nexys A7-100T bitstream (rtl/fpga/nexys_a7.sv) in Vivado's
# non-project mode. Run it in the directory `make fpga-nexys` stages
# (obj_dir/fpga/nexys_a7: every source, the boot ROM and LiteDRAM's BIOS
# beside it, so $readmemh finds them), on any machine with Vivado (WebPACK
# covers the part):
#
#   cd obj_dir/fpga/nexys_a7 && vivado -mode batch -source build.tcl
#
# Writes nexys_a7.bit (load it with Vivado's hardware manager or
# openFPGALoader -b nexys_a7_100 nexys_a7.bit), nexys_a7.bin for the
# configuration flash, and reports: utilization.rpt, timing.rpt (check WNS
# is not negative) and clocks.rpt.
set part xc7a100tcsg324-1
# Vivado uses 8 threads unless told otherwise; placement, routing and
# phys_opt scale (modestly) to its limit of 32. Synthesis is mostly serial.
set_param general.maxThreads 32

set f [open files.f]
foreach src [split [string trim [read $f]] "\n"] {
    if {[string match *.sv $src]} { read_verilog -sv $src } else { read_verilog $src }
}
close $f
read_xdc nexys_a7.xdc

synth_design -top nexys_a7 -part $part -flatten_hierarchy rebuilt
opt_design
place_design -directive Explore
phys_opt_design -directive AggressiveExplore
route_design -directive Explore
phys_opt_design -directive AggressiveExplore

report_utilization -hierarchical -file utilization.rpt
report_timing_summary -max_paths 20 -file timing.rpt
report_clocks -file clocks.rpt
write_checkpoint -force routed.dcp
write_bitstream -force nexys_a7.bit
write_cfgmem -force -format bin -interface SPIx4 -size 16 -loadbit "up 0x0 nexys_a7.bit" nexys_a7.bin
