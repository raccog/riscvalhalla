// Measures memory: how long a load takes, by the size of what it is picked from, and
// how fast lines can be read, written and copied in order. Where there is a second
// hart, all of it again while that one copies other memory.
#include "soc.h"

#define MINE 0x81000000UL
#define OTHERS 0x84000000UL
#define LINE 64
#define MHZ 48
#ifndef LARGEST  // a simulation has no time for much
#define LARGEST (4 << 20)
#endif

static volatile uint32_t present, busy, stopped;

// Walks all lines of `size` bytes, a power of two, in an order that no prefetcher
// follows, and returns cycles per load in tenths.
static uint64_t chase(uint64_t size) {
  uint64_t lines = size / LINE, i = 0;
  do {
    uint64_t next = (i * 1664525 + 1013904223) % lines;
    REG64(MINE + i * LINE) = MINE + next * LINE;
    i = next;
  } while (i != 0);
  uint64_t loads = lines < 4096 ? 4096 : lines, p = MINE, start = 0;
  for (int pass = 0; pass < 2; pass++) {
    start = csr_read(mcycle);
    for (uint64_t n = loads; n; n -= 8) {
      p = REG64(p); p = REG64(p); p = REG64(p); p = REG64(p);
      p = REG64(p); p = REG64(p); p = REG64(p); p = REG64(p);
    }
  }
  return (csr_read(mcycle) - start) * 10 / loads;
}

static void read_lines(uint64_t from, uint64_t size) {
  for (uint64_t p = from; p < from + size; p += LINE) {
    REG64(p); REG64(p + 8); REG64(p + 16); REG64(p + 24);
    REG64(p + 32); REG64(p + 40); REG64(p + 48); REG64(p + 56);
  }
}

static void write_lines(uint64_t to, uint64_t size) {
  for (uint64_t p = to; p < to + size; p += LINE) {
    REG64(p) = 0; REG64(p + 8) = 0; REG64(p + 16) = 0; REG64(p + 24) = 0;
    REG64(p + 32) = 0; REG64(p + 40) = 0; REG64(p + 48) = 0; REG64(p + 56) = 0;
  }
}

static void copy_lines(uint64_t to, uint64_t from, uint64_t size) {
  for (uint64_t i = 0; i < size; i += LINE) {
    uint64_t p = from + i, q = to + i;
    uint64_t a = REG64(p), b = REG64(p + 8), c = REG64(p + 16), d = REG64(p + 24);
    uint64_t e = REG64(p + 32), f = REG64(p + 40), g = REG64(p + 48), h = REG64(p + 56);
    REG64(q) = a; REG64(q + 8) = b; REG64(q + 16) = c; REG64(q + 24) = d;
    REG64(q + 32) = e; REG64(q + 40) = f; REG64(q + 48) = g; REG64(q + 56) = h;
  }
}

static void print_tenths(uint64_t n) {
  print_dec(n / 10);
  put('.');
  put('0' + n % 10);
}

static void rate(const char *what, uint64_t size, uint64_t cycles) {
  uint64_t tenths = cycles * 10 / (size / LINE);
  print("  ");
  print(what);
  print(" ");
  print_dec(LINE * MHZ * 10 / tenths);
  print(" MB/s, ");
  print_tenths(tenths);
  print(" cycles a line\n");
}

static void measure(void) {
  for (uint64_t size = 8 << 10; size <= LARGEST; size *= 2) {
    uint64_t tenths = chase(size);
    print("  a load from ");
    print_dec(size >> 10);
    print(" KiB: ");
    print_tenths(tenths);
    print(" cycles\n");
  }
  uint64_t t0 = csr_read(mcycle);
  read_lines(MINE, LARGEST);
  uint64_t t1 = csr_read(mcycle);
  write_lines(MINE, LARGEST);
  uint64_t t2 = csr_read(mcycle);
  copy_lines(MINE + LARGEST + 4096, MINE, LARGEST);
  uint64_t t3 = csr_read(mcycle);
  rate("read ", LARGEST, t1 - t0);
  rate("write", LARGEST, t2 - t1);
  rate("copy ", LARGEST, t3 - t2);
}

void other_main(void) {
  present = 1;
  while (!busy) {}
  while (busy) copy_lines(OTHERS + LARGEST + 4096, OTHERS, 65536);
  stopped = 1;
}

int main(void) {
  for (uint64_t start = csr_read(mcycle); csr_read(mcycle) - start < 10000;) {}
  print("memory alone\n");
  measure();
  if (present) {
    busy = 1;
    print("with the other hart copying\n");
    measure();
    busy = 0;
    while (!stopped) {}
  }
  print("speed: done\n");
  return 0;
}
