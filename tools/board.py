#!/usr/bin/env python3
"""Loads programs into the RTL core through its boot ROM (rtl/fpga/bootrom.S) and
runs them, on the Nexys A7 or in the simulation of the whole design.

    tools/board.py --port /dev/ttyUSB1 run target/soc/hello.elf
    tools/board.py --sim target/soc/sim/Vsoc test target/soc/devices.elf rv64ui-p-add

`run` connects the terminal to a program until it finishes; Ctrl-] leaves it. `test`
runs programs one after another, and passes those that finish with status 0 or are
riscv-tests that write 1 to tohost. The port needs pyserial.
"""
import argparse
import concurrent.futures
import os
import select
import struct
import subprocess
import sys
import termios
import time
import tty

RAM = 0x80000000
ROM_EXIT = 0x1008
LOADER_BAUD = 3_000_000
BLOCK = 4096
EXITED, TRAPPED = 0x04, 0x15


class Error(Exception):
    pass


class SerialLine:
    def __init__(self, port):
        import serial
        self.port = serial.Serial(port, LOADER_BAUD, timeout=0, exclusive=True)
        self.fd = self.port.fileno()

    def write(self, data):
        self.port.write(data)

    def close(self):
        self.port.close()


class SimLine:
    def __init__(self, command):
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, bufsize=0)
        self.fd = self.process.stdout.fileno()

    def write(self, data):
        while data:
            data = data[self.process.stdin.write(data):]

    def close(self):
        self.process.stdin.close()
        self.process.stdout.close()
        self.process.wait()


class Board:
    def __init__(self, line, timeout):
        self.line = line
        self.timeout = timeout
        self.pending = b""

    def receive(self, timeout):
        """What has come, or b"" if nothing does in time."""
        if self.pending:
            data, self.pending = self.pending, b""
            return data
        if not select.select([self.line.fd], [], [], timeout)[0]:
            return b""
        data = os.read(self.line.fd, 65536)
        if not data:
            raise Error("the line has closed")
        return data

    def read(self, count):
        data = b""
        while len(data) < count:
            part = self.receive(self.timeout)
            if not part:
                raise Error(f"no answer: {len(data)} of {count} bytes came")
            data += part
        data, self.pending = data[:count], data[count:]
        return data

    def connect(self):
        """Finds the boot ROM waiting for a command, whatever it has sent before."""
        for _ in range(20):
            while self.receive(0.05):
                pass
            self.line.write(b"\n")
            if self.receive(0.5).endswith(b"?"):
                return
        raise Error("no answer from the boot ROM: is the board programmed, and is no "
                    "program running? CPU_RESET stops one")

    def load(self, addr, data):
        for at in range(0, len(data), BLOCK):
            block = data[at:at + BLOCK]
            self.line.write(b"L" + struct.pack("<QI", addr + at, len(block)) + block)
            answer = self.read(5)
            if answer != b"K" + struct.pack("<I", sum(block)):
                raise Error(f"loading {addr + at:#x}: the ROM answered {answer!r}")

    def dump(self, addr, count):
        self.line.write(b"R" + struct.pack("<QI", addr, count))
        data, answer = self.read(count), self.read(5)
        if answer != b"K" + struct.pack("<I", sum(data) & 0xffffffff):
            raise Error(f"reading {addr:#x}: wrong sum")
        return data

    def start(self, entry, a1=0):
        self.line.write(b"J" + struct.pack("<QQ", entry, a1))

    def output(self, data):
        """Splits what a program sends into its output and its status, or None."""
        ends = [i for i in (data.find(EXITED), data.find(TRAPPED)) if i >= 0]
        if not ends:
            return data, None
        end = min(ends)
        self.pending = data[end + 1:]
        if data[end] == EXITED:
            return data[:end], struct.unpack("<Q", self.read(8))[0]
        trap = struct.unpack("<QQQ", self.read(24))
        return data[:end], "trap: mcause {:#x}, mepc {:#x}, mtval {:#x}".format(*trap)


class Program:
    """An ELF file as one block of memory. Reads no more of ELF than that takes."""

    def __init__(self, path):
        data = open(path, "rb").read()
        if data[:6] != b"\x7fELF\x02\x01":
            raise Error(f"{path} is not a 64-bit little-endian ELF file")
        self.entry, phoff, shoff = struct.unpack_from("<QQQ", data, 24)
        phentsize, phnum, shentsize, shnum, _ = struct.unpack_from("<HHHHH", data, 54)
        segments = []
        for i in range(phnum):
            kind, _, offset, _, paddr, filesz, memsz, _ = struct.unpack_from(
                "<IIQQQQQQ", data, phoff + i * phentsize)
            if kind == 1 and memsz:
                segments.append((paddr, data[offset:offset + filesz].ljust(memsz, b"\0")))
        self.base = min(addr for addr, _ in segments)
        end = max(addr + len(part) for addr, part in segments)
        self.image = bytearray(end - self.base)
        for addr, part in segments:
            self.image[addr - self.base:addr - self.base + len(part)] = part

        self.symbols = {}
        for i in range(shnum):
            section = struct.unpack_from("<IIQQQQIIQQ", data, shoff + i * shentsize)
            if section[1] != 2:  # SHT_SYMTAB
                continue
            strings = struct.unpack_from("<Q", data, shoff + section[6] * shentsize + 24)[0]
            for at in range(section[4], section[4] + section[5], 24):
                name, _, _, _, value = struct.unpack_from("<IBBHQ", data, at)
                name = data[strings + name:data.index(b"\0", strings + name)]
                self.symbols[name.decode()] = value

    def patch(self, pc, instruction):
        struct.pack_into("<I", self.image, pc - self.base, instruction)

    def finish_at_tohost(self):
        """A riscv-test ends in a loop once it has written tohost. This makes the loop
        jump to code, put after the program, that finishes with tohost as the status."""
        virtual = "write_tohost" not in self.symbols
        start = self.symbols["terminate" if virtual else "write_tohost"]
        self.image += bytes(-len(self.image) % 8)
        stub = self.base + len(self.image)
        for pc in range(start, min(start + 64, stub), 2):
            word = struct.unpack_from("<I", self.image, pc - self.base)[0]
            if word & 0xfff == 0x06f and pc + jal_offset(word) in (start, pc):
                break
        else:
            raise Error("cannot find where it ends")
        if virtual:
            # That loop is in S mode, with paging on. An ECALL there is not delegated,
            # so it goes to M mode's trap vector, which is for failures.
            self.patch(pc, 0x00000073)
            pc = self.symbols["trap_vector"]
        self.patch(pc, jal(stub - pc))
        self.image += struct.pack(
            "<IIIIIIQ",
            0x00000297,                  # auipc t0, 0
            0x0182b503,                  # ld    a0, 24(t0)
            0x00053503,                  # ld    a0, 0(a0)
            0x000012b7,                  # lui   t0, 1
            0x00828067,                  # jr    8(t0)
            0x00000013,                  # nop
            self.symbols["tohost"])


def jal_offset(word):
    offset = (word >> 21 & 0x3ff) << 1 | (word >> 20 & 1) << 11 | (word >> 12 & 0xff) << 12
    return offset - (word >> 31 << 20)


def jal(offset):
    assert -1 << 20 <= offset < 1 << 20
    return ((offset >> 20 & 1) << 31 | (offset >> 1 & 0x3ff) << 21 | (offset >> 11 & 1) << 20
            | (offset >> 12 & 0xff) << 12 | 0x6f)


def run(board, path):
    program = Program(path)
    board.connect()
    board.load(program.base, bytes(program.image))
    print(f"--- running {path}; Ctrl-] leaves ---")
    board.start(program.entry)
    stdin = sys.stdin.fileno()
    saved = termios.tcgetattr(stdin) if os.isatty(stdin) else None
    if saved:
        tty.setraw(stdin)
    status = None
    try:
        while status is None:
            sources = [board.line.fd] + ([stdin] if saved else [])
            if board.pending or board.line.fd in select.select(sources, [], [])[0]:
                text, status = board.output(board.receive(0))
                sys.stdout.buffer.write(text)
                sys.stdout.flush()
            elif saved:
                keys = os.read(stdin, 64)
                if b"\x1d" in keys:
                    break
                board.line.write(keys)
    finally:
        if saved:
            termios.tcsetattr(stdin, termios.TCSADRAIN, saved)
    print("\n--- left running ---" if status is None else f"--- finished: {status} ---")
    return status == 0


def test(board, path):
    """Returns whether the program passed, and what to say about it."""
    program = Program(path)
    is_riscv_test = "tohost" in program.symbols
    if is_riscv_test:
        program.finish_at_tohost()
    board.connect()
    board.load(program.base, bytes(program.image))
    if board.dump(program.base, len(program.image)) != program.image:
        raise Error("the program reads back wrong")
    board.start(program.entry)
    output, status = b"", None
    end = time.monotonic() + board.timeout
    while status is None:
        if time.monotonic() > end:
            raise Error(f"not finished after {board.timeout:g} s; it sent {output!r}")
        text, status = board.output(board.receive(0.2))
        output += text
    passed = status == (1 if is_riscv_test else 0)
    if passed:
        return True, output.decode(errors="replace")
    return False, f"status {status}\n{output.decode(errors='replace')}"


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    where = parser.add_mutually_exclusive_group(required=True)
    where.add_argument("--port", help="the board's serial port: the second of its two")
    where.add_argument("--sim", help="the Verilated design; its options may follow, quoted")
    parser.add_argument("--timeout", type=float, default=20, help="seconds to wait (%(default)s)")
    parser.add_argument("action", choices=["run", "test"])
    parser.add_argument("elf", nargs="+")
    args = parser.parse_args()

    def attempt(path, action, board=None):
        own = board is None
        try:
            if own:
                board = Board(SimLine(args.sim.split()), args.timeout)
            return action(board, path)
        except (Error, OSError) as error:
            return False, str(error)
        finally:
            if own and board:
                board.line.close()

    if args.action == "run":
        if len(args.elf) != 1:
            parser.error("run takes one program")
        line = SerialLine(args.port) if args.port else SimLine(args.sim.split())
        try:
            sys.exit(0 if run(Board(line, args.timeout), args.elf[0]) else 1)
        except (Error, OSError) as error:
            sys.exit(f"board.py: {error}")
        finally:
            line.close()

    # The board runs one at a time; of the simulation there can be many.
    if args.port:
        board = Board(SerialLine(args.port), args.timeout)
        results = (attempt(path, test, board) for path in args.elf)
    else:
        pool = concurrent.futures.ThreadPoolExecutor(os.cpu_count())
        results = pool.map(lambda path: attempt(path, test), args.elf)
    failed = 0
    for path, (passed, message) in zip(args.elf, results):
        failed += not passed
        print(f"{'PASS' if passed else 'FAIL'} {os.path.basename(path)}", flush=True)
        if message.strip():
            print("    " + message.strip().replace("\r", "").replace("\n", "\n    "))
    print(f"{len(args.elf) - failed} of {len(args.elf)} passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
