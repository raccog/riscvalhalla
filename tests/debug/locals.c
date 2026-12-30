// A small call chain for the viewer. Stop after the compiler has saved the
// parameters and assigned the locals, while both stack frames are live.
__asm__(".bss\n"
        ".balign 16\n"
        ".space 4096\n"
        "stack_top:\n"
        ".text\n"
        ".globl _start\n"
        "_start: la sp, stack_top\n"
        "call outer\n"
        "1: j 1b\n");

struct pair {
    int left;
    int right;
};

static int inner(struct pair *values, int adjustment) {
    int result = values->left + values->right + adjustment;
    __asm__ volatile(".globl inspect_locals\ninspect_locals: nop");
    return result;
}

int outer(void) {
    struct pair inputs = {17, 38};
    int bias = -12;
    return inner(&inputs, bias);
}
