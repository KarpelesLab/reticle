// Interrupts with S mode, no paging: delegation by mideleg, the sip /
// sie views, SEIP from the supervisor external line and from software,
// priority of M-level over S-level, vectored stvec, WFI in S, and a
// vectored stvec and mtvec whose base's low bits carry into the rest.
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
    li t0, (1 << 2) | (1 << 8)
    csrw medeleg, t0
    li s9, -1

    // Delegate the three S interrupts; enable them and MSI in mie.
    li t0, 0x222
    csrw mideleg, t0
    li t0, 0x22A
    csrw mie, t0

    // 1: sie is mie seen through mideleg; sip likewise.
    csrr t1, sie
    CHECKI(t1, 0x222, 1)
    // 2: SSIP pending in M is not taken in M, even with SIE set.
    li t0, SSTATUS_SIE
    csrs mstatus, t0
    csrsi mip, 2
    li s9, -1
    nop
    nop
    nop
    NOTRAP(2)
    // 3: sip shows it.
    csrr t1, sip
    CHECKI(t1, 2, 3)

    // ---- into S with SIE clear: still not taken ---------------------------
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_1
    csrw mepc, t0
    li s9, -1
    mret
s_1:
    nop
    nop
    NOTRAP(4)
    // 5, 6, 7: setting SIE takes it at once, in S, as cause 1 with the
    // interrupt bit; sepc is the instruction after the csrs.
    la t3, 1f
    csrsi sstatus, SSTATUS_SIE
1:  nop
    nop
    li t5, 0x8000000000000001
    li t6, 5
    bne s9, t5, fail
    CHECKI(s5, 2, 6)
    CHECK(s10, t3, 7)
    // 8: the handler cleared SSIP through sip.
    csrr t1, sip
    CHECKI(t1, 0, 8)

    // ---- STIP, set by M (no Sstc) ---------------------------------------
    TO_M
    li t0, 0x20
    csrs mip, t0
    // 9: STIP set by M is taken in S at its first instruction.
    li t0, MPP_S | SSTATUS_SIE
    csrw mstatus, t0
    la t0, s_2
    csrw mepc, t0
    li s9, -1
    mret
s_2:
    nop
    li t5, 0x8000000000000005
    li t6, 9
    bne s9, t5, fail
    // 10, 11: S cannot clear STIP through sip, so the handler turned
    // STIE off in sie; STIP is still pending.
    csrr t1, sip
    CHECKI(t1, 0x20, 10)
    csrr t1, sie
    CHECKI(t1, 0x202, 11)
    TO_M
    li t0, 0x20
    csrc mip, t0
    csrs mie, t0

    // ---- SEIP from the supervisor external line ------------------------
    li t0, MPP_S | SSTATUS_SIE
    csrw mstatus, t0
    la t0, s_3
    csrw mepc, t0
    mret
s_3:
    li s9, -1
    li t0, DEV_IRQ
    li t1, 8
    sd t1, 0(t0)
    nop
    nop
    nop
    li t5, 0x8000000000000009
    li t6, 12
    bne s9, t5, fail
    CHECKI(s5, 2, 13)

    // ---- a machine interrupt in S, with MIE clear, goes to M ---------------
    li s9, -1
    li t0, DEV_IRQ
    li t1, 1
    sd t1, 0(t0)
    nop
    nop
    nop
    li t5, 0x8000000000000003
    li t6, 14
    bne s9, t5, fail
    CHECKI(s5, 1, 15)

    // ---- M-level wins over S-level when both are pending and enabled --------
    TO_M
    li t0, 8
    csrs mie, t0              // MSIE
    csrsi mip, 2              // SSIP
    li t0, DEV_IRQ
    li t1, 1
    sd t1, 0(t0)              // MSIP, not taken in M with MIE clear
    li t0, MPP_S | SSTATUS_SIE
    csrw mstatus, t0
    la t0, s_4
    csrw mepc, t0
    li s9, -1
    li s4, 0
    li s3, 0
    mret
s_4:
    // M's handler ran first and returned here; then S's took SSIP.
    nop
    nop
    li t5, 0x8000000000000001
    li t6, 16
    bne s9, t5, fail
    CHECKI(s5, 2, 17)
    // 18: M's interrupt was taken first, at s_4 itself. Taken second it
    // would have interrupted S's handler, and the end state would be the
    // same but for where.
    la t0, s_4
    CHECK(s3, t0, 18)
    TO_M

    // ---- vectored stvec ---------------------------------------------------
    la t0, s_vectors
    ori t0, t0, 1
    csrw stvec, t0
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_5
    csrw mepc, t0
    mret
s_5:
    li s4, 0
    li s9, -1
    csrsi sip, 2
    csrsi sstatus, SSTATUS_SIE
    nop
    nop
    // 19: the SSI went through vector 1.
    CHECKI(s4, 1, 19)
    li t5, 0x8000000000000001
    li t6, 20
    bne s9, t5, fail
    // 21: an exception goes to the base.
    li s4, 0
    TRAP(2, 2, 21, csrr t0, mstatus)
    CHECKI(s4, 0, 22)
    // 23: an SEI through vector 9.
    li s4, 0
    li t0, DEV_IRQ
    li t1, 8
    sd t1, 0(t0)
    nop
    nop
    CHECKI(s4, 9, 23)

    // ---- WFI in S wakes on a pending interrupt ------------------------------
    // With SIE clear it retires without taking it; then SIE takes it.
    csrci sstatus, SSTATUS_SIE
    li s9, -1
    li t0, DEV_ARM
    li t1, 8
    sd t1, 0(t0)
    wfi
    NOTRAP(24)
    csrr t1, sip
    CHECKI(t1, 0x200, 25)
    csrsi sstatus, SSTATUS_SIE
    nop
    li t5, 0x8000000000000009
    li t6, 26
    bne s9, t5, fail

    // ---- vectors past a boundary of the base's low bits -------------------
    // The core adds an interrupt's cause into the low four bits of the
    // vector base (address bits 5:2) and carries out of them separately;
    // a base 4 bytes below a 64-byte boundary carries for every cause.
    TO_M
    la t0, m_vectors2
    ori t0, t0, 1
    csrw mtvec, t0
    la t0, s_vectors2
    ori t0, t0, 1
    csrw stvec, t0
    li t0, MPP_S | SSTATUS_SIE
    csrw mstatus, t0
    la t0, s_6
    csrw mepc, t0
    mret
s_6:
    // 27: an SSI through stvec's vector 1, past the boundary.
    li s4, 0
    csrsi sip, 2
    nop
    nop
    CHECKI(s4, 1, 27)
    // 28: an MSI, taken in M from S, through mtvec's vector 3.
    li s4, 0
    li t0, DEV_IRQ
    li t1, 1
    sd t1, 0(t0)
    nop
    nop
    CHECKI(s4, 3, 28)
    j pass

    // Each base 4 bytes below a 64-byte boundary; vector 0, where every
    // exception goes, is the handler itself.
    .balign 64
    .skip 60
s_vectors2:
    .option push
    .option rvc
    c.j s_handler
    c.nop
    c.li s4, 1
    c.j s_handler
    c.li s4, 2
    c.j s_handler
    c.li s4, 3
    c.j s_handler
    .option pop
    .balign 64
    .skip 60
m_vectors2:
    .option push
    .option rvc
    c.j m_handler
    c.nop
    c.li s4, 1
    c.j m_handler
    c.li s4, 2
    c.j m_handler
    c.li s4, 3
    c.j m_handler
    .option pop

    .balign 4
s_vectors:
    .option push
    .option rvc
    c.li s4, 0
    c.j s_handler
    c.li s4, 1
    c.j s_handler
    c.li s4, 2
    c.j s_handler
    c.li s4, 3
    c.j s_handler
    c.li s4, 4
    c.j s_handler
    c.li s4, 5
    c.j s_handler
    c.li s4, 6
    c.j s_handler
    c.li s4, 7
    c.j s_handler
    c.li s4, 8
    c.j s_handler
    c.li s4, 9
    c.j s_handler
    .option pop

    HANDLERS
