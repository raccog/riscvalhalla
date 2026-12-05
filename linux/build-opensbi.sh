#!/usr/bin/env bash
# Builds OpenSBI's generic fw_jump with linux/opensbi/*.patch applied, as
# boot/fw_jump-zimt.bin: the firmware for a boot with memory tagging
# (make boot-zimt). Stock OpenSBI keeps mstateen0's bit 0 but never sets it,
# and S-mode needs it for the Zimt CSRs.
#
#   linux/build-opensbi.sh
#   KASAN=1 linux/build-opensbi.sh   # boot/fw_jump-kasan.bin, for make boot-kasan:
#                                    # also S-mode tagging on (linux/opensbi/kasan)
#
# Like build.sh, it runs itself in the riscvalhalla-linux-build container on
# macOS (run build.sh once first to make the image), with its work in the
# riscvalhalla-linux volume. On Linux it needs a riscv64 cross compiler,
# make, python3, curl and patch.
#
# The firmware is OpenSBI's own defaults for the generic platform, as the
# release's lp64 fw_jump.bin (boot/fw_jump.bin) is: entered at 0x80000000,
# jumping to the kernel at 0x80200000 with the device tree at 0x82200000.

set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$here")

if [ "$(uname -s)" = Darwin ]; then
    image=riscvalhalla-linux-build
    docker image inspect "$image" > /dev/null 2>&1 || {
        echo "build-opensbi.sh: run linux/build.sh once first, for the $image image" >&2
        exit 1
    }
    exec docker run --rm -v riscvalhalla-linux:/work -v "$repo":/repo \
        -e WORK=/work -e OPENSBI_VERSION -e JOBS -e KASAN -e CROSS_COMPILE \
        "$image" bash /repo/linux/build-opensbi.sh
fi

work=${WORK:-$repo/obj_dir/linux}
cross=${CROSS_COMPILE:-riscv64-linux-gnu-}
version=${OPENSBI_VERSION:-1.5.1}
jobs=${JOBS:-$(getconf _NPROCESSORS_ONLN)}
src=$work/opensbi-$version

mkdir -p "$work" "$repo/boot"
# A fresh tree each time: it is small, and the patches then always apply.
rm -rf "${src:?}"
echo ">> fetching opensbi-$version"
curl -fsL "https://github.com/riscv-software-src/opensbi/archive/refs/tags/v$version.tar.gz" \
    | tar -xz -C "$work"
# KASAN=1 adds linux/opensbi/kasan/*.patch: S-mode tagging on, for
# boot/Image-kasan, as boot/fw_jump-kasan.bin.
patches=("$here"/opensbi/*.patch)
if [ -n "${KASAN:-}" ]; then patches+=("$here"/opensbi/kasan/*.patch); fi
for p in "${patches[@]}"; do
    echo ">> applying $(basename "$p")"
    patch -s -p1 -d "$src" < "$p"
done
echo ">> building fw_jump"
make -s -C "$src" -j"$jobs" PLATFORM=generic CROSS_COMPILE="$cross" FW_JUMP=y
name=${KASAN:+kasan}
name=${name:-zimt}
cp "$src/build/platform/generic/firmware/fw_jump.bin" "$repo/boot/fw_jump-$name.bin"
echo ">> boot/fw_jump-$name.bin. Boot it with: make boot-$name"
