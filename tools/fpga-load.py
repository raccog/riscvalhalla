#!/usr/bin/env python3
"""Boot the Nexys A7 over its USB-UART: load OpenSBI, Linux and the device
tree through the boot ROM's loader (rtl/fpga/bootrom.S), jump to OpenSBI,
then stay on as a terminal at 115200 baud.

    tools/fpga-load.py /dev/tty.usbserial-XXXXXXXX1 \\
        --fw boot/fw_jump.bin --kernel boot/Image --dtb obj_dir/nexys-a7.dtb

The board's second FTDI port is the UART (on macOS the name ends in 1).
Program the bitstream first; once the DRAM has calibrated (LED 0) the core
waits in the boot ROM. The loader talks at 3 Mbaud, 4 KiB blocks, each
acknowledged with its byte sum; about 15 seconds for the 3.4 MB of OpenSBI
and Linux. Needs pyserial (pip install pyserial). Ctrl-] leaves the
terminal.
"""
import argparse
import os
import select
import sys
import termios
import time
import tty

import serial

RAM_BASE = 0x80000000
RAM_SIZE = 128 << 20
KERNEL_OFFSET = 0x200000
DTB_ALIGN = 0x200000
LOADER_BAUD = 3_000_000
CONSOLE_BAUD = 115_200
BLOCK = 4096


def probe(port):
    """The loader answers anything it does not know with '?'."""
    for _ in range(20):
        port.reset_input_buffer()
        port.write(b"\n")
        if port.read(1) == b"?":
            return
        time.sleep(0.25)
    sys.exit("fpga-load: no answer from the boot ROM (is the bitstream loaded, LED 0 lit, "
             "and nothing else on the port? press CPU_RESET and retry)")


def load(port, addr, data, name):
    sent = 0
    start = time.time()
    while sent < len(data):
        chunk = data[sent:sent + BLOCK]
        port.write(b"L" + (addr + sent).to_bytes(8, "little") + len(chunk).to_bytes(4, "little") + chunk)
        reply = port.read(5)
        want = b"K" + (sum(chunk) & 0xffffffff).to_bytes(4, "little")
        if reply != want:
            sys.exit(f"fpga-load: {name} block at {addr + sent:#x}: the ROM answered {reply!r}, "
                     f"expected {want!r}")
        sent += len(chunk)
        print(f"\r{name}: {sent}/{len(data)} bytes", end="", flush=True)
    print(f" at {addr:#x} ({time.time() - start:.1f} s)")


def terminal(port):
    print("--- terminal at 115200; Ctrl-] leaves ---")
    fd = sys.stdin.fileno()
    saved = termios.tcgetattr(fd) if os.isatty(fd) else None
    if saved:
        tty.setraw(fd)
    try:
        while True:
            ready, _, _ = select.select([port, fd], [], [])
            if port in ready:
                data = port.read(port.in_waiting or 1)
                os.write(sys.stdout.fileno(), data)
            if fd in ready:
                key = os.read(fd, 64)
                if b"\x1d" in key:
                    break
                port.write(key)
    finally:
        if saved:
            termios.tcsetattr(fd, termios.TCSADRAIN, saved)
        print()


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("port")
    ap.add_argument("--fw", default="boot/fw_jump.bin", help="OpenSBI fw_jump, raw (default %(default)s)")
    ap.add_argument("--kernel", help="Linux Image, loaded 2 MiB into RAM")
    ap.add_argument("--dtb", default="obj_dir/nexys-a7.dtb", help="(default %(default)s)")
    ap.add_argument("--no-terminal", action="store_true")
    args = ap.parse_args()

    fw = open(args.fw, "rb").read()
    dtb = open(args.dtb, "rb").read()
    dtb_addr = (RAM_BASE + RAM_SIZE - len(dtb)) & ~(DTB_ALIGN - 1)

    with serial.Serial(args.port, LOADER_BAUD, timeout=2) as port:
        probe(port)
        load(port, RAM_BASE, fw, "OpenSBI")
        if args.kernel:
            load(port, RAM_BASE + KERNEL_OFFSET, open(args.kernel, "rb").read(), "Linux")
        load(port, dtb_addr, dtb, "device tree")
        port.write(b"J" + RAM_BASE.to_bytes(8, "little") + dtb_addr.to_bytes(8, "little"))
        port.flush()
        # OpenSBI sets 115200 from the device tree before it prints.
        port.baudrate = CONSOLE_BAUD
        if not args.no_terminal:
            terminal(port)


if __name__ == "__main__":
    main()
