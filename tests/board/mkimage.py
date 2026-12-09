#!/usr/bin/env python3
"""Turn a tohost test (riscv-tests' p environment, tests/h) into a raw image
the board's loader can run: the ELF flattened from 0x80000000, with every
loop that parks the test after it writes tohost -- a jump to itself, or
riscv-tests' jump back to write_tohost -- patched into a jump to
tests/board/reporter.S, placed at 0x80080000, which prints tohost over the
UART. Used by make board-tests.

    tests/board/mkimage.py TEST.elf OUT.bin [--delay N]
"""
import argparse
import os
import struct
import subprocess
import sys

RAM_BASE = 0x80000000
REPORTER = 0x80080000
PREFIX = os.environ.get("RISCV_PREFIX", "riscv64-elf-")


def jal_x0(pc, target):
    off = target - pc
    assert -(1 << 20) <= off < (1 << 20), hex(off)
    return ((((off >> 20) & 1) << 31) | (((off >> 1) & 0x3ff) << 21)
            | (((off >> 11) & 1) << 20) | (((off >> 12) & 0xff) << 12) | 0x6f)


def jal_offset(word):
    off = ((((word >> 31) & 1) << 20) | (((word >> 21) & 0x3ff) << 1)
           | (((word >> 20) & 1) << 11) | (((word >> 12) & 0xff) << 12))
    return off - (1 << 21) if off & (1 << 20) else off


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("elf")
    ap.add_argument("out")
    ap.add_argument("--delay", type=int, default=30_000_000,
                    help="reporter's wait loop count before each print (default %(default)s, ~1 s)")
    args = ap.parse_args()

    syms = {}
    nm = subprocess.run([PREFIX + "nm", args.elf], capture_output=True, text=True, check=True)
    for line in nm.stdout.splitlines():
        f = line.split()
        if len(f) == 3:
            syms[f[2]] = int(f[0], 16)
    tohost = syms["tohost"]

    tmp = args.out + ".tmp"
    here = os.path.dirname(os.path.abspath(__file__))
    subprocess.run([PREFIX + "gcc", "-march=rv64gc", "-mabi=lp64", "-nostdlib", "-nostartfiles",
                    f"-Wl,-Ttext={REPORTER:#x}", f"-DTOHOST={tohost:#x}", f"-DDELAY={args.delay}",
                    "-o", tmp + ".elf", os.path.join(here, "reporter.S")], check=True)
    subprocess.run([PREFIX + "objcopy", "-O", "binary", tmp + ".elf", tmp + ".rpt"], check=True)
    subprocess.run([PREFIX + "objcopy", "-O", "binary", args.elf, tmp + ".bin"], check=True)
    img = bytearray(open(tmp + ".bin", "rb").read())
    reporter = open(tmp + ".rpt", "rb").read()
    for f in (tmp + ".elf", tmp + ".rpt", tmp + ".bin"):
        os.remove(f)
    if len(img) > REPORTER - RAM_BASE:
        sys.exit(f"mkimage: {args.elf} is {len(img)} bytes, past the reporter at {REPORTER:#x}")

    write_tohost = syms.get("write_tohost")
    loops = []
    for i in range(0, len(img) - 3, 2):
        word = struct.unpack_from("<I", img, i)[0]
        if word & 0xfff != 0x6f:            # jal x0
            continue
        pc = RAM_BASE + i
        target = pc + jal_offset(word)
        if target == pc or (write_tohost is not None and target == write_tohost
                            and 0 < pc - write_tohost < 32):
            loops.append(i)
    if not loops:
        sys.exit(f"mkimage: no tohost loop found in {args.elf}")
    for i in loops:
        struct.pack_into("<I", img, i, jal_x0(RAM_BASE + i, REPORTER))
    img += bytes(REPORTER - RAM_BASE - len(img)) + reporter
    open(args.out, "wb").write(img)


if __name__ == "__main__":
    main()
