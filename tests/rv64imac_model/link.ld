/* Links one architecture test for tools/rv64imac_model.py: everything in
   RAM from address zero, where the model's hart resets to. */
OUTPUT_ARCH("riscv")
ENTRY(rvtest_entry_point)

SECTIONS
{
    . = 0x00000000;
    .text.init : { *(.text.init) }
    . = ALIGN(0x1000);
    .text : { *(.text) *(.text.*) }
    . = ALIGN(0x1000);
    .data : { *(.data) *(.data.*) *(.sdata) *(.sdata.*) }
    .bss : { *(.bss) *(.bss.*) *(.sbss) *(.sbss.*) }
    _end = .;
}
