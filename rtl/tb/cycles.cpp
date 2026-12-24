// Adds up what rtl/tb/cycles.sv says of each cycle.
//
// Every read of `cycle` or `mcycle` outside of S mode ends a part of the run, and begins
// the next. The benchmarks in bench/ do that around what they time, and `cpi` in our
// Linux images around a command. For each part of at least 1,000 instructions a table
// goes to the file named by CYCLES_OUT. If CYCLES_TRACE names a file as well, all the
// instructions go there, for tools/pipeline_model.cpp.
//
// For one core only.
#include <cinttypes>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>

#include "cycles.h"
#include "svdpi.h"

namespace {
struct Part {
  uint64_t cycles[kReasonCount];
};

class Counter {
 public:
  Counter() {
    if (const char *path = getenv("CYCLES_OUT")) out_ = fopen(path, "w");
    if (const char *path = getenv("CYCLES_TRACE")) trace_ = fopen(path, "w");
    if (!out_) out_ = stderr;
  }
  ~Counter() {
    end_part();
    if (trace_) fclose(trace_);
  }

  void tick(int reason, uint64_t pc, uint32_t insn, int priv, uint64_t address) {
    part_.cycles[reason]++;
    if (reason != kRetired) {
      uint16_t &lost = record_.lost[kReasons[reason].group];
      if (lost != UINT16_MAX) lost++;
      return;
    }
    if (trace_) {
      record_.pc = pc;
      record_.insn = insn;
      record_.address = address;
      record_.priv = priv;
      fwrite(&record_, sizeof record_, 1, trace_);
    }
    record_ = {};
    // CSRRS with rs1 = x0, of cycle or mcycle.
    bool reads = (insn & 0xfffff07f) == 0xc0002073 || (insn & 0xfffff07f) == 0xb0002073;
    if (reads && priv != 1) end_part();
  }

 private:
  void end_part() {
    uint64_t n = part_.cycles[kRetired], total = 0;
    for (uint64_t c : part_.cycles) total += c;
    if (n >= 1000) {
      uint64_t awake = total - part_.cycles[kSleep];
      fprintf(out_, "part %d: %" PRIu64 " instructions, %" PRIu64 " cycles awake, %.3f each\n",
              number_, n, awake, double(awake) / n);
      for (int r = 0; r < kReasonCount; r++)
        if (r != kSleep)
          fprintf(out_, "  %-16s %12" PRIu64 "  %.4f  %5.1f%%\n", kReasons[r].name,
                  part_.cycles[r], double(part_.cycles[r]) / n, 100.0 * part_.cycles[r] / awake);
      fflush(out_);
    }
    part_ = {};
    number_++;
  }

  FILE *out_ = nullptr, *trace_ = nullptr;
  Part part_{};
  Record record_{};
  int number_ = 0;
};
}  // namespace

extern "C" void cycles_tick(int reason, long long pc, int insn, int priv, long long address) {
  static Counter counter;
  counter.tick(reason, pc, insn, priv, address);
}
