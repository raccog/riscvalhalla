#include <stdarg.h>
extern int bench_printf(const char *f, ...);
extern long Begin_Time, End_Time;
void setStats(int enable) { (void)enable; }
void bench_report(void)
{
    bench_printf("BENCH dhrystone passes=%lu cycles=%lu\n", (unsigned long)NUMBER_OF_RUNS,
                 (unsigned long)(End_Time - Begin_Time));
}
extern void vfmt(const char *f, va_list ap);
void bench_dprintf(const char *f, ...) { va_list ap; va_start(ap, f); vfmt(f, ap); va_end(ap); }
