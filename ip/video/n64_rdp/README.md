# n64_rdp — the Nintendo 64's rasteriser, as far as it is built

The RDP of the console [`docs/n64.md`](../../../docs/n64.md) plans: the
block that takes a list of drawing commands and writes pixels into
RDRAM. **It draws a textured triangle in 1-cycle or 2-cycle mode,
blends it with what the image holds, compares its depth with a
Z-buffer's and writes it back, and dithers it.** It has the DP
registers, command lists from RDRAM or the RSP's DMEM, fill mode,
TMEM with its three loads and the tile descriptors, copy mode, and
primitives in 1-cycle and 2-cycle mode whose colour comes from
registers, from a triangle's shade and from one or two textures — point
sampled or filtered, with perspective or without — through a pixel
pipeline with the colour combiner in DSP48E1s, the alpha fixup, the
colour image read a piece at a time, both passes of the blender, the
depth compare and update in all four modes from a triangle's depth or
the primitive's, and colour dither by either matrix.

**Read [what each rule is held to](#what-each-rule-is-held-to) before
trusting a pixel.** The RTL is held to a model, and the model is partly
held to a console's framebuffers and partly a reading.

**The model is still ahead of this only in level of detail.** The
executor's RDP has the whole pixel pipeline of 1-cycle and 2-cycle
mode — shade, texture with perspective and the filter, both combiner
cycles, both blender passes, depth, dither (`docs/n64.md` section 10).
Of that the RTL has all but level of detail: texture is drawn at level
0. (This said the RTL had neither depth nor dither, before stage E.)

## What is here

```text
ip/video/n64_rdp/
  reticle.ip
  rtl/n64_rdp.v                  all of it: n64_rdp, a channel each of shade and of the combiner, a texture attribute, a coordinate's shift and clamp and its wrap, the filter; the blender is inside n64_rdp
tests/n64/rdp.rs                 the same machine as a program: the specification
tests/n64/rdp_corpus.rs          command lists for it, and what it says they draw
testdata/ip/n64_rdp_corpus.txt   80 of them, written out
tests/ip_n64_rdp.rs              the RTL held to the corpus
tests/n64_rdp.rs                 the model's own tests: registers, commands, edges, flat pixels
tests/n64_rdp_pixel.rs           and its pixel pipeline, all of which but level of detail is here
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
| `xbus_req`, `xbus_addr[11:3]`, `xbus_ready`, `xbus_data[63:0]` | Connect to the matching `n64_rsp` ports. The RDP holds the request and address until the cycle with `xbus_ready` high, when the RSP supplies one command word with the lowest-addressed byte in bits 63:56. |
| `cmd_*`, `wr_*`, `rd_*` | the console's RDRAM port (`docs/n64.md` 3.3) as `n64_rdram` builds it. The RDP requests ninth bits with `cmd_nine` on writes, depth reads and 16-bit image reads, with the coverage SAVE exceptions below. Commands, texture loads and 32-bit image reads need only the ordinary data. The RDP holds `cmd_valid` until the one cycle of `cmd_ready`. A command read takes four to sixteen 16-bit words in groups of four. A write is a burst of one to sixteen words that does not cross a 512-word row. `wr_data[17]` is the ninth bit of the byte at the lower address and `[16]` the other's, each written with its byte's enable |
| `busy` | high while a list is being fetched or drawn, for a testbench |

## What is implemented

**Blending a flat rectangle.** With a 16-bit image read in one-cycle
mode and no texture, the RDP can launch a pixel on each returned word.
The blender uses that entry several clocks later. A gap in the response
leaves a gap in the pipeline. Previously the pipeline waited for the
whole piece.

**Coverage SAVE.** With image read enabled, a 16-bit colour write in
one- or two-cycle mode leaves the two hidden bits in memory. The RDP
is their only writer. It still copies the high coverage bit into bit
zero of the colour. For a flat rectangle as above, each piece before
the last can skip the hidden read as well when anti-aliasing,
colour-on-coverage, depth compare and blending against memory coverage
are all off. The last piece still supplies the carry to a later
two-cycle primitive. `a_flat_blend_preserves_coverage_and_launches_on_colour_beats`
checks a row split, a stall on each beat, and the uncovered last pixel.

For two full pieces in the same row that both skip hidden reads
and have depth writes off, the next colour read precedes the current
write. A pixel can launch once its colour has arrived and the write
has freed its output slot. The two streams can finish in either order.
The read and write positions reuse the saved word counters. The test
`a_flat_blend_can_read_and_write_at_independent_rates` holds each
stream back in turn and checks the output during stalls.

When both depth and colour are needed, a colour burst that fits in
one row can be queued while the last depth burst is returning. The
port returns them in issue order. If the grant comes late, the same
request stays on the bus across the end of the depth burst.
`the_colour_read_can_follow_depth_without_a_gap` checks both cases.

After the pixel pipeline drains, a piece with no possible writes
advances without sending either the colour or depth write bursts.
The decision is conservative since alpha lookahead can still mask
more pixels at writeback. `an_occluded_piece_sends_no_write_commands`
checks the command stream and the contents of both buffers.

**Writing during blending.** Once a pixel can be written and all
texture taps have issued, the colour burst can start while the texture
queue and blender drain. A one-cycle primitive without textures can
even launch more pixels during the burst. For these pieces `gk` counts
completed results, including masked pixels. The write port waits for
the result at its cursor and uses it for both halves of a 32-bit
colour. The depth burst still follows the last colour beat.

### Parallel texture sampling

Set `PARALLEL_TAPS=1` on the RDP, `n64_core` or `n64_console` to issue
one complete texture sample per clock. Each of four ports has a copy
of TMEM and its palette. Loads update all four together. The additional
three ports cost 18 RAMB18 blocks on a 7-series FPGA. Each independently
wraps and mirrors its corner, computes the odd-row address and looks up
the palette entry. The default uses one port. Enabling snapshots also
selects the single port to keep the saved pipeline layout unchanged.

The parallel filter multiplies the base and its two neighbours by
weights summing to 32. It adds 16 before shifting the sum right five
bits. At the exact centre with mid-texel averaging enabled it adds
all four values and rounds the average instead. The result and texture
tag travel together through the two extra filter stages.

`parallel_taps_draw_the_same_images` checks the drawing corpus against
the executor and checks that exchanging the two neighbour weights
breaks it. The ignored tests `clocks_a_pixel` and
`clocks_a_pixel_parallel` draw the same 38,320-pixel triangle with a
one-clock memory grant and a word transferred per clock.

| Triangle | Single port, clocks per pixel | Four ports, clocks per pixel |
| --- | ---: | ---: |
| Filtered perspective | 4.40 | 2.72 |
| Filtered perspective with blending and depth | 5.54 | 5.03 |
| Two filtered textures, perspective, shade and blend | 7.64 | 4.69 |
| Same with depth | 8.79 | 6.52 |

These figures measure the rasteriser alone. Depth and colour transfers
still share one memory port.

Copy, fill, ghost pixels for alpha compare and the streaming rectangle
path keep their own schedules. The test
`colour_writes_follow_the_blender_without_overtaking_it` saves the
machine at an early write request, compares prompt and stalled
transfers and checks that stalled data stays stable.

**The registers** `[W: Reality Display Processor/Interface]`: START, END,
CURRENT and STATUS, as `docs/n64.md` 3.4 lists them — START taken once
and held while pending, END starting a transfer or extending the last
one, XBUS, FREEZE and FLUSH through their set and clear bits, PIPE_BUSY
and GCLK from a transfer's start to SYNC_FULL. The four counters read
zero.

SYNC_FULL raises the interrupt and clears PIPE_BUSY after the preceding
primitive's last write has been accepted at the RDRAM port.
`sync_full_waits_for_the_last_depth_write` stalls the final colour and
depth beats for 64 clocks each and checks both signals throughout,
with serial and parallel texture reads.

**The list** comes from RDRAM by default. Setting XBUS in DPC_STATUS
selects the RSP's DMEM for command reads. CURRENT advances by eight
bytes per 64-bit word and is compared with END at its full 24-bit
width. Only the DMEM address wraps at 4 KiB. Texture loads, colour
and depth traffic always use RDRAM.

The first word determines the command length. In RDRAM, a fetch of
the remaining words stops at the earliest of the end of that command,
END and the next 32-byte boundary. Decoding one word can overlap the
first beat of the next. XBUS still fetches one word per request.

A producer wrapping its RDRAM command buffer can write a new START and
END before CURRENT reaches the old END. The RDP used to drop the unread
tail of the old list, including whole triangles. It now keeps fetching
through the old END. CURRENT tracks that fetch, the END register reads
back the new bound, and STATUS bits 10 and 9 hold START and END pending.
Another END extends the queued list. Its START takes effect between
commands after the old transfer, clearing both flags. A pause preserves
the queue. The test `an_rdram_list_can_queue_behind_an_unfinished_transfer`
checks both register ports and an interrupt in the old tail.

The RDP checks XBUS, FREEZE and FLUSH between requests. Once offered,
a request stays on its original port until acknowledged. An explicit
replacement under FREEZE, FLUSH or XBUS can still discard a list. The
RDP drains the old reply in that case. A command split across two writes
of END runs when it is whole — 4, 6, 12, 14, 20 or 22 words for a
triangle, 2 for a texture rectangle and 1 for everything else.

**Attributes kept**: SET_OTHER_MODES (the cycle type, the blender's
sixteen bits of selects, `force_blend`, image read, `cvg_x_alpha`,
`alpha_cvg_select`, `color_on_cvg`, anti-aliasing, the coverage
destination, alpha compare, perspective, the filter and `mid_texel`,
the palette and its kind), SET_COMBINE_MODE's two cycles, the scissor
with its field bits, the fill colour, the fog colour with its alpha,
the blend, primitive and environment colours, the primitive LOD
fraction, the key's centres and scales, K4 and K5, the colour image, the
texture image, and the eight tiles — SET_TILE's fields, and the extent
that SET_TILE_SIZE and every load leave. Every other attribute command
is taken and dropped.

**Primitives**: triangles `0x08` to `0x0F` (their shade, texture and
depth words kept), FILL_RECTANGLE, which is a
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
  fraction; alpha compare against the blend colour, pixel by pixel;
  the blender, below; coverage in the pixel as `cvg_dest` says — clamp,
  wrap, zap or save, against memory's coverage.
- **2-cycle mode**: the combiner twice a pixel, the first cycle's
  selects and then the second's. A and B read the first cycle's nine
  bits of COMBINED as −128 to 383, C as −256 to 255. D's extension
  falls above the result. The same applies to COMBINED alpha where
  selected. In a first cycle the model and RTL use zero for COMBINED
  and its alpha. The part uses the previous pixel's values
  `[W: Hazards]`. The blender runs twice, its first pass's colour the second
  pass's input, and its first pass's memory the pixel's before in the
  walker's order — to the left with the major edge on the left, to the
  right with it on the right, where a piece is twelve pixels (four at 32
  bits) and reads one past its end — and at a line's start the last
  pixel read before it (`[W: Hazards]`; which pixel, angrylion-rdp-plus,
  `docs/n64.md` section 10). **Alpha compare in 2-cycle mode** is the
  next pixel's in the walker's order: its first cycle's alpha after the
  fixup with its own coverage, and at a line's end the pixel one past
  the span `[W: Commands, Set Other Modes, Hazards]` (angrylion-rdp-plus
  measured which pixel and the fixup). That pixel goes down the pipeline
  as a *ghost* that writes nothing: after each piece with the major edge
  on the left — the next piece's first pixel, or the one past the line
  — moving neither shade, depth, S, T, W nor X on; before each line
  with it on the right. Each pixel's verdict is kept by its place in
  the piece and gates its colour and depth as the piece goes out. (This
  compared the pixel's own last cycle until 2026-12-09.)
- **The second texture and TEX1**: in 2-cycle mode the tile after the
  primitive's is its second texture — its own format, size, line,
  extent, clamp, mirror and mask — which is the first cycle's TEX1 and
  the second cycle's TEX0. TEX1 in 1-cycle mode and in the second cycle
  of two is the first texture of the line's next pixel, as the model
  has it: the pixel to the right when the major edge is on the left, to
  the left when it is on the right.
- **The alpha fixup**: with `cvg_x_alpha` the coverage times alpha,
  255 counting as 256, rounded; with `alpha_cvg_select` alpha is that,
  or the coverage times 32, held to 255; a pixel anti-aliased to no
  coverage is not drawn.
- **Image read**: with `image_read_en` a piece's words are read from
  the colour image in a burst before its pixels are computed — memory's
  colour, five bits widened by zeros at 16 bits, and its coverage, from
  the ninth bits and the lowest at 16 and from the second word at 32.
  Without it memory is black and its coverage full.
- **The blender**, by the model's arithmetic (`Rdp::blend_pass`): P × A + M
  × B on five-bit factors, P and M the pass's input, memory, the blend
  colour or fog, A the combiner's alpha, fog's, SHADE's or nothing, B
  one less A, memory's coverage, all or nothing; the last pass blends
  when `force_blend` is set or an anti-aliased pixel's coverage does not
  overflow memory's, and divides when it is not forced — P × A + M ×
  (B + 1), as forced, by A and B without their low two bits, and four,
  through an exact table of fifteen reciprocals; against memory's
  coverage, dividing or not, A and B are first moved right by how far
  the pixel's dz exponent and memory's are apart (memory's 15 when
  depth is not compared), then A loses its low two bits and B gains
  them (both taken from angrylion-rdp-plus, `docs/n64.md` section 10;
  this was M × (B + 4) dividing, and the masking alone); a pixel of full
  alpha with A and B the combiner's passes its colour through; and
  `color_on_cvg` keeps memory's colour where coverage does not
  overflow.
- **Depth** (`Rdp::depth`, `z_decode`, `z_encode` and the compare in
  `cycle_pixel`), with `z_compare_en` or `z_update_en`, in 1-cycle and
  2-cycle mode:
  - the pixel's depth: with `z_source_sel` SET_PRIM_DEPTH's, the whole
    part of its s15.3, and dz the place of its delta's highest bit;
    else the triangle's, by shade's arithmetic in all 32 bits —
    brought to the line by the attribute datapath, stepped a pixel —
    then corrected to the first covered sample without the low ten
    bits of anything (the value's bits 31:10 and a quarter of DzDx's
    and DzDy's for each quarter across and down, rounded down), and
    its bits 30:13 where its top two bits are 00 or 01, the farthest
    where they are 10 and nothing where they are 11. (This said
    corrected in all 32 bits and nothing where below nothing;
    angrylion-rdp-plus has the rules here, measured, `docs/n64.md`
    section 10.) And dz the sizes of
    DzDx's and DzDy's upper halves — a negative one's its ones'
    complement, -8.0 being 7 — summed, and the number of bits the sum
    takes, held to 15: a sum of 8 is dz 16. (This said the sizes
    summed, held to between one and 0x8000 and rounded up to a power of
    two, a sum of 8 being dz 8; angrylion-rdp-plus has the rule above,
    measured, `docs/n64.md` section 10, and nothing else held either);
  - memory's depth out of a Z-buffer word: three bits of exponent,
    eleven of mantissa, and dz in its lowest two and its two ninth
    bits; the address is SET_Z_IMAGE's and the pixel's place in the
    colour image, sixteen bits a pixel whatever the colour's size;
  - the compare with the larger of the two dz, times eight, as slack:
    "farther", "nearer", "in front" and the farthest depth in memory;
    opaque and interpenetrating surfaces pass where in front when
    coverage overflows and where nearer when not, transparent ones
    where in front, decals where within the slack both ways; over the
    farthest depth in memory every pixel passes but a decal, which
    never does; an edge blends only where it is not in front by more
    than the slack;
  - the word written for a pixel that is drawn: the depth compressed,
    dz's upper two bits beside it and its lower two in the ninth bits.
- **Dither** of the colour (`cycle_pixel`): by the magic square or the
  Bayer matrix, at the pixel's X and Y — Y's bits 2:1 under a scissor
  that keeps one field — a channel whose low three bits exceed the
  entry goes up to the next multiple of eight, held to 255; before a
  16-bit image's five bits are taken.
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
  its corner is not covered — without the low fourteen bits of
  anything: the value's bits 31:14 and a quarter of DX's and DY's for
  each quarter across and down, rounded down; clamped. Each of those
  loses the low bits the model says it loses. (The correction took all
  32 bits of each until angrylion-rdp-plus was measured; S, T and W,
  which it does not correct, never were. `docs/n64.md` section 10.)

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
  alpha fixup; then the blender. The pre-adder is not used — the flow
  does not infer it — so A − B is ten bits of carry chain a channel.
- **In 2-cycle mode** a pixel goes through the combiner's two stages
  twice, the second time with the first's nine bits as COMBINED, and
  through the blender's two twice; so pixels are offered three clocks
  apart, which is what the 2-cycle figures below cost.
- **The blender** is a pass in two stages: P × A and M × B in four
  DSP48E1s — red and green fourteen bits apart in one operand, blue
  alone, so placed that the flow gives it a block — then the sum, and,
  dividing, the sum times one of fifteen reciprocals of 2^17, rounded
  up, three more blocks: the divisor is a multiple of four from 4 to
  60, and each reciprocal is exact for every sum there can be.
- **Depth** is a piece's too. With `z_compare_en` its sixteen words
  of depth, one a pixel, are read in a burst before anything else —
  before its colour, with image read — into a buffer of their own; with
  `z_update_en` the words made for its pixels go out in a burst after
  its colour, each written where its pixel is drawn. So a 16-bit pixel
  with both, and image read, is four words on the port, as was
  expected. A triangle's depth is one more attribute through the
  datapath, after S, T and W: a clock a line, with DzDx's low five
  bits times the pixels from the edge beside it (a six-by-thirteen-bit
  product the datapath's blocks do not have). Its value at the pixel
  is an accumulator stepped by all of DzDx; its correction to the first
  covered sample is four 24-bit terms of DzDx's and DzDy's bits 31:10
  in stage 1 (four 34-bit terms of all their bits until 2026-12-09)
  and the sum with the value's bits 31:10 in stage 2; in stage 4 memory's word is taken apart, the slack made, and the
  four comparisons registered, and the mode decides in stage 5 with
  the coverage's overflow. No block is added.
- **Dither** is made as the buffer goes out, after the blender and its
  reciprocal, not in front of them: the entry from the pixel's X —
  a piece begins a multiple of four pixels into its line — and the
  line's Y, three compares and three five-bit increments.
- **Image read** puts a burst of reads in front of each piece's
  computation: the piece's words are read into a buffer of their own
  (sixteen of eighteen bits, and eight more for a 32-bit image's second
  words), and the blender reads memory from there.
- **Fill mode** goes round all of that: its words come from the fill
  colour and the address, straight into bursts.
- **TMEM** is six block RAMs of a byte: its lower and upper half each
  as the bytes at even and at odd addresses, and a copy of the first
  two bytes of every 64-bit word of the upper half, which is the copy
  of a palette entry that is read. So a texel of any size is one
  address in the four, and its palette entry one address in the two the
  clock after. Each has one address, a load's or a draw's: the two
  never happen at once.
- **Texture loads** write both bytes of an aligned RDRAM beat directly
  to the even and odd banks. The next read can start as soon as the
  arbiter grants it. Separate counters track words still to request and
  words still to return. Each request ends at or before a row boundary.
  `texture_loads_accept_ordered_bursts_without_a_gap` grants three reads
  before returning the first word, then checks both halves of TMEM and
  the palette copy before and after restoring in the middle of a burst.
  Odd source addresses and palette loads use the sixteen-word buffer
  and the byte path. In the stalled 128-byte
  RGBA32 test, with four commands and an SDRAM row boundary, an aligned
  LOAD_TILE takes 147 clocks including setup and sync, down from 292.
  LOAD_BLOCK takes 138, down from 286. The odd-address cases still take
  319 and 289 clocks respectively.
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
- **The filter uses three taps** for ordinary filtering. It starts
  at the nearest corner and adds each neighbour's difference from
  that corner weighted by its fraction. The third tap forwards the
  completed sum. Mid-texel mode still issues all four taps so that
  exactly halfway in both directions it can average all four. Two
  channels share a DSP48E1, with their differences fourteen bits apart.
- **Texture work overlaps depth and colour reads.** The texture unit
  starts as soon as a piece requests memory. Each result carries its
  texture index and a bit saying whether it launches a pixel. The
  queue holds 64 results. Even two textures for sixteen pixels, one
  extra pixel for alpha compare and one priming texel use at most 35.
  The combiner waits for each pixel's memory, including its neighbour
  for a first blend pass from the right. Ghosts and 32-bit images wait
  for the whole piece. The queue is save region 12 of the console.
  `textures_run_a_piece_ahead_of_stalled_depth` holds the first request
  for 170 clocks, checks all 35 results queued and 105 or 140 taps
  issued, then restores and replays the piece.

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
- **TEX1 on a line's last pixel**, where it is the first texture of a
  pixel that is not covered: the part reads garbage, and the model
  reports it, so no case has it. Elsewhere TEX1 is built; the
  directed case `next_texel` has the pixel after the last drawn one
  covered and not drawn.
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
- **A Z-buffer at an odd address**: its words are taken from the even
  one below. The wiki asks for 64-byte alignment. And a Z-buffer that
  overlaps the colour image may draw otherwise than the model: a
  piece's colour is written whole before its depth, where the model
  writes a pixel's colour and then its depth; the corpus keeps them
  apart.
- **What an interpenetrating surface does to coverage**: the model
  reports it and draws the pixel as an opaque surface would; this
  draws it as an opaque surface, and the corpus has no case where the
  two would differ. **Nor the part's widening of memory's dz where the
  format is coarse**, which the model does not have either.
- **Combiner inputs**: NOISE reads as zero, and COMBINED, which is the
  first cycle's. **SHADE on a rectangle** is zero in the combiner and
  the blender, as in the executor. This keeps a preceding triangle's
  colour and opacity out of rectangular overlays. It is a choice for
  an undefined input. On an **unshaded triangle** the interpolators
  keep stepping as before. A console's pictures of such triangles show
  varying colours, though they do not tell us the initial values
  (`a_shade_nobody_set` in `tests/n64_rdp_snapper.rs`).
- **Dither by noise, and alpha dither**: none; the model reports both,
  and the corpus leaves them out.
- **COMBINED in a first cycle** is nothing, as in the model; the part's
  is the pixel before's `[W: Hazards]`.
- **An 8-bit image outside fill mode**, and **a 16- or 32-bit image at
  an odd address**: nothing right is drawn. The wiki asks for 64-byte
  alignment.
- **An RDRAM list beyond 8 MiB** wraps at the port's 22-bit word
  address limit. The console reads zeros.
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
   fractions make the base first. At this stage filtering took four
   clocks. The ordinary path now takes three. That is the area's side of the trade; four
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
5. **The blender, 2-cycle mode, the second texture and image read.
   Done**, as above. (This said the blender was two 5 × 8 multiplies a
   channel a pass and the division by one of sixteen multiples of four
   from 4 to 64; the multiplies are of 8 bits by 6, two channels to a
   block, and the divisor is one of fifteen, 4 to 60, since A and B
   without their low bits are at most 7 each.)
6. **Z**, read and written back through the RDRAM port a piece at a
   time as the colour is now, and **dither**. **Done**, as above. The
   coverage half of this item arrived with image read.
7. **XBUS. Done** through the DMEM read port of `n64_rsp`.

One thing a console's pictures say about the part's own pipeline, for
whoever wants its timing and not only its pixels: a change to a
combiner input reaches the last 24 clocks of the primitive before it, a
line costs its pixels and one clock more, and never fewer than eight
(`tests/n64_rdp_snapper.rs`, `rectangles_without_their_syncs`). The
model does not have that and this need not.

## How it is held

`tests/ip_n64_rdp.rs`. The executor's RDP writes a corpus —
`testdata/ip/n64_rdp_corpus.txt`: the registers on their own, a case of
rules too fine for a random list, two more of them for textures, two
for the second cycle and the blender, two for depth and dither, and
four generated lists of about forty commands for each of fill mode at
8, 16 and 32 bits, 1-cycle mode at 16 and 32 with a flat combiner,
1-cycle mode at 16 and 32 with SHADE in it, and copy mode at 16, and of
about eighty for each of 1-cycle mode at 16 and 32 with a texture,
and of about sixty for each of 1-cycle and 2-cycle mode at 16 and 32
blended, without depth and with it —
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

**A list with depth** is a blended list drawn over a Z-buffer, after
the largest image in the window, that it first clears in fill mode as
a game does — to the farthest depth or to any two words, then up to
three rectangles of it to any, so that memory's depths and dz are of
every kind. Each SET_OTHER_MODES then has the primitive's depth in
three of ten, the compare and the update each in three of four, the
four modes, and dither by either matrix or none; SET_PRIM_DEPTH comes
among the colours, any depth with a delta of nothing, a bit, under 64
or anything. While a pixel's depth is its triangle's every primitive
is a triangle that carries depth — three times in four a picture: a
depth anywhere in the range, one time in eight any 32 bits, below
nothing as often as not, and changes from a sixteenth of a unit to
thousands a pixel. **The model cannot draw** an interpenetrating
surface whose coverage overflows in front of memory, and says so; a
list in which that happens is made again from the next of a run of
seeds, so that the interpenetrating mode is in the corpus only where
it does not.

**`depth_print`** is what a list with depth cannot have: TEX1 as the
next pixel's texture, with the major edge on the right, on a triangle
whose depth is written — the texture's attributes start a pixel
before the line, depth's must not — and dither by each matrix under a
scissor that keeps one field. **`zbuffer_print`** is the compare's
small print: decals at the primitive's depth exactly the slack in
front of memory and exactly the slack behind; an anti-aliased
interpenetrating triangle at memory's own depth over coverage of
nothing, whose edges pass as nearer and blend; an anti-aliased opaque
triangle far in front, whose edges pass and must not blend; and an
opaque and a transparent triangle at the farthest depth there is,
over the farthest.

**A blended list** is a textured list with the blender's sixteen bits
of selects at random, and `force_blend`, image read, `cvg_x_alpha`,
`alpha_cvg_select` and `color_on_cvg` each at random; never depth,
alpha dither or `tex_lod_en`. Its combiner's two cycles read TEX0, TEX1
and COMBINED as the cycle has them, never TEX1 in the second cycle —
which is the next pixel's, and which the model reports on a line's
last pixel — and SHADE in a third of its settings. In 2-cycle mode the
tile after a primitive's is made one whose texels the model has, too.

**The two directed cases of the second cycle and the blender.**
`next_texel` is TEX1 where it is the next pixel's first texture, in
1-cycle mode and in the second of two, with the major edge on either
side and the pixel after the last drawn one covered but not drawn,
which a generated list cannot have. `blend_print` is what the
generated lists did not reach when the faults were first run (below):
a background of many colours with no coverage, an anti-aliased
triangle over it that divides against memory's coverage with an A
whose low bits are not zero, another whose divisor is the third
reciprocal, the first cycle of two reading TEX1's alpha and
COMBINED's, and a 2-cycle rectangle with no texture.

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
| `the_rdp_runs_the_corpus_as_the_executor_does` | all 80 cases; and that lines go out in bursts: 14 201 bursts for 101 894 words, 1 961 of them of sixteen (8 345, 61 450 and 1 202 before the Z-buffer) |
| `a_rectangle_does_not_inherit_shade_from_a_triangle` | after an opaque red triangle, a rectangle passing SHADE gets black and a rectangle blended by shade alpha leaves the background intact |
| `the_rdp_runs_lists_the_executor_generates_now` | ten more lists from another seed |
| `a_broken_rdp_does_not_pass` | 253 deliberate faults in the RTL, each caught by the committed corpus (`RETICLE_RDP_FAULTS` names the ones to try; all of them was fourteen minutes on 2026-12-04, on a machine shared with other work). (Twelve more since 2026-12-09, for the rules taken from angrylion-rdp-plus: A and B moved by the dz apart, memory's dz without a compare, the divisor after the move, and eight for 2-cycle mode's first pass taking the pixel before's memory — which pixel on either side, across pieces and lines; five more of the blender's were rewritten to break the new rules, `docs/n64.md` section 10. Then seventeen for 2-cycle alpha compare taking the next pixel's first cycle: not made, the pixel's own, the fixup missing or with full coverage, the verdict given to the pixel itself on either side, no ghost after a piece or before a line, the ghost before a line at the line's first attributes, a ghost that moves shade and depth, the texture, the texture by the pixel before it, or X on, a ghost written in colour or depth, a ghost's memory carried, and a pixel with no sample inside corrected to its last sample — which the ghost one past a line has, and which drawn pixels never do. And one for the edge's fraction times DX keeping DX's ninth bit from the bottom, which the second reading drops (`frac_print` catches it); and one for depth at a line's first pixel dropping DzDx's low five bits times the pixels from the edge, which the RTL did until then and the model never did (`depth_start_print`). Four of dz's were rewritten to break the second reading's rule when dz took it (`dz_print` catches them): a negative one's size its negation's, dz the power of two at or above the sum, past 0x7FFF not held to 15, and a sum of nothing dz two. And when depth's correction and range took it, four were rewritten to fit the narrower datapath (not corrected, across and down exchanged, DX's sign, a bit too many), one replaced (held to nothing below nothing became out of range as nothing, as it was) and four added: the correction rounded up, the value rounded at its tenth bit, DzDy's eleventh bit dropped too, and below nothing as the farthest (`depth_value_print` catches them). And when shade's correction took it, one was rewritten to fit (the sum's two low bits kept) and four added: all 32 bits of each as before, the correction rounded up, the value rounded at its bit 13, DY's bit 14 dropped too (`shade_value_print` alone catches all five, checked). This said 189 before the Z-buffer, and 126 before 2-cycle mode; the list had 124, and the textures' share below, given as 51, was 49 — counted from the test again.) The first stage's 25: a command's length, the second START, the empty transfer, FREEZE, the interrupt, each coverage rule, the sticky bit, the change to XL, where the walk starts, the slope's dropped bit, crossed edges, the scissor's rejection and its field bit, a rectangle's last line, the fill colour's bytes, a line's first byte, the combiner's rounding, clamp and sign, alpha compare, the coverage written, the ninth bits, a burst at a row's end. And 20 for the pipeline and shade: a piece written before the pipeline is empty; the order of the coefficient words; the subline shade is taken on; the way back up the edge, missing and unasked; the line count's origin; the edge's fraction; each of the three sets of dropped bits; the run from the edge's pixel; the step along the line; the correction across, down and its two dropped bits; the clamp, both ways; shade's alpha as the colour's C; alpha compare decided once and not a pixel. And 30 for TMEM and copy mode: copy mode's quarter step, the flip, S at the corner, the last line, FILL_RECTANGLE's tile; the tile's corner, mirror, mask and left shift; SET_TILE_SIZE, and a load's extent left behind; the tile's line, the odd row, a texel's address by its size, a byte's two halves, the palette's upper index, the palette itself, alpha compare, the ninth bits; the texture image's width; a load from an odd address; LOAD_BLOCK's counter and its limit; LOAD_TILE's rows, in TMEM and in the image; the odd line and the 32-bit tile as loaded; LOAD_TLUT's sixteen bits and its four copies; a read burst at a row's end. And 51 for textures: TEX0 and its alpha as combiner inputs; a triangle's tile, where its texture words are and their order; the upper bits of DE and of DX, which a second multiplier has; the step along the line, and that it is a pixel's and not a texel's; a rectangle's sixteen bits and its whole step; perspective at all, a rectangle's W, a W below nothing, the sign a coordinate saturates by, the reciprocal's interpolation and its rounding, the quotient's clamp, W's normalising, one entry of the table a bit out; the clamp, when it applies, in copy mode, the fraction it leaves, its far texel, a far corner before the near one, T's corner for S; the filter at all, which corner it starts from, the far corner's weights, the two fractions exchanged, the half, the 256 a difference is multiplied with, two channels' products exchanged; `mid_texel` ignored and unasked, the mean's rounding; five bits widened, IA16, IA8, IA4, I4 and RGBA32 each read as another; the palette's kind, the palette ignored, a wide texel's index, a 32-bit texel's address and its halves; a pixel meeting the texel before its own; W left where the last line had it. And 65 for 2-cycle mode, the second texture, image read and the blender: the first cycle's selects, COMBINED as nothing, unextended and its alpha, COMBINED's alpha in a first cycle; which texture TEX0 and TEX1 are in each cycle, and TEX1 the next pixel's on either side, the texture starting a pixel back; the second texture's tile, extent, format and line, and fetched when only the second cycle reads it, TEX1's alpha as C; the three clocks between 2-cycle pixels, textured and not; the fixup at all, 255 as 256, its rounding, `alpha_cvg_select`, both of its alphas held to 255, a pixel anti-aliased to nothing; memory's colour and coverage, the ninth bits, five bits widened, a 32-bit pixel's second word, where a piece is written after its read; `force_blend`, blending without anti-aliasing and over an overflow, overflow at nine; each of the second pass's four selects, its input; which blends divide, B's count, M's four, A's and B's low bits against memory's coverage, coverage in quarters, one less A, fog's alpha, SHADE's alpha, A's five bits, the divisor's four, one reciprocal a bit out, the quotient's clamp; full alpha passing through, and only for the combiner's A and B; `color_on_cvg`, over an overflow, writing P; coverage clamped, wrapped and saved; two channels' products exchanged. And 64 for the Z-buffer and dither: where depth's words are, their order; SET_Z_IMAGE, SET_PRIM_DEPTH's depth and its dz, `z_update_en`, `z_source_sel`, the primitive's depth as u15.3 and its dz; depth brought to the line, started a pixel back with TEX1, stepped along it, corrected at all, across and down, with DX's sign, by the right bits, and held to nothing below it; dz from DzDx alone, a negative one's size, rounded down, not held to 0x8000, nothing not held to one; a 2-cycle pixel's depth; three exponents decoded and two encoded; memory's dz's ninth bits, the written dz's halves; the slack from the pixel's dz alone and not times eight; farther, nearer and in front at their edges, the farthest depth; the compare at all, the decal and the farthest, the transparent and the farthest, interpenetrating as transparent, opaque against overflow both ways and the farthest; an edge in front blending; a failed pixel drawn; depth not read, not written, at the line's start, read from the colour, written at the next piece, the next piece's start after it, image read skipped after it, colour read into it, written as a 32-bit colour; dither at all, the Bayer matrix as the magic square, X and Y exchanged, X from the piece, Y without the field, at the entry, past 255, one entry of each matrix, a 32-bit pixel's ninth bit before it. (Two first written were the same RTL as the right one and were replaced: depth's correction with its quarter across and its quarter down exchanged, which are the same bit of the sample's place, and depth read into memory's colour too, which the colour read always overwrites) |
| `the_flag_is_cleared_by_mi_and_the_rsp_reaches_the_registers` | `dp_clear`, and both register ports asking at once |
| `xbus_lists_run_from_dmem_and_wrap` | compares a list at three DMEM offsets with the executor, including a list split across the 4 KiB boundary |
| `xbus_stalled_fetch_survives_restore_and_list_replacement` | restores an outstanding read, replaces a list while stalled and checks FREEZE and FLUSH |
| `the_mapped_netlist_runs_the_corpus` | the corpus again on **what the flow maps the RDP to** — lookup tables, carry cells, flip-flops, and DSP48E1s with the registers moved into them — each primitive simulated by the flow's own model of it. It needs the netlist the command line writes (`reticle fpga … --output-dir DIR`, then `RETICLE_RDP_NETLIST=DIR/n64_rdp.v`), says so and passes without it. **It is slow**: the netlist does not qualify for the compiled simulator, and the event simulator makes about two clocks a second of it, so a generated case is half an hour to an hour and `RETICLE_RDP_CASES` names the ones to run. A case must also take exactly the clocks the RTL takes. **Run so far, each passing**: `registers` and `small_print` on the netlist before TMEM; `fill8_0`, `shade16_0` and `copy16_2` on the one with it; and on the one with textures `small_print`, `reciprocal` (10 594 clocks) and `texture_print` (8 803), which between them use the perspective divider's two DSP48E1s, the filter's two, the attribute datapath's five and TMEM — seven of the 44. **Not run on the netlist with textures**: `fill8_0`, `shade16_0`, `copy16_2` again, though the attribute datapath and copy mode's pipeline changed under them, and any generated textured list, so a palette and a 32-bit texel have not been read on it. The other 37 have not been run on any netlist. **On the netlist with 2-cycle mode and the blender**, 2026-12-04: `blend_print` passes, in the RTL's 10 147 clocks and twenty minutes, through the blender's seven DSP48E1s, image read and both combiner cycles; nothing else has been run on it, `next_texel` and the sixteen blended lists included. **On the netlist with the Z-buffer and dither**, 2026-12-04: `depth_print` passes in the RTL's 9 255 clocks and twenty minutes, and `zbuffer_print` in its 3 663 and eight, between them through depth's attribute in the datapath's five blocks, its correction, the compare in all four modes, both of depth's bursts and buffers, and dither by both matrices; no list with depth has been run on it, nor anything else since the blender |
| `clocks_a_pixel` (ignored) | prints, and asserts nothing: what half a 320 by 240 image as one triangle costs in clocks a pixel, in fifteen modes; the figures are under [Size and speed](#size-and-speed) |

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

**Of the 65 for 2-cycle mode and the blender five were not caught by
the generated lists**, run for the first time on 2026-12-04 after the
work had been put down for a day: COMBINED's alpha in a first cycle
read as the pixel before's; TEX1's alpha as the colour's C; a 2-cycle
pixel with no texture following the last a clock on; A losing its low
bits against memory's coverage when the blend divides as well; and one
of the blender's reciprocals a bit out. The first two are settings the
generator gives a sixth of a combiner's first cycles at most, and the
first only to the second cycle; a 2-cycle list's combiner reads a
texture nearly always; and the last two need an anti-aliased edge
that divides with particular factors over a coverage below full, which
image read at random seldom leaves. `blend_print` was written for the
five, and with it all 189 are caught.

**Of the 64 for the Z-buffer and dither nine were not caught by the
lists with depth**, run for the first time on 2026-12-04. Two were the
fault's own doing, the same RTL as the right one: depth's correction
with its quarter across and its quarter down exchanged — the sample's
place across and down share that bit — and depth's read written into
memory's colour too, which the colour's read then always overwrites.
Each was replaced by a fault that is not (the halves across and down
exchanged; the colour's read written into depth's). The other seven
are what a random list does not reach: TEX1 as the next pixel's
texture, which only `next_texel` had; depth exactly the slack in
front or behind, where "farther" and "nearer" are decided by their
equality; a triangle whose own depth is the farthest there is, over
the farthest, where only memory's being the farthest lets an opaque
or a transparent one pass; the interpenetrating mode over coverage
that does not overflow, which the lists keep only where the model can
draw it; and an anti-aliased edge far in front of memory, which passes
and must not blend. `depth_print` and `zbuffer_print` were written for
them, and with them all 253 are caught.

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
leans in, drawn without anti-aliasing: the first-subline case is the
model's reading and the correction to a covered sample
angrylion-rdp-plus's, and the RTL is the same reading; of TMEM, the loads, copy mode **and everything about
a texture no rule is a console's** — libdragon's tests assert a texel's
four channels and the scale of W, and the divider's table, the clamp,
the filter and a triangle's coordinates are the model's reading or its
choice (`docs/n64.md` section 10) — the wiki for the layouts and the rest recalled, as
`docs/n64.md` section 10 says of each, and for copy mode with a DsDx
that is not four the model itself calls its answer a guess; **a
reciprocal's table entry that no case reads through a pixel that shows
it** — `reciprocal` reads all sixty-four at four places each, but the
fault test breaks one; anything
outside what is built, which the corpus leaves out on purpose; the console's undefined SHADE input; and the real
`n64_rdram`, whose port is modelled in the test from its description.
The ninth bits are written to a port whose other end now stores them
(`n64_rdram`'s `NINTH_WR`; the console's rectangle test compares them
with the executor's), which this package's own tests do not reach.
Nothing has run on a part.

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
  in fill mode, the combiner's selects; the second texture, and TEX1
  as the line's next pixel's first texture `[W: Hazards]`.
- **libdragon's tests, read and not run**: a texel's four channels in
  each format but through an IA16 palette, and that a W of `7FFF` is
  one; the forced blender for two more settings
  (`test_rdpq_blender_memory`, `test_rdpq_fog`), and a pixel of full
  alpha passing through a pass that blends by it.
- **A console's framebuffers, for the blender**: the forced pass, for a
  pixel blended with itself, and wrap mode's coverage (snapper64 "Tri
  Shape+CVG"). Nothing else of it: not the 2-cycle passes, image read
  of anything but a pixel's own, the alpha fixup, or a blend that
  divides — whose fours are `[R]` and whose quotient is chosen.
- **Recalled, with no witness** `[R]`: the ninth bits fill mode writes;
  that crossed edges and lines wholly outside the scissor draw nothing;
  that sublines above YH do not count; the combiner's K4, K5 and key
  inputs; TMEM's layout, the loads and copy mode; a triangle's S, T and
  W, by analogy with shade; when a tile clamps and what a clamped
  coordinate's fraction is; the filter's three texels and its
  rounding; memory's coverage counting in quarters as B; the nine bits
  carried between two combiner cycles. **All of depth but the
  primitive depth's fields and the modes' names**: the Z-buffer word's
  format is the console maker's manual's, recalled and not read; a
  triangle's depth by analogy with shade, dz from DzDx and DzDy, the
  slack and every comparison, which is simpler than the part's where
  memory's dz is coarse; and what a dither entry does — the matrices
  and their indexing are the wiki's `[W: Commands, Set Other Modes]`.
  No console's picture of depth or dither has been compared: snapper64
  has no depth group, and of libdragon's tests that were read none
  draws through a Z-buffer (`docs/n64.md` section 8).
- **A second reading, not a console** (added 2026-12-09):
  angrylion-rdp-plus, run as a black box on the same lists
  (`tests/n64_rdp_angrylion.rs`; `docs/n64.md` section 10, "A second
  reading", has the figures). It matches the console in every
  snapper64 group the model matches. Where it and the model disagreed
  on textures, four rules were changed in both the model and this RTL
  to its reading — a rectangle's coordinate along X starting where its
  edge is in the pixel, a clamp's top texel, a 32-bit tile's row
  address, a palette read through each tap's own copy and by a wide
  texel's top byte — and the fault test has a fault for each. What it
  agrees with is two readings agreeing; what it disagrees with and was
  not changed is listed there with the reason.
- **Chosen, where nothing was recalled either**: the perspective
  divider's table and its rounding, and what a W of nothing does. The
  quotient's low bits are the model's and not the console's.

## Size and speed

`reticle fpga ip/video/n64_rdp/rtl/n64_rdp.v --top n64_rdp --device
xc7a100t-fgg484 --speed-grade 2 --report`, as built on 2026-12-03 and,
for the last two columns, 2026-12-04:

| | first stage | with the pipeline and shade | with TMEM, the loads and copy mode | with textures in 1-cycle mode | with 2-cycle mode, image read and the blender | with the Z-buffer and dither | with the second reading's rules (2026-12-09) |
|---|---|---|---|---|---|---|---|
| LUT6 | 2 955 | 4 311 | 5 841, eight levels deep at most | 8 147, eleven deep at most | 9 489, eleven deep at most | 10 318, ten deep at most | **10 607**, ten deep at most |
| flip-flops | | 1 820 | 2 237 | 3 177 | 3 772 | 4 215 | 4 346 |
| CARRY4 | 196 | 328 | 464 | 588 | 625 | 718 | 728 |
| DSP48E1 | 0 | 8 | 12 | 18 | 25 | 25 | **26** |
| RAM32M | 0 | 5 | 24: the tiles 16, the piece's buffer 5, a load's sixteen words 3 | 24 | 30 | 36 | 48, and one RAM32X1D |
| SRL16E | | | 8 | 24 | 23 | 23 | 25 |
| RAMB18E1 | 0 | 0 | 6: TMEM | 6 | 6 | 6 | **6** |

(The third column was measured again with the flow the fourth was
measured with, `origin/master` at `fd8ceef4`, and is the same 5 841.
The fifth is the flow of `origin/master` at `5e2e9972`; the sixth is
the flow of `f2aaab8d`, which measures the fifth's RTL at the same
9 489. The seventh is the RTL of `03cfc610` with the flow of
`b67ae18d`, measured 2026-12-09; that flow measures the sixth's RTL,
`f06fd1e8`, at the same 10 318, 4 215, 718 and 25, so the seventh's
difference is the RTL's alone.)

**The second reading's rules cost 289 lookup tables, 131 flip-flops
and one DSP48E1**, measured commit by commit on 2026-12-09, each
commit's `n64_rdp.v` through the same flow:

| commit | the rule | LUT6 | flip-flops | CARRY4 | DSP48E1 | RAM32M |
|---|---|---|---|---|---|---|
| `f06fd1e8` | the Z-buffer and dither | 10 318 | 4 215 | 718 | 25 | 36 |
| `389d30ca` | four texture rules | 10 489 | 4 251 | 758 | 25 | 36 |
| `e0f2f917` | the blender against memory's coverage | 10 535 | 4 259 | 758 | 25 | 36 |
| `b8dd918d` | 2-cycle's first pass reads the pixel before's memory | 10 715 | 4 348 | 765 | 25 | 48 |
| `638f519b` | memory's dz widens where the stored depth is coarse | 10 738 | 4 348 | 769 | 25 | 48 |
| `b29687a8` | depth steps by all of DzDx | 10 748 | 4 363 | 773 | 25 | 48 |
| `90bfae7f` | 2-cycle alpha compare takes the next pixel's first cycle | 10 999 | 4 381 | 792 | 25 | 48 and a RAM32X1D |
| `d9dabaa8` | the edge's fraction times DX drops DX's low nine bits | 10 999 | 4 381 | 792 | 25 | the same |
| `c577465b` | depth at a line's first pixel keeps DzDx's low five bits | 11 014 | 4 381 | 790 | **26**: `p_lo`, 13 by 6 | the same |
| `e9ed8c54` | a triangle's dz is the bit length of the sizes' sum | 10 965 | 4 379 | 776 | 26 | the same |
| `862e34a0` | depth out of range and its correction | 10 924 | 4 349 | 768 | 26 | the same |
| `03cfc610` | shade's correction drops fourteen bits | **10 607** | 4 346 | 728 | 26 | the same |
| the next commit | a rectangle's start registered, for timing (below) | 10 611 | 4 404 | 740 | 26 | the same |

The twelve RAM32M more are the memory buffers `ma` and `mb`, three
each before and nine each since `b8dd918d`; the RAM32X1D is `acok`,
sixteen bits of the alpha compare's answer for the ghost pixel. TMEM's
two palette halves, `pl_e` and `pl_o`, are 1024 by 8 now where they
were 256 by 8, in the same two RAMB18E1. The deepest path stayed ten
lookup tables throughout.

**Shade's correction, measured: 149 lookup tables a channel at 27
bits, 70 at 13.** By replacing `corr` in `n64_rdp_shade` with zero
and synthesising again: the RTL of `03cfc610` is 10 607 with the
correction and 10 327 without, 280 for the four channels and 48
CARRY4; its parent's, with the 27-bit additions, 10 924 and the same
10 327, 597 and 88 CARRY4. (The figure below, "about 130 a channel",
was by count of what was written and never measured; the measurement
says 149 for what it counted.)

**The Z-buffer and dither are 829 lookup tables and no block**, not
measured piece by piece. By what was written: depth's own attribute
— 128 bits of coefficients, a 27-bit accumulator, the correction's
four 34-bit terms and its sum, dz from DzDx and DzDy — and the
attribute datapath's eighth operand; the word taken apart and made,
the slack, four comparisons of nineteen and twenty bits and the
mode; the two sixteen-word buffers of depth, which are the six
RAM32M more; the piece's second address and its bursts; and dither's
table and three channels on the way out. Nothing new is on the
latest paths: depth's are 8.0 ns at most, dither's 8.0.

**The seven blocks of the last stage are the blender's**: P × A and M ×
B, each as red and green in one block and blue in another, and the
divide's three, one a channel. **Where its 1 342 lookup tables went is
not measured piece by piece**; by what was written, the blender's
selects and its sums, the image read's buffer and its state, the
first cycle's selects in front of the combiner, the second tile's
fields through the texture's pipeline, and the alpha fixup.

The eighteen blocks before it: four for the combiner, a channel each; five for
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
only an anti-aliased edge pixel needs. (Since 2026-12-09 the
additions are of 13 bits, the correction dropping fourteen. Measured
since, on 2026-12-09, by synthesising without it: 149 a channel at 27
bits, as this counted, and 70 at 13 — the section's start has how.)
**That is the first thing to
cut if this has to shrink**: one such adder shared, at the cost of a
few clocks on each pixel whose corner is not covered.

**Timing: 11.34 ns between registers, 88.2 MHz, against the part's
62.5** (measured 2026-12-09, with the second reading's rules and a
rectangle's start registered; 8.72 ns before TMEM and copy mode, 10.02
before textures, 11.04 before 2-cycle mode and the blender, 11.38
before the Z-buffer, 11.63 with it). That is the flow's own timing model for the RDP behind a
four-pin harness, with the clock asked for at 16 ns:

```sh
reticle fpga testdata/ip/n64_rdp_timing.v ip/video/n64_rdp/rtl/n64_rdp.v \
    --top n64_rdp_timing --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/n64_rdp_timing.rcf \
    --timing-driven --place-effort 1 \
    --bitstream harness.bit --timing-endpoints endpoints.txt
```

**On 2026-12-09, after the second reading's rules, it was 14.12 ns,
and one register took it back to 11.34.** Measured with that command
and `--place-seed`, on the flow of `b67ae18d`, one run at a time under
`nice` on a machine running other work; the peak is `VmHWM` read every
ten seconds from `/proc`:

| RTL | seed | routed estimate | latest endpoint | over 13 / 14 / 16 ns | signals routed | bits set, unexplained | seconds | peak |
|---|---|---|---|---|---|---|---|---|
| `f06fd1e8`, the Z-buffer and dither | 1 | **11.83 ns** | `pp_t`'s operand, S's and T's multiply | 0 / 0 / 0 | 19 043 of 19 043 | 675 174, 0 | 140 | 1.70 GiB |
| `389d30ca`, the texture rules | 1 | **15.14 ns** | `si_b` | not counted | 19 477 of 19 477 | 676 332, 0 | 160 | 1.71 GiB |
| `03cfc610`, all of the day's rules | 1 | **14.12 ns** | `ti_b` bit 0 | 42 / 3 / 0 | 19 628 of 19 628 | 674 168, 0 | 150 | 1.70 GiB |
| `03cfc610` | 2 | **14.40 ns** | `ti_b` bit 7 | 42 / 36 / 0 | 19 628 of 19 628 | 671 342, 0 | 160 | 1.71 GiB |
| with the rectangle's start registered | 1, routed as 2 | **11.34 ns** | `pp_t`'s operand | 0 / 0 / 0 | 19 747 of 19 747 | 673 276, 0 | 380 | 1.77 GiB |
| with the rectangle's start registered | 3 | **11.41 ns** | `pp_s`'s operand | 0 / 0 / 0 | 19 747 of 19 747 | 670 524, 0 | 180 | 1.71 GiB |

Every row: every bit set decoded with none unexplained, and the arcs
those bits select exactly the router's and the block RAM ties, and
every clock pin a global buffer drives arrived on the global clock
network. **The first row is
the RTL the 11.63 below was measured on**, so the flow of `b67ae18d`
puts it 0.20 ns later than the flow of `f2aaab8d` did, at one seed:
the flow, or the seed, not the design.

**The regression was the texture rules' `389d30ca`, and it was all
one path**: into the coordinate's registers after the axis, `si_b`,
`ti_b`, `sf_b`, `tf_b`, which before were the 11.2 below. That commit
made a rectangle's coordinate start a quarter-step back for each
quarter its left edge is into the pixel, and wrote it as
`{st_s0, 6'd0} - ((r_xf * st_ds + 1) >>> 1) + {ps1, 1'b0}`: a 16 by 3
product in lookup tables and a sum of three in front of the select of
the coordinate, the shift by the tile, the subtraction of its corner,
the comparison with the far one and the clamp, all in one clock. The
path was not listed pin by pin — the flow lists paths only for late
endpoints — and it is named by its endpoints and by bisecting the
commits. **The fix registers the part that is the rectangle's alone**,
the start less the quarter-steps, a clock after the registers the
command loaded, as PS1 and PT1 already are: the rectangle's command
loads them clocks before its first pixel (S_EXEC, S_INIT and the
walk), so the coordinate is the same on every clock it is read.
`tests/ip_n64_rdp.rs` passes with it, all of it — the corpus, the
mapped netlist and `a_broken_rdp_does_not_pass`, whose two faults on
this line are rewritten to break the same two rules in the new text —
and `clocks_a_pixel` prints every figure of the table further down to
the hundredth. It costs 58 flip-flops and 4 lookup tables. The
latest paths are the reciprocal's again, into S's and T's multipliers,
at 11.3 to 11.4; the coordinate's registers are 10.5 and 10.6.

**Seed 1 did not route with the fix**: one node, `X106Y110/BYP_ALT0`,
was still wanted by two signals after 100 iterations, the constant
zero tied into one of `tile_b`'s RAM32M address pins and the only way
into a flip-flop's data, and the flow placed again with seed 2 by
itself (`--route-attempts`), which is why that row took 380 seconds.
That is the flow's to look at; it was not.

*Looked at since, the same day, and fixed in the flow*
(`docs/fpga-xray.md`, "A constant routed like a signal"). The zero was
the design's one constant lookup table, routed like a signal to ten pins
of that `RAM32M` (each port's two upper address bits, which this paragraph
named, and port `D`'s two data bits, which it did not), through a tile with
no wire to spare, and it took `BYP_ALT0` as a hop to six of them. A
distributed RAM's constant address and data are now tied in the
interconnect tile beside it, from a ground fan, as Vivado ties a shift
register's address. The RTL is the same; with that flow the same command
routes on the placement it was given, `--route-attempts 1`:

| seed | routed estimate | latest endpoint | over 13 / 14 / 16 ns | signals routed | bits set, unexplained | seconds | peak |
|---|---|---|---|---|---|---|---|
| 1 | **11.21 ns** | `pp_t`'s operand | 0 / 0 / 0 | 19 747 of 19 747 | 672 078, 0 | 216 | 1.71 GiB |
| 2 | **11.14 ns** | `pp_s`'s operand | 0 / 0 / 0 | 19 747 of 19 747 | 672 910, 0 | 220 | 1.71 GiB |
| 3 | **11.34 ns** | `pp_t`'s operand | 0 / 0 / 0 | 19 747 of 19 747 | 679 250, 0 | 170 | 1.71 GiB |

Each with every set bit decoded and the arcs exactly the router's and the
ties', 393 of the RAMs' wires tied to zero. None is a placement of the
rows above, at the same seed or not: the constants no longer reach the
placer as a net, so it is given another design to place.

`routed timing estimate: sys 11.63 ns of 16 ns`, with the flow of
`f2aaab8d`, measured 2026-12-04, at one seed, in nine minutes on a
shared machine. Every one of the bitstream's 656 216 set bits decodes —
into 412 236 features over 4 420 tiles and 15 476 bits of frame ECC,
none unexplained — and the interconnect arcs they select are exactly
the ones the router chose and the block RAMs' ties added: 19 043 of
19 043 signals routed. The latest paths are the reciprocal's still,
into the operand registers of S's and T's multipliers, at 11.4 to
11.6; then a coordinate's clamp into `ti_b` and `tf_b` at 11.2.
Depth's latest, the accumulator and "farther", are at 8.0. (With the
blender and before the Z-buffer: 11.38 ns, with the flow at
`5e2e9972`, 591 374 bits into 370 196 features over 4 377 tiles,
16 996 signals. Before the blender: 11.04 ns, with the flow at
`fd8ceef4`, 500 826 bits into 316 106 features over 3 392 tiles,
14 744 signals.) **It routes without `--region` now.** (This said the flow did not route this design unless the whole die was loaded: its router gave up with two nodes oversubscribed. That was the flow as it was on this branch's base; the region and routing fixes since are why the command above has lost `--region 0,0,147,208 --max-pips 90000000`, and the 10.02 ns before textures was measured the old way, so the two figures are not one flow's.) The latest paths are still the reciprocal's: its table's two halves through the nine-by-eight and the subtraction into the operand register of S's and T's multipliers, at 10.8 to 11.4. The blender's are next: its blue product's register, `mm_b`, at 10.5 to 10.7, through the selects of M and of B and memory's coverage from the read buffer; then SHADE into the combiner's input register, at 10.5. (Before the blender the next were a coordinate's shift, corner and clamp, at 9.5, and shade's correction to a covered sample, at 9.2.)

**Drawing cost with overlapped writes.** On 2026-12-15 the
`clocks_a_pixel` simulation measured these counts for 38,320 pixels.
The memory model grants each request one clock later and accepts a
word every clock. Real throughput also depends on memory contention.

| Triangle | Clocks before | Clocks with overlapped writes | Clocks per pixel now |
|---|---:|---:|---:|
| Flat | 103,861 | 67,821 | 1.77 |
| Point sampled | 125,025 | 91,285 | 2.38 |
| Filtered, perspective, blended, depth | 256,013 | 212,473 | 5.54 |
| Two cycles, two filtered textures, perspective, shaded, blended, depth | 380,257 | 336,717 | 8.79 |

**Drawing cost with the texture queue.** On 2026-12-14 the same
`clocks_a_pixel` simulation drew 38,320 pixels with perspective,
filtering, blending, depth comparison and depth writes in 256,013
clocks (6.68 per pixel). With two cycles, two filtered textures and
shading it took 380,257 clocks (9.92 per pixel). The simulated memory
serves one burst at a time. This measures the overlap of texture work
with reads, and excludes any gain from multiple outstanding requests.
The earlier figures below give the baseline.

**How fast it draws: from 23 million pixels a second at 62.5 MHz, flat,
to 5.2 million in 2-cycle mode with two filtered textures, shaded and
blended, and 4.3 million with depth compared and written as well.** Counted in simulation (`clocks_a_pixel`, 2026-12-04), with
RDRAM granting a burst the clock after it is asked and taking or giving
a word a clock, on a triangle whose lines average 160 pixels:

| | clocks a pixel | million pixels a second at 62.5 MHz | a 320 by 240 image, times a second |
|---|---|---|---|
| flat | 2.71 | 23.0 | 300 |
| shaded | 2.75 | 22.8 | 296 |
| textured, point sampled | 3.20 | 19.5 | 254 |
| textured, filtered | 6.22 | 10.1 | 131 |
| textured, filtered, with perspective | 6.48 | 9.6 | 126 |
| the same and shaded | 6.51 | 9.6 | 125 |
| flat, blended with memory | 3.98 | 15.7 | 204 |
| textured, filtered, with perspective, blended with memory | 7.75 | 8.1 | 105 |
| 2-cycle, flat, blended with memory | 6.06 | 10.3 | 134 |
| 2-cycle, two textures point sampled, shaded, blended with memory | 7.84 | 8.0 | 104 |
| 2-cycle, two textures filtered, with perspective, shaded, blended with memory | 12.00 | 5.2 | 68 |
| flat, depth compared and written | 5.13 | 12.2 | 159 |
| flat, blended with memory, depth compared and written | 6.40 | 9.8 | 127 |
| textured, filtered, with perspective, blended with memory, depth compared and written | 10.16 | 6.1 | 80 |
| 2-cycle, two textures filtered, with perspective, shaded, blended with memory, depth compared and written | 14.41 | 4.3 | 56 |

The last four rows are a triangle that carries depth, compared and
written over a Z-buffer that holds the farthest depth, so that every
pixel passes. Each of the first eleven rows is what it was before the
Z-buffer, to the clock. **Depth costs 2.4 clocks a pixel** at 16 bits:
its word read and its word written in a piece's bursts, two
handshakes more a piece, and a clock a line for its attribute. **At
thirty frames a second the last row is each pixel of a 320 by 240
image drawn 1.9 times**, which was 2.3 before depth; the port is
four words a blended pixel with depth, as was expected, and the
pipeline's own clocks are the rest.

The first six rows were 2.58, 2.61, 3.00, 6.02, 6.28 and 6.31 before
the blender: the pixel pipeline is three stages longer, and a piece
waits for it to empty before its burst. "Blended with memory" is image
read and a forced blend by the combiner's alpha: a piece's words are
read before it is computed, about one clock a pixel more. In 2-cycle
mode a pixel is offered three clocks after the last, so a flat one is
three clocks and its word read and written; by count, not measured
piece by piece, of the last row's twelve clocks eight are its two
filtered textures' texels through TMEM's one address, two its words in
the bursts, and the rest the piece's wait and the port's handshake.
(This said that at thirty frames a second that row was each pixel of
a 320 by 240 image drawn 2.3 times, before Z, which would add a depth
read and a depth write to every pixel that has it: it did, and the
figure with them is above.)

(Before the blender, flat and shaded were 2.64 and 2.68 with copy mode's own pipeline,
which every piece waited for whatever its mode; that clock a piece has
gone, as was said it would when textured pixels shared the pipeline.)
Before the blender this said: at thirty frames a second that is each
pixel of a 320 by 240 image drawn ten times over flat, and four times
filtered — **which is the figure to watch**: a game's scene is filtered
and textured nearly everywhere, drawn over itself two or three times.
With 2-cycle mode and the blender it is the 2.3 above. Of a filtered
pixel's six clocks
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
about 20 000 of the part's 63 400. This is 10 611 with all of the
pixel pipeline but level of detail: the edge walker, the span writer,
all eight interpolated attributes, both combiner cycles, two textures
sampled at level 0, TMEM with its loads, image read, the blender's two
passes, the Z-buffer and dither, and the second reading's rules. (It
was 10 318 before those rules, 9 489 before the Z-buffer and
dither, 8 147 before the blender, 2-cycle mode and image read.)
**What to cut first if it has to shrink**, in the order of what was
measured: perspective's two fourteen-place shifts could be one, used
twice, on a pixel that is four clocks anyway; and shade's correction
to a covered sample, 70 lookup tables a channel at 13 bits (measured
2026-12-09; this said "130 when measured", which was a count of the
27-bit adders, never a measurement), is still four adders where one
would do: three channels' 210 of its 280 at most to win, less the
sharing's selects, which were not measured.
