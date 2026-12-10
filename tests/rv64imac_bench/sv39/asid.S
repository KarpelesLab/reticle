// ASIDs (ASIDLEN = 16): satp.ASID is kept and tags every TLB entry; an
// ASID-specific SFENCE.VMA flushes only the named ASID (and global
// entries); a satp write that changes only the ASID keeps the TLB.
//
// The behaviours here are the core's TLB, which the model has none of, so
// they are checked by this directed program rather than the model. It
// relies on stale TLB entries surviving a few operations, so it runs on
// the full (four-entry) build only. Every check is numbered; the program
// halts with the first that failed, or 0.
#include "rv64sv.h"

#define KBASE  0xFFFFFFC000000000
#define PAGE(n) (KBASE + (n) * 0x1000)
#define ASID_A 0x1234
#define ASID_B 0x5678
#define ASID_C 0x9999

    .section .text.start
    .globl _start
_start:
    la t0, m_handler
    csrw mtvec, t0
    la t0, s_handler
    csrw stvec, t0
    NARROW_READS
    li s9, -1

    // Identity gigapage (global) for the S code, the page tables and the
    // physical pages; slot 1 in the high half maps to page_a (non-global).
    PTE_RAW(root, 0, PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D | PTE_G)
    PTE(root, 0x100, l1, PTE_V)
    PTE(l1, 0, l0, PTE_V)
    PTE(l0, 1, page_a, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)

    // satp with a 16-bit ASID.
    la t0, root
    srli t0, t0, 12
    li t1, (8 << 60) | (ASID_A << 44)
    or t0, t0, t1
    csrw satp, t0
    // 1: satp.ASID keeps all sixteen bits.
    csrr t1, satp
    srli t1, t1, 44
    li t2, 0xFFFF
    and t1, t1, t2
    CHECKI(t1, ASID_A, 1)

    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_1
    csrw mepc, t0
    mret
s_1:
    // 2: slot 1 reads page_a (and the entry is cached under ASID_A).
    li t3, PAGE(1)
    ld t1, 0(t3)
    CHECKI(t1, 0x1111, 2)
    // Remap slot 1 to page_b without a fence.
    PTE(l0, 1, page_b, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    // 3: an SFENCE.VMA naming a *different* ASID must not drop ours — the
    // stale page_a entry is still there.
    li t4, ASID_B
    sfence.vma x0, t4
    li t3, PAGE(1)
    ld t1, 0(t3)
    CHECKI(t1, 0x1111, 3)
    // 4: an SFENCE.VMA naming our ASID drops it; the walk now finds page_b.
    li t4, ASID_A
    sfence.vma x0, t4
    li t3, PAGE(1)
    ld t1, 0(t3)
    CHECKI(t1, 0xBBBB, 4)

    // 5: a satp write that changes only the ASID keeps the TLB. The page_b
    // entry just cached under ASID_A survives a switch to ASID_C and back,
    // so a load still reads the stale page_b although the PTE now says
    // page_a (changed without a fence).
    PTE(l0, 1, page_a, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    la t0, root
    srli t0, t0, 12
    li t1, (8 << 60) | (ASID_C << 44)
    or t0, t0, t1
    csrw satp, t0
    la t0, root
    srli t0, t0, 12
    li t1, (8 << 60) | (ASID_A << 44)
    or t0, t0, t1
    csrw satp, t0
    li t3, PAGE(1)
    ld t1, 0(t3)
    CHECKI(t1, 0xBBBB, 5)
    // 6: SFENCE.VMA with rs2 = x0 flushes all address spaces; the walk now
    // reads page_a.
    sfence.vma
    li t3, PAGE(1)
    ld t1, 0(t3)
    CHECKI(t1, 0x1111, 6)
    j pass

    HANDLERS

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
page_b:
    .dword 0xBBBB
    .zero 4088
