// Random simulation of caches_check.sv: a quick look at the rules themselves, with no tool
// but Verilator. Arguments: the number of runs, and the first seed.
#include <cstdio>
#include <cstdlib>
#include <random>

#include "Vcaches_check.h"
#include "verilated.h"

int main(int argc, char** argv) {
  const long runs = argc > 1 ? atol(argv[1]) : 100;
  const long first = argc > 2 ? atol(argv[2]) : 0;
  long bad[10] = {}, reached[8] = {}, lemma[32] = {};
  for (long seed = first; seed < first + runs; seed++) {
    std::mt19937_64 rng(seed);
    VerilatedContext context;
    context.randReset(2);
    context.randSeed(seed + 1);
    Vcaches_check dut(&context);
    auto one_in = [&](unsigned n) { return rng() % n == 0; };
    // A few lines of one set, some of them watched, and a device.
    const unsigned set = rng() % 64, tags = 1 + rng() % 7, pause = 1 + rng() % 4;
    const unsigned slow = 1 + rng() % 4, fences = 4 << rng() % 6;
    auto line = [&] { return (uint64_t(rng() % tags) << 6 | set) << 3; };
    auto addr = [&] {
      uint64_t a = line() | rng() % (one_in(2) ? 8 : 1);
      return one_in(16) ? a : a | 1ull << 28;
    };
    dut.in_watch = line() | rng() % 2;
    dut.in_watch_bit = rng() % 64;
    // How often an access is to the doubleword watched, whatever the others are.
    const unsigned hot = 1 + rng() % 8, atomic = 2 << rng() % 5, store = 2 << rng() % 4;
    const uint64_t watched = 1ull << 28 | dut.in_watch;
    dut.in_exists = !one_in(8);
    dut.in_initial = rng() & 1;
    for (int cycle = 0; cycle < 6000; cycle++) {
      dut.rst = cycle == 0;
      dut.in_valid = dut.in_we = dut.in_op = dut.in_be = 0;
      dut.in_fetch_valid = rng() & 3;
      dut.in_fence_i = one_in(fences) ? rng() & 3 : 0;
      for (int h = 0; h < 2; h++) {
        dut.in_valid |= one_in(pause) << h;
        dut.in_we |= one_in(store) << h;
        dut.in_op |= (one_in(atomic) ? rng() & 3 : 0) << 2 * h;
        dut.in_be |= (one_in(4) ? rng() & 255 : 255) << 8 * h;
      }
      // Two addresses of 61 bits side by side.
      auto pair = [&](auto& wide) {
        auto one = [&] { return one_in(hot) ? watched : addr(); };
        const unsigned __int128 v = (unsigned __int128)one() << 61 | one();
        for (int i = 0; i < 4; i++) wide[i] = uint32_t(v >> 32 * i);
      };
      pair(dut.in_addr);
      pair(dut.in_fetch_addr);
      for (int i = 0; i < 4; i++) dut.in_wdata[i] = rng();
      dut.in_mem_ready = one_in(slow);
      dut.in_mem_rvalid = one_in(slow);
      dut.in_mem_wready = one_in(slow);
      dut.in_mem_rerr = one_in(64);
      dut.in_mem_data = rng();
      dut.in_io_ready = one_in(slow);
      dut.in_io_valid = one_in(slow);
      dut.in_io_err = one_in(8);
      dut.in_io_data = rng();
      dut.clk = 0;
      dut.eval();
      for (int i = 0; i < 10; i++)
        if (dut.bad >> i & 1 && !bad[i]++) printf("rule %d broken: seed %ld, cycle %d\n", i, seed, cycle);
      for (int i = 0; i < 32; i++)
        if (!(dut.lemma >> i & 1) && !lemma[i]++) printf("lemma %d wrong: seed %ld, cycle %d\n", i, seed, cycle);
      for (int i = 0; i < 8; i++) reached[i] += dut.reached >> i & 1;
      dut.clk = 1;
      dut.eval();
    }
  }
  printf("broken: ");
  for (long n : bad) printf(" %ld", n);
  printf("\nreached:");
  for (long n : reached) printf(" %ld", n);
  printf("\n");
  for (long n : bad) if (n) return 1;
  for (long n : lemma) if (n) return 1;
  return 0;
}
