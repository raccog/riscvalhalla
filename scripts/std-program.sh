#!/usr/bin/env bash
set -euo pipefail

# Builds programs of kernel/std/programs/src/bin/ with Rust's standard library, for the microkernel's
# `run`. That library comes with the compiler as sources, and kernel/std/std.patch adds this system
# to a copy of them.
#
# Usage:
#   scripts/std-program.sh PROGRAM...
#
# Environment overrides:
#   STD_DIR         Where all of it goes, in the repository and two levels deep (default: target/std).
#                   The programs are then in its bin/
#   KERNEL_TIME_HZ  As the kernel has it

# The patch is for the sources of this one. For a newer compiler see "Programs with the standard
# library" in AGENTS.md.
VERSION=1.100.1

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STD_DIR="${STD_DIR:-target/std}"
KERNEL="${ROOT}/kernel"

die() {
    echo "std-program: $*" >&2
    exit 1
}

# The patch finds kernel/runtime from there.
[[ "${STD_DIR}" =~ ^[^/.][^/]*/[^/.][^/]*$ ]] || die "STD_DIR has to be such as target/std"
[[ $# -gt 0 ]] || die "name a program, such as PROGRAM=notes"
for program in "$@"; do
    [[ -f "${KERNEL}/std/programs/src/bin/${program}.rs" ]] ||
        die "there is no kernel/std/programs/src/bin/${program}.rs"
done

has_version() {
    [[ "$(rustc "$@" --version 2>/dev/null)" == "rustc ${VERSION} "* ]] &&
        [[ -f "$(rustc "$@" --print sysroot)/lib/rustlib/src/rust/library/Cargo.toml" ]]
}
if ! has_version; then
    has_version "+${VERSION}" || die "this needs Rust ${VERSION} with its sources:
    rustup toolchain install ${VERSION} --component rust-src"
    export RUSTUP_TOOLCHAIN="${VERSION}"
fi

cd "${ROOT}"
# Cargo takes all that `std` uses for something that never changes. So after a change to any of it,
# this begins anew.
state="$(
    {
        rustc --version
        echo "${KERNEL_TIME_HZ:-}"
        find kernel/std/std.patch kernel/std/riscv64-riscvalhalla.json kernel/runtime kernel/abi \
            kernel/heap kernel/program -type f | LC_ALL=C sort | xargs shasum
    } | shasum
)"
if [[ "$(cat "${STD_DIR}/state" 2>/dev/null)" != "${state}" ]]; then
    rm -rf "${STD_DIR}"
    mkdir -p "${STD_DIR}"
    cp -R "$(rustc --print sysroot)/lib/rustlib/src/rust/library" "${STD_DIR}/library"
    chmod -R u+w "${STD_DIR}/library"
    patch -p1 -F0 -N -s -d "${STD_DIR}/library" <kernel/std/std.patch ||
        die "kernel/std/std.patch does not fit these sources"
    echo "${state}" >"${STD_DIR}/state"
fi

export CARGO_TARGET_DIR="${ROOT}/${STD_DIR}/programs"
# Without this a stable compiler builds no `std`.
export RUSTC_BOOTSTRAP=1
export __CARGO_TESTS_ONLY_SRC_ROOT="${ROOT}/${STD_DIR}/library"
cd kernel/std/programs
cargo build --release "${@/#/--bin=}" --target ../riscv64-riscvalhalla.json -Zjson-target-spec \
    -Zbuild-std=std,panic_abort -Zbuild-std-features=compiler-builtins-mem
mkdir -p "${ROOT}/${STD_DIR}/bin"
for program in "$@"; do
    file="${ROOT}/${STD_DIR}/bin/${program}"
    cp "${CARGO_TARGET_DIR}/riscv64-riscvalhalla/release/${program}" "${file}"
    size="$(wc -c <"${file}" | tr -d ' ')"
    echo "${STD_DIR}/bin/${program}: ${size} bytes"
    if ((size > 512 << 10)); then
        echo "std-program: \`put\` takes no more than 512 KiB, so this cannot be sent" >&2
    fi
done
