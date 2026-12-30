#!/usr/bin/env python3
"""Proves that the coherent caches in rtl/ keep the rules in caches_check.sv.

By induction: the rules and lemmas hold in the first cycle after reset, and if they hold in a
cycle, they do in the next. Each run watches one set, doubleword and bit, of a line with any
tag; all else in the caches is arbitrary. By default it takes 64 runs, so that every set, every
doubleword and every bit has its turn once. With --bugs it breaks the caches in several ways
instead. Each time the proof must fail, and random simulation from reset must break a rule or
at least a lemma, as proof that what the model checker found can happen.

It needs the OSS CAD Suite (yosys with slang, and rIC3), in OSS_CAD_SUITE or the PATH.
--bugs and --simulate need Verilator too.
"""

import argparse
import concurrent.futures as futures
import os
import pathlib
import shutil
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent
OUT = ROOT / "target" / "formal"
RTL = ["riscv_pkg", "cache_ram", "dcache", "icache", "coherent_bus", "memory_system"]
HARNESS = ["l2_model", "caches_check", "formal_top"]

RULES = [
    "a copy that may be written to is the only one",
    "a read gives the last write",
    "two cores do not write to a line in one cycle",
    "a line is in one way of a cache only",
    "no other core writes between the halves of an AMO",
    "an SC writes only if no other core has since the LR",
    "an SC fails only if another core has written (not a must)",
    "an access fault comes where there is no memory, and only there",
    "a fetch gives nothing from before the last FENCE.I",
    "an answer comes only when one is due",
]
LEMMAS = 29
REACH = [
    "a core reads what another wrote",
    "both cores have the line",
    "an SC succeeds",
    "an SC fails because of the other core",
    "an AMO writes",
    "a fetch after a write",
    "an access fault",
    "a core reads its own write after losing the line",
]
NAMES = [f"rule {i}" for i in range(10)] + [f"lemma {i}" for i in range(LEMMAS)] + REACH
OPTIONAL = 6

# What is changed, in which file, and the rules of which one must then be seen broken.
BUGS = [
    ("another cache can take the line within an AMO", "dcache",
     "locked_q <= op_q == DMEM_AMO && !we_q;", "locked_q <= 1'b0;"),
    ("a cache that shares a line still thinks it has it alone", "dcache",
     "if (snoop_op == BUS_READ) state_next = LINE_SHARED;",
     "if (snoop_op == BUS_READ) state_next = LINE_EXCLUSIVE;"),
    ("a line passed between caches is not written to memory", "coherent_bus",
     "copy_q       <= dirty && req_q.op == BUS_READ;", "copy_q       <= 1'b0;"),
    ("an upgrade does not end the other core's reservation", "dcache",
     "snoop_op inside {BUS_WRITE, BUS_UPGRADE} && reserved_here", "snoop_op == BUS_WRITE && reserved_here"),
    ("a line is had alone though another core has reserved it", "dcache",
     "snoop_shared <= snoop_match != '0 || reserved_here;", "snoop_shared <= snoop_match != '0;"),
    ("a load right after a store reads the RAM too early", "dcache",
     "assign after_store = valid_q", "assign after_store = 1'b0 && valid_q"),
    ("a load uses a doubleword read before it came", "dcache",
     "assign data_ok = data_ready_q && (read_came_q || !in_fill);", "assign data_ok = data_ready_q;"),
    ("a line keeps its place while it is evicted", "dcache",
     "else if (bus_grant && cacheable && match == '0) state_we = victim;", ""),
    ("a line that does not exist is kept", "dcache",
     "assign install = done && !fill_io_q && !done_err;", "assign install = done && !fill_io_q;"),
    ("FENCE.I does not stop a line that is on its way", "icache",
     "&& !done_err && !flush && !flushed_q;", "&& !done_err;"),
    ("a fetch uses a doubleword read before it came", "icache",
     "      && (read_came_q || !in_fill);", ";"),
]


def tool(name):
    suite = os.environ.get("OSS_CAD_SUITE")
    found = f"{suite}/bin/{name}" if suite else shutil.which(name)
    if not found or not os.access(found, os.X_OK):
        sys.exit(f"{name} not found: set OSS_CAD_SUITE to the folder of the OSS CAD Suite")
    return found


def model(name, rtl, place, induction):
    """Writes the caches as an and-inverter graph, with an output for each of NAMES."""
    set_, word, bit = place
    files = [rtl / f"{f}.sv" for f in RTL] + [HERE / f"{f}.sv" for f in HARNESS]
    # Values that are unknown or have no driver become inputs: anything, in every cycle.
    free = "setundef -anyseq\ndelete t:$anyseq\nsetundef -undriven -expose"
    script = OUT / f"{name}.ys"
    script.write_text(f"""
read_slang --allow-use-before-declare --top formal_top -G INDUCTION={int(induction)} \
-G SET={set_} -G WORD={word} -G BIT={bit} {' '.join(map(str, files))}
hierarchy -check
flatten
proc
chformal -lower
opt
memory_nordff
memory_collect
opt
techmap -autoproc -D SET={set_} -D WORD={word} -map {HERE}/mem_abstract.v
select -assert-none t:$mem*
opt
check
{free}
opt -full
techmap
opt -fast
opt_clean
dffunmap
simplemap
aigmap
{free}
opt_clean
write_aiger {OUT}/{name}.aig
""")
    run = subprocess.run([tool("yosys"), "-q", script], capture_output=True, text=True)
    if run.returncode:
        sys.exit(f"yosys failed on {script}:\n{run.stdout[-2000:]}{run.stderr[-2000:]}")
    return OUT / f"{name}.aig"


def only(aig, wanted):
    """The same model with one output, 1 when any of the wanted ones is."""
    data = aig.read_bytes()
    head, rest = data.split(b"\n", 1)
    fields = [int(x) for x in head.split()[1:]] + [0] * 4
    m, i, l, o, a, b, c = fields[:7]
    assert o == len(NAMES) and b == 0
    lines = rest.split(b"\n", l + o + c)
    latches, outputs, constraints = lines[:l], lines[l:l + o], lines[l + o:l + o + c]
    ands = lines[l + o + c]
    if len(wanted) > 1:  # more gates, at the end of the others: not(and of nots)
        # What follows the gates (symbols, a comment) has to go.
        at = 0
        for _ in range(2 * a):
            while ands[at] & 128:
                at += 1
            at += 1
        ands = bytearray(ands[:at])

        def number(x):
            while x > 127:
                ands.append(x & 127 | 128)
                x >>= 7
            ands.append(x)

        none = int(outputs[wanted[0]]) ^ 1
        for w in wanted[1:]:
            m, a = m + 1, a + 1
            high, low = sorted((none, int(outputs[w]) ^ 1), reverse=True)
            number(2 * m - high)
            number(high - low)
            none = 2 * m
        output = b"%d" % (none ^ 1)
    else:
        output = outputs[wanted[0]]
    path = aig.with_name(f"{aig.name[:-4]}-{'-'.join(map(str, wanted))}"[:80] + ".aig")
    path.write_bytes(b"aig %d %d %d 1 %d 0 %d\n" % (m, i, l, a, c)
                     + b"\n".join(latches + [output] + constraints) + b"\n" + bytes(ands))
    return path


def reachable(aig, wanted, cycles, limit):
    """Whether one of the wanted outputs can be 1 within so many cycles; None if out of time."""
    path = only(aig, wanted)
    command = [tool("rIC3"), path, "-e", "bmc", "--end", str(cycles)]
    try:
        run = subprocess.run(command, capture_output=True, text=True, timeout=limit)
    except subprocess.TimeoutExpired:
        return None
    finally:
        path.unlink()
    answer = run.stdout.strip()
    if answer == "SAT":
        return True
    if answer == "UNKNOWN" and f"bmc reached bound {cycles}, stopping search" in run.stderr:
        return False
    sys.exit(f"rIC3 did not finish on {path}:\n{run.stdout[-1000:]}{run.stderr[-2000:]}")


def prove(args, pool):
    must = [i for i in range(10 + LEMMAS) if i != OPTIONAL]
    covers = range(10 + LEMMAS, len(NAMES))
    places = [(s, s % 8, s * 9 % 64) for s in range(64)]
    if args.set is not None:
        places = [places[args.set]]
    wrong = 0
    with futures.ThreadPoolExecutor(max(1, args.jobs // 4)) as models:
        def both(place):
            name = "set%d" % place[0]
            return (model(name + "-start", args.rtl, place, False),
                    model(name + "-step", args.rtl, place, True))
        for place, aigs in zip(places, models.map(both, places)):
            start, step = aigs
            jobs = {pool.submit(reachable, start, must, 1, args.limit): "the first cycle"}
            for i in must:
                jobs[pool.submit(reachable, step, [i], 1, args.limit)] = NAMES[i]
            # If the lemmas ruled out all that the caches do, they would prove nothing.
            can = {pool.submit(reachable, step, [i], 1, args.limit): NAMES[i] for i in covers}
            bad = [f"{jobs[j]}: {'out of time' if j.result() is None else 'can fail'}"
                   for j in jobs if j.result() is not False]
            bad += [f"never: {can[j]}" for j in can if j.result() is not True]
            print("set %2d, doubleword %d, bit %2d: %s" % (*place, "; ".join(bad) or "proved"),
                  flush=True)
            wrong += bool(bad)
            for aig in aigs:
                for file in OUT.glob(f"{aig.name[:-4]}.*"):
                    file.unlink()
    if wrong:
        return 1
    print(f"\nFor {len(places)} places watched, with two cores and lines with any tag, in all "
          "cycles after reset:")
    for i, rule in enumerate(RULES):
        if i != OPTIONAL:
            print(f"  {rule}")
    return 0


def simulate(rtl, name, runs):
    """What sim.cpp says of so many random runs, and whether all was well."""
    files = [rtl / f"{f}.sv" for f in RTL] + [HERE / f"{f}.sv" for f in HARNESS[:2]]
    build = subprocess.run(
        ["verilator", "--cc", "--exe", "--build", "-j", "4", "-O3", "-Wno-UNUSEDPARAM", "-Wno-fatal",
         "--top-module", "caches_check", "--Mdir", OUT / name, *files, HERE / "sim.cpp"],
        capture_output=True, text=True)
    if build.returncode:
        sys.exit(f"verilator failed:\n{build.stderr[-3000:]}")
    run = subprocess.run([OUT / name / "Vcaches_check", str(runs)], capture_output=True, text=True)
    return run.stdout, run.returncode == 0


def find_bugs(args, pool):
    must = [i for i in range(10 + LEMMAS) if i != OPTIONAL]

    def look(number):
        name, file, old, new = BUGS[number]
        rtl = OUT / f"bug{number}-rtl"
        shutil.copytree(args.rtl, rtl, dirs_exist_ok=True)
        text = (rtl / f"{file}.sv").read_text()
        if text.count(old) != 1:
            sys.exit(f"cannot make the bug '{name}': {file}.sv has changed")
        (rtl / f"{file}.sv").write_text(text.replace(old, new))
        step = model(f"bug{number}", rtl, (0, 0, 0), True)
        fails = [NAMES[i] for i in must if reachable(step, [i], 1, args.limit)]
        said, _ = simulate(rtl, f"bug{number}-sim", args.runs)
        seen = [line.replace(" wrong:", " broken:").split(" broken:")[0] for line in said.splitlines()
                if line.startswith(("rule ", "lemma ")) and not line.startswith(f"rule {OPTIONAL} ")]
        return name, fails, sorted(seen, key=NAMES.index)

    wrong = 0
    for name, fails, broken in pool.map(look, range(len(BUGS))):
        print(f"{name}\n  the proof fails at: {', '.join(fails) or 'NOTHING'}\n"
              f"  simulation breaks:  {', '.join(broken) or 'NOTHING'}", flush=True)
        wrong += not (fails and broken)
    return int(wrong > 0)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--rtl", type=pathlib.Path, default=ROOT / "rtl")
    parser.add_argument("--set", type=int, choices=range(64), metavar="0-63", help="only this one")
    parser.add_argument("--bugs", action="store_true", help="break the caches and see that it is noticed")
    parser.add_argument("--simulate", action="store_true", help="only simulate, at random")
    parser.add_argument("--runs", type=int, default=5000, help="how many times to simulate")
    parser.add_argument("--limit", type=int, default=600, help="seconds for each question")
    parser.add_argument("--jobs", type=int, default=os.cpu_count() // 2)
    args = parser.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    if args.simulate:
        said, well = simulate(args.rtl, "sim", args.runs)
        print(said, end="")
        return int(not well)
    with futures.ThreadPoolExecutor(args.jobs) as pool:
        return (find_bugs if args.bugs else prove)(args, pool)


if __name__ == "__main__":
    sys.exit(main())
