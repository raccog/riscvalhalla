// /init for booting Linux on riscvalhalla: a tiny shell, built against the
// kernel's own header-only libc (tools/include/nolibc) so that it needs no C
// library at all. It is compiled for rv64imafdc with -nostdlib; its fpu
// command checks that the kernel gives user space a working FPU and keeps
// each process's FP state its own.
//
// It mounts the pseudo-filesystems, prints the kernel banner, and reads
// commands from the console. The kernel's tty layer does the echo and line
// editing, so a line arrives here whole. Built by linux/build.sh.

#include <nolibc.h>

#define MAX_LINE 256
#define MAX_ARGS 16

static void put(const char *s) { write(1, s, strlen(s)); }
#include "net_cmds.h"

static void cat(const char *path) {
    int fd = open(path, O_RDONLY);
    if (fd < 0) {
        printf("cat: %s: error %d\n", path, errno);
        return;
    }
    char buf[512];
    ssize_t n;
    while ((n = read(fd, buf, sizeof buf)) > 0) write(1, buf, n);
    close(fd);
}

// The first `lines` lines of a file: /proc/meminfo is long and the top of it
// is the part worth reading.
static void head(const char *path, int lines) {
    int fd = open(path, O_RDONLY);
    if (fd < 0) return;
    char c;
    while (lines > 0 && read(fd, &c, 1) == 1) {
        write(1, &c, 1);
        if (c == '\n') --lines;
    }
    close(fd);
}

static void ls(const char *path) {
    int fd = open(path, O_RDONLY | O_DIRECTORY);
    if (fd < 0) {
        printf("ls: %s: error %d\n", path, errno);
        return;
    }
    char buf[1024];
    int n;
    while ((n = getdents64(fd, (struct linux_dirent64 *)buf, sizeof buf)) > 0) {
        for (int off = 0; off < n;) {
            struct linux_dirent64 *d = (struct linux_dirent64 *)(buf + off);
            if (d->d_name[0] != '.') {
                put(d->d_name);
                put(d->d_type == DT_DIR ? "/\n" : "\n");
            }
            off += d->d_reclen;
        }
    }
    close(fd);
}

// Linux wants a poweroff to come from a process that has synced; there is
// nothing to sync here. The SBI system reset this ends in lands on the test
// finisher, which stops the simulator with status 0.
static void halt(int cmd) {
    reboot(cmd);
    printf("reboot(%d) failed: error %d\n", cmd, errno);
}

// One process's half of the fpu check: puts a value in an f register and a
// rounding mode in frm, yields, and checks both are still there, many times
// over. Run in two processes at once with different values and modes, a
// kernel that failed to save and restore FP state on a context switch would
// hand one of them the other's. The yield is in the same asm block so that
// nothing compiled in between can touch ft0.
static int fpuHold(unsigned long pattern, unsigned long frm) {
    for (unsigned long i = 0; i < 200; ++i) {
        unsigned long out, frmOut;
        register long a7 __asm__("a7") = __NR_sched_yield;
        register long a0 __asm__("a0");
        __asm__ volatile("fmv.d.x ft0, %[in]\n\t"
                         "fsrm %[rm]\n\t"
                         "ecall\n\t"
                         "fmv.x.d %[out], ft0\n\t"
                         "frrm %[rmOut]"
                         : [out] "=r"(out), [rmOut] "=r"(frmOut), "=r"(a0)
                         : [in] "r"(pattern + i), [rm] "r"(frm), "r"(a7)
                         : "ft0", "memory");
        if (out != pattern + i || frmOut != frm) return 1;
    }
    return 0;
}

static unsigned long doubleBits(double d) {
    unsigned long u;
    memcpy(&u, &d, sizeof u);
    return u;
}

static unsigned int floatBits(float f) {
    unsigned int u;
    memcpy(&u, &f, sizeof u);
    return u;
}

static void fpu(void) {
    // Arithmetic first: sqrt(2) as a double, and 1/3 as a single, which
    // rounds differently toward zero (frm = RTZ) than to nearest.
    volatile double two = 2.0;
    volatile float one = 1.0f, three = 3.0f;
    const unsigned long root = doubleBits(__builtin_sqrt(two));
    __asm__ volatile("fsrm %0" : : "r"(1ul));
    const unsigned int third = floatBits(one / three);
    __asm__ volatile("fsrm %0" : : "r"(0ul));
    printf("fpu: sqrt(2.0) = %lx (%s), 1.0f/3.0f toward zero = %x (%s)\n",
           root, root == 0x3ff6a09e667f3bcdul ? "ok" : "WRONG",
           third, third == 0x3eaaaaaau ? "ok" : "WRONG");

    pid_t child = fork();
    if (child < 0) {
        printf("fpu: fork failed: error %d\n", errno);
        return;
    }
    if (child == 0) exit(fpuHold(0x4000000000000000ul, 1));  // RTZ
    const int mine = fpuHold(0xc000000000000000ul, 4);       // RMM
    int status = 0;
    waitpid(child, &status, 0);
    const int theirs = WIFEXITED(status) ? WEXITSTATUS(status) : 1;
    printf("fpu: f registers and frm across context switches: %s\n",
           mine || theirs ? "CORRUPTED" : "ok");
}

static void lsblk(void) {
    ls("/sys/block");
}

static int mount_disk(const char *dev, const char *dir) {
    mkdir(dir, 0755);
    if (mount(dev, dir, "ext4", 0, NULL) == 0) return 0;
    if (mount(dev, dir, "ext2", 0, NULL) == 0) return 0;
    return -1;
}

static void switch_to_disk(const char *dev) {
    if (mount_disk(dev, "/mnt") < 0) {
        printf("switch: mount %s failed: error %d\n", dev, errno);
        return;
    }
    struct stat st;
    if (stat("/mnt/sbin/init", &st) < 0) {
        printf("switch: %s has no /sbin/init\n", dev);
        umount2("/mnt", 0);
        return;
    }
    printf("riscvalhalla: switching root to %s\n", dev);
    mkdir("/mnt/proc", 0555);
    mkdir("/mnt/sys", 0555);
    mkdir("/mnt/dev", 0755);
    mount("/proc", "/mnt/proc", NULL, MS_MOVE, NULL);
    mount("/sys", "/mnt/sys", NULL, MS_MOVE, NULL);
    mount("/dev", "/mnt/dev", NULL, MS_MOVE, NULL);
    if (chdir("/mnt") == 0 && chroot(".") == 0) {
        char *argv[] = { "/sbin/init", NULL };
        char *envp[] = { "PATH=/sbin:/bin:/usr/sbin:/usr/bin", "HOME=/root", "TERM=vt100", NULL };
        execve("/sbin/init", argv, envp);
    }
    printf("switch: exec /sbin/init failed: error %d\n", errno);
}

static const char *find_rootfs_dev(void) {
    static const char *const cands[] = { "/dev/vda1", "/dev/vda", "/dev/mmcblk0p1", "/dev/mmcblk0" };
    for (unsigned i = 0; i < sizeof(cands) / sizeof(cands[0]); ++i) {
        int fd = open(cands[i], O_RDONLY);
        if (fd >= 0) {
            close(fd);
            return cands[i];
        }
    }
    return NULL;
}

static void help(void) {
    put("commands:\n"
        "  echo ARGS...   print the arguments\n"
        "  cat FILE       print a file\n"
        "  ls [DIR]       list a directory\n"
        "  cd DIR         change directory\n"
        "  lsblk          list block devices\n"
        "  mount DEV DIR  mount an ext2/ext4 block device\n"
        "  umount DIR     unmount a filesystem\n"
        "  switch [DEV]   mount disk and exec /sbin/init on it\n"
        "  ifconfig ...   show or configure network interfaces (e.g. ifconfig eth0 IP)\n"
        "  dhcp [IFACE]   lease IPv4 address via DHCP (default eth0)\n"
        "  ping IP [N]    send N ICMP echo requests (default 3)\n"
        "  httpget IP [P] fetch HTTP/1.0 from IP (default port 80, path /)\n"
        "  uname          the kernel's version banner\n"
        "  cpuinfo        /proc/cpuinfo, the ISA the kernel saw\n"
        "  uptime         seconds since boot (guest time)\n"
        "  free           the top of /proc/meminfo\n"
        "  interrupts     /proc/interrupts: timer, UART, IPIs\n"
        "  fpu            check user-space FP and its context switching\n"
        "  poweroff       power off through SBI and the test finisher\n"
        "  reboot         ask for a reset (the simulator stops)\n"
        "  run PROG ARGS  run a program and wait for it\n"
        "  kvm [MiB]      boot the KVM guest (boot/Image-kvm only)\n");
}

static int split(char *line, char **argv) {
    int argc = 0;
    while (*line && argc < MAX_ARGS) {
        while (*line == ' ' || *line == '\t') ++line;
        if (!*line) break;
        argv[argc++] = line;
        while (*line && *line != ' ' && *line != '\t') ++line;
        if (*line) *line++ = '\0';
    }
    return argc;
}

// Runs a program and waits for it.
static void spawn(char **argv) {
    pid_t pid = fork();
    if (pid == 0) {
        char *envp[] = { NULL };
        execve(argv[0], argv, envp);
        printf("%s: error %d\n", argv[0], errno);
        exit(127);
    }
    int status = 0;
    waitpid(pid, &status, 0);
    printf("[%s exited, status %d]\n", argv[0], status);
}

static void run(int argc, char **argv) {
    const char *cmd = argv[0];
    if (!strcmp(cmd, "run") && argc > 1) {
        spawn(argv + 1);
    } else if (!strcmp(cmd, "kvm")) {
        char *a[] = { "/vmm", "/guest/Image", "/guest/dtb", argc > 1 ? argv[1] : "32", NULL };
        spawn(a);
    } else if (!strcmp(cmd, "help")) {
        help();
    } else if (!strcmp(cmd, "echo")) {
        for (int i = 1; i < argc; ++i) {
            put(argv[i]);
            put(i + 1 < argc ? " " : "");
        }
        put("\n");
    } else if (!strcmp(cmd, "cat")) {
        for (int i = 1; i < argc; ++i) cat(argv[i]);
    } else if (!strcmp(cmd, "ls")) {
        ls(argc > 1 ? argv[1] : ".");
    } else if (!strcmp(cmd, "cd")) {
        if (chdir(argc > 1 ? argv[1] : "/") < 0) printf("cd: error %d\n", errno);
    } else if (!strcmp(cmd, "lsblk")) {
        lsblk();
    } else if (!strcmp(cmd, "mount")) {
        if (argc < 3) put("usage: mount DEV DIR\n");
        else if (mount_disk(argv[1], argv[2]) < 0) printf("mount: error %d\n", errno);
    } else if (!strcmp(cmd, "umount")) {
        if (argc < 2) put("usage: umount DIR\n");
        else if (umount2(argv[1], 0) < 0) printf("umount: error %d\n", errno);
    } else if (!strcmp(cmd, "switch")) {
        const char *dev = argc > 1 ? argv[1] : find_rootfs_dev();
        if (!dev) put("switch: no block device found\n");
        else switch_to_disk(dev);
    } else if (!strcmp(cmd, "ifconfig")) {
        cmd_ifconfig(argc, argv);
    } else if (!strcmp(cmd, "dhcp")) {
        cmd_dhcp(argc > 1 ? argv[1] : "eth0");
    } else if (!strcmp(cmd, "ping")) {
        if (argc < 2) put("usage: ping IP [COUNT]\n");
        else cmd_ping(argv[1], argc > 2 ? atoi(argv[2]) : 3);
    } else if (!strcmp(cmd, "httpget")) {
        if (argc < 2) put("usage: httpget IP [PORT [PATH]]\n");
        else cmd_httpget(argv[1], argc > 2 ? atoi(argv[2]) : 80, argc > 3 ? argv[3] : "/");
    } else if (!strcmp(cmd, "uname")) {
        cat("/proc/version");
    } else if (!strcmp(cmd, "cpuinfo")) {
        cat("/proc/cpuinfo");
    } else if (!strcmp(cmd, "uptime")) {
        cat("/proc/uptime");
    } else if (!strcmp(cmd, "free")) {
        head("/proc/meminfo", 3);
    } else if (!strcmp(cmd, "interrupts")) {
        cat("/proc/interrupts");
    } else if (!strcmp(cmd, "fpu")) {
        fpu();
    } else if (!strcmp(cmd, "poweroff") || !strcmp(cmd, "exit")) {
        halt(LINUX_REBOOT_CMD_POWER_OFF);
    } else if (!strcmp(cmd, "reboot")) {
        halt(LINUX_REBOOT_CMD_RESTART);
    } else {
        printf("%s: unknown command (try help)\n", cmd);
    }
}

int main(void) {
    mkdir("/proc", 0555);
    mkdir("/sys", 0555);
    mkdir("/dev", 0755);
    mount("proc", "/proc", "proc", 0, NULL);
    mount("sysfs", "/sys", "sysfs", 0, NULL);
    mount("devtmpfs", "/dev", "devtmpfs", 0, NULL);

    // If a block device with /sbin/init is attached (virtio-blk or SPI SD),
    // switch into its root filesystem automatically. mmc_spi probes cards
    // asynchronously in a workqueue, so wait briefly when an MMC host exists.
    const char *rootdev = find_rootfs_dev();
    struct stat st;
    if (!rootdev && stat("/sys/class/mmc_host/mmc0", &st) == 0) {
        for (int i = 0; i < 20 && !rootdev; ++i) {
            msleep(20);
            rootdev = find_rootfs_dev();
        }
    }
    // The KVM host (KVM_IMAGE=1 linux/build.sh) stays in its initramfs, which
    // holds its guest.
    if (rootdev && stat("/guest/Image", &st) < 0) switch_to_disk(rootdev);

    put("\nriscvalhalla: Linux userspace is up (pid ");
    printf("%d). Type help.\n", getpid());
    cat("/proc/version");

    char line[MAX_LINE];
    for (;;) {
        put("# ");
        int len = 0;
        char c;
        ssize_t n;
        while ((n = read(0, &c, 1)) == 1 && c != '\n') {
            if (len < MAX_LINE - 1) line[len++] = c;
        }
        if (n <= 0) {
            // No console input to read (EOF or an error): idle rather than
            // spin, and never return -- init exiting panics the kernel.
            sleep(1);
            continue;
        }
        line[len] = '\0';
        char *argv[MAX_ARGS + 1];
        int argc = split(line, argv);
        argv[argc] = NULL;
        if (argc) run(argc, argv);
    }
}
