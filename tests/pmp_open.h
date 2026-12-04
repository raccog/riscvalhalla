// Reset leaves S and U no memory at all: every PMP entry is OFF, and with
// entries implemented an access below M that matches none of them fails.
// Tests that run below M grant everything first, as firmware does with its
// last entry.
#pragma once

#include "rv64gc.h"

inline void openPmp(Hart &hart) {
    hart.csrs.write(PMPADDR0, ~0ull);
    hart.csrs.write(PMPCFG0, (PMP_A_NAPOT << PMP_A_SHIFT) | PMP_R | PMP_W | PMP_X);
}
