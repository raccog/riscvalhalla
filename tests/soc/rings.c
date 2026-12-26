// Sends raw samples of the ring oscillators over the serial line, for tools/measure-rings to
// measure them. A line asks for them, with four decimal numbers:
//
//   SELECT INTERVAL WORDS BUSY
//
// The first two are the registers of rtl/soc/entropy.sv. WORDS doublewords come back, after a line
// with "samples LOST TICKS SUM": whether any were left out, how long it took in ticks of 12 MHz, and
// the sum of the words. With BUSY 1 both cores calculate and write to memory meanwhile, and with 0
// core 1 is idle, and core 0 only fetches the samples.
#include "soc.h"

#define ENTROPY 0x100a0000UL
#define CONTROL REG64(ENTROPY + 0x00)
#define INTERVAL REG64(ENTROPY + 0x08)
#define SELECT REG64(ENTROPY + 0x10)
#define STATUS REG64(ENTROPY + 0x18)
#define DATA REG64(ENTROPY + 0x20)
#define MTIME REG64(CLINT + 0xbff8)
#define MSIP(hart) REG32(CLINT + 4 * (hart))
#define MSI (1 << 3)

// Beyond what link.ld has. For each core to calculate with there is more than the caches hold, so
// that the DDR2 is busy too.
#define WORK(hart) ((uint64_t *)(0x80800000UL + 0x40000 * (hart)))
#define WORK_WORDS 32768
#define SAMPLES ((uint64_t *)0x81000000UL)
#define MOST_WORDS (4 << 20)

static volatile uint32_t busy;

static uint64_t calculate(uint64_t *memory, uint64_t *at, uint64_t state) {
  for (int i = 0; i < 16; i++) {
    state = state * 6364136223846793005UL + 1442695040888963407UL;
    memory[*at] ^= state;
    *at = (*at + 9) % WORK_WORDS;
  }
  return state;
}

int other_main(void) {
  uint64_t at = 0, state = 2;
  // WFI goes on when this is pending, as interrupts are off.
  csr_write(mie, MSI);
  for (;;) {
    while (!busy) {
      asm volatile("wfi");
      MSIP(1) = 0;
    }
    state = calculate(WORK(1), &at, state);
  }
}

static uint64_t number(void) {
  uint64_t n = 0;
  for (int digits = 0;;) {
    while (!(REG8(UART + 5) & 1)) {}
    uint8_t c = REG8(UART);
    if (c >= '0' && c <= '9') {
      n = 10 * n + c - '0';
      digits++;
    } else if (digits) {
      return n;
    }
  }
}

int main(void) {
  for (;;) {
    print("ready\n");
    uint64_t select = number(), interval = number(), words = number(), load = number();
    if (words > MOST_WORDS) words = MOST_WORDS;
    busy = load;
    MSIP(1) = 1;
    CONTROL = 0;
    SELECT = select;
    INTERVAL = interval;
    STATUS = 2;
    uint64_t at = 0, state = 1, sum = 0, start = MTIME;
    CONTROL = 1;
    for (uint64_t i = 0; i < words;) {
      if (STATUS & 1) SAMPLES[i++] = DATA;
      else if (load) state = calculate(WORK(0), &at, state);
    }
    uint64_t lost = STATUS >> 1 & 1, ticks = MTIME - start;
    CONTROL = 0;
    busy = 0;
    for (uint64_t i = 0; i < words; i++) sum += SAMPLES[i];
    print("samples ");
    print_dec(lost);
    put(' ');
    print_dec(ticks);
    put(' ');
    print_dec(sum);
    print("\n");
    for (uint64_t i = 0; i < words; i++)
      for (int j = 0; j < 64; j += 8) put(SAMPLES[i] >> j);
  }
}
