#pragma once

// Lockstep co-simulation against Spike (riscv-isa-sim, linked as libriscv):
// the hart under test runs a step and hands over its Commit, Spike runs the
// same step, and the two are compared -- pc, privilege, every x and f
// register, the CSRs either side touched plus the trap CSRs, and the stores
// -- stopping at the first difference.
//
// Spike cannot know what the platform's devices did, so the commit carries
// it and Spike is fed it rather than modelling devices of its own: its mip
// lines and time are set from the commit before each step, a device read
// gets the value the hart got, and a device write is checked against the
// hart's. A read of a cycle or hpm counter, which counts things Spike does
// not (idle steps, events), takes the hart's value. Everything else Spike
// works out for itself.
//
// Built only when Spike is installed (make cosim); nothing here includes a
// Spike header, so front ends need not either.

#include "commit.h"

#include <memory>
#include <optional>
#include <string>

// The hart's extensions as Spike names them. Zicclsm gives misaligned loads
// and stores in hardware, as the hart (and sail.json) does; Ziccid makes a
// store visible to the fetches after it, and Za64rs a 64-byte reservation
// set, both of which the hart has as a matter of course. B puts misa.B in
// Spike's misa, as in the hart's; RVA23's other named features (Ziccif,
// Ziccrse, Ziccamoa, Ssccptr, Sstvecd, Sstvala, Sscounterenw, Ssu64xl) change
// nothing in Spike and are named so its ISA reads as the hart's does.
constexpr const char *COSIM_DEFAULT_ISA =
    "rv64imafdcbvh_zicsr_zifencei_zicntr_zihpm_zicond_zicbom_zicbop_zicboz_zic64b"
    "_zimop_zcmop_zihintntl_zihintpause_zawrs_zfa_zfhmin_zba_zbb_zbs_zcb_zvbb_zvkb_zvfhmin_zvkt"
    "_ziccif_ziccrse_ziccamoa_zicclsm_ziccid_za64rs"
    "_svinval_svpbmt_svnapot_svade_sstc_sscofpmf_smstateen_ssnpm_supm"
    "_ssccptr_sstvecd_sstvala_sscounterenw_ssu64xl"
    "_sha_shcounterenw_shgatpa_shtvala_shvsatpa_shvstvala_shvstvecd";

class Cosim {
public:
    // `log`, if given, gets Spike's own commit log, for a side-by-side.
    // `priv` is the privilege modes Spike has: the hart's "MSU", or fewer for
    // an RTL core that has not reached S-mode yet.
    explicit Cosim(const std::string &isa = COSIM_DEFAULT_ISA,
                   const std::string &log = "", const std::string &priv = "MSU");
    ~Cosim();

    // Makes [paddr, paddr + len) RAM in the reference and fills it. Anything
    // never given here is a device window, whose accesses come from commits.
    void addMemory(u64 paddr, const u8 *data, u64 len);
    // A write the testbench makes behind the hart's back (an HTIF
    // acknowledgement), which the reference has to see too.
    void writeMemory(u64 paddr, const u8 *data, u64 len);
    // Every RAM region of the interpreter's Memory, as it stands.
    void addHartMemory(const Memory &memory);
    // Starts the reference where the hart starts: pc, x and f registers,
    // M-mode, and every CSR both have set to the hart's value where it can
    // be. Reset values are largely the implementation's to choose (FS,
    // stimecmp), so that is no comparison. Returns what still differs.
    std::string start(ArchState &dut);

    // Checks every CSR both sides have, reporting each that differs, and
    // with `oneSided` those only one side has. Counters are skipped.
    std::string compareCsrs(ArchState &dut, bool oneSided = false);

    // Runs the reference through the step `commit` describes and compares.
    // Returns a report of the first difference, or nothing when they agree.
    std::optional<std::string> step(const Commit &commit, ArchState &dut);

    u64 steps() const;
    // Steps after which Spike was brought to the hart's state because the
    // two may legitimately part there (see resyncable in cosim.cpp).
    u64 resyncs() const;

private:
    struct Impl;
    std::unique_ptr<Impl> impl;
};
