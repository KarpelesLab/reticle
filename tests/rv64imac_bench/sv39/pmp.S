// PMP (physical memory protection), built with PMP_REGIONS=16: the four
// matching modes (OFF, TOR, NA4, NAPOT), the R/W/X and L (lock) bits, the
// lowest-numbered match winning, M bypassing an unlocked match, an access
// matching nothing allowed in M and denied below M, a fetch denied execute,
// the walker's PTE read denied, and pmpaddr/pmpcfg locking (WARL).
//
// A PMP denial is the access fault of the kind: 1 instruction, 5 load, 7
// store/AMO; `mtval` is the faulting virtual address. Every check is
// numbered; the program halts with the first that fails, or 0.
#include "rv64sv.h"

#define KBASE   0xFFFFFFC000000000
#define PAGE(n) (KBASE + (n) * 0x1000)

// pmpcfg bytes: A = OFF 0, TOR 0x08, NA4 0x10, NAPOT 0x18; R 1, W 2, X 4;
// L 0x80.
#define RWX_L   0x9F
#define R_L     0x99
#define RW_L    0x9B
#define NONE_L  0x98
#define TOR_R_L 0x89
#define NA4_R_L 0x91
#define R_NAPOT 0x19          // unlocked, read only, NAPOT

// NAPOT pmpaddr for a 4 KiB page in `reg` = (page >> 2) | 0x1FF.
#define PMPNAPOT(csr, page)                                             \
    la t0, page; srli t0, t0, 2; ori t0, t0, 0x1FF; csrw csr, t0

    .section .text.start
    .globl _start
_start:
    la t0, m_handler
    csrw mtvec, t0
    la t0, s_handler
    csrw stvec, t0
    NARROW_READS
    li s9, -1

    // ---- the page tables, for the PTE-read test (written before PMP) ---
    PTE_RAW(root, 0, PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D)  // identity gigapage, S
    PTE(root, 0x100, l1, PTE_V)
    PTE(l1, 0, l0, PTE_V)
    PTE(l0, 1, page_rwx, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)

    // ---- the PMP regions, then lock-down -------------------------------
    PMPNAPOT(0x3B0, page_rwx)                    // r0  NAPOT page_rwx
    PMPNAPOT(0x3B1, page_ro)                     // r1  NAPOT page_ro
    PMPNAPOT(0x3B2, page_none)                   // r2  NAPOT page_none
    PMPNAPOT(0x3B3, page_nox)                    // r3  NAPOT page_nox
    la t0, page_tor; srli t0, t0, 2; csrw 0x3B4, t0           // r4 OFF: TOR lower bound
    la t0, page_tor; li t1, 0x1000; add t0, t0, t1; srli t0, t0, 2; csrw 0x3B5, t0  // r5 TOR top
    la t0, na4_word; srli t0, t0, 2; csrw 0x3B6, t0          // r6 NA4
    PMPNAPOT(0x3B7, page_low)                    // r7  NAPOT page_low (deny)
    PMPNAPOT(0x3B8, page_low)                    // r8  NAPOT page_low (allow) - r7 wins
    PMPNAPOT(0x3B9, l0)                          // r9  NAPOT l0 (PTE read deny)
    PMPNAPOT(0x3BE, page_byp)                    // r14 NAPOT page_byp, unlocked
    li t0, 0x1FFFF; csrw 0x3BF, t0               // r15 NAPOT [0, 1 MiB)
    // pmpcfg0: r7..r0, pmpcfg2: r15..r8.
    li t0, (NONE_L<<56)|(NA4_R_L<<48)|(TOR_R_L<<40)|(0<<32)|(RW_L<<24)|(NONE_L<<16)|(R_L<<8)|RWX_L
    csrw 0x3A0, t0
    li t0, (RWX_L<<56)|(R_NAPOT<<48)|(0<<40)|(0<<32)|(0<<24)|(0<<16)|(NONE_L<<8)|RWX_L
    csrw 0x3A2, t0

    // ---- Part A: locked regions, checked in M --------------------------
    // 1: page_rwx (r0, RWX): load and store both pass.
    la a2, page_rwx
    li s9, -1
    li a3, 0x55
    sd a3, 0(a2)
    ld a4, 0(a2)
    CHECKI(a4, 0x55, 1)
    NOTRAP(1)
    // 2: page_ro (r1, R): a store is a store access fault (7); the fault's
    //    mtval is the address, and it is taken in M.
    la a2, page_ro
    TRAP(1, 7, 2, sd a3, 0(a2))
    la a2, page_ro
    CHECK(s11, a2, 2)
    // 3: and a load from it passes.
    la a2, page_ro
    li s9, -1
    ld a4, 0(a2)
    NOTRAP(3)
    // 4: page_none (r2, no permission): a load is a load access fault (5).
    la a2, page_none
    TRAP(1, 5, 4, ld a4, 0(a2))
    // 5: and a store is a store access fault (7).
    la a2, page_none
    TRAP(1, 7, 5, sd a3, 0(a2))
    // 6: page_nox (r3, RW but no X): a fetch is an instruction access fault
    //    (1), `mepc` and `mtval` the address.
    la a2, page_nox
    TRAP(1, 1, 6, la t3, page_nox; jalr ra, t3, 0)
    la a2, page_nox
    CHECK(s10, a2, 6)
    la a2, page_nox
    CHECK(s11, a2, 6)
    // 7: but a load from page_nox passes (RW).
    la a2, page_nox
    li s9, -1
    ld a4, 0(a2)
    NOTRAP(7)
    // 8: TOR (r5, R only over [page_tor, page_tor+0x1000)): a store inside
    //    the range faults (7)...
    la a2, page_tor
    TRAP(1, 7, 8, sd a3, 0(a2))
    // 9: ...and a store to the next page (outside the TOR range, so r15
    //    RWX) passes.
    la a2, page_tor
    li t1, 0x1000
    add a2, a2, t1
    li s9, -1
    sd a3, 0(a2)
    NOTRAP(9)
    // 10: NA4 (r6, R only, four bytes): a word load passes...
    la a2, na4_word
    li s9, -1
    lw a4, 0(a2)
    NOTRAP(10)
    // 11: ...and a word store to it faults (7).
    la a2, na4_word
    TRAP(1, 7, 11, sw a3, 0(a2))
    // 12: lowest-numbered match wins: page_low is r7 (no permission) and r8
    //     (RWX); r7 is lower, so a load faults (5).
    la a2, page_low
    TRAP(1, 5, 12, ld a4, 0(a2))
    // 13: M bypasses an unlocked match: page_byp is r14 (unlocked, read
    //     only); a store in M bypasses it and passes.
    la a2, page_byp
    li s9, -1
    sd a3, 0(a2)
    NOTRAP(13)
    // 14: pmpcfg / pmpaddr of a locked region ignore writes (WARL). r0 is
    //     locked; a write of all ones to pmpaddr0 leaves it unchanged.
    csrr a0, 0x3B0
    li t0, -1
    csrw 0x3B0, t0
    csrr a1, 0x3B0
    CHECK(a0, a1, 14)
    // ...and pmpcfg0's r0 byte stays RWX|L.
    csrr a0, 0x3A0
    andi a0, a0, 0xFF
    CHECKI(a0, RWX_L, 14)

    // ---- Part B: below M, an unmatched access is denied ----------------
    // 15: in M a load from an address no region covers passes (M allows an
    //     unmatched access)...
    li a2, 0x80000000
    li s9, -1
    ld a4, 0(a2)
    NOTRAP(15)
    // ...then in S the same load is a load access fault (5), taken in M
    //    (not delegated).
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_b
    csrw mepc, t0
    mret
s_b:
    li a2, 0x80000000
    TRAP(1, 5, 15, ld a4, 0(a2))
    TO_M

    // ---- Part C: a PTE read the walker makes is PMP-denied -------------
    // 16: under Sv39, a load through PAGE(1) walks root (allowed) and l1
    //     (allowed) and reads l0, whose page is r9 (no permission): the PTE
    //     read is a load access fault (5), not a page fault.
    la t0, root
    srli t0, t0, 12
    li t1, 8 << 60
    or t0, t0, t1
    csrw satp, t0
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_c
    csrw mepc, t0
    mret
s_c:
    li a2, PAGE(1)
    TRAP(1, 5, 16, ld a4, 0(a2))
    TO_M
    csrw satp, zero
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
page_rwx:
    .dword 0x1111
    .zero 4088
page_ro:
    .dword 0x2222
    .zero 4088
page_none:
    .dword 0x3333
    .zero 4088
page_nox:
    .dword 0x4444
    .zero 4088
page_tor:
    .dword 0x5555
    .zero 8184            // this page and the next (outside the TOR range)
page_low:
    .dword 0x6666
    .zero 4088
page_byp:
    .dword 0x7777
    .zero 4088
    .balign 8
na4_word:
    .word 0x8888
    .word 0
