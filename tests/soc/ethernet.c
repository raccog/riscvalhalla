// Checks the Ethernet controller with the PHY's loopback, which sends back what it gets:
// all the way to the PHY's pins and back, but not to the cable, which it does not need.
// Returns the number of failures.
#include "soc.h"

#define ETH 0x10090000UL
#define MODER REG32(ETH + 0x00)
#define INT_SOURCE REG32(ETH + 0x04)
#define INT_MASK REG32(ETH + 0x08)
#define TX_BD_NUM REG32(ETH + 0x20)
#define MIIMODER REG32(ETH + 0x28)
#define MIICOMMAND REG32(ETH + 0x2c)
#define MIIADDRESS REG32(ETH + 0x30)
#define MIITX REG32(ETH + 0x34)
#define MIIRX REG32(ETH + 0x38)
#define MIISTATUS REG32(ETH + 0x3c)
#define MAC0 REG32(ETH + 0x40)
#define MAC1 REG32(ETH + 0x44)
#define BD(i) REG32(ETH + 0x400 + 8 * (i))
#define BD_ADDRESS(i) REG32(ETH + 0x404 + 8 * (i))
#define MEMORY (ETH + 0x8000)

#define READY 0x8000
#define IRQ 0x4000
#define WRAP 0x2000
#define RXF 4
#define TXF 1
#define ETH_IRQ 7
#define PENDING REG32(PLIC + 0x1000)
#define MTIME REG64(CLINT + 0xbff8)

#define SENDERS 8
#define RECEIVERS 13
#define BUFFER 1536
#define FRAMES 400

static int failures;

static void check_equal(const char *what, int line, uint64_t got, uint64_t want) {
  if (got == want) return;
  if (failures++ >= 20) return;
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
#define CHECK(got, want) check_equal(#got, __LINE__, got, want)

static void wait_us(int us) {
  uint64_t end = MTIME + 12 * us;
  while (MTIME < end) {}
}

static uint16_t phy_command(int command, int address, int reg) {
  MIIADDRESS = reg << 8 | address;
  MIICOMMAND = command;
  while (MIISTATUS & 2) {}
  MIICOMMAND = 0;
  return MIIRX;
}
static uint16_t phy_read(int address, int reg) { return phy_command(2, address, reg); }
static void phy_write(int address, int reg, uint16_t value) {
  MIITX = value;
  phy_command(4, address, reg);
}

static uint64_t seed;
static uint64_t next(void) { return seed = seed * 6364136223846793005 + 1442695040888963407; }

// Frame n: its length without the CRC, and its data, which start with our address.
static int length(int n) { return n < 60 ? 60 + n : n % 16 == 0 ? 1514 : 60 + n * 367 % 1455; }
static void fill(uint64_t *data, int n) {
  seed = n;
  for (int i = 0; i < BUFFER / 8; i++) data[i] = next() ^ next() >> 32;
  data[0] = (data[0] & ~0xffffffffffffUL) | 0x050403020102;
}

int main(void) {
  MODER = 0;
  MIIMODER = 20;  // 2.4 MHz

  int phy = 0;
  while (phy < 32 && phy_read(phy, 2) == 0xffff) phy++;
  CHECK(phy < 32, 1);
  if (phy == 32) return failures;
  print("PHY ");
  print_dec(phy);
  print(" is a ");
  print_hex(phy_read(phy, 2) << 16 | phy_read(phy, 3));
  phy_read(phy, 1);  // it keeps the news that the link was down for one read
  print(phy_read(phy, 1) & 4 ? ", and has a link\n" : ", and has no link\n");

  phy_write(phy, 0, 0x6100);  // loopback, 100 Mbit/s, full duplex
  CHECK(phy_read(phy, 0), 0x6100);
  wait_us(5000);

  static uint64_t out[BUFFER / 8], in[BUFFER / 8];
  TX_BD_NUM = SENDERS;
  for (int i = 0; i < SENDERS + RECEIVERS; i++) {
    BD_ADDRESS(i) = MEMORY + i * BUFFER;
    BD(i) = i < SENDERS ? 0 : READY | IRQ;
  }
  BD(SENDERS + RECEIVERS - 1) = READY | IRQ | WRAP;
  MAC0 = 0x02030405;
  MAC1 = 0x0201;  // as in fill()
  INT_SOURCE = 0x7f;
  INT_MASK = RXF;
  CHECK(PENDING & 1 << ETH_IRQ, 0);
  MODER = 0xa403;

  int sent = 0, received = 0, wrong = 0;
  uint64_t start = MTIME, last = start, bytes = 0;
  while (received < FRAMES) {
    int s = sent % SENDERS;
    // No more on their way than there is room for.
    if (sent < FRAMES && sent - received < RECEIVERS && !(BD(s) & READY)) {
      fill(out, sent);
      int size = length(sent);
      for (int i = 0; i < (size + 7) / 8; i++) REG64(MEMORY + s * BUFFER + 8 * i) = out[i];
      BD(s) = size << 16 | READY | (s == SENDERS - 1 ? WRAP : 0);
      sent++;
    }
    int r = received % RECEIVERS + SENDERS;
    uint32_t status = BD(r);
    if (status & READY) {
      if (MTIME - last < 12 * 20000) continue;
      print("FAIL: frame ");
      print_dec(received);
      print(" does not come back\n");
      failures++;
      break;
    }
    last = MTIME;
    int size = length(received);
    CHECK(status, (size + 4) << 16 | IRQ | (r == SENDERS + RECEIVERS - 1 ? WRAP : 0));
    for (int i = 0; i < (size + 7) / 8; i++) in[i] = REG64(MEMORY + r * BUFFER + 8 * i);
    fill(out, received);
    for (int i = 0; i < size; i++) wrong += ((uint8_t *)in)[i] != ((uint8_t *)out)[i];
    BD(r) = status | READY;
    bytes += size;
    received++;
  }
  CHECK(wrong, 0);
  CHECK(INT_SOURCE, RXF);
  print_dec(received);
  print(" frames came back, ");
  print_dec(bytes * 12 / (MTIME - start + 1));
  print(" MB/s\n");

  // The interrupt, as the PLIC has it.
  CHECK(PENDING & 1 << ETH_IRQ, 1 << ETH_IRQ);
  INT_SOURCE = RXF;
  REG32(PLIC + 0x2000) = 1 << ETH_IRQ;  // take it, so that the PLIC forgets it
  REG32(PLIC + 4 * ETH_IRQ) = 1;
  REG32(PLIC + 0x200000) = 0;  // whatever another program has left there
  CHECK(REG32(PLIC + 0x200004), ETH_IRQ);
  REG32(PLIC + 0x200004) = ETH_IRQ;
  REG32(PLIC + 0x2000) = 0;
  CHECK(PENDING & 1 << ETH_IRQ, 0);

  MODER = 0;
  INT_MASK = 0;
  phy_write(phy, 0, 0x3300);  // back to agreeing with the other end, from the start
  return failures;
}
