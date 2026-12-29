/* A program has the addresses from 4 GiB on. The kernel gives each part pages of its own, with
   its permissions, and none that are both writable and executable. */
ENTRY(_start)

PHDRS {
  text   PT_LOAD FLAGS(5);
  rodata PT_LOAD FLAGS(4);
  data   PT_LOAD FLAGS(6);
  tagged PT_LOAD FLAGS(0x100006);
  tls    PT_TLS FLAGS(4);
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
  /* What each thread has of its own, as runtime/ makes it. It is empty without the standard library.
     .tbss takes no room here: it only says how much there is behind the other. */
  .tdata : ALIGN(64) { __tdata_start = .; *(.tdata .tdata.*) __tdata_end = .; } :data :tls
  .tbss (NOLOAD) : { *(.tbss .tbss.*) *(.tcommon) } :data :tls
  __tls_size = ALIGN(ADDR(.tbss) + SIZEOF(.tbss) - ADDR(.tdata), 64);
  .bss (NOLOAD) : { *(.sbss .sbss.*) *(.bss .bss.*) *(COMMON) } :data

  /* What has tags, at first all 0: TAGGED_SEGMENT of abi/. Most programs have nothing here. */
  . = ALIGN(4K);
  __data_end = .;
  .tagged (NOLOAD) : { *(.tagged .tagged.*) } :tagged
  ASSERT(. <= 0x120000000, "this is where the heap of `started` begins")

  /* What `version!` makes. It is only in the file, not in memory. */
  .note.version : { KEEP(*(.note.version)) } :note

  /DISCARD/ : { *(.eh_frame*) }
}
ASSERT(ALIGNOF(.tdata) <= 64 && ALIGNOF(.tbss) <= 64, "thread-locals are aligned to 64 at most")
ASSERT(__tls_size <= 16K, "thread-locals would take most of a stack")
