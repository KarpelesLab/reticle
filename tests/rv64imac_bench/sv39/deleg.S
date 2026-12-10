// S mode without paging: misa, medeleg / mideleg masks, the sstatus
// view, which mode each trap lands in, SRET, the U-mode restrictions,
// TSR, TW, TVM and the counter enables.
//
// Every check is numbered; the program halts with the number of the
// first that fails, or 0.
#include "rv64sv.h"

    .section .text.start
    .globl _start
_start:
    la t0, m_handler
    csrw mtvec, t0
    la t0, s_handler
    csrw stvec, t0
    NARROW_READS
    li s9, -1

    // 1: misa is RV64 with A, C, I, M, S, U.
    csrr t0, misa
    CHECKI(t0, 0x8000000000141105, 1)

    // 2, 3: which delegation bits exist.
    li t0, -1
    csrw medeleg, t0
    csrr t1, medeleg
    CHECKI(t1, 0xB3FF, 2)
    csrw mideleg, t0
    csrr t1, mideleg
    CHECKI(t1, 0x222, 3)
    csrw medeleg, zero
    csrw mideleg, zero

    // 4: sstatus is the S fields of mstatus, UXL included.
    li t0, SSTATUS_SIE | MSTATUS_MIE | SSTATUS_SPIE | MSTATUS_MPIE | SSTATUS_SPP | SSTATUS_SUM | SSTATUS_MXR | MSTATUS_TVM
    csrw mstatus, t0
    csrr t1, sstatus
    CHECKI(t1, (SSTATUS_SIE | SSTATUS_SPIE | SSTATUS_SPP | SSTATUS_SUM | SSTATUS_MXR) | 0x200000000, 4)
    // 5: writing sstatus leaves the M fields; UXL and SXL read 2.
    csrw sstatus, zero
    csrr t1, mstatus
    CHECKI(t1, MSTATUS_MIE | MSTATUS_MPIE | MSTATUS_TVM | 0xA00000000, 5)
    // 6: MPP takes S, and 10 leaves it as it was.
    li t0, MPP_S
    csrw mstatus, t0
    li t0, 2 << 11
    csrw mstatus, t0
    csrr t1, mstatus
    li t2, MSTATUS_MPP
    and t1, t1, t2
    CHECKI(t1, MPP_S, 6)
    csrw mstatus, zero

    // ---- into S, nothing delegated -------------------------------------
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_1
    csrw mepc, t0
    mret
s_1:
    // 7: ECALL from S is cause 9, in M.
    TRAP(1, 9, 7, ecall)
    // 8: and MPP says it came from S.
    li t0, MSTATUS_MPP
    and t0, s6, t0
    CHECKI(t0, MPP_S, 8)
    // 9, 10: S may not read mstatus; mtval is the instruction.
    TRAP(1, 2, 9, csrr t0, mstatus)
    CHECKI(s11, 0x300022f3, 10)
    // 11: S reads sstatus.
    li s9, -1
    csrr t0, sstatus
    NOTRAP(11)
    // 12: MRET in S is illegal.
    TRAP(1, 2, 12, mret)
    // 13: SFENCE.VMA in S with TVM clear is not.
    li s9, -1
    sfence.vma
    NOTRAP(13)
    // 14: nor is satp.
    csrr t0, satp
    NOTRAP(14)

    // ---- delegate illegal instructions and ECALL from U -----------------
    TO_M
    li t0, (1 << 2) | (1 << 8)
    csrw medeleg, t0
    // 15: in M, a delegated exception still goes to M.
    TRAP(1, 2, 15, csrr t0, 0x7C0)
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_2
    csrw mepc, t0
    mret
s_2:
    // 16, 17, 18: an illegal instruction in S is taken in S, with sepc
    // and stval, and SPP says S.
    la t3, 1f
    TRAP(2, 2, 16, 1: csrr t0, mstatus)
    CHECK(s10, t3, 17)
    li t0, SSTATUS_SPP
    and t0, s6, t0
    CHECKI(t0, SSTATUS_SPP, 18)
    // 19: ECALL from S is not delegated and goes to M.
    TRAP(1, 9, 19, ecall)

    // ---- SRET into U ------------------------------------------------------
    la t0, u_1
    csrw sepc, t0
    li t0, SSTATUS_SPP
    csrc sstatus, t0
    sret
u_1:
    // 20, 21: ECALL from U is cause 8, delegated to S, SPP clear.
    TRAP(2, 8, 20, ecall)
    li t0, SSTATUS_SPP
    and t0, s6, t0
    CHECKI(t0, 0, 21)
    // 22: SRET in U is illegal.
    TRAP(2, 2, 22, sret)
    // 23: so is sstatus.
    TRAP(2, 2, 23, csrr t0, sstatus)
    // 24: and WFI.
    TRAP(2, 2, 24, wfi)
    // 25: and cycle, with mcounteren clear.
    TRAP(2, 2, 25, rdcycle t0)
    // 26: and SFENCE.VMA.
    TRAP(2, 2, 26, sfence.vma)
    // 38, 39, 40: Svinval shares SFENCE.VMA's privilege, illegal in U.
    TRAP(2, 2, 38, .word 0x16000073)   // sinval.vma
    TRAP(2, 2, 39, .word 0x18000073)   // sfence.w.inval
    TRAP(2, 2, 40, .word 0x18100073)   // sfence.inval.ir
    TO_S
    // 27: TO_S landed in S: sstatus reads.
    li s9, -1
    csrr t0, sstatus
    NOTRAP(27)

    // ---- TSR, TW, TVM -------------------------------------------------------
    // Illegal instructions are taken in M here: under TSR the S handler's
    // own SRET would be illegal.
    TO_M
    li t0, 1 << 8
    csrw medeleg, t0
    li t0, MPP_S | MSTATUS_TSR | MSTATUS_TW | MSTATUS_TVM
    csrw mstatus, t0
    la t0, s_3
    csrw mepc, t0
    mret
s_3:
    // 28..31: each is now illegal in S.
    TRAP(1, 2, 28, sret)
    TRAP(1, 2, 29, wfi)
    TRAP(1, 2, 30, csrr t0, satp)
    TRAP(1, 2, 31, sfence.vma)
    // 41, 42, 43: Svinval is illegal in S under TVM too.
    TRAP(1, 2, 41, .word 0x16000073)   // sinval.vma
    TRAP(1, 2, 42, .word 0x18000073)   // sfence.w.inval
    TRAP(1, 2, 43, .word 0x18100073)   // sfence.inval.ir

    // ---- counter enables ----------------------------------------------------
    TO_M
    li t0, (1 << 2) | (1 << 8)
    csrw medeleg, t0
    li t0, 1
    csrw mcounteren, t0
    csrw scounteren, zero
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_4
    csrw mepc, t0
    mret
s_4:
    // 32: S reads cycle with mcounteren.CY.
    li s9, -1
    rdcycle t0
    NOTRAP(32)
    // 33: S may not read time without mcounteren.TM.
    TRAP(2, 2, 33, rdtime t0)
    la t0, u_2
    csrw sepc, t0
    li t0, SSTATUS_SPP
    csrc sstatus, t0
    sret
u_2:
    // 34: U may not read cycle without scounteren.CY.
    TRAP(2, 2, 34, rdcycle t0)
    TO_S
    li t0, 7
    csrw scounteren, t0
    TO_M
    li t0, 7
    csrw mcounteren, t0
    la t0, u_3
    csrw mepc, t0
    csrw mstatus, zero
    mret
u_3:
    // 35, 36: now U reads cycle, and time, which moves.
    li s9, -1
    rdcycle t0
    rdtime t1
    nop
    nop
    rdtime t2
    NOTRAP(35)
    li t6, 36
    bgeu t1, t2, fail
    // 37: instret too.
    rdinstret t0
    NOTRAP(37)
    j pass

    HANDLERS
