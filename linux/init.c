// /init for booting Linux on riscvalhalla: a tiny shell, built against the
// kernel's own header-only libc (tools/include/nolibc) so that it needs no C
// library at all. The hart has no F or D, and every RISC-V Linux libc a
// distribution ships is built for the hard-float lp64d ABI, so anything
// linked against one would die of SIGILL on its first FP register save. This
// is compiled for rv64imac/lp64 with -nostdlib: what it runs is exactly what
// the hart implements.
//
// It mounts the pseudo-filesystems, prints the kernel banner, and reads
// commands from the console. The kernel's tty layer does the echo and line
// editing, so a line arrives here whole. Built by linux/build.sh.

#include <nolibc.h>

#define MAX_LINE 256
#define MAX_ARGS 16

static void put(const char *s) { write(1, s, strlen(s)); }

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

static void help(void) {
    put("commands:\n"
        "  echo ARGS...   print the arguments\n"
        "  cat FILE       print a file\n"
        "  ls [DIR]       list a directory\n"
        "  cd DIR         change directory\n"
        "  uname          the kernel's version banner\n"
        "  cpuinfo        /proc/cpuinfo, the ISA the kernel saw\n"
        "  uptime         seconds since boot (guest time)\n"
        "  free           the top of /proc/meminfo\n"
        "  interrupts     /proc/interrupts: timer, UART, IPIs\n"
        "  poweroff       power off through SBI and the test finisher\n"
        "  reboot         ask for a reset (the simulator stops)\n");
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

static void run(int argc, char **argv) {
    const char *cmd = argv[0];
    if (!strcmp(cmd, "help")) {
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
        char *argv[MAX_ARGS];
        int argc = split(line, argv);
        if (argc) run(argc, argv);
    }
}
