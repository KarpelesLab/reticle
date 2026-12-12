// usb_cdc_acm.h -- a serial port on usbdev_stack.h: the class requests a
// host's serial driver sends, and the bytes.
//
// USB CDC 1.1 with the PSTN subclass's Abstract Control Model, which is
// what `cdc_acm` on Linux, usbser on Windows and the driver of macOS bind
// to. The descriptors are the program's (CDC_ACM_CONFIG below writes the
// usual set); this is the three requests of PSTN 1.2 6.3 a driver makes
// and the two bulk endpoints:
//
//   SET_LINE_CODING (20h)         seven bytes: the rate, the stop bits, the
//                                 parity and the data bits (Table 17)
//   GET_LINE_CODING (21h)         the same seven back
//   SET_CONTROL_LINE_STATE (22h)  wValue bit 0 is DTR, bit 1 RTS
//
// SEND_BREAK (23h) is accepted and nothing is done with it. Anything else
// is refused, which the stack turns into a stall.
//
// The bytes are a packet at a time. cdc_acm_read gives the packet the
// host last sent, once, and only then is the endpoint armed for the next,
// so a program that is not reading makes the host wait rather than losing
// anything. cdc_acm_write sends up to 64 bytes if the last packet has
// been taken. Nothing is sent on the notification endpoint: the
// controller answers NAK there, which is a serial port with no line
// change to report.

#ifndef USB_CDC_ACM_H
#define USB_CDC_ACM_H

#include "usbdev_stack.h"

struct cdc_line_coding {
    u32 rate;  // bits a second
    u8 stop;   // 0: one stop bit, 1: one and a half, 2: two
    u8 parity; // 0 none, 1 odd, 2 even, 3 mark, 4 space
    u8 bits;   // 5, 6, 7, 8 or 16
};

struct cdc_acm {
    struct usb_device *usb;
    struct cdc_line_coding coding;
    u8 dtr, rts;
    // Counted up at each change, for a program that wants to know.
    u32 coding_sets, line_sets;
    // The packet the host last sent, until it is read.
    u8 rx[USBDEV_MAX_PACKET];
    int rx_n; // -1: none
};

static int cdc_acm_setup(struct usb_device *dev, const u8 s[8], u8 *buf, u32 max) {
    struct cdc_acm *acm = dev->cls.ctx;
    u16 length = usb_w(s + 6);
    // Class requests to the communications interface, and no others.
    if ((s[0] & 0x7F) != 0x21) return -1;
    switch (s[1]) {
    case 0x20: // SET_LINE_CODING: its data stage goes to cdc_acm_data
        return (s[0] == 0x21 && length == 7) ? 0 : -1;
    case 0x21: // GET_LINE_CODING
        if (s[0] != 0xA1 || max < 7) return -1;
        for (int i = 0; i < 4; i++) buf[i] = (u8)(acm->coding.rate >> (8 * i));
        buf[4] = acm->coding.stop;
        buf[5] = acm->coding.parity;
        buf[6] = acm->coding.bits;
        return 7;
    case 0x22: // SET_CONTROL_LINE_STATE
        if (s[0] != 0x21 || length != 0) return -1;
        acm->dtr = s[2] & 1;
        acm->rts = (s[2] >> 1) & 1;
        acm->line_sets++;
        return 0;
    case 0x23: // SEND_BREAK
        return (s[0] == 0x21 && length == 0) ? 0 : -1;
    default:
        return -1;
    }
}

static int cdc_acm_data(struct usb_device *dev, const u8 s[8], const u8 *buf, u32 n) {
    struct cdc_acm *acm = dev->cls.ctx;
    if (s[1] != 0x20 || n != 7) return -1;
    acm->coding.rate = (u32)buf[0] | (u32)buf[1] << 8 | (u32)buf[2] << 16 | (u32)buf[3] << 24;
    acm->coding.stop = buf[4];
    acm->coding.parity = buf[5];
    acm->coding.bits = buf[6];
    acm->coding_sets++;
    return 0;
}

static void cdc_acm_configured(struct usb_device *dev, u8 config) {
    struct cdc_acm *acm = dev->cls.ctx;
    acm->rx_n = -1;
    if (config) usb_bulk_listen(dev);
}

static void cdc_acm_reset(struct usb_device *dev) {
    struct cdc_acm *acm = dev->cls.ctx;
    acm->rx_n = -1;
    acm->dtr = 0;
    acm->rts = 0;
}

static void cdc_acm_bulk_out(struct usb_device *dev, const u8 *p, u32 n) {
    struct cdc_acm *acm = dev->cls.ctx;
    for (u32 i = 0; i < n; i++) acm->rx[i] = p[i];
    acm->rx_n = (int)n;
}

// The class, for usb_init. The line coding a host reads before it has
// set one is 115 200 8N1.
USBDEV_SHARED struct usb_class cdc_acm_class(struct cdc_acm *acm) {
    struct usb_class c;
    acm->coding.rate = 115200;
    acm->coding.stop = 0;
    acm->coding.parity = 0;
    acm->coding.bits = 8;
    acm->dtr = 0;
    acm->rts = 0;
    acm->coding_sets = 0;
    acm->line_sets = 0;
    acm->rx_n = -1;
    c.setup = cdc_acm_setup;
    c.data = cdc_acm_data;
    c.configured = cdc_acm_configured;
    c.reset = cdc_acm_reset;
    c.bulk_out = cdc_acm_bulk_out;
    c.bulk_in = 0;
    c.ctx = acm;
    return c;
}

// The packet the host last sent, copied to `p` (64 bytes of room): its
// length, or -1 if there is none. The endpoint is armed for the next.
USBDEV_SHARED int cdc_acm_read(struct cdc_acm *acm, u8 *p) {
    int n = acm->rx_n;
    if (n < 0) return -1;
    for (int i = 0; i < n; i++) p[i] = acm->rx[i];
    acm->rx_n = -1;
    usb_bulk_listen(acm->usb);
    return n;
}

// Up to 64 bytes to the host: 1, or 0 if the last packet is still waiting
// to be taken or the device is not configured.
USBDEV_SHARED int cdc_acm_write(struct cdc_acm *acm, const u8 *p, u32 n) {
    return usb_bulk_send(acm->usb, p, n);
}

// The configuration descriptor of a serial port, 67 bytes: the
// communications interface with its four functional descriptors (CDC 1.1
// 5.2.3) and its notification endpoint, and the data interface with the
// bulk pair. `notif`, `out` and `in` are the endpoint numbers the
// controller was built with (its INT_IN_EP, BULK_OUT_EP and BULK_IN_EP).
#define CDC_ACM_CONFIG_BYTES 67
#define CDC_ACM_CONFIG(notif, out, in)                                         \
    9, 2, CDC_ACM_CONFIG_BYTES, 0, 2, 1, 0, 0x80, 50,  /* configuration */     \
    9, 4, 0, 0, 1, 0x02, 0x02, 0x00, 0,                /* communications */    \
    5, 0x24, 0x00, 0x10, 0x01,                         /* header, CDC 1.10 */  \
    5, 0x24, 0x01, 0x00, 1,                            /* call management */   \
    4, 0x24, 0x02, 0x02,                               /* ACM: line coding */  \
    5, 0x24, 0x06, 0, 1,                               /* union: 0 and 1 */    \
    7, 5, 0x80 | (notif), 3, 16, 0, 255,               /* notification */      \
    9, 4, 1, 0, 2, 0x0A, 0x00, 0x00, 0,                /* data */              \
    7, 5, (out), 2, 64, 0, 0,                          /* bulk OUT */          \
    7, 5, 0x80 | (in), 2, 64, 0, 0                     /* bulk IN */

#endif
