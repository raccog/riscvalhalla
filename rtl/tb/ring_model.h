// The ring oscillators of rtl/fpga/rings.sv, for the simulated board. Each has a period of its own,
// and with each clock of the design its phase moves by as much as time has passed, and a little more
// or less at random: the variance grows by 9.7 fs for each unit of time, as was measured on this
// FPGA family (https://lirias.kuleuven.be/retrieve/661181). The numbers repeat for a seed.
//
// A ring can also have a pattern instead of a noisy phase, for the tests of what notices that. It
// goes one further every 8,192 clocks, so with the device's usual interval each sample is the next
// of the pattern, and one of a single digit is a ring that is stuck.
#pragma once

#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <string>

class Rings {
 public:
  static constexpr int kRings = 8;

  void seed(uint64_t seed) { random_ += seed * 0x9e3779b97f4a7c15; }

  // RING=PATTERN or RING=PATTERN@MS: ring 0 to 7, with these digits from so many milliseconds of
  // simulated time on.
  bool set(const std::string &text) {
    size_t at = text.find('@');
    std::string pattern = text.substr(0, at);
    if (pattern.size() < 3 || pattern[0] < '0' || pattern[0] > '7' || pattern[1] != '=') return false;
    if (pattern.find_first_not_of("01", 2) != std::string::npos) return false;
    Ring &ring = rings_[pattern[0] - '0'];
    if (at != std::string::npos) {
      char *end;
      ring.from = strtoull(text.c_str() + at + 1, &end, 10) * 48000;
      if (*end || end == text.c_str() + at + 1) return false;
    }
    ring.pattern = pattern.substr(2);
    return true;
  }

  // The rings' levels a clock later.
  uint8_t step(uint64_t cycle, bool on) {
    if (!on) return 0xff;  // as the gate that turns them off leaves them
    // splitmix64
    uint64_t r = random_ += 0x9e3779b97f4a7c15;
    r = (r ^ r >> 30) * 0xbf58476d1ce4e5b9;
    r = (r ^ r >> 27) * 0x94d049bb133111eb;
    r ^= r >> 31;
    uint8_t out = 0;
    for (int i = 0; i < kRings; i++) {
      Ring &ring = rings_[i];
      bool level;
      if (!ring.pattern.empty() && cycle >= ring.from) {
        level = ring.pattern[(cycle >> 13) % ring.pattern.size()] == '1';
      } else {
        ring.phase += kClock + (r >> i & 1 ? kJitter : -kJitter);
        ring.phase %= kPeriods[i];
        level = ring.phase < kPeriods[i] / 2;
      }
      out |= level << i;
    }
    return out;
  }

 private:
  // In femtoseconds. The last is the square root of 9.7 * kClock.
  static constexpr int64_t kClock = 20833333, kJitter = 14216;
  static constexpr int64_t kPeriods[kRings] = {2513117, 2701931, 2622079, 2894651,
                                               2467813, 3105419, 2790643, 2957261};
  struct Ring {
    int64_t phase = 0;
    std::string pattern;
    uint64_t from = 0;
  } rings_[kRings];
  uint64_t random_ = 0;
};
