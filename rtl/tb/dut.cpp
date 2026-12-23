// A C interface to the Verilated core, for src/rtl.rs. The structs must match
// the ones there.
#include <cstdint>
#include <memory>

#include "Vtb_top.h"
#include "verilated.h"
#if VM_TRACE
#include "verilated_vcd_c.h"
#endif

// Verilator's runtime asks for this when it is not driven by SystemC.
double sc_time_stamp() { return 0; }

struct DutInputs {
  uint8_t imem_req_ready, imem_resp_valid, imem_resp_err;
  uint8_t dmem_req_ready, dmem_resp_valid, dmem_resp_err;
  uint8_t irq_msi, irq_mti, irq_mei, irq_sei;
  uint64_t imem_resp_rdata, dmem_resp_rdata, mtime;
};

struct DutOutputs {
  uint8_t imem_req_valid;
  uint8_t dmem_req_valid, dmem_req_we, dmem_req_be;
  uint8_t sleeping;
  uint8_t retire_valid, retire_priv, retire_next_priv;
  uint8_t retire_trap, retire_trap_irq, retire_trap_cause;
  uint8_t retire_rd_we, retire_rd;
  uint8_t retire_store, retire_store_len;
  uint8_t retire_irq_lines;
  uint32_t retire_insn;
  uint64_t imem_req_addr, dmem_req_addr, dmem_req_wdata;
  uint64_t retire_pc, retire_next_pc, retire_trap_tval, retire_rd_data;
  uint64_t retire_store_addr, retire_store_data, retire_mtime;
};

struct Dut {
  VerilatedContext context;
  std::unique_ptr<Vtb_top> top;
#if VM_TRACE
  std::unique_ptr<VerilatedVcdC> vcd;
#endif

  void eval(bool clk) {
    top->clk = clk;
    top->eval();
#if VM_TRACE
    if (vcd) vcd->dump(context.time());
#endif
    context.timeInc(1);
  }
};

extern "C" {

Dut *dut_new(const char *vcd_path, uint64_t reset_pc) {
  auto *dut = new Dut;
  dut->context.traceEverOn(vcd_path != nullptr);
  dut->top = std::make_unique<Vtb_top>(&dut->context);
#if VM_TRACE
  if (vcd_path) {
    dut->vcd = std::make_unique<VerilatedVcdC>();
    dut->top->trace(dut->vcd.get(), 99);
    dut->vcd->open(vcd_path);
  }
#endif
  dut->top->rst = 1;
  dut->top->reset_pc = reset_pc;
  for (int i = 0; i < 2; i++) {
    dut->eval(false);
    dut->eval(true);
  }
  dut->eval(false);
  dut->top->rst = 0;
  return dut;
}

void dut_free(Dut *dut) {
#if VM_TRACE
  if (dut->vcd) dut->vcd->close();
#endif
  dut->top->final();
  delete dut;
}

// Applies the inputs and runs one clock cycle. The requests are those the core
// makes in that cycle, which may depend on the inputs; the rest is what the
// registers show after it.
void dut_cycle(Dut *dut, const DutInputs *in, DutOutputs *out) {
  Vtb_top &t = *dut->top;
  t.imem_req_ready = in->imem_req_ready;
  t.imem_resp_valid = in->imem_resp_valid;
  t.imem_resp_err = in->imem_resp_err;
  t.imem_resp_rdata = in->imem_resp_rdata;
  t.dmem_req_ready = in->dmem_req_ready;
  t.dmem_resp_valid = in->dmem_resp_valid;
  t.dmem_resp_err = in->dmem_resp_err;
  t.dmem_resp_rdata = in->dmem_resp_rdata;
  t.irq_msi = in->irq_msi;
  t.irq_mti = in->irq_mti;
  t.irq_mei = in->irq_mei;
  t.irq_sei = in->irq_sei;
  t.mtime = in->mtime;
  dut->eval(false);
  out->imem_req_valid = t.imem_req_valid;
  out->imem_req_addr = t.imem_req_addr;
  out->dmem_req_valid = t.dmem_req_valid;
  out->dmem_req_we = t.dmem_req_we;
  out->dmem_req_be = t.dmem_req_be;
  out->dmem_req_addr = t.dmem_req_addr;
  out->dmem_req_wdata = t.dmem_req_wdata;
  dut->eval(true);
  out->sleeping = t.sleeping;
  out->retire_valid = t.retire_valid;
  out->retire_priv = t.retire_priv;
  out->retire_next_priv = t.retire_next_priv;
  out->retire_trap = t.retire_trap;
  out->retire_trap_irq = t.retire_trap_irq;
  out->retire_trap_cause = t.retire_trap_cause;
  out->retire_trap_tval = t.retire_trap_tval;
  out->retire_rd_we = t.retire_rd_we;
  out->retire_rd = t.retire_rd;
  out->retire_rd_data = t.retire_rd_data;
  out->retire_store = t.retire_store;
  out->retire_store_len = t.retire_store_len;
  out->retire_store_addr = t.retire_store_addr;
  out->retire_store_data = t.retire_store_data;
  out->retire_irq_lines = t.retire_irq_lines;
  out->retire_insn = t.retire_insn;
  out->retire_pc = t.retire_pc;
  out->retire_next_pc = t.retire_next_pc;
  out->retire_mtime = t.retire_mtime;
}

// Reads the CSR at `index` in the list in tb_top.sv. Returns its address, or 0
// past the end of the list.
uint32_t dut_csr(Dut *dut, uint32_t index, uint64_t *value) {
  dut->top->csr_index = index;
  dut->top->eval();
  *value = dut->top->csr_value;
  return dut->top->csr_addr;
}
}
