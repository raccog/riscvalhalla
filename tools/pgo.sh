#!/usr/bin/env bash
# Builds obj_dir/pgo/machine with profile-guided optimization, trained on a
# Linux boot, on top of the release flags:
#
#   make pgo            # runs this with the Makefile's compiler and sources
#
# 1. an instrumented build, 2. a training run -- the first 40M steps of a
# Linux boot, which reach the shell prompt -- and 3. a build that uses the
# profile. The training needs boot/Image and boot/fw_jump.bin (see
# linux/build.sh and README.md) and the device tree (make dtb).
#
# GCC and Clang (Apple's included) spell PGO differently, so the compiler is
# detected. GCC names its profile files after the output, so both builds
# write to the same path; Clang merges raw profiles with llvm-profdata, which
# on macOS comes from `xcrun`.

set -euo pipefail

cxx=${CXX:-c++}
flags=(${CXXFLAGS_BASE:--std=c++20 -Isrc} ${RELEASE_FLAGS:--O3 -flto})
sources=("$@")
out=obj_dir/pgo
machine=$out/machine

for f in boot/Image boot/fw_jump.bin obj_dir/riscvalhalla.dtb; do
    if [ ! -f "$f" ]; then
        echo "pgo.sh: training needs $f (see README.md: Booting Linux)" >&2
        exit 1
    fi
done
[ ${#sources[@]} -gt 0 ] || { echo "pgo.sh: no sources given" >&2; exit 1; }

rm -rf "$out"
mkdir -p "$out/profile"

train() {
    echo ">> training: 40M steps of a Linux boot"
    # It stops at the step limit, with status 124 by design.
    "$@" --no-idle-sleep --max-steps 40000000 --dtb obj_dir/riscvalhalla.dtb \
        --kernel boot/Image boot/fw_jump.bin </dev/null >/dev/null 2>&1 \
        || [ $? -eq 124 ]
}

if "$cxx" --version 2>/dev/null | grep -qi clang; then
    profdata=$(command -v llvm-profdata || true)
    if [ -z "$profdata" ] && command -v xcrun >/dev/null; then
        profdata=$(xcrun --find llvm-profdata 2>/dev/null || true)
    fi
    if [ -z "$profdata" ]; then
        echo "pgo.sh: Clang needs llvm-profdata (Xcode, or brew install llvm);" \
             "make release builds without PGO" >&2
        exit 1
    fi
    echo ">> instrumented build (clang)"
    "$cxx" "${flags[@]}" -fprofile-instr-generate "${sources[@]}" -o "$machine"
    LLVM_PROFILE_FILE="$out/profile/%p.profraw" train "$machine"
    "$profdata" merge -o "$out/machine.profdata" "$out"/profile/*.profraw
    echo ">> optimized build"
    "$cxx" "${flags[@]}" -fprofile-instr-use="$out/machine.profdata" \
        "${sources[@]}" -o "$machine"
else
    echo ">> instrumented build (gcc)"
    "$cxx" "${flags[@]}" -fprofile-generate -fprofile-dir="$PWD/$out/profile" \
        "${sources[@]}" -o "$machine"
    train "$machine"
    echo ">> optimized build"
    # -fprofile-correction tolerates the counters' small inconsistencies;
    # a profile that is missing outright is still reported.
    "$cxx" "${flags[@]}" -fprofile-use -fprofile-dir="$PWD/$out/profile" \
        -fprofile-correction "${sources[@]}" -o "$machine"
fi
echo ">> $machine"
