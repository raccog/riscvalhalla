#!/bin/bash
# Synthesize the core for the Artix-7 A100T (xc7a100tcsg324-1) and place it,
# printing nextpnr's fmax estimate after placement. nextpnr's router does
# not converge on this part, so the estimate is the number we go by.
#
#   OSS_CAD_SUITE=/path/to/oss-cad-suite rtl/fpga/place.sh [outdir] [seed]
#
# Needs Docker. Synthesis is Yosys with the slang plugin from OSS CAD Suite
# (a linux build matching Docker's architecture: linux-arm64 on Apple
# silicon), run in debian:bookworm-slim; placement is nextpnr-himbaechel from
# regymm/openxc7:202611 (amd64, emulated; about ten minutes). The outdir
# (default obj_dir/fpga) gets synth.log, hier.txt (resources by module),
# xc7.json, pnr.log (with the slack histogram) and placed.json.
set -euo pipefail
REPO=$(cd "$(dirname "$0")/../.." && pwd)
OUT=$(mkdir -p "${1:-$REPO/obj_dir/fpga}" && cd "${1:-$REPO/obj_dir/fpga}" && pwd)
SEED=${2:-1}
: "${OSS_CAD_SUITE:?set OSS_CAD_SUITE to an OSS CAD Suite linux build}"

SRC=$(make -s -C "$REPO" --no-print-directory print-rtl-src)
rm -rf "$OUT/rtl"; mkdir -p "$OUT/rtl"
for f in $SRC; do cp "$REPO/$f" "$OUT/rtl/"; done
cp "$REPO"/rtl/*.svh "$OUT/rtl/" 2>/dev/null || true
cp "$REPO/rtl/fpga/fpga_top.sv" "$REPO/rtl/fpga/a100t.xdc" "$OUT/"
FILES=""; for f in $SRC; do FILES="$FILES rtl/$(basename "$f")"; done

# Flatten only after synth_xilinx: ABC9 over the flattened core does not finish.
cat > "$OUT/synth.ys" <<EOS
plugin -i slang
read_slang -Irtl $FILES fpga_top.sv --top fpga_top --allow-use-before-declare --keep-hierarchy
synth_xilinx -family xc7 -top fpga_top
tee -o hier.txt stat
flatten
opt -full
opt_clean -purge
write_json xc7.json
EOS
docker run --rm -v "$OSS_CAD_SUITE":/ocs -v "$OUT":/w debian:bookworm-slim \
    bash -c 'export PATH=/ocs/bin:$PATH; cd /w; yosys -q -l synth.log -s synth.ys'

# Heap placement with congestion spreading takes minutes rather than hours.
docker run --rm --platform linux/amd64 -v "$OUT":/w regymm/openxc7:202611 \
    sh -c "cd /w; nextpnr-himbaechel --device xc7a100tcsg324-1 --json xc7.json \
        -o xdc=a100t.xdc --freq 50 --no-route --threads 6 --seed $SEED \
        --placer-heap-congestion-spread --timing-allow-fail \
        --write placed.json -l pnr.log -q"
grep -E "Max frequency" "$OUT/pnr.log" | tail -1
