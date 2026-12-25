// What the parts of the boot ROM in C share: sdboot.c and netboot.c.
//
// They run from a copy of the ROM in the DRAM, so their code must not depend on where it
// is. They have constants and a stack but no other data.
#include <stdint.h>

#define UART(index) (*(volatile uint8_t *)(0x10000000UL + (index)))
#define MTIME (*(volatile uint64_t *)0x0200bff8UL)
#define MS 12000  // of mtime

// What to load where. It is followed by the parts, one after another. This and each part
// fill whole blocks, of SECTOR bytes on a card and of BLOCK over the network, with zeros at
// the end. tools/sdimage.py makes it.
struct image {
  uint64_t magic, entry, a1, count;
  struct {
    uint64_t addr, bytes, sum;  // of its doublewords
  } part[20];
};

struct start {
  uint64_t entry, a1;  // in a0 and a1, as a call returns them; 0 for nothing to start
};

void print(const char *s);

// The host has sent something, and wants the ROM.
static inline int wanted(void) { return UART(5) & 1; }
