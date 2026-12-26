// Runs rtl/soc/soc.sv with its serial line on standard input and output, for
// tools/board.py, which talks to this as it does to the board. Ends when the input
// does. The clocks are the board's: 48 MHz, 75 MHz for the DRAM controller, which
// litedram_model.h stands in for, and 50 MHz for the Ethernet PHY (ethernet_phy.h).
//
//   soc_sim [--vcd FILE] [--sd FILE] [--net NAME] [--jtag PORT] [--seed N]
//           [--ring RING=PATTERN[@MS]]... [--secret FILE]
//
// --sd puts a card in the slot, which reads and writes the file (sd_card.h). A program
// can reset the design, as on the board. If one turns it off, it stays in reset.
//
// --net connects the PHY to whoever has the socket NAME.host, as NAME.board; see
// tools/simnet.py. Without it the cable leads nowhere, but the PHY says that there is a
// link.
// --jtag lets a debugger in on a port (jtag.h).
//
// --seed is for the noise of the ring oscillators, and --ring gives one of them a pattern in
// place of that (ring_model.h).
//
// --secret gives the board the first 32 bytes of the file as its secret (peripherals.sv).
//
// The line runs at the boot ROM's rate, a bit per 16 clocks, and the design has to
// find that for itself: this end does not look at the UART's divisor. It runs a
// little slow, as another crystal might.
#include <fcntl.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <string>

#include "Vsoc.h"
#include "Vsoc___024root.h"
#include "ethernet_phy.h"
#include "jtag.h"
#include "litedram_model.h"
#include "ring_model.h"
#include "sd_card.h"
#include "verilated.h"
#include "verilated_vcd_c.h"

double sc_time_stamp() { return 0; }

namespace {
constexpr double kBit = 16 * 1.015;
constexpr int kPollInterval = 1024;
constexpr uint64_t kHalfClock = 10417, kHalfDramClock = 6667, kHalfEthClock = 10000;  // ps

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

// Frames between the PHY and a pair of datagram sockets, one in each datagram.
class Network {
 public:
  explicit Network(const std::string &name) : fd_(socket(AF_UNIX, SOCK_DGRAM, 0)) {
    sockaddr_un own = address(name + ".board");
    peer_ = address(name + ".host");
    if (fd_ < 0 || bind(fd_, (sockaddr *)&own, sizeof own) != 0 || fcntl(fd_, F_SETFL, O_NONBLOCK) != 0) {
      perror(name.c_str());
      exit(2);
    }
  }

  void step(EthernetPhy &phy) {
    while (!phy.sent.empty()) {
      const Frame &f = phy.sent.front();
      if (!crc_is_good(f) || f.size() < 64) {
        fprintf(stderr, "soc_sim: a frame of %zu bytes is damaged\n", f.size());
        exit(1);
      }
      // As on a cable, nobody knows of a frame that is not taken.
      (void)sendto(fd_, f.data(), f.size() - 4, 0, (sockaddr *)&peer_, sizeof peer_);
      phy.sent.pop_front();
    }
    unsigned char buffer[2048];
    while (phy.link() && phy.waiting() < 4) {
      ssize_t n = read(fd_, buffer, sizeof buffer);
      if (n <= 0) return;
      Frame f(buffer, buffer + n);
      if (f.size() < 60) f.resize(60);
      phy.receive(with_crc(f));
    }
  }

 private:
  static sockaddr_un address(const std::string &path) {
    sockaddr_un a{};
    a.sun_family = AF_UNIX;
    if (path.size() >= sizeof a.sun_path) {
      fprintf(stderr, "soc_sim: %s: too long a name\n", path.c_str());
      exit(2);
    }
    strcpy(a.sun_path, path.c_str());
    return a;
  }

  int fd_;
  sockaddr_un peer_;
};
}  // namespace

int main(int argc, char **argv) {
  VerilatedContext context;
  const char *vcd_path = nullptr, *sd_path = nullptr, *net_name = nullptr, *jtag_port = nullptr;
  const char *secret_path = nullptr;
  Rings rings;
  for (int i = 1; i < argc; i++) {
    if (!strcmp(argv[i], "--vcd") && i + 1 < argc) {
      vcd_path = argv[++i];
    } else if (!strcmp(argv[i], "--sd") && i + 1 < argc) {
      sd_path = argv[++i];
    } else if (!strcmp(argv[i], "--net") && i + 1 < argc) {
      net_name = argv[++i];
    } else if (!strcmp(argv[i], "--jtag") && i + 1 < argc) {
      jtag_port = argv[++i];
    } else if (!strcmp(argv[i], "--seed") && i + 1 < argc) {
      rings.seed(strtoull(argv[++i], nullptr, 0));
    } else if (!strcmp(argv[i], "--ring") && i + 1 < argc && rings.set(argv[i + 1])) {
      i++;
    } else if (!strcmp(argv[i], "--secret") && i + 1 < argc) {
      secret_path = argv[++i];
    } else {
      fprintf(stderr, "usage: soc_sim [--vcd FILE] [--sd FILE] [--net NAME] [--jtag PORT] [--seed N] "
                      "[--ring RING=PATTERN[@MS]]... [--secret FILE]\n");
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

  if (secret_path) {
    uint64_t secret[4];
    FILE *file = fopen(secret_path, "rb");
    if (!file || fread(secret, sizeof secret, 1, file) != 1) {
      fprintf(stderr, "soc_sim: %s has no 32 bytes\n", secret_path);
      return 2;
    }
    fclose(file);
    soc.eval();  // which runs the `initial` blocks
    for (int i = 0; i < 4; i++) soc.rootp->soc__DOT__peripherals__DOT__secret[i] = secret[i];
  }

  Sender sender;
  Receiver receiver;
  LiteDram dram;
  std::unique_ptr<SdCard> card;
  if (sd_path) card = std::make_unique<SdCard>(sd_path);
  EthernetPhy phy;
  std::unique_ptr<Network> network;
  if (net_name) network = std::make_unique<Network>(net_name);
  std::unique_ptr<Jtag> jtag;
  if (jtag_port) jtag = std::make_unique<Jtag>(atoi(jtag_port));
  uint64_t reset_until = 8;
  soc.uart_rxd = soc.spi_miso = 1;
  soc.rst = soc.dram_rst = 1;
  soc.clk = soc.dram_clk = soc.eth_clk = 0;
  uint64_t cycle = 0, next_edge = kHalfClock, next_dram_edge = kHalfDramClock, next_eth_edge = kHalfEthClock;
  while (!sender.ended()) {
    uint64_t now = std::min({next_edge, next_dram_edge, next_eth_edge});
    bool edge = now == next_edge, dram_edge = now == next_dram_edge, eth_edge = now == next_eth_edge;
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
    bool eth_rising = eth_edge && !soc.eth_clk, tx_en = soc.eth_tx_en;
    uint8_t txd = soc.eth_txd;
    if (eth_edge) {
      soc.eth_clk = !soc.eth_clk;
      next_eth_edge += kHalfEthClock;
    }
    soc.eval();
    if (eth_rising && !soc.rst) {
      EthernetPhy::Pins pins = phy.step(tx_en, txd);
      soc.eth_crs_dv = pins.crs_dv;
      soc.eth_rx_er = pins.rx_er;
      soc.eth_rxd = pins.rxd;
    }
    if (rising) {
      cycle++;
      if (soc.power_off) reset_until = UINT64_MAX;
      if (soc.restart && cycle >= reset_until) reset_until = cycle + 1000;
      if (soc.ndmreset) reset_until = cycle + 1000;
      bool reset = cycle < reset_until;
      // Without power the card is not there.
      if (card && !reset) soc.spi_miso = card->step(soc.spi_sck, soc.spi_mosi, soc.spi_cs_n);
      if (reset && !soc.rst) {
        if (card) card->power_on();
        dram.reset();
        phy.reset();
      }
      if (!reset) soc.eth_mdio_i = phy.step_mdio(soc.eth_mdc, soc.eth_mdio_o, soc.eth_mdio_oe);
      if (network && cycle % kPollInterval == 0) network->step(phy);
      soc.rst = soc.dram_rst = reset;
      soc.uart_rxd = sender.step(cycle);
      soc.rings = rings.step(cycle, soc.rings_on);
      if (jtag) jtag->step(cycle, soc);
      if (!soc.rst) receiver.step(cycle, soc.uart_txd);
    }
    if (dram_rising) dram.after_edge(soc);
    if (rising || dram_rising || eth_rising) soc.eval();
    if (vcd) vcd->dump(now);
  }
  if (vcd) vcd->close();
  soc.final();
}
