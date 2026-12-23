// A minimal KVM VMM, installed as /bin/kvm in the KVM initramfs: one vCPU, RAM
// at 0x80000000 and a polled 16550 at 0x10000000. It boots an unmodified kernel
// Image and initramfs, by default the ones the host itself was booted from.
//
// The console is MMIO rather than SBI on purpose. Every UART access is then a
// guest-page fault that KVM decodes from htinst/htval, which exercises the parts
// of H that a paravirtual console would leave idle.
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/random.h>
#include <termios.h>
#include <unistd.h>

#include <linux/kvm.h>
#include <linux/serial_reg.h>

#include <libfdt.h>

#define MIB (1ul << 20)
#define RAM_BASE 0x80000000ul
// Where the booting protocol puts an RV64 Image: 2 MiB into RAM.
#define KERNEL_BASE (RAM_BASE + 2 * MIB)
#define UART_BASE 0x10000000ul
#define DTB_SLOT (2 * MIB)
#define STOP_KEY 0x1d // Ctrl-]

#define CHECK(expr)                                                            \
    ({                                                                         \
        long r_ = (long)(expr);                                                \
        if (r_ < 0) {                                                          \
            fprintf(stderr, "kvm: %s: %s\n", #expr, strerror(errno));          \
            exit(1);                                                           \
        }                                                                      \
        r_;                                                                    \
    })
#define FDT(expr)                                                              \
    ({                                                                         \
        int r_ = (expr);                                                       \
        if (r_ < 0) {                                                          \
            fprintf(stderr, "kvm: %s: %s\n", #expr, fdt_strerror(r_));         \
            exit(1);                                                           \
        }                                                                      \
    })

static struct termios saved_termios;

static void restore_terminal(void) { tcsetattr(0, TCSANOW, &saved_termios); }

static void raw_terminal(void) {
    if (tcgetattr(0, &saved_termios) < 0)
        return;
    atexit(restore_terminal);
    struct termios raw = saved_termios;
    cfmakeraw(&raw);
    // TCSANOW, not TCSAFLUSH: input typed ahead belongs to the guest.
    tcsetattr(0, TCSANOW, &raw);
}

static size_t load(const char *path, char *dst, size_t room) {
    int fd = open(path, O_RDONLY);
    if (fd < 0) {
        fprintf(stderr, "kvm: %s: %s\n", path, strerror(errno));
        exit(1);
    }
    size_t n = 0;
    ssize_t r;
    while (n < room && (r = CHECK(read(fd, dst + n, room - n))) > 0)
        n += r;
    char extra;
    if (n == room && read(fd, &extra, 1) == 1) {
        fprintf(stderr, "kvm: %s does not fit in guest RAM; raise -m\n", path);
        exit(1);
    }
    close(fd);
    return n;
}

static bool get_reg(int vcpu, uint64_t id, unsigned long *val) {
    struct kvm_one_reg reg = {
        .id = KVM_REG_RISCV | KVM_REG_SIZE_U64 | id,
        .addr = (unsigned long)val,
    };
    return ioctl(vcpu, KVM_GET_ONE_REG, &reg) == 0;
}

static void set_reg(int vcpu, uint64_t id, unsigned long val) {
    struct kvm_one_reg reg = {
        .id = KVM_REG_RISCV | KVM_REG_SIZE_U64 | id,
        .addr = (unsigned long)&val,
    };
    CHECK(ioctl(vcpu, KVM_SET_ONE_REG, &reg));
}

#define CORE_REG(name) (KVM_REG_RISCV_CORE | KVM_REG_RISCV_CORE_REG(name))
#define CONFIG_REG(name) (KVM_REG_RISCV_CONFIG | KVM_REG_RISCV_CONFIG_REG(name))

// Only names KVM reports as enabled for the vCPU reach the guest's device tree.
// KVM never offers H: 6.12 has no nested virtualization on RISC-V.
static const struct {
    unsigned id;
    const char *name;
} EXTENSIONS[] = {
    {KVM_RISCV_ISA_EXT_I, "i"},
    {KVM_RISCV_ISA_EXT_M, "m"},
    {KVM_RISCV_ISA_EXT_A, "a"},
    {KVM_RISCV_ISA_EXT_F, "f"},
    {KVM_RISCV_ISA_EXT_D, "d"},
    {KVM_RISCV_ISA_EXT_C, "c"},
    {KVM_RISCV_ISA_EXT_V, "v"},
    {KVM_RISCV_ISA_EXT_SMSTATEEN, "smstateen"},
    {KVM_RISCV_ISA_EXT_SSCOFPMF, "sscofpmf"},
    {KVM_RISCV_ISA_EXT_SSTC, "sstc"},
    {KVM_RISCV_ISA_EXT_SVINVAL, "svinval"},
    {KVM_RISCV_ISA_EXT_SVNAPOT, "svnapot"},
    {KVM_RISCV_ISA_EXT_SVPBMT, "svpbmt"},
    {KVM_RISCV_ISA_EXT_ZAWRS, "zawrs"},
    {KVM_RISCV_ISA_EXT_ZBA, "zba"},
    {KVM_RISCV_ISA_EXT_ZBB, "zbb"},
    {KVM_RISCV_ISA_EXT_ZBS, "zbs"},
    {KVM_RISCV_ISA_EXT_ZCMOP, "zcmop"},
    {KVM_RISCV_ISA_EXT_ZFA, "zfa"},
    {KVM_RISCV_ISA_EXT_ZFHMIN, "zfhmin"},
    {KVM_RISCV_ISA_EXT_ZICBOM, "zicbom"},
    {KVM_RISCV_ISA_EXT_ZICBOZ, "zicboz"},
    {KVM_RISCV_ISA_EXT_ZICNTR, "zicntr"},
    {KVM_RISCV_ISA_EXT_ZICOND, "zicond"},
    {KVM_RISCV_ISA_EXT_ZICSR, "zicsr"},
    {KVM_RISCV_ISA_EXT_ZIFENCEI, "zifencei"},
    {KVM_RISCV_ISA_EXT_ZIHINTNTL, "zihintntl"},
    {KVM_RISCV_ISA_EXT_ZIHINTPAUSE, "zihintpause"},
    {KVM_RISCV_ISA_EXT_ZIHPM, "zihpm"},
    {KVM_RISCV_ISA_EXT_ZIMOP, "zimop"},
    {KVM_RISCV_ISA_EXT_ZVBB, "zvbb"},
    {KVM_RISCV_ISA_EXT_ZVFHMIN, "zvfhmin"},
    {KVM_RISCV_ISA_EXT_ZVKB, "zvkb"},
};

static void prop_reg64(void *fdt, uint64_t base, uint64_t size) {
    fdt64_t reg[2] = {cpu_to_fdt64(base), cpu_to_fdt64(size)};
    FDT(fdt_property(fdt, "reg", reg, sizeof(reg)));
}

static void build_dtb(void *fdt, int vcpu, unsigned long ram_size,
                      const char *bootargs, uint64_t initrd, uint64_t initrd_end) {
    FDT(fdt_create(fdt, DTB_SLOT));
    FDT(fdt_finish_reservemap(fdt));
    FDT(fdt_begin_node(fdt, ""));
    FDT(fdt_property_u32(fdt, "#address-cells", 2));
    FDT(fdt_property_u32(fdt, "#size-cells", 2));
    FDT(fdt_property_string(fdt, "compatible", "riscvalhalla,kvm-guest"));
    FDT(fdt_property_string(fdt, "model", "riscvalhalla KVM guest"));

    FDT(fdt_begin_node(fdt, "chosen"));
    FDT(fdt_property_string(fdt, "bootargs", bootargs));
    FDT(fdt_property_string(fdt, "stdout-path", "/serial@10000000"));
    if (initrd_end > initrd) {
        FDT(fdt_property_u64(fdt, "linux,initrd-start", initrd));
        FDT(fdt_property_u64(fdt, "linux,initrd-end", initrd_end));
    }
    // With no devices to gather entropy from, an unseeded guest can stall in
    // boot waiting for its random pool.
    uint8_t seed[64];
    CHECK(getrandom(seed, sizeof(seed), GRND_NONBLOCK | GRND_INSECURE));
    FDT(fdt_property(fdt, "rng-seed", seed, sizeof(seed)));
    FDT(fdt_end_node(fdt));

    FDT(fdt_begin_node(fdt, "memory@80000000"));
    FDT(fdt_property_string(fdt, "device_type", "memory"));
    prop_reg64(fdt, RAM_BASE, ram_size);
    FDT(fdt_end_node(fdt));

    unsigned long timebase = 0, block;
    if (!get_reg(vcpu, KVM_REG_RISCV_TIMER | KVM_REG_RISCV_TIMER_REG(frequency), &timebase))
        CHECK(-1);
    FDT(fdt_begin_node(fdt, "cpus"));
    FDT(fdt_property_u32(fdt, "#address-cells", 1));
    FDT(fdt_property_u32(fdt, "#size-cells", 0));
    FDT(fdt_property_u32(fdt, "timebase-frequency", timebase));
    FDT(fdt_begin_node(fdt, "cpu@0"));
    FDT(fdt_property_string(fdt, "device_type", "cpu"));
    FDT(fdt_property_u32(fdt, "reg", 0));
    FDT(fdt_property_string(fdt, "compatible", "riscv"));
    FDT(fdt_property_string(fdt, "status", "okay"));
    FDT(fdt_property_string(fdt, "mmu-type", "riscv,sv39"));
    FDT(fdt_property_string(fdt, "riscv,isa-base", "rv64i"));
    char exts[1024];
    size_t len = 0;
    for (size_t i = 0; i < sizeof(EXTENSIONS) / sizeof(EXTENSIONS[0]); i++) {
        unsigned long on = 0;
        uint64_t id = KVM_REG_RISCV_ISA_EXT | KVM_REG_RISCV_ISA_SINGLE | EXTENSIONS[i].id;
        if (get_reg(vcpu, id, &on) && on)
            len += sprintf(exts + len, "%s", EXTENSIONS[i].name) + 1;
    }
    FDT(fdt_property(fdt, "riscv,isa-extensions", exts, len));
    if (get_reg(vcpu, CONFIG_REG(zicbom_block_size), &block))
        FDT(fdt_property_u32(fdt, "riscv,cbom-block-size", block));
    if (get_reg(vcpu, CONFIG_REG(zicboz_block_size), &block))
        FDT(fdt_property_u32(fdt, "riscv,cboz-block-size", block));
    FDT(fdt_begin_node(fdt, "interrupt-controller"));
    FDT(fdt_property_u32(fdt, "#interrupt-cells", 1));
    FDT(fdt_property(fdt, "interrupt-controller", NULL, 0));
    FDT(fdt_property_string(fdt, "compatible", "riscv,cpu-intc"));
    FDT(fdt_end_node(fdt));
    FDT(fdt_end_node(fdt));
    FDT(fdt_end_node(fdt));

    // No interrupts property: there is no PLIC, so the 8250 driver polls.
    FDT(fdt_begin_node(fdt, "serial@10000000"));
    FDT(fdt_property_string(fdt, "compatible", "ns16550a"));
    prop_reg64(fdt, UART_BASE, 0x100);
    FDT(fdt_property_u32(fdt, "clock-frequency", 3686400));
    FDT(fdt_end_node(fdt));

    FDT(fdt_end_node(fdt));
    FDT(fdt_finish(fdt));
}

static struct {
    uint8_t ier, lcr, mcr, scr, fcr, dll, dlm, rx;
    bool rx_full, stop;
} uart;

static void uart_poll_input(void) {
    // Hold input until the driver enables receive interrupts, which it does even
    // when polling: before that it drains and discards RBR while probing.
    if (uart.rx_full || !(uart.ier & UART_IER_RDI))
        return;
    struct pollfd p = {.fd = 0, .events = POLLIN};
    if (poll(&p, 1, 0) != 1 || read(0, &uart.rx, 1) != 1)
        return;
    if (uart.rx == STOP_KEY)
        uart.stop = true;
    else
        uart.rx_full = true;
}

static uint8_t uart_read(unsigned reg) {
    bool dlab = uart.lcr & UART_LCR_DLAB;
    switch (reg) {
    case UART_RX:
        if (dlab)
            return uart.dll;
        uart.rx_full = false;
        return uart.rx;
    case UART_IER:
        return dlab ? uart.dlm : uart.ier;
    case UART_IIR:
        // The driver's polling timer does nothing unless IIR reports a cause.
        uart_poll_input();
        return (uart.rx_full                 ? UART_IIR_RDI
                : uart.ier & UART_IER_THRI ? UART_IIR_THRI
                                           : UART_IIR_NO_INT)
               | (uart.fcr & UART_FCR_ENABLE_FIFO ? 0xc0 : 0);
    case UART_LCR:
        return uart.lcr;
    case UART_MCR:
        return uart.mcr;
    case UART_LSR:
        uart_poll_input();
        return UART_LSR_TEMT | UART_LSR_THRE | (uart.rx_full ? UART_LSR_DR : 0);
    case UART_MSR:
        return UART_MSR_DCD | UART_MSR_DSR | UART_MSR_CTS;
    case UART_SCR:
        return uart.scr;
    }
    return 0;
}

static void uart_write(unsigned reg, uint8_t val) {
    bool dlab = uart.lcr & UART_LCR_DLAB;
    switch (reg) {
    case UART_TX:
        if (dlab)
            uart.dll = val;
        else
            CHECK(write(1, &val, 1));
        break;
    case UART_IER:
        *(dlab ? &uart.dlm : &uart.ier) = val;
        break;
    case UART_FCR:
        uart.fcr = val;
        break;
    case UART_LCR:
        uart.lcr = val;
        break;
    case UART_MCR:
        uart.mcr = val;
        break;
    case UART_SCR:
        uart.scr = val;
        break;
    }
}

static void handle_mmio(struct kvm_run *run) {
    uint64_t off = run->mmio.phys_addr - UART_BASE;
    if (off >= 8 || run->mmio.len != 1) {
        fprintf(stderr, "\r\nkvm: guest %s of %u bytes at unmapped %#llx\r\n",
                run->mmio.is_write ? "store" : "load", run->mmio.len,
                (unsigned long long)run->mmio.phys_addr);
        exit(1);
    }
    if (run->mmio.is_write)
        uart_write(off, run->mmio.data[0]);
    else
        run->mmio.data[0] = uart_read(off);
}

static void handle_sbi(struct kvm_run *run, char *ram, unsigned long ram_size) {
    // KVM forwards only the console extensions; it handles the rest itself.
    unsigned long *arg = run->riscv_sbi.args, *ret = run->riscv_sbi.ret;
    enum { DBCN = 0x4442434e, WRITE = 0, READ = 1, WRITE_BYTE = 2 };
    ret[0] = -2ul; // SBI_ERR_NOT_SUPPORTED
    ret[1] = 0;
    if (run->riscv_sbi.extension_id != DBCN)
        return;
    if (run->riscv_sbi.function_id == WRITE_BYTE) {
        char c = arg[0];
        CHECK(write(1, &c, 1));
        ret[0] = 0;
    } else if (run->riscv_sbi.function_id == WRITE) {
        unsigned long len = arg[0], off = arg[1] - RAM_BASE;
        if (arg[2] || off > ram_size || len > ram_size - off) {
            ret[0] = -3ul; // SBI_ERR_INVALID_PARAM
            return;
        }
        ret[1] = CHECK(write(1, ram + off, len));
        ret[0] = 0;
    } else if (run->riscv_sbi.function_id == READ) {
        ret[0] = 0; // no input here: it all goes to the UART
    }
}

int main(int argc, char **argv) {
    unsigned long mib = 64;
    const char *bootargs = "console=ttyS0 earlycon=sbi";
    int opt;
    while ((opt = getopt(argc, argv, "m:a:")) != -1) {
        if (opt == 'm')
            mib = strtoul(optarg, NULL, 0);
        else if (opt == 'a')
            bootargs = optarg;
        else
            goto usage;
    }
    if (argc - optind > 2 || mib < 16 || mib > 1024) {
    usage:
        fprintf(stderr, "usage: kvm [-m MiB (16-1024)] [-a bootargs] [Image [initrd]]\n");
        return 2;
    }
    const char *image = optind < argc ? argv[optind] : "/guest/Image";
    const char *initrd = optind + 1 < argc ? argv[optind + 1]
                         : optind < argc   ? NULL
                                           : "/guest/initramfs.cpio.gz";

    int kvm = CHECK(open("/dev/kvm", O_RDWR | O_CLOEXEC));
    if (ioctl(kvm, KVM_GET_API_VERSION, 0) != KVM_API_VERSION) {
        fprintf(stderr, "kvm: unexpected KVM API version\n");
        return 1;
    }
    int vm = CHECK(ioctl(kvm, KVM_CREATE_VM, 0));
    unsigned long ram_size = mib * MIB;
    char *ram = mmap(NULL, ram_size, PROT_READ | PROT_WRITE,
                     MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    CHECK(ram == MAP_FAILED ? -1 : 0);
    struct kvm_userspace_memory_region region = {
        .guest_phys_addr = RAM_BASE,
        .memory_size = ram_size,
        .userspace_addr = (unsigned long)ram,
    };
    CHECK(ioctl(vm, KVM_SET_USER_MEMORY_REGION, &region));
    int vcpu = CHECK(ioctl(vm, KVM_CREATE_VCPU, 0));
    long run_size = CHECK(ioctl(kvm, KVM_GET_VCPU_MMAP_SIZE, 0));
    struct kvm_run *run = mmap(NULL, run_size, PROT_READ | PROT_WRITE, MAP_SHARED, vcpu, 0);
    CHECK(run == MAP_FAILED ? -1 : 0);

    unsigned long dtb = RAM_BASE + ram_size - DTB_SLOT;
    size_t kernel_size = load(image, ram + (KERNEL_BASE - RAM_BASE), dtb - KERNEL_BASE);
    // The Image header's image_size covers BSS, which the file does not.
    uint64_t image_size;
    memcpy(&image_size, ram + (KERNEL_BASE - RAM_BASE) + 16, sizeof(image_size));
    unsigned long kernel_end = KERNEL_BASE + (image_size > kernel_size ? image_size : kernel_size);
    kernel_end = (kernel_end + 4095) & ~4095ul;
    unsigned long initrd_end = kernel_end;
    if (initrd) {
        if (kernel_end >= dtb) {
            fprintf(stderr, "kvm: no room for an initrd; raise -m\n");
            return 1;
        }
        initrd_end += load(initrd, ram + (kernel_end - RAM_BASE), dtb - kernel_end);
    }

    // DBCN is off by default because it needs a VMM that answers it.
    unsigned long on;
    uint64_t dbcn = KVM_REG_RISCV_SBI_EXT | KVM_REG_RISCV_SBI_SINGLE | KVM_RISCV_SBI_EXT_DBCN;
    if (get_reg(vcpu, dbcn, &on))
        set_reg(vcpu, dbcn, 1);

    build_dtb(ram + (dtb - RAM_BASE), vcpu, ram_size, bootargs, kernel_end, initrd_end);
    set_reg(vcpu, CORE_REG(regs.pc), KERNEL_BASE);
    set_reg(vcpu, CORE_REG(regs.a0), 0); // hart ID
    set_reg(vcpu, CORE_REG(regs.a1), dtb);

    printf("kvm: booting %s with %lu MiB (poweroff or Ctrl-] stops the guest)\n", image, mib);
    fflush(stdout);
    raw_terminal();

    unsigned long exits = 0;
    while (!uart.stop) {
        if (ioctl(vcpu, KVM_RUN, 0) < 0) {
            if (errno == EINTR || errno == EAGAIN)
                continue;
            CHECK(-1);
        }
        exits++;
        switch (run->exit_reason) {
        case KVM_EXIT_MMIO:
            handle_mmio(run);
            break;
        case KVM_EXIT_RISCV_SBI:
            handle_sbi(run, ram, ram_size);
            break;
        case KVM_EXIT_SYSTEM_EVENT:
            printf("\r\nkvm: guest %s after %lu exits\r\n",
                   run->system_event.type == KVM_SYSTEM_EVENT_RESET ? "reset" : "powered off",
                   exits);
            return 0;
        default:
            fprintf(stderr, "\r\nkvm: unhandled exit %u\r\n", run->exit_reason);
            return 1;
        }
    }
    printf("\r\nkvm: stopped after %lu exits\r\n", exits);
    return 0;
}
