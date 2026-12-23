#!/usr/bin/env bash
set -euo pipefail

# Builds OpenSBI (`fw_jump.bin`), Linux (`Image`), and BusyBox initramfs
# (`initramfs.cpio.gz`) out-of-tree into `target/linux/` from the git submodules
# (`opensbi/`, `linux/`, `busybox/`).
#
# Usage:
#   scripts/build-linux.sh [opensbi|kernel|initramfs|kvm-initramfs|board-cpi|all]
#
# `board-cpi` is for the Makefile: the program config/linux/board/cpi.c, in an archive
# to put after `initramfs.cpio.gz`. It needs ISA=rv64imac.
#
# `kvm-initramfs` is not part of `all`: it appends the VMM in `config/linux/kvm/`
# and a copy of the kernel and initramfs, for the guest, to `initramfs.cpio.gz`.
#
# Environment overrides:
#   LINUX_CROSS_COMPILE  RISC-V Linux toolchain prefix (default: riscv64-linux-gnu-)
#   LINUX_BUILD_BACKEND  auto | native | docker (default: auto)
#   DOCKER_IMAGE         Builder image tag (default: riscvalhalla-linux-builder:bookworm)
#   JOBS                 Parallel make jobs (default: host CPU count)
#   ISA                  rva23 (default), or rv64imac for images without floating point
#                        or later extensions, which go in target/linux/rv64imac/
#   SMP                  Set to 1 to build the kernel for several harts, as Image-smp
#                        beside the usual Image. The other images serve both
#   FORCE                Set to 1 to force rebuilding even if outputs exist

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ISA="${ISA:-rva23}"
case "${ISA}" in
    rva23)    OUT=target/linux ;;
    rv64imac) OUT=target/linux/rv64imac ;;
    *)
        echo "ERROR: invalid ISA=${ISA} (expected rva23|rv64imac)" >&2
        exit 1
        ;;
esac
OUT_DIR="${ROOT}/${OUT}"
BUILD_DIR="${OUT_DIR}/build"
CFG_DIR="${ROOT}/config/linux"
SMP="${SMP:-}"
KERNEL_SUFFIX="${SMP:+-smp}"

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
        -e "ISA=${ISA}" \
        -e "OUT=${OUT}" \
        -e "KERNEL_SUFFIX=${KERNEL_SUFFIX}" \
        -e "LINUX_CROSS_COMPILE=${LINUX_CROSS_COMPILE}" \
        "${DOCKER_IMAGE}" \
        bash -euo pipefail -c "$1"
}

build_opensbi_cmd() {
    cat <<'EOF'
set -euo pipefail
mkdir -p "${OUT}/build/opensbi"
ARCH_FLAGS=()
if [[ "${ISA}" == rv64imac ]]; then
    ARCH_FLAGS=(PLATFORM_RISCV_ISA=rv64imac_zicsr_zifencei PLATFORM_RISCV_ABI=lp64)
fi
make -C opensbi \
    O="$(pwd)/${OUT}/build/opensbi" \
    PLATFORM=generic \
    CROSS_COMPILE="${LINUX_CROSS_COMPILE}" \
    "${ARCH_FLAGS[@]}" \
    -j"${JOBS}"
cp ${OUT}/build/opensbi/platform/generic/firmware/fw_jump.bin ${OUT}/fw_jump.bin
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
            export JOBS ISA OUT KERNEL_SUFFIX LINUX_CROSS_COMPILE
            bash -euo pipefail -c "$(build_opensbi_cmd)"
        )
    fi
    echo "Built ${OUT_DIR}/fw_jump.bin"
}

build_kernel_cmd() {
    cat <<'EOF'
set -euo pipefail
KOUT="$(pwd)/${OUT}/build/kernel${KERNEL_SUFFIX}"
mkdir -p "${KOUT}" "${OUT}"
FRAGMENTS=("$(pwd)/config/linux/linux.config")
if [[ "${ISA}" == rv64imac ]]; then
    FRAGMENTS+=("$(pwd)/config/linux/rv64imac.config")
fi
if [[ -n "${KERNEL_SUFFIX}" ]]; then
    FRAGMENTS+=("$(pwd)/config/linux/smp.config")
fi
STALE=
for fragment in "${FRAGMENTS[@]}"; do
    [[ "${KOUT}/.config" -nt "${fragment}" ]] || STALE=1
done
if [[ -n "${STALE}" ]]; then
    make -C linux O="${KOUT}" ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" allnoconfig
    ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" \
        linux/scripts/kconfig/merge_config.sh -m -O "${KOUT}" \
        "${KOUT}/.config" \
        "${FRAGMENTS[@]}"
    make -C linux O="${KOUT}" ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" olddefconfig
fi
make -C linux O="${KOUT}" ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}" -j"${JOBS}" Image
cp "${KOUT}/arch/riscv/boot/Image" "${OUT}/Image${KERNEL_SUFFIX}"
EOF
}

build_kernel() {
    require_submodule linux
    local image="${OUT_DIR}/Image${KERNEL_SUFFIX}"
    if [[ -z "${FORCE:-}" && -f "${image}" && "${image}" -nt "${CFG_DIR}/linux.config" \
        && ( "${ISA}" != rv64imac || "${image}" -nt "${CFG_DIR}/rv64imac.config" ) \
        && ( -z "${SMP}" || "${image}" -nt "${CFG_DIR}/smp.config" ) ]]; then
        echo "Up to date: ${image} (set FORCE=1 to rebuild)"
        return
    fi
    mkdir -p "${BUILD_DIR}/kernel${KERNEL_SUFFIX}" "${OUT_DIR}"

    if use_docker_for_linux; then
        run_in_docker "$(build_kernel_cmd)"
    else
        (
            cd "${ROOT}"
            export JOBS ISA OUT KERNEL_SUFFIX LINUX_CROSS_COMPILE
            bash -euo pipefail -c "$(build_kernel_cmd)"
        )
    fi
    echo "Built ${image}"
}

build_initramfs_cmd() {
    cat <<'EOF'
set -euo pipefail
BB_OUT="$(pwd)/${OUT}/build/busybox"
ROOTFS="$(pwd)/${OUT}/build/rootfs"
mkdir -p "${BB_OUT}" "${OUT}"

BB_MAKE=(make -C busybox O="${BB_OUT}" ARCH=riscv CROSS_COMPILE="${LINUX_CROSS_COMPILE}")
if [[ "${ISA}" == rv64imac ]]; then
    MUSL_CC="$(scripts/musl-soft-float.sh "${OUT}/build/musl")"
    BB_MAKE+=(CC="${MUSL_CC}")
fi

if [[ ! -f "${BB_OUT}/.config" ]]; then
    "${BB_MAKE[@]}" defconfig
    sed -i \
        -e 's/^# CONFIG_STATIC is not set/CONFIG_STATIC=y/' \
        -e 's/^CONFIG_TC=y/# CONFIG_TC is not set/' \
        -e 's/^CONFIG_FEATURE_WTMP=y/# CONFIG_FEATURE_WTMP is not set/' \
        -e 's/^CONFIG_FEATURE_UTMP=y/# CONFIG_FEATURE_UTMP is not set/' \
        "${BB_OUT}/.config"
    "${BB_MAKE[@]}" oldconfig </dev/null >/dev/null
fi
"${BB_MAKE[@]}" -j"${JOBS}"

rm -rf "${ROOTFS}"
mkdir -p "${ROOTFS}"/{bin,sbin,usr/bin,usr/sbin,proc,sys,dev,tmp,etc/init.d,root}
"${BB_MAKE[@]}" CONFIG_PREFIX="${ROOTFS}" install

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
            export JOBS ISA OUT KERNEL_SUFFIX LINUX_CROSS_COMPILE
            bash -euo pipefail -c "$(build_initramfs_cmd)"
        )
    fi
    echo "Built ${OUT_DIR}/initramfs.cpio.gz"
}

build_kvm_initramfs_cmd() {
    cat <<'EOF'
set -euo pipefail
KOUT="$(pwd)/${OUT}/build/kernel"
KVM_OUT="$(pwd)/${OUT}/build/kvm"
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
cp ${OUT}/Image ${OUT}/initramfs.cpio.gz "${OVERLAY}/guest/"

# The kernel unpacks concatenated archives in order, so the overlay only has to
# hold what the plain initramfs lacks.
(
    cd "${OVERLAY}"
    find . -print0 | cpio --null -o --format=newc 2>/dev/null | gzip -9 >../overlay.cpio.gz
)
cat ${OUT}/initramfs.cpio.gz "${KVM_OUT}/overlay.cpio.gz" >${OUT}/kvm-initramfs.cpio.gz
EOF
}

build_kvm_initramfs() {
    if [[ "${ISA}" == rv64imac ]]; then
        echo "ERROR: KVM needs the H extension, which ISA=rv64imac leaves out" >&2
        exit 1
    fi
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
            export JOBS ISA OUT KERNEL_SUFFIX LINUX_CROSS_COMPILE
            bash -euo pipefail -c "$(build_kvm_initramfs_cmd)"
        )
    fi
    echo "Built ${out}"
}

build_board_cpi_cmd() {
    cat <<'EOF'
set -euo pipefail
BOARD="$(pwd)/${OUT}/board"
MUSL_CC="$(scripts/musl-soft-float.sh "${OUT}/build/musl")"
mkdir -p "${BOARD}/root/bin"
${MUSL_CC} -static -s -O2 -Wall -o "${BOARD}/root/bin/cpi" config/linux/board/cpi.c
(cd "${BOARD}/root" && echo bin/cpi | cpio -o --format=newc --quiet | gzip -9) >"${BOARD}/cpi.cpio.gz"
EOF
}

build_board_cpi() {
    if [[ "${ISA}" != rv64imac ]]; then
        echo "ERROR: the board needs ISA=rv64imac" >&2
        exit 1
    fi
    if use_docker_for_linux; then
        run_in_docker "$(build_board_cpi_cmd)"
    else
        (
            cd "${ROOT}"
            export JOBS ISA OUT KERNEL_SUFFIX LINUX_CROSS_COMPILE
            bash -euo pipefail -c "$(build_board_cpi_cmd)"
        )
    fi
    echo "Built ${OUT_DIR}/board/cpi.cpio.gz"
}

case "${TARGET}" in
    opensbi)   build_opensbi ;;
    kernel)    build_kernel ;;
    initramfs) build_initramfs ;;
    kvm-initramfs) build_kvm_initramfs ;;
    board-cpi) build_board_cpi ;;
    all)
        build_opensbi
        build_kernel
        build_initramfs
        ;;
    *)
        echo "Usage: $0 [opensbi|kernel|initramfs|kvm-initramfs|board-cpi|all]" >&2
        exit 1
        ;;
esac
