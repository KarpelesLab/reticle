/* crt0.S: the start of every rv32i_serial_mcu program.
 *
 * The core resets to address 0, which is where mcu.ld puts `.text.start`
 * and so this. RV32I leaves x1..x31 undefined after reset, so nothing is
 * read before it is written: the stack pointer and the global pointer
 * come from the linker script, .bss is zeroed, `mtvec` points at the trap
 * entry below, and main() is called. If main() returns, the core sleeps
 * in a loop of WFI with interrupts as main() left them.
 *
 * .data needs no copy: the whole image, initialised data included, is in
 * the RAM the FPGA is configured with. A reset does not reload it, which
 * is why .bss is zeroed here every time and .data is not restored.
 *
 * Traps go to `trap_entry`, which saves the caller-saved registers, calls
 * `mcu_trap(mcause)` and returns with MRET. `mcu_trap` is weak here and
 * spins, so a program that enables no interrupt needs to define nothing;
 * one that does defines its own (mcu.h declares it).
 */
    .section .text.start, "ax"
    .globl _start
_start:
    .option push
    .option norelax
    la      gp, __global_pointer$
    .option pop
    la      sp, __stack_top

    la      t0, __bss_start
    la      t1, __bss_end
1:  bgeu    t0, t1, 2f
    sw      zero, 0(t0)
    addi    t0, t0, 4
    j       1b
2:
    la      t0, trap_entry
    csrw    mtvec, t0

    call    main
3:  wfi
    j       3b

/* The trap entry. mtvec is direct mode, so it must be 4-byte aligned. */
    .text
    .balign 4
    .globl trap_entry
trap_entry:
    addi    sp, sp, -64
    sw      ra,  0(sp)
    sw      t0,  4(sp)
    sw      t1,  8(sp)
    sw      t2, 12(sp)
    sw      a0, 16(sp)
    sw      a1, 20(sp)
    sw      a2, 24(sp)
    sw      a3, 28(sp)
    sw      a4, 32(sp)
    sw      a5, 36(sp)
    sw      a6, 40(sp)
    sw      a7, 44(sp)
    sw      t3, 48(sp)
    sw      t4, 52(sp)
    sw      t5, 56(sp)
    sw      t6, 60(sp)
    csrr    a0, mcause
    call    mcu_trap
    lw      ra,  0(sp)
    lw      t0,  4(sp)
    lw      t1,  8(sp)
    lw      t2, 12(sp)
    lw      a0, 16(sp)
    lw      a1, 20(sp)
    lw      a2, 24(sp)
    lw      a3, 28(sp)
    lw      a4, 32(sp)
    lw      a5, 36(sp)
    lw      a6, 40(sp)
    lw      a7, 44(sp)
    lw      t3, 48(sp)
    lw      t4, 52(sp)
    lw      t5, 56(sp)
    lw      t6, 60(sp)
    addi    sp, sp, 64
    mret

/* The default handler: an unexpected trap stops here, where a debugger or
 * the dbg_pc trace port can see it. */
    .weak mcu_trap
mcu_trap:
    j       mcu_trap
