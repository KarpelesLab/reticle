/* The part of the armv4t test program built in the state main.c is not,
   so that every call between the two changes state, in both directions. */
#include "prog.h"

/* 32 x 32 -> 64 out of sixteen-bit pieces, with nothing but the 32-bit
   multiply both states have. */
struct u64 mul_wide_c(u32 a, u32 b)
{
    u32 al = a & 0xFFFF, ah = a >> 16;
    u32 bl = b & 0xFFFF, bh = b >> 16;
    u32 ll = al * bl, lh = al * bh, hl = ah * bl, hh = ah * bh;
    u32 mid = (ll >> 16) + (lh & 0xFFFF) + (hl & 0xFFFF);
    struct u64 r;
    r.lo = (ll & 0xFFFF) | (mid << 16);
    r.hi = hh + (lh >> 16) + (hl >> 16) + (mid >> 16);
    return r;
}

/* Calls back into main.c through a pointer: a state change on the call
   and another on the return. */
u32 fold(u32 (*step)(u32, u32), const u16 *values, u32 count)
{
    u32 acc = 0x12345678;
    for (u32 i = 0; i < count; i++)
        acc = step(acc, values[i]);
    return acc;
}
