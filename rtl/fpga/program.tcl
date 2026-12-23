# Loads the bitstream named by the argument into the board over its USB cable. The
# board forgets it when it loses power.
open_hw_manager
connect_hw_server
open_hw_target
set device [lindex [get_hw_devices xc7a100t*] 0]
current_hw_device $device
set_property PROGRAM.FILE [lindex $argv 0] $device
program_hw_devices $device
close_hw_target
