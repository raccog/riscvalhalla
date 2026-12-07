#!/usr/bin/env python3
"""A raw image as readmemh words: one 64-bit little-endian doubleword a
line, padded with zeros to WORDS lines (the ROM's depth in rtl/mem/memsys.sv).

    romhex.py image.bin WORDS > image.hex
"""
import sys

data = open(sys.argv[1], "rb").read()
words = int(sys.argv[2])
if len(data) > 8 * words:
    sys.exit(f"romhex: {sys.argv[1]} is {len(data)} bytes, more than the ROM's {8 * words}")
data = data.ljust(8 * words, b"\0")
for i in range(words):
    print(f"{int.from_bytes(data[8 * i:8 * i + 8], 'little'):016x}")
