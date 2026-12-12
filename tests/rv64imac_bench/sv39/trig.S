// Hardware triggers (Sdtrig), built with TRIGGERS >= 2. Checks the
// tselect / tdata1 / tdata2 / tinfo CSRs and that a type-2 mcontrol
// trigger fires a breakpoint (cause 3) on an execute-address match, a
// load-address match, a store-address match and a 64-bit store-data
// match, each with the right xtval, and that a non-matching access does
// not fire. Also that `action` cannot become 1 (enter debug) without
// debug mode, and that an unselected trigger is independent.
//
// Every trigger here uses action 0 (a breakpoint exception into the
// machine handler, which resumes at s8 past the trapping instruction, so
// no handler needs to disable the trigger to avoid a re-fire). The
// program halts with the number of the first check that fails, or 0.
#include "rv64sv.h"

#define CSR_TSELECT 0x7a0
#define CSR_TDATA1  0x7a1
#define CSR_TDATA2  0x7a2
#define CSR_TINFO   0x7a4

// mcontrol (type 2) tdata1 writable fields.
#define T_LOAD    (1 << 0)
#define T_STORE   (1 << 1)
#define T_EXEC    (1 << 2)
#define T_U       (1 << 3)
#define T_S       (1 << 4)
#define T_M       (1 << 6)
#define T_SELECT  (1 << 19)
#define T_ACTION1 (1 << 12)
#define T_DMODE   (1 << 59)
#define TYPE2     0x2000000000000000

    .section .text.start
    .globl _start
_start:
    li a7, 0
    la t0, m_handler
    csrw mtvec, t0
    la t0, s_handler
    csrw stvec, t0
    NARROW_READS
    li s9, -1

    // 1: tinfo advertises type 2 (bit 2).
    csrr t0, CSR_TINFO
    CHECKI(t0, 0x4, 1)

    // 2, 3: tselect is WARL over the built triggers (0 and 1 here).
    li t0, 1
    csrw CSR_TSELECT, t0
    csrr t1, CSR_TSELECT
    CHECKI(t1, 1, 2)
    csrw CSR_TSELECT, zero
    csrr t1, CSR_TSELECT
    CHECKI(t1, 0, 3)

    // 4: an untouched trigger reads back a disabled type-2 mcontrol.
    csrr t0, CSR_TDATA1
    li t1, TYPE2
    CHECK(t0, t1, 4)

    // 5: action cannot be set to 1 (enter debug) without debug mode, and
    // dmode stays 0; the writable match fields take and type reads 2.
    li t0, TYPE2 | T_EXEC | T_M | T_ACTION1 | T_DMODE
    csrw CSR_TDATA1, t0
    csrr t1, CSR_TDATA1
    li t2, TYPE2 | T_EXEC | T_M
    CHECK(t1, t2, 5)

    // ---- execute-address trigger --------------------------------------
    // 6, 7, 8: trigger 0 fires cause 3 on fetching trg_exec, with mepc and
    // mtval the instruction address, before it executes.
    csrw CSR_TSELECT, zero
    la t0, trg_exec
    csrw CSR_TDATA2, t0
    li t0, TYPE2 | T_EXEC | T_M
    csrw CSR_TDATA1, t0
    la s8, 6f
    li s9, -1
    li a1, 0
trg_exec:
    li a1, 1                    // must NOT execute: the trigger fires first
    FAIL(6)
6:
    li t6, 6; li t5, 3; bne s9, t5, fail    // cause 3
    li t5, 1; bne s5, t5, fail              // machine handler
    CHECKI(a1, 0, 6)                        // the guarded instruction was skipped
    la t5, trg_exec
    CHECK(s10, t5, 7)                       // mepc = the instruction
    CHECK(s11, t5, 8)                       // mtval = the instruction
    csrw CSR_TDATA1, zero                   // disable it

    // ---- load-address trigger -----------------------------------------
    // 9, 10: a load of the armed address fires cause 3, mtval the address.
    la a0, trg_slot
    csrw CSR_TDATA2, a0
    li t0, TYPE2 | T_LOAD | T_M
    csrw CSR_TDATA1, t0
    la s8, 9f
    li s9, -1
    ld t1, 0(a0)                // fires before the load
    FAIL(9)
9:
    li t6, 9; li t5, 3; bne s9, t5, fail
    CHECK(s11, a0, 10)          // mtval = the data address
    // 11: a load of a different address does NOT fire.
    la t0, trg_slot2
    li s9, -1
    ld t1, 0(t0)
    NOTRAP(11)
    csrw CSR_TDATA1, zero

    // ---- store-address trigger ----------------------------------------
    // 12, 13: a store to the armed address fires cause 3, mtval the address.
    la a0, trg_slot
    csrw CSR_TDATA2, a0
    li t0, TYPE2 | T_STORE | T_M
    csrw CSR_TDATA1, t0
    la s8, 12f
    li s9, -1
    sd zero, 0(a0)              // fires before the store
    FAIL(12)
12:
    li t6, 12; li t5, 3; bne s9, t5, fail
    CHECK(s11, a0, 13)
    csrw CSR_TDATA1, zero
    // 14: the store was suppressed (trg_slot keeps its old value).
    la a0, trg_slot
    ld t1, 0(a0)
    li t5, 0x1122334455667788
    CHECK(t1, t5, 14)

    // ---- store-data trigger -------------------------------------------
    // 15: a 64-bit store whose value matches tdata2 fires (select = 1).
    li a2, 0xCAFEF00DBEEF1234
    csrw CSR_TDATA2, a2
    li t0, TYPE2 | T_STORE | T_SELECT | T_M
    csrw CSR_TDATA1, t0
    la a0, trg_slot2
    la s8, 15f
    li s9, -1
    sd a2, 0(a0)               // the value matches: fires
    FAIL(15)
15:
    li t6, 15; li t5, 3; bne s9, t5, fail
    // 16: a store of a non-matching value does NOT fire.
    li s9, -1
    sd zero, 0(a0)
    NOTRAP(16)
    csrw CSR_TDATA1, zero

    // ---- an unselected trigger is independent -------------------------
    // 17: arm trigger 1 for an execute match, leave trigger 0 disabled,
    // and confirm trigger 1 fires.
    li t0, 1
    csrw CSR_TSELECT, t0
    la t0, trg_exec2
    csrw CSR_TDATA2, t0
    li t0, TYPE2 | T_EXEC | T_M
    csrw CSR_TDATA1, t0
    la s8, 17f
    li s9, -1
trg_exec2:
    nop
    FAIL(17)
17:
    li t6, 17; li t5, 3; bne s9, t5, fail
    csrw CSR_TDATA1, zero
    csrw CSR_TSELECT, zero

    // ---- address match through an offset ------------------------------
    // The core compares rs1 and the immediate with tdata2 without adding
    // them first, so the address is reached here through offsets whose
    // sum carries: 18 a load at +2040, 19 a store at -2048, each firing
    // with mtval the address, and 20 a load whose sum is the next
    // doubleword, which must not.
    la a0, trg_slot
    csrw CSR_TDATA2, a0
    li t0, TYPE2 | T_LOAD | T_STORE | T_M
    csrw CSR_TDATA1, t0
    addi t0, a0, -2040
    la s8, 18f
    li s9, -1
    ld t1, 2040(t0)             // fires before the load
    FAIL(18)
18:
    li t6, 18; li t5, 3; bne s9, t5, fail
    CHECK(s11, a0, 18)
    li t0, 2048
    add t0, a0, t0
    la s8, 19f
    li s9, -1
    sd zero, -2048(t0)          // fires before the store
    FAIL(19)
19:
    li t6, 19; li t5, 3; bne s9, t5, fail
    CHECK(s11, a0, 19)
    addi t0, a0, -2032
    li s9, -1
    ld t1, 2040(t0)             // trg_slot + 8: no match
    NOTRAP(20)
    csrw CSR_TDATA1, zero

    j pass

    .balign 8
trg_slot:  .dword 0x1122334455667788
trg_slot2: .dword 0x0

    HANDLERS
