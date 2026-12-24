// Tests all of the DRAM but the 128 KiB that this runs from, and measures it. Returns
// the number of failures. It takes blocks of 4 KiB, STRIDE bytes apart; a simulation
// has time only for some.
#include "soc.h"

#ifndef STRIDE
#define STRIDE 4096
#endif
#define BLOCK 4096
#define START 0x80020000UL
#define END 0x88000000UL
#define TIMEBASE_HZ 12000000

static int failures;

static void check(const char *what, uint64_t addr, uint64_t got, uint64_t want) {
  if (got == want) return;
  if (failures++ >= 10) return;
  print("FAIL ");
  print(what);
  print(" at 0x");
  print_hex(addr);
  print(": 0x");
  print_hex(got);
  print(", not 0x");
  print_hex(want);
  print("\n");
}

static uint64_t now(void) { return REG64(CLINT + 0xbff8); }

static void report(const char *what, uint64_t bytes, uint64_t ticks) {
  print("  ");
  print(what);
  print(" ");
  print_dec(bytes >> 10);
  print(" KiB at ");
  print_dec(bytes * (TIMEBASE_HZ / 1000) / ticks / 1000);
  print(" MB/s\n");
}

// ------------------------------------------------------- address lines

// Reads enough to put every modified line out of both levels of cache.
static void clean(void) {
  for (uint64_t p = END - (1 << 20); p < END; p += 64) REG64(p);
}

// Words whose addresses differ in one bit. Blocks that are STRIDE apart may differ in
// more, so that they would not show two lines that are joined.
static void test_addresses(void) {
  enum { MIDDLE = 0x5555550 };  // so that no bit leads to this program
  print("address lines\n");
  uint64_t p = 0x80000000UL + MIDDLE;
  REG64(p) = p;
  for (int bit = 3; bit < 27; bit++) REG64(p ^ 1UL << bit) = p ^ 1UL << bit;
  clean();
  check("address", p, REG64(p), p);
  for (int bit = 3; bit < 27; bit++)
    check("address", p ^ 1UL << bit, REG64(p ^ 1UL << bit), p ^ 1UL << bit);
}

// ----------------------------------------------------------- every word

// Differs in many bits from one word to the next, and between any two addresses.
static inline uint64_t pattern(uint64_t addr, uint64_t seed) {
  return (addr ^ addr << 32 ^ seed) * 0x9e3779b97f4a7c15;
}

static void test_words(const char *name, uint64_t seed, uint64_t flip) {
  print(name);
  print("\n");
  uint64_t bytes = 0, start = now();
  for (uint64_t block = START; block < END; block += STRIDE, bytes += BLOCK)
    for (uint64_t p = block; p < block + BLOCK; p += 8) REG64(p) = pattern(p, seed) ^ flip;
  uint64_t middle = now();
  for (uint64_t block = START; block < END; block += STRIDE)
    for (uint64_t p = block; p < block + BLOCK; p += 8) {
      uint64_t got = REG64(p), want = pattern(p, seed) ^ flip;
      if (got != want) check("word", p, got, want);
    }
  uint64_t end = now();
  report("wrote", bytes, middle - start);
  report("read ", bytes, end - middle);
}

// ------------------------------------------------- parts of words, atomics

// A line in each block, far enough apart that every one leaves the cache.
static void test_parts(void) {
  print("bytes, halves and atomics\n");
  for (uint64_t block = START; block < END; block += STRIDE) {
    uint64_t p = block + (block >> 9 & 0xfc0);
    for (int i = 0; i < 64; i += 8) REG64(p + i) = 0;
    for (int i = 0; i < 16; i++) REG8(p + i) = block >> 12 ^ i;
    for (int i = 16; i < 32; i += 2) *(volatile uint16_t *)(p + i) = block >> 12 ^ i;
  }
  for (uint64_t block = START; block < END; block += STRIDE) {
    uint64_t p = block + (block >> 9 & 0xfc0);
    __atomic_fetch_add((uint64_t *)(p + 32), block, __ATOMIC_SEQ_CST);
    REG8(p + 45) = 0x5a;
  }
  for (uint64_t block = START; block < END; block += STRIDE) {
    uint64_t p = block + (block >> 9 & 0xfc0);
    for (int i = 0; i < 16; i++) check("byte", p + i, REG8(p + i), (block >> 12 ^ i) & 0xff);
    for (int i = 16; i < 32; i += 2)
      check("half", p + i, *(volatile uint16_t *)(p + i), (block >> 12 ^ i) & 0xffff);
    check("sum", p + 32, REG64(p + 32), block);
    check("lone byte", p + 40, REG64(p + 40), 0x5a0000000000);
    check("zero", p + 48, REG64(p + 48), 0);
  }
}

// ----------------------------------------------------------------- code

// A function in each block, that says which it is.
static void test_code(void) {
  print("code\n");
  for (uint64_t block = START; block < END; block += STRIDE) {
    uint64_t p = block + (block >> 7 & 0x7c0);
    uint32_t number = block >> 12 & 0x7ffff;
    REG32(p + 56) = 0x00000537 | number << 12;  // lui a0, number
    REG32(p + 60) = 0x00c55513;                 // srli a0, a0, 12
    REG32(p + 64) = 0x00008067;                 // ret, in the next line
  }
  asm volatile("fence.i");
  for (uint64_t block = START; block < END; block += STRIDE) {
    uint64_t p = block + (block >> 7 & 0x7c0);
    uint64_t got = ((uint64_t(*)(void))(p + 56))();
    check("code", p, got, block >> 12 & 0x7ffff);
  }
}

// ------------------------------------------------------------- the end

static volatile uint64_t trap_cause;

__attribute__((interrupt("machine"), aligned(4))) static void trap(void) {
  trap_cause = csr_read(mcause);
  csr_write(mepc, csr_read(mepc) + 4);
}

#define FAULT(instruction, address)                                              \
  ({                                                                             \
    uint64_t scratch_ = 0;                                                       \
    trap_cause = 0;                                                              \
    asm volatile(".option push; .option norvc; " instruction " %0, (%1); .option pop" \
                 : "+r"(scratch_) : "r"((uint64_t)(address)) : "memory");        \
    trap_cause;                                                                  \
  })

static void test_end(void) {
  print("the end\n");
  uint64_t old = csr_read(mtvec);
  csr_write(mtvec, trap);
  check("last load", END - 8, FAULT("ld", END - 8), 0);
  check("last store", END - 8, FAULT("sd", END - 8), 0);
  for (uint64_t p = END; p < 0x100000000; p = p == END ? 0x90000000 : p + 0x10000000) {
    check("load past the end", p, FAULT("ld", p), 5);
    check("store past the end", p, FAULT("sd", p), 7);
  }
  csr_write(mtvec, old);
}

// ------------------------------------------------------------- latency

// Loads that each wait for the one before, from lines that are in no cache: in rows
// that are not open, and then line after line, which the L2 cache reads ahead.
static uint64_t chase(uint64_t step) {
  enum { COUNT = 1000 };
  uint64_t p = START;
  for (int i = 0; i < COUNT; i++, p += step) REG64(p) = p + step;
  clean();
  uint64_t start = csr_read(mcycle);
  p = START;
  for (int i = 0; i < COUNT; i++) p = REG64(p);
  return (csr_read(mcycle) - start) / COUNT;
}

int main(void) {
  test_addresses();
  test_words("pattern", 0, 0);
  test_words("inverse", 0, -1);
  test_words("another", 0x5851f42d4c957f2d, 0);
  test_parts();
  test_code();
  test_end();
  print("a load that misses takes ");
  print_dec(chase(65536 + 64));
  print(" cycles, or ");
  print_dec(chase(64));
  print(" from the next line\n");
  print(failures ? "memory: FAILED, " : "memory: all checks passed");
  if (failures) print_dec(failures);
  print("\n");
  return failures;
}
