# Start-up for C programs on the platform of tools/rv64imac_model.py,
# after tests/rv32imac_bench/c/crt0.S. Sets the stack, points mtvec at a
# stub that halts with the cause in the low bits of 0xBAD00000 (a C
# program here is not meant to trap), clears .bss, calls main and halts
# with what it returns.
    .section .text.init
    .globl _start
_start:
    la   sp, _stack_top
    la   t0, _trap
    csrw mtvec, t0
    la   t0, _bss_start
    la   t1, _bss_end
1:  bgeu t0, t1, 2f
    sd   zero, 0(t0)
    addi t0, t0, 8
    j    1b
2:  call main
_halt:
    li   t0, 0x10000000
    sw   a0, 0(t0)
3:  j    3b

    .balign 4
_trap:
    csrr a0, mcause
    li   t0, 0xBAD00000
    or   a0, a0, t0
    j    _halt

# What the compiler may call for a structure copy or clear.
    .globl memset
memset:
    mv   t0, a0
4:  beqz a2, 5f
    sb   a1, 0(t0)
    addi t0, t0, 1
    addi a2, a2, -1
    j    4b
5:  ret

    .globl memcpy
memcpy:
    mv   t0, a0
6:  beqz a2, 7f
    lb   t1, 0(a1)
    sb   t1, 0(t0)
    addi t0, t0, 1
    addi a1, a1, 1
    addi a2, a2, -1
    j    6b
7:  ret
