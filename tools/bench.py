#!/usr/bin/env python3
"""Run the bare-metal CoreMark and Dhrystone (bench/) and print their scores.

    tools/bench.py sim LABEL SIM [SIM-ARGS...] -- ELF...
        each ELF on an RTL testbench (obj_dir/rtl/core/sim or system/sim),
        all at once; the UART output comes back through the testbench's -v
    tools/bench.py board PORT BIN... [--mhz 48]
        each raw image on the Nexys A7 through its boot ROM
        (rtl/fpga/bootrom.S), one after another

A program prints `BENCH coremark iterations=N cycles=C` or `BENCH dhrystone
runs=N cycles=C` (C from mcycle around the timed part) and then `BENCH
done`; on the board it then resets the core into the boot ROM through the
test finisher, so the next image loads without reprogramming. CoreMark/MHz
is N * 1e6 / C; DMIPS/MHz is N * 1e6 / (C * 1757), 1757 being the VAX
11/780's Dhrystones per second. CoreMark must also report "Correct operation
validated" (or, under 10 s, only the 10 s rule as its error).
"""
import importlib.util
import os
import re
import subprocess
import sys
import time

BENCH = re.compile(rb"BENCH (coremark|dhrystone) (?:iterations|runs)=(\d+) cycles=(\d+)")


def score(name, out):
    m = BENCH.search(out)
    if not m:
        tail = out[-400:].decode(errors="replace")
        return f"{name}: no BENCH line\n{tail}", False
    kind, n, cycles = m.group(1).decode(), int(m.group(2)), int(m.group(3))
    if kind == "coremark":
        ok = b"Correct operation validated" in out or (
            b"Must execute for at least 10 secs" in out and re.search(rb"\[0\]crclist\s*: 0xe714", out))
        per_mhz = n * 1e6 / cycles
        unit = "CoreMark/MHz"
    else:
        ok = b"Str_2_Loc:           DHRYSTONE PROGRAM, 2'ND STRING" in out
        per_mhz = n * 1e6 / cycles / 1757
        unit = "DMIPS/MHz"
    return (kind, n, cycles, per_mhz, unit, ok), ok


def report(label, rows, mhz=None):
    for name, r in rows:
        if isinstance(r, str):
            print(f"{label:<28} {r}")
            continue
        kind, n, cycles, per_mhz, unit, ok = r
        line = (f"{label:<28} {kind:<10} {n:>9} x {cycles / n:>10.1f} cycles  "
                f"{per_mhz:6.3f} {unit}")
        if mhz:
            absolute = per_mhz * mhz
            line += f"  = {absolute:.1f} {'CoreMark' if kind == 'coremark' else 'DMIPS'} at {mhz:g} MHz"
        if not ok:
            line += "  (OUTPUT NOT VALIDATED)"
        print(line)


def sim(argv):
    label, rest = argv[0], argv[1:]
    split = rest.index("--")
    cmd, elfs = rest[:split], rest[split + 1:]
    procs = [(elf, subprocess.Popen(cmd + ["-v", "--max-cycles", "1000000000", elf],
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT)) for elf in elfs]
    rows, good = [], True
    for elf, p in procs:
        out, _ = p.communicate()
        r, ok = score(os.path.basename(elf), out)
        good &= ok and p.returncode == 0
        rows.append((elf, r))
    report(label, rows)
    return good


def board(argv):
    mhz = 48.0
    if "--mhz" in argv:
        i = argv.index("--mhz")
        mhz = float(argv[i + 1])
        argv = argv[:i] + argv[i + 2:]
    import serial
    here = os.path.dirname(os.path.abspath(__file__))
    spec = importlib.util.spec_from_file_location("fpga_load", os.path.join(here, "fpga-load.py"))
    fl = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fl)
    port_name, images = argv[0], argv[1:]
    rows, good = [], True
    for path in images:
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
            # The ROM's banner follows the finisher's reset; let it pass.
            time.sleep(0.2)
            port.reset_input_buffer()
        print(f"{os.path.basename(path)}: {time.time() - start:.1f} s on the board", file=sys.stderr)
        r, ok = score(os.path.basename(path), out)
        good &= ok
        rows.append((path, r))
    report("board", rows, mhz)
    return good


def main():
    if len(sys.argv) < 3 or sys.argv[1] not in ("sim", "board"):
        sys.exit(__doc__)
    ok = (sim if sys.argv[1] == "sim" else board)(sys.argv[2:])
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
