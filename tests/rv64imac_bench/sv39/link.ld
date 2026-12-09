/* Links one directed program for the bench in tests/rv64imac_bench:
   everything in RAM from physical address zero, where the core resets. */
OUTPUT_ARCH("riscv")
ENTRY(_start)

SECTIONS
{
    . = 0x00000000;
    .text : { *(.text.start) *(.text) *(.text.*) }
    . = ALIGN(0x1000);
    .data : { *(.data) *(.data.*) *(.sdata) *(.sdata.*) }
    .bss : { *(.bss) *(.bss.*) *(.sbss) *(.sbss.*) }
    _end = .;
}
