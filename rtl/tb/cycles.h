// What cycles.cpp counts and writes to a trace.
#pragma once
#include <cstdint>

// For a trace, which has only what the model cannot work out for itself.
enum Group { kOther, kFetch, kExecute, kMemory, kCommit, kGroupCount };

// In the order of `reason_t` in cycles.sv.
struct Reason {
  const char *name;
  Group group;
};
constexpr Reason kReasons[] = {
    {"retired", kOther},
    {"branch wrong", kOther},
    {"branch unknown", kOther},
    {"jump unknown", kOther},
    {"return wrong", kOther},
    {"indirect wrong", kOther},
    {"misplaced", kOther},
    {"fetch", kOther},
    {"icache", kFetch},
    {"itlb", kFetch},
    {"use of load", kOther},
    {"use of mul", kOther},
    {"use of bits", kOther},
    {"use of fp", kOther},
    {"use of other", kOther},
    {"serial", kOther},
    {"divide", kExecute},
    {"fpu", kExecute},
    {"dtlb", kMemory},
    {"misaligned", kCommit},
    {"dcache busy", kMemory},
    {"load miss", kCommit},
    {"store miss", kCommit},
    {"atomic", kCommit},
    {"device", kCommit},
    {"system", kOther},
    {"refetch", kOther},
    {"trap", kOther},
    {"sleep", kOther},
};
constexpr int kReasonCount = sizeof kReasons / sizeof *kReasons;
constexpr int kRetired = 0, kSleep = kReasonCount - 1;

// An instruction that finished, and the cycles lost since the one before it did.
struct Record {
  uint64_t pc;
  uint64_t address;  // of a load or store; else the result
  uint32_t insn;     // as fetched; the upper half is 0 if compressed
  uint16_t lost[kGroupCount];
  uint8_t priv;
};
