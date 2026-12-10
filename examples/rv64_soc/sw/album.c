// album.c -- a photo album on the SoC's 2D GPU: photographs decoded at a
// reduced scale into surfaces, then panned, zoomed and crossfaded on the
// display's two layers, a frame at a time, with no pixel copied per frame.
//
// A bare-metal program for examples/rv64_soc, in M mode, with no library.
// tests/rv64_soc.rs (`the_core_shows_a_photo_album_through_the_gpu`)
// builds it, loads it at the start of RAM, puts two JPEG images at
// STREAM_BOX (gpu.h) and lets the boot ROM's stub jump here. It:
//
//   1. finds the GPU and its regions through the device tree (gpu.h), and
//      checks that JPEG and the display's layer mode are built;
//   2. places in the display's region two framebuffers (the scanout's;
//      this program does not draw in them, but the region is sized for
//      them beside the photographs), two photo surfaces as large as a
//      JPEG slot holds (DEC_LAYOUT_JPEG's tiles, 32 samples each), and the
//      ring; JPEG's slots in its own region;
//   3. for each photograph, reads its size from its frame header and
//      chooses the reduced scale (DEC_START's [14:13], gpu2d's README,
//      "The decoders") from that size and the screen's -- `choose_scale`
//      below -- then queues DEC_START at that scale, DEC_WAIT, a YUV_BLIT
//      of the whole picture 1:1 into its surface (BT.601 full range, as
//      JFIF is), DEC_RELEASE and FENCE, and sleeps until the FENCE's
//      interrupt;
//   4. shows the album on the layers (gpu2d's README, "Display layers"),
//      one configuration a frame -- `frame_config` below, P frames a
//      phase, P from the test:
//
//      frame 0     photo A on layer 0, 1:1, centred, over the background;
//      phase 1     A zoomed from 1x to 2x while its centre moves;
//      phase 2     A panned at 2x, a sub-pixel step a frame;
//      phase 3     photo B on layer 1 at 2x, its alpha 0 to 255 over A:
//                  the crossfade;
//      phase 4     A off; B zoomed out from 2x to 1x while it pans.
//
//      Both layers bilinear. Each frame it writes what changed of the
//      layers' registers and COMMIT (SCAN_CTRL), and sleeps until the
//      FLIP interrupt says the commit was taken at the frame event; the
//      first commit also turns the display on in layer mode. Two layers
//      are shown together only zoomed in 2x, the combination gpu2d's
//      README measured to fit the board's memory at 100 MHz ("What
//      fits"); one layer from 1x up fits too;
//   5. prints what the frames cost the core and halts.
//
// tests/rv64_soc.rs computes the same configurations, renders each with
// its reference renderer from the pictures the GPU decoded, and requires
// every frame of the pixel stream to be the next one: one configuration
// a frame, none skipped, none shown twice. Every constant and formula of
// `frame_config` is written again there.
//
// What it prints, a line each:
//
//   album: regs 0x10020000 irq 12 display 0x...+0x... jpeg 0x...+0x... mpeg2 0x...+0x...
//   album: id 0x47503244 version 0x5 size WxH params 0x... dec 0x... layout 0x... 0x... 0x... 0x...
//   album: fb 0x... 0x... photos 0x... 0x... stride S ring 0x...
//   album: photo K WxH, N bytes, at 1/D: WxH
//   album: photo K decoded in C clocks
//   album: a frame C to C clocks, the core awake A of T clocks (X.X %), M a frame on average and at most M
//   album: done, F configurations, frames N, underruns U, status 0x.., irqs I
//
// or a line starting `album: error` and a halt.

#include "gpu.h"

// The input (at STREAM_BOX): a doubleword "ALBUM001", P (frames a phase),
// the number of photographs, then each JPEG as a doubleword length and
// its bytes, padded to a doubleword.
#define ALBUM_MAGIC 0x3130304d55424c41UL /* "ALBUM001", little-endian */
#define MAX_PHOTOS 2

// The layer mode's background, RGB565; tests/rv64_soc.rs has the same.
#define C_BG 0x18E3

// ---------------------------------------------------------------------------
// The scale
// ---------------------------------------------------------------------------

// A dimension at scale s (1/2^s): what jpeg_dec writes, ceil(n / 2^s).
static u32 scaled(u32 n, u32 s) { return (n + (1u << s) - 1) >> s; }

// The reduced scale for a w x h photograph on a W x H screen, with slots
// (and surfaces) holding LW x LH: the smallest picture that still covers
// the screen across or down at 1:1 -- so that showing it at 1x or more,
// which is all the board's memory allows (gpu2d's README, "What fits"),
// never throws away detail the screen could show -- and then smaller
// still if the slot cannot hold it. 0 if the photograph is smaller than
// the screen; fails if even 1/8 does not fit.
static u32 choose_scale(u32 w, u32 h, u32 W, u32 H, u32 LW, u32 LH) {
    u32 s = 0;
    while (s < 3 && (scaled(w, s + 1) >= W || scaled(h, s + 1) >= H)) s++;
    while (s <= 3 && (scaled(w, s) > LW || scaled(h, s) > LH)) s++;
    if (s > 3) fail("a photograph too large for the slots even at 1/8");
    return s;
}

// ---------------------------------------------------------------------------
// The album's script: one configuration of the two layers a frame
// ---------------------------------------------------------------------------

#define ONE 0x10000L  // 1.0 in 16.16: a step of 1, 1x
#define HALF 0x8000L  // a step of 1/2, 2x

struct layer {
    int en;
    u32 alpha;
    i64 step; // DX and DY, 1.16
    i64 x, y; // the origin, 16.16
};

struct photo {
    u64 at, len;   // the JPEG
    u32 w, h;      // its size
    u32 scale;     // 1/2^scale
    u32 pw, ph;    // the picture decoded
    struct surface surf;
};

static i64 lerp(i64 a, i64 b, i64 k, i64 n) { return a + (b - a) * k / n; }

// A layer showing a picture with its point (cx, cy) (16.16, in the
// picture's pixels) at the screen's centre, at `step` source pixels an
// output pixel: u(i) = X + step / 2 + i step (the README's arithmetic),
// so the screen's centre, i = W / 2, samples near cx.
static struct layer view(u32 W, u32 H, u32 alpha, i64 step, i64 cx, i64 cy) {
    struct layer l;
    l.en = 1;
    l.alpha = alpha;
    l.step = step;
    l.x = cx - (i64)W * step / 2;
    l.y = cy - (i64)H * step / 2;
    return l;
}

// Points of a picture of pw x ph, in 16.16: a fraction num / den of the
// way across or down.
static i64 at_frac(u32 n, i64 num, i64 den) { return ((i64)n << 16) * num / den; }

// Frame f's two layers (f from 0 to 4P).
static void frame_config(u32 f, u32 P, u32 W, u32 H, const struct photo *a,
                         const struct photo *b, struct layer *l0, struct layer *l1) {
    i64 ax0 = at_frac(a->pw, 1, 2), ay0 = at_frac(a->ph, 1, 2);
    i64 ax1 = at_frac(a->pw, 5, 8), ay1 = at_frac(a->ph, 3, 8);
    i64 ax2 = at_frac(a->pw, 3, 8), ay2 = at_frac(a->ph, 5, 8);
    i64 bx0 = at_frac(b->pw, 1, 2), by0 = at_frac(b->ph, 3, 8);
    i64 bx1 = at_frac(b->pw, 1, 2), by1 = at_frac(b->ph, 5, 8);
    l1->en = 0;
    l1->alpha = 0;
    l1->step = ONE;
    l1->x = l1->y = 0;
    if (f == 0) {
        *l0 = view(W, H, 255, ONE, ax0, ay0);
        return;
    }
    u32 phase = (f - 1) / P;
    i64 k = (f - 1) % P + 1;
    switch (phase) {
    case 0:
        *l0 = view(W, H, 255, lerp(ONE, HALF, k, P), lerp(ax0, ax1, k, P), lerp(ay0, ay1, k, P));
        break;
    case 1:
        *l0 = view(W, H, 255, HALF, lerp(ax1, ax2, k, P), lerp(ay1, ay2, k, P));
        break;
    case 2:
        *l0 = view(W, H, 255, HALF, ax2, ay2);
        *l1 = view(W, H, (u32)lerp(0, 255, k, P), HALF, bx0, by0);
        break;
    default:
        *l0 = *l1;
        l0->en = 0;
        *l1 = view(W, H, 255, lerp(HALF, ONE, k, P), lerp(bx0, bx1, k, P), lerp(by0, by1, k, P));
        break;
    }
}

// Writes what of layer n differs from what was last written (all of it
// the first time), as a driver would.
static void write_layer(u32 n, const struct layer *l, struct layer *last, int first) {
    u32 ctrl = l->en ? 1u | 2u | l->alpha << 8 : 0;
    u32 last_ctrl = last->en ? 1u | 2u | last->alpha << 8 : 0;
    if (first || ctrl != last_ctrl) wr(R_L_CTRL(n), ctrl);
    if (l->en) {
        if (first || l->x != last->x) wr(R_L_X(n), (u32)l->x);
        if (first || l->y != last->y) wr(R_L_Y(n), (u32)l->y);
        if (first || l->step != last->step) {
            wr(R_L_DX(n), (u32)l->step);
            wr(R_L_DY(n), (u32)l->step);
        }
        *last = *l;
    } else {
        last->en = 0;
    }
}

// Waits for the FLIP interrupt: the commit taken at a frame event.
static void wait_flip(void) {
    for (;;) {
        wait_irq();
        u32 pend = rd(R_PEND);
        check_error(pend);
        wr(R_PEND, pend & (P_CMD | P_FLIP));
        wr(R_EN, en_mask);
        if (pend & P_FLIP) return;
    }
}

int main(u64 hartid, const u8 *dtb) {
    (void)hartid;
    who = "album";
    uart_init();

    struct gpu g = gpu_find(dtb);
    u32 W = g.W, H = g.H;
    if (!(g.decp & 1)) fail("JPEG is not built");
    wr(R_SCAN_CTRL, SCAN_LAYERS); // pending, not committed: is it there?
    if (!(rd(R_SCAN_CTRL) & SCAN_LAYERS)) fail("the display's layers are not built");
    wr(R_SCAN_CTRL, 0);

    // The display's region: two framebuffers, two photo surfaces as large
    // as a slot holds, the ring.
    u32 LW = (g.lay[0] & 0x7F) * 32, LH = (g.lay[0] >> 8 & 0x7F) * 32;
    u64 fb_bytes = align_up((u64)W * 2 * H, 4096);
    u64 ph_bytes = align_up((u64)LW * 2 * LH, 4096);
    u64 base = g.display.addr;
    u64 fb[2] = {base, base + fb_bytes};
    u64 surf[2] = {base + 2 * fb_bytes, base + 2 * fb_bytes + ph_bytes};
    u64 ring_at = base + 2 * fb_bytes + 2 * ph_bytes;
    if (ring_at + RING_BYTES > base + g.display.size) fail("the display's region is too small");
    puts_("album: fb ");
    put_hex(fb[0]);
    puts_(" ");
    put_hex(fb[1]);
    puts_(" photos ");
    put_hex(surf[0]);
    puts_(" ");
    put_hex(surf[1]);
    puts_(" stride ");
    put_dec(LW * 2);
    puts_(" ring ");
    put_hex(ring_at);
    puts_("\n");

    // The photographs the test left, and their scales.
    if (r64(STREAM_BOX) != ALBUM_MAGIC) fail("no album at STREAM_BOX");
    u32 P = (u32)r64(STREAM_BOX + 8);
    u64 n = r64(STREAM_BOX + 16);
    if (n != MAX_PHOTOS) fail("not two photographs");
    if (P < 1 || P > 1000) fail("frames a phase out of range");
    struct photo ph[MAX_PHOTOS];
    u64 at = STREAM_BOX + 24;
    for (u32 k = 0; k < MAX_PHOTOS; k++) {
        struct photo *p = &ph[k];
        p->len = r64(at);
        p->at = at + 8;
        at = p->at + align_up(p->len, 8);
        jpeg_size((const u8 *)p->at, p->len, &p->w, &p->h);
        p->scale = choose_scale(p->w, p->h, W, H, LW, LH);
        p->pw = scaled(p->w, p->scale);
        p->ph = scaled(p->h, p->scale);
        p->surf.base = surf[k];
        p->surf.stride = LW * 2;
        p->surf.w = p->pw;
        p->surf.h = p->ph;
        puts_("album: photo ");
        put_dec(k);
        puts_(" ");
        put_dec(p->w);
        puts_("x");
        put_dec(p->h);
        puts_(", ");
        put_dec((i64)p->len);
        puts_(" bytes, at 1/");
        put_dec(1 << p->scale);
        puts_(": ");
        put_dec(p->pw);
        puts_("x");
        put_dec(p->ph);
        puts_("\n");
    }

    // The GPU: JPEG's frame base, the ring, the interrupt, RUN.
    gpu_set_frames(&g);
    ring_init(ring_at);
    wr(R_EN, en_mask);
    irq_init();
    wr(R_CTRL, 1);

    // Each photograph decoded at its scale into its surface.
    for (u32 k = 0; k < MAX_PHOTOS; k++) {
        struct photo *p = &ph[k];
        u64 t = rdcycle();
        dec_start(DEC_JPEG, p->scale, p->at, p->len);
        put(OP_DEC_WAIT | (u64)DEC_JPEG << 8);
        set_surface(OP_SET_DST, &p->surf);
        yuv_blit(DEC_JPEG, 0, 2, rect(0, 0, p->pw, p->ph), rect(0, 0, p->pw, p->ph));
        put(OP_DEC_RELEASE | (u64)DEC_JPEG << 8);
        u64 c = fence_and_wait(t);
        u32 info = rd(R_PIC_INFO), psize = rd(R_PIC_SIZE);
        if (!(info & 1u << 8)) fail("the JPEG ended without a picture");
        if ((psize & 0xFFF) != p->pw || (psize >> 16 & 0xFFF) != p->ph)
            fail("the picture is not the size its scale gives");
        puts_("album: photo ");
        put_dec(k);
        puts_(" decoded in ");
        put_dec((i64)c);
        puts_(" clocks\n");
    }

    // The album: the layers' surfaces once, then a configuration a frame.
    for (u32 k = 0; k < 2; k++) {
        wr(R_L_BASE(k), (u32)ph[k].surf.base);
        wr(R_L_STRIDE(k), ph[k].surf.stride);
        wr(R_L_SIZE(k), ph[k].pw | ph[k].ph << 16);
    }
    wr(R_LAYER_BG, C_BG);
    en_mask = P_CMD | P_ERROR | P_FLIP;
    wr(R_EN, en_mask);
    u32 frames = 1 + 4 * P;
    struct layer last[2];
    memset(last, 0, sizeof last);
    u64 t0 = rdcycle(), slept0 = slept;
    u64 prev = t0, prev_slept = slept0;
    u64 period_lo = ~0UL, period_hi = 0, awake_hi = 0;
    for (u32 f = 0; f < frames; f++) {
        struct layer l[2];
        frame_config(f, P, W, H, &ph[0], &ph[1], &l[0], &l[1]);
        write_layer(0, &l[0], &last[0], f == 0);
        write_layer(1, &l[1], &last[1], f == 0);
        wr(R_SCAN_CTRL, SCAN_ENABLE | SCAN_LAYERS | SCAN_COMMIT);
        wait_flip();
        // From one FLIP to the next is a frame; the first commit waited
        // for whatever was left of the frame it was written in.
        u64 now = rdcycle();
        u64 awake = (now - prev) - (slept - prev_slept);
        if (f > 0) {
            u64 period = now - prev;
            if (period < period_lo) period_lo = period;
            if (period > period_hi) period_hi = period;
            if (awake > awake_hi) awake_hi = awake;
        }
        prev = now;
        prev_slept = slept;
    }
    u64 total = prev - t0, asleep = slept - slept0;
    u64 awake = total - asleep;

    puts_("album: a frame ");
    put_dec((i64)period_lo);
    puts_(" to ");
    put_dec((i64)period_hi);
    puts_(" clocks, the core awake ");
    put_dec((i64)awake);
    puts_(" of ");
    put_dec((i64)total);
    puts_(" clocks (");
    u64 pm = total ? (awake * 1000 + total / 2) / total : 0;
    put_dec((i64)(pm / 10));
    puts_(".");
    put_dec((i64)(pm % 10));
    puts_(" %), ");
    put_dec((i64)(awake / frames));
    puts_(" a frame on average and at most ");
    put_dec((i64)awake_hi);
    puts_("\n");
    puts_("album: done, ");
    put_dec(frames);
    puts_(" configurations, frames ");
    put_dec(rd(R_FRAMES));
    puts_(", underruns ");
    put_dec(rd(R_UNDERRUNS));
    puts_(", status ");
    put_hex(rd(R_STATUS));
    puts_(", irqs ");
    put_dec(irq_count);
    puts_("\n");
    halt();
    return 0;
}
