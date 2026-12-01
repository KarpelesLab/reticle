/* A division torture. Every quotient and remainder the compiler's `/`
   and `%` give — which are the core's DIV, DIVU, REM and REMU when the
   target has M, and libgcc's routines when it does not — is checked
   against long division done here with shifts and subtractions, and
   against the identity n = q * d + r. Operands are the corners (zero,
   one, minus one, the most negative number, powers of two and their
   neighbours) against each other, then pseudo-random pairs of every
   magnitude. 64-bit products and quotients go through the same check,
   which is MULHU, MULH and libgcc's __udivdi3.

   Division by zero and -2^31 / -1 are not exercised here: C leaves both
   undefined, so the compiler may do anything with them. The model
   comparison and the architecture tests are where the results the ISA
   specifies for those are held. */
#include "bench.h"

static unsigned int ref_udiv(unsigned int n, unsigned int d, unsigned int *rem)
{
    unsigned int q = 0, r = 0;
    for (int i = 31; i >= 0; i--) {
        /* The bit shifted out of r is always zero here: r < d. */
        r = (r << 1) | ((n >> i) & 1);
        if (r >= d) {
            r -= d;
            q |= 1u << i;
        }
    }
    *rem = r;
    return q;
}

static int failures;
static unsigned int digest;

static void check(unsigned int n, unsigned int d)
{
    if (d == 0)
        return;
    unsigned int r = 0, q;
    if (d >> 31) {
        /* ref_udiv's r << 1 would lose a bit against a divisor this big;
           the quotient is then zero or one. */
        q = n >= d;
        r = n - q * d;
    } else {
        q = ref_udiv(n, d, &r);
    }
    volatile unsigned int vn = n, vd = d;
    if (vn / vd != q || vn % vd != r || q * d + r != n)
        failures++;

    int sn = (int)n, sd = (int)d;
    if (!(n == 0x80000000u && d == 0xFFFFFFFFu)) {
        unsigned int an = sn < 0 ? 0u - n : n, ad = sd < 0 ? 0u - d : d;
        unsigned int ar = 0, aq;
        if (ad >> 31) {
            aq = an >= ad;
            ar = an - aq * ad;
        } else {
            aq = ref_udiv(an, ad, &ar);
        }
        unsigned int eq = (sn < 0) != (sd < 0) ? 0u - aq : aq;
        unsigned int er = sn < 0 ? 0u - ar : ar;
        volatile int vsn = sn, vsd = sd;
        if ((unsigned int)(vsn / vsd) != eq || (unsigned int)(vsn % vsd) != er)
            failures++;
        digest = digest * 33 + eq + er;
    }

    unsigned long long wide = (unsigned long long)n * d;
    volatile unsigned long long vw = wide + r;
    volatile unsigned long long vd64 = d;
    if (vw / vd64 != (unsigned long long)n || (unsigned int)(vw % vd64) != r)
        failures++;
    long long swide = (long long)sn * sd;
    if ((unsigned int)swide != n * d)
        failures++;
    digest = digest * 33 + q + r + (unsigned int)(wide >> 32)
           + (unsigned int)((unsigned long long)swide >> 32);
}

static const unsigned int corners[] = {
    0, 1, 2, 7, 0x7FFFFFFF, 0x80000000, 0x80000001, 0xFFFFFFFF, 0xFFFFFFFE,
    0x00010000, 1000000007,
};

int main(void)
{
    int count = sizeof corners / sizeof corners[0];
    for (int i = 0; i < count; i++)
        for (int j = 0; j < count; j++)
            check(corners[i], corners[j]);
    for (int i = 0; i < 15; i++) {
        unsigned int n = rng_next() >> (rng_next() & 31);
        unsigned int d = rng_next() >> (rng_next() & 31);
        check(n, d);
        check(0u - n, d);
        check(n, 0u - d);
    }
    put_line("divide", digest);
    return failures;
}
