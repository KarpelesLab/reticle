// PMP (physical memory protection), built with PMP_REGIONS=16: the four
// matching modes (OFF, TOR, NA4, NAPOT), the R/W/X and L (lock) bits, the
// lowest-numbered match winning, M bypassing an unlocked match, an access
// matching nothing allowed in M and denied below M, a fetch denied execute,
// the walker's PTE read denied, and pmpaddr/pmpcfg locking (WARL). Then
// what the core's registered fetch check rests on: a page whose decision
// is not uniform (a region boundary inside it) is fetched into up to the
// boundary and faults on the first denied doubleword, run into or jumped
// to within the page; a translated fetch that jumps to another page is
// checked against that page, not the one it left; and the instruction
// after a PMP CSR write is fetched under it. Then what the PMP decisions
// kept beside the data TLB's entries rest on: a translated access through
// a 4 KiB page, a megapage and a gigapage, each checked twice (the second
// time on the entry's kept decision); a range a region boundary crosses,
// whose accesses must each go to the matcher; an entry refilled with
// another page, which must not keep the page's before it; a PMP CSR write,
// after which no kept decision may be used; and an access in M, which
// must not use one.
//
// A PMP denial is the access fault of the kind: 1 instruction, 5 load, 7
// store/AMO; `mtval` is the faulting virtual address. Every check is
// numbered; the program halts with the first that fails, or 0.
#include "rv64sv.h"

#define KBASE   0xFFFFFFC000000000
#define PAGE(n) (KBASE + (n) * 0x1000)
// Part E's mappings: 4 KiB pages through l0b, at KBASE + 2 MiB; a megapage
// onto physical 0 and one onto physical 2 MiB, which no region touches;
// and a gigapage at 2 GiB onto physical 1 GiB, which no region touches.
#define VPG(n)  (KBASE + 0x200000 + (n) * 0x1000)
#define VMEG    (KBASE + 0x400000)
#define VMEG2   (KBASE + 0x600000)
#define VGIG    0x80000000
#define DRW     (PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
// Long enough for the scan that finds an entry's PMP decision to end
// (a region a clock, sixteen at most).
#define SETTLE  li t0, 24; 95: addi t0, t0, -1; bnez t0, 95b
// From M back into S, at `label`.
#define TO_S_AT(label) li t0, MPP_S; csrw mstatus, t0; la t0, label; csrw mepc, t0; mret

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

#define RW_NAPOT 0x1B         // unlocked, read and write, no execute, NAPOT
#define NONE_NAPOT 0x18       // unlocked, no permission, NAPOT
// pmpcfg2, r15..r8, with r10's byte `r10`: OFF until check 20 locks it;
// and with r14's byte `r14` too (check 31 changes it).
#define PMPCFG2R(r10, r14) ((RWX_L<<56)|((r14)<<48)|(NONE_L<<40)|(RW_NAPOT<<32) \
                            |(NONE_L<<24)|((r10)<<16)|(NONE_L<<8)|RWX_L)
#define PMPCFG2(r10) PMPCFG2R(r10, R_NAPOT)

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
    PTE(l1, 1, l0b, PTE_V)
    PTE(l0b, 0, page_rwx, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    PTE(l0b, 2, page_ro, DRW)
    PTE(l0b, 3, page_byp, DRW)
    PTE(l0b, 4, page_tor, DRW)
    PTE(l0b, 5, page_tor2, DRW)
    PTE(l0b, 6, page_split, DRW)
    PTE(l0b, 7, page_none, DRW)
    PTE(l0b, 8, page_nox, DRW)
    PTE(l0b, 9, root, DRW)
    PTE(l0b, 10, l1, DRW)
    PTE(l0b, 11, page_low, DRW)
    PTE_RAW(l1, 2, DRW)                          // megapage onto physical 0
    PTE_RAW(l1, 3, (0x200 << 10) | DRW)          // megapage onto physical 2 MiB
    PTE_RAW(root, 2, (0x40000 << 10) | DRW)      // gigapage onto physical 1 GiB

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
    PMPNAPOT(0x3BA, page_lock)                   // r10 NAPOT page_lock (OFF until 20)
    la t0, split_deny; srli t0, t0, 2; ori t0, t0, 0xFF; csrw 0x3BB, t0  // r11 NAPOT 2 KiB
    PMPNAPOT(0x3BC, page_sx)                     // r12 NAPOT page_sx, unlocked, RW
    la t0, split2_deny; srli t0, t0, 2; ori t0, t0, 0xFF; csrw 0x3BD, t0  // r13 NAPOT 2 KiB
    PMPNAPOT(0x3BE, page_byp)                    // r14 NAPOT page_byp, unlocked
    li t0, 0x1FFFF; csrw 0x3BF, t0               // r15 NAPOT [0, 1 MiB)
    // pmpcfg0: r7..r0, pmpcfg2: r15..r8.
    li t0, (NONE_L<<56)|(NA4_R_L<<48)|(TOR_R_L<<40)|(0<<32)|(RW_L<<24)|(NONE_L<<16)|(R_L<<8)|RWX_L
    csrw 0x3A0, t0
    li t0, PMPCFG2(0)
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
    // 23: a translated load is checked on its physical address, not its
    //     virtual one: KBASE + 2 MiB maps (through l0b, which r15 allows)
    //     to page_rwx, which r0 allows, while the virtual address matches
    //     no region, which S may not touch. (The matcher takes an
    //     untranslated access's address in X; a translated one's is not
    //     known there.)
    li a2, KBASE + 0x200000
    la s8, 98f
    li s9, -1
    ld a4, 0(a2)
98:
    NOTRAP(23)
    CHECKI(a4, 0x55, 23)        // what check 1 stored

    // ---- Part E: PMP decisions kept beside the data TLB's entries ------
    // Each entry's decision is found after a walk fills it, so an access
    // checked twice here is checked first by the matcher and then on the
    // entry (the trap between them gives the scan time to end).
    // 24: page_ro (r1, R) through a 4 KiB page: a store is a store access
    //     fault (7), twice, and a load passes, twice.
    li a3, 0x55
    li a2, VPG(2)
    TRAP(1, 7, 24, sd a3, 0(a2))
    li a2, VPG(2)
    TRAP(1, 7, 24, sd a3, 0(a2))
    li a2, VPG(2)
    li s9, -1
    ld a4, 0(a2)
    SETTLE
    ld a5, 0(a2)
    NOTRAP(24)
    CHECKI(a4, 0x2222, 24)
    CHECKI(a5, 0x2222, 24)
    // 25: page_none (r2) through a 4 KiB page: a load faults (5), twice,
    //     and a store (7).
    li a2, VPG(7)
    TRAP(1, 5, 25, ld a4, 0(a2))
    li a2, VPG(7)
    TRAP(1, 5, 25, ld a4, 0(a2))
    li a2, VPG(7)
    TRAP(1, 7, 25, sd a3, 0(a2))
    // 26: page_tor (r5, TOR, R over exactly that page): a load passes and
    //     a store faults (7), twice each. The page after it, which r5's
    //     top only reaches, is r15's (RWX): stores to it pass, twice.
    li a2, VPG(4)
    li s9, -1
    ld a4, 0(a2)
    SETTLE
    ld a5, 0(a2)
    NOTRAP(26)
    CHECKI(a4, 0x5555, 26)
    CHECKI(a5, 0x5555, 26)
    li a2, VPG(4)
    TRAP(1, 7, 26, sd a3, 0(a2))
    li a2, VPG(4)
    TRAP(1, 7, 26, sd a3, 0(a2))
    li a2, VPG(5)
    li s9, -1
    sd a3, 0(a2)
    SETTLE
    sd a3, 8(a2)
    ld a4, 8(a2)
    NOTRAP(26)
    CHECKI(a4, 0x55, 26)
    // 27: page_split through a 4 KiB page: r11 (no permission, 2 KiB)
    //     covers its second half and r15 (RWX) the rest, so neither can
    //     decide for the page: a load from the second half faults (5) and
    //     one from the first passes, twice each.
    li a2, VPG(6) + 0x800
    TRAP(1, 5, 27, ld a4, 0(a2))
    li a2, VPG(6)
    li s9, -1
    ld a4, 0(a2)
    NOTRAP(27)
    li a2, VPG(6) + 0x800
    TRAP(1, 5, 27, ld a4, 0(a2))
    li a2, VPG(6)
    li s9, -1
    ld a4, 0(a2)
    NOTRAP(27)
    // 28: the same through the megapage onto physical 0 and through the
    //     identity gigapage, each of which several regions cross: a load
    //     from page_rwx passes and one from page_none faults (5), twice
    //     each. (Taken as one page, the megapage's first, r15 would decide
    //     for all of it.)
    li t0, VMEG
    la a2, page_rwx
    add a2, a2, t0
    li s9, -1
    ld a4, 0(a2)
    NOTRAP(28)
    CHECKI(a4, 0x55, 28)
    li t0, VMEG
    la a2, page_none
    add a2, a2, t0
    TRAP(1, 5, 28, ld a4, 0(a2))
    li t0, VMEG
    la a2, page_rwx
    add a2, a2, t0
    li s9, -1
    ld a4, 0(a2)
    NOTRAP(28)
    li t0, VMEG
    la a2, page_none
    add a2, a2, t0
    TRAP(1, 5, 28, ld a4, 0(a2))
    la a2, page_rwx
    li s9, -1
    ld a4, 0(a2)
    NOTRAP(28)
    la a2, page_none
    TRAP(1, 5, 28, ld a4, 0(a2))
    la a2, page_rwx
    li s9, -1
    ld a4, 0(a2)
    NOTRAP(28)
    la a2, page_none
    TRAP(1, 5, 28, ld a4, 0(a2))
    // 29: the megapage onto physical 2 MiB and the gigapage onto 1 GiB,
    //     which no region touches, so S may touch nothing in them: loads
    //     fault (5), twice, and a store (7).
    li a2, VMEG2
    TRAP(1, 5, 29, ld a4, 0(a2))
    li a2, VMEG2
    TRAP(1, 5, 29, ld a4, 0(a2))
    li a2, VMEG2
    TRAP(1, 7, 29, sd a3, 0(a2))
    li a2, VGIG
    TRAP(1, 5, 29, ld a4, 0(a2))
    li a2, VGIG
    TRAP(1, 5, 29, ld a4, 0(a2))
    li a2, VGIG
    TRAP(1, 7, 29, sd a3, 0(a2))
    // 30: an entry refilled with another page does not keep the page's
    //     before it. Four pages whose decisions allow a store (page_rwx r0,
    //     page_nox r3, root and l1 r15) fill all four entries, then a
    //     store to page_byp (r14, R) walks into the oldest: it faults (7).
    //     Again with a load from page_byp first and the store right
    //     behind it, which enters M before the scan of page_byp has
    //     passed r14. And four pages whose decisions deny a store
    //     (page_ro, page_tor, page_none, page_low), then a store to
    //     page_rwx, which passes.
    sfence.vma
    li a2, VPG(0); ld a4, 0(a2); SETTLE
    li a2, VPG(8); ld a4, 0(a2); SETTLE
    li a2, VPG(9); ld a4, 0(a2); SETTLE
    li a2, VPG(10); ld a4, 0(a2); SETTLE
    li a2, VPG(3)
    TRAP(1, 7, 30, sd a3, 0(a2))
    sfence.vma
    li a2, VPG(0); ld a4, 0(a2); SETTLE
    li a2, VPG(8); ld a4, 0(a2); SETTLE
    li a2, VPG(9); ld a4, 0(a2); SETTLE
    li a2, VPG(10); ld a4, 0(a2); SETTLE
    li a2, VPG(3)
    TRAP(1, 7, 30, ld a4, 0(a2); sd a3, 0(a2))
    CHECK(s11, a2, 30)
    sfence.vma
    li a2, VPG(2); ld a4, 0(a2); SETTLE
    li a2, VPG(4); ld a4, 0(a2); SETTLE
    li a2, VPG(7)
    TRAP(1, 5, 30, ld a4, 0(a2))
    SETTLE
    li a2, VPG(11)
    TRAP(1, 5, 30, ld a4, 0(a2))
    SETTLE
    li a2, VPG(0)
    li s9, -1
    sd a3, 0(a2)
    NOTRAP(30)
    // 33: a scan compares only a region it has read for its own range.
    //     The scan of page_byp (r14, R) ends at r14 with r15 (RWX, over
    //     everything) already read; walked again after an SFENCE.VMA by a
    //     load, a store right behind the load still faults (7), while the
    //     new scan is still on its way to r14.
    sfence.vma
    li a2, VPG(3)
    ld a4, 0(a2)
    SETTLE
    sfence.vma
    li a2, VPG(3)
    TRAP(1, 7, 33, ld a4, 0(a2); sd a3, 0(a2))
    // 31: a PMP CSR write leaves no kept decision, with no SFENCE.VMA:
    //     page_byp (r14, unlocked, R) takes loads and not stores, twice
    //     each; with r14 made RW in M, a store to it passes and reads back;
    //     with r14 made no permission, a load from it faults (5).
    li a2, VPG(3)
    li s9, -1
    ld a4, 0(a2)
    SETTLE
    ld a4, 0(a2)
    NOTRAP(31)
    li a2, VPG(3)
    TRAP(1, 7, 31, sd a3, 0(a2))
    li a2, VPG(3)
    TRAP(1, 7, 31, sd a3, 0(a2))
    TO_M
    li t0, PMPCFG2R(0, RW_NAPOT)
    csrw 0x3A2, t0
    TO_S_AT(s_f)
s_f:
    li a2, VPG(3)
    li a3, 0x31
    li s9, -1
    sd a3, 0(a2)
    ld a4, 0(a2)
    NOTRAP(31)
    CHECKI(a4, 0x31, 31)
    TO_M
    li t0, PMPCFG2R(0, NONE_NAPOT)
    csrw 0x3A2, t0
    TO_S_AT(s_g)
s_g:
    li a2, VPG(3)
    TRAP(1, 5, 31, ld a4, 0(a2))
    TO_M
    li t0, PMPCFG2(0)
    csrw 0x3A2, t0
    // 32: and an access in M uses no kept decision: S's loads from the
    //     gigapage at 2 GiB left an entry for 2 GiB denying everything,
    //     and M (untranslated, still under that satp) loads from 2 GiB,
    //     which no region matches and M may: it passes.
    TO_S_AT(s_h)
s_h:
    li a2, VGIG
    TRAP(1, 5, 32, ld a4, 0(a2))
    SETTLE
    TO_M
    li a2, VGIG
    li s9, -1
    ld a4, 0(a2)
    NOTRAP(32)

    // ---- Part D: the fetch's registered check --------------------------
    // 17: under Sv39 (the identity gigapage), S jumps from code that may
    //     execute to page_sx, r12 (unlocked, RW, no X): the fetch there is
    //     an instruction access fault (1) at page_sx. The check is made on
    //     the page the fetch translates to; one made on the page it left
    //     would let it run.
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_d
    csrw mepc, t0
    mret
s_d:
    TRAP(1, 1, 17, la t3, page_sx; jr t3)
    la a2, page_sx
    CHECK(s10, a2, 17)
    TO_M
    csrw satp, zero
    // 18: page_split's second half is r11 (no permission, locked), its
    //     first half r15 (RWX): a page whose decision is not uniform. Run
    //     into the boundary through no-ops, from each of the six before
    //     it, the fetch faults (1) on the first doubleword past it, not
    //     before. (Entered one doubleword short, the fetch asks for the
    //     denied one in the clock after the first: a check kept across
    //     that push would let it through.)
    la s4, split_deny
    li s2, 6
71: addi s4, s4, -4
    TRAP(1, 1, 18, mv t3, s4; jr t3)
    la a2, split_deny
    CHECK(s10, a2, 18)
    CHECK(s11, a2, 18)
    addi s2, s2, -1
    bnez s2, 71b
    // 21: the same at page_split2's boundary (r13), run into through
    //     loads of page_rwx, entered at each of the thirty-two before it:
    //     the fetch's per-doubleword check shares a matcher with M's, and
    //     must not take the answer M's loads (allowed) got for its own.
    la a2, page_rwx
    la s4, split2_deny
    li s2, 32
72: addi s4, s4, -4
    TRAP(1, 1, 21, mv t3, s4; jr t3)
    la a2, split2_deny
    CHECK(s10, a2, 21)
    CHECK(s11, a2, 21)
    la a2, page_rwx
    addi s2, s2, -1
    bnez s2, 72b
    // 22: and again in S through Sv39, each entry after an SFENCE.VMA, so
    //     that the loads walk while the fetch nears the boundary: the
    //     walker shares the matcher the fetch's per-doubleword check uses,
    //     and the fetch must not take the answer a PTE read got.
    la t0, root
    srli t0, t0, 12
    li t1, 8 << 60
    or t0, t0, t1
    csrw satp, t0
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_e
    csrw mepc, t0
    mret
s_e:
    la s4, split2_deny
    li s2, 32
73: addi s4, s4, -4
    la a2, page_rwx
    sfence.vma
    TRAP(1, 1, 22, mv t3, s4; jr t3)
    la a2, split2_deny
    CHECK(s10, a2, 22)
    addi s2, s2, -1
    bnez s2, 73b
    TO_M
    csrw satp, zero
    // 19: and a jump within the page from its first half into its second
    //     faults at the target.
    TRAP(1, 1, 19, la t3, split_jump; jr t3)
    la a2, split_target
    CHECK(s10, a2, 19)
    CHECK(s11, a2, 19)
    // 20: the fetch after a PMP CSR write sees it: page_lock locks r10 (no
    //     permission) over itself, and the very next instruction is an
    //     instruction access fault (1), as a synchronous check makes it.
    //     (The core refetches after a PMP write for this; the Privileged
    //     spec would also allow a hart with paging to need an SFENCE.VMA
    //     first.) Last, because r10 stays locked.
    li t0, PMPCFG2(NONE_L)
    TRAP(1, 1, 20, la t3, page_lock; jr t3)
    la a2, page_lock
    addi a2, a2, 4
    CHECK(s10, a2, 20)
    CHECK(s11, a2, 20)
    j pass

    HANDLERS

    // The code pages Part D fetches from, with no compressed instructions
    // so that each lands where its comment says.
    .option push
    .option norvc
    .balign 4096
page_split:
    .skip 0x700
split_jump:                     // page_split + 0x700
    j split_target
    .skip 0x7E8 - 0x704
split_run:                      // page_split + 0x7E8: six no-ops
    .rept 6
    nop
    .endr
split_deny:                     // page_split + 0x800
    li t6, 18
    j fail
    .skip 0x900 - 0x808
split_target:                   // page_split + 0x900
    li t6, 19
    j fail
    .balign 4096
page_split2:                    // the same boundary, r13, run into by loads
    .skip 0x780
split_loads:                    // page_split2 + 0x780: 32 loads from a2
    .rept 32
    ld t0, 0(a2)
    .endr
split2_deny:                    // page_split2 + 0x800
    li t6, 21
    j fail
    .balign 4096
page_sx:
    li t6, 17
    j fail
    .balign 4096
page_lock:
    csrw 0x3A2, t0
    .rept 16
    nop
    .endr
    li t6, 20
    j fail
    .balign 4096
    .option pop

    .data
    .balign 4096
root:
    .zero 4096
l1:
    .zero 4096
l0:
    .zero 4096
l0b:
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
    .zero 4088
page_tor2:                // the next page, outside the TOR range
    .zero 4096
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
