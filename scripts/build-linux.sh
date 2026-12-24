#!/usr/bin/env bash
set -euo pipefail

# Builds OpenSBI (`fw_jump.bin`), Linux (`Image`), and BusyBox initramfs
# (`initramfs.cpio.gz`) out-of-tree into `target/linux/` from the git submodules
# (`opensbi/`, `linux/`, `busybox/`).
#
# Usage:
#   scripts/build-linux.sh [opensbi|kernel|initramfs|kvm-initramfs|board-cpi|board-ssh|all]
#
# `board-cpi` is for the Makefile: the program config/linux/board/cpi.c, in an archive
# to put after `initramfs.cpio.gz`. It needs ISA=rtl. So is `board-ssh`: another archive,
# with Dropbear (`dropbear/`), its host key, which is made once and kept, and the public keys
# in the files SSH_KEYS, whose owners may log in as root.
#
# `kvm-initramfs` is not part of `all`: it appends the VMM in `config/linux/kvm/`
# and a copy of the kernel and initramfs, for the guest, to `initramfs.cpio.gz`.
#
# Environment overrides:
#   LINUX_CROSS_COMPILE  RISC-V Linux toolchain prefix (default: riscv64-linux-gnu-)
#   LINUX_BUILD_BACKEND  auto | native | docker (default: auto)
#   DOCKER_IMAGE         Builder image tag (default: riscvalhalla-linux-builder:bookworm)
#   JOBS                 Parallel make jobs (default: host CPU count)
#   ISA                  rva23 (default), or rtl for images without what the RTL core lacks,
#                        which go in target/linux/rtl/
#   SMP                  Set to 1 to build the kernel for several harts, as Image-smp
#                        beside the usual Image. The other images serve both
#   SSH_KEYS             For board-ssh: files of public keys (default: ~/.ssh/id_*.pub)
#   FORCE                Set to 1 to force rebuilding even if outputs exist

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ISA="${ISA:-rva23}"
case "${ISA}" in
    rva23)    OUT=target/linux ;;
    rtl)      OUT=target/linux/rtl ;;
    *)
        echo "ERROR: invalid ISA=${ISA} (expected rva23|rtl)" >&2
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
if [[ "${ISA}" == rtl ]]; then
    ARCH_FLAGS=(PLATFORM_RISCV_ISA=rv64gc PLATFORM_RISCV_ABI=lp64d)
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
if [[ "${ISA}" == rtl ]]; then
    FRAGMENTS+=("$(pwd)/config/linux/rtl.config")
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
        && ( "${ISA}" != rtl || "${image}" -nt "${CFG_DIR}/rtl.config" ) \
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
mkdir -p "${ROOTFS}/usr/share/udhcpc"
install -m 0755 config/linux/udhcpc.script "${ROOTFS}/usr/share/udhcpc/default.script"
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
        && "${OUT_DIR}/initramfs.cpio.gz" -nt "${CFG_DIR}/rcS" \
        && "${OUT_DIR}/initramfs.cpio.gz" -nt "${CFG_DIR}/udhcpc.script" ]]; then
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
    if [[ "${ISA}" == rtl ]]; then
        echo "ERROR: KVM needs the H extension, which ISA=rtl leaves out" >&2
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
mkdir -p "${BOARD}/root/bin"
"${LINUX_CROSS_COMPILE}gcc" -static -s -O2 -Wall -o "${BOARD}/root/bin/cpi" config/linux/board/cpi.c
(cd "${BOARD}/root" && echo bin/cpi | cpio -o --format=newc --quiet | gzip -9) >"${BOARD}/cpi.cpio.gz"
EOF
}

build_board_cpi() {
    if [[ "${ISA}" != rtl ]]; then
        echo "ERROR: the board needs ISA=rtl" >&2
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

build_board_ssh_cmd() {
    cat <<'EOF'
set -euo pipefail
SRC="$(pwd)/dropbear"
BUILD="$(pwd)/${OUT}/build/dropbear"
mkdir -p "${BUILD}"
cd "${BUILD}"
# Nobody has a password, so none is asked for.
cat >localoptions.h <<'OPTIONS'
#define DROPBEAR_SVR_PASSWORD_AUTH 0
#define DROPBEAR_SFTPSERVER 0
#define DEFAULT_PATH "/bin:/sbin:/usr/bin:/usr/sbin"
#define DEFAULT_ROOT_PATH "/bin:/sbin:/usr/bin:/usr/sbin"
OPTIONS
if [[ ! -f Makefile ]]; then
    "${SRC}/configure" --host=riscv64-linux-gnu CC="${LINUX_CROSS_COMPILE}gcc" --enable-static \
        --disable-zlib --disable-pam --disable-lastlog --disable-utmp --disable-utmpx \
        --disable-wtmp --disable-wtmpx >configure.log
fi
make -j"${JOBS}" PROGRAMS="dropbear dbclient dropbearkey scp" MULTI=1 >make.log 2>&1 \
    || { tail -20 make.log; exit 1; }
"${LINUX_CROSS_COMPILE}strip" -o dropbearmulti.stripped dropbearmulti
EOF
}

build_board_ssh() {
    if [[ "${ISA}" != rtl ]]; then
        echo "ERROR: the board needs ISA=rtl" >&2
        exit 1
    fi
    if [[ ! -f "${ROOT}/dropbear/configure" ]]; then
        echo "ERROR: submodule 'dropbear' is not initialized. Run: git submodule update --init dropbear" >&2
        exit 1
    fi
    if use_docker_for_linux; then
        run_in_docker "$(build_board_ssh_cmd)"
    else
        (
            cd "${ROOT}"
            export JOBS ISA OUT KERNEL_SUFFIX LINUX_CROSS_COMPILE
            bash -euo pipefail -c "$(build_board_ssh_cmd)"
        )
    fi

    # With a new key for each boot, ssh would complain each time.
    local board="${OUT_DIR}/board" key="${OUT_DIR}/board/ssh_host_ed25519_key"
    local root="${board}/ssh-root" program file keys
    mkdir -p "${root}"/{usr/sbin,usr/bin,etc/dropbear,root/.ssh}
    if [[ ! -f "${key}" ]]; then
        ssh-keygen -q -t ed25519 -N "" -C riscvalhalla -f "${key}"
    fi
    install -m 0755 "${BUILD_DIR}/dropbear/dropbearmulti.stripped" "${root}/usr/sbin/dropbear"
    for program in ssh dbclient scp dropbearkey; do
        ln -sf ../sbin/dropbear "${root}/usr/bin/${program}"
    done
    python3 "${ROOT}/scripts/dropbear-key.py" "${key}" >"${root}/etc/dropbear/dropbear_ed25519_host_key"
    echo 'root:*:0:0:root:/root:/bin/sh' >"${root}/etc/passwd"
    if [[ -n "${SSH_KEYS:-}" ]]; then
        read -ra keys <<<"${SSH_KEYS}"
    else
        keys=("${HOME}"/.ssh/id_*.pub)
    fi
    for file in "${keys[@]}"; do
        if [[ -f "${file}" ]]; then cat "${file}"; fi
    done >"${root}/root/.ssh/authorized_keys"
    if [[ ! -s "${root}/root/.ssh/authorized_keys" ]]; then
        echo "WARNING: no public keys in SSH_KEYS or ~/.ssh, so nobody can log in by ssh" >&2
    fi
    chmod 0700 "${root}/root" "${root}/root/.ssh"
    chmod 0600 "${root}/root/.ssh/authorized_keys" "${root}/etc/dropbear/dropbear_ed25519_host_key"
    # Dropbear wants these to be root's.
    (cd "${root}" && find . -mindepth 1 | LC_ALL=C sort | cpio -o --format=newc --quiet --owner=+0:+0 \
        | gzip -9) >"${board}/ssh.cpio.gz"
    echo "Built ${board}/ssh.cpio.gz"
}

case "${TARGET}" in
    opensbi)   build_opensbi ;;
    kernel)    build_kernel ;;
    initramfs) build_initramfs ;;
    kvm-initramfs) build_kvm_initramfs ;;
    board-cpi) build_board_cpi ;;
    board-ssh) build_board_ssh ;;
    all)
        build_opensbi
        build_kernel
        build_initramfs
        ;;
    *)
        echo "Usage: $0 [opensbi|kernel|initramfs|kvm-initramfs|board-cpi|board-ssh|all]" >&2
        exit 1
        ;;
esac
