// usb_serial.c -- a USB serial port on usb_device_regs, in software: the
// controller's registers (usbdev.h), endpoint 0's standard requests
// (usbdev_stack.h) and the CDC ACM class (usb_cdc_acm.h), from interrupts.
//
// A bare-metal program for a system that has ip/usb/usb_device_regs in a
// device window, in M mode, with no library. tests/rv64_soc_usb.rs builds
// it, loads it at the start of RAM of
// testdata/ip/usb_device_regs/soc/rv64_soc_usb.v — rv64_soc_base with the
// controller in its first device window — and plays the host through a
// model of a ULPI transceiver. USBDEV_BASE and the two PLIC sources below
// are that system's.
//
// What it does: attaches as a CDC ACM serial port, answers a host's
// enumeration, and sends back every byte it is sent with the case of its
// letters exchanged, a packet at a time. The byte 04h (end of
// transmission) ends it: the program reports what it saw and stops.
//
// The interrupts. The controller has two lines, each a PLIC source:
// irq_data (a packet has moved) and irq_state (the bus has changed
// state). The handler does not touch the bus: it masks both by writing 0
// to IENABLE — the lines are down by the time that write returns — counts
// which source it was, and leaves the events pending for the main loop,
// which services them and writes IENABLE back.
//
// The console (the UART) says what happened, a line an event:
//
//   usb: controller version 1, endpoints out 1 in 1 int 2
//   usb: reset
//   usb: address 5
//   usb: configured 1
//   usb: line 9600 8N1
//   usb: dtr 1 rts 1
//   usb: done, 33 bytes, <n> data interrupts, <n> state interrupts

#include "usb_cdc_acm.h"

#ifndef USBDEV_BASE
#define USBDEV_BASE 0x10010000UL
#endif
#ifndef USBDEV_IRQ_DATA
#define USBDEV_IRQ_DATA 11
#endif
#ifndef USBDEV_IRQ_STATE
#define USBDEV_IRQ_STATE 12
#endif

#define UART 0x10000000UL
#define PLIC 0x0C000000UL
#define PLIC_PRIO(s) (PLIC + 4 * (s))
#define PLIC_EN0 (PLIC + 0x2000)
#define PLIC_CLAIM0 (PLIC + 0x200004)

static inline u8 r8(u64 a) { return *(volatile u8 *)a; }
static inline void w8(u64 a, u8 v) { *(volatile u8 *)a = v; }
static inline u32 r32(u64 a) { return *(volatile u32 *)a; }
static inline void w32(u64 a, u32 v) { *(volatile u32 *)a = v; }

// The compiler may call these for structure copies and clears.
void *memset(void *d, int c, unsigned long n) {
    u8 *p = d;
    while (n--) *p++ = (u8)c;
    return d;
}

void *memcpy(void *d, const void *s, unsigned long n) {
    u8 *p = d;
    const u8 *q = s;
    while (n--) *p++ = *q++;
    return d;
}

// ---------------------------------------------------------------------------
// The console
// ---------------------------------------------------------------------------

static void putc_(char c) {
    while (!(r8(UART + 5) & 0x20)) {
    }
    w8(UART, (u8)c);
}

static void puts_(const char *s) {
    while (*s) {
        if (*s == '\n') putc_('\r');
        putc_(*s++);
    }
}

static void put_dec(u64 u) {
    char b[24];
    int n = 0;
    do {
        b[n++] = (char)('0' + u % 10);
        u /= 10;
    } while (u);
    while (n) putc_(b[--n]);
}

static void halt(void) {
    __asm__ volatile("csrci mstatus, 8");
    for (;;) __asm__ volatile("wfi");
}

// ---------------------------------------------------------------------------
// The descriptors
// ---------------------------------------------------------------------------

// pid.codes' test pair, 1209:0001, which is what the library's other USB
// devices default to. A product has its own.
static const u8 device_descriptor[18] = {
    18,   1,          // bLength, DEVICE
    0x00, 0x02,       // USB 2.0
    0x02, 0x00, 0x00, // communications device class
    64,               // endpoint 0's packets
    0x09, 0x12,       // idVendor
    0x01, 0x00,       // idProduct
    0x00, 0x01,       // bcdDevice
    1,    2,    0,    // manufacturer, product, no serial number
    1,                // one configuration
};

static const u8 config_descriptor[CDC_ACM_CONFIG_BYTES] = {CDC_ACM_CONFIG(2, 1, 1)};

static const u8 string_languages[] = {4, 3, 0x09, 0x04}; // English (US)
static const u8 string_maker[] = {16, 3, 'R', 0, 'e', 0, 't', 0, 'i', 0, 'c', 0, 'l', 0, 'e', 0};
static const u8 string_product[] = {22,  3, 'U', 0, 'S', 0, 'B', 0, ' ', 0,
                                    's', 0, 'e', 0, 'r', 0, 'i', 0, 'a', 0, 'l', 0};
static const u8 *const strings[] = {string_languages, string_maker, string_product};

static const struct usb_descriptors descriptors = {
    .device = device_descriptor,
    .config = config_descriptor,
    .strings = strings,
    .n_strings = 3,
};

// ---------------------------------------------------------------------------
// The interrupts
// ---------------------------------------------------------------------------

static struct usb_device usb;
static struct cdc_acm acm;

static volatile u32 irq_seen;
static volatile u32 irq_data_count;
static volatile u32 irq_state_count;

__attribute__((interrupt("machine"), aligned(4))) static void trap(void) {
    u64 cause;
    __asm__ volatile("csrr %0, mcause" : "=r"(cause));
    if (cause != (1UL << 63 | 11)) {
        puts_("usb: error: unexpected trap\n");
        halt();
    }
    u32 id = r32(PLIC_CLAIM0);
    if (id == USBDEV_IRQ_DATA || id == USBDEV_IRQ_STATE) {
        // Both lines down, and the events left pending for the main loop.
        usbdev_wr(&usb.hw, USBDEV_IENABLE, 0);
        if (id == USBDEV_IRQ_DATA) irq_data_count++;
        else irq_state_count++;
        irq_seen = 1;
    }
    if (id) w32(PLIC_CLAIM0, id);
}

static void irq_init(void) {
    w32(PLIC_PRIO(USBDEV_IRQ_DATA), 1);
    w32(PLIC_PRIO(USBDEV_IRQ_STATE), 1);
    w32(PLIC_EN0, 1u << USBDEV_IRQ_DATA | 1u << USBDEV_IRQ_STATE);
    __asm__ volatile("csrw mtvec, %0" ::"r"(trap));
    __asm__ volatile("csrs mie, %0" ::"r"(1UL << 11));
    __asm__ volatile("csrsi mstatus, 8");
}

// Sleeps until the handler has seen an interrupt. MIE is off around the
// test of the flag, so an interrupt between the test and the WFI is not
// lost: WFI wakes on a pending enabled interrupt whatever MIE says.
static void wait_irq(void) {
    for (;;) {
        __asm__ volatile("csrci mstatus, 8");
        if (irq_seen) break;
        __asm__ volatile("wfi");
        __asm__ volatile("csrsi mstatus, 8");
    }
    irq_seen = 0;
    __asm__ volatile("csrsi mstatus, 8");
}

// ---------------------------------------------------------------------------
// The program
// ---------------------------------------------------------------------------

static void say(const char *what, u64 n) {
    puts_("usb: ");
    puts_(what);
    putc_(' ');
    put_dec(n);
    puts_("\n");
}

int main(void) {
    w8(UART + 3, 0x03); // 8N1, divisor latch closed (its reset value is 1)
    w8(UART + 2, 0x07); // FIFOs on and cleared
    w8(UART + 1, 0x00); // no UART interrupts

    struct usb_class cls = cdc_acm_class(&acm);
    acm.usb = &usb;
    irq_init();
    if (!usb_init(&usb, USBDEV_BASE, &descriptors, &cls, USBDEV_I_DATA | USBDEV_I_STATE)) {
        puts_("usb: error: no controller\n");
        halt();
    }
    u64 id = usbdev_rd(&usb.hw, USBDEV_ID);
    puts_("usb: controller version ");
    put_dec(USBDEV_ID_VERSION(id));
    puts_(", endpoints out ");
    put_dec(USBDEV_ID_BULK_OUT(id));
    puts_(" in ");
    put_dec(USBDEV_ID_BULK_IN(id));
    puts_(" int ");
    put_dec(USBDEV_ID_INT_IN(id));
    puts_("\n");

    u8 addr = 0, config = 0;
    u32 resets = 0, codings = 0, lines = 0;
    u64 bytes = 0;
    u8 packet[USBDEV_MAX_PACKET];
    int held = -1; // a packet turned round and not yet taken by the host
    int done = 0;

    while (!done || held >= 0 || !usbdev_idle(&usb.hw, USBDEV_BULK_IN)) {
        wait_irq();
        usb_service(&usb);

        if (usb.resets != resets) {
            resets = usb.resets;
            addr = 0;
            config = 0;
            puts_("usb: reset\n");
        }
        if (usb.addr != addr) {
            addr = usb.addr;
            say("address", addr);
        }
        if (usb.config != config) {
            config = usb.config;
            say("configured", config);
        }
        if (acm.coding_sets != codings) {
            codings = acm.coding_sets;
            puts_("usb: line ");
            put_dec(acm.coding.rate);
            putc_(' ');
            put_dec(acm.coding.bits);
            putc_("NOEMS"[acm.coding.parity < 5 ? acm.coding.parity : 0]);
            puts_(acm.coding.stop == 0 ? "1\n" : acm.coding.stop == 1 ? "1.5\n" : "2\n");
        }
        if (acm.line_sets != lines) {
            lines = acm.line_sets;
            puts_("usb: dtr ");
            put_dec(acm.dtr);
            puts_(" rts ");
            put_dec(acm.rts);
            puts_("\n");
        }

        // A packet in: the case of its letters exchanged, and back.
        if (held < 0) {
            held = cdc_acm_read(&acm, packet);
            for (int i = 0; i < held; i++) {
                u8 c = packet[i];
                if (c == 0x04) done = 1;
                if ((c | 0x20) >= 'a' && (c | 0x20) <= 'z') packet[i] = c ^ 0x20;
            }
            if (held > 0) bytes += (u64)held;
        }
        if (held >= 0 && cdc_acm_write(&acm, packet, (u32)held)) held = -1;

        usbdev_wr(&usb.hw, USBDEV_IENABLE, USBDEV_I_DATA | USBDEV_I_STATE);
    }

    puts_("usb: done, ");
    put_dec(bytes);
    puts_(" bytes, ");
    put_dec(irq_data_count);
    puts_(" data interrupts, ");
    put_dec(irq_state_count);
    puts_(" state interrupts\n");
    halt();
    return 0;
}
