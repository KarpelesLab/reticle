/* What a C program has instead of a C library on the platform of
   tools/rv64imac_model.py: the console register at 0x1000_0008, and
   printing through it. Force-included (`-include`) ahead of the C
   programs of tests/rv32imac_bench/c/, whose own bench.h it replaces by
   defining the same guard and the same functions; built for anything
   else, it prints with putchar. */
#ifndef BENCH_H
#define BENCH_H

#ifdef __riscv
#define CONSOLE (*(volatile unsigned int *)0x10000008u)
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
