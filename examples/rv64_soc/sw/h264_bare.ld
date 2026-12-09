/* h264_bare.ld -- h264_bare.c at the start of RAM, where the boot ROM's
 * stub jumps. Code, data and a 16 KiB stack in the first megabyte; the
 * test puts the stream at 0x8100_0000 (h264_bare.c, STREAM_BOX), and the
 * frames are in the reserved region the device tree names. */
OUTPUT_ARCH(riscv)
ENTRY(_start)

MEMORY
{
    RAM (rwx) : ORIGIN = 0x80000000, LENGTH = 1M
}

SECTIONS
{
    .text : {
        KEEP(*(.text.start))
        *(.text .text.*)
    } > RAM
    .rodata : ALIGN(8) {
        *(.srodata .srodata.*)
        *(.rodata .rodata.*)
    } > RAM
    .data : ALIGN(8) {
        *(.data .data.*)
        __global_pointer$ = . + 0x800;
        *(.sdata .sdata.*)
    } > RAM
    .bss (NOLOAD) : ALIGN(8) {
        __bss_start = .;
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(8);
        __bss_end = .;
    } > RAM
    .stack (NOLOAD) : ALIGN(16) {
        . += 16K;
        __stack_top = .;
    } > RAM
    /DISCARD/ : {
        *(.eh_frame .eh_frame_hdr .comment .riscv.attributes)
    }
}
