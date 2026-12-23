#!/usr/bin/env python3
"""Runs CoreMark and Dhrystone (bench/) through the boot ROM and prints their scores.

    tools/bench.py --port /dev/ttyUSB1 target/bench/rtl/coremark-1500.elf ...
    tools/bench.py --sim target/soc/sim/Vsoc target/bench/rtl/coremark-10.elf ...

A program prints `BENCH <name> passes=N cycles=C`, with C from mcycle around the timed
part. CoreMark/MHz is N * 1e6 / C, and DMIPS/MHz is N * 1e6 / (C * 1757): a VAX 11/780
did 1757 Dhrystones a second.
"""
import argparse
import os
import re
import sys

import board

LINE = re.compile(r"BENCH (coremark|dhrystone) passes=(\d+) cycles=(\d+)")
MHZ = 48


def right(name, output):
    """Whether the benchmark found its own results right."""
    if name == "coremark":
        # A run of less than 10 s has that as its only error, and is not a valid score.
        return "Correct operation validated" in output or (
            "Must execute for at least 10 secs" in output
            and re.search(r"\[0\]crcfinal", output) is not None
            and "ERROR! list crc" not in output
            and "ERROR! matrix crc" not in output
            and "ERROR! state crc" not in output)
    return "Str_2_Loc:           DHRYSTONE PROGRAM, 2'ND STRING" in output


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    where = parser.add_mutually_exclusive_group(required=True)
    where.add_argument("--port")
    where.add_argument("--sim")
    parser.add_argument("--timeout", type=float, default=600)
    parser.add_argument("--verbose", action="store_true", help="show what the programs print")
    parser.add_argument("file", nargs="+")
    args = parser.parse_args()

    failed = False
    for path in args.file:
        line = board.SerialLine(args.port) if args.port else board.SimLine(args.sim.split())
        try:
            passed, output = board.test(board.Board(line, args.timeout), path)
        except (board.Error, OSError) as error:
            passed, output = False, str(error)
        finally:
            line.close()
        if args.verbose:
            print(output.replace("\r", ""))
        found = LINE.search(output)
        if not passed or not found:
            print(f"{os.path.basename(path)}: FAIL\n{output}")
            failed = True
            continue
        name, passes, cycles = found[1], int(found[2]), int(found[3])
        score = passes * 1e6 / cycles
        unit = "CoreMark"
        if name == "dhrystone":
            score /= 1757
            unit = "DMIPS"
        print(f"{name:<10} {passes:>8} passes of {cycles / passes:>9.1f} cycles: "
              f"{score:.3f} {unit}/MHz, {score * MHZ:.1f} {unit} at {MHZ} MHz, "
              f"{cycles / MHZ / 1e6:.1f} s", flush=True)
        if not right(name, output):
            print(f"{name}: WRONG RESULTS\n{output}")
            failed = True
    sys.exit(failed)


if __name__ == "__main__":
    main()
