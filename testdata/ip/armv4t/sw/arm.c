/* The part of the armv4t test program that is ARM code in both builds:
   the long multiplies, which Thumb state has no instruction for, and the
   two exception handlers crt0.S calls. */
#include "prog.h"

volatile u32 irq_count;

/* UMULL. */
struct u64 mul_wide_arm(u32 a, u32 b)
{
    unsigned long long p = (unsigned long long)a * b;
    struct u64 r = {(u32)p, (u32)(p >> 32)};
    return r;
}

/* SMULL. */
struct u64 mul_wide_signed_arm(u32 a, u32 b)
{
    long long p = (long long)(int)a * (int)b;
    struct u64 r = {(u32)p, (u32)((unsigned long long)p >> 32)};
    return r;
}

/* UMLAL. */
struct u64 mul_accumulate_arm(struct u64 acc, u32 a, u32 b)
{
    unsigned long long sum = ((unsigned long long)acc.hi << 32) | acc.lo;
    sum += (unsigned long long)a * b;
    struct u64 r = {(u32)sum, (u32)(sum >> 32)};
    return r;
}

/* `args` is the caller's r0..r3, and what is left in args[0] is what the
   SWI returns. */
void swi_handler(u32 number, u32 *args, u32 spsr)
{
    if (number == 0) {
        DONE = args[0];
        for (;;) {
        }
    }
    if (number == 1)
        args[0] = args[0] + args[1] + 0x5100;
    else if (number == 2)
        /* The caller's mode and state, which only its SPSR knows. */
        args[0] = spsr & 0xFF;
    else
        args[0] = 0xBAD00000 | number;
}

void irq_handler(void)
{
    IRQ_ACK = 1;
    irq_count++;
}
