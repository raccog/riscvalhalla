# Builds the Nexys A7-100T bitstream. `make fpga` runs this in target/fpga, which has
# bootrom.hex and the .init files; the arguments are the sources, packages first.
#
# Fails if timing is not met. Leaves nexys_a7.bit, routed.dcp, utilization.rpt and
# timing.rpt.
set here [file dirname [file normalize [info script]]]
set_param general.maxThreads 8

foreach source $argv {
    if {[file extension $source] eq ".sv"} {
        read_verilog -sv $source
    } else {
        read_verilog $source
    }
}
read_xdc $here/nexys_a7.xdc

synth_design -top nexys_a7 -part xc7a100tcsg324-1 -flatten_hierarchy rebuilt
opt_design
place_design -directive Explore
phys_opt_design -directive AggressiveExplore
route_design -directive Explore

write_checkpoint -force routed.dcp
report_utilization -hierarchical -file utilization.rpt
report_timing_summary -max_paths 10 -file timing.rpt
report_methodology -file methodology.rpt
report_cdc -file cdc.rpt

set slack [get_property SLACK [get_timing_paths -setup]]
set hold [get_property SLACK [get_timing_paths -hold]]
puts "slack: setup $slack ns, hold $hold ns"
if {$slack < 0 || $hold < 0} {
    file delete nexys_a7.bit
    error "timing is not met"
}
write_bitstream -force nexys_a7.bit
