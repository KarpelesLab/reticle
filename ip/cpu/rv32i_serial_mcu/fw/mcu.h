/* mcu.h: the registers of rv32i_serial_mcu, and a few helpers.
 *
 * The memory map is the one rtl/rv32i_serial_mcu.v decodes; README.md has
 * it as a table. Everything here is static inline or a macro, so a
 * program pays only for what it uses.
 */
#ifndef MCU_H
#define MCU_H

#include <stdint.h>

#define MCU_REG(addr) (*(volatile uint32_t *)(addr))

/* The MCU's own peripherals. */
#define MCU_GPIO_OUT MCU_REG(0x80000000u) /* rw: the gpio_out pins */
#define MCU_GPIO_IN  MCU_REG(0x80000004u) /* r:  the gpio_in pins */
#define MCU_UART     MCU_REG(0x80000008u) /* w: send a byte (waits); r: bit 0 busy */
#define MCU_TIMER    MCU_REG(0x8000000Cu) /* r:  clocks since reset, wrapping */
#define MCU_TIMECMP  MCU_REG(0x80000010u) /* rw: irq_timer when TIMER == TIMECMP;
                                             a write acknowledges it */

/* The payload bus: register `n` of the host design. */
#define MCU_PBUS(n) MCU_REG(0xC0000000u + 4u * (uint32_t)(n))

/* mcause values for the interrupts the MCU wires. */
#define MCU_CAUSE_TIMER    0x80000007u
#define MCU_CAUSE_EXTERNAL 0x8000000Bu

/* mie bits. */
#define MCU_MIE_TIMER    (1u << 7)
#define MCU_MIE_EXTERNAL (1u << 11)

/* The trap handler crt0.S calls with mcause. Define it to take
 * interrupts; the default one spins. */
void mcu_trap(uint32_t mcause);

static inline void mcu_putc(char c)
{
    MCU_UART = (uint8_t)c;
}

static inline void mcu_puts(const char *s)
{
    while (*s)
        mcu_putc(*s++);
}

/* `value` as eight hex digits. */
static inline void mcu_puthex(uint32_t value)
{
    for (int shift = 28; shift >= 0; shift -= 4)
        mcu_putc("0123456789abcdef"[(value >> shift) & 15u]);
}

/* Interrupt enables: the sources in `mie`, and the global MIE bit. */
static inline void mcu_irq_sources(uint32_t mie)
{
    __asm__ volatile("csrw mie, %0" : : "r"(mie));
}

static inline void mcu_irq_enable(void)
{
    __asm__ volatile("csrsi mstatus, 8");
}

static inline void mcu_irq_disable(void)
{
    __asm__ volatile("csrci mstatus, 8");
}

/* Busy-wait for `clocks` clocks of the timer. */
static inline void mcu_delay(uint32_t clocks)
{
    uint32_t start = MCU_TIMER;
    while (MCU_TIMER - start < clocks) {
    }
}

#endif
