/* Links a C program for tools/rv64imac_model.py: everything in RAM from
   address zero, the stack at the top of 1 MiB. */
OUTPUT_ARCH("riscv")
ENTRY(_start)

SECTIONS
{
    . = 0x00000000;
    .text : { *(.text.init) *(.text) *(.text.*) }
    .rodata : { *(.rodata) *(.rodata.*) *(.srodata) *(.srodata.*) }
    .data : { *(.data) *(.data.*) *(.sdata) *(.sdata.*) }
    . = ALIGN(8);
    _bss_start = .;
    .bss : { *(.bss) *(.bss.*) *(.sbss) *(.sbss.*) *(COMMON) }
    . = ALIGN(8);
    _bss_end = .;
    _stack_top = 0x00100000;
}
