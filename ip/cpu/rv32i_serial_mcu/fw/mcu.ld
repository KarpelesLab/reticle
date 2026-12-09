/* mcu.ld: the linker script for rv32i_serial_mcu programs.
 *
 * One RAM, at address 0, holding everything: code, read-only data,
 * initialised data, .bss and the stack, which grows down from the top.
 * Its size is `__mem_size`, in bytes, which tools/rv32_firmware.sh passes
 * with --defsym from the MEM_WORDS the MCU is built with (4096 bytes,
 * the MCU's default, if nothing does). The link fails if the program
 * leaves less than `__stack_min` bytes (256 unless defined) for the
 * stack.
 */
OUTPUT_ARCH(riscv)
ENTRY(_start)

__mem_size = DEFINED(__mem_size) ? __mem_size : 4096;
__stack_min = DEFINED(__stack_min) ? __stack_min : 256;

SECTIONS
{
    . = 0;
    .text : {
        KEEP(*(.text.start))
        *(.text .text.*)
    }
    .rodata : ALIGN(4) {
        *(.srodata .srodata.*)
        *(.rodata .rodata.*)
    }
    .data : ALIGN(4) {
        *(.data .data.*)
        /* The small-data area, reached from gp in one instruction. */
        __global_pointer$ = . + 0x800;
        *(.sdata .sdata.*)
    }
    .bss (NOLOAD) : ALIGN(4) {
        __bss_start = .;
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    }
    __stack_top = __mem_size;
    ASSERT(__bss_end + __stack_min <= __mem_size,
           "the program does not fit the MCU's RAM with room for its stack")

    /DISCARD/ : {
        *(.comment)
        *(.riscv.attributes)
        *(.note .note.*)
        *(.eh_frame .eh_frame_hdr)
    }
}
