/* What a C program on the bench in tests/rv32imac_bench has instead of
   a C library: the console register, and printing through it. Built for
   anything else, the same programs print with putchar, which is how
   their expected output was first produced. */
#ifndef BENCH_H
#define BENCH_H

#ifdef __riscv
#define CONSOLE (*(volatile unsigned int *)0xF0000004u)
static inline void put_char(char c) { CONSOLE = (unsigned char)c; }
#else
#include <stdio.h>
static inline void put_char(char c) { putchar(c); }
#endif

static inline void put_str(const char *s)
{
    while (*s)
        put_char(*s++);
}

static inline void put_hex(unsigned int v)
{
    for (int shift = 28; shift >= 0; shift -= 4)
        put_char("0123456789abcdef"[(v >> shift) & 15]);
}

static inline void put_line(const char *name, unsigned int v)
{
    put_str(name);
    put_char(' ');
    put_hex(v);
    put_char('\n');
}

/* A small generator, the same on every machine. */
static unsigned int rng_state = 0x2545F491u;
static inline unsigned int rng_next(void)
{
    rng_state ^= rng_state << 13;
    rng_state ^= rng_state >> 17;
    rng_state ^= rng_state << 5;
    return rng_state;
}

#endif
