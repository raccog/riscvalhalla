// A tagging malloc for U-mode under Zimt, in the manner of Arm MTE's
// allocators: every block's body gets a fresh random tag (never 0) on
// allocation and tag 0 again on free, and its 16-byte header keeps tag 0.
// So an overflow into the next block (whose header is tag 0), a
// use-after-free and a double free (tfree checks the body's tag) each fault
// with a tag mismatch; reallocation reuses a tag with chance 1/15.
// Without Zimt the tags are all 0 and it is a plain size-class allocator;
// built with -DZIMT_NOTAG it has no tagging instructions at all, the
// baseline zimt_bench's instruction counts are measured against.
#pragma once

#include <stddef.h>

void *tmalloc(size_t n);
void tfree(void *p);
