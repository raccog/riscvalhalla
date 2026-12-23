// The part of the boot ROM that boots from an SD card, through rtl/soc/spi.sv. The card
// has a partition of type 0x7f with what tools/sdimage.py puts there: a sector that
// says what to load where, and then the files, each from the start of a sector.
//
// This runs from a copy of the ROM in the DRAM, so its code must not depend on where it
// is. It has constants and a stack but no other data. The whole ROM has 4 KiB.
#include <stdint.h>

#define SPI(offset) (*(volatile uint32_t *)(0x10050000UL + (offset)))
#define SCKDIV SPI(0x00)
#define CSMODE SPI(0x18)
#define TXDATA SPI(0x48)
#define RXDATA SPI(0x4c)
#define CS_HOLD 2
#define CS_OFF 3

#define UART(index) (*(volatile uint8_t *)(0x10000000UL + (index)))
#define MTIME (*(volatile uint64_t *)0x0200bff8UL)
#define MS 12000  // of mtime

#define SECTOR 512
#define IN_FLIGHT 8  // what the FIFOs hold
#define MAGIC 0x31544f4f42485652  // "RVHBOOT1"
#define PARTITION_TYPE 0x7f

struct image {
  uint64_t magic, entry, a1, count;
  struct {
    uint64_t addr, bytes, sum;  // of its doublewords, with zeros up to a whole sector
  } part[20];
};

struct start {
  uint64_t entry, a1;  // in a0 and a1, as a call returns them
};

static void print(const char *s) {
  for (; *s; s++) {
    while (!(UART(5) & 0x20)) {}
    UART(0) = *s;
  }
}

// The host has sent something, and wants the ROM.
static int wanted(void) { return UART(5) & 1; }

static inline __attribute__((always_inline)) uint8_t receive(void) {
  int32_t data;
  while ((data = RXDATA) < 0) {}
  return data;
}

static uint8_t exchange(uint8_t byte) {
  TXDATA = byte;
  return receive();
}

// The card's R1, which has the top bit clear, or 0xff if none comes.
static uint8_t command(uint8_t index, uint32_t arg) {
  uint64_t frame = (uint64_t)(0x40 | index) << 32 | arg;
  uint8_t crc = 0;
  for (int i = 39; i >= 0; i--) {
    crc = crc << 1 ^ ((frame >> i ^ crc >> 6) & 1 ? 0x09 : 0);
    crc &= 0x7f;
  }
  frame = frame << 8 | crc << 1 | 1;
  exchange(0xff);
  for (int shift = 40; shift >= 0; shift -= 8) exchange(frame >> shift);
  if (index == 12) exchange(0xff);  // still of the data that this ends
  uint8_t r1 = 0xff;
  for (int i = 0; i < 10 && r1 & 0x80; i++) r1 = exchange(0xff);
  return r1;
}

static uint32_t answer(void) {
  uint32_t value = 0;
  for (int i = 0; i < 4; i++) value = value << 8 | exchange(0xff);
  return value;
}

// Reading goes at the speed of SCK if the FIFO always has something to send, so from
// here to read_stop there are IN_FLIGHT frames on their way.
static inline __attribute__((always_inline)) uint8_t next(void) {
  uint8_t byte = receive();
  TXDATA = 0xff;
  return byte;
}

static int read_start(uint32_t address) {
  if (command(18, address) != 0) return 0;
  for (int i = 0; i < IN_FLIGHT; i++) TXDATA = 0xff;
  return 1;
}

static void read_stop(void) {
  for (int i = 0; i < IN_FLIGHT; i++) receive();
  command(12, 0);
  uint64_t end = MTIME + 500 * MS;
  while (exchange(0xff) != 0xff && MTIME < end) {}
}

// Adds the sector's doublewords to *sum. The card's CRC is not looked at.
static int read_sector(uint64_t *to, uint64_t *sum) {
  uint64_t end = MTIME + 500 * MS;
  uint8_t token;
  while ((token = next()) == 0xff)
    if (MTIME > end) return 0;
  if (token != 0xfe) return 0;
  for (int i = 0; i < SECTOR / 8; i++) {
    uint64_t value = 0;
    for (int j = 0; j < 8; j++) value = value >> 8 | (uint64_t)next() << 56;
    to[i] = value;
    *sum += value;
  }
  next();
  next();
  return 1;
}

// Returns what to shift a sector's number by to address it, or -1 without a card.
static int card_start(void) {
  while (MTIME < 2 * MS)  // the power has only just come on
    if (wanted()) return -1;
  SCKDIV = 59;  // 400 kHz
  CSMODE = CS_OFF;
  for (int i = 0; i < 10; i++) exchange(0xff);
  CSMODE = CS_HOLD;
  for (int tries = 0; command(0, 0) != 1; tries++)
    if (tries == 10 || wanted()) return -1;
  if (command(8, 0x1aa) == 1) answer();  // cards older than SDHC do not know it
  uint64_t end = MTIME + 1000 * MS;
  do {
    if (MTIME > end || wanted()) return -1;
    command(55, 0);
  } while (command(41, 1 << 30) != 0);
  if (command(58, 0) != 0) return -1;
  int shift = answer() >> 30 & 1 ? 0 : 9;
  if (shift && command(16, SECTOR) != 0) return -1;
  SCKDIV = 0;  // 24 MHz
  return shift;
}

struct start sd_boot(void) {
  const struct start none = {0, 0};
  uint64_t sector[SECTOR / 8], ignored = 0;
  const uint8_t *bytes = (const uint8_t *)sector;
  const struct image *image = (const struct image *)sector;
  const char *problem = "SD card: cannot read it\r\n";

  int shift = card_start();
  if (shift < 0) {
    CSMODE = CS_OFF;
    return none;
  }

  if (!read_start(0)) goto failed;
  int good = read_sector(sector, &ignored);
  read_stop();
  if (!good) goto failed;
  problem = "SD card: no boot image\r\n";
  uint32_t first = 0;
  for (int at = 446; at < 510; at += 16)
    if (bytes[510] == 0x55 && bytes[511] == 0xaa && bytes[at + 4] == PARTITION_TYPE)
      first = bytes[at + 8] | bytes[at + 9] << 8 | bytes[at + 10] << 16
          | (uint32_t)bytes[at + 11] << 24;
  if (first == 0) goto failed;

  if (!read_start(first << shift)) goto failed;
  if (!read_sector(sector, &ignored) || image->magic != MAGIC) goto stop;
  print("SD card: loading\r\n");
  for (uint64_t i = 0; i < image->count; i++) {
    uint64_t *to = (uint64_t *)image->part[i].addr, sum = 0;
    for (uint64_t done = 0; done < image->part[i].bytes; done += SECTOR) {
      problem = "SD card: cannot read it\r\n";
      if (wanted()) problem = "";
      if (!*problem || !read_sector(to, &sum)) goto stop;
      to += SECTOR / 8;
    }
    problem = "SD card: the boot image is damaged\r\n";
    if (sum != image->part[i].sum) goto stop;
  }
  read_stop();
  CSMODE = CS_OFF;
  return (struct start){image->entry, image->a1};

stop:
  read_stop();
failed:
  CSMODE = CS_OFF;
  print(problem);
  return none;
}
