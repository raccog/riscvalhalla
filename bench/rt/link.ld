OUTPUT_ARCH("riscv")
ENTRY(_start)
SECTIONS
{
  . = 0x80000000;
  .text.init : { *(.text.init) }
  .text : { *(.text .text.*) }
  .rodata : { *(.rodata .rodata.* .srodata .srodata.*) }
  .data : { *(.data .data.* .sdata .sdata.*) }
  . = ALIGN(64);
  .tohost : { *(.tohost) }
  . = ALIGN(8);
  _bss_start = .;
  .bss : { *(.sbss .sbss.* .bss .bss.* COMMON) }
  . = ALIGN(8);
  _bss_end = .;
  . = ALIGN(16);
  . += 0x10000;
  _stack_top = .;
  _end = .;
}
