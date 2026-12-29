// Checks the SPI controller, against a card in the slot: identification, reads, writes
// and interrupts. It writes to the card's last-but-one MiB of the first 34 and puts back
// what was there. Returns the number of failures.
//
// With SIMULATOR it is for the one in src/spi.rs, whose frames take no time, and which has no
// boot ROM.
#include "soc.h"

#define SPI 0x10050000UL
#define SCKDIV REG32(SPI + 0x00)
#define CSDEF REG32(SPI + 0x14)
#define CSMODE REG32(SPI + 0x18)
#define FMT REG32(SPI + 0x40)
#define TXDATA REG32(SPI + 0x48)
#define RXDATA REG32(SPI + 0x4c)
#define TXMARK REG32(SPI + 0x50)
#define RXMARK REG32(SPI + 0x54)
#define IE REG32(SPI + 0x70)
#define IP REG32(SPI + 0x74)
#define EMPTY 0x80000000
#define FULL 0x80000000
#define PENDING REG32(PLIC + 0x1000)
#define SPI_IRQ 6

#define TEST_SECTOR (33 * 2048)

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
#define CHECK(got, want) check_equal(#got, __LINE__, got, want)

static uint8_t exchange(uint8_t byte) {
  uint32_t data;
  TXDATA = byte;
  while ((data = RXDATA) & EMPTY) {}
  return data;
}

static uint8_t crc7(const uint8_t *data, int count) {
  uint8_t crc = 0;
  for (int i = 0; i < count; i++)
    for (int bit = 7; bit >= 0; bit--)
      crc = (crc << 1 ^ ((data[i] >> bit ^ crc >> 6) & 1 ? 0x09 : 0)) & 0x7f;
  return crc;
}

static uint16_t crc16(uint16_t crc, uint8_t byte) {
  crc ^= byte << 8;
  for (int bit = 0; bit < 8; bit++) crc = crc << 1 ^ (crc & 0x8000 ? 0x1021 : 0);
  return crc;
}

static uint8_t command(uint8_t index, uint32_t arg) {
  uint8_t frame[6] = {0x40 | index, arg >> 24, arg >> 16, arg >> 8, arg};
  frame[5] = crc7(frame, 5) << 1 | 1;
  exchange(0xff);
  for (int i = 0; i < 6; i++) exchange(frame[i]);
  if (index == 12) exchange(0xff);  // still of the data that this ends
  uint8_t r1 = 0xff;
  for (int i = 0; i < 10 && r1 & 0x80; i++) r1 = exchange(0xff);
  return r1;
}

static void ready(void) {
  while (exchange(0xff) != 0xff) {}
}

static void read_data(uint8_t *to, int count) {
  uint8_t token;
  while ((token = exchange(0xff)) == 0xff) {}
  CHECK(token, 0xfe);
  uint16_t crc = 0;
  for (int i = 0; i < count; i++) crc = crc16(crc, to[i] = exchange(0xff));
  uint16_t sent = exchange(0xff) << 8;
  sent |= exchange(0xff);
  CHECK(sent, crc);
}

// Sends the data as Linux does: a FIFO's worth at a time, throwing away what comes, and
// turning that off again as soon as the FIFO is empty.
static uint8_t write_data(uint8_t token, const uint8_t *from, uint16_t spoil) {
  uint16_t crc = spoil;
  for (int i = 0; i < 512; i++) crc = crc16(crc, from[i]);
  exchange(token);
  FMT = 0x80008;
  TXMARK = 1;
  for (int i = 0; i < 512; i += 8) {
    for (int j = 0; j < 8; j++) TXDATA = from[i + j];
    while (!(IP & 1)) {}
  }
  TXDATA = crc >> 8;
  TXDATA = crc & 0xff;
  while (!(IP & 1)) {}
  FMT = 0x80000;
  return exchange(0xff) & 0x1f;
}

static void test_registers(void) {
  CHECK(FMT, 0x80000);
  CHECK(CSDEF, 1);
#ifndef SIMULATOR
  CHECK(CSMODE, 3);  // as the boot ROM left it
#endif
  CSDEF = 0xffffffff;
  CHECK(CSDEF, 1);
  SCKDIV = 0xffffffff;
  CHECK(SCKDIV, 0xfff);
  CHECK(REG32(SPI + 0x28), 0);
  CHECK(RXDATA, EMPTY);
  TXMARK = 1;
  RXMARK = 3;
  CHECK(TXMARK, 1);
  CHECK(RXMARK, 3);
  CHECK(IP, 1);

#ifndef SIMULATOR
  // The FIFOs, with the card not selected. Eight frames wait behind the one going out.
  SCKDIV = 100;
  TXDATA = 0xff;
  for (int i = 0; i < 8; i++) {
    CHECK(TXDATA, 0);
    TXDATA = 0xff;
  }
  CHECK(TXDATA, FULL);
  CHECK(IP, 0);
  SCKDIV = 59;
  while (!(IP & 2)) {}
  uint32_t first = RXDATA;
  CHECK(first, 0xff);

  // The interrupt, as the PLIC has it.
  uint32_t before = PENDING;
  CHECK(before & 1 << SPI_IRQ, 0);
  while (!(IP & 2)) {}
  IE = 2;
  for (int i = 0; i < 20; i++) asm volatile("nop");
  CHECK(PENDING & 1 << SPI_IRQ, 1 << SPI_IRQ);
  IE = 0;
  REG32(PLIC + 0x2000) = 1 << SPI_IRQ;  // take it, so that the PLIC forgets it
  REG32(PLIC + 4 * SPI_IRQ) = 1;
  CHECK(REG32(PLIC + 0x200004), SPI_IRQ);
  REG32(PLIC + 0x200004) = SPI_IRQ;
  REG32(PLIC + 0x2000) = 0;
  CHECK(PENDING & 1 << SPI_IRQ, 0);
  // No more than eight come until some are read, and none is lost.
  uint64_t end = REG64(CLINT + 0xbff8) + 12000;
  while (REG64(CLINT + 0xbff8) < end) {}
  int count = 0;
  while (!(RXDATA & EMPTY)) count++;
  CHECK(count, 8);
#endif
}

static void test_card(void) {
  CSMODE = 3;
  for (int i = 0; i < 10; i++) exchange(0xff);
  CSMODE = 2;
  uint8_t r1 = 0;
  for (int i = 0; i < 10 && r1 != 1; i++) r1 = command(0, 0);
  CHECK(r1, 1);
  if (r1 != 1) return;
  CHECK(command(8, 0x1aa), 1);
  uint32_t echo = 0;
  for (int i = 0; i < 4; i++) echo = echo << 8 | exchange(0xff);
  CHECK(echo & 0xfff, 0x1aa);
  CHECK(command(59, 1), 1);  // it is to check CRCs
  int tries = 0;
  do command(55, 0);
  while (command(41, 1 << 30) != 0 && ++tries < 5000);
  CHECK(tries < 5000, 1);
  SCKDIV = 0;

  static uint8_t saved[2][512], out[2][512], in[512];
  CHECK(command(18, TEST_SECTOR), 0);
  read_data(saved[0], 512);
  read_data(saved[1], 512);
  command(12, 0);
  ready();

  uint8_t first = saved[0][0] + 1;
  for (int s = 0; s < 2; s++)
    for (int i = 0; i < 512; i++) out[s][i] = i * 167 + (i >> 8) * 3 + s * 5 + first;
  CHECK(command(25, TEST_SECTOR), 0);
  exchange(0xff);
  CHECK(write_data(0xfc, out[0], 0), 5);
  ready();
  CHECK(write_data(0xfc, out[1], 0), 5);
  ready();
  exchange(0xfd);
  exchange(0xff);
  ready();
  for (int s = 0; s < 2; s++) {
    CHECK(command(17, TEST_SECTOR + s), 0);
    read_data(in, 512);
    int wrong = 0;
    for (int i = 0; i < 512; i++) wrong += in[i] != out[s][i];
    CHECK(wrong, 0);
  }

  // One with a wrong CRC does not count.
  CHECK(command(24, TEST_SECTOR), 0);
  exchange(0xff);
  CHECK(write_data(0xfe, out[1], 1), 0xb);
  ready();
  CHECK(command(17, TEST_SECTOR), 0);
  read_data(in, 512);
  CHECK(in[1], out[0][1]);

  for (int s = 0; s < 2; s++) {
    CHECK(command(24, TEST_SECTOR + s), 0);
    exchange(0xff);
    CHECK(write_data(0xfe, saved[s], 0), 5);
    ready();
  }
  CSMODE = 3;
}

int main(void) {
  test_registers();
  test_card();
  print(failures ? "sdcard: FAILED\n" : "sdcard: all checks passed\n");
  return failures;
}
