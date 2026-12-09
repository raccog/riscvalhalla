// A minimal KVM VMM for riscvalhalla: one vCPU, RAM at 0x80000000, a guest
// kernel Image at 0x80200000 and a device tree near the top of RAM. The
// guest's console is SBI's legacy putchar/getchar, which KVM hands to user
// space; nothing else is emulated.
//
//   vmm IMAGE DTB [MiB]
#include <nolibc.h>
#include <linux/kvm.h>

#define RAM_BASE 0x80000000ul
#define KERNEL   0x80200000ul

static void die(const char *what) { printf("vmm: %s: error %d\n", what, errno); exit(1); }

static size_t load(const char *path, char *dst, size_t room) {
    int fd = open(path, O_RDONLY);
    if (fd < 0) die(path);
    size_t n = 0;
    ssize_t r;
    while ((r = read(fd, dst + n, room - n)) > 0) n += r;
    if (r < 0) die(path);
    close(fd);
    return n;
}

// Fills the device tree's rng-seed placeholder (linux/kvm/guest.dts) with
// bytes from the host's /dev/urandom.
static void seed(char *dt, size_t n) {
    static const char mark[] = "riscvalhalla-kvm: rng-seed placeholder";
    size_t m = sizeof(mark) - 1;
    for (size_t i = 0; i + 64 <= n; i++) {
        if (memcmp(dt + i, mark, m)) continue;
        int fd = open("/dev/urandom", O_RDONLY);
        if (fd < 0 || read(fd, dt + i, 64) != 64) die("/dev/urandom");
        close(fd);
        return;
    }
    printf("vmm: no rng-seed placeholder in the device tree\n");
}

static void set_reg(int vcpu, unsigned long idx, unsigned long val) {
    struct kvm_one_reg reg = {
        .id = KVM_REG_RISCV | KVM_REG_SIZE_U64 | KVM_REG_RISCV_CORE | idx,
        .addr = (unsigned long)&val,
    };
    if (ioctl(vcpu, KVM_SET_ONE_REG, &reg) < 0) die("KVM_SET_ONE_REG");
}

int main(int argc, char **argv) {
    if (argc < 3) { printf("usage: vmm IMAGE DTB [MiB]\n"); return 2; }
    unsigned long mib = argc > 3 ? atoi(argv[3]) : 32;
    unsigned long size = mib << 20;

    int kvm = open("/dev/kvm", O_RDWR);
    if (kvm < 0) die("/dev/kvm");
    printf("vmm: KVM API version %d\n", ioctl(kvm, KVM_GET_API_VERSION, 0));
    int vm = ioctl(kvm, KVM_CREATE_VM, 0);
    if (vm < 0) die("KVM_CREATE_VM");

    char *ram = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (ram == MAP_FAILED) die("mmap");
    struct kvm_userspace_memory_region region = {
        .slot = 0, .guest_phys_addr = RAM_BASE, .memory_size = size,
        .userspace_addr = (unsigned long)ram,
    };
    if (ioctl(vm, KVM_SET_USER_MEMORY_REGION, &region) < 0) die("KVM_SET_USER_MEMORY_REGION");

    unsigned long dtb = RAM_BASE + size - (2ul << 20);
    size_t kn = load(argv[1], ram + (KERNEL - RAM_BASE), dtb - KERNEL);
    size_t dn = load(argv[2], ram + (dtb - RAM_BASE), 2ul << 20);
    printf("vmm: %lu MiB guest, Image %lu bytes, DTB %lu bytes at %lx\n", mib, kn, dn, dtb);
    seed(ram + (dtb - RAM_BASE), dn);

    int vcpu = ioctl(vm, KVM_CREATE_VCPU, 0);
    if (vcpu < 0) die("KVM_CREATE_VCPU");
    long run_size = ioctl(kvm, KVM_GET_VCPU_MMAP_SIZE, 0);
    struct kvm_run *run = mmap(NULL, run_size, PROT_READ | PROT_WRITE, MAP_SHARED, vcpu, 0);
    if (run == MAP_FAILED) die("mmap kvm_run");

    set_reg(vcpu, KVM_REG_RISCV_CORE_REG(regs.pc), KERNEL);
    set_reg(vcpu, KVM_REG_RISCV_CORE_REG(regs.a0), 0);      // hart ID
    set_reg(vcpu, KVM_REG_RISCV_CORE_REG(regs.a1), dtb);

    unsigned long exits = 0;
    for (;;) {
        if (ioctl(vcpu, KVM_RUN, 0) < 0 && errno != EINTR) die("KVM_RUN");
        ++exits;
        switch (run->exit_reason) {
        case KVM_EXIT_RISCV_SBI:
            if (run->riscv_sbi.extension_id == 1) {             // legacy putchar
                char c = run->riscv_sbi.args[0];
                write(1, &c, 1);
                run->riscv_sbi.ret[0] = 0;
            } else if (run->riscv_sbi.extension_id == 2) {      // legacy getchar
                struct pollfd p = { .fd = 0, .events = POLLIN };
                char c;
                run->riscv_sbi.ret[0] = poll(&p, 1, 0) == 1 && read(0, &c, 1) == 1
                                      ? (unsigned char)c : -1ul;
            } else {
                run->riscv_sbi.ret[0] = -2ul;                   // not supported
            }
            break;
        case KVM_EXIT_SYSTEM_EVENT:
            printf("\nvmm: guest system event %u after %lu exits to user space\n",
                   run->system_event.type, exits);
            return 0;
        case KVM_EXIT_INTR:
            break;
        default:
            printf("\nvmm: unhandled exit %u\n", run->exit_reason);
            return 1;
        }
    }
}
