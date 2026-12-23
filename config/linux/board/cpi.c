// `cpi` prints the cycles and instructions since the board started OpenSBI, and
// `cpi COMMAND ...` those that the command takes, in all modes. They are the core's own
// counters, which shim.S lets U mode read. Nothing else should be running.
//
// Cycles that the core sleeps in WFI are counted too, so the kernel's idle time is
// taken off. It comes in hundredths of a second. The answer goes to stderr.
//
// With two cores this is all about CPU 0, whose counters are the ones that U mode may
// read. `cpi` and the command stay on it. What CPU 1 does meanwhile is not counted, but
// it can slow CPU 0 down.
#define _GNU_SOURCE
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/wait.h>
#include <unistd.h>

#define CLOCK 48000000ULL

struct counts {
  uint64_t cycles, instructions, idle;  // idle in hundredths
};

static struct counts now(void) {
  struct counts c = {0, 0, 0};
  unsigned long long idle, iowait;
  char line[256];
  int found = 0;
  FILE *f = fopen("/proc/stat", "r");
  while (f && !found && fgets(line, sizeof line, f))
    found = sscanf(line, "cpu0 %*u %*u %*u %llu %llu", &idle, &iowait) == 2;
  if (f) fclose(f);
  if (found) c.idle = idle + iowait;
  else fprintf(stderr, "cpi: cannot read /proc/stat\n");
  __asm__ volatile("rdcycle %0" : "=r"(c.cycles));
  __asm__ volatile("rdinstret %0" : "=r"(c.instructions));
  return c;
}

int main(int argc, char **argv) {
  struct counts from = {0, 0, 0}, to;
  int status = 0;

  cpu_set_t cpu0;
  CPU_ZERO(&cpu0);
  CPU_SET(0, &cpu0);
  if (sched_setaffinity(0, sizeof cpu0, &cpu0) != 0) {
    perror("cpi: cannot stay on CPU 0");
    return 1;
  }

  if (argc > 1) {
    from = now();
    pid_t child = fork();
    if (child == 0) {
      execvp(argv[1], argv + 1);
      perror(argv[1]);
      _exit(127);
    }
    if (child < 0 || waitpid(child, &status, 0) < 0) {
      perror("cpi");
      return 1;
    }
  }
  to = now();

  uint64_t cycles = to.cycles - from.cycles;
  uint64_t instructions = to.instructions - from.instructions;
  uint64_t asleep = (to.idle - from.idle) * (CLOCK / 100);
  uint64_t awake = cycles > asleep ? cycles - asleep : 0;
  // No floating point in the core: thousandths, by hand.
  uint64_t ms = cycles / (CLOCK / 1000), cpi = awake * 1000 / instructions;
  fprintf(stderr, "cpi: %llu.%03llu s, %llu instructions, %llu cycles, %llu of them asleep: "
         "%llu.%03llu cycles per instruction\n",
         (unsigned long long)ms / 1000, (unsigned long long)ms % 1000,
         (unsigned long long)instructions, (unsigned long long)cycles,
         (unsigned long long)asleep, (unsigned long long)cpi / 1000,
         (unsigned long long)cpi % 1000);
  return WIFEXITED(status) ? WEXITSTATUS(status) : 1;
}
