/* mcu_rt.c: the few library routines a C compiler calls on its own.
 *
 * RV32I has no multiply or divide instruction, so clang turns `*`, `/`
 * and `%` into calls to __mulsi3, __udivsi3, __umodsi3, __divsi3 and
 * __modsi3, and turns struct copies and zeroing loops into memcpy and
 * memset. A RISC-V GCC brings these in libgcc; clang would bring them in
 * compiler-rt's builtins, which a distribution rarely ships for RV32.
 * These are short versions written from what each routine must return.
 *
 * tools/rv32_firmware.sh compiles them with -ffunction-sections and links
 * with --gc-sections, so a program pays for the ones it uses and no more,
 * and with -fno-builtin, so the byte loops below are not recognised as the
 * very memcpy and memset they implement and turned into calls to
 * themselves. `tests/ip_rv32i_serial_mcu.rs` disassembles nothing; the
 * simulation of a program that uses them is what checks them.
 */
#include <stddef.h>
#include <stdint.h>

void *memcpy(void *dst, const void *src, size_t n)
{
    unsigned char *d = dst;
    const unsigned char *s = src;
    while (n--)
        *d++ = *s++;
    return dst;
}

void *memset(void *dst, int c, size_t n)
{
    unsigned char *d = dst;
    while (n--)
        *d++ = (unsigned char)c;
    return dst;
}

void *memmove(void *dst, const void *src, size_t n)
{
    unsigned char *d = dst;
    const unsigned char *s = src;
    if (d < s) {
        while (n--)
            *d++ = *s++;
    } else {
        while (n--)
            d[n] = s[n];
    }
    return dst;
}

uint32_t __mulsi3(uint32_t a, uint32_t b)
{
    uint32_t product = 0;
    while (b) {
        if (b & 1u)
            product += a;
        a <<= 1;
        b >>= 1;
    }
    return product;
}

/* Restoring division, one quotient bit per step. Division by zero gives
 * a quotient of all ones and a remainder of the dividend, which is what
 * the M extension's DIVU and REMU give. */
static uint32_t udivmod(uint32_t n, uint32_t d, uint32_t *rem)
{
    uint32_t q = 0;
    uint32_t r = 0;
    if (d == 0) {
        *rem = n;
        return 0xffffffffu;
    }
    for (int bit = 31; bit >= 0; bit--) {
        r = (r << 1) | ((n >> bit) & 1u);
        if (r >= d) {
            r -= d;
            q |= 1u << bit;
        }
    }
    *rem = r;
    return q;
}

uint32_t __udivsi3(uint32_t n, uint32_t d)
{
    uint32_t r;
    return udivmod(n, d, &r);
}

uint32_t __umodsi3(uint32_t n, uint32_t d)
{
    uint32_t r;
    udivmod(n, d, &r);
    return r;
}

int32_t __divsi3(int32_t n, int32_t d)
{
    uint32_t r;
    uint32_t un = n < 0 ? 0u - (uint32_t)n : (uint32_t)n;
    uint32_t ud = d < 0 ? 0u - (uint32_t)d : (uint32_t)d;
    uint32_t q = udivmod(un, ud, &r);
    return (int32_t)(((n < 0) != (d < 0)) ? 0u - q : q);
}

int32_t __modsi3(int32_t n, int32_t d)
{
    uint32_t r;
    uint32_t un = n < 0 ? 0u - (uint32_t)n : (uint32_t)n;
    uint32_t ud = d < 0 ? 0u - (uint32_t)d : (uint32_t)d;
    udivmod(un, ud, &r);
    return (int32_t)(n < 0 ? 0u - r : r);
}
