// gpu_demo.c -- the SoC's 2D GPU driven from the core, through its command
// ring only.
//
// A bare-metal program for examples/rv64_soc, in M mode, with no library.
// The CPU never touches a decoder: it puts commands into the GPU's ring
// and the GPU feeds the decoders their streams, waits for their pictures
// and converts and scales them into the RGB565 framebuffer (gpu2d's
// README, "The decoders"). tests/rv64_soc.rs (`the_core_draws_and_plays_
// video_through_the_gpu`) builds it, loads it at the start of RAM, puts a
// JPEG image and an MPEG-2 stream at STREAM_BOX and lets the boot ROM's
// stub jump here. It then:
//
//   1. finds the GPU through the device tree the stub hands over in a1:
//      the node compatible with "reticle,gpu2d", its registers (reg), its
//      PLIC source (interrupts) and its two memory regions (memory-region:
//      the display's, for the framebuffers and the ring, and the frames',
//      for the decoders' slots);
//   2. reads ID, VERSION, SIZE, PARAMS, DEC_PARAMS and DEC_LAYOUT, checks
//      that JPEG and MPEG-2 are built and that two framebuffers, the ring
//      and every built decoder's slots fit the regions, and places them;
//   3. reads the picture sizes from the streams' own headers (a JPEG's
//      SOF, an MPEG-2 sequence header), since the commands that blit a
//      picture are queued before it is decoded;
//   4. programs the PLIC (the GPU's source at priority 1, enabled for
//      context 0, M mode), the GPU (the frame bases, the ring, EN = CMD |
//      ERROR, the display's stride and ENABLE left pending, RUN);
//   5. queues one stage of commands at a time, each ending with FENCE n,
//      and sleeps in WFI until the GPU's interrupt says FENCE reached n:
//
//      stage 1, into framebuffer 0: clear the screen; decode the JPEG and
//               YUV_BLIT it scaled (bilinear, BT.601 full range); FILL a
//               rectangle and COPY it to the opposite corner; FLIP to the
//               buffer with WAIT, which also turns the display on (the
//               commit takes the pending ENABLE and stride with the base);
//      stage 2, into framebuffer 1: COPY the whole screen across, then
//               scroll a window up by four lines (an overlapping COPY,
//               forwards) and FILL the strip it leaves; FLIP with WAIT;
//      stage 3, into framebuffer 0: the same across, then scroll the
//               window right by three pixels (overlapping, backwards) and
//               FILL the column it leaves; FLIP with WAIT;
//      then, for each MPEG-2 picture the test asks for, into the buffer
//               not on screen: DEC_WAIT, YUV_BLIT to the whole screen
//               (BT.601 limited range), DEC_RELEASE, FLIP with WAIT;
//
//   6. prints what the display counted (FRAMES, UNDERRUNS) and halts.
//
// tests/rv64_soc.rs renders the same script with its reference renderer
// and requires every frame the pixel stream showed to be one of the
// stages' pictures, in order, whole, none skipped; the constants below
// (colours, rectangles) are written again there.
//
// What it prints, a line each, every line through the 16550:
//
//   gpu: regs 0x10020000 irq 12 display 0x...+0x... frames 0x...+0x...
//   gpu: id 0x47503244 version 0x4 size 64x48 params 0x... dec 0x... layout 0x...
//   gpu: fb 0x... 0x... ring 0x... jpeg 0x... mpeg2 0x...
//   gpu: jpeg WxH, N bytes; mpeg2 WxH, N bytes, P pictures
//   stage 1 clear, jpeg, rect: clocks C
//   stage 2 scroll up: clocks C
//   stage 3 scroll right: clocks C
//   mpeg2 picture K: WxH poc P clocks C
//   ...
//   gpu: done, F flips, frames N, underruns U, status 0x.., irqs I, clocks C
//
// or a line starting `gpu: error` and a halt. `clocks` are mcycle from
// the stage's first command to its FENCE's interrupt.

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long u64;
typedef long i64;
typedef int i32;

// ---------------------------------------------------------------------------
// The platform (rtl/rv64_soc.v): fixed addresses of the console and the
// interrupt controller. The GPU's are taken from the device tree.
// ---------------------------------------------------------------------------

#define UART 0x10000000UL
#define PLIC 0x0C000000UL
#define PLIC_PRIO(s) (PLIC + 4 * (s))
#define PLIC_EN0 (PLIC + 0x2000)
#define PLIC_CLAIM0 (PLIC + 0x200004)

// Where the test puts the streams: a doubleword "GPUDEMO1", then the
// number of MPEG-2 pictures to show, then the JPEG (a doubleword length,
// its bytes, padded to a doubleword) and the MPEG-2 stream the same way.
#define STREAM_BOX 0x81000000UL
#define STREAM_MAGIC 0x314f4d4544555047UL /* "GPUDEMO1", little-endian */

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

#define GPU_ID 0x47503244u
#define P_CMD 1
#define P_ERROR 8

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

// The script's colours, RGB565; tests/rv64_soc.rs has the same.
#define C_BACK 0x2945
#define C_RECT 0xF800
#define C_STRIP 0x07E0
#define C_BAR 0x001F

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

static void uart_init(void) {
    w8(UART + 3, 0x03); // 8N1, divisor latch closed (its reset value is 1)
    w8(UART + 2, 0x07); // FIFOs on and cleared
    w8(UART + 1, 0x00); // no UART interrupts
}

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

static void put_hex(u64 v) {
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

static void put_dec(i64 v) {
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

static void halt(void) {
    __asm__ volatile("csrci mstatus, 8");
    for (;;) __asm__ volatile("wfi");
}

static void fail(const char *why) {
    puts_("gpu: error: ");
    puts_(why);
    puts_("\n");
    halt();
}

// ---------------------------------------------------------------------------
// The device tree: just enough of a flattened tree walk to find one node
// by compatible string and another by phandle (h264_bare.c's, reading two
// memory-region phandles where that reads one).
// ---------------------------------------------------------------------------

static u32 be32(const void *p) {
    const u8 *b = p;
    return (u32)b[0] << 24 | (u32)b[1] << 16 | (u32)b[2] << 8 | b[3];
}

static int streq(const char *a, const char *b) {
    while (*a && *a == *b) a++, b++;
    return *a == *b;
}

static u64 strlen_(const char *s) {
    u64 n = 0;
    while (s[n]) n++;
    return n;
}

// True if the stringlist prop of `len` bytes contains `want`.
static int has_string(const char *prop, u32 len, const char *want) {
    u32 at = 0;
    while (at < len) {
        if (streq(prop + at, want)) return 1;
        at += (u32)strlen_(prop + at) + 1;
    }
    return 0;
}

static u64 cells(const u8 *p, u32 n) {
    u64 v = 0;
    for (u32 i = 0; i < n; i++) v = v << 32 | be32(p + 4 * i);
    return v;
}

struct found {
    int ok;
    u64 addr, size;
    u32 irq, region[2];
};

#define FDT_BEGIN 1
#define FDT_END_NODE 2
#define FDT_PROP 3
#define FDT_NOP 4

// Finds the node that is compatible with `compat` (if compat) or whose
// phandle is `phandle` (otherwise), and reads its first reg entry, its
// first interrupt and its first two memory-region phandles.
// #address-cells and #size-cells are the parent's, as the binding says,
// tracked down the walk (defaults 2 and 1).
static struct found fdt_find(const u8 *fdt, const char *compat, u32 phandle) {
    struct found f = {0, 0, 0, 0, {0, 0}};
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
            struct found here = {0, 0, 0, 0, {0, 0}};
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
                    if (len >= 4) here.region[0] = be32(val);
                    if (len >= 8) here.region[1] = be32(val + 4);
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
            return f;
        }
    }
}

// ---------------------------------------------------------------------------
// The streams' sizes, from their own headers
// ---------------------------------------------------------------------------

// A JPEG's frame header (SOF0, SOF1 or SOF2): height, then width.
static void jpeg_size(const u8 *s, u64 len, u32 *w, u32 *h) {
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

// An MPEG-2 sequence header (00 00 01 B3): 12 bits of width, 12 of height.
static void mpeg2_size(const u8 *s, u64 len, u32 *w, u32 *h) {
    for (u64 i = 0; i + 7 <= len; i++) {
        if (s[i] == 0 && s[i + 1] == 0 && s[i + 2] == 1 && s[i + 3] == 0xB3) {
            *w = (u32)s[i + 4] << 4 | s[i + 5] >> 4;
            *h = (u32)(s[i + 5] & 15) << 8 | s[i + 6];
            return;
        }
    }
    fail("no sequence header in the MPEG-2 stream");
}

// ---------------------------------------------------------------------------
// The GPU
// ---------------------------------------------------------------------------

static u64 regs;          // the GPU's registers, from the device tree
static u32 irq_source;    // its PLIC source, likewise
static volatile u32 irq_seen;
static u32 irq_count;

static inline u32 rd(u32 off) { return r32(regs + off); }
static inline void wr(u32 off, u32 v) { w32(regs + off, v); }

// The machine-mode trap handler: only the external interrupt is
// expected. It masks the GPU's interrupt (EN = 0: the level falls a clock
// later) and leaves PEND to the main loop, which unmasks it when it has
// looked at it, as h264_bare.c does with its decoder.
__attribute__((interrupt("machine"), aligned(4))) static void trap(void) {
    u64 cause;
    __asm__ volatile("csrr %0, mcause" : "=r"(cause));
    if (cause != (1UL << 63 | 11)) {
        puts_("gpu: error: unexpected trap, mcause ");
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
// says, and the handler runs once MIE is set again.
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

// The ring, and the program's tail in it.
static u64 ring;
static u64 tail;

// One doubleword into the ring, waiting while it is full (a doubleword
// is always left free, so that full and empty differ).
static void put(u64 w) {
    for (;;) {
        u64 head = rd(R_CMD_HEAD);
        if ((head + RING_BYTES - tail - 8) % RING_BYTES >= 8) break;
    }
    w64(ring + tail, w);
    tail = (tail + 8) % RING_BYTES;
}

// Moves CMD_TAIL past what was put: the words are in memory first (the
// core has no cache; the fence keeps the compiler and the core in order).
static void submit(void) {
    __asm__ volatile("fence" ::: "memory");
    wr(R_CMD_TAIL, (u32)tail);
}

// A rectangle in a command: x and y signed, width and height unsigned.
static u64 rect(i32 x, i32 y, u32 w, u32 h) {
    return (u64)(u16)x | (u64)(u16)y << 16 | (u64)(u16)w << 32 | (u64)(u16)h << 48;
}

struct surface {
    u64 base;
    u32 stride, w, h;
};

static void set_surface(u64 op, const struct surface *s) {
    put(op | (s->base & 0xFFFFFFFFUL) << 32);
    put((u64)s->stride | (u64)s->w << 16 | (u64)s->h << 32);
}

static void fill(i32 x, i32 y, u32 w, u32 h, u16 c) {
    put(OP_FILL | (u64)c << 16);
    put(rect(x, y, w, h));
}

static void copy(i32 x, i32 y, u32 w, u32 h, i32 sx, i32 sy) {
    put(OP_COPY);
    put(rect(x, y, w, h));
    put(rect(sx, sy, 0, 0));
}

static void flip(const struct surface *s) { put(OP_FLIP | 1UL << 8 | (s->base & ~1UL) << 32); }

static void yuv_blit(u32 dec, int bilinear, u32 matrix, u64 dst, u64 src) {
    put(OP_YUV_BLIT | (u64)dec << 8 | (u64)(bilinear != 0) << 10 | (u64)matrix << 16);
    put(dst);
    put(src);
}

static u32 fence_n;

// FENCE n, submitted, and the wait for it; the clocks since `from`.
static u64 fence_and_wait(u64 from) {
    fence_n++;
    put(OP_FENCE | (u64)fence_n << 32);
    submit();
    for (;;) {
        wait_irq();
        u32 pend = rd(R_PEND);
        if (pend & P_ERROR) {
            puts_("gpu: error: the GPU halted, STATUS ");
            put_hex(rd(R_STATUS));
            puts_("\n");
            halt();
        }
        wr(R_PEND, pend & P_CMD);
        wr(R_EN, P_CMD | P_ERROR);
        if ((pend & P_CMD) && rd(R_FENCE) == fence_n) break;
    }
    return rdcycle() - from;
}

static u64 align_up(u64 v, u64 a) { return (v + a - 1) & ~(a - 1); }

int main(u64 hartid, const u8 *dtb) {
    (void)hartid;
    uart_init();

    struct found dev = fdt_find(dtb, "reticle,gpu2d", 0);
    if (!dev.ok) fail("no reticle,gpu2d node in the device tree");
    if (!dev.region[0] || !dev.region[1]) fail("the GPU's node has not two memory-regions");
    struct found disp = fdt_find(dtb, 0, dev.region[0]);
    struct found frames = fdt_find(dtb, 0, dev.region[1]);
    if (!disp.ok || !frames.ok) fail("a memory-region names no node");
    regs = dev.addr;
    irq_source = dev.irq;
    puts_("gpu: regs ");
    put_hex(regs);
    puts_(" irq ");
    put_dec(irq_source);
    puts_(" display ");
    put_hex(disp.addr);
    puts_("+");
    put_hex(disp.size);
    puts_(" frames ");
    put_hex(frames.addr);
    puts_("+");
    put_hex(frames.size);
    puts_("\n");

    u32 id = rd(R_ID), version = rd(R_VERSION), size = rd(R_SIZE);
    u32 params = rd(R_PARAMS), decp = rd(R_DEC_PARAMS), layout = rd(R_DEC_LAYOUT);
    u32 W = size & 0xFFFF, H = size >> 16;
    puts_("gpu: id ");
    put_hex(id);
    puts_(" version ");
    put_hex(version & 0xFFFF);
    puts_(" size ");
    put_dec(W);
    puts_("x");
    put_dec(H);
    puts_(" params ");
    put_hex(params);
    puts_(" dec ");
    put_hex(decp);
    puts_(" layout ");
    put_hex(layout);
    puts_("\n");
    if (id != GPU_ID) fail("the device is not a gpu2d");
    if ((decp & 3) != 3) fail("JPEG and MPEG-2 are not both built");
    if (W < 16 || H < 16) fail("a display smaller than the script's rectangles");

    // The display's region: two framebuffers, then the ring.
    u64 fb_bytes = align_up((u64)W * 2 * H, 4096);
    struct surface fb[2] = {
        {disp.addr, W * 2, W, H},
        {disp.addr + fb_bytes, W * 2, W, H},
    };
    ring = disp.addr + 2 * fb_bytes;
    if (2 * fb_bytes + RING_BYTES > disp.size) fail("the display's region is too small");

    // The frames' region: each built decoder's slots, one after another.
    u64 slot = (u64)(layout >> 16 & 0x1FFF) * 4096;
    u64 at = frames.addr;
    u64 fbase[3] = {0, 0, 0};
    for (int d = 0; d < 3; d++) {
        if (!(decp >> d & 1)) continue;
        fbase[d] = at;
        at += (u64)(decp >> (8 + 8 * d) & 0x1F) * slot;
    }
    if (at > frames.addr + frames.size) fail("the frames' region is too small");
    puts_("gpu: fb ");
    put_hex(fb[0].base);
    puts_(" ");
    put_hex(fb[1].base);
    puts_(" ring ");
    put_hex(ring);
    puts_(" jpeg ");
    put_hex(fbase[0]);
    puts_(" mpeg2 ");
    put_hex(fbase[1]);
    puts_("\n");

    // The streams the test left.
    if (r64(STREAM_BOX) != STREAM_MAGIC) fail("no streams at STREAM_BOX");
    u64 pictures = r64(STREAM_BOX + 8);
    u64 jpeg_len = r64(STREAM_BOX + 16);
    u64 jpeg = STREAM_BOX + 24;
    u64 m2v_len = r64(jpeg + align_up(jpeg_len, 8));
    u64 m2v = jpeg + align_up(jpeg_len, 8) + 8;
    u32 jw = 0, jh = 0, mw = 0, mh = 0;
    jpeg_size((const u8 *)jpeg, jpeg_len, &jw, &jh);
    mpeg2_size((const u8 *)m2v, m2v_len, &mw, &mh);
    puts_("gpu: jpeg ");
    put_dec(jw);
    puts_("x");
    put_dec(jh);
    puts_(", ");
    put_dec((i64)jpeg_len);
    puts_(" bytes; mpeg2 ");
    put_dec(mw);
    puts_("x");
    put_dec(mh);
    puts_(", ");
    put_dec((i64)m2v_len);
    puts_(" bytes, ");
    put_dec((i64)pictures);
    puts_(" pictures\n");

    // The GPU: frame bases, the ring, the interrupt, the display pending.
    if (decp & 1) wr(R_FB_JPEG, (u32)fbase[0]);
    if (decp & 2) wr(R_FB_MPEG2, (u32)fbase[1]);
    if (decp & 4) wr(R_FB_H264, (u32)fbase[2]);
    wr(R_CMD_BASE, (u32)ring);
    wr(R_CMD_SIZE, (u32)RING_BYTES);
    wr(R_CMD_TAIL, 0);
    tail = 0;
    wr(R_EN, P_CMD | P_ERROR);
    w32(PLIC_PRIO(irq_source), 1);
    w32(PLIC_EN0 + 4 * (irq_source / 32), 1u << (irq_source % 32));
    __asm__ volatile("csrw mtvec, %0" ::"r"(trap));
    __asm__ volatile("csrs mie, %0" ::"r"(1UL << 11));
    __asm__ volatile("csrsi mstatus, 8");
    wr(R_SCAN_STRIDE, W * 2);
    wr(R_SCAN_WLO, 0);
    wr(R_SCAN_WHI, 0);
    wr(R_SCAN_CTRL, 1); // ENABLE, pending until the first FLIP commits it
    wr(R_CTRL, 1);      // RUN

    // The script's rectangles, from the display's size.
    i32 rw = (i32)W / 5, rh = (i32)H / 6;
    i32 wx = (i32)W / 8, wy = (i32)H / 6, ww = (i32)W * 3 / 4, wh = (i32)H / 2;
    u64 t0 = rdcycle(), t;
    u64 flips = 0;

    // Stage 1: clear, the JPEG scaled, a rectangle and a copy of it.
    t = rdcycle();
    set_surface(OP_SET_DST, &fb[0]);
    fill(0, 0, W, H, C_BACK);
    put(OP_DEC_START | (u64)DEC_JPEG << 8 | 1UL << 12 | (jpeg & 0xFFFFFFFFUL) << 32);
    put(jpeg_len);
    put(OP_DEC_WAIT | (u64)DEC_JPEG << 8);
    yuv_blit(DEC_JPEG, 1, 2, rect((i32)W / 16, (i32)H / 12, W * 7 / 8, H * 3 / 4),
             rect(0, 0, jw, jh));
    put(OP_DEC_RELEASE | (u64)DEC_JPEG << 8);
    fill(2, 2, (u32)rw, (u32)rh, C_RECT);
    set_surface(OP_SET_SRC, &fb[0]);
    copy((i32)W - rw - 2, (i32)H - rh - 2, (u32)rw, (u32)rh, 2, 2);
    flip(&fb[0]);
    flips++;
    u64 c = fence_and_wait(t);
    puts_("stage 1 clear, jpeg, rect: clocks ");
    put_dec((i64)c);
    puts_("\n");

    // Stage 2: the screen across to the other buffer, a window scrolled
    // up by four lines, the strip it leaves filled.
    t = rdcycle();
    set_surface(OP_SET_DST, &fb[1]);
    set_surface(OP_SET_SRC, &fb[0]);
    copy(0, 0, W, H, 0, 0);
    set_surface(OP_SET_SRC, &fb[1]);
    copy(wx, wy, (u32)ww, (u32)wh - 4, wx, wy + 4);
    fill(wx, wy + wh - 4, (u32)ww, 4, C_STRIP);
    flip(&fb[1]);
    flips++;
    c = fence_and_wait(t);
    puts_("stage 2 scroll up: clocks ");
    put_dec((i64)c);
    puts_("\n");

    // Stage 3: back across, the window scrolled right by three pixels,
    // the column it leaves filled.
    t = rdcycle();
    set_surface(OP_SET_DST, &fb[0]);
    set_surface(OP_SET_SRC, &fb[1]);
    copy(0, 0, W, H, 0, 0);
    set_surface(OP_SET_SRC, &fb[0]);
    copy(wx + 3, wy, (u32)ww - 3, (u32)wh, wx, wy);
    fill(wx, wy, 3, (u32)wh, C_BAR);
    flip(&fb[0]);
    flips++;
    c = fence_and_wait(t);
    puts_("stage 3 scroll right: clocks ");
    put_dec((i64)c);
    puts_("\n");

    // MPEG-2: each picture into the buffer not on screen, then FLIP.
    put(OP_DEC_START | (u64)DEC_MPEG2 << 8 | 1UL << 12 | (m2v & 0xFFFFFFFFUL) << 32);
    put(m2v_len);
    for (u64 k = 0; k < pictures; k++) {
        const struct surface *back = &fb[(k + 1) % 2];
        t = rdcycle();
        put(OP_DEC_WAIT | (u64)DEC_MPEG2 << 8);
        set_surface(OP_SET_DST, back);
        yuv_blit(DEC_MPEG2, 1, 0, rect(0, 0, W, H), rect(0, 0, mw, mh));
        put(OP_DEC_RELEASE | (u64)DEC_MPEG2 << 8);
        flip(back);
        flips++;
        c = fence_and_wait(t);
        u32 psize = rd(R_PIC_SIZE), info = rd(R_PIC_INFO);
        if (!(info & 1u << 8)) fail("the MPEG-2 stream ended before its pictures");
        puts_("mpeg2 picture ");
        put_dec((i64)k);
        puts_(": ");
        put_dec(psize & 0xFFF);
        puts_("x");
        put_dec(psize >> 16 & 0xFFF);
        puts_(" poc ");
        put_dec(rd(R_PIC_POC));
        puts_(" clocks ");
        put_dec((i64)c);
        puts_("\n");
    }

    puts_("gpu: done, ");
    put_dec((i64)flips);
    puts_(" flips, frames ");
    put_dec(rd(R_FRAMES));
    puts_(", underruns ");
    put_dec(rd(R_UNDERRUNS));
    puts_(", status ");
    put_hex(rd(R_STATUS));
    puts_(", irqs ");
    put_dec(irq_count);
    puts_(", clocks ");
    put_dec((i64)(rdcycle() - t0));
    puts_("\n");
    halt();
    return 0;
}
