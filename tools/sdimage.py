#!/usr/bin/env python3
"""Makes an image of an SD card that the boot ROM (rtl/fpga/sdboot.c) boots from.

    tools/sdimage.py card.img shim.bin@0x80200000 fw_jump.bin@0x80000000 ... x.dtb@0x87e00000

The files are as for `board.py boot`: the ROM loads each at its address and starts the
first with the address of the last, a device tree, in a1.

The card gets two partitions. The first, of 32 MiB, has the files and no file system.
The second, for Linux, has the next GiB; it is not in the image, so whatever a card has
there stays, and a new one needs `mke2fs /dev/mmcblk0p2`. --mib makes the file as long as
a card of that size, with a hole for what it does not say, for the simulation.
"""
import argparse
import struct
import sys

SECTOR = 512
BOOT_START, BOOT_SECTORS, BOOT_TYPE = 2048, 32 << 11, 0x7f
DATA_SECTORS, DATA_TYPE = 1 << 21, 0x83
MAGIC = b"RVHBOOT1"
MAX_PARTS = 20


def partition(kind, start, count):
    # The addresses by cylinder, head and sector are those that mean "use the others".
    return struct.pack("<B3sB3sII", 0, b"\xfe\xff\xff", kind, b"\xfe\xff\xff", start, count)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--mib", type=int, default=0, help="the size of the file")
    parser.add_argument("image")
    parser.add_argument("file", nargs="+", metavar="FILE@ADDRESS")
    args = parser.parse_args()
    parts = []
    for part in args.file:
        path, _, addr = part.rpartition("@")
        with open(path, "rb") as file:
            data = file.read()
        data += bytes(-len(data) % SECTOR)
        words = struct.unpack(f"<{len(data) // 8}Q", data)
        parts.append((int(addr, 0), data, sum(words) & (1 << 64) - 1))
    if len(parts) > MAX_PARTS:
        sys.exit(f"sdimage: more than {MAX_PARTS} files")

    header = MAGIC + struct.pack("<QQQ", parts[0][0], parts[-1][0], len(parts))
    for addr, data, total in parts:
        header += struct.pack("<QQQ", addr, len(data), total)
    boot = header.ljust(SECTOR, b"\0") + b"".join(data for _, data, _ in parts)
    if len(boot) > BOOT_SECTORS * SECTOR:
        sys.exit("sdimage: the files do not fit in the boot partition")

    table = partition(BOOT_TYPE, BOOT_START, BOOT_SECTORS)
    table += partition(DATA_TYPE, BOOT_START + BOOT_SECTORS, DATA_SECTORS)
    with open(args.image, "wb") as file:
        file.write(bytes(446) + table.ljust(64, b"\0") + b"\x55\xaa")
        file.seek(BOOT_START * SECTOR)
        file.write(boot)
        file.truncate(max(file.tell(), args.mib << 20))
    print(f"{args.image}: {len(boot)} bytes to load")


if __name__ == "__main__":
    main()
