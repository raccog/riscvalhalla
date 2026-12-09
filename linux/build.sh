#!/usr/bin/env bash
# Builds a Linux kernel Image for riscvalhalla, with linux/init.c built into
# it as the initramfs's /init, and copies it to boot/Image:
#
#   linux/build.sh                          # fetch linux-$LINUX_VERSION from kernel.org
#   KERNEL_SRC=~/src/linux linux/build.sh   # or build a tree you already have
#   DEBUG_INFO=1 linux/build.sh             # DWARF in vmlinux, for gdb
#   KVM_IMAGE=1 linux/build.sh              # boot/Image-kvm instead (below)
#   make boot KERNEL=boot/Image
#
# KVM_IMAGE=1 builds a KVM host instead, for the H extension: first a guest kernel
# (linux/kvm/guest.config added: its console is SBI's, hvc0), then the host
# (linux/kvm/host.config added: KVM), whose initramfs also holds
# linux/kvm/vmm.c built as /vmm, the guest's Image and linux/kvm/guest.dts.
# At the host's shell, `kvm` boots the guest. It goes to boot/Image-kvm
# (make kvm-image).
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
#   apt install gcc-riscv64-linux-gnu make flex bison bc libssl-dev \
#               libelf-dev cpio xz-utils curl rsync
#
# Any riscv64 GCC works for both the kernel and /init: the kernel picks its
# own -march, and /init is built -nostdlib, so no toolchain library is linked.
#
# Tested with Ubuntu's linux-source-6.8.0 (6.8.0-151) and Ubuntu 24.04's
# riscv64-linux-gnu-gcc 13.3.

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
        ca-certificates python3 rsync device-tree-compiler && rm -rf /var/lib/apt/lists/*
DOCKERFILE
    exec docker run --rm -v riscvalhalla-linux:/work -v "$repo":/repo \
        -e WORK=/work -e LINUX_VERSION -e JOBS -e DEBUG_INFO -e CROSS_COMPILE -e KVM_IMAGE \
        "$image" bash /repo/linux/build.sh
fi

work=${WORK:-$repo/obj_dir/linux}
cross=${CROSS_COMPILE:-riscv64-linux-gnu-}
version=${LINUX_VERSION:-6.8.12}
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

# Kernels before 6.15 test the compiler for V with -march=rv64iv, which GCC 15
# and later refuse ("the 'V' implementation requires the 'M' extension"), so
# TOOLCHAIN_HAS_V comes out false and CONFIG_RISCV_ISA_V is silently dropped.
# Upstream's fix tests rv64imv instead; make the same one-line change here.
if grep -q -- '-march=rv64iv)' "$src/arch/riscv/Kconfig"; then
    echo ">> patching arch/riscv/Kconfig's V toolchain test (rv64iv -> rv64imv)"
    sed -i -e 's/-march=rv64iv)/-march=rv64imv)/' -e 's/-march=rv32iv)/-march=rv32imv)/' \
        "$src/arch/riscv/Kconfig"
fi

# build_kernel NAME OUT: one kernel, in $work/build (build-NAME but for the
# plain one), from linux/riscvalhalla.config plus $extra_config, with an
# initramfs of /init plus the gen_init_cpio lines in $extra_files, checking
# $extra_required survived configuration; copied to boot/OUT, and its
# vmlinux beside it.
build_kernel() {
    local name=$1 out=$2 bdir=build
    if [ "$name" != linux ]; then bdir=build-$name; fi
    # gen_init_cpio's file list, with absolute paths so the build directory does
    # not matter. The kernel packs it itself: no root, no cpio tool.
    { printf '%s\n' "dir /dev 0755 0 0" "nod /dev/console 0600 0 0 c 5 1" \
          "dir /proc 0555 0 0" "dir /sys 0555 0 0" "file /init $work/init 0755 0 0" \
          "file /vtest $work/vtest 0755 0 0" "file /vbench $work/vbench 0755 0 0"
      printf '%s' "$extra_files"; } > "$work/initramfs-$name.list"

    # The configuration: allnoconfig plus linux/riscvalhalla.config, then the
    # initramfs path, which has to be absolute and so is set here.
    echo ">> configuring $name"
    kmake() {
        make -C "$src" O="$work/$bdir" ARCH=riscv CROSS_COMPILE="$cross" "$@"
    }
    mkdir -p "$work/$bdir"
    allconfig=$work/riscvalhalla-$name.config
    { cat "$here/riscvalhalla.config"
      if [ -n "$extra_config" ]; then cat "$extra_config"; fi
      if [ -n "${DEBUG_INFO:-}" ]; then
          # DWARF goes only into vmlinux: the Image is stripped either way.
          echo "CONFIG_DEBUG_KERNEL=y"
          echo "CONFIG_DEBUG_INFO_DWARF5=y"
      fi; } > "$allconfig"
    kmake -s KCONFIG_ALLCONFIG="$allconfig" allnoconfig
    "$src/scripts/config" --file "$work/$bdir/.config" \
        --set-str INITRAMFS_SOURCE "$work/initramfs-$name.list"
    kmake -s olddefconfig
    required=("CONFIG_FPU=y" "CONFIG_SIFIVE_PLIC=y" "CONFIG_SERIAL_8250_CONSOLE=y"
              "CONFIG_BLK_DEV_INITRD=y" "CONFIG_EXT4_FS=y" "CONFIG_VIRTIO_BLK=y"
              "CONFIG_SPI_SIFIVE=y" "CONFIG_MMC_SPI=y" "CONFIG_RISCV_ISA_V=y"
              "CONFIG_RISCV_ISA_V_DEFAULT_ENABLE=y")
    if [ -n "${DEBUG_INFO:-}" ]; then required+=("CONFIG_DEBUG_INFO_DWARF5=y"); fi
    required+=("${extra_required[@]}")
    for option in "${required[@]}"; do
        grep -qx "$option" "$work/$bdir/.config" || {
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

    # /vtest (linux/vtest.c), the vector unit checked against scalar code; at
    # the shell, `run /vtest`. Built the same way as /init, but for lp64d with
    # V and its subsets, and Zbb so that GCC's bit builtins need no libgcc.
    "${cross}gcc" -O2 -fno-tree-vectorize -ffp-contract=off -static -nostdlib -ffreestanding -fno-builtin \
        -fno-stack-protector -fno-asynchronous-unwind-tables -fno-unwind-tables \
        -march=rv64gcv_zba_zbb_zfhmin_zvbb_zvkb_zvfhmin -mabi=lp64d \
        -I "$src/tools/include/nolibc" -I "$work/uapi/include" -Wall \
        -o "$work/vtest" "$here/vtest.c"

    # /vbench (bench/vec/vbench.c), vector against scalar kernels, timed; at
    # the shell, `run /vbench` (or `run /vbench 4096` for one size).
    # -fno-tree-vectorize keeps its scalar versions scalar.
    "${cross}gcc" -O2 -fno-tree-vectorize -static -nostdlib -ffreestanding -fno-builtin \
        -fno-stack-protector -fno-asynchronous-unwind-tables -fno-unwind-tables \
        -march=rv64gcv -mabi=lp64d \
        -I "$src/tools/include/nolibc" -I "$work/uapi/include" -Wall \
        -o "$work/vbench" "$repo/bench/vec/vbench.c"

    echo ">> building the $name kernel"
    kmake -j"$jobs" Image

    image=$work/$bdir/arch/riscv/boot/Image
    size=$(wc -c < "$image")
    # OpenSBI's fw_jump copies the device tree to 0x82200000 before entering the
    # kernel at 0x80200000, so a larger Image would be overwritten by it.
    if [ "$size" -ge $((0x2000000)) ]; then
        echo "build.sh: Image is $size bytes; it must stay under 32 MiB" >&2
        exit 1
    fi
    cp "$image" "$repo/boot/$out"
    cp "$work/$bdir/vmlinux" "$repo/boot/vmlinux${out#Image}"
}

extra_config= extra_files= extra_required=()
if [ -z "${KVM_IMAGE:-}" ]; then
    build_kernel linux Image
    echo ">> boot/Image and boot/vmlinux. Boot it with: make boot KERNEL=boot/Image"
else
    extra_config=$here/kvm/guest.config extra_required=("CONFIG_HVC_RISCV_SBI=y")
    build_kernel kvm-guest Image-kvm-guest
    echo ">> building /vmm and the guest's device tree"
    "${cross}gcc" -Os -static -nostdlib -ffreestanding -fno-builtin \
        -fno-stack-protector -fno-asynchronous-unwind-tables -fno-unwind-tables \
        -march=rv64imac_zicsr -mabi=lp64 \
        -I "$src/tools/include/nolibc" -I "$work/uapi/include" -Wall \
        -o "$work/vmm" "$here/kvm/vmm.c"
    dtc -q -I dts -O dtb -o "$work/guest.dtb" "$here/kvm/guest.dts"
    extra_config=$here/kvm/host.config extra_required=("CONFIG_KVM=y")
    extra_files="file /vmm $work/vmm 0755 0 0
dir /guest 0755 0 0
file /guest/Image $repo/boot/Image-kvm-guest 0644 0 0
file /guest/dtb $work/guest.dtb 0644 0 0
"
    build_kernel kvm Image-kvm
    echo ">> boot/Image-kvm: the KVM host, with its guest; at its shell, kvm boots the guest"
fi
