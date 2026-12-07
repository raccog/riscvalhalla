#pragma once

// A thin wrapper over one Spike hart (libriscv), with nothing in its
// interface from Spike's headers or from ours: Spike's encoding.h defines
// macros, and mmu.h constants, under the same names rv64gc.h uses, so the
// two cannot share a translation unit. Cosim (src/cosim.h) is the only user.

#include <cstdint>
#include <memory>
#include <optional>
#include <string>
#include <tuple>
#include <utility>
#include <vector>

class SpikeRef {
public:
    struct Io {
        uint64_t paddr, len, data;
        bool store, ok;
    };

    // `priv` is Spike's privilege-mode string: "MSU" for the hart, "MU" or
    // "M" for an RTL core that has not reached S-mode yet.
    SpikeRef(const std::string &isa, const std::string &logPath, unsigned cacheBlock,
             const std::string &priv = "MSU");
    ~SpikeRef();

    void addRam(uint64_t base, uint64_t len);
    void writeMemory(uint64_t paddr, const uint8_t *data, uint64_t len);

    uint64_t pc() const;
    void setPc(uint64_t pc);
    unsigned priv() const;
    bool virt() const;      // H's V bit
    void setPriv(unsigned priv, bool virt = false);
    uint64_t x(unsigned reg) const;
    void setX(unsigned reg, uint64_t value);
    uint64_t f(unsigned reg) const;     // the low 64 bits (FLEN is 64)
    void setF(unsigned reg, uint64_t value);
    // A vector register's VLEN bits, element 0's byte first.
    void v(unsigned reg, uint8_t *out) const;
    void setV(unsigned reg, const uint8_t *in);
    // vl and vtype, which no CSR write can set: as a vsetvl would.
    void setVlVtype(uint64_t vl, uint64_t vtype);
    // An unchecked write, as Spike's own CSR instructions make it once
    // they have passed their permission checks. False if Spike lacks it.
    bool setCsr(unsigned addr, uint64_t value);
    std::optional<uint64_t> csr(unsigned addr) const;
    // Takes a CSR out of Spike's map, after which an access to it is
    // illegal, as on a hart without it.
    void removeCsr(unsigned addr);
    std::vector<unsigned> csrs() const;

    // One step with the device-driven mip bits in `irqMask` set to `irq`,
    // time at `time`, and device accesses answered from `io` in order.
    void step(uint64_t irqMask, uint64_t irq, uint64_t time, const std::vector<Io> &io);
    // After a step: how many of `io` it used, and the first way it went
    // against them, if it did.
    size_t ioUsed() const;
    const std::string &ioError() const;

    // What the step wrote, from Spike's commit log.
    std::vector<std::pair<unsigned, uint64_t>> xWrites() const;
    std::vector<std::pair<unsigned, uint64_t>> fWrites() const;
    std::vector<std::pair<unsigned, uint64_t>> csrWrites() const;
    std::vector<std::tuple<uint64_t, uint64_t, unsigned>> stores() const;  // vaddr, data, len

    std::string disassemble(uint32_t insn) const;
    static std::string csrName(unsigned addr);

private:
    struct Impl;
    std::unique_ptr<Impl> impl;
};
