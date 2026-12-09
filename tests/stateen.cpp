// Directed tests for Smstateen and Ssstateen: which mstateen bits hold, that
// sstateen holds none, and the access gating they apply below M. The arch
// tests (Smstateen, Ssstateen) cover the same ground against sail; this pins
// down the choices behind it -- SE1-3 writable (with H, Smstateen forbids
// them read-only zero), and nothing else in mstateen1-3 -- and the reset
// state OpenSBI relies on.

#include "rv64gc.h"

#include <cstdio>

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

static bool readTraps(Csrs &csrs, unsigned addr) {
    try {
        csrs.read(addr);
    } catch (const Exception &e) {
        return e.code == EXCEPTION_ILLEGAL_INSTR;
    }
    return false;
}

static bool writeTraps(Csrs &csrs, unsigned addr, u64 value) {
    try {
        csrs.write(addr, value);
    } catch (const Exception &e) {
        return e.code == EXCEPTION_ILLEGAL_INSTR;
    }
    return false;
}

static void writableBits() {
    Csrs csrs;
    csrs.reset();
    for (unsigned addr = MSTATEEN0; addr <= MSTATEEN3; ++addr)
        CHECK(csrs.read(addr) == 0);
    csrs.write(MSTATEEN0, ~0ull);
    CHECK(csrs.read(MSTATEEN0) == (STATEEN_SE | MSTATEEN0_ENVCFG));
    for (unsigned addr = MSTATEEN0 + 1; addr <= MSTATEEN3; ++addr) {
        csrs.write(addr, ~0ull);
        CHECK(csrs.read(addr) == STATEEN_SE);
    }
    for (unsigned addr = SSTATEEN0; addr <= SSTATEEN3; ++addr) {
        csrs.write(addr, ~0ull);
        CHECK(csrs.read(addr) == 0);
    }
    // hstateenN's SE holds only while mstateenN's is set.
    for (unsigned i = 1; i <= 3; ++i) {
        csrs.write(HSTATEEN0 + i, ~0ull);
        CHECK(csrs.read(HSTATEEN0 + i) == STATEEN_SE);
        csrs.write(MSTATEEN0 + i, 0);
        CHECK(csrs.read(HSTATEEN0 + i) == 0);
    }
    // Reset clears them again.
    csrs.reset();
    CHECK(csrs.read(MSTATEEN0) == 0);
    CHECK(csrs.read(MSTATEEN0 + 1) == 0);
}

static void mstateenIsMachineOnly() {
    Csrs csrs;
    csrs.reset();
    for (u64 priv : {PRIV_S, PRIV_U}) {
        csrs.privilege = priv;
        for (unsigned addr = MSTATEEN0; addr <= MSTATEEN3; ++addr) {
            CHECK(readTraps(csrs, addr));
            CHECK(writeTraps(csrs, addr, 0));
        }
    }
}

static void seGatesSstateen() {
    Csrs csrs;
    csrs.reset();
    // At reset SE0 is clear: S-mode cannot see sstateen0.
    csrs.privilege = PRIV_S;
    for (unsigned addr = SSTATEEN0; addr <= SSTATEEN3; ++addr) {
        CHECK(readTraps(csrs, addr));
        CHECK(writeTraps(csrs, addr, 0));
    }
    csrs.privilege = PRIV_M;
    csrs.write(MSTATEEN0, STATEEN_SE);
    csrs.privilege = PRIV_S;
    CHECK(!readTraps(csrs, SSTATEEN0));
    CHECK(!writeTraps(csrs, SSTATEEN0, ~0ull));
    CHECK(csrs.read(SSTATEEN0) == 0);
    // SE1-3 open sstateen1-3 (all read-only zero) the same way.
    for (unsigned addr = SSTATEEN0 + 1; addr <= SSTATEEN3; ++addr)
        CHECK(readTraps(csrs, addr));
    csrs.privilege = PRIV_M;
    for (unsigned addr = MSTATEEN0 + 1; addr <= MSTATEEN3; ++addr)
        csrs.write(addr, STATEEN_SE);
    csrs.privilege = PRIV_S;
    for (unsigned addr = SSTATEEN0 + 1; addr <= SSTATEEN3; ++addr) {
        CHECK(!readTraps(csrs, addr));
        CHECK(csrs.read(addr) == 0);
    }
    // U-mode is refused by privilege whatever SE0 says.
    csrs.privilege = PRIV_U;
    CHECK(readTraps(csrs, SSTATEEN0));
    // M-mode is never gated.
    csrs.privilege = PRIV_M;
    csrs.write(MSTATEEN0, 0);
    for (unsigned addr = SSTATEEN0; addr <= SSTATEEN3; ++addr)
        CHECK(!readTraps(csrs, addr));
}

static void envcfgGatesSenvcfg() {
    Csrs csrs;
    csrs.reset();
    csrs.write(SENVCFG, ENVCFG_CBZE);
    csrs.privilege = PRIV_S;
    CHECK(readTraps(csrs, SENVCFG));
    CHECK(writeTraps(csrs, SENVCFG, 0));
    csrs.privilege = PRIV_M;
    CHECK(csrs.read(SENVCFG) == ENVCFG_CBZE);
    csrs.write(MSTATEEN0, MSTATEEN0_ENVCFG);
    csrs.privilege = PRIV_S;
    CHECK(csrs.read(SENVCFG) == ENVCFG_CBZE);
    CHECK(!writeTraps(csrs, SENVCFG, ENVCFG_CBCFE));
    CHECK(csrs.read(SENVCFG) == ENVCFG_CBCFE);
    // SE0 alone does not open senvcfg, nor ENVCFG alone sstateen0.
    CHECK(readTraps(csrs, SSTATEEN0));
    csrs.privilege = PRIV_M;
    csrs.write(MSTATEEN0, STATEEN_SE);
    csrs.privilege = PRIV_S;
    CHECK(readTraps(csrs, SENVCFG));
    // The gate is on the CSR, not on what senvcfg enables: menvcfg is M's.
    csrs.privilege = PRIV_M;
    CHECK(!readTraps(csrs, MENVCFG));
}

int main() {
    writableBits();
    mstateenIsMachineOnly();
    seGatesSstateen();
    envcfgGatesSenvcfg();
    if (failures) {
        std::fprintf(stderr, "stateen: %d check(s) failed\n", failures);
        return 1;
    }
    std::printf("stateen: all checks passed\n");
    return 0;
}
