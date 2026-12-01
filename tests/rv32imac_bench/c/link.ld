/* Links a C program for the bench in tests/rv32imac_bench: 256 KiB of
   RAM at address zero, the stack at its top. */
OUTPUT_ARCH("riscv")
ENTRY(_start)

SECTIONS
{
    . = 0x00000000;
    .text : { *(.text.init) *(.text) *(.text.*) }
    .rodata : { *(.rodata) *(.rodata.*) *(.srodata) *(.srodata.*) }
    .data : { *(.data) *(.data.*) *(.sdata) *(.sdata.*) }
    . = ALIGN(4);
    _bss_start = .;
    .bss : { *(.bss) *(.bss.*) *(.sbss) *(.sbss.*) *(COMMON) }
    . = ALIGN(4);
    _bss_end = .;
    _stack_top = 0x00040000;
}
