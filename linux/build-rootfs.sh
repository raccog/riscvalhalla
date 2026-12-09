#!/usr/bin/env bash
# Builds a 16 MiB ext2 root filesystem image (boot/rootfs.ext2) for both the
# C++ simulator (--disk boot/rootfs.ext2) and the Nexys A7 / Verilator RTL
# (--sd boot/rootfs.ext2), with no root privileges (uses mke2fs -d).
#
#   linux/build-rootfs.sh                     # uses BusyBox if BUSYBOX_SRC is set or cached,
#                                             # else builds an lp64d glibc shell + utilities
#   BUSYBOX=1 linux/build-rootfs.sh           # fetch & build BusyBox (needs network)
#   BUSYBOX_SRC=~/src/busybox linux/build-rootfs.sh
#   ROOTFS_SIZE=32M linux/build-rootfs.sh
#
# 16 MiB is an exact multiple of 512 KiB, matching SDHC CSD v2.0 capacity units.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$here")
work=${WORK:-$repo/obj_dir/rootfs}
stage=$work/stage
cross=${CROSS_COMPILE:-riscv64-linux-gnu-}
size=${ROOTFS_SIZE:-16M}
out=${ROOTFS_OUT:-$repo/boot/rootfs.ext2}
jobs=${JOBS:-$(getconf _NPROCESSORS_ONLN)}

mkdir -p "$work" "$repo/boot"
rm -rf "$stage"
mkdir -p "$stage"/{bin,sbin,usr/bin,usr/sbin,etc,etc/init.d,dev,proc,sys,tmp,root,mnt}
chmod 1777 "$stage/tmp"

# Build a small lp64d glibc floating-point check binary installed at /usr/bin/hello_fp.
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
"${cross}gcc" -O2 -static -march=rv64imafdc -mabi=lp64d \
    -o "$stage/usr/bin/hello_fp" "$work/hello_fp.c" -lm

use_busybox=0
bb_src=${BUSYBOX_SRC:-}
if [ -n "$bb_src" ] || [ "${BUSYBOX:-0}" = "1" ]; then
    bb_ver=${BUSYBOX_VERSION:-1.36.1}
    if [ -z "$bb_src" ]; then
        bb_src=$work/busybox-$bb_ver
        if [ ! -d "$bb_src" ]; then
            tarball=$work/busybox-$bb_ver.tar.bz2
            echo ">> fetching busybox-$bb_ver"
            curl -fL -o "$tarball" "https://busybox.net/downloads/busybox-$bb_ver.tar.bz2"
            tar -xjf "$tarball" -C "$work"
        fi
    fi
    use_busybox=1
fi

if [ "$use_busybox" = "1" ]; then
    echo ">> building BusyBox (static lp64d)"
    mkdir -p "$work/bb-build"
    make -C "$bb_src" O="$work/bb-build" ARCH=riscv CROSS_COMPILE="$cross" defconfig
    sed -i 's/^# CONFIG_STATIC is not set/CONFIG_STATIC=y/' "$work/bb-build/.config"
    # Traffic control uses legacy kernel headers removed in 6.8+.
    sed -i 's/^CONFIG_TC=y/# CONFIG_TC is not set/' "$work/bb-build/.config"
    make -C "$bb_src" O="$work/bb-build" ARCH=riscv CROSS_COMPILE="$cross" -j"$jobs" \
        CONFIG_PREFIX="$stage" install
    cat > "$stage/etc/inittab" <<'EOF'
::sysinit:/etc/init.d/rcS
::respawn:-/bin/sh
::ctrlaltdel:/sbin/reboot
::shutdown:/bin/umount -a -r
EOF
    cat > "$stage/etc/init.d/rcS" <<'EOF'
#!/bin/sh
mount -t proc proc /proc 2>/dev/null || true
mount -t sysfs sysfs /sys 2>/dev/null || true
mount -t devtmpfs devtmpfs /dev 2>/dev/null || true
mount -t tmpfs tmpfs /tmp 2>/dev/null || true
mount -o remount,rw / 2>/dev/null || true
echo ""
echo "riscvalhalla: BusyBox rootfs mounted (lp64d)"
uname -a
EOF
    chmod 0755 "$stage/etc/init.d/rcS"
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

cat > "$stage/etc/hostname" <<'EOF'
riscvalhalla
EOF
cat > "$stage/etc/passwd" <<'EOF'
root:x:0:0:root:/root:/bin/sh
EOF
cat > "$stage/etc/group" <<'EOF'
root:x:0:
EOF
echo "Welcome to riscvalhalla persistent ext2 rootfs!" > "$stage/etc/motd"

if [ -n "${ROOTFS_OVERLAY:-}" ] && [ -d "$ROOTFS_OVERLAY" ]; then
    cp -a "$ROOTFS_OVERLAY"/. "$stage"/
fi

echo ">> packing $out ($size ext2)"
rm -f "$out"
mke2fs -q -t ext2 -d "$stage" -L riscvalhalla -O '^metadata_csum,^64bit' "$out" "$size"
echo ">> $out ($(wc -c < "$out") bytes). Boot with:"
echo "   make boot KERNEL=boot/Image DISK=$out"
echo "   make rtl-system-boot KERNEL=boot/Image SD=$out"
