# `frame_scanout`

The output stage the H.264 decoder did not have: it reads the frame slot
it is told to show out of SDRAM, one line ahead of the raster, through a
client port of `ip/memory/sdram_burst`; replicates the 4:2:0 chroma;
converts limited-range Y'CbCr to full-range RGB; and fills the pixel
socket `dvi_tx` and `vga_out` hand out.

**Nothing in this package has been run on a board, and no monitor has
shown a picture from it.** What is proved is what
`tests/ip_frame_scanout.rs` checks in simulation — against a
*behavioural* memory that keeps `sdram_burst`'s port contract, not
against the controller or an SDRAM — and what the FPGA flow reports;
*What is and is not proved* at the end says which is which.

| module | what it is |
|---|---|
| `frame_scanout` | the reader, and the package's `top` |
| `ycbcr_rgb` | the colour conversion of one pixel, usable alone |
| `yuv420_rgb` | the chroma upsampling and that conversion on a plain valid/ready pixel stream, for a display client that reads the frame layout itself |

**The board's real display is a 720 x 1280 portrait MIPI DSI panel, and
its display client is being written elsewhere.** What this package
offers that client is `yuv420_rgb` (or `ycbcr_rgb`), the arithmetic
defined under *The colour conversion*, and the measurements under *SDRAM
bandwidth*; `frame_scanout` itself, on the `vga_out` socket, is the
tested example of a reader. The reader is not tied to 1280 x 720:
`H_ACTIVE`, `V_ACTIVE`, `TW` and `TH` are parameters, and a 720 x 1280
raster stored in 23 x 40 tiles is one of the tested cases.

It depends on `sdram_burst` for `frame_addr` (the one implementation of
the tiled frame layout), on `ram_wrapper` for the line buffers and on
`cdc_sync` for its one synchroniser.

## The ports

In the SDRAM controller's clock, `clk`:

| port | dir | what |
|---|---|---|
| `clk`, `rst_n` | in | reset asynchronous, active low |
| `enable` | in | show the picture; low shows `BORDER` everywhere and reads nothing |
| `slot[4:0]` | in | the frame slot to show: `frame_addr`'s `frame` |
| `pic_w[10:0]`, `pic_h[10:0]` | in | the picture's size in luma samples, after cropping |
| `crop_x[10:0]`, `crop_y[10:0]` | in | where its top left is in the stored frame |
| `flip` | out | one cycle, when the six inputs above have been sampled for the coming frame |
| `disp_slot[4:0]`, `disp_on` | out | what was sampled: the slot every pixel of the coming frame is read from |
| `late` | out | one cycle: a line's fetch was not finished when the next was due |
| `cmd_valid`, `cmd_ready`, `cmd_we`, `cmd_addr[23:0]`, `cmd_len[3:0]` | | one `sdram_burst` client port; `cmd_we` is always 0 and `cmd_len` always 15 |
| `rd_valid`, `rd_data[15:0]`, `rd_last` | in | its read data. There are no `wr_*`: tie the port's `wr_valid` low |

In the raster's clock, `pix_clk`:

| port | dir | what |
|---|---|---|
| `pix_clk`, `pix_rst_n` | in | reset asynchronous, active low |
| `pix_en`, `de`, `x[11:0]`, `y[11:0]` | in | `dvi_tx`'s or `vga_out`'s, as they hand them out |
| `r[7:0]`, `g[7:0]`, `b[7:0]` | out | the colour of the pixel `x`, `y` name |

`cmd_valid` and `cmd_addr` are registers. The colour is a two-way choice
between a register (the picture) and a constant (the border), made by
comparing `x` with two registers: the socket's contract is that the
colour follows the position within the pixel, which `vga_out` at one
pixel a clock means within the cycle.

| parameter | default | |
|---|---|---|
| `H_ACTIVE`, `V_ACTIVE` | 1280, 720 | the raster's active size, which must be the timing generator's own |
| `MATRIX` | 1 | 1 is BT.709, 0 is BT.601 |
| `BORDER` | `24'h000000` | the colour around a picture smaller than the raster, `{R, G, B}` |
| `TW`, `TH`, `BASE_ROW` | 40, 23, 0 | `frame_addr`'s, which must be the decoder's: the stored frame's luma tiles across and down (23, 40 for the 720 x 1280 panel) |

The raster must have at least 24 `pix_clk` cycles of horizontal blanking
and two whole lines of vertical blanking after the line that ends the
picture, and `clk` must be at least a third of `pix_clk`'s rate. Every
mode of `video_timing` has far more blanking than that.

## How a frame is read

**A line at a time, one line ahead, in whole tile lines.** A stored
tile's line is sixteen consecutive words of one SDRAM row
(`ip/memory/sdram_burst/README.md`, "The frame layout"), so a picture
line is one 16-word burst per tile it touches: 40 for a luma line of
1280, 20 for a chroma line.

The pixel side raises an **event** at the first blanking pixel of every
line (`x == H_ACTIVE`). On each event the fetch side reads

* the luma line that will be shown **two** lines later, and
* one chroma line: Cb with odd luma lines, Cr with even ones,

into the line buffer of each kind that the line just shown has finished
with. There are two luma lines, two Cb and two Cr in block RAM. A fetch
has until the next event, one whole line period, to finish; then the
pixel side switches to the buffers it filled.

Reading Cb and Cr on alternate lines is what makes every line cost the
same — 40 + 20 bursts — instead of 40 on one line and 80 on the next,
and it is why each chroma plane needs two buffered lines and not one.

The first three fetches of a frame — Cb line 0; luma 0 and Cr 0; luma 1
and Cb 1 — are made on the first three events of vertical blanking, so
line 0 is in its buffers long before it is shown.

**The flip.** `slot`, `enable`, `pic_w`, `pic_h`, `crop_x` and `crop_y`
are sampled once a frame, on the event that ends the last active line and
before anything of the next frame is read. `flip` pulses and `disp_slot`
says what was taken. Every pixel of a frame is therefore read from one
slot with one geometry: a DPB manager changes `slot` whenever it likes and
the change is shown from the next frame, whole. **`disp_slot` is the slot
the manager must not let the decoder write** until the `flip` after it has
changed `slot` — until then that frame is still being read.

`late` pulses when an event arrives and the fetch before it has not
finished. The line that fetch was for is then shown from buffers that
are partly the line two before it. Nothing else follows from it: the
late fetch completes, the next starts after it, and one that is still
waiting when a third comes due is dropped. A memory that stops for three
line periods costs the frame it stopped in and no other
(`late_says_when_the_memory_did_not_keep_up`).

## Geometry: cropping, and a picture that is not the raster's size

The decoder writes whole macroblocks from (0, 0) of the slot; the
sequence parameter set's cropping says which part is the picture.
`crop_x`, `crop_y` are that part's top left and `pic_w`, `pic_h` its
size, all in luma samples.

* **Smaller than the raster: centred**, with `BORDER` around it. The
  left edge is at `(H_ACTIVE - pic_w) / 2` and the top at
  `(V_ACTIVE - pic_h) / 2`, rounded down. Centred rather than top left
  because a display's overscan and bezel are symmetric, and a 4:3
  picture on a 16:9 raster is expected in the middle.
* **Larger than the raster: its top left `H_ACTIVE` x `V_ACTIVE`** is
  shown. There is no scaler.
* All four must be **even**. H.264's crop unit for 4:2:0 frames is two
  luma samples (7.4.2.1.1), so a conforming stream gives nothing else;
  bit 0 of the offsets is ignored and an odd size is not supported.
* The picture must lie inside the stored frame. Nothing checks it.

A crop that does not start on a tile boundary costs at most one more
burst per line and plane: the fetch always reads whole tile lines, from
the tile the picture's left edge is in.

**Chroma is replicated**: each chroma sample covers the 2 x 2 luma
samples it was coded with. That is what ffmpeg's default conversion does
too, and the test holds this block to it; an interpolating upsampler
would be smoother on saturated edges and would need a third buffered
line per chroma plane. It is not done.

## The colour conversion

`ycbcr_rgb` converts in integers, in two clocked steps. **This is the
definition**, and the RTL is held to it exactly; `>>` is an arithmetic
shift (it rounds towards minus infinity) and `clip` limits to 0..255:

    R = clip((KY * (Y - 16) + KRV * (Cr - 128) + 2048) >> 12)
    G = clip((KY * (Y - 16) - KGU * (Cb - 128) - KGV * (Cr - 128) + 2048) >> 12)
    B = clip((KY * (Y - 16) + KBU * (Cb - 128) + 2048) >> 12)

The constants are the real coefficients times 4096, rounded to the
nearest integer, with Kg = 1 - Kr - Kb:

| | real value | BT.709 (Kr 0.2126, Kb 0.0722) | BT.601 (Kr 0.299, Kb 0.114) |
|---|---|---|---|
| `KY` | 255/219 | 4769 | 4769 |
| `KRV` | 2 (1 - Kr) x 255/224 | 7343 | 6537 |
| `KGU` | 2 Kb (1 - Kb) / Kg x 255/224 | 873 | 1605 |
| `KGV` | 2 Kr (1 - Kr) / Kg x 255/224 | 2183 | 3330 |
| `KBU` | 2 (1 - Kb) x 255/224 | 8652 | 8263 |

255/219 and 255/224 stretch the limited ranges (luma 16..235, chroma
16..240) to full range. A sample outside its nominal range is not
refused: it goes through the same formula and clips.

**`MATRIX` defaults to BT.709.** The default raster is 1280 x 720, and
high-definition material is BT.709 by convention: H.264's own rule when
a stream does not say (`matrix_coefficients` 2, unspecified) leaves it to
the application, and the usual guess is 709 at 720 lines and above, 601
below. A stream that does say is not obeyed — the matrix is a
parameter, fixed at build time, and the decoder's token stream does not
carry `matrix_coefficients` to this block (see *Awkward things*). The
visible cost of the wrong one is a shift in greens and reds, not a broken
picture.

### `yuv420_rgb`: the same on a pixel stream

For a client with its own reader. One pixel per transfer:

| port | dir | what |
|---|---|---|
| `clk`, `rst_n` | in | one clock |
| `in_valid`, `in_ready` | | the handshake; `in_ready` is a register |
| `in_sol` | in | this is a line's first pixel |
| `in_y[7:0]` | in | the pixel's luma |
| `in_cb[7:0]`, `in_cr[7:0]` | in | on the **even** pixels of a line (the first is even): the chroma sample this pixel and the next share. Ignored on odd pixels |
| `out_valid`, `out_ready` | | the handshake; `out_valid` is a register |
| `out_r[7:0]`, `out_g[7:0]`, `out_b[7:0]` | out | the pixels, in order, two transfers later |

Horizontally it repeats each chroma sample for its two pixels; vertically
the caller presents chroma line c with luma lines 2c and 2c + 1. The
arithmetic is the definition above, by instantiating `ycbcr_rgb`: a
client that wants to do the conversion its own way matches those three
formulas and five constants and is then bit for bit this one.
`frame_scanout` does not use `yuv420_rgb` — its buffers already hand it
a chroma sample with every pixel — and uses `ycbcr_rgb` directly.

### Against ffmpeg

`testdata/ip/frame_scanout_ffmpeg.txt` is ffmpeg 9.0.1's conversion of
two pictures, made by `tools/frame_scanout_ref.py` with ffmpeg as a black
box: raw yuv420p in, `scale=in_color_matrix=…:in_range=limited:out_range=full`,
`format=rgb24`, raw RGB out. It is committed, so the test needs no
ffmpeg. `the_arithmetic_is_within_one_of_ffmpeg` holds the formulas
above to it, **within one on every channel of every pixel**:

| picture | compared | result |
|---|---|---|
| 1024 patches of one colour each: the 196 combinations of fourteen edge values (0, 1, 15, 16, 17, 128, 234 … 255), then 828 random | each patch's centre pixel, both matrices | 1083 of 2048 equal, the rest one away |
| 32 x 16, every sample random | every pixel, both matrices | all within one, about half equal |

One is the tolerance because ffmpeg's default path and this one round
differently, not because either is loose: the formulas above differ from
the real-valued conversion rounded to nearest by at most one, on 9 to 18
of the 1024 colours. The random picture is the evidence for replication:
with chroma interpolated instead, a random picture differs by tens.

Recorded while measuring, not fixed, because it is ffmpeg's: with
`flags=accurate_rnd+full_chroma_int` ffmpeg agrees with these formulas
*exactly* on 978 of the 1024 BT.709 colours and within one on 20 more,
and on the other 26 a channel is out by the whole range: for
(Y, Cb, Cr) = (254, 239, 239) it returns blue 0, where the real-valued
answer is 511 and clips to 255. That path also interpolates chroma. The
default path, which the reference uses, does neither.

## The two clocks

`clk` is the SDRAM controller's and `pix_clk` the raster's; at 720p60
those are 100 MHz (or the controller's 133 or 166) and 74.25 MHz, from
different PLL outputs, and nothing may be assumed about their phase. Four
things cross, and this is all of them:

| what | from → to | how it is made safe |
|---|---|---|
| the line event | `pix_clk` → `clk` | a toggle (`ev_tgl`) through a two-flop `cdc_sync`, and an edge detector after it. One event per line; a line is hundreds of `clk` cycles |
| the line the event ended, `ev_y[11:0]` | `pix_clk` → `clk` | written on the same `pix_clk` edge as the toggle and then held for a whole line; read by `clk` only in the cycle the synchronised toggle is seen to have changed, two or more `clk` cycles after it was written |
| the frame's geometry: `disp_on`, `vis_w`, `vis_h`, `off_x`, `off_y`, `sub_x`, `csub_x` | `clk` → `pix_clk` | written by `clk` only at the flip, within five `clk` cycles of the event that ends the last active line; read by `pix_clk` only *on* a line event, into registers of its own. The next event is a line later, so they are never read while they change |
| the line buffers | written on `clk`, read on `pix_clk` | dual-clock block RAM. A buffer is written only during the line period after the event that retired it and read only from sixteen `pix_clk` cycles after the *next* event; the pixel side does not read at all on the two events whose fetches fill the buffers line 0 is read from |

The second and third are multi-bit buses crossed with **no synchroniser
on the bus itself**, on the argument that they are static whenever they
are sampled. That argument is by construction and by the raster's
requirements above, and a static timing tool does not know it: an
integrator constrains those paths as false paths or with a maximum delay
of a `clk` period, and a clock-domain-crossing check (`reticle`'s own
`timing::analyze_cdc` was not run on this) should be expected to report
them as unsynchronised buses. Sixteen `pix_clk` cycles after an event,
the pixel side starts reading what the fetch side must by then have
finished writing; that the fetch side can tell in time (its `late` is
raised no later than the pixel side reads) is why `clk` must be at least
a third of `pix_clk`'s rate: five `clk` cycles inside sixteen of
`pix_clk`.

**What simulation shows of this and what it cannot.** The tests run the
two clocks at 2500 : 3367, so their edges drift through every relative
phase, and every pixel is still right: the design is correct for each
*ordering* of edges met. A simulation has no metastability and no skew
between the bits of a bus; that the crossings are safe against those is
the argument in the table, not a test result.

## SDRAM bandwidth at 720p60

Measured in simulation by `the_720p60_line_costs_what_the_readme_says`,
at CEA-861's 1280 x 720 at 60 Hz (1650 x 750 total, 74.25 MHz) with
`clk` at 100 MHz, against the behavioural memory (a command to its first
word in 12 cycles, then a word a cycle):

| | |
|---|---|
| bursts per line | **60**, each of 16 words: 40 luma, 20 of one chroma plane |
| words per line | **960** (1920 bytes) |
| `clk` cycles a line's fetch takes, the memory to itself | **974** of the 2222 in a line period at 100 MHz |
| the same with half the memory's cycles taken by other clients, at random | 1880 to 1973 of 2222: it fits, with a tenth to spare |
| per frame | 43 200 bursts, 691 200 words, 1 382 400 bytes |
| per second | **82.9 MB/s**, every frame being read 60 times a second whatever the stream's own rate |

The per-frame and per-second figures are the per-line ones multiplied by
720 lines and 60 frames, not simulated whole. What a burst costs the
real controller beyond its sixteen words — row activation, the CAS
latency, a refresh in the way — is **not** in this memory and is
`sdram_burst`'s to state: it measured 98.5 % of the bus for one client
reading sequential 16-word bursts, and this traffic is the kind its
scheduler is built for (consecutive tiles are in different banks).

**What that leaves the decoder**, set beside its own measurements:

| | MB/s |
|---|---|
| this block, 720p60 | 82.9 |
| the decoder writing 720p30 4:2:0 (1280 x 720 x 1.5 x 30) | 41.5 |
| motion compensation, the worst stream measured (`ip/video/h264_inter/README.md`) | 53.2 averaged; 67 for a picture of its hardest macroblocks |
| together | 178 to 191 |
| the part at 100 MHz / at 166 MHz, every cycle a word | 200 / 333 |
| the same at the 82.7 % `sdram_burst` measured for a decoder's mix on four ports | 165 / 275 |

### The 720 x 1280 panel

`the_720x1280_panel_line_costs_what_the_readme_says`: a 720 x 1280
raster stored in 23 x 40 tiles, 60 frames a second, `clk` at 100 MHz.
The panel's blanking is **assumed** (800 x 1300 total, 62.4 MHz); its
own belongs to the DSI client.

| | |
|---|---|
| bursts per line | **35**, each of 16 words: 23 luma, 12 of one chroma plane |
| words per line | **560** (1120 bytes), of which 368 x 2 luma bytes carry 720 samples: the 23rd tile is half picture |
| `clk` cycles a line's fetch takes, the memory to itself | **574** of the 1281 in a line period |
| the same with half the memory's cycles taken by other clients | 1108 to 1153 of 1281: it fitted, in the eight lines run |
| per frame | 44 800 bursts, 716 800 words, 1 433 600 bytes |
| per second | **86.0 MB/s** |

Portrait costs slightly more than landscape for the same pixels because
a line of 720 wastes half a luma tile and half a chroma one on each of
1280 lines. A reader that asked for 8-word bursts in the last tile would
get that back (82.9 MB/s); this one always reads whole tile lines. The
table of what is left for the decoder below is the same within 3 MB/s.

So **720p60 output of a 720p30 stream fits a 166 MHz SDRAM clock and,
on these figures, does not fit a 100 MHz one**: the display alone is
41 % of the part at 100 MHz. `sdram_burst`'s own display-port test
already assumed this much traffic (16 words every 64 cycles at 166 MHz
is 83 MB/s). The sums are arithmetic on three packages' separate
measurements; the three have not been simulated together.

Two things an integrator should know beyond the total:

* **The traffic is bunched.** All sixty bursts of a line are asked for
  as fast as the port takes them, so with the display's port given
  priority the other clients should expect little for about a thousand
  cycles and then the rest of the line. That is an inference from the
  controller's README, not something simulated. Spreading the bursts
  over the line would cost a counter and is not done.
* **`clk` here is the controller's clock.** The routed estimate below is
  7.26 ns: under 10 ns, over the 6.0 ns of a 166 MHz controller. The
  late path is `frame_addr`'s row arithmetic into `cmd_addr`. To sit
  directly on a 166 MHz port this block needs that product registered,
  which it is not.

## Resources and timing

`reticle fpga ip/memory/ram_wrapper/rtl/ram_sdp.v ip/util/cdc_sync/rtl/cdc_sync.v
ip/memory/sdram_burst/rtl/frame_addr.v ip/video/frame_scanout/rtl/*.v
--top frame_scanout --device xc7a100t-fgg484 --speed-grade 2 --report`,
at the defaults (1280 x 720, BT.709):

| | |
|---|---|
| LUT6 | 595, four levels deep at most |
| flip-flops | 385 |
| CARRY4 | 94 |
| block RAM | 1 RAMB36E1 (two luma lines) + 2 RAMB18E1 (two lines each of Cb and Cr) |
| DSP48E1 | 6: five in the colour conversion, one in `frame_addr` |

Mapped the same way, not placed or routed: the reader with `--param
H_ACTIVE=720 --param V_ACTIVE=1280 --param TW=23 --param TH=40` is 604
LUT6, 380 flip-flops, 3 RAMB18E1 and 6 DSP48E1; `yuv420_rgb` alone
(`--top yuv420_rgb`, with `ycbcr_rgb.v`) is 122 LUT6, 92 flip-flops and 5
DSP48E1, one level of logic.

Placed and routed by the same flow behind a seven-pin harness
(`testdata/ip/frame_scanout_timing.v`: each domain's inputs shifted in
from a pin of that domain, its registered outputs XORed onto another),
with 10 ns asked of `clk` and 13.468 ns of `pix_clk`:

```sh
reticle fpga testdata/ip/frame_scanout_timing.v ip/memory/ram_wrapper/rtl/ram_sdp.v \
    ip/util/cdc_sync/rtl/cdc_sync.v ip/memory/sdram_burst/rtl/frame_addr.v \
    ip/video/frame_scanout/rtl/ycbcr_rgb.v ip/video/frame_scanout/rtl/frame_scanout.v \
    --top frame_scanout_timing --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints testdata/ip/frame_scanout_timing.xdc --bitstream /tmp/frame_scanout.bit
```

| | |
|---|---|
| routed timing estimate, `clk` | **7.26 ns of 10 ns**; the latest endpoints are `cmd_addr`'s top bits, out of `frame_addr` |
| routed timing estimate, `pix_clk` | **8.01 ns of 13.468 ns**; the latest are the inputs of a colour-conversion DSP |
| the bitstream | 53 358 set bits, every one decodes back through the database, 0 unexplained, and the arcs they select are the ones the router chose |

That is the flow's delay model, fitted to Vivado's timer, and not a
measurement on a part; the harness's pins are placeholders. How the
estimate treats a path that starts in one clock and ends in the other was
not examined, and the harness gives the flow no exception for the
crossings above.

## Awkward things in what this consumes

* **`dvi_tx` cannot carry 720p, and does not build for the decoder's
  part.** Its header says so: 1280 x 720 needs 371.25 MHz in the fabric,
  and its manifest's targets are the iCE40 and the ECP5. On the XC7A100T
  the socket this block fills leads, today, only to `vga_out`. A 720p
  digital output needs a serialiser built on the 7 series' OSERDESE2,
  which does not exist in this library.
* **`vga_out` at 720p needs `pix_clk` to be 74.25 MHz**, a clock of its
  own; a `pix_en` out of a 100 MHz clock cannot make it. That is why this
  block has two clocks and not `clk` with an enable.
* **The pixel socket is combinational by contract**: the colour is due
  within the pixel `x` and `y` name, which at one pixel a clock is within
  the cycle. This block keeps to it by running its pipeline one pixel
  ahead; a socket with a declared latency would have been simpler to fill
  and to time.
* **`frame` is not usable to prepare a frame**: it is high *during* the
  first pixel. This block ignores it and takes its bearings from `x`
  reaching `H_ACTIVE`, which needs `H_ACTIVE` and `V_ACTIVE` as
  parameters that must match `video_timing`'s `MODE` — the same
  duplication `pattern_gen`'s README regrets.
* **`frame_addr` is combinational with two constant products**, and a
  client "registers around it"; at 100 MHz that is this block's latest
  path, and at 166 MHz it does not fit a cycle.
* **Nothing tells a display which slot holds a picture, how big it is or
  where it is cropped.** `h264_recon` has `frame_idx` in and `pic_done`
  out; the picture's size and cropping are tokens (`SPS_DIMS`,
  `SPS_CROP`) only the parser's consumers see, and the colour matrix is
  not a token at all. The six configuration inputs here are what a DPB
  manager, which does not exist yet, will have to drive.
* **The display must not be shown a slot the decoder is writing**, and
  the rule for that needs `disp_slot`/`flip` from here and `pic_done`
  from `h264_recon`; nothing enforces it.

## What is and is not proved

Proved, by `tests/ip_frame_scanout.rs` in simulation, against a
behavioural memory that keeps `sdram_burst`'s port contract (the test's
header says exactly what it models) holding frames in the tiled layout,
every stored sample a hash of its position:

| claim | test | would not catch |
|---|---|---|
| `ycbcr_rgb` is the arithmetic above, both matrices: 2744 edge combinations and 20 000 random pixels; the constants in the table are the ones the formulas give | `ycbcr_rgb_is_the_readmes_arithmetic` | a fault confined to a few inputs away from every edge: 22 744 of 2^24 are tried |
| that arithmetic is within one of ffmpeg's, with chroma replicated as ffmpeg's default does | `the_arithmetic_is_within_one_of_ffmpeg` | which of the two is nearer the real-valued conversion |
| every pixel of whole frames is the stored sample converted: both matrices, memory idle and busy half its cycles, one pixel a clock and one in five | `shows_the_frame_at_every_pixel` | metastability; a memory that breaks its contract |
| cropping from the middle of a tile, across tile boundaries, centring in a border, pictures larger than the raster, and no reads with `enable` low | `crops_and_centres` | odd offsets and sizes, which are not taken |
| with `slot` changing at arbitrary instants, every frame is all one slot, the one `disp_slot` named; flips only in vertical blanking, once a frame | `a_flip_is_never_mid_frame` | |
| a memory that stops for three lines raises `late` and costs one frame; the two after it are right | `late_says_when_the_memory_did_not_keep_up` | |
| at 720p60 timing: 60 bursts and 960 words a line, the fetch inside its line with the memory idle and half busy, and the first eight lines of the picture right at full width | `the_720p60_line_costs_what_the_readme_says` | a whole 720p frame; the real controller's cost per burst |
| the same for 720 x 1280 in 23 x 40 tiles: 35 bursts and 560 words a line, and the first eight lines right, against addresses computed from the layout's formulas at that size | `the_720x1280_panel_line_costs_what_the_readme_says` | the panel's real blanking; a whole frame, so nothing below line 8 or past the first tile row |
| `yuv420_rgb` on six lines of widths 1 to 64, both handshakes stalling at random: every pixel in order, odd pixels with their even neighbour's chroma | `yuv420_rgb_is_the_same_arithmetic_on_a_stream` | vertical replication, which is the caller's |
| wired to the real `vga_out` and `video_timing` at 640 x 480, the VGA pins carry a cropped, centred 400 x 300 picture: every pixel of a frame | `fills_vga_outs_socket` | 800 x 600 and 1280 x 720 through `video_timing` itself; `dvi_tx` |

**Against deliberate faults**: `the_bench_catches_deliberate_faults`
applies each of these to the sources in memory and requires the check
that should notice to fail, on every run of the tests:

| fault | what said so |
|---|---|
| the chroma buffers switched with the luma buffers' rhythm | pixel (0, 1) of the first frame wrong |
| the two samples of a word the wrong way round | pixel (0, 0) wrong |
| the pipeline filled one step short, the picture a pixel late | pixel (0, 0) wrong |
| the rounding constant left out of the conversion | "(0, 0, 0) converts to [0, 76, 0], not [0, 77, 0]" |
| `KRV` 7344 for 7343 | "(235, 0, 0) converts to [25, 255, 0], not [26, 255, 0]" |
| `yuv420_rgb`'s pixel parity not restarted by `in_sol` | pixel 23 of the stream wrong, the first after a line of odd width |
| `yuv420_rgb`'s skid register never filled | pixel 3 of the stream wrong |

Quoted, not measured: the matrix coefficients are BT.709's and BT.601's
as published, and that 720-line material is conventionally BT.709; the layout is `sdram_burst`'s README as read, and the
memory in the test and `frame_addr` are two readings of it that agree.
The decoder's SDRAM traffic is `h264_inter`'s measurement, not repeated
here.

Not proved:

* anything on a part: no bitstream loaded, no monitor, no SDRAM;
* anything about MIPI DSI, or `yuv420_rgb` inside the DSI client: it is
  tested alone;
* a routed timing estimate for `yuv420_rgb` or for the 720 x 1280
  configuration: both were mapped only;
* this block against the real `sdram_burst` controller and its SDRAM
  model, or beside the decoder's traffic on the same controller;
* the crossings against metastability and bus skew, which are argued
  above and cannot be simulated;
* 166 MHz on `clk`, which the estimate says it does not make.

The mapping and timing figures were produced by hand from the commands
above; no test repeats them.
