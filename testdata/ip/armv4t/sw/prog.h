/* Shared by the three C files of the armv4t test program. */
#ifndef PROG_H
#define PROG_H

typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned char u8;

#define REG(addr) (*(volatile u32 *)(addr))
#define OUT REG(0x10000000)
#define DONE REG(0x10000004)
#define IRQ_REQ REG(0x10000008)
#define IRQ_ACK REG(0x1000000C)

/* Sixty-four bits as two words: no 64-bit type is used anywhere the
   compiler might turn into a call to libgcc, which is not linked. */
struct u64 {
    u32 lo, hi;
};

/* arm.c: always ARM code. */
struct u64 mul_wide_arm(u32 a, u32 b);
struct u64 mul_wide_signed_arm(u32 a, u32 b);
struct u64 mul_accumulate_arm(struct u64 acc, u32 a, u32 b);
extern volatile u32 irq_count;

/* other.c: built in the state main.c is not. */
struct u64 mul_wide_c(u32 a, u32 b);
u32 fold(u32 (*step)(u32, u32), const u16 *values, u32 count);

#endif
