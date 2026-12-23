#!/usr/bin/env python3
"""Turns a raw image into the $readmemh file of the boot ROM: 512 doublewords.

    romhex.py image.bin > image.hex
"""
import sys

SIZE = 4096

data = open(sys.argv[1], "rb").read()
if len(data) > SIZE:
    sys.exit(f"romhex: {sys.argv[1]} has {len(data)} bytes; the ROM holds {SIZE}")
data = data.ljust(SIZE, b"\0")
for i in range(0, SIZE, 8):
    print(f"{int.from_bytes(data[i:i + 8], 'little'):016x}")
