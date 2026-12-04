// A small benchmark of the tagging allocator: an allocation churn and a
// binary tree built, walked and freed, with the instructions each retires.
// Run it with and without --zimt (simulate --ram 8) to see what tagging
// adds in instructions and in host time.
#include "rt.h"
#include "tagalloc.h"

struct node {
    struct node *left, *right;
    uint64_t value;
};

static struct node *build(int depth, uint64_t *next) {
    struct node *n = tmalloc(sizeof *n);
    n->value = (*next)++;
    n->left = depth ? build(depth - 1, next) : 0;
    n->right = depth ? build(depth - 1, next) : 0;
    return n;
}

static uint64_t sum(const struct node *n) {
    return n ? n->value + sum(n->left) + sum(n->right) : 0;
}

static void destroy(struct node *n) {
    if (!n) return;
    destroy(n->left);
    destroy(n->right);
    tfree(n);
}

static void report(const char *what, uint64_t instrs) {
    put_str(what);
    put_dec(instrs);
    put_str(" instructions\n");
}

int main(void) {
    put_str(GENTAG() ? "zimt_bench: tagging on\n" : "zimt_bench: tagging off\n");

    uint64_t start = rdinstret();
    void *slots[256] = {0};
    uint64_t seed = 1, check = 0;
    for (int i = 0; i < 20000; ++i) {
        seed = seed * 6364136223846793005ul + 1442695040888963407ul;
        const unsigned slot = (seed >> 33) % 256;
        const size_t size = 16 + (seed >> 40) % 497;
        tfree(slots[slot]);
        uint64_t *p = tmalloc(size);
        for (size_t w = 0; w < size / 8; ++w) p[w] = w;
        check += p[size / 16];
        slots[slot] = p;
    }
    for (int i = 0; i < 256; ++i) tfree(slots[i]);
    report("churn: ", rdinstret() - start);

    start = rdinstret();
    uint64_t total = 0;
    for (int round = 0; round < 20; ++round) {
        uint64_t next = 0;
        struct node *root = build(10, &next);
        total += sum(root);
        destroy(root);
    }
    report("tree:  ", rdinstret() - start);

    put_str("faults: ");
    put_dec(tag_faults);
    put_str(", checksum ");
    put_hex(check + total);
    put_str("\n");
    return tag_faults != 0;
}
