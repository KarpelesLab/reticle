// Access faults: a platform bus error (the bench's FAULT register, armed
// with a physical doubleword) on a fetch, a load, a store, an AMO, LR/SC,
// and on the page-table walker's implicit PTE reads. Each must raise the
// access fault of the right cause — 1 instruction, 5 load, 7 store/AMO —
// with the faulting virtual address in `xtval`, and a page fault must win
// over an access fault when translation itself denies the access.
//
// Every check is numbered; the program halts with the number of the first
// that fails, or 0. The handlers of rv64sv.h resume an exception at `s8`,
// so the TRAP macro works for any cause without reading the instruction.
#include "rv64sv.h"

#define KBASE   0xFFFFFFC000000000
#define PAGE(n) (KBASE + (n) * 0x1000)

// Arm / disarm the bench's bus-error register with the address in `reg`.
#define ARM(reg)  li t0, DEV_FAULT; sd reg, 0(t0)
#define DISARM    li t0, DEV_FAULT; sd zero, 0(t0)

    .section .text.start
    .globl _start
_start:
    la t0, m_handler
    csrw mtvec, t0
    la t0, s_handler
    csrw stvec, t0
    NARROW_READS
    li s9, -1

    // ---- 1-7: physical (Bare, M mode) access faults --------------------
    // 1: a load from the armed doubleword is a load access fault (5), and
    //    `mtval` is the faulting address.
    la a2, scratch
    ARM(a2)
    TRAP(1, 5, 1, ld t1, 0(a2))
    la a2, scratch
    CHECK(s11, a2, 1)
    // 2: a store to it is a store access fault (7).
    la a2, scratch
    TRAP(1, 7, 2, sd a2, 0(a2))
    // 3: an AMO is a store/AMO access fault (7).
    la a2, scratch
    TRAP(1, 7, 3, amoadd.d a3, a4, (a2))
    // 4: LR is a load (5).
    la a2, scratch
    TRAP(1, 5, 4, lr.d a3, (a2))
    // 5: SC is a store (7). The reservation is taken on an unarmed
    //    doubleword, then the same one is armed before the SC.
    DISARM
    la a2, scratch
    lr.d a3, (a2)
    ARM(a2)
    TRAP(1, 7, 5, sc.d a3, a4, (a2))
    // 6: a fetch from the armed doubleword is an instruction access fault
    //    (1); `mepc` and `mtval` are the faulting address.
    la a2, bad_code
    ARM(a2)
    TRAP(1, 1, 6, la t3, bad_code; jalr ra, t3, 0)
    la a2, bad_code
    CHECK(s10, a2, 6)
    la a2, bad_code
    CHECK(s11, a2, 6)
    // 7: once disarmed, the same doubleword reads and executes normally.
    DISARM
    li s9, -1
    la a2, scratch
    ld t1, 0(a2)
    NOTRAP(7)

    // ---- the page tables, for the walker and MPRV cases ----------------
    // root[0]: identity gigapage over PA 0..1 GiB, S, RWX (code and data).
    PTE_RAW(root, 0, PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D)
    // root[3]: identity gigapage over the devices at 0xC0000000.., RW, so
    // S can reach the FAULT register.
    PTE_RAW(root, 3, (0xC0000000 >> 2) | PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    // root[0x100] -> l1[0] -> l0.
    PTE(root, 0x100, l1, PTE_V)
    PTE(l1, 0, l0, PTE_V)
    PTE(l0, 1, page_rw, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)      // data
    PTE(l0, 3, page_ro, PTE_V | PTE_R | PTE_A)                      // read-only
    PTE(l0, 9, xpage, PTE_V | PTE_R | PTE_X | PTE_A)                // code
    la t0, root
    srli t0, t0, 12
    li t1, 8 << 60
    or s7, t0, t1
    csrw satp, s7

    // ---- 8-9, 11-12: data walks and MPRV, from M as MPP = S ------------
    // 8: a PTE read that bus-errors is a load access fault (5), not a page
    //    fault; `mtval` is the faulting virtual address.
    la a2, l0
    addi a2, a2, 1 * 8
    ARM(a2)
    li t0, MSTATUS_MPRV | MPP_S
    csrw mstatus, t0
    li a4, PAGE(1)
    TRAP(1, 5, 8, ld t1, 0(a4))
    csrw mstatus, zero
    li a4, PAGE(1)
    CHECK(s11, a4, 8)
    // 9: the same, for a store, is a store access fault (7).
    li t0, MSTATUS_MPRV | MPP_S
    csrw mstatus, t0
    li a4, PAGE(1)
    TRAP(1, 7, 9, sd a4, 0(a4))
    csrw mstatus, zero
    DISARM
    // 11: a page fault wins over an armed physical page. page_ro's physical
    //     doubleword is armed; a load through PAGE(3) (R allowed) reaches
    //     the physical read and takes a load access fault (5).
    la a2, page_ro
    ARM(a2)
    li t0, MSTATUS_MPRV | MPP_S
    csrw mstatus, t0
    li a4, PAGE(3)
    TRAP(1, 5, 11, ld t1, 0(a4))
    csrw mstatus, zero
    // 12: a store through PAGE(3) is denied by translation (no W) before
    //     any physical access, so it is a store page fault (15) — the
    //     access fault the armed page would give is never reached.
    li t0, MSTATUS_MPRV | MPP_S
    csrw mstatus, t0
    li a4, PAGE(3)
    TRAP(1, 15, 12, sd a4, 0(a4))
    csrw mstatus, zero
    DISARM

    // ---- 10: a fetch walk's PTE read bus-errors, in real S mode --------
    // Enter S (identity for code and data), arm l0[9] (the code page's
    // leaf), and jump to PAGE(9): the fetch walk reads the armed PTE and
    // takes an instruction access fault (1). The M handler returns to S at
    // `s8`, which the identity mapping reaches; then S ecalls back to M.
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_entry
    csrw mepc, t0
    mret
s_entry:
    la a2, l0
    addi a2, a2, 9 * 8
    ARM(a2)
    la s8, 10f
    li s9, -1
    li s5, 0
    li a4, PAGE(9)
    jalr ra, a4, 0
    li t6, 10
    j fail
10:
    li t6, 10
    li t5, 1
    bne s9, t5, fail           // cause 1 (instruction access fault)
    li t5, 1
    bne s5, t5, fail           // taken in M (not delegated)
    DISARM
    j pass

    HANDLERS

    // The code page reached through PAGE(9); never executed (its fetch
    // walk bus-errors), but a valid target.
    .balign 4096
xpage:
    li a0, 0x99
    ret
    .balign 4096

    // bad_code: if its fetch did not fault and it ran, the program fails.
    .balign 8
bad_code:
    li t6, 6
    j fail

    .data
    .balign 8
scratch:
    .dword 0xA5A5A5A5A5A5A5A5
    .balign 4096
root:
    .zero 4096
l1:
    .zero 4096
l0:
    .zero 4096
page_rw:
    .dword 0x1111
    .zero 4088
page_ro:
    .dword 0x2222
    .zero 4088
