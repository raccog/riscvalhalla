// A C interface to one Spike hart (libriscv), used by spike.rs.
//
// Spike is given RAM and nothing else. A device access takes its data from a
// list that the caller provides before each step.

#include <riscv/disasm.h>
#include <riscv/mmu.h>
#include <riscv/processor.h>
#include <riscv/simif.h>

#include <algorithm>
#include <cstdio>
#include <cstring>
#include <iostream>
#include <map>
#include <memory>
#include <string>
#include <unordered_map>
#include <vector>

namespace {

constexpr uint64_t PAGE_BYTES = 4096;
constexpr unsigned REGS = 32;
constexpr unsigned VLEN_BYTES = 32;

}  // namespace

extern "C" {

// lockstep::ArchState
struct SpikeState {
    uint64_t pc;
    uint8_t privilege;
    bool virt;
    uint64_t x[REGS];
    uint64_t f[REGS];
    uint8_t v[REGS][VLEN_BYTES];
};

// spike::Access
struct SpikeAccess {
    uint64_t addr;
    uint64_t len;
    uint64_t data;
    uint8_t store;
};

}  // extern "C"

struct Spike : simif_t {
    std::string isa;
    std::string priv;
    cfg_t cfg;
    std::map<size_t, processor_t *> harts;
    FILE *log = nullptr;
    std::unique_ptr<processor_t> proc;

    std::vector<std::pair<uint64_t, uint64_t>> ram;  // [base, end)
    std::unordered_map<uint64_t, std::unique_ptr<uint8_t[]>> pages;

    const SpikeAccess *io = nullptr;
    size_t io_len = 0;
    size_t io_used = 0;
    bool io_differs = false;
    SpikeAccess io_actual{};

    uint64_t stored_stip = 0;  // what software last wrote, without Sstc

    ~Spike() override {
        proc.reset();
        if (log) std::fclose(log);
    }

    bool is_ram(uint64_t paddr) const {
        return std::any_of(ram.begin(), ram.end(), [&](const auto &r) {
            return paddr >= r.first && paddr < r.second;
        });
    }
    uint8_t *page(uint64_t paddr) {
        auto &p = pages[paddr / PAGE_BYTES];
        if (!p) p = std::make_unique<uint8_t[]>(PAGE_BYTES);
        return p.get();
    }

    char *addr_to_mem(reg_t paddr) override {
        if (!is_ram(paddr)) return nullptr;
        return reinterpret_cast<char *>(page(paddr) + paddr % PAGE_BYTES);
    }
    // Devices are not executable on the hart either.
    bool mmio_fetch(reg_t, size_t, uint8_t *) override { return false; }

    // With nothing left in the list, the hart's own access must have faulted.
    // If it did not, the comparison after the step says so.
    const SpikeAccess *replay(uint64_t paddr, size_t len, uint64_t data, bool store) {
        if (io_differs || io_used >= io_len) return nullptr;
        const SpikeAccess &a = io[io_used];
        if (a.addr != paddr || a.len != len || bool(a.store) != store ||
            (store && a.data != data)) {
            io_differs = true;
            io_actual = {paddr, len, data, store};
            return nullptr;
        }
        ++io_used;
        return &a;
    }
    bool mmio_load(reg_t paddr, size_t len, uint8_t *bytes) override {
        if (len > 8) return false;
        const SpikeAccess *a = replay(paddr, len, 0, false);
        if (a) std::memcpy(bytes, &a->data, len);
        return a != nullptr;
    }
    bool mmio_store(reg_t paddr, size_t len, const uint8_t *bytes) override {
        if (len > 8) return false;
        uint64_t data = 0;
        std::memcpy(&data, bytes, len);
        return replay(paddr, len, data, true) != nullptr;
    }

    void proc_reset(unsigned) override {}
    const cfg_t &get_cfg() const override { return cfg; }
    const std::map<size_t, processor_t *> &get_harts() const override { return harts; }
    const char *get_symbol(uint64_t) override { return nullptr; }

    bool has_vectors() const { return proc->VU.vlenb != 0; }
    state_t &state() { return *proc->get_state(); }
};

namespace {

// With V=1 the supervisor CSRs reach their VS counterparts. CSRs are read and
// written here as M-mode sees them.
struct MachineView {
    state_t &s;
    bool v;
    explicit MachineView(state_t &s) : s(s), v(s.v) { s.v = false; }
    ~MachineView() { s.v = v; }
};

constexpr unsigned LOG_CSR = 4;  // the kind in the low bits of a log_reg_write key

}  // namespace

extern "C" {

Spike *spike_new(const char *isa, const char *priv, unsigned pmp_regions, unsigned cache_block,
                 uint32_t counters) {
    auto spike = std::make_unique<Spike>();
    spike->isa = isa;
    spike->cfg.isa = spike->isa.c_str();
    spike->priv = priv;
    spike->cfg.priv = spike->priv.c_str();
    spike->cfg.pmpregions = pmp_regions;
    spike->cfg.pmpgranularity = 4;
    spike->cfg.cache_blocksz = cache_block;
    spike->cfg.trigger_count = 0;
    // The commit of a WFI comes after its wait.
    spike->cfg.wfi_as_nop = true;
    // The commit log is how Spike says what a step wrote. It is always written
    // somewhere.
    spike->log = std::fopen("/dev/null", "w");
    if (!spike->log) return nullptr;
    spike->proc = std::make_unique<processor_t>(spike->cfg.isa, spike->cfg.priv, &spike->cfg,
                                                spike.get(), 0, false, spike->log, std::cerr);
    spike->harts[0] = spike->proc.get();
    if (spike->has_vectors() && spike->proc->VU.vlenb != VLEN_BYTES) return nullptr;
    spike->proc->set_max_vaddr_bits(39);
    spike->proc->set_impl(IMPL_MMU_VMID, true);
    spike->proc->reset();
    // Spike has all 32 counters or only the first 3.
    state_t &state = spike->state();
    auto limit = [&](unsigned addr, csr_t_p &csr, reg_t mask) {
        csr = state.csrmap[addr] =
            std::make_shared<masked_csr_t>(spike->proc.get(), addr, mask, 0);
    };
    limit(CSR_MCOUNTEREN, state.mcounteren, counters);
    limit(CSR_SCOUNTEREN, state.scounteren, counters);
    limit(CSR_MCOUNTINHIBIT, state.mcountinhibit, counters & ~2u);
    spike->proc->enable_log_commits();
    return spike.release();
}

void spike_free(Spike *spike) { delete spike; }

void spike_add_ram(Spike *spike, uint64_t base, uint64_t len) {
    spike->ram.push_back({base, base + len});
}

void spike_write_memory(Spike *spike, uint64_t paddr, const uint8_t *data, uint64_t len) {
    for (uint64_t i = 0; i < len;) {
        const uint64_t at = paddr + i;
        const uint64_t n = std::min(len - i, PAGE_BYTES - at % PAGE_BYTES);
        std::memcpy(spike->page(at) + at % PAGE_BYTES, data + i, n);
        i += n;
    }
    spike->proc->get_mmu()->flush_icache();
}

void spike_read_state(Spike *spike, SpikeState *out) {
    const state_t &s = spike->state();
    out->pc = s.pc;
    out->privilege = s.prv;
    out->virt = s.v;
    for (unsigned i = 0; i < REGS; ++i) {
        out->x[i] = s.XPR[i];
        out->f[i] = s.FPR[i].v[0];
    }
    if (spike->has_vectors())
        std::memcpy(out->v, spike->proc->VU.reg_file, sizeof out->v);
    else
        std::memset(out->v, 0, sizeof out->v);
}

void spike_write_state(Spike *spike, const SpikeState *in) {
    state_t &s = spike->state();
    s.pc = in->pc;
    if (s.prv != in->privilege || s.v != in->virt) {
        s.prv = in->privilege;
        s.v = in->virt;
        spike->proc->get_mmu()->flush_tlb();
    }
    for (unsigned i = 0; i < REGS; ++i) {
        s.XPR.write(i, in->x[i]);
        s.FPR.write(i, freg_t{{in->f[i], ~uint64_t(0)}});
    }
    if (spike->has_vectors()) std::memcpy(spike->proc->VU.reg_file, in->v, sizeof in->v);
}

bool spike_csr(Spike *spike, unsigned addr, uint64_t *value) {
    state_t &s = spike->state();
    const auto it = s.csrmap.find(addr);
    if (it == s.csrmap.end()) return false;
    MachineView view(s);
    *value = it->second->read();
    return true;
}

void spike_set_csr(Spike *spike, unsigned addr, uint64_t value) {
    state_t &s = spike->state();
    const auto it = s.csrmap.find(addr);
    if (it == s.csrmap.end()) return;
    {
        MachineView view(s);
        it->second->write(value);
    }
    // An instruction that writes a counter is not counted by it. No
    // instruction wrote this one, so do not skip the next.
    if (addr == CSR_MINSTRET) s.minstret->bump(0);
    if (addr == CSR_MCYCLE) s.mcycle->bump(0);
}

// vl and vtype are read-only as CSRs, so set them as a vsetvl does. Nonzero rd
// and rs1 numbers make it take `vl` as the requested length.
void spike_set_vtype(Spike *spike, uint64_t vl, uint64_t vtype) {
    if (spike->has_vectors()) spike->proc->VU.set_vl(1, 1, vl, vtype);
}

void spike_remove_csr(Spike *spike, unsigned addr) { spike->state().csrmap.erase(addr); }

size_t spike_csrs(Spike *spike, uint16_t *out, size_t capacity) {
    size_t n = 0;
    for (const auto &entry : spike->state().csrmap)
        if (n < capacity) out[n++] = entry.first;
    return n;
}

void spike_clear_reservation(Spike *spike) {
    spike->proc->get_mmu()->yield_load_reservation();
}

// Runs one step with the `irq_mask` bits of mip set to `irq` and the time at
// `time`. `stimecmp_line` says whether that has reached stimecmp, or -1 to compare them. Returns false if a device access differed from `io`; `actual` is then
// what Spike did.
bool spike_step(Spike *spike, uint64_t irq_mask, uint64_t irq, uint64_t time, int stimecmp_line,
                const SpikeAccess *io, size_t io_len, size_t *io_used, SpikeAccess *actual) {
    state_t &s = spike->state();
    // Spike keeps the SEIP that software writes apart from the controller's,
    // which is the one set here.
    s.mip->backdoor_write_with_mask(irq_mask, irq);
    s.time->sync(time);  // also works out Sstc's STIP
    const auto set_stip = [&] {
        if (stimecmp_line >= 0 && (s.menvcfg->read() & MENVCFG_STCE))
            s.mip->backdoor_write_with_mask(MIP_STIP, stimecmp_line ? MIP_STIP : 0);
    };
    set_stip();
    const uint64_t old_envcfg = s.menvcfg->read();
    if (!(old_envcfg & MENVCFG_STCE)) spike->stored_stip = s.mip->read() & MIP_STIP;
    // Executing an instruction clears these, but taking an interrupt does not.
    s.log_reg_write.clear();
    s.log_mem_read.clear();
    s.log_mem_write.clear();

    spike->io = io;
    spike->io_len = io_len;
    spike->io_used = 0;
    spike->io_differs = false;
    spike->proc->step(1);
    // A write to stimecmp or menvcfg has worked it out again.
    set_stip();
    // Software must fence after this. Our harts do not need it to.
    const uint64_t envcfg = s.menvcfg->read();
    if ((envcfg ^ old_envcfg) & MENVCFG_PBMTE) spike->proc->get_mmu()->flush_tlb();
    // Without Sstc our harts go back to the STIP that software wrote before it, and Spike
    // keeps the last of the comparisons.
    if (old_envcfg & ~envcfg & MENVCFG_STCE)
        s.mip->backdoor_write_with_mask(MIP_STIP, spike->stored_stip);
    spike->io = nullptr;
    spike->io_len = 0;

    *io_used = spike->io_used;
    *actual = spike->io_actual;
    return !spike->io_differs;
}

size_t spike_csr_writes(Spike *spike, uint16_t *out, size_t capacity) {
    size_t n = 0;
    for (const auto &entry : spike->state().log_reg_write)
        if ((entry.first & 0xf) == LOG_CSR && n < capacity) out[n++] = entry.first >> 4;
    return n;
}

size_t spike_stores(Spike *spike, SpikeAccess *out, size_t capacity) {
    size_t n = 0;
    for (const auto &[addr, data, len] : spike->state().log_mem_write)
        if (n < capacity) out[n++] = {addr, len, data, true};
    return n;
}

size_t spike_disassemble(Spike *spike, uint32_t insn, char *out, size_t capacity) {
    const std::string text = spike->proc->get_disassembler()->disassemble(insn_t(insn));
    const size_t n = std::min(text.size(), capacity);
    std::memcpy(out, text.data(), n);
    return n;
}

}  // extern "C"
