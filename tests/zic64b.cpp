// Tests for Zic64b, which says only that the cache blocks of Zicbom, Zicbop
// and Zicboz are 64 bytes, naturally aligned. Two things can break that:
// the hart picking a block some other way, which the arch suite's
// Zic64bZicboz checks for CBO.ZERO alone, and the size being stated
// differently in one of the places outside the code that state it -- the
// DUT yaml and sail.json (which shape the arch tests) and the device tree
// (which OpenSBI and Linux read). Nothing else would catch the second until
// a guest zeroed the wrong amount of memory.

#include "rv64gc.h"

#include <cstdio>
#include <fstream>
#include <regex>
#include <sstream>
#include <string>

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

static_assert(CACHE_BLOCK_SIZE == 64, "Zic64b is claimed");

constexpr u64 RAM = 0x80000000;
constexpr u64 BUF = RAM + 0x1000;

// CBO.ZERO and CBO.CLEAN at every offset into a block name that block and
// no other: zeroing changes exactly its 64 bytes, and a fault for the
// unmapped block past the end of RAM comes from all 64 offsets of it and
// none of the block before.
static void everyOffsetNamesItsBlock() {
    for (u64 offset = 0; offset < 2 * CACHE_BLOCK_SIZE; ++offset) {
        Hart hart;
        hart.memory.addRegion(RAM, 0x2000);
        hart.reset(RAM);
        for (u64 i = 0; i < 0x200; i += 8) hart.memory.write(BUF + i, 8, ~0ull, Access::Store);
        hart.cacheBlockZero(BUF + 0x80 + offset);
        const u64 block = BUF + 0x80 + (offset & ~63ull);
        for (u64 i = 0; i < 0x200; ++i) {
            const bool in = BUF + i >= block && BUF + i < block + 64;
            CHECK(hart.memory.read(BUF + i, 1, Access::Load) == (in ? 0 : 0xff));
        }
        const u64 last = RAM + 0x2000 - CACHE_BLOCK_SIZE;
        bool faulted = false;
        try {
            hart.cacheBlockManage(last + offset);
        } catch (const Exception &e) {
            faulted = e.code == EXCEPTION_STORE_ACCESS && e.val == last + offset;
        }
        CHECK(faulted == (offset >= CACHE_BLOCK_SIZE));
    }
}

static std::string slurp(const char *path) {
    std::ifstream in(path);
    CHECK(in.good());
    std::stringstream text;
    text << in.rdbuf();
    return text.str();
}

static bool says(const std::string &text, const char *pattern) {
    return std::regex_search(text, std::regex(pattern));
}

static void everyPlaceSays64() {
    const std::string dts = slurp("dts/riscvalhalla.dts");
    for (const char *kind : {"cbom", "cbop", "cboz"})
        CHECK(says(dts, (std::string("riscv,") + kind + "-block-size = <64>;").c_str()));
    CHECK(says(dts, R"(riscv,isa = "rv64imafdcbvh_zic64b_)"));
    CHECK(says(dts, R"("zic64b",)"));

    const std::string yaml = slurp("config/riscvalhalla-rv64gc/riscvalhalla-rv64gc.yaml");
    CHECK(says(yaml, R"(\n  CACHE_BLOCK_SIZE: 64\n)"));
    CHECK(says(yaml, R"(\{ name: Zic64b,)"));

    const std::string sail = slurp("config/riscvalhalla-rv64gc/sail.json");
    CHECK(says(sail, R"("cache_block_size_exp": 6,)"));
    CHECK(says(sail, R"("Zic64b": \{\s*"supported": true)"));
}

int main() {
    everyOffsetNamesItsBlock();
    everyPlaceSays64();
    if (failures) {
        std::fprintf(stderr, "zic64b: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("zic64b: all checks passed");
    return 0;
}
