/* The first 128 KiB of the DRAM, with the stack at their end. */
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
