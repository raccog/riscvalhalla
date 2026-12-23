// Two harts at once: what each has of its own in the CLINT and PLIC, and what they
// share. Returns the number of failures. `make soc-smp-tests` runs this on the RTL
// devices, and tests/rtl.rs in lockstep, with the simulator's devices.
#include "soc.h"

#define MSI (1 << 3)
#define MTI (1 << 7)
#define SEI (1 << 9)
#define MEI (1 << 11)
#define MIE (1 << 3)
#define MPRV (1 << 17)
#define MPP_S (1 << 11)
#define MPP (3 << 11)
#define INTERRUPT (1UL << 63)

#define MSIP(hart) REG32(CLINT + 4 * (hart))
#define MTIMECMP(hart) REG64(CLINT + 0x4000 + 8 * (hart))
#define MTIME REG64(CLINT + 0xbff8)
#define PRIORITY(source) REG32(PLIC + 4 * (source))
#define ENABLE(context) REG32(PLIC + 0x2000 + 0x80 * (context))
#define THRESHOLD(context) REG32(PLIC + 0x200000 + 0x1000 * (context))
#define CLAIM(context) REG32(PLIC + 0x200004 + 0x1000 * (context))
#define UART_IRQ 10

#ifndef ROUNDS
#define ROUNDS 40
#endif

#define LINE __attribute__((aligned(64)))
#define PAGE __attribute__((aligned(4096)))
#define fence() asm volatile("fence rw, rw" ::: "memory")

// ------------------------------------------------------------- reporting

// Only hart 0 prints, at the end.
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

// ----------------------------------------------------------------- traps

static struct LINE {
  volatile uint64_t cause;
  volatile uint32_t count, claimed, flushes;
} trapped[2];

// What an IPI asks for besides an interrupt.
static volatile uint32_t flush_code, flush_pages;

__attribute__((interrupt("machine"), aligned(4))) static void trap(void) {
  uint64_t hart = csr_read(mhartid), cause = csr_read(mcause);
  trapped[hart].cause = cause;
  if (cause == (INTERRUPT | 3)) {
    MSIP(hart) = 0;
    if (flush_code) asm volatile("fence.i");
    if (flush_pages) asm volatile("sfence.vma");
    if (flush_code || flush_pages) trapped[hart].flushes++;
  } else if (cause == (INTERRUPT | 7)) {
    MTIMECMP(hart) = -1;
  } else if (cause == (INTERRUPT | 11)) {
    uint32_t source = CLAIM(2 * hart);
    trapped[hart].claimed = source;
    REG8(UART + 1) = 0;
    CLAIM(2 * hart) = source;
  } else {
    csr_write(mepc, csr_read(mepc) + 4);
  }
  fence();
  trapped[hart].count++;
}

static void wait_for_trap(int hart, uint32_t count) {
  while (trapped[hart].count < count) {}
}

// ----------------------------------------------------------------- CLINT

static void test_ipis(int hart) {
  int other = !hart;
  uint32_t before = trapped[hart].count;
  CHECK(csr_read(mhartid), hart);
  csr_write(mie, MSI);
  meet();
  // One way and back, by an interrupt each time.
  csr_set(mstatus, MIE);
  for (int i = 1; i <= ROUNDS; i++) {
    if (hart == 0) MSIP(1) = 1;
    wait_for_trap(hart, before + i);
    if (hart == 1) MSIP(0) = 1;
  }
  csr_clear(mstatus, MIE);
  CHECK(trapped[hart].count, before + ROUNDS);
  CHECK(trapped[hart].cause, INTERRUPT | 3);
  meet();

  // Both at once, each asleep until the other's comes. Interrupts are off, so that one
  // that comes before the WFI ends it.
  for (int i = 0; i < ROUNDS; i++) {
    MSIP(other) = 1;
    while (!(csr_read(mip) & MSI)) asm volatile("wfi");
    CHECK(MSIP(hart), 1);
    MSIP(hart) = 0;
    CHECK(csr_read(mip) & MSI, 0);
    meet();
  }

  // Nobody is interrupted by its own request to the other.
  if (hart == 0) {
    MSIP(1) = 1;
    CHECK(csr_read(mip) & MSI, 0);
    CHECK(REG64(CLINT), 1UL << 32);
    fence();
  }
  meet();
  if (hart == 1) {
    CHECK(csr_read(mip) & MSI, MSI);
    MSIP(1) = 0;
  }
  meet();
  CHECK(csr_read(mip) & MSI, 0);
  csr_write(mie, 0);
}

static volatile uint64_t stamp LINE;

static void test_timers(int hart) {
  int other = !hart;
  uint32_t before = trapped[hart].count;
  CHECK(MTIMECMP(hart), -1);
  meet();
  // One hart's, then the other's; the one whose it is not sees nothing.
  for (int turn = 0; turn < 2; turn++) {
    if (hart == turn) {
      MTIMECMP(hart) = MTIME + 100;
      CHECK(csr_read(mip) & MTI, 0);
      csr_write(mie, MTI);
      asm volatile("wfi");
      CHECK(csr_read(mip) & MTI, MTI);
      csr_write(mie, 0);
    }
    meet();
    CHECK(csr_read(mip) & MTI, hart == turn ? MTI : 0);
    meet();
    MTIMECMP(turn) = -1;  // either may write it
    CHECK(csr_read(mip) & MTI, 0);
    meet();
  }
  // Both, a little apart, and each as an interrupt.
  uint64_t due = MTIME + 200 + 40 * hart;
  MTIMECMP(hart) = due;
  csr_write(mie, MTI);
  csr_set(mstatus, MIE);
  wait_for_trap(hart, before + 1);
  csr_clear(mstatus, MIE);
  csr_write(mie, 0);
  CHECK(trapped[hart].cause, INTERRUPT | 7);
  CHECK(csr_read(time) >= due, 1);
  meet();

  // One clock for both: time does not go back from one to the other.
  for (int i = 0; i < ROUNDS; i++) {
    if (hart == (i & 1)) {
      stamp = csr_read(time);
      meet();
    } else {
      meet();
      uint64_t now = csr_read(time);
      CHECK(now >= stamp && now - stamp < 1000, 1);
    }
    meet();
  }
  CHECK(MTIMECMP(other), -1);
}

// ------------------------------------------------------------------ PLIC

static volatile uint32_t claims[2];

static void ask_to_send(void) {
  while (!(REG8(UART + 5) & 0x40)) {}
  REG8(UART + 1) = 2;
}

static void test_plic(int hart) {
  if (hart == 0) {
    PRIORITY(UART_IRQ) = 3;
    for (int c = 0; c < 4; c++) {
      ENABLE(c) = 0;
      THRESHOLD(c) = 0;
      CHECK(CLAIM(c), 0);
    }
    ENABLE(4) = -1;  // there is no third hart
    CHECK(ENABLE(4), 0);
  }
  meet();
  // To each context in turn.
  for (int c = 0; c < 4; c++) {
    if (hart == 0) {
      ENABLE(c) = 1 << UART_IRQ;
      CHECK(ENABLE(c), 1 << UART_IRQ);
      CHECK(ENABLE(c ^ 2), 0);
      ask_to_send();
      while (!(REG32(PLIC + 0x1000) >> UART_IRQ & 1)) {}
    }
    meet();
    CHECK(csr_read(mip) & (MEI | SEI), c / 2 != hart ? 0 : c % 2 ? SEI : MEI);
    meet();
    if (hart == 1) THRESHOLD(c) = 3;
    meet();
    CHECK(csr_read(mip) & (MEI | SEI), 0);
    meet();
    if (hart == 1) {
      THRESHOLD(c) = 0;
      REG8(UART + 1) = 0;
      CHECK(CLAIM(c ^ 2), 0);
      CHECK(CLAIM(c), UART_IRQ);
      CLAIM(c) = UART_IRQ;
      ENABLE(c) = 0;
    }
    meet();
  }

  // An interrupt for both, which only one can claim.
  if (hart == 0) ENABLE(0) = ENABLE(2) = 1 << UART_IRQ;
  for (int i = 0; i < ROUNDS / 4; i++) {
    if (hart == 0) {
      ask_to_send();
      while (!(csr_read(mip) & MEI)) {}
    }
    meet();
    claims[hart] = CLAIM(2 * hart);
    meet();
    CHECK(claims[0] + claims[1], UART_IRQ);
    if (hart == 0) REG8(UART + 1) = 0;
    meet();
    if (claims[hart]) CLAIM(2 * hart) = UART_IRQ;
    meet();
  }

  // And taken as an interrupt by hart 1.
  if (hart == 0) ENABLE(0) = 0;
  meet();
  uint32_t before = trapped[1].count;
  meet();
  if (hart == 0) {
    ask_to_send();
    wait_for_trap(1, before + 1);
  } else {
    csr_write(mie, MEI);
    csr_set(mstatus, MIE);
    wait_for_trap(1, before + 1);
    csr_clear(mstatus, MIE);
    csr_write(mie, 0);
    CHECK(trapped[1].cause, INTERRUPT | 11);
    CHECK(trapped[1].claimed, UART_IRQ);
  }
  meet();
  if (hart == 0) ENABLE(2) = 0;
  meet();
}

// ---------------------------------------------------------------- memory

static struct LINE {
  volatile uint64_t by_amo, by_lrsc;
  volatile uint32_t narrow_amo, narrow_lrsc;
  volatile uint64_t largest;
} counters;
static volatile uint32_t lock LINE;
static volatile uint64_t guarded[2] LINE = {0, -1};

static void test_atomics(int hart) {
  meet();
  for (int i = 0; i < 4 * ROUNDS; i++) {
    uint64_t old, fail;
    asm volatile("amoadd.d zero, %1, (%0)" ::"r"(&counters.by_amo), "r"(3L) : "memory");
    asm volatile("amoadd.w zero, %1, (%0)" ::"r"(&counters.narrow_amo), "r"(-1L) : "memory");
    asm volatile("amomaxu.d zero, %1, (%0)" ::"r"(&counters.largest), "r"(2L * i + hart)
                 : "memory");
    asm volatile("1: lr.d %0, (%2); addi %0, %0, 5; sc.d %1, %0, (%2); bnez %1, 1b"
                 : "=&r"(old), "=&r"(fail) : "r"(&counters.by_lrsc) : "memory");
    asm volatile("1: lr.w %0, (%2); addi %0, %0, 7; sc.w %1, %0, (%2); bnez %1, 1b"
                 : "=&r"(old), "=&r"(fail) : "r"(&counters.narrow_lrsc) : "memory");
    do asm volatile("amoswap.w.aq %0, %1, (%2)" : "=r"(old) : "r"(1), "r"(&lock) : "memory");
    while (old);
    uint64_t value = guarded[0];
    CHECK(guarded[1], ~value);
    guarded[0] = value + 1;
    guarded[1] = ~(value + 1);
    asm volatile("amoswap.w.rl zero, zero, (%0)" ::"r"(&lock) : "memory");
  }
  meet();
  uint64_t all = 8 * ROUNDS;
  CHECK(counters.by_amo, 3 * all);
  CHECK(counters.narrow_amo, (uint32_t)-all);
  CHECK(counters.by_lrsc, 5 * all);
  CHECK(counters.narrow_lrsc, 7 * all);
  CHECK(counters.largest, all - 1);
  CHECK(guarded[0], all);
}

// An SC must fail if the other hart has written there since the LR, even the same value,
// and even if an LR of an address that does not exist has come in between.
static volatile uint64_t reserved[8] LINE;
static void test_reservation(int hart) {
  for (int i = 0; i < ROUNDS; i++) {
    uint64_t old, fail;
    meet();
    if (hart == 0) {
      asm volatile("lr.d %0, (%1)" : "=r"(old) : "r"(reserved) : "memory");
      if (i & 2) asm volatile("lr.d %0, (%1)" : "=r"(old) : "r"(8L) : "memory");
      meet();
      meet();
      asm volatile("sc.d %0, %1, (%2)" : "=r"(fail) : "r"(99L), "r"(reserved) : "memory");
      CHECK(fail != 0, 1);
      CHECK(reserved[0], 0);
    } else {
      meet();
      if (i & 1) reserved[0] = 0;
      else asm volatile("amoor.d zero, zero, (%0)" ::"r"(reserved) : "memory");
      meet();
    }
  }
}

static volatile uint64_t data[16] LINE, flag LINE, x LINE, y LINE, seen[2] LINE;

static void test_order(int hart) {
  // Message passing, one way and then the other.
  for (int sender = 0; sender < 2; sender++) {
    meet();
    for (uint64_t i = 1; i <= 2 * ROUNDS; i++) {
      if (hart == sender) {
        data[8 * (i & 1)] = i;
        asm volatile("fence w, w" ::: "memory");
        flag = i;
        while (flag != 0) {}
      } else {
        while (flag != i) {}
        asm volatile("fence r, r" ::: "memory");
        CHECK(data[8 * (i & 1)], i);
        flag = 0;
      }
    }
  }
  // Store buffering: at least one has to see the other's store.
  for (int i = 0; i < 2 * ROUNDS; i++) {
    meet();
    volatile uint64_t *mine = hart ? &y : &x, *others = hart ? &x : &y;
    for (int j = 0; j < (hart ? i % 8 : 4); j++) asm volatile("nop");
    *mine = 1;
    fence();
    seen[hart] = *others;
    meet();
    CHECK(seen[0] | seen[1], 1);
    meet();
    *mine = 0;
  }
}

// Loads and stores across two lines, while the other hart writes to both.
static volatile uint64_t pair[16] LINE;
static void test_crossing(int hart) {
  volatile uint32_t *halves = (volatile uint32_t *)((uintptr_t)&pair[7] + 4);
  meet();
  for (uint32_t i = 1; i <= 4 * ROUNDS; i++) {
    if (hart == 0) {
      // The first half is written first, so the second is never ahead. The load reads
      // them in that order too, and may miss only a store to the first.
      halves[0] = i;
      halves[1] = i;
    } else {
      uint64_t both;
      asm volatile("ld %0, 0(%1)" : "=r"(both) : "r"(halves) : "memory");
      uint32_t first = both, second = both >> 32;
      CHECK(first <= 4 * ROUNDS && second <= 4 * ROUNDS, 1);
      asm volatile("sd %0, 0(%1)" ::"r"(both), "r"((uintptr_t)&pair[8] + 60) : "memory");
    }
  }
  meet();
}

// ----------------------------------------------------- code and page tables

// li a0, 0; ret
static uint32_t code[16] LINE = {0x00000513, 0x00008067};

static void test_remote_fence_i(int hart) {
  int (*run)(void) = (int (*)(void))code;
  for (int i = 1; i <= ROUNDS; i++) {
    CHECK(run(), i - 1);
    meet();
    uint32_t before = trapped[1].flushes;
    meet();
    if (hart == 0) {
      *(volatile uint32_t *)code = 0x00000513 | i << 20;
      fence();
      flush_code = 1;
      MSIP(1) = 1;
      while (trapped[1].flushes == before) {}
      flush_code = 0;
      asm volatile("fence.i");
    } else {
      csr_write(mie, MSI);
      csr_set(mstatus, MIE);
      while (trapped[1].flushes == before) CHECK((unsigned)(run() - (i - 1)) <= 1, 1);
      csr_clear(mstatus, MIE);
      csr_write(mie, 0);
    }
    meet();
  }
  CHECK(run(), ROUNDS);
  meet();
}

static volatile uint64_t root[512] PAGE, middle[512] PAGE, table[512] PAGE, pages[2][512] PAGE;
#define WINDOW 0x40000000UL
#define POINTER(to) ((uint64_t)(to) >> 2 | 1)
#define LEAF(to) ((uint64_t)(to) >> 2 | 0xc7)

// A load as if from S mode, through the page tables.
static uint64_t load_mapped(uint64_t addr) {
  uint64_t value;
  asm volatile(
      ".option push; .option norvc; csrs mstatus, %2; ld %0, 0(%1); csrc mstatus, %2; .option pop"
      : "=&r"(value) : "r"(addr), "r"((uint64_t)MPRV) : "memory");
  return value;
}

static void test_remote_sfence(int hart) {
  if (hart == 0) {
    root[WINDOW >> 30] = POINTER(middle);
    middle[0] = POINTER(table);
    table[0] = LEAF(pages[0]);
    pages[0][0] = 100;
    pages[1][0] = 101;
    fence();
  }
  meet();
  csr_clear(mstatus, MPP);
  csr_set(mstatus, MPP_S);
  csr_write(satp, 8UL << 60 | (uint64_t)root >> 12);
  asm volatile("sfence.vma");
  for (int i = 1; i <= ROUNDS; i++) {
    CHECK(load_mapped(WINDOW), 100 + !(i & 1));
    meet();
    uint32_t before = trapped[1].flushes;
    meet();
    if (hart == 0) {
      table[0] = LEAF(pages[i & 1]);
      fence();
      flush_pages = 1;
      MSIP(1) = 1;
      while (trapped[1].flushes == before) {}
      flush_pages = 0;
      asm volatile("sfence.vma %0, zero" ::"r"(WINDOW));
    } else {
      csr_write(mie, MSI);
      // The old page or the new one, until the fence. MPP does not survive a trap.
      while (trapped[1].flushes == before) {
        uint64_t value = load_mapped(WINDOW);
        CHECK(value == 100 || value == 101, 1);
        csr_set(mstatus, MIE);
        csr_clear(mstatus, MIE);
        csr_clear(mstatus, MPP);
        csr_set(mstatus, MPP_S);
      }
      csr_write(mie, 0);
    }
    CHECK(load_mapped(WINDOW), 100 + (i & 1));
    meet();
  }
  csr_write(satp, 0);
  asm volatile("sfence.vma");
  meet();
}

static void run(int hart) {
  csr_write(mtvec, trap);
  meet();
  test_ipis(hart);
  test_timers(hart);
  test_plic(hart);
  test_atomics(hart);
  test_reservation(hart);
  test_order(hart);
  test_crossing(hart);
  test_remote_fence_i(hart);
  test_remote_sfence(hart);
  meet();
}

void other_main(void) {
  if (csr_read(mhartid) == 1) run(1);
}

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
  print(failures ? "smp: FAILED\n" : "smp: all checks passed\n");
  return failures;
}
