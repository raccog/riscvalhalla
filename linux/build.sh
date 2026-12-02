#!/usr/bin/env bash
# Builds a Linux kernel Image for riscvalhalla, with linux/init.c built into
# it as the initramfs's /init, and copies it to boot/Image:
#
#   linux/build.sh                          # fetch linux-$LINUX_VERSION from kernel.org
#   KERNEL_SRC=~/src/linux linux/build.sh   # or build a tree you already have
#   make boot KERNEL=boot/Image
#
# Kernel builds need a Linux host; on macOS, run this in an OrbStack or Docker
# Linux container with the repository mounted. It needs a riscv64 Linux cross
# compiler and the kernel's usual build dependencies -- on Debian/Ubuntu:
#
#   apt install gcc-riscv64-linux-gnu make flex bison bc libssl-dev \
#               libelf-dev cpio xz-utils curl
#
# Any riscv64 GCC works for both the kernel and /init: the kernel picks its
# own -march, and /init is built -nostdlib, so no toolchain library is linked.
#
# Tested with Ubuntu's linux-source-6.8.0 (6.8.0-151) and Ubuntu 24.04's
# riscv64-linux-gnu-gcc 13.3.

set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$here")
work=${WORK:-$repo/obj_dir/linux}
cross=${CROSS_COMPILE:-riscv64-linux-gnu-}
version=${LINUX_VERSION:-6.8.12}
src=${KERNEL_SRC:-}
jobs=${JOBS:-$(nproc)}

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
kmake() {
    make -C "$src" O="$work/build" ARCH=riscv CROSS_COMPILE="$cross" "$@"
}
mkdir -p "$work/build"
kmake -s KCONFIG_ALLCONFIG="$here/riscvalhalla.config" allnoconfig
"$src/scripts/config" --file "$work/build/.config" \
    --set-str INITRAMFS_SOURCE "$work/initramfs.list"
kmake -s olddefconfig
for option in "CONFIG_FPU=y" "CONFIG_SIFIVE_PLIC=y" \
              "CONFIG_SERIAL_8250_CONSOLE=y" "CONFIG_BLK_DEV_INITRD=y"; do
    grep -qx "$option" "$work/build/.config" || {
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

image=$work/build/arch/riscv/boot/Image
size=$(wc -c < "$image")
# OpenSBI's fw_jump copies the device tree to 0x82200000 before entering the
# kernel at 0x80200000, so a larger Image would be overwritten by it.
if [ "$size" -ge $((0x2000000)) ]; then
    echo "build.sh: Image is $size bytes; it must stay under 32 MiB" >&2
    exit 1
fi
cp "$image" "$repo/boot/Image"
echo ">> boot/Image ($size bytes). Boot it with: make boot KERNEL=boot/Image"
