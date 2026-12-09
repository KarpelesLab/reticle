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
 *   - prints `button NN`, the count in hex, each time the payload's press
 *     counter moves.
 *
 * Hex and not decimal on purpose: RV32I has no divide, so a decimal
 * number is __udivsi3 a digit, and on the chunk-serial core that is
 * thousands of clocks with the LEDs not being updated. Shifts are cheap.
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

static void put_byte(uint32_t value)
{
    mcu_putc("0123456789abcdef"[(value >> 4) & 15u]);
    mcu_putc("0123456789abcdef"[value & 15u]);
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
            put_byte(now);
            mcu_puts("\r\n");
        }
    }
}
