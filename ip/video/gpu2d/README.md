# `gpu2d`

A basic 2D GPU for a 32- or 64-bit system: it fills, copies and scales
rectangles of RGB565 surfaces in system memory, from a command ring it
fetches itself, and shows a framebuffer on a panel with pan, wrap and a
flip at vertical blanking, as a pixel stream with timing — or, in its
layer mode, two layers, each a picture at any sub-pixel position and
zoom, blended over each other with an alpha (*Display layers*). Optionally it
owns the video decoders — JPEG, MPEG-2, H.264, each a parameter — and
from the same ring feeds one a stream from RAM, waits for its picture,
and converts and scales it into an RGB565 rectangle (*The decoders*).
Written for the board this library's video work aims at (an
XC7A100T, a W9825G6KH SDR SDRAM, a 720 x 1280 portrait MIPI DSI panel
whose DSI client lives in another repository) and for
[`examples/rv64_soc`](../../../examples/rv64_soc/README.md).

```text
             slave port ──► registers ──► CTRL, CMD_*, SCAN_*, PEND/EN ──► irq
                               │
     ┌─────────────────────────┴───────────────────────────────────────┐
     │  gpu2d_engine: command fetch ─► clip ─► row loads ─► 8-stage run │
     │     (FILL, COPY, SCALE, FLIP, WAIT_VSYNC, FENCE,       │ writes  │
     │      DEC_START, DEC_WAIT, YUV_BLIT, DEC_RELEASE)        ▼         │
     │  gpu2d_dec x0..3: DMA, decoder, bridge ───────────────►│         │
     │  gpu2d_arb: scanout first, then the decoders, the engine last ───┼──► master port
     │                                                         ▲         │
     │  gpu2d_scan: LINES line buffers ◄─ fetch, a frame event at vsync  │
     └──────────────── clk │ pix_clk ─────────────────────────────────────┘
                           ▼
              timing generator ─► vid_de, vid_hs, vid_vs, vid_sof, vid_sol, vid_pixel
```

**Nothing here has been on a board, nor in the SoC, and no panel has
shown a picture from it.** The display layers, sub-pixel scaling and
JPEG's scale (interface version 4) are, like the rest, simulation only. What is proved is what `tests/ip_gpu2d.rs`
checks in simulation — against a model of the CPU, a model of memory and
a decoder of the pixel stream, every byte of memory and every pixel
compared with a reference renderer written from this file, and every
decoded picture against ffmpeg's decode of the same stream — and what
the FPGA flow reports. *What is checked* at the end says which is which.

| file | |
|---|---|
| `rtl/gpu2d.v` | the device and the package's `top`: register file, interrupt, the three blocks wired together |
| `rtl/gpu2d_engine.v` | the command processor and the drawing datapath |
| `rtl/gpu2d_scan.v` | the display: line buffers, their fetch, the timing generator, the two clocks |
| `rtl/gpu2d_lay.v` | the display's layer mode: the source rows' fetch, the composer, the blend |
| `rtl/gpu2d_layer.v` | one layer: its constants for a frame, its rows, its row buffers, its sampler |
| `rtl/gpu2d_arb.v` | the memory arbiter, for any number of clients |
| `rtl/gpu2d_ycc.v` | YUV_BLIT's colour conversion, a pixel a clock |
| `rtl/gpu2d_dec.v` | one decoder with its bitstream DMA and the bridge of its ports onto the arbiter |
| `fpga/gpu2d_harness.v`, `fpga/harness_fgg484.xdc` | a seven-pin harness for placing and routing it through `reticle fpga` (*Routed timing*); not sources of the package |

It depends on `ram_wrapper` (`ram_sdp`, for the line and row buffers),
`cdc_sync` (its one synchroniser), `sdram_burst` (`frame_addr`, which
YUV_BLIT's row loader instantiates whether or not a decoder is built)
and the decoders' packages, which a build needs only for the decoders it
enables: `jpeg_dec` and `mpeg2_dec` (both with `dct8_common`), and
`h264_dec` (with `h264_parse`, `h264_inter`, `h264_recon`).

## Parameters

| parameter | default | |
|---|---|---|
| `DW` | 64 | the slave port's data width, 32 or 64 |
| `AW` | 32 | physical address bits the GPU drives, 17 to 32; `m_addr`'s bits above are zero |
| `H_ACTIVE`, `H_FP`, `H_SYNC`, `H_BP` | 720, 24, 16, 40 | the raster's pixels: active, front porch, sync, back porch |
| `V_ACTIVE`, `V_FP`, `V_SYNC`, `V_BP` | 1280, 8, 4, 8 | the same in lines |
| `HS_POL`, `VS_POL` | 0, 0 | the syncs' active level: 1 high, 0 low |
| `LINES` | 4 | display lines buffered ahead: 2, 4 or 8 |
| `LB_PIX` | 2048 | pixels in each of the engine's two row buffers, a power of two from 64 to 4096; the widest SCALE source is `LB_PIX - 3` |
| `BORDER` | 0 | the RGB565 shown in the active area while the display is off |
| `LAYERS` | 1 | 1 builds the display's layer mode (*Display layers*); 0 builds none of it, and its registers read zero |
| `EN_JPEG`, `EN_MPEG2`, `EN_H264` | 0, 0, 0 | 1 builds the decoder (*The decoders*); 0 builds nothing of it |
| `DEC_TW`, `DEC_TH` | 40, 23 | the decoders' frame layout: `frame_addr`'s luma tiles across and down, 32 samples each; 40 x 23 holds 1280 x 720, 23 x 40 720 x 1280. The layout of every decoder whose own is not set |
| `JPEG_TW`, `JPEG_TH`, `MPEG2_TW`, `MPEG2_TH`, `H264_TW`, `H264_TH` | `DEC_TW`, `DEC_TH` | each decoder's own layout (*Each decoder's layout*), 1 to 64 each. A build that sets none of them has one layout, as before 0.3.2 |
| `JPEG_NSLOT`, `MPEG2_NSLOT`, `H264_NSLOT` | 3, 5, 6 | each decoder's frame slots (its README says how many it needs: JPEG 2 or more, MPEG-2 4 or more, H.264 the stream's references + 2) |
| `H264_MAX_W_MBS`, `H264_REORDER`, `H264_EOS_WAIT` | 80, 16, 4096 | `h264_dec`'s, passed through |
| `H264_EN_CABAC`, `H264_EN_B`, `H264_EN_8X8`, `H264_EN_WP`, `H264_EN_SCALING`, `H264_EN_POC1`; `H264_PPS_IDS` | 0; 1 | `h264_dec`'s tools, passed through: all six 0 and `PPS_IDS` 1, the default here, is its Constrained Baseline build (its README, *Builds without some tools*); its own default is every tool and 256 ids |

The default raster is the board's panel, 720 x 1280 portrait, with an
**assumed** blanking (800 x 1300 in all, 62.4 MHz for 60 frames a
second) — the same assumption `frame_scanout`'s README makes. The
panel's real timing is the DSI client's to state; the GPU takes it as
parameters.

The raster must have at least one line of vertical blanking, and
`V_ACTIVE + V_FP + V_SYNC + V_BP` must be at least `LINES`. A line
period must be longer than the longest the memory takes to answer one
request plus a few clocks (the frame's restart waits for a request in
flight; *The two clocks*).

## Ports

In the system's clock `clk`:

| port | dir | what |
|---|---|---|
| `clk`, `rst_n` | in | reset asynchronous, active low |
| `s_req`, `s_we`, `s_addr[11:0]`, `s_wdata[DW]`, `s_be[DW/8]` | in | the slave port: `riscv_clint`'s request/ready shape (its README, "The bus") at `DW` bits |
| `s_rdata[DW]`, `s_ready` | out | one wait state, always: the edge that sees `s_req` with `s_ready` low performs the access and raises `s_ready`; the next edge is the transfer |
| `m_req`, `m_we`, `m_addr[64]`, `m_wdata[64]`, `m_be[8]` | out | the master port: `rv64imac`'s data-port shape, held until an edge sees `m_ready`. Doubleword aligned. A read asks for all eight lanes; a write for the lanes it fills |
| `m_rdata[64]`, `m_ready` | in | the answer; `m_rdata` is taken on the edge that sees `m_ready` |
| `irq` | out | a level, registered: `|(PEND & EN)` |
| `urgent` | out | registered: the display is short of lines — fewer than `LINES / 2` wholly in their buffers beyond the one due, while it is on and the frame has lines left to make (version 4) |

In the panel's clock `pix_clk`:

| port | dir | what |
|---|---|---|
| `pix_clk`, `pix_rst_n` | in | reset asynchronous, active low |
| `pix_ce` | in | the raster advances one pixel on an edge that sees it high; tie high for a pixel a clock |
| `vid_de` | out | the pixel is in the active area |
| `vid_hs`, `vid_vs` | out | the syncs, at `HS_POL` / `VS_POL` |
| `vid_sof` | out | the first active pixel of a frame |
| `vid_sol` | out | the first active pixel of a line |
| `vid_pixel[15:0]` | out | the pixel, RGB565 (`[15:11]` red, `[10:5]` green, `[4:0]` blue); `BORDER` in the active area while the display is off, 0 in blanking |
| `vid_r[7:0]`, `vid_g[7:0]`, `vid_b[7:0]` | out | the same pixel widened to 8 bits a channel by repeating its top bits (`{r5, r5[4:2]}` and so on), so that 0 is 0 and full is 255 |

### The pixel stream: why this socket

**A timed stream, DPI-like: the GPU owns the raster.** Every output is a
register (or, for `vid_r`, `vid_g`, `vid_b`, bits of one), changes only
on a `pix_ce` edge, and describes one pixel
clock: blanking included. A MIPI DSI host in video mode is exactly this
shape turned into packets — it sends the sync events (VSS, HSS, HSE)
where `vid_vs` and `vid_hs` change and a line's pixels while `vid_de`
is high — so the DSI client takes the stream one for one and needs no
line buffer of its own beyond what its link rate asks for.

The alternative, a valid/ready stream with frame and line markers,
would move the raster's timing and the line buffering into the client,
and the GPU would then have no deadline to measure itself against.
With the timing here, the line a fetch must finish by is a fact the GPU
knows, `UNDERRUNS` counts the lines that missed it, and the flip at
vertical blanking is defined by the GPU's own vertical blanking. A DSI
client in command mode, which pulls pixels, would want the valid/ready
shape; a small adapter could make it from this one and is not written.

`frame_scanout`'s socket — `x`, `y`, `de` in, a colour back within the
same pixel — is the shape of `vga_out` and `dvi_tx`, which own the
timing themselves. The GPU's stream is the other way round, so it does
not fill that socket; a DSI client that already had a timing generator
of its own would be the case for adding it.

## Registers

A 4 KiB window. Registers are 32 bits, at word offsets. On a 64-bit
port an access covers the doubleword: bits 31:0 are the register at
`s_addr & ~7`, bits 63:32 the one at `(s_addr & ~7) + 4`, each written
under its four lanes of `be`; on a 32-bit port `s_addr[2]` selects. A
register is written a byte lane at a time where it says "lanes";
otherwise a write takes effect when the register's lane 0 is written.
Every other offset reads zero and ignores writes. Fields not listed read
zero. Nothing has a read side effect.

| offset | name | access | bits |
|---|---|---|---|
| `0x00` | `ID` | R | `0x4750_3244` ("GP2D") |
| `0x04` | `VERSION` | R | `[15:0]` interface version, `0x0005` (5: each decoder's layout, in package 0.3.2; 4 was display layers, sub-pixel scaling and JPEG's scale, in 0.3.1; 3 blending, 2 the decoders) |
| `0x08` | `CTRL` | R/W | `[0]` RUN: the engine may fetch commands. Write `[1]` = 1: RESET the engine and the decoders (below); reads 1 until it is over |
| `0x0C` | `STATUS` | R | `[0]` BUSY: a command is in hand or the ring is not empty; `[1]` HALTED on an error; `[2]` WAITING in FLIP or WAIT_VSYNC; `[3]` COMMIT pending (as `SCAN_CTRL[1]`); `[4]` the frame being shown is on; `[5]` it is in layer mode; `[10:8]` the error code |
| `0x10` | `PEND` | R / W1C lanes | `[0]` CMD: a FENCE was reached; `[1]` VSYNC: a frame event; `[2]` FLIP: a commit was taken; `[3]` ERROR: the engine halted; `[4]` UNDERRUN: a line was not fetched in time; `[5]` PIC: a DEC_WAIT ended, with a picture or the stream's end; `[6]` DECERR: a decoder refused a picture or stream. Sticky; cleared by writing ones. An event in the clock of the write stays pending |
| `0x14` | `EN` | R/W lanes | `[6:0]`: the PEND bits that drive `irq` |
| `0x18` | `CMD_BASE` | R/W lanes | `[AW-1:3]` the ring's first byte |
| `0x1C` | `CMD_SIZE` | R/W lanes | `[15:3]` the ring's size in bytes, a multiple of 8, 8 to 65 528 |
| `0x20` | `CMD_HEAD` | R | `[15:3]` the offset of the next doubleword the engine will fetch |
| `0x24` | `CMD_TAIL` | R/W lanes | `[15:3]` the offset one past the last doubleword the program wrote |
| `0x28` | `FENCE` | R | `[31:0]` the value of the last FENCE reached |
| `0x2C` | `ERR_AT` | R | `[15:3]` the offset of the command the engine halted on |
| `0x30` | `SCAN_CTRL` | R/W | `[0]` ENABLE (pending); write `[1]` = 1: COMMIT the pending display configuration at the next vertical blanking; reads 1 until it is taken (writing 0 does nothing); `[2]` LAYERS (pending): the layer mode (*Display layers*), 0 the framebuffer scanout |
| `0x34` | `SCAN_BASE` | R/W lanes | `[AW-1:1]` pending: the byte address of the first pixel of line 0. Even: a pixel's worth of horizontal pan |
| `0x38` | `SCAN_STRIDE` | R/W lanes | `[15:3]` pending: bytes from a line to the next, a multiple of 8 |
| `0x3C` | `SCAN_WLO` | R/W lanes | `[AW-1:3]` pending: the ring of lines starts here |
| `0x40` | `SCAN_WHI` | R/W lanes | `[AW-1:3]` pending: and ends here (exclusive). No wrap unless `SCAN_WHI > SCAN_WLO` |
| `0x44` | `SCAN_CUR` | R | `[AW-1:1]` the base the frame being shown was taken with |
| `0x48` | `FRAMES` | R | `[15:0]` frame events since reset; wraps |
| `0x4C` | `UNDERRUNS` | R | `[15:0]` lines late since reset; stops at 65 535 |
| `0x50` | `SIZE` | R | `[15:0]` `H_ACTIVE`, `[31:16]` `V_ACTIVE` |
| `0x54` | `PARAMS` | R | `[7:0]` `AW`, `[11:8]` log2 `LB_PIX`, `[15:12]` log2 `LINES`, `[23:16]` `DW` |
| `0x58` | `DEC_PARAMS` | R | `[2:0]` the decoders built (JPEG, MPEG-2, H.264); `[12:8]`, `[20:16]`, `[28:24]` their `NSLOT`s, 0 for one not built |
| `0x5C` | `DEC_LAYOUT` | R | the largest layout: `[6:0]` the most tiles across and `[14:8]` the most down of any decoder built (`DEC_TW`, `DEC_TH` if none is), `[28:16]` that layout's `FRAME_ROWS`, at least every built decoder's. For a program written before version 5, which sizes every region by it; one written for 5 reads each decoder's word below |
| `0x60` | `FB_JPEG` | R/W lanes | `[AW-1:3]` where JPEG's frame region starts. Changed only while its decoder is idle or reset |
| `0x64` | `FB_MPEG2` | R/W lanes | the same for MPEG-2 |
| `0x68` | `FB_H264` | R/W lanes | the same for H.264 |
| `0x6C` | `DEC_STATUS` | R | `[7:0]`, `[15:8]`, `[23:16]` each decoder's status byte (sticky until RESET); `[26:24]` each is fetching a chunk; `[30:28]` each one's stream is done |
| `0x70` | `PIC_SIZE` | R | the last picture a DEC_WAIT took: `[11:0]` width, `[27:16]` height (after cropping) |
| `0x74` | `PIC_INFO` | R | `[3:0]` its slot, `[5:4]` format (0 grey, 1 4:2:0, 2 4:2:2, 3 4:4:4), `[7:6]` decoder, `[8]` PICTURE: the last DEC_WAIT took one, `[9]` ENDED: it found the stream's end, `[22:16]` and `[30:24]` the crop origin x and y (H.264; 0 otherwise) |
| `0x78` | `PIC_POC` | R | its order count: the decoder's `disp_poc` |
| `0x7C` | `DEC_ERR` | R | the refusal the engine halted on (error 5): `[7:0]` the status, `[9:8]` the decoder |
| `0x80` | `DEC_HELD0` | R | the slots the GPU holds: `[15:0]` JPEG's, `[31:16]` MPEG-2's |
| `0x84` | `DEC_HELD1` | R | `[15:0]` H.264's |
| `0x88` | `LAYER_BG` | R/W lanes | `[15:0]` pending: the layer mode's background, RGB565 |
| `0x8C` | `DEC_LAYOUT_JPEG` | R | JPEG's own layout: `[6:0]` `JPEG_TW`, `[14:8]` `JPEG_TH`, `[28:16]` its `FRAME_ROWS`: its slot is `FRAME_ROWS` × 4 096 bytes. Zero if JPEG is not built |
| `0x90` | `DEC_LAYOUT_MPEG2` | R | the same for MPEG-2 |
| `0x94` | `DEC_LAYOUT_H264` | R | the same for H.264 |
| `0xA0` to `0xBC` | `L0_CTRL` ... `L0_DY` | R/W lanes | layer 0, pending (*Display layers*) |
| `0xC0` to `0xDC` | `L1_CTRL` ... `L1_DY` | R/W lanes | layer 1, pending |

Every field is as wide as what it holds. Every register a program can
write reads zero after reset: the display is off and the engine
stopped.

### The command ring

The program writes commands, each one or more doublewords, into the
ring at `CMD_TAIL` and then moves `CMD_TAIL` past them; the engine
fetches from `CMD_HEAD` while it differs from `CMD_TAIL` and RUN is
set, wrapping both at `CMD_SIZE`. A command may straddle the ring's end.
The ring is empty when head equals tail, so a program leaves at least
one doubleword free. **The words must be in memory before `CMD_TAIL`
says so**: the engine reads them through the master port, so on a
system with caches they are written through or flushed first (the SoC's
core has none today).

The engine waits, mid-command, if the tail stops inside a command. A
program moves the tail by whole commands.

`CMD_BASE` and `CMD_SIZE` are changed only while the ring is empty and
the engine idle, or after a RESET.

### RESET

Writing `CTRL[1]` resets the engine — command in hand, pipeline, row
buffer tags, HALTED and its code — and sets `CMD_HEAD` and `CMD_TAIL` to
0, on the same edge. It resets every decoder built too, with its DMA and
bridge (each once its request and burst under way are over, then held
in reset for 16 clocks): their status, their streams, and every slot
goes back to its decoder; the frame bases are kept. It waits for the engine's request on the master
port, if one is out, to be answered: a request is never withdrawn.
`CTRL[1]` reads 1 until it is over; a program waits for that before it
writes the ring again from offset 0. The surfaces are kept (a program
sets them again anyway), and so are `FENCE`, PEND, EN, the display and
its configuration. Writing `CTRL` with `[1]` set also writes RUN from
`[0]`.

## Commands

Each command is one to three doublewords. Bits `[7:0]` of the first
are the opcode. A rectangle in a doubleword is `[15:0]` x and `[31:16]`
y, **signed**, and `[47:32]` width and `[63:48]` height, unsigned.

| op | name | words | fields |
|---|---|---|---|
| `0x00` | NOP | 1 | |
| `0x01` | SET_DST | 2 | w0 `[63:32]` base; w1 `[15:0]` stride in bytes, `[31:16]` width, `[47:32]` height |
| `0x02` | SET_SRC | 2 | the same, for the source surface |
| `0x03` | FILL | 2 | w0 `[31:16]` colour; w1 the rectangle |
| `0x04` | COPY | 3 | w0 `[8]` KEY, `[31:16]` key colour; w1 the destination rectangle; w2 `[15:0]` source x, `[31:16]` source y (signed) |
| `0x05` | SCALE | 3 (5 with FX) | w0 `[8]` KEY (nearest only), `[9]` BILINEAR, `[31:16]` key colour, `[33]` FX; w1 the destination rectangle; w2 the source rectangle; with FX w3 `[31:0]` and `[63:32]` the first sample's origin x and y, w4 `[29:0]` and `[61:32]` the steps (*Sub-pixel scaling*) |
| `0x06` | FLIP | 1 | w0 `[8]` WAIT, `[63:33]` the new display base (bit 32 is ignored) |
| `0x07` | WAIT_VSYNC | 1 | |
| `0x08` | FENCE | 1 | w0 `[63:32]` a value |
| `0x09` | BLEND | 3 | w0 `[47:40]` alpha; w1 the destination rectangle; w2 `[15:0]` source x, `[31:16]` source y, `[47:32]` second source x, `[63:48]` second source y (all signed) (*Blending*) |
| `0x0A` | SET_SRC2 | 2 | as SET_SRC, for BLEND's second source |
| `0x10` | DEC_START | 2 | w0 `[9:8]` decoder, `[12]` LAST, `[14:13]` JPEG's scale, `[63:32]` the bitstream; w1 `[31:0]` its length (*The decoders*) |
| `0x11` | DEC_WAIT | 1 | w0 `[9:8]` decoder |
| `0x12` | YUV_BLIT | 3 (5 with FX) | w0 `[9:8]` decoder, `[10]` BILINEAR, `[11]` SLOT given, `[15:12]` slot, `[17:16]` matrix, `[33]` FX; w1 the destination rectangle; w2 the source rectangle, in the picture; with FX w3 and w4 as SCALE's |
| `0x13` | DEC_RELEASE | 1 | w0 `[9:8]` decoder, `[11]` SLOT given, `[15:12]` slot |
| others | — | 1 | the engine halts with error 1. `0x14` to `0x1F` stay reserved for the decoders |

COPY, SCALE and YUV_BLIT also take **w0 `[32]` ALPHA and `[47:40]` the
alpha**: with ALPHA set each pixel they write is blended onto the
destination's (*Blending*). A program that leaves w0 `[63:32]` zero, as
every program before 0.3 did, draws as before.

A **surface** is {base, stride, width, height}: pixel (x, y) is the
two bytes at `base + y * stride + 2 * x`, little-endian. Base and
stride are even (bit 0 is ignored); nothing else is asked of their
alignment — the engine handles any pixel phase of a doubleword. Base
bits `[31:AW]` are ignored.

Commands are carried out **one at a time, in order**: a command's last
write has been answered (`m_ready` seen) before the next command's
first request. So FENCE means "everything before me is in memory", and
a command reading what the one before wrote reads the new pixels.

**FILL** writes its colour into the rectangle, clipped to the
destination surface.

**COPY** copies the rectangle from (source x, source y) of the source
surface to the rectangle of the destination, both clipped. With KEY, a
destination pixel whose source pixel is the key colour is left as it
was (its byte lanes are not written). The result is **as if the whole
source rectangle were read before anything is written**, for any two
rectangles of one surface, overlapping in any direction — which is what
scrolling a window needs. How: each source line, or each segment of
`LB_PIX - 4` pixels of a longer one, is read whole into a row buffer
before any of it is written; and the rectangle is gone through
backwards — last line first, and in each line last segment first —
when the destination's first pixel is at a higher address than the
source's, forwards otherwise. That is `memmove`'s rule made
two-dimensional: in address order, no segment is overwritten before it
has been read. It holds for any two rectangles of the same stride (one
surface, or two surfaces sharing a stride); two overlapping surfaces of
different strides are not supported.

**SCALE** resamples the source rectangle into the destination
rectangle, of any size, nearest-neighbour or bilinear (*The
arithmetic*). Only the destination is clipped: a destination partly off
the surface shows the part of the scaled picture that is on it, not a
smaller picture. The source rectangle must lie inside the source
surface (error 3), be at most `LB_PIX - 3` pixels wide and 16 383 high
(error 2). With KEY and nearest, a destination pixel whose source
sample is the key colour is left alone; bilinear ignores KEY. A source
and a destination that overlap give an undefined result. A zero width
or height on either side does nothing.

**FLIP** sets `SCAN_BASE` to its base and COMMIT, as a program would
by the registers; with WAIT, the engine waits until that commit has
been taken at a vertical blanking. **Double buffering** is then: draw
into the back buffer, FLIP to it with WAIT, draw into the other — the
WAIT is what keeps the drawing out of the buffer still being shown.

**WAIT_VSYNC** waits for the next frame event.

**FENCE** sets `FENCE` to its value and raises PEND.CMD.

### Clipping

FILL and COPY move both corners right and down by the most either is
off the left or top of its surface, then cut the width and height to
what fits both surfaces; FILL is clipped as a copy of the destination
onto itself:

```text
ox = max(0, -dx, -sx);  oy = max(0, -dy, -sy)
dx += ox; sx += ox; w -= ox;  dy += oy; sy += oy; h -= oy
w = min(w, dst.width - dx, src.width - sx)
h = min(h, dst.height - dy, src.height - sy)
nothing if w <= 0 or h <= 0
```

SCALE clips the destination only: destination pixels (i, j) of the
unclipped rectangle are drawn for `max(0, -dx) <= i < min(dw, dst.width
- dx)`, and similarly in j, each sampled as if nothing were clipped.

### Errors

The engine halts on a command it cannot carry out: STATUS.HALTED, the
code in `STATUS[9:8]`, PEND.ERROR, `ERR_AT` the command's offset. It
writes nothing of that command or after it, and stays halted until
RESET.

| code | |
|---|---|
| 1 | an opcode not in the table |
| 2 | SCALE: the source is wider than `LB_PIX - 3` or higher than 16 383; YUV_BLIT: wider than `LB_PIX - 7`; either with ALPHA: a destination rectangle wider than `LB_PIX - 4` |
| 3 | SCALE: the source rectangle is not inside the source surface; YUV_BLIT: not inside the picture |
| 4 | a decoder command naming a decoder not built |
| 5 | DEC_WAIT: the decoder refused the stream (`DEC_ERR`) |
| 6 | YUV_BLIT, DEC_RELEASE: the slot given is not one the GPU holds |

## The arithmetic

SCALE's sampling and its bilinear weights, **as defined here and held
to exactly** by the test's reference renderer. Integers throughout; `/`
rounds down; `>>` is an arithmetic shift (towards minus infinity).

```text
step_x = (sw << 16) / dw        step_y = (sh << 16) / dh        (16.16)
u(i)   = step_x / 2 + i * step_x          for destination column i
v(j)   = step_y / 2 + j * step_y          for destination row j
```

`u(i)` is the centre of destination pixel i in source pixels, a source
pixel k covering [k, k + 1). **Nearest** takes source column `u >> 16`
(which is always below `sw`). **Bilinear** samples half a pixel less,
between the centres:

```text
p  = u - 32768
x0 = p >> 16;  fx = (p >> 8) & 255
if p < 0:          x0 = 0, x1 = 0           (left of the first centre)
elif x0 == sw - 1: x1 = x0                  (right of the last)
else:              x1 = x0 + 1
```

and the same in y with `v`, giving y0, y1, fy. Then **each channel of
RGB565 separately, at its own width** (red and blue 5 bits, green 6):

```text
c = ( c00 * (256 - fx) * (256 - fy) + c10 * fx * (256 - fy)
    + c01 * (256 - fx) * fy         + c11 * fx * fy + 32768 ) >> 16
```

with c00 at (x0, y0), c10 at (x1, y0), c01 at (x0, y1), c11 at (x1,
y1), all relative to the source rectangle. The four weights sum to
65 536, so the result never exceeds the channel's maximum, a flat area
stays exactly its colour, and the rounding is to nearest, ties up, once.
The hardware computes it as two passes — across, `c00 * (256 - fx) +
c10 * fx`, kept whole, then down with the rounding — which is the same
integer.

Choices, with their reasons:

* **8 bits of fraction**, not 16: the weights then fit 9-bit
  multipliers, and 1/256 of a 6-bit channel is far below its step.
* **Interpolation in RGB565's own widths**, not widened to 8 bits: the
  result is RGB565 anyway, and widening first then narrowing would
  round twice.
* **Clamping at the edges** (repeat the edge pixel): no colour from
  outside the source rectangle leaks in, which is what a scaler for
  video frames and windows wants.
* **The step is rounded down**: the last destination pixel's centre
  then maps inside the source, so no sample is past its edge.

## Sub-pixel scaling

**Added in interface version 4, in simulation only.** With FX (w0 `[33]`) SCALE and
YUV_BLIT take two more words and sample from **an origin and with steps
the command gives**, in 16.16, instead of an origin of 0 and the steps
the divider makes from the two rectangles: an off-screen zoom into any
part of a picture, a thumbnail from any sub-pixel position, a picture
moved by a fraction of a pixel.

```text
w3 [31:0]  u0, signed 16.16     w3 [63:32] v0, signed 16.16    the first sample's origin, from the source rectangle's corner
w4 [29:0]  step_x, 14.16        w4 [61:32] step_y, 14.16       ([31:30] and [63:62] ignored)

u(i) = u0 + step_x / 2 + i * step_x        v(j) = v0 + step_y / 2 + j * step_y
```

and the rest is *The arithmetic*, with one addition: **every sample is
clamped to the source rectangle** — nearest to columns 0 to sw - 1 (and
rows likewise), bilinear as before at the left and top and now with
`x0 >= sw - 1` (not only `==`) giving `x0 = x1 = sw - 1`. So the
source rectangle is the window FX samples within: nothing outside it is
read, whatever the origin and steps, and its rows are what the row
buffers load (so a program zooming into a small part of a picture gives
a rectangle around that part, not the whole picture, or every row load
reads the whole width). The checks are SCALE's (the rectangle inside the
surface or picture, its width, error 2 and 3). Positions must stay
within ±32 768 pixels (the 32-bit `u` and `v`); past that the result is
undefined.

**Without FX nothing changes**: `u0 = v0 = 0` and the divided steps, and
without FX the clamp never acts (nearest's sample is always inside, and
bilinear's `x0` never passes `sw - 1`). `scales_from_sub_pixel_origins_and_steps`
draws each SCALE of a set twice, without FX and with FX given its
integer form, and holds both to the same reference byte for byte (the
existing SCALE tests run unchanged).

## Blending

**Added in 0.3, in simulation only.** A program crossfades from one
picture to another with BLEND, a frame a command, and puts a picture
over another with an alpha on COPY, SCALE or YUV_BLIT.

**The arithmetic**, as defined here and held to exactly by the test's
reference renderer. The command's 8-bit alpha `a` becomes the source's
weight

```text
A = a + (a >> 7)            0 to 256: 0 -> 0, 127 -> 127, 128 -> 129, 255 -> 256
```

and each channel of RGB565, **at its own width** (red and blue 5 bits,
green 6), is

```text
c = (A * src + (256 - A) * under + 128) >> 8
```

where `under` is the destination's own pixel (COPY, SCALE, YUV_BLIT with
ALPHA) or the second source's (BLEND). So alpha 0 leaves `under` exactly
(`(256 under + 128) >> 8`), alpha 255 gives the source exactly, the
weights always sum to 256, the result never exceeds the channel's
maximum, and the rounding is to the nearest, ties up, once. *Why the
weight is stretched*: with `A = a` alpha 255 would leave a 255/256 of the
source and never reach it; with a 9-bit field 256 would need a bit the
command has room for but a program would have to know to set. The
stretch puts the one missing step at 128, where a step of 1/256 is least
visible.

**What `src` is**: COPY's source pixel; SCALE's sample, nearest or after
the bilinear filter (*The arithmetic*: the blend is applied to the
filtered RGB565 pixel, so it rounds a second time); YUV_BLIT's converted
and scaled pixel. **The key** still wins: with KEY (COPY, SCALE nearest)
a destination pixel whose source pixel is the key colour is left as it
was, blended or not.

**BLEND** mixes the source surface (SET_SRC) at (source x, source y) with
the second source (SET_SRC2) at (second x, second y) into the
destination rectangle, 1:1: `dst = (A * src + (256 - A) * src2 + 128) >>
8` a channel. It is clipped as COPY is, against all three surfaces
(`ox = max(0, -dx, -sx, -bx)`, and the width the least that fits all
three). A crossfade frame is then one pass — two reads and a write a
doubleword — rather than COPY then a blended COPY.

**Overlap.** A blended COPY is still as if every source pixel *and every
destination pixel* were read before anything is written, for any two
rectangles of one surface, by COPY's own rule (the destination row a
segment blends with is read just before the segment is written, and no
other segment writes those pixels). BLEND follows COPY's rule for its
first source; its second source may be the destination exactly — the
same surface and rectangle, which is how a program fades into a buffer
in place — or apart from it; any other overlap of the second source and
the destination is undefined. SCALE and YUV_BLIT keep their rule
(overlap undefined).

**How it runs.** A third row buffer, the *operand row*, holds the pixels
blended under: before a blended run the destination's pixels it will
write (or BLEND's second source's) are read into it, a doubleword a
request, and the run reads it a pixel a clock beside the other two;
two stages after the vertical pass mix (the products, then their sum). So a blended SCALE or YUV_BLIT
reads its destination row whole, which is why its destination may be at
most `LB_PIX - 4` pixels wide (error 2), and a blended row costs the
reads of its destination on top of the drawing: *Throughput*.

## The display

*The framebuffer scanout*: the display as it was before version 4, and still
with `SCAN_CTRL[2]` clear. The layer mode is *Display layers*, below.

**Pan and wrap.** Line 0 of a frame starts at `SCAN_BASE`; line n + 1
at line n's address plus `SCAN_STRIDE`, and if that reaches `SCAN_WHI`
while `SCAN_WHI > SCAN_WLO`, it goes back by `SCAN_WHI - SCAN_WLO`. So
the framebuffer's lines may be a ring between `SCAN_WLO` and `SCAN_WHI`
(a whole number of strides), and moving `SCAN_BASE` along it scrolls
vertically for ever without copying. Horizontal pan is `SCAN_BASE`'s
offset within the line, any even byte; a line's bytes must not cross
`SCAN_WHI` (there is no horizontal wrap).

**The flip.** `SCAN_CTRL[0]`, `SCAN_BASE`, `SCAN_STRIDE`, `SCAN_WLO`
and `SCAN_WHI` are pending registers. At every frame event — the end of
the last active line — they are taken, all at once, if COMMIT is set;
COMMIT then clears and PEND.FLIP rises. A frame is therefore always
shown with one configuration, and a change shows from the next whole
frame. A program writes the set, then COMMIT; it does not write a
pending register while COMMIT reads 1 unless it means that write to be
taken too. FLIP in the command ring does the same for the base alone.

**The fetch.** `LINES` lines of the framebuffer are held in block RAM.
Every line has an event at its first blanking pixel. The event that
ends active line e frees that line's buffer, and the fetch fills it
with line e + `LINES`, a doubleword a request, at the highest priority
on the master port. After the frame event the fetch starts again from
line 0 of the frame to come and fills all `LINES` buffers during the
vertical blanking. Line n is due at the event before it begins (the
one ending line n - 1, or for line 0 the one ending the frame's last
line); a line not wholly fetched by then counts in `UNDERRUNS`, raises
PEND.UNDERRUN, and is shown from whatever its buffer holds — the fetch
carries on, and the next lines are not affected. Due at the event, not
at the line's first pixel, is conservative by the horizontal blanking.

A line is `(pan + H_ACTIVE + 3) / 4` doublewords, pan being the pixel
phase of the base (0 to 3): 180 or 181 for the panel's 720.

### The two clocks

`clk` is the system's and `pix_clk` the panel's (62.4 MHz at the
assumed timing), from different sources; nothing is assumed about their
phase. Four things cross, and this is all of them:

| what | from → to | how it is made safe |
|---|---|---|
| the line event | `pix_clk` → `clk` | a toggle through a two-flop `cdc_sync` and an edge detector after it: one event a line, a line is hundreds of `clk` cycles |
| the line it ended, `ev_y` | `pix_clk` → `clk` | written on the same `pix_clk` edge as the toggle and held for a line; read by `clk` only in the cycle the synchronised toggle is seen to change |
| the frame's on and pan phase | `clk` → `pix_clk` | written by `clk` at the frame's restart, a request's answer at most after the frame event; read by `pix_clk` only at the event of the last blanking line, at least a line later |
| the line buffers | written on `clk`, read on `pix_clk` | dual-clock block RAM. A buffer is written only after the event that freed it and read only during its own line, which comes after the event at which it was due |

The second and third are multi-bit buses crossed with **no synchroniser
on the bus**, on the argument that they are still whenever they are
sampled — by construction and by the raster's requirements. A static
timing tool does not know that: an integrator constrains those paths as
false paths or to a `clk` period, and a crossing check should be
expected to report them. The same argument, and the same caveat, as
`frame_scanout`'s README makes for its own crossings.

What simulation shows of this and what it cannot: the tests run the two
clocks at 2500 : 3367 and at 10 000 : 16 026, so their edges drift
through every relative phase, and every pixel is right — for each
*ordering* of edges met. A simulation has no metastability and no skew
between a bus's bits.

## Display layers

**Added in interface version 4, in simulation only.** For a photo album on the panel:
pictures that scroll and zoom smoothly, a frame at a time, and crossfade
into one another, with no pixel copied per frame. In **layer mode**
(`SCAN_CTRL[2]`) the display does not scan a framebuffer: it composes
each line from **two layers**, each a window onto an RGB565 surface at
any sub-pixel position and zoom, layer 1 over layer 0 over a background
colour, each with its own alpha. Moving or zooming a picture is then a
few register writes and a COMMIT a frame; the surfaces are written once
(by YUV_BLIT from a decoded JPEG, say).

```text
   layer 1: surface, origin, steps, alpha ─┐
   layer 0: surface, origin, steps, alpha ─┼─► fetch: the source rows a line needs ─► row buffers (per layer, four rows)
   background ─────────────────────────────┘                                              │
                     composer, a pixel a clock: sample both, layer 0 over background, layer 1 over that
                                                                                          ▼
                                                   the display's line buffers (as before) ─► pixel stream
```

### The registers

All pending, like the scanout's: written at any time, **taken all at
once, with SCAN_CTRL, SCAN_BASE and the rest, at the frame event after a
COMMIT** (`SCAN_CTRL[1]`, or a FLIP). A frame is always composed with
one configuration; a pan or zoom shows from the next whole frame, and a
program that writes the set and then COMMIT, a frame at a time (waiting
for PEND.FLIP before the next), moves a picture without tearing.

| offset | name | bits |
|---|---|---|
| `0x30` | `SCAN_CTRL` | `[2]` LAYERS (pending): 1 the layer mode, 0 the framebuffer scanout as before. Reads 0 in a build with `LAYERS` 0 |
| `0x88` | `LAYER_BG` | `[15:0]` the background, RGB565: where no layer covers a pixel |
| `0xA0` + `0x20` n | `Ln_CTRL` | `[0]` ENABLE, `[1]` BILINEAR (else nearest), `[15:8]` the layer's alpha |
| `0xA4` + `0x20` n | `Ln_BASE` | `[AW-1:3]` the surface's first pixel: **doubleword aligned** |
| `0xA8` + `0x20` n | `Ln_STRIDE` | `[15:3]` bytes from a row to the next, a multiple of 8 |
| `0xAC` + `0x20` n | `Ln_SIZE` | `[14:0]` width, `[30:16]` height, in pixels (0 to 32 767) |
| `0xB0` + `0x20` n | `Ln_X` | `[31:0]` the origin's x, **signed 16.16** pixels of the surface |
| `0xB4` + `0x20` n | `Ln_Y` | `[31:0]` the origin's y, signed 16.16 |
| `0xB8` + `0x20` n | `Ln_DX` | `[16:0]` the step across an output pixel, **1.16 unsigned**: below 2 |
| `0xBC` + `0x20` n | `Ln_DY` | `[16:0]` the step down an output line, 1.16 |

n is 0 or 1; every register is written a byte lane at a time and reads
back what it holds. `STATUS[5]` says the frame being shown is in layer
mode. `SCAN_CTRL[0]` still turns the display on and off (off: `BORDER`).

**The fixed point.** Positions are 16.16: 16 bits of fraction, the same
as SCALE's, so a pan moves by 1/65 536 of a pixel and the steps of a
zoom are as fine. The origin is signed, ±32 768 pixels, so a picture can
start off any edge. The step is 1.16, **from 0 to 1.99998: zoom from
just over 0.5x up**, 8x being `0x2000` and any finer allowed. *Why below
2*: a line's two rows and the next line's then lie within four
consecutive rows, which is what lets four row buffers a layer, with the
fetch one line ahead of the composer, never overwrite a row in use; a
step of 2 or more would need more rows and more bandwidth than the
memory has anyway (*What fits*). *Why the base is aligned*: a row is
then whole doublewords; a pan by a pixel is the origin's business.

### The arithmetic

As defined here and held to exactly by the test's reference renderer
(`Layers::pixel`). For output pixel i of line j, layer n samples its
surface at

```text
u(i) = X + (DX >> 1) + i * DX        v(j) = Y + (DY >> 1) + j * DY      (16.16)
```

— the centre of the output pixel, the origin being where output pixel
0's top left corner falls, as SCALE's `u(i)` is (*The arithmetic*). The
layer **covers** the pixel where `0 <= u < width` and `0 <= v < height`
(in 16.16), and where ENABLE is set; nowhere if the width or height is
0.

**Nearest** takes surface pixel `(u >> 16, v >> 16)`. **Bilinear** is
SCALE's: `p = u - 32768`, `x0 = p >> 16`, `fx = (p >> 8) & 255`; if
`p < 0`, x0 = x1 = 0; if `x0 >= width - 1`, x0 = x1 = width - 1; else
x1 = x0 + 1; the same down; and each channel at its own width

```text
c = ( c00 (256 - fx)(256 - fy) + c10 fx (256 - fy) + c01 (256 - fx) fy + c11 fx fy + 32768 ) >> 16
```

So the edge pixels are repeated half a pixel beyond the centres of the
outermost ones, and nothing outside the surface is ever read.

**The blend**, each channel at its own width, as the blitter's
(*Blending*): with `A = a + (a >> 7)` for a layer's alpha a,

```text
under = background
if layer 0 covers the pixel:  under = (A0 * layer0 + (256 - A0) * under + 128) >> 8
if layer 1 covers the pixel:  pixel = (A1 * layer1 + (256 - A1) * under + 128) >> 8   else pixel = under
```

Alpha 255 is the layer exactly and 0 what is under it exactly. So a
crossfade is layer 1's alpha going 0 to 255 over layer 0; a fade from
the background is layer 0's.

**At 1:1, the old scanout exactly.** Layer 0 alone, alpha 255, steps
`0x10000` and a whole-pixel origin samples `(X + i, Y + j)` — and
bilinear the same, its fraction then 0 — so it shows what SCAN_BASE =
base + Y stride + 2X showed. The test compares the two frames pixel for
pixel.

### How it runs

`gpu2d_lay` and its two `gpu2d_layer`s, in `clk`, started over at each
frame's restart; the timing generator, the line buffers and the pixel
side are the scanout's, unchanged.

* **Per frame**, each layer works out once the columns any line will
  read: from `floor(u(0) - 1/2)` to `floor(u(H-1) - 1/2) + 1`, clamped
  to the surface, in whole doublewords. Every row it fetches is those
  doublewords — 181 at 1:1 on the panel, 91 at 2x, 361 at 0.5x.
* **The fetch** takes lines in order. For line f it works out each
  layer's rows (the top one, and for bilinear the bottom one unless
  clamped), and reads each one its row buffers do not already hold, a
  doubleword a request on the display's client port (first in the
  arbiter, as before). Row r lives in slot r mod 4 — row buffer r mod 2,
  half (r / 2) mod 2 — so a line's two rows are read in one clock, and
  a row is fetched once however many lines use it: once a line at 1:1,
  once every other line at 2x, twice a line at 0.5x bilinear. **It runs
  at most one line ahead of the composer**, never more: with steps
  below 2 that keeps every slot it writes off the rows the composer is
  reading.
* **The composer** makes line n once its rows are in and its line
  buffer is free (the scanout's rule: `LINES` lines ahead of the
  raster): both layers sampled side by side, a pixel a clock, six
  stages of sampling, six of blending (each blend's difference, its
  product, its sum) and one of packing, four pixels a doubleword into
  line buffer n mod `LINES`. A line takes `H_ACTIVE` + 16 clocks
  whatever the memory does (two to start it, one a pixel, fourteen to
  drain; *counted from the RTL, not measured*), 736 of the 1282 a line
  period has at the panel's timing; so `clk` must make `H_ACTIVE` + 16
  clocks within a line period. *It was `H_ACTIVE` + 10, with five
  stages of sampling and two of blending, until the stages were split
  for timing (*Routed timing*).*
* **The deadline** is the scanout's: line n must be composed by the
  event before it begins, else it counts in `UNDERRUNS` and shows from
  whatever its buffer holds. The fetch is "scheduled ahead of the
  raster" by those `LINES` lines of buffer.

Row buffers: per layer two block RAMs of 2 × 2 048 pixels (even and odd
banks of each), a power of two at least `2 H_ACTIVE + 4` pixels a row;
eight `RAMB36E1` for the two layers at the panel's size (*Resources*).

### What fits

`layers_margin_measured` (ignored; a minute, two at a time) runs the
display in layer mode at the panel's line — 720 of 800 pixels at 62.4
MHz, `clk` at 100 MHz, 1 282 clocks a line, four lines buffered, 24
lines standing for the 1 280 — with the blitter filling, scaling and
copying flat out beside it and the other master taking a tenth of the
memory, against the SDRAM model of *The display's margin* at 100 MHz and
of *Throughput, measured* at 166.7 MHz. Each layer is bilinear, on its
own surface, from origin (1.25, 0.5), layer 1 at alpha 128; "0.5x" is a
step of `0x1FFFF`, the smallest zoom there is. Three frames each,
measured on 10 December 2026:

| memory | layers | zoom | lines due | late | least slack (clocks) | a line's fetch, mean / but for a frame's first line / most (of 1 282) | doublewords: display / engine |
|---|---|---|---|---|---|---|---|
| 100 MHz | 1 | 1x | 49 | **0** | 2 515 | 965 / 916 / 1 870 | 13 635 / 8 184 |
| 100 MHz | 1 | 2x | 49 | **0** | 3 109 | 267 / 227 / 979 | 3 549 / 18 439 |
| 100 MHz | 1 | 0.5x | 49 | **46** | — | 3 587 / 3 595 / 3 814 | 21 807 / 63 |
| 100 MHz | 2 | 1x | 49 | **44** | — | 1 966 / 1 824 / 3 776 | 21 462 / 123 |
| 100 MHz | 2 | 2x | 49 | **0** | 2 490 | 524 / 448 / 1 895 | 7 098 / 14 689 |
| 100 MHz | 2 | 0.5x | 49 | **49** | — | 7 194 / 7 182 / 7 286 | 21 799 / 61 |
| 166.7 MHz | 1 | 1x | 49 | **0** | 3 109 | 641 / 607 / 1 267 | 13 575 / 15 352 |
| 166.7 MHz | 1 | 2x | 49 | **0** | 3 109 | 181 / 152 / 670 | 3 549 / 24 027 |
| 166.7 MHz | 1 | 0.5x | 49 | **44** | — | 2 387 / 2 387 / 2 638 | 32 828 / 92 |
| 166.7 MHz | 2 | 1x | 49 | **0**, narrowly | 1 855 | 1 293 / **1 224** / 2 530 | 27 245 / 4 982 |
| 166.7 MHz | 2 | 2x | 49 | **0** | 3 061 | 360 / 306 / 1 324 | 7 098 / 21 284 |
| 166.7 MHz | 2 | 0.5x | 49 | **49** | — | 4 762 / 4 783 / 4 955 | 32 920 / 95 |

*Measured again the same day after the stages of *Routed timing*
(`b07f8918`; a line composed in `H_ACTIVE` + 16 clocks, from + 10); the
table above is that run. Against the first measurement every figure is
within a few clocks — the least slack 2 to 7 clocks less in five rows
and 13 and 19 more in two (3 096 and 2 471 before), the engine's
doublewords at most 66 fewer (15 418 before) — and no line's late or on
time changed.*

*A line's fetch* is the layers' fetch's time from starting a line to its
last row read, waits for the memory included; a frame's first line reads
two rows a layer, every other line at 1x one, at 2x one every other line,
at 0.5x two. A late line is shown from whatever its buffer held; the run
counts its wrong pixels and does not stop.

**What fits.**

* **One layer at 1x or zoomed in fits at both memory clocks**, with more
  than two line periods to spare: at 1:1 it is the old scanout's traffic
  (181 doublewords a line; the scanout's mean fetch was 899 clocks, the
  layer's 916 but for the first line), and zoomed in it reads a row
  every 1/zoom lines and a narrower one — at 2x a quarter of 1:1's
  doublewords, so the blitter gets more than twice what it got beside
  the scanout.
* **Two layers at 1x do not fit at 100 MHz**: 362 doublewords a line at
  four clocks each is 1 448 clocks of a 1 282-clock line before the
  other master or a refresh; the fetch took 1 824 a line, and 44 of 49
  lines were late. **At 166.7 MHz they fit, narrowly**: no line late and
  1 855 clocks of slack at least in these 24-line frames, but a line's
  fetch takes 1 224 of its 1 282 clocks in the steady state — 95 %, 58
  clocks a line to spare — and the blitter is held to 4 982 doublewords
  in three frames, a third of what it got beside one layer. *Arithmetic,
  not measured over 1 280 lines*: at 58 clocks a line the deficit never
  accumulates, but the margin is inside what the SDRAM model can be
  wrong by, and a CPU taking more than a tenth would break it.
* **Two layers both zoomed in 2x fit at both clocks** with the slack of
  one layer (2 490 and 3 061 clocks at least).
* **0.5x does not fit anywhere**, one layer or two: a line then reads
  two rows of 361 doublewords a layer (bilinear at a step near 2), four
  times 1:1's traffic. Nearest would read one row a line, half that, and
  still more than 1:1 (*not measured*).

So for the album: **one layer zoomed or panned at any zoom from 1x up,
and a crossfade between two layers when both are zoomed in or the
memory runs at 166.7 MHz**. A crossfade between two 1:1 pictures at
100 MHz is better made the 0.3 way, with BLEND into a framebuffer
(*Throughput, measured*: 9.1 frames a second at full screen), or between
pictures zoomed in a little, or by fading through the background (layer
0's alpha, one layer at a time). A zoom out below 1x is better made off
the display: decode the JPEG at a reduced scale (*The decoders*), or
SCALE with FX into a surface once, and show that at 1x or more.

## Memory

**One master port, one request at a time.** Inside, `gpu2d_arb` takes
the lowest-numbered client asking when the port is free, copies its
request into the port's registers and holds it to `m_ready`: client 0
is the display's fetch, clients 1 to 3 the decoders (JPEG, MPEG-2,
H.264; a client not built never asks), client 4 the engine. A decoder's
traffic is bounded by its own 16-bit ports and its pace, so it is put
ahead of the engine: a blit waits, a decoder writing a picture does
not. A request is never changed
or withdrawn before its answer, whatever the clients do (a reset
included). The registered hand-over costs a clock: a transfer is at
least two.

The display asks only while a line buffer is free: in step with the
raster that is one line's fetch a line period, and the engine gets
every clock the display leaves; a display that has fallen behind asks
all the time and holds the engine and the decoders off until it
catches up (*The display's margin* measures both). All are reads of
whole doublewords and writes under their lanes, aligned.

**What the SoC must give the port** (*Integration*): priority over the
CPU or a bounded wait, and a bridge to the SDRAM that keeps sequential
doublewords flowing — the port asks for one at a time, and a controller
that paid a CAS latency on each would not keep up with the display.

### The display's margin, measured

`scanout_margin_under_sdram_bandwidth` and the ignored
`scanout_margin_measured_longer` run the panel's line — 720 active
pixels of 800 at 62.4 MHz, `clk` at 100 MHz, so **1282 clocks a line**
— with the engine filling, scaling bilinearly (360 x 12 to 720 x 24)
and copying flat out in other surfaces, against a memory **shaped like
the board's SDRAM** (the test's `Pace::Sdram`; *a model of bandwidth,
not `sdram_burst`*):

* a doubleword is 4 clocks of 16-bit data; the next doubleword of a
  sequential run, same direction, is ready 4 clocks after the one
  before (a bridge that reads ahead and posts writes);
* any other read 4 + 5 clocks (CAS latency 3, controller 2), write
  4 + 1; a row not open 4 more (tRP + tRCD); rows of 1 KiB in four
  banks as `sdram_burst` lays them;
* a refresh of 8 clocks every 780, closing every row;
* another master (the CPU) holding the memory for a stated share of
  all clocks, in 10-clock accesses at random, each breaking the run.

24 active lines stand for the 1280: the margin is a property of a
line, and a whole 1280-line frame would cost a million pixel clocks of
simulation for nothing more. Measured on 10 December 2026:

| lines buffered | other master | lines due | late | slack, least / mean (clocks) | a line's fetch, mean / most (of 1282) | engine doublewords in 215 870 clocks |
|---|---|---|---|---|---|---|
| 4 | 10 % | 121 | **0** | 2 743 / 3 264 | 899 / 1 101 | 17 648 |
| 2 | 10 % | 121 | **0** | 197 / 747 | 898 / 1 083 | 17 638 |
| 4 | 25 % | 121 | **0** | 2 337 / 2 868 | 1 202 / 1 507 | 6 877 |
| 2 | 25 % | 121 | 32, and **no pixel wrong** | — / 433 | 1 199 / 1 503 | 6 898 |
| 4 | 40 % | 121 | 80; 62 619 pixels wrong | — | 1 741 / 2 182 | 127 |
| 2 | 40 % | 121 | 110; 96 707 pixels wrong | — | 1 740 / 2 222 | 2 309 |

Six frames each, from the first frame-start after the display came on
(`scanout_margin_measured_longer`, ignored: 13 s here, two at a time);
the 10 % rows are also run for two frames on every run of the tests, and
must have none late. *These are the engine before 0.3. With FILL now a
doubleword a write and the YUV loader overlapped, the two-frame runs of
the tests give least / mean slack 2 743 / 3 289 at four lines and
193 / 860 at two (197 / 857 before): the engine takes a little more of
the memory, and none is late. The six-frame rows were not re-run.*

So: **the default, four lines, holds with another master taking up to
a quarter of the memory, with more than 1.8 line periods to spare**;
two lines hold at a tenth, with 197 clocks to spare at worst, and at a
quarter miss the deadline — though the 32 late lines still finished
before their first pixel was read: the deadline is the event before the
line, conservative by the 80 pixels (128 clocks) of horizontal
blanking. At 40 % nothing holds: a line then takes 1 740 clocks on
average to fetch, more than the 1 282 there are, and the display, behind
and asking all the time, holds the engine off almost completely (127
doublewords in six frames). That is the arbiter doing what it is for —
the display first — and it says the SoC must keep the CPU's share of
the memory well under 40 % while the display runs at 100 MHz.

The engine's figures are what it got while the display ran: 17 648
doublewords in 2.16 ms is **65 MB/s of drawing** beside the display's
113 MB/s and the CPU's tenth.

*Slack* is the clocks between a line's last word and the event it was
due at; *ahead* the lines wholly fetched beyond the one due, at that
moment. The display alone takes 181 doublewords a line — **at 4 clocks
each, 724 of the 1282, 56 % of the memory's time at 100 MHz: 113 MB/s**
of the part's 200. *This read "86 MB/s" until 10 December 2026, twice; it
was a slip of the arithmetic — 181 doublewords of 8 bytes every 12.82 µs
is 113 MB/s, which is also 56 % of 200 — and is corrected here.* What is left goes to the engine and the CPU.

What these figures are not: the SDRAM model is this file's reading of
the part and of a bridge that does not exist yet; the real controller
(`sdram_burst`) measured 98.5 % of the bus for one client's sequential
16-word bursts (its README), and nothing here has been run against it.
The figures for 1280 lines are the 24-line figures, not a measurement of
a whole frame.

**With the decoders running.** `scanout_margin_with_the_decoders_running`
repeats the four-line, tenth-share run with JPEG and MPEG-2 built and
MPEG-2 (`ipb_64x48`, again and again) decoding beside the drawing, each
picture waited for, blitted bilinearly to 96 x 72 into the engine's
surface and given back. Measured on 10 December 2026, two frames on
every run of the tests and six in the ignored
`scanout_margin_with_the_decoders_measured_longer`:

| lines buffered | other master | frames | lines due | late | slack, least / mean | a line's fetch, mean / most | doublewords: display / decoders / engine |
|---|---|---|---|---|---|---|---|
| 4 | 10 % | 2 | 25 | **0** | 2 743 / 3 290 | 905 / 1 101 | 8 640 / 1 482 / 746 |
| 4 | 10 % | 6 | 121 | **0** | 2 743 / 3 260 | 902 / 1 101 | 25 920 / 4 551 / 1 635 |
| 2 | 10 % | 6 | 121 | **0** | 197 / 744 | 901 / 1 083 | 25 920 / 4 561 / 1 644 |
| 4 | 25 % | 6 | 121 | **0** | 2 333 / 2 863 | 1 206 / 1 511 | 25 920 / 1 943 / 858 |
| 2 | 25 % | 6 | 121 | 37, and **no pixel wrong** | — / 429 | 1 203 / 1 499 | 25 920 / 1 950 / 858 |

**Again on 12 December 2026, after the bridge's reads were changed**
(*MPEG-2 through the bridge, measured*), the same runs:

| lines buffered | other master | frames | lines due | late | slack, least / mean | a line's fetch, mean / most | doublewords: display / decoders / engine |
|---|---|---|---|---|---|---|---|
| 4 | 10 % | 2 | 25 | **0** | 2 731 / 3 287 | 906 / 1 113 | 8 640 / 1 771 / 632 |
| 4 | 10 % | 6 | 121 | **0** | 2 731 / 3 261 | 902 / 1 113 | 25 920 / 6 033 / 1 910 |
| 2 | 10 % | 6 | 121 | **0** | 205 / 744 | 901 / 1 075 | 25 920 / 6 036 / 1 911 |
| 4 | 25 % | 6 | 121 | **0** | 2 333 / 2 862 | 1 205 / 1 511 | 25 920 / 2 383 / 794 |
| 2 | 25 % | 6 | 121 | 32, and **no pixel wrong** | — / 432 | 1 200 / 1 499 | 25 920 / 2 420 / 794 |

The decoders moved a third more in the same time (6 033 doublewords in
six frames at a tenth, from 4 551) and the engine, waiting on them,
more too; the display held as it did, its least slack within 12 clocks
of before and the same configurations holding or missing (32 lines late
at two lines and a quarter, from 37, still none wrong).

The display's figures are the drawing-only runs' within a few clocks
(least slack 2 743 and 197 at a tenth, the same): the decoders sit
behind the display in the arbiter and take what it leaves, as the
engine does, and the same configurations hold or miss. The decoders and
the engine together moved far less here than the engine alone did in
the drawing-only runs (17 648 doublewords in six frames at a tenth),
and that is the program, not the arbiter: the ring puts every drawing
command behind a DEC_WAIT, so the engine sits idle while MPEG-2 decodes
the next picture, and the decoder's own pace — one request at a time
through its bridge, each read paying the SDRAM model's latency — sets
it: 4 551 doublewords in 2.16 ms, 17 MB/s (6 033, 22 MB/s, after the
change). *A reading of the figures;
the decoder's pace against this memory was not measured apart* — until
*MPEG-2 through the bridge, measured*, which measured it, found the
bridge's reads the largest loss, and changed them. What
the decoders took is small also because the pictures are 64 x 48; *How
YUV_BLIT runs* and *Throughput, measured* have full size.

### Throughput, measured

`full_size_frames_measured` (ignored; about half an hour, two at a time, and an hour on a loaded machine)
runs each command over a **whole 720 x 1280 frame** with the display
running the panel's whole raster (800 x 1300 at 62.4 MHz beside a 100
MHz `clk`, four lines buffered, showing another framebuffer), the memory
the SDRAM model above with the other master at a tenth, and every byte
compared with the reference afterwards. It counts clocks from the tail's
write to the FENCE after the command. The pictures YUV_BLIT reads come
from a stand-in for `jpeg_dec` that offers a 720 x 1280 4:2:0 picture
planted in a 720 x 1280 frame layout (23 x 40 tiles): the GPU's bridge,
slot table and loader are the real ones, and no full-size picture has
to be decoded in simulation.

Two memory clocks, the GPU's at 100 MHz in both:

* **100 MHz**, the model as above;
* **166.7 MHz** (the W9825G6KH's -6 grade, *quoted*): the same figures
  counted in the memory's clocks — a doubleword 2.4 of the GPU's clocks,
  a fresh read 7.2 more — behind a bridge between the two clocks that
  costs **4 GPU clocks** (two each way, *assumed*) on every access that
  does not continue a run. A run continues if the next request comes
  within four clocks of the memory or of the GPU, whichever is longer,
  and its next doubleword is ready four memory clocks after the last
  was (the bridge one ahead of the port). *As first written the window
  was four memory clocks only, and FILL measured slower at 166.7 MHz
  than at 100 (4 798 551 clocks against 3 524 044): its writes, every
  four GPU clocks, all missed a window of 2.4. A bridge on the GPU's side
  of the crossing would not drop a burst over that, so the model was
  changed and every 166.7 MHz figure here is on the changed model.*

Clocks for one frame; a frame period at 30 a second is **3 333 333**
clocks of 100 MHz. *Before* is the engine before this round (its source
put back for the run), *overlapped* the loader overlapped and blending
added (`226e0d36`), *now* this commit: 4:2:0's chroma row kept, FILL a
doubleword a write, and the three constants of *Routed timing*
registered (which moves no clock). Measured on 10 December 2026:

| memory | command | before | overlapped | now | a second, now | display while it ran: late of lines due, least slack (clocks) |
|---|---|---|---|---|---|---|
| 100 MHz | FILL, 720 x 1280 | 3 524 044 | 3 524 040 | **3 456 185** | **28.9** | 0 of 2636, least slack 2 744 |
| 100 MHz | COPY, 720 x 1280, another surface | 7 297 655 | 7 297 655 | **7 302 572** | **13.7** | 0 of 5616, least slack 2 732 |
| 100 MHz | YUV_BLIT 4:2:0, 720 x 1280 at 1:1 | 18 292 578 | 10 609 101 | **8 873 377** | **11.3** | 0 of 6821, least slack 2 712 |
| 100 MHz | YUV_BLIT 4:2:0, 360 x 640 to 720 x 1280, bilinear | 7 338 826 | 5 346 154 | **4 952 869** | **20.2** | 0 of 3804, least slack 2 737 |
| 100 MHz | YUV_BLIT 1:1 with alpha 100 | — | 14 321 105 | **12 527 071** | **8.0** | 0 of 9610, least slack 2 719 |
| 100 MHz | BLEND, 720 x 1280 (a crossfade frame) | — | 10 961 741 | **11 023 118** | **9.1** | 0 of 8478, least slack 2 755 |
| 166.7 MHz | FILL, 720 x 1280 | 2 100 710 | 2 100 706 | **1 358 606** | **73.6** | 0 of 1040, least slack 3 050 |
| 166.7 MHz | COPY, 720 x 1280, another surface | 3 516 560 | 3 516 560 | **3 521 770** | **28.4** | 0 of 2707, least slack 3 015 |
| 166.7 MHz | YUV_BLIT 4:2:0, 720 x 1280 at 1:1 | 10 778 511 | 5 659 741 | **4 844 844** | **20.6** | 0 of 3719, least slack 3 045 |
| 166.7 MHz | YUV_BLIT 4:2:0, 360 x 640 to 720 x 1280, bilinear | 4 306 568 | 3 025 210 | **2 820 717** | **35.5** | 0 of 2160, least slack 3 054 |
| 166.7 MHz | YUV_BLIT 1:1 with alpha 100 | — | 7 073 206 | **6 253 707** | **16.0** | 0 of 4798, least slack 3 035 |
| 166.7 MHz | BLEND, 720 x 1280 (a crossfade frame) | — | 4 939 873 | **4 945 102** | **20.2** | 0 of 3797, least slack 3 064 |

**Measured again after the stages of *Routed timing***, the same test
on the same day: *version 4* is the GPU as it was before them
(`29eb0682`: the layers, FX and `S_T3A` in, which the table above
predates), *now* with them (`b07f8918`). Every byte of each command
compared with the reference in both runs; the engine's doublewords are
the same in both, command for command:

| memory | command | version 4 | now | the stages' cost | a second, now | display while it ran: late of lines due, least slack (clocks) |
|---|---|---|---|---|---|---|
| 100 MHz | FILL, 720 x 1280 | 3 456 185 | **3 456 185** | +0 | **28.9** | 0 of 2 636, least slack 2 744 |
| 100 MHz | COPY, 720 x 1280, another surface | 7 302 572 | **7 315 373** | +12 801 | **13.7** | 0 of 5 626, least slack 2 732 |
| 100 MHz | YUV_BLIT 4:2:0, 720 x 1280 at 1:1 | 8 879 677 | **8 888 758** | +9 081 | **11.3** | 0 of 6 833, least slack 2 722 |
| 100 MHz | YUV_BLIT 4:2:0, 360 x 640 to 720 x 1280, bilinear | 4 951 465 | **4 969 490** | +18 025 | **20.1** | 0 of 3 816, least slack 2 741 |
| 100 MHz | YUV_BLIT 1:1 with alpha 100 | 12 527 101 | **12 544 837** | +17 736 | **8.0** | 0 of 9 625, least slack 2 723 |
| 100 MHz | BLEND, 720 x 1280 (a crossfade frame) | 11 018 192 | **11 036 187** | +17 995 | **9.1** | 0 of 8 488, least slack 2 755 |
| 166.7 MHz | FILL, 720 x 1280 | 1 358 606 | **1 358 606** | +0 | **73.6** | 0 of 1 040, least slack 3 050 |
| 166.7 MHz | COPY, 720 x 1280, another surface | 3 521 770 | **3 529 370** | +7 600 | **28.3** | 0 of 2 713, least slack 3 013 |
| 166.7 MHz | YUV_BLIT 4:2:0, 720 x 1280 at 1:1 | 4 848 942 | **4 857 821** | +8 879 | **20.6** | 0 of 3 729, least slack 3 047 |
| 166.7 MHz | YUV_BLIT 4:2:0, 360 x 640 to 720 x 1280, bilinear | 2 824 440 | **2 831 886** | +7 446 | **35.3** | 0 of 2 169, least slack 3 059 |
| 166.7 MHz | YUV_BLIT 1:1 with alpha 100 | 6 254 905 | **6 263 457** | +8 552 | **16.0** | 0 of 4 805, least slack 3 035 |
| 166.7 MHz | BLEND, 720 x 1280 (a crossfade frame) | 4 947 525 | **4 953 870** | +6 345 | **20.2** | 0 of 3 804, least slack 3 064 |

So **the registers cost 0.1 % to 0.4 %** of a frame's clocks: at most
18 025 clocks (bilinear YUV_BLIT at 100 MHz, 0.36 %), and none
measurable for FILL, which does not use the pipeline (its one clock a
command, `S_C3B`, did not show). That is more than the clocks the RTL
adds — three a run and one a destination row for SCALE's sample,
5 120 for 1 280 rows of YUV_BLIT. *Why, by reading and not measured
apart:* a later run moves every later request against the display's
and the other master's, and a request that misses a burst window waits
for the next. Rounded to a frame a
second, YUV_BLIT 1:1 is unchanged (11.3 and 20.6), bilinear YUV_BLIT
20.1 and 35.3 (from 20.2 and 35.4), COPY at 166.7 MHz 28.3 (from 28.4).
The figures below are the new ones.

**What fits.** Every run had **no display line late** — the display's
least slack while the engine ran flat out was 2 712 clocks or more at
100 MHz and 3 013 or more at 166.7 MHz, more than two line periods,
because the arbiter puts the display first; the engine takes what is
left. Against a 30-a-second period of 3 333 333 clocks:

* **720 x 1280 video at 1:1 does not fit at either memory clock**: 8.89 M
  clocks a frame at 100 MHz (11.3 a second) and **4.86 M at 166.7 MHz
  (20.6 a second)**. It was 18.29 M and 10.78 M before this round: the
  loader's overlap and the kept chroma row halved it.
* **Video at 360 x 640 scaled to the panel, bilinear, fits at 166.7 MHz**:
  2.83 M clocks, 35.3 a second, with the display at 60. At 100 MHz it is
  4.97 M, 20.1 a second.
* **A full-screen crossfade (BLEND)** is 11.04 M clocks at 100 MHz (9.1
  frames a second) and **4.95 M at 166.7 MHz (20.2 a second)**: three
  doublewords of traffic a doubleword of picture. A blended YUV_BLIT at
  1:1 is 12.54 M and 6.26 M.
* FILL is 3.46 M and **1.36 M**; COPY 7.32 M and 3.53 M. The round of
  the first table left COPY unchanged (its reads already ran at the
  arbiter's rate; its run is a pixel a clock).

**Why not 1:1 at 30.** *Arithmetic, from the figures above, not
measured apart.* At 100 MHz the memory cannot carry it at all: the
display alone is 56 % of its time, and a 4:2:0 frame's blit is 230 400
doublewords written and 172 800 read (luma once, chroma once with the
row kept) — at 30 a second 12.1 M doublewords a second, 48 % of the
memory's 25 M. Together that is over 100 % before the decoder writes a
sample. At 166.7 MHz the memory has room (the display 33 %, the blit
29 %) but the engine does not use it: a row's load and the run that
writes the row before it take turns (*Not done*), and every clock the
display spends on the port the engine waits, its loads and writes
included. *Engine doublewords*, from the run's own counts: 403 204 for
the 1:1 blit (230 400 written, 172 804 read), 691 204 for BLEND.

**What these figures leave out.** The decoder's own traffic: the
stand-in decodes nothing, while MPEG-2 or H.264 at 720 x 1280 and 30 a
second writes 5.2 M doublewords a second of picture and reads one or two
references besides — another 12 % to 36 % of the memory at 166.7 MHz,
by the same arithmetic. So even the scaled case leaves little for the
decoder at 166.7 MHz, and *a decoder and the display beside a full-size
blit* is the measurement this table does not make. The model is this
file's reading of the part and of a bridge that does not exist; the CDC
cost and the window are assumptions.


### MPEG-2 through the bridge, measured

`mpeg2_pace_measured` (ignored; two and a half minutes in a release
build, two at a time) decodes three of `mpeg2_dec`'s streams through the
GPU — `ip_64x48` (8 pictures, I and P), `ipb_64x48` (10, two B pictures
between anchors) and `pan_64x48` (8, a panning window: long vectors) —
the program DEC_START and then, for each picture, DEC_WAIT and
DEC_RELEASE, so that nothing else uses the memory but what the row says;
every picture is held against ffmpeg's decode. Four memories:

* **at once**: every request answered in the clock it is seen — the
  bridge's and the arbiter's own pace;
* **SDRAM**: the model of *The display's margin*, nothing else asking,
  the display off;
* **shared, 100 MHz**: the same beside the panel's display (720-pixel
  lines at 62.4 MHz, four lines buffered) and the other master at a
  tenth;
* **shared, 166.7 MHz**: the same at *Throughput, measured*'s faster
  memory clock.

It counts `clk` from DEC_START handing MPEG-2 its stream to the clock
the last picture is taken, the stream's start included, as
`mpeg2_dec_cycles_a_macroblock` counts the decoder alone. Each picture
is 12 macroblocks. **The budget** is Main Level at 25 pictures a second,
720 x 576, 1 620 macroblocks a picture: **2 469 clocks a macroblock at
100 MHz**. Measured on 12 December 2026, before and after the change
below; clocks a macroblock, ip / ipb / pan, and the share of the
budget:

| memory | before | share | **after** | **share** | a picture, after |
|---|---|---|---|---|---|
| none: `mpeg2_dec` alone, its test's memory (`mpeg2_dec_cycles_a_macroblock`) | 894 / 1 004 / 913 | 36 / 41 / 37 % | 894 / 1 004 / 913 | 36 / 41 / 37 % | 10 738 / 12 057 / 10 968 |
| at once | 1 066 / 1 305 / 1 113 | 43 / 53 / 45 % | **900 / 1 004 / 932** | **36 / 41 / 38 %** | 10 808 / 12 054 / 11 190 |
| SDRAM | 1 540 / 2 015 / 1 658 | 62 / 82 / 67 % | **1 236 / 1 455 / 1 338** | **50 / 59 / 54 %** | 14 841 / 17 471 / 16 059 |
| shared, 100 MHz | 4 032 / 5 318 / 4 400 | 163 / 215 / 178 % | **3 273 / 3 878 / 3 550** | **133 / 157 / 144 %** | 39 286 / 46 543 / 42 608 |
| shared, 166.7 MHz | 2 920 / 3 837 / 3 158 | 118 / 155 / 128 % | **2 361 / 2 827 / 2 546** | **96 / 114 / 103 %** | 28 334 / 33 935 / 30 560 |

**Where the clocks went** (the probe's counts for `ipb_64x48`, 120
macroblocks; *before → after*):

| | SDRAM | shared, 100 MHz |
|---|---|---|
| reads: a run continued / a fresh access / a row opened | 99 / 7 663 / 1 111 → **2 730 / 5 111 / 1 032** | 86 / 6 955 / 1 832 → 2 560 / 4 876 / 1 437 |
| writes: the same | 0 / 5 147 / 613 → 0 / 5 154 / 606 | 0 / 4 810 / 950 → 0 / 4 809 / 951 |
| clocks the bridge asked / had the master port | 131 182 / 116 478 → 114 879 / 100 171 | 532 096 / 140 743 → 409 455 / 119 720 |
| the bridge's sequencer reading / writing / fetching the stream | 126 089 / 37 521 / 9 900 → **68 136** / 37 461 / 9 964 | 361 612 / 182 627 / 30 185 → 181 421 / 189 480 / 39 220 |
| `mpeg2_mc` busy | 140 574 → 73 446 | 387 427 → 191 928 |

Which of the four suspects it was:

* **Waits between motion compensation's reads: the largest, and
  fixed.** The decoder reads a reference 74 doublewords a macroblock
  (8 873 requests, ipb), each row of a prediction a burst of up to nine
  words. The bridge asked for a burst's next doubleword only once three
  words of the one before had gone to the decoder, four or five clocks
  after its answer, and the SDRAM model keeps a run going only for a
  request within four clocks of the last transfer: so 99 of 8 873 reads
  continued a run, and every other paid a fresh access, 9 clocks or 13
  with a row to open, where a run's next doubleword is 4. And a burst's
  command was taken only once the bridge was idle again, a few clocks a
  burst more. The sequencer spent 14.2 clocks a doubleword read; now
  7.7. *Arithmetic from the counts.*
* **Burst length**: not a loss of the bridge's. A prediction's row is
  at most nine words, and the next row is 16 words on in `frame_addr`'s
  layout, so a row is one burst (two where it crosses a tile) whatever
  the bridge does; what the bridge controlled was whether a burst's
  doublewords reached the memory as one run. Reading a prediction's
  rows as one run through the words between them would be about as
  costly as now (four doublewords a row at 4 clocks, against a fresh
  access and the rest of the row at 4: *arithmetic*), so it was not
  tried.
* **Bank or row misses**: 1 111 reads and 613 writes of 14 633 opened a
  row in the SDRAM run, at 4 clocks each about 7 000 of 242 000 clocks:
  3 %. The current picture's rows and the references' are in the same
  banks; a layout that kept them apart is `frame_addr`'s, not this
  package's.
* **Arbitration**: in the shared runs the decoder waits for the
  display, 391 000 of 638 000 clocks before and 290 000 of 465 000 after;
  but that is the display's share of the memory, not time lost: at 100
  MHz the display holds 56 % of it and the other master a tenth, and
  any other order between the display and the decoder breaks the
  display's runs and costs more memory in all. *A reading of the
  figures.* At 100 MHz the decoder needs about 1 000 clocks of the port
  a macroblock (119 720 over 120): with a third of the memory left to
  it that is some 2 900 clocks a macroblock at the very least, above the
  budget, *arithmetic*. So **beside the panel's display, Main Level
  does not fit at 100 MHz memory** (133 to 157 % of real time), and at
  166.7 MHz fits I and P pictures (96 % on `ip_64x48`, 103 % with the
  pan's long vectors) but not B pictures (114 %). *With the writes posted
  since (Writes, posted): 103 to 130 % at 100 MHz, and 76 to 94 % at
  166.7 MHz, B pictures included.*

**The change** (`gpu2d_dec`, port 1): a second doubleword's buffer
beside the one being handed over, so the next doubleword is asked for
as the one before is answered and a burst reaches the memory as a run
(2 730 reads continued a run, from 99); and a read command taken while a
burst is out, its first doubleword asked for as the last doubleword of
the one before is answered. The words reach the decoder in the same
order at a word a clock; reads and writes keep their order (a read
command is still taken only when no collected write waits). With a
memory that answers at once the GPU now decodes at the decoder's own
count, 1 004 clocks a macroblock on ipb (900 and 932 on the others,
against 894 and 913: the bridge's DMA and the arbiter's clock).
JPEG and H.264 go through the same bridge; their tests here pass
unchanged (H.264's ignored one included), and their pace was not
measured. *It has been since, and the bridge's writes changed: Writes,
posted; JPEG and H.264 through the bridge, measured.*

**Tried, measured, not taken: a macroblock's rows as its prediction's
rows are written.** `mpeg2_dec` starts a macroblock's rows only once
`mpeg2_mc` has fetched the whole prediction. Gating each row on the
prediction's row it reads instead (`mpeg2_mc` saying how far it has
written) was built and held bit for bit with the decoder's model on
every stream, two deliberate faults of it caught; it took the decoder
alone from 894 / 1 004 / 913 cycles a macroblock to 818 / 876 / 836.
Through the GPU it moved little: 843 / 916 / 873 at once, 1 209 /
1 446 / 1 288 with the SDRAM, 3 242 / 3 881 / 3 442 and 2 315 / 2 795 /
2 503 shared — 0 to 4 %, because the prediction's reads then wait
behind the rows' writes in the one sequencer. Not committed: a change
to the reconstruction's path for that, in the decoder whose paths are
this build's latest, did not pay.

What these figures are not: the streams are 64 x 48, so a picture's
macroblocks are few and the stream's start is in the count, as it is
in `mpeg2_dec`'s; the memory is this file's model, not `sdram_burst`;
and the probe counts clocks, never time.

### Writes, posted; JPEG and H.264 through the bridge, measured

`jpeg_pace_measured` and `h264_pace_measured` (ignored, as
`mpeg2_pace_measured`; minutes in a release build, two at a time) run
the other two decoders the same way: the stream alone through the GPU, DEC_START, then DEC_WAIT and DEC_RELEASE for each picture,
every picture held against ffmpeg's (JPEG within 2, H.264 by md5).
JPEG decodes the corpus's two photographs, `ff420_128x96_photo` (48
MCUs of 16 x 16) and `ff420_192x256_portrait` (192), at a 6 x 8 tile
layout; H.264, in the Constrained Baseline build at 3 x 2 tiles,
`p_64x48_parts` (6 pictures, every partition), `p_64x48_ref4` (10, four
references) and `p_80x48_pan` (6, a panning window). The three tests
share the run and the probe (`pace_run`), which now also counts the
clocks a decoder held a write or a read command its bridge did not
take. *Budgets, arithmetic:* H.264 at 1280 x 720 and 30 frames a second
is 108 000 macroblocks a second, **926 clocks a macroblock at 100 MHz**
(the target board's 720 x 1280 is the same count); a 4:2:0 JPEG MCU at
the same rate is the same 926, which Motion JPEG at 720p30 would need.

**What they found first.** With the SDRAM model JPEG's decoder sat
waiting on its own writes for 63 396 of the portrait's 184 773 clocks,
and beside the display for 343 764 of 453 605; H.264's for 98 531 of
`p_64x48_ref4`'s 209 568. The bridge collected a write burst whole and
took no other until every doubleword of it had been answered, so each
8-sample row (`blk_wr`'s four words, one doubleword) cost the decoder the
memory's whole latency, and beside the display that latency is mostly
the display's turn. That was the largest loss of the three decoders'
measured here, and the same one in each.

**The change** (`gpu2d_dec`, port 0): the collector is replaced by a
**queue of 32 doublewords** (`WQ_DEPTH`). A burst's beats fill a
doubleword's lanes, and the beat that ends a doubleword puts it in the
queue with its byte mask; the beats wait only while the queue is full,
and the next burst's command is taken as soon as the burst before has
all been taken. The sequencer writes from the queue's head, the next
doubleword at once after the one answered when its address follows (a
run) or when the decoder is not waiting for its stream. What did not
change: a read command is taken only when the queue is empty, so every
write before a read is answered before the read's first request; the
offer waits until the queue is empty (*The offer*); a soft reset empties
it, as it dropped the collector. Its depth, measured on the portrait
beside the display: 8 doublewords 1 927 / 1 359 clocks an MCU (100 /
166.7 MHz), 16 1 800 / 1 294, **32 1 655 / 1 234**, 64 1 633 / 1 207;
32 is where doubling stops paying.

Clocks an MCU or a macroblock, measured on 12 December 2026, *before*
the bridge as it was (`e4fc7fed`), *after* with the queue; in brackets
the share of the 926-clock budget:

| JPEG: photo / portrait, a MCU | before | after |
|---|---|---|
| at once | 909 / 896 | 909 / 896 |
| SDRAM | 983 / 962 | **915 / 897** |
| shared, 100 MHz | 2 366 / 2 362 | **1 809 / 1 655** |
| shared, 166.7 MHz | 1 753 / 1 708 | **1 324 / 1 234** |
| `sdram_burst` (below), one group / **`sdram_dw_bridge`** | — | 914 / 897 / **911 / 896** |

| H.264: parts / ref4 / pan, a macroblock | before | after |
|---|---|---|
| at once | 1 059 / 986 / 805 | 1 041 / 968 / 732 |
| SDRAM | 1 868 / 1 746 / 1 215 | **1 721 / 1 600 / 990** (186 / 173 / 107 %) |
| shared, 100 MHz | 4 640 / 4 414 / 3 014 | **4 216 / 3 918 / 2 324** |
| shared, 166.7 MHz | 3 390 / 3 147 / 2 120 | **3 070 / 2 826 / 1 758** (332 / 305 / 190 %) |
| `sdram_burst` (below), one group / **`sdram_dw_bridge`** | — | 3 016 / 2 727 / 1 569 / **2 146 / 1 921 / 1 043** |

| MPEG-2: ip / ipb / pan, a macroblock, of 2 469 | before (*MPEG-2 through the bridge*'s after) | after |
|---|---|---|
| at once | 900 / 1 004 / 932 | 900 / 1 003 / 932 |
| SDRAM | 1 236 / 1 455 / 1 338 | **1 112 / 1 334 / 1 194** (45 / 54 / 48 %) |
| shared, 100 MHz | 3 273 / 3 878 / 3 550 | **2 544 / 3 202 / 2 788** (103 / 130 / 113 %) |
| shared, 166.7 MHz | 2 361 / 2 827 / 2 546 | **1 871 / 2 317 / 2 027** (76 / 94 / 82 %) |
| `sdram_burst` (below), one group / **`sdram_dw_bridge`** | — | 1 515 / 1 995 / 1 649 (61 / 81 / 67 %) / **1 078 / 1 273 / 1 161 (44 / 52 / 47 %)** |

So: **JPEG now decodes at its own pace against the SDRAM model** (897
clocks an MCU on the portrait, against 896 with a memory that answers at
once), and beside the display 30 % faster at 100 MHz and 28 % at 166.7.
A 768 x 1280 photograph (3 840 MCUs) at the portrait's pace is some 6.4
M clocks beside the display at 100 MHz, 4.7 M at 166.7 *(arithmetic)*.
**MPEG-2 at Main Level now fits beside the display at 166.7 MHz, B
pictures included** (94 % on `ipb_64x48`, from 114 %), and still not at
100 MHz (103 to 130 %). H.264 gained 8 to 23 %; it is far from 720p30
at either memory clock, and with a memory that answers at once it is
already at 732 to 1 041 clocks a macroblock: the decoder's own pace is
near the budget, and H.264's every read waits for the memory (below).

**The writes as runs: what the layout allows.** A row of eight samples
is one doubleword in `frame_addr`'s layout (a tile's line is sixteen
words), and the next row of the same block is four doublewords on; the
row beside it in the next block is the next doubleword. So within a
macroblock luma can make runs of two doublewords — block 0's row r and
block 1's row r — and chroma none, and `mpeg2_dec` and `jpeg_dec` write a
block's eight rows before the next block's, so not even those two follow
each other in time; gathering them means holding a block's rows until
its neighbour's come (eight rows apart, sixteen with field DCT). Against
the SDRAM model it would not pay: a write that continues a run is
answered four clocks after the one before, a fresh one four clocks after
it is seen, one or two clocks apart, and with the writes posted neither
is on the decoder's path any more. H.264 writes a luma segment as eight
words, two doublewords, and its runs continue (1 907 of 5 760 writes on
`p_64x48_ref4`). A layout with longer runs for 8-sample rows would be
`sdram_burst`'s to change, for every client of it (the display, the
row loader, three decoders), and nothing measured here asks for it:
**not changed**.

**Tried, measured, not taken.**

* *The stream read ahead*: a second doubleword of bitstream fetched
  while the first goes in, at the lowest priority unless the decoder is
  waiting for it. The portrait beside the display went from 1 655 to
  1 607 clocks an MCU at 100 MHz and from 1 234 to 1 211 at 166.7 (3 %
  and 2 %), and nothing against the SDRAM model alone. Not worth a
  second buffer and a second way for the stream's end to be wrong.
* *Reads overtaking queued writes* (the read command taken with the
  queue not empty, which needs an address check against every queued
  doubleword to be safe; measured without one, so unsafe, only to bound
  it): H.264 against the SDRAM model 1 600 to 1 573 on `p_64x48_ref4`,
  990 to 966 on `p_80x48_pan` (2 %). Not worth 32 comparators.

**What is left, and why it is not the bridge's.** H.264's and MPEG-2's
remaining time against the memory is their reads: a prediction's rows
are 16 words apart, every row is a fresh access, and the master port
has one request out at a time (*Not done*), so each row waits the
memory's latency, and the decoder waits for its prediction. The bridge
asks for a burst's doublewords back to back already (*MPEG-2 through
the bridge*). More would need several reads in flight, which the port's
shape forbids, or a decoder that fetches ahead.

**On `sdram_burst` itself.** `PaceMem::Controller` runs the same streams
on the real controller: `sdram_burst` at 100 MHz, CAS latency 3, one
client port, on the part's model its own tests hold it to
(`tests/sdram_model`), in step with the GPU's clock, every doubleword it
reads back held to what the GPU wrote there. Between the GPU's port and
the controller was first a test-only bridge with one group: a read asked
for the rest of its aligned four doublewords and the next was asked for
only once that burst was all in. With it **JPEG was the model's, to the
clock** (897), its writes posted, and **MPEG-2 36 to 50 % slower than the
model said and H.264 58 to 75 %**: on `ipb_64x48` 17.3 clocks a
doubleword read. Measured since (12 December 2026): a fresh read is 14
clocks from the controller taking its command to its first word, and
with one read in the controller at a time every prediction row paid all
of it; row misses were under 3 % of the run.

That bridge is now the package's own, `sdram_dw_bridge`
(`ip/memory/sdram_burst/README.md`, *A 64-bit master*): eight groups,
and **the next two lines of a tile read ahead** while the master uses one,
so the controller has the next rows' bursts queued; a line read ahead is
as long as the master used of the line above. The tables' last rows give
both, *one group / `sdram_dw_bridge`*: MPEG-2 28 to 36 % fewer clocks a
macroblock (6.6 clocks a doubleword read on `ipb_64x48`), now **below the
SDRAM model's** 1 112 / 1 334 / 1 194; H.264 29 to 34 % fewer, still
above the model's (its reads come from `h264_inter`'s cache, only the
words it lacks, so the next line is less often the next request); JPEG
as it was, its reads only the stream's. With sixteen groups H.264's
`p_64x48_ref4` is 1 802 and MPEG-2's `ipb_64x48` 1 258 (*measured*; the
bridge's default stays eight, its size not yet measured).

What these figures are not: the pictures are 64 x 48 to 192 x 256, so
a stream's start is in the count; the shared runs are the model's; the
controller ran at 100 MHz only and alone; nothing here ran on a part.

**Not looked into: the album's first photo.** The Linux album in
`examples/rv64_soc` decodes its first photo after a reset in about
125 000 clocks against about 53 000 for later ones (its driver's
README, *Third run*). That SoC's RAM answers in the clock, and with a
memory that answers at once JPEG's clocks here are the same before and
after the queue (909 and 896 an MCU), so this change does not bear on
it; it was not measured, and is left where that README leaves it.

## The decoders

**Built this round, in simulation only.** The video decoders belong to
the GPU, not to the CPU: a program says "decode this stream from RAM,
wait for a picture, convert and scale it into this rectangle, give the
slot back" in the command ring, and never touches a decoder. Each is a
parameter: `EN_JPEG` builds [`jpeg_dec`](../jpeg_dec/README.md),
`EN_MPEG2` [`mpeg2_dec`](../mpeg2_dec/README.md), `EN_H264`
[`h264_dec`](../h264_dec/README.md) — at 0 nothing of it is built, and
its sources are not even needed (the tests elaborate a build without
them). The decoders are instantiated unchanged.

```text
  ring: DEC_START ──► gpu2d_dec: DMA ─► in_byte ─► decoder ─► port 0 writes ─► queue ─────┐
        DEC_WAIT  ◄── the offer (once its last write is in memory) ◄─ disp_*               ├─► arbiter
        YUV_BLIT  ──► row loader: tiled Y, Cb, Cr ─► gpu2d_ycc ─► row buffers ─► SCALE     │   client 1..3
        DEC_RELEASE ─► rel_*                        port 1 reads ◄─ hand-over ◄────────────┘
```

### Each decoder: `gpu2d_dec`

One module wraps whichever decoder `KIND` names. All three have one
shape — a byte stream in, two 16-bit `sdram_burst` client ports (port 0
writes, port 1 reads), the `disp`/`rel` handshake and a status byte —
and around it `gpu2d_dec` is `h264_accel`'s bridge written again (its
README, "The master port" and "Ordering"; not an instance of it):

* a **DMA** that reads the chunk DEC_START gave, a doubleword a request
  (all eight lanes), into `in_byte`, `in_last` with the final byte when
  LAST was set;
* port 0's **write bursts gathered** by doubleword into a **queue of 32**
  (`WQ_DEPTH`), each doubleword with its byte mask, and written a
  doubleword a request under the lanes it covers: a burst's beats are
  taken while the queue has room, whatever is being written, so the
  decoder goes on while its writes wait for the memory (*Writes,
  posted; JPEG and H.264 through the bridge, measured*);
* port 1's **read bursts** read a doubleword a request and handed over a
  word a clock, from two doublewords' buffer: the next doubleword is
  asked for as the one before is answered, so a burst reaches the memory
  as a run, and a burst taken while the one before is out is asked for
  as that one's last doubleword is answered (*MPEG-2 through the bridge,
  measured*);
* one **sequencer** serving one of those at a time, start to finish. A
  read command is taken only when the write queue is empty, so every
  write that joined before a read has been answered before the read's
  first request — the one ordering the decoders need (a reference read
  of picture n + 1 after every write of picture n). The queue is written
  as runs: the next doubleword follows the one answered at once when it
  is the next address, or when the decoder is not waiting for the
  stream.

The decoder's word address w (`frame_addr`'s `{row, bank, column}`) is
the byte `FB_x + 2 w`: the decoder's **frame region** starts at its
`FB_JPEG`, `FB_MPEG2` or `FB_H264` register, doubleword aligned, and is
`NSLOT × FRAME_ROWS × 4 096` bytes, `FRAME_ROWS` its own layout's (its
`DEC_LAYOUT_x` word has it; `frame_addr`'s README the formula):

| layout (`DEC_TW` x `DEC_TH`) | a slot | JPEG (3 slots) | MPEG-2 (5) | H.264 (6) |
|---|---|---|---|---|
| 40 x 23, 1280 x 720 (the default) | 1 400 KiB | 4.1 MiB | 6.8 MiB | 8.2 MiB |
| 23 x 40, 720 x 1280 | 1 440 KiB | 4.2 MiB | 7.0 MiB | 8.4 MiB |
| 2 x 2, 64 x 64 (the tests) | 16 KiB | 48 KiB | 80 KiB | 96 KiB |

| 23 x 18, 736 x 576 (MPEG-2 at Main Level) | 648 KiB | 1.9 MiB | 3.2 MiB | 3.8 MiB |

*Arithmetic from `frame_addr`'s formula, not measured beyond the tests'
layouts.* Each decoder's layout must hold the largest picture it will
decode, and no more.

### Each decoder's layout

`JPEG_TW` x `JPEG_TH`, `MPEG2_TW` x `MPEG2_TH` and `H264_TW` x `H264_TH`
(version 5, package 0.3.2) are each decoder's own; any not set is
`DEC_TW` x `DEC_TH`. A system that shows photographs and plays video
need not give its video slots the photographs' size: `examples/rv64_soc`
has JPEG at 24 x 40 (768 x 1280, 1 440 KiB a slot) and MPEG-2 at 23 x 18
(720 x 576 fits, 648 KiB), which gave its Linux 3.1 MiB.

* Each decoder is built at its own layout (its `TW`, `TH`), and its slot
  is its own `FRAME_ROWS` × 4 096 bytes. `DEC_LAYOUT_JPEG`,
  `DEC_LAYOUT_MPEG2` and `DEC_LAYOUT_H264` say each; `DEC_LAYOUT` says
  the largest, so a program that sized every region from it still sizes
  each one large enough (more than needed, as it always did).
* YUV_BLIT's row loader has a `frame_addr` for each built decoder whose
  layout differs from another built one's, and takes the frame row from
  the one the command names. Only the row depends on the layout; the
  bank and the column (the low eleven bits of the word address) are
  every layout's, and come from one instance. The choice is a one-hot
  register (`m_dsel`) set in the command's first state, and the slot's
  offset (`m_slot` × the decoder's `FRAME_ROWS`) is chosen by it as well
  and still added once a command (`m_sb`). When every built decoder has
  the same layout — every build that sets only `DEC_TW`, `DEC_TH` — the
  loader is built exactly as before: one `frame_addr`, no choice.
* A program blitting a picture needs nothing of the layout; one placing
  slots needs each decoder's `FRAME_ROWS`.

What it costs, where it costs: in a build with two layouts, a
two-input AND-OR on the thirteen row bits between the `frame_addr`s and
the adder that makes the row's address, and one on the slot offset's
seventeen bits before `m_sb`; a `frame_addr` more for each layout
(constant multiplies and adders). *Routed timing* has what that
measured: no endpoint of the GPU's later than 10 ns, nor than 9.5 in the
engine, in a build with JPEG at 24 x 40 and MPEG-2 at 23 x 18.

**The offer.** The engine sees a decoder's picture only once every
write the decoder made before offering it has been answered: if a
burst's beats are still coming or the write queue is not empty in the
clock the offer rises, the offer stays hidden until both are done (the
doubleword being written stays in the queue until it is answered). It
was the five-doubleword collector until the queue took its place
(*Writes, posted; JPEG and H.264 through the bridge, measured*). *As
first written the rule was `h264_accel`'s — a register set at the offer's rising edge — and that register is set a
clock late: in the rising clock itself the offer showed. A CPU reading
a register is unlikely to land in that one clock; the engine, waiting
in DEC_WAIT, always did, and the JPEG test's 4:4:4 image was blitted
with its last Cr row still in the collector (16 bytes differed). The
collector is now looked at in that clock too.* (`h264_accel`'s `vis`
has the same one-clock window; its README's third fault is the shape of
it. Not changed here: not this package.)

**The stream's end.** A decoder is *done* once the byte marked last
has gone in and nothing has happened for a while — no request, no
burst, no command from the decoder, no picture offered: 8 192 clocks
for JPEG and MPEG-2, `H264_EOS_WAIT` + 4 096 for H.264 (`h264_accel`'s
DONE, for its reasons). It is a count of quiet clocks because the
decoders have no "idle" output.

**A refusal** is a status bit that says a picture or stream was not
decoded: bits 0–4 for JPEG and MPEG-2 (their READMEs, "What it
refuses"), bit 0 for H.264. JPEG's bit 5 (a restart out of sequence,
decoded anyway) and H.264's informational bits are not refusals. The
status is sticky until a RESET.

### The commands

| op | name | words | fields |
|---|---|---|---|
| `0x10` | DEC_START | 2 | w0 `[9:8]` decoder (0 JPEG, 1 MPEG-2, 2 H.264), `[12]` LAST, `[14:13]` JPEG's scale (0 to 3: 1/1, 1/2, 1/4, 1/8; the others ignore it), `[63:32]` the bitstream's first byte (any alignment); w1 `[31:0]` its length in bytes |
| `0x11` | DEC_WAIT | 1 | w0 `[9:8]` decoder |
| `0x12` | YUV_BLIT | 3 | w0 `[9:8]` decoder, `[10]` BILINEAR, `[11]` SLOT given, `[15:12]` the slot, `[16]` BT.709 (else BT.601), `[17]` FULL range (else limited); w1 the destination rectangle; w2 the source rectangle, in the picture |
| `0x13` | DEC_RELEASE | 1 | w0 `[9:8]` decoder, `[11]` SLOT given, `[15:12]` the slot |

**DEC_START** waits until the decoder has taken every byte of the chunk
before (and is out of reset), then hands it this chunk. A zero length
does nothing. A stream may come in chunks, LAST on the final one only;
between chunks the decoder waits for bytes. A new stream after a LAST
one is another DEC_START (each decoder takes a byte after `in_last` as
the start of a new stream; their READMEs).

**JPEG's scale** (added in version 4): `jpeg_dec` is built with `REDUCED` = 1,
and DEC_START's `[14:13]` is its `scale` input, **taken with the chunk
and held until the next DEC_START** — so from before the image's first
byte to its last, which is what `jpeg_dec` asks (it samples `scale` at
each image's SOI; its README, *A fraction of the size*). A program puts
the same scale on every chunk of an image; a Motion JPEG stream may
change it between images only at a chunk boundary. The picture is then
offered at that fraction of its size — `PIC_SIZE` says the scaled size,
YUV_BLIT reads it as any picture — and the frame layout (`DEC_TW`,
`DEC_TH`) need only hold the scaled picture: a 12-megapixel photo at 1/8
fits the panel-sized layout 23 x 40 (jpeg_dec's README's arithmetic,
*quoted*). The reduced decode costs `jpeg_dec` 1 308 LUT6 (its README)
and changes nothing at scale 0.

**DEC_WAIT** waits, and ends with the first of:

1. the decoder **offers a picture**: the GPU takes it (`disp_ready`) and
   it becomes the decoder's *current picture*; `PIC_SIZE`, `PIC_INFO`
   (PICTURE set) and `PIC_POC` describe it; PEND.PIC rises;
2. a **refusal** is in the status: the engine halts with error 5,
   `DEC_ERR` holding the decoder and its status; PEND.DECERR rose when
   the bit did;
3. the stream is **done**: `PIC_INFO` has ENDED set and PICTURE clear
   (its other fields keep the last picture's); PEND.PIC rises.

A picture first: a refused JPEG image in a Motion JPEG stream is
reported by the first DEC_WAIT that finds no picture offered, and the
status stays set, so every DEC_WAIT after that finds it too until a
RESET. A DEC_WAIT with no stream started waits until a RESET.

**YUV_BLIT** is SCALE whose source is a decoded picture: the current
picture of the decoder (SLOT clear), or the slot given (SLOT set), which
must be one the GPU holds — taken by a DEC_WAIT and not given back —
else error 6. With SLOT clear and no current picture (none taken yet,
or given back, or the stream ended) it does nothing: so a program may
queue "DEC_WAIT, YUV_BLIT, DEC_RELEASE" for more pictures than the
stream has, and the extra ones do nothing. The source rectangle is in
the picture's own coordinates — (0, 0) its top left, after H.264's
cropping — and must lie inside it (error 3) and be at most `LB_PIX - 7`
pixels wide and 16 383 high (error 2); everything else — the
destination, its clipping, nearest and bilinear, the arithmetic — is
SCALE's (*The arithmetic*), on pixels converted as below. No key.

**DEC_RELEASE** gives a slot back to the decoder: the current picture
(SLOT clear; nothing if there is none) or the slot given, which must be
held (error 6). Giving back the current picture leaves none.

Commands are still one at a time and in order, so "DEC_WAIT, YUV_BLIT,
DEC_RELEASE, FLIP with WAIT" plays a video: the slot is given back as
soon as its picture is in the RGB565 back buffer.

| code | |
|---|---|
| 4 | a decoder command naming a decoder that was not built (or decoder 3) |
| 5 | DEC_WAIT: the decoder refused the stream; `DEC_ERR` says which and its status |
| 6 | YUV_BLIT or DEC_RELEASE: the slot given is not held |

### The colour conversion

**As defined here and held to exactly** by the test's reference.
Integers throughout; `>>` an arithmetic shift; `clip` limits to
0..255; `/` rounds down.

```text
R8 = clip((KY * (Y - Y0) + KRV * (Cr - 128) + 2048) >> 12)
G8 = clip((KY * (Y - Y0) - KGU * (Cb - 128) - KGV * (Cr - 128) + 2048) >> 12)
B8 = clip((KY * (Y - Y0) + KBU * (Cb - 128) + 2048) >> 12)

r5 = (31 * R8 + 127) / 255     g6 = (63 * G8 + 127) / 255     b5 = (31 * B8 + 127) / 255
```

| `[17:16]` | matrix | Y0 | KY | KRV | KGU | KGV | KBU |
|---|---|---|---|---|---|---|---|
| 0 | BT.601, limited | 16 | 4769 | 6537 | 1605 | 3330 | 8263 |
| 1 | BT.709, limited | 16 | 4769 | 7343 | 873 | 2183 | 8652 |
| 2 | BT.601, full (JFIF) | 0 | 4096 | 5743 | 1410 | 2925 | 7258 |
| 3 | BT.709, full | 0 | 4096 | 6450 | 767 | 1917 | 7601 |

The constants are the real coefficients times 4 096, rounded to the
nearest: KY = 255/219 (limited) or 1, KRV = 2(1 − Kr)·s, KGU =
2Kb(1 − Kb)/Kg·s, KGV = 2Kr(1 − Kr)/Kg·s, KBU = 2(1 − Kb)·s, with s =
255/224 (limited) or 1, Kr, Kb = 0.299, 0.114 (BT.601) or 0.2126,
0.0722 (BT.709), Kg = 1 − Kr − Kb. **Limited range is `frame_scanout`'s
`ycbcr_rgb` exactly** (same constants, same rounding, same clip): the
same R8, G8, B8 for every input. `gpu2d_ycc` is a module of its own,
not an instance of `ycbcr_rgb`, because the matrix and range are chosen
per command and `ycbcr_rgb` fixes its matrix as a parameter and has no
full range.

**Narrowing to RGB565 rounds to the nearest** (no quotient is ever a
tie: 255 is odd), so that `vid_r`'s widening `{r5, r5[4:2]}` gives back
the 8-bit value within its step. The hardware computes t / 255 as
`(t + (t >> 8) + 1) >> 8`, which equals it for every t that occurs
(`the_colour_constants_are_the_formulas` tries all of them).

**Which matrix**: the program's choice. JPEG (JFIF) is BT.601 full
range, 2; MPEG-2 and H.264 are limited range, BT.601 for standard
definition and BT.709 for high, as their sequence headers' colour
descriptions say when they say anything (the GPU does not read them).

**Chroma siting and upsampling: the chroma sample that covers the
pixel, repeated.** For luma pixel (x, y) of the frame (crop origin
included):

| format | chroma sample |
|---|---|
| grey (JPEG) | Cb = Cr = 128: the chroma planes are not read |
| 4:2:0 (all three) | (x / 2, y / 2) |
| 4:2:2 (JPEG) | (x / 2, y) |
| 4:4:4 (JPEG) | (x, y) |

That is nearest-neighbour upsampling with the chroma sample taken as
covering the two (or four) luma samples it was made from — JPEG's
centred siting and MPEG-2's and H.264's left (co-sited horizontally)
siting are not told apart, and no chroma is interpolated. A 4:2:0
picture's colour edges are therefore two pixels wide where ffmpeg's
default scaler would blend them. Conversion happens at the source's
resolution, before scaling: the bilinear filter then blends RGB565
pixels, as SCALE does.

### How YUV_BLIT runs

A different row loader, and the rest of the datapath SCALE's. It works
in **chunks**: a chunk is the row's luma doublewords within one tile line
(a tile line is four doublewords, 32 samples, consecutive addresses; the
first and last chunk of a row may be shorter) and the chroma doublewords
those pixels need — as many again at 4:4:4, the one or two covering half
the columns at 4:2:x (always inside one chroma tile line), none for grey.
Each address is `frame_addr`'s, instantiated in the engine. The loader
has two halves that overlap:

* the **fetch** reads a chunk as three runs of consecutive doublewords —
  Cb's, Cr's, then luma's — into one of two chunk buffers (distributed
  RAM), a request on the clock after each answer, and starts the next
  chunk as soon as the other buffer is free;
* the **conversion** feeds the full buffer's pixels into `gpu2d_ycc`
  (three clocked steps) a clock each, each with the chroma sample that
  covers it, gathers four converted pixels into each row buffer bank's
  word and writes them, and frees the buffer at its last pixel.

At 4:2:0 two luma rows share a chroma row, so the loader **keeps the
chroma doublewords** a row read (a block RAM of `LB_PIX / 4`
doublewords, Cb's and Cr's), tagged with their chroma row; the next row
load of the same command whose chroma row is that one takes them from
there, a doubleword a clock, instead of memory, and its chunks are one
run of reads, luma's. The tag is cleared at every SCALE and YUV_BLIT.

So with memory that keeps up, a row loads at a clock a pixel: the
fetch of a chunk takes at most a clock to start and two clocks a
doubleword on the arbiter, 25 clocks for the twelve doublewords of a
4:4:4 chunk and 17 for the eight of a 4:2:0 one, against the 32 its
conversion takes. **The bound** that `yuv_rows_overlap_fetch_with_conversion`
holds a row load of `n` luma doublewords to, with the memory answering at
the arbiter's quickest, is

```text
8 n + 2 (1 + 2 x 12) + 8  =  8 n + 58 clocks
```

— a clock a pixel, two chunk fetches before the conversion runs steadily
(a short first chunk converts in less time than the next chunk takes to
fetch), and the conversion's pipeline. Measured on 10 December 2026, in
that test: a 600-pixel row (75 doublewords) loads in **623 clocks** at
4:2:0 and 631 at 4:4:4 (bound 658); a 580-pixel row from x = 13, 74
doublewords with partial chunks at both ends, in 613 and 618 (bound
650). The loader as it was before, measured the same way by putting its
source back for one run, took **1 134** clocks for the 600-pixel 4:2:0
row: 15.1 a doubleword. The test plants the loader serial (the fetch
waiting for both buffers to be empty, which is the old loader's order
kept in the new one) and requires the bound to fail: 927 clocks.

The row buffers' first pixel may be anywhere in a doubleword (0 to 7),
which is why the source may be `LB_PIX - 7` wide. The row buffers' tags
hold the source row as for SCALE; they are invalidated at every SCALE
and YUV_BLIT. A row load and the run that reads it do not overlap with
each other (*Throughput* says what that costs).

*As first written* the loader did not overlap its reads with its
conversion: eight pixels cost their one to three reads and eight clocks,
and this section estimated "about two clocks a pixel at best ... some
55 M clocks a second of row loading, 55 % of 100 MHz" for 720 x 1280 at
30 pictures a second. *That was arithmetic; measured* against the SDRAM
model at full size it was worse (*Throughput*): each read paid the
memory's full latency, because the loader asked for luma, Cb and Cr in
turn and never continued a run.

### A row's load beside the run before it: tried, measured, taken out

*Not done* says that a row's load and the run that writes the row
before it take turns. In this round it was built for the case it is
simplest in — SCALE and YUV_BLIT with nearest sampling and no alpha,
where the run reads one row buffer and the next row, of the other
parity, can go into the other — with a small sequencer beside the run
starting the plain or the YUV row loader on the next row, and the run's
writes and the load's reads sharing the engine's port (the write first,
a request keeping the port to its answer). Every byte stayed right (the
tests passed, and a pin counted three rows of a 600 x 4 blit loaded
beside the runs before them).

**It made YUV_BLIT slower**, measured by `full_size_frames_measured`
(`GPU2D_FULL_PICK=2`) on 10 December 2026, the 720 x 1280 4:2:0 picture
at 1:1:

| memory | before | the load beside the run | after taking it out (S_T3's wait state and the bridge's register kept) |
|---|---|---|---|
| 100 MHz | 8 808 733 | **13 021 721** | 8 816 535 (+7 802: the wait state is a clock a destination row, 1 280, and the display's interleaving moved the rest) |
| 166.7 MHz | 4 849 246 | **8 507 080** | 4 851 065 (+1 819) |

*Why, by reading the counts*: the load's reads and the run's writes then
take turns on the one port a doubleword at a time, and in the SDRAM model
each turn is a new access in the other direction — the CAS latency (and
at 166.7 MHz the bridge's crossing) paid on nearly every doubleword,
where before the load and the run were each one run of consecutive
doublewords. The display's fetch, which interrupts runs too, took more
lines in the longer time (1 799 970 doublewords against 1 215 690). A
version that would gain needs the load and the writes in **long turns**
— a row buffer's worth of reads, then the run's writes from a buffer
deep enough to hold them meanwhile — or a port with more than one
request in flight; neither was built. **It was taken out**
(`42c79d41`); BLEND, which it never touched, measured 11 032 558 and
4 935 263 clocks before and 10 974 727 and 4 931 178 with it (the
display's interleaving, not the engine).

### What the CPU sees

The decoders' registers are the GPU's: the CPU sets the frame bases
once, and then reads `PIC_*` only if it wants to know the picture's size
or whether the stream ended. `DEC_STATUS` shows each decoder's status
byte, whether it is fetching and whether its stream is done;
`DEC_HELD0`/`1` the slots the GPU holds. RESET resets the decoders with
the engine: their state, the DMA, the bridges, and every slot goes back
to its decoder (`CTRL[1]` reads 1 until all of them are out of reset).

## Integration

**For a driver written for 0.3 or 0.3.1**, in package 0.3.2 (version
5): nothing it does changes. Three registers are new (`0x8C`, `0x90`,
`0x94`, which read zero before), `VERSION` reads 5, and in a build that
gives its decoders different layouts `DEC_LAYOUT` is the largest
of them, so a driver sizing every decoder's region from it still sizes
each one large enough; a build that sets only `DEC_TW`, `DEC_TH` reads
exactly as before, but for `VERSION`. A minor feature, compatible, so
0.3.2 and not 0.4.0, by the caret rule below; a project that uses the
new parameters asks for `^0.3.2` (`examples/rv64_soc` does).

**For a driver written for 0.3**: nothing it does changes. (Which is
why the package is 0.3.1, not 0.4.0: by the caret rule a project asking
for `^0.3.0`, as `examples/rv64_soc` does, takes 0.3.1 and would refuse
0.4.0, and nothing here breaks it. One thing does see a difference:
`VERSION` reads 4, and `tests/rv64_soc.rs`'s `the_core_draws_and_plays_video_through_the_gpu`
expects the console line its program prints with `version 0x3` — a
one-character change on the SoC's side, which this package does not own.)
The ports and
every register offset are the same; `VERSION` reads 4; `STATUS[5]`,
`SCAN_CTRL[2]`, `LAYER_BG` (`0x88`) and the layer registers (`0xA0` to
`0xDC`) are new, in offsets that read zero before; a program that leaves
`SCAN_CTRL[2]` clear gets the framebuffer scanout exactly as before (the
old display tests run unchanged). New command bits: SCALE's and
YUV_BLIT's w0 `[33]` (FX, two more words) and DEC_START's w0 `[14:13]`
(JPEG's scale) — 0 in every program before version 4, which therefore draws
and decodes as before. `jpeg_dec` is built with `REDUCED` = 1, which at
scale 0 decodes as the plain build (its README).

**Two requests from the SoC's side** (version 4):

* **`urgent`**, a new output: high while the display holds fewer than
  `LINES / 2` lines beyond the one due (fetched, or in layer mode
  composed), so that a SoC arbiter may give the GPU priority over the
  CPU only then, instead of always. It is high too while the display
  refills its buffers after each frame's restart, in the vertical
  blanking, where the deadline is many lines away: a rule simple enough
  to state, conservative rather than exact. *Checked only in that it is
  built and elaborates; no test reads it* — the SoC's arbiter is not
  this package's.
* **The idle clock after each transfer** (the arbiter spends the edge
  after a transfer choosing the next client, so the master port drops
  its request for a clock): **not removed**. Choosing ahead at the
  answering edge is easy between clients, but most of the traffic is one
  client's run of consecutive doublewords (the display's line, a row
  load, a run's writes), and that client's next request exists only
  after the edge that answers the last — its address is moved by that
  edge. Removing the clock there means every client presenting its next
  request combinationally from `c_ready`, a path from the `m_ready` pin
  through each client into the port's registers, in a build whose routed
  `clk` is already late. *Not done; the SoC's arbiter holding a clock for
  the GPU stays the remedy.*
* The SoC's GPU test reads internal nets by name (`u_engine.d_pop`,
  `pic_*`, `u_scan.fl`, `ev_hit`, `ev_line`, `busy`, `a_en`, `unders`):
  all are kept, with their meanings, in the framebuffer scanout. In
  layer mode `u_scan.fl` stands still; `u_scan.fdone` is the lines ready
  in either mode, and `u_scan.ly_fl`, `u_scan.ly_fbusy` the layers'
  fetch. No probe port was added.

What a SoC needs to give it, `examples/rv64_soc` first:

* A 4 KiB decode window for the slave port, decoded on every address
  bit as that SoC's other devices are, and a PLIC source for `irq`.
  `DW` 64 for the RV64 core; `DW` 32 for an RV32 one.
* The master port into the RAM arbiter in front of memory, holding a
  granted request to its `ready` (neither side withdraws one), with
  priority over the CPU's data port — the display's margin depends on
  how long the GPU waits behind the CPU — and a write visible to every
  later read once its `ready` is seen (FENCE relies on it, and so do the
  decoders: a reference read after the write of its picture, and a
  picture offered only once its last write is answered). An
  interconnect that let a later read pass a posted write would break
  both.
* The panel's `pix_clk` from the DSI client's clocking, and its reset.
* Memory: a 720 x 1280 RGB565 framebuffer is 1 843 200 bytes; double
  buffering twice that, plus the ring (a few KiB) and whatever surfaces
  the software draws from. With decoders, each one's frame region
  (*The decoders*: 4.1 MiB for JPEG, 6.8 MiB for MPEG-2, 8.2 MiB for
  H.264 at the default 1280 x 720 layout) and room for the bitstreams;
  the frame bases and the bitstreams in RAM the GPU's master port
  reaches, uncached for the CPU or flushed before DEC_START.
* A build choice: which decoders, each one's layout (`JPEG_TW` ...
  `H264_TH`, or `DEC_TW`, `DEC_TH` for all) for the largest picture it
  will decode, and the slots. *Resources* says what fits the
  XC7A100T beside the core.
* For Linux: the framebuffers uncached or written through (the core has
  no cache today), and a device-tree node with `reg` and `interrupts`.

## Resources and timing

`reticle fpga ip/memory/ram_wrapper/rtl/ram_sdp.v ip/util/cdc_sync/rtl/cdc_sync.v
ip/video/gpu2d/rtl/gpu2d_arb.v ip/video/gpu2d/rtl/gpu2d_scan.v
ip/video/gpu2d/rtl/gpu2d_engine.v ip/video/gpu2d/rtl/gpu2d.v --top gpu2d
--device xc7a100t-fgg484 --speed-grade 2 --report`, at the defaults
(720 x 1280, `LINES` 4, `LB_PIX` 2048, `DW` 64), 10 December 2026, about
half a minute:

| | used | of the XC7A100T (DS180, *quoted*) |
|---|---|---|
| LUT6 | 6 189, ten levels deep at most | 63 400: 9.8 % |
| flip-flops | 2 431 (2 308 `FDCE`, 121 `FDRE`, 2 `FDPE`), and 33 `SRL16E` | 126 800: 1.9 % |
| `CARRY4` | 962 | |
| block RAM | 2 `RAMB36E1` (four display lines of 256 doublewords) + 4 `RAMB18E1` (the even and odd banks of the two row buffers) | 135 RAMB36: 3 % |
| `DSP48E1` | 8: six for the bilinear vertical pass, two for the 16 x 30 multiplier of addresses and positions; the twelve small horizontal products stay in logic | 240: 3.3 % |

**Mapped only: not placed, not routed, no timing figure** — as first
written. The top has 405 signal pins and the FGG484 285 user I/O, so
placing it needs a harness of a few pins; *Routed timing*, below, has
one and what it measured. A mapped depth of ten levels says nothing
certain about 100 MHz either way. The likely late paths, by reading:
the generator's sample (a 32-bit subtraction, a comparison, an addition
and a multiplexer into a row buffer's address in one clock) and
`e_addr`'s 29-bit sum; registering the sample one stage earlier, and
the ring address, are the changes if the routed figure asks for them.

### With the decoders

The same command with `frame_addr.v`, the decoders' sources (as their
manifests list them), `gpu2d_ycc.v` and `gpu2d_dec.v` added, and the
parameters below, at the defaults otherwise (`DEC_TW` 40, `DEC_TH` 23,
slots 3, 5 and 6, H.264 Constrained Baseline), 10 December 2026 on
`master` at `10b19cbc` (the banked deblocker) with this work on top, the
default memory mapping, a release build of the flow:

| build | LUT6 | flip-flops | `CARRY4` | block RAM (36 + 18) | `DSP48E1` | depth | time |
|---|---|---|---|---|---|---|---|
| no decoder (the default) | 6 661 | 2 778 | 508 | 2 + 4 | 8 | 10 | 2 s |
| `EN_JPEG` + `EN_MPEG2` | **20 033** | 8 803 | 1 578 | 2 + 5 | 30 | 12 | 8 s |
| `EN_H264` alone | 39 277 | 16 243 | 2 936 | 28 + 12 | 26 | 10 | 28 s |
| all three | **52 182** | 21 895 | 3 943 | 28 + 13 | 39 | 11 | 32 s |

The decoder-less build is 472 lookup tables more than the GPU before
this work (6 189, the same sources mapped by the same build of the
flow): the decoder commands' decode and the registers; YUV_BLIT's row
loader, `frame_addr` and `gpu2d_ycc` are not built when no decoder is
(1 117 more, and 9 DSP blocks, when they were). JPEG and MPEG-2 add
13 372 to that, of which their READMEs give 3 464 and 6 999 to the
decoders themselves — so about 2 900 are the two bridges, the loader
and the converter (*mapped together; not separated*).

**The XC7A100T, with the SoC's core** (an estimate: figures measured
apart, by the same flow, never placed together):

| | LUT6 | of 63 400 |
|---|---|---|
| GPU with JPEG and MPEG-2 | 20 033 | |
| `rv64imac` (~10 400) and CLINT, PLIC, 16550 (~2 400) | ~12 800 | |
| **sum** | **~32 800** | **52 %: fits**, before the memory controller and the boot ROM |
| GPU with all three | 52 182 | |
| **sum** | **~65 000** | **102 %: does not fit**, by some 1 600 before anything else |
| GPU with H.264 alone | 39 277 | |
| **sum** | **~52 100** | 82 % |

So on the 100T the system can have JPEG and MPEG-2, or H.264 (Constrained
Baseline) alone, but not all three; all three want the XC7A200T or a
smaller H.264. Block RAM and DSP blocks are not the limit (41 of 135
RAMB36 and 39 of 240 DSP for all three). **Mapped only**: none of these
was placed or routed; *Routed timing* places and routes the JPEG +
MPEG-2 build.

### What this round's changes cost

The JPEG + MPEG-2 build, mapped as above (`--top gpu2d --param EN_JPEG=1
--param EN_MPEG2=1`, the GPU's sources at each commit, the rest of the
tree as it is), 10 December 2026:

| sources | LUT6 | flip-flops | block RAM (36 + 18) | `DSP48E1` | distributed RAM |
|---|---|---|---|---|---|
| before this round (`31322238`) | 20 033 | 8 803 | 2 + 5 | 30 | 100 `RAM32M`, 60 `RAM64M` |
| the loader overlapped (`93324bd1`) | 20 045 | 8 606 | 2 + 5 | 30 | 133 `RAM32M`: the two chunk buffers |
| blending (`226e0d36`) | 21 304 | 8 763 | **3** + 5 | 30 | 133 `RAM32M` |
| 4:2:0's chroma row kept, FILL a doubleword a write, the three late constants registered, the chunk buffers one write port each (`ede6710f`) | **21 712** | 8 906 | **4** + 5 | 30 | 133 `RAM32M` |

So **blending adds 1 259 LUT6 and no DSP block**: the six small
products of the mix (9 x 5 and 9 x 6 bits) stay in logic, as the flow
keeps products that small; BLEND's second surface, its clipping against
a third rectangle, the operand row's addressing and the stage-4 adders
are the rest, and the operand row is the third RAMB36 (`LB_PIX / 4`
doublewords). The overlapped loader costs 12 LUT6 and 197 fewer
flip-flops: the three doubleword registers it had became two chunk
buffers in distributed RAM. The kept chroma row is the fourth RAMB36.
*The first version of keeping the chroma row gave each chroma chunk
buffer a second write port; the flow then built them from 1 024
flip-flops, at 23 031 LUT6 (`2da5ebfd`). Mapping each commit is what
showed it; the buffers now share one port.*

### What version 4 costs: the layers, FX, JPEG's scale

The same mapping, the JPEG + MPEG-2 build, with `gpu2d_layer.v` and
`gpu2d_lay.v` added to the command, 10 December 2026, one release build
of the flow for all three rows (0.3's sources taken from `fd4ed902`, the
rest of the tree as it is; 12 s and 290 MB of memory at most):

| sources | LUT6 | flip-flops | block RAM (36 + 18) | `DSP48E1` | distributed RAM | depth |
|---|---|---|---|---|---|---|
| 0.3 (`fd4ed902`) | 21 712 | 8 906 | 4 + 5 | 30 | 133 `RAM32M`, 60 `RAM64M` | 12 |
| version 4, `--param LAYERS=0`: FX, the clamps, JPEG's scale (`jpeg_dec` with `REDUCED` = 1) | 23 253 | 10 013 | 4 + 5 | 34 | 139 `RAM32M`, 76 `RAM64M` | 12 |
| version 4, the default (`LAYERS` = 1), before the timing fixes below | 29 076 | 12 249 | 12 + 5 | 49 | 139 `RAM32M`, 76 `RAM64M` | 12 |
| version 4, `LAYERS=0`, with them | 23 347 | 10 077 | 4 + 5 | 34 | 139 `RAM32M`, 76 `RAM64M` | 12 |
| **version 4, the default, with them** (`a96c7b3b`: S_T3's wait state, the bridge's command register, the layers' stage between neighbours and products, `urgent`) | **29 496** | 12 475 | **12** + 5 | **49** | 139 `RAM32M`, 76 `RAM64M` | 12 |

So **the two layers cost 6 149 LUT6, 2 398 flip-flops, eight RAMB36 and
15 DSP blocks** (5 823 and 2 236 before their extra stage); JPEG's reduced decode, FX and the clamps 1 541 LUT6 and
four DSP blocks, of which `jpeg_dec`'s README gives 1 308 LUT6 to the
reduced decode itself. The layers' parts, mapped alone (`--top
gpu2d_layer` and `--top gpu2d_lay`): each `gpu2d_layer` 1 818 LUT6, four
RAMB36 (its row buffers) and seven DSP blocks (the six vertical products
and the (H - 1) x step product of its constants); `gpu2d_lay` 4 851 with
both, so its fetch, composer and blend about 1 200; the 16 registers'
read and write and the active copies in `gpu2d_scan` the rest, about
1 000. *Mapped together; the split
is from separate mappings, not a measurement of each part in place.*

*As first written the layers cost 7 613 LUT6 (30 866 in all, depth 13):*
the bilinear's horizontal pass and both blends computed `c0 (256 - w) +
c1 w` with two products a channel, as the engine does. Written as `c0 *
256 + (c1 - c0) w`, one product a channel and the same integer, the build
is 1 790 LUT6 smaller and a level shallower; the tests hold both forms to
the same reference, and the planted weight fault was moved to the new
form. *Folding the layer registers' write merge into each register's own
arm was tried and made the build 200 LUT6 larger; it was put back.*

**On the XC7A100T with the SoC's core** (*With the decoders*' estimate,
updated): 29 496 + ~12 800 = **~42 300 LUT6, 67 %** of 63 400, before
the memory controller and the boot ROM; block RAM 12 + 5 of 135 RAMB36,
DSP 49 of 240. A build that wants no layers saves 6 149 with `LAYERS` 0.
*Routed timing* below places and routes it.

### Routed timing

**Placed and routed**, the JPEG + MPEG-2 build — the one meant to sit
beside the RV64 core on this part — behind the seven-pin harness
`fpga/gpu2d_harness.v` (each clock's inputs shifted in from a pin of its
own, its registered outputs XORed onto another, as `frame_scanout`'s
timing harness does; the pins in `fpga/harness_fgg484.xdc` are
placeholders, no board), with 10 ns asked of `clk` and 16.026 ns
(62.4 MHz) of `pix_clk`:

```sh
reticle fpga ip/video/gpu2d/fpga/gpu2d_harness.v \
    ip/memory/ram_wrapper/rtl/ram_sdp.v ip/util/cdc_sync/rtl/cdc_sync.v \
    ip/memory/sdram_burst/rtl/frame_addr.v ip/video/dct8_common/rtl/*.v \
    ip/video/jpeg_dec/rtl/jpeg_dec.v ip/video/mpeg2_dec/rtl/mpeg2_vlc.v \
    ip/video/mpeg2_dec/rtl/mpeg2_mc.v ip/video/mpeg2_dec/rtl/mpeg2_dec.v \
    ip/video/gpu2d/rtl/gpu2d_arb.v ip/video/gpu2d/rtl/gpu2d_scan.v \
    ip/video/gpu2d/rtl/gpu2d_ycc.v ip/video/gpu2d/rtl/gpu2d_engine.v \
    ip/video/gpu2d/rtl/gpu2d_dec.v ip/video/gpu2d/rtl/gpu2d.v \
    --top gpu2d_harness --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints ip/video/gpu2d/fpga/harness_fgg484.xdc \
    --bitstream gpu2d.bit --timing-endpoints endpoints.txt --report
```

10 December 2026, a release build of the flow, twenty minutes and at
most 3.7 GB of memory each:

| | first build (`226e0d36`) | after the fixes below (`ede6710f`) |
|---|---|---|
| routed estimate, `clk` | 14.04 ns of 10 | **14.76 ns of 10** |
| routed estimate, `pix_clk` | 3.99 ns of 16.026 | **3.71 ns of 16.026** |
| latest path | inside `mpeg2_dec`: its bit window's count, through the skip computation, back into the count | inside `mpeg2_dec`: the bit window's count, through the motion vector's `dmag`, `delta`, `vsum` and wrap, into a predictor |
| the GPU's own latest, `clk` | **11.70 ns**, the engine: the blend's `256 - A` subtracted, multiplied and added into the packer | **11.29 ns**, `gpu2d_dec`'s read-burst end (`r_end`), from `mpeg2_dec`'s motion-compensation command outputs through the bridge's adder; the engine's latest **10.82 ns** |
| endpoints later than 10 ns | 1 210, 789 of them in `mpeg2_dec`'s `u_mc` | 790, 495 in `u_mc`, 51 in the engine |
| LUT6 (harness included) | 21 432 in the netlist | **21 856** in the netlist |
| flip-flops | 9 143 | **9 286** (8 379 `FDCE`, 893 `FDRE`, 14 `FDPE`), 368 of them the harness |
| block RAM | 3 `RAMB36E1` + 5 `RAMB18E1` | **4 + 5** |
| `DSP48E1` | 30 | **30** |
| distributed RAM | 133 `RAM32M`, 60 `RAM64M`, 4 `RAM32X1D`, 1 `RAM64X1D`, 49 `SRL16E` | the same, 33 `SRL16E` |
| the bitstream | 1 491 204 bits set; **every one decodes** back through the database, **0 unexplained**, and the arcs they select are **exactly the router's** | 1 457 564 bits set; **every one decodes, 0 unexplained, the arcs exactly the router's** |

**The part does not close at 100 MHz, and the reason is the MPEG-2
decoder, not the GPU.** Its own paths are the latest in both builds (and
not this package's to change). Between the builds the GPU's own latest
went from 11.70 to 11.29 ns, the engine's from 11.70 to 10.82: the
first build's three engine paths — the blend's `256 - A` in stage 4,
the horizontal pass's `256 - fx` in stage 2 (11.47 ns), and the frame
slot's product inside `frame_addr` on the way to every YUV row read
(11.33 ns) — are constants for a run or a command, now registered once
(`c3ab545d`; no clock moves). The engine's latest now is SCALE's vertical
sample in `S_T3` — the 16 x 30 product, the 32-bit `t_uy` and `t_v`, and
`qy + t_ya` into the multiplier's operand in one clock — which a wait
state between `S_T3` and the operand's write would split, at a clock a
destination row; the bridge's `r_end` starts in `mpeg2_dec`'s outputs and
would want the decoder's command registered first, which changes the
bridge's handshake. *Neither was done then: the brief allowed one fix
and one re-measurement. Both were done in version 4 (the wait state,
`S_T3A`; the command taken into a register and served the clock after),
and routed below.* The whole estimate moved the other way (14.04 to 14.76
ns), within the placer's variation from one netlist to the next on a
path the changes did not touch; placements under other seeds were not
tried.

**Version 4, placed and routed** the same way (the harness, the JPEG +
MPEG-2 build, now with `gpu2d_layer.v` and `gpu2d_lay.v` and the
default `LAYERS` = 1), 10 December 2026, about 20 and 23 minutes and at
most 4.4 GB each:

| | the layers as first written, S_T3's wait state and the bridge's register in | **with the layers' extra stage (`a96c7b3b`)** |
|---|---|---|
| routed estimate, `clk` | 15.18 ns of 10 | **15.00 ns of 10** |
| routed estimate, `pix_clk` | 3.86 ns | **3.72 ns** |
| latest path | inside `mpeg2_dec`, as before | inside `mpeg2_dec`: the motion vector's `dmag`, `delta`, `vsum` and wrap into a predictor |
| the GPU's own latest, `clk` | **12.86 ns**, the layers' horizontal pass (`h1g`): the row buffers' words, the neighbours chosen, their difference, product and sum in one clock | **11.38 ns**, the layers' blend into the packer (`pk`); the engine's latest **11.11 ns** (SCALE's vertical pass into `s4_px`) |
| the bridge | — | **no endpoint of `gpu2d_dec`'s own later than 10 ns**: the read-burst end (`r_end`, 11.29 ns at `ede6710f`) is summed from the new command register; the register itself is loaded from `mpeg2_dec`'s outputs at 10.29 ns at most |
| endpoints later than 10 ns | 1 189 | **948**: 502 in `mpeg2_dec`'s `u_mc`, 125 in the engine, 77 in the layers |
| LUT6 in the netlist (harness included) | — | 29 489 |
| `RAMB36E1` + `RAMB18E1`, `DSP48E1` | 12 + 5, 49 | 12 + 5, 49 |
| the bitstream | every bit decodes, **0 unexplained**, arcs **exactly the router's** | 1 943 914 bits decoded, **0 unexplained**, and the arcs they select **exactly the router's** |

So **the two local fixes did what they were for**: SCALE's row setup
(`S_T3`, the engine's latest at 10.82 ns before) no longer appears among
the engine's late paths, whose latest is now the vertical pass at 11.11
ns, and the bridge has no late path left. The layers' first form put a
new 12.86 ns path in; split by a register, the layers' latest is 11.38
ns. **The part still does not close at 100 MHz, because of
`mpeg2_dec`** (not this package's), whose path is unchanged within the
placer's variation (15.00 ns; 14.76 at `ede6710f`). *What the GPU's own
paths would give on their own — about 11.4 ns, 88 MHz — is a reading of
these endpoint lists, not a build without the decoder.*

**After the decoders' own timing fixes** (`mpeg2_dec`'s and `jpeg_dec`'s
READMEs: 9.28 and 9.03 ns placed alone), placed and routed the same
way, the command above with `gpu2d_layer.v` and `gpu2d_lay.v` added (the
default `LAYERS` = 1), each round's late endpoints read in full and
every GPU path among them changed, then routed again; 10 December 2026,
a release build of the flow, about twenty minutes a build, the placer's
default seed (2) unless the column says otherwise:

| | `29eb0682` (version 4 as it was) | round 1 (`f650abbc`) | round 2 (`eff781b5`) | **round 3 (`b07f8918`)** | round 3, seed 3 |
|---|---|---|---|---|---|
| routed estimate, `clk` | 11.15 ns of 10 | 11.17 | 10.61 | **10.15** | 11.39 |
| routed estimate, `pix_clk` | 3.72 ns of 16.026 | 3.62 | 3.68 | **3.76** | 3.99 |
| endpoints later than 10 ns | 126 | 101 | 26 | **8** | 16 |
| of them the GPU's own | 94: the layers' packer (`pk`, 10.94 ns) and line write (`ob_data`), the engine's `s4_px` (10.82), `ya` (10.51), `ch` (10.32), `r_p`, the layers' `t_bot`, two vertical-pass multiplier inputs | 62: the engine's packer (`wb_d` 10.98, `pk_d` 10.31) and horizontal pass into the multipliers (10.75), the layers' blends (10.24, 10.19), a layer's horizontal sums (10.22), `mul_a` (10.02) | 18: the engine's row buffer read addresses (10.47), `state` from SCALE's clip (10.25) | **none** | **none** |
| the rest | `mpeg2_dec`: `status` (11.15 ns), `st`, `mx`, `my`, `lv_level` | `mpeg2_dec`: `status` (11.17), `a_wq`, `st`, `lv_level`, `u_mc.outrow` (11 endpoints, 10.20, from the bridge's `r_lane`); `jpeg_dec`'s `pred0`, `pred2` (10.05) | `mpeg2_dec`'s `status` (10.61) | **`mpeg2_dec`'s `status`, 8 endpoints, 10.15 ns** | `mpeg2_dec`: `status` (8, 11.39 ns), `lv_level` (7, 10.39), `st` (10.10) |
| LUT6 in the netlist (harness included) | 29 382 | 28 883 | 28 923 | **28 882** | |
| flip-flops (`FDCE` + `FDRE` + `FDPE`) | 13 048 | 13 180 | 13 720 | **13 719** (12 520 + 1 170 + 29) | |
| `SRL16E`, `CARRY4` | 33, 2 307 | 33, 2 305 | 49, 2 302 | **49, 2 307** | |
| `RAMB36E1` + `RAMB18E1`, `DSP48E1` | 12 + 5, 49 | the same | the same | **12 + 5, 49** | |
| the bitstream: bits decoded, unexplained | 1 950 228, **0** | 1 913 090, **0** | 1 955 644, **0** | **1 961 760, 0** | 2 054 300, **0** |
| the arcs those bits select | **exactly the router's** | **exactly the router's** | **exactly the router's** | **exactly the router's** | **exactly the router's** |

Every GPU path that was later than 10 ns, latest first, and what was
done (each change is a commit on this branch; every test of *What is
checked* passed, unchanged, at each round's last commit — `f650abbc`,
`eff781b5`, `b07f8918` — and the first two commits were run against
the layer and the scaling tests alone):

| path | latest | the change |
|---|---|---|
| the layers' second blend and the packer's merge in one clock, into `pk` and `ob_data` | 10.94 ns | the blended pixel registered before the packer; then each blend in three stages, the difference, the product with the alpha and the sum (as two, the product and sum together, they were still 10.24 and 10.19) |
| the engine's vertical multiply-add into `s4_px`: the pipeline's advance into the multipliers' clock enable, the two cascaded blocks, the route back | 10.82 ns | the vertical pass's whole sum (22 or 23 bits a channel) is the register, so the flow can take it into the second block's output register (`PREG`), and the stage after reads the block directly. *That it did is a reading of the counts:* the round-1 netlist has 19 fewer `FDRE` than the one before, where these 67 bits in the fabric would have made it 48 more |
| SCALE's vertical sample into `ya`, `r_p` | 10.51 ns | `S_T3` registers `vy0 + mul_p` (`t_vq`), a new state `S_T3C` clamps it; bilinear's half pixel is taken off `vy0` once a command, so the sum has two operands |
| the clip's limits into `ch` (`S_C3`) | 10.32 ns | the two minima registered (`S_C3`) and compared a clock later (`S_C3B`) |
| the layers' first blend into `t_bot`, from the background register | 10.28 ns | as the second blend |
| the engine's horizontal pass into the vertical multipliers' inputs: two products a channel and their sum | 10.10 ns | one product a channel, `c0 * 256 + (c1 - c0) fx` (the layers' form, the same integer), the differences in stage 1; still 10.75 ns as one stage, so the products are registered (stage 2m) and summed the clock after |
| *round 1:* the blend's products from the vertical pass's output, their sum, and the packer, into `wb_d`, `pk_d` | 10.98 ns | the pixel's products with the alpha registered (stage 3a), beside the operand's; their sum the blended pixel's register (stage 4), which the packer reads |
| *round 1:* a layer's horizontal products and sums (`gpu2d_layer`'s `h0b`, `h1g`) | 10.22 ns | the products registered (stage C2), summed the clock after (C3) |
| *round 1:* `mul_a` from `cy` | 10.02 ns | none: not late in rounds 2 and 3, within the placer's variation |
| *round 2:* the generator's sample into the row buffers' read addresses: half a pixel subtracted, the clamp, the neighbour's index after the pixel's | 10.47 ns | half a pixel taken off `g_ux` when a row's run starts, so the sample is the register; the neighbour's index summed beside the pixel's, not from it |
| *round 2:* SCALE's clip (`k_i1`, `k_j1`) through `S_K4`'s decision into `state` | 10.25 ns | the two limits registered in a new state, `S_K3`, and compared in `S_K4` from the registers |

The bridge's `r_lane` into `mpeg2_dec`'s `u_mc.outrow` (10.20 ns, round 1
only) starts in this package: `rd_data` is a lane of `rbuf` chosen by
`r_lane`, and `mpeg2_mc` interpolates it in the same clock. It was not
late in rounds 2 and 3 and was not changed; registering `rd_data` would
move the bridge's word a clock against `rd_valid`.

**What is left: 8 endpoints, all `mpeg2_dec`'s `status`** — the aligned
window (`u_win.a`), through the state's skip and its comparison, into
`status`'s enable, 10.15 ns in this build (10.61, 11.17 and 11.15 in the
others; under 10 in the decoder placed alone, whose README has its
latest at 9.28). It is the decoder's, not this package's to change. **No
GPU endpoint is later than 10 ns in round 3**. Asked for 9.5 ns instead
(the same command with the period changed in a copy of the
constraints), the flow made what is by every count the same build — the
same estimate, the same 1 961 760 bits — and its list of endpoints later than 9.5 ns is
`mpeg2_dec`'s (`status`, `st` 9.83, `my`, `lv_level`) and **one of the
GPU's: `ld_addr` at 9.58 ns**, `S_T3B`'s row address (`s_base +
mul_p + qx2`, from the multiplier's product). So the GPU's own latest
in round 3 is 9.58 ns, a margin of 0.42 ns, within the placer's
variation; so a second placement of the same netlist was tried
(`--place-seed 3`). It came out at 11.39 ns, 16 endpoints
late, again **every one in `mpeg2_dec`** (`status`, `lv_level`, `st`)
and none in the GPU: the decoder's paths move by more than a nanosecond
from one placement to the next in this build, and the GPU's stayed
under 10 ns in both.

**What the registers cost.** In the engine, three clocks a run (the
pipeline is seven stages from four), so three a row of COPY, SCALE,
YUV_BLIT and BLEND (a row of a segmented COPY or BLEND each segment);
one a destination row of SCALE and YUV_BLIT (`S_T3C`); one a FILL,
COPY or BLEND command (`S_C3B`) and one a SCALE or YUV_BLIT (`S_K3`).
In the layers, six clocks a line (`H_ACTIVE` + 16, from + 10: *How it
runs*), against a line period of 1 282. *Throughput, measured* and
*What fits* give the measured effect. In resources, 500 fewer LUT6 (the
horizontal pass's one product a channel, in the engine, as the layers
had) and 671 more flip-flops, 16 more `SRL16E` (the stages' delayed
copies), the same block RAM and DSP blocks.

**Package 0.3.2, each decoder at its own layout**, placed and routed
the same way (the command above with `gpu2d_layer.v` and `gpu2d_lay.v`),
the harness now building JPEG at 24 x 40 and MPEG-2 at 23 x 18, as
`examples/rv64_soc` does, so the row loader has two `frame_addr`s and
the choice between them; 10 December 2026, a release build of the flow,
about 25 minutes, the default seed, once at 10 ns and once at 9.5:

| | 10 ns asked | 9.5 ns asked |
|---|---|---|
| routed estimate, `clk` | **10.67 ns** | 10.67 ns |
| routed estimate, `pix_clk` | 3.70 ns of 16.026 | 3.70 ns |
| endpoints later than asked | 9, **all `mpeg2_dec`'s** (`status` 8, latest 10.67 ns; `st`) | 31: `mpeg2_dec`'s `status`, `st`, `mx`, `my`, `lv_level`, and 4 of its `u_mc.outrow` (9.74 ns at most) from the bridge's `r_lane` (the path round 1 found, *round 1* above) |
| the GPU's own endpoints later than asked | **none** | none in the engine, the layers or the display; the four `outrow` paths start in `gpu2d_dec`'s `r_lane` |
| LUT6, flip-flops (`FDCE` + `FDRE` + `FDPE`) | 28 811; 13 722 (12 523 + 1 170 + 29) | the same netlist |
| `CARRY4`, `SRL16E`, `RAMB36E1` + `RAMB18E1`, `DSP48E1` | 2 308, 49, 12 + 5, 50 | the same |
| the bitstream | 1 943 102 bits decoded, **0 unexplained**, the arcs **exactly the router's** | the same bits, **0 unexplained**, arcs **exactly the router's** |

So the loader's choice of layout costs no late path: `ld_addr`, the
GPU's latest at 9.58 ns in round 3, is not among the endpoints later
than 9.5 ns here, and neither is anything that reads `m_dsel`, `m_sb` or
the `frame_addr`s. *That says the choice's paths are under 9.5 ns in this
placement; their own delay was not read out.* The estimate (10.67 ns
against round 3's 10.15) is `mpeg2_dec`'s `status`, as in every build
before, within the placer's variation (10.15 to 11.39 between seeds of
one netlist). Against round 3: 71 fewer LUT6 (MPEG-2 at 23 tiles across
instead of 40), 3 more flip-flops (`m_dsel`), one more `DSP48E1` (where
was not read). Asking 9.5 ns gave the same build bit for bit, as it did
in round 3.

**With the bridge's reads changed** (*MPEG-2 through the bridge,
measured*), 12 December 2026: the same command with `gpu2d_layer.v` and
`gpu2d_lay.v`, the default seed, 10 ns asked, a release build of the
flow, about seventeen minutes (4.2 GB resident when looked at), once. `mpeg2_dec`'s README
has this build at **9.89 ns** before (its *In `gpu2d`'s build, closed*,
default seed):

| | after the change |
|---|---|
| routed estimate, `clk` | **9.73 ns of 10**; `pix_clk` 3.74 ns of 16.026 |
| endpoints later than 10 ns | **none** |
| the latest | `mpeg2_dec`'s state `st` (its enable, 9.73 ns), as before the latest paths were the decoder's |
| the GPU's own latest | 9.12 ns, the layer's `l_sub0`; the bridge's latest 7.09 ns (`ended`), its read buffer `rbuf` 6.43, `mpeg2_mc`'s `outrow` from it 6.86 |
| LUT6, flip-flops (`FDCE` + `FDRE` + `FDPE`) | 28 462; 13 998 (12 663 + 1 306 + 29) |
| `CARRY4`, `SRL16E`, `RAMB36E1` + `RAMB18E1` | 2 326, 49, 12 + 5 |
| the bitstream | 1 938 474 bits decoded, **0 unexplained**, the arcs **exactly the router's** |

So the second doubleword's buffer costs no late path: its registers are
under 6.5 ns, and the build's estimate is within the placer's variation
of the one before (9.61 to 10.98 ns between seeds and rounds of these
netlists). *One seed only; the second was not run.*

**With the writes posted** (*Writes, posted*), 12 December 2026: the
same command, the default seed, 10 ns asked, a release build of the
flow, eighteen minutes, once:

| | with the write queue |
|---|---|
| routed estimate, `clk` | **9.06 ns of 10**; `pix_clk` 3.77 ns of 16.026 |
| endpoints later than 10 ns | **none** |
| the latest | `mpeg2_dec`'s state `st` (its enable, 9.06 ns), as before |
| the GPU's own latest | 8.86 ns, the layer's `p1g`; the engine's `ld_addr` 8.76; the bridge's latest 7.77 ns, the enable of `c_wdata`, the doubleword the queue hands the port |
| LUT6, flip-flops (`FDCE` + `FDRE` + `FDPE`) | 28 522; 13 445 (12 750 + 666 + 29) |
| `CARRY4`, `SRL16E`, `RAMB36E1` + `RAMB18E1`, `DSP48E1` | 2 345, 49, 12 + 5, 50 |
| distributed RAM | 203 `RAM32M`, 70 `RAM64M`, 12 `RAM32X1D`, 1 `RAM64X1D` |
| the bitstream | 1 956 568 bits decoded, **0 unexplained**, the arcs **exactly the router's** |

So the queue costs 60 lookup tables more than the build before it and
553 flip-flops fewer — the two collectors' five doublewords of registers
each are gone, and the two queues are distributed RAM — and no late
path: the bridge's latest is 7.77 ns. The estimate, 9.06 ns against 9.73,
is within the placer's variation, as before. *One seed only.*

What the figures are: the flow's delay model, fitted to Vivado's timer,
not a measurement on a part. How the estimate treats paths between the
two clocks was not examined, and the harness gives the flow no exception
for the crossings *The two clocks* argues are safe.


## What is checked

By `tests/ip_gpu2d.rs`, in simulation, release build, on the date
above. The memory model answers at random or shaped like the SDRAM, and
checks every clock that a request is held unchanged until its answer,
is aligned and in RAM, and reads only doublewords the test said the GPU
may read (the ring, the surfaces, the framebuffer). After a test's
commands, **every byte of memory** — a megabyte, not only the
destination — is compared with the reference renderer's, so a stray
write is caught as surely as a wrong pixel. The display's stream is
decoded at every pixel clock: every `de`, `hs`, `vs`, `sof` and `sol`
against the raster the parameters describe, and every active pixel
against the framebuffer as it was at the vertical blanking that frame
was taken at.

| claim | test | what it would not catch |
|---|---|---|
| ID, VERSION, SIZE, PARAMS; every writable register's bits and no more; a write by byte lanes; read-only and empty offsets ignore writes; VSYNC pends each frame, EN gates `irq`, W1C; FRAMES counts; through a 64-bit and a 32-bit slave port | `registers_say_what_they_are` | |
| FILL: every pixel phase and width 0 to 9 along a line, 40 random rectangles off every edge, wholly outside, and the largest rectangle there is, on a surface with an odd base and stride; the memory answering at once and stalling 40 % | `fills_clip_and_cover_every_lane` | |
| COPY of one surface onto itself in all eight directions and in none, rectangles up to 90 pixels wide across 60-pixel segments, shifts of one pixel each way, and copies between surfaces clipped on either side | `copies_overlap_in_every_direction` | two overlapping surfaces of different strides, which are not supported |
| the key, over overlapping copies and not | `copy_key_leaves_the_destination` | |
| SCALE up and down by integers and not (7→16, 16→7, 13→5, 20→41, 41→20 ...), 1:1, one pixel to many and many to one, the widest source the row buffer takes, the destination clipped at each edge and corner, the key with nearest; each with both filters | `scales_nearest_and_bilinear` | sources wider than 61 pixels — the row buffer is 64 in the tests (2048 by default) |
| errors 1, 2 and 3 halt with their code and offset, raise ERROR, write nothing more; RESET clears them and empties the ring on one edge; the next commands are right | `bad_commands_halt_and_reset_recovers` | |
| RESET while a write is out: nothing withdrawn, nothing written after, what was written is the fill's, the next commands right | `soft_reset_mid_blit_keeps_the_bus` | **it passed against the real reset bug described below the faults** — the stale commands that bug re-ran happened to set the same surfaces again; the previous row is what caught it |
| the display: every pixel of 30 frames each run, aligned, panned by one to three pixels, down by lines with a stride wider than the line, a wrapping ring, off; each frame shown with the configuration committed; at a pixel a clock and one in two | `display_shows_every_pixel` | |
| double buffering by FLIP with WAIT: every frame shown is a whole finished picture, in order, all of them shown; WAIT_VSYNC waits; the CPU committing at random instants shows from the next frame and stays | `flips_only_at_vsync` | |
| the margin above, no line late at 4 and at 2 lines buffered with the other master at 10 %, UNDERRUNS and PEND agreeing with the test's own timing of every line | `scanout_margin_under_sdram_bandwidth` | a whole 1280-line frame (`full_size_frames_measured` runs those); the real controller |
| blending (*Blending*): COPY in place in all eight directions and across segments, COPY from another surface clipped anywhere, SCALE nearest with a key and bilinear, up and down, clipped; BLEND apart, into its own second source, from a first source overlapping the destination, three wider than a segment; alphas 0, 1, 2, 127, 128, 254, 255 and random; every byte; the memory answering at once and stalling 40 % | `blends_mix_every_byte_right` | BLEND from a second source overlapping the destination other than exactly, which is not supported; a blended YUV_BLIT (the crossfade test has one) |
| a crossfade: two JPEG pictures decoded through the GPU, converted into two surfaces, nine BLENDs (alpha 0 to 255) into the back buffer each with FLIP and WAIT, and a last frame by COPY and a YUV_BLIT with alpha 100; every frame shown one of the ten as the reference makes them, whole, in order, none skipped | `a_crossfade_between_two_jpegs_plays` | keys, clipping and overlap, which the test above covers |
| YUV_BLIT's row loader overlaps its reads with its conversion: a row load within `8 n + 58` clocks at 4:2:0 and 4:4:4, partial chunks at both ends, and the loader planted serial breaking it | `yuv_rows_overlap_fetch_with_conversion` | a loss of overlap only on slow memory, where the reads bound a row anyway |
| the full-size figures of *Throughput*, every byte of each command compared | `full_size_frames_measured` (ignored: about half an hour, two at a time) | a decoder's own traffic beside the blit (the stand-in decoder makes none) |

The decoders, by the same file (*The decoders*). A **probe** copies
each picture's planes out of the memory model in the clock the engine
takes it, through the frame layout written again in the test; the
reference renderer converts and scales that copy, so every byte
YUV_BLIT writes is held to *The colour conversion* exactly, and the copy
itself is held to **ffmpeg's decode** of the same file (committed beside
it): within 2 for JPEG and 3 for MPEG-2, each decoder's own tolerance
(their READMEs), and by md5 for H.264, which is bit exact. Every write
on the master port is checked for who made it — a decoder's only inside
its own frame region, nothing else inside any — and the regions are
then left out of the byte-for-byte comparison, which still covers
every other byte of memory.

| claim | test | what it would not catch |
|---|---|---|
| JPEG through the GPU: grey at 27x19, 4:2:0 at 37x21, 4:2:2 in ffmpeg's and cjpeg's layouts, 4:4:4 in both, a four-picture Motion JPEG stream through three slots; three blits a picture — 1:1, a crop scaled bilinearly, a quarter scaled up off the surface's left and bottom edges — in all four matrices; the stream's end; PIC_SIZE, PIC_INFO, PEND.PIC; the memory stalling three clocks in ten | `jpeg_images_decode_through_the_gpu`: 10 pictures, every one within 1 of ffmpeg | pictures wider than 48; a crop origin (JPEG has none) |
| MPEG-2 through the GPU — I, P and B pictures shown out of decoding order, and a size of whole macroblocks plus a part — with a Motion JPEG stream decoding beside it, the two waited for in turn; order counts; the end | `mpeg2_streams_decode_through_the_gpu`: `ipb_64x48`, `odd_40x24`, and the four JPEG pictures beside each | an ordering fault the timing here never exposes |
| a video played: each MPEG-2 picture blitted into the back buffer scaled to the panel, its slot given back, FLIP with WAIT; every frame shown from the first flip on is one of the pictures as the reference renders it, whole, in order, none skipped, and every pixel of the stream what memory held | `a_video_plays_with_flip_between_frames` | |
| a refused stream halts with error 5, `DEC_ERR` the decoder and status, DECERR and ERROR pending, nothing after it drawn; RESET clears the decoder; the next image decodes | `a_refused_stream_halts_with_the_decoders_status`: a progressive JPEG, an MPEG-1 stream | a refusal after a picture of the same stream |
| a decoder not built (error 4) — and with none built, opcode 0x10 — and a slot not held (error 6), through YUV_BLIT and DEC_RELEASE | `a_decoder_left_out_and_a_bad_slot_halt`, `bad_commands_halt_and_reset_recovers` | |
| JPEG and MPEG-2 each at its own layout at once (JPEG 2 x 3, MPEG-2 5 x 2, `DEC_TW` x `DEC_TH` 2 x 2, all with different `FRAME_ROWS`): `ipb_64x48` beside the four-picture Motion JPEG, their YUV_BLITs interleaved, each picture read from its slot at its decoder's layout against ffmpeg's, every blit byte for byte, each decoder writing only inside its region at its own slot size, slots past the first used by both; `DEC_LAYOUT` the largest (5 x 3, from two decoders), the three words each decoder's, H.264's zero | `two_decoders_each_at_its_own_layout` | H.264's leg of the loader's choice (not built there); rows and tile quads beyond the second, which these pictures never reach; timing |
| all three decoders built at three layouts: it elaborates and the four registers say them | `three_layouts_elaborate_and_say_so` | anything decoded |
| the conversion's constants are the formulas; the narrowing's division and that it has no ties | `the_colour_constants_are_the_formulas` (no simulation) | |
| the display's margin with JPEG and MPEG-2 built and MPEG-2 decoding and blitting beside the drawing | `scanout_margin_with_the_decoders_running` | a decoder's worst case at full size |
| MPEG-2's clocks a picture and a macroblock through the bridge against four memories, and where the bridge's clocks went; every picture against ffmpeg's decode (*MPEG-2 through the bridge, measured*) | `mpeg2_pace_measured` (ignored: two and a half minutes in a release build) | a change of pace: it prints and asserts none; a full-size stream |
| JPEG's and H.264's clocks an MCU or a macroblock the same way, and all three on `sdram_burst` itself behind a test bridge, every doubleword the controller reads back held to what was written (*Writes, posted; JPEG and H.264 through the bridge, measured*) | `jpeg_pace_measured`, `h264_pace_measured`, and the `Controller` rows of all three (ignored) | a change of pace; the controller at 166 MHz, or beside the display |
| the bridge's ordering, from outside and on every video test: when a decoder's read command is taken, every doubleword it gave its port 0 in an earlier clock has been written on the master port | every test that decodes (the `Order` probe) | a read and a write given in the same clock, which the two ports leave unordered and so does the bridge |
| the write queue full: JPEG with every write answered 40 clocks after it is seen, the queue seen holding 32, the picture and its blits still right | `jpeg_decodes_with_its_write_queue_full` | a queue deeper than 32 |
| H.264, Constrained Baseline: I and P pictures and a cropped one (30 x 18 of 32 x 32), every frame's md5 ffmpeg's, PIC_SIZE the cropped size, the blits byte for byte | `h264_streams_decode_through_the_gpu` (ignored: 27.6 s in a release build), run on 10 December 2026: `intra_32x32_qp26`, `p_32x32_dump`, `crop_30x18`, **10 frames, every one ffmpeg's** | a crop with a left or top offset: no stream here has one; the rest of the Baseline corpus, which `h264_dec`'s own tests decode |

**Against deliberate faults**: `the_bench_catches_deliberate_faults`
makes each of these one-line changes to the sources in memory and
requires the check named to fail, on every run of the tests:

| fault | check | what said so |
|---|---|---|
| COPY never goes backwards | copies | "1499 bytes of memory differ" |
| COPY clipped a pixel past the destination's right edge | copies | "24 bytes of memory differ" |
| FILL's left clip a pixel short | fills | "454 bytes of memory differ" |
| a run's last doubleword never written | copies (fills until FILL stopped using the pipeline, below) | "881 bytes of memory differ" (fills said "675 ..." before) |
| FILL's last doubleword of a line written whole | fills | "387 bytes of memory differ" |
| the key compared with the right-hand neighbour | copy key | "14 bytes of memory differ" |
| nearest samples at the left edge, not the centre | nearest scales | "1364 bytes of memory differ" |
| bilinear green not rounded | bilinear scales | "1535 bytes of memory differ" |
| the row cache never misses | bilinear scales | "120 bytes of memory differ" |
| the ring wraps a line late | display | "frame 21: pixel (0, 7) is 0x74f2, not 0xa57e" |
| the pan's pixel phase ignored | display | "frame 5: pixel (0, 0) is 0xa57e, not 0x0421" |
| a commit taken at any line, not at vsync | flips | "clock 424: a read of 0x80040540, which the GPU had no business reading": switched mid-frame, the fetch ran past the buffer. With that check widened by hand, once, the pixel check said "frame 5: pixel (0, 8) is 0x89c8, not 0x1f8e": a frame torn at line 8 |
| FLIP's wait does not wait | flips | a frame's pixel wrong: the engine drew into the buffer being shown |
| a reset leaves the ring's tail | bad command | "after the reset STATUS 0x9, CMD_HEAD 0x10, CMD_TAIL 0x50" |
| the arbiter serves the engine first | margin, 2 lines, other master 10 % | "frame 2: pixel (440, 2) is 0xaea4, not 0xac70": a line shown before it was fetched |
| the blend's weight a step short (alpha 255 is not the source) | blends | "370 bytes of memory differ" |
| the blend's green not rounded | blends | "2431 bytes of memory differ" |
| the key ignored when blending | blends | "69 bytes of memory differ" |
| the operand pixel from the next lane | blends | "6609 bytes of memory differ" |
| BLEND's next segment read from the second source's line | blends | "477 bytes of memory differ": only BLENDs wider than a segment reach it, which is why the test has three |

*The commit fault was first written to take only the base at a line
event. It was "caught" — but because the display, whose enable it did
not take, never came on, not because any frame tore; a look at the
frames the test recorded showed it, and the fault now takes the whole
configuration.*

The reset fault is the shape of a real bug found while writing this:
the engine left reset a clock before the ring's tail was cleared, saw
head 0 against the old tail, and fetched stale commands.
`bad_commands_halt_and_reset_recovers` found it (STATUS read BUSY after
the reset).

`the_video_bench_catches_deliberate_faults` does the same for the
decoders' part, on every run (the five "two layouts" faults on the
build `two_decoders_each_at_its_own_layout` uses, JPEG and MPEG-2 each
at its own layout, since the one-layout build has no choice to break;
their messages are from the run of 10 December 2026, package 0.3.2):

| fault | check | what said so |
|---|---|---|
| 4:2:0's kept chroma row taken for any luma row | JPEG | "4019 bytes of memory differ" |
| 4:2:x chroma always from the first half of its doubleword | JPEG | "2200 bytes of memory differ" |
| the 4:2:0 chroma row not halved | JPEG | "4391 bytes of memory differ" in the run of 0.3.2 (4499 when this table was first written, before the timing rounds moved the engine's clocks) |
| full range converted with limited range's luma offset | JPEG | "3845 bytes of memory differ" |
| green narrowed to six bits without rounding | JPEG | "1179 bytes of memory differ" |
| a picture offered in the clock it rises, its last burst unwritten | the JPEG test as it stands (stalling memory) | "16 bytes of memory differ": the 4:4:4 image's last Cr row (31 bytes in the run of 0.3.2; 77 with the write queue) |
| port 1 hands over the word in the next lane | MPEG-2 | "ipb_64x48 picture 1: 214 from ffmpeg's decode": the first P picture |
| port 1 asks for a doubleword with nowhere to put its answer (added 12 December 2026 with the second doubleword's buffer) | MPEG-2 | "no interrupt in 5000000 clocks (STATUS 0x11, PEND 0x26)": a reference's words lost, the decoder waits for ever |
| a picture offered with its last rows still in the write queue (added 12 December 2026 with the queue, as are the four after it) | JPEG, writes slow | "66 bytes of memory differ" |
| a read command taken with writes queued | MPEG-2 | "decoder 1 had a read command taken with 623 of its doublewords written of 624 gathered": the `Order` probe; the pictures were right |
| a burst's beats taken with the write queue full | JPEG, writes slow | "ff420_37x21_q5: 246 from ffmpeg's decode" |
| a run of writes goes on with the head's data again | JPEG, writes slow | "ff420_37x21_q5: 156 from ffmpeg's decode" |
| a write's third lane gathered into its second | JPEG | "ff420_37x21_q5: 241 from ffmpeg's decode" |
| DEC_RELEASE never reaches the decoder | Motion JPEG | "no interrupt in 600000 clocks": the fourth picture never comes with three slots held |
| the bitstream's bytes from the wrong end of each doubleword | JPEG | "PIC_INFO 0x200": the stream ended with no picture |
| MPEG-2's rows read at JPEG's layout | two layouts | "10027 bytes of memory differ" |
| MPEG-2's slot placed at JPEG's `FRAME_ROWS` | two layouts | "13557 bytes of memory differ" |
| the layout chosen by the decoder of the command before (kept from the first) | two layouts | "13322 bytes of memory differ" |
| every decoder built at `DEC_TW` x `DEC_TH` | two layouts | "14 bytes of memory differ": the pictures, decoded at the wrong layout and read at the right one, are the same garbage to the reference and to the engine, and only where the wrong layout's writes landed on what a blit reads does it show; a narrow catch |
| `DEC_LAYOUT_MPEG2` reads JPEG's word | two layouts | "DEC_LAYOUT_MPEG2 reads 0x70302, not 0x60205" |

The early-offer fault is the bug *The decoders* describes, put back. On
the quick memory and three images it passed: whether the engine takes
the offer in that one clock with a write still out depends on the
memory's timing. It is checked on the run that found it — the JPEG
test's seven images on the stalling memory — and that it fails there is
all this says: *a fault this timing-dependent could pass a run with
other timing.*

**The layers, FX and JPEG's scale** (version 4), by the same file. The
display client compares every pixel of every frame with the reference's
frame for the configuration read out of the display at that frame's
vertical blanking (`Layers::pixel`, *The arithmetic* of *Display layers*
written again), and the layer tests hold the sequence of configurations
the frames were shown with to the sequence the CPU committed:

| claim | test | what it would not catch |
|---|---|---|
| the layers, 29 configurations a frame or more each on a 32 x 16 raster: 1:1 nearest and bilinear (their frames **equal pixel for pixel to the old scanout's** of the same picture), a quarter and a half pixel of pan, zoom 2x, 8x and 0.5x from fractional origins and past the right and bottom edges, different steps across and down off the left edge, layer 1 over layer 0 at alpha 128, 0 and 255 off its top left, layer 0 at alpha 100 over the background, either layer alone, neither, the display off; a pan by sub-pixel steps and a zoom about a point a frame each; a crossfade by layer 1's alpha; once, a configuration written and not committed; 40 frames, every pixel, each configuration shown in order, none skipped, the uncommitted one never; no line late | `layers_show_every_pixel_frame_by_frame` | surfaces wider than 40 pixels; the panel's size (the margin tests) |
| SCALE with FX: 40 random, origins from three pixels before the rectangle to three past, steps 1/8 to 3, both filters, keys, alphas, clipped; and six SCALEs each drawn without FX and with FX given its integer form, both filters; every byte, on the quick and the stalling memory | `scales_from_sub_pixel_origins_and_steps` | sources wider than 61 pixels |
| the album: two JPEG photographs (128 x 96 and 64 x 48) decoded through DEC_START at scale 1, **offered at 64 x 48 and 32 x 24** and within 3 and 1 of ffmpeg's pictures averaged 2 x 2; YUV_BLITs of both and a 20 x 15 thumbnail by YUV_BLIT with FX, every byte; then 17 configurations on the layers a frame each — the first faded in from the background, panned by (3/16, 3/32) of a pixel a frame, zoomed in about the screen's centre to 1.33x, the second crossfaded over it at 1.5x, the first taken away — every pixel of 29 frames, each configuration in order | `a_photo_album_pans_zooms_and_crossfades` | a reduced picture wrong by less than the tolerance (6; `jpeg_dec`'s own tests hold its reduced decode to its model exactly); scales 2 and 3 through the GPU (the decoder's tests cover them; the field is the same two bits) |
| the margin: one layer at 1x and two at 2x at 100 MHz with the blitter running, no line late, every pixel right; the table of *What fits* | `layers_margin_under_sdram_bandwidth`; `layers_margin_measured` (ignored) | a whole 1 280-line frame |
| `LAYERS` 0: SCAN_CTRL's LAYERS and every layer register read zero; every layer register as wide as it says, a byte lane at a time | `registers_say_what_they_are` | |

`the_layer_bench_catches_deliberate_faults`, on every run:

| fault | check | what said so |
|---|---|---|
| the layers' horizontal fraction truncated | layers (quick) | "frame 5: pixel (0, 0) is 0x8569, not 0x8d09" |
| the vertical position stepped by the horizontal step | layers | "frame 9: pixel (5, 2) is 0xba95, not 0x8b5a" |
| layer 0 blended with layer 1's alpha | layers | "frame 4: pixel (0, 0) is 0x5aa5, not 0x3465" |
| the layers' registers taken at every line, not latched at vsync | layers | "frame 4: pixel (0, 2) is 0xa2d3, not 0x886d": a frame torn at its third line |
| the bilinear weight off by one (`fx + 1`) | layers | "frame 5: pixel (2, 0) is 0xcced, not 0xccee" |
| FX's horizontal origin dropped | sub-pixel scales | "3164 bytes of memory differ" |
| SCALE's nearest sample not clamped to the rectangle | sub-pixel scales | "a write of x in a lane it writes": a sample from past the row buffer's load |
| DEC_START's scale never reaches the decoder | album | "the GPU halted: STATUS 0x50b, ... DEC_ERR 0x8": the whole 128 x 96 picture refused by the 64 x 64 layout |

*The commit fault was first written as the scanout's is (the
configuration taken at the first line event after a COMMIT, COMMIT then
cleared). It was "caught", by the sequence check — but because it never
set the layer mode, so the layers never showed at all, not because a
frame tore. Rewritten to take the layer registers at every line event,
it fails on the pixel of a torn frame.*

What a new test would not catch, besides the table's column: the
composer's timing at the panel's raster is checked only by the margin
runs, whose frames have 24 lines; the album's photographs are small;
nothing here decodes a photograph large enough to need a reduced scale
to fit the panel-sized layout (the layout is 64 x 64 in the tests).

Quoted, not measured: the W9825G6KH's timings in the SDRAM model (CAS
latency 3, tRP and tRCD 2 clocks at 100 MHz, a refresh every 7.8 µs);
that MIPI DSI video mode carries a timed raster as sync events and
pixel packets; the panel's blanking, which is assumed.

Not proved:

* anything on a part, or with a DSI client, or in the SoC;
* the master port against the SoC's arbiter, the real SDRAM controller
  or a bridge to it — the SDRAM model is a model;
* the display's margin over a whole 720 x 1280 frame with the decoders
  running (24-line frames stand in; `full_size_frames_measured` runs
  whole frames, but with a stand-in decoder that makes no traffic);
* the crossings against metastability and bus skew, which are argued
  above and cannot be simulated;
* the layers over a whole 720 x 1280 frame (24-line frames stand in),
  or on a panel; two layers at 1x at 166.7 MHz hold in those frames
  with 58 clocks a line to spare, which is arithmetic for 1 280 lines;
* timing at 100 MHz: the JPEG + MPEG-2 build routes at 15.00 ns
  (*Routed timing*), MPEG-2's decoder its latest path and the GPU's own
  at 11.38.

## Not done

* **A row load overlapped with the run before it.** Tried for nearest
  and taken out, slower (*A row's load beside the run before it: tried,
  measured, taken out*); what follows was written before it. The loader now
  overlaps its own reads with its conversion, and keeps 4:2:0's chroma
  row (*How YUV_BLIT runs*), but a row's load and the run that writes
  the row before it still take turns. Overlapping them wants a third row
  buffer for bilinear (both are read by a run), the engine's port shared
  between the loader's reads and the run's writes, and at 100 MHz it
  would buy little: the memory, not the engine, is the bound there
  (*Throughput*). At 166.7 MHz it is the next change if full-size video
  needs more than *Throughput* measures.
* **Interpolated chroma** (and siting told apart): replication only,
  above.
* **Scanning a decoded picture directly** without a blit (what
  `frame_scanout` does), the cheaper path for full-screen video at 1:1:
  it would save the blit's every write and read.
* **The colour description from the stream** (MPEG-2's
  sequence_display_extension, H.264's VUI): the matrix is the
  program's choice.
* **A decoder's frame region below its decode window**: the CPU can
  read the slots, but nothing stops it writing them.
* **A valid/ready output** for a command-mode DSI client.
* **Horizontal wrap**, rotation, per-pixel alpha, lines and text: none
  were asked for. A global alpha is done (*Blending*); a per-pixel one
  would want a surface format with alpha, which RGB565 has not.
* **More than one request in flight** on the master port: the port's
  shape forbids it, and the SDRAM bridge has to make up for it. It is
  now what bounds MPEG-2 and H.264 against the memory: each prediction
  row is a fresh read, one at a time (*Writes, posted*'s *What is
  left*); a bridge to `sdram_burst` that kept one read in the
  controller at a time measured twice the model's clocks a read, and
  `sdram_dw_bridge`, which reads the next lines ahead, 6.6 clocks a
  doubleword on MPEG-2 (*On `sdram_burst` itself*).
* **The display reading the ring of lines past `SCAN_WHI` mid-line**:
  a line must not cross it.
* **Timing at 100 MHz** for the build with JPEG and MPEG-2: *Routed
  timing* says where it is and what is late (15.00 ns, `mpeg2_dec`; the
  GPU's own latest 11.38 ns).
* **For the layers**: a step of 2 or more (zoom below 0.5x); horizontal
  or vertical wrap of a layer's surface (a ring, as SCAN_WLO/WHI give the
  scanout); a FLIP that sets a layer's base (FLIP sets SCAN_BASE, which
  the layer mode ignores, though its COMMIT takes the pending layers
  too); more than two layers; per-pixel alpha; a fetch that skips a
  bilinear row whose weight is 0 (at 1:1 bilinear reads one row a line
  as nearest does, so only a frame's first line pays); 0.5x within the
  memory (*What fits*).
