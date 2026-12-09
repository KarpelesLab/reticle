/* The run-time routines a C compiler calls for RV32I, for a toolchain
   that has none to link (clang without compiler-rt built for RV32).
   Written here, for the programs of tests/rv32imac_bench/c/ only: each
   is the plainest shift-and-add or shift-and-subtract loop, with no
   multiply, divide or library call in it, so that what runs on the core
   is the base ISA and nothing else. Linked by tests/ip_rv32i_serial_sw.rs
   only when the toolchain has no run-time library of its own; with
   libgcc or compiler-rt the compiler's own routines run instead.

   Division by zero gives what the M extension's instructions give (all
   ones, and the dividend as the remainder); C leaves it undefined and
   the programs never do it. */

typedef unsigned int u32;
typedef unsigned long long u64;

u32 __mulsi3(u32 a, u32 b)
{
    u32 r = 0;
    while (b) {
        if (b & 1)
            r += a;
        a <<= 1;
        b >>= 1;
    }
    return r;
}

u64 __muldi3(u64 a, u64 b)
{
    u64 r = 0;
    while (b) {
        if (b & 1)
            r += a;
        a <<= 1;
        b >>= 1;
    }
    return r;
}

static u32 udivmod32(u32 n, u32 d, u32 *rem)
{
    u32 q = 0, r = 0;
    if (d == 0) {
        *rem = n;
        return ~0u;
    }
    for (int i = 31; i >= 0; i--) {
        r = (r << 1) | ((n >> i) & 1);
        if (r >= d) {
            r -= d;
            q |= 1u << i;
        }
    }
    *rem = r;
    return q;
}

static u64 udivmod64(u64 n, u64 d, u64 *rem)
{
    u64 q = 0, r = 0;
    if (d == 0) {
        *rem = n;
        return ~0ull;
    }
    for (int i = 63; i >= 0; i--) {
        r = (r << 1) | ((n >> i) & 1);
        if (r >= d) {
            r -= d;
            q |= 1ull << i;
        }
    }
    *rem = r;
    return q;
}

u32 __udivsi3(u32 n, u32 d)
{
    u32 r;
    return udivmod32(n, d, &r);
}

u32 __umodsi3(u32 n, u32 d)
{
    u32 r;
    udivmod32(n, d, &r);
    return r;
}

int __divsi3(int n, int d)
{
    u32 r;
    u32 un = n < 0 ? 0u - (u32)n : (u32)n;
    u32 ud = d < 0 ? 0u - (u32)d : (u32)d;
    u32 q = udivmod32(un, ud, &r);
    if (d == 0)
        return -1;
    return (int)((n < 0) != (d < 0) ? 0u - q : q);
}

int __modsi3(int n, int d)
{
    u32 r;
    u32 un = n < 0 ? 0u - (u32)n : (u32)n;
    u32 ud = d < 0 ? 0u - (u32)d : (u32)d;
    udivmod32(un, ud, &r);
    return (int)(n < 0 ? 0u - r : r);
}

u64 __udivdi3(u64 n, u64 d)
{
    u64 r;
    return udivmod64(n, d, &r);
}

u64 __umoddi3(u64 n, u64 d)
{
    u64 r;
    udivmod64(n, d, &r);
    return r;
}

/* volatile, so that the compiler cannot see a copy loop and turn it
   into a call to the function being defined. */
void *memcpy(void *dst, const void *src, __SIZE_TYPE__ n)
{
    volatile unsigned char *d = dst;
    const unsigned char *s = src;
    while (n--)
        *d++ = *s++;
    return dst;
}

void *memset(void *dst, int c, __SIZE_TYPE__ n)
{
    volatile unsigned char *d = dst;
    while (n--)
        *d++ = (unsigned char)c;
    return dst;
}
