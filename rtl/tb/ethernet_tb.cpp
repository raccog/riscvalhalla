// Random traffic through rtl/soc/ethernet.sv, in both directions at once, with a driver
// that uses its descriptors as Linux's ethoc does and a PHY that is strict
// (ethernet_phy.h).
//
//   Vethernet [rounds] [seed]
//
// Each round has its own number of buffers, filter and lengths. The frames that come
// include damaged, short, long and unwanted ones, and this works out by itself what has
// to become of each. In some rounds the driver is slow, and frames get lost: then those
// that arrive must still be the right ones in order, and BUSY must have said so.
#include <cinttypes>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <random>

#include "Vethernet.h"
#include "ethernet_phy.h"
#include "verilated.h"

double sc_time_stamp() { return 0; }

namespace {
enum {
  MODER = 0x00, INT_SOURCE = 0x04, INT_MASK = 0x08, PACKETLEN = 0x18, TX_BD_NUM = 0x20, MIIMODER = 0x28,
  MIICOMMAND = 0x2c, MIIADDRESS = 0x30, MIITX = 0x34, MIIRX = 0x38, MIISTATUS = 0x3c, MAC0 = 0x40,
  MAC1 = 0x44, HASH0 = 0x48, HASH1 = 0x4c, BD = 0x400, MEMORY = 0x8000,
};
constexpr uint32_t kReady = 1 << 15, kIrq = 1 << 14, kWrap = 1 << 13, kTxPad = 1 << 12, kTxCrc = 1 << 11;
constexpr uint32_t kRxen = 1, kTxen = 2, kNoBroadcast = 8, kPromiscuous = 32, kCrcen = 1 << 13,
                   kPad = 1 << 15, kSmall = 1 << 16;
constexpr uint64_t kHalfClock = 10417, kHalfPhyClock = 10000;  // ps
constexpr int kBuffer = 1536;

VerilatedContext context;
Vethernet *dut;
EthernetPhy *phy;
std::mt19937 rng;
uint64_t next_edge = kHalfClock, next_phy_edge = kHalfPhyClock + 1234, cycles = 0;
uint32_t round_seed;
bool irq_seen;

uint32_t below(uint32_t n) { return rng() % n; }

[[noreturn]] void fail(const char *what, uint64_t got = 0, uint64_t want = 0) {
  printf("FAIL: %s: %#" PRIx64 ", not %#" PRIx64 " (cycle %" PRIu64 ", `Vethernet 1 %u`)\n", what, got, want,
         cycles, round_seed);
  exit(1);
}

// To just after a rising edge of the core's clock.
void clock() {
  for (;;) {
    bool edge = next_edge <= next_phy_edge, phy_edge = next_phy_edge <= next_edge;
    bool rising = edge && !dut->clk, phy_rising = phy_edge && !dut->phy_clk;
    bool tx_en = dut->phy_tx_en;
    uint8_t txd = dut->phy_txd;
    if (edge) dut->clk = !dut->clk, next_edge += kHalfClock;
    if (phy_edge) dut->phy_clk = !dut->phy_clk, next_phy_edge += kHalfPhyClock;
    dut->eval();
    if (phy_rising && !dut->rst) {
      EthernetPhy::Pins p = phy->step(tx_en, txd);
      dut->phy_crs_dv = p.crs_dv, dut->phy_rx_er = p.rx_er, dut->phy_rxd = p.rxd;
    }
    if (rising) {
      cycles++;
      irq_seen |= dut->irq;
      dut->mdio_i = phy->step_mdio(dut->mdc, dut->mdio_o, dut->mdio_oe);
      return;
    }
  }
}

uint64_t access(uint32_t addr, bool we, uint8_t be, uint64_t data) {
  dut->req = 1, dut->we = we, dut->addr = addr >> 3, dut->be = be, dut->wdata = data;
  clock();
  // Whatever is there when `req` is low must not matter.
  dut->req = 0, dut->we = rng(), dut->addr = rng() & 0x1fff, dut->be = rng(), dut->wdata = rng();
  dut->eval();
  uint64_t result = dut->rdata;
  if (dut->err) fail("an access fails", addr);
  for (int i = below(4) + 2; i > 0; i--) clock();
  return result;
}

uint32_t load(uint32_t addr) { return access(addr, false, addr & 4 ? 0xf0 : 0x0f, 0) >> 8 * (addr & 4); }
void store(uint32_t addr, uint32_t value) {
  access(addr, true, addr & 4 ? 0xf0 : 0x0f, (uint64_t)value << 32 | value);
}
void check(const char *what, uint64_t got, uint64_t want) {
  if (got != want) fail(what, got, want);
}

void copy_in(uint32_t to, const uint8_t *data, size_t size) {
  while (size > 0) {
    // As much of the doubleword as there is, or less.
    uint32_t lane = to & 7, count = std::min<uint32_t>(8 - lane, size);
    if (below(8) == 0) count = below(count) + 1;
    uint64_t word = (uint64_t)rng() << 32 | rng();
    memcpy((uint8_t *)&word + lane, data, count);
    access(MEMORY + to, true, ((1 << count) - 1) << lane, word);
    to += count, data += count, size -= count;
  }
}

Frame copy_out(uint32_t from, size_t size) {
  Frame result(size);
  for (size_t i = 0; i < size; i += 8) {
    uint64_t word = access(MEMORY + from + i, false, 0xff, 0);
    memcpy(&result[i], &word, std::min<size_t>(8, size - i));
  }
  return result;
}

void reset() {
  dut->rst = 1;
  dut->req = 0;
  for (int i = 0; i < 20; i++) clock();
  dut->rst = 0;
  for (int i = 0; i < 20; i++) clock();
}

uint16_t mdio(bool write, int address, int reg, uint16_t value) {
  store(MIIADDRESS, reg << 8 | address);
  if (write) store(MIITX, value);
  store(MIICOMMAND, write ? 4 : 2);
  check("MIISTATUS", load(MIISTATUS), 2);
  while (load(MIISTATUS) & 2) {}
  store(MIICOMMAND, 0);
  return load(MIIRX);
}

void test_registers() {
  check("MODER", load(MODER), 0xa000);
  check("PACKETLEN", load(PACKETLEN), 0x00400600);
  check("TX_BD_NUM", load(TX_BD_NUM), 0x40);
  check("MIIMODER", load(MIIMODER), 0x64);
  store(MAC0, 0x12345678), store(MAC1, 0xffff9abc);
  check("MAC0", load(MAC0), 0x12345678);
  check("MAC1", load(MAC1), 0x9abc);
  for (int i = 0; i < 32; i++) store(BD + 8 * i, 0x10001 * i), store(BD + 8 * i + 4, ~i);
  for (int i = 0; i < 32; i++) {
    check("a descriptor", load(BD + 8 * i), 0x10001 * i);
    check("a descriptor's address", load(BD + 8 * i + 4), (uint32_t)~i);
  }
  dut->req = 1, dut->we = 0, dut->addr = 0, dut->be = 0xff;
  clock();
  dut->req = 0;
  check("err for a doubleword of registers", dut->err, 1);

  store(MIIMODER, 20);
  check("the PHY's ID", mdio(false, 1, 2, 0), 0x0007);
  check("the PHY's ID", mdio(false, 1, 3, 0), 0xc0f1);
  check("a PHY that is not there", mdio(false, 2, 2, 0), 0xffff);
  mdio(true, 1, 4, 0xa5c1);
  mdio(true, 3, 4, 0x1234);
  check("a register of the PHY's", mdio(false, 1, 4, 0), 0xa5c1);
  while (!(mdio(false, 1, 1, 0) & 4)) {}
}

struct Expected {
  Frame frame;
  uint32_t status;
};

// One setting up of the driver, and traffic for a while.
void test_traffic(int frames) {
  int tx_buffers = 1 << below(4), rx_buffers = below(12) + 1;
  if (below(4) == 0) tx_buffers = 8, rx_buffers = 13;  // Linux's
  // With few buffers it cannot keep up.
  bool slow = rx_buffers < 8 || below(3) == 0, irqs = below(4) != 0;
  Frame mac(6);
  for (auto &b : mac) b = rng();
  mac[0] &= ~1;
  uint64_t hash = (uint64_t)rng() << 32 | rng();
  uint32_t mode = kRxen | kTxen | 1 << 10;
  if (below(4) == 0) mode |= kPromiscuous;
  if (below(4) == 0) mode |= kNoBroadcast;
  if (below(4) == 0) mode |= kSmall;
  if (below(2) == 0) mode |= kCrcen;
  if (below(2) == 0) mode |= kPad;

  store(MODER, mode & ~(kRxen | kTxen));
  store(MAC0, mac[2] << 24 | mac[3] << 16 | mac[4] << 8 | mac[5]);
  store(MAC1, mac[0] << 8 | mac[1]);
  store(HASH0, hash), store(HASH1, hash >> 32);
  store(TX_BD_NUM, tx_buffers);
  // Descriptors are used in order whatever they point at.
  std::vector<uint32_t> at(tx_buffers + rx_buffers);
  for (size_t i = 0; i < at.size(); i++) at[i] = i * kBuffer;
  std::shuffle(at.begin(), at.end(), rng);
  uint32_t irq = irqs ? kIrq : 0;
  for (int i = 0; i < (int)at.size(); i++) {
    bool tx = i < tx_buffers;
    bool last = i == tx_buffers - 1 || i == (int)at.size() - 1;
    store(BD + 8 * i + 4, 0x10098000 + at[i]);
    store(BD + 8 * i, irq | (last ? kWrap : 0) | (tx ? 0 : kReady | 0xff));
  }
  store(INT_SOURCE, 0x7f);
  store(INT_MASK, 0x7f);
  phy->sent.clear();
  store(MODER, mode);

  std::deque<Frame> to_send;
  std::deque<Expected> expected;
  int queued = 0, received = 0, lost = 0, to_receive = frames;
  uint32_t cur_tx = 0, dirty_tx = 0, cur_rx = 0, busy_seen = 0;
  uint64_t quiet = 0;
  while (quiet < 150) {
    bool active = false;

    // Keep a few on their way in.
    while (to_receive > 0 && phy->waiting() < 3) {
      to_receive--;
      active = true;
      if (below(16) == 0) {
        phy->receive_noise();
        continue;
      }
      static const int kEdges[] = {0, 1, 5, 6, 7, 59, 60, 61, 1495, 1500, 1514, 1518, 1531, 1532, 1533, 1540, 4200};
      size_t size = below(4) == 0 ? kEdges[below(std::size(kEdges))] : below(2) ? below(200) : below(1533);
      Frame f(size);
      for (auto &b : f) b = rng();
      int kind = below(8);
      for (size_t i = 0; i < 6 && i < size; i++) f[i] = kind < 4 ? mac[i] : kind == 4 ? 0xff : f[i];
      if (kind == 5 && size >= 6) f[0] |= 1;
      if (kind == 6 && size >= 6) f[below(6)] = mac[0], f[0] &= ~1;
      if (kind == 7 && size >= 6) std::copy(mac.begin(), mac.end(), f.begin()), f[below(6)] ^= 2 << below(7);
      f = with_crc(f);
      int error_at = -1;
      bool bad = false;
      if (below(8) == 0) f[below(f.size())] ^= 1 << below(8), bad = true;
      if (below(16) == 0) error_at = below(f.size() * 4), bad = true;
      phy->receive(f, error_at, below(8) == 0 ? below(4) : 0);

      Frame target(f.begin(), f.begin() + std::min<size_t>(6, f.size()));
      bool match;
      if (target == Frame(6, 0xff)) {
        match = !(mode & kNoBroadcast);
      } else if (target[0] & 1) {
        // As the driver has it: the CRC most significant bit first, and its top 6 bits.
        uint32_t crc = ~0u;
        for (uint8_t b : target)
          for (int i = 0; i < 8; i++) crc = crc << 1 ^ ((crc >> 31 ^ b >> i) & 1 ? 0x04c11db7 : 0);
        match = hash >> (crc >> 26) & 1;
      } else {
        match = target == mac;
      }
      if (!match && !(mode & kPromiscuous)) continue;
      if (f.size() < 64 && !((mode & kSmall) && f.size() >= 6)) continue;
      uint32_t status = std::min<uint32_t>(f.size(), 4095) << 16 | (match ? 0 : 0x80) | (error_at >= 0 ? 0x20 : 0)
          | (f.size() > kBuffer ? 8 : 0) | (f.size() < 64 ? 4 : 0) | (bad ? 2 : 0);
      if (f.size() > kBuffer) f.resize(kBuffer);
      expected.push_back({f, status});
    }

    // Send.
    if (queued < frames && cur_tx - dirty_tx < (uint32_t)tx_buffers && below(4) != 0) {
      active = true;
      int i = cur_tx++ % tx_buffers;
      queued++;
      Frame f(below(4) == 0 ? below(70) + 1 : below(1532) + 1);
      for (auto &b : f) b = rng();
      uint32_t skew = below(5);
      if (below(2)) skew = 0;
      copy_in(at[i] + skew, f.data(), f.size());
      if (skew) store(BD + 8 * i + 4, at[i] + skew);
      uint32_t status = load(BD + 8 * i) & (kWrap | kIrq);
      status |= f.size() << 16 | (below(2) ? kTxCrc : 0) | (below(2) ? kTxPad : 0);
      store(BD + 8 * i, status);
      store(BD + 8 * i, status | kReady);
      if (((status & kTxPad) || (mode & kPad)) && f.size() < 60) f.resize(60);
      if ((status & kTxCrc) || (mode & kCrcen)) f = with_crc(f);
      to_send.push_back(f);
    }
    while (dirty_tx != cur_tx) {
      int i = dirty_tx % tx_buffers;
      uint32_t status = load(BD + 8 * i);
      if (status & kReady) break;
      active = true;
      dirty_tx++;
      store(BD + 8 * i + 4, at[i]);
    }
    while (!phy->sent.empty()) {
      active = true;
      if (to_send.empty()) fail("a frame is sent that nobody asked for");
      if (phy->sent.front() != to_send.front()) fail("a sent frame is wrong", phy->sent.front().size(), to_send.front().size());
      phy->sent.pop_front();
      to_send.pop_front();
    }

    // Receive.
    if (!slow || below(30) == 0 || (to_receive == 0 && phy->waiting() == 0)) {
      for (;;) {
        int i = tx_buffers + cur_rx;
        uint32_t status = load(BD + 8 * i);
        if (status & kReady) break;
        active = true;
        check("a received descriptor's flags", status & 0x7f00, irq | (cur_rx + 1 == (uint32_t)rx_buffers ? kWrap : 0));
        Frame f = copy_out(at[i], std::min<uint32_t>(status >> 16, kBuffer));
        // If there was no room for some, find it among those that come later.
        int skipped = 0;
        while (!expected.empty() && (expected.front().frame != f || expected.front().status != (status & 0xffff00ff))) {
          if (!slow) fail("a received frame is wrong", status, expected.front().status);
          expected.pop_front();
          skipped++;
        }
        if (expected.empty()) fail("a frame arrives that nobody sent", status);
        expected.pop_front();
        lost += skipped;
        received++;
        store(BD + 8 * i, (status & ~0xff) | kReady);
        cur_rx = (cur_rx + 1) % rx_buffers;
      }
    }
    uint32_t source = load(INT_SOURCE);
    if (source & ~(irqs ? 0x1d : 0x10)) fail("INT_SOURCE has what cannot be", source);
    busy_seen |= source & 0x10;
    store(INT_SOURCE, source);
    if (!slow && (source & 0x10)) fail("a frame is lost though there is room");
    if (active || queued < frames || to_receive > 0 || phy->waiting() > 0) quiet = 0; else quiet++;
    for (int i = below(200); i > 0; i--) clock();
  }
  if (!to_send.empty()) fail("frames are not sent", to_send.size());
  lost += expected.size();
  if (!slow && lost) fail("frames are not received", lost);
  if ((lost > 0) != (busy_seen != 0)) fail("BUSY, with frames lost", busy_seen, lost);
  static int total_received, total_lost;
  total_received += received, total_lost += lost;
  if (round_seed % 100 == 0) printf("round %u: %d received, %d lost for want of room\n", round_seed, total_received, total_lost);

  // The interrupt, for each kind of frame.
  check("irq", dut->irq, 0);
  if (irqs) {
    phy->receive(with_crc([&] { Frame f = mac; f.resize(60); return f; }()));
    for (int i = 0; i < 2000 && !dut->irq; i++) clock();
    check("irq after a frame", dut->irq, 1);
    check("INT_SOURCE", load(INT_SOURCE), 4);
    store(INT_MASK, 0x7b);
    check("irq, masked", dut->irq, 0);
    store(INT_MASK, 0x7f);
    check("irq, no longer masked", dut->irq, 1);
    store(INT_SOURCE, 4);
    check("irq, cleared", dut->irq, 0);

    // One that comes just as the last is cleared must not get lost.
    phy->receive(with_crc([&] { Frame f = mac; f.resize(60 + below(9)); return f; }()));
    irq_seen = false;
    for (int i = 0; i < 1500; i++) {
      dut->req = 1, dut->we = 1, dut->addr = INT_SOURCE >> 3, dut->be = 0xf0, dut->wdata = 4ull << 32;
      clock();
    }
    dut->req = 0;
    check("irq, seen while it is being cleared", irq_seen, 1);
  }

  // Off in the middle of things, then on again, which the next round does.
  if (below(2)) {
    Frame f = mac;
    f.resize(500);
    phy->receive(with_crc(f));
    uint32_t bd = BD + 8 * (cur_tx % tx_buffers);
    store(bd, 700 << 16 | kReady | (load(bd) & kWrap));
    for (int i = below(3000); i > 0; i--) clock();
    store(MODER, mode & ~(kRxen | kTxen));
    uint32_t before = load(bd);
    bool was_ready = before & kReady;
    std::vector<uint32_t> others(rx_buffers);
    for (int i = 0; i < rx_buffers; i++) others[i] = load(BD + 8 * (tx_buffers + i));
    // On again while the old frames are still under way. They must not count.
    if (below(2)) {
      store(bd, before & ~kReady);
      store(MODER, mode);
      before &= ~kReady;
    }
    for (int i = 0; i < 20000; i++) clock();
    check("a descriptor, once switched off", load(bd), before);
    for (int i = 0; i < rx_buffers; i++)
      check("a receiver's descriptor, once switched off", load(BD + 8 * (tx_buffers + i)), others[i]);
    // What is left of a frame goes out with a wrong CRC, unless it had been sent.
    for (auto &f : phy->sent)
      if (was_ready && (mode & kCrcen) && crc_is_good(f)) fail("a frame that was cut off has a good CRC");
    if (phy->sent.size() > 1) fail("frames sent once switched off", phy->sent.size());
  }
  for (int i = 0; i < 10000; i++) clock();
}
}  // namespace

int main(int argc, char **argv) {
  uint32_t rounds = argc > 1 ? atoi(argv[1]) : 200, seed = argc > 2 ? atoi(argv[2]) : 1;
  dut = new Vethernet(&context);
  for (uint32_t r = 0; r < rounds; r++) {
    round_seed = seed + r;
    rng.seed(round_seed);
    phy = new EthernetPhy(round_seed);
    reset();
    test_registers();
    for (int i = 0; i < 3; i++) test_traffic(60);
    delete phy;
  }
  printf("%u rounds passed\n", rounds);
  dut->final();
}
