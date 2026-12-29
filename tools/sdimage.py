#!/usr/bin/env python3
"""Makes an image of an SD card that the boot ROM (rtl/fpga/sdboot.c) boots from.

    tools/sdimage.py card.img shim.bin@0x80200000 fw_jump.bin@0x80000000 ... x.dtb@0x87e00000

The files are as for `board.py boot`: the ROM loads each at its address and starts the
first with the address of the last, a device tree, in a1.

The card gets two partitions. The first, of 32 MiB, has the files and no file system.
The second, for Linux, has the next GiB; it is not in the image, so whatever a card has
there stays, and a new one needs `mke2fs /dev/mmcblk0p2`. --mib makes the file as long as
a card of that size, with a hole for what it does not say, for the simulation.

With --volume the second partition is that file, a volume of kernel/fs, for the
microkernel. The first is then empty if no files are named, and the boot ROM goes on without it.
"""
import argparse
import struct
import sys

SECTOR = 512
BOOT_START, BOOT_SECTORS, BOOT_TYPE = 2048, 32 << 11, 0x7f
DATA_SECTORS, DATA_TYPE = 1 << 21, 0x83
VOLUME_TYPE = 0x7e
MAGIC = b"RVHBOOT1"
MAX_PARTS = 20


def partition(kind, start, count):
    # The addresses by cylinder, head and sector are those that mean "use the others".
    return struct.pack("<B3sB3sII", 0, b"\xfe\xff\xff", kind, b"\xfe\xff\xff", start, count)


def boot_image(entry, a1, parts, block):
    """The image of rtl/fpga/boot.h, for parts of (address, data) in blocks of that size."""
    if len(parts) > MAX_PARTS:
        raise ValueError(f"more than {MAX_PARTS} files")
    header = MAGIC + struct.pack("<QQQ", entry, a1, len(parts))
    body = b""
    for addr, data in parts:
        data += bytes(-len(data) % block)
        total = sum(struct.unpack(f"<{len(data) // 8}Q", data)) & (1 << 64) - 1
        header += struct.pack("<QQQ", addr, len(data), total)
        body += data
    return header.ljust(block, b"\0") + body


def read_parts(files):
    """The files named FILE@ADDRESS, as (address, data)."""
    parts = []
    for part in files:
        path, _, addr = part.rpartition("@")
        with open(path, "rb") as file:
            parts.append((int(addr, 0), file.read()))
    return parts


def copy(source, to):
    """All that is in a file, with holes for zeros."""
    while chunk := source.read(1 << 20):
        if chunk.count(0) == len(chunk):
            to.seek(len(chunk), 1)
        else:
            to.write(chunk)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--mib", type=int, default=0, help="the size of the file")
    parser.add_argument("--volume", help="a volume for the microkernel's files")
    parser.add_argument("image")
    parser.add_argument("file", nargs="*", metavar="FILE@ADDRESS")
    args = parser.parse_args()
    if not args.file and not args.volume:
        parser.error("no files, and no volume")
    try:
        parts = read_parts(args.file)
        boot = boot_image(parts[0][0], parts[-1][0], parts, SECTOR) if parts else b""
        volume = open(args.volume, "rb") if args.volume else None
    except (OSError, ValueError) as error:
        sys.exit(f"sdimage: {error}")
    if len(boot) > BOOT_SECTORS * SECTOR:
        sys.exit("sdimage: the files do not fit in the boot partition")

    table = partition(BOOT_TYPE, BOOT_START, BOOT_SECTORS)
    data_start = BOOT_START + BOOT_SECTORS
    if volume:
        table += partition(VOLUME_TYPE, data_start, volume.seek(0, 2) // SECTOR)
        volume.seek(0)
    else:
        table += partition(DATA_TYPE, data_start, DATA_SECTORS)
    with open(args.image, "wb") as file:
        file.write(bytes(446) + table.ljust(64, b"\0") + b"\x55\xaa")
        file.seek(BOOT_START * SECTOR)
        file.write(boot)
        if volume:
            file.seek(data_start * SECTOR)
            copy(volume, file)
        file.truncate(max(file.tell(), args.mib << 20))
    print(f"{args.image}: {len(boot)} bytes to load")


if __name__ == "__main__":
    main()
