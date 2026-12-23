#!/usr/bin/env bash
set -euo pipefail

# Builds a static musl for RV64IMAC with the soft-float ABI (lp64), and prints
# the C compiler command that uses it. Distributions ship only the hard-float
# ABI (lp64d) for riscv64 Linux.
#
# Usage: scripts/musl-soft-float.sh <output directory>
#
# The compiler's own runtime comes from the bare-metal toolchain, which has it
# for lp64.

# A mirror; the commit is checked below.
MUSL_URL="${MUSL_URL:-https://github.com/kraj/musl.git}"
MUSL_TAG=v1.2.5
MUSL_COMMIT=0784374d561435f7c787a555aeab8ede699ed298

OUT="$1"
mkdir -p "${OUT}"
OUT="$(cd "${OUT}" && pwd)"
CROSS="${LINUX_CROSS_COMPILE:-riscv64-linux-gnu-}"
ARCH_FLAGS="-march=rv64imac_zicsr_zifencei -mabi=lp64"
PREFIX="${OUT}/sysroot"

if [[ ! -f "${OUT}/.complete" ]]; then
    rm -rf "${OUT}/src" "${PREFIX}"
    git -c advice.detachedHead=false clone -q --depth 1 --branch "${MUSL_TAG}" "${MUSL_URL}" "${OUT}/src" >&2
    if [[ "$(git -C "${OUT}/src" rev-parse HEAD)" != "${MUSL_COMMIT}" ]]; then
        echo "ERROR: ${MUSL_URL} ${MUSL_TAG} is not commit ${MUSL_COMMIT}" >&2
        exit 1
    fi
    (
        cd "${OUT}/src"
        CC="${CROSS}gcc ${ARCH_FLAGS}" LIBCC=" " \
            ./configure --target=riscv64 --prefix="${PREFIX}" --disable-shared --disable-wrapper
        make -j"${JOBS:-4}" install AR="${CROSS}ar" RANLIB="${CROSS}ranlib"
        # The kernel's headers do not depend on the ABI. Some netfilter ones have
        # names that differ only in case, which macOS cannot store.
        kernel_headers="/usr/${CROSS%-}/include"
        [[ -d "${kernel_headers}/asm" ]] \
            || kernel_headers="$("${CROSS}gcc" -print-sysroot)/usr/include"
        tar -C "${kernel_headers}" --exclude='linux/netfilter*' -cf - linux asm asm-generic mtd \
            | tar -C "${PREFIX}/include" -xf -
    ) >&2
    touch "${OUT}/.complete"
fi

# GCC 16 links with this, which has only a hard-float version. Nothing here needs it.
[[ -f "${PREFIX}/lib/libatomic_asneeded.a" ]] || "${CROSS}ar" rc "${PREFIX}/lib/libatomic_asneeded.a"

LIBGCC="$(riscv64-unknown-elf-gcc -march=rv64imac -mabi=lp64 -print-libgcc-file-name)"
cat >"${OUT}/musl.specs" <<SPECS
%rename cpp_options old_cpp_options

*cpp_options:
-nostdinc -isystem ${PREFIX}/include %(old_cpp_options)

*cc1:
%(cc1_cpu) -nostdinc -isystem ${PREFIX}/include

*link_libgcc:
-L${PREFIX}/lib

*libgcc:
${LIBGCC}

*startfile:
${PREFIX}/lib/crt1.o ${PREFIX}/lib/crti.o

*endfile:
${PREFIX}/lib/crtn.o

*link:
-nostdlib -static -melf64lriscv

*esp_link:


*esp_options:


*esp_cpp_options:


SPECS
echo "${CROSS}gcc ${ARCH_FLAGS} -specs=${OUT}/musl.specs"
