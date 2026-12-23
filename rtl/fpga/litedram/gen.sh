#!/bin/bash
# Regenerates the vendored LiteDRAM core in this directory from nexys_a7.yml:
# litedram_core.v, its BIOS ROM (litedram_core_rom.init, built here with the
# RISC-V toolchain) and VexRiscv.v, the CPU that runs it. Needs a Python
# with litex, litedram, migen, pythondata-cpu-vexriscv,
# pythondata-software-picolibc, pythondata-software-compiler_rt, meson and
# ninja (2024.12 releases were used), and riscv64-unknown-elf-gcc on PATH.
#
#   PYTHON=target/fpga/venv/bin/python rtl/fpga/litedram/gen.sh
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../.." && pwd)
PY=${PYTHON:-python3}
WORK="$REPO/target/fpga/litedram"
rm -rf "$WORK"; mkdir -p "$WORK"
(cd "$WORK" && PATH="$(dirname "$PY"):$PATH" "$PY" -m litedram.gen "$HERE/nexys_a7.yml" --name litedram_core)
G="$WORK/build/gateware"
cp "$G/litedram_core.v" "$G/litedram_core_rom.init" "$G/litedram_core_sram.init" "$HERE/"
cp "$("$PY" -c 'import pythondata_cpu_vexriscv as v; print(v.data_location)')/verilog/VexRiscv.v" "$HERE/"
