// LiteDRAM's native port as the generated controller drives it, with 128 MiB behind
// it. Timing is only roughly a DDR2 chip's, and has some chance in it: rows open and
// close, refreshes get in the way, and reads and writes take turns.
//
// Like the controller, it takes a write's data without looking whether it is there.
// Here that ends the simulation.
#pragma once
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <random>

class LiteDram {
 public:
  static constexpr uint64_t kWords = 1 << 24;

  LiteDram() : memory_(static_cast<uint64_t *>(calloc(kWords, 8))) {}
  ~LiteDram() { free(memory_); }

  // The controller sets the DDR2 up again after a reset, which spoils what it held.
  void reset() {
    queue_.clear();
    ready_ = write_now_ = read_now_ = false;
    memset(memory_, 0xa5, kWords * 8);
  }

  // Call before a rising edge, with the design's outputs as they are then; what it
  // drives is to change after the edge.
  template <class Design>
  void before_edge(const Design &d) {
    if (write_now_) {
      if (!d.dram_wdata_valid) fail("no data for a write");
      memory_[queue_.front().addr] = d.dram_wdata;
      queue_.pop_front();
    }
    if (d.dram_cmd_valid && ready_) {
      if (d.dram_cmd_addr >= kWords) fail("address out of range");
      queue_.push_back({(uint32_t)d.dram_cmd_addr, (bool)d.dram_cmd_we});
      schedule(queue_.back());
    }
    now_++;

    ready_ = queue_.size() < 8 && random_() % 16 != 0;
    write_now_ = read_now_ = false;
    if (!queue_.empty() && queue_.front().at <= now_) {
      const Command &c = queue_.front();
      if (c.we) {
        write_now_ = true;
      } else {
        read_now_ = true;
        rdata_ = memory_[c.addr];
        queue_.pop_front();
      }
    }
  }

  template <class Design>
  void after_edge(Design &d) const {
    d.dram_cmd_ready = ready_;
    d.dram_wdata_ready = write_now_;
    d.dram_rdata_valid = read_now_;
    d.dram_rdata = read_now_ ? rdata_ : 0xbad0bad0bad0bad0;
  }

 private:
  struct Command {
    uint32_t addr;
    bool we;
    uint64_t at = 0;  // when its data moves
  };

  void schedule(Command &c) {
    uint32_t bank = c.addr >> 8 & 7, row = c.addr >> 11;
    uint64_t start = std::max(free_, now_);
    if (start >= refresh_) {
      start += 12;
      refresh_ = start + 585;
      for (uint32_t &open : rows_) open = ~0u;
    }
    if (rows_[bank] != row) start += 6;
    if (c.we != last_we_) start += 4;
    rows_[bank] = row;
    last_we_ = c.we;
    free_ = start + 1;
    c.at = std::max(last_at_ + 1, start + (c.we ? 3 : 9) + random_() % 2);
    last_at_ = c.at;
  }

  [[noreturn]] static void fail(const char *what) {
    fprintf(stderr, "soc_sim: DRAM port: %s\n", what);
    exit(1);
  }

  uint64_t *memory_;
  std::deque<Command> queue_;
  std::minstd_rand random_;
  uint32_t rows_[8] = {~0u, ~0u, ~0u, ~0u, ~0u, ~0u, ~0u, ~0u};
  uint64_t now_ = 0, free_ = 0, refresh_ = 585, last_at_ = 0, rdata_ = 0;
  bool ready_ = false, write_now_ = false, read_now_ = false, last_we_ = false;
};
