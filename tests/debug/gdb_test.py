#!/usr/bin/env python3
"""Tests debugging as it is used: GDB, OpenOCD, and the simulated board's JTAG port.

    tests/debug/gdb_test.py --harts 2 target/soc/sim2/Vsoc target/debug-target.elf
    tests/debug/gdb_test.py --harts 2 board target/debug-target.elf     # the real one

dmi_test.py has the details; this is about whether OpenOCD agrees with the hardware on them.
"""
import argparse
import os
import re
import socket
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
CONFIGS = os.path.join(HERE, "../../tools/openocd")

# GDB's commands, and what has to come out, in this order. `$h` are the harts.
SCRIPT = [
    ("monitor reset halt", None),
    ("maintenance flush register-cache", None),
    ("p/x $pc", r"= 0x1000\b"),
    ("load", r"Loading section \.text"),
    ("compare-sections", r'Section \.text.*: matched'),
    ("monitor riscv.hart0 curstate", r"halted"),
    ("set $pc = _start", None),
    ("set $s2 = 0", None),
    ("p/x ($misa >> 62) & 3", r"= 0x2\b"),
    ("p $mhartid", r"= 0\b"),
    ("break work", r"Breakpoint 1 at"),
    ("continue", r"Breakpoint 1, work"),
    ("p $s2", r"= 1\b"),
    ("stepi", r"addi\s+a0"),
    ("p $a0", r"= 2\b"),
    ("bt 1", r"#0 .*work"),
    ("finish", None),
    ("p $a0", r"= 3\b"),
    ("delete", None),
    ("hbreak amo_here", r"Hardware assisted breakpoint 2"),
    ("continue", r"Breakpoint 2, amo_here"),
    ("x/2gx &watched", r"0x0*1122334455667788\s+0x0*3\b"),
    ("delete", None),
    ("watch *(long *)((char *)&watched + 8)", r"Hardware watchpoint 3"),
    ("continue", r"Old value = 3\s+New value = 5"),
    ("delete", None),
    ("rwatch *(long *)&watched", r"Hardware read watchpoint 4"),
    # OpenOCD does not know an AMO for what set this off, and says only that it stopped.
    ("continue", r"amo_here"),
    ("stepi", None),
    ("continue", r"Hardware read watchpoint 4"),
    ("delete", None),
    ("p $ft0 = 1.5", r"= .*1\.5"),
    ("p $ft0", r"= .*1\.5"),
    ("set *(int *)&buffer = 0x12345678", None),
    ("x/wx &buffer", r"0x12345678"),
    ("x/wx 0x40000000", r"Cannot access memory"),
    ("tbreak user_loop", None),
    ("delete", None),
    ("set $pc = to_user", None),
    ("hbreak *((long)&user_loop - 0x40000000)", r"Hardware assisted breakpoint"),
    ("continue", r"Breakpoint \d+, 0x0*400"),
    ("p $priv", r"= 0\b"),
    ("x/i $pc", r"addi\s+s3,s3,1"),
    ("delete", None),
]
TWO_HARTS = [
    ("info threads", r"riscv\.hart0[\s\S]*riscv\.hart1"),
    ("thread apply all p $mhartid", r"= 1[\s\S]*= 0|= 0[\s\S]*= 1"),
    ("thread apply all set $pc = _start", None),
    ("break work if $mhartid == 1 && $s2 > 2", None),
    ("continue", r"hit Breakpoint|Breakpoint \d+, work"),
    ("p $mhartid", r"= 1\b"),
    ("p ((long *)&counters)[0] > 0", r"= 1\b"),
    ("delete", None),
]


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--harts", type=int, default=1)
    parser.add_argument("--gdb", default="gdb")
    parser.add_argument("--openocd", default="openocd")
    parser.add_argument("sim", help="the simulated board, or `board`")
    parser.add_argument("elf")
    args = parser.parse_args()

    settings, config, sim = f"set HARTS {args.harts}", "nexys_a7.cfg", None
    if args.sim != "board":
        sim = subprocess.Popen([args.sim, "--jtag", "0"], stdin=subprocess.PIPE,
                               stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        port = re.search(rb"port (\d+)", sim.stderr.readline())[1].decode()
        settings, config = f"{settings}; set JTAG_PORT {port}", "sim.cfg"
    gdb_port = free_port()
    log = open("target/openocd.log", "w+")
    openocd = subprocess.Popen(
        [args.openocd, "-c", settings,
         "-c", f"gdb_port {gdb_port}; tcl_port disabled; telnet_port disabled", "-f", os.path.join(CONFIGS, config),
         "-c", "init; halt"], stdout=log, stderr=subprocess.STDOUT)
    failed = 0
    try:
        for _ in range(600):
            if openocd.poll() is not None:
                sys.exit("OpenOCD has given up; see target/openocd.log")
            if "for gdb connections" in open(log.name).read():
                break
            time.sleep(0.1)
        script = SCRIPT + (TWO_HARTS if args.harts > 1 else [])
        commands = ["set pagination off", "set confirm off", "set remotetimeout 120",
                    "set disassemble-next-line on", f"target extended-remote localhost:{gdb_port}"]
        # A command that fails would end a script, but not commands from standard input.
        for i, (command, _) in enumerate(script):
            commands += [f"echo \\n@@{i}\\n", command]
        # Back to the boot ROM, which is what the next to use the board expects.
        commands += [f"echo \\n@@{len(script)}\\n", "monitor reset halt",
                     "maintenance flush register-cache", "detach", "quit"]
        gdb = subprocess.run([args.gdb, "-q", "-nx", args.elf], input="\n".join(commands) + "\n",
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                             timeout=1200)
        open("target/gdb.log", "w").write(gdb.stdout)
        answers = dict(re.findall(r"@@(\d+)\n([\s\S]*?)(?=@@|\Z)", gdb.stdout))
        for i, (command, want) in enumerate(script):
            answer = answers.get(str(i), "(nothing)")
            if want and not re.search(want, answer):
                failed += 1
                print(f"FAIL  {command}\n{answer.strip()}\n")
        print(f"{len(script) - failed} of {len(script)} commands did what they should")
    finally:
        openocd.terminate()
        openocd.wait(timeout=60)
        if sim:
            sim.stdin.close()
            sim.wait(timeout=60)
    sys.exit(failed != 0)


if __name__ == "__main__":
    main()
