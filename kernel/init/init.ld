/* A program has the addresses from 4 GiB on. The kernel gives each part pages of its own, with
   its permissions, and none that are both writable and executable. */
ENTRY(_start)

PHDRS {
  text   PT_LOAD FLAGS(5);
  rodata PT_LOAD FLAGS(4);
  data   PT_LOAD FLAGS(6);
}

SECTIONS {
  . = 0x100000000;
  .text : { *(.text .text.*) } :text

  . = ALIGN(4K);
  .rodata : { *(.srodata .srodata.*) *(.rodata .rodata.*) } :rodata

  . = ALIGN(4K);
  .data : { *(.sdata .sdata.*) *(.data .data.*) } :data
  .bss (NOLOAD) : { *(.sbss .sbss.*) *(.bss .bss.*) *(COMMON) } :data

  /DISCARD/ : { *(.eh_frame*) }
}
