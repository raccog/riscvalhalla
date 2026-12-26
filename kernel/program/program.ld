/* A program has the addresses from 4 GiB on. The kernel gives each part pages of its own, with
   its permissions, and none that are both writable and executable. */
ENTRY(_start)

PHDRS {
  text   PT_LOAD FLAGS(5);
  rodata PT_LOAD FLAGS(4);
  data   PT_LOAD FLAGS(6);
  tagged PT_LOAD FLAGS(0x100006);
  note   PT_NOTE FLAGS(4);
}

SECTIONS {
  . = 0x100000000;
  .text : { *(.text .text.*) } :text

  . = ALIGN(4K);
  __rodata_start = .;
  .rodata : { *(.srodata .srodata.*) *(.rodata .rodata.*) } :rodata

  . = ALIGN(4K);
  __data_start = .;
  .data : { *(.sdata .sdata.*) *(.data .data.*) } :data
  .bss (NOLOAD) : { *(.sbss .sbss.*) *(.bss .bss.*) *(COMMON) } :data

  /* What has tags, at first all 0: TAGGED_SEGMENT of abi/. Most programs have nothing here. */
  . = ALIGN(4K);
  __data_end = .;
  .tagged (NOLOAD) : { *(.tagged .tagged.*) } :tagged

  /* What `version!` makes. It is only in the file, not in memory. */
  .note.version : { KEEP(*(.note.version)) } :note

  /DISCARD/ : { *(.eh_frame*) }
}
