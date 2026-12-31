#!/usr/bin/env python3
"""Tests the Ethernet driver and the network server of the microkernel in the simulation of the whole design.

    tests/soc/kernel_net_test.py target/soc/sim2/Vsoc target

Each kernel boots over the network of netboot_test.py, so its driver finds the controller as the
boot ROM has left it. The network then sends frames of an EtherType for experiments, 0x88b5,
which most of them send back with the addresses swapped. The one with the IP stack gets visitors on
TCP port 23 instead, who log in.
"""
import argparse
import concurrent.futures
import errno
import os
import random
import re
import struct
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import netboot_test  # noqa: E402
from netboot_test import (ALL_MAC, BOARD, BOARD_MAC, HOST, HOST_MAC, checksum,  # noqa: E402
                          netboot, wait_for)

Error = netboot_test.Error
TYPE = b"\x88\xb5"
READY = b"the network server is ready\r\n"
PASSWORD = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../support/shell-password.txt")
SHELL_PORT = 23
FIN, SYN, RST, PSH, ACK = 1, 2, 4, 8, 16


class Network(netboot_test.Network):
    """That of the boot, until the first of these frames."""

    def __init__(self, *args):
        super().__init__(*args)
        self.back = []
        self.visitors = {}  # by their port

    def take(self, frame):
        if frame[12:14] == TYPE:
            self.back.append(frame)
        elif frame[12:14] == b"\x08\0" and frame[23] == 6:
            length = struct.unpack(">H", frame[16:18])[0]
            segment = frame[34:14 + length]
            self.expect("the TCP sum", tcp_checksum(frame[26:30], frame[30:34], segment), 0)
            visitor = self.visitors.get(struct.unpack(">H", segment[2:4])[0])
            if visitor:
                visitor.take(segment)
        else:
            super().take(frame)

    def put(self, frame):
        while not self.ending:
            try:
                self.socket.sendto(frame, self.name_board)
                return
            except OSError as error:
                # The socket is full, as the simulation is slower than this.
                if error.errno not in (errno.ENOBUFS, errno.EAGAIN):
                    return
                time.sleep(0.001)

    def wait_for_back(self, count, seconds=60):
        end = time.monotonic() + seconds
        while len(self.back) < count and time.monotonic() < end:
            time.sleep(0.01)
        return len(self.back) >= count


def tcp_checksum(source, target, segment):
    data = source + target + struct.pack(">HH", 6, len(segment)) + segment
    return checksum(data + bytes(len(data) % 2))


class Visitor:
    """Someone with a TCP connection to the shell. The network here loses nothing, so this sends
    nothing again but its SYN. `take` runs in the network's thread."""

    def __init__(self, network, port):
        self.network, self.port = network, port
        self.sequence, self.next = 1000, 0
        self.data = b""
        self.open = self.ended = self.reset = False
        network.visitors[port] = self
        end = time.monotonic() + 60
        while not self.open:
            if time.monotonic() > end:
                raise Error(f"no connection from port {port}")
            # Until the shell is there, this is refused.
            self.send(SYN)
            self.wait(lambda: self.open, 3)

    def send(self, flags, data=b""):
        def header(total):
            return struct.pack(">HHIIBBHHH", self.port, SHELL_PORT, self.sequence, self.next,
                               5 << 4, flags, 8000, total, 0)
        segment = header(tcp_checksum(HOST, BOARD, header(0) + data)) + data
        ip = struct.pack(">BBHHHBBH4s4s", 0x45, 0, 20 + len(segment), 1, 0, 64, 6, 0, HOST, BOARD)
        ip = ip[:10] + struct.pack(">H", checksum(ip)) + ip[12:]
        self.network.put((BOARD_MAC + HOST_MAC + b"\x08\0" + ip + segment).ljust(60, b"\0"))

    def take(self, segment):
        sequence, _, offset, flags = struct.unpack(">IIBB", segment[4:14])
        data = segment[(offset >> 4) * 4:]
        if flags & RST:
            self.reset = self.open
        elif flags & SYN:
            if not self.open:
                self.sequence, self.next = self.sequence + 1, (sequence + 1) % 2**32
                self.open = True
            self.send(ACK)
        elif data or flags & FIN:
            if sequence == self.next:
                self.data += data
                self.next = (sequence + len(data) + (flags & FIN)) % 2**32
                self.ended = self.ended or bool(flags & FIN)
            self.send(ACK)

    def type(self, data):
        self.send(ACK | PSH, data)
        self.sequence += len(data)

    def hang_up(self):
        self.send(ACK | FIN)
        self.sequence += 1

    def wait(self, done, seconds=60):
        end = time.monotonic() + seconds
        while not done() and time.monotonic() < end:
            time.sleep(0.01)
        return done()

    def wait_for(self, text, seconds=60):
        """Takes what came up to the end of this."""
        if not self.wait(lambda: text in self.data, seconds):
            raise Error(f"no {text!r} over TCP, but {self.data!r}, reset: {self.reset}")
        at = self.data.index(text) + len(text)
        said, self.data = self.data[:at], self.data[at:]
        return said


def frame(rng, length, target=BOARD_MAC, kind=TYPE):
    return target + HOST_MAC + kind + rng.randbytes(length - 14)


def answer_to(sent):
    return HOST_MAC + BOARD_MAC + sent[12:]


def expect(what, got, want):
    if got != want:
        raise Error(f"{what}: {got!r}, not {want!r}")


def echoes(board, network, rng):
    """The kernel as it is used, but with the echo: frames come back while keys do too, and only those that should."""
    wait_for(board, READY, 300)
    wait_for(board, b"> ", 60)
    board.line.write(b"k")
    lengths = [60, 61, 62, 63, 64, 65, 66, 67, 1511, 1512, 1513, 1514]
    lengths += [rng.randrange(60, 1515) for _ in range(40)]
    sent = [frame(rng, length) for length in lengths]
    # As many at once as there is room for.
    for at in range(0, len(sent), 13):
        for one in sent[at:at + 13]:
            network.put(one)
        network.put(frame(rng, 100, bytes.fromhex("027276686138")))
        network.put(frame(rng, 100, kind=b"\x88\xb6"))
        if not network.wait_for_back(min(at + 13, len(sent))):
            break
    expect("the frames", network.back, [answer_to(one) for one in sent])
    broadcast = frame(rng, 60, ALL_MAC)
    network.put(broadcast)
    network.wait_for_back(len(sent) + 1)
    expect("the broadcast", network.back[len(sent):], [answer_to(broadcast)])
    board.line.write(b"y")
    wait_for(board, b"ky", 60)
    board.line.write(b"\x7f\x7fnet\r")
    said = wait_for(board, b" times\r\n", 60)
    # Those for others never get to the server.
    count = len(sent) + 1
    others = len(range(0, len(sent), 13))
    want = b"no address yet\r\n%d frames received, %d sent, 0 damaged, and some lost 0 times\r\n"
    if not any(said.endswith(want % (received, count)) for received in (count, count + others)):
        raise Error(f"net: {said!r}")


def beside_a_busy_program(board, network, rng):
    """100 frames without a pause while another program never lets go of the core. Some may be lost,
    but only for want of a buffer, and none after that. Then the server faults."""
    wait_for(board, b"tell me what to do\r\n", 300)
    count = 0
    for lengths in ([1514] * 100, [60] * 100, [300] * 5):
        network.back = []
        board.line.write(b"b")
        wait_for(board, b"busy\r\n", 60)
        sent = [frame(rng, length) for length in lengths]
        for one in sent:
            network.put(one)
        said = wait_for(board, b"overruns ", 300) + wait_for(board, b"\r\n", 60)
        numbers = re.search(rb"received (\d+), sent (\d+), damaged (\d+), overruns (\d+)", said)
        received, back, damaged, overruns = map(int, numbers.groups())
        network.wait_for_back(received - count)
        lost = len(sent) - (received - count)
        print(f"    of {len(sent)} frames of {lengths[0]} bytes {lost} were lost", flush=True)
        expect("the counters", (len(network.back), back, damaged), (received - count, received, 0))
        if lost and not overruns:
            raise Error(f"{lost} were lost, and there was no overrun")
        # In order, and as they were.
        rest = iter([answer_to(one) for one in sent])
        if not all(one in rest for one in network.back):
            raise Error("others came back than were sent")
        count = received
    expect("of a few, lost", lost, 0)
    board.line.write(b"f")
    said = wait_for(board, b"this goes on\r\n", 60)
    if b"program network was stopped: load page fault" not in said:
        raise Error(f"the kernel said {said!r}")
    board.line.write(b"x")
    wait_for(board, b"no such key\r\n", 60)
    network.back = []
    network.put(sent[0])
    time.sleep(1)
    expect("after the end", network.back, [])


def driver_faults(board, network, rng):
    """The network server goes with the driver, and nothing else does."""
    wait_for(board, b"tell me what to do\r\n", 300)
    network.put(frame(rng, 100))
    if not network.wait_for_back(1):
        raise Error("no frame came back")
    board.line.write(b"d")
    said = wait_for(board, b"this goes on\r\n", 60)
    if (b"program ethernet was stopped: load page fault" not in said
            or b"program network exited with 1" not in said):
        raise Error(f"the kernel said {said!r}")
    board.line.write(b"x")
    wait_for(board, b"no such key\r\n", 60)


def loopback(board, network, rng):
    wait_for(board, b"\r\n400 frames came back unchanged\r\n", 300)
    wait_for(board, b"program ethernet exited with 0", 60)


def logs_in(board, network, rng):
    """Someone logs in over TCP, asks for the address, runs programs, and leaves by `exit`. The
    simulated ring oscillators are good, so the network server has to have a random number."""
    said = wait_for(board, READY, 300)
    if b"no random numbers" in said or b"program entropy" in said:
        raise Error(f"the entropy server: {said!r}")
    visitor = Visitor(network, 40000)
    visitor.wait_for(b"password: ")
    with open(PASSWORD, "rb") as file:
        visitor.type(file.read().strip() + b"\n")
    # The hash takes a while in the simulation.
    visitor.wait_for(b"> ", 180)
    visitor.type(b"net\n")
    said = visitor.wait_for(b" times\r\n")
    if b"address 10.1.2.77\r\n" not in said:
        raise Error(f"net: {said!r}")
    visitor.wait_for(b"> ")
    visitor.type(b"run primes 5\n")
    visitor.wait_for(b"2\r\n3\r\n5\r\n> ")
    visitor.type(b"run primes\n")
    visitor.wait_for(b"\n13\r\n")
    visitor.type(b"\x03")
    visitor.wait_for(b"^C\r\n> ")
    visitor.type(b"exit\n")
    if not visitor.wait(lambda: visitor.ended):
        raise Error("exit does not end the connection")
    # A program has the terminal when this one goes. What it did not read is not for the next.
    for port, last in ((40001, b"run primes\n"), (40002, b"run hello a\n")):
        visitor = Visitor(network, port)
        visitor.wait_for(b"password: ")
        with open(PASSWORD, "rb") as file:
            visitor.type(file.read().strip() + b"\n")
        said = visitor.wait_for(b"> ", 180)
        if b"that is not it" in said:
            raise Error(f"something was left: {said!r}")
        visitor.type(last)
        visitor.wait_for(b"\n5\r\n" if port == 40001 else b"hello a\r\n> ")
        visitor.type(b"left")
        visitor.hang_up()


def hang_up(board, network, rng):
    """However many leave without `exit`, the shell is there for the next."""
    wait_for(board, READY, 300)
    for port in range(41000, 41013):
        visitor = Visitor(network, port)
        visitor.wait_for(b"password: ")
        visitor.hang_up()
        if not visitor.wait(lambda: visitor.ended):
            raise Error("the board does not end the connection")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("sim")
    parser.add_argument("kernels", help="the directory that has them")
    parser.add_argument("--seeds", type=int, default=1, help="how often (%(default)s)")
    parser.add_argument("--only", nargs="+", metavar="KERNEL", help="such as kernel-loopback")
    args = parser.parse_args()
    tests = [("kernel-echo", echoes), ("kernel-network", beside_a_busy_program),
             ("kernel-network", driver_faults),
             ("kernel-loopback", loopback), ("kernel-net-login", logs_in),
             ("kernel-net-login", hang_up)]
    tests = [test for test in tests if test[0] in (args.only or [test[0]])]

    def attempt(test):
        name, action, seed = test
        rng, began = random.Random(seed), time.monotonic()
        server = netboot.Server([f"{args.kernels}/{name}.elf"], lambda *_: None)
        try:
            netboot_test.run(args.sim, lambda board, network: action(board, network, rng), server,
                             network=Network)
        except Error as error:
            print(f"FAIL {name}, {action.__name__}, seed {seed}: {error}", flush=True)
            return False
        took = time.monotonic() - began
        print(f"PASS {name}, {action.__name__}, seed {seed} ({took:.0f} s)", flush=True)
        return True

    with concurrent.futures.ThreadPoolExecutor(min(len(tests), os.cpu_count() or 1)) as pool:
        results = pool.map(attempt, [(*test, seed) for seed in range(args.seeds) for test in tests])
        sys.exit(0 if all(list(results)) else 1)


if __name__ == "__main__":
    main()
