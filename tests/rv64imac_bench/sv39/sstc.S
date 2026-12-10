// Sstc, built with EXT_SSTC=1: the `stimecmp` CSR and menvcfg.STCE; with
// STCE set, STIP in mip is hardware-driven from (time >= stimecmp) and a
// software write of STIP is ignored; stimecmp needs STCE and mcounteren.TM
// to be reached below M; and a delegated supervisor timer interrupt fires
// when time has reached stimecmp. On this bench `time` is the free-running
// cycle count, so stimecmp = 0 forces STIP set and a huge value forces it
// clear.
//
// Every check is numbered; the program halts with the first that fails,
// or 0.
#include "rv64sv.h"

#define STCE    (1 << 63)
#define STIP    (1 << 5)
#define STIE    (1 << 5)
#define MCNT_TM 2            // mcounteren.TM
#define HUGE    0x10000000000  // 2^40, far above any cycle count here

    .section .text.start
    .globl _start
_start:
    la t0, m_handler
    csrw mtvec, t0
    la t0, s_handler
    csrw stvec, t0
    NARROW_READS
    li s9, -1

    // 1: menvcfg.STCE is writable when Sstc is built.
    li t0, STCE
    csrs menvcfg, t0
    csrr t1, menvcfg
    srli t1, t1, 63
    CHECKI(t1, 1, 1)
    // 2: stimecmp is writable and reads back.
    li t0, 0x123456
    csrw 0x14D, t0
    csrr t1, 0x14D
    CHECKI(t1, 0x123456, 2)
    // 3: with stimecmp huge, time has not reached it, so STIP is clear.
    li t0, HUGE
    csrw 0x14D, t0
    csrr t1, mip
    andi t1, t1, STIP
    CHECKI(t1, 0, 3)
    // 4: with stimecmp 0, time >= it, so STIP is set.
    csrw 0x14D, zero
    csrr t1, mip
    andi t1, t1, STIP
    CHECKI(t1, STIP, 4)
    // 5: a software write of STIP is ignored while Sstc drives it (stimecmp
    //    huge, so hardware STIP stays clear).
    li t0, HUGE
    csrw 0x14D, t0
    li t0, STIP
    csrs mip, t0
    csrr t1, mip
    andi t1, t1, STIP
    CHECKI(t1, 0, 5)
    // 6: with STCE clear, STIP is the software bit again and settable.
    li t0, STCE
    csrc menvcfg, t0
    li t0, STIP
    csrs mip, t0
    csrr t1, mip
    andi t1, t1, STIP
    CHECKI(t1, STIP, 6)
    csrw mip, zero
    // re-enable Sstc and the counter for S.
    li t0, STCE
    csrs menvcfg, t0
    li t0, MCNT_TM
    csrs mcounteren, t0

    // ---- into S --------------------------------------------------------
    // 7: in S, stimecmp is reachable with STCE and mcounteren.TM, and reads
    //    the hardware STIP in sip.
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_1
    csrw mepc, t0
    mret
s_1:
    csrw 0x14D, zero                      // stimecmp = 0 -> STIP set
    li s9, -1
    csrr t1, 0x14D
    NOTRAP(7)
    // 9: with mcounteren.TM clear, stimecmp in S is illegal.
    TO_M
    li t0, MCNT_TM
    csrc mcounteren, t0
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_2
    csrw mepc, t0
    mret
s_2:
    TRAP(1, 2, 9, csrr t1, 0x14D)
    TO_M
    li t0, MCNT_TM
    csrs mcounteren, t0
    // 10: with STCE clear, stimecmp in S is illegal even with TM.
    li t0, STCE
    csrc menvcfg, t0
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_3
    csrw mepc, t0
    mret
s_3:
    TRAP(1, 2, 10, csrr t1, 0x14D)
    TO_M
    li t0, STCE
    csrs menvcfg, t0

    // 11: a delegated supervisor timer interrupt. stimecmp = 0 (STIP set),
    //     STI delegated and enabled, enter S with SIE: the interrupt is
    //     taken in S (s5 = 2 in the handler), which clears sie.STIE.
    csrw 0x14D, zero
    li t0, STIE
    csrw mie, t0
    li t0, STIP                           // delegate STI
    csrw mideleg, t0
    li s5, 0
    li t0, MPP_S | SSTATUS_SIE
    csrw mstatus, t0
    la t0, s_4
    csrw mepc, t0
    mret
s_4:
    mv a0, s5                             // save which handler ran (the TO_M below resets it)
    TO_M
    CHECKI(a0, 2, 11)
    csrw mie, zero
    csrw mideleg, zero
    li t0, HUGE
    csrw 0x14D, t0

    // 12: in U, stimecmp is illegal (an S-level CSR).
    li t0, 0
    csrw mstatus, t0                      // MPP = U
    la t0, u_1
    csrw mepc, t0
    mret
u_1:
    TRAP(1, 2, 12, csrr t1, 0x14D)
    TO_M
    j pass

    HANDLERS

    .data
    .balign 8
scratch:
    .dword 0
