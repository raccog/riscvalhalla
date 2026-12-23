#!/usr/bin/env bash
set -euo pipefail

profiler="auto"
secs="5"
out_dir="target/profile"
bench="cpu"
top_n="25"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --profiler)
      profiler="$2"
      shift 2
      ;;
    --secs)
      secs="$2"
      shift 2
      ;;
    --out)
      out_dir="$2"
      shift 2
      ;;
    --bench)
      bench="$2"
      shift 2
      ;;
    --top)
      top_n="$2"
      shift 2
      ;;
    -h|--help)
      echo "Usage: $0 [--bench cpu|qsort|mm|xv6] [--secs N] [--profiler auto|sample|perf|samply|xctrace] [--out DIR] [--top N]"
      exit 0
      ;;
    *)
      echo "profile.sh: unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

if ! [[ "$secs" =~ ^[0-9]+$ ]]; then
  echo "profile.sh: --secs must be a non-negative integer, got: $secs" >&2
  exit 2
fi

if [[ "$profiler" == "auto" ]]; then
  case "$(uname -s)" in
    Darwin)
      profiler="sample"
      ;;
    Linux)
      if command -v perf >/dev/null 2>&1; then
        profiler="perf"
      elif command -v samply >/dev/null 2>&1; then
        profiler="samply"
      else
        echo "profile.sh: neither perf nor samply found in PATH" >&2
        exit 1
      fi
      ;;
    *)
      if command -v samply >/dev/null 2>&1; then
        profiler="samply"
      else
        echo "profile.sh: unsupported OS $(uname -s); install samply or set PROFILER" >&2
        exit 1
      fi
      ;;
  esac
fi

mkdir -p "$out_dir"

# Preserve frame pointers so sampling profilers get accurate call stacks
# without altering normal release/bench builds.
bin="$(
  RUSTFLAGS="-C force-frame-pointers=yes ${RUSTFLAGS:-}" \
    cargo bench --quiet --profile profiling --no-run --bench simulator --message-format=json \
  | python3 -c '
import json, sys
exe = ""
for line in sys.stdin:
    msg = json.loads(line)
    t = msg.get("target") or {}
    if msg.get("reason") == "compiler-artifact" and t.get("name") == "simulator" and "bench" in t.get("kind", []):
        exe = msg.get("executable") or ""
if not exe:
    sys.exit("profile.sh: failed to locate compiled simulator benchmark binary")
print(exe)
'
)"

bench_args=(--bench "$bench")
if (( secs > 0 )); then
  bench_args+=(--min-secs "$secs")
fi

# Cargo defaults to unpacked split-debuginfo on macOS; generating a .dSYM lets
# sample(1) and Instruments annotate frames with source file and line numbers.
if [[ "$(uname -s)" == "Darwin" ]] && command -v dsymutil >/dev/null 2>&1; then
  dsym_marker="$bin.dSYM/Contents/Info.plist"
  if [[ ! -f "$dsym_marker" || "$bin" -nt "$dsym_marker" ]]; then
    dsymutil "$bin" >/dev/null 2>&1 || true
  fi
fi

out_file="$out_dir/$bench.txt"

case "$profiler" in
  sample)
    if ! command -v sample >/dev/null 2>&1; then
      echo "profile.sh: macOS sample(1) not found in PATH" >&2
      exit 1
    fi

    raw_file="$(mktemp "${TMPDIR:-/tmp}/riscvalhalla-sample.XXXXXX")"
    sample_err="$(mktemp "${TMPDIR:-/tmp}/riscvalhalla-sample-err.XXXXXX")"
    bench_pid=""
    cleanup() {
      if [[ -n "$bench_pid" ]] && kill -0 "$bench_pid" 2>/dev/null; then
        kill "$bench_pid" 2>/dev/null || true
        wait "$bench_pid" 2>/dev/null || true
      fi
      rm -f "$raw_file" "$sample_err"
    }
    trap cleanup EXIT INT TERM

    "$bin" "${bench_args[@]}" &
    bench_pid=$!

    # Brief delay lets dyld finish mapping libraries before sample attaches;
    # if the benchmark exits immediately (e.g. missing ELF), surface its error.
    if (( secs > 0 )); then
      sleep 0.05
    fi
    if ! kill -0 "$bench_pid" 2>/dev/null; then
      wait "$bench_pid"
      bench_pid=""
      echo "profile.sh: benchmark exited too quickly to sample; increase PROFILE_SECS" >&2
      exit 1
    fi

    # -mayDie grabs symbol info up front and stops sampling as soon as the
    # benchmark exits, so max_secs only acts as a safety ceiling.
    max_secs=$(( secs + 300 ))
    sample_rc=0
    sample "$bench_pid" "$max_secs" 1 -mayDie -file "$raw_file" >/dev/null 2>"$sample_err" || sample_rc=$?

    bench_rc=0
    wait "$bench_pid" || bench_rc=$?
    bench_pid=""

    if (( bench_rc != 0 )); then
      exit "$bench_rc"
    fi
    if (( sample_rc != 0 )) || [[ ! -s "$raw_file" ]]; then
      cat "$sample_err" >&2
      exit "${sample_rc:-1}"
    fi

    if command -v c++filt >/dev/null 2>&1; then
      c++filt -n < "$raw_file" > "$out_file"
    else
      cp "$raw_file" "$out_file"
    fi

    python3 - "$out_file" "$bench" "$top_n" <<'PY'
import re, sys

path, name, top_n = sys.argv[1], sys.argv[2], int(sys.argv[3])
total = 0
entries = []
section = None

with open(path, encoding="utf-8", errors="replace") as f:
    for line in f:
        if line.startswith("Call graph:"):
            section = "graph"
            continue
        if line.startswith("Total number in stack"):
            section = "total"
            continue
        if line.startswith("Sort by top of stack"):
            section = "top"
            continue
        if section == "graph":
            m = re.match(r"^    (\d+) Thread_", line)
            if m:
                total += int(m.group(1))
        elif section == "top":
            if not line.strip():
                if entries:
                    break
                continue
            m = re.match(r"^\s+(.+?)\s+(\d+)\s*$", line)
            if m:
                entries.append((int(m.group(2)), m.group(1)))

print()
print(f"Top functions by self time ({name}, {total} samples):")
if not entries or total == 0:
    print("  (no functions with >= 5 samples; increase PROFILE_SECS)")
else:
    for count, sym in entries[:top_n]:
        pct = 100.0 * count / total
        print(f"  {pct:5.1f}%  {count:6d}  {sym}")
print(f"Full call graph: {path}")
PY
    ;;

  perf)
    if ! command -v perf >/dev/null 2>&1; then
      echo "profile.sh: perf not found in PATH" >&2
      exit 1
    fi
    perf_data="$out_dir/$bench.perf.data"
    perf record -F 999 -g --call-graph fp -o "$perf_data" -- "$bin" "${bench_args[@]}"
    perf report --stdio --no-children -n --percent-limit 0.5 -i "$perf_data" > "$out_file"
    echo
    head -n $(( top_n + 15 )) "$out_file"
    echo "Full report: $out_file (raw data: $perf_data)"
    ;;

  samply)
    if ! command -v samply >/dev/null 2>&1; then
      echo "profile.sh: samply not found in PATH (install with: cargo install samply)" >&2
      exit 1
    fi
    samply record -- "$bin" "${bench_args[@]}"
    ;;

  xctrace)
    trace_dir="$out_dir/$bench.trace"
    rm -rf "$trace_dir"
    xcrun xctrace record --template 'Time Profiler' --output "$trace_dir" --launch -- "$bin" "${bench_args[@]}"
    echo "Instruments trace saved to $trace_dir"
    ;;

  *)
    echo "profile.sh: unknown profiler '$profiler' (expected auto, sample, perf, samply, or xctrace)" >&2
    exit 2
    ;;
esac
