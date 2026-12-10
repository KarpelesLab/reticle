// gpu.h -- what the bare-metal programs that drive the SoC's 2D GPU share
// (gpu_demo.c, album.c): the console, a walk of the device tree that
// finds the GPU and its memory regions by name, the GPU's registers and
// commands, its command ring and its interrupt.
//
// Included by one C file of a program, which is compiled alone with
// sw/bare.S (tests/rv64_soc.rs, `bare_program`); everything here is
// static, and marked unused so that a program that leaves something out
// still builds with -Wall -Werror.

#ifndef GPU_H
#define GPU_H

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long u64;
typedef long i64;
typedef int i32;

#define SHARED static __attribute__((unused))

// ---------------------------------------------------------------------------
// The platform (rtl/rv64_soc.v): fixed addresses of the console and the
// interrupt controller. The GPU's are taken from the device tree.
// ---------------------------------------------------------------------------

#define UART 0x10000000UL
#define PLIC 0x0C000000UL
#define PLIC_PRIO(s) (PLIC + 4 * (s))
#define PLIC_EN0 (PLIC + 0x2000)
#define PLIC_CLAIM0 (PLIC + 0x200004)

// Where the tests put a program's input: RAM + 8 MiB, below the
// reserved regions (the device tree's) and above the program.
#define STREAM_BOX 0x80800000UL

// gpu2d's registers (its README, "Registers"), 32 bits at word offsets.
#define R_ID 0x00
#define R_VERSION 0x04
#define R_CTRL 0x08
#define R_STATUS 0x0C
#define R_PEND 0x10
#define R_EN 0x14
#define R_CMD_BASE 0x18
#define R_CMD_SIZE 0x1C
#define R_CMD_HEAD 0x20
#define R_CMD_TAIL 0x24
#define R_FENCE 0x28
#define R_SCAN_CTRL 0x30
#define R_SCAN_STRIDE 0x38
#define R_SCAN_WLO 0x3C
#define R_SCAN_WHI 0x40
#define R_FRAMES 0x48
#define R_UNDERRUNS 0x4C
#define R_SIZE 0x50
#define R_PARAMS 0x54
#define R_DEC_PARAMS 0x58
#define R_DEC_LAYOUT 0x5C
#define R_FB_JPEG 0x60
#define R_FB_MPEG2 0x64
#define R_FB_H264 0x68
#define R_PIC_SIZE 0x70
#define R_PIC_INFO 0x74
#define R_PIC_POC 0x78
#define R_LAYER_BG 0x88
// Each decoder's frame layout, DEC_LAYOUT's format (interface version 5).
#define R_DEC_LAYOUT_JPEG 0x8C
#define R_DEC_LAYOUT_MPEG2 0x90
#define R_DEC_LAYOUT_H264 0x94
// Layer n's registers (its README, "Display layers"): 0xA0 + 0x20 n.
#define R_L_CTRL(n) (0xA0 + 0x20 * (n))
#define R_L_BASE(n) (0xA4 + 0x20 * (n))
#define R_L_STRIDE(n) (0xA8 + 0x20 * (n))
#define R_L_SIZE(n) (0xAC + 0x20 * (n))
#define R_L_X(n) (0xB0 + 0x20 * (n))
#define R_L_Y(n) (0xB4 + 0x20 * (n))
#define R_L_DX(n) (0xB8 + 0x20 * (n))
#define R_L_DY(n) (0xBC + 0x20 * (n))

#define SCAN_ENABLE 1u
#define SCAN_COMMIT 2u
#define SCAN_LAYERS 4u

#define GPU_ID 0x47503244u
#define P_CMD 1u
#define P_FLIP 4u
#define P_ERROR 8u

// The commands (gpu2d's README, "Commands").
#define OP_SET_DST 0x01
#define OP_SET_SRC 0x02
#define OP_FILL 0x03
#define OP_COPY 0x04
#define OP_FLIP 0x06
#define OP_FENCE 0x08
#define OP_DEC_START 0x10
#define OP_DEC_WAIT 0x11
#define OP_YUV_BLIT 0x12
#define OP_DEC_RELEASE 0x13

#define DEC_JPEG 0
#define DEC_MPEG2 1
#define DEC_H264 2

// The ring: 4 KiB.
#define RING_BYTES 4096UL

static inline void w8(u64 a, u8 v) { *(volatile u8 *)a = v; }
static inline u8 r8(u64 a) { return *(volatile u8 *)a; }
static inline void w32(u64 a, u32 v) { *(volatile u32 *)a = v; }
static inline u32 r32(u64 a) { return *(volatile u32 *)a; }
static inline void w64(u64 a, u64 v) { *(volatile u64 *)a = v; }
static inline u64 r64(u64 a) { return *(volatile u64 *)a; }

static inline u64 rdcycle(void) {
    u64 c;
    __asm__ volatile("rdcycle %0" : "=r"(c));
    return c;
}

static inline u64 align_up(u64 v, u64 a) { return (v + a - 1) & ~(a - 1); }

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

SHARED void uart_init(void) {
    w8(UART + 3, 0x03); // 8N1, divisor latch closed (its reset value is 1)
    w8(UART + 2, 0x07); // FIFOs on and cleared
    w8(UART + 1, 0x00); // no UART interrupts
}

SHARED void putc_(char c) {
    while (!(r8(UART + 5) & 0x20)) {
    }
    w8(UART, (u8)c);
}

SHARED void puts_(const char *s) {
    while (*s) {
        if (*s == '\n') putc_('\r');
        putc_(*s++);
    }
}

SHARED void put_hex(u64 v) {
    char b[19];
    int n = 0;
    b[n++] = '0';
    b[n++] = 'x';
    int started = 0;
    for (int i = 60; i >= 0; i -= 4) {
        int d = (int)(v >> i) & 15;
        if (d || started || i == 0) {
            b[n++] = "0123456789abcdef"[d];
            started = 1;
        }
    }
    b[n] = 0;
    puts_(b);
}

SHARED void put_dec(i64 v) {
    char b[24];
    int n = 0;
    u64 u = v < 0 ? (u64)(-v) : (u64)v;
    do {
        b[n++] = (char)('0' + u % 10);
        u /= 10;
    } while (u);
    if (v < 0) putc_('-');
    while (n) putc_(b[--n]);
}

SHARED void halt(void) {
    __asm__ volatile("csrci mstatus, 8");
    for (;;) __asm__ volatile("wfi");
}

// The program's name on its lines ("gpu", "album"), set by main.
static const char *who = "gpu";

SHARED void fail(const char *why) {
    puts_(who);
    puts_(": error: ");
    puts_(why);
    puts_("\n");
    halt();
}

// ---------------------------------------------------------------------------
// The device tree: just enough of a flattened tree walk to find one node
// by compatible string and another by phandle.
// ---------------------------------------------------------------------------

SHARED u32 be32(const void *p) {
    const u8 *b = p;
    return (u32)b[0] << 24 | (u32)b[1] << 16 | (u32)b[2] << 8 | b[3];
}

SHARED int streq(const char *a, const char *b) {
    while (*a && *a == *b) a++, b++;
    return *a == *b;
}

SHARED u64 strlen_(const char *s) {
    u64 n = 0;
    while (s[n]) n++;
    return n;
}

// True if the stringlist prop of `len` bytes contains `want`.
SHARED int has_string(const char *prop, u32 len, const char *want) {
    u32 at = 0;
    while (at < len) {
        if (streq(prop + at, want)) return 1;
        at += (u32)strlen_(prop + at) + 1;
    }
    return 0;
}

// The index of `want` in the stringlist prop of `len` bytes, or -1.
SHARED int string_index(const char *prop, u32 len, const char *want) {
    u32 at = 0;
    for (int k = 0; at < len; k++) {
        if (streq(prop + at, want)) return k;
        at += (u32)strlen_(prop + at) + 1;
    }
    return -1;
}

SHARED u64 cells(const u8 *p, u32 n) {
    u64 v = 0;
    for (u32 i = 0; i < n; i++) v = v << 32 | be32(p + 4 * i);
    return v;
}

#define MAX_REGIONS 4

struct found {
    int ok;
    u64 addr, size;
    u32 irq;
    // memory-region's phandles, and memory-region-names as found.
    u32 region[MAX_REGIONS];
    u32 nregion;
    const char *names;
    u32 names_len;
};

#define FDT_BEGIN 1
#define FDT_END_NODE 2
#define FDT_PROP 3
#define FDT_NOP 4

// Finds the node that is compatible with `compat` (if compat) or whose
// phandle is `phandle` (otherwise), and reads its first reg entry, its
// first interrupt, its memory-region phandles and memory-region-names.
// #address-cells and #size-cells are the parent's, as the binding says,
// tracked down the walk (defaults 2 and 1).
SHARED struct found fdt_find(const u8 *fdt, const char *compat, u32 phandle) {
    struct found none;
    memset(&none, 0, sizeof none);
    if (be32(fdt) != 0xd00dfeed) fail("no device tree at a1");
    const u8 *st = fdt + be32(fdt + 8);
    const char *strs = (const char *)fdt + be32(fdt + 12);
    u32 acells[16], scells[16]; // a node's own #address-/#size-cells
    int depth = -1;
    const u8 *p = st;
    for (;;) {
        u32 tok = be32(p);
        p += 4;
        if (tok == FDT_BEGIN) {
            depth++;
            if (depth >= 16) fail("device tree too deep");
            acells[depth] = 2;
            scells[depth] = 1;
            const char *name = (const char *)p;
            p += (strlen_(name) + 4) & ~3UL;
            // A node's matching properties come before its children.
            int match = 0;
            u32 ac = depth ? acells[depth - 1] : 2, sc = depth ? scells[depth - 1] : 1;
            const u8 *q = p;
            struct found here;
            memset(&here, 0, sizeof here);
            while (be32(q) == FDT_PROP || be32(q) == FDT_NOP) {
                if (be32(q) == FDT_NOP) {
                    q += 4;
                    continue;
                }
                u32 len = be32(q + 4);
                const char *pn = strs + be32(q + 8);
                const u8 *val = q + 12;
                if (streq(pn, "#address-cells")) acells[depth] = be32(val);
                if (streq(pn, "#size-cells")) scells[depth] = be32(val);
                if (compat && streq(pn, "compatible") && has_string((const char *)val, len, compat))
                    match = 1;
                if (!compat && streq(pn, "phandle") && be32(val) == phandle) match = 1;
                if (streq(pn, "reg") && len >= 4 * (ac + sc)) {
                    here.addr = cells(val, ac);
                    here.size = cells(val + 4 * ac, sc);
                }
                if (streq(pn, "interrupts") && len >= 4) here.irq = be32(val);
                if (streq(pn, "memory-region")) {
                    for (u32 k = 0; k < len / 4 && k < MAX_REGIONS; k++)
                        here.region[k] = be32(val + 4 * k);
                    here.nregion = len / 4 < MAX_REGIONS ? len / 4 : MAX_REGIONS;
                }
                if (streq(pn, "memory-region-names")) {
                    here.names = (const char *)val;
                    here.names_len = len;
                }
                q += 12 + ((len + 3) & ~3U);
            }
            p = q;
            if (match) {
                here.ok = 1;
                return here;
            }
        } else if (tok == FDT_END_NODE) {
            depth--;
        } else if (tok == FDT_PROP) {
            p += 8 + ((be32(p) + 3) & ~3U);
        } else if (tok == FDT_NOP) {
        } else {
            return none;
        }
    }
}

// The reserved region `dev` names `name` in memory-region-names, found
// through its phandle; ok = 0 if it names none.
SHARED struct found fdt_region(const u8 *fdt, const struct found *dev, const char *name) {
    struct found none;
    memset(&none, 0, sizeof none);
    int k = dev->names ? string_index(dev->names, dev->names_len, name) : -1;
    if (k < 0 || (u32)k >= dev->nregion || !dev->region[k]) return none;
    return fdt_find(fdt, 0, dev->region[k]);
}

// ---------------------------------------------------------------------------
// The GPU
// ---------------------------------------------------------------------------

static u64 regs;       // the GPU's registers, from the device tree
static u32 irq_source; // its PLIC source, likewise
static volatile u32 irq_seen;
static u32 irq_count;
// Clocks spent asleep in wait_irq, for a program's own accounting.
static u64 slept;

static inline u32 rd(u32 off) { return r32(regs + off); }
static inline void wr(u32 off, u32 v) { w32(regs + off, v); }

// The machine-mode trap handler: only the external interrupt is
// expected. It masks the GPU's interrupt (EN = 0: the level falls a clock
// later) and leaves PEND to the main loop, which unmasks it when it has
// looked at it, as h264_bare.c does with its decoder.
__attribute__((interrupt("machine"), aligned(4), unused)) static void trap(void) {
    u64 cause;
    __asm__ volatile("csrr %0, mcause" : "=r"(cause));
    if (cause != (1UL << 63 | 11)) {
        puts_(who);
        puts_(": error: unexpected trap, mcause ");
        put_hex(cause);
        puts_("\n");
        halt();
    }
    u32 id = r32(PLIC_CLAIM0);
    if (id == irq_source) {
        wr(R_EN, 0);
        (void)rd(R_EN); // the write is done before the completion
        irq_seen = 1;
        irq_count++;
    }
    if (id) w32(PLIC_CLAIM0, id);
}

// Sleeps until the handler has seen the GPU's interrupt. MIE is off
// around the test of the flag, so an interrupt between the test and the
// WFI is not lost: WFI wakes on a pending enabled interrupt whatever MIE
// says, and the handler runs once MIE is set again. The clocks inside
// WFI are added to `slept`.
SHARED void wait_irq(void) {
    for (;;) {
        __asm__ volatile("csrci mstatus, 8");
        if (irq_seen) break;
        u64 t = rdcycle();
        __asm__ volatile("wfi");
        slept += rdcycle() - t;
        __asm__ volatile("csrsi mstatus, 8");
    }
    irq_seen = 0;
    __asm__ volatile("csrsi mstatus, 8");
}

// The PLIC (the GPU's source at priority 1, enabled for context 0, M
// mode), the trap handler, and the core's external interrupt.
SHARED void irq_init(void) {
    w32(PLIC_PRIO(irq_source), 1);
    w32(PLIC_EN0 + 4 * (irq_source / 32), 1u << (irq_source % 32));
    __asm__ volatile("csrw mtvec, %0" ::"r"(trap));
    __asm__ volatile("csrs mie, %0" ::"r"(1UL << 11));
    __asm__ volatile("csrsi mstatus, 8");
}

// The ring, and the program's tail in it.
static u64 ring;
static u64 tail;

// One doubleword into the ring, waiting while it is full (a doubleword
// is always left free, so that full and empty differ).
SHARED void put(u64 w) {
    for (;;) {
        u64 head = rd(R_CMD_HEAD);
        if ((head + RING_BYTES - tail - 8) % RING_BYTES >= 8) break;
    }
    w64(ring + tail, w);
    tail = (tail + 8) % RING_BYTES;
}

// Moves CMD_TAIL past what was put: the words are in memory first (the
// core has no cache; the fence keeps the compiler and the core in order).
SHARED void submit(void) {
    __asm__ volatile("fence" ::: "memory");
    wr(R_CMD_TAIL, (u32)tail);
}

// The ring at `at`, empty, with the engine's interrupts (FENCE, ERROR)
// enabled.
SHARED void ring_init(u64 at) {
    ring = at;
    wr(R_CMD_BASE, (u32)ring);
    wr(R_CMD_SIZE, (u32)RING_BYTES);
    wr(R_CMD_TAIL, 0);
    tail = 0;
}

// A rectangle in a command: x and y signed, width and height unsigned.
SHARED u64 rect(i32 x, i32 y, u32 w, u32 h) {
    return (u64)(u16)x | (u64)(u16)y << 16 | (u64)(u16)w << 32 | (u64)(u16)h << 48;
}

struct surface {
    u64 base;
    u32 stride, w, h;
};

SHARED void set_surface(u64 op, const struct surface *s) {
    put(op | (s->base & 0xFFFFFFFFUL) << 32);
    put((u64)s->stride | (u64)s->w << 16 | (u64)s->h << 32);
}

SHARED void fill(i32 x, i32 y, u32 w, u32 h, u16 c) {
    put(OP_FILL | (u64)c << 16);
    put(rect(x, y, w, h));
}

SHARED void copy(i32 x, i32 y, u32 w, u32 h, i32 sx, i32 sy) {
    put(OP_COPY);
    put(rect(x, y, w, h));
    put(rect(sx, sy, 0, 0));
}

SHARED void flip(const struct surface *s) { put(OP_FLIP | 1UL << 8 | (s->base & ~1UL) << 32); }

SHARED void yuv_blit(u32 dec, int bilinear, u32 matrix, u64 dst, u64 src) {
    put(OP_YUV_BLIT | (u64)dec << 8 | (u64)(bilinear != 0) << 10 | (u64)matrix << 16);
    put(dst);
    put(src);
}

// DEC_START of a whole stream (LAST), with JPEG's scale (0 to 3: 1/1 to
// 1/8; the other decoders ignore it).
SHARED void dec_start(u32 dec, u32 scale, u64 at, u64 len) {
    put(OP_DEC_START | (u64)dec << 8 | 1UL << 12 | (u64)(scale & 3) << 13 | (at & 0xFFFFFFFFUL) << 32);
    put(len);
}

static u32 fence_n;
// The interrupts the program keeps enabled between waits.
static u32 en_mask = P_CMD | P_ERROR;

// Stops on an engine error, saying so.
SHARED void check_error(u32 pend) {
    if (pend & P_ERROR) {
        puts_(who);
        puts_(": error: the GPU halted, STATUS ");
        put_hex(rd(R_STATUS));
        puts_("\n");
        halt();
    }
}

// FENCE n, submitted, and the wait for it; the clocks since `from`.
SHARED u64 fence_and_wait(u64 from) {
    fence_n++;
    put(OP_FENCE | (u64)fence_n << 32);
    submit();
    for (;;) {
        wait_irq();
        u32 pend = rd(R_PEND);
        check_error(pend);
        wr(R_PEND, pend & P_CMD);
        wr(R_EN, en_mask);
        if ((pend & P_CMD) && rd(R_FENCE) == fence_n) break;
    }
    return rdcycle() - from;
}

// ---------------------------------------------------------------------------
// Finding the GPU and its regions
// ---------------------------------------------------------------------------

// What a program knows of the GPU once gpu_find has run.
struct gpu {
    u32 W, H;            // the display
    u32 params, decp, layout;
    u32 lay[3];          // each decoder's layout word (0 if not built)
    u64 slot[3];         // each decoder's slot, in bytes
    struct found display; // the display's region
    struct found frames[3]; // each decoder's region (ok = 0 if none)
};

__attribute__((unused)) static const char *const dec_names[3] = {"jpeg", "mpeg2", "h264"};

// Finds the GPU through the device tree, prints where it and its regions
// are (`<who>: regs ... irq ... display A+S jpeg A+S ...`) and what its
// registers say (`<who>: id ... version ... size WxH params ... dec ...
// layout L J M H`: DEC_LAYOUT, then each decoder's), and checks that
// every decoder built has a region its slots, at its own layout, fit
// in. Leaves `regs` and `irq_source` set.
SHARED struct gpu gpu_find(const u8 *dtb) {
    struct gpu g;
    memset(&g, 0, sizeof g);
    struct found dev = fdt_find(dtb, "reticle,gpu2d", 0);
    if (!dev.ok) fail("no reticle,gpu2d node in the device tree");
    g.display = fdt_region(dtb, &dev, "display");
    if (!g.display.ok) fail("the GPU's node names no display region");
    for (int d = 0; d < 3; d++) g.frames[d] = fdt_region(dtb, &dev, dec_names[d]);
    regs = dev.addr;
    irq_source = dev.irq;
    puts_(who);
    puts_(": regs ");
    put_hex(regs);
    puts_(" irq ");
    put_dec(irq_source);
    puts_(" display ");
    put_hex(g.display.addr);
    puts_("+");
    put_hex(g.display.size);
    for (int d = 0; d < 3; d++) {
        if (!g.frames[d].ok) continue;
        puts_(" ");
        puts_(dec_names[d]);
        puts_(" ");
        put_hex(g.frames[d].addr);
        puts_("+");
        put_hex(g.frames[d].size);
    }
    puts_("\n");

    u32 id = rd(R_ID), version = rd(R_VERSION), size = rd(R_SIZE);
    g.params = rd(R_PARAMS);
    g.decp = rd(R_DEC_PARAMS);
    g.layout = rd(R_DEC_LAYOUT);
    g.lay[0] = rd(R_DEC_LAYOUT_JPEG);
    g.lay[1] = rd(R_DEC_LAYOUT_MPEG2);
    g.lay[2] = rd(R_DEC_LAYOUT_H264);
    g.W = size & 0xFFFF;
    g.H = size >> 16;
    puts_(who);
    puts_(": id ");
    put_hex(id);
    puts_(" version ");
    put_hex(version & 0xFFFF);
    puts_(" size ");
    put_dec(g.W);
    puts_("x");
    put_dec(g.H);
    puts_(" params ");
    put_hex(g.params);
    puts_(" dec ");
    put_hex(g.decp);
    puts_(" layout ");
    put_hex(g.layout);
    for (int d = 0; d < 3; d++) {
        puts_(" ");
        put_hex(g.lay[d]);
    }
    puts_("\n");
    if (id != GPU_ID) fail("the device is not a gpu2d");

    // Each built decoder's slots, at the start of its own region, as
    // large as its own layout's FRAME_ROWS say. A GPU before interface
    // version 5 has one layout, DEC_LAYOUT, for all of them.
    for (int d = 0; d < 3; d++) {
        if ((version & 0xFFFF) < 5) g.lay[d] = (g.decp >> d & 1) ? g.layout : 0;
        g.slot[d] = (u64)(g.lay[d] >> 16 & 0x1FFF) * 4096;
        if (!(g.decp >> d & 1)) continue;
        if (!g.frames[d].ok) fail("a decoder is built and the tree has no region for it");
        u64 need = (u64)(g.decp >> (8 + 8 * d) & 0x1F) * g.slot[d];
        if (need > g.frames[d].size) fail("a decoder's slots do not fit its region");
    }
    return g;
}

// The decoders' frame bases, each at the start of its region.
SHARED void gpu_set_frames(const struct gpu *g) {
    if (g->decp & 1) wr(R_FB_JPEG, (u32)g->frames[0].addr);
    if (g->decp & 2) wr(R_FB_MPEG2, (u32)g->frames[1].addr);
    if (g->decp & 4) wr(R_FB_H264, (u32)g->frames[2].addr);
}

// A JPEG's frame header (SOF0, SOF1 or SOF2): height, then width.
SHARED void jpeg_size(const u8 *s, u64 len, u32 *w, u32 *h) {
    u64 i = 2;
    while (i + 9 <= len) {
        if (s[i] != 0xFF) fail("the JPEG's markers are not where they should be");
        u8 m = s[i + 1];
        u32 seg = (u32)s[i + 2] << 8 | s[i + 3];
        if (m == 0xC0 || m == 0xC1 || m == 0xC2) {
            *h = (u32)s[i + 5] << 8 | s[i + 6];
            *w = (u32)s[i + 7] << 8 | s[i + 8];
            return;
        }
        i += 2 + seg;
    }
    fail("no frame header in the JPEG");
}

#endif
