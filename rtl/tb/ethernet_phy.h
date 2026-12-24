// The Nexys A7's Ethernet PHY, a LAN8720A, on the pins of rtl/soc/ethernet.sv: RMII at
// 100 Mbit/s, and its registers. Whoever owns it takes the frames that the design sends
// from `sent` and hands others to `receive`, both with their CRCs.
//
// Whatever the design may not do ends the simulation. It says nothing about the pins'
// timing.
#pragma once
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <deque>
#include <random>
#include <vector>

using Frame = std::vector<uint8_t>;

inline uint32_t ethernet_crc(const uint8_t *data, size_t size) {
  uint32_t crc = ~0u;
  for (size_t i = 0; i < size; i++) {
    crc ^= data[i];
    for (int bit = 0; bit < 8; bit++) crc = crc >> 1 ^ (crc & 1 ? 0xedb88320 : 0);
  }
  return ~crc;
}

inline Frame with_crc(Frame frame) {
  uint32_t crc = ethernet_crc(frame.data(), frame.size());
  for (int i = 0; i < 4; i++) frame.push_back(crc >> 8 * i);
  return frame;
}

inline bool crc_is_good(const Frame &frame) {
  return frame.size() >= 4 && with_crc(Frame(frame.begin(), frame.end() - 4)) == frame;
}

class EthernetPhy {
 public:
  static constexpr int kAddress = 1;
  static constexpr int kGap = 48;  // clocks, for 96 bits

  struct Pins {
    bool crs_dv = false, rx_er = false;
    uint8_t rxd = 0;
  };

  std::deque<Frame> sent;

  explicit EthernetPhy(uint32_t seed = 1) : random_(seed) { reset(); }

  void reset() {
    for (auto &r : registers_) r = 0;
    registers_[0] = 0x3000;
    registers_[2] = 0x0007;
    registers_[3] = 0xc0f1;
    registers_[4] = 0x01e1;
    link_at_ = now_ + kLinkTime;
    mdio_bits_ = 0;
    in_ = {};
    out_.clear();
    gap_out_ = 0;
  }

  // `pair_with_error` has RX_ER high in one pair of bits, and `extra_pairs` come after the
  // last byte. A receiver may miss some of the preamble.
  void receive(const Frame &frame, int pair_with_error = -1, int extra_pairs = 0) {
    if (loopback()) return;
    Outgoing o{frame, pair_with_error, extra_pairs, (int)(random_() % 24 + 8), (int)(random_() % 3),
               random_() % 2 == 0};
    out_.push_back(o);
  }
  // A carrier that turns out not to begin a frame, maybe after some preamble.
  void receive_noise() {
    if (!loopback()) out_.push_back({Frame(random_() % 400), (int)(random_() % 20), 0, -1, 1, false});
  }
  size_t waiting() const { return out_.size(); }
  bool link() const { return now_ >= link_at_; }

  // Call at each rising edge of the 50 MHz clock with the design's outputs before it. What
  // this returns is to change after the edge.
  Pins step(bool tx_en, uint8_t txd) {
    now_++;
    take(tx_en, txd);
    return give();
  }

  // Call in each cycle of the core's clock. Returns what the line is then.
  bool step_mdio(bool mdc, bool out, bool enabled, double clock = 48e6) {
    mdio_now_++;
    bool line = enabled ? out : drives_ ? level_ : true;
    if (enabled && drives_ && mdio_now_ > drive_from_) fail("both drive MDIO");
    if (mdc && !mdc_) {
      if (mdio_now_ - last_rise_ < clock / 2.5e6 - 0.01) fail("MDC is too fast");
      last_rise_ = mdio_now_;
      if (mdio_now_ - last_change_ < clock * 10e-9) fail("MDIO changes as MDC rises");
      mdio_rise(line);
    }
    if (line != line_) last_change_ = mdio_now_;
    // It takes up to 300 ns to answer.
    if (mdio_now_ == last_rise_ + (uint64_t)(clock * 300e-9)) {
      drives_ = next_drives_;
      level_ = next_level_;
    }
    mdc_ = mdc;
    line_ = line;
    return line;
  }

 private:
  static constexpr uint64_t kLinkTime = 50000;  // a millisecond, not two seconds

  struct Outgoing {
    Frame frame;
    int error_at, extra_pairs, preamble, zeros;  // no preamble: noise
    bool ends_early;                             // the carrier, before the data
  };

  [[noreturn]] void fail(const char *what) {
    fprintf(stderr, "ethernet_phy: %s\n", what);
    exit(1);
  }

  bool loopback() const { return registers_[0] & 0x4000; }

  void take(bool tx_en, uint8_t txd) {
    if (tx_en) {
      if (in_.empty() && gap_in_ < kGap) fail("the gap between frames is too short");
      in_.push_back(txd);
      gap_in_ = 0;
      return;
    }
    if (gap_in_ < kGap) gap_in_++;
    if (in_.empty()) return;
    if (in_.size() % 4 != 0) fail("a frame ends within a byte");
    Frame bytes(in_.size() / 4);
    for (size_t i = 0; i < in_.size(); i++) bytes[i / 4] |= in_[i] << 2 * (i % 4);
    in_.clear();
    if (bytes.size() < 8) fail("a frame ends in its preamble");
    for (int i = 0; i < 8; i++)
      if (bytes[i] != (i == 7 ? 0xd5 : 0x55)) fail("a preamble is wrong");
    bytes.erase(bytes.begin(), bytes.begin() + 8);
    if (loopback())
      out_.push_back({bytes, -1, 0, 32, 2, false});
    else if (link())
      sent.push_back(bytes);
  }

  Pins give() {
    if (gap_out_ > 0) {
      gap_out_--;
      return {};
    }
    if (out_.empty()) return {};
    const Outgoing &o = out_.front();
    int at = at_++;
    if (at < o.zeros) return {true, false, 0};
    at -= o.zeros;
    if (o.preamble < 0) {
      int preamble = o.error_at;
      if (at < (int)o.frame.size()) return {true, true, (uint8_t)(at < preamble ? 1 : at == preamble ? 2 : random_() & 3)};
    } else {
      if (at < o.preamble) return {true, false, 1};
      if (at == o.preamble) return {true, false, 3};
      at -= o.preamble + 1;
      int pairs = o.frame.size() * 4;
      if (at < pairs) {
        // The carrier goes first, and is what CRS_DV shows in the first pair of each four
        // bits.
        bool gone = o.ends_early && at >= pairs - 8;
        return {!(gone && at % 2 == 0), at == o.error_at, (uint8_t)(o.frame[at / 4] >> 2 * (at % 4) & 3)};
      }
      if (at < pairs + o.extra_pairs) return {true, false, (uint8_t)(random_() & 3)};
    }
    out_.pop_front();
    at_ = 0;
    gap_out_ = kGap - 1 + random_() % 4;
    return {};
  }

  void mdio_rise(bool bit) {
    next_drives_ = false;
    if (mdio_bits_ < 32) {
      mdio_bits_ = bit ? mdio_bits_ + 1 : 0;
      return;
    }
    if (mdio_bits_ == 32 && bit) return;  // a longer preamble
    int n = mdio_bits_++ - 32;            // of the 32 that count
    word_ = word_ << 1 | bit;
    if (n == 13) {
      if (word_ >> 12 != 0 && (word_ >> 12 & 3) != 1) fail("an MDIO frame has a wrong start");
      reading_ = (word_ >> 10 & 3) == 2;
      if (!reading_ && (word_ >> 10 & 3) != 1) fail("an MDIO frame has a wrong opcode");
      mine_ = (word_ >> 5 & 31) == kAddress;
      register_ = word_ & 31;
      value_ = read_register();
    }
    if (reading_ && mine_ && n >= 14 && n < 31) {
      next_drives_ = true;
      drive_from_ = mdio_now_;
      next_level_ = n == 14 ? 0 : value_ >> (30 - n) & 1;
    }
    if (n == 31) {
      if (!reading_ && mine_) write_register(word_ & 0xffff);
      if (!reading_ && (word_ >> 16 & 3) != 2) fail("an MDIO write has a wrong turn-around");
      mdio_bits_ = 0;
    }
  }

  uint16_t read_register() const {
    switch (register_) {
      case 1: return 0x7809 | (link() ? 0x24 : 0);
      case 5: return link() ? 0xcde1 : 0;
      case 6: return link() ? 1 : 0;
      case 31: return 0x0040 | (link() ? 0x1018 : 0);
      default: return registers_[register_];
    }
  }

  void write_register(uint16_t value) {
    if (register_ == 0) {
      if (value & 0x8000) {
        reset();
        return;
      }
      if (value & 0x0200) link_at_ = now_ + kLinkTime;
      registers_[0] = value & 0x7d00;
    } else if (register_ == 4) {
      registers_[4] = value;
    }
  }

  std::mt19937 random_;
  uint64_t now_ = 0, link_at_ = 0;
  uint16_t registers_[32];

  std::vector<uint8_t> in_;
  int gap_in_ = 0;
  std::deque<Outgoing> out_;
  int at_ = 0, gap_out_ = 0;

  uint64_t mdio_now_ = 1000, last_rise_ = 0, last_change_ = 0, drive_from_ = 0;
  bool mdc_ = false, line_ = true, drives_ = false, level_ = true, next_drives_ = false, next_level_ = true;
  bool reading_ = false, mine_ = false;
  int mdio_bits_ = 0, register_ = 0;
  uint32_t word_ = 0;
  uint16_t value_ = 0;
};
