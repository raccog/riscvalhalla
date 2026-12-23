/* All of the board's on-chip RAM, with the stack at its end. */
ENTRY(_start)
MEMORY { RAM (rwx) : ORIGIN = 0x80000000, LENGTH = 128K }
SECTIONS {
  .text   : { *(.text.start) *(.text*) } > RAM
  .rodata : { *(.rodata* .srodata*) } > RAM
  .data   : { *(.data* .sdata*) } > RAM
  .bss    : { *(.bss* .sbss* COMMON) } > RAM
  __free = ALIGN(8);
  __stack_top = ORIGIN(RAM) + LENGTH(RAM);
  __free_end = __stack_top - 4K;
}
