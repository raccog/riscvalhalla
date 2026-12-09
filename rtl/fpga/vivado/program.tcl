# Loads nexys_a7.bit into the Nexys A7's FPGA over its USB JTAG, from the
# directory `make fpga-nexys` stages (obj_dir/fpga/nexys_a7):
#
#   cd obj_dir/fpga/nexys_a7 && vivado -mode batch -nojournal -nolog -source program.tcl
#
# Programming resets the whole board (as CPU_RESET does): LiteDRAM
# calibrates again (LED 0), then the core waits in the boot ROM for
# tools/fpga-load.py. Nothing else may hold the board's JTAG meanwhile.
open_hw_manager
connect_hw_server
open_hw_target
set dev [lindex [get_hw_devices xc7a100t*] 0]
current_hw_device $dev
set_property PROGRAM.FILE nexys_a7.bit $dev
program_hw_devices $dev
close_hw_target
