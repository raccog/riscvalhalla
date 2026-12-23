// Says hello, and shows that the core computes and what its clock does.
#include "soc.h"

#define TIMEBASE_HZ 12000000

static uint8_t composite[20000];

int main(void) {
  print("Hello from the RISC-V core!\nISA: RV64");
  for (int i = 0; i < 26; i++)
    if (csr_read(misa) >> i & 1) put('A' + i);
  print("\n");

  uint64_t cycles = csr_read(mcycle), instructions = csr_read(minstret);
  uint64_t start = REG64(CLINT + 0xbff8);
  int primes = 0;
  for (int i = 2; i < (int)sizeof composite; i++) {
    if (composite[i]) continue;
    primes++;
    for (int j = 2 * i; j < (int)sizeof composite; j += i) composite[j] = 1;
  }
  uint64_t ticks = REG64(CLINT + 0xbff8) - start;
  cycles = csr_read(mcycle) - cycles;
  instructions = csr_read(minstret) - instructions;

  print_dec(primes);
  print(" primes below ");
  print_dec(sizeof composite);
  print(", found in ");
  print_dec(ticks * 1000000 / TIMEBASE_HZ);
  print(" us: ");
  print_dec(instructions);
  print(" instructions, ");
  print_dec(cycles);
  print(" cycles, clock ");
  print_dec(cycles * (TIMEBASE_HZ / 1000) / ticks);
  print(" kHz\n");
  return primes == 2262 ? 0 : 1;
}
