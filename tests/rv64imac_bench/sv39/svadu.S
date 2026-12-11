// Svadu (built with SVADU=1): hardware A/D update, gated by
// menvcfg.ADUE, for data accesses and for a fetch, which sets A. *Until
// 2026-12-11 a fetch was left to software (Svade) here, on the reading
// that every A/D update must be non-speculative; the manual makes only
// D's exact, and with ADUE set the hart behaves as though Svade were not
// implemented. Spike showed it.*
//
// Each test slot's PTE is read back after the access so the A and D bits
// the walker wrote reach a check. Every check is numbered; the program
// halts with the number of the first that fails, or 0.
#include "rv64sv.h"

#define KBASE  0xFFFFFFC000000000
#define PAGE(n) (KBASE + (n) * 0x1000)

    .section .text.start
    .globl _start
_start:
    la t0, m_handler
    csrw mtvec, t0
    la t0, s_handler
    csrw stvec, t0
    NARROW_READS
    li s9, -1

    // 1: menvcfg.ADUE is writable and reads back set (SVADU=1).
    li t0, 1 << 61
    csrs menvcfg, t0
    csrr t1, menvcfg
    srli t1, t1, 61
    andi t1, t1, 1
    CHECKI(t1, 1, 1)

    // The tables: identity gigapage for the S code and the page tables,
    // then one level-1 and one level-0 table for the test pages.
    PTE_RAW(root, 0, PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D)
    PTE(root, 0x100, l1, PTE_V)
    PTE(l1, 0, l0, PTE_V)
    PTE(l0, 1, page_a, PTE_V | PTE_R | PTE_W)              // A=0 D=0: load sets A
    PTE(l0, 2, page_a, PTE_V | PTE_R | PTE_W)              // A=0 D=0: store sets A,D
    PTE(l0, 3, page_a, PTE_V | PTE_R | PTE_W | PTE_A)      // A=1 D=0: store sets D
    PTE(l0, 4, page_a, PTE_V | PTE_R | PTE_W)              // A=0: LR sets A only
    PTE(l0, 5, page_a, PTE_V | PTE_R | PTE_W)              // A=0 D=0: AMO sets A,D
    PTE(l0, 6, xpage, PTE_V | PTE_R | PTE_X)               // A=0 X: a fetch sets A
    PTE(l0, 7, page_a, PTE_V | PTE_R | PTE_W)              // A=0: for ADUE clear
    PTE(l0, 8, xpage, PTE_V | PTE_R | PTE_X)               // A=0 X: fetch, ADUE clear

    la t0, root
    srli t0, t0, 12
    li t1, 8 << 60
    or t0, t0, t1
    csrw satp, t0
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_1
    csrw mepc, t0
    mret
s_1:
    // 2, 3: a load to an A=0 leaf does not fault, and sets A (only).
    // s8 set so a (wrong) fault resumes at the NOTRAP, not a stale s8.
    li t3, PAGE(1)
    la s8, 2f
    li s9, -1
    ld t1, 0(t3)
2:  NOTRAP(2)
    la t0, l0
    ld t1, 1 * 8(t0)
    andi t1, t1, PTE_A | PTE_D
    CHECKI(t1, PTE_A, 3)
    // 4, 5: a store to an A=0 D=0 leaf sets A and D.
    li t3, PAGE(2)
    li t2, 0x1234
    li s9, -1
    sd t2, 0(t3)
    NOTRAP(4)
    la t0, l0
    ld t1, 2 * 8(t0)
    andi t1, t1, PTE_A | PTE_D
    CHECKI(t1, PTE_A | PTE_D, 5)
    // 6: a store to an A=1 D=0 leaf sets D.
    li t3, PAGE(3)
    li t2, 0x5678
    sd t2, 0(t3)
    la t0, l0
    ld t1, 3 * 8(t0)
    andi t1, t1, PTE_A | PTE_D
    CHECKI(t1, PTE_A | PTE_D, 6)
    // 7: LR is a load — it sets A, not D.
    li t3, PAGE(4)
    lr.d t1, (t3)
    la t0, l0
    ld t1, 4 * 8(t0)
    andi t1, t1, PTE_A | PTE_D
    CHECKI(t1, PTE_A, 7)
    // 8: an AMO is a store — it sets A and D.
    li t3, PAGE(5)
    amoadd.d t1, zero, (t3)
    la t0, l0
    ld t1, 5 * 8(t0)
    andi t1, t1, PTE_A | PTE_D
    CHECKI(t1, PTE_A | PTE_D, 8)
    // 9: a fetch from an A=0 executable page does not fault: the walker
    // sets A, and the code there runs (it returns 0x77 in a0).
    li t3, PAGE(6)
    li a0, 0
    la s8, 3f
    li s9, -1
    jalr t3
3:  NOTRAP(9)
    CHECKI(a0, 0x77, 9)
    // 10: and A was written, and not D.
    la t0, l0
    ld t1, 6 * 8(t0)
    andi t1, t1, PTE_A | PTE_D
    CHECKI(t1, PTE_A, 10)

    // 11: with menvcfg.ADUE clear, an A=0 leaf faults again (Svade).
    TO_M
    li t0, 1 << 61
    csrc menvcfg, t0
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_2
    csrw mepc, t0
    mret
s_2:
    li t3, PAGE(7)
    TRAP(1, 13, 11, ld t1, 0(t3))
    // 12: and so does a fetch from an A=0 executable page.
    li t3, PAGE(8)
    TRAP(1, 12, 12, jalr t3)
    j pass

    HANDLERS

    .balign 4096
xpage:
    li a0, 0x77
    ret

    .data
    .balign 4096
root:
    .zero 4096
l1:
    .zero 4096
l0:
    .zero 4096
page_a:
    .dword 0x1111
    .zero 4088
