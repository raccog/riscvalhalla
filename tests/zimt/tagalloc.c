#include "tagalloc.h"

#include "rt.h"

extern char _end[];

// Size classes of 16 bytes up to CLASS_MAX, each a free list threaded
// through the (tag 0) bodies; anything larger comes from the bump pointer
// and is never reused.
#define CLASS_MAX 4096
static void *free_lists[CLASS_MAX / 16 + 1];
static char *heap_top;

void *tmalloc(size_t n) {
    const size_t size = n ? (n + 15) & ~(size_t)15 : 16;
    char *header;
    if (size <= CLASS_MAX && free_lists[size / 16]) {
        char *body = free_lists[size / 16];
        free_lists[size / 16] = *(void **)body;
        header = body - 16;
    } else {
        if (!heap_top) heap_top = _end;
        if ((uintptr_t)heap_top + 16 + size > HEAP_END) return 0;
        header = heap_top;
        heap_top += 16 + size;
        *(uint64_t *)header = size;
    }
#ifdef ZIMT_NOTAG
    return header + 16;
#else
    void *p = with_tag(header + 16, pointer_tag((void *)GENTAG()));
    settag_range(p, size);
    return p;
#endif
}

void tfree(void *p) {
    if (!p) return;
#ifdef ZIMT_NOTAG
    char *body = p;
    const size_t size = *(uint64_t *)(body - 16);
#else
    // The first chunk must still carry p's tag: a double free, or a
    // pointer the allocator never gave out, faults here.
    CHECKTAG(p, 0);
    char *body = with_tag(p, 0);
    const size_t size = *(uint64_t *)(body - 16);
    settag_range(body, size);
#endif
    if (size <= CLASS_MAX) {
        *(void **)body = free_lists[size / 16];
        free_lists[size / 16] = body;
    }
}
