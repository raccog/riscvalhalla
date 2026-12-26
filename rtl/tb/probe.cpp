// Keeps what probe.sv says of the last cycle. There is one copy of this for the simulations
// of any number of harts, as the functions that the SystemVerilog calls have fixed names.
#include "probe.h"

#include <cstring>

thread_local Probe *probe_target;
thread_local Contents *contents_target;
thread_local SharedContents *shared_target;
thread_local std::vector<LineEvent> *lines_target;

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

void contents_counts(int hart, const long long *counts) {
  memcpy(contents_target[hart].counts, counts, sizeof Contents::counts);
}

void contents_l2_counts(int sets, const long long *counts) {
  shared_target->sets = sets;
  memcpy(shared_target->counts, counts, sizeof SharedContents::counts);
}

void contents_line(int hart, int cache, int set, int way, int state, unsigned char victim,
                   long long addr, const long long *data) {
  Line &l = contents_target[hart].caches[cache][set][way];
  l.addr = addr;
  l.state = state;
  l.victim = victim;
  memcpy(l.data, data, sizeof l.data);
}

void contents_l2_line(int set, int way, unsigned char valid, unsigned char dirty,
                      unsigned char ahead, unsigned char victim, long long addr) {
  SharedLine &l = shared_target->lines[set][way];
  l.addr = addr;
  l.valid = valid;
  l.dirty = dirty;
  l.ahead = ahead;
  l.victim = victim;
}

void contents_translation(int hart, int tlb, int index, unsigned char valid, unsigned char g,
                          int level, int may, int asid, long long va, long long pa) {
  Contents &c = contents_target[hart];
  Translation &t = tlb == 2 ? c.l2_tlb[index] : c.tlbs[tlb][index];
  t.va = va;
  t.pa = pa;
  t.asid = asid;
  t.valid = valid;
  t.global = g;
  t.level = level;
  t.may = may;
}

void contents_branch(int hart, int index, unsigned char valid, int flow, int addr,
                     long long target) {
  Branch &b = contents_target[hart].branches[index];
  b.target = target;
  b.addr = addr;
  b.valid = valid;
  b.flow = flow;
}

void contents_counters(int hart, int index, int counters) {
  for (int i = 0; i < 16; i++)
    contents_target[hart].counters[index + i] = static_cast<uint32_t>(counters) >> 2 * i & 3;
}

void contents_past(int hart, int history, int return_top, const long long *returns) {
  Contents &c = contents_target[hart];
  c.history = history;
  c.return_top = return_top;
  memcpy(c.returns, returns, sizeof c.returns);
}

void lines_event(int kind, int hart, int from, int to, int extra, long long addr, int by,
                 long long pc, int insn, int fetched) {
  LineEvent e = {};
  e.kind = kind;
  e.hart = hart;
  e.from = from;
  e.to = to;
  e.extra = extra;
  e.by = by;
  e.insn = insn;
  e.fetched = fetched;
  e.addr = addr;
  e.pc = pc;
  lines_target->push_back(e);
}

// cycles.sv calls this. The probe has the same reasons, stage by stage.
void cycles_tick(int, long long, int, int, long long) {}
}
