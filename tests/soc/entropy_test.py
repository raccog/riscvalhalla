#!/usr/bin/env python3
"""Tests the entropy server of the microkernel in the simulation of the whole design.

    tests/soc/entropy_test.py target/soc/sim2/Vsoc target/kernel-entropy.img

The kernel boots from an SD card, and asks the server whenever a key is typed. Each case is a
simulation of its own, with noise of its own, and ring oscillators that are noisy, stuck, or repeat a pattern.
"""
import argparse
import concurrent.futures
import os
import re
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from netboot_test import Board, Error, SimLine, wait_for  # noqa: E402

# In simulated time after the reset. The server has to be ready, and to have given a few answers,
# before the rings fail, so that is checked.
LATER = 290  # ms


def ask(board):
    """The answer, or None if there is none."""
    board.line.write(b"r")
    said = wait_for(board, b"\r\n", 60)
    match = re.fullmatch(rb"(\d+) bytes: ([0-9a-f]{64})\r\n", said)
    if not match:
        raise Error(f"it said {said!r}")
    length, data = int(match[1]), bytes.fromhex(match[2].decode())
    if length == 0 and data == bytes(32):
        return None
    if length != 32 or len(set(data)) < 16:
        raise Error(f"not random: {said!r}")
    return data


def answers(board):
    got = [ask(board) for _ in range(4)]
    if None in got or len(set(got)) != 4:
        raise Error(f"the answers are {got}")
    return got


def refuses(board):
    got = [ask(board) for _ in range(4)]
    if got != [None] * 4:
        raise Error(f"the answers are {got}")
    return []


def refuses_later(board):
    """It has answered before, and never does again."""
    got = answers(board)
    end = time.monotonic() + 120
    while ask(board) is not None:
        if time.monotonic() > end:
            raise Error("it goes on answering")
    refuses(board)
    return got


def rings(numbers, *patterns, at=""):
    """These rings, with the patterns in turn."""
    return [arg for i, ring in enumerate(numbers)
            for arg in ("--ring", f"{ring}={patterns[i % len(patterns)]}{at}")]


CASES = [
    ("eight good rings", answers, []),
    ("one stuck at 0", answers, rings([2], "0")),
    ("one stuck at 1", answers, rings([7], "1")),
    ("one with a pattern of 8", answers, rings([0], "00010111")),
    ("four that fail", answers, rings([0, 2, 5, 7], "0", "1", "01", "00010111")),
    ("five stuck", refuses, rings([0, 1, 2, 3, 4], "0", "1")),
    ("five with a pattern of 2", refuses, rings([3, 4, 5, 6, 7], "01")),
    ("five with a pattern of 8", refuses, rings([0, 1, 3, 6, 7], "00010111", "01101001")),
    ("five that fail later", refuses_later, rings([1, 2, 3, 4, 5], "1", "01", at=f"@{LATER}")),
    ("four that fail, and one later", refuses_later,
     rings([0, 2, 5, 7], "0", "1", "01", "00010111") + rings([4], "0011", at=f"@{LATER}")),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("sim")
    parser.add_argument("card", help="an image of an SD card with the kernel")
    args = parser.parse_args()

    def attempt(numbered):
        seed, (name, action, options) = numbered
        began = time.monotonic()
        # The simulation could write to the card, but this kernel does not.
        line = SimLine([args.sim, "--sd", args.card, "--seed", str(seed), *options])
        try:
            board = Board(line, 60)
            said = wait_for(board, b"ask me\r\n", 300)
            at = int(re.search(rb"ready after (\d+)", said)[1])
            if action is refuses_later and at > LATER - 35:
                raise Error(f"ready after {at} ms, so the rings should not fail after {LATER}")
            ready = time.monotonic() - began
            got = action(board)
        except (Error, OSError) as error:
            print(f"FAIL {name}: {error}", flush=True)
            return None
        finally:
            line.process.kill()
            line.close()
        took = time.monotonic() - began
        print(f"PASS {name} ({took:.0f} s, ready after {ready:.0f} s, or {at} ms of its own)", flush=True)
        return got

    with concurrent.futures.ThreadPoolExecutor(min(len(CASES), os.cpu_count() or 1)) as pool:
        results = list(pool.map(attempt, enumerate(CASES)))
    if None in results:
        sys.exit(1)
    every = [answer for got in results for answer in got]
    if len(set(every)) != len(every):
        sys.exit("FAIL two simulations had the same answer")
    print(f"{len(CASES)} of {len(CASES)} passed, and all {len(every)} answers are different")


if __name__ == "__main__":
    main()
