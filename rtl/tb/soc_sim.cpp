// Runs rtl/soc/soc.sv with its serial line on standard input and output, for
// tools/board.py, which talks to this as it does to the board. Ends when the input
// does.
//
//   soc_sim [--vcd FILE]
//
// The line runs at the boot ROM's rate, a bit per 16 clocks, and the design has to
// find that for itself: this end does not look at the UART's divisor. It runs a
// little slow, as another crystal might.
#include <poll.h>
#include <unistd.h>

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>

#include "Vsoc.h"
#include "verilated.h"
#include "verilated_vcd_c.h"

double sc_time_stamp() { return 0; }

namespace {
constexpr double kBit = 16 * 1.015;
constexpr int kPollInterval = 1024;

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
  const char *vcd_path = nullptr;
  for (int i = 1; i < argc; i++) {
    if (!strcmp(argv[i], "--vcd") && i + 1 < argc) {
      vcd_path = argv[++i];
    } else {
      fprintf(stderr, "usage: soc_sim [--vcd FILE]\n");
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
  soc.uart_rxd = 1;
  for (uint64_t cycle = 0; !sender.ended(); cycle++) {
    soc.rst = cycle < 4;
    soc.uart_rxd = sender.step(cycle);
    for (int clk = 0; clk < 2; clk++) {
      soc.clk = clk;
      soc.eval();
      if (vcd) vcd->dump(context.time());
      context.timeInc(1);
    }
    if (cycle >= 4) receiver.step(cycle, soc.uart_txd);
  }
  if (vcd) vcd->close();
  soc.final();
}
