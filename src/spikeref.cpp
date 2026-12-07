#include "spikeref.h"

#include <riscv/disasm.h>
#include <riscv/mmu.h>
#include <riscv/processor.h>
#include <riscv/simif.h>

#include <cinttypes>
#include <cstdio>
#include <cstring>
#include <iostream>
#include <unordered_map>

namespace {

constexpr uint64_t PAGE = 4096;

std::string hex(uint64_t value) {
    char buf[24];
    std::snprintf(buf, sizeof buf, "0x%016" PRIx64, value);
    return buf;
}

}  // namespace

struct SpikeRef::Impl : simif_t {
    cfg_t cfg;
    std::string isa;
    std::string priv;
    std::map<size_t, processor_t *> harts;
    std::unique_ptr<processor_t> proc;
    FILE *log = nullptr;

    std::vector<std::pair<uint64_t, uint64_t>> ram;  // [base, end)
    std::unordered_map<uint64_t, std::unique_ptr<uint8_t[]>> pages;

    const std::vector<Io> *io = nullptr;
    size_t ioNext = 0;
    std::string ioError;

    bool isRam(uint64_t paddr) const {
        for (const auto &[base, end] : ram)
            if (paddr >= base && paddr < end) return true;
        return false;
    }
    uint8_t *page(uint64_t paddr) {
        auto &p = pages[paddr / PAGE];
        if (!p) p = std::make_unique<uint8_t[]>(PAGE);
        return p.get();
    }

    char *addr_to_mem(reg_t paddr) override {
        if (!isRam(paddr)) return nullptr;
        return reinterpret_cast<char *>(page(paddr) + paddr % PAGE);
    }
    // A device window is not executable, on the hart as here.
    bool mmio_fetch(reg_t, size_t, uint8_t *) override { return false; }

    const Io *expect(reg_t paddr, size_t len, bool store) {
        const char *what = store ? "write" : "read";
        // Nothing left that the hart did: an address with no device behind
        // it, which faults on both (and if the hart did not fault, the
        // comparison says so).
        if (!io || ioNext >= io->size()) return nullptr;
        const Io &a = (*io)[ioNext++];
        if (a.paddr != paddr || a.len != len || a.store != store) {
            if (ioError.empty())
                ioError = std::string("device accesses differ: hart ") + (a.store ? "write" : "read")
                        + " of " + std::to_string(a.len) + " at " + hex(a.paddr) + ", reference "
                        + what + " of " + std::to_string(len) + " at " + hex(paddr);
            return nullptr;
        }
        return &a;
    }
    bool mmio_load(reg_t paddr, size_t len, uint8_t *bytes) override {
        const Io *a = expect(paddr, len, false);
        if (!a) return false;
        std::memcpy(bytes, &a->data, std::min<size_t>(len, 8));
        return a->ok;
    }
    bool mmio_store(reg_t paddr, size_t len, const uint8_t *bytes) override {
        const Io *a = expect(paddr, len, true);
        if (!a) return false;
        uint64_t value = 0;
        std::memcpy(&value, bytes, std::min<size_t>(len, 8));
        if (value != a->data && ioError.empty())
            ioError = "device write at " + hex(paddr) + ": hart wrote " + hex(a->data)
                    + ", reference " + hex(value);
        return a->ok;
    }
    void proc_reset(unsigned) override {}
    const cfg_t &get_cfg() const override { return cfg; }
    const std::map<size_t, processor_t *> &get_harts() const override { return harts; }
    const char *get_symbol(uint64_t) override { return nullptr; }
};

SpikeRef::SpikeRef(const std::string &isa, const std::string &logPath, unsigned cacheBlock,
                   const std::string &priv)
    : impl(std::make_unique<Impl>()) {
    Impl &m = *impl;
    m.isa = isa;
    m.priv = priv;
    m.cfg.isa = m.isa.c_str();
    m.cfg.priv = m.priv.c_str();
    m.cfg.pmpregions = 16;
    m.cfg.pmpgranularity = 4;
    m.cfg.cache_blocksz = cacheBlock;
    m.cfg.trigger_count = 0;
    // The commit log is how Spike says what a step wrote, so it is always
    // on, and has to be written somewhere.
    m.log = std::fopen(logPath.empty() ? "/dev/null" : logPath.c_str(), "w");
    if (!m.log) throw std::runtime_error("cannot open " + logPath);
    m.proc = std::make_unique<processor_t>(m.cfg.isa, m.cfg.priv, &m.cfg, &m, 0, false,
                                           m.log, std::cerr);
    m.harts[0] = m.proc.get();
    // Sv39 and Bare only, with the hart's 16 ASID bits, and with H the
    // hart's 14 VMID bits.
    m.proc->set_max_vaddr_bits(39);
    m.proc->set_impl(IMPL_MMU_VMID, true);
    m.proc->reset();
    m.proc->enable_log_commits();
}

SpikeRef::~SpikeRef() {
    impl->proc.reset();
    if (impl->log) std::fclose(impl->log);
}

void SpikeRef::addRam(uint64_t base, uint64_t len) { impl->ram.push_back({base, base + len}); }

void SpikeRef::writeMemory(uint64_t paddr, const uint8_t *data, uint64_t len) {
    for (uint64_t i = 0; i < len;) {
        const uint64_t at = paddr + i;
        const uint64_t n = std::min(len - i, PAGE - at % PAGE);
        std::memcpy(impl->page(at) + at % PAGE, data + i, n);
        i += n;
    }
    impl->proc->get_mmu()->flush_icache();
}

uint64_t SpikeRef::pc() const { return impl->proc->get_state()->pc; }
void SpikeRef::setPc(uint64_t pc) { impl->proc->get_state()->pc = pc; }
unsigned SpikeRef::priv() const { return impl->proc->get_state()->prv; }
bool SpikeRef::virt() const { return impl->proc->get_state()->v; }

namespace {
// CSRs are read and written as M-mode sees them, where in V = 1 the
// supervisor CSRs would reach their VS-mode stand-ins instead.
struct MView {
    state_t &s;
    bool v;
    explicit MView(state_t &s) : s(s), v(s.v) { s.v = false; }
    ~MView() { s.v = v; }
};
}  // namespace
uint64_t SpikeRef::x(unsigned reg) const { return impl->proc->get_state()->XPR[reg]; }
void SpikeRef::setX(unsigned reg, uint64_t value) { impl->proc->get_state()->XPR.write(reg, value); }
uint64_t SpikeRef::f(unsigned reg) const { return impl->proc->get_state()->FPR[reg].v[0]; }

void SpikeRef::setF(unsigned reg, uint64_t value) {
    impl->proc->get_state()->FPR.write(reg, freg_t{{value, ~uint64_t(0)}});
}

void SpikeRef::v(unsigned reg, uint8_t *out) const {
    const auto &vu = impl->proc->VU;
    std::memcpy(out, static_cast<const uint8_t *>(vu.reg_file) + reg * vu.vlenb, vu.vlenb);
}

void SpikeRef::setV(unsigned reg, const uint8_t *in) {
    auto &vu = impl->proc->VU;
    std::memcpy(static_cast<uint8_t *>(vu.reg_file) + reg * vu.vlenb, in, vu.vlenb);
}

void SpikeRef::setVlVtype(uint64_t vl, uint64_t vtype) {
    // A nonzero rd and rs1 take reqVL as the AVL and skip the x0,x0 check.
    impl->proc->VU.set_vl(1, 1, vl, vtype);
}

bool SpikeRef::setCsr(unsigned addr, uint64_t value) {
    auto &map = impl->proc->get_state()->csrmap;
    auto it = map.find(addr);
    if (it == map.end()) return false;
    {
        MView view(*impl->proc->get_state());
        it->second->write(value);
    }
    // A counter written by an instruction skips that instruction's
    // increment; written from outside, there is no instruction, so the
    // flag that would skip the next one's is cleared.
    state_t &s = *impl->proc->get_state();
    if (addr == CSR_MINSTRET) s.minstret->bump(0);
    if (addr == CSR_MCYCLE) s.mcycle->bump(0);
    return true;
}

void SpikeRef::setPriv(unsigned priv, bool virt) {
    impl->proc->get_state()->prv = priv;
    impl->proc->get_state()->v = virt;
    impl->proc->get_mmu()->flush_tlb();
}

void SpikeRef::removeCsr(unsigned addr) { impl->proc->get_state()->csrmap.erase(addr); }

std::optional<uint64_t> SpikeRef::csr(unsigned addr) const {
    auto &map = impl->proc->get_state()->csrmap;
    auto it = map.find(addr);
    if (it == map.end()) return std::nullopt;
    MView view(*impl->proc->get_state());
    return it->second->read();
}

std::vector<unsigned> SpikeRef::csrs() const {
    std::vector<unsigned> out;
    for (const auto &[addr, csr] : impl->proc->get_state()->csrmap) out.push_back(addr);
    return out;
}

void SpikeRef::step(uint64_t irqMask, uint64_t irq, uint64_t time, const std::vector<Io> &io) {
    Impl &m = *impl;
    state_t &s = *m.proc->get_state();
    // SEIP here is the controller's line: Spike keeps the software bit apart
    // (in mvip) and ORs the two on a read, as the hart does.
    s.mip->backdoor_write_with_mask(irqMask, irq);
    // With Sstc on, this also works out STIP from stimecmp.
    s.time->sync(time);
    m.io = &io;
    m.ioNext = 0;
    m.ioError.clear();
    // An interrupt is taken without an instruction, which is what would
    // otherwise clear these.
    s.log_reg_write.clear();
    s.log_mem_read.clear();
    s.log_mem_write.clear();
    m.proc->step(1);
    m.io = nullptr;
}

size_t SpikeRef::ioUsed() const { return impl->ioNext; }
const std::string &SpikeRef::ioError() const { return impl->ioError; }

namespace {
std::vector<std::pair<unsigned, uint64_t>> logged(const state_t &s, unsigned type) {
    std::vector<std::pair<unsigned, uint64_t>> out;
    for (const auto &[key, value] : s.log_reg_write)
        if ((key & 0xf) == type) out.push_back({static_cast<unsigned>(key >> 4), value.v[0]});
    return out;
}
}  // namespace

std::vector<std::pair<unsigned, uint64_t>> SpikeRef::xWrites() const {
    auto out = logged(*impl->proc->get_state(), 0);
    std::erase_if(out, [](const auto &w) { return w.first == 0; });
    return out;
}
std::vector<std::pair<unsigned, uint64_t>> SpikeRef::fWrites() const {
    return logged(*impl->proc->get_state(), 1);
}
std::vector<std::pair<unsigned, uint64_t>> SpikeRef::csrWrites() const {
    return logged(*impl->proc->get_state(), 4);
}

std::vector<std::tuple<uint64_t, uint64_t, unsigned>> SpikeRef::stores() const {
    std::vector<std::tuple<uint64_t, uint64_t, unsigned>> out;
    for (const auto &[addr, value, size] : impl->proc->get_state()->log_mem_write)
        out.push_back({addr, value, size});
    return out;
}

std::string SpikeRef::disassemble(uint32_t insn) const {
    return impl->proc->get_disassembler()->disassemble(insn_t(insn));
}

std::string SpikeRef::csrName(unsigned addr) {
    const char *name = csr_name(static_cast<int>(addr));
    return name ? name : "csr" + std::to_string(addr);
}
