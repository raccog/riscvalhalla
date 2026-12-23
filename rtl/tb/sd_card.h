// An SDHC card in SPI mode, on the pins of rtl/soc/spi.sv, with a file for its
// contents. It is stricter than cards are: whatever the specification forbids ends the
// simulation, so that a driver that works here has a chance on a card we do not have.
// It cannot say anything about the pins or the voltages.
//
// It checks CRCs of commands before it is told to as well, since a sender has no
// reason to get them wrong. Answers come after times with some chance in them.
#pragma once
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <initializer_list>
#include <random>
#include <vector>

class SdCard {
 public:
  static constexpr double kClock = 48e6;

  explicit SdCard(const char *path) : fd_(open(path, O_RDWR)) {
    struct stat info;
    if (fd_ < 0 || fstat(fd_, &info) != 0) {
      perror(path);
      exit(2);
    }
    // A card's size is in units of 512 KiB. What the file lacks reads zero.
    units_ = (info.st_size + 0x7ffff) >> 19;
    if (units_ == 0) units_ = 1;
    power_on();
  }

  void power_on() {
    std::mt19937 random = random_;
    int fd = fd_;
    uint32_t units = units_;
    *this = SdCard(fd, units, random);
  }

  // Call after each rising edge of the core's clock. Returns the level of the card's
  // output, which changes more than a cycle after SCK falls: 14 ns in the card and the
  // rest in the pins.
  bool step(bool sck, bool mosi, bool cs_n) {
    now_++;
    bool level = out_level_;
    if (cs_n != cs_n_) {
      if (sck || sck_) fail("chip select changes while SCK is high");
      if (!cs_n) {
        bits_ = 0;
        shift_out_ = next_byte();
      } else if (bits_ % 8 != 0) {
        fail("chip select goes in the middle of a byte");
      } else if (!reading_) {
        out_.clear();
      }
    }
    if (sck && !sck_) {
      if (mosi != mosi_) fail("data changes as SCK rises");
      double period = now_ - last_rise_;
      if (period < kClock / (ready_ ? 25e6 : 400e3)) fail("SCK is too fast");
      last_rise_ = now_;
      clocks_++;
      if (!cs_n) {
        shift_in_ = shift_in_ << 1 | mosi;
        if (++bits_ % 8 == 0) {
          take_byte(shift_in_);
          next_out_ = next_byte();
        }
      }
    }
    if (!sck && sck_ && !cs_n) {
      shift_out_ = bits_ % 8 == 0 && bits_ != 0 ? next_out_ : shift_out_ << 1 | 1;
    }
    out_level_ = cs_n || (shift_out_ & 0x80);
    sck_ = sck;
    mosi_ = mosi;
    cs_n_ = cs_n;
    return level;
  }

  uint64_t blocks_read = 0, blocks_written = 0;

 private:
  enum class Mode { kCommand, kToken, kData };

  SdCard(int fd, uint32_t units, std::mt19937 random) : fd_(fd), units_(units), random_(random) {}

  [[noreturn]] void fail(const char *what) {
    fprintf(stderr, "soc_sim: SD card: %s, at cycle %llu, after CMD%d\n", what,
            (unsigned long long)now_, last_command_);
    exit(1);
  }

  static uint8_t crc7(const uint8_t *data, int count) {
    uint8_t crc = 0;
    for (int i = 0; i < count; i++)
      for (int bit = 7; bit >= 0; bit--) {
        bool in = (data[i] >> bit & 1) ^ (crc >> 6 & 1);
        crc = (crc << 1 & 0x7f) ^ (in ? 0x09 : 0);
      }
    return crc;
  }

  static uint16_t crc16(const uint8_t *data, int count) {
    uint16_t crc = 0;
    for (int i = 0; i < count; i++) {
      crc ^= data[i] << 8;
      for (int bit = 0; bit < 8; bit++) crc = crc << 1 ^ (crc & 0x8000 ? 0x1021 : 0);
    }
    return crc;
  }

  int chance(int low, int high) { return low + random_() % (high - low + 1); }
  void send(std::initializer_list<uint8_t> bytes) { out_.insert(out_.end(), bytes); }
  void wait_bytes(int count) { out_.insert(out_.end(), count, 0xff); }

  void send_block(const uint8_t *data, int count) {
    wait_bytes(chance(1, 40));
    out_.push_back(0xfe);
    out_.insert(out_.end(), data, data + count);
    uint16_t crc = crc16(data, count);
    out_.push_back(crc >> 8);
    out_.push_back(crc);
  }

  void send_sector() {
    if (sector_ >= (uint64_t)units_ << 10) {
      wait_bytes(3);
      out_.push_back(0x08);  // out of range
      reading_ = false;
      return;
    }
    uint8_t data[512] = {};
    if (pread(fd_, data, 512, sector_ * 512) < 0) fail("cannot read its file");
    sector_++;
    blocks_read++;
    send_block(data, 512);
  }

  uint8_t next_byte() {
    uint8_t byte = 0xff;
    if (out_.empty() && reading_) send_sector();
    if (!out_.empty()) {
      byte = out_.front();
      out_.pop_front();
    } else if (now_ < busy_until_) {
      byte = 0x00;
    }
    return byte;
  }

  void take_byte(uint8_t byte) {
    switch (mode_) {
      case Mode::kCommand:
        if (in_.empty() && byte == 0xff) return;
        if (in_.empty() && (byte & 0xc0) != 0x40) fail("not a command");
        if (in_.empty() && now_ < busy_until_) fail("a command while it is busy");
        if (in_.empty() && !out_.empty() && !reading_) fail("a command before the answer's end");
        in_.push_back(byte);
        if (in_.size() < 6) return;
        if (byte != (crc7(in_.data(), 5) << 1 | 1)) fail("a command's CRC is wrong");
        command(in_[0] & 0x3f, in_[1] << 24 | in_[2] << 16 | in_[3] << 8 | in_[4]);
        in_.clear();
        return;
      case Mode::kToken:
        if (byte == 0xff) return;
        if (now_ < busy_until_ || !out_.empty()) fail("data while it is busy");
        if (multiple_ && byte == 0xfd) {
          mode_ = Mode::kCommand;
          out_.push_back(0xff);
          busy_until_ = now_ + chance(500, 20000);
          return;
        }
        if (byte != (multiple_ ? 0xfc : 0xfe)) fail("a wrong token before data");
        mode_ = Mode::kData;
        return;
      case Mode::kData:
        in_.push_back(byte);
        if (in_.size() < 514) return;
        bool good = !crc_on_ || crc16(in_.data(), 512) == (in_[512] << 8 | in_[513]);
        if (good && sector_ < (uint64_t)units_ << 10) {
          if (pwrite(fd_, in_.data(), 512, sector_ * 512) != 512) fail("cannot write its file");
          sector_++;
          blocks_written++;
          out_.push_back(0xe5);
        } else {
          out_.push_back(good ? 0xed : 0xeb);
        }
        busy_until_ = now_ + chance(500, 20000);
        mode_ = multiple_ ? Mode::kToken : Mode::kCommand;
        in_.clear();
        return;
    }
  }

  void command(int index, uint32_t arg) {
    bool app = app_;
    app_ = false;
    last_command_ = index;
    if (!spi_) {
      if (index != 0) fail("a command before CMD0");
      if (clocks_ < 74 + 48) fail("fewer than 74 clocks before CMD0");
    }
    if (reading_ && index != 12) fail("a command during a read of several blocks");
    out_.clear();
    if (index == 12) out_.push_back(random_());  // what was on its way
    wait_bytes(chance(1, 8));
    uint8_t idle = ready_ ? 0 : 1;

    if (app) {
      switch (index) {
        case 13: {
          uint8_t status[64] = {};
          send({idle, 0});
          return send_block(status, 64);
        }
        case 23:
        case 42:
          return out_.push_back(idle);
        case 41:
          // To a host that does not say it knows SDHC, it is never ready.
          if (!ready_ && arg >> 30 & 1 && ++polls_ > 5) ready_ = true;
          return out_.push_back(ready_ ? 0 : 1);
        case 51: {
          // SD 3.0, with 1 and 4 data lines.
          const uint8_t scr[8] = {0x02, 0x35, 0x80, 0x00};
          out_.push_back(idle);
          return send_block(scr, 8);
        }
      }
    }
    switch (index) {
      case 0:
        spi_ = true;
        ready_ = false;
        polls_ = 0;
        crc_on_ = false;
        return out_.push_back(1);
      case 8:
        return send({idle, 0, 0, (uint8_t)(arg >> 8 & 0xf), (uint8_t)arg});
      case 55:
        app_ = true;
        return out_.push_back(idle);
      case 58:
        return send({idle, (uint8_t)(ready_ ? 0xc0 : 0x00), 0xff, 0x80, 0x00});
      case 59:
        crc_on_ = arg & 1;
        return out_.push_back(idle);
    }
    if (!ready_) return out_.push_back(0x05);
    switch (index) {
      case 6: {
        uint8_t status[64] = {};
        out_.push_back(0);
        return send_block(status, 64);
      }
      case 9: {
        uint8_t csd[16] = {0x40, 0x0e, 0x00, 0x32, 0x5b, 0x59, 0x00, 0, 0, 0, 0x7f, 0x80, 0x0a, 0x40, 0x00};
        uint32_t size = units_ - 1;
        csd[7] = size >> 16;
        csd[8] = size >> 8;
        csd[9] = size;
        csd[15] = crc7(csd, 15) << 1 | 1;
        out_.push_back(0);
        return send_block(csd, 16);
      }
      case 10: {
        uint8_t cid[16] = {0x7f, 'R', 'V', 'M', 'O', 'D', 'E', 'L', 0x10, 1, 2, 3, 4, 0x01, 0x9c};
        cid[15] = crc7(cid, 15) << 1 | 1;
        out_.push_back(0);
        return send_block(cid, 16);
      }
      case 12:
        reading_ = false;
        busy_until_ = now_ + chance(0, 2000);
        return out_.push_back(0);
      case 13:
        return send({0, 0});
      case 16:
        return out_.push_back(arg == 512 ? 0 : 0x40);
      case 17:
      case 18:
      case 24:
      case 25:
        if (arg >= (uint64_t)units_ << 10) return out_.push_back(0x40);
        sector_ = arg;
        out_.push_back(0);
        multiple_ = index == 18 || index == 25;
        if (index >= 24) mode_ = Mode::kToken;
        else if (multiple_) reading_ = true;
        else send_sector();
        return;
    }
    out_.push_back(0x04);  // illegal
  }

  int fd_;
  uint32_t units_;
  std::mt19937 random_;

  uint64_t now_ = 0, busy_until_ = 0, clocks_ = 0;
  int64_t last_rise_ = -1000000;
  bool sck_ = false, mosi_ = false, cs_n_ = false, out_level_ = true;
  int bits_ = 0;
  uint8_t shift_in_ = 0, shift_out_ = 0xff, next_out_ = 0xff;

  Mode mode_ = Mode::kCommand;
  bool spi_ = false, ready_ = false, crc_on_ = false, app_ = false;
  bool reading_ = false, multiple_ = false;
  int polls_ = 0, last_command_ = -1;
  uint64_t sector_ = 0;
  std::vector<uint8_t> in_;
  std::deque<uint8_t> out_;
};
