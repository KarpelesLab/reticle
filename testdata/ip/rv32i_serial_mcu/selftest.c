/* selftest.c: a program that touches every part of rv32i_serial_mcu, for
 * tests/ip_rv32i_serial_mcu.rs and the testbench beside it (mcu_tb.v).
 *
 * Every result goes out where the test can see it without looking inside
 * the design: the serial line, the GPIO pins and the payload bus. The
 * lines it prints, in order, are the test's `EXPECTED`:
 *
 *   rv32 mcu selftest       the UART, and .rodata
 *   id 5254434c             a payload bus read (the testbench's ID register)
 *   bus ok                  payload writes, a byte store, and reads back
 *   gpio 5a                 GPIO_IN, then GPIO_OUT = GPIO_IN + 1
 *   mul 8369910             __mulsi3
 *   div 8369 910 -3 -1      __udivsi3 and __divsi3 (clang makes % from / and *)
 *   data 3 5 8 13 0         .data initialised by $readmemh, .bss by crt0
 *   ticks 3                 three timer interrupts, each re-armed
 *   ext 1                   an external interrupt from the host design
 *   done                    and GPIO_OUT = 0xa5, which ends the testbench
 *
 * Rebuild selftest.hex with
 *
 *   tools/rv32_firmware.sh -w 1024 -o testdata/ip/rv32i_serial_mcu/selftest.hex \
 *       testdata/ip/rv32i_serial_mcu/selftest.c
 */
#include "mcu.h"

/* The testbench's payload registers: 0 is a read-only ID, 1 and 2 are
 * plain registers, a write to 3 raises irq_ext and a write to 4 drops it. */
#define BUS_ID      MCU_PBUS(0)
#define BUS_A       MCU_PBUS(1)
#define BUS_B       MCU_PBUS(2)
#define BUS_IRQ_SET MCU_PBUS(3)
#define BUS_IRQ_CLR MCU_PBUS(4)

/* Clocks between timer interrupts. Long enough for the handler (crt0's
 * thirty-two saves and restores, at about twenty clocks each on the
 * chunk-serial core) to finish well inside one, so a re-arm is never in
 * the past. */
#define TICK 8000u

static volatile uint32_t ticks;
static volatile uint32_t externals;
static uint32_t fib[5] = {1, 2, 3, 5, 8};
static uint32_t zeroed;

void mcu_trap(uint32_t mcause)
{
    if (mcause == MCU_CAUSE_TIMER) {
        ticks++;
        MCU_TIMECMP = MCU_TIMECMP + TICK;
    } else if (mcause == MCU_CAUSE_EXTERNAL) {
        externals++;
        BUS_IRQ_CLR = 1;
    } else {
        /* Nothing else is expected: say so and stop. */
        mcu_puts("trap ");
        mcu_puthex(mcause);
        mcu_putc('\n');
        for (;;) {
        }
    }
}

static void put_dec(int32_t value)
{
    char digits[12];
    int n = 0;
    uint32_t u = value < 0 ? 0u - (uint32_t)value : (uint32_t)value;
    if (value < 0)
        mcu_putc('-');
    do {
        digits[n++] = (char)('0' + u % 10u);
        u /= 10u;
    } while (u);
    while (n)
        mcu_putc(digits[--n]);
}

/* The operands, read from memory at run time, so that the arithmetic is
 * done on the core by the runtime's routines and not folded by clang. */
static volatile uint32_t op_a = 12345u;
static volatile uint32_t op_b = 678u;
static volatile uint32_t op_d = 1000u;
static volatile int32_t op_sn = -7;
static volatile int32_t op_sd = 2;

static void div_line(void)
{
    uint32_t n = op_a * op_b;
    uint32_t d = op_d;
    int32_t sn = op_sn;
    int32_t sd = op_sd;
    mcu_puts("div ");
    put_dec((int32_t)(n / d));
    mcu_putc(' ');
    put_dec((int32_t)(n % d));
    mcu_putc(' ');
    put_dec(sn / sd);
    mcu_putc(' ');
    put_dec(sn % sd);
    mcu_putc('\n');
}

int main(void)
{
    mcu_puts("rv32 mcu selftest\n");

    uint32_t id = BUS_ID;
    mcu_puts("id ");
    mcu_puthex(id);
    mcu_putc('\n');

    BUS_A = ~id;
    BUS_B = 0x11223344u;
    /* A byte store reaches the host with one byte enable. */
    *(volatile uint8_t *)(&BUS_B + 0) = 0xee;
    if (BUS_A == ~id && BUS_B == 0x112233eeu)
        mcu_puts("bus ok\n");
    else
        mcu_puts("bus bad\n");

    uint32_t in = MCU_GPIO_IN;
    MCU_GPIO_OUT = in + 1u;
    mcu_puts("gpio ");
    mcu_putc("0123456789abcdef"[(in >> 4) & 15u]);
    mcu_putc("0123456789abcdef"[in & 15u]);
    mcu_putc('\n');

    mcu_puts("mul ");
    put_dec((int32_t)(op_a * op_b));
    mcu_putc('\n');

    div_line();

    /* Shift the sequence along by one, so a .data that was not loaded
     * (all zero, or x) cannot print the right line. */
    for (int i = 0; i < 4; i++)
        fib[i] = fib[i + 1];
    fib[4] = fib[2] + fib[3];
    mcu_puts("data");
    for (int i = 0; i < 4; i++) {
        mcu_putc(' ');
        put_dec((int32_t)fib[i + 1]);
    }
    mcu_putc(' ');
    put_dec((int32_t)zeroed);
    mcu_putc('\n');

    MCU_TIMECMP = MCU_TIMER + TICK;
    mcu_irq_sources(MCU_MIE_TIMER | MCU_MIE_EXTERNAL);
    mcu_irq_enable();
    while (ticks < 3u)
        __asm__ volatile("wfi");
    mcu_irq_sources(MCU_MIE_EXTERNAL);
    mcu_puts("ticks ");
    put_dec((int32_t)ticks);
    mcu_putc('\n');

    BUS_IRQ_SET = 1;
    while (externals == 0u) {
    }
    mcu_irq_disable();
    mcu_puts("ext ");
    put_dec((int32_t)externals);
    mcu_putc('\n');

    mcu_puts("done\n");
    MCU_GPIO_OUT = 0xa5u;
    for (;;) {
    }
}
