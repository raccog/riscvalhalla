#!/usr/bin/env python3
"""What Zimt memory tagging costs on the bare-metal programs (make zimt-overhead).

Runs each program under obj_dir/release/simulate with and without --zimt
(--ram 8) and prints, per program:

  instructions  steps retired; for zimt_bench also the -DZIMT_NOTAG build,
                whose allocator has no tagging instructions at all
  acc/ins       U-mode data accesses per instruction
  checked       the share of U-mode accesses that were tag-checked (the
                rest are based on sp, which Zimt never checks)
  tag rd/wr     tag-table bytes read and written, per 100 data accesses
  table         tag-table pages written, against the memory they tag
  MIPS          the simulator's speed off and on (best of --reps runs)

Untagged programs (riscv-tests' benchmarks) carry no tag instructions: under
--zimt with satp Bare every non-sp access is checked against tag 0, so
they show the cost of the checks alone.

With --boot it times Linux to init's prompt instead (obj_dir/release/machine
--stop-at), from boot/: the usual kernel without and with --zimt, and the
KASAN kernel (KASAN=1 linux/build.sh) with KASAN's KUnit suite off: without
Zimt (KASAN finds no tagging and stays off), with kasan=off and on, and as make boot-kasan runs it, KUnit included.
"""
import argparse
import re
import subprocess
import sys
import time

SIM = "obj_dir/release/simulate"
ELF = "obj_dir/zimt-elf/{}.elf"
BMARKS = ["dhrystone", "median", "qsort", "rsort", "towers", "vvadd", "multiply", "memcpy"]


def run(elf, zimt, reps):
    args = [SIM, "--ram", "8", "--max-steps", "2000000000"] + (["--zimt"] if zimt else []) + [elf]
    best, out = None, ""
    for _ in range(reps):
        start = time.perf_counter()
        out = subprocess.run(args, capture_output=True, text=True).stdout
        took = time.perf_counter() - start
        best = took if best is None else min(best, took)
    if ": PASS" not in out:
        sys.exit(f"{elf}{' --zimt' if zimt else ''} did not pass:\n{out}")
    r = {"secs": best, "out": out}
    r["steps"] = int(re.search(r"steps: (\d+)", out).group(1))
    for key, pat in [
        ("checked", r"(\d+) checked accesses, (\d+) tag loads, (\d+) tag stores"),
        ("seen", r"(\d+) accesses with tagging on: (\d+) sp-based"),
        ("pages", r"tag table: (\d+) pages written"),
        ("insns", r"(\d+) settag \((\d+) chunks\), (\d+) checktag, (\d+) gentag"),
    ]:
        m = re.search(pat, out)
        r[key] = tuple(map(int, m.groups())) if m else None
    for phase in ("churn", "tree"):
        m = re.search(phase + r":\s+(\d+) instructions", out)
        if m:
            r[phase] = int(m.group(1))
    r["mips"] = r["steps"] / best / 1e6
    return r


MACHINE = "obj_dir/release/machine"
DTS = "dts/riscvalhalla.dts"
ZIMT_SED = ["-e", "s/_zimop_/_zimop_zimt_/", "-e", "s/_svade_/_svade_svatag_/",
            "-e", 's/"zimop",/"zimop", "zimt",/', "-e", 's/"svade",/"svade", "svatag",/']
BOOTS = [
    # name, kernel, firmware, Zimt's tree and --zimt, extra bootargs
    ("Linux", "boot/Image", "boot/fw_jump.bin", False, ""),
    ("Linux, --zimt", "boot/Image", "boot/fw_jump-zimt.bin", True, ""),
    ("KASAN kernel, no Zimt", "boot/Image-kasan", "boot/fw_jump.bin", False, "kunit.enable=0"),
    ("KASAN kernel, kasan=off", "boot/Image-kasan", "boot/fw_jump-kasan.bin", True,
     "kunit.enable=0 kasan=off"),
    ("KASAN (HW tags)", "boot/Image-kasan", "boot/fw_jump-kasan.bin", True, "kunit.enable=0"),
    ("KASAN + KUnit tests", "boot/Image-kasan", "boot/fw_jump-kasan.bin", True, ""),
]


def dtb(zimt, extra):
    """The platform's tree, Zimt's if asked, with extra bootargs."""
    name = f"obj_dir/zimt-overhead-{'zimt' if zimt else 'plain'}-{abs(hash(extra)) % 10**8}.dtb"
    text = subprocess.run(["sed"] + (ZIMT_SED if zimt else ["-e", ""]) + [DTS],
                          capture_output=True, text=True, check=True).stdout
    if extra:
        text = text.replace('bootargs = "earlycon=sbi console=ttyS0', 'bootargs = "earlycon=sbi console=ttyS0 ' + extra)
    subprocess.run(["dtc", "-I", "dts", "-O", "dtb", "-o", name, "-"], input=text,
                   text=True, check=True, capture_output=True)
    return name


def boot(kernel, firmware, zimt, extra, reps):
    args = [MACHINE, "-v", "--stop-at", "Type help.", "--dtb", dtb(zimt, extra),
            "--kernel", kernel] + (["--zimt"] if zimt else []) + [firmware]
    best = None
    for _ in range(reps):
        p = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, text=True)
        if p.returncode != 0:
            sys.exit(f"{' '.join(args)}: exit {p.returncode}\n{p.stderr[-2000:]}")
        m = re.search(r"machine: (\d+) steps \((\d+) skipped idle\) in ([\d.]+) s, ([\d.e-]+) s of it asleep; ([\d.]+) MIPS", p.stderr)
        r = {"ran": int(m.group(1)) - int(m.group(2)), "secs": float(m.group(3)) - float(m.group(4)),
             "mips": float(m.group(5)), "err": p.stderr}
        if best is None or r["secs"] < best["secs"]:
            best = r
    z = re.search(r"(\d+) checked accesses, (\d+) tag loads, (\d+) tag stores", best["err"])
    best["tags"] = tuple(map(int, z.groups())) if z else (0, 0, 0)
    z = re.search(r"instructions: (\d+) settag \((\d+) chunks\), (\d+) checktag, (\d+) gentag, (\d+) addtag", best["err"])
    best["insns"] = tuple(map(int, z.groups())) if z else None
    z = re.search(r"(\d+) accesses with tagging on", best["err"])
    best["seen"] = int(z.group(1)) if z else 0
    z = re.search(r"tag table: (\d+) pages written", best["err"])
    best["pages"] = int(z.group(1)) if z else 0
    return best


def boots(reps):
    hdr = (f"{'boot to the prompt':<26}{'instrs':>12}{'vs Linux':>10}{'checked':>11}"
           f"{'tag rd':>10}{'tag wr':>9}{'settag':>9}{'table':>8}{'MIPS':>7}{'secs':>7}")
    print(hdr)
    print("-" * len(hdr))
    base = None
    for name, kernel, firmware, zimt, extra in BOOTS:
        r = boot(kernel, firmware, zimt, extra, reps)
        base = base or r["ran"]
        checked, loads, stores = r["tags"]
        settags = r["insns"][0] if r["insns"] else 0
        print(f"{name:<26}{r['ran']:>12}{r['ran'] / base:>9.2f}x{checked:>11}{loads:>10}{stores:>9}"
              f"{settags:>9}{r['pages'] * 4:>7}K{r['mips']:>7.1f}{r['secs']:>7.2f}")
    print("\ninstrs: steps run to init's prompt (idle skipped); checked, tag rd/wr:"
          " accesses checked and tag-table bytes read and written;\nsettag:"
          " settag instructions run; table: tag-table memory written to")


def pct(a, b):
    return f"{100.0 * a / b:.1f}%" if b else "-"


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--reps", type=int, default=3, help="timed runs of each, best kept")
    ap.add_argument("--boot", action="store_true", help="time Linux boots instead")
    opts = ap.parse_args()
    if opts.boot:
        boots(opts.reps)
        return

    rows = []
    bench_notag = run(ELF.format("zimt_bench_notag"), False, opts.reps)
    for name in ["zimt_bench"] + ["bmark-" + b for b in BMARKS]:
        off = run(ELF.format(name), False, opts.reps)
        on = run(ELF.format(name), True, opts.reps)
        rows.append((name, off, on))

    print("Instructions (tagging allocator, zimt_bench):")
    t_off = next(r for r in rows if r[0] == "zimt_bench")[1]
    t_on = next(r for r in rows if r[0] == "zimt_bench")[2]
    for phase in ("churn", "tree"):
        base = bench_notag[phase]
        print(f"  {phase:6} no tag code {base:>10}  tag code, --zimt {t_on[phase]:>10}"
              f"  (+{pct(t_on[phase] - base, base)}; without --zimt {t_off[phase]})")
    s, chunks, ct, gt = t_on["insns"]
    print(f"  executed: {s} settag ({chunks} chunks), {ct} checktag, {gt} gentag\n")

    hdr = (f"{'program':<18}{'steps':>11}{'acc/ins':>8}{'checked':>9}{'tag rd':>8}{'tag wr':>8}"
           f"{'table':>14}{'MIPS off':>10}{'MIPS on':>9}{'slowdown':>10}")
    print(hdr)
    print("-" * len(hdr))
    for name, off, on in rows:
        checked, loads, stores = on["checked"]
        seen, sp = on["seen"]
        pages = on["pages"][0]
        table = f"{pages * 4}K/{pages * 128}K" if pages else "0"
        print(f"{name:<18}{on['steps']:>11}{seen / on['steps']:>8.2f}{pct(checked, seen):>9}"
              f"{100.0 * loads / seen if seen else 0:>8.1f}{100.0 * stores / seen if seen else 0:>8.1f}"
              f"{table:>14}{off['mips']:>10.1f}{on['mips']:>9.1f}"
              f"{off['mips'] / on['mips']:>9.2f}x")
    print("\nacc/ins: U-mode data accesses per instruction; checked: their share"
          " tag-checked (sp-based ones never are);\ntag rd / tag wr: tag-table bytes"
          " read and written per 100 data accesses; table: tag pages written /"
          " memory they tag")


if __name__ == "__main__":
    main()
