// h264_bare.c -- H.264 decoded by the SoC's decoder, driven from the core.
//
// A bare-metal program for examples/rv64_soc, in M mode, with no library.
// The decoder as a device of the core is an interim test vehicle (the
// README, "The H.264 decoder"): this program stands in for the GPU that
// is to drive the decoders, to prove the decoder, the RAM arbiter and
// memory shared with the core.
// tests/rv64_soc.rs (`the_core_decodes_h264_through_the_device`) builds
// it, loads it at the start of RAM, puts an Annex B stream at STREAM_BOX
// and lets the boot ROM's stub jump here. It then:
//
//   1. finds the decoder through the device tree the stub hands over in
//      a1: the node compatible with "reticle,h264-accel", its registers
//      (reg), its PLIC source (interrupts) and its frame memory (the
//      reserved-memory node memory-region points at);
//   2. reads ID, PARAMS, LAYOUT and REGION, and checks the frame region
//      is large enough;
//   3. parses the stream's SPS for the picture's size, its cropping and
//      max_num_ref_frames (the device reports none of them), and checks
//      the build can hold it: the width within MAX_W_MBS and TW, the
//      height within TH, and NSLOT >= max_num_ref_frames + 2;
//   4. programs the PLIC (the decoder's source at priority 1, enabled
//      for context 0, M mode) and the device (FRAME_BASE, EN, BS_ADDR,
//      BS_LEN, CTRL = START | LAST);
//   5. sleeps in WFI. The interrupt handler claims the PLIC source, masks
//      the device's interrupt (EN = 0, so the level falls), sets a flag
//      and completes; the main loop then services PEND: for each picture
//      it pops DISP, reads the cropped frame out of the slot with the
//      formula of ip/video/h264_accel/README.md ("Finding a sample"),
//      computes the MD5 of the frame as I420 (Y, then Cb, then Cr, each
//      row by row: what ffmpeg's `-f framemd5` / `-f md5` digest), prints
//      it, and gives back the slot it held before; and re-enables EN;
//   6. at DONE gives back the slot it holds, prints a summary and halts.
//
// What it prints, a line each, every line through the 16550:
//
//   h264: regs 0x10010000 irq 11 frames 0x81258000+0x100000
//   h264: id 0x... params 0x... layout 0x... region 0x...
//   h264: stream N bytes, WxH coded, crop l r t b, refs R
//   frame K slot S poc P md5 <32 hex digits> clock C read R
//   ...
//   h264: done, F frames, status 0x.., irqs I, clocks C
//
// or a line starting `h264: error` and a halt. `clock` is mcycle when the
// picture was popped, counted from the START write; `read` is the clocks
// the core spent de-tiling it and computing its MD5.

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long u64;
typedef long i64;
typedef int i32;

// ---------------------------------------------------------------------------
// The platform (rtl/rv64_soc.v): fixed addresses of the console and the
// interrupt controller. The decoder's are taken from the device tree.
// ---------------------------------------------------------------------------

#define UART 0x10000000UL
#define PLIC 0x0C000000UL
#define PLIC_PRIO(s) (PLIC + 4 * (s))
#define PLIC_EN0 (PLIC + 0x2000)
#define PLIC_THR0 (PLIC + 0x200000)
#define PLIC_CLAIM0 (PLIC + 0x200004)

// Where the test puts the stream: a doubleword "H264STRM", a doubleword
// length in bytes, then the bytes.
#define STREAM_BOX 0x80800000UL
#define STREAM_MAGIC 0x4d52545334363248UL /* "H264STRM", little-endian */

// h264_accel's registers (its README, "Registers").
#define R_ID 0x00
#define R_CTRL 0x08
#define R_STATUS 0x10
#define R_PEND 0x18
#define R_EN 0x20
#define R_BS_ADDR 0x28
#define R_BS_LEN 0x30
#define R_FRAME_BASE 0x38
#define R_DISP 0x40
#define R_RELEASE 0x50
#define R_PARAMS 0x58
#define R_LAYOUT 0x60
#define R_REGION 0x68

#define CTRL_START 1
#define CTRL_RESET 2
#define CTRL_LAST 4
#define P_PIC 1
#define P_FETCHED 2
#define P_DONE 4
#define P_DSTAT 8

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
    puts_("h264: error: ");
    puts_(why);
    puts_("\n");
    halt();
}

// ---------------------------------------------------------------------------
// The device tree: just enough of a flattened tree walk to find one node
// by compatible string and another by phandle.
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
    u32 irq, region;
};

#define FDT_BEGIN 1
#define FDT_END_NODE 2
#define FDT_PROP 3
#define FDT_NOP 4
#define FDT_END 9

// Finds the node that is compatible with `compat` (if compat) or whose
// phandle is `phandle` (otherwise), and reads its first reg entry, its
// first interrupt and its memory-region phandle. #address-cells and
// #size-cells are the parent's, as the binding says, tracked down the
// walk (defaults 2 and 1).
static struct found fdt_find(const u8 *fdt, const char *compat, u32 phandle) {
    struct found f = {0, 0, 0, 0, 0};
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
            struct found here = {0, 0, 0, 0, 0};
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
                if (streq(pn, "memory-region") && len >= 4) here.region = be32(val);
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
// The stream: Annex B NAL units, and the SPS as far as size and cropping
// ---------------------------------------------------------------------------

struct bits {
    const u8 *b;
    u32 len, pos;
};

static u32 get_u(struct bits *r, u32 n) {
    u32 v = 0;
    while (n--) {
        u32 byte = r->pos / 8 < r->len ? r->b[r->pos / 8] : 0;
        v = v << 1 | (byte >> (7 - r->pos % 8) & 1);
        r->pos++;
    }
    return v;
}

static u32 get_ue(struct bits *r) {
    u32 zeros = 0;
    while (get_u(r, 1) == 0)
        if (++zeros >= 32) fail("an Exp-Golomb code longer than 32 bits");
    return (1U << zeros) - 1 + get_u(r, zeros);
}

static i32 get_se(struct bits *r) {
    u32 k = get_ue(r);
    i32 m = (i32)((k + 1) / 2);
    return k & 1 ? m : -m;
}

struct picture {
    u32 valid, w_mbs, h_mbs, crop[4], refs;
};

static struct picture sps_table[32];
static u8 pps_sps[256];
static u8 pps_valid[256];

// The SPS of 7.3.2.1.1, as far as the size and cropping.
static void parse_sps(struct bits *b) {
    u32 profile = get_u(b, 8);
    get_u(b, 16);
    u32 id = get_ue(b);
    if (id >= 32) fail("an SPS id over 31");
    if (profile == 100 || profile == 110 || profile == 122 || profile == 244 || profile == 44 ||
        profile == 83 || profile == 86 || profile == 118 || profile == 128 || profile == 138 ||
        profile == 139 || profile == 134 || profile == 135) {
        u32 chroma = get_ue(b);
        if (chroma == 3) get_u(b, 1);
        get_ue(b);
        get_ue(b);
        get_u(b, 1);
        if (get_u(b, 1)) {
            for (u32 i = 0; i < (chroma == 3 ? 12U : 8U); i++) {
                if (get_u(b, 1)) {
                    u32 size = i < 6 ? 16 : 64;
                    i32 last = 8, next = 8;
                    for (u32 j = 0; j < size; j++) {
                        if (next) next = (last + get_se(b) + 256) % 256;
                        if (next) last = next;
                    }
                }
            }
        }
    }
    get_ue(b); // log2_max_frame_num_minus4
    u32 poc_type = get_ue(b);
    if (poc_type == 0) {
        get_ue(b);
    } else if (poc_type == 1) {
        get_u(b, 1);
        get_se(b);
        get_se(b);
        u32 n = get_ue(b);
        for (u32 i = 0; i < n; i++) get_se(b);
    }
    struct picture p = {1, 0, 0, {0, 0, 0, 0}, 0};
    p.refs = get_ue(b);
    get_u(b, 1);
    p.w_mbs = get_ue(b) + 1;
    u32 h_units = get_ue(b) + 1;
    u32 frame_mbs_only = get_u(b, 1);
    if (!frame_mbs_only) get_u(b, 1);
    get_u(b, 1);
    if (get_u(b, 1))
        for (int i = 0; i < 4; i++) p.crop[i] = get_ue(b);
    p.h_mbs = h_units * (2 - frame_mbs_only);
    sps_table[id] = p;
}

// The first bytes of a NAL unit's RBSP, emulation prevention removed.
static u8 rbsp[512];

static u32 unescape(const u8 *s, u32 len) {
    u32 n = 0, zeros = 0;
    for (u32 i = 0; i < len && n < sizeof rbsp; i++) {
        if (zeros >= 2 && s[i] == 3) {
            zeros = 0;
            continue;
        }
        zeros = s[i] == 0 ? zeros + 1 : 0;
        rbsp[n++] = s[i];
    }
    return n;
}

// The picture the stream's first slice activates.
static struct picture picture_of(const u8 *s, u32 len) {
    u32 i = 0;
    while (i + 3 <= len) {
        if (!(s[i] == 0 && s[i + 1] == 0 && s[i + 2] == 1)) {
            i++;
            continue;
        }
        u32 st = i + 3, end = st;
        while (end + 3 <= len && !(s[end] == 0 && s[end + 1] == 0 && s[end + 2] == 1)) end++;
        if (end + 3 > len) end = len;
        i = end;
        if (st >= end) continue;
        u32 type = s[st] & 0x1F;
        struct bits b = {rbsp, unescape(s + st + 1, end - st - 1), 0};
        if (type == 7) {
            parse_sps(&b);
        } else if (type == 8) {
            u32 id = get_ue(&b);
            u32 sps = get_ue(&b);
            if (id < 256 && sps < 32) {
                pps_sps[id] = (u8)sps;
                pps_valid[id] = 1;
            }
        } else if (type == 1 || type == 5) {
            get_ue(&b);
            get_ue(&b);
            u32 pps = get_ue(&b);
            if (pps >= 256 || !pps_valid[pps] || !sps_table[pps_sps[pps]].valid)
                fail("the first slice names a parameter set the stream did not give");
            return sps_table[pps_sps[pps]];
        }
    }
    fail("a stream with no slice");
    struct picture none = {0, 0, 0, {0, 0, 0, 0}, 0};
    return none;
}

// ---------------------------------------------------------------------------
// MD5 (RFC 1321)
// ---------------------------------------------------------------------------

struct md5 {
    u32 h[4];
    u64 len;
    union {
        u8 b[64];
        u32 w[16];
        u64 d[8];
    } buf;
    u32 fill;
};

static void md5_init(struct md5 *m) {
    m->h[0] = 0x67452301;
    m->h[1] = 0xefcdab89;
    m->h[2] = 0x98badcfe;
    m->h[3] = 0x10325476;
    m->len = 0;
    m->fill = 0;
}

// The four rounds written out: a table-driven loop cost this core about
// twice the clocks a byte.
#define F(x, y, z) (((x) & (y)) | (~(x) & (z)))
#define G(x, y, z) (((x) & (z)) | ((y) & ~(z)))
#define H(x, y, z) ((x) ^ (y) ^ (z))
#define I(x, y, z) ((y) ^ ((x) | ~(z)))
#define STEP(f, a, b, c, d, x, k, s)                                                             \
    do {                                                                                     \
        a += f(b, c, d) + (x) + (k);                                                         \
        a = (a << (s) | a >> (32 - (s))) + b;                                                \
    } while (0)

// One 64-byte block, the words little-endian, as the core is.
static void md5_block(struct md5 *m) {
    const u32 *w = m->buf.w;
    u32 a = m->h[0], b = m->h[1], c = m->h[2], d = m->h[3];
    STEP(F, a, b, c, d, w[0], 0xd76aa478, 7);
    STEP(F, d, a, b, c, w[1], 0xe8c7b756, 12);
    STEP(F, c, d, a, b, w[2], 0x242070db, 17);
    STEP(F, b, c, d, a, w[3], 0xc1bdceee, 22);
    STEP(F, a, b, c, d, w[4], 0xf57c0faf, 7);
    STEP(F, d, a, b, c, w[5], 0x4787c62a, 12);
    STEP(F, c, d, a, b, w[6], 0xa8304613, 17);
    STEP(F, b, c, d, a, w[7], 0xfd469501, 22);
    STEP(F, a, b, c, d, w[8], 0x698098d8, 7);
    STEP(F, d, a, b, c, w[9], 0x8b44f7af, 12);
    STEP(F, c, d, a, b, w[10], 0xffff5bb1, 17);
    STEP(F, b, c, d, a, w[11], 0x895cd7be, 22);
    STEP(F, a, b, c, d, w[12], 0x6b901122, 7);
    STEP(F, d, a, b, c, w[13], 0xfd987193, 12);
    STEP(F, c, d, a, b, w[14], 0xa679438e, 17);
    STEP(F, b, c, d, a, w[15], 0x49b40821, 22);
    STEP(G, a, b, c, d, w[1], 0xf61e2562, 5);
    STEP(G, d, a, b, c, w[6], 0xc040b340, 9);
    STEP(G, c, d, a, b, w[11], 0x265e5a51, 14);
    STEP(G, b, c, d, a, w[0], 0xe9b6c7aa, 20);
    STEP(G, a, b, c, d, w[5], 0xd62f105d, 5);
    STEP(G, d, a, b, c, w[10], 0x02441453, 9);
    STEP(G, c, d, a, b, w[15], 0xd8a1e681, 14);
    STEP(G, b, c, d, a, w[4], 0xe7d3fbc8, 20);
    STEP(G, a, b, c, d, w[9], 0x21e1cde6, 5);
    STEP(G, d, a, b, c, w[14], 0xc33707d6, 9);
    STEP(G, c, d, a, b, w[3], 0xf4d50d87, 14);
    STEP(G, b, c, d, a, w[8], 0x455a14ed, 20);
    STEP(G, a, b, c, d, w[13], 0xa9e3e905, 5);
    STEP(G, d, a, b, c, w[2], 0xfcefa3f8, 9);
    STEP(G, c, d, a, b, w[7], 0x676f02d9, 14);
    STEP(G, b, c, d, a, w[12], 0x8d2a4c8a, 20);
    STEP(H, a, b, c, d, w[5], 0xfffa3942, 4);
    STEP(H, d, a, b, c, w[8], 0x8771f681, 11);
    STEP(H, c, d, a, b, w[11], 0x6d9d6122, 16);
    STEP(H, b, c, d, a, w[14], 0xfde5380c, 23);
    STEP(H, a, b, c, d, w[1], 0xa4beea44, 4);
    STEP(H, d, a, b, c, w[4], 0x4bdecfa9, 11);
    STEP(H, c, d, a, b, w[7], 0xf6bb4b60, 16);
    STEP(H, b, c, d, a, w[10], 0xbebfbc70, 23);
    STEP(H, a, b, c, d, w[13], 0x289b7ec6, 4);
    STEP(H, d, a, b, c, w[0], 0xeaa127fa, 11);
    STEP(H, c, d, a, b, w[3], 0xd4ef3085, 16);
    STEP(H, b, c, d, a, w[6], 0x04881d05, 23);
    STEP(H, a, b, c, d, w[9], 0xd9d4d039, 4);
    STEP(H, d, a, b, c, w[12], 0xe6db99e5, 11);
    STEP(H, c, d, a, b, w[15], 0x1fa27cf8, 16);
    STEP(H, b, c, d, a, w[2], 0xc4ac5665, 23);
    STEP(I, a, b, c, d, w[0], 0xf4292244, 6);
    STEP(I, d, a, b, c, w[7], 0x432aff97, 10);
    STEP(I, c, d, a, b, w[14], 0xab9423a7, 15);
    STEP(I, b, c, d, a, w[5], 0xfc93a039, 21);
    STEP(I, a, b, c, d, w[12], 0x655b59c3, 6);
    STEP(I, d, a, b, c, w[3], 0x8f0ccc92, 10);
    STEP(I, c, d, a, b, w[10], 0xffeff47d, 15);
    STEP(I, b, c, d, a, w[1], 0x85845dd1, 21);
    STEP(I, a, b, c, d, w[8], 0x6fa87e4f, 6);
    STEP(I, d, a, b, c, w[15], 0xfe2ce6e0, 10);
    STEP(I, c, d, a, b, w[6], 0xa3014314, 15);
    STEP(I, b, c, d, a, w[13], 0x4e0811a1, 21);
    STEP(I, a, b, c, d, w[4], 0xf7537e82, 6);
    STEP(I, d, a, b, c, w[11], 0xbd3af235, 10);
    STEP(I, c, d, a, b, w[2], 0x2ad7d2bb, 15);
    STEP(I, b, c, d, a, w[9], 0xeb86d391, 21);
    m->h[0] += a;
    m->h[1] += b;
    m->h[2] += c;
    m->h[3] += d;
}

static void md5_update(struct md5 *m, const u8 *p, u32 n) {
    m->len += n;
    while (n) {
        u32 take = 64 - m->fill;
        if (take > n) take = n;
        if (((m->fill | take | (u32)(u64)p) & 7) == 0) {
            // Doublewords, when everything is aligned: the tile rows of
            // an uncropped plane always are.
            for (u32 i = 0; i < take / 8; i++) m->buf.d[m->fill / 8 + i] = ((const u64 *)p)[i];
        } else {
            for (u32 i = 0; i < take; i++) m->buf.b[m->fill + i] = p[i];
        }
        m->fill += take;
        p += take;
        n -= take;
        if (m->fill == 64) {
            md5_block(m);
            m->fill = 0;
        }
    }
}

static void md5_final(struct md5 *m, char out[33]) {
    u64 bits = m->len * 8;
    u8 pad = 0x80;
    md5_update(m, &pad, 1);
    pad = 0;
    while (m->fill != 56) md5_update(m, &pad, 1);
    u8 l[8];
    for (int i = 0; i < 8; i++) l[i] = (u8)(bits >> (8 * i));
    md5_update(m, l, 8);
    for (int i = 0; i < 16; i++) {
        u8 v = (u8)(m->h[i / 4] >> (8 * (i % 4)));
        out[2 * i] = "0123456789abcdef"[v >> 4];
        out[2 * i + 1] = "0123456789abcdef"[v & 15];
    }
    out[32] = 0;
}

// ---------------------------------------------------------------------------
// The device
// ---------------------------------------------------------------------------

static u64 regs;         // the register window, from the device tree
static u32 irq_source;   // its PLIC source, likewise
static volatile u32 irq_seen;
static u32 irq_count;

static inline u64 rd(u32 off) { return r64(regs + off); }
static inline void wr(u32 off, u64 v) { w64(regs + off, v); }

struct layout {
    u64 luma_rows, chroma_rows, frame_rows, twq, ctwq;
};

// The machine-mode trap handler: only the external interrupt is
// expected. It masks the device's interrupt (EN = 0: the level falls a
// clock later) and leaves PEND to the main loop, which unmasks it when
// it has serviced everything; so the level source cannot fire again
// while it is being serviced, and the handler stays short.
__attribute__((interrupt("machine"), aligned(4))) static void trap(void) {
    u64 cause;
    __asm__ volatile("csrr %0, mcause" : "=r"(cause));
    if (cause != (1UL << 63 | 11)) {
        puts_("h264: error: unexpected trap, mcause ");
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

// The byte offset in the frame region of sample (x, y) of plane `p` of
// the picture in `slot`: ip/video/h264_accel/README.md, "Finding a
// sample", with 2 * w + (x mod 2) multiplied out. Within a tile, the 32
// samples of one row are 32 consecutive bytes.
static u64 sample_at(const struct layout *l, u64 slot, int p, u64 x, u64 y) {
    u64 tx = x >> 5, ty = y >> 5;
    u64 base = p == 0 ? 0 : p == 1 ? l->luma_rows : l->luma_rows + l->chroma_rows;
    u64 tq = p == 0 ? l->twq : l->ctwq;
    u64 row = slot * l->frame_rows + base + ty * tq + (tx >> 2);
    u64 bank = (tx + 2 * ty) & 3;
    return row * 4096 + bank * 1024 + (y & 31) * 32 + (x & 31);
}

// MD5 of the cropped I420 frame in `slot`.
static void frame_md5(const struct layout *l, u64 frames, u64 slot, const struct picture *pic,
                      char out[33]) {
    struct md5 m;
    md5_init(&m);
    u64 w = pic->w_mbs * 16, h = pic->h_mbs * 16;
    for (int p = 0; p < 3; p++) {
        u64 x0, x1, y0, y1;
        if (p == 0) {
            x0 = 2 * pic->crop[0];
            x1 = w - 2 * pic->crop[1];
            y0 = 2 * pic->crop[2];
            y1 = h - 2 * pic->crop[3];
        } else {
            x0 = pic->crop[0];
            x1 = w / 2 - pic->crop[1];
            y0 = pic->crop[2];
            y1 = h / 2 - pic->crop[3];
        }
        for (u64 y = y0; y < y1; y++) {
            for (u64 x = x0; x < x1;) {
                u64 run = 32 - (x & 31);
                if (run > x1 - x) run = x1 - x;
                md5_update(&m, (const u8 *)(frames + sample_at(l, slot, p, x, y)), (u32)run);
                x += run;
            }
        }
    }
    md5_final(&m, out);
}

// Sleeps until the handler has seen the decoder's interrupt. MIE is off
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

int main(u64 hartid, const u8 *dtb) {
    (void)hartid;
    uart_init();

    struct found dev = fdt_find(dtb, "reticle,h264-accel", 0);
    if (!dev.ok) fail("no reticle,h264-accel node in the device tree");
    if (!dev.region) fail("the decoder's node has no memory-region");
    struct found mem = fdt_find(dtb, 0, dev.region);
    if (!mem.ok) fail("memory-region names no node");
    regs = dev.addr;
    irq_source = dev.irq;
    u64 frames = mem.addr;
    puts_("h264: regs ");
    put_hex(regs);
    puts_(" irq ");
    put_dec(irq_source);
    puts_(" frames ");
    put_hex(frames);
    puts_("+");
    put_hex(mem.size);
    puts_("\n");

    u64 id = rd(R_ID), params = rd(R_PARAMS), lay = rd(R_LAYOUT), region = rd(R_REGION);
    puts_("h264: id ");
    put_hex(id);
    puts_(" params ");
    put_hex(params);
    puts_(" layout ");
    put_hex(lay);
    puts_(" region ");
    put_hex(region);
    puts_("\n");
    if ((u32)id != 0x48323634) fail("ID is not H264");
    if (region > mem.size) fail("the reserved region is smaller than REGION");
    struct layout l = {lay & 0x1FFF, lay >> 16 & 0x1FFF, lay >> 32 & 0x1FFF, lay >> 48 & 0x1F,
                       lay >> 56 & 0xF};
    u64 max_w_mbs = params & 0xFF, tw = params >> 8 & 0x7F, th = params >> 16 & 0x7F,
        nslot = params >> 24 & 0x1F;

    if (r64(STREAM_BOX) != STREAM_MAGIC) fail("no stream at 0x80800000");
    u64 len = r64(STREAM_BOX + 8);
    const u8 *stream = (const u8 *)(STREAM_BOX + 16);
    struct picture pic = picture_of(stream, (u32)len);
    puts_("h264: stream ");
    put_dec((i64)len);
    puts_(" bytes, ");
    put_dec(pic.w_mbs * 16);
    puts_("x");
    put_dec(pic.h_mbs * 16);
    puts_(" coded, crop");
    for (int i = 0; i < 4; i++) {
        puts_(" ");
        put_dec(pic.crop[i]);
    }
    puts_(", refs ");
    put_dec(pic.refs);
    puts_("\n");
    if (pic.w_mbs > max_w_mbs || pic.w_mbs * 16 > tw * 32) fail("the picture is too wide");
    if (pic.h_mbs * 16 > th * 32) fail("the picture is too tall");
    if (pic.refs + 2 > nslot) fail("the stream keeps more reference frames than NSLOT - 2");

    // The PLIC: the decoder's source at priority 1, for context 0.
    w32(PLIC_PRIO(irq_source), 1);
    w32(PLIC_EN0 + 4 * (irq_source / 32), 1U << (irq_source % 32));
    w32(PLIC_THR0, 0);
    __asm__ volatile("csrw mtvec, %0" ::"r"(trap));
    __asm__ volatile("csrs mie, %0" ::"r"(1UL << 11));
    __asm__ volatile("csrsi mstatus, 8");

    // The device.
    const u64 en = P_PIC | P_FETCHED | P_DONE | P_DSTAT;
    wr(R_FRAME_BASE, frames);
    wr(R_EN, en);
    wr(R_BS_ADDR, (u64)stream);
    wr(R_BS_LEN, len);
    u64 t0 = rdcycle();
    wr(R_CTRL, CTRL_START | CTRL_LAST);

    u32 shown = 0;
    int held = -1;
    for (;;) {
        wait_irq();
        u64 p = rd(R_PEND);
        if (p & P_PIC) {
            u64 d = rd(R_DISP); // a 64-bit load: be[0] set, so it pops
            if (!(d & 0x10)) fail("PEND said a picture and DISP none");
            u64 slot = d & 15;
            i32 poc = (i32)(d >> 32);
            // The slot shown before goes back now, before this frame is
            // read: the decoder may need it to go on (a stream that keeps
            // references and pictures waiting to be shown fills the
            // others), and while it waits for a slot it is quiet, which
            // DONE counted. Given back only after the frame was read --
            // 40 000 clocks and more here -- DONE rose with three pictures
            // of craft_reorder still to come. (The device now holds DONE
            // off while two slots are out, so that version would see all
            // of them too, only later; giving back early keeps the decoder
            // busy while the core reads.)
            if (held >= 0) wr(R_RELEASE, (u64)held);
            held = (int)slot;
            u64 t1 = rdcycle();
            char sum[33];
            frame_md5(&l, frames, slot, &pic, sum);
            u64 t2 = rdcycle();
            puts_("frame ");
            put_dec(shown++);
            puts_(" slot ");
            put_dec((i64)slot);
            puts_(" poc ");
            put_dec(poc);
            puts_(" md5 ");
            puts_(sum);
            puts_(" clock ");
            put_dec((i64)(t1 - t0));
            puts_(" read ");
            put_dec((i64)(t2 - t1));
            puts_("\n");
        }
        if (p & P_FETCHED) wr(R_PEND, P_FETCHED);
        if (p & P_DSTAT) {
            wr(R_PEND, P_DSTAT);
            u64 s = rd(R_STATUS);
            if (s & 1) {
                wr(R_CTRL, CTRL_RESET);
                puts_("h264: error: the decoder refused the stream, status ");
                put_hex(s & 0xFF);
                puts_("\n");
                halt();
            }
        }
        if (p & P_DONE) {
            wr(R_PEND, P_DONE);
            if (rd(R_PEND) & P_PIC) fail("a picture offered after DONE");
            if (held >= 0) wr(R_RELEASE, (u64)held);
            break;
        }
        wr(R_EN, en);
    }
    u64 t3 = rdcycle();
    puts_("h264: done, ");
    put_dec(shown);
    puts_(" frames, status ");
    put_hex(rd(R_STATUS) & 0xFF);
    puts_(", irqs ");
    put_dec(irq_count);
    puts_(", clocks ");
    put_dec((i64)(t3 - t0));
    puts_("\n");
    halt();
    return 0;
}
