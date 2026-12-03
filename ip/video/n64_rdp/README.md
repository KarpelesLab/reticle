# n64_rdp — the Nintendo 64's rasteriser, as far as it is built

The RDP of the console [`docs/n64.md`](../../../docs/n64.md) plans: the
block that takes a list of drawing commands and writes pixels into
RDRAM. **It draws a textured triangle in 1-cycle mode, and does not
blend it, compare its depth or draw it in 2-cycle mode yet.** It has
the DP registers, the command list, fill mode, TMEM with its three
loads and the tile descriptors, copy mode, and primitives in 1-cycle
mode whose colour comes from registers, from a triangle's shade and
from a texture — point sampled or filtered, with perspective or
without — through a pixel pipeline with the colour combiner in
DSP48E1s.

**Read [what each rule is held to](#what-each-rule-is-held-to) before
trusting a pixel.** The RTL is held to a model, and the model is partly
held to a console's framebuffers and partly a reading.

**The model is still ahead of this.** The executor's RDP has the
whole pixel pipeline of 1-cycle and 2-cycle mode — shade, texture with
perspective and the filter, both combiner cycles, both blender passes,
depth, dither (`docs/n64.md` section 10). Of that the RTL has shade,
texture at level 0 and one combiner cycle; [the stages to come](#the-stages-to-come) is the
order the rest is meant to arrive in and what the model's arithmetic
asks of a part.

## What is here

```text
ip/video/n64_rdp/
  reticle.ip
  rtl/n64_rdp.v                  all of it: n64_rdp, a channel each of shade and of the combiner, a texture attribute, a coordinate's shift and clamp and its wrap, the filter
tests/n64/rdp.rs                 the same machine as a program: the specification
tests/n64/rdp_corpus.rs          command lists for it, and what it says they draw
testdata/ip/n64_rdp_corpus.txt   44 of them, written out
tests/ip_n64_rdp.rs              the RTL held to the corpus
tests/n64_rdp.rs                 the model's own tests: registers, commands, edges, flat pixels
tests/n64_rdp_pixel.rs           and its pixel pipeline, half of which is not here yet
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
first input, anti-aliasing, the coverage destination, alpha compare,
perspective, the filter and `mid_texel`, the palette and its kind),
SET_COMBINE_MODE's second cycle, the scissor with its field bits, the
fill, fog, blend, primitive and environment colours, the primitive LOD
fraction, the key's centres and scales, K4 and K5, the colour image, the
texture image, and the eight tiles — SET_TILE's fields, and the extent
that SET_TILE_SIZE and every load leave. Every other attribute command
is taken and dropped.

**Primitives**: triangles `0x08` to `0x0F` (their shade and texture
words kept, their depth words skipped), FILL_RECTANGLE, which is a
texture rectangle with nothing in its second word, and the two texture
rectangles.

- **The edge walker**: four sublines a scanline, both edges stepping a
  quarter of their slope, the minor edge changing at YM, edges of 28
  bits that wrap, the scissor in quarter units, a line dropped when it
  is wholly outside.
- **TMEM and the loads.** LOAD_BLOCK, LOAD_TILE and LOAD_TLUT as the
  model has them (`Rdp::load_block`, `load_tile`, `load_tlut`): the
  texture image read from RDRAM at any address, odd ones too, and
  beyond 8 MiB as zeros; LOAD_BLOCK's counter moving a word down a
  line of the tile; an odd line's 32-bit halves exchanged; a 32-bit
  tile's texels split between TMEM's halves; a palette entry written
  four times; the limit of 2 048 texels; addresses wrapping in TMEM.
- **Copy mode** from a 16-bit texel to a 16-bit image, on the two
  texture rectangles and on FILL_RECTANGLE, which is one from tile 0 at
  texel nothing: S a quarter of DsDx a pixel and T a DtDy a line,
  exchanged when flipped; the tile's shift, corner, mirror and mask;
  texels of 4, 8 and 16 bits; the palette, a CI4's index under the
  tile's; alpha compare by the texel's lowest bit; the ninth bits.
- **Fill mode** on 8-, 16- and 32-bit images: the fill colour's four
  bytes repeated by a byte's place in its row, from the line's first
  pixel to its last.
- **1-cycle mode** on 16- and 32-bit images: coverage on the
  chequerboard of eight samples; the colour combiner, (A − B) · C + D
  with the wiki's clamp, over SHADE, PRIMITIVE, ENVIRONMENT, 1, 0, the
  key's centre and scale, K4, K5, the three alphas and the primitive LOD
  fraction; alpha compare against the blend colour, pixel by pixel; the
  blender's first input written as it is; coverage in the pixel as
  `cvg_dest` says.
- **Texture in 1-cycle mode**, as TEX0 and its alpha in the combiner,
  by the model's arithmetic (`Rdp::coords`, `divide`, `tile_axis`,
  `wrap_axis`, `texel`, `decode`, `sample`):
  - a rectangle's S and T from its corner by a whole DsDx a pixel and
    DtDy a line, exchanged when flipped, wrapping at sixteen bits; a
    triangle's S, T and W by shade's arithmetic in all 32 bits;
  - perspective: S and T times a reciprocal of W out of a 64-entry
    table, interpolated; a W of nothing or less — a rectangle's is
    nothing — saturating each by its sign;
  - the tile's shift, its corner taken off, the clamp when the tile
    asks or has no mask, then the mirror and the mask, each neighbour
    wrapped on its own;
  - a texel of every format the model has — RGBA at 16 and 32 bits, IA
    at 4, 8 and 16, intensity at 4 and 8 for the rest — or its entry in
    a palette of RGBA16 or IA16, a wide texel's index being its low
    byte;
  - point sampled, or filtered from three of the four texels round the
    coordinate with a half added, or, at the exact middle with
    `mid_texel`, the mean of four.
- **Shade** on a triangle that carries it, by the model's arithmetic
  (`Rdp::attr_at`, `Rdp::corrected`): the value at the major edge from
  START and DE by the line; taken where the edge is on the line's last
  subline when the edge leans into the primitive, and brought back up
  it, or on its first; less the edge's fraction of a pixel times DX;
  stepped by DX a pixel; moved to the pixel's first covered sample when
  its corner is not covered; clamped. Each of those loses the low bits
  the model says it loses.

## How it is built

One primitive is in flight at a time, and the flow is a pixel after a
pixel.

- **A line** is walked a subline a clock, four clocks.
- **A triangle's attributes** are then brought to the line's first
  pixel by one datapath stepped over them — a clock an attribute and
  one more: five clocks for shade's four, four for S, T and W, eight
  for all seven — in 32 bits, of which shade uses the low 25. Its three
  products (DE by the line count, DX by the edge's fraction, DX by the
  pixels from the edge) are five DSP48E1s: DE and DX are wider than a
  block's port, and each is multiplied as its low seventeen bits and
  the rest. Nothing is accumulated down the edge, so a line that is not
  drawn costs nothing.
- **The line is drawn in pieces** of up to sixteen pixels (eight of 32
  bits). A piece goes down the pixel pipeline a pixel a clock into a
  sixteen-entry buffer; when the last is through, the buffer goes out as
  a burst, or two where a 512-word row ends inside it.
- **The pixel pipeline** is five stages: the pixel's eight samples
  against the line's sublines; coverage counted, SHADE corrected and
  clamped; the combiner's inputs chosen and A − B formed; the product
  and sum, **one DSP48E1 a channel** with A − B, C and D in its input
  registers and the sum in its P; the clamp, alpha compare and the
  blender's first input. The pre-adder is not used — the flow does not
  infer it — so A − B is ten bits of carry chain a channel.
- **Fill mode** goes round all of that: its words come from the fill
  colour and the address, straight into bursts.
- **TMEM** is six block RAMs of a byte: its lower and upper half each
  as the bytes at even and at odd addresses, and a copy of the first
  two bytes of every 64-bit word of the upper half, which is the copy
  of a palette entry that is read. So a texel of any size is one
  address in the four, and its palette entry one address in the two the
  clock after. Each has one address, a load's or a draw's: the two
  never happen at once.
- **A load** is a run of bytes from RDRAM to 64-bit words of TMEM:
  read in bursts into sixteen words, then written a byte a clock, a
  clock more for each word of TMEM begun and four for a palette entry.
  By count of its states that is some 7 000 clocks for all of TMEM;
  nothing has measured it.
- **The texture has a pipeline of its own**, in front of the pixel's,
  eight stages and four more with perspective: DsDx and DtDy times the
  pixels along and lines down, in two DSP48E1s, or a triangle's S, T
  and W, each an accumulator stepped a pixel; W normalised and its
  table read, the reciprocal interpolated, S and T times it in two
  DSP48E1s, the quotient shifted and held to sixteen bits; each
  coordinate shifted, made relative and clamped; the corner of the four
  added, mirrored and masked; the tile's line times T; the address and
  TMEM; the texel out of its word and the palette; the texel as four
  channels; the filter. A pixel is offered to this pipeline when the
  combiner reads the texture, and reaches the pixel pipeline's first
  stage when its texel is two clocks from the combiner — so the
  coverage and shade are not delayed to meet the texel, they are
  computed late — and a pixel the combiner reads no texture for goes
  straight to the pixel pipeline, at the rate it had.
- **TMEM has one address, so a filtered pixel is four clocks**: it is
  offered four times, a texel each, the corner the fractions are
  nearest first, then that corner's two neighbours, then the far
  corner, which only `mid_texel` reads. The filter accumulates: the
  first texel times thirty-two and a half, plus each neighbour's
  difference from it times its fraction. The four channels' products
  are two DSP48E1s, two differences fourteen bits apart in one
  operand. The part does this in one clock from four copies of TMEM;
  this is the area's side of that trade.
- **Copy mode** goes down the same pipeline — its S a quarter of DsDx a
  pixel, no clamp, no perspective, one texel — and leaves it before the
  texel is made four channels: the sixteen bits or the palette's entry,
  and alpha compare, into the buffer.

The pieces are there because the stages to come need them: a span's
colour and depth are to be read in a burst before its pixels are
computed and written in a burst after, and a piece is that unit.

## What is not done

- **Level of detail.** Level 0 is drawn whatever `tex_lod_en` says
  (decided 2026-12-03, below), so with that bit set this and the model
  part, and the corpus leaves it clear. LOD_FRACTION reads as nothing.
- **TEX1**, which in 1-cycle mode is the first texture of the line's
  next pixel, reads as nothing. The model has it, and reports the
  line's last pixel, where the part has garbage; so no case can have
  it.
- **The texture filter as a YUV converter** (`bi_lerp` clear),
  `convert_one`, and a YUV texel: the model has none of them either.
  **A texel of a size its format does not have** reads as nothing, as
  in the model, which reports it.
- **Texture on a triangle that carries none** samples at whatever the
  last textured triangle's S, T and W have been stepped on to; the
  model gives nothing and reports it.
- **Copy mode to an 8-bit image, or from a texel that is not sixteen
  bits**: nothing is drawn to an image that is not 16-bit, and from
  another size of texel what is drawn is not the part's. The model has
  the 8-bit case and reports the others. It was looked at with the
  textures and left: an 8-bit image is two pixels to a word, which the
  buffer and the bursts do not have, outside fill mode, for any mode.
  **A triangle in copy mode** draws nothing, here and in the model:
  what the part draws is not described.
- **LOAD_TLUT's last byte at the very end of the 16 MiB the registers
  address** wraps here and reads zero in the model.
- **Depth**: a triangle's depth coefficients are skipped.
- **Combiner inputs**: NOISE reads as zero, and COMBINED, which is the
  first cycle's. **SHADE on a primitive that carries none** reads what
  the last shaded triangle's interpolators hold, stepped on — which is
  what the wiki and a console's pictures say of the part, though not
  the part's values; the model gives zero and reports it, and the corpus
  has no such case.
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

1. **The combiner in a DSP48E1, in a pixel pipeline. Done**, as above:
   four blocks, a channel each. 2-cycle mode is to be the same four
   taken twice a pixel, the nine bits of P going back to the inputs.
2. **Shade. Done**, as above. (This item said an attribute costs one
   multiply a line; it is three, because the value down the edge is a
   product too and not a running sum, and the run from the edge's pixel
   to the line's first is one — an edge can be two thousand pixels left
   of the line.) S, T, W and depth are to go through the same datapath,
   widened to their 32 bits.
3. **TMEM in block RAM**, the three loads, copy mode. **Done**, and
   with the next item a texel's decode and the filter: its texels are
   fetched one a clock through the one address TMEM has, the texel the
   fractions make the base first, four clocks a filtered pixel where
   the part takes one. That is the area's side of the trade; four
   copies of TMEM and of the decode would buy the clocks back.
4. **Textured rectangles, then triangles. Done**, as above: the
   reciprocal is a priority encoder over fifteen bits, a 64-entry table
   of 25 bits — an entry and how far it is above the next — one 9 × 8
   multiply and two of 16 bits by 17. (This said the filter was two
   5 × 9 multiplies a channel; it is one of 10 × 6 used twice, and two
   channels share a block.) **Level of detail is not built** (decided
   2026-12-03): in the model it is recalled from end to end, held by
   nothing, and asks for the reciprocal three times a pixel — the
   pixel, its neighbour, the one below. The RTL draws level 0 whatever
   `tex_lod_en` says, and the corpus leaves `tex_lod_en` clear, or the
   RTL and the model would part.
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
rules too fine for a random list, two more of them for textures, and
four generated lists of about forty commands for each of fill mode at
8, 16 and 32 bits, 1-cycle mode at 16 and 32 with a flat combiner,
1-cycle mode at 16 and 32 with SHADE in it, and copy mode at 16, and of
about eighty for each of 1-cycle mode at 16 and 32 with a texture —
and the RTL has to end each case with every register
read, the interrupt, and every word of a window round the image with its
ninth bits as the executor has them, and nothing written outside the
window.

**The corpus cannot hold what the model does not have.** The generator
fails if a case leaves anything in `Rdp::unimplemented`, so its combiner
settings keep to inputs that exist, and while one reads SHADE every
primitive is a shaded triangle. A shaded list's triangles have edges at
sixteen bits of fraction leaning either way with the major edge on
either side, half of them with coefficients that make a picture and
half with any 512 bits; three lists in ten compare alpha, and half are
anti-aliased, which is where a pixel's shade is taken off its corner.

**A copy list** has 4 KiB of bytes to load from, made from a seed the
corpus names, and must leave them as they were. It begins by loading
all of TMEM, so that a texel is seldom nothing, and then sets tiles of
every size, line and address, with masks, mirrors and shifts; moves the
texture image about, to odd addresses as readily as even, in all four
sizes; loads through all three commands, now and then one that must
load nothing; and copies rectangles out, flipped or not, with a palette
or without, from a tile that the mode can copy — set that way just
before if none is. TMEM is seen only through what is copied out of it.

**A textured list** loads TMEM as a copy list does and sets eight
tiles of any format and size, each with its extent — a fifth of the
extents any 48 bits, far corner before near as readily as not. Then,
of every twenty commands, twelve are primitives: texture rectangles
flipped and not, with steps of a texel, a half, two and anything, three
in ten starting at the exact middle of four texels and a few half a
texel from the largest S there is; FILL_RECTANGLE; and triangles that
carry texture coefficients, two thirds of them a picture — W from an
eighth to one — and a third any 512 bits, which is where W is nothing
or less and a quotient does not fit. The rest set tiles, extents, the
modes — perspective, the filter, `mid_texel`, the palette and its
kind, all at random — the combiner, which reads TEX0 or its alpha in
most of its inputs and SHADE in a third of its settings, and load
again. A primitive's tile is made one whose texels the model has, just
before, if it is not; while the combiner reads SHADE every primitive
is a triangle with shade and texture both.

**The two directed texture cases.** `reciprocal` is the divider's
table an entry a pixel: a strip sixty-four pixels across which W goes
from a half to one, S and T a half throughout so that the quotient is
the reciprocal itself, through tiles whose shifts and masks make its
low six bits the texel across and its next five, or the five above
those, the row; four lines interpolate each entry at four places.
`texture_print` is four rectangles: every pixel at the exact middle
of four texels with `mid_texel` and without; S passing the largest
value sixteen bits hold; and a tile whose far corner is before its
near one.

| Test | What it proves |
|---|---|
| `the_committed_corpus_is_what_the_executor_writes` | the file is byte for byte what the executor generates now |
| `the_rdp_runs_the_corpus_as_the_executor_does` | all 44 cases; and that lines go out in bursts: 5 389 bursts for 39 479 words, 771 of them of sixteen |
| `the_rdp_runs_lists_the_executor_generates_now` | ten more lists from another seed |
| `a_broken_rdp_does_not_pass` | 126 deliberate faults in the RTL, each caught by the committed corpus (`RETICLE_RDP_FAULTS` names the ones to try; all of them is a quarter of an hour). The first stage's 25: a command's length, the second START, the empty transfer, FREEZE, the interrupt, each coverage rule, the sticky bit, the change to XL, where the walk starts, the slope's dropped bit, crossed edges, the scissor's rejection and its field bit, a rectangle's last line, the fill colour's bytes, a line's first byte, the combiner's rounding, clamp and sign, alpha compare, the coverage written, the ninth bits, a burst at a row's end. And 20 for the pipeline and shade: a piece written before the pipeline is empty; the order of the coefficient words; the subline shade is taken on; the way back up the edge, missing and unasked; the line count's origin; the edge's fraction; each of the three sets of dropped bits; the run from the edge's pixel; the step along the line; the correction across, down and its two dropped bits; the clamp, both ways; shade's alpha as the colour's C; alpha compare decided once and not a pixel. And 30 for TMEM and copy mode: copy mode's quarter step, the flip, S at the corner, the last line, FILL_RECTANGLE's tile; the tile's corner, mirror, mask and left shift; SET_TILE_SIZE, and a load's extent left behind; the tile's line, the odd row, a texel's address by its size, a byte's two halves, the palette's upper index, the palette itself, alpha compare, the ninth bits; the texture image's width; a load from an odd address; LOAD_BLOCK's counter and its limit; LOAD_TILE's rows, in TMEM and in the image; the odd line and the 32-bit tile as loaded; LOAD_TLUT's sixteen bits and its four copies; a read burst at a row's end. And 51 for textures: TEX0 and its alpha as combiner inputs; a triangle's tile, where its texture words are and their order; the upper bits of DE and of DX, which a second multiplier has; the step along the line, and that it is a pixel's and not a texel's; a rectangle's sixteen bits and its whole step; perspective at all, a rectangle's W, a W below nothing, the sign a coordinate saturates by, the reciprocal's interpolation and its rounding, the quotient's clamp, W's normalising, one entry of the table a bit out; the clamp, when it applies, in copy mode, the fraction it leaves, its far texel, a far corner before the near one, T's corner for S; the filter at all, which corner it starts from, the far corner's weights, the two fractions exchanged, the half, the 256 a difference is multiplied with, two channels' products exchanged; `mid_texel` ignored and unasked, the mean's rounding; five bits widened, IA16, IA8, IA4, I4 and RGBA32 each read as another; the palette's kind, the palette ignored, a wide texel's index, a 32-bit texel's address and its halves; a pixel meeting the texel before its own; W left where the last line had it |
| `the_flag_is_cleared_by_mi_and_the_rsp_reaches_the_registers` | `dp_clear`, and both register ports asking at once |
| `the_mapped_netlist_runs_the_corpus` | the corpus again on **what the flow maps the RDP to** — lookup tables, carry cells, flip-flops, and DSP48E1s with the registers moved into them — each primitive simulated by the flow's own model of it. It needs the netlist the command line writes (`reticle fpga … --output-dir DIR`, then `RETICLE_RDP_NETLIST=DIR/n64_rdp.v`), says so and passes without it. **It is slow**: the netlist does not qualify for the compiled simulator, and the event simulator makes about two clocks a second of it, so a generated case is half an hour to an hour and `RETICLE_RDP_CASES` names the ones to run. A case must also take exactly the clocks the RTL takes. **Run so far, each passing**: `registers` and `small_print` on the netlist before TMEM; `fill8_0`, `shade16_0` and `copy16_2` on the one with it; and on the one with textures `small_print`, `reciprocal` (10 594 clocks) and `texture_print` (8 803), which between them use the perspective divider's two DSP48E1s, the filter's two, the attribute datapath's five and TMEM — seven of the 44. **Not run on the netlist with textures**: `fill8_0`, `shade16_0`, `copy16_2` again, though the attribute datapath and copy mode's pipeline changed under them, and any generated textured list, so a palette and a 32-bit texel have not been read on it. The other 37 have not been run on any netlist |
| `clocks_a_pixel` (ignored) | prints, and asserts nothing: half a 320 by 240 image as one triangle costs 2.58 clocks a pixel flat, 2.61 shaded, 3.00 textured and point sampled, 6.02 filtered, 6.28 filtered with perspective and 6.31 with shade as well |

Five of those faults were not caught by the corpus as first generated;
it was changed until they were — a step of the registers case, a
directed case, image widths that are not multiples of four, combiner
settings that form a product, and, when the generator stopped choosing
selects at random so as to keep to inputs the model has, a rectangle
with a negative K4 — and that is what the directed cases are for. All
twenty of the shade ones were caught by the shaded lists as first
generated. Of the thirty for TMEM and copy mode two were not, and one
of those was the fault's own doing — it changed a register nothing
reads. The other was FILL_RECTANGLE's tile: the generator left zeros
where a texture rectangle names its tile, so tile 0 was chosen either
way; it now puts something there, and one directed rectangle does.

**Of the forty-nine first written for textures eleven were not caught by the
textured lists as first generated**, and that was mostly the lists.
Two of the eight had the seed of two others — the seeds differed in a
bit the generator sets — and two thirds of the combiner's settings
read SHADE, which makes every primitive a triangle: there were twelve
texture rectangles in all, and a rectangle whose S moved a quarter of
its step drew the same picture. With the seeds apart, SHADE in a third
of the settings and lists twice as long, six of the eleven were caught.
The other five are what a random list does not reach — the exact
middle of four texels on both axes, three faults of it; S past the end
of sixteen bits; a tile whose far corner is before its near one, which
only a fault that left texel nothing unchanged could miss — and
`texture_print` is those. One entry of the reciprocal's table a bit out
was caught by the longer lists, by luck: `reciprocal` is there so that
it is not luck. **And one fault the first lists caught the second did
not** — a coordinate exactly in the clamping tile's far texel keeping
its fraction — which is what regenerating a random corpus does to what
it holds by chance; `texture_print` has a rectangle for that now. The
whole fault test is run again whenever the corpus changes, not only
the faults that were being worked on.

**What this does not catch**: anything the executor has wrong — and of
shade's rules a console's pictures hold only an edge on the left that
leans in, drawn without anti-aliasing: the first-subline case and the
correction to a covered sample are the model's reading, and the RTL is
the same reading; of TMEM, the loads, copy mode **and everything about
a texture no rule is a console's** — libdragon's tests assert a texel's
four channels and the scale of W, and the divider's table, the clamp,
the filter and a triangle's coordinates are the model's reading or its
choice (`docs/n64.md` section 10) — the wiki for the layouts and the rest recalled, as
`docs/n64.md` section 10 says of each, and for copy mode with a DsDx
that is not four the model itself calls its answer a guess; **a
reciprocal's table entry that no case reads through a pixel that shows
it** — `reciprocal` reads all sixty-four at four places each, but the
fault test breaks one; anything
outside what is built, which the corpus leaves out on purpose; SHADE on a primitive without it; and the real
`n64_rdram`, whose port is modelled in the test from its description.
The ninth bits are written to a port whose other end does not store
them yet. Nothing has run on a part.

## What each rule is held to

The RTL is the executor's RDP, so the question is what that was held
to. `docs/n64.md` section 10 has the table rule by rule; in short:

- **A console's framebuffers** (snapper64's dumps, MIT, 4 679 pictures
  matching exactly; this said the 216 of a shaded triangle were about
  something the RTL did not have, which stopped being so when shade
  was built): shade's interpolation for an edge on the left leaning
  in; which pixels a triangle covers with and without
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
- **libdragon's tests, read and not run**: a texel's four channels in
  each format but through an IA16 palette, and that a W of `7FFF` is
  one.
- **Recalled, with no witness** `[R]`: the ninth bits fill mode writes;
  that crossed edges and lines wholly outside the scissor draw nothing;
  that sublines above YH do not count; the combiner's K4, K5 and key
  inputs; TMEM's layout, the loads and copy mode; a triangle's S, T and
  W, by analogy with shade; when a tile clamps and what a clamped
  coordinate's fraction is; the filter's three texels and its
  rounding.
- **Chosen, where nothing was recalled either**: the perspective
  divider's table and its rounding, and what a W of nothing does. The
  quotient's low bits are the model's and not the console's.

## Size and speed

`reticle fpga ip/video/n64_rdp/rtl/n64_rdp.v --top n64_rdp --device
xc7a100t-fgg484 --speed-grade 2 --report`, as built on 2026-12-03:

| | first stage | with the pipeline and shade | with TMEM, the loads and copy mode | with textures in 1-cycle mode |
|---|---|---|---|---|
| LUT6 | 2 955 | 4 311 | 5 841, eight levels deep at most | **8 147**, eleven deep at most |
| flip-flops | | 1 820 | 2 237 | 3 177 |
| CARRY4 | 196 | 328 | 464 | 588 |
| DSP48E1 | 0 | 8 | 12 | **18** |
| RAM32M | 0 | 5 | 24: the tiles 16, the piece's buffer 5, a load's sixteen words 3 | 24 |
| SRL16E | | | 8 | 24 |
| RAMB18E1 | 0 | 0 | 6: TMEM | **6** |

(The third column was measured again with the flow the fourth was
measured with, `origin/master` at `fd8ceef4`, and is the same 5 841.)

The eighteen blocks: four for the combiner, a channel each; five for
the attribute datapath's three products, two of them in two halves; the
line's address, Y times the image's width; DsDx and DtDy times the
pixel's place; the tile's line times T; a load's row times the texture
image's width; S and T times the reciprocal; and the filter's two, two
channels each. A load's nine-by-nine, line times the tile's line, and
the reciprocal's nine-by-eight interpolation the flow leaves in lookup
tables as too small for a block.

**Where the 2 306 of textures went, measured**: by leaving one thing
out and synthesising again, which takes three seconds. Perspective is
519 — the two quotients' shifts of up to fourteen places and their
clamps, W's normalising, the table, the nine-by-eight — and is where
the eleven levels are: without it the deepest path is eight. A
triangle's S, T and W are 596: 384 bits of coefficients, three 27-bit
accumulators, and the attribute datapath's operands chosen among seven
at 32 bits. The filter is 413, and was 803 with a multiplier a channel
in lookup tables: pairing the channels on a block each took 390 off.
The texel's four channels are 142 and the clamp 63. The other 570 or
so are the rest of the texture's pipeline, which copy mode had the
first half of in another shape.

**Where the 1 530 of this stage went** is again not measured piece by
piece. The likeliest single thing is the two coordinates' shifts, each
thirty-two bits either way by the tile's four; after them a load's
arithmetic, which is all its own and used once a row.

The combiner's multiply and the line address's were in lookup tables
and both are in blocks now. (This said the attribute datapath took four
blocks, one product split in two, and that the line address was still
in lookup tables: nobody had looked. The eighth block is the line
address.)

**What the flow moved into the blocks**, read off the netlist it
writes: into each combiner block its three input registers and its sum
(`AREG`, `BREG`, `CREG`, `PREG`); into the three attribute blocks their
product registers, and into two of them a copy of an operand register
with that register's own enable on `CEB2` — the line count, and the
major edge's fraction; into the line address's block both operands,
the image's width and the line's Y, each with its own enable. Every
one is the register the RTL has, with the enable the RTL gives it.
`the_mapped_netlist_runs_the_corpus` is the check that this is so by
more than reading.

**Where the 1 350 went** is not measured piece by piece. By count of
what was written: each channel of shade keeps 111 bits of coefficients
and a 20-bit interpolator, and corrects to the first covered sample
with four 27-bit additions — about 130 lookup tables a channel that
only an anti-aliased edge pixel needs. **That is the first thing to
cut if this has to shrink**: one such adder shared, at the cost of a
few clocks on each pixel whose corner is not covered.

**Timing: 11.04 ns between registers, 90.6 MHz, against the part's
62.5** (8.72 ns before TMEM and copy mode, 10.02 before textures). That is the flow's own timing model for the RDP behind a
four-pin harness, with the clock asked for at 16 ns:

```sh
reticle fpga testdata/ip/n64_rdp_timing.v ip/video/n64_rdp/rtl/n64_rdp.v \
    --top n64_rdp_timing --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/n64_rdp_timing.rcf \
    --timing-driven --place-effort 1 \
    --bitstream harness.bit --timing-endpoints endpoints.txt
```

`routed timing estimate: sys 11.04 ns of 16 ns`, with the flow of `origin/master` at `fd8ceef4`. Every one of the bitstream's 500 826 set bits decodes — into 316 106 features over 3 392 tiles and 10 953 bits of frame ECC, none unexplained — and the interconnect arcs they select are exactly the ones the router chose and the block RAMs' ties added: 14 744 of 14 744 signals routed. **It routes without `--region` now.** (This said the flow did not route this design unless the whole die was loaded: its router gave up with two nodes oversubscribed. That was the flow as it was on this branch's base; the region and routing fixes since are why the command above has lost `--region 0,0,147,208 --max-pips 90000000`, and the 10.02 ns before textures was measured the old way, so the two figures are not one flow's.) The latest paths are the reciprocal's: its table's two halves through the nine-by-eight and the subtraction into the operand register of S's and T's multipliers, at 10.8 to 11.0; then a coordinate's shift, corner and clamp, at 9.5, and shade's correction to a covered sample, at 9.2.

**How fast it draws: from 24 million pixels a second at 62.5 MHz, flat,
to 10 million, filtered.** Counted in simulation (`clocks_a_pixel`),
with RDRAM granting a burst the clock after it is asked and taking a
word a clock, on a triangle whose lines average 160 pixels:

| | clocks a pixel | million pixels a second at 62.5 MHz | a 320 by 240 image, times a second |
|---|---|---|---|
| flat | 2.58 | 24.2 | 315 |
| shaded | 2.61 | 23.9 | 311 |
| textured, point sampled | 3.00 | 20.8 | 271 |
| textured, filtered | 6.02 | 10.4 | 135 |
| textured, filtered, with perspective | 6.28 | 9.9 | 129 |
| the same and shaded | 6.31 | 9.9 | 129 |

(Flat and shaded were 2.64 and 2.68 with copy mode's own pipeline,
which every piece waited for whatever its mode; that clock a piece has
gone, as was said it would when textured pixels shared the pipeline.)
At thirty frames a second that is each pixel of a 320 by 240 image
drawn ten times over flat, and four times filtered — **which is the
figure to watch**: a game's scene is filtered and textured nearly
everywhere, drawn over itself two or three times, and this has no
blender and no Z-buffer in it yet. Of a filtered pixel's six clocks
four are its texels through TMEM's one address, one is its word in the
burst, and the rest is the piece's wait for the two pipelines to
empty — ten stages now from a coordinate to the buffer, fourteen with
perspective — and the port's
handshake. Of the 2.6 clocks of a flat one, one is the pixel in the pipeline and one is its
word in the burst, and the rest is the four clocks a piece waits for the
pipeline to empty and the port's handshake; a line costs four clocks
before any pixel, a shaded one five more and a textured one four; a
list word is fetched in about eight.

**The trade made.** The part draws a pixel a clock in 1-cycle mode.
This computes one a clock and then spends a second clock writing it,
because a piece is computed whole before it is written and nothing is
computed meanwhile. A second buffer would let the next piece be
computed during the burst and bring a flat pixel near 1.2 clocks, for
about 30 lookup tables of memory and a little control. It is not
built, because the stages to come change what bounds the rate: with
image read and a Z-buffer a 16-bit pixel is four words on the one
RDRAM port — colour and depth read, colour and depth written — so four
clocks a pixel whatever the pipeline does. Area was preferred, as
asked, and the figure to watch is the port's, not the pipeline's.

**What the size is worth.** The plan's guess for the whole RDP was
20 000 to 30 000 lookup tables, and the console's other blocks leave it
about 20 000 of the part's 63 400. This is 8 147 with the blender,
2-cycle mode, the Z-buffer and image read to come: the edge walker,
the span writer, seven interpolated attributes of the eight, one
combiner cycle, TMEM with its loads, and a texture sampled at level 0.
**What to cut first if it has to shrink**, in the order of what was
measured: perspective's two fourteen-place shifts could be one, used
twice, on a pixel that is four clocks anyway; and shade's correction
to a covered sample, 130 lookup tables a channel, is still four
adders where one would do.
