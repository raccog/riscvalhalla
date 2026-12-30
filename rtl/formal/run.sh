#!/bin/bash
# Checks the core with riscv-formal: rtl/formal/run.sh [check...], for example `insn_add_ch0`
# or `reg_ch0`; without any, all of them. Results are in target/formal/riscvalhalla/checks/.
#
#   OSS_CAD_SUITE  where the OSS CAD Suite for Linux is, which runs in a container
#   RISCV_FORMAL   a checkout of riscv-formal, cloned if it is not given
#   OUT            where to work, instead of target/formal; two runs at once need two places
#   JOBS           how many checks run at once; each needs about 1 GB
#   LIMIT          seconds after which one is given up
#   DEPTH          the clock cycles after reset that are looked at, instead of those in checks.cfg
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-$here/../../target/formal}
suite=${OSS_CAD_SUITE:-$HOME/Prog/opt/ocs-dl/oss-cad-suite}
commit=c992aa61fdfe0846c5ed90324c596202a1c69b76

mkdir -p "$out"
out=$(cd "$out" && pwd)
source=${RISCV_FORMAL:-$out/riscv-formal}
if [ ! -d "$source" ]; then
  git clone -q https://github.com/YosysHQ/riscv-formal "$source"
  git -C "$source" checkout -q $commit
fi

# riscv-formal finds its files from ../.. of the folder that it is started in.
core=$out/riscvalhalla
rm -rf "$core"
mkdir -p "$core/rtl"
cp "$here"/../*.sv "$here"/*.sv "$here"/core.ys "$here"/checks.cfg "$core/rtl"
mv "$core/rtl/checks.cfg" "$core/rtl/wrapper.sv" "$core"
if [ -n "${DEPTH:-}" ]; then
  sed -i.bak -E "/^\[depth\]/,/^$/ s/[0-9]+ *$/$DEPTH/" "$core/checks.cfg"
fi

docker run --rm -i -v "$suite":/oss:ro -v "$source":/riscv-formal:ro -v "$core":/rf/cores/riscvalhalla \
  -w /rf/cores/riscvalhalla -e PATH=/oss/bin:/usr/bin:/bin \
  -e JOBS="${JOBS:-10}" -e LIMIT="${LIMIT:-3600}" debian:bookworm-slim bash -s -- "$@" <<'IN'
set -euo pipefail
cp -r /riscv-formal/checks /riscv-formal/insns /rf
# riscv-formal has no list of both extensions together.
sort -u /rf/insns/isa_rv64ib.txt /rf/insns/isa_rv64ic.txt > /rf/insns/isa_rv64ibc.txt
(cd rtl && yosys -q -s core.ys > yosys.log 2>&1 && mv core.il core_bits.il ..) || { tail rtl/yosys.log; exit 1; }
tabbypy3 ../../checks/genchecks.py > /dev/null
cd checks
# This one takes the other solver longer than 15 minutes.
sed -i 's/^btor btormc$/smtbmc bitwuzla/' pc_fwd_ch0.sby
# These need the unit that the others do without.
for insn in $(cat /rf/insns/isa_rv64ib.txt); do
  grep -qx "$insn" /rf/insns/isa_rv64i.txt || sed -i 's/core\.il$/core_bits.il/' "insn_${insn}_ch0.sby"
done
[ $# -gt 0 ] || set -- $(ls *.sby | sed 's/\.sby$//')

one() {
  start=$SECONDS
  # sby is told to expect failures too, so its exit status says nothing of them.
  if timeout "$LIMIT" sby -f "$1.sby" > "$1.log" 2>&1; then result=$(cut -d' ' -f1 "$1/status")
  elif [ $? = 124 ]; then result="gave up"
  else result="did not run, see its log"; fi
  echo "$1: $result, $((SECONDS - start)) s"
}
export -f one
printf '%s\n' "$@" | xargs -P "$JOBS" -I{} bash -c 'one {}' | tee results.txt
! grep -v ': PASS' results.txt > /dev/null
IN
