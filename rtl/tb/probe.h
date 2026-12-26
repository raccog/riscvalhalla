// What probe.sv says of a core's pipeline in one cycle. src/rtl/probe.rs has the same
// structs.
#pragma once
#include <cstdint>
#include <vector>

struct StageProbe {
  uint8_t valid, moves, ahead, dropped, trap, reason;
  uint32_t insn, fetched;
  uint64_t pc, a, b, result;
};

struct OperandProbe {
  uint8_t used, waits, source, number;
  uint64_t value;
};

struct Probe {
  uint8_t queued, in_flight, asks, translates, stopped, restarts;
  uint8_t priv, trap_irq, trap_cause;
  uint64_t fetch_pc, restart_pc, trap_tval;
  StageProbe stages[5];
  OperandProbe operands[5];
  uint64_t x[32], f[32];
};

// What contents.sv says that a core's caches, TLBs and branch predictor hold, and the
// shared cache. src/rtl/contents.rs has the same structs.
struct Line {
  uint64_t addr;
  uint8_t state, victim;
  uint64_t data[8];
};

struct Translation {
  uint64_t va, pa;
  uint16_t asid;
  uint8_t valid, global, level, may;
};

struct Branch {
  uint64_t target;
  uint32_t addr;
  uint8_t valid, flow;
};

struct Contents {
  uint64_t counts[14];
  Line caches[2][64][4];
  Translation tlbs[2][16];
  Translation l2_tlb[512];
  Branch branches[512];
  uint8_t counters[2048];
  uint64_t returns[8];
  uint32_t history, return_top;
};

struct SharedLine {
  uint64_t addr;
  uint8_t valid, dirty, ahead, victim;
};

struct SharedContents {
  uint64_t counts[4];
  uint32_t sets;
  SharedLine lines[1024][4];
};

// Something that happens to a line in a cycle, as lines.sv has it. src/rtl/lines.rs has the
// same struct.
struct LineEvent {
  uint8_t kind, hart, from, to, extra, by;
  uint32_t insn, fetched;
  uint64_t addr, pc;
};

// Of the last cycle of the simulation that is being evaluated.
extern thread_local std::vector<LineEvent> *lines_target;

extern thread_local Contents *contents_target;
extern thread_local SharedContents *shared_target;

// Those of the harts of the simulation that is being evaluated, by this thread.
extern thread_local Probe *probe_target;
