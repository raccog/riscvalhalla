#!/usr/bin/env python3
"""Run bare-metal test images on the Nexys A7, one after another: for each,
reset the board by loading the bitstream again (Vivado, program.tcl in
--program's directory), load the image through the boot ROM's loader at
0x80000000, jump to it, and read the UART at 115200 until it reports.

    tools/board-test.py /dev/ttyUSB1 --program obj_dir/fpga/nexys_a7 IMAGE.bin...

An image from tests/board/mkimage.py reports "TOHOST=<hex>" (1 passes); one
of riscv-hyp-tests built for the board (tests/hyp/board) ends with "EXIT OK"
or "EXIT FAIL", and its output is left in IMAGE.log for tests/hyp/check.sh
to judge. make board-tests runs both. Needs pyserial and, with --program,
Vivado on PATH.
"""
import argparse
import importlib.util
import os
import re
import subprocess
import sys
import time

import serial

here = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("fpga_load", os.path.join(here, "fpga-load.py"))
fl = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fl)


def program(directory):
    r = subprocess.run(["vivado", "-mode", "batch", "-nojournal", "-nolog", "-source", "program.tcl"],
                       cwd=directory, capture_output=True, text=True)
    if "End of startup status: HIGH" not in r.stdout:
        sys.exit(f"board-test: programming the board failed:\n{r.stdout[-2000:]}{r.stderr[-2000:]}")
    time.sleep(4)               # LiteDRAM calibrates; the core waits in the boot ROM


def run(port_name, image, dtb, timeout):
    """Returns (verdict, log): verdict 'pass', 'fail' or 'timeout'."""
    dtb_addr = (fl.RAM_BASE + fl.RAM_SIZE - len(dtb)) & ~(fl.DTB_ALIGN - 1)
    log = b""
    with serial.Serial(port_name, fl.LOADER_BAUD, timeout=2) as port:
        fl.probe(port)
        fl.load(port, fl.RAM_BASE, open(image, "rb").read(), os.path.basename(image))
        fl.load(port, dtb_addr, dtb, "device tree")
        port.write(b"J" + fl.RAM_BASE.to_bytes(8, "little") + dtb_addr.to_bytes(8, "little"))
        port.flush()
        port.baudrate = fl.CONSOLE_BAUD
        port.timeout = 0.2
        start = time.time()
        while time.time() - start < timeout:
            log += port.read(4096)
            m = re.search(rb"TOHOST=([0-9a-f]{16})\r?\n", log)
            if m:
                return ("pass" if int(m.group(1), 16) == 1 else "fail"), log
            if re.search(rb"EXIT (OK|FAIL)", log):
                log += port.read(4096)
                return ("pass" if b"EXIT OK" in log else "fail"), log
    return "timeout", log


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("port")
    ap.add_argument("images", nargs="+")
    ap.add_argument("--program", metavar="DIR",
                    help="reset before each image by running program.tcl here (without it, "
                         "press CPU_RESET between images)")
    ap.add_argument("--dtb", default="obj_dir/nexys-a7.dtb", help="(default %(default)s)")
    ap.add_argument("--timeout", type=float, default=300, help="seconds per image (default %(default)s)")
    args = ap.parse_args()

    dtb = open(args.dtb, "rb").read()
    bad = 0
    for image in args.images:
        if args.program:
            program(args.program)
        verdict, log = run(args.port, image, dtb, args.timeout)
        with open(os.path.splitext(image)[0] + ".log", "wb") as f:
            f.write(log)
        print(f"{os.path.basename(image)}: {verdict.upper()}")
        bad += verdict != "pass"
    print(f"board-test: {len(args.images) - bad} of {len(args.images)} passed")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
