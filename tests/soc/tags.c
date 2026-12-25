// Memory tagging on two harts, in U-mode, without paging and with it. Returns the number of
// failures. The draft's CSRs have no names in the assembler.
#include "soc.h"

#define SVITTU 0x5c0
#define EXCLUDE 0x5c1
#define SV39 (8UL << 60)
// senvcfg.MT_MODE and PMM: tags of four bits, in the seven that are masked.
#define TAGGING (0xaUL << 32)

#define ECALL 8
#define LOAD_ACCESS 5
#define WRONG_TAG 18

// Far from the program: what is tagged, and the tags. The table for the 2 GiB from
// 0x80000000 begins at TAGS without paging. With it, that for VIRTUAL does.
#define DATA 0x83000000UL
#define TAGS 0x84000000UL
#define VIRTUAL 0x40000000UL

#define LINE __attribute__((aligned(64)))
#define PAGE __attribute__((aligned(4096)))
#define fence() asm volatile("fence rw, rw" ::: "memory")

static struct { volatile uint64_t line, got, want, hart; } failed[8];
static volatile uint32_t failures;

static void check_equal(int line, uint64_t got, uint64_t want) {
  if (got == want) return;
  uint32_t i = __atomic_fetch_add(&failures, 1, __ATOMIC_SEQ_CST);
  if (i >= 8) return;
  failed[i].line = line;
  failed[i].got = got;
  failed[i].want = want;
  failed[i].hart = csr_read(mhartid);
}
#define CHECK(got, want) check_equal(__LINE__, (got), (want))

// Both harts leave this together.
static volatile uint32_t arrived LINE;
static void meet(void) {
  uint32_t mine = __atomic_fetch_add(&arrived, 1, __ATOMIC_SEQ_CST);
  while (arrived < (mine & ~1) + 2) {}
  fence();
}

// ---------------------------------------------------------------- U-mode

struct result { uint64_t cause, tval, a0; };

// Runs `code` with a0 and a1 in U-mode, up to its first trap.
void in_user_mode(struct result *result, const void *code, uint64_t a0, uint64_t a1);
asm(".balign 4\n"
    "in_user_mode:\n"
    "  addi sp, sp, -128\n"
    "  sd ra, 0(sp)\n  sd s0, 8(sp)\n  sd s1, 16(sp)\n  sd s2, 24(sp)\n"
    "  sd s3, 32(sp)\n  sd s4, 40(sp)\n  sd s5, 48(sp)\n  sd s6, 56(sp)\n"
    "  sd s7, 64(sp)\n  sd s8, 72(sp)\n  sd s9, 80(sp)\n  sd s10, 88(sp)\n"
    "  sd s11, 96(sp)\n  sd a0, 104(sp)\n"
    "  csrr t0, mtvec\n  sd t0, 112(sp)\n"
    "  la t0, 1f\n  csrw mtvec, t0\n"
    "  csrw mscratch, sp\n"
    "  csrw mepc, a1\n"
    "  li t0, 3 << 11\n  csrc mstatus, t0\n"
    "  mv a0, a2\n  mv a1, a3\n"
    "  mret\n"
    ".balign 4\n"
    "1: csrr sp, mscratch\n"
    "  ld t0, 104(sp)\n"
    "  sd a0, 16(t0)\n"
    "  csrr t1, mcause\n  sd t1, 0(t0)\n"
    "  csrr t1, mtval\n  sd t1, 8(t0)\n"
    "  ld t0, 112(sp)\n  csrw mtvec, t0\n"
    "  ld ra, 0(sp)\n  ld s0, 8(sp)\n  ld s1, 16(sp)\n  ld s2, 24(sp)\n"
    "  ld s3, 32(sp)\n  ld s4, 40(sp)\n  ld s5, 48(sp)\n  ld s6, 56(sp)\n"
    "  ld s7, 64(sp)\n  ld s8, 72(sp)\n  ld s9, 80(sp)\n  ld s10, 88(sp)\n"
    "  ld s11, 96(sp)\n"
    "  addi sp, sp, 128\n"
    "  ret\n");

#define USER(name, code) \
  extern const char name[]; \
  asm(".balign 4\n" #name ":\n" code "\n  ecall\n")
// The last register of these is a number: that of chunks less one, or the tag to add.
#define SETTAG(rs1, chunks) ".insn r 0x73, 4, 0x41, x0, " #rs1 ", x" #chunks "\n"
#define CHECKTAG(rs1, chunks) ".insn r 0x73, 4, 0x43, x0, " #rs1 ", x" #chunks "\n"

USER(user_load, "ld a0, 0(a0)");
USER(user_load_by_sp, "mv sp, a0\n ld a0, 0(sp)");
USER(user_store, "sd a1, 0(a0)");
USER(user_set_one, SETTAG(a0, 0));
USER(user_set_sixteen, SETTAG(a0, 15));
USER(user_check_sixteen, CHECKTAG(a0, 15));
USER(user_add_five, ".insn r 0x73, 4, 0x43, a0, a0, x5");
USER(user_generate, ".insn r 0x73, 4, 0x43, a0, x0, x0");
// Sets the tag of one chunk to each value in turn, a1 times, and checks it.
USER(user_race,
     "1: slli t0, a1, 60\n add t0, t0, a0\n" SETTAG(t0, 0) CHECKTAG(t0, 0)
     "sd a1, 0(t0)\n ld t1, 0(t0)\n bne t1, a1, 2f\n"
     "addi a1, a1, -1\n bnez a1, 1b\n li a0, 0\n ecall\n"
     "2: li a0, 1");

static struct result user(const void *code, uint64_t a0, uint64_t a1) {
  struct result result;
  in_user_mode(&result, code, a0, a1);
  return result;
}

static uint64_t tagged(uint64_t address, uint64_t tag) { return address | tag << 60; }

// ----------------------------------------------------------------- tests

// For code that gets to its ECALL, and for code that a wrong tag stops.
#define CHECK_RUNS(ran) CHECK((ran).cause, ECALL)
#define CHECK_WRONG(ran) \
  do { \
    struct result r_ = (ran); \
    CHECK(r_.cause, WRONG_TAG); \
    CHECK(r_.tval, 4); \
  } while (0)

// `mine` is where 512 bytes of this hart's are for U-mode, and `memory` for M-mode.
static void test_accesses(uint64_t mine, volatile uint64_t *memory, uint64_t table) {
  for (uint64_t tag = 0; tag < 16; tag++) {
    uint64_t pointer = tagged(mine, tag), wrong = tagged(mine, tag ^ 1 << (tag & 3));
    CHECK_RUNS(user(user_set_sixteen, pointer, 0));
    CHECK_RUNS(user(user_check_sixteen, pointer, 0));
    CHECK_WRONG(user(user_check_sixteen, wrong, 0));

    memory[0] = 0x1234 + tag;
    CHECK_RUNS(user(user_store, pointer + 248, 0x5678 + tag));
    CHECK(memory[31], 0x5678 + tag);
    struct result loaded = user(user_load, pointer, 0);
    CHECK(loaded.cause, ECALL);
    CHECK(loaded.a0, 0x1234 + tag);

    CHECK_WRONG(user(user_load, wrong, 0));
    CHECK_WRONG(user(user_store, wrong, -1));
    CHECK(memory[0], 0x1234 + tag);
    CHECK_RUNS(user(user_load_by_sp, wrong, 0));

    // One chunk of another tag, which an access from the chunk before it reaches.
    uint64_t other = tagged(mine + 32, tag ^ 8);
    CHECK_RUNS(user(user_set_one, other, 0));
    CHECK_RUNS(user(user_load, other + 8, 0));
    CHECK_WRONG(user(user_load, pointer + 32, 0));
    CHECK_WRONG(user(user_load, pointer + 28, 0));
    CHECK_RUNS(user(user_load, pointer + 48, 0));
    CHECK_WRONG(user(user_check_sixteen, pointer, 0));
  }
  // The table itself is out of reach.
  CHECK(user(user_load, table, 0).cause, LOAD_ACCESS);
}

static void test_pointers(uint64_t mine) {
  CHECK(user(user_add_five, tagged(mine, 14), 0).a0, tagged(mine, 3));
  // All but tags 6 and 9.
  asm volatile("csrw %0, %1" ::"i"(EXCLUDE), "r"(~(1UL << 6 | 1 << 9) & 0xffff));
  uint64_t seen = 0;
  for (int i = 0; i < 64; i++) {
    struct result made = user(user_generate, 0, 0);
    CHECK_RUNS(made);
    CHECK(made.a0 << 4, 0);
    seen |= 1 << (made.a0 >> 60);
  }
  CHECK(seen, 1 << 6 | 1 << 9);
  asm volatile("csrw %0, zero" ::"i"(EXCLUDE));
}

// The two harts' chunks have their tags in one byte, and their data in one line.
static void test_race(uint64_t shared, int hart) {
  meet();
  struct result raced = user(user_race, shared + 16 * hart, 3000);
  CHECK(raced.cause, ECALL);
  CHECK(raced.a0, 0);
  meet();
}

static uint64_t root[512] PAGE, middle[512] PAGE, leaves[512] PAGE;

static void run(int hart) {
  uint64_t offset = 1024 * (hart + 1);
  volatile uint64_t *memory = (volatile uint64_t *)(DATA + offset);
  if (hart == 0) {
    // One page of the tags for the program, and one for the data.
    for (uint64_t i = 0; i < 4096; i += 8) {
      REG64(TAGS + i) = 0;
      REG64(TAGS + ((DATA - 0x80000000) >> 5) + i) = 0;
    }
    enum { V = 1, R = 2, W = 4, X = 8, U = 16, A = 64, D = 128 };
    const uint64_t mtag = 1UL << 58;
    root[VIRTUAL >> 30] = (uint64_t)middle >> 2 | V;
    root[2] = 0x80000000 >> 2 | V | R | W | X | U | A | D;
    middle[0] = (uint64_t)leaves >> 2 | V;
    leaves[0] = DATA >> 2 | V | R | W | U | A | D | mtag;
    leaves[1] = DATA >> 2 | V | R | W | U | A | D;
  }
  csr_write(mie, 0);
  csr_write(medeleg, 0);
  asm volatile("csrw 0x10a, %0" ::"r"(TAGGING));
  meet();

  asm volatile("csrw %0, %1" ::"i"(SVITTU), "r"(TAGS - (0x80000000UL >> 5)));
  test_accesses(DATA + offset, memory, TAGS);
  test_pointers(DATA + offset);
  test_race(DATA, hart);

  csr_write(satp, SV39 | (uint64_t)root >> 12);
  asm volatile("sfence.vma");
  uint64_t table = TAGS - (VIRTUAL >> 5);
  asm volatile("csrw %0, %1" ::"i"(SVITTU), "r"(table));
  test_accesses(VIRTUAL + offset, memory, TAGS);
  test_race(VIRTUAL, hart);
  // The same memory by a page without MTAG.
  CHECK_RUNS(user(user_load, tagged(VIRTUAL + 4096 + offset, 1), 0));
  CHECK_RUNS(user(user_load, tagged(VIRTUAL + 4096 + offset, 2), 0));

  csr_write(satp, 0);
  asm volatile("sfence.vma");
  asm volatile("csrw 0x10a, zero");
  asm volatile("csrw %0, zero" ::"i"(SVITTU));
  meet();
}

void other_main(void) { run(1); }

int main(void) {
  run(0);
  for (uint32_t i = 0; i < failures && i < 8; i++) {
    print("FAIL line ");
    print_dec(failed[i].line);
    print(" on hart ");
    print_dec(failed[i].hart);
    print(": 0x");
    print_hex(failed[i].got);
    print(", not 0x");
    print_hex(failed[i].want);
    print("\n");
  }
  print(failures ? "tags: FAILED\n" : "tags: all checks passed\n");
  return failures;
}
