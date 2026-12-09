# `jpeg_dec`

A baseline JPEG decoder: JPEG images in as a byte stream — one, or a
Motion JPEG run of them back to back — each picture written into
`sdram_burst`'s tiled frame layout, and offered to whatever shows it.
Its ports are [`h264_dec`](../h264_dec/README.md)'s: a byte stream, two
`sdram_burst` client ports packed as that decoder packs them, the
`disp`/`rel` handshake and a status byte, plus three outputs that say
what the offered picture is. So anything written to drive `h264_dec` can
drive this one.

| module | what it is |
|---|---|
| `jpeg_dec` | the decoder: marker parser, Huffman tables, the entropy decoder, slots and the display handshake |
| from [`dct8_common`](../dct8_common/README.md) | `bitwin`, `coef_iq` (and `scan8`), `idct8`, `row_add`, `blk_wr` |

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
| 3 | a picture the frame layout cannot hold: luma beyond `TW` x `TH` tiles, or chroma beyond `ceil(TW/2)` x `ceil(TH/2)` |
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

## How

Header bytes are taken one a cycle straight from `in_byte` by a marker
parser. After SOS a front end removes stuffing (`FF 00`) and stops at
the next marker, feeding `bitwin`. A Huffman code is found a length a
cycle against MAXCODE of F.2.2.3, held for each table as
`{valid, MAXCODE, VALPTR - MINCODE}` in a 64-entry distributed RAM written
as DHT's code counts arrive; the symbol is read from a 1 024-byte block
RAM (four tables of 256); the magnitude bits are taken in the same cycle
as the code (F.2.2.1, F.2.2.2). Each level goes through `coef_iq` (W =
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
| the model is within 1 of ffmpeg, and within 1 of itself with the real IDCT, on all sixteen images; it refuses the six it should, with the right bit | `model_is_within_tolerance_of_ffmpeg` | **checked** |
| the RTL decodes all sixteen images bit for bit with the model, within 1 of the real IDCT and of ffmpeg, under stalls: 4:2:0, 4:2:2 and 4:4:4 in both encoders' layouts, grey, odd sizes (37x21, 27x19), quantisers 1 to 31 (`-q:v`), ffmpeg's optimised and Annex K tables, cjpeg's optimised ones with one-bit codes, restarts every MCU row and every two or three MCUs, and a four-frame Motion JPEG stream | `jpeg_dec_decodes_the_corpus` | **checked** |
| Motion JPEG pictures offered in order (`disp_poc` 0..3), never two in a row from one slot, slots given back | `jpeg_dec_decodes_motion_jpeg` | **checked** |
| the six files `mjpeg_enc` writes in simulation (its own test holds the RTL to them byte for byte) decode bit for bit with the model | `jpeg_dec_decodes_what_mjpeg_enc_writes` | **checked**; ffmpeg's decodes of those are not committed, so not against ffmpeg here (that corpus was checked against ffmpeg when made) |
| progressive, arithmetic, 12-bit, lossless (bit 0, 0, 1, 0), 4:1:1 and a three-scan image (bit 2) are refused, nothing of them shown, and the image after each decodes | `jpeg_dec_refuses_what_it_does_not_decode` | **checked** |
| a picture the layout cannot hold is refused (bit 3), luma and chroma | `jpeg_dec_refuses_a_picture_too_large` | **checked** |
| the committed `.yuv` files are what the ffmpeg here decodes | `ffmpeg_decodes_the_corpus_as_committed` (skips without ffmpeg) | **checked**: identical with ffmpeg 8.1.2 |
| a decoded picture is offered only when whole in memory | every decode test reads it the cycle it is offered | **checked** |
| rate | `jpeg_dec_cycles_a_block` | **counted**: 278 cycles a block on the densest image (64x48 at quantiser 1, 2 917 bytes), 136 on a coarse one, where `idct8`'s 129 binds |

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

## Resources

`reticle fpga <frame_addr.v, dct8_common's six files, jpeg_dec.v> --top
jpeg_dec --device xc7a100t-fgg484 --speed-grade 2 --report`, the
default memory mapping, on the mapped netlist (10 December 2026, release
build). **Mapped only**: not placed or routed, so no timing figure.

| | `jpeg_dec` | of the XC7A100T (DS180, *quoted*) | `h264_dec` (its README) |
|---|---|---|---|
| LUT6 | **3 464** (5.5 %) | 63 400 | ~51 000 (53 563 with B slices, mapped the same way) |
| flip-flops | 1 891 (1 878 `FDCE`, 5 `FDPE`, 8 `FDRE`) | 126 800 | 17 413 |
| `CARRY4` | 229 | | 3 645 |
| distributed RAM | 34 `RAM64M`, 1 `RAM64X1D` | | |
| block RAM | 1 `RAMB18E1` (the Huffman symbols) | 135 `RAMB36` | 34 `RAMB36E1`, 8 `RAMB18E1` |
| `DSP48E1` | 6 (four in `idct8`, two in `coef_iq`) | 240 | 21 |
| mapped logic depth | 10 | | 10 |

Of the 3 464, `idct8` alone maps to 1 103 (its own row in
`dct8_common`'s README). **About a fifteenth of the H.264 decoder.**

## Not done

- Progressive JPEG (SOF2), the most common thing it refuses in the wild,
  would need a coefficient buffer for the whole picture.
- Restart-marker resynchronisation after corrupt data: a damaged image
  is refused whole and the next SOI starts afresh.
- Several scans of a baseline image (non-interleaved components).
