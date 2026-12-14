# n64_vi — the Nintendo 64's Video Interface

The sixteen VI registers, the raster they describe, the interrupt, and
the framebuffer in RDRAM sampled onto that raster through the X and Y
scale registers. It is step 4 of [`docs/n64.md`](../../../docs/n64.md).

**The filter is gated behind the `FILTER` parameter and off by
default.** With `FILTER` zero the block is as the rest of this document
describes it: every screen pixel is the one framebuffer pixel nearest
below it, which on a console is the picture with `AA_MODE` set to
`REPLICATE` and the other filters off. With `FILTER` nonzero a
coverage-reading post-filter is built — anti-aliasing, de-dither and
divot, reading the ninth (coverage) bits of RDRAM, then the horizontal
bilinear resample and the output gamma — see [The filter](#the-filter).
With `FILTER` zero none of it is built and the picture is the nearest
framebuffer pixel, ungamma'd.

It was written from the n64brew wiki's *Video Interface* page. **No
emulator's source and no other core's source was read.** Nothing here
has been on a board or seen on a display, **and the filter above all is
a reading: there is no public capture of the N64 filter this project has
found to hold it to.**

## What it gives a board

The console's own raster, in the console's own time. Nothing is scaled,
rotated or re-timed for a display: that is the board's business.

| Signal | |
|---|---|
| `vid_valid` | high for one `clk` cycle with each **active** pixel |
| `vid_r`, `vid_g`, `vid_b` | that pixel, eight bits a channel, valid in that cycle |
| `vid_hsync` | a level: high for `HSYNC_WIDTH` pixels from the start of each line |
| `vid_vsync` | a level: high for `VSYNC_HEIGHT + 1` half-lines from the start of each field |
| `vid_frame` | one cycle at the start of every field |
| `vid_field` | a level: bit 0 of `VI_V_CURRENT`, which alternates in interlaced modes and is constant in progressive ones |
| `late` | one cycle when the next row missed its display deadline |

`vclk_en` is the video clock as an enable on `clk`: one pulse is a
quarter of a pixel, as `VI_H_TOTAL` counts. With the usual NTSC
registers a line is 3 094 of them and has 640 active pixels, and a
field is 263 lines of which 237 are active; the pixel rate is a quarter
of the video clock, 12.17 MHz. A pixel's strobe comes one `clk` cycle
after the `vclk_en` pulse that begins it, so the strobes are as evenly
spaced as that enable is.

Blanking is the absence of strobes. A board that wants a position
counts lines from `vid_frame` and pixels from `vid_hsync`'s rise; the
first active pixel of a line is `H_START` pixels after it.

### Read-ahead and late rows

By default the fetcher waits for the last word of a burst before asking for
the next. A missed deadline can display a partially overwritten line buffer.
With `READ_AHEAD=1` the port can have two read bursts outstanding. The memory
must return them in order, with `rd_last` on the final word of **each** burst.
This overlaps command latency without fetching extra words. If a row misses
its deadline, the last complete buffer stays on display. The fetcher discards
outstanding replies before writing the next row, so a late tail cannot appear
at the left edge of that row. Before the first complete row, buffer contents
are unspecified.

With `READ_AHEAD=1` and `SS_ENABLE=1`, wait for `ss_idle` before freezing
the fetcher. Both replies must have returned. The pending count is then
zero and the snapshot has the same width in either mode.

## The registers

At `0440_0000` on the register port of `docs/n64.md` §3.2, mirrored
every 0x40 bytes (the wiki's *Memory map* gives the mask `0x001FFFC0`).

| Offset | Register | Held | Does |
|---|---|---|---|
| 00 | `VI_CTRL` | 17 bits | `TYPE` (1:0): 0 and 1 off, 2 sixteen bits, 3 thirty-two. **The rest is held and ignored**: the filter's bits, `SERRATE`, the test bits, `PIXEL_ADVANCE` |
| 04 | `VI_ORIGIN` | 24 bits | the framebuffer's address; taken afresh for every row |
| 08 | `VI_WIDTH` | 12 bits | pixels from one row to the next |
| 0C | `VI_V_INTR` | 10 bits, `0x3FF` at reset | the half-line of the interrupt |
| 10 | `VI_V_CURRENT` | — | reads the half-line, the field in bit 0; any write clears the interrupt |
| 14 | `VI_BURST` | 30 bits, 1 at reset | `HSYNC_WIDTH` (7:0) and `VSYNC_HEIGHT` (19:16) time the two syncs; the colour burst's fields are held |
| 18 | `VI_V_TOTAL` | 10 bits | half-lines in a field, less one; bit 0 clear is interlaced |
| 1C | `VI_H_TOTAL` | 12 bits, `0x7FF` at reset, and `LEAP` | quarter pixels in a line, less one. `LEAP` is held |
| 20 | `VI_H_TOTAL_LEAP` | 24 bits | held |
| 24 | `VI_H_VIDEO` | 10 + 10 bits | the first active pixel and the first after |
| 28 | `VI_V_VIDEO` | 10 + 10 bits | the first active half-line and the first after; latched at each field's start |
| 2C | `VI_V_BURST` | 10 + 10 bits | held |
| 30 | `VI_X_SCALE` | 12 + 12 bits | offset and step along a row, 2.10 |
| 34 | `VI_Y_SCALE` | 12 + 12 bits | offset (ten bits of it used, as the wiki says) and step down the rows, 2.10 |
| 38 | `VI_TEST_ADDR` | 7 bits | held |
| 3C | `VI_STAGED_DATA` | — | reads zero |

## The raster

`VI_V_CURRENT` is the count of half-lines with the field in its bit 0,
and it steps by two a line. A field ends when the next step would pass
`VI_V_TOTAL`.

* **Progressive**, `VI_V_TOTAL` odd: every field starts from the same
  bit 0. With 525 the values are 0, 2, … 0x20C — 263 lines — as the
  wiki lists them.
* **Interlaced**, `VI_V_TOTAL` even: bit 0 alternates, and the odd field
  is a line shorter: with 524, "0x0, 0x2, 0x4, ..., 0x20C, 0x1, 0x3,
  0x5, ..., 0x20B".
* **Off**, `TYPE` 0: "this register is fixed to 0, and never changes",
  there is no sync and "no VI interrupt is ever generated". `TYPE` 1 is
  reserved on the part and is treated as off here.

The interrupt is raised at the start of the line whose half-line
matches `VI_V_INTR`, comparing bits 9:1 — except in interlaced modes
with bit 0 of `VI_V_INTR` clear, where "interrupts in odd fields are
triggered one line before the actual match": 14 gives 14 and 13, and 0
gives 0 and the last line of the even field. All three cases are the
wiki's own examples and `the_interrupt_comes_on_the_half_line_asked_for`
asserts them.

**What the field bit starts as** after a change from interlaced to
progressive the wiki calls variable ("sometimes FIELD stays fixed to
1"). Here it stays whatever it was.

## The picture

For active line *k* of a field (counting from 0) and active pixel *i*
of it, the colour is framebuffer pixel

    x = (X_OFFSET + i * X_SCALE) >> 10        of row
    y = (Y_OFFSET + k * Y_SCALE) >> 10

read from `VI_ORIGIN + (y * VI_WIDTH + x) * 2` in 5/5/5/3 — red in bits
15:11, green 10:6, blue 5:1, bit 0 coverage and ignored — or `* 4` in
8/8/8/8, red first. "The VI keeps an internal accumulated vertical
offset ... initialized with Y_OFFSET ... and then Y_SCALE is added to
it every scanline" is the row; the row's address is `VI_ORIGIN` as it
stands when the row is read plus an offset that is only ever stepped,
which is the page's "that offset is *not* reset when ORIGIN changes".

**Five bits become eight by repeating the top three** (`{c, c[4:2]}`),
so that 31 is 255. What the console's DAC makes of five bits was not
found stated; this is a choice.

**How it is read.** At the start of each line the row for the *next*
line is asked for, into the line buffer not being shown: the row's
address is worked out (a few cycles of stepping, no multiplier), the
number of pixels the line will use is `((H_END - H_START - 1) * X_SCALE
+ X_OFFSET) >> 10`, plus one (one DSP), and they are read through one
port of [`n64_rdram`](../../memory/n64_rdram) in bursts that end at
every sixteenth word. At the next line's start the buffers change
places. A 320-pixel row of sixteen bits is twenty bursts.

**That count is worked out over three clocks**, in two registers that
follow the VI's own: the two subtractions, then the multiply and
`X_OFFSET`, then the count's limit of 1 024 into the fetch. So a row's
length is from `VI_H_VIDEO`, `VI_X_SCALE` and the offset as they stood
two clocks before the fetch sizes itself, which is at the earliest the
clock in which the line before ended: a write of one of them in those
two clocks takes effect a line later than it would have. Nothing in
the wiki's page says which clock a console takes them in.
[Resources](#resources) has why.

**Time to fetch a row.** With a 640-pixel row and no other RDRAM
traffic, the first and last grants are 1,193 clocks apart for unfiltered
16-bit pixels and 1,839 with the filter. A 32-bit row takes 2,404 clocks
either way. Each fits inside a 3,972-clock NTSC line. The 16-bit row
uses forty bursts and the 32-bit row eighty. Only the filtered 16-bit
case needs a separate coverage read. These figures come from
`a_full_width_line_is_fetched_inside_its_line` in `tests/n64_console.rs`.
The test leaves the processor in a cached loop and does not measure
contention from other clients.

## The filter

**Gated behind `FILTER`, off by default.** With `FILTER` zero every line
of it folds away: the ninth bits are ignored, the line buffer keeps its
24-bit colour and its block-RAM inference, and the block is byte-for-byte
the one the rest of this document describes — proved below. With `FILTER`
nonzero, as each framebuffer pixel of a row streams in from RDRAM the
row-fetch engine reads that pixel's three-bit coverage — a sixteen-bit
pixel's from the two ninth bits (`rd_data[17:16]`, which `cmd_nine`
already asks for) over the colour's low bit, a thirty-two-bit pixel's
from the top three bits of its alpha — and runs a **horizontal three-tap
filter** over the pixel and its two row neighbours, writing the
*filtered* colour into the line buffer. The scan-out path and its timing
are untouched; only the stored colour changes. The three taps, each
gated by its `VI_CTRL` bit, applied in this order:

| Tap | `VI_CTRL` | What |
|---|---|---|
| de-dither | `[16]` | a 1-2-1 horizontal mean, to undo the RDP's ordered dither |
| anti-alias | `[9:8]` (`AA_MODE` 0 or 1) | an edge pixel (0 < coverage < 7) blended toward the mean of its two neighbours, weight `(coverage+1)/8` |
| divot | `[4]` | an edge pixel (coverage < 7) replaced by the per-channel median of itself and its neighbours |

The edges of a row's fetched run take the pixel itself for the missing
neighbour.

**The three taps run in a two-stage pipeline.** Chained in one fetch
cycle they did not meet the console's 16 ns clock (the anti-alias
multiplies and the divot median back to back routed at 17.0 ns). They are
split — stage one de-dither then anti-alias, stage two the divot median,
carrying the raw neighbours the median needs across the register between —
so neither path chains all three. The filtered pixel then lags the
arriving one by **two** pixels where it lagged by one, and the row's last
**two** pixels are drained through the stages in two flush ticks after the
row's last word rather than one. Throughput is still one pixel a clock,
so back-to-back RDRAM words are still accepted, and the colour written
into the line buffer is byte-for-byte what the one-cycle filter wrote —
the re-timing moves when each pixel is stored, not what. The routed figure
is in [Resources](#resources).

**The filtered line is then resampled and gamma-corrected on the way
out**, the console's two remaining VI stages, both gated by `FILTER` and
dead when it is zero.

| Stage | `VI_CTRL` | What |
|---|---|---|
| resample | `[9:8]` (`AA_MODE` 0, 1 or 2) | horizontal **bilinear**: where the nearest path reads the one filtered pixel at `X_SCALE`'s integer part, this blends it toward its right neighbour by the ten-bit fraction. A whole-pixel `X_SCALE` leaves the fraction zero and the nearest pixel exactly; `AA_MODE` 3 (`REPLICATE`) keeps the nearest pixel always |
| gamma | `[3]`, dither `[2]` | a per-channel square-root (gamma 2) decode of the output, from a 256-entry table; gamma-dither adds a one-step ordered dither (the pixel-column parity against the line parity) before the curve |

The resample reads the line buffer twice — the pixel and its right
neighbour — and the neighbour clamps to the last fetched pixel so it
never reads an unfetched word. The gamma table is a reading of a
square-root curve: **there is no capture of the part's own table.** These
add two scan-out stages (bilinear, then gamma), so with `FILTER` the pixel
reaches the output two clocks later than the nearest one did; where
neither is asked for — a whole-pixel scale and the gamma bits clear — the
colour is byte-for-byte the nearest filtered pixel. The routed figure and
the block-RAM cost of the second read are in [Resources](#resources).

**What this is held to.** `tests/ip_n64_vi.rs`'s
`the_filter_reworks_the_picture_by_coverage` and
`the_filter_resamples_and_gamma_corrects`: the block with `FILTER` on,
against a dedicated RDRAM-port model that supplies the ninth bits (the
shared bench model does not) and a **self-authored** reference that
recomputes the same three taps, then the bilinear resample and the gamma,
in the same integer widths. So it proves the RTL computes *that* filter —
and that it reads the ninth bits, lags and flushes the row correctly
through both pipeline stages, gates each tap, interpolates by the right
weight, clamps the right edge and applies the gamma — **not that the
filter is a console's.** The de-dither kernel, the anti-alias background,
the whole horizontal restriction and the gamma curve are a reading of the
n64brew page and of what such a filter does, not a measurement; there is
no witness. The reference is timing-agnostic — it is the colour each
screen pixel should hold, read out a line after the fetch — so it holds
unchanged across the re-timing. Faults caught checking it sharp: the ninth
bits dropped from the coverage; the row's last pixel never flushed; the
second flush tick dropped (the last column keeps a stale word); stage one
written a column late (every column stale); the interpolation weights
swapped; the right-edge neighbour clamp dropped (a stale word at the line
end); the gamma skipped; and the gamma-dither bit forced flat.

**What is not done in the filter:** vertical (two-dimensional) filtering
— the real console AA and de-dither span a 2D neighbourhood; this is
horizontal only. And the save-state of the filter's own in-flight
pipeline registers: `FILTER` with `SS_ENABLE` saves the registers and the
raster but not the filter's window, its two-stage pipeline registers or
the scan-out resample/gamma pipeline, which all rebuild within a row.

## What is not done

* **The filter's vertical (two-dimensional) extent**, as above, and the
  remaining filter `VI_CTRL` bits (`SERRATE`, the test bits,
  `PIXEL_ADVANCE`), which are held and ignored. Asking for the ninth bits
  costs a second SDRAM command a read: `examples/n64/README.md` has what a
  row takes.
* **More than 1 024 framebuffer pixels a line.** The line buffers hold
  that many; an `X_SCALE` above 1.6 on a 640-pixel line shows the first
  1 024.
* **PAL's leap lines**, the colour burst, and **`SERRATE`**: the odd
  field is not offset by half a line, because there is no analogue
  signal for the offset to be in. A board that de-interlaces has
  `vid_field` to tell the two fields apart, and puts the odd one half a
  line down itself.
* **The pixels the part blanks after `H_START`** while its filter
  loads. The picture here starts at `H_START` exactly.
* **The part's errata**: the garbage at `X_SCALE` ≤ 0x200 with
  `H_START` < 128 in 16-bit `REPLICATE` mode, the wrong pixels above
  0x800 and 0xE00, `Y_SCALE` above 0xC00, the hangs. This shows the
  picture the registers describe.
* **An active region on a field's first line**: its row cannot have
  been asked for a line early, and it is shown from a stale buffer.
* **The line buffer test registers.**

## What the tests would and would not catch

`tests/ip_n64_vi.rs`: the block alone on the compiled simulator, on a
model of an RDRAM port that answers after varying delays and whose
memory is a function of the address. A frame is taken off the outputs
by cycle, so a pixel a cycle early or on the wrong line fails even with
the right colour.

| Test | Catches | Does not catch |
|---|---|---|
| `lines_of_640_pixels_are_scanned_out` | a wrong pixel, place or colour, on NTSC's line with the usual 320-wide scale | |
| `a_320_by_240_frame_is_scanned_out` (`#[ignore]`) | the same over a whole NTSC field, 151 680 pixels | |
| `a_32_bit_frame_through_odd_scales` | 8/8/8/8, both offsets, scales that are not powers of two, a framebuffer not on a 32-byte boundary, more than a row a line | the part's errata at large scales |
| `fields_alternate_when_v_total_is_even` | the two fields' lengths and active lines | `SERRATE`, which does nothing |
| `the_interrupt_comes_on_the_half_line_asked_for` | every case the wiki gives of `VI_V_INTR` | |
| `sync_is_as_long_as_vi_burst_says` | both syncs, counted | whether a display wants these |
| `the_registers_hold_what_the_wiki_says` | widths, reset values, the mirror, `TYPE` 0 | |
| `read_ahead_drains_late_bursts_before_the_next_row` | two ordered bursts stalled across a deadline, the repeated row and every pixel of both following rows | |
| `late_says_when_rdram_did_not_keep_up` | `late`, and recovery | |
| `the_filter_reworks_the_picture_by_coverage` | `FILTER` on: the coverage read from the ninth bits, each of the three taps and its enable, the row edges, and the two-pixel lag and its two-tick flush (a column written late or a flush tick dropped leaves a stale word) — held to a self-authored, timing-agnostic reference | that the filter is a console's; anything vertical; the 32-bit coverage path |
| `the_filter_resamples_and_gamma_corrects` | `FILTER` on: the horizontal bilinear resample across whole and fractional scales (the interpolation weight, the right-edge clamp, `REPLICATE` ignoring the fraction), and the output gamma and its dither — same reference | that the gamma curve or the dither pattern is a console's; anything vertical; the 32-bit path |

Broken on purpose, each caught: green a bit low; `VI_V_INTR`'s bit 0
not ignored; `Y_SCALE`, `X_OFFSET` and `Y_OFFSET` ignored; the early
interrupt not wrapping; fields never alternating; red and green
exchanged at 32 bits; 32-bit rows half as far apart; vsync a half-line
short — the last only after the test's `VSYNC_HEIGHT` was made a value
where it shows.

The reference the frames are compared with is the two formulas above,
written by the reader who wrote the RTL from the same page. It catches
the RTL leaving them. It cannot say they are what a console does, and
for the unfiltered picture there is no public capture to hold it to
that this project has found.

## Resources

On the XC7A100T at grade 2, alone: 995 LUT6 three levels deep, 483
flip-flops, one DSP48E1, and the line buffers in one RAMB36E1 and one
RAMB18E1 — as first built; it is 33 flip-flops more since the row's
length was registered.

**Timing: 9.21 ns between registers, against the console's 16.** That
is the flow's own model (`--timing-driven`, fitted to Vivado's timer at
grade 2) for the VI behind a four-pin harness,
`testdata/ip/n64_vi_timing.v`:

```sh
reticle fpga testdata/ip/n64_vi_timing.v ip/video/n64_vi/rtl/n64_vi.v \
    --top n64_vi_timing --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/n64_vi_timing.rcf \
    --timing-driven --place-effort 1 \
    --bitstream harness.bit --timing-endpoints endpoints.txt
```

`routed timing estimate: sys 9.21 ns of 16 ns`, all 2 212 signals
routed, `decoded: 65086 bit(s) ... 0 bit(s) unexplained`, and `the
interconnect arcs those bits select are exactly the ones the router
chose and the block RAM ties added`. One seed, at a tenth of the
default placement effort, the VI alone in an empty part. The latest
endpoints are now the enables of `off` and `yrow`, the row stepping,
all within a tenth of a nanosecond of each other.

**`FILTER=1`, the filter with the resample and gamma: 13.61 ns of 16.**
The same command with the harness's `n64_vi u_vi` given `#(.FILTER(1))`
(so the coverage path, its three taps, the bilinear resample and the
gamma are built), and `--verify` for the mapping proof. It routes at
`13.61 ns of 16`, `0 bit(s) unexplained`, the arcs exactly the router's,
`mapping: equivalent`. The critical path is still the two-stage filter
(the divot median behind the anti-alias); the resample's stage routes at
about 10 ns and the gamma's below it. It maps to **2110 LUT6, 896 FF, 171
CARRY4, 10 DSP48E1, and four block RAMs (2 RAMB36E1, 2 RAMB18E1)** — up
from the filter alone because the resample reads the line buffer a second
time (its pixel and its right neighbour), and a one-write/two-read memory
the mapper serves by **duplicating** it, so the two block RAMs become
four; the bilinear multiplies take the added DSP48E1 and the gamma's
256-entry table and the scan-out pipeline the added lookup tables and
flip-flops. The gamma is a table, not a chained square root: the square
root routed at `38.64 ns of 16` and missed the clock by far, the table at
13.61. `FILTER=0` maps cell for cell to master (**1014 LUT6, 674 FF, 99
CARRY4, 1 DSP, one RAMB36E1 and one RAMB18E1 — proved identical to the
pre-resample netlist**: the resample and gamma are behind the literal
`FILTER == 0`, so they fold to nothing and the only netlist difference is
dead declarations), which is this flow's sense of *byte-identical*: the
logic the flow builds is the same, routing at `8.73 ns of 16`.

**It was 12.05 ns by the same command, and all twelve of the latest
endpoints were one register**: `left`, the count of words to read,
three nanoseconds behind which nothing else came (8.99). In the
console that register was the whole design's latest group, at 15.32 ns
of 16. The path, listed pin by pin by the same flow asked for a clock
nothing meets, was every step of the row's length in one clock:

| ns | |
|---|---|
| 0.39 | `h_start`, clock to Q |
| 1.54 | `H_END - H_START`: a lookup table and a carry chain |
| 2.87 | less one: another |
| 3.53 | into the DSP48E1 |
| 6.93 | out of it: the multiply by `X_SCALE`, 3.4 ns |
| 8.46 | plus `X_OFFSET`: three CARRY4 |
| 9.78 | plus one: two more |
| 12.03 | three lookup tables: the limit of 1 024 and the pixel size |
| 12.05 | `left` |

None of it has to be done in one clock: the registers it starts from
are written by software and the result is used once a line. It is
three stages now, of 4.49, 6.33 and 5.67 ns here, at the cost the
section on how a row is read gives.
