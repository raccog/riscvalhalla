#!/usr/bin/env python3
"""Run bench/vec/vbench.c (the vector unit against scalar code) and tabulate it.

    tools/vbench.py sim LABEL SIM [SIM-ARGS...] -- ELF
        on an RTL testbench (obj_dir/rtl/core/sim or system/sim)
    tools/vbench.py board PORT BIN
        bare metal on the Nexys A7 through its boot ROM, as tools/bench.py
    tools/vbench.py parse LABEL [FILE]
        tabulate VBENCH lines already captured (a Linux run's console log)

The program prints a line per kernel and size,
`VBENCH memcpy 4096 scalar=C/I vector=C/I speedup=S ok`, cycles over
instructions retired, the best of a few timed runs after a warm-up; this
prints them as a table and fails if any says MISMATCH or none came.
"""
import importlib.util
import os
import re
import subprocess
import sys
import time

LINE = re.compile(rb"VBENCH (\w+) (\d+) scalar=(\d+)/(\d+) vector=(\d+)/(\d+) speedup=[\d.]+ (ok|MISMATCH)")
START = re.compile(rb"VBENCH start (VLEN=\d+ counters=\w+ reps=\d+)")


def table(label, out):
    rows = [m.groups() for m in LINE.finditer(out)]
    start = START.search(out)
    print(f"{label}: {start.group(1).decode() if start else 'no start line'}")
    print(f"  {'kernel':<10} {'bytes':>6} {'scalar cyc':>11} {'vector cyc':>11} {'speedup':>8}"
          f" {'scalar ins':>11} {'vector ins':>11}")
    good = bool(rows)
    for name, n, sc, si, vc, vi, ok in rows:
        sc, si, vc, vi = int(sc), int(si), int(vc), int(vi)
        flag = "" if ok == b"ok" else "  MISMATCH"
        good &= ok == b"ok"
        ins = (f" {si:>11} {vi:>11}" if si else "")
        print(f"  {name.decode():<10} {int(n):>6} {sc:>11} {vc:>11} {sc / vc:>7.2f}x{ins}{flag}")
    if not rows:
        print(out[-600:].decode(errors="replace"))
    return good


def sim(argv):
    label, rest = argv[0], argv[1:]
    split = rest.index("--")
    cmd, elfs = rest[:split], rest[split + 1:]
    good = True
    for elf in elfs:
        p = subprocess.run(cmd + ["-v", "--max-cycles", "2000000000", elf],
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        good &= table(label, p.stdout) and p.returncode == 0
    return good


def board(argv):
    import serial
    here = os.path.dirname(os.path.abspath(__file__))
    spec = importlib.util.spec_from_file_location("fpga_load", os.path.join(here, "fpga-load.py"))
    fl = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fl)
    port_name, path = argv[0], argv[1]
    data = open(path, "rb").read()
    with serial.Serial(port_name, fl.LOADER_BAUD, timeout=2) as port:
        fl.probe(port)
        fl.load(port, fl.RAM_BASE, data, os.path.basename(path))
        port.write(b"J" + fl.RAM_BASE.to_bytes(8, "little") + (0).to_bytes(8, "little"))
        port.flush()
        port.baudrate = fl.CONSOLE_BAUD
        port.timeout = 0.5
        out, start = b"", time.time()
        while time.time() - start < 600 and b"BENCH done" not in out and b"BENCH trap" not in out:
            out += port.read(4096)
        time.sleep(0.2)
        port.reset_input_buffer()
    return table("board, bare metal", out)


def parse(argv):
    label = argv[0]
    data = open(argv[1], "rb").read() if len(argv) > 1 else sys.stdin.buffer.read()
    return table(label, data)


def main():
    modes = {"sim": sim, "board": board, "parse": parse}
    if len(sys.argv) < 3 or sys.argv[1] not in modes:
        sys.exit(__doc__)
    sys.exit(0 if modes[sys.argv[1]](sys.argv[2:]) else 1)


if __name__ == "__main__":
    main()
