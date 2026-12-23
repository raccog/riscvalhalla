#!/usr/bin/env bash
set -euo pipefail

# Builds OpenSBI (`fw_jump.bin`), Linux (`Image`), and BusyBox initramfs
# (`initramfs.cpio.gz`) out-of-tree into `target/linux/` from the git submodules
# (`opensbi/`, `linux/`, `busybox/`).
#
# Usage:
#   scripts/build-linux.sh [opensbi|kernel|initramfs|kvm-initramfs|all]
#
# `kvm-initramfs` is not part of `all`: it appends the VMM in `config/linux/kvm/`
# and a copy of the kernel and initramfs, for the guest, to `initramfs.cpio.gz`.
#
# Environment overrides:
#   LINUX_CROSS_COMPILE  RISC-V Linux toolchain prefix (default: riscv64-linux-gnu-)
#   LINUX_BUILD_BACKEND  auto | native | docker (default: auto)
#   DOCKER_IMAGE         Builder image tag (default: riscvalhalla-linux-builder:bookworm)
#   JOBS                 Parallel make jobs (default: host CPU count)
#   FORCE                Set to 1 to force rebuilding even if outputs exist

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${ROOT}/target/linux"
BUILD_DIR="${OUT_DIR}/build"
CFG_DIR="${ROOT}/config/linux"

TARGET="${1:-all}"
LINUX_CROSS_COMPILE="${LINUX_CROSS_COMPILE:-riscv64-linux-gnu-}"
BACKEND="${LINUX_BUILD_BACKEND:-auto}"
if [[ -z "${DOCKER_IMAGE:-}" ]]; then
    DOCKERFILE_HASH="$(cksum "${CFG_DIR}/Dockerfile" | awk '{print $1}')"
    DOCKER_IMAGE="riscvalhalla-linux-builder:bookworm-${DOCKERFILE_HASH}"
fi

if [[ -z "${JOBS:-}" ]]; then
    if command -v nproc >/dev/null 2>&1; then
        JOBS="$(nproc)"
    elif command -v sysctl >/dev/null 2>&1; then
        JOBS="$(sysctl -n hw.ncpu)"
    else
        JOBS=4
    fi
fi

# Add Homebrew bin on macOS if not already in PATH.
if [[ -d /opt/homebrew/bin && ":${PATH}:" != *":/opt/homebrew/bin:"* ]]; then
    export PATH="/opt/homebrew/bin:${PATH}"
fi

require_submodule() {
    local dir="$1"
    if [[ ! -f "${ROOT}/${dir}/Makefile" ]]; then
        echo "ERROR: submodule '${dir}' is not initialized. Run: git submodule update --init --recursive" >&2
        exit 1
    fi
}

ensure_docker_image() {
    if ! command -v docker >/dev/null 2>&1; then
        echo "ERROR: docker is required to cross-compile Linux/BusyBox on $(uname -s) (or run on Linux with ${LINUX_CROSS_COMPILE}gcc)" >&2
        exit 1
    fi
    if ! docker image inspect "${DOCKER_IMAGE}" >/dev/null 2>&1; then
        echo "Building Docker cross-compilation image ${DOCKER_IMAGE}..."
        docker build -t "${DOCKER_IMAGE}" "${CFG_DIR}"
    fi
}

use_docker_for_linux() {
    case "${BACKEND}" in
        docker) return 0 ;;
        native) return 1 ;;
        auto)
            if [[ "$(uname -s)" == "Linux" ]] && command -v "${LINUX_CROSS_COMPILE}gcc" >/dev/null 2>&1; then
                return 1
            fi
            return 0
            ;;
        *)
            echo "ERROR: invalid LINUX_BUILD_BACKEND=${BACKEND} (expected auto|native|docker)" >&2
            exit 1
            ;;
    esac
}

run_in_docker() {
    ensure_docker_image
    docker run --rm \
        -u "$(id -u):$(id -g)" \
        -v "${ROOT}:/work" \
        -w /work \
        -e "JOBS=${JOBS}" \
        -e "LINUX_CROSS_COMPILE=${LINUX_CROSS_COMPILE}" \
        "${DOCKER_IMAGE}" \
        bash -euo pipefail -c "$1"
}

build_opensbi_cmd() {
    cat <<'EOF'
set -euo pipefail
mkdir -p target/linux/build/opensbi target/linux
make -C opensbi \
    O="$(pwd)/target/linux/build/opensbi" \
    PLATFORM=generic \
    CROSS_COMPILE="${LINUX_CROSS_COMPILE}" \
    -j"${JOBS}"
cp target/linux/build/opensbi/platform/generic/firmware/fw_jump.bin target/linux/fw_jump.bin
EOF
}

build_opensbi() {
    require_submodule opensbi
    if [[ -z "${FORCE:-}" && -f "${OUT_DIR}/fw_jump.bin" ]]; then
        echo "Up to date: ${OUT_DIR}/fw_jump.bin (set FORCE=1 to rebuild)"
        return
    fi
    mkdir -p "${BUILD_DIR}/opensbi" "${OUT_DIR}"

    if use_docker_for_linux; then
        run_in_docker "$(build_opensbi_cmd)"
    else
        (
            cd "${ROOT}"
            export JOBS LINUX_CROSS_COMPILE
            bash -euo pipefail -c "$(build_opensbi_cmd)"
        )
    fi
    echo "Built ${OUT_DIR}/fw_jump.bin"
}

build_kernel_cmd() {
    cat <<'EOF'
set -euo pipefail
KOUT="$(pwd)/target/linux/build/kernel"
mkdir -p "${KOUT}" target/linux
if [[ ! -f "${KOUT}/.config" || config/linux/linux.config -nt "${KOUT}/.config" ]]; then
    make -C linux O="${KOUT}" ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" allnoconfig
    ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" \
        linux/scripts/kconfig/merge_config.sh -m -O "${KOUT}" \
        "${KOUT}/.config" \
        "$(pwd)/config/linux/linux.config"
    make -C linux O="${KOUT}" ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" olddefconfig
fi
make -C linux O="${KOUT}" ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" -j"${JOBS}" Image
cp "${KOUT}/arch/riscv/boot/Image" target/linux/Image
EOF
}

build_kernel() {
    require_submodule linux
    if [[ -z "${FORCE:-}" && -f "${OUT_DIR}/Image" && "${OUT_DIR}/Image" -nt "${CFG_DIR}/linux.config" ]]; then
        echo "Up to date: ${OUT_DIR}/Image (set FORCE=1 to rebuild)"
        return
    fi
    mkdir -p "${BUILD_DIR}/kernel" "${OUT_DIR}"

    if use_docker_for_linux; then
        run_in_docker "$(build_kernel_cmd)"
    else
        (
            cd "${ROOT}"
            export JOBS LINUX_CROSS_COMPILE
            bash -euo pipefail -c "$(build_kernel_cmd)"
        )
    fi
    echo "Built ${OUT_DIR}/Image"
}

build_initramfs_cmd() {
    cat <<'EOF'
set -euo pipefail
BB_OUT="$(pwd)/target/linux/build/busybox"
ROOTFS="$(pwd)/target/linux/build/rootfs"
mkdir -p "${BB_OUT}" target/linux

if [[ ! -f "${BB_OUT}/.config" ]]; then
    make -C busybox O="${BB_OUT}" ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" defconfig
    sed -i \
        -e 's/^# CONFIG_STATIC is not set/CONFIG_STATIC=y/' \
        -e 's/^CONFIG_TC=y/# CONFIG_TC is not set/' \
        -e 's/^CONFIG_FEATURE_WTMP=y/# CONFIG_FEATURE_WTMP is not set/' \
        -e 's/^CONFIG_FEATURE_UTMP=y/# CONFIG_FEATURE_UTMP is not set/' \
        "${BB_OUT}/.config"
    make -C busybox O="${BB_OUT}" ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" oldconfig </dev/null >/dev/null
fi
make -C busybox O="${BB_OUT}" ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" -j"${JOBS}"

rm -rf "${ROOTFS}"
mkdir -p "${ROOTFS}"/{bin,sbin,usr/bin,usr/sbin,proc,sys,dev,tmp,etc/init.d,root}
make -C busybox O="${BB_OUT}" ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" CONFIG_PREFIX="${ROOTFS}" install

install -m 0755 config/linux/init "${ROOTFS}/init"
install -m 0644 config/linux/inittab "${ROOTFS}/etc/inittab"
install -m 0755 config/linux/rcS "${ROOTFS}/etc/init.d/rcS"
cat >"${ROOTFS}/etc/profile" <<'PROFILE'
export PATH=/bin:/sbin:/usr/bin:/usr/sbin
export HOME=/root
export PS1='\w # '
PROFILE

(
    cd "${ROOTFS}"
    find . -print0 | cpio --null -ov --format=newc 2>/dev/null | gzip -9 > "$(pwd)/../../initramfs.cpio.gz"
)
EOF
}

build_initramfs() {
    require_submodule busybox
    if [[ -z "${FORCE:-}" && -f "${OUT_DIR}/initramfs.cpio.gz" \
        && "${OUT_DIR}/initramfs.cpio.gz" -nt "${CFG_DIR}/init" \
        && "${OUT_DIR}/initramfs.cpio.gz" -nt "${CFG_DIR}/inittab" \
        && "${OUT_DIR}/initramfs.cpio.gz" -nt "${CFG_DIR}/rcS" ]]; then
        echo "Up to date: ${OUT_DIR}/initramfs.cpio.gz (set FORCE=1 to rebuild)"
        return
    fi
    mkdir -p "${BUILD_DIR}/busybox" "${OUT_DIR}"

    if use_docker_for_linux; then
        run_in_docker "$(build_initramfs_cmd)"
    else
        (
            cd "${ROOT}"
            export JOBS LINUX_CROSS_COMPILE
            bash -euo pipefail -c "$(build_initramfs_cmd)"
        )
    fi
    echo "Built ${OUT_DIR}/initramfs.cpio.gz"
}

build_kvm_initramfs_cmd() {
    cat <<'EOF'
set -euo pipefail
KOUT="$(pwd)/target/linux/build/kernel"
KVM_OUT="$(pwd)/target/linux/build/kvm"
OVERLAY="${KVM_OUT}/rootfs"
FDT_SRC="$(pwd)/linux/scripts/dtc/libfdt"

rm -rf "${OVERLAY}"
mkdir -p "${OVERLAY}/bin" "${OVERLAY}/guest" "${KVM_OUT}"/include/{linux,asm}

# The toolchain's KVM headers are older than the kernel being run. Export just
# those: `make headers` would also write netfilter headers whose names differ only
# in case, which a macOS checkout cannot hold.
make -s -C linux O="${KOUT}" ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" scripts_unifdef
SRC="$(pwd)/linux"
(
    cd "${KOUT}"
    sh "${SRC}/scripts/headers_install.sh" "${SRC}/include/uapi/linux/kvm.h" "${KVM_OUT}/include/linux/kvm.h"
    sh "${SRC}/scripts/headers_install.sh" "${SRC}/arch/riscv/include/uapi/asm/kvm.h" "${KVM_OUT}/include/asm/kvm.h"
)
"${LINUX_CROSS_COMPILE}gcc" -static -s -O2 -Wall -Wextra \
    -isystem "${KVM_OUT}/include" -isystem "${FDT_SRC}" \
    -o "${OVERLAY}/bin/kvm" \
    config/linux/kvm/vmm.c "${FDT_SRC}"/{fdt,fdt_sw,fdt_strerror}.c
cp target/linux/Image target/linux/initramfs.cpio.gz "${OVERLAY}/guest/"

# The kernel unpacks concatenated archives in order, so the overlay only has to
# hold what the plain initramfs lacks.
(
    cd "${OVERLAY}"
    find . -print0 | cpio --null -o --format=newc 2>/dev/null | gzip -9 >../overlay.cpio.gz
)
cat target/linux/initramfs.cpio.gz "${KVM_OUT}/overlay.cpio.gz" >target/linux/kvm-initramfs.cpio.gz
EOF
}

build_kvm_initramfs() {
    build_kernel
    build_initramfs
    local out="${OUT_DIR}/kvm-initramfs.cpio.gz"
    if [[ -z "${FORCE:-}" && -f "${out}" \
        && "${out}" -nt "${OUT_DIR}/Image" \
        && "${out}" -nt "${OUT_DIR}/initramfs.cpio.gz" \
        && "${out}" -nt "${CFG_DIR}/kvm/vmm.c" ]]; then
        echo "Up to date: ${out} (set FORCE=1 to rebuild)"
        return
    fi

    if use_docker_for_linux; then
        run_in_docker "$(build_kvm_initramfs_cmd)"
    else
        (
            cd "${ROOT}"
            export JOBS LINUX_CROSS_COMPILE
            bash -euo pipefail -c "$(build_kvm_initramfs_cmd)"
        )
    fi
    echo "Built ${out}"
}

case "${TARGET}" in
    opensbi)   build_opensbi ;;
    kernel)    build_kernel ;;
    initramfs) build_initramfs ;;
    kvm-initramfs) build_kvm_initramfs ;;
    all)
        build_opensbi
        build_kernel
        build_initramfs
        ;;
    *)
        echo "Usage: $0 [opensbi|kernel|initramfs|kvm-initramfs|all]" >&2
        exit 1
        ;;
esac
