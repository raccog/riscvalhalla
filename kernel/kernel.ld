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
  __rodata_start = .;
  .rodata : { *(.srodata .srodata.*) *(.rodata .rodata.*) } :rodata

  . = ALIGN(4K);
  __data_start = .;
  .data : { *(.sdata .sdata.*) *(.data .data.*) } :data

  /* entry.S clears this 8 bytes at a time. */
  .bss (NOLOAD) : ALIGN(8) {
    __bss_start = .;
    *(.sbss .sbss.*) *(.bss .bss.*) *(COMMON)
    . = ALIGN(8);
    __bss_end = .;
  } :data

  /* For each core of the two, as entry.S counts them: 16 KiB for the kernel, and 4 KiB for
     traps from the kernel itself. Each has a page below it that paging.rs does not map, so
     that an overflow traps. Then 4 KiB for machine mode, which has no page tables. */
  .stacks (NOLOAD) : ALIGN(4K) {
    __kernel_stacks = .;
    . += 2 * (4K + 16K);
    __panic_stacks = .;
    . += 2 * (4K + 4K);
    __machine_stacks = .;
    . += 2 * 4K;
  } :data
  __kernel_end = .;
  ASSERT(__kernel_end <= 0x80200000, "paging.rs has pages of 4 KiB only for the first 2 MiB")

  /DISCARD/ : { *(.eh_frame*) }
}
