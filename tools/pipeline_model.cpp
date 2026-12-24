// How long the core would take for a program if it were built otherwise.
//
//   make target/pipeline_model && target/pipeline_model TRACE [MINIMUM]
//
// It goes through the instructions of a trace (CYCLES_TRACE, rtl/tb/cycles.cpp) and works
// out when each leaves decode, execute, memory and commit, by the core's rules for
// operands, its queue of doublewords and its branch predictor. The first line for each
// part of the run is the core as it is, and has to come near what the simulation counted.
// The others change one thing or a few.
//
// What memory and the FPU cost each instruction is as it was in the simulation, so this
// says nothing of other caches, except that "stores never wait" leaves out all waits for
// stores. Parts of fewer than MINIMUM instructions are left out.
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/stat.h>

#include <algorithm>
#include <array>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <future>
#include <string>
#include <vector>

#include "../rtl/tb/cycles.h"

namespace {
struct Config {
  std::string name;
  int btb = 512;          // entries, a branch for each doubleword
  int gshare_bits = 11;   // for 2048 counters; 0: they are in the BTB
  int history = 8;        // branches
  int ras = 8;            // entries of a return address stack
  bool perfect = false;   // all branches and jumps
  bool early_jal = false; // decode sends fetch to the target of an unknown JAL
  int load_early = 0;     // cycles sooner that the result of a load, or MUL, can be used
  bool mul_early = false;
  bool late_alu = false;  // an ALU operation or branch may wait for a load in commit
  bool stores_free = false;
  bool dual = false;
  bool dual_any = false;  // two memory accesses in a pair as well
  // Or what the second of two pipes can do, of `Kind`. The first can do everything.
  unsigned second_pipe = 0;
  bool in_order = false;    // the second pipe has the younger of the pair
  bool branch_alone = false;  // a branch or jump that is the older never has a pair
  bool one_branch = false;    // not two in a pair
  bool behind_all = false;    // the older may be a division, FP or atomic operation
  bool one_doubleword = false;  // both have to end in the same doubleword
  int front_extra = 0;      // more stages between fetch and decode
};

// What a second pipe may leave out.
enum Kind : unsigned { SIMPLE = 1, SHIFT = 2, BIT = 4, CONTROL = 8, MEMORY = 16, PRODUCT = 32 };

enum Unit : uint8_t { ALU, BITS, BRANCH, JAL, JALR, LOAD, STORE, MUL, DIV, FP, ATOMIC, CSR, REFETCH };

struct Op {
  Unit unit = ALU;
  uint8_t rd = 0, rs1 = 0, rs2 = 0, rs3 = 0;  // 1 to 31, or 32 up for f registers; 0 for none
  bool fp_late = false;                       // its result is rounded, and comes last
  uint8_t length = 4;
  bool shift = false;
  unsigned kind() const {
    switch (unit) {
      case ALU: return shift ? SHIFT : SIMPLE;
      case BITS: return BIT;
      case BRANCH: case JAL: case JALR: return CONTROL;
      case LOAD: case STORE: return MEMORY;
      case MUL: return PRODUCT;
      default: return 0;  // never in a pair
    }
  }
};

int bits(uint32_t x, int hi, int lo) { return x >> lo & ((1u << (hi - lo + 1)) - 1); }

Op decode16(uint32_t c) {
  Op op;
  op.length = 2;
  int quadrant = c & 3, f3 = bits(c, 15, 13), rd = bits(c, 11, 7), rs2 = bits(c, 6, 2);
  int rdp = bits(c, 4, 2) + 8, rs1p = bits(c, 9, 7) + 8;
  if (quadrant == 0) {
    op.rs1 = rs1p;
    if (f3 == 0) op.rd = rdp, op.rs1 = 2;
    else if (f3 == 1) op.unit = LOAD, op.rd = 32 + rdp;
    else if (f3 <= 3) op.unit = LOAD, op.rd = rdp;
    else if (f3 == 4) {  // Zcb
      if (bits(c, 12, 10) <= 1) op.unit = LOAD, op.rd = rdp;
      else op.unit = STORE, op.rs2 = rdp;
    } else op.unit = STORE, op.rs2 = f3 == 5 ? 32 + rdp : rdp;
  } else if (quadrant == 1) {
    if (f3 <= 1) op.rd = op.rs1 = rd;
    else if (f3 == 2) op.rd = rd;
    else if (f3 == 3) op.rd = rd, op.rs1 = rd == 2 ? 2 : 0;
    else if (f3 == 4) {
      op.rd = op.rs1 = rs1p;
      if (bits(c, 11, 10) == 3) {
        op.rs2 = rdp;
        if (bits(c, 12, 12) && bits(c, 6, 5) == 2) op.unit = MUL;
        if (bits(c, 12, 12) && bits(c, 6, 5) == 3) op.rs2 = 0;
      }
    } else if (f3 == 5) op.unit = JAL;
    else op.unit = BRANCH, op.rs1 = rs1p;
  } else {
    if (f3 == 0) op.rd = op.rs1 = rd;
    else if (f3 == 1) op.unit = LOAD, op.rs1 = 2, op.rd = 32 + rd;
    else if (f3 <= 3) op.unit = LOAD, op.rs1 = 2, op.rd = rd;
    else if (f3 == 4) {
      if (rs2 == 0) op.unit = JALR, op.rs1 = rd, op.rd = bits(c, 12, 12) ? 1 : 0;
      else op.rd = rd, op.rs2 = rs2, op.rs1 = bits(c, 12, 12) ? rd : 0;
    } else op.unit = STORE, op.rs1 = 2, op.rs2 = f3 == 5 ? 32 + rs2 : rs2;
  }
  op.shift = op.unit == ALU && ((quadrant == 2 && f3 == 0)
      || (quadrant == 1 && f3 == 4 && bits(c, 11, 10) <= 1));
  return op;
}

Op decode32(uint32_t x) {
  Op op;
  int opcode = x & 0x7f, f3 = bits(x, 14, 12), f7 = bits(x, 31, 25);
  int rd = bits(x, 11, 7), rs1 = bits(x, 19, 15), rs2 = bits(x, 24, 20);
  switch (opcode) {
    case 0x37: case 0x17: op.rd = rd; break;
    case 0x6f: op.unit = JAL, op.rd = rd; break;
    case 0x67: op.unit = JALR, op.rd = rd, op.rs1 = rs1; break;
    case 0x63: op.unit = BRANCH, op.rs1 = rs1, op.rs2 = rs2; break;
    case 0x03: op.unit = LOAD, op.rd = rd, op.rs1 = rs1; break;
    case 0x07: op.unit = LOAD, op.rd = 32 + rd, op.rs1 = rs1; break;
    case 0x23: op.unit = STORE, op.rs1 = rs1, op.rs2 = rs2; break;
    case 0x27: op.unit = STORE, op.rs1 = rs1, op.rs2 = 32 + rs2; break;
    case 0x2f: op.unit = ATOMIC, op.rd = rd, op.rs1 = rs1, op.rs2 = rs2; break;
    case 0x13: case 0x1b:
      op.rd = rd, op.rs1 = rs1;
      // clz and the like, single bits, orc.b and rev8; not slli.uw, or the plain shifts.
      if (f3 == 1 && (bits(x, 31, 26) == 0x18 || bits(x, 31, 26) == 0x0a || bits(x, 31, 26) == 0x12
          || bits(x, 31, 26) == 0x1a)) op.unit = BITS;
      if (f3 == 5 && (bits(x, 31, 26) == 0x0a || bits(x, 31, 26) == 0x12 || bits(x, 31, 26) == 0x1a))
        op.unit = BITS;
      break;
    case 0x33: case 0x3b:
      op.rd = rd, op.rs1 = rs1, op.rs2 = rs2;
      if (f7 == 1) op.unit = f3 < 4 ? MUL : DIV;
      else if (f7 == 5 || f7 == 7 || f7 == 0x14 || f7 == 0x24 || f7 == 0x34) op.unit = BITS;
      break;
    case 0x43: case 0x47: case 0x4b: case 0x4f:
      op.unit = FP, op.fp_late = true;
      op.rd = 32 + rd, op.rs1 = 32 + rs1, op.rs2 = 32 + rs2, op.rs3 = 32 + bits(x, 31, 27);
      break;
    case 0x53: {
      int f5 = f7 >> 2;
      op.unit = FP;
      op.rs1 = f5 == 0x1a || f5 == 0x1e ? rs1 : 32 + rs1;
      op.rs2 = f5 < 8 || f5 == 0x14 ? 32 + rs2 : 0;
      op.rd = f5 == 0x18 || f5 == 0x1c || f5 == 0x14 ? rd : 32 + rd;
      op.fp_late = f5 < 4 || f5 == 8 || f5 == 0x0b || f5 == 0x18 || f5 == 0x1a;
      break;
    }
    case 0x73:
      op.unit = CSR, op.rd = rd, op.rs1 = f3 && f3 < 4 ? rs1 : 0;
      if (f3 == 0 || rs2 + (f7 << 5) == 0x180) op.unit = REFETCH;
      break;
    case 0x0f: if (f3 == 1) op.unit = REFETCH; break;
  }
  op.shift = op.unit == ALU && (opcode & 0x57) == 0x13 && (f3 == 1 || f3 == 5) && f7 != 7;
  return op;
}

class Predictor {
 public:
  explicit Predictor(const Config &c) : c_(c), btb_(c.btb), table_(1 << c.gshare_bits, 1), ras_(16) {}

  // Whether fetch went to the right place after this instruction. `known` says that the
  // BTB had it.
  bool right(uint64_t pc, const Op &op, uint64_t next, bool &known) {
    uint64_t last = pc + op.length - 2;
    Entry &e = btb_[last >> 3 & (c_.btb - 1)];
    uint64_t tag = last >> 3 >> __builtin_ctz(c_.btb) & 0x3ff;
    int offset = last >> 1 & 3;
    known = e.valid && e.tag == tag && e.offset == offset;
    bool control = op.unit == BRANCH || op.unit == JAL || op.unit == JALR;
    if (!control) return true;  // what the core calls misplaced is rare
    bool taken = op.unit != BRANCH || next != pc + op.length;
    bool guess = known && (op.unit != BRANCH || !c_.gshare_bits ? e.count >= 2 : direction(last) >= 2);
    uint64_t target = e.target;
    bool is_return = op.unit == JALR && (op.rs1 == 1 || op.rs1 == 5) && op.rd == 0;
    if (c_.ras && is_return && known) target = ras_[ras_top_];
    bool ok = guess == taken && (!taken || target == next);

    if (c_.ras) {
      if (is_return) ras_top_ = (ras_top_ + c_.ras - 1) % c_.ras;
      if (op.rd == 1 || op.rd == 5) {
        ras_top_ = (ras_top_ + 1) % c_.ras;
        ras_[ras_top_] = pc + op.length;
      }
    }
    if (op.unit == BRANCH) {
      if (c_.gshare_bits) {
        uint8_t &d = direction(last);
        d = taken ? std::min(d + 1, 3) : std::max(d - 1, 0);
      }
      history_ = history_ << 1 | taken;
    }
    if (taken || known) {
      int count = !known ? 2 : taken ? std::min(e.count + 1, 3) : std::max(e.count - 1, 0);
      e = {true, uint8_t(offset), uint8_t(count), tag, taken ? next : e.target};
    }
    return ok || c_.perfect;
  }

 private:
  struct Entry {
    bool valid = false;
    uint8_t offset = 0, count = 0;
    uint64_t tag = 0, target = 0;
  };
  uint8_t &direction(uint64_t pc) {
    uint64_t h = history_ & ((1ull << c_.history) - 1);
    return table_[(pc >> 3 ^ h << (c_.gshare_bits - c_.history)) & ((1ull << c_.gshare_bits) - 1)];
  }
  const Config &c_;
  std::vector<Entry> btb_;
  std::vector<uint8_t> table_;
  std::vector<uint64_t> ras_;
  int ras_top_ = 0;
  uint64_t history_ = 0;
};

struct Result {
  uint64_t instructions = 0;
  int64_t cycles = 0;
  uint64_t branches = 0, wrong = 0, pairs = 0;
};

std::vector<Result> run(const Config &config, const Record *records, size_t count) {
  std::vector<Result> parts(1);
  Predictor predictor(config);
  std::array<int64_t, 64> ready{};      // the first cycle an instruction can leave decode with it
  std::array<int64_t, 64> ready_late{}; // the same, if it can wait for the operand until commit
  // When the last group left each stage.
  int64_t d = 0, x = 0, m = 0, c = 0, serial = 0, store = 0, started = 0;
  // Fetch: when each of the last doublewords left the queue, and the last was asked for.
  int64_t asked = 0, popped[4] = {}, valid = 0;
  uint64_t doubleword = ~0ull;
  int slot = 0;

  auto restart = [&](int64_t cycle) {
    asked = std::max(asked, cycle);
    std::fill(popped, popped + 4, 0);
    doubleword = ~0ull;
  };
  auto fetch = [&](uint64_t pc, const Op &op, int lost) {
    uint64_t last = (pc + op.length - 2) >> 3;
    if (last != doubleword) {
      popped[slot] = d;  // the one before leaves with the instruction before this
      slot = (slot + 1) & 3;
      asked = std::max(asked + 1, popped[slot] + 1);
      doubleword = last;
      valid = asked + 2 + config.front_extra;
    }
    if (lost) {
      valid = std::max(valid, d + 1) + lost;
      asked = std::max(asked, valid - 2 - config.front_extra);
    }
    return valid;
  };

  size_t i = 0;
  while (i < count) {
    int64_t group_d = 0, execute = 0, memory = 0, commit = 0;
    Unit first = ALU;
    unsigned first_kind = 0;
    uint64_t first_doubleword = 0;
    uint8_t first_rd = 0;
    bool end = false, ends_part = false, redirect = false, refetch = false, trap = false, early = false;
    bool serial_group = false, store_group = false, late_branch = false;
    int size = 0;

    struct Written { uint8_t rd; Unit unit; bool late, fp_late; } written[2];
    int n_written = 0;
    while (size < (config.dual || config.second_pipe ? 2 : 1) && i < count && !end) {
      const Record &r = records[i];
      Op op = (r.insn & 3) == 3 ? decode32(r.insn) : decode16(r.insn);
      if (size == 1) {
        bool is_memory = op.unit == LOAD || op.unit == STORE;
        bool had_memory = first == LOAD || first == STORE;
        if (op.unit >= DIV || first >= (config.behind_all ? CSR : DIV)) break;
        if (is_memory && had_memory && !config.dual_any) break;
        if (op.unit == MUL && first == MUL) break;
        if (config.second_pipe && !(op.kind() & config.second_pipe)
            && (config.in_order || !(first_kind & config.second_pipe))) break;
        if (config.one_branch && first_kind == CONTROL && op.kind() == CONTROL) break;
        if (config.branch_alone && first_kind == CONTROL) break;
        if (config.one_doubleword && (r.pc + op.length - 2) >> 3 != first_doubleword) break;
        if (first == JAL || first == JALR) break;
        if (first_rd && (op.rs1 == first_rd || op.rs2 == first_rd || op.rd == first_rd)) break;
        if (r.lost[kFetch] || r.lost[kMemory]) break;
      }
      // Fetch has to be looked at without being changed, for the second of a pair.
      int64_t saved_asked = asked, saved_valid = valid, saved_popped = popped[slot];
      uint64_t saved_doubleword = doubleword;
      int saved_slot = slot;
      int64_t available = fetch(r.pc, op, r.lost[kFetch]);
      int64_t t = available;
      bool late = false;
      for (uint8_t s : {op.rs1, op.rs2, op.rs3}) {
        if (!s) continue;
        if (config.late_alu && (op.unit == ALU || op.unit == BRANCH)) {
          if (ready[s] > std::max(t, d + 1)) late = true;
          t = std::max(t, ready_late[s]);
        } else t = std::max(t, ready[s]);
      }
      if (size == 0) {
        t = std::max({t, d + 1, x, serial});
        if (op.unit >= CSR) t = std::max(t, store + 1);
        group_d = t;
      } else if (t > group_d) {
        asked = saved_asked, valid = saved_valid, doubleword = saved_doubleword;
        slot = saved_slot, popped[slot] = saved_popped;
        break;
      }
      // Does what comes next come from where fetch went?
      uint64_t next = i + 1 < count ? records[i + 1].pc : r.pc + op.length;
      bool control = op.unit == BRANCH || op.unit == JAL || op.unit == JALR;
      bool known;
      bool right = predictor.right(r.pc, op, next, known);
      Result &part = parts.back();
      part.instructions++;
      if (control) {
        part.branches++;
        part.wrong += !right;
        if (!right) redirect = end = true, late_branch = late;
        else if (next != r.pc + op.length) {
          end = true;
          doubleword = ~0ull;  // the target's comes next, even if it is this one again
        }
        early = config.early_jal && op.unit == JAL;
      } else if (op.unit == REFETCH) refetch = end = true;
      else if (next != r.pc + op.length) trap = end = true;
      if (op.unit >= CSR) serial_group = true, commit += 1;
      if (op.unit == STORE || op.unit == ATOMIC) store_group = true;

      execute += r.lost[kExecute];
      memory += r.lost[kMemory];
      if (!(op.unit == STORE && config.stores_free)) commit += r.lost[kCommit];
      if (op.rd) written[n_written++] = {op.rd, op.unit, late, op.fp_late};
      if (size == 0) {
        first = op.unit, first_rd = op.rd, first_kind = op.kind();
        first_doubleword = (r.pc + op.length - 2) >> 3;
      }
      else part.pairs++;
      bool reads = (r.insn & 0xfffff07f) == 0xc0002073 || (r.insn & 0xfffff07f) == 0xb0002073;
      if (reads && r.priv != 1) ends_part = end = true;
      size++;
      i++;
    }
    d = group_d;
    x = std::max(d + 1 + execute, m);
    int64_t new_m = std::max(x + 1 + memory, c);
    c = std::max(new_m + 1 + commit, c + 1);
    m = new_m;
    if (serial_group) serial = c + 1;
    if (store_group) store = c;
    for (int w = 0; w < n_written; w++) {
      auto [rd, unit, late, fp_late] = written[w];
      int64_t normal = d + 1, from_commit = c - config.load_early;
      if (rd >= 32) from_commit = c + 1;
      switch (unit) {
        case LOAD: normal = from_commit; break;
        case ATOMIC: normal = c; break;
        case MUL: normal = m + 1 - (config.mul_early ? config.load_early : 0); break;
        case BITS: normal = x + 1; break;
        case FP: normal = !fp_late ? x + 1 : rd >= 32 ? c + 2 : c + 1; break;
        default: if (late) normal = from_commit;
      }
      ready[rd] = std::max(normal, d + 1);
      // In commit two cycles after leaving decode at the earliest: one after the producer.
      ready_late[rd] = std::max(rd >= 32 ? ready[rd] : normal - 2, d + 1);
    }
    if (redirect) restart(late_branch ? c : early ? d : d + 1);
    if (refetch) restart(c);
    if (trap) restart(c + 2);
    if (ends_part) {
      parts.back().cycles = c - started;
      started = c;
      parts.emplace_back();
    }
  }
  parts.back().cycles = c - started;
  return parts;
}

std::vector<Config> configs() {
  Config base;
  base.name = "as it is";
  std::vector<Config> all{base};
  auto add = [&](const char *name, auto change) {
    Config c = base;
    c.name = name;
    change(c);
    all.push_back(c);
  };
  auto sooner = [](Config &c) { c.load_early = 1, c.mul_early = true; };
  add("BTB of 2048", [](Config &c) { c.btb = 2048; });
  add("no wrong predictions", [](Config &c) { c.perfect = true; });
  add("load a cycle sooner", [](Config &c) { c.load_early = 1; });
  add("load and mul sooner", sooner);
  add("late ALU", [](Config &c) { c.late_alu = true; });
  add("stores never wait", [](Config &c) { c.stores_free = true; });
  add("two at once", [](Config &c) { c.dual = true; });
  add("  and load, mul sooner", [=](Config &c) { sooner(c), c.dual = true; });
  add("  and late ALU", [](Config &c) { c.dual = c.late_alu = true; });
  // What the second pipe has to be able to do, with a stage more in front.
  auto pipe = [&](const char *name, unsigned kinds, auto change) {
    add(name, [=](Config &c) { c.second_pipe = kinds, c.front_extra = 1, change(c); });
  };
  constexpr unsigned ALL = SIMPLE | SHIFT | BIT | CONTROL;
  auto same = [](Config &) {};
  add("a stage more in front", [](Config &c) { c.front_extra = 1; });
  add("two, a stage more", [](Config &c) { c.dual = true, c.front_extra = 1; });
  pipe("2nd: ALU, bits, branches", ALL, same);
  auto younger = [&](const char *name, unsigned kinds, auto change) {
    pipe(name, kinds, [=](Config &c) { c.in_order = true, change(c); });
  };
  younger("2nd has the younger", ALL, same);
  younger("  no stage more", ALL, [](Config &c) { c.front_extra = 0; });
  younger("  nothing after a branch", ALL, [](Config &c) { c.branch_alone = true; });
  younger("  in one doubleword", ALL, [](Config &c) { c.one_doubleword = true; });
  younger("  no bits", ALL & ~BIT, same);
  younger("  no bits, shifts", SIMPLE | CONTROL, same);
  younger("  no branches", ALL & ~CONTROL, same);
  younger("  no bits, one branch", ALL & ~BIT, [](Config &c) { c.one_branch = true; });
  younger("  the design", ALL & ~BIT, [](Config &c) { c.one_branch = c.behind_all = true; });
  younger("  the design, no stage more", ALL & ~BIT,
          [](Config &c) { c.one_branch = c.behind_all = true, c.front_extra = 0; });
  younger("  the design and late ALU", ALL & ~BIT,
          [](Config &c) { c.one_branch = c.behind_all = c.late_alu = true; });
  younger("  and memory", ALL | MEMORY, same);
  younger("  and late ALU", ALL, [](Config &c) { c.late_alu = true; });
  return all;
}
}  // namespace

int main(int argc, char **argv) {
  if (argc < 2) return fprintf(stderr, "usage: pipeline_model TRACE [MINIMUM]\n"), 2;
  int fd = open(argv[1], O_RDONLY);
  struct stat st;
  if (fd < 0 || fstat(fd, &st)) return perror(argv[1]), 1;
  auto *records = static_cast<const Record *>(mmap(nullptr, st.st_size, PROT_READ, MAP_PRIVATE, fd, 0));
  size_t count = st.st_size / sizeof(Record);
  uint64_t minimum = argc > 2 ? strtoull(argv[2], nullptr, 0) : 100000;

  std::vector<Config> all = configs();
  std::vector<std::future<std::vector<Result>>> runs;
  for (const Config &c : all)
    runs.push_back(std::async(std::launch::async, run, std::cref(c), records, count));
  std::vector<std::vector<Result>> results;
  for (auto &r : runs) results.push_back(r.get());
  for (size_t p = 0; p < results[0].size(); p++) {
    const Result &base = results[0][p];
    if (base.instructions < minimum) continue;
    printf("part %zu: %lu instructions\n", p, (unsigned long)base.instructions);
    for (size_t k = 0; k < all.size(); k++) {
      const Result &r = results[k][p];
      printf("  %-27s %.3f  %+6.1f%%  wrong %5.2f%%  paired %4.1f%%\n", all[k].name.c_str(),
             double(r.cycles) / r.instructions, 100.0 * base.cycles / r.cycles - 100,
             100.0 * r.wrong / std::max<uint64_t>(r.branches, 1), 200.0 * r.pairs / r.instructions);
    }
  }
}
