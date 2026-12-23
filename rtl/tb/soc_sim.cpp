// Runs rtl/soc/soc.sv with its serial line on standard input and output, for
// tools/board.py, which talks to this as it does to the board. Ends when the input
// does. The clocks are the board's: 48 MHz, and 75 MHz for the DRAM controller, which
// litedram_model.h stands in for.
//
//   soc_sim [--vcd FILE] [--sd FILE]
//
// --sd puts a card in the slot, which reads and writes the file (sd_card.h). A program
// can reset the design, as on the board. If one turns it off, it stays in reset.
//
// The line runs at the boot ROM's rate, a bit per 16 clocks, and the design has to
// find that for itself: this end does not look at the UART's divisor. It runs a
// little slow, as another crystal might.
#include <poll.h>
#include <unistd.h>

#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>

#include "Vsoc.h"
#include "litedram_model.h"
#include "sd_card.h"
#include "verilated.h"
#include "verilated_vcd_c.h"

double sc_time_stamp() { return 0; }

namespace {
constexpr double kBit = 16 * 1.015;
constexpr int kPollInterval = 1024;
constexpr uint64_t kHalfClock = 10417, kHalfDramClock = 6667;  // ps

// Bytes from standard input to the design.
class Sender {
 public:
  bool ended() const { return ended_ && at_ == size_ && bit_ < 0; }

  // The line's level in this cycle.
  bool step(uint64_t cycle) {
    if (bit_ < 0) {
      if (at_ == size_ && cycle % kPollInterval == 0) refill();
      if (at_ == size_) return true;
      frame_ = 0x200 | buffer_[at_++] << 1;
      bit_ = 0;
      next_ = cycle + kBit;
    } else if (cycle >= next_) {
      next_ += kBit;
      if (++bit_ == 10) {
        bit_ = -1;
        return true;
      }
    }
    return frame_ >> bit_ & 1;
  }

 private:
  void refill() {
    pollfd p{STDIN_FILENO, POLLIN, 0};
    if (ended_ || poll(&p, 1, 0) <= 0) return;
    ssize_t n = read(STDIN_FILENO, buffer_, sizeof buffer_);
    ended_ = n <= 0;
    at_ = 0;
    size_ = n > 0 ? n : 0;
  }

  unsigned char buffer_[4096];
  ssize_t at_ = 0, size_ = 0;
  bool ended_ = false;
  int bit_ = -1, frame_ = 0;
  double next_ = 0;
};

// Bytes from the design to standard output.
class Receiver {
 public:
  void step(uint64_t cycle, bool level) {
    if (bit_ < 0) {
      if (level) return;
      bit_ = 0;
      next_ = cycle + kBit / 2;
    } else if (cycle >= next_) {
      next_ += kBit;
      frame_ |= level << bit_;
      if (++bit_ < 10) return;
      if ((frame_ & 0x201) != 0x200) {
        fprintf(stderr, "soc_sim: bad frame %03x at cycle %lu\n", frame_, (unsigned long)cycle);
        exit(1);
      }
      unsigned char byte = frame_ >> 1;
      if (write(STDOUT_FILENO, &byte, 1) != 1) exit(1);
      bit_ = -1;
      frame_ = 0;
    }
  }

 private:
  int bit_ = -1, frame_ = 0;
  double next_ = 0;
};
}  // namespace

int main(int argc, char **argv) {
  VerilatedContext context;
  const char *vcd_path = nullptr, *sd_path = nullptr;
  for (int i = 1; i < argc; i++) {
    if (!strcmp(argv[i], "--vcd") && i + 1 < argc) {
      vcd_path = argv[++i];
    } else if (!strcmp(argv[i], "--sd") && i + 1 < argc) {
      sd_path = argv[++i];
    } else {
      fprintf(stderr, "usage: soc_sim [--vcd FILE] [--sd FILE]\n");
      return 2;
    }
  }
  context.traceEverOn(vcd_path != nullptr);
  Vsoc soc(&context);
  std::unique_ptr<VerilatedVcdC> vcd;
  if (vcd_path) {
    vcd = std::make_unique<VerilatedVcdC>();
    soc.trace(vcd.get(), 99);
    vcd->open(vcd_path);
  }

  Sender sender;
  Receiver receiver;
  LiteDram dram;
  std::unique_ptr<SdCard> card;
  if (sd_path) card = std::make_unique<SdCard>(sd_path);
  uint64_t reset_until = 8;
  soc.uart_rxd = soc.spi_miso = 1;
  soc.rst = soc.dram_rst = 1;
  soc.clk = soc.dram_clk = 0;
  uint64_t cycle = 0, next_edge = kHalfClock, next_dram_edge = kHalfDramClock;
  while (!sender.ended()) {
    uint64_t now = std::min(next_edge, next_dram_edge);
    bool edge = now == next_edge, dram_edge = now == next_dram_edge;
    bool rising = edge && !soc.clk, dram_rising = dram_edge && !soc.dram_clk;
    if (dram_rising && !soc.dram_rst) dram.before_edge(soc);
    if (edge) {
      soc.clk = !soc.clk;
      next_edge += kHalfClock;
    }
    if (dram_edge) {
      soc.dram_clk = !soc.dram_clk;
      next_dram_edge += kHalfDramClock;
    }
    soc.eval();
    if (rising) {
      cycle++;
      if (soc.power_off) reset_until = UINT64_MAX;
      if (soc.restart && cycle >= reset_until) reset_until = cycle + 1000;
      bool reset = cycle < reset_until;
      // Without power the card is not there.
      if (card && !reset) soc.spi_miso = card->step(soc.spi_sck, soc.spi_mosi, soc.spi_cs_n);
      if (reset && !soc.rst) {
        if (card) card->power_on();
        dram.reset();
      }
      soc.rst = soc.dram_rst = reset;
      soc.uart_rxd = sender.step(cycle);
      if (!soc.rst) receiver.step(cycle, soc.uart_txd);
    }
    if (dram_rising) dram.after_edge(soc);
    if (rising || dram_rising) soc.eval();
    if (vcd) vcd->dump(now);
  }
  if (vcd) vcd->close();
  soc.final();
}
