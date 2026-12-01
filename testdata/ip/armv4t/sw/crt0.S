@ The vectors, the mode stacks, and the two exception entries of the
@ armv4t test program. Always assembled as ARM code: exceptions are
@ entered in ARM state whatever the program was running in.
@
@ The machine (tests/ip_armv4t.rs builds it): 64 KiB of RAM at zero, and
@ five write-only registers.
@
@   0x10000000  OUT       a result; the test keeps them in order
@   0x10000004  DONE      the program's verdict; the test stops here
@   0x10000008  IRQ_REQ   raises the IRQ line
@   0x1000000C  IRQ_ACK   lowers it
@   0x10000010  TRAP      an exception nobody expected

        .syntax unified
        .arm
        .section .vectors, "ax"
        .global _start
_start:
        b       reset
        b       trap                    @ undefined instruction
        b       swi_entry
        b       trap                    @ prefetch abort
        b       trap                    @ data abort
        b       trap
        b       irq_entry
        b       trap                    @ FIQ

reset:
        msr     cpsr_c, #0xD2           @ IRQ mode, interrupts masked
        ldr     sp, =__stack_irq
        msr     cpsr_c, #0xD3           @ Supervisor mode
        ldr     sp, =__stack_svc
        msr     cpsr_c, #0xDF           @ System mode: the User stack
        ldr     sp, =__stack_usr
        msr     cpsr_c, #0x10           @ User mode, interrupts enabled
        ldr     r0, =main
        mov     lr, pc
        bx      r0                      @ ARM or Thumb, as it was built
        swi     0                       @ report what main returned
hang:   b       hang

trap:
        ldr     r0, =0x10000010
        mrs     r1, cpsr
        str     r1, [r0]
        b       trap

@ SWI: the number is in the instruction, which is two bytes back from
@ the return address in Thumb state and four in ARM state.
swi_entry:
        stmfd   sp!, {r0-r3, r12, lr}
        mrs     r2, spsr
        tst     r2, #0x20
        ldrhne  r0, [lr, #-2]
        bicne   r0, r0, #0xFF00
        ldreq   r0, [lr, #-4]
        biceq   r0, r0, #0xFF000000
        mov     r1, sp                  @ the caller's r0..r3
        ldr     r3, =swi_handler
        mov     lr, pc
        bx      r3
        ldmfd   sp!, {r0-r3, r12, pc}^

irq_entry:
        sub     lr, lr, #4
        stmfd   sp!, {r0-r3, r12, lr}
        ldr     r3, =irq_handler
        mov     lr, pc
        bx      r3
        ldmfd   sp!, {r0-r3, r12, pc}^
