#!/usr/bin/env python3
"""Serves a program to the boot ROM of a board on the local network (rtl/fpga/netboot.c).

    tools/netboot.py kernel.elf
    tools/netboot.py shim.bin@0x80200000 fw_jump.bin@0x80000000 ... x.dtb@0x87e00000

An ELF file is started at its entry point, in M mode on every hart, with the hart's ID in
a0 and 0 in a1. Files with addresses are as for `board.py boot`: the first is started with
the address of the last, a device tree, in a1.

A board asks after a reset, and then until someone answers, so this may be started before
or after it. The files are read again for each boot, so a rebuilt kernel needs only a reset
of the board. It runs until Ctrl-C, or with --once until a board has got everything.

It answers whoever asks, as the ROM takes what it gets from whoever answers first: neither
knows the other. It needs no root, but a firewall has to let UDP port 21078 in.
"""
import argparse
import hashlib
import os
import socket
import struct
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import board  # noqa: E402
import sdimage  # noqa: E402

PORT = 21078
REQUEST = struct.Struct("<HIQ")
MAGIC = 0x5652
BLOCK = 1024
RAM_START = 0x80000000
RAM_END = 0x88000000 - 0x4000  # the ROM's code and stack are above


def read_image(files):
    """What the ROM asks for, from the files as they are now."""
    if any("@" in file for file in files):
        parts = sdimage.read_parts(files)
        entry, a1 = parts[0][0], parts[-1][0]
    else:
        program = board.Program(files[0])
        # The end of .bss is there too, as zeros.
        parts, entry, a1 = [(program.base, bytes(program.image))], program.entry, 0
    for addr, data in parts:
        size = len(data) + -len(data) % BLOCK
        if addr % 8 or addr < RAM_START or addr + size > RAM_END:
            raise ValueError(f"{len(data)} bytes at {addr:#x} are not all between "
                             f"{RAM_START:#x} and {RAM_END:#x}, or not aligned to 8")
    return sdimage.boot_image(entry, a1, parts, BLOCK)


class Server:
    """Answers requests. All that it remembers is the last images, by their IDs, so that a
    file that changes while a board loads it does no harm."""

    def __init__(self, files, log=print):
        self.files = files
        self.log = log
        self.images = {}
        self.began = {}  # when each client asked for the first block
        self.finished = 0

    def first(self, client):
        try:
            image = read_image(self.files)
        except (OSError, ValueError, struct.error, board.Error) as error:
            self.log(f"{client}: asked, but {error}")
            return None
        # Never 0, which asks for whatever there is.
        ident = int.from_bytes(hashlib.sha256(image).digest()[:8], "little") | 1
        self.images.pop(ident, None)
        self.images[ident] = image
        while len(self.images) > 4:
            del self.images[next(iter(self.images))]
        # While this read the files, the board may have asked again.
        now = time.monotonic()
        if now - self.began.get(client, -9) > 1:
            self.log(f"{client}: loading {len(image) - BLOCK} bytes")
            self.began[client] = now
        return ident

    def answer(self, request, client):
        """The answer to a datagram, or None."""
        if len(request) != REQUEST.size:
            return None
        magic, at, ident = REQUEST.unpack(request)
        if magic != MAGIC or at % BLOCK:
            return None
        if ident == 0 and at == 0:
            ident = self.first(client)
        image = self.images.get(ident)
        if image is None or at >= len(image):
            return None
        if at + BLOCK >= len(image) and client in self.began:
            self.log(f"{client}: sent in {time.monotonic() - self.began.pop(client):.2f} s")
            self.finished += 1
        return REQUEST.pack(MAGIC, at, ident) + image[at:at + BLOCK]


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--once", action="store_true", help="end once a board has everything")
    parser.add_argument("file", nargs="+", help="an ELF file, or any number of FILE@ADDRESS")
    args = parser.parse_args()
    with_address = ["@" in file for file in args.file]
    if not all(with_address) and len(args.file) != 1:
        parser.error("either one ELF file, or files that all have an address")
    try:
        size = len(read_image(args.file)) - BLOCK
    except (OSError, ValueError, struct.error, board.Error) as error:
        sys.exit(f"netboot.py: {error}")

    def log(text):
        print(time.strftime("%H:%M:%S ") + text, flush=True)

    server = Server(args.file, log)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        try:
            sock.bind(("", PORT))
        except OSError as error:
            sys.exit(f"netboot.py: UDP port {PORT}: {error.strerror}. Is another one running?")
        log(f"{size} bytes to load; waiting for a board. Ctrl-C ends this")
        try:
            while True:
                request, client = sock.recvfrom(2048)
                answer = server.answer(request, client[0])
                if answer:
                    sock.sendto(answer, client)
                # What is lost of the end is asked for again, for which this waits.
                if args.once and server.finished:
                    sock.settimeout(2)
        except socket.timeout:
            pass
        except KeyboardInterrupt:
            print()


if __name__ == "__main__":
    main()
