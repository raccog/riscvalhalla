// What the programs in this directory share. The boot ROM leaves the UART set up.
#include <stdint.h>

#define CLINT 0x02000000UL
#define PLIC 0x0c000000UL
#define UART 0x10000000UL

#define REG8(addr) (*(volatile uint8_t *)(addr))
#define REG32(addr) (*(volatile uint32_t *)(addr))
#define REG64(addr) (*(volatile uint64_t *)(addr))

#define csr_read(csr) \
  ({ uint64_t v_; asm volatile("csrr %0, " #csr : "=r"(v_)); v_; })
#define csr_write(csr, value) asm volatile("csrw " #csr ", %0" ::"r"((uint64_t)(value)))
#define csr_set(csr, value) asm volatile("csrs " #csr ", %0" ::"r"((uint64_t)(value)))
#define csr_clear(csr, value) asm volatile("csrc " #csr ", %0" ::"r"((uint64_t)(value)))

static void put(char c) {
  while (!(REG8(UART + 5) & 0x20)) {}
  REG8(UART) = c;
}

static void print(const char *s) {
  for (; *s; s++) {
    if (*s == '\n') put('\r');
    put(*s);
  }
}

static void print_dec(uint64_t n) {
  if (n >= 10) print_dec(n / 10);
  put('0' + n % 10);
}

static inline void print_hex(uint64_t n) {
  if (n >= 16) print_hex(n / 16);
  put("0123456789abcdef"[n % 16]);
}
