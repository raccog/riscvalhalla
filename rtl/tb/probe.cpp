// Keeps what probe.sv says of the last cycle. There is one copy of this for the simulations
// of any number of harts, as the functions that the SystemVerilog calls have fixed names.
#include "probe.h"

#include <cstring>

thread_local Probe *probe_target;

extern "C" {

void probe_fetch(int hart, long long pc, int queued, int in_flight, unsigned char asks,
                 unsigned char translates, unsigned char stopped, unsigned char restarts,
                 long long restart_pc) {
  Probe &p = probe_target[hart];
  p.fetch_pc = pc;
  p.queued = queued;
  p.in_flight = in_flight;
  p.asks = asks;
  p.translates = translates;
  p.stopped = stopped;
  p.restarts = restarts;
  p.restart_pc = restart_pc;
}

void probe_stage(int hart, int stage, unsigned char valid, unsigned char moves,
                 unsigned char ahead, unsigned char dropped, unsigned char trap, int reason,
                 long long pc, int insn, int fetched, long long a, long long b,
                 long long result) {
  StageProbe &s = probe_target[hart].stages[stage];
  s.valid = valid;
  s.moves = moves;
  s.ahead = ahead;
  s.dropped = dropped;
  s.trap = trap;
  s.reason = reason;
  s.insn = insn;
  s.fetched = fetched;
  s.pc = pc;
  s.a = a;
  s.b = b;
  s.result = result;
}

void probe_operand(int hart, int index, unsigned char used, unsigned char waits, int source,
                   int number, long long value) {
  OperandProbe &o = probe_target[hart].operands[index];
  o.used = used;
  o.waits = waits;
  o.source = source;
  o.number = number;
  o.value = value;
}

void probe_trap(int hart, unsigned char irq, int cause, long long tval) {
  Probe &p = probe_target[hart];
  p.trap_irq = irq;
  p.trap_cause = cause;
  p.trap_tval = tval;
}

void probe_registers(int hart, int priv, const long long *x, const long long *f) {
  Probe &p = probe_target[hart];
  p.priv = priv;
  memcpy(p.x, x, sizeof p.x);
  memcpy(p.f, f, sizeof p.f);
}

// cycles.sv calls this. The probe has the same reasons, stage by stage.
void cycles_tick(int, long long, int, int, long long) {}
}
