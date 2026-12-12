// Sv39: a page table built in memory, code and data reached through it
// at virtual addresses, every page-fault cause with its tval, SUM, MXR,
// A and D (Svade: a fault, never a hardware update), SFENCE.VMA after a
// PTE change, a 1 GiB and a 2 MiB superpage, misaligned superpages, a U
// page executed from S, an instruction straddling into an unmapped page,
// non-canonical addresses, MPRV, and the satp WARL.
//
// The S code runs at its physical address through an identity gigapage;
// everything else is reached through the kernel-style addresses below.
//
// Every check is numbered; the program halts with the number of the
// first that fails, or 0.
#include "rv64sv.h"

// VPN[2] = 0x100: VA 0xFFFFFFC000000000, as a Linux kernel places itself.
#define KBASE  0xFFFFFFC000000000
#define PAGE(n) (KBASE + (n) * 0x1000)
#define MEGA   (KBASE + 0x400000)
#define BADMEGA (KBASE + 0x600000)

    .section .text.start
    .globl _start
_start:
    la t0, m_handler
    csrw mtvec, t0
    la t0, s_handler
    csrw stvec, t0
    NARROW_READS
    li s9, -1

    // ---- the tables, built in M ------------------------------------------
    // root[0]: identity gigapage over PA 0..1 GiB, S, RWX.
    PTE_RAW(root, 0, PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D)
    // root[3]: identity gigapage over the devices at 0xC0000000.., RW.
    PTE_RAW(root, 3, (0xC0000000 >> 2) | PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    // root[2]: a gigapage whose PPN is 2 MiB aligned only: misaligned.
    PTE_RAW(root, 2, (0x200000 >> 2) | PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    // root[0x100] -> l1, l1[0] -> l0.
    PTE(root, 0x100, l1, PTE_V)
    PTE(l1, 0, l0, PTE_V)
    // l1[2]: a megapage over PA 0..2 MiB, RWX.
    PTE_RAW(l1, 2, PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D)
    // l1[3]: a megapage whose PPN is not 2 MiB aligned.
    PTE(l1, 3, page_a, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    // l0, one 4 KiB page each:
    PTE(l0, 1, page_a, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    //  [2] invalid
    PTE(l0, 3, page_a, PTE_V | PTE_R | PTE_A)                       // read-only
    PTE(l0, 4, page_a, PTE_V | PTE_R | PTE_W | PTE_D)               // A clear
    PTE(l0, 5, page_a, PTE_V | PTE_R | PTE_W | PTE_A)               // D clear
    PTE(l0, 6, page_a, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)       // to be moved
    PTE(l0, 7, page_a, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D | PTE_U) // user
    PTE(l0, 8, page_a, PTE_V | PTE_X | PTE_A)                       // execute only
    PTE(l0, 9, xpage, PTE_V | PTE_R | PTE_X | PTE_A)                // code
    //  [10] invalid: the page after the code page
    PTE(l0, 11, xpage, PTE_V | PTE_R | PTE_X | PTE_A | PTE_U)       // user code
    PTE(l0, 12, page_a, PTE_V | PTE_W | PTE_A | PTE_D)              // W without R
    PTE(l0, 13, page_a, PTE_V)                                      // pointer at level 0
    PTE(l0, 14, page_a, PTE_V | PTE_R | PTE_A)
    // For checks 74 to 76: PAGE(32) and PAGE(33), side by side, on
    // page_b and page_a; l1[4], a megapage over PA 0..2 MiB, and l1[5]
    // after it, through l0 again, whose l0[0] is page_b.
    PTE(l0, 32, page_b, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    PTE(l0, 33, page_a, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    PTE(l0, 0, page_b, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    PTE_RAW(l1, 4, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    PTE(l1, 5, l0, PTE_V)
    la t1, l0
    ld t0, 14 * 8(t1)
    li t2, 1 << 60                                                  // a reserved bit (60:54)
    or t0, t0, t2
    sd t0, 14 * 8(t1)

    // 1: satp takes Sv39 and the root.
    la t0, root
    srli t0, t0, 12
    li t1, 8 << 60
    or s7, t0, t1
    csrw satp, s7
    csrr t1, satp
    CHECK(t1, s7, 1)
    // 2: a write of Sv48 has no effect at all.
    li t0, (9 << 60) | 0x123
    csrw satp, t0
    csrr t1, satp
    CHECK(t1, s7, 2)
    // 3: M is not translated: page_a by its physical address.
    la t0, page_a
    ld t1, 0(t0)
    CHECKI(t1, 0x1111, 3)

    // ---- into S --------------------------------------------------------
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_1
    csrw mepc, t0
    mret
s_1:
    // 4: a 4 KiB page through all three levels.
    li t0, PAGE(1)
    ld t1, 0(t0)
    CHECKI(t1, 0x1111, 4)
    // 5: a store through it lands in page_a.
    li t2, 0x2222
    sd t2, 8(t0)
    la t3, page_a
    ld t1, 8(t3)
    CHECKI(t1, 0x2222, 5)
    // 6: the megapage reaches page_a at its physical offset.
    la t3, page_a
    li t0, MEGA
    add t0, t0, t3
    ld t1, 8(t0)
    CHECKI(t1, 0x2222, 6)
    // 7: and code runs through it.
    la t0, func
    li t1, MEGA
    add t0, t0, t1
    li a0, 0
    jalr t0
    CHECKI(a0, 0x55, 7)
    // 8: the devices' gigapage: a store to DEV_ARM reads back nothing,
    // but it must not fault.
    li s9, -1
    li t0, DEV_ARM
    sd zero, 0(t0)
    NOTRAP(8)

    // ---- each fault, in M (nothing delegated yet) -------------------------
    // 9, 10: misaligned megapage.
    li t3, BADMEGA + 0x10
    TRAP(1, 13, 9, ld t1, 0x10(t3))
    li t4, BADMEGA + 0x20
    CHECK(s11, t4, 10)
    // 11, 12: misaligned gigapage.
    li t3, 0x80000000
    TRAP(1, 13, 11, ld t1, 8(t3))
    li t4, 0x80000008
    CHECK(s11, t4, 12)
    // 13, 14: an invalid PTE, with the offset in stval.
    li t3, PAGE(2)
    TRAP(1, 13, 13, ld t1, 0x18(t3))
    li t4, PAGE(2) + 0x18
    CHECK(s11, t4, 14)
    // 15, 16: a store to a read-only page; the load is fine.
    li t3, PAGE(3)
    TRAP(1, 15, 15, sd zero, 0(t3))
    CHECK(s11, t3, 16)
    li s9, -1
    ld t1, 0(t3)
    NOTRAP(17)
    // 18, 19: A clear faults a load and a store.
    li t3, PAGE(4)
    TRAP(1, 13, 18, ld t1, 0(t3))
    TRAP(1, 15, 19, sd zero, 0(t3))
    // 20, 21: D clear: the load is fine, the store faults.
    li t3, PAGE(5)
    li s9, -1
    ld t1, 0(t3)
    NOTRAP(20)
    TRAP(1, 15, 21, sd zero, 0x10(t3))
    // 22: so is an AMO, which is a store.
    TRAP(1, 15, 22, amoadd.d t1, zero, (t3))
    // 23: and LR is a load, which may.
    li s9, -1
    lr.d t1, (t3)
    NOTRAP(23)
    // 24: software sets D (Svade) and fences; the store now works.
    la t0, l0
    ld t1, 5 * 8(t0)
    ori t1, t1, PTE_D
    sd t1, 5 * 8(t0)
    sfence.vma
    li t3, PAGE(5)
    li s9, -1
    li t2, 0x5555
    sd t2, 0x10(t3)
    NOTRAP(24)
    la t0, page_a
    ld t1, 0x10(t0)
    CHECKI(t1, 0x5555, 25)

    // ---- SFENCE.VMA after moving a page --------------------------------------
    li t3, PAGE(6)
    ld t1, 0(t3)
    CHECKI(t1, 0x1111, 26)
    PTE(l0, 6, page_b, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    sfence.vma
    li t3, PAGE(6)
    ld t1, 0(t3)
    CHECKI(t1, 0xBBBB, 27)

    // ---- Svinval: SINVAL.VMA flushes, the ordering fences are no-ops ------
    // PAGE(6)->page_b is cached now. Move it back to page_a and drop the
    // stale entry with SINVAL.VMA (rs1=rs2=0, a full flush): 0x1111 proves
    // SINVAL.VMA invalidated like SFENCE.VMA.
    PTE(l0, 6, page_a, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    .word 0x16000073            // sinval.vma
    li t3, PAGE(6)
    ld t1, 0(t3)
    CHECKI(t1, 0x1111, 65)
    // 66: SFENCE.W.INVAL and SFENCE.INVAL.IR are legal no-ops in S.
    // s8 set so that, were either illegal, the handler returns here and
    // the NOTRAP catches it cleanly rather than resuming at a stale s8.
    la s8, 1f
    li s9, -1
    .word 0x18000073            // sfence.w.inval
    .word 0x18100073            // sfence.inval.ir
1:  NOTRAP(66)

    // ---- an offset that carries the address into the next page -------------
    // The data TLB is looked up on rs1 and the offset, not on their sum,
    // so these reach a page through an offset whose sum carries into, or
    // borrows from, the page number, with the page rs1 is in already in
    // the TLB, mapped elsewhere. Markers at the last doubleword of each
    // physical page: page_a's 0xA0A0, page_b's 0xB0B0.
    li t0, PAGE(1) + 0x800
    li t1, 0xA0A0
    sd t1, 0x7F8(t0)
    li t0, PAGE(32) + 0x800
    li t1, 0xB0B0
    sd t1, 0x7F8(t0)
    // 74: from the last doubleword of PAGE(32) (page_b), +8 is PAGE(33)'s
    //     first (page_a's 0x1111).
    li t0, PAGE(32) + 0xFF8
    ld t1, 8(t0)
    CHECKI(t1, 0x1111, 74)
    // 75: from PAGE(33)'s first doubleword, -8 is PAGE(32)'s last.
    li t0, PAGE(33)
    ld t1, -8(t0)
    CHECKI(t1, 0xB0B0, 75)
    // 76: the megapage at l1[4] (PA 0..2 MiB) in the TLB, entered at an
    //     address whose level-0 index has its top bit set; from its last
    //     doubleword, +8 is the first of the next megapage, l1[5]'s l0[0]:
    //     page_b's 0xBBBB.
    li t0, KBASE + 0x800000 + 0x100000
    ld t1, 0(t0)
    li t0, KBASE + 0xA00000 - 8
    ld t1, 8(t0)
    CHECKI(t1, 0xBBBB, 76)

    // ---- Svnapot: a 64 KiB NAPOT leaf over sixteen pages ----------------
    // l0[16..31] all hold one NAPOT PTE (N set, ppn[3:0]=1000) for the
    // 64 KiB napot_region. PAGE(16+k) maps to its k-th 4 KiB sub-page.
    la t0, napot_region
    srli t0, t0, 12
    ori t0, t0, 0x8             // ppn[3:0] = 1000, the only ratified encoding
    slli t0, t0, 10
    li t1, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D
    or t0, t0, t1
    li t2, 1 << 63             // N
    or t0, t0, t2
    la t1, l0
    addi t1, t1, 16 * 8
    li t5, 16
3:  sd t0, 0(t1)
    addi t1, t1, 8
    addi t5, t5, -1
    bnez t5, 3b
    sfence.vma
    // 67: sub-page 0 reaches napot_region + 0.
    li t3, PAGE(16)
    li t2, 0x6060
    sd t2, 0(t3)
    la t4, napot_region
    ld t1, 0(t4)
    CHECKI(t1, 0x6060, 67)
    // 68: sub-page 5 reaches napot_region + 5*0x1000 — the TLB entry that
    // sub-page 0 filled covers the whole 64 KiB block and takes ppn[3:0]
    // from the VA, so the store lands a page further on, not at offset 0.
    li t3, PAGE(16 + 5)
    li t2, 0x5555
    sd t2, 0(t3)
    la t4, napot_region
    li t5, 5 * 0x1000
    add t4, t4, t5
    ld t1, 0(t4)
    CHECKI(t1, 0x5555, 68)
    // 69: a wrong NAPOT encoding (N set, ppn[3:0] != 1000) is reserved.
    la t0, napot_region
    srli t0, t0, 12
    slli t0, t0, 10            // ppn[3:0] = 0
    li t1, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D
    or t0, t0, t1
    li t2, 1 << 63
    or t0, t0, t2
    la t1, l0
    sd t0, 32 * 8(t1)
    sfence.vma
    li t3, PAGE(32)
    TRAP(1, 13, 69, ld t1, 0(t3))

    // ---- Svpbmt: PBMT honoured only with menvcfg.PBMTE ------------------
    // l0[33]: page_a with PBMT = 01 (NC). PBMTE is clear, so it faults.
    la t0, page_a
    srli t0, t0, 12
    slli t0, t0, 10
    li t1, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D
    or t0, t0, t1
    li t2, 1 << 61            // PBMT = 01 (NC)
    or t0, t0, t2
    la t1, l0
    sd t0, 33 * 8(t1)
    sfence.vma
    // 70: a nonzero PBMT with PBMTE clear is reserved.
    li t3, PAGE(33)
    TRAP(1, 13, 70, ld t1, 0(t3))
    // Set menvcfg.PBMTE in M, return to S.
    TO_M
    li t0, 1 << 62
    csrs menvcfg, t0
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_pbmt
    csrw mepc, t0
    mret
s_pbmt:
    // 71, 72: now NC is accepted and behaves as PMA (page_a holds 0x1111).
    // s8 set so a (wrong) fault here resumes at the NOTRAP, not a stale s8.
    li t3, PAGE(33)
    la s8, 4f
    li s9, -1
    ld t1, 0(t3)
4:  NOTRAP(71)
    CHECKI(t1, 0x1111, 72)
    // 73: PBMT = 11 is reserved even with PBMTE set.
    la t0, page_a
    srli t0, t0, 12
    slli t0, t0, 10
    li t1, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D
    or t0, t0, t1
    li t2, 3 << 61           // PBMT = 11
    or t0, t0, t2
    la t1, l0
    sd t0, 34 * 8(t1)
    sfence.vma
    li t3, PAGE(34)
    TRAP(1, 13, 73, ld t1, 0(t3))

    // ---- SUM ------------------------------------------------------------
    li t3, PAGE(7)
    TRAP(1, 13, 28, ld t1, 0(t3))
    TRAP(1, 15, 29, sd zero, 0(t3))
    li t0, SSTATUS_SUM
    csrs sstatus, t0
    li s9, -1
    ld t1, 0(t3)
    sd t1, 0(t3)
    NOTRAP(30)
    // 31, 32, 33: but S never executes a U page, SUM or not; sepc and
    // stval are the target.
    li t3, PAGE(11)
    TRAP(1, 12, 31, jalr t3)
    CHECK(s11, t3, 32)
    CHECK(s10, t3, 33)
    li t0, SSTATUS_SUM
    csrc sstatus, t0

    // ---- MXR --------------------------------------------------------------
    li t3, PAGE(8)
    TRAP(1, 13, 34, ld t1, 0(t3))
    li t0, SSTATUS_MXR
    csrs sstatus, t0
    li s9, -1
    ld t1, 0(t3)
    NOTRAP(35)
    CHECKI(t1, 0x1111, 36)
    // 37: MXR makes nothing writable.
    TRAP(1, 15, 37, sd zero, 0(t3))
    li t0, SSTATUS_MXR
    csrc sstatus, t0

    // ---- instruction page faults ----------------------------------------
    // 38, 39: a page without X.
    li t3, PAGE(1)
    TRAP(1, 12, 38, jalr t3)
    CHECK(s11, t3, 39)
    // 40: code on a 4 KiB page runs.
    li t3, PAGE(9)
    li a0, 0
    jalr t3
    CHECKI(a0, 0x77, 40)
    // 41, 42, 43: an instruction whose second half is on the next,
    // unmapped page: sepc is the instruction, stval the second half.
    li t3, PAGE(9) + 0xFFE
    TRAP(1, 12, 41, jalr t3)
    CHECK(s10, t3, 42)
    li t4, PAGE(10)
    CHECK(s11, t4, 43)
    // 44, 45: a jump straight onto the unmapped page.
    TRAP(1, 12, 44, jalr t4)
    CHECK(s11, t4, 45)
    CHECK(s10, t4, 46)

    // ---- malformed PTEs -------------------------------------------------
    li t3, PAGE(12)
    TRAP(1, 13, 47, ld t1, 0(t3))
    li t3, PAGE(13)
    TRAP(1, 13, 48, ld t1, 0(t3))
    li t3, PAGE(14)
    TRAP(1, 13, 49, ld t1, 0(t3))

    // ---- non-canonical addresses ----------------------------------------
    li t3, 0x0000008000000000
    TRAP(1, 13, 50, ld t1, 0(t3))
    CHECK(s11, t3, 51)
    TRAP(1, 15, 52, sd t1, 0(t3))
    TRAP(1, 12, 53, jalr t3)
    CHECK(s11, t3, 54)

    // ---- page faults delegated to S, and U mode --------------------------
    TO_M
    li t0, (1 << 8) | (1 << 12) | (1 << 13) | (1 << 15)
    csrw medeleg, t0
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_2
    csrw mepc, t0
    mret
s_2:
    // 55, 56: taken in S now, with stval.
    li t3, PAGE(2)
    TRAP(2, 13, 55, ld t1, 0(t3))
    CHECK(s11, t3, 56)
    // 57..60: U runs the code page through its U mapping; the function's
    // return lands on an S page, which U may not execute: a fault in S
    // with stval the return address, and a0 says the function ran. a7 =
    // 83 makes S's handler stay in S rather than return to U.
    li a0, 0
    li a7, 83
    li t0, PAGE(11)
    csrw sepc, t0
    li t0, SSTATUS_SPP
    csrc sstatus, t0
    la ra, 1f
    la s8, 2f
    li s9, -1
    sret
1:  FAIL(57)
2:  CHECKI(s9, 12, 58)
    la t3, 1b
    CHECK(s11, t3, 59)
    CHECKI(a0, 0x77, 60)

    // ---- MPRV ---------------------------------------------------------------
    TO_M
    // 61: with MPRV and MPP = S, M's loads are translated as S's.
    li t0, MSTATUS_MPRV | MPP_S
    csrw mstatus, t0
    li t3, PAGE(1)
    ld t1, 0(t3)
    CHECKI(t1, 0x1111, 61)
    // 62: with MPP = U, an S page faults, and the fault is M's.
    li t0, MSTATUS_MPRV
    csrw mstatus, t0
    TRAP(1, 13, 62, ld t1, 0(t3))
    // 63: and a U page does not.
    li t0, MSTATUS_MPRV
    csrw mstatus, t0
    li t3, PAGE(7)
    li s9, -1
    ld t1, 0(t3)
    NOTRAP(63)
    csrw mstatus, zero

    // 64: back to Bare: S sees physical addresses again.
    csrw satp, zero
    li t0, MPP_S
    csrw mstatus, t0
    la t0, s_3
    csrw mepc, t0
    mret
s_3:
    la t0, page_b
    ld t1, 0(t0)
    CHECKI(t1, 0xBBBB, 64)
    j pass

    // A function reached through the megapage.
func:
    li a0, 0x55
    ret

    HANDLERS

    // The code page: a function at its start, and at its last two bytes
    // the first half of a four-byte instruction.
    .balign 4096
xpage:
    li a0, 0x77
    ret
    .skip 0xFFE - (. - xpage)
    .option push
    .option norvc
    addi a0, a0, 1
    .option pop
    .balign 4096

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
    // A 64 KiB naturally aligned region for the Svnapot leaf (ppn[3:0]=0).
    .balign 65536
napot_region:
    .zero 65536
