# Start-up for the C programs run on the bench in tests/rv32imac_bench.
# Sets the stack, points mtvec at a stub that halts with the cause in
# the low bits of 0xBAD00000 (a C program here is not meant to trap),
# clears .bss, calls main and halts with what it returns.
    .section .text.init
    .globl _start
_start:
    la   sp, _stack_top
    la   t0, _trap
    csrw mtvec, t0
    la   t0, _bss_start
    la   t1, _bss_end
1:  bgeu t0, t1, 2f
    sw   zero, 0(t0)
    addi t0, t0, 4
    j    1b
2:  call main
_halt:
    li   t0, 0xF0000000
    sw   a0, 0(t0)
3:  j    3b

    .balign 4
_trap:
    csrr a0, mcause
    li   t0, 0xBAD00000
    or   a0, a0, t0
    j    _halt
