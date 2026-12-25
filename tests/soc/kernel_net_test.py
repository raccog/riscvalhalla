#!/usr/bin/env python3
"""Tests the network server of the microkernel in the simulation of the whole design.

    tests/soc/kernel_net_test.py target/soc/sim2/Vsoc target

Each kernel boots over the network of netboot_test.py, so its driver finds the controller as the
boot ROM has left it. The network then sends frames of an EtherType for experiments, 0x88b5,
which the server sends back with the addresses swapped.
"""
import argparse
import concurrent.futures
import errno
import os
import random
import re
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import netboot_test  # noqa: E402
from netboot_test import ALL_MAC, BOARD_MAC, HOST_MAC, netboot, wait_for  # noqa: E402

Error = netboot_test.Error
TYPE = b"\x88\xb5"
READY = b"the network server is ready\r\n"


class Network(netboot_test.Network):
    """That of the boot, until the first of these frames."""

    def __init__(self, *args):
        super().__init__(*args)
        self.back = []

    def take(self, frame):
        if frame[12:14] == TYPE:
            self.back.append(frame)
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


def frame(rng, length, target=BOARD_MAC, kind=TYPE):
    return target + HOST_MAC + kind + rng.randbytes(length - 14)


def answer_to(sent):
    return HOST_MAC + BOARD_MAC + sent[12:]


def expect(what, got, want):
    if got != want:
        raise Error(f"{what}: {got!r}, not {want!r}")


def echoes(board, network, rng):
    """The kernel as it is used: frames come back while keys do too, and only those that should."""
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
    if b"program 3 was stopped: load page fault" not in said:
        raise Error(f"the kernel said {said!r}")
    board.line.write(b"x")
    wait_for(board, b"no such key\r\n", 60)
    network.back = []
    network.put(sent[0])
    time.sleep(1)
    expect("after the end", network.back, [])


def loopback(board, network, rng):
    wait_for(board, b"\r\n400 frames came back unchanged\r\n", 300)
    wait_for(board, b"program 3 exited with 0", 60)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("sim")
    parser.add_argument("kernels", help="the directory that has them")
    parser.add_argument("--seeds", type=int, default=1, help="how often (%(default)s)")
    parser.add_argument("--only", nargs="+", metavar="KERNEL", help="such as kernel-loopback")
    args = parser.parse_args()
    tests = [("kernel", echoes), ("kernel-network", beside_a_busy_program),
             ("kernel-loopback", loopback)]
    tests = [test for test in tests if test[0] in (args.only or [test[0]])]

    def attempt(test):
        name, action, seed = test
        rng, began = random.Random(seed), time.monotonic()
        server = netboot.Server([f"{args.kernels}/{name}.elf"], lambda *_: None)
        try:
            netboot_test.run(args.sim, lambda board, network: action(board, network, rng), server,
                             network=Network)
        except Error as error:
            print(f"FAIL {name}, seed {seed}: {error}", flush=True)
            return False
        print(f"PASS {name}, seed {seed} ({time.monotonic() - began:.0f} s)", flush=True)
        return True

    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        results = pool.map(attempt, [(*test, seed) for seed in range(args.seeds) for test in tests])
        sys.exit(0 if all(list(results)) else 1)


if __name__ == "__main__":
    main()
