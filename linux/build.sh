#!/usr/bin/env bash
# Builds a Linux kernel Image for riscvalhalla, with linux/init.c built into
# it as the initramfs's /init, and copies it to boot/Image:
#
#   linux/build.sh                          # fetch linux-$LINUX_VERSION from kernel.org
#   KERNEL_SRC=~/src/linux linux/build.sh   # or build a tree you already have
#   DEBUG_INFO=1 linux/build.sh             # DWARF in vmlinux, for gdb
#   KASAN=1 linux/build.sh                  # hardware tag-based KASAN on Zimt,
#                                           # with its KUnit tests run at boot:
#                                           # boot/Image-kasan (make boot-kasan)
#   make boot KERNEL=boot/Image
#
# It also leaves the kernel's ELF beside the Image, as boot/vmlinux, for a
# debugger's symbols (machine --gdb).
#
# Kernel builds need a Linux host. On macOS the script runs itself in a
# Docker container (OrbStack's or Docker Desktop's), in an Ubuntu 24.04 image
# it builds once with what is listed below. The kernel tree and build live
# in a Docker volume, riscvalhalla-linux, not in this checkout: macOS's
# case-insensitive filesystem cannot hold a kernel tree, which has files
# whose names differ only in case. Only boot/Image and boot/vmlinux come
# back. KERNEL_SRC is not supported there.
#
# On Linux it needs a riscv64 Linux cross compiler and the kernel's usual
# build dependencies -- on Debian/Ubuntu:
#
#   apt install gcc-riscv64-linux-gnu make flex bison bc libssl-dev patch \
#               libelf-dev cpio xz-utils curl rsync
#
# Any riscv64 GCC works for both the kernel and /init: the kernel picks its
# own -march, and /init is built -nostdlib, so no toolchain library is linked.
#
# The default is 6.18.66 (LTS), with linux/patches applied: user pointer
# masking (6.13+) and riscvalhalla's Zimt memory tagging. Tested with Ubuntu
# 24.04's riscv64-linux-gnu-gcc 13.3.

set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$here")

if [ "$(uname -s)" = Darwin ]; then
    if [ -n "${KERNEL_SRC:-}" ]; then
        echo "build.sh: KERNEL_SRC is not supported on macOS (see the header)" >&2
        exit 1
    fi
    command -v docker > /dev/null || {
        echo "build.sh: on macOS this needs docker (OrbStack or Docker Desktop)" >&2
        exit 1
    }
    image=riscvalhalla-linux-build
    echo ">> preparing the $image container image"
    docker build -q -t "$image" - > /dev/null <<'DOCKERFILE'
FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y \
        --no-install-recommends gcc-riscv64-linux-gnu gcc libc6-dev make \
        flex bison bc libssl-dev libelf-dev cpio xz-utils curl \
        ca-certificates python3 rsync patch && rm -rf /var/lib/apt/lists/*
DOCKERFILE
    exec docker run --rm -v riscvalhalla-linux:/work -v "$repo":/repo \
        -e WORK=/work -e LINUX_VERSION -e JOBS -e DEBUG_INFO -e KASAN -e CROSS_COMPILE \
        "$image" bash /repo/linux/build.sh
fi

work=${WORK:-$repo/obj_dir/linux}
cross=${CROSS_COMPILE:-riscv64-linux-gnu-}
version=${LINUX_VERSION:-6.18.66}
src=${KERNEL_SRC:-}
jobs=${JOBS:-$(getconf _NPROCESSORS_ONLN)}

mkdir -p "$work" "$repo/boot"

if [ -z "$src" ]; then
    src=$work/linux-$version
    if [ ! -d "$src" ]; then
        major=${version%%.*}
        tarball=$work/linux-$version.tar.xz
        echo ">> fetching linux-$version"
        curl -fL -o "$tarball" \
            "https://cdn.kernel.org/pub/linux/kernel/v$major.x/linux-$version.tar.xz"
        tar -xJf "$tarball" -C "$work"
    fi
fi
src=$(cd "$src" && pwd)

# linux/patches/*.patch, applied in order (Zimt memory tagging). The tree
# keeps a copy of what it was given, and a changed set is swapped in by
# reverting the old one first, last patch first (they touch the same
# files), so editing a patch needs no fresh tree.
applied=$src/.riscvalhalla-patches.d
if ! diff -rq "$here/patches" "$applied" > /dev/null 2>&1; then
    if [ -d "$applied" ]; then
        echo ">> reverting the previous patches"
        for p in $(ls -r "$applied"/*.patch 2> /dev/null); do
            patch -s -R -p1 -d "$src" < "$p"
        done
    fi
    rm -rf "${applied:?}"
    mkdir -p "$applied"
    for p in "$here"/patches/*.patch; do
        [ -e "$p" ] || continue
        echo ">> applying linux/patches/$(basename "$p")"
        patch -s -p1 -d "$src" < "$p"
        cp "$p" "$applied/"
    done
fi

# gen_init_cpio's file list, with absolute paths so the build directory does
# not matter. The kernel packs it itself: no root, no cpio tool.
cat > "$work/initramfs.list" <<EOF
dir /dev 0755 0 0
nod /dev/console 0600 0 0 c 5 1
dir /proc 0555 0 0
dir /sys 0555 0 0
file /init $work/init 0755 0 0
EOF

# The configuration: allnoconfig plus linux/riscvalhalla.config, then the
# initramfs path, which has to be absolute and so is set here.
echo ">> configuring"
# A KASAN kernel builds in its own directory, so switching costs nothing.
build=$work/build${KASAN:+-kasan}
suffix=${KASAN:+-kasan}
kmake() {
    make -C "$src" O="$build" ARCH=riscv CROSS_COMPILE="$cross" "$@"
}
mkdir -p "$build"
allconfig=$here/riscvalhalla.config
if [ -n "${DEBUG_INFO:-}" ] || [ -n "${KASAN:-}" ]; then
    allconfig=$work/riscvalhalla$suffix-extra.config
    { cat "$here/riscvalhalla.config"
      # DWARF goes only into vmlinux: the Image is stripped either way.
      if [ -n "${DEBUG_INFO:-}" ]; then
          echo "CONFIG_DEBUG_KERNEL=y"
          echo "CONFIG_DEBUG_INFO_DWARF5=y"
      fi
      if [ -n "${KASAN:-}" ]; then cat "$here/kasan.config"; fi; } > "$allconfig"
fi
kmake -s KCONFIG_ALLCONFIG="$allconfig" allnoconfig
"$src/scripts/config" --file "$build/.config" \
    --set-str INITRAMFS_SOURCE "$work/initramfs.list"
kmake -s olddefconfig
required=("CONFIG_FPU=y" "CONFIG_SIFIVE_PLIC=y" "CONFIG_SERIAL_8250_CONSOLE=y"
          "CONFIG_BLK_DEV_INITRD=y" "CONFIG_RISCV_ISA_SUPM=y" "CONFIG_RISCV_ISA_ZIMT=y")
if [ -n "${DEBUG_INFO:-}" ]; then required+=("CONFIG_DEBUG_INFO_DWARF5=y"); fi
if [ -n "${KASAN:-}" ]; then required+=("CONFIG_KASAN_HW_TAGS=y" "CONFIG_KASAN_KUNIT_TEST=y"); fi
for option in "${required[@]}"; do
    grep -qx "$option" "$build/.config" || {
        echo "build.sh: $option did not survive configuration" >&2
        exit 1
    }
done

# /init, against the kernel's header-only libc, used straight from the source
# tree. It is built with F and D, for its fpu command, but for the lp64 ABI:
# nolibc's startup and syscalls pass nothing in f registers, so the ABI's
# choice of argument registers never comes up.
# tree, and the riscv UAPI headers it includes, installed from the build
# directory. (nolibc's own headers_standalone target would run "make
# headers" inside the source tree, which an O= build then refuses.)
echo ">> building /init"
kmake -s headers_install INSTALL_HDR_PATH="$work/uapi"
"${cross}gcc" -Os -static -nostdlib -ffreestanding -fno-builtin \
    -fno-stack-protector -fno-asynchronous-unwind-tables -fno-unwind-tables \
    -march=rv64imafdc_zicsr_zifencei -mabi=lp64 -fno-math-errno \
    -I "$src/tools/include/nolibc" -I "$work/uapi/include" -Wall \
    -o "$work/init" "$here/init.c"

echo ">> building the kernel"
kmake -j"$jobs" Image

image=$build/arch/riscv/boot/Image
size=$(wc -c < "$image")
# OpenSBI's fw_jump copies the device tree to 0x82200000 before entering the
# kernel at 0x80200000, so a larger Image would be overwritten by it.
if [ "$size" -ge $((0x2000000)) ]; then
    echo "build.sh: Image is $size bytes; it must stay under 32 MiB" >&2
    exit 1
fi
cp "$image" "$repo/boot/Image$suffix"
cp "$build/vmlinux" "$repo/boot/vmlinux$suffix"
if [ -n "${KASAN:-}" ]; then
    echo ">> boot/Image-kasan ($size bytes) and boot/vmlinux-kasan. Boot it with: make boot-kasan"
else
    echo ">> boot/Image ($size bytes) and boot/vmlinux. Boot it with: make boot KERNEL=boot/Image"
fi
