/* main.c: the firmware examples/rv32_mcu runs.
 *
 * It waits for the serial drive window (GPIO_IN bit 1), prints a banner
 * with the payload's ID, then:
 *
 *   - steps LEDs 0 and 2 on a timer interrupt every TICK clocks, TICK
 *     read from the payload so the firmware need not know the clock;
 *   - echoes the button (GPIO_IN bit 0) on LED 1, and LED 3 lights while
 *     the program is in its main loop;
 *   - shows the step count's low two bits on the payload's own LEDs, by
 *     writing the payload's register 1;
 *   - prints `button N` each time the payload's press counter moves.
 *
 * Rebuild fw/firmware.hex, from examples/rv32_mcu, with
 *
 *   ../../tools/rv32_firmware.sh -w 1024 -o fw/firmware.hex fw/main.c
 */
#include "mcu.h"

#define PAYLOAD_ID      MCU_PBUS(0)
#define PAYLOAD_LEDS    MCU_PBUS(1)
#define PAYLOAD_PRESSES MCU_PBUS(2)
#define PAYLOAD_TICK    MCU_PBUS(3)

#define IN_BUTTON 1u
#define IN_WINDOW 2u

static volatile uint32_t steps;
static uint32_t tick;

void mcu_trap(uint32_t mcause)
{
    if (mcause == MCU_CAUSE_TIMER) {
        MCU_TIMECMP = MCU_TIMECMP + tick;
        steps++;
    }
}

static void put_dec(uint32_t value)
{
    char digits[10];
    int n = 0;
    do {
        digits[n++] = (char)('0' + value % 10u);
        value /= 10u;
    } while (value);
    while (n)
        mcu_putc(digits[--n]);
}

int main(void)
{
    while (!(MCU_GPIO_IN & IN_WINDOW)) {
    }
    mcu_puts("\r\nrv32i_serial_mcu: hello from the payload's CPU, id ");
    mcu_puthex(PAYLOAD_ID);
    mcu_puts("\r\n");

    tick = PAYLOAD_TICK;
    MCU_TIMECMP = MCU_TIMER + tick;
    mcu_irq_sources(MCU_MIE_TIMER);
    mcu_irq_enable();

    uint32_t presses = PAYLOAD_PRESSES;
    for (;;) {
        uint32_t s = steps;
        uint32_t button = MCU_GPIO_IN & IN_BUTTON;
        MCU_GPIO_OUT = (s & 1u) | (button << 1) | ((s & 2u) << 1) | 8u;
        PAYLOAD_LEDS = s & 3u;
        uint32_t now = PAYLOAD_PRESSES;
        if (now != presses) {
            presses = now;
            mcu_puts("button ");
            put_dec(now);
            mcu_puts("\r\n");
        }
    }
}
