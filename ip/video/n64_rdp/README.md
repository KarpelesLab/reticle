# n64_rdp — the Nintendo 64's rasteriser, first stage

The RDP of the console [`docs/n64.md`](../../../docs/n64.md) plans: the
block that takes a list of drawing commands and writes pixels into
RDRAM. **This is its first stage and it does not draw a textured
triangle.** It has the DP registers, the command list, fill mode, and
primitives in 1-cycle mode whose colour comes from registers.

**Read [what each rule is held to](#what-each-rule-is-held-to) before
trusting a pixel.** The RTL is held to a model, and the model is partly
held to a console's framebuffers and partly a reading.

**The model is now a long way ahead of this.** The executor's RDP has
the whole pixel pipeline of 1-cycle and 2-cycle mode — shade, texture
with perspective and the filter, both combiner cycles, both blender
passes, depth, dither (`docs/n64.md` section 10). None of that is in
the RTL; [the stages to come](#the-stages-to-come) is the order it is
meant to arrive in and what the model's arithmetic asks of a part.

## What is here

```text
ip/video/n64_rdp/
  reticle.ip
  rtl/n64_rdp.v                  all of it, one module
tests/n64/rdp.rs                 the same machine as a program: the specification
tests/n64/rdp_corpus.rs          command lists for it, and what it says they draw
testdata/ip/n64_rdp_corpus.txt   22 of them, written out
tests/ip_n64_rdp.rs              the RTL held to the corpus
tests/n64_rdp.rs                 the model's own tests: registers, commands, edges, flat pixels
tests/n64_rdp_pixel.rs           and its pixel pipeline, which this stage has none of
tests/n64_rdp_snapper.rs         the model against a console's framebuffers
testdata/ip/n64_rdp_timing.v     the RDP behind four pins, to time it
```

## The ports

| Signal | |
|---|---|
| `reg_req`, `reg_we`, `reg_addr[19:2]`, `reg_wdata`, `reg_ready`, `reg_rdata` | the console's register port (`docs/n64.md` 3.2) for the megabyte at `0410_0000`: eight registers, repeating through it. A request is acted on in its first cycle and answered in the next |
| `irq` | the DP interrupt, a level: raised by SYNC_FULL, held |
| `dp_clear` | a pulse that lowers it: `n64_mi`'s, for MI_MODE bit 11 |
| `dp_req`, `dp_we`, `dp_addr[2:0]`, `dp_wdata`, `dp_ready`, `dp_rdata` | the same eight registers for the RSP, whose COP0 8 to 15 they are: `n64_rsp`'s `dp_*` port plugs in here. When both ports ask in one cycle the processor is answered first |
| `cmd_*`, `wr_*`, `rd_*` | the console's RDRAM port (`docs/n64.md` 3.3) as `n64_rdram` builds it: `cmd_valid` raised and held until the one cycle of `cmd_ready`. A read is always four words, one 64-bit word of the list. A write is a burst of one to sixteen words that does not cross a 512-word row. `wr_data[17]` is the ninth bit of the byte at the lower address and `[16]` the other's, each written with its byte's enable |
| `busy` | high while a list is being fetched or drawn, for a testbench |

## What is implemented

**The registers** `[W: Reality Display Processor/Interface]`: START, END,
CURRENT and STATUS, as `docs/n64.md` 3.4 lists them — START taken once
and held while pending, END starting a transfer or extending the last
one, XBUS, FREEZE and FLUSH through their set and clear bits, PIPE_BUSY
and GCLK from a transfer's start to SYNC_FULL. The four counters read
zero.

**The list**: fetched from RDRAM a 64-bit word at a time, every command
taken at its length — a triangle's 4, 6, 12, 14, 20 or 22 words, a
texture rectangle's 2, everything else 1 — and a command split across
two writes of END run when it is whole.

**Attributes kept**: SET_OTHER_MODES (the cycle type, the blender's
first input, anti-aliasing, the coverage destination, alpha compare),
SET_COMBINE_MODE's second cycle, the scissor with its field bits, the
fill, fog, blend, primitive and environment colours, the primitive LOD
fraction, the key's centres and scales, K4 and K5, and the colour image.
Every other attribute command is taken and dropped.

**Primitives**: triangles `0x08` to `0x0F` (their shade, texture and
depth words skipped), FILL_RECTANGLE, and the two texture rectangles
drawn as plain ones.

- **The edge walker**: four sublines a scanline, both edges stepping a
  quarter of their slope, the minor edge changing at YM, edges of 28
  bits that wrap, the scissor in quarter units, a line dropped when it
  is wholly outside.
- **Fill mode** on 8-, 16- and 32-bit images: the fill colour's four
  bytes repeated by a byte's place in its row, from the line's first
  pixel to its last.
- **1-cycle mode** on 16- and 32-bit images: coverage on the
  chequerboard of eight samples; the colour combiner, (A − B) · C + D
  with the wiki's clamp, over PRIMITIVE, ENVIRONMENT, 1, 0, the key's
  centre and scale, K4, K5, the two alphas and the primitive LOD
  fraction; alpha compare against the blend colour; the blender's first
  input written as it is; coverage in the pixel as `cvg_dest` says.

## What is not done

- **Textures**: TMEM, the three loads, the tile descriptors, copy mode,
  texel fetch and filtering. A primitive in copy mode draws nothing.
- **Shade and depth**: a triangle's coefficients are skipped; SHADE,
  TEX0 and TEX1 read as zero in the combiner, as do NOISE and the LOD
  fraction.
- **Blending and image read**: memory's colour reads as black and its
  coverage as full, which is the part's behaviour only while
  `image_read_en` is clear; `force_blend` is ignored. So is the
  Z-buffer.
- **2-cycle mode** is drawn as 1-cycle mode.
- **An 8-bit image outside fill mode**, and **a 16- or 32-bit image at
  an odd address**: nothing right is drawn. The wiki asks for 64-byte
  alignment.
- **XBUS**: the bit is kept and the list is fetched from RDRAM whatever
  it says. There is no port into DMEM yet.
- **A list beyond 8 MiB** is fetched from where the port's 22 bits put
  it; the console reads zeros.
- **Fill-mode triangles as the part draws them.** They are drawn like
  rectangles, a line from its first pixel to its last. A console does
  something else — none of 2 055 dumped pictures agree — which the wiki
  calls not understood; `tests/n64_rdp_snapper.rs` describes what was
  seen.
- **Any of the part's timing**, and every hazard of a list without its
  syncs: this draws what a synchronised list means. The three waiting
  syncs wait for nothing.

## The stages to come

In this order, each behind the corpus method below: the corpus gains
the cases, the RTL is made to pass them, and faults are put in on
purpose until each is caught. The model is the specification, and what
follows is what its arithmetic costs — read off `tests/n64/rdp.rs`,
nothing here built or measured.

1. **The combiner in a DSP48E1, in a pixel pipeline.** (A − B) · C + D
   with its rounding half is one DSP48E1 a channel as it stands: the
   pre-adder for the nine-bit difference, the multiplier, and the C
   port for D and the half. Four of them, or one used four times; and
   2-cycle mode is the same pipeline taken twice a pixel. This is also
   where the stage's latest path is.
2. **Shade.** An attribute costs, a line, one multiply of the edge's
   eight-bit fraction by DX's upper 24 bits and four additions; then one
   addition a pixel. Eight attributes — four of shade, S, T, W, depth —
   can share one multiplier in the clocks the edge walker already spends
   on a line's four sublines.
3. **TMEM in block RAM**, the three loads, copy mode. The filter wants
   four texels of up to 32 bits a pixel, and a palette lookup after
   them — the four copies of each palette entry that the wiki describes
   look made for that.
4. **Textured rectangles, then triangles.** The reciprocal is a
   priority encoder over fifteen bits, a 64-entry table of 16 bits, one
   8 × 8 multiply and two of 16 bits by 17. The filter is two 5 × 9
   multiplies a channel. **Level of detail is not to be built here for
   now** (decided 2026-12-03): in the model it is recalled from end to
   end, held by nothing, and asks for the reciprocal three times a
   pixel — the pixel, its neighbour, the one below. The RTL is to draw
   level 0 whatever `tex_lod_en` says, and this page is to say so under
   "What is not done" when textures arrive; the corpus must then leave
   `tex_lod_en` clear, or the RTL and the model part.
5. **The blender.** Two 5 × 8 multiplies a channel a pass. The
   division is by a multiple of four from 4 to 64, so by one of
   sixteen: a small table of reciprocals.
6. **Z and coverage**, read and written back through the RDRAM port.
   Until then memory's coverage reads as full, which is the part's
   behaviour only while `image_read_en` is clear.
7. **XBUS**, through the port `docs/n64.md` section 10 proposes for
   `n64_rsp`, which that package's owner is building.

One thing a console's pictures say about the part's own pipeline, for
whoever wants its timing and not only its pixels: a change to a
combiner input reaches the last 24 clocks of the primitive before it, a
line costs its pixels and one clock more, and never fewer than eight
(`tests/n64_rdp_snapper.rs`, `rectangles_without_their_syncs`). The
model does not have that and this need not.

## How it is held

`tests/ip_n64_rdp.rs`. The executor's RDP writes a corpus —
`testdata/ip/n64_rdp_corpus.txt`: the registers on their own, a case of
rules too fine for a random list, and four generated lists of about
forty commands for each of fill mode at 8, 16 and 32 bits and 1-cycle
mode at 16 and 32 — and the RTL has to end each case with every register
read, the interrupt, and every word of a window round the image with its
ninth bits as the executor has them, and nothing written outside the
window.

| Test | What it proves |
|---|---|
| `the_committed_corpus_is_what_the_executor_writes` | the file is byte for byte what the executor generates now |
| `the_rdp_runs_the_corpus_as_the_executor_does` | all 22 cases; and that lines go out in bursts: 2 695 bursts for 19 574 words, 381 of them of sixteen |
| `the_rdp_runs_lists_the_executor_generates_now` | ten more lists from another seed |
| `a_broken_rdp_does_not_pass` | 25 deliberate faults in the RTL, each caught by the committed corpus: a command's length, the second START, the empty transfer, FREEZE, the interrupt, each coverage rule, the sticky bit, the change to XL, where the walk starts, the slope's dropped bit, crossed edges, the scissor's rejection and its field bit, a rectangle's last line, the fill colour's bytes, a line's first byte, the combiner's rounding, clamp and sign, alpha compare, the coverage written, the ninth bits, a burst at a row's end |
| `the_flag_is_cleared_by_mi_and_the_rsp_reaches_the_registers` | `dp_clear`, and both register ports asking at once |

Four of those faults were not caught by the corpus as first generated;
it was changed until they were — a step of the registers case, a
directed case, image widths that are not multiples of four, combiner
settings that form a product — and that is what the directed cases are
for.

**What this does not catch**: anything the executor has wrong; anything
outside this stage, which the corpus leaves out on purpose; and the
real `n64_rdram`, whose port is modelled in the test from its
description. The ninth bits are written to a port whose other end does
not store them yet. Nothing has run on a part.

## What each rule is held to

The RTL is the executor's RDP, so the question is what that was held
to. `docs/n64.md` section 10 has the table rule by rule; in short:

- **A console's framebuffers** (snapper64's dumps, MIT, 4 679 pictures
  matching exactly, of which the 216 of a shaded triangle are about
  something this stage does not have): which pixels a triangle covers with and without
  anti-aliasing — the sample that decides, both sides' inclusion, the
  chequerboard, the sticky bit, the change of edge at YM, the walk's
  start, the slope's dropped bit, the 28-bit wrap; the coverage written
  in clamp and wrap mode; a 32-bit pixel and a 16-bit one with its ninth
  bits; the combiner's rounding, its "1" and its clamp over PRIMITIVE,
  its alpha, ENVIRONMENT, 1 and 0.
- **A console, through n64-systemtest**: the registers.
- **The wiki alone** `[W]`: the command layouts and lengths, fill mode's
  colour by position and its inclusive corner, the scissor's inclusions
  in fill mode, the combiner's selects.
- **Recalled, with no witness** `[R]`: the ninth bits fill mode writes;
  that crossed edges and lines wholly outside the scissor draw nothing;
  that sublines above YH do not count; the combiner's K4, K5 and key
  inputs.

## Size and speed

`reticle fpga ip/video/n64_rdp/rtl/n64_rdp.v --top n64_rdp --device
xc7a100t-fgg484` maps this stage to **2 955 lookup tables** and 196
carry cells, with no block RAM and — which is to be changed — **no
DSP48E1**: the combiner's ten-by-nine multiply and the line address's
ten-by-eleven are in lookup tables.

**Timing: 14.76 ns between registers, 67.7 MHz, against the part's
62.5.** That is the flow's own timing model for the RDP behind a
four-pin harness, with the clock asked for at 16 ns:

```sh
reticle fpga testdata/ip/n64_rdp_timing.v ip/video/n64_rdp/rtl/n64_rdp.v \
    --top n64_rdp_timing --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/n64_rdp_timing.rcf \
    --timing-driven --place-effort 1 --region 40,52,147,155 \
    --bitstream harness.bit --timing-endpoints endpoints.txt
```

`routed timing estimate: sys 14.76 ns of 16 ns`. The latest paths all
end at the combiner's result: an input's select, the subtraction, the
multiply in lookup tables, the sum, the clamp, in one clock. That is the
path to pipeline, and to give a DSP48E1, when the combiner has to run
for every pixel and not once a primitive.

**What the figure is worth.** The plan's guess for the whole RDP is
20 000 to 30 000 lookup tables, and this is the part of it with no
texture, no interpolated attribute, no blender and no Z: the edge
walker, the span writer and one combiner channel. It says the frame
those will sit in is small, and nothing about them.

**How fast it draws**: a subline a clock, so four clocks a scanline
before any pixel, then a word a clock in bursts with the port's
handshake between them; a list word is fetched in about eight clocks.
The part draws a pixel a clock in 1-cycle mode. Nothing here has been
measured against it.
