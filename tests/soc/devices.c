// Checks the devices, the address map and the RAM. Returns the number of failures.
#include "soc.h"

#define MSI (1 << 3)
#define MTI (1 << 7)
#define SEI (1 << 9)
#define MEI (1 << 11)
#define MIE (1 << 3)
#define INTERRUPT (1UL << 63)

#define PRIORITY(source) REG32(PLIC + 4 * (source))
#define PENDING REG32(PLIC + 0x1000)
#define ENABLE(context) REG32(PLIC + 0x2000 + 0x80 * (context))
#define THRESHOLD(context) REG32(PLIC + 0x200000 + 0x1000 * (context))
#define CLAIM(context) REG32(PLIC + 0x200004 + 0x1000 * (context))
#define UART_IRQ 10

#define MSIP REG32(CLINT)
#define MTIMECMP REG64(CLINT + 0x4000)
#define MTIME REG64(CLINT + 0xbff8)

extern char __free[], __free_end[];

static int failures;

static void check_equal(const char *what, int line, uint64_t got, uint64_t want) {
  if (got == want) return;
  failures++;
  print("FAIL line ");
  print_dec(line);
  print(": ");
  print(what);
  print(" is 0x");
  print_hex(got);
  print(", not 0x");
  print_hex(want);
  print("\n");
}
#define CHECK(got, want) \
  do { uint64_t g_ = (got); check_equal(#got, __LINE__, g_, want); } while (0)

// ----------------------------------------------------------------- traps

// The last trap and how many there have been. An interrupt handler has to end what
// caused it; `claimed` is what the PLIC said.
static volatile uint64_t trap_cause, trap_value;
static volatile int traps, claimed;

// Exceptions come from `lw`-sized instructions below and from fetches, which
// return to ra.
__attribute__((interrupt("machine"), aligned(4))) static void trap(void) {
  trap_cause = csr_read(mcause);
  trap_value = csr_read(mtval);
  traps++;
  if (trap_cause == (INTERRUPT | 3)) MSIP = 0;
  else if (trap_cause == (INTERRUPT | 7)) MTIMECMP = -1;
  else if (trap_cause == (INTERRUPT | 11)) {
    claimed = CLAIM(0);
    REG8(UART + 1) = 0;
    CLAIM(0) = claimed;
  } else csr_write(mepc, csr_read(mepc) + 4);
}

// The cause of the exception that an access makes, or 0.
#define FAULT(instruction, address)                                              \
  ({                                                                             \
    int before_ = traps;                                                         \
    uint64_t scratch_ = 0;                                                       \
    asm volatile(".option push; .option norvc; " instruction " %0, (%1); .option pop" \
                 : "+r"(scratch_) : "r"((uint64_t)(address)) : "memory");        \
    traps == before_ ? 0 : trap_cause;                                           \
  })

// Waits with interrupts on until one comes, or gives up.
static uint64_t interrupt(uint64_t enable) {
  int before = traps;
  csr_write(mie, enable);
  csr_set(mstatus, MIE);
  for (int i = 0; i < 1000 && traps == before; i++) asm volatile("nop");
  // Another, if there is one, is a mistake: the first was dealt with.
  for (int i = 0; i < 100; i++) asm volatile("nop");
  csr_clear(mstatus, MIE);
  csr_write(mie, 0);
  int count = traps - before;
  return count == 0 ? 0 : count == 1 ? trap_cause : -1;
}

// ----------------------------------------------------------------- tests

static void test_clint(void) {
  CHECK(MSIP, 0);
  CHECK(csr_read(mip) & MSI, 0);
  MSIP = 0xffffffff;
  CHECK(MSIP, 1);
  CHECK(csr_read(mip) & MSI, MSI);
  CHECK(interrupt(MSI), INTERRUPT | 3);
  CHECK(csr_read(mip) & MSI, 0);

  CHECK(csr_read(mip) & MTI, 0);
  REG32(CLINT + 0x4004) = 0x12345678;
  CHECK(MTIMECMP, 0x12345678ffffffff);
  REG32(CLINT + 0x4000) = 0x9abcdef0;
  CHECK(MTIMECMP, 0x123456789abcdef0);
  CHECK(REG32(CLINT + 0x4004), 0x12345678);
  MTIMECMP = MTIME + 100;
  CHECK(csr_read(mip) & MTI, 0);
  CHECK(interrupt(MTI), INTERRUPT | 7);
  CHECK(csr_read(mip) & MTI, 0);
  MTIMECMP = MTIME + 200;
  csr_write(mie, MTI);
  asm volatile("wfi");  // interrupts are off, so this only waits
  CHECK(csr_read(mip) & MTI, MTI);
  csr_write(mie, 0);
  MTIMECMP = -1;

  // The CSR, and the rate: a tick every four cycles.
  uint64_t start = MTIME, cycles = csr_read(mcycle);
  CHECK(csr_read(time) - start < 20, 1);
  while (MTIME < start + 1000) {}
  cycles = csr_read(mcycle) - cycles;
  CHECK(cycles > 3950 && cycles < 4100, 1);
  uint64_t now = MTIME;
  for (int i = 0; i < 16; i++) {  // so that some writes meet a tick
    MTIME = 0x500000000;
    CHECK(MTIME - 0x500000000 < 20, 1);
    for (int j = 0; j < i; j++) asm volatile("nop");
  }
  MTIME = now;
  CHECK(REG64(CLINT + 0x8000), 0);
}

static void test_uart(void) {
  REG8(UART) = '\r';
  while (!(REG8(UART + 5) & 0x20)) {}
  CHECK(REG8(UART + 5), 0x20);  // the byte has left the FIFO but is still going out
  while (!(REG8(UART + 5) & 0x40)) {}
  REG8(UART + 7) = 0x5a;
  CHECK(REG8(UART + 7), 0x5a);
  CHECK(REG8(UART + 2), 0xc1);
  CHECK(REG8(UART + 6), 0xb0);
  REG8(UART + 3) = 0x83;
  CHECK(REG8(UART), 1);
  CHECK(REG8(UART + 1), 0);
  REG8(UART + 3) = 0x03;

  // In loopback nothing goes out on the line, so collect results and print later.
  REG8(UART + 4) = 0x1b;
  uint8_t modem = REG8(UART + 6), empty = REG8(UART + 5);
  for (int i = 0; i < 17; i++) REG8(UART) = 0xa0 + i;
  uint8_t full = REG8(UART + 5), cleared = REG8(UART + 5);
  REG8(UART + 1) = 1;
  uint8_t received = REG8(UART + 2);
  int wrong = 0;
  for (int i = 0; i < 16; i++) wrong += REG8(UART) != 0xa0 + i;
  uint8_t drained = REG8(UART + 5);
  REG8(UART + 1) = 2;
  uint8_t sent = REG8(UART + 2), none = REG8(UART + 2);
  REG8(UART + 1) = 0;
  REG8(UART + 4) = 0;
  CHECK(modem, 0x90 | 0x20);
  CHECK(empty, 0x60);
  CHECK(full, 0x63);
  CHECK(cleared, 0x61);
  CHECK(received, 0xc4);
  CHECK(wrong, 0);
  CHECK(drained, 0x60);
  CHECK(sent, 0xc2);
  CHECK(none, 0xc1);
}

static void test_plic(void) {
  PRIORITY(0) = 7;
  CHECK(PRIORITY(0), 0);
  PRIORITY(UART_IRQ) = 0xff;
  CHECK(PRIORITY(UART_IRQ), 7);
  PRIORITY(UART_IRQ) = 3;
  ENABLE(0) = ENABLE(1) = 0xffffffff;
  CHECK(ENABLE(0), 0xfffe);
  ENABLE(0) = 1 << UART_IRQ;
  ENABLE(1) = 0;
  THRESHOLD(0) = 3;
  THRESHOLD(1) = 0;
  CHECK(THRESHOLD(0), 3);
  CHECK(CLAIM(0), 0);

  // The UART asks to send. Its line stays up, as nothing reads IIR.
  while (!(REG8(UART + 5) & 0x40)) {}
  REG8(UART + 1) = 2;
  uint32_t pending = PENDING, masked = csr_read(mip) & (MEI | SEI);
  THRESHOLD(0) = 2;
  uint32_t raised = csr_read(mip) & (MEI | SEI);
  uint32_t claim = CLAIM(0), again = CLAIM(0);
  uint32_t busy = csr_read(mip) & MEI, still = PENDING;
  CLAIM(0) = UART_IRQ + 1;  // not the one claimed
  uint32_t other = PENDING;
  CLAIM(1) = UART_IRQ;      // not enabled there
  uint32_t wrong_context = PENDING;
  CLAIM(0) = UART_IRQ;
  uint32_t completed = PENDING;
  // Now to S mode.
  ENABLE(0) = 0;
  ENABLE(1) = 1 << UART_IRQ;
  uint32_t supervisor = csr_read(mip) & (MEI | SEI);
  REG8(UART + 1) = 0;
  uint32_t kept = PENDING;
  uint32_t claim_s = CLAIM(1);
  CLAIM(1) = claim_s;
  uint32_t gone = PENDING, lowered = csr_read(mip) & (MEI | SEI);
  ENABLE(1) = 0;
  CHECK(pending, 1 << UART_IRQ);
  CHECK(masked, 0);
  CHECK(raised, MEI);
  CHECK(claim, UART_IRQ);
  CHECK(again, 0);
  CHECK(busy, 0);
  CHECK(still, 0);
  CHECK(other, 0);
  CHECK(wrong_context, 0);
  CHECK(completed, 1 << UART_IRQ);
  CHECK(supervisor, SEI);
  CHECK(kept, 1 << UART_IRQ);
  CHECK(claim_s, UART_IRQ);
  CHECK(gone, 0);
  CHECK(lowered, 0);

  ENABLE(0) = 1 << UART_IRQ;
  while (!(REG8(UART + 5) & 0x40)) {}
  REG8(UART + 1) = 2;
  CHECK(interrupt(MEI), INTERRUPT | 11);
  CHECK(claimed, UART_IRQ);

  // Once claimed it must not interrupt again, even if the handler turns interrupts
  // on at once.
  int before = traps;
  while (!(REG8(UART + 5) & 0x40)) {}
  REG8(UART + 1) = 2;
  csr_write(mie, MEI);
  asm volatile("lw %0, 0(%1); csrsi mstatus, 8; nop; nop; nop; nop; csrci mstatus, 8"
               : "=r"(claim) : "r"(&CLAIM(0)));
  csr_write(mie, 0);
  REG8(UART + 1) = 0;
  CLAIM(0) = claim;
  CHECK(claim, UART_IRQ);
  CHECK(traps, before);
  ENABLE(0) = 0;
}

static void test_faults(void) {
  CHECK(FAULT("lw", UART), 5);
  CHECK(FAULT("sh", UART + 2), 7);
  CHECK(FAULT("lb", PLIC + 0x200004), 5);
  CHECK(FAULT("ld", PLIC), 5);
  CHECK(FAULT("sd", PLIC), 7);
  CHECK(FAULT("ld", 0x1000), 0);
  CHECK(FAULT("sw", 0x1000), 7);
  CHECK(FAULT("ld", 0), 5);
  CHECK(FAULT("ld", 0x2000), 5);
  CHECK(FAULT("sd", 0x02010000), 7);
  CHECK(FAULT("ld", 0x0c400000), 5);
  CHECK(FAULT("lb", 0x10001000), 5);
  CHECK(FAULT("lw", 0x10050000), 0);
  CHECK(FAULT("lb", 0x1005004c), 5);
  CHECK(FAULT("sd", 0x10050000), 7);
  CHECK(FAULT("lw", 0x10051000), 5);
  CHECK(FAULT("ld", 0x10090000), 5);
  CHECK(FAULT("sb", 0x10090000), 7);
  CHECK(FAULT("lbu", 0x1009ffff), 0);
  CHECK(FAULT("ld", 0x100a0000), 0);
  CHECK(FAULT("lw", 0x100a0020), 5);
  CHECK(FAULT("sw", 0x100a0000), 7);
  CHECK(FAULT("ld", 0x100a1000), 5);
  CHECK(FAULT("lw", 0x00100000), 0);
  CHECK(FAULT("lw", 0x00101000), 5);
  CHECK(FAULT("ld", 0x7ffffff8), 5);
  CHECK(FAULT("lw", 0x10c000000), 5);
  CHECK(FAULT("lw", 0x102000000), 5);
  CHECK(FAULT("lb", 0x110000005), 5);
  CHECK(FAULT("sd", 0x8000000080000000), 7);
  CHECK(trap_value, 0x8000000080000000);

  // Fetches: the handler would go on 4 bytes further, so send it to a `ret`.
  static const uint64_t targets[] = {CLINT, PLIC, UART, 0x0, 0x2000, 0x90000000};
  for (unsigned i = 0; i < sizeof targets / sizeof *targets; i++) {
    uint64_t cause, value;
    asm volatile(
        "csrr t1, mtvec; la t0, 1f; csrw mtvec, t0; jr %2; .balign 4; 1: csrw mtvec, t1;"
        "csrr %0, mcause; csrr %1, mtval"
        : "=&r"(cause), "=&r"(value) : "r"(targets[i]) : "t0", "t1");
    CHECK(cause, 1);
    CHECK(value, targets[i]);
  }
}

static void test_ram(void) {
  uint64_t *start = (uint64_t *)__free, *end = (uint64_t *)__free_end;
  uint64_t value = 1, wrong = 0;
  for (uint64_t *p = start; p < end; p++) {
    *p = value * (uint64_t)p;
    value = value * 6364136223846793005 + 1442695040888963407;
  }
  value = 1;
  for (uint64_t *p = start; p < end; p++) {
    wrong += *p != value * (uint64_t)p;
    value = value * 6364136223846793005 + 1442695040888963407;
  }
  CHECK(wrong, 0);

  *start = 0x1122334455667788;
  ((uint8_t *)start)[3] = 0xaa;
  ((uint16_t *)start)[3] = 0xbbcc;
  CHECK(*(volatile uint64_t *)start, 0xbbcc3344aa667788);
  CHECK(__atomic_fetch_add((uint32_t *)start + 1, 0x11111111, __ATOMIC_SEQ_CST), 0xbbcc3344);
  CHECK(*(volatile uint64_t *)start, 0xccdd4455aa667788);

  // Code that stores into the doublewords it is being fetched from. The bytes it
  // stores are not instructions, so no FENCE.I is needed.
  uint64_t sum = 0;
  asm volatile(
      ".balign 8; .option push; .option norvc;"
      "la t0, 2f; li t1, 200;"
      "1: sw t1, 0(t0); j 3f; .balign 8;"
      "2: .word 0; 3: lw t2, 0(t0); add %0, %0, t2; addi t1, t1, -1; bnez t1, 1b;"
      ".option pop"
      : "+r"(sum) :: "t0", "t1", "t2", "memory");
  CHECK(sum, 20100);
}

// ------------------------------------------------------------- oscillators

#define ENTROPY(offset) REG64(0x100a0000UL + (offset))
#define CONTROL ENTROPY(0x00)
#define INTERVAL ENTROPY(0x08)
#define SELECT ENTROPY(0x10)
#define STATUS ENTROPY(0x18)
#define DATA ENTROPY(0x20)

static uint64_t next_word(void) {
  for (int i = 0; i < 1000000; i++)
    if (STATUS & 1) return DATA;
  CHECK(STATUS & 1, 1);
  return 0;
}

// Whether the samples are random is not for this to say, only that each ring changes.
static void test_entropy(void) {
  CONTROL = 0;
  STATUS = 2;
  uint64_t intervals[][2] = {{0, 16}, {15, 16}, {16, 16}, {17, 17}, {65535, 65535}, {65536, 65535},
                             {1UL << 63, 65535}};
  for (int i = 0; i < 7; i++) {
    INTERVAL = intervals[i][0];
    CHECK(INTERVAL, intervals[i][1]);
  }
  for (int i = 0; i < 10; i++) {
    SELECT = i;
    CHECK(SELECT, i < 8 ? i : 8);
  }
  SELECT = 1UL << 32;
  CHECK(SELECT, 8);
  CHECK(STATUS, 0);
  CHECK(DATA, 0);

  // 32 words of 8 samples, and then no more until there is room.
  INTERVAL = 100;
  uint64_t start = MTIME;
  CONTROL = 1;
  CHECK(CONTROL, 1);
  while (!(STATUS & 2)) {}
  uint64_t ticks = MTIME - start;
  // 257 samples of 100 clocks, and four clocks to a tick.
  CHECK(ticks >= 6400 && ticks < 6500, 1);
  uint64_t zeroes = 0, ones = 0;
  for (int i = 0; i < 32; i++) {
    CHECK(STATUS & 1, 1);
    uint64_t word = DATA;
    for (int j = 0; j < 64; j += 8) {
      ones |= word >> j & 0xff;
      zeroes |= ~word >> j & 0xff;
    }
  }
  CHECK(ones, 0xff);
  CHECK(zeroes, 0xff);
  STATUS = 2;
  CHECK(STATUS & 2, 0);
  next_word();

  // One ring alone, 64 samples to a word. A change of what is sampled leaves nothing of before.
  for (int ring = 0; ring < 8; ring++) {
    while (!(STATUS & 1)) {}
    SELECT = ring;
    CHECK(STATUS, 0);
    uint64_t word = next_word();
    CHECK(word != 0 && word != ~0UL, 1);
  }

  // Off, they are all at 1, and nothing is sampled.
  CONTROL = 0;
  CHECK(STATUS, 0);
  for (int i = 0; i < 1000; i++) asm volatile("nop");
  CHECK(STATUS, 0);
  INTERVAL = 8192;
  SELECT = 8;
}

int main(void) {
  csr_write(mtvec, trap);
  test_clint();
  test_uart();
  test_plic();
  test_faults();
  test_entropy();
  test_ram();
  print(failures ? "devices: FAILED\n" : "devices: all checks passed\n");
  return failures;
}
