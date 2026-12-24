// What probe.sv says of a core's pipeline in one cycle. src/rtl/probe.rs has the same
// structs.
#pragma once
#include <cstdint>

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

// Those of the harts of the simulation that is being evaluated, by this thread.
extern thread_local Probe *probe_target;
