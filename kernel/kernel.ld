/* The kernel is at the start of RAM, where the cores begin. */
ENTRY(_start)

/* Said explicitly, or the linker may put the ELF headers in memory below the RAM. */
PHDRS {
  text   PT_LOAD FLAGS(5);
  rodata PT_LOAD FLAGS(4);
  data   PT_LOAD FLAGS(6);
}

/* Each part has pages of its own, so that page tables can protect them differently. */
SECTIONS {
  . = 0x80000000;
  .text : { *(.text.entry) *(.text .text.*) } :text

  . = ALIGN(4K);
  .rodata : { *(.srodata .srodata.*) *(.rodata .rodata.*) } :rodata

  . = ALIGN(4K);
  .data : { *(.sdata .sdata.*) *(.data .data.*) } :data

  /* entry.S clears this 8 bytes at a time. */
  .bss (NOLOAD) : ALIGN(8) {
    __bss_start = .;
    *(.sbss .sbss.*) *(.bss .bss.*) *(COMMON)
    . = ALIGN(8);
    __bss_end = .;
  } :data

  /* Core 0's stack, which grows down. Nothing catches an overflow yet: it would run into
     .bss. */
  .stack (NOLOAD) : ALIGN(16) {
    . += 16K;
    __stack_top = .;
  } :data

  /DISCARD/ : { *(.eh_frame*) }
}
