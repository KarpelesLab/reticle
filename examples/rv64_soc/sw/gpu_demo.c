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
//      PLIC source (interrupts) and its memory regions by name
//      (memory-region and memory-region-names: "display", for the
//      framebuffers and the ring, and one for each decoder's slots,
//      "jpeg" and "mpeg2");
//   2. reads ID, VERSION, SIZE, PARAMS, DEC_PARAMS and the layouts, checks
//      that JPEG and MPEG-2 are built and that two framebuffers, the ring
//      and every built decoder's slots (each at its own layout) fit the
//      regions, and places them;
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
//   gpu: regs 0x10020000 irq 12 display 0x...+0x... jpeg 0x...+0x... mpeg2 0x...+0x...
//   gpu: id 0x47503244 version 0x5 size 64x48 params 0x... dec 0x... layout 0x... 0x... 0x... 0x...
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
//
// What it shares with album.c (the console, the device tree, the ring,
// the interrupt) is in gpu.h.

#include "gpu.h"

// Where the test puts the streams (STREAM_BOX, gpu.h): a doubleword
// "GPUDEMO1", then the number of MPEG-2 pictures to show, then the JPEG
// (a doubleword length, its bytes, padded to a doubleword) and the MPEG-2
// stream the same way.
#define STREAM_MAGIC 0x314f4d4544555047UL /* "GPUDEMO1", little-endian */

// The script's colours, RGB565; tests/rv64_soc.rs has the same.
#define C_BACK 0x2945
#define C_RECT 0xF800
#define C_STRIP 0x07E0
#define C_BAR 0x001F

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

int main(u64 hartid, const u8 *dtb) {
    (void)hartid;
    uart_init();

    struct gpu g = gpu_find(dtb);
    u32 W = g.W, H = g.H;
    if ((g.decp & 3) != 3) fail("JPEG and MPEG-2 are not both built");
    if (W < 16 || H < 16) fail("a display smaller than the script's rectangles");

    // The display's region: two framebuffers, then the ring.
    u64 fb_bytes = align_up((u64)W * 2 * H, 4096);
    struct surface fb[2] = {
        {g.display.addr, W * 2, W, H},
        {g.display.addr + fb_bytes, W * 2, W, H},
    };
    u64 ring_at = g.display.addr + 2 * fb_bytes;
    if (2 * fb_bytes + RING_BYTES > g.display.size) fail("the display's region is too small");
    puts_("gpu: fb ");
    put_hex(fb[0].base);
    puts_(" ");
    put_hex(fb[1].base);
    puts_(" ring ");
    put_hex(ring_at);
    puts_(" jpeg ");
    put_hex(g.frames[0].addr);
    puts_(" mpeg2 ");
    put_hex(g.frames[1].addr);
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
    gpu_set_frames(&g);
    ring_init(ring_at);
    wr(R_EN, en_mask);
    irq_init();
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
    dec_start(DEC_JPEG, 0, jpeg, jpeg_len);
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
    dec_start(DEC_MPEG2, 0, m2v, m2v_len);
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
