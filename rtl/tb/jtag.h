// The JTAG port of the simulated board, for OpenOCD's `remote_bitbang` driver, or anything
// else that sends a character over TCP for each change of the pins.
//
// This is the state machine of the board's FPGA, as far as the design sees it: a 6-bit
// instruction register, IDCODE, and USER3 and USER4, which connect to the design as BSCANE2
// does. So OpenOCD needs no other settings than for the board, but for the cable.
#ifndef JTAG_H
#define JTAG_H

#include <arpa/inet.h>
#include <fcntl.h>
#include <netinet/tcp.h>
#include <sys/socket.h>
#include <unistd.h>

#include <cstdint>
#include <cstdio>
#include <cstdlib>

class Jtag {
 public:
  // Listens on localhost. With port 0 the system picks one. The port goes to stderr.
  explicit Jtag(int port) {
    listener_ = socket(AF_INET, SOCK_STREAM, 0);
    int on = 1;
    setsockopt(listener_, SOL_SOCKET, SO_REUSEADDR, &on, sizeof on);
    sockaddr_in address{};
    address.sin_family = AF_INET;
    address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    address.sin_port = htons(port);
    socklen_t size = sizeof address;
    if (bind(listener_, reinterpret_cast<sockaddr *>(&address), size) || listen(listener_, 1) ||
        getsockname(listener_, reinterpret_cast<sockaddr *>(&address), &size)) {
      perror("soc_sim: JTAG port");
      exit(1);
    }
    fcntl(listener_, F_SETFL, O_NONBLOCK);
    fprintf(stderr, "soc_sim: JTAG on port %d\n", ntohs(address.sin_port));
  }

  // Once per cycle of the core's clock. One change of the pins takes kCycles of them, which
  // makes a TCK of 8 MHz.
  template <class Soc>
  void step(uint64_t cycle, Soc &soc) {
    if (cycle % kCycles) return;
    int c = next(cycle);
    if (c < 0) return;
    if (c >= '0' && c <= '7') {
      int pins = c - '0';
      bool tck = pins >> 2 & 1;
      tms_ = pins >> 1 & 1;
      tdi_ = pins & 1;
      soc.jtag_tdi = tdi_;
      if (tck && !soc.jtag_tck) rise();
      if (!tck && soc.jtag_tck) {
        // Like BSCANE2, which changes these on the falling edge.
        soc.jtag_test_reset = state_ == RESET;
        soc.jtag_capture = state_ == CAPTURE_DR;
        soc.jtag_shift = state_ == SHIFT_DR;
        soc.jtag_update = state_ == UPDATE_DR;
        if (state_ == RESET) ir_ = IDCODE;
        if (state_ == UPDATE_IR) ir_ = shift_ & 0x3f;
        soc.jtag_sel_dtmcs = ir_ == USER3;
        soc.jtag_sel_dmi = ir_ == USER4;
      }
      soc.jtag_tck = tck;
    } else if (c == 'R') {
      bool design = state_ == SHIFT_DR && (ir_ == USER3 || ir_ == USER4);
      answer((design ? soc.jtag_tdo : shift_ & 1) ? '1' : '0');
    } else if (c == 'Q') {
      hang_up();
    }
  }

 private:
  static constexpr int kCycles = 3;
  static constexpr uint64_t IDCODE_VALUE = 0x13631093;  // the XC7A100T's
  enum { IDCODE = 0x09, USER3 = 0x22, USER4 = 0x23 };
  enum State {
    RESET, IDLE,
    SELECT_DR, CAPTURE_DR, SHIFT_DR, EXIT1_DR, PAUSE_DR, EXIT2_DR, UPDATE_DR,
    SELECT_IR, CAPTURE_IR, SHIFT_IR, EXIT1_IR, PAUSE_IR, EXIT2_IR, UPDATE_IR
  };

  void rise() {
    switch (state_) {
      case CAPTURE_DR: shift_ = ir_ == IDCODE ? IDCODE_VALUE : 0; break;
      case SHIFT_DR:
        shift_ = ir_ == IDCODE ? shift_ >> 1 | uint64_t(tdi_) << 31 : uint64_t(tdi_);
        break;
      case CAPTURE_IR: shift_ = 0x35; break;  // done, and the 01 that has to be there
      case SHIFT_IR: shift_ = shift_ >> 1 | uint64_t(tdi_) << 5; break;
      default: break;
    }
    static constexpr State next[16][2] = {
        {IDLE, RESET},           {IDLE, SELECT_DR},
        {CAPTURE_DR, SELECT_IR}, {SHIFT_DR, EXIT1_DR}, {SHIFT_DR, EXIT1_DR}, {PAUSE_DR, UPDATE_DR},
        {PAUSE_DR, EXIT2_DR},    {SHIFT_DR, UPDATE_DR}, {IDLE, SELECT_DR},
        {CAPTURE_IR, RESET},     {SHIFT_IR, EXIT1_IR}, {SHIFT_IR, EXIT1_IR}, {PAUSE_IR, UPDATE_IR},
        {PAUSE_IR, EXIT2_IR},    {SHIFT_IR, UPDATE_IR}, {IDLE, SELECT_DR}};
    state_ = next[state_][tms_];
  }

  // The next character, or -1. While someone is connected and sending, that is all the
  // simulation waits for; otherwise it looks only now and then.
  int next(uint64_t cycle) {
    if (at_ < size_) return buffer_[at_++];
    if (cycle % (client_ < 0 ? 16384 * kCycles : idle_ > 1000 ? 64 * kCycles : kCycles)) return -1;
    if (client_ < 0) {
      client_ = accept(listener_, nullptr, nullptr);
      if (client_ < 0) return -1;
      int on = 1;
      setsockopt(client_, IPPROTO_TCP, TCP_NODELAY, &on, sizeof on);
      fcntl(client_, F_SETFL, O_NONBLOCK);
    }
    ssize_t n = recv(client_, buffer_, sizeof buffer_, 0);
    if (n == 0) hang_up();
    if (n <= 0) {
      idle_++;
      return -1;
    }
    idle_ = 0;
    at_ = 0;
    size_ = n;
    return buffer_[at_++];
  }

  void answer(char c) {
    if (send(client_, &c, 1, MSG_NOSIGNAL) != 1) hang_up();
  }

  void hang_up() {
    if (client_ >= 0) close(client_);
    client_ = -1;
    at_ = size_ = 0;
  }

  int listener_, client_ = -1;
  unsigned char buffer_[4096];
  ssize_t at_ = 0, size_ = 0;
  int idle_ = 0;
  State state_ = RESET;
  bool tms_ = true, tdi_ = false;
  int ir_ = IDCODE;
  uint64_t shift_ = 0;
};

#endif
