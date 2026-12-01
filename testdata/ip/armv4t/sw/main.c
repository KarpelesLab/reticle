/* The armv4t test program: a CRC, a sort, 64-bit multiply and divide
   written out by hand, calls between ARM and Thumb code, an SWI and an
   interrupt. tests/ip_armv4t.rs builds it twice -- this file as ARM code
   and as Thumb code -- runs it on the core in simulation, and checks
   every word written to OUT against the same arithmetic in Rust.

   Nothing from libgcc or a C library is linked, so there is no division,
   no 64-bit type and no switch statement here. */
#include "prog.h"

static u32 seed = 0x00C0FFEE;

static u32 next(void)
{
    seed = seed * 1664525u + 1013904223u;
    return seed;
}

static u32 swi1(u32 a, u32 b)
{
    register u32 r0 __asm__("r0") = a;
    register u32 r1 __asm__("r1") = b;
    __asm__ volatile("swi 1" : "+r"(r0) : "r"(r1) : "memory");
    return r0;
}

static u32 swi2(void)
{
    register u32 r0 __asm__("r0") = 0;
    __asm__ volatile("swi 2" : "+r"(r0) : : "memory");
    return r0;
}

/* CRC-32 (the reflected polynomial 0xEDB88320), a bit at a time. */
static u32 crc32(const u8 *data, u32 length)
{
    u32 crc = 0xFFFFFFFF;
    for (u32 i = 0; i < length; i++) {
        crc ^= data[i];
        for (int k = 0; k < 8; k++)
            crc = (crc >> 1) ^ (0xEDB88320 & (0 - (crc & 1)));
    }
    return ~crc;
}

static void sort(short *a, int n)
{
    for (int i = 1; i < n; i++) {
        short v = a[i];
        int j = i - 1;
        while (j >= 0 && a[j] > v) {
            a[j + 1] = a[j];
            j--;
        }
        a[j + 1] = v;
    }
}

/* n / d by shifting and subtracting, one bit a turn. */
static struct u64 div64(struct u64 n, u32 d, u32 *remainder)
{
    struct u64 q = {0, 0};
    u32 r = 0;
    for (int i = 0; i < 64; i++) {
        u32 carry = r >> 31;
        r = (r << 1) | (n.hi >> 31);
        n.hi = (n.hi << 1) | (n.lo >> 31);
        n.lo <<= 1;
        q.hi = (q.hi << 1) | (q.lo >> 31);
        q.lo <<= 1;
        if (carry || r >= d) {
            r -= d;
            q.lo |= 1;
        }
    }
    *remainder = r;
    return q;
}

/* What other.c's fold calls back. */
static u32 step(u32 acc, u32 value)
{
    return ((acc << 5) | (acc >> 27)) ^ (value + 0x9E3779B9);
}

static u8 bytes[64];
static short shorts[24];
static signed char chars[16];
static u16 words[12];

int main(void)
{
    u32 verdict = 0;

    for (u32 i = 0; i < sizeof bytes; i++)
        bytes[i] = (u8)(next() >> 24);
    u32 crc = crc32(bytes, sizeof bytes);
    OUT = crc;
    verdict ^= crc;

    for (int i = 0; i < 24; i++)
        shorts[i] = (short)(next() >> 16);
    sort(shorts, 24);
    u32 weighted = 0;
    for (int i = 0; i < 24; i++)
        weighted += (u32)(i + 1) * (u32)(int)shorts[i];
    OUT = weighted;
    OUT = (u32)(int)shorts[0];
    OUT = (u32)(int)shorts[23];
    verdict ^= weighted;

    int total = 0;
    for (u32 i = 0; i < sizeof chars; i++) {
        chars[i] = (signed char)(next() >> 24);
        total += chars[i];
    }
    OUT = (u32)total;
    verdict ^= (u32)total;

    struct u64 acc = {0, 0};
    for (int i = 0; i < 4; i++) {
        u32 a = next(), b = next();
        struct u64 by_hand = mul_wide_c(a, b);
        struct u64 by_umull = mul_wide_arm(a, b);
        struct u64 by_smull = mul_wide_signed_arm(a, b);
        acc = mul_accumulate_arm(acc, a, b);
        OUT = by_hand.lo;
        OUT = by_hand.hi;
        OUT = by_umull.lo ^ by_hand.lo;
        OUT = by_umull.hi ^ by_hand.hi;
        OUT = by_smull.hi;
        verdict ^= by_umull.hi + by_smull.hi;

        u32 d = (next() >> (i * 5)) | 1;
        u32 r;
        struct u64 q = div64(by_hand, d, &r);
        OUT = q.lo;
        OUT = q.hi;
        OUT = r;
        /* And back: q * d + r is the dividend. */
        struct u64 low = mul_wide_c(q.lo, d);
        u32 back_lo = low.lo + r;
        u32 back_hi = low.hi + q.hi * d + (back_lo < r);
        OUT = (back_lo ^ by_hand.lo) | (back_hi ^ by_hand.hi);
        verdict ^= q.lo + r;
    }
    OUT = acc.lo;
    OUT = acc.hi;

    for (int i = 0; i < 12; i++)
        words[i] = (u16)(next() >> 8);
    u32 folded = fold(step, words, 12);
    OUT = folded;
    verdict ^= folded;

    OUT = swi1(3, 4);
    OUT = swi2();

    u32 before = irq_count;
    IRQ_REQ = 1;
    while (irq_count == before) {
    }
    IRQ_REQ = 1;
    while (irq_count == before + 1) {
    }
    OUT = irq_count;

    return (int)verdict;
}
