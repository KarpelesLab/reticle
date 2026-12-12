// usbdev.h -- the registers of usb_device_regs (ip/usb/usb_device_regs,
// whose README has the table these numbers are copied from) and the few
// operations a driver makes of them: nothing here knows what a request or
// a descriptor is.
//
// The layers above, each in its own header and each using only the one
// below it:
//
//   usbdev.h         the controller: registers, a packet in, a packet out
//   usbdev_stack.h   endpoint 0: the standard requests of USB 2.0 chapter
//                    9, answered from descriptors the program hands over
//   usb_cdc_acm.h    a class: a serial port's line coding, its control
//                    lines and its bytes
//
// Included by one C file of a program, which is compiled alone with
// sw/bare.S; everything is static, and marked unused so that a program
// that leaves something out still builds with -Wall -Werror. A controller
// is its base address, so a program with two has two.

#ifndef USBDEV_H
#define USBDEV_H

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long u64;

#define USBDEV_SHARED static __attribute__((unused))

// The registers: 64 bits each, at these byte offsets.
#define USBDEV_ID 0x00
#define USBDEV_CTRL 0x08
#define USBDEV_STAT 0x10
#define USBDEV_IPEND 0x18
#define USBDEV_IENABLE 0x20
#define USBDEV_SETUP 0x28
#define USBDEV_EP0_OUT 0x30
#define USBDEV_EP0_IN 0x40
#define USBDEV_BULK_OUT 0x50
#define USBDEV_BULK_IN 0x60
// A buffer's bytes are the register after its control register.
#define USBDEV_DATA 0x08

// ID: "USBD" in the low word, then the endpoint numbers and the version.
#define USBDEV_ID_MAGIC 0x55534244u
#define USBDEV_ID_BULK_OUT(id) ((u8)((id) >> 32 & 15))
#define USBDEV_ID_BULK_IN(id) ((u8)((id) >> 36 & 15))
#define USBDEV_ID_INT_IN(id) ((u8)((id) >> 40 & 15))
#define USBDEV_ID_VERSION(id) ((u8)((id) >> 48))

// CTRL.
#define USBDEV_RUN (1UL << 0)        // the pull-up on D+
#define USBDEV_ADDR(a) ((u64)(a) << 8)
#define USBDEV_CLR_OUT (1UL << 16)   // write 1: bulk OUT's toggle to DATA0
#define USBDEV_CLR_IN (1UL << 17)    // write 1: bulk IN's toggle to DATA0

// STAT.
#define USBDEV_PHY_READY (1UL << 0)
#define USBDEV_IN_RESET (1UL << 1)
#define USBDEV_SUSPENDED (1UL << 2)
#define USBDEV_HELD (1UL << 3)
#define USBDEV_VBUS(stat) ((u32)((stat) >> 4 & 3)) // 3: VBUS valid
#define USBDEV_LINE(stat) ((u32)((stat) >> 6 & 3)) // bit 0 is D+
#define USBDEV_FRAME(stat) ((u32)((stat) >> 16 & 0x7FF))

// IPEND (write 1 clears) and IENABLE. The low five raise irq_data, the
// next four irq_state; HEARD raises nothing.
#define USBDEV_I_SETUP (1UL << 0)
#define USBDEV_I_EP0_OUT (1UL << 1)
#define USBDEV_I_EP0_IN (1UL << 2)
#define USBDEV_I_BULK_OUT (1UL << 3)
#define USBDEV_I_BULK_IN (1UL << 4)
#define USBDEV_I_RESET (1UL << 8)
#define USBDEV_I_SUSPEND (1UL << 9)
#define USBDEV_I_RESUME (1UL << 10)
#define USBDEV_I_STAT (1UL << 11)
#define USBDEV_I_HEARD (1UL << 16)
#define USBDEV_I_DATA 0x1FUL
#define USBDEV_I_STATE 0xF00UL

// A buffer's control register. Read: the length, ARM, STALL and (OUT)
// FULL. Write: ARM and STALL set by a 1, and cleared by a 1 four bits up.
#define USBDEV_LEN(c) ((u32)((c) & 0x7F))
#define USBDEV_ARM (1UL << 8)
#define USBDEV_STALL (1UL << 9)
#define USBDEV_FULL (1UL << 10)
#define USBDEV_DISARM (1UL << 12)
#define USBDEV_UNSTALL (1UL << 13)

#define USBDEV_MAX_PACKET 64

struct usbdev {
    u64 base;
};

static inline u64 usbdev_rd(const struct usbdev *d, u32 off) {
    return *(volatile u64 *)(d->base + off);
}

static inline void usbdev_wr(const struct usbdev *d, u32 off, u64 v) {
    *(volatile u64 *)(d->base + off) = v;
}

// Whether a controller answers at `base`. One whose transceiver has no
// clock reads zero everywhere, and is not there.
USBDEV_SHARED int usbdev_probe(struct usbdev *d, u64 base) {
    d->base = base;
    return (u32)usbdev_rd(d, USBDEV_ID) == USBDEV_ID_MAGIC;
}

// The pull-up, the address and the bulk toggles are one register: what
// is written is all of it.
USBDEV_SHARED void usbdev_ctrl(const struct usbdev *d, int run, u8 addr, int clear_toggles) {
    usbdev_wr(d, USBDEV_CTRL,
              (run ? USBDEV_RUN : 0) | USBDEV_ADDR(addr & 0x7F) |
                  (clear_toggles ? USBDEV_CLR_OUT | USBDEV_CLR_IN : 0));
}

// The last SETUP's eight bytes.
USBDEV_SHARED void usbdev_setup(const struct usbdev *d, u8 out[8]) {
    u64 w = usbdev_rd(d, USBDEV_SETUP);
    for (int i = 0; i < 8; i++) out[i] = (u8)(w >> (8 * i));
}

// `n` bytes into an IN buffer (`ep` is its control register), and armed:
// the next IN the host sends is answered with them. The buffer must be
// free. On endpoint 0 the arm is refused while a SETUP is pending.
USBDEV_SHARED void usbdev_send(const struct usbdev *d, u32 ep, const u8 *p, u32 n) {
    if (n > USBDEV_MAX_PACKET) n = USBDEV_MAX_PACKET;
    usbdev_wr(d, ep, 0); // the bytes' pointer back to 0
    for (u32 i = 0; i < n; i += 8) {
        u64 w = 0;
        for (u32 k = 0; k < 8 && i + k < n; k++) w |= (u64)p[i + k] << (8 * k);
        usbdev_wr(d, ep + USBDEV_DATA, w);
    }
    usbdev_wr(d, ep, USBDEV_ARM | n);
}

// An OUT buffer armed: the next OUT the host sends is taken.
USBDEV_SHARED void usbdev_listen(const struct usbdev *d, u32 ep) { usbdev_wr(d, ep, USBDEV_ARM); }

// The packet in an OUT buffer, up to `max` bytes of it: its length, or -1
// if the buffer holds none. The buffer is not armed again.
USBDEV_SHARED int usbdev_recv(const struct usbdev *d, u32 ep, u8 *p, u32 max) {
    u64 c = usbdev_rd(d, ep);
    if (!(c & USBDEV_FULL)) return -1;
    u32 n = USBDEV_LEN(c);
    for (u32 i = 0; i < n && i < max; i += 8) {
        u64 w = usbdev_rd(d, ep + USBDEV_DATA);
        for (u32 k = 0; k < 8 && i + k < n && i + k < max; k++) p[i + k] = (u8)(w >> (8 * k));
    }
    return (int)n;
}

USBDEV_SHARED void usbdev_stall(const struct usbdev *d, u32 ep) { usbdev_wr(d, ep, USBDEV_STALL); }

USBDEV_SHARED void usbdev_unstall(const struct usbdev *d, u32 ep) {
    usbdev_wr(d, ep, USBDEV_UNSTALL);
}

USBDEV_SHARED int usbdev_stalled(const struct usbdev *d, u32 ep) {
    return (usbdev_rd(d, ep) & USBDEV_STALL) != 0;
}

// Whether an IN buffer is free for the next packet.
USBDEV_SHARED int usbdev_idle(const struct usbdev *d, u32 ep) {
    return !(usbdev_rd(d, ep) & USBDEV_ARM);
}

#endif
