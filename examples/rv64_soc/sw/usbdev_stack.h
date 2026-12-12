// usbdev_stack.h -- endpoint 0 of a device on usb_device_regs: the
// standard requests of USB 2.0 chapter 9, answered from descriptors the
// program hands over, with everything else offered to a class.
//
// The controller (usbdev.h) moves packets and knows nothing above them.
// This layer is the control transfers: it reads each SETUP, sends a data
// stage a packet at a time as the host takes it, collects one the host
// sends, and makes the status stage. What it answers itself:
//
//   GET_DESCRIPTOR      device, configuration and string, cut to wLength,
//                       with the zero-length packet a data stage needs
//                       when it ends on a full packet short of wLength
//   SET_ADDRESS         written to the controller when the status stage
//                       has been acknowledged, and not before (9.4.6)
//   GET_CONFIGURATION, SET_CONFIGURATION
//                       0 or the configuration's own bConfigurationValue;
//                       the bulk toggles go to DATA0 and their halts end
//   GET_STATUS          device, interface and endpoint
//   SET_FEATURE, CLEAR_FEATURE
//                       ENDPOINT_HALT on the bulk pair
//   GET_INTERFACE, SET_INTERFACE
//                       alternate setting 0 only
//
// Anything else — every class and vendor request, and a standard one not
// listed — goes to the class's `setup`, and is stalled if there is none or
// it says no. A stall is both halves of endpoint 0; the next SETUP ends
// it, in the controller.
//
// The bulk pair is the class's: a packet that arrives is handed to
// `bulk_out`, and the buffer is armed again only when the class calls
// usb_bulk_listen, which is how a class that is not ready makes the host
// wait. `bulk_in` says the IN buffer is free.
//
// usb_service is the whole of it: call it when either interrupt line is
// up, or in a loop. It reads IPEND once and acts on what was pending.
//
// Not here: remote wake-up, DEVICE_REMOTE_WAKEUP and TEST_MODE, more than
// one configuration, alternate settings, a data stage longer than
// USB_EP0_BYTES, and anything about power.

#ifndef USBDEV_STACK_H
#define USBDEV_STACK_H

#include "usbdev.h"

// The longest data stage an OUT request may have, and the longest answer
// a class may build in the stack's own buffer.
#define USB_EP0_BYTES 256

// The descriptors of one device, as the program wrote them.
struct usb_descriptors {
    const u8 *device;         // 18 bytes
    const u8 *config;         // the whole configuration: wTotalLength bytes
    const u8 *const *strings; // string descriptors; [0] is the language list
    u32 n_strings;
};

struct usb_device;

// What a class does. Any of these may be 0.
struct usb_class {
    // A request the stack does not answer. For an IN request: the bytes of
    // the answer written to `buf` (at most `max`), their number returned.
    // For an OUT request: 0 to accept it, and its data stage, if it has
    // one, is then given to `data`. Negative: stall.
    int (*setup)(struct usb_device *dev, const u8 setup[8], u8 *buf, u32 max);
    // The data stage of an OUT request `setup` accepted. Negative: stall.
    int (*data)(struct usb_device *dev, const u8 setup[8], const u8 *buf, u32 n);
    // The configuration is now `config`; 0 is not configured.
    void (*configured)(struct usb_device *dev, u8 config);
    // A bus reset: the device is at address 0 and not configured.
    void (*reset)(struct usb_device *dev);
    // A packet from the bulk OUT endpoint. The buffer is not armed again
    // until usb_bulk_listen.
    void (*bulk_out)(struct usb_device *dev, const u8 *p, u32 n);
    // The bulk IN buffer's packet was taken by the host.
    void (*bulk_in)(struct usb_device *dev);
    void *ctx;
};

struct usb_device {
    struct usbdev hw;
    const struct usb_descriptors *desc;
    struct usb_class cls;
    // The endpoint numbers the hardware was built with.
    u8 ep_out, ep_in;

    u8 setup[8];
    u8 addr;
    u8 new_addr;
    u8 addr_due;
    u8 config;
    u8 suspended;

    // A control IN's data stage: what is left to send, and whether an
    // empty packet must end it.
    const u8 *tx;
    u32 tx_left;
    u8 tx_zlp;
    // A control OUT's data stage: how much has come and how much is to.
    u32 rx_len;
    u32 rx_want;
    u8 buf[USB_EP0_BYTES];

    // For a program to print.
    u32 resets, setups, stalls;
};

// ---------------------------------------------------------------------------
// The bulk pair, for a class
// ---------------------------------------------------------------------------

// Arms the bulk OUT buffer for the next packet.
USBDEV_SHARED void usb_bulk_listen(struct usb_device *dev) {
    usbdev_listen(&dev->hw, USBDEV_BULK_OUT);
}

// Sends one packet on the bulk IN endpoint: 1, or 0 if the last one has
// not been taken yet.
USBDEV_SHARED int usb_bulk_send(struct usb_device *dev, const u8 *p, u32 n) {
    if (!dev->config || !usbdev_idle(&dev->hw, USBDEV_BULK_IN)) return 0;
    usbdev_send(&dev->hw, USBDEV_BULK_IN, p, n);
    return 1;
}

// ---------------------------------------------------------------------------
// Endpoint 0
// ---------------------------------------------------------------------------

static inline u16 usb_w(const u8 *p) { return (u16)(p[0] | p[1] << 8); }

USBDEV_SHARED void usb_ep0_stall(struct usb_device *dev) {
    dev->stalls++;
    dev->tx_left = 0;
    dev->tx_zlp = 0;
    dev->rx_want = 0;
    usbdev_stall(&dev->hw, USBDEV_EP0_IN);
    usbdev_stall(&dev->hw, USBDEV_EP0_OUT);
}

// The next packet of the data stage, and the OUT buffer armed beside it:
// for the status stage, or for a host that stops reading early.
static void usb_ep0_next(struct usb_device *dev) {
    u32 n = dev->tx_left < USBDEV_MAX_PACKET ? dev->tx_left : USBDEV_MAX_PACKET;
    usbdev_send(&dev->hw, USBDEV_EP0_IN, dev->tx, n);
    dev->tx += n;
    dev->tx_left -= n;
    if (n < USBDEV_MAX_PACKET) dev->tx_zlp = 0;
    usbdev_listen(&dev->hw, USBDEV_EP0_OUT);
}

// The data stage of an IN request: `n` bytes at `p`, which must stay
// where they are until the transfer is over, cut to wLength.
USBDEV_SHARED void usb_ep0_reply(struct usb_device *dev, const u8 *p, u32 n) {
    u32 want = usb_w(dev->setup + 6);
    if (n > want) n = want;
    dev->tx = p;
    dev->tx_left = n;
    // A last full packet is followed by an empty one only when the host
    // asked for more than there is (USB 2.0 8.5.3.2).
    dev->tx_zlp = n < want && n % USBDEV_MAX_PACKET == 0;
    usb_ep0_next(dev);
}

// The status stage of a request with no data stage, or with an OUT one:
// an empty IN packet.
USBDEV_SHARED void usb_ep0_status(struct usb_device *dev) {
    usbdev_send(&dev->hw, USBDEV_EP0_IN, 0, 0);
}

// The control register of the bulk endpoint a request's wIndex names, or
// 0 if it names another.
static u32 usb_endpoint(const struct usb_device *dev, u16 index) {
    u8 n = index & 0x0F;
    if (index & ~0x8FU) return 0;
    if ((index & 0x80) && n == dev->ep_in) return USBDEV_BULK_IN;
    if (!(index & 0x80) && n == dev->ep_out) return USBDEV_BULK_OUT;
    return 0;
}

static void usb_set_config(struct usb_device *dev, u8 config) {
    dev->config = config;
    // Every endpoint starts a configuration at DATA0, not halted and with
    // nothing in it (9.1.1.5, 9.4.5).
    usbdev_ctrl(&dev->hw, 1, dev->addr, 1);
    usbdev_wr(&dev->hw, USBDEV_BULK_OUT, USBDEV_UNSTALL | USBDEV_DISARM);
    usbdev_wr(&dev->hw, USBDEV_BULK_IN, USBDEV_UNSTALL | USBDEV_DISARM);
    if (dev->cls.configured) dev->cls.configured(dev, config);
}

// A standard request (9.4). 1 if it was answered or stalled here, 0 if it
// is not one this layer knows.
static int usb_standard(struct usb_device *dev) {
    const u8 *s = dev->setup;
    u8 type = s[0], request = s[1];
    u16 value = usb_w(s + 2), index = usb_w(s + 4);
    const struct usb_descriptors *d = dev->desc;

    if ((type & 0x60) != 0) return 0;
    switch (request) {
    case 0x06: // GET_DESCRIPTOR
        if (type != 0x80) return 0;
        switch (value >> 8) {
        case 1:
            usb_ep0_reply(dev, d->device, d->device[0]);
            return 1;
        case 2:
            if ((value & 0xFF) != 0) break;
            usb_ep0_reply(dev, d->config, usb_w(d->config + 2));
            return 1;
        case 3:
            if ((value & 0xFF) >= d->n_strings) break;
            usb_ep0_reply(dev, d->strings[value & 0xFF], d->strings[value & 0xFF][0]);
            return 1;
        default:
            break;
        }
        usb_ep0_stall(dev);
        return 1;
    case 0x05: // SET_ADDRESS
        if (type != 0x00 || value > 127) break;
        dev->new_addr = (u8)value;
        dev->addr_due = 1;
        usb_ep0_status(dev);
        return 1;
    case 0x08: // GET_CONFIGURATION
        if (type != 0x80) break;
        dev->buf[0] = dev->config;
        usb_ep0_reply(dev, dev->buf, 1);
        return 1;
    case 0x09: // SET_CONFIGURATION
        if (type != 0x00 || (value != 0 && value != d->config[5])) break;
        usb_set_config(dev, (u8)value);
        usb_ep0_status(dev);
        return 1;
    case 0x00: // GET_STATUS
        dev->buf[0] = 0;
        dev->buf[1] = 0;
        if (type == 0x80) {
            // Self-powered, if the configuration says so.
            dev->buf[0] = (d->config[7] >> 6) & 1;
        } else if (type == 0x82) {
            u32 ep = usb_endpoint(dev, index);
            if ((index & 0x0F) != 0 && !ep) break;
            if (ep) dev->buf[0] = (u8)usbdev_stalled(&dev->hw, ep);
        } else if (type != 0x81) {
            break;
        }
        usb_ep0_reply(dev, dev->buf, 2);
        return 1;
    case 0x01:   // CLEAR_FEATURE
    case 0x03: { // SET_FEATURE
        // ENDPOINT_HALT on one of the bulk pair, and nothing else.
        u32 ep = usb_endpoint(dev, index);
        if (type != 0x02 || value != 0 || !ep || !dev->config) break;
        if (request == 0x03) {
            usbdev_stall(&dev->hw, ep);
        } else {
            // Ending a halt puts the endpoint's toggle at DATA0 (9.4.5).
            usbdev_wr(&dev->hw, USBDEV_CTRL,
                      USBDEV_RUN | USBDEV_ADDR(dev->addr) |
                          (ep == USBDEV_BULK_IN ? USBDEV_CLR_IN : USBDEV_CLR_OUT));
            usbdev_unstall(&dev->hw, ep);
        }
        usb_ep0_status(dev);
        return 1;
    }
    case 0x0A: // GET_INTERFACE
        if (type != 0x81 || !dev->config) break;
        dev->buf[0] = 0;
        usb_ep0_reply(dev, dev->buf, 1);
        return 1;
    case 0x0B: // SET_INTERFACE
        if (type != 0x01 || !dev->config || value != 0) break;
        usb_ep0_status(dev);
        return 1;
    default:
        return 0;
    }
    usb_ep0_stall(dev);
    return 1;
}

static void usb_on_setup(struct usb_device *dev) {
    // Acknowledged before anything else: the controller refuses to arm
    // endpoint 0 while a SETUP is pending, so if another arrives from here
    // on, what is armed below for this one is refused and the next call
    // answers the new one.
    usbdev_wr(&dev->hw, USBDEV_IPEND, USBDEV_I_SETUP);
    usbdev_setup(&dev->hw, dev->setup);
    dev->setups++;
    dev->tx_left = 0;
    dev->tx_zlp = 0;
    dev->rx_len = 0;
    dev->rx_want = 0;
    dev->addr_due = 0;

    if (usb_standard(dev)) return;

    const u8 *s = dev->setup;
    u32 length = usb_w(s + 6);
    int n = dev->cls.setup ? dev->cls.setup(dev, s, dev->buf, USB_EP0_BYTES) : -1;
    if (n < 0 || (!(s[0] & 0x80) && length > USB_EP0_BYTES)) {
        usb_ep0_stall(dev);
    } else if ((s[0] & 0x80) && length != 0) {
        usb_ep0_reply(dev, dev->buf, (u32)n);
    } else if (length == 0) {
        usb_ep0_status(dev);
    } else {
        dev->rx_want = length;
        usbdev_listen(&dev->hw, USBDEV_EP0_OUT);
    }
}

static void usb_on_ep0_in(struct usb_device *dev) {
    if (dev->addr_due) {
        dev->addr_due = 0;
        dev->addr = dev->new_addr;
        usbdev_ctrl(&dev->hw, 1, dev->addr, 0);
    } else if (dev->tx_left || dev->tx_zlp) {
        usb_ep0_next(dev);
    }
}

static void usb_on_ep0_out(struct usb_device *dev) {
    if (!dev->rx_want) return; // the status stage of a read: nothing in it
    u32 room = USB_EP0_BYTES - dev->rx_len;
    int n = usbdev_recv(&dev->hw, USBDEV_EP0_OUT, dev->buf + dev->rx_len, room);
    if (n < 0) return;
    dev->rx_len += (u32)n < room ? (u32)n : room;
    if (dev->rx_len < dev->rx_want && n == USBDEV_MAX_PACKET) {
        usbdev_listen(&dev->hw, USBDEV_EP0_OUT);
        return;
    }
    dev->rx_want = 0;
    if (dev->cls.data && dev->cls.data(dev, dev->setup, dev->buf, dev->rx_len) < 0)
        usb_ep0_stall(dev);
    else
        usb_ep0_status(dev);
}

// ---------------------------------------------------------------------------
// The device
// ---------------------------------------------------------------------------

// Finds the controller at `base`, and attaches: 1, or 0 if there is no
// controller there. `enable` is what is written to IENABLE: 0 for a
// program that polls.
USBDEV_SHARED int usb_init(struct usb_device *dev, u64 base, const struct usb_descriptors *desc,
                           const struct usb_class *cls, u64 enable) {
    if (!usbdev_probe(&dev->hw, base)) return 0;
    u64 id = usbdev_rd(&dev->hw, USBDEV_ID);
    dev->desc = desc;
    if (cls) dev->cls = *cls;
    dev->ep_out = USBDEV_ID_BULK_OUT(id);
    dev->ep_in = USBDEV_ID_BULK_IN(id);
    usbdev_wr(&dev->hw, USBDEV_IENABLE, 0);
    usbdev_wr(&dev->hw, USBDEV_IPEND, ~0UL);
    usbdev_ctrl(&dev->hw, 1, 0, 0);
    usbdev_wr(&dev->hw, USBDEV_IENABLE, enable);
    return 1;
}

// Acts on everything pending. The events it handled, as IPEND had them.
USBDEV_SHARED u64 usb_service(struct usb_device *dev) {
    const struct usbdev *hw = &dev->hw;
    u64 pending = usbdev_rd(hw, USBDEV_IPEND);
    // Everything but the SETUP is acknowledged here; that one is
    // acknowledged where it is read.
    usbdev_wr(hw, USBDEV_IPEND, pending & ~USBDEV_I_SETUP);

    if (pending & USBDEV_I_RESET) {
        dev->resets++;
        dev->addr = 0;
        dev->config = 0;
        dev->addr_due = 0;
        dev->tx_left = 0;
        dev->tx_zlp = 0;
        dev->rx_want = 0;
        if (dev->cls.reset) dev->cls.reset(dev);
    }
    if (pending & USBDEV_I_SUSPEND) dev->suspended = 1;
    if (pending & USBDEV_I_RESUME) dev->suspended = 0;

    // In the order the bus made them: the end of the last transfer, then
    // the SETUP of the next.
    if (pending & USBDEV_I_EP0_IN) usb_on_ep0_in(dev);
    if (pending & USBDEV_I_EP0_OUT) usb_on_ep0_out(dev);
    if (pending & USBDEV_I_SETUP) usb_on_setup(dev);

    if (pending & USBDEV_I_BULK_OUT) {
        u8 packet[USBDEV_MAX_PACKET];
        int n = usbdev_recv(hw, USBDEV_BULK_OUT, packet, sizeof packet);
        if (n >= 0 && dev->cls.bulk_out) dev->cls.bulk_out(dev, packet, (u32)n);
    }
    if ((pending & USBDEV_I_BULK_IN) && dev->cls.bulk_in) dev->cls.bulk_in(dev);
    return pending;
}

#endif
