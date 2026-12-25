#!/usr/bin/env python3
"""Tests the boot ROM's network boot (rtl/fpga/netboot.c) in the simulation of the whole
design, with tools/netboot.py's server on a network that this stands in for.

    tests/soc/netboot_test.py target/soc/sim2/Vsoc target/soc/hello.elf

The network has a DHCP server, and sends to the board only once it has answered ARP. It can
lose, repeat and reorder what it carries. The programs that run are hello.elf and, to see
that all arrives where it should, random data beside it, which is read back.
"""
import argparse
import os
import random
import socket
import struct
import sys
import tempfile
import threading
import time

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../tools"))
import netboot  # noqa: E402
from board import RAM, Board, Error, Program, SimLine  # noqa: E402

BOARD_MAC = bytes.fromhex("027276686137")
HOST_MAC = bytes.fromhex("020000000001")
ALL_MAC = b"\xff" * 6
HOST, BOARD, ALL = bytes([10, 1, 2, 3]), bytes([10, 1, 2, 77]), b"\xff" * 4
NOWHERE = bytes(4)
DATA_AT = 0x81234560


def checksum(data):
    total = sum(struct.unpack(f">{len(data) // 2}H", data))
    while total >> 16:
        total = (total & 0xffff) + (total >> 16)
    return total ^ 0xffff


def udp(to_mac, target, from_port, to_port, data, options=b""):
    header = struct.pack(">BBHHHBBH4s4s", 0x45 + len(options) // 4, 0, 28 + len(options) + len(data),
                         1, 0, 64, 17, 0, HOST, target) + options
    header = header[:10] + struct.pack(">H", checksum(header)) + header[12:]
    return (to_mac + HOST_MAC + b"\x08\0" + header
            + struct.pack(">HHHH", from_port, to_port, 8 + len(data), 0) + data)


class Network(threading.Thread):
    def __init__(self, name, server, rng=None, faults=0.0):
        super().__init__(daemon=True)
        self.name_board = name + ".board"
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
        self.socket.bind(name + ".host")
        self.socket.settimeout(0.5)
        self.server, self.rng, self.faults = server, rng, faults
        self.arp_done = False
        self.waiting = []  # for the answer to ARP
        self.held = None   # to come after the next
        self.problem = None
        self.ending = False
        self.counts = {"discover": 0, "request": 0, "arp": 0, "boot": 0, "lost": 0}

    def send(self, frame):
        if self.faults and self.rng.random() < self.faults:
            kind = self.rng.randrange(3)
            if kind == 0:
                self.counts["lost"] += 1
                return
            if kind == 1:
                self.put(frame)
            elif self.held is None:
                self.held = frame
                return
        self.put(frame)
        if self.held is not None:
            held, self.held = self.held, None
            self.put(held)

    def put(self, frame):
        try:
            self.socket.sendto(frame, self.name_board)
        except OSError:
            pass  # the simulation has ended

    def run(self):
        while not self.ending:
            try:
                frame = self.socket.recv(2048)
            except socket.timeout:
                continue
            if self.faults and self.rng.random() < self.faults / 3:
                self.counts["lost"] += 1
                continue
            try:
                self.take(frame)
            except Exception as error:  # to be reported by the test, not by this thread
                self.problem = self.problem or repr(error)

    def expect(self, what, got, want):
        if got != want:
            raise Error(f"{what} is {got!r}, not {want!r}")

    def take(self, frame):
        self.expect(f"the sender of {frame[:64].hex()}", frame[6:12], BOARD_MAC)
        kind = frame[12:14]
        if kind == b"\x08\x06":
            self.expect("the ARP answer", frame[:42], HOST_MAC + BOARD_MAC + bytes.fromhex(
                "0806000108000604" "0002") + BOARD_MAC + BOARD + HOST_MAC + HOST)
            self.arp_done = True
            self.counts["arp"] += 1
            for waiting in self.waiting:
                self.send(waiting)
            self.waiting = []
            return
        self.expect("the type", kind, b"\x08\0")
        length = struct.unpack(">H", frame[16:18])[0]
        self.expect("the IP header's sum", checksum(frame[14:34]), 0)
        self.expect("the length", max(60, 14 + length), len(frame))
        source, target = frame[26:30], frame[30:34]
        from_port, to_port, udp_length, _ = struct.unpack(">HHHH", frame[34:42])
        self.expect("the UDP length", udp_length, length - 20)
        data = frame[42:14 + length]
        if to_port == 67:
            self.expect("DHCP's addresses", (frame[:6], source, target, from_port),
                        (ALL_MAC, NOWHERE, ALL, 68))
            self.dhcp(data)
            return
        self.expect("the ports", (from_port, to_port), (netboot.PORT, netboot.PORT))
        self.expect("the board's address", source, BOARD)
        if (frame[:6], target) != (ALL_MAC, ALL):
            self.expect("the server's address", (frame[:6], target), (HOST_MAC, HOST))
        self.counts["boot"] += 1
        # Some of what a real network has, none of it for the board's boot ROM.
        if self.counts["boot"] % 5 == 1:
            self.send(udp(ALL_MAC, ALL, 138, 138, b"noise" * 40))
            self.send(ALL_MAC + HOST_MAC + bytes.fromhex("0806000108000604" "0001") + HOST_MAC
                      + HOST + NOWHERE[:2] + bytes(4) + HOST)
            self.send(BOARD_MAC + HOST_MAC + b"\x86\xdd" + bytes(60))
            self.send(udp(BOARD_MAC, BOARD, netboot.PORT, netboot.PORT, b"short"))
            self.send(udp(BOARD_MAC, BOARD, netboot.PORT, netboot.PORT,
                          netboot.REQUEST.pack(netboot.MAGIC, netboot.BLOCK, 12345) + bytes(netboot.BLOCK)))
        answer = self.server and self.server.answer(data, "board")
        if not answer:
            return
        answer = udp(BOARD_MAC, BOARD, netboot.PORT, from_port, answer)
        if self.arp_done:
            self.send(answer)
        else:
            self.waiting = self.waiting[-3:] + [answer]
            self.send(ALL_MAC + HOST_MAC + bytes.fromhex("0806000108000604" "0001") + HOST_MAC
                      + HOST + bytes(6) + BOARD)

    def dhcp(self, data):
        self.expect("the DHCP message", (data[:4], data[28:34], data[236:240]),
                    (b"\1\1\6\0", BOARD_MAC, b"\x63\x82\x53\x63"))
        options, at = {}, 240
        while data[at] != 255:
            options[data[at]] = data[at + 2:at + 2 + data[at + 1]]
            at += 2 + data[at + 1]
        kind = options[53][0]
        self.counts["discover" if kind == 1 else "request"] += 1
        if kind == 3:
            self.expect("the REQUEST", (options[50], options[54]), (BOARD, HOST))
        else:
            self.expect("the message", kind, 1)
        reply = (b"\2\1\6\0" + data[4:12] + bytes(4) + BOARD + bytes(8) + data[28:44] + bytes(192)
                 + b"\x63\x82\x53\x63" + b"\0\0" + bytes([1, 4, 255, 255, 255, 0])
                 + bytes([53, 1, 2 if kind == 1 else 5, 54, 4]) + HOST + b"\xff")
        self.send(udp(ALL_MAC, ALL, 67, 68, reply))


def wait_for(board, text, seconds):
    seen, end = b"", time.monotonic() + seconds
    while text not in seen:
        if time.monotonic() > end:
            raise Error(f"no {text!r} in {seconds} s, but {seen!r}")
        seen += board.receive(0.5)
    board.pending = seen[seen.index(text) + len(text):] + board.pending
    return seen[:seen.index(text) + len(text)]


def run(sim, action, server, rng=None, faults=0.0, sim_args=(), network=Network):
    with tempfile.TemporaryDirectory(prefix="netboot") as directory:
        network = network(directory + "/net", server, rng, faults)
        network.start()
        line = SimLine([sim, "--net", directory + "/net", *sim_args])
        try:
            action(Board(line, 60), network)
        except Error as error:
            raise Error(f"{error}; the network saw {network.counts}, {network.problem}")
        finally:
            network.ending = True
            line.process.kill()
            line.close()
            network.join()
        if network.problem:
            raise Error(network.problem)
        return network


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("sim")
    parser.add_argument("hello")
    parser.add_argument("--seeds", type=int, default=4, help="runs with faults (%(default)s)")
    parser.add_argument("--size", type=int, default=40_000, help="of the random data")
    parser.add_argument("--timeout", type=float, default=300, help="seconds for a boot (%(default)s)")
    args = parser.parse_args()
    hello = Program(args.hello)
    log = []

    def boots(files, data):
        def action(board, network):
            text = wait_for(board, b" kHz", args.timeout)
            if text.count(b"loading") != 1:
                raise Error(f"it loaded more than once: {text!r}")
            wait_for(board, b"\x04" + bytes(8), 60)  # it has returned, so the ROM takes commands
            if data and board.dump(DATA_AT, len(data)) != data:
                raise Error("the data did not arrive as it was")
        return action

    def takes_over(board, network):
        """Whoever has the serial line can still have the ROM, whatever it waits for."""
        wait_for(board, b"asking for a boot image", 60)
        time.sleep(1)
        board.connect()
        board.load(hello.base, bytes(hello.image))
        board.start(hello.entry)
        wait_for(board, b" kHz", 60)

    failed = 0

    def attempt(name, *args, **kwargs):
        nonlocal failed
        began = time.monotonic()
        try:
            network = run(*args, **kwargs)
            print(f"PASS {name} ({time.monotonic() - began:.0f} s, {network.counts})", flush=True)
        except Error as error:
            failed += 1
            print(f"FAIL {name}: {error}\n    {log}", flush=True)
        log.clear()

    attempt("an ELF file", args.sim, boots([args.hello], None), netboot.Server([args.hello], log.append))
    with tempfile.TemporaryDirectory() as directory:
        for seed in range(args.seeds + 1):
            rng = random.Random(seed)
            data = rng.randbytes(args.size + rng.randrange(2000))
            with open(directory + "/hello.bin", "wb") as file:
                file.write(hello.image)
            with open(directory + "/data", "wb") as file:
                file.write(data)
            files = [f"{directory}/hello.bin@{RAM:#x}", f"{directory}/data@{DATA_AT & ~7:#x}"]
            attempt(f"with faults, seed {seed}" if seed else "random data", args.sim, boots(files, data),
                    netboot.Server(files, log.append), rng, 0.15 if seed else 0.0)
    attempt("the serial line instead", args.sim, takes_over, None)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
