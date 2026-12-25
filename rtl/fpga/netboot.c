// The part of the boot ROM that boots over Ethernet, through rtl/soc/ethernet.sv. It gets
// an address by DHCP, then asks everyone on the local network for a boot image, and loads
// it from the first who answers: tools/netboot.py.
//
// A request is a UDP datagram to PORT with the MAGIC, where in the image to read, and the
// image's ID. The answer has the same and then BLOCK bytes. The server keeps no state, so
// whatever is lost is asked for again. The first block, a struct image, is asked for with
// ID 0, and the answer says which it is.
//
// The link takes some seconds to come up. Until then all that is sent is lost, which needs
// nothing but patience, so this does not look at the PHY.
//
// The packed structs have fields across doublewords, which the core can access both in
// memory and in the controller's packet memory.
#include "boot.h"

#define ETH(offset) (*(volatile uint32_t *)(0x10090000UL + (offset)))
#define MODER ETH(0x00)
#define INT_SOURCE ETH(0x04)
#define TX_BD_NUM ETH(0x20)
#define MAC0 ETH(0x40)
#define MAC1 ETH(0x44)
#define BD(i) ETH(0x400 + 8 * (i))
#define BD_ADDRESS(i) ETH(0x404 + 8 * (i))
#define MEMORY 0x10098000UL
#define BUFFER 1536
#define READY 0x8000  // the controller's turn
#define WRAP 0x2000
#define RECEIVERS 16  // descriptors 1 to 16; 0 is for sending

#define PORT 21078
#define MAGIC 0x5652
#define BLOCK 1024
#define WINDOW 8  // blocks asked for at a time, which have to fit in the receive buffers

#define ALL 0xffffffff
#define SWAP16(x) ((uint16_t)((x) << 8 | (x) >> 8))
#define IPV4 SWAP16(0x0800)
#define ARP SWAP16(0x0806)

struct frame {
  uint8_t to[6], from[6];
  uint16_t type;
  union {
    struct {
      uint16_t hardware, protocol, sizes, operation;
      uint8_t sender_mac[6];
      uint32_t sender;
      uint8_t target_mac[6];
      uint32_t target;
    } __attribute__((packed)) arp;
    struct {
      uint16_t version, length, number, fragment;
      uint8_t hops, protocol;
      uint16_t sum;
      uint32_t source, target;
      uint16_t source_port, target_port, udp_length, udp_sum;
      union {
        struct {
          uint16_t magic;
          uint32_t at;
          uint64_t id, data[BLOCK / 8];
        } __attribute__((packed)) boot;
        struct {
          uint32_t kind;
          uint32_t number;
          uint16_t seconds, flags;
          uint32_t client, yours, next, relay;
          uint8_t mac[16], names[192];
          uint32_t cookie;
          uint8_t options[60];
        } __attribute__((packed)) dhcp;
      };
    } __attribute__((packed)) ip;
  };
} __attribute__((packed));

#define BOOT_BYTES (sizeof(((struct frame *)0)->ip.boot))
#define DHCP_BYTES (sizeof(((struct frame *)0)->ip.dhcp))

struct net {
  uint32_t address, server;  // as on the wire
  uint8_t mac[6], server_mac[6];
  uint64_t id;
  int next;  // the descriptor to look at
  struct frame out;
};

static void copy(void *to, const void *from, uint64_t bytes) {
  uint8_t *t = to;
  const uint8_t *f = from;
  while (bytes--) *t++ = *f++;
}

// n->out, but for its sender. The controller adds zeros up to the shortest length.
static void send(struct net *n, uint64_t bytes) {
  copy(n->out.from, n->mac, 6);
  while (BD(0) & READY) {}
  copy((void *)MEMORY, &n->out, bytes);
  BD(0) = bytes << 16 | READY | WRAP;
}

static void send_udp(struct net *n, uint32_t target, uint16_t from, uint16_t to, uint64_t bytes) {
  struct frame *o = &n->out;
  o->type = IPV4;
  o->ip.version = SWAP16(0x4500);
  o->ip.length = SWAP16(bytes + 28);
  o->ip.number = 0;
  o->ip.fragment = 0;
  o->ip.hops = 64;
  o->ip.protocol = 17;
  o->ip.sum = 0;
  o->ip.source = n->address;
  o->ip.target = target;
  o->ip.source_port = SWAP16(from);
  o->ip.target_port = SWAP16(to);
  o->ip.udp_length = SWAP16(bytes + 8);
  o->ip.udp_sum = 0;  // there is none
  uint32_t sum = 0;
  for (int i = 0; i < 10; i++) sum += ((uint16_t *)&o->ip)[i];
  sum = (sum & 0xffff) + (sum >> 16);
  o->ip.sum = ~(sum + (sum >> 16));
  send(n, bytes + 42);
}

// The next datagram to this port, of at least so many bytes, or 0 if none comes until
// `end` or the host wants the ROM. It stays until the next call. Answers ARP meanwhile.
static struct frame *receive(struct net *n, uint16_t port, uint64_t bytes, uint64_t end) {
  for (;;) {
    uint32_t status;
    while ((status = BD(n->next)) & READY)
      if (MTIME > end || wanted()) return 0;
    asm volatile("" ::: "memory");
    struct frame *f = (struct frame *)(MEMORY + n->next * BUFFER);
    int good = !(status & 0xff);  // else it is damaged
    if (good && f->type == ARP && f->arp.operation == SWAP16(1) && n->address
        && f->arp.target == n->address) {
      struct frame *o = &n->out;
      copy(o->to, f->from, 6);
      o->type = ARP;
      o->arp.hardware = SWAP16(1);
      o->arp.protocol = IPV4;
      o->arp.sizes = SWAP16(0x0604);
      o->arp.operation = SWAP16(2);
      copy(o->arp.sender_mac, n->mac, 6);
      o->arp.sender = n->address;
      copy(o->arp.target_mac, f->arp.sender_mac, 10);  // and the address
      send(n, 42);
    }
    good = good && f->type == IPV4 && (uint8_t)f->ip.version == 0x45
        && !(f->ip.fragment & SWAP16(0x3fff)) && f->ip.protocol == 17
        && f->ip.target_port == port && status >> 16 >= bytes + 42 + 4;
    // The one before this can go: nothing of it is needed any more.
    int last = n->next == 1 ? RECEIVERS : n->next - 1;
    BD(last) = READY | (last == RECEIVERS ? WRAP : 0);
    n->next = n->next == RECEIVERS ? 1 : n->next + 1;
    if (good) return f;
  }
}

// Sends a DISCOVER (type 1) or a REQUEST (3) for an address that a server has offered.
// Returns the address in the server's answer, or 0 if none comes in time.
static uint32_t dhcp(struct net *n, uint32_t number, int type, uint32_t address,
                     uint32_t *server, uint64_t wait) {
  struct frame *o = &n->out, *f;
  for (unsigned i = 0; i < DHCP_BYTES; i++) ((uint8_t *)&o->ip.dhcp)[i] = 0;
  for (int i = 0; i < 6; i++) o->to[i] = 0xff;
  o->ip.dhcp.kind = 0x00060101;
  o->ip.dhcp.number = number;
  o->ip.dhcp.flags = SWAP16(0x8000);  // answer to everyone
  copy(o->ip.dhcp.mac, n->mac, 6);
  o->ip.dhcp.cookie = 0x63538263;
  uint8_t *option = o->ip.dhcp.options;
  *(uint32_t *)option = 0xff000135 | type << 16;
  if (type == 3) {
    *(uint16_t *)(option + 3) = 0x0432;
    *(uint32_t *)(option + 5) = address;
    *(uint16_t *)(option + 9) = 0x0436;
    *(uint32_t *)(option + 11) = *server;
    option[15] = 0xff;
  }
  send_udp(n, ALL, 68, 67, DHCP_BYTES);

  uint64_t end = MTIME + wait;
  while ((f = receive(n, SWAP16(68), sizeof o->ip.dhcp - sizeof o->ip.dhcp.options, end))) {
    if (f->ip.dhcp.number != number || (uint8_t)f->ip.dhcp.kind != 2) continue;
    uint8_t *at = f->ip.dhcp.options, *stop = (uint8_t *)f + BUFFER;
    int got = 0;
    while (at < stop && *at != 0xff) {
      if (*at == 0) {
        at++;
        continue;
      }
      if (*at == 53) got = at[2];
      if (*at == 54) *server = *(uint32_t *)(at + 2);
      at += at[1] + 2;
    }
    if (got == (type == 1 ? 2 : 5)) return f->ip.dhcp.yours;
  }
  return 0;
}

// Reads whole blocks at `at` in the image, and adds their doublewords to *sum. They may come
// in any order. Returns 0 if the server is silent for long, or the host wants the ROM.
static int fetch(struct net *n, uint32_t at, uint64_t *to, uint64_t bytes, uint64_t *sum) {
  uint64_t done = 0, asked = 0, wait = 4 * MS, end = MTIME + wait;
  uint32_t have = 0;  // of the blocks after `done`
  int tries = 0;
  while (done < bytes) {
    for (; asked < bytes && asked < done + WINDOW * BLOCK; asked += BLOCK) {
      if (have >> (asked - done) / BLOCK & 1) continue;
      copy(n->out.to, n->server_mac, 6);
      n->out.ip.boot.magic = MAGIC;
      n->out.ip.boot.at = at + asked;
      n->out.ip.boot.id = n->id;
      send_udp(n, n->server, PORT, PORT, BOOT_BYTES - BLOCK);
    }
    struct frame *f = receive(n, SWAP16(PORT), BOOT_BYTES, end);
    if (!f) {
      // About 9 s for a server that has answered before, and else 4 minutes.
      if (wanted() || ++tries == (n->id ? 16 : 256)) return 0;
      if (wait < 1000 * MS) wait *= 2;
      end = MTIME + wait;
      asked = done;
      continue;
    }
    // Nothing may be written but what was asked for, whatever comes.
    uint32_t offset = f->ip.boot.at - at - (uint32_t)done;
    if (f->ip.boot.magic != MAGIC || offset >= asked - done || have >> offset / BLOCK & 1) continue;
    if (n->id == 0) {
      n->id = f->ip.boot.id;
      n->server = f->ip.source;
      copy(n->server_mac, f->from, 6);
    }
    if (f->ip.boot.id != n->id) continue;
    uint64_t *block = to + (done + offset) / 8;
    for (int i = 0; i < BLOCK / 8; i++) *sum += block[i] = f->ip.boot.data[i];
    for (have |= 1 << offset / BLOCK; have & 1; have >>= 1) done += BLOCK;
    wait = 4 * MS;
    end = MTIME + wait;
    tries = 0;
  }
  return 1;
}

struct start net_boot(void) {
  struct start start = {0, 0};
  struct net n;
  uint64_t block[BLOCK / 8];
  const struct image *image = (const struct image *)block;

  MODER = 0;
  copy(n.mac, "\x02rvha7", 6);  // as Linux has it, so that it gets the same address
  MAC0 = 0x76686137;
  MAC1 = 0x0272;
  TX_BD_NUM = 1;
  for (int i = 0; i <= RECEIVERS; i++) {
    BD_ADDRESS(i) = MEMORY + i * BUFFER;
    BD(i) = i == 0 ? WRAP : READY | (i == RECEIVERS ? WRAP : 0);
  }
  n.next = 1;
  MODER = 0xa403;  // CRC and zeros added, full duplex, both ways on

  while (!wanted()) {
    uint32_t number = MTIME;
    n.address = 0;
    for (uint64_t wait = 4 * MS; !n.address; wait += wait < 1000 * MS ? wait : 0) {
      uint32_t server = 0, address = dhcp(&n, number, 1, 0, &server, wait);
      if (address) n.address = dhcp(&n, number, 3, address, &server, wait);
      if (wanted()) goto stop;
    }
    print("network: asking for a boot image\r\n");
    n.id = 0;
    n.server = ALL;
    for (int i = 0; i < 6; i++) n.server_mac[i] = 0xff;
    uint64_t sum = 0;
    if (!fetch(&n, 0, block, BLOCK, &sum)) continue;
    print("network: loading\r\n");
    uint32_t at = BLOCK;
    uint64_t i;
    for (i = 0; i < image->count; i++) {
      sum = 0;
      if (!fetch(&n, at, (uint64_t *)image->part[i].addr, image->part[i].bytes, &sum)) break;
      if (sum != image->part[i].sum) break;
      at += image->part[i].bytes;
    }
    if (i == image->count) {
      start = (struct start){image->entry, image->a1};
      break;
    }
    print("network: failed\r\n");
  }
stop:
  MODER = 0;
  INT_SOURCE = 0x7f;
  return start;
}
