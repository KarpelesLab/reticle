# `gpu2d`

A basic 2D GPU for a 32- or 64-bit system: it fills, copies and scales
rectangles of RGB565 surfaces in system memory, from a command ring it
fetches itself, and shows a framebuffer on a panel with pan, wrap and a
flip at vertical blanking, as a pixel stream with timing. Written for
the board this library's video work aims at ("rui30": an XC7A100T, a
W9825G6KH SDR SDRAM, a 720 x 1280 portrait MIPI DSI panel whose DSI
client lives in another repository) and for
[`examples/rv64_soc`](../../../examples/rv64_soc/README.md), with the
video decoders to plug into it later (*Plugging in the decoders*).

```text
             slave port ──► registers ──► CTRL, CMD_*, SCAN_*, PEND/EN ──► irq
                               │
     ┌─────────────────────────┴───────────────────────────────────────┐
     │  gpu2d_engine: command fetch ─► clip ─► row loads ─► 5-stage run │
     │     (FILL, COPY, SCALE, FLIP, WAIT_VSYNC, FENCE)       │ writes  │
     │                                                         ▼         │
     │  gpu2d_arb: scanout first, then the engine (decoders later) ─────┼──► master port
     │                                                         ▲         │
     │  gpu2d_scan: LINES line buffers ◄─ fetch, a frame event at vsync  │
     └──────────────── clk │ pix_clk ─────────────────────────────────────┘
                           ▼
              timing generator ─► vid_de, vid_hs, vid_vs, vid_sof, vid_sol, vid_pixel
```

**Nothing here has been on a board, nor in the SoC, and no panel has
shown a picture from it.** What is proved is what `tests/ip_gpu2d.rs`
checks in simulation — against a model of the CPU, a model of memory and
a decoder of the pixel stream, every byte of memory and every pixel
compared with a reference renderer written from this file — and what
the FPGA flow reports. *What is checked* at the end says which is which.

| file | |
|---|---|
| `rtl/gpu2d.v` | the device and the package's `top`: register file, interrupt, the three blocks wired together |
| `rtl/gpu2d_engine.v` | the command processor and the drawing datapath |
| `rtl/gpu2d_scan.v` | the display: line buffers, their fetch, the timing generator, the two clocks |
| `rtl/gpu2d_arb.v` | the memory arbiter, for any number of clients |

It depends on `ram_wrapper` (`ram_sdp`, for the line and row buffers)
and `cdc_sync` (its one synchroniser).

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
| `0x04` | `VERSION` | R | `[15:0]` interface version, `0x0001` (0.1) |
| `0x08` | `CTRL` | R/W | `[0]` RUN: the engine may fetch commands. Write `[1]` = 1: RESET the engine (below); reads 1 until it is over |
| `0x0C` | `STATUS` | R | `[0]` BUSY: a command is in hand or the ring is not empty; `[1]` HALTED on an error; `[2]` WAITING in FLIP or WAIT_VSYNC; `[3]` COMMIT pending (as `SCAN_CTRL[1]`); `[4]` the frame being shown is on; `[9:8]` the error code |
| `0x10` | `PEND` | R / W1C lanes | `[0]` CMD: a FENCE was reached; `[1]` VSYNC: a frame event; `[2]` FLIP: a commit was taken; `[3]` ERROR: the engine halted; `[4]` UNDERRUN: a line was not fetched in time. Sticky; cleared by writing ones. An event in the clock of the write stays pending |
| `0x14` | `EN` | R/W lanes | `[4:0]`: the PEND bits that drive `irq` |
| `0x18` | `CMD_BASE` | R/W lanes | `[AW-1:3]` the ring's first byte |
| `0x1C` | `CMD_SIZE` | R/W lanes | `[15:3]` the ring's size in bytes, a multiple of 8, 8 to 65 528 |
| `0x20` | `CMD_HEAD` | R | `[15:3]` the offset of the next doubleword the engine will fetch |
| `0x24` | `CMD_TAIL` | R/W lanes | `[15:3]` the offset one past the last doubleword the program wrote |
| `0x28` | `FENCE` | R | `[31:0]` the value of the last FENCE reached |
| `0x2C` | `ERR_AT` | R | `[15:3]` the offset of the command the engine halted on |
| `0x30` | `SCAN_CTRL` | R/W | `[0]` ENABLE (pending); write `[1]` = 1: COMMIT the pending display configuration at the next vertical blanking; reads 1 until it is taken (writing 0 does nothing) |
| `0x34` | `SCAN_BASE` | R/W lanes | `[AW-1:1]` pending: the byte address of the first pixel of line 0. Even: a pixel's worth of horizontal pan |
| `0x38` | `SCAN_STRIDE` | R/W lanes | `[15:3]` pending: bytes from a line to the next, a multiple of 8 |
| `0x3C` | `SCAN_WLO` | R/W lanes | `[AW-1:3]` pending: the ring of lines starts here |
| `0x40` | `SCAN_WHI` | R/W lanes | `[AW-1:3]` pending: and ends here (exclusive). No wrap unless `SCAN_WHI > SCAN_WLO` |
| `0x44` | `SCAN_CUR` | R | `[AW-1:1]` the base the frame being shown was taken with |
| `0x48` | `FRAMES` | R | `[15:0]` frame events since reset; wraps |
| `0x4C` | `UNDERRUNS` | R | `[15:0]` lines late since reset; stops at 65 535 |
| `0x50` | `SIZE` | R | `[15:0]` `H_ACTIVE`, `[31:16]` `V_ACTIVE` |
| `0x54` | `PARAMS` | R | `[7:0]` `AW`, `[11:8]` log2 `LB_PIX`, `[15:12]` log2 `LINES`, `[23:16]` `DW` |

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
0, on the same edge. It waits for the engine's request on the master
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
| `0x05` | SCALE | 3 | w0 `[8]` KEY (nearest only), `[9]` BILINEAR, `[31:16]` key colour; w1 the destination rectangle; w2 the source rectangle |
| `0x06` | FLIP | 1 | w0 `[8]` WAIT, `[63:33]` the new display base (bit 32 is ignored) |
| `0x07` | WAIT_VSYNC | 1 | |
| `0x08` | FENCE | 1 | w0 `[63:32]` a value |
| others | — | 1 | the engine halts with error 1. `0x10` to `0x1F` are reserved for the decoders (*Plugging in the decoders*) |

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
| 2 | SCALE: the source is wider than `LB_PIX - 3` or higher than 16 383 |
| 3 | SCALE: the source rectangle is not inside the source surface |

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

## The display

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

## Memory

**One master port, one request at a time.** Inside, `gpu2d_arb` takes
the lowest-numbered client asking when the port is free, copies its
request into the port's registers and holds it to `m_ready`: client 0
is the display's fetch, client 1 the engine. A request is never changed
or withdrawn before its answer, whatever the clients do (a reset
included). The registered hand-over costs a clock: a transfer is at
least two.

The display asks only while a line buffer is free: in step with the
raster that is one line's fetch a line period, and the engine gets
every clock the display leaves; a display that has fallen behind asks
all the time and holds the engine off until it catches up (*The
display's margin* measures both). Both are reads of whole
doublewords and writes under their lanes, aligned.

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
must have none late.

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
86 MB/s and the CPU's tenth.

*Slack* is the clocks between a line's last word and the event it was
due at; *ahead* the lines wholly fetched beyond the one due, at that
moment. The display alone takes 181 doublewords a line — **at 4 clocks
each, 724 of the 1282, 56 % of the memory's time at 100 MHz: 86 MB/s**
of the part's 200. What is left goes to the engine and the CPU.

What these figures are not: the SDRAM model is this file's reading of
the part and of a bridge that does not exist yet; the real controller
(`sdram_burst`) measured 98.5 % of the bus for one client's sequential
16-word bursts (its README), and nothing here has been run against it.
The figures for 1280 lines are the 24-line figures, not a measurement of
a whole frame.

## Plugging in the decoders

**Not built this round; designed for.** The video decoders
(`h264_dec` behind `h264_accel` today; `jpeg_dec` and `mpeg2_dec` to
come) are to belong to the GPU, not the CPU: the GPU starts a decode,
waits for a picture, converts it to RGB565, scales it into a
framebuffer rectangle and releases the slot. What that needs, and where
it goes:

* **A client of the arbiter per decoder.** `gpu2d_arb` takes any
  number of clients (`NC`), and a client port has `h264_accel`'s
  master-port handshake: request/ready, 64-bit data with byte lanes,
  one at a time, held to its answer. It takes a doubleword address
  (`m_addr[AW-1:3]`) where `h264_accel` drives a 64-bit byte address,
  which is wiring. A decoder joins as client 1, ahead of the engine and behind
  the display, and the engine moves to the last number. The decoder's
  traffic is bounded by its own speed; the display's priority is
  unchanged, so its margin above is what is left *after* the decoder's
  share is taken as part of "another master" — the measurement to
  repeat when one is plugged in.
* **Control from the command ring**, opcodes `0x10` to `0x1F`
  (reserved; error 1 today):

  | op | name | what |
  |---|---|---|
  | `0x10` | DEC_START | a decoder's bitstream address and length, LAST: what `h264_accel`'s BS_ADDR, BS_LEN and CTRL.START do |
  | `0x11` | DEC_WAIT | wait until the decoder offers a picture; latch its slot (its DISP) |
  | `0x12` | YUV_BLIT | a picture in a frame slot to a destination rectangle: the slot's crop rectangle, the destination rectangle, nearest or bilinear, the matrix |
  | `0x13` | DEC_RELEASE | give the slot back (its RELEASE) |

  The decoder's registers become the GPU's to drive, over an internal
  port, so the CPU sees one device; the decoder's interrupt becomes a
  PEND bit.
* **YUV_BLIT is a different row loader, and the rest of the datapath
  is unchanged.** A source row is fetched from the decoder's tiled
  4:2:0 layout — `frame_addr`'s formula, which `h264_accel`'s README
  writes out for a program: tile lines of 32 bytes, four doublewords,
  consecutive tiles in other banks — luma and the chroma row it pairs
  with, converted by `ycbcr_rgb` (`frame_scanout`'s, instantiated, with
  its integer arithmetic held to ffmpeg's within one) with the chroma
  replicated, and written into the row buffers as RGB565. From the row
  buffers on, the scaler, packer and writes are SCALE's. The row
  buffers' tags would carry the slot as well as the row.
* **Cost, to be measured then:** a 720 x 1280 picture at 30 frames a
  second is 27.6 Mpixel/s through a pipeline that takes one a clock;
  its reads are four doublewords a tile line (a sequential run broken
  at every tile, so each fourth read pays a new burst in the model
  above) and its writes 2 bytes a pixel, which beside the display's 86
  MB/s is more than 200 MB/s holds at 100 MHz — the same arithmetic
  that made `frame_scanout`'s README conclude 720p60 output wants a
  166 MHz SDRAM clock. A decoded picture shown 1:1 without a blit
  (scanning the YUV slot directly) is what `frame_scanout` does, and
  is the cheaper path for full-screen video.

## Integration

What a SoC needs to give it, `examples/rv64_soc` first:

* A 4 KiB decode window for the slave port, decoded on every address
  bit as that SoC's other devices are, and a PLIC source for `irq`.
  `DW` 64 for the RV64 core; `DW` 32 for an RV32 one.
* The master port into the RAM arbiter in front of memory, holding a
  granted request to its `ready` (neither side withdraws one), with
  priority over the CPU's data port — the display's margin depends on
  how long the GPU waits behind the CPU — and a write visible to every
  later read once its `ready` is seen (FENCE relies on it).
* The panel's `pix_clk` from the DSI client's clocking, and its reset.
* Memory: a 720 x 1280 RGB565 framebuffer is 1 843 200 bytes; double
  buffering twice that, plus the ring (a few KiB) and whatever surfaces
  the software draws from.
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

**Mapped only: not placed, not routed, no timing figure.** The top has
405 signal pins and the FGG484 285 user I/O, so placing it needs a
harness of a few pins, as `frame_scanout`'s and `h264_accel`'s have; it
was not written this round. A mapped depth of ten levels says nothing
certain about 100 MHz either way. The likely late paths, by reading:
the generator's sample (a 32-bit subtraction, a comparison, an addition
and a multiplexer into a row buffer's address in one clock) and
`e_addr`'s 29-bit sum; registering the sample one stage earlier, and
the ring address, are the changes if the routed figure asks for them.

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
| the margin above, no line late at 4 and at 2 lines buffered with the other master at 10 %, UNDERRUNS and PEND agreeing with the test's own timing of every line | `scanout_margin_under_sdram_bandwidth` | a whole 1280-line frame; the real controller |

**Against deliberate faults**: `the_bench_catches_deliberate_faults`
makes each of these one-line changes to the sources in memory and
requires the check named to fail, on every run of the tests:

| fault | check | what said so |
|---|---|---|
| COPY never goes backwards | copies | "1499 bytes of memory differ" |
| COPY clipped a pixel past the destination's right edge | copies | "24 bytes of memory differ" |
| FILL's left clip a pixel short | fills | "454 bytes of memory differ" |
| a run's last doubleword never written | fills | "675 bytes of memory differ" |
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

Quoted, not measured: the W9825G6KH's timings in the SDRAM model (CAS
latency 3, tRP and tRCD 2 clocks at 100 MHz, a refresh every 7.8 µs);
that MIPI DSI video mode carries a timed raster as sync events and
pixel packets; the panel's blanking, which is assumed.

Not proved:

* anything on a part, or with a DSI client, or in the SoC;
* the master port against the SoC's arbiter, the real SDRAM controller
  or a bridge to it — the SDRAM model is a model;
* a whole 720 x 1280 frame in simulation (24-line frames stand in);
* the crossings against metastability and bus skew, which are argued
  above and cannot be simulated;
* the routed timing at 100 MHz (*Resources and timing* says what was
  run).

## Not done

* **The decoders**, above.
* **A valid/ready output** for a command-mode DSI client.
* **Horizontal wrap**, rotation, alpha blending, lines and text: none
  were asked for; the datapath has room for blending (a fifth stage
  reading the destination) when they are.
* **More than one request in flight** on the master port: the port's
  shape forbids it, and the SDRAM bridge has to make up for it.
* **The display reading the ring of lines past `SCAN_WHI` mid-line**:
  a line must not cross it.
