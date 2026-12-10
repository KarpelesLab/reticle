# `jpeg_dec`

A baseline JPEG decoder: JPEG images in as a byte stream — one, or a
Motion JPEG run of them back to back — each picture written into
`sdram_burst`'s tiled frame layout, and offered to whatever shows it.
Its ports are [`h264_dec`](../h264_dec/README.md)'s: a byte stream, two
`sdram_burst` client ports packed as that decoder packs them, the
`disp`/`rel` handshake and a status byte, plus three outputs that say
what the offered picture is. So anything written to drive `h264_dec` can
drive this one. Built with `REDUCED` = 1 it also decodes a picture
straight to **1/2, 1/4 or 1/8 of its size** (*A fraction of the size*),
for an application that keeps several large photos in memory at about
the size of its screen.

| module | what it is |
|---|---|
| `jpeg_dec` | the decoder: marker parser, Huffman tables, the entropy decoder, slots and the display handshake |
| from [`dct8_common`](../dct8_common/README.md) | `bitwin`, `coef_iq` (and `scan8`), `idct8`, `row_add`, `blk_wr`; with `REDUCED` = 1, `idct_red` and `row_wr` |

Written from ITU-T T.81 (09/1992); the 2004 corrigendum (read) changes
only Annex L's patent list. Clause numbers are T.81's. No other decoder's
source was read; ffmpeg and libjpeg-turbo's `cjpeg` are black boxes that
made the test images, and ffmpeg's decodes are what the pictures are
compared with.

**Nothing here has been on a board.** What is proved is what
`tests/ip_jpeg_dec.rs` checks in simulation and what the FPGA flow
reports; *What is checked* says which.

## What it decodes

Sequential DCT with Huffman coding at eight bits a sample: SOF0, and
SOF1 within the same limits.

- **One component**, any size, blocks in raster order whatever its
  sampling factors say (A.2.2).
- **Three components in one interleaved scan**, chroma halved across,
  both ways, or not at all — 4:2:2, 4:2:0, 4:4:4 — in **any of the
  sampling layouts that mean those**: every factor 1 or 2, Cb sampled as
  Cr, luma at least as dense as chroma. That matters: ffmpeg's encoder
  writes 4:2:2 as luma 2x2 with chroma 1x2 and 4:4:4 as 1x2 throughout,
  where cjpeg writes 2x1 / 1x1 and 1x1. A decoder that accepted only the
  textbook factors refused every 4:2:2 file ffmpeg makes; this one first
  did, and the test images caught it.
- DQT (eight-bit tables 0 to 3), DHT (tables 0 and 1 of each class,
  several in one segment), DRI and the RST markers with the DC
  predictors reset at each (E.2.4), byte stuffing and fill bytes (B.1.1.2),
  and any APPn, COM or other segment skipped by its length.
- **Motion JPEG**: images back to back in one stream, each its own
  picture, sizes and formats free to change between them.

## What it refuses

Each with a sticky bit of `status`; the image is skipped to the next SOI
and **never shown**, so nothing is decoded wrong:

| bit | refused |
|---|---|
| 0 | a frame it does not decode: progressive, lossless, hierarchical or arithmetic (SOF2, 3, 5–7, 9–11, 13–15, DAC) |
| 1 | a sample precision other than 8 (12-bit, and anything cjpeg's `-precision` makes), or a sixteen-bit DQT |
| 2 | a layout it does not decode: other than one or three components, other sampling (4:1:1, 4:4:0), several scans (a non-interleaved three-scan image), Ss/Se/Ah/Al other than 0/63/0, Huffman table ids above 1, a height of 0 (DNL), a second scan |
| 3 | a picture the frame layout cannot hold: luma beyond `TW` x `TH` tiles, or chroma beyond `ceil(TW/2)` x `ceil(TH/2)`, at the scale asked for |
| 4 | corrupt entropy-coded data: a code no table has, a run past the 64th coefficient, an undefined table, another marker where a RST was due, a DHT that overflows |
| 5 | a RST out of sequence: counted, **not** refused; decoding goes on |

## For a display, or a GPU

**`disp_valid` means: the picture in slot `disp_frame` is completely
written, and it is the next one.** It rises only after the image's EOI
and once every row of it has been accepted by port 0 (`blk_wr`'s
`idle`, with no block left in the transform); the test reads every
sample out of the memory in the very cycle the picture is offered. With
it:

| output | |
|---|---|
| `disp_w`, `disp_h` | the picture's width and height, X and Y of its SOF |
| `disp_fmt` | 0 grey, 1 4:2:0, 2 4:2:2, 3 4:4:4 |
| `disp_poc` | how many pictures were offered before this one |

So a consumer that starts a decode and waits for a picture — a GPU that
will convert and scale it — learns that it is complete, its size and
its chroma format from the one handshake, and finds each sample with
`frame_addr`'s formula (`ip/memory/sdram_burst/README.md`, "The frame
layout"; `h264_accel`'s README writes it out for a program). The luma
plane holds the picture at its own size; each chroma plane holds the
chroma **at its own resolution**: (ceil(w/2), ceil(h/2)) at 4:2:0,
(ceil(w/2), h) at 4:2:2, (w, h) at 4:4:4. Whole blocks are written, up
to the MCU boundary, so the slot holds a little more than the picture
on the right and at the bottom. **A greyscale picture's chroma planes are
written with 128** at 4:2:0 geometry, so a reader that assumes 4:2:0
(`frame_scanout`) shows grey; `disp_fmt` 0 says the picture is grey.

Taking a picture with `disp_ready` hands its slot to the display; the
decoder will not write there until `rel_valid` / `rel_frame` gives it
back. JPEG has no references, so **two slots** suffice when the display
returns each before it wants the next (`NSLOT` ≥ 2; 3 lets the decoder
start the next image while one is offered and one held). A display that
does not take an offer stalls the decoder at the next EOI; one that never
gives slots back stops it when they run out. Both are back-pressure.

**Port 1 (reads) is not used**: its outputs are zero and its inputs
ignored, so the port pair has `h264_dec`'s shape and a bridge written
for that decoder serves this one.

**One image is one picture.** A still image is decoded once: start the
stream, wait for `disp_valid`, read the picture. `in_last` is accepted
and not needed — an image ends at its EOI. A stream that ends without
EOI is never offered.

| parameter | |
|---|---|
| `TW`, `TH` | `frame_addr`'s luma tiles across and down (32 x 32 samples each); 40 x 23 is 1280 x 720 |
| `NSLOT` | frame slots, 2 to 16 |
| `REDUCED` | 1 builds the decode at a fraction of the size and its `scale` input; 0 (the default) builds none of it and ignores `scale` |

## A fraction of the size

`scale[1:0]` asks for the picture at **1/1, 1/2, 1/4 or 1/8** of its
size (0 to 3; s = 2^`scale` below). It is **sampled at each image's
SOI** and takes effect when that image's scan starts (once everything of
the image before is written), so a Motion JPEG stream may change it
from one image to the next; a change within an image is not looked at.
A driver holds it from before the image's first byte; one that does not
connect the port builds with `REDUCED` = 0, which ignores it (an
unconnected input reads as x).

**Each 8 x 8 block becomes 4 x 4, 2 x 2 or one sample, each the average
of the block's inverse DCT over the s x s samples it stands for** — a
box filter of the whole-size picture, computed from the coefficients.
T.81 defines no reduced decode, so the transform is this design's
choice, derived from A.3.3's IDCT: `dct8_common`'s README, "The reduced
transforms", gives the derivation, the constants and the roundings. At
1/8 it is the DC alone, `(F[0][0] + 4) >>> 3`; at 1/4 and 1/2 a
separable transform of all 64 coefficients in `idct8`'s fixed point;
each result saturated, 128 added and limited to [0, 255] as at 1/1.
*Measured* (*What is checked*): within 1 of libjpeg's scaled decode at
every scale, and within 0.26 on average of a box average of this
decoder's own 1/1 picture. *As first written* the 1/2 and 1/4 kept only
the lowest N x N coefficients, the usual reduced IDCT; that is a sharp
low-pass, and it rang: 3 to 7.5 from the box average on average, up to
42 from libjpeg.

**The size.** Every plane is ceil(its size / s) across and down, its
blocks at 8 / s samples a block, whole MCUs written as at 1/1. So the
luma plane is ceil(w/s) x ceil(h/s), and the chroma planes keep the
subsampling: at 4:2:0 ceil(ceil(w/2)/s) = ceil(ceil(w/s)/2), half the
scaled luma, rounded up, as a reader that assumes 4:2:0 expects. **At
1/8 a 4:2:0 chroma block, which covers 16 x 16 luma samples, becomes
one chroma sample beside 2 x 2 luma samples** — the DC of a 16 x 16 area,
where the luma samples are the DCs of 8 x 8 ones; at 4:2:2 one chroma
sample beside 2 x 1. A grey picture's chroma planes are written with 128
at 4:2:0 geometry of the scaled picture. `disp_w` and `disp_h` say the
scaled luma size; `disp_fmt` is the picture's format, unchanged.

**The memory.** A reduced picture is written into the same layout as a
whole one, at the top left of its slot: `frame_addr` with the same `TW`
and `TH`, a slot `FRAME_ROWS` x 4 096 bytes whatever the scale. What the
scale changes is **what the layout must hold**: the layout check
(status bit 3) is made on the scaled picture, so `TW` x `TH` — and with
them every slot — can be sized for the picture as shown rather than as
coded. *Arithmetic from `frame_addr`'s formula, not measured beyond the
tests' layouts*: a 4000 x 3000 (12 MP) photo would need 125 x 94 tiles
at 1/1, beyond the layout's 64 x 64 (2 048 samples), so it cannot be
decoded whole at all; at 1/8 (500 x 375) it fits a 720 x 1280 portrait
layout (`TW` 23, `TH` 40, 1 440 KiB a slot); at 1/4 (1000 x 750, or 750
x 1000 upright) a 1024 x 1280 layout (32 x 40, 1 920 KiB a slot), where
the whole photo would take about 18 MB were the layout allowed so wide.
The picture coded may be up to 2 048 blocks across and down at 1/8
(`TW`, `TH` 64), 16 384 samples; a block's place is held in 11 bits with
`REDUCED` = 1 and in 8 without.

**Faster, and fewer writes.** Counted from reset to the offer, headers
included, nothing held back (`jpeg_dec_cycles_a_block`):

| cycles a block | 1/1 | 1/2 | 1/4 | 1/8 |
|---|---|---|---|---|
| 64x48 at quantiser 1 (2 917 bytes, the densest) | 278.9 | 277.7 | 277.6 | 277.0 |
| 48x32 at quantiser 31 (370 bytes) | 137.0 | 64.5 | 60.3 | 48.1 |
| write bursts a block (both) | 8 of 4 words | 4 of 2 words | 2 of 1 word | 1 of 1 byte |

At 1/1 `idct8`'s 129 cycles a block bind a coarse image; at a reduced
scale `idct_red` takes 49, 41 or 1, and the coarse image is near the
entropy decoder's own rate, which a dense image is bound by at every
scale: its Huffman codes are found a length a cycle, and every
coefficient must be. (The truncated transform this replaced took 33, 2
and 1, and the coarse image 56 and 48 cycles a block at 1/2 and 1/4:
the box average costs a little speed there and none on a dense image.) The build with `REDUCED` = 1 takes exactly the cycles at 1/1 that
the build without does (asserted).

## How

Header bytes are taken one a cycle straight from `in_byte` by a marker
parser. After SOS a front end removes stuffing (`FF 00`) and stops at
the next marker, feeding `bitwin`. A Huffman code is found a length a
cycle against MAXCODE of F.2.2.3, held for each table as
`{valid, MAXCODE, VALPTR - MINCODE}` in a 64-entry distributed RAM written
as DHT's code counts arrive; the symbol is read from a 1 024-byte block
RAM (four tables of 256) in the cycle the code is consumed, and the
magnitude bits are taken the cycle after (F.2.2.1, F.2.2.2; *Timing*
says why not together). Each level goes through `coef_iq` (W =
the table's entry, scale 16) into `idct8`; rows come out, 128 is added
(`row_add`), and `blk_wr` writes each as one four-word burst.

**What the window consumes is a Mealy output** of the state that reads
it. As first written it was a register, so the state after a symbol read
the window a cycle before the symbol's bits had gone. No test image had
a one-bit Huffman code, so the stale first try (length 1) always missed
and every image decoded. Found reading the code while writing
`mpeg2_dec`; `cj_gray_48x32_1bit` (cjpeg's optimised tables on a nearly
flat picture: one-bit DC and AC codes) is refused by the decoder as it
was (status 0x10) and decodes now.

## What is checked

Every comparison is of whole pictures, sample by sample, read out of the
memory model through the frame layout at the moment each is offered. The
memory checks `sdram_burst`'s port rules (no burst across a row, port 0
only writes, nothing read that was never written) and stalls, as do the
input and the display, three cycles in ten.

**Three references, and which is which.** T.81 fixes every step of
decoding except the inverse DCT's arithmetic, so:

1. **bit for bit** against a decoder written in the test from T.81 whose
   IDCT is `idct8`'s bit-exact model: a difference is a decoder defect;
2. **within 1** of the same decoder with the real-number IDCT (A.3.3,
   which is H.262 Annex A's), rounded: what a conforming IDCT may differ
   by. Measured: 1 at most on every image;
3. **within 2** (`FFMPEG_TOLERANCE`) of ffmpeg's decode, committed beside
   each image (`testdata/ip/jpeg/*.yuv`): ffmpeg's IDCT is its own
   approximation, so its samples and a conforming decoder's differ by
   small amounts. **Measured: 1 at most on every image**, 0 to 121
   samples of each differing. ffmpeg is the reference independent of
   everything here: a misreading of T.81 shared by the model and the RTL
   moves whole blocks by far more.

| claim | test | checked or quoted |
|---|---|---|
| the model is within 1 of ffmpeg, and within 1 of itself with the real IDCT, on all seventeen images; it refuses the six it should, with the right bit | `model_is_within_tolerance_of_ffmpeg` | **checked** |
| the RTL decodes all seventeen images bit for bit with the model, within 1 of the real IDCT and of ffmpeg, under stalls: 4:2:0, 4:2:2 and 4:4:4 in both encoders' layouts, grey, odd sizes (37x21, 27x19), quantisers 1 to 31 (`-q:v`), ffmpeg's optimised and Annex K tables, cjpeg's optimised ones with one-bit codes, restarts every MCU row and every two or three MCUs, a four-frame Motion JPEG stream, and a 128x96 photograph-like picture (ffmpeg's Mandelbrot source reduced with an area filter, generated by `make.sh`, no photograph of anything) | `jpeg_dec_decodes_the_corpus` | **checked** |
| Motion JPEG pictures offered in order (`disp_poc` 0..3), never two in a row from one slot, slots given back | `jpeg_dec_decodes_motion_jpeg` | **checked** |
| the six files `mjpeg_enc` writes in simulation (its own test holds the RTL to them byte for byte) decode bit for bit with the model | `jpeg_dec_decodes_what_mjpeg_enc_writes` | **checked**; ffmpeg's decodes of those are not committed, so not against ffmpeg here (that corpus was checked against ffmpeg when made) |
| progressive, arithmetic, 12-bit, lossless (bit 0, 0, 1, 0), 4:1:1 and a three-scan image (bit 2) are refused, nothing of them shown, and the image after each decodes | `jpeg_dec_refuses_what_it_does_not_decode` | **checked** |
| a picture the layout cannot hold is refused (bit 3), luma and chroma | `jpeg_dec_refuses_a_picture_too_large` | **checked** |
| the committed `.yuv` files are what the ffmpeg here decodes | `ffmpeg_decodes_the_corpus_as_committed` (skips without ffmpeg) | **checked**: identical with ffmpeg 8.1.2 |
| a decoded picture is offered only when whole in memory | every decode test reads it the cycle it is offered | **checked** |
| rate | `jpeg_dec_cycles_a_block` | **counted**: 278 cycles a block on the densest image (64x48 at quantiser 1, 2 917 bytes), 136 on a coarse one, where `idct8`'s 129 binds; at each reduced scale the table above, each scale fewer than the one above it and the reduced build's 1/1 equal to the plain build's (asserted) |
| at 1/2, 1/4, 1/8 the RTL is the reduced model bit for bit, on every image | `jpeg_dec_decodes_the_corpus_at_every_scale`: the seventeen images at 1/1, 1/2, 1/4 and 1/8 through the `REDUCED` = 1 build, 68 decodes under stalls, every picture read out of memory as offered (grey chroma held to 128 at every scale, a partial write refused except at 1/8, a sample never written reported) | **checked**: equal to the model; within 1 of the real-number reduced transform; at 1/1 within 1 of ffmpeg as before |
| the reduced model is the transform `dct8_common`'s README defines | `reduced_model_is_within_1_of_the_real_reduced_transform` | **checked**: within 1 on every image at every scale |
| a reduced picture is a box average of the whole one | `reduced_model_is_close_to_a_box_average_of_the_whole_decode`: every image at 1/2, 1/4, 1/8 against an s x s average of the model's own 1/1 picture, all three planes, every square inside the picture | **checked**: within 13, 5 and 2, and 0.26, 0.21 and 0.11 on average over the worst picture; the photograph-like image within 3, 1, 1 and 0.13, 0.08, 0.01. What is left is the roundings and the 1/1 decode's clamping of each sample before it is averaged: the reduced model is within 1 of the unclamped real-number average (row above), and the largest differences are on the coarsest image (quantiser 31), where whole-size samples overshoot [0, 255]. Bounds (`BOX_TOLERANCE`, `BOX_MEAN`): 16, 8, 3 and 0.3, 0.25, 0.15 |
| the reduced model against libjpeg's scaled decode (luma: `djpeg` writes no chroma plane) | `reduced_model_is_within_tolerance_of_djpeg` (skips without `djpeg`) | **checked** with libjpeg-turbo 3.1.4.1: sizes equal; **within 1 at every scale**, 0.04 on average over the worst picture, identical at 1/8 (and on the photograph-like image within 1, 0.01 on average). Bounds (`DJPEG_TOLERANCE`, `DJPEG_MEAN`): 2, 2, 2, 1 and 0.1, 0.1, 0.1, 0.05. With the transform as first written the same test measured up to 42 and 25 at 1/2 and 1/4 |
| `scale` is taken at each image's SOI | `jpeg_dec_takes_a_new_scale_at_each_image`: four Motion JPEG frames at 1/8, 1/1, 1/4, 1/2 | **checked** |
| a picture the layout refuses at 1/1 fits it at a reduced scale | `jpeg_dec_fits_a_reduced_picture_into_a_smaller_layout`: 64x48 into one tile at 1/2 and 1/8, 4:4:4 48x32 into 2 x 1 tiles at 1/2 | **checked**: refused (bit 3) at 1/1, decoded bit for bit at the smaller scale |
| `REDUCED` = 0 ignores `scale` | `jpeg_dec_without_the_reduced_paths_ignores_scale` | **checked**: asked for 1/4, the whole picture |

**At 100 MHz** that is 360 000 to 735 000 blocks a second: a 640x480
4:2:0 picture (7 200 blocks) in 10 to 20 ms. *Arithmetic from the counted
figures, not measured at that size.*

### The deliberate faults

| fault | image | how it shows |
|---|---|---|
| the DC predictors kept at a RST | `cj420_48x32_rst3b` | luma (0, 16) is 30, the model says 77 |
| Cb dequantised with the luma table (ffmpeg writes one table for all components, so a cjpeg image) | `cj420_48x32_rst3b` | Cb (0, 0) is 186, the model says 225 |
| luma blocks 2 and 3 of a 4:2:0 MCU swapped | `ff420_48x32_q3` | luma (0, 8) is 28, the model says 71 |
| the window's skip registered (the decoder as first written) | `cj_gray_48x32_1bit` | refused, status 0x10, no picture: *run once against the committed version, not kept as a test* |
| `idct_red`: M[0][1] = 3711 made 3712 | `ff420_64x48_q1` at 1/2 | luma (1, 4) is 17, the model says 16: a fraction of a count, which only the bit-exact comparison sees |
| `idct_red`: the 2x2's M[0][3] = -922 made positive | `cj422_40x24_q90_opt` at 1/4 | luma (0, 0) is 58, the model says 55 |
| `idct_red`: coefficients with u or v of 4 or more dropped (the transform as first written, up to its constants) | `ff420_64x48_q1` at 1/2 | luma (0, 0) is 69, the model says 70 |
| `row_wr`: a lone sample's byte enables swapped | `ff444_32x24_q4` at 1/8 | luma (0, 0) is 93, the model says 49 |
| the layout check made on the whole-size picture | `ff420_64x48_q1` at 1/2 into one tile | refused, status 0x08, no picture |

### What these tests would not catch

- What neither encoder writes: Huffman codes of 16 bits, a restart
  interval that is not a whole number of MCUs per row (cjpeg's `3B` is
  not, and is covered; others are not), four quantisation tables in use,
  a DHT redefining a table between scans of one image (one scan only
  here anyway).
- A misreading of T.81 shared by the model and the RTL that moves samples
  by no more than 1. The model is within 1 of ffmpeg everywhere, which
  leaves no room for one that moves blocks.
- Timing on a part, and a real `sdram_burst` (the memory here answers as
  the port's contract says).
- At a reduced scale: a misreading shared by the model and the RTL that
  moves samples by a level or so (libjpeg and the box average both
  leave that much room); anything in chroma against libjpeg (the box
  average does cover chroma); a picture too large even at 1/8 (refused by the same check,
  not tried); a picture wider than the corpus's 64 samples, so the
  widened block places are exercised only to 8 blocks.

## Timing

**Placed and routed alone on the XC7A100T-FGG484, speed grade 2, with
10 ns asked of `clk`** — the clock `gpu2d` runs its decoders at — behind
the four-pin harness `fpga/jpeg_dec_harness.v` (inputs shifted in from
one pin, outputs registered and XORed onto another, as `gpu2d`'s timing
harness does; the pins in `fpga/harness_fgg484.xdc` are placeholders, no
board), TW, TH and NSLOT the defaults, both builds:

```sh
reticle fpga ip/video/jpeg_dec/fpga/jpeg_dec_harness.v \
    ip/memory/sdram_burst/rtl/frame_addr.v ip/video/dct8_common/rtl/bitwin.v \
    ip/video/dct8_common/rtl/coef_iq.v ip/video/dct8_common/rtl/scan8.v \
    ip/video/dct8_common/rtl/idct8.v ip/video/dct8_common/rtl/row_add.v \
    ip/video/dct8_common/rtl/blk_wr.v ip/video/dct8_common/rtl/idct_red.v \
    ip/video/dct8_common/rtl/row_wr.v ip/video/jpeg_dec/rtl/jpeg_dec.v \
    --top jpeg_dec_harness --param REDUCED=1 --device xc7a100t-fgg484 --speed-grade 2 \
    --timing-driven --constraints ip/video/jpeg_dec/fpga/harness_fgg484.xdc \
    --bitstream j.bit --timing-endpoints endpoints.txt --report
```

10 December 2026, a release build of the flow, three to six minutes
and at most 1.3 GB of memory a build:

| | `REDUCED` = 1, as first written (`80089c0a`) | `REDUCED` = 1, now | `REDUCED` = 0 (`gpu2d`'s), as first written | `REDUCED` = 0, now |
|---|---|---|---|---|
| routed estimate, `clk` | 10.35 ns of 10 | **9.41 ns of 10** | 10.69 ns of 10 | **9.03 ns of 10** |
| endpoints later than 10 ns | 5 | **none** | 17 | **none** |
| LUT6 (harness included) | 4 698 | 4 817, and 85 `MUXF7`, 31 `MUXF8` | 3 556 | 3 669, and 61 `MUXF7`, 26 `MUXF8` |
| flip-flops | 3 038 | 3 039 | 2 114 | 2 115 |
| the bitstream | 310 448 bits set | 318 258 | 230 174 | 232 424 |

In all four **every set bit decodes back through the database, 0
unexplained, and the arcs they select are exactly the router's**.

**The paths that were late**, in both builds, all the DC predictors
(`pred0` to `pred2`): `bitwin`'s count, through the 64-bit shift that
formed its window, `peek << hl` to reach the magnitude bits, their shift
by 12 - S, EXTEND's subtraction and the addition of the prediction.
`bitwin` now holds its window aligned (`dct8_common`'s README), which
took the first shift away — and put the decoder's window loop latest,
11.26 ns: the symbol out of block RAM, `hl` + S added, compared with the
window (`have`), the skip into the window's shift. So `E_HVAL`, the
clock that waits for the symbol, now consumes the code and waits until
16 bits are left beyond it (or the front end has stopped at a marker),
and `E_HMAG` takes the S magnitude bits from the top of the window with
no comparison and no `peek << hl`; fewer than 16 bits near a marker go
through a state of their own, `E_HSLOW`, which checks from a register.
The window is built with `SAT` = 0: no skip here is ever past it.

**What is latest now**: a build of `REDUCED` = 1 asked for 8.5 ns put
above it the window's loop from the restart test (`E_RST`'s last-MCU
comparison, `mcuy` - 1, into the skip that lets the front end reach the
RST marker) at 9.41 ns, `bitwin`'s count at 8.77 and `status` at 8.67.
The margin, 0.59 ns, is of the order the estimate moves from one netlist
to the next (`mpeg2_dec`'s README, *Timing*); registering the last-MCU
test would take that path away, not done.

**What it cost**: two cycles on the densest image, nothing on the coarse
one — `jpeg_dec_cycles_a_block` counts 278 and 136 cycles a block as
before (20 084 cycles to the offer from 20 082 on the densest), and at
each reduced scale within 0.1 of the table in *A fraction of the size*.

What the figures are: the flow's delay model, fitted to Vivado's timer,
not a measurement on a part.

## Resources

`reticle fpga <frame_addr.v, dct8_common's eight files, jpeg_dec.v> --top
jpeg_dec --device xc7a100t-fgg484 --speed-grade 2 --report`, with
`--param REDUCED=1` for the second column, the default memory mapping,
on the mapped netlist (10 December 2026, release build), after the
changes of *Timing*, which has the routed figures. (Before them, the
same day: 3 448 and 4 756 LUT6, 229 and 320 `CARRY4`, depth 10 and 10;
the flip-flops one fewer.)

| | `jpeg_dec` | with `REDUCED` = 1 | of the XC7A100T (DS180, *quoted*) | `h264_dec` (its README) |
|---|---|---|---|---|
| LUT6 | **3 538** (5.6 %), and 57 `MUXF7`, 26 `MUXF8` | **4 625** (7.3 %), and 98 `MUXF7`, 34 `MUXF8` | 63 400 | ~51 000 (53 563 with B slices, mapped the same way) |
| flip-flops | 1 886 (1 873 `FDCE`, 5 `FDPE`, 8 `FDRE`) | 2 812 (2 795 `FDCE`, 9 `FDPE`, 8 `FDRE`) | 126 800 | 17 413 |
| `CARRY4` | 228 | 320 | | 3 645 |
| distributed RAM | 34 `RAM64M`, 1 `RAM64X1D` | and 16 `RAM64M`, 6 `RAM32M` | | |
| block RAM | 1 `RAMB18E1` (the Huffman symbols) | the same | 135 `RAMB36` | 34 `RAMB36E1`, 8 `RAMB18E1` |
| `DSP48E1` | 6 (four in `idct8`, two in `coef_iq`) | 10 (four in `idct_red`) | 240 | 21 |
| mapped logic depth | 8 | 9 | | 10 |

**The reduced paths cost 1 308 LUT6 and 925 flip-flops** (as measured
before the changes of *Timing*; 1 087 LUT6 and 926 flip-flops after): `idct_red`
876 LUT6 and 848 flip-flops on its own, `row_wr` 61 LUT6 more than
`blk_wr`, the rest the choice between the two transforms' rows, the
scaled places and sizes, and block places three bits wider (in
`idct8`'s tags too). This source with `REDUCED` = 0 maps 4 LUT6 above
the decoder before the change, 3 444 on the same day; the 3 464 this
README gave before was measured with an earlier build of the tools.
`idct8` alone maps to 1 103 (its own row in `dct8_common`'s README).
**About a fifteenth of the H.264 decoder**, a tenth with the reduced
paths.

## Not done

- Progressive JPEG (SOF2), the most common thing it refuses in the wild,
  would need a coefficient buffer for the whole picture.
- Restart-marker resynchronisation after corrupt data: a damaged image
  is refused whole and the next SOI starts afresh.
- Several scans of a baseline image (non-interleaved components).
