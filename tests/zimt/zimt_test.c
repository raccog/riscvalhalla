// A directed test of Zimt from U-mode, through the tagging allocator: run
// with simulate --zimt --ram 8. Each tag-check fault is counted by M-mode
// and skipped, so a check here is "this faulted n times".
#include "rt.h"
#include "tagalloc.h"

static int failures;

#define EXPECT(cond)                                                          \
    do {                                                                      \
        if (!(cond)) {                                                        \
            put_str("FAIL line ");                                            \
            put_dec(__LINE__);                                                \
            put_str("\n");                                                    \
            ++failures;                                                       \
        }                                                                     \
    } while (0)

// How many tag faults `stmt` raised.
#define FAULTS(stmt)                                                          \
    ({                                                                        \
        const uint64_t _before = tag_faults;                                  \
        stmt;                                                                 \
        tag_faults - _before;                                                 \
    })

static volatile int sink;

int main(void) {
    if (GENTAG() == 0) {
        put_str("zimt_test: tagging is off (run with --zimt)\n");
        return 1;
    }

    // gentag: every tag but the excluded 0, and nothing below the tag.
    unsigned seen = 0;
    for (int i = 0; i < 300; ++i) {
        const uint64_t t = GENTAG();
        EXPECT((t & ((1ul << 60) - 1)) == 0);
        seen |= 1u << (t >> 60);
    }
    EXPECT(seen == 0xfffe);
    EXPECT(ADDTAG(with_tag((void *)0x1234, 15), 2) == (uintptr_t)with_tag((void *)0x1234, 1));

    // In bounds: no faults, whatever the access width.
    char *a = tmalloc(40);
    char *b = tmalloc(40);
    EXPECT(pointer_tag(a) != 0 && pointer_tag(b) != 0);
    EXPECT(FAULTS(for (int i = 0; i < 48; ++i) a[i] = (char)i) == 0);
    EXPECT(FAULTS(sink = ((volatile uint64_t *)a)[5]) == 0);
    // One past the rounded size is b's header (tag 0): an overflow.
    EXPECT(FAULTS(sink = ((volatile char *)a)[48]) == 1);
    EXPECT(FAULTS(((volatile char *)a)[63] = 1) == 1);
    // b through a's tag, unless they happened to match.
    if (pointer_tag(a) != pointer_tag(b))
        EXPECT(FAULTS(sink = *(volatile char *)with_tag(b, pointer_tag(a))) == 1);

    // Use after free, and a double free, which tfree's own check catches
    // (made here alone: carried on past the fault, the free would hand the
    // block out twice).
    tfree(a);
    EXPECT(FAULTS(sink = ((volatile char *)a)[0]) == 1);
    EXPECT(FAULTS(CHECKTAG(a, 0)) == 1);
    // The next 40-byte block reuses a's memory, under a fresh tag.
    char *c = tmalloc(40);
    EXPECT(with_tag(c, 0) == with_tag(a, 0));
    EXPECT(FAULTS(c[0] = 1) == 0);

    // AMOs are checked too.
    uint64_t *n = tmalloc(8);
    *n = 5;
    EXPECT(FAULTS(__atomic_fetch_add(n, 2, __ATOMIC_SEQ_CST)) == 0 && *n == 7);
    uint64_t *wrong = with_tag(n, pointer_tag(n) % 15 + 1);
    EXPECT(FAULTS(__atomic_fetch_add(wrong, 2, __ATOMIC_SEQ_CST)) == 1 && *n == 7);

    // Stack memory is tag 0: sp-based accesses are never checked, but a
    // tagged pointer to it is, until the memory is tagged to match.
    char buf[64] __attribute__((aligned(16)));
    volatile char *q = with_tag(buf, 5);
    EXPECT(FAULTS(q[3] = 1) == 1);
    SETTAG(q, 3);
    EXPECT(FAULTS(q[3] = 1; q[63] = 2) == 0);
    EXPECT(FAULTS(CHECKTAG(q, 3)) == 0);
    EXPECT(FAULTS(CHECKTAG(with_tag(buf, 6), 0)) == 1);
    settag_range(buf, sizeof buf);

    // A churn of allocations: nothing in bounds ever faults.
    void *slots[64] = {0};
    const uint64_t before = tag_faults;
    uint64_t seed = 1;
    for (int i = 0; i < 2000; ++i) {
        seed = seed * 6364136223846793005ul + 1442695040888963407ul;
        const unsigned slot = (seed >> 33) % 64;
        const size_t size = 1 + (seed >> 40) % 300;
        tfree(slots[slot]);
        char *p = tmalloc(size);
        p[0] = 1;
        p[size - 1] = 2;
        slots[slot] = p;
    }
    EXPECT(tag_faults == before);

    put_str(failures ? "zimt_test: FAILED\n" : "zimt_test: all passed\n");
    return failures;
}
