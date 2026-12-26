// A C interface to the Verilated tb_top.sv, for src/rtl/model.rs. The structs must
// match the ones there. This is compiled once for each number of HARTS, and the
// functions have that number in their names.
#include <algorithm>
#include <cstdint>
#include <memory>
#include <vector>

#include HEADER
#include "verilated.h"
#if VM_TRACE
#include "verilated_vcd_c.h"
#endif
#if PROBE
#include "probe.h"
#include "verilated_save.h"
#endif

// Verilator's runtime asks for this when it is not driven by SystemC. Weak, since
// every copy of this file has it.
__attribute__((weak)) double sc_time_stamp() { return 0; }

#define JOIN2(a, b, c) a##b##_##c
#define JOIN(a, b, c) JOIN2(a, b, c)
#define NAME(name) JOIN(dut, HARTS, name)

namespace {

struct HartInputs {
  uint8_t fence_i, imem_req_valid, imem_req_ready, imem_resp_valid, imem_resp_err;
  uint8_t dmem_req_valid, dmem_req_we, dmem_req_op, dmem_req_be, dmem_req_ready;
  uint8_t dmem_resp_valid, dmem_resp_err, irq_msi, irq_mti, irq_mei, irq_sei;
  uint64_t imem_req_addr, imem_resp_rdata, dmem_req_addr, dmem_req_wdata;
  uint64_t dmem_resp_rdata;
};

struct HartOutputs {
  uint8_t fence_i, imem_req_valid, imem_req_ready, imem_resp_valid, imem_resp_err;
  uint8_t dmem_req_valid, dmem_req_ready, dmem_req_we, dmem_req_op, dmem_req_be;
  uint8_t dmem_resp_valid, dmem_resp_err, dmem_resp_sc_fail, dmem_resp_walk;
  uint8_t dmem_resp_tag, sleeping, retire_valid;
  uint8_t retire_priv, retire_next_priv, retire_trap, retire_trap_irq;
  uint8_t retire_trap_cause, retire_rd_we, retire_rd, retire_store, retire_store_len;
  uint8_t retire_irq_lines, retire_frd_we;
  uint32_t retire_insn;
  uint64_t imem_req_addr, imem_resp_rdata, dmem_req_addr, dmem_req_wdata;
  uint64_t dmem_resp_rdata, retire_pc, retire_next_pc, retire_trap_tval;
  uint64_t retire_rd_data, retire_store_addr, retire_store_data, retire_mtime;
  uint64_t retire_frd_data;
};

struct SystemInputs {
  uint8_t mem_req_ready, mem_rvalid, mem_rerr, mem_wready, io_req_ready;
  uint8_t io_resp_valid, io_resp_err;
  uint64_t mem_rdata, io_resp_rdata, mtime;
};

struct SystemOutputs {
  uint8_t mem_req_valid, mem_wvalid, io_req_valid, io_req_fetch;
  uint8_t io_req_we, io_req_be, idle;
  uint64_t mem_req_addr, mem_waddr, mem_wdata, io_req_addr, io_req_wdata;
};

#if PROBE
// Verilator can only save a model to a file. These two keep it in memory.
class Save final : public VerilatedSerialize {
  std::vector<uint8_t> &to;

 public:
  explicit Save(std::vector<uint8_t> &to) : to(to) { m_isOpen = true; }
  ~Save() override { flush_all(); }
  void flush() override { flush_all(); }

 private:
  void flush_all() {
    to.insert(to.end(), m_bufp, m_cp);
    m_cp = m_bufp;
  }
};

class Restore final : public VerilatedDeserialize {
  const uint8_t *from, *end;

 public:
  Restore(const uint8_t *from, size_t size) : from(from), end(from + size) {
    m_isOpen = true;
    m_endp = m_bufp;
  }

 private:
  void fill() override {
    m_endp = std::copy(m_cp, m_endp, m_bufp);
    m_cp = m_bufp;
    uint8_t *full = m_bufp + bufferSize();
    size_t size = std::min(full - m_endp, end - from);
    m_endp = std::copy(from, from + size, m_endp);
    from += size;
    // After the last byte it must still look full, or this is called for every value.
    m_endp = std::fill_n(m_endp, full - m_endp, 0);
  }
};
#endif

struct Dut {
  VerilatedContext context;
  std::unique_ptr<MODEL> top;
#if VM_TRACE
  std::unique_ptr<VerilatedVcdC> vcd;
#endif
#if PROBE
  Probe probes[HARTS] = {};
  Contents contents[HARTS] = {};
  SharedContents shared = {};
  std::vector<LineEvent> lines;
  std::vector<uint8_t> saved;
#endif

  void eval(bool clk) {
#if PROBE
    probe_target = probes;
    lines_target = &lines;
#endif
    top->clk = clk;
    top->eval();
#if VM_TRACE
    if (vcd) vcd->dump(context.time());
#endif
    context.timeInc(1);
  }
};

}  // namespace

extern "C" {

void *NAME(new)(const char *vcd_path, uint64_t reset_pc, uint32_t mode, bool zimt) {
  auto *dut = new Dut;
  dut->context.traceEverOn(vcd_path != nullptr);
  dut->top = std::make_unique<MODEL>(&dut->context);
#if VM_TRACE
  if (vcd_path) {
    dut->vcd = std::make_unique<VerilatedVcdC>();
    dut->top->trace(dut->vcd.get(), 99);
    dut->vcd->open(vcd_path);
  }
#endif
  dut->top->rst = 1;
  dut->top->reset_pc = reset_pc;
  dut->top->hart_mode = mode;
  dut->top->zimt = zimt;
  for (int i = 0; i < 2; i++) {
    dut->eval(false);
    dut->eval(true);
  }
  dut->eval(false);
  dut->top->rst = 0;
  return dut;
}

void NAME(free)(void *handle) {
  auto *dut = static_cast<Dut *>(handle);
#if VM_TRACE
  if (dut->vcd) dut->vcd->close();
#endif
  dut->top->final();
  delete dut;
}

// Applies the inputs and runs one clock cycle. The buses are as they are in that
// cycle, which may depend on the inputs; the rest is what the registers show
// after it.
void NAME(cycle)(void *handle, const SystemInputs *in, const HartInputs *harts_in,
                 SystemOutputs *out, HartOutputs *harts_out) {
  auto *dut = static_cast<Dut *>(handle);
  MODEL &t = *dut->top;
#if PROBE
  dut->lines.clear();
#endif
  t.mem_req_ready = in->mem_req_ready;
  t.mem_rvalid = in->mem_rvalid;
  t.mem_rerr = in->mem_rerr;
  t.mem_wready = in->mem_wready;
  t.io_req_ready = in->io_req_ready;
  t.io_resp_valid = in->io_resp_valid;
  t.io_resp_err = in->io_resp_err;
  t.mem_rdata = in->mem_rdata;
  t.io_resp_rdata = in->io_resp_rdata;
  t.mtime = in->mtime;
  for (int h = 0; h < HARTS; h++) {
    const HartInputs &i = harts_in[h];
    t.tb_fence_i[h] = i.fence_i;
    t.tb_imem_req_valid[h] = i.imem_req_valid;
    t.tb_imem_req_ready[h] = i.imem_req_ready;
    t.tb_imem_resp_valid[h] = i.imem_resp_valid;
    t.tb_imem_resp_err[h] = i.imem_resp_err;
    t.tb_dmem_req_valid[h] = i.dmem_req_valid;
    t.tb_dmem_req_we[h] = i.dmem_req_we;
    t.tb_dmem_req_op[h] = i.dmem_req_op;
    t.tb_dmem_req_be[h] = i.dmem_req_be;
    t.tb_dmem_req_ready[h] = i.dmem_req_ready;
    t.tb_dmem_resp_valid[h] = i.dmem_resp_valid;
    t.tb_dmem_resp_err[h] = i.dmem_resp_err;
    t.irq_msi[h] = i.irq_msi;
    t.irq_mti[h] = i.irq_mti;
    t.irq_mei[h] = i.irq_mei;
    t.irq_sei[h] = i.irq_sei;
    t.tb_imem_req_addr[h] = i.imem_req_addr;
    t.tb_imem_resp_rdata[h] = i.imem_resp_rdata;
    t.tb_dmem_req_addr[h] = i.dmem_req_addr;
    t.tb_dmem_req_wdata[h] = i.dmem_req_wdata;
    t.tb_dmem_resp_rdata[h] = i.dmem_resp_rdata;
  }
  dut->eval(false);
  out->mem_req_valid = t.mem_req_valid;
  out->mem_wvalid = t.mem_wvalid;
  out->io_req_valid = t.io_req_valid;
  out->io_req_fetch = t.io_req_fetch;
  out->io_req_we = t.io_req_we;
  out->io_req_be = t.io_req_be;
  out->mem_req_addr = t.mem_req_addr;
  out->mem_waddr = t.mem_waddr;
  out->mem_wdata = t.mem_wdata;
  out->io_req_addr = t.io_req_addr;
  out->io_req_wdata = t.io_req_wdata;
  for (int h = 0; h < HARTS; h++) {
    HartOutputs &o = harts_out[h];
    o.fence_i = t.fence_i[h];
    o.imem_req_valid = t.imem_req_valid[h];
    o.imem_req_ready = t.imem_req_ready[h];
    o.imem_resp_valid = t.imem_resp_valid[h];
    o.imem_resp_err = t.imem_resp_err[h];
    o.dmem_req_valid = t.dmem_req_valid[h];
    o.dmem_req_ready = t.dmem_req_ready[h];
    o.dmem_req_we = t.dmem_req_we[h];
    o.dmem_req_op = t.dmem_req_op[h];
    o.dmem_req_be = t.dmem_req_be[h];
    o.dmem_resp_valid = t.dmem_resp_valid[h];
    o.dmem_resp_err = t.dmem_resp_err[h];
    o.dmem_resp_sc_fail = t.dmem_resp_sc_fail[h];
    o.dmem_resp_walk = t.dmem_resp_walk[h];
    o.dmem_resp_tag = t.dmem_resp_tag[h];
    o.imem_req_addr = t.imem_req_addr[h];
    o.imem_resp_rdata = t.imem_resp_rdata[h];
    o.dmem_req_addr = t.dmem_req_addr[h];
    o.dmem_req_wdata = t.dmem_req_wdata[h];
    o.dmem_resp_rdata = t.dmem_resp_rdata[h];
  }
  dut->eval(true);
  out->idle = t.idle;
  for (int h = 0; h < HARTS; h++) {
    HartOutputs &o = harts_out[h];
    o.sleeping = t.sleeping[h];
    o.retire_valid = t.retire_valid[h];
    o.retire_priv = t.retire_priv[h];
    o.retire_next_priv = t.retire_next_priv[h];
    o.retire_trap = t.retire_trap[h];
    o.retire_trap_irq = t.retire_trap_irq[h];
    o.retire_trap_cause = t.retire_trap_cause[h];
    o.retire_rd_we = t.retire_rd_we[h];
    o.retire_rd = t.retire_rd[h];
    o.retire_store = t.retire_store[h];
    o.retire_store_len = t.retire_store_len[h];
    o.retire_irq_lines = t.retire_irq_lines[h];
    o.retire_insn = t.retire_insn[h];
    o.retire_pc = t.retire_pc[h];
    o.retire_next_pc = t.retire_next_pc[h];
    o.retire_trap_tval = t.retire_trap_tval[h];
    o.retire_rd_data = t.retire_rd_data[h];
    o.retire_store_addr = t.retire_store_addr[h];
    o.retire_store_data = t.retire_store_data[h];
    o.retire_mtime = t.retire_mtime[h];
    o.retire_frd_we = t.retire_frd_we[h];
    o.retire_frd_data = t.retire_frd_data[h];
  }
}

// Reads the CSR at `index` in the list in tb_top.sv. Returns its address, or 0
// past the end of the list.
uint32_t NAME(csr)(void *handle, uint32_t hart, uint32_t index, uint64_t *value) {
  MODEL &t = *static_cast<Dut *>(handle)->top;
  t.csr_index = index;
  t.eval();
  *value = t.csr_value[hart];
  return t.csr_addr[hart];
}

// Reads doubleword `index` (address bits 11:3) of all ways of all data caches.
void NAME(caches)(void *handle, uint32_t index, uint8_t *states, uint32_t *tags, uint64_t *data) {
  MODEL &t = *static_cast<Dut *>(handle)->top;
  t.cache_index = index;
  t.eval();
  for (int i = 0; i < HARTS * 4; i++) {
    states[i] = t.cache_state[i];
    tags[i] = t.cache_tag[i];
    data[i] = t.cache_data[i];
  }
}

// Looks a doubleword up in the shared cache. Returns 0 if it is not there, 1 if it is
// the same as memory, and 2 if it is newer.
uint32_t NAME(l2)(void *handle, uint64_t addr, uint64_t *data) {
  MODEL &t = *static_cast<Dut *>(handle)->top;
  t.l2_addr = addr >> 3 & 0xfffffff;
  t.eval();
  *data = t.l2_data;
  return t.l2_present ? 1 + t.l2_dirty : 0;
}

#if PROBE
// The pipeline of a hart as it was in the last cycle.
const Probe *NAME(probe)(void *handle, uint32_t hart) {
  return &static_cast<Dut *>(handle)->probes[hart];
}

// What happened to lines in the last cycle. Valid until the next.
const LineEvent *NAME(lines)(void *handle, size_t *count) {
  const auto &lines = static_cast<Dut *>(handle)->lines;
  *count = lines.size();
  return lines.data();
}

// What the caches and predictors hold after the last cycle, of each hart and of the shared
// cache. Later calls write to the same memory.
const Contents *NAME(contents)(void *handle, const SharedContents **shared) {
  auto *dut = static_cast<Dut *>(handle);
  contents_target = dut->contents;
  shared_target = &dut->shared;
  for (bool show : {true, false}) {
    dut->top->probe_show = show;
    dut->top->eval();
  }
  *shared = &dut->shared;
  return dut->contents;
}

// All that the model holds, and what the probe said last. Valid until the next call.
const uint8_t *NAME(save)(void *handle, size_t *size) {
  auto *dut = static_cast<Dut *>(handle);
  dut->saved.clear();
  {
    Save save(dut->saved);
    save << *dut->top;
    save.write(dut->probes, sizeof dut->probes);
  }
  *size = dut->saved.size();
  return dut->saved.data();
}

void NAME(restore)(void *handle, const uint8_t *saved, size_t size) {
  auto *dut = static_cast<Dut *>(handle);
  Restore restore(saved, size);
  restore >> *dut->top;
  restore.read(dut->probes, sizeof dut->probes);
}
#endif
}
