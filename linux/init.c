// /init for booting Linux on riscvalhalla: a tiny shell, built against the
// kernel's own header-only libc (tools/include/nolibc) so that it needs no C
// library at all. It is compiled for rv64imafdc with -nostdlib; its fpu
// command checks that the kernel gives user space a working FPU and keeps
// each process's FP state its own, and its mtag command memory tagging
// (Zimt, linux/patches) through the arm64-MTE-style ABI.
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

// --- mtag: Zimt memory tagging, from user space -------------------------
//
// Run under machine --zimt with the tree that claims it (make boot-zimt):
// prctl turns on the tagged address ABI with PMLEN 7 and synchronous tag
// checks, PROT_MTE asks for checked memory, and a mismatch is a SIGSEGV
// with SEGV_MTESERR and the tagged address in si_addr. Each check that
// should fault runs in a child, which reports what its handler saw.

#ifndef PROT_MTE
#define PROT_MTE 0x20
#endif
#ifndef PR_MTE_TCF_SYNC
#define PR_MTE_TCF_SYNC (1UL << 1)
#define PR_MTE_TAG_SHIFT 3
#endif
#ifndef PR_PMLEN_SHIFT
#define PR_PMLEN_SHIFT 24
#endif
#define SEGV_MTESERR_CODE 9

// Zimt's instructions, as .insn (MOP.RR.0/1, the immediate where rs2 goes).
#define MT_STR(x) #x
#define GENTAG()                                                              \
    ({                                                                        \
        unsigned long _t;                                                     \
        __asm__ volatile(".insn r 0x73, 4, 0x43, %0, x0, x0" : "=r"(_t));     \
        _t;                                                                   \
    })
#define SETTAG(p, n)                                                          \
    __asm__ volatile(".insn r 0x73, 4, 0x41, x0, %0, x" MT_STR(n) ::"r"(p) : "memory")

static void *withTag(const void *p, unsigned long tag) {
    return (void *)(((unsigned long)p & ~(0xful << 60)) | (tag << 60));
}

// Tags [p, p + size) (size a multiple of 16) with p's tag.
static void tagRange(void *p, unsigned long size) {
    for (unsigned long off = 0; off < size; off += 16 * 16) {
        char *q = (char *)p + off;
        if (size - off >= 256) SETTAG(q, 15);
        else for (unsigned long o = 0; o < size - off; o += 16) SETTAG(q + o, 0);
    }
}

static volatile unsigned long mtExpect;

static void mtHandler(int sig, void *info, void *uc) {
    (void)sig; (void)uc;
    const int code = ((int *)info)[2];
    const unsigned long addr = *(unsigned long *)((char *)info + 16);
    exit(code != SEGV_MTESERR_CODE ? 2 : addr != mtExpect ? 3 : 42);
}

static void mtCatch(void) {
    struct { void *handler; unsigned long flags; unsigned long mask; } sa = {
        (void *)mtHandler, 4 /* SA_SIGINFO */, 0};
    my_syscall4(__NR_rt_sigaction, SIGSEGV, &sa, 0, 8);
}

static int mtFailures;

static void mtCheck(const char *what, int ok) {
    printf("mtag: %s: %s\n", what, ok ? "ok" : "FAILED");
    if (!ok) ++mtFailures;
}

// Runs `access` on `p` in a child: 42 means it took a tag-check SIGSEGV at
// `expect`; 0 that it ran without one.
static int mtChild(void (*access)(volatile char *), volatile char *p, unsigned long expect) {
    pid_t child = fork();
    if (child == 0) {
        mtExpect = expect;
        mtCatch();
        access(p);
        exit(0);
    }
    int status = 0;
    waitpid(child, &status, 0);
    return WIFEXITED(status) ? WEXITSTATUS(status) : 100 + WTERMSIG(status);
}

static void mtLoad(volatile char *p) { (void)*p; }
static void mtStore(volatile char *p) { *p = 1; }

// A minimal tagging allocator over one PROT_MTE arena: 64-byte blocks, a
// fresh tag each, retagged 0 when freed.
#define MT_BLOCKS 256
static char *mtArena;
static unsigned char mtUsed[MT_BLOCKS];

static void *mtAlloc(void) {
    for (int i = 0; i < MT_BLOCKS; ++i)
        if (!mtUsed[i]) {
            mtUsed[i] = 1;
            char *p = withTag(mtArena + 64 * i, GENTAG() >> 60);
            tagRange(p, 64);
            return p;
        }
    return 0;
}

static void mtFree(void *p) {
    mtUsed[((char *)withTag(p, 0) - mtArena) / 64] = 0;
    tagRange(withTag(p, 0), 64);
}

static void mtag(void) {
    mtFailures = 0;
    const unsigned long ctrl = PR_TAGGED_ADDR_ENABLE | (7ul << PR_PMLEN_SHIFT) |
                               PR_MTE_TCF_SYNC | (0xfffeul << PR_MTE_TAG_SHIFT);
    if (prctl(PR_SET_TAGGED_ADDR_CTRL, ctrl, 0, 0, 0) < 0) {
        printf("mtag: prctl failed: error %d (boot with --zimt and its tree?)\n", errno);
        return;
    }
    const long got = prctl(PR_GET_TAGGED_ADDR_CTRL, 0, 0, 0, 0);
    mtCheck("prctl reads back sync checks and tags 1-15", got == (long)ctrl);

    char *heap = mmap(0, 1 << 16, PROT_READ | PROT_WRITE | PROT_MTE,
                      MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (heap == MAP_FAILED) {
        printf("mtag: mmap(PROT_MTE) failed: error %d\n", errno);
        return;
    }
    const unsigned long t = GENTAG() >> 60;
    mtCheck("gentag gives a nonzero tag", t != 0);
    char *p = withTag(heap, t);
    tagRange(p, 64);
    for (int i = 0; i < 64; ++i) p[i] = (char)i;
    int sum = 0;
    for (int i = 0; i < 64; ++i) sum += p[i];
    mtCheck("64 tagged bytes, written and read back", sum == 64 * 63 / 2);
    mtCheck("one past them: SIGSEGV, SEGV_MTESERR, tagged si_addr",
            mtChild(mtLoad, (volatile char *)p + 64, (unsigned long)p + 64) == 42);
    mtCheck("a store through the wrong tag faults too",
            mtChild(mtStore, withTag(p, t % 15 + 1), (unsigned long)withTag(p, t % 15 + 1)) == 42);

    // The tagged address ABI: the kernel takes tagged pointers.
    memcpy(p, "mtag: (written from a tagged buffer)\n", 37);
    mtCheck("write() takes the tagged buffer", write(1, p, 37) == 37);

    // fork copies the tag table with the rest of the mm.
    pid_t child = fork();
    if (child == 0) exit(p[3] == 'g' ? 0 : 1);
    int status = 1;
    waitpid(child, &status, 0);
    mtCheck("a forked child keeps the tags", WIFEXITED(status) && WEXITSTATUS(status) == 0);

    // Memory without PROT_MTE is never checked.
    char *plain = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    mtCheck("a tagged pointer into plain memory is not checked",
            mtChild(mtStore, withTag(plain, 9), 0) == 0);
    // ... until mprotect adds PROT_MTE, to the page already there too.
    my_syscall3(__NR_mprotect, plain, 4096, PROT_READ | PROT_WRITE | PROT_MTE);
    mtCheck("mprotect(PROT_MTE) makes it checked",
            mtChild(mtStore, withTag(plain, 9), (unsigned long)withTag(plain, 9)) == 42);

    // The allocator: a use after free faults; a churn in bounds never does.
    mtArena = heap + 4096;
    char *a = mtAlloc();
    mtFree(a);
    mtCheck("use after free faults",
            mtChild(mtLoad, (volatile char *)a, (unsigned long)a) == 42);
    child = fork();
    if (child == 0) {
        mtExpect = 0;
        mtCatch();
        void *slots[64] = {0};
        unsigned long seed = 1;
        for (int i = 0; i < 3000; ++i) {
            seed = seed * 6364136223846793005ul + 1442695040888963407ul;
            const unsigned slot = (seed >> 33) % 64;
            if (slots[slot]) mtFree(slots[slot]);
            char *q = mtAlloc();
            q[0] = 1;
            q[63] = 2;
            slots[slot] = q;
        }
        exit(0);
    }
    waitpid(child, &status, 0);
    mtCheck("3000 allocations in bounds: no faults",
            WIFEXITED(status) && WEXITSTATUS(status) == 0);

    prctl(PR_SET_TAGGED_ADDR_CTRL, 0, 0, 0, 0);
    printf("mtag: %s\n", mtFailures ? "FAILED" : "all passed");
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
        "  fpu            check user-space FP and its context switching\n"
        "  mtag           check memory tagging (Zimt; make boot-zimt)\n"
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
    } else if (!strcmp(cmd, "fpu")) {
        fpu();
    } else if (!strcmp(cmd, "mtag")) {
        mtag();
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
