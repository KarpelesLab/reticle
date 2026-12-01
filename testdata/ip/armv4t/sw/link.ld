/* The armv4t test program: everything in 64 KiB of RAM at zero, the
   vectors first. */
ENTRY(_start)
SECTIONS
{
    . = 0;
    .text : {
        KEEP(*(.vectors))
        *(.text*)
        *(.glue_7) *(.glue_7t) *(.vfp11_veneer) *(.v4_bx)
        *(.rodata*)
    }
    .data : { *(.data*) }
    .bss : { *(.bss*) *(COMMON) }
    __stack_usr = 0xE000;
    __stack_svc = 0xF000;
    __stack_irq = 0xF800;
    /DISCARD/ : { *(.ARM.exidx*) *(.ARM.attributes) *(.comment) *(.note*) }
}
