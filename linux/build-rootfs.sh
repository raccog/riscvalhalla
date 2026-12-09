#!/usr/bin/env bash
# Builds a persistent ext2 root filesystem image (boot/rootfs.ext2) for both
# the C++ simulator (--disk boot/rootfs.ext2) and the Nexys A7 / Verilator RTL
# (--sd boot/rootfs.ext2), with no root privileges (uses mke2fs -d).
#
# By default builds a full lp64d Unix userland:
#   - Dynamic lp64d glibc runtime (/lib/ld-linux-riscv64-lp64d.so.1, libc, libm, ...)
#   - BusyBox 1.36.1 (ash with job control, vi, top, ps, awk, sed, grep, find, tar, ...)
#   - TinyCC (native rv64imafdc lp64d C compiler + C headers + crt/libc/libm)
#   - /usr/bin/hello_fp and /root/hello.c
#
# Usage:
#   linux/build-rootfs.sh                      # 32 MiB ext2 with BusyBox + glibc + TinyCC
#   BUSYBOX=0 TCC=0 ROOTFS_SIZE=16M linux/build-rootfs.sh   # minimal static fallback
#   BUSYBOX_SRC=/path/to/busybox TCC_SRC=/path/to/tinycc linux/build-rootfs.sh
#   ROOTFS_SIZE=64M ROOTFS_OVERLAY=/path/to/files linux/build-rootfs.sh
#
# ROOTFS_SIZE should be a multiple of 512 KiB (matching SDHC CSD v2.0 units).
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$here")
work=${WORK:-$repo/obj_dir/rootfs}
stage=$work/stage
cross=${CROSS_COMPILE:-riscv64-linux-gnu-}
size=${ROOTFS_SIZE:-32M}
out=${ROOTFS_OUT:-$repo/boot/rootfs.ext2}
jobs=${JOBS:-$(getconf _NPROCESSORS_ONLN)}
want_bb=${BUSYBOX:-1}
want_tcc=${TCC:-1}

mkdir -p "$work" "$repo/boot"
rm -rf "$stage"
mkdir -p "$stage"/{bin,sbin,lib,usr/bin,usr/sbin,usr/lib,usr/include,etc,etc/init.d,dev,dev/pts,dev/shm,proc,sys,tmp,root,mnt,var/run,var/log,var/tmp}
chmod 1777 "$stage/tmp" "$stage/var/tmp" "$stage/dev/shm"

# Locate the cross-toolchain's sysroot and runtime libraries.
sysroot=$("${cross}gcc" -print-sysroot)
find_lib() {
    local p
    p=$("${cross}gcc" -print-file-name="$1")
    [ "$p" != "$1" ] && [ -e "$p" ] && readlink -f "$p"
}

# ---- Resolve BusyBox and TinyCC sources (cached or fetched) -----------------
bb_ver=${BUSYBOX_VERSION:-1.36.1}
bb_src=${BUSYBOX_SRC:-}
use_busybox=0
if [ "$want_bb" != "0" ]; then
    if [ -n "$bb_src" ] && [ -d "$bb_src" ]; then
        use_busybox=1
    elif [ -d "$work/busybox-$bb_ver" ]; then
        bb_src=$work/busybox-$bb_ver
        use_busybox=1
    elif [ -f "$work/busybox-$bb_ver.tar.bz2" ]; then
        tar -xjf "$work/busybox-$bb_ver.tar.bz2" -C "$work"
        bb_src=$work/busybox-$bb_ver
        use_busybox=1
    else
        tarball=$work/busybox-$bb_ver.tar.bz2
        echo ">> fetching busybox-$bb_ver"
        if curl -fL -o "$tarball" "https://busybox.net/downloads/busybox-$bb_ver.tar.bz2"; then
            tar -xjf "$tarball" -C "$work"
            bb_src=$work/busybox-$bb_ver
            use_busybox=1
        else
            rm -f "$tarball"
            echo ">> warning: could not fetch BusyBox; falling back to minimal static shell" >&2
        fi
    fi
fi

tcc_src=${TCC_SRC:-}
use_tcc=0
if [ "$want_tcc" != "0" ] && [ "$use_busybox" = "1" ]; then
    if [ -n "$tcc_src" ] && [ -d "$tcc_src" ]; then
        use_tcc=1
    elif [ -d "$work/tinycc-mob" ]; then
        tcc_src=$work/tinycc-mob
        use_tcc=1
    elif [ -f "$work/tinycc-mob.tar.gz" ]; then
        tar -xzf "$work/tinycc-mob.tar.gz" -C "$work"
        tcc_src=$work/tinycc-mob
        use_tcc=1
    else
        tarball=$work/tinycc-mob.tar.gz
        echo ">> fetching tinycc (mob)"
        if curl -fL -o "$tarball" "https://github.com/TinyCC/tinycc/archive/refs/heads/mob.tar.gz"; then
            tar -xzf "$tarball" -C "$work"
            tcc_src=$work/tinycc-mob
            use_tcc=1
        else
            rm -f "$tarball"
            echo ">> warning: could not fetch TinyCC; continuing without on-target C compiler" >&2
        fi
    fi
fi

# ---- Install dynamic lp64d glibc runtime ------------------------------------
if [ "$use_busybox" = "1" ]; then
    echo ">> staging dynamic lp64d glibc runtime (/lib)"
    for so in ld-linux-riscv64-lp64d.so.1 libc.so.6 libm.so.6 libgcc_s.so.1 \
              libdl.so.2 libpthread.so.0 librt.so.1 libresolv.so.2 libnss_files.so.2; do
        src_so=$(find_lib "$so" || true)
        if [ -n "$src_so" ]; then
            cp -L "$src_so" "$stage/lib/$so"
            chmod 0755 "$stage/lib/$so"
            if [ "$so" = "ld-linux-riscv64-lp64d.so.1" ]; then
                "${cross}strip" --strip-debug "$stage/lib/$so" 2>/dev/null || true
            else
                "${cross}strip" --strip-unneeded "$stage/lib/$so" 2>/dev/null || true
            fi
        fi
    done
    # Standard RISC-V glibc compatibility symlink (/lib64 -> lib)
    ln -snf lib "$stage/lib64"
fi

# ---- Build /usr/bin/hello_fp ------------------------------------------------
cat > "$work/hello_fp.c" <<'EOF'
#include <math.h>
#include <stdio.h>
int main(void) {
    volatile double x = 2.0;
    double r = sqrt(x);
    printf("lp64d glibc ok: sqrt(2.0) = %.12f\n", r);
    return 0;
}
EOF
fp_link=(-O2 -march=rv64imafdc -mabi=lp64d)
[ "$use_busybox" = "0" ] && fp_link+=(-static)
"${cross}gcc" "${fp_link[@]}" -o "$stage/usr/bin/hello_fp" "$work/hello_fp.c" -lm
"${cross}strip" --strip-all "$stage/usr/bin/hello_fp"

# ---- Build BusyBox (or fallback minimal shell) ------------------------------
if [ "$use_busybox" = "1" ]; then
    echo ">> building BusyBox (dynamic lp64d)"
    bb_build=$work/bb-build
    mkdir -p "$bb_build"
    if [ ! -f "$bb_build/.config" ]; then
        make -C "$bb_src" O="$bb_build" ARCH=riscv CROSS_COMPILE="$cross" defconfig
        # Traffic control uses legacy kernel headers removed in Linux 6.8+.
        sed -i 's/^CONFIG_TC=y/# CONFIG_TC is not set/' "$bb_build/.config"
    fi
    make -C "$bb_src" O="$bb_build" ARCH=riscv CROSS_COMPILE="$cross" \
        EXTRA_CFLAGS="-march=rv64imafdc -mabi=lp64d -std=gnu11" \
        -j"$jobs" CONFIG_PREFIX="$stage" install
    # Ensure /bin/busybox is non-setuid (unprivileged mke2fs) and stripped.
    chmod 0755 "$stage/bin/busybox"
    "${cross}strip" --strip-all "$stage/bin/busybox" 2>/dev/null || true

    cat > "$stage/etc/inittab" <<'EOF'
::sysinit:/etc/init.d/rcS
ttyS0::respawn:-/bin/sh
::ctrlaltdel:/sbin/reboot
::shutdown:/bin/umount -a -r
EOF
    cat > "$stage/etc/init.d/rcS" <<'EOF'
#!/bin/sh
mount -t proc proc /proc 2>/dev/null || true
mount -t sysfs sysfs /sys 2>/dev/null || true
mount -t devtmpfs devtmpfs /dev 2>/dev/null || true
mkdir -p /dev/pts /dev/shm /tmp /var/run /var/log /var/tmp
mount -t devpts devpts /dev/pts 2>/dev/null || true
mount -t tmpfs tmpfs /dev/shm 2>/dev/null || true
mount -t tmpfs tmpfs /tmp 2>/dev/null || true
mount -o remount,rw / 2>/dev/null || true
hostname -F /etc/hostname 2>/dev/null || true
ip link set lo up 2>/dev/null || ifconfig lo 127.0.0.1 up 2>/dev/null || true
if [ -d /sys/class/net/eth0 ]; then
    ip link set eth0 up 2>/dev/null || ifconfig eth0 up 2>/dev/null || true
fi
cat /etc/motd
uname -a
EOF
    chmod 0755 "$stage/etc/init.d/rcS"

    mkdir -p "$stage/usr/share/udhcpc"
    cat > "$stage/usr/share/udhcpc/default.script" <<'EOF'
#!/bin/sh
[ -z "$1" ] && exit 1
case "$1" in
    deconfig)
        ifconfig "$interface" 0.0.0.0 up 2>/dev/null || true
        ;;
    renew|bound)
        ifconfig "$interface" "$ip" ${subnet:+netmask "$subnet"} ${broadcast:+broadcast "$broadcast"} up
        if [ -n "${router:-}" ]; then
            while route del default gw 0.0.0.0 dev "$interface" 2>/dev/null; do :; done
            for r in $router; do
                route add default gw "$r" dev "$interface" 2>/dev/null || true
            done
        fi
        if [ -n "${dns:-}" ]; then
            : > /etc/resolv.conf
            [ -n "${domain:-}" ] && echo "search $domain" >> /etc/resolv.conf
            for d in $dns; do
                echo "nameserver $d" >> /etc/resolv.conf
            done
        fi
        ;;
esac
exit 0
EOF
    chmod 0755 "$stage/usr/share/udhcpc/default.script"

    cat > "$stage/etc/fstab" <<'EOF'
proc            /proc           proc    defaults        0       0
sysfs           /sys            sysfs   defaults        0       0
devpts          /dev/pts        devpts  gid=5,mode=620  0       0
tmpfs           /dev/shm        tmpfs   defaults        0       0
tmpfs           /tmp            tmpfs   defaults        0       0
EOF
    cat > "$stage/etc/profile" <<'EOF'
export PATH=/sbin:/bin:/usr/sbin:/usr/bin
export HOME=/root
export TERM=vt100
export EDITOR=vi
export PS1='\u@\h:\w# '
alias ll='ls -la'
cd "$HOME" 2>/dev/null || true
EOF
else
    echo ">> building static lp64d glibc shell (/sbin/init)"
    cat > "$work/rvh_init.c" <<'EOF'
// Minimal persistent-rootfs /sbin/init + shell linked against full lp64d glibc.
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <unistd.h>

static void cmd_ls(const char *path) {
    DIR *d = opendir(path);
    if (!d) { perror(path); return; }
    struct dirent *e;
    while ((e = readdir(d)) != NULL) {
        if (e->d_name[0] == '.') continue;
        printf("%s%s\n", e->d_name, e->d_type == DT_DIR ? "/" : "");
    }
    closedir(d);
}

static void cmd_cat(const char *path) {
    FILE *f = fopen(path, "r");
    if (!f) { perror(path); return; }
    char buf[512];
    size_t n;
    while ((n = fread(buf, 1, sizeof buf, f)) > 0) fwrite(buf, 1, n, stdout);
    fclose(f);
}

static void cmd_write(const char *path, int argc, char **argv) {
    FILE *f = fopen(path, "w");
    if (!f) { perror(path); return; }
    for (int i = 2; i < argc; ++i) {
        fputs(argv[i], f);
        fputc(i + 1 < argc ? ' ' : '\n', f);
    }
    fclose(f);
    sync();
}

static void cmd_df(void) {
    struct statvfs s;
    if (statvfs("/", &s) < 0) { perror("statvfs"); return; }
    unsigned long total = (unsigned long)s.f_blocks * s.f_frsize / 1024;
    unsigned long avail = (unsigned long)s.f_bavail * s.f_frsize / 1024;
    printf("/ : %lu KiB total, %lu KiB used, %lu KiB free\n", total, total - avail, avail);
}

static void cmd_exec(char **argv) {
    pid_t pid = fork();
    if (pid < 0) { perror("fork"); return; }
    if (pid == 0) {
        execvp(argv[0], argv);
        perror(argv[0]);
        _exit(127);
    }
    int status = 0;
    waitpid(pid, &status, 0);
}

int main(void) {
    mount("proc", "/proc", "proc", 0, NULL);
    mount("sysfs", "/sys", "sysfs", 0, NULL);
    mount("devtmpfs", "/dev", "devtmpfs", 0, NULL);
    mount("tmpfs", "/tmp", "tmpfs", 0, NULL);
    mount(NULL, "/", NULL, MS_REMOUNT, NULL);
    setenv("PATH", "/sbin:/bin:/usr/sbin:/usr/bin", 1);
    setenv("HOME", "/root", 1);

    struct utsname u;
    uname(&u);
    printf("\nriscvalhalla: ext2 rootfs up (lp64d glibc, %s %s)\n", u.sysname, u.release);
    printf("Type 'help' for commands, or run any binary in PATH (e.g. hello_fp).\n");

    char line[512];
    for (;;) {
        printf("root@riscvalhalla:# ");
        fflush(stdout);
        if (!fgets(line, sizeof line, stdin)) {
            sleep(1);
            clearerr(stdin);
            continue;
        }
        char *argv[32];
        int argc = 0;
        for (char *tok = strtok(line, " \t\r\n"); tok && argc < 31; tok = strtok(NULL, " \t\r\n"))
            argv[argc++] = tok;
        if (!argc) continue;
        argv[argc] = NULL;

        if (!strcmp(argv[0], "help")) {
            puts("Builtins: ls cat write mkdir rm cd pwd df uname sync poweroff reboot");
            puts("External: any executable in /bin /usr/bin (e.g. hello_fp)");
        } else if (!strcmp(argv[0], "ls")) {
            cmd_ls(argc > 1 ? argv[1] : ".");
        } else if (!strcmp(argv[0], "cat")) {
            for (int i = 1; i < argc; ++i) cmd_cat(argv[i]);
        } else if (!strcmp(argv[0], "write")) {
            if (argc < 3) puts("usage: write FILE TEXT...");
            else cmd_write(argv[1], argc, argv);
        } else if (!strcmp(argv[0], "mkdir")) {
            if (argc > 1 && mkdir(argv[1], 0755) < 0) perror(argv[1]);
        } else if (!strcmp(argv[0], "rm")) {
            if (argc > 1 && unlink(argv[1]) < 0) perror(argv[1]);
        } else if (!strcmp(argv[0], "cd")) {
            if (chdir(argc > 1 ? argv[1] : "/") < 0) perror("cd");
        } else if (!strcmp(argv[0], "pwd")) {
            char cwd[256];
            if (getcwd(cwd, sizeof cwd)) puts(cwd);
        } else if (!strcmp(argv[0], "df")) {
            cmd_df();
        } else if (!strcmp(argv[0], "uname")) {
            printf("%s %s %s\n", u.sysname, u.release, u.machine);
        } else if (!strcmp(argv[0], "sync")) {
            sync();
        } else if (!strcmp(argv[0], "poweroff") || !strcmp(argv[0], "exit")) {
            sync();
            reboot(RB_POWER_OFF);
        } else if (!strcmp(argv[0], "reboot")) {
            sync();
            reboot(RB_AUTOBOOT);
        } else {
            cmd_exec(argv);
        }
    }
}
EOF
    "${cross}gcc" -O2 -static -march=rv64imafdc -mabi=lp64d -Wall \
        -o "$stage/sbin/init" "$work/rvh_init.c" -lm
    ln -sf /sbin/init "$stage/bin/sh"
fi

# ---- Build and install native TinyCC + C development headers/libs -----------
if [ "$use_tcc" = "1" ]; then
    echo ">> building TinyCC (native rv64imafdc lp64d compiler)"
    tcc_host=$work/tcc-host
    tcc_build=$work/tcc-build
    mkdir -p "$tcc_host" "$tcc_build"

    # Host cross-tcc builds target libtcc1.a + runmain.o with TCC's builtins.
    if [ ! -x "$tcc_host/riscv64-tcc" ]; then
        (cd "$tcc_host" && "$tcc_src/configure" --prefix=/usr \
            --config-bcheck=no --config-backtrace=no >/dev/null && \
         make -j"$jobs" riscv64-tcc)
    fi

    if [ ! -f "$tcc_build/config.mak" ]; then
        (cd "$tcc_build" && "$tcc_src/configure" \
            --cross-prefix="$cross" --cpu=riscv64 --prefix=/usr \
            --sysincludepaths='{B}/include:/usr/include' \
            --libpaths='{B}:/lib:/usr/lib' --crtprefix=/usr/lib \
            --elfinterp=/lib/ld-linux-riscv64-lp64d.so.1 \
            --extra-cflags="-O2 -march=rv64imafdc -mabi=lp64d" \
            --config-bcheck=no --config-backtrace=no >/dev/null)
    fi

    # c2str.exe runs on the build host to generate tccdefs_.h.
    cc -DC2STR "$tcc_src/conftest.c" -o "$tcc_build/c2str.exe"
    make -C "$tcc_build" -j"$jobs" tcc

    inc_flags=""
    [ -d "$sysroot/usr/include" ] && inc_flags+=" -I$sysroot/usr/include"
    [ -d "$sysroot/include" ] && inc_flags+=" -I$sysroot/include"
    make -C "$tcc_build/lib" -j"$jobs" \
        XTCC="$tcc_host/riscv64-tcc" \
        XFLAGS="-B$tcc_src -I$tcc_build $inc_flags" all

    install -m 0755 "$tcc_build/tcc" "$stage/usr/bin/tcc"
    "${cross}strip" --strip-all "$stage/usr/bin/tcc"
    ln -sf tcc "$stage/usr/bin/cc"
    mkdir -p "$stage/usr/lib/tcc/include"
    install -m 0644 "$tcc_build/libtcc1.a" "$tcc_build/runmain.o" "$stage/usr/lib/tcc/"
    cp -a "$tcc_src/include"/. "$stage/usr/lib/tcc/include/"

    # Stage CRT objects and linker stubs for on-target linking.
    for f in crt1.o crti.o crtn.o libc_nonshared.a; do
        p=$(find_lib "$f" || true)
        [ -n "$p" ] && install -m 0644 "$p" "$stage/usr/lib/$f"
    done
    cat > "$stage/usr/lib/libc.so" <<'EOF'
GROUP ( /lib/libc.so.6 /usr/lib/libc_nonshared.a AS_NEEDED ( /lib/ld-linux-riscv64-lp64d.so.1 ) )
EOF
    ln -sf /lib/libm.so.6 "$stage/usr/lib/libm.so"
    ln -sf /lib/libdl.so.2 "$stage/usr/lib/libdl.so"
    ln -sf /lib/libpthread.so.0 "$stage/usr/lib/libpthread.so"
    ln -sf /lib/librt.so.1 "$stage/usr/lib/librt.so"
    ln -sf /lib/libresolv.so.2 "$stage/usr/lib/libresolv.so"

    # Stage glibc C headers + Linux UAPI headers (skipping C++ headers).
    echo ">> staging C headers (/usr/include)"
    if [ -d "$sysroot/usr/include" ]; then
        cp -a "$sysroot/usr/include"/. "$stage/usr/include/"
    fi
    for sub in asm asm-generic linux; do
        if [ -d "$sysroot/include/$sub" ] && [ ! -d "$stage/usr/include/$sub" ]; then
            cp -a "$sysroot/include/$sub" "$stage/usr/include/$sub"
        fi
    done
    rm -rf "$stage/usr/include/c++"

    cat > "$stage/root/hello.c" <<'EOF'
#include <math.h>
#include <stdio.h>

int main(void) {
    printf("compiled on riscvalhalla! pi ~= %.12f\n", 4.0 * atan(1.0));
    return 0;
}
EOF
fi

# ---- Base /etc files --------------------------------------------------------
cat > "$stage/etc/hostname" <<'EOF'
riscvalhalla
EOF
cat > "$stage/etc/hosts" <<'EOF'
127.0.0.1       localhost riscvalhalla
EOF
cat > "$stage/etc/passwd" <<'EOF'
root:x:0:0:root:/root:/bin/sh
EOF
cat > "$stage/etc/group" <<'EOF'
root:x:0:
tty:x:5:
EOF
cat > "$stage/etc/nsswitch.conf" <<'EOF'
passwd: files
group:  files
hosts:  files
EOF
if [ "$use_busybox" = "1" ] && [ "$use_tcc" = "1" ]; then
    cat > "$stage/etc/motd" <<'EOF'

Welcome to riscvalhalla (BusyBox + lp64d glibc + TinyCC)!
Try: hello_fp | tcc -o hello ~/hello.c -lm && ./hello | udhcpc -i eth0 | vi | top
EOF
elif [ "$use_busybox" = "1" ]; then
    cat > "$stage/etc/motd" <<'EOF'

Welcome to riscvalhalla (BusyBox + lp64d glibc)!
EOF
else
    echo "Welcome to riscvalhalla persistent ext2 rootfs!" > "$stage/etc/motd"
fi

if [ -n "${ROOTFS_OVERLAY:-}" ] && [ -d "$ROOTFS_OVERLAY" ]; then
    cp -a "$ROOTFS_OVERLAY"/. "$stage"/
fi

echo ">> packing $out ($size ext2)"
rm -f "$out"
mke2fs -q -t ext2 -d "$stage" -L riscvalhalla -E root_owner=0:0 -O '^metadata_csum,^64bit' "$out" "$size"
echo ">> $out ($(wc -c < "$out") bytes). Boot with:"
echo "   make boot KERNEL=boot/Image DISK=$out"
echo "   make rtl-system-boot KERNEL=boot/Image SD=$out"
