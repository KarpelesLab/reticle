# n64_rdp — the Nintendo 64's rasteriser, as far as it is built

The RDP of the console [`docs/n64.md`](../../../docs/n64.md) plans: the
block that takes a list of drawing commands and writes pixels into
RDRAM. **It does not draw a textured triangle yet.** It has the DP
registers, the command list, fill mode, TMEM with its three loads and
the tile descriptors, copy mode, and primitives in 1-cycle mode whose
colour comes from registers or from a triangle's shade, through a pixel
pipeline with the colour combiner in DSP48E1s.

**Read [what each rule is held to](#what-each-rule-is-held-to) before
trusting a pixel.** The RTL is held to a model, and the model is partly
held to a console's framebuffers and partly a reading.

**The model is a long way ahead of this.** The executor's RDP has the
whole pixel pipeline of 1-cycle and 2-cycle mode — shade, texture with
perspective and the filter, both combiner cycles, both blender passes,
depth, dither (`docs/n64.md` section 10). Of that the RTL has shade,
one combiner cycle, and texture as far as copy mode takes it; [the stages to come](#the-stages-to-come) is the
order the rest is meant to arrive in and what the model's arithmetic
asks of a part.

## What is here

```text
ip/video/n64_rdp/
  reticle.ip
  rtl/n64_rdp.v                  all of it: n64_rdp, a channel each of shade and of the combiner, a texture coordinate's wrap
tests/n64/rdp.rs                 the same machine as a program: the specification
tests/n64/rdp_corpus.rs          command lists for it, and what it says they draw
testdata/ip/n64_rdp_corpus.txt   34 of them, written out
tests/ip_n64_rdp.rs              the RTL held to the corpus
tests/n64_rdp.rs                 the model's own tests: registers, commands, edges, flat pixels
tests/n64_rdp_pixel.rs           and its pixel pipeline, most of which is not here yet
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
fraction, the key's centres and scales, K4 and K5, the colour image, the
texture image, and the eight tiles — SET_TILE's fields, and the extent
that SET_TILE_SIZE and every load leave. Every other attribute command
is taken and dropped.

**Primitives**: triangles `0x08` to `0x0F` (their shade words kept,
their texture and depth words skipped), FILL_RECTANGLE, and the two
texture rectangles drawn as plain ones.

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
- **A shaded triangle's attributes** are then brought to the line's
  first pixel by one datapath stepped over them — a clock an attribute
  and one more, five clocks for shade's four — with its three products
  (DE by the line count, DX by the edge's fraction, DX by the pixels
  from the edge) in DSP48E1s. Nothing is accumulated down the edge, so a
  line that is not drawn costs nothing.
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
- **Copy mode** has a pipeline of its own off the same pixel offered,
  five stages: DsDx and DtDy times the pixels along and lines down, in
  two DSP48E1s; S and T, each shifted, made relative, mirrored and
  masked; the tile's line times T; the address and TMEM; the texel out
  of its word and the palette; alpha compare, into the same buffer.
  Textured pixels in 1-cycle mode are to come down the same front.

The pieces are there because the stages to come need them: a span's
colour and depth are to be read in a burst before its pixels are
computed and written in a burst after, and a piece is that unit.

## What is not done

- **Textures outside copy mode**: a texel's decode to four channels,
  the clamp, the filter, perspective, TEX0 and TEX1 in the combiner.
- **Copy mode to an 8-bit image, or from a texel that is not sixteen
  bits**: nothing is drawn to an image that is not 16-bit, and from
  another size of texel what is drawn is not the part's. The model has
  the 8-bit case and reports the others. **A triangle in copy mode**
  draws nothing, here and in the model: what the part draws is not
  described.
- **LOAD_TLUT's last byte at the very end of the 16 MiB the registers
  address** wraps here and reads zero in the model.
- **Depth**: a triangle's depth coefficients are skipped.
- **Combiner inputs**: TEX0, TEX1, NOISE and the LOD fraction
  read as zero. **SHADE on a primitive that carries none** reads what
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
3. **TMEM in block RAM**, the three loads, copy mode. **Done**, as
   above, but for a texel's decode, which nothing in copy mode reads
   and so nothing would hold: it comes with the next item. The filter
   wants three texels a pixel, four where `mid_texel` may average, of
   up to 32 bits, and a palette lookup after each. **They are to be
   fetched one a clock through the one address TMEM has**, the texel
   the fractions make the base first, so that one small multiplier a
   channel accumulates the filter: four clocks a filtered pixel where
   the part takes one. That is the area's side of the trade; four
   copies of TMEM and of the decode would buy the clocks back.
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
forty commands for each of fill mode at 8, 16 and 32 bits, 1-cycle
mode at 16 and 32 with a flat combiner, 1-cycle mode at 16 and 32
with SHADE in it, and copy mode at 16 — and the RTL has to end each case with every register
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

| Test | What it proves |
|---|---|
| `the_committed_corpus_is_what_the_executor_writes` | the file is byte for byte what the executor generates now |
| `the_rdp_runs_the_corpus_as_the_executor_does` | all 34 cases; and that lines go out in bursts: 3 861 bursts for 28 165 words, 527 of them of sixteen |
| `the_rdp_runs_lists_the_executor_generates_now` | ten more lists from another seed |
| `a_broken_rdp_does_not_pass` | 75 deliberate faults in the RTL, each caught by the committed corpus. The first stage's 25: a command's length, the second START, the empty transfer, FREEZE, the interrupt, each coverage rule, the sticky bit, the change to XL, where the walk starts, the slope's dropped bit, crossed edges, the scissor's rejection and its field bit, a rectangle's last line, the fill colour's bytes, a line's first byte, the combiner's rounding, clamp and sign, alpha compare, the coverage written, the ninth bits, a burst at a row's end. And 20 for the pipeline and shade: a piece written before the pipeline is empty; the order of the coefficient words; the subline shade is taken on; the way back up the edge, missing and unasked; the line count's origin; the edge's fraction; each of the three sets of dropped bits; the run from the edge's pixel; the step along the line; the correction across, down and its two dropped bits; the clamp, both ways; shade's alpha as the colour's C; alpha compare decided once and not a pixel. And 30 for TMEM and copy mode: copy mode's quarter step, the flip, S at the corner, the last line, FILL_RECTANGLE's tile; the tile's corner, mirror, mask and left shift; SET_TILE_SIZE, and a load's extent left behind; the tile's line, the odd row, a texel's address by its size, a byte's two halves, the palette's upper index, the palette itself, alpha compare, the ninth bits; the texture image's width; a load from an odd address; LOAD_BLOCK's counter and its limit; LOAD_TILE's rows, in TMEM and in the image; the odd line and the 32-bit tile as loaded; LOAD_TLUT's sixteen bits and its four copies; a read burst at a row's end |
| `the_flag_is_cleared_by_mi_and_the_rsp_reaches_the_registers` | `dp_clear`, and both register ports asking at once |
| `the_mapped_netlist_runs_the_corpus` | the corpus again on **what the flow maps the RDP to** — lookup tables, carry cells, flip-flops, and DSP48E1s with the registers moved into them — each primitive simulated by the flow's own model of it. It needs the netlist the command line writes (`reticle fpga … --output-dir DIR`, then `RETICLE_RDP_NETLIST=DIR/n64_rdp.v`), says so and passes without it. **It is slow**: the netlist does not qualify for the compiled simulator, and the event simulator makes about two clocks a second of it, so a generated case is half an hour to an hour and `RETICLE_RDP_CASES` names the ones to run. A case must also take exactly the clocks the RTL takes. **Run so far, each passing**: `registers` and `small_print` on the netlist before TMEM; `fill8_0`, `shade16_0` and `copy16_2` on the one with it — five of the 34, which between them use every DSP48E1 and block RAM. The other 29 have not been run on a netlist |
| `clocks_a_pixel` (ignored) | prints, and asserts nothing: half a 320 by 240 image as one triangle costs 2.64 clocks a pixel flat and 2.68 shaded |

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

**What this does not catch**: anything the executor has wrong — and of
shade's rules a console's pictures hold only an edge on the left that
leans in, drawn without anti-aliasing: the first-subline case and the
correction to a covered sample are the model's reading, and the RTL is
the same reading; of TMEM, the loads and copy mode **no rule is a
console's**: the wiki for the layouts and the rest recalled, as
`docs/n64.md` section 10 says of each, and for copy mode with a DsDx
that is not four the model itself calls its answer a guess; anything
outside what is built, which the corpus leaves out on purpose; SHADE on a primitive without it; and the real
`n64_rdram`, whose port is modelled in the test from its description.
The ninth bits are written to a port whose other end does not store
them yet. Nothing has run on a part.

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
xc7a100t-fgg484 --speed-grade 2 --report`, as built on 2026-12-03:

| | first stage | with the pipeline and shade | with TMEM, the loads and copy mode |
|---|---|---|---|
| LUT6 | 2 955 | 4 311 | **5 841**, eight levels deep at most |
| flip-flops | | 1 820 | 2 237 |
| CARRY4 | 196 | 328 | 464 |
| DSP48E1 | 0 | 8 | **12** |
| RAM32M | 0 | 5 | 24: the tiles 16, the piece's buffer 5, a load's sixteen words 3 |
| RAMB18E1 | 0 | 0 | **6**: TMEM |

The twelve blocks: four for the combiner, a channel each; three for the
attribute datapath's products; the line's address, Y times the image's
width; and four that came with textures — DsDx and DtDy times the
pixel's place, the tile's line times T, and a load's row times the
texture image's width. A load's nine-by-nine, line times the tile's
line, the flow leaves in lookup tables as too small for a block.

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

**Timing: 10.02 ns between registers, 99.8 MHz, against the part's
62.5** (8.72 ns before TMEM and copy mode). That is the flow's own timing model for the RDP behind a
four-pin harness, with the clock asked for at 16 ns:

```sh
reticle fpga testdata/ip/n64_rdp_timing.v ip/video/n64_rdp/rtl/n64_rdp.v \
    --top n64_rdp_timing --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/n64_rdp_timing.rcf \
    --timing-driven --place-effort 1 --region 0,0,147,208 --max-pips 90000000 \
    --bitstream harness.bit --timing-endpoints endpoints.txt
```

`routed timing estimate: sys 10.02 ns of 16 ns`. Every one of the bitstream's 391 336 set bits decodes — into 239 841 features over 2 738 tiles and 11 937 bits of frame ECC, none unexplained — and the interconnect arcs they select are exactly the ones the router chose and the block RAMs' ties added. **Without `--region` the flow did not route this design**: its router gave up with two nodes still oversubscribed after 100 iterations, placed again and gave up again, so the whole die is loaded, which is the flow's open defect and nothing of the RDP's. The latest paths are now the state machine's: the major edge's fraction into its block's enable, and the state register itself, at 9.9 to 10.0.

**How fast it draws: about 23.5 million pixels a second at 62.5 MHz.**
Counted in simulation (`clocks_a_pixel`), with RDRAM granting a burst
the clock after it is asked and taking a word a clock: 2.64 clocks a
pixel flat, 2.68 shaded, on a triangle whose lines average 160 pixels.
(2.58 and 2.61 before copy mode: a piece now waits for copy mode's
pipeline too, which is a stage longer, whichever mode it is in. That
is a clock a piece given away for nothing and is to go when textured
pixels share that pipeline.) A 320 by 240 image is 76 800 pixels, so
that is every pixel of it 305 times a second, or at thirty frames a
second each pixel drawn ten times over. Of the 2.6 clocks, one is the pixel in the pipeline and one is its
word in the burst, and the rest is the four clocks a piece waits for the
pipeline to empty and the port's handshake; a line costs four clocks
before any pixel and a shaded one five more; a list word is fetched in
about eight.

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

**What the size is worth.** The plan's guess for the whole RDP is
20 000 to 30 000 lookup tables, and this is the part of it with no
texture, no blender and no Z: the edge walker, the span writer, four
interpolated attributes of the eight, one combiner cycle, TMEM with
its loads, and a texel's address and fetch.
