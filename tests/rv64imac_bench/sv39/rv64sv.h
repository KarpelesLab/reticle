// Shared by the directed S-mode and Sv39 programs in this directory,
// which tests/ip_rv64imac_sv39.rs assembles and runs on the bench.
//
// Each program checks itself and halts by writing a number to the
// bench's halt register: 0 when every check held, otherwise the number
// of the first check that did not. Halting always goes through an ECALL
// to the machine-mode handler with a7 = 99, so a program can fail from
// any privilege mode and under any translation.
//
// Register conventions, which every program keeps:
//   s3   the mepc of the last interrupt taken in M
//   s5   which handler ran last: 1 machine, 2 supervisor
//   s6   mstatus or sstatus as the handler found it
//   s8   where the handler resumes after an exception
//   s9   the cause the handler read (-1 if no trap)
//   s10  the epc the handler read
//   s11  the tval the handler read
//   t5, t6 scratch for the checks; t6 is the check number
//
// After an exception either handler returns to s8 in the mode it came
// from, except that ECALL with a7 = 77 (machine) or a7 = 83 (supervisor)
// stays in the handler's mode and jumps to s8 there. After an interrupt
// it clears the source and returns to the interrupted instruction.

#define HALT      0xF0000000
#define DEV_IRQ   0xF0000010
#define DEV_ARM   0xF0000018
// A store of a physical doubleword address here arms a bus error on every
// access to that doubleword; a store of 0 disarms it (accessfault.S).
#define DEV_FAULT 0xF0000028

#define PTE_V 0x01
#define PTE_R 0x02
#define PTE_W 0x04
#define PTE_X 0x08
#define PTE_U 0x10
#define PTE_G 0x20
#define PTE_A 0x40
#define PTE_D 0x80

#define SSTATUS_SIE  (1 << 1)
#define MSTATUS_MIE  (1 << 3)
#define SSTATUS_SPIE (1 << 5)
#define MSTATUS_MPIE (1 << 7)
#define SSTATUS_SPP  (1 << 8)
#define MSTATUS_MPP  (3 << 11)
#define MPP_S        (1 << 11)
#define MSTATUS_MPRV (1 << 17)
#define SSTATUS_SUM  (1 << 18)
#define SSTATUS_MXR  (1 << 19)
#define MSTATUS_TVM  (1 << 20)
#define MSTATUS_TW   (1 << 21)
#define MSTATUS_TSR  (1 << 22)

#define FAIL(id)            li t6, id; j fail
#define CHECK(ra, rb, id)   li t6, id; bne ra, rb, fail
#define CHECKI(ra, imm, id) li t5, imm; li t6, id; bne ra, t5, fail

// The instruction (the arguments after `id`) must trap with `cause`
// into handler `h` (1 M, 2 S).
#define TRAP(h, cause, id, ...)                                         \
    la s8, 99f; li s9, -1; li s5, 0;                                    \
    __VA_ARGS__;                                                        \
    li t6, id; j fail;                                                  \
  99:                                                                   \
    li t6, id; li t5, cause; bne s9, t5, fail;                          \
    li t5, h; bne s5, t5, fail

// No trap has been taken since s9 was set to -1.
#define NOTRAP(id) li t6, id; li t5, -1; bne s9, t5, fail

// From S or U into M (ECALL from S is never delegated here), staying.
#define TO_M        li a7, 77; la s8, 99f; ecall; 99: li a7, 0
// From U into S, staying; needs ECALL from U delegated.
#define TO_S        li a7, 83; la s8, 99f; ecall; 99: li a7, 0

// Loads a word, a half-word and a byte from a doubleword at known
// offsets and checks each (checks 90, 91, 92): the narrow reads whose
// byte lanes the bench requires on `dmem_be`.
#define NARROW_READS                                                    \
    la t0, 98f; j 97f;                                                  \
    .balign 8;                                                          \
  98: .dword 0x8877665544332211;                                        \
  97:                                                                   \
    lw t1, 4(t0); CHECKI(t1, 0xFFFFFFFF88776655, 90);                   \
    lh t1, 2(t0); CHECKI(t1, 0x4433, 91);                               \
    lbu t1, 7(t0); CHECKI(t1, 0x88, 92)

// Writes a PTE: the physical page of `target` with `flags`, at index
// `idx` of the table at `tbl`.
#define PTE(tbl, idx, target, flags)                                    \
    la t0, target; srli t0, t0, 12; slli t0, t0, 10;                    \
    ori t0, t0, flags; la t1, tbl; li t2, (idx) * 8; add t1, t1, t2;    \
    sd t0, 0(t1)

// Writes a raw PTE value.
#define PTE_RAW(tbl, idx, value)                                        \
    li t0, value; la t1, tbl; li t2, (idx) * 8; add t1, t1, t2;         \
    sd t0, 0(t1)

// The two trap handlers and the halt, placed by HANDLERS.
#define HANDLERS                                                        \
    .balign 64;                                                         \
  m_handler:                                                            \
    csrr s9, mcause; csrr s10, mepc; csrr s11, mtval;                   \
    csrr s6, mstatus; li s5, 1;                                         \
    bltz s9, 3f;                                                        \
    li t5, 99; beq a7, t5, 4f;                                          \
    li t5, 77; bne a7, t5, 1f;                                          \
    li a7, 0; jr s8;                                                    \
  1:                                                                    \
    csrw mepc, s8; mret;                                                \
  3:                                                                    \
    mv s3, s10; li t5, DEV_IRQ; sd zero, 0(t5); mret;                   \
  4:                                                                    \
    li t5, HALT; sd t6, 0(t5);                                          \
  5: j 5b;                                                              \
    .balign 64;                                                         \
  s_handler:                                                            \
    csrr s9, scause; csrr s10, sepc; csrr s11, stval;                   \
    csrr s6, sstatus; li s5, 2;                                         \
    bltz s9, 3f;                                                        \
    li t5, 99; beq a7, t5, 4f;                                          \
    li t5, 83; bne a7, t5, 1f;                                          \
    li a7, 0; jr s8;                                                    \
  1:                                                                    \
    csrw sepc, s8; sret;                                                \
  3:                                                                    \
    slli t5, s9, 1; srli t5, t5, 1;                                     \
    li t4, 1; bne t5, t4, 6f; csrci sip, 2; sret;                       \
  6:                                                                    \
    li t4, 5; bne t5, t4, 7f; li t4, 0x20; csrc sie, t4; sret;          \
  7:                                                                    \
    li t4, DEV_IRQ; sd zero, 0(t4); sret;                               \
  4:                                                                    \
    ecall;                                                              \
  fail:                                                                 \
    li a7, 99; ecall;                                                   \
  pass:                                                                 \
    li t6, 0; j fail
