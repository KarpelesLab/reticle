# `h264_inter`

Inter prediction for the H.264 decoder: the motion vectors of clause
8.4.1 and the prediction samples of clause 8.4.2, for P slices, with
explicit weighted prediction (8.4.2.3.2) — and, since 3 December 2026,
for B slices: both lists' vectors with spatial direct prediction (and
temporal, since 4 December), and prediction from two pictures with the
default, implicit or explicit weights. *B slices* below says what of that is checked against what.

| module | what it is |
|---|---|
| `h264_mvpred` | in the token stream between `h264_parse` and `h264_recon`: turns `MVD` into final `MV` tokens, P_Skip included |
| `h264_inter` | the package's `top`: watches the same stream, fetches reference samples from SDRAM through a cache, and sends each P macroblock's prediction to `h264_recon` |

Everything here was written from ITU-T H.264 (06/2026), clauses 6.4.8 to
6.4.13, 7.3.3.2 and 8.4, and from nothing else: no decoder's source was
read.
`docs/h264-decoder.md` has the token format and both blocks' ports.

**Nothing here has been on a board.** What is proved is what
`tests/ip_h264_inter.rs` checks in simulation, listed under *What is
checked*, and what the FPGA flow reports.

## `h264_mvpred`

Every token passes through, in order, except `MVD`, which is consumed.
For each P macroblock, P_Skip included, 32 `MV` tokens — two per 4x4
block, in luma4x4BlkIdx order — go out immediately before its `MB_CBP`.

- **Neighbours** (8.4.1.3.2, 6.4.11.7): A, B and C of a partition are the
  4x4 blocks left of, above and above-right of its corner, C at x +
  predPartWidth, replaced by D (above-left) when C is not available. A
  neighbour inside the macroblock is available once its partition is
  decoded, which a mask of decoded blocks answers exactly; NOTE 2 of
  6.4.11.7 is that case.
- **Availability** (6.4.8, 6.4.9): a neighbouring macroblock is available
  when it is in the picture and in the current slice. Slices are
  contiguous in raster order (no ASO, no FMO), so "in the slice" is "at or
  after the slice's first macroblock", whose position is the first
  `MB_START` after `SLICE_FIRST`; no division by the picture width is
  needed.
- **Prediction** (8.4.1.3, 8.4.1.3.1): the 16x8 and 8x16 directional rules,
  then the median with its two special cases — B and C both unavailable
  with A available make B and C copies of A, and exactly one matching
  refIdx picks that neighbour.
- **P_Skip** (8.4.1.1): refIdx 0, and a zero vector when A or B is
  unavailable or either has refIdx 0 and a zero vector, otherwise the
  16x16 prediction.

The current macroblock's sixteen blocks are a distributed RAM written a
block a cycle; the left column and the six blocks above are registers;
the bottom row of every macroblock goes into a block RAM line buffer of
four entries a macroblock column (320 x 38 bits for 1280 samples). The
above-left block is not read back from the line buffer, because the
previous macroblock's bottom row has already overwritten it there: it is
kept from the previous macroblock instead. A partition takes eight cycles
plus one a block it covers, so a macroblock's vectors take 24 (one 16x16)
to 144 (sixteen 4x4s) cycles, its line-buffer reads and writes 15 more,
and its 32 `MV` tokens one a cycle.

The output is a two-entry queue, so `in_ready` depends on registers only.

**B slices** (3 December 2026; *this paragraph was "Room for B slices",
and said a list-1 `MVD` was consumed and ignored, B macroblocks got no
vectors, and direct prediction wanted the co-located picture's vectors
from SDRAM*). A B macroblock's `MV` tokens are list 0's blocks, then list
1's, a block having none of a list it does not use.

- **Each list is predicted from its own.** The current macroblock, the
  left column, the row above and the line buffer hold both lists' motion
  (the line buffer is 76 bits wide now), and a neighbour that does not
  use the list is "available, refIdx −1", which is not the same as
  unavailable: C is replaced by D only when it is unavailable.
- **Availability inside the macroblock is by position**, not by a mask of
  decoded blocks: the tokens bring list 0's vectors for every partition
  before list 1's for any, so "decoded" is no longer one thing. A
  neighbour at A, B, C or D inside the macroblock belongs to an earlier
  partition exactly when it is earlier in luma4x4BlkIdx order than the
  partition's corner — worked through for every shape in the source's
  header — and A, B and D always are; only C can be later.
- **Spatial direct prediction** (8.4.1.2.2) for B_Skip, B_Direct_16x16
  and B_8x8's direct sub-macroblocks: refIdx of each list the smallest
  non-negative of the macroblock's neighbours A, B, C, both 0 with zero
  vectors when neither list has one, the vector the 16x16 prediction for
  that refIdx, and zero in an 8x8 whose co-located block did not move
  (colZeroFlag) for a list whose refIdx is 0. A B_8x8's direct
  sub-macroblocks are worked out at its `SUB_MB_TYPE`, before any
  partition that might be predicted from them.
- **colZeroFlag is one bit an 8x8 of every picture**, in block RAM: 2^4
  slots of 4 096 macroblocks of four bits, 262 144 bits in eight
  `RAMB36E1`. Written as each macroblock is committed, from its four
  corner blocks (direct_8x8_inference_flag 1: Table A-4 requires it from
  level 3 up, and 720p is 3.1), read at the address of the same
  macroblock in the slot of RefPicList1[0]. That slot and the picture's
  own come from `h264_dpb`, behind this block in the stream; the header
  of `rtl/h264_mvpred.v` has the argument for why they are the right
  ones when used, and a macroblock of a B slice waits for the slice's
  lists.
- **Temporal direct prediction** (8.4.1.2.3; 4 December 2026), for the
  same macroblocks of a slice with direct_spatial_mv_pred_flag 0, an
  8x8 at a time, some twelve cycles each: refIdxL0 the lowest index of
  list 0 naming the picture the co-located block refers to
  (MapColToList0), 0 when that block is intra; refIdxL1 0; mvL0 =
  (DistScaleFactor × mvCol + 128) >> 8 and mvL1 = mvL0 − mvCol, or
  mvCol and 0 when RefPicList0[refIdxL0] is long-term or has
  RefPicList1[0]'s order count. The factor is `h264_dpb`'s, its entry
  {refIdxL0, 0} of the table it makes for implicit weights, on a second
  read port (`dsf_addr`, `dsf_data`).
- **The co-located vectors are kept for two pictures, not sixteen.**
  Per 8x8, the corner block's vector and the *frame slot* of the
  picture it refers to — a slot because the B slice reading it has
  lists of its own — 32 bits, 128 a macroblock, written as a reference
  picture's macroblocks are committed with the slots `map_frames` and
  `map1_frames` give (so every macroblock, P and I too, now waits for
  `map_valid`). At 1280x720 a picture of that is some sixteen RAMB36E1,
  and sixteen slots of it would be four times the part's block RAM; so
  it is kept for the 2^`MCB` reference pictures decoded last, `MCB` 1:
  32 RAMB36E1 at `MAX_MBS` 4096 by the memory's size, *not measured by
  synthesis* (see *Resources*). A temporal direct macroblock whose
  co-located picture is older raises `col_miss`, which `h264_dec`
  makes `status[7]`, and is predicted as if the co-located block were
  intra. Two is enough for one or two B pictures between references and
  for libx264's pyramid of three; a deeper pyramid needs `MCB` 2
  (worked out in `rtl/h264_mvpred.v`'s header, not run).
- **Not built**: colZeroFlag and the co-located block per 4x4 block
  (direct_8x8_inference_flag 0), for which `h264_dpb` raises
  `status[7]`; pictures of more than 4 096 macroblocks, whose addresses
  wrap in both memories. *Until 4 December 2026 this list began with
  temporal direct prediction: a slice with direct_spatial_mv_pred_flag
  0 got spatial vectors, which are wrong for it, and `h264_dpb` raised
  `status[7]`.*

## `h264_inter`

**Collector.** The `MV` tokens of a macroblock land in one of two vector
banks, each block's vector `{frame, mvy, mvx}` with the frame index already
looked up in the slice's reference map. As each block arrives it is
compared with the blocks that could share a partition with it, and at
`MB_CBP` the macroblock becomes the coarsest set of rectangles with one
vector each: 16x16, 16x8, 8x16, or per 8x8 one of 8x8, 8x4, 4x8, 4x4. That
is the coded partitioning or coarser; equal vectors predict equal samples,
so the merge changes the work and nothing else. In a weighted slice the
reference index is kept with the vector and must be equal too (*Weights*).

**Tasks.** Each rectangle is three tasks, Y then Cb then Cr. A task's
window is the partition, plus the filter's margin where the vector has a
fraction (2 left and 3 right of luma, 1 right of chroma, the same down),
**clamped into the picture** (8-239, 8-240, 8-262..8-269) — so a vector
pointing anywhere outside the picture, however far, reads the edge
samples and fetches only what is inside.

**Check.** Every 8-sample line of the window's rows is looked up in the
reference cache. Words the line lacks are fetched; the lacking words of
consecutive lines of a row are one burst while they are contiguous and in
one 32-sample tile row, so a burst never leaves its SDRAM row.

**Interpolate.** Once a task's fills are in, its window is streamed one
9-sample row segment a cycle, in columns of four outputs. Each pushed row
gives the 6-tap horizontal intermediates b1 (unrounded, 16 bits) and the
integer samples; six rows deep, that is every name of Figure 8-4 for the
four outputs: b and s from b1, h and m vertically from the samples, j from
the b1 column (8-246) with its (x + 512) >> 10, each clipped. Every
position of Table 8-12 is then `(A + B + 1) >> 1` of two of those names, a
whole or half position being the same name twice. Chroma is 8-270 done
as a horizontal blend and then a vertical one, which is the same integer
sum with no intermediate rounding. Neither uses a multiplier: the taps are
shifts and adds, and an eighth-sample weight is three of them.

**Overlap.** The check of one task runs while the previous one
interpolates. Consecutive tasks are always of different planes, and the
planes have disjoint parts of the cache, so a check can never evict a line
the interpolation in front of it is reading.

**Weights** (8.4.2.3.2, added 2 December 2026). A slice's `PWT_DENOM` and
`PWT` tokens fill a table of {weight, offset} by {refIdxL0, component} —
48 entries of 16 bits in a 64-word distributed RAM, a sent-bit each, and the two
logWDs. Three stages behind the filters do the arithmetic on the four
samples of a row at once: p × w as two halves (p times the weight's low
four bits and p times its high four, each four shifted copies of p
added); their sum with the rounding term, shifted by logWD; the offset
and Clip1. The product is in halves because a 9 x 8 multiply is too small
for the flow to give a DSP block, as it is for Vivado, and written as one
`*` it mapped fifteen lookup tables deep in one stage (measured; the
block's depth was 4 before and is 4 now). A row takes
its weight at the last filter stage; an entry that was not sent is weight
1 under logWD 0, which leaves the sample as it is and is what the
inferred 2^logWD comes to. So **every** prediction goes through the three
stages, weighted slice or not, and is three cycles later than it was.

Two consequences of the table being a slice's:

- *One picture under two indices.* A list may name a picture twice with
  different weights — libx264's weighted P prediction does, by default,
  from Main profile up — so in a weighted slice (`SLICE_HDR[13]`, P or
  SP) the reference index is part of a block's stored vector, part of
  what the merge compares, and travels with the task to pick the weight.
  In any other slice it is stored as zero, and the merge, the tasks and
  the fetches are exactly what they were.
- *The wait at a slice header.* A new slice's weights must not reach a
  row of the slice before. At the `SLICE_HDR` of a weighted slice, or of
  the slice after one, the collector takes nothing until both vector
  banks are free and nothing is left in the generator, the check or the
  filters; then it clears the sent-bits and goes on. A stream with no
  weighted slice never waits. The wait is at most the two macroblocks the
  banks hold, and needs `h264_recon` to keep taking predictions meanwhile,
  which it does (`tests/ip_h264_dec.rs`, three weighted slices a picture
  in `cabac_slices_64x48`).

**Two lists** (3 December 2026). A B macroblock's `MV` tokens are list
0's blocks and then list 1's; each list has its own vector bank and a
bit a block saying it has a vector there. Two blocks are one rectangle
when they agree in *both* lists, no vector being agreement with no
vector, so the merge's equalities are gathered once a list — a block
that arrives assumes its partner in the other half of the pair has no
vector until the partner comes — and ANDed.

A rectangle with one vector is three tasks, as before. One with two is
six: Y, Cb, Cr from list 0, whose rows go **unweighted into a scratch
buffer** (96 words, a byte lane each, like the prediction buffer) and
not into the prediction, then Y, Cb, Cr from list 1, each row of which
reads the scratch words it is about to replace and leaves combined. So
bi-prediction costs no second filter and no second pass through
`h264_recon`'s port: it is twice the tasks, twice the fetches, one
distributed RAM and a second set of multipliers. The list-1 row is at
least four rows behind the list-0 row that wrote its scratch words,
with two tasks of other planes between them, so the read never sees a
word still on its way.

The weighting stages became one formula for every case,
Clip1(((a × wa + b × wb + 2^(D−1)) >> D) + o), with b the row from the
filters and a the scratch word:

| | wa | wb | D | o |
|---|---|---|---|---|
| one list, no weight | 0 | 1 | 0 | 0 |
| one list, explicit (P, or B with weighted_bipred_idc 1) | 0 | w | logWD | o |
| two lists, default | 1 | 1 | 1 | 0 |
| two lists, implicit | 64 − w1 | w1 | 6 | 0 |
| two lists, explicit | w0 | w1 | logWD + 1 | (o0 + o1 + 1) >> 1 |

Weights are nine bits now, for the one value eight do not hold: 128,
which the implicit weights reach and an unsent explicit entry is at
logWD 7. There are four stages where there were three — the two
products, each as two partial sums, then their sum and the shift — so
**every prediction is one more cycle later**, B or not.

The implicit w1 is `h264_dpb`'s DistScaleFactor >> 2 for the row's
{refIdxL0, refIdxL1}, read across the two blocks as the row leaves the
filters, or 32 where there is no factor or it is outside −64..128. That
table and the explicit ones are a slice's, so the wait at a `SLICE_HDR`
(*Weights*) is made for a B slice with either, and a block's reference
indices are part of what makes two blocks one rectangle there, as in a
weighted P slice.

**Stream.** The prediction buffer holds two macroblocks; one is sent while
the next is computed.

### The reference cache

24 KB of data in eight block RAMs, two banks (even and odd lines) of four
16-bit lanes (the four SDRAM words of a line), so that any 9-sample segment
is one read of each bank and any SDRAM word is one write. Direct mapped:
the index is frame[1:0] and the low bits of the row and of the line — luma
32 rows by 16 lines (128 samples wide), each chroma plane 16 by 8 — for
four frames; the tag is the rest, 12 bits, with **a valid bit per word**:
it is a sector cache, so a window that wants two words of a line fetches
two words and not eight. It is flushed at every picture, since the DPB
reuses a frame index for a new picture and a line that outlived its
picture would be a sample of the wrong one.

Why it is this shape, and why it is not larger, is the measurement below.

### The reference map and the memory port

`map_frames` is sixteen 4-bit frame indices, refIdxL0 0 in bits 3:0. After
each `SLICE_QP` this block raises `map_ready` and takes no token until
`map_valid`; `h264_dpb` (`ip/video/h264_dec`) holds `map_valid` low from a
slice's `SLICE_HDR` until that slice's table is on the wires.

**It waited at `SLICE_HDR` until the decoder was joined, and that was a
deadlock.** The list a slice's indices name is not known at its header:
the list modification (`RPLM`) and, for the picture order count,
`SLICE_POC` and `SLICE_REF` come after it. A manager cannot answer with
a map built from tokens this block will not let through until it has the
map. Every test here supplied the map from outside, so none could see it.
`SLICE_QP` is the first token after everything the list depends on
(docs/h264-decoder.md §1.3).

The `sdram_burst` client port reads only; `cmd_*` come from registers.
`rd_*` has no ready, and none is needed: every word is written into the
cache as it arrives. Addresses come from `frame_addr` of
`ip/memory/sdram_burst`, the one implementation of the tiled layout, with
this block's `TW` and `TH` handed to it — the same two `h264_recon` must
be given, or one reads where the other did not write. It replaced
`h264_frame_addr_stub`, a placeholder with its own layout (eight frames of
2^21 words, no bank swizzle); the swap was the instance, a `run` output
left unused, and the test bench's memory model, which now mirrors the
real layout.

**Integration.** `h264_inter` and `h264_recon` both take the stream behind
`h264_mvpred`; a token moves when both are ready. That is deadlock-free if
`h264_recon` takes a macroblock's tokens up to its `MB_CBP` without waiting
for its prediction, which it can, since the prediction is needed only to
add the residual.

## Measured: SDRAM traffic and cycles

The question this answers is whether one 16-bit SDR SDRAM is enough. At
720p30 a decoder handles 108 000 macroblocks a second; the contract's
estimate leaves motion compensation 80 to 125 MB/s of the SDRAM's 200 to
250 usable, which is **750 to 1150 bytes per macroblock**, and the decoder
has about **925 cycles per macroblock** at 100 MHz.

Five 720p streams, made with ffmpeg's libx264 encoder as a black box
(Baseline profile, CRF 23 unless said), decoded by the model agent's
`tools/h264_model.py` into vectors and predictions; the streams are too
large to commit, and `inter_traffic_on_real_streams` (ignored, with
`RETICLE_H264_DUMPS`) prints this table again from them:

| stream | what moves | refs | P MBs inter | partitions |
|---|---|---|---|---|
| `pan720` | a 2560x1440 still panned 211 x 67 samples/s, plus grain (`noise=alls=6`) | 4, `partitions=all` | 39141 of 39600 | 65% 16x16, 32% skip |
| `pan720r1` | the same | 1 | 38982 of 39600 | 57% 16x16, 41% skip |
| `zoom720` | ffmpeg's `mandelbrot` zooming, plus grain | 4, `partitions=all` | 39359 of 39600 | 56% 16x16, 3% 8x8 |
| `zoom720hq` | the same at CRF 12, `-preset slower` | 4, `partitions=all` | 8190 of 25200 | 35% P_8x8, 38% 16x8 or 8x16, no skip |
| `tsrc720` | ffmpeg's `testsrc2`, nearly static | 4 | 6994 of 7200 | 87% skip |

**Bytes fetched per macroblock**, over every macroblock of every P
picture (intra ones fetch nothing), by the fetch model — which the random
test holds to the hardware's own count, burst for burst:

| stream | with the cache | without (each window exactly) | saved | bursts with / without | MB/s at 720p30, with / without |
|---|---|---|---|---|---|
| `pan720` | 470.8 | 549.5 | 14% | 48.6 / 52.6 | 50.8 / 59.3 |
| `pan720r1` | 434.1 | 537.6 | 19% | 45.6 / 50.1 | 46.9 / 58.1 |
| `zoom720` | 492.3 | 564.0 | 13% | 51.3 / 55.4 | 53.2 / 60.9 |
| `zoom720hq` | 197.9 | 241.8 | 18% | 26.6 / 29.7 | 21.4 / 26.1 |
| `tsrc720` | 381.6 | 397.8 | 4% | 37.3 / 38.2 | 41.2 / 43.0 |

"Without" is `CACHE=0`: every lookup misses, so each window is fetched
word for word with nothing reused, which is what a design with no cache
at all would fetch (and slightly less than one fetching whole lines).

**Per inter macroblock, by the hardware**, simulated over the first 300
inter macroblocks of every P picture (so the top edge, with its clamped
windows, is over-represented), against an SDRAM that answers after 12
cycles and then gives a word a cycle, and one that also refuses half its
cycles at random:

| stream | bytes, with / without | cycles, idle SDRAM, with / without | cycles, SDRAM busy half the time, with / without |
|---|---|---|---|
| `pan720` | 481 / 556 | 311 / 343 | 516 / 583 |
| `pan720r1` | 446 / 543 | 297 / 338 | 487 / 571 |
| `zoom720` | 502 / 571 | 322 / 352 | 537 / 598 |
| `zoom720hq` | 622 / 755 | 443 / 489 | 709 / 816 |
| `tsrc720` | 382 / 389 | 255 / 258 | 417 / 422 |

These cycle counts were measured before the task generator became two
stages (see *Resources*); the final version, measured again on `pan720`,
takes one cycle a macroblock more (311.5 against 310.5 with the cache and
the SDRAM idle), and fetches exactly the same.

What these say:

- **One SDR SDRAM is enough for motion compensation on this content, with
  room.** The worst stream fetches 53 MB/s averaged over its pictures,
  under half the low end of the 80-125 MB/s estimate. The hardest
  macroblocks measured, `zoom720hq`'s, are 622 bytes each with the cache:
  a whole picture of them would be 67 MB/s.
- **The cache saves 13 to 19%, and no more is there to be had.** An
  *infinite* cache with the same word granularity, flushed per picture,
  fetches 428 bytes/MB on `pan720` against this one's 471: reuse between
  macroblocks is mostly the five columns two horizontal neighbours share,
  and with four references x264 often gives neighbours different ones.
  Reuse between macroblock rows would need a whole row of reference
  windows per frame: a cache eight times this size (192 KB) fetches 457
  instead of 471.
- **A line-granular cache would have been worse than none.** The first
  version of this cache fetched whole 8-sample lines (four words): on the
  four-reference streams it fetched 548 to 594 bytes/MB, *more* than the
  549 to 564 of fetching every window exactly, because a 21-sample luma row
  overhangs its lines on both sides. Sixteen-sample lines were worse still
  (602 to 743 over the sizes tried). That is why a tag carries a valid bit
  per word.
- **Cycles fit**: 255 to 443 per inter macroblock with the SDRAM to itself,
  417 to 709 when half its cycles are refused, against 925. They are
  dominated by waiting for fills; the filters stream a row a cycle.
- **What is not covered** is the analytic worst case, every macroblock
  sixteen 4x4 partitions with fractional vectors pointing in unrelated
  directions: about 1800 bytes a macroblock, which is 900 cycles of fill
  at a word a cycle before any filtering, and twice the byte budget. No
  real stream measured comes near it, and the decoder has nothing to fall
  back on if one does, except that `h264_recon` waits.

Bursts are reported because a burst costs the controller time beyond its
words; how much depends on `ip/memory/sdram_burst`'s controller (row
activations, CAS latency, whether bursts to an open row chain), which is
not written yet. Every burst here stays inside one tile row, so a
partition's window opens at most four SDRAM rows.

**`h264_inter` with two lists** (3 December 2026), mapped alone before
and after and routed behind `testdata/ip/h264_inter_fpga.v` at the
default seed:

| `h264_inter` | LUT6 | flip-flops | `CARRY4` | distributed RAM cells | RAMB36 | DSP48 | mapped depth | routed |
|---|---|---|---|---|---|---|---|---|
| with P weights | 6 004 | 2 755 | 844 | 73 | 10 | 1 | 4 | 8.89 ns, as recorded above; not routed again |
| with two lists | 7 515 | 3 358 | 949 | 110 | 10 | 1 | 5 | **8.86 ns**; 534 252 set bits all decoded back, none unexplained |

**1 511 lookup tables and 603 flip-flops.** Mapped depth is 5 where it
was 4: which path that is was not read.

### What bi-prediction does to the fetch budget

**Estimated from the figures above, not measured at 720p**: no 720p B
stream was run through the fetch model. A rectangle with two vectors is
fetched twice, once from each picture, and the two windows share
nothing — they are in different frames — so a macroblock predicted
wholly from two lists costs what two P macroblocks cost: 870 to 985
bytes where the P streams above average 434 to 492, against the
contract's 750 to 1 150 a macroblock; and 510 to 890 cycles with the
SDRAM to itself where they take 255 to 443, against 925. So **a B
picture in which every macroblock is bi-predicted is at the edge of
both budgets**, where a P picture has half of each to spare, and with
the SDRAM refusing half its cycles (417 to 709 for P) it is over the
cycle budget. What is measured is small: in `b_cavlc_64x48` the B
pictures' macroblocks are 68 % two-list blocks, and the whole stream
reads 23 326 words for 84 inter macroblocks, 555 bytes each, on
pictures of 64x48 where most windows are clamped at an edge. What
mitigates it in real streams — B_Skip and direct macroblocks with
equal or zero vectors merge into one 16x16 a list, and B pictures are
at most two in three — is not counted here. Nothing bounds it: a B
picture that is too slow makes `h264_recon` wait, as with the 4x4
worst case below.

## Resources

`reticle fpga ... --device xc7a100t-fgg484` (the board's part, speed grade
-2), each block on its own; the logic is identical on `xc7a100t-ftg256`,
where it was first built:

| block | LUTs | of them memory | flip-flops | RAMB36 | DSP48 | routed estimate |
|---|---|---|---|---|---|---|
| `h264_mvpred` | 2406 | 24 RAM32 cells (the current macroblock) | 1035 | 1 (line buffer) | 0 | 6.74 ns |
| `h264_inter` | 5139 | 66 RAM32/RAM64 cells (vectors, request queues, prediction buffer) | 2360 | 10 (8 data, 2 tags) | 0 | 9.15 ns |

The routed figures are the flow's own timing model (`--timing-driven`,
fitted to Vivado's timer at grade 2), for each block behind a four-pin
harness that shifts its inputs in and XORs its registered outputs out, so
they time the block's own register-to-register paths and nothing of a
real neighbour (pins R4, T1, U2, U3 of bank 34). Both are under 10 ns.
`h264_inter`'s worst paths are the vertical half-sample h and the request
queue's count; on the FTG256 the same build was 9.31 ns and 6.86 ns. The
previous version failed at 11.18 ns, from
the vector RAM through the window arithmetic in one cycle, which is why
the task generator is two stages. On the FTG256 one placement seed of
the final version left the clock unroutable in the harness's region and
another (7) routed it, as it did on the FGG484; that is the flow and the harness, not the design, but it is why the
seed is written down.

On the XC7A100T (63 400 LUTs, 135 RAMB36, 240 DSP48) the two together
are 12% of the logic, 8% of the block RAM and no DSP: the filters are
shifts and adds.

**`h264_mvpred` with B slices** (3 December 2026), mapped alone the same
day before and after, and routed behind `testdata/ip/h264_mvpred_fpga.v`
(new: the block had no harness of its own) at the default seed:

| `h264_mvpred` | LUT6 | flip-flops | `CARRY4` | block RAM | mapped depth | routed |
|---|---|---|---|---|---|---|
| before | 2 438 | 1 035 | 54 | 1 `RAMB36E1` | 6 | 6.74 ns, as the table above recorded it; not routed again |
| with list 1 and spatial direct | 3 882 | 1 687 | 74 | 9 `RAMB36E1`, 1 `RAMB18E1` | 9 | **9.60 ns** |

**1 444 lookup tables, 652 flip-flops and eight block RAMs** (colZeroFlag,
262 144 bits; the line buffer's second half is the `RAMB18E1`). **A real
path is longer, and is said here rather than chased**: mapped depth went
from 6 to 9 and the one routed build from 6.74 to 9.60 ns, still under
10. The neighbour lookup now selects a list and tests availability by
position in front of the same register, and the direct refIdx
(MinPositive of three) feeds the pick of 8.4.1.3 in one stage; which of
the two is the 9.60 was not read. One seed, so the figure is that
build's. Its 253 660 set bits all decode back, none unexplained, and
the interconnect they select is what the router chose.

**Routed again later the same day, the block unchanged: 8.21 and 8.47 ns
on seeds 1 and 2, asked for 9.0.** The same harness and pins with the
clock at 9.000 ns, no `--region`, `--place-rounds best`, on the flow of
`feat/xc7-flow-speed` at `c73c8546`, which chooses the region itself and
stops improving once the period asked is met — so these are "inside
9.0", not the block's limit. 240 756 and 241 544 set bits, every one
decoded back with none unexplained, and the arcs they select exactly the
router's; 6 241 of 6 241 signals routed in each. The 9.60 above was
that build's region and placement: nothing in `h264_mvpred` was changed
to move it, and the depth-9 path that paragraph names was not read
because no endpoint is late.

**`h264_mvpred` with temporal direct prediction** (4 December 2026),
mapped (`--report`) behind `testdata/ip/h264_mvpred_fpga.v` before and
after, both with this flow; the harness grew by the new ports, 166
flip-flops of the difference:

| `h264_mvpred` + harness | LUT6 | flip-flops | `CARRY4` | block RAM | `DSP48E1` | mapped depth |
|---|---|---|---|---|---|---|
| before | 3 926 | 1 786 | 58 | 9 `RAMB36E1`, 1 `RAMB18E1` | 0 | 9 |
| with temporal direct | 4 969 | 2 268 | 67 | 41 `RAMB36E1`, 1 `RAMB18E1` | 2 | 9 |

**1 043 lookup tables, some 316 flip-flops of the block's own, 32
`RAMB36E1` and two `DSP48E1`.** The block RAM is the co-located vectors
of two pictures at `MAX_MBS` 4 096 (2 x 4 096 x 128 bits), as worked out
in *B slices*; the two DSP blocks are DistScaleFactor x mvCol, a
register on each side. In the whole decoder that takes the block RAM
from 37 to some 69 of the part's 135. Mapped depth is unchanged.
**Not routed**: the routed build of this harness (`--timing-driven
--bitstream`, seed 1, 9.0 ns asked) stops before placement with "`not`
is not a netlist connection; synthesise the design to cells first",
where the same command on the block as it was goes on to place. That is
a fault of the flow (a `not` left uncellified on the way to the router's
netlist), found here and not chased. It reproduces with

```sh
reticle fpga testdata/ip/h264_mvpred_fpga.v ip/video/h264_inter/rtl/h264_mvpred.v \
    --top h264_mvpred_fpga --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints testdata/ip/h264_dec_fpga_9ns.xdc --place-seed 1 --place-rounds best \
    --output-dir /tmp/mv --bitstream /tmp/mv/mv.bit
```

on `4525b908` (it fails within a few minutes, before placement); with
`h264_mvpred.v` and the harness of `f2aaab8d` the same command goes on
to place. neither the multiplications (made
free-running, with no enable or reset) nor the one logical negation of
the new code (written bitwise) was it. So whether temporal direct adds a
late path is **not measured**; the mapped depth is the only figure.

**With weighted prediction** (2 December 2026). The table above is the
block before it, as it was measured when written. Measured again that
day, with the flow as it then was, `h264_inter` alone before and after,
on the mapped netlist (`--report`) and routed behind
`testdata/ip/h264_inter_fpga.v` at the default seed:

| `h264_inter` | LUT6 | flip-flops | `CARRY4` | distributed RAM cells | RAMB36 | DSP48 | mapped depth | routed estimate |
|---|---|---|---|---|---|---|---|---|
| before | 5 175 | 2 367 | 747 | 66 | 10 | 1 | 4 | 9.34 ns |
| with weights | 6 003 | 2 755 | 844 | 73 | 10 | 1 | 4 | 8.89 ns |

So explicit weights cost **828 lookup tables and 388 flip-flops**: four
samples' worth of two four-term sums, a 16-bit shifter and a clip each,
the 48 sent-bits, the table, and four more bits in every stored vector
and what compares them. The one DSP block is `frame_addr`'s row product
and was there before; the weights' multiplies are in logic (*Weights*).
The routed figures are one seed each, and two placements of two
netlists are not a measurement of the change between them: what they say
is that **the block still closes at 10 ns**, not that it got faster. Which
path is now the longest was not read: the flow lists the endpoints that
are late, and none is. The bitstream of the routed
build with weights: 434 076 set bits, all decoded back, none unexplained,
and the interconnect they select exactly what the router chose.

```sh
reticle fpga testdata/ip/h264_inter_fpga.v ip/memory/sdram_burst/rtl/frame_addr.v \
    ip/video/h264_inter/rtl/h264_inter.v --top h264_inter_fpga \
    --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints testdata/ip/h264_dec_fpga.xdc --bitstream /tmp/inter.bit
```

Every prediction is three cycles later than it was, weighted or not: in
`tests/ip_h264_dec.rs`, `tall_32x1280` is 631 cycles a macroblock where
`ip/video/h264_dec/README.md` recorded 629, and `wide_720x32` 637 for
636. In the whole decoder the weights are 342 lookup tables, not 828:
that README has the two mappings.

**`h264_mvpred`'s neighbours in distributed RAM** (10 December 2026).
The row above (above-left, the four above, above-right) and the left
column were ten 38-bit registers a list, loaded by index and read
through six- and four-way choices in front of the neighbour lookup;
they are a 16-word distributed RAM a list now, written one a cycle as
`S_LOAD` and `S_COMMIT` always wrote them, and read at the neighbour's
entry by the lookup (or by `S_COMMIT`, at entry 4, for the next
macroblock's above-left). Mapped alone the same way, before and after
by one build: **2 452 → 1 712 LUT6** without B slices, **4 983 → 3 553**
with them, 8 (16) `RAM32M` more, mapped depth 6 (9) as before. Every
mvpred test passes, and fails with a left-column entry written one place
along or the above-left read from entry 3. Not routed.

### Two outputs a cycle

*10 December 2026, later.* The filters were built four outputs wide:
four 6-tap horizontal filters, five vertical ones over the integer
samples, four over the intermediates b1, thirteen `(x + 16) >> 5` clips
and four `(x + 512) >> 10`, four chroma blends each way, four Table 8-12
averages, nine 16-way byte choices for the segment, and four lanes of
the weighting stages behind them. They are two outputs wide now: a
column group is two outputs, from a 7-sample segment where it was 9; a
luma partition 4·bw wide is 2·bw groups and a chroma one 2·bw wide is
bw (a chroma partition two wide was already one group of two); each
group's two samples go to the low or high half of their word under the
lanes and shift that the chroma partition two wide already used. The
check, the cache, the fills and the window are as they were.

`reticle fpga <files> --top h264_inter --device xc7a100t-fgg484
--speed-grade 2 --report`, before (`3d31505f`) and after, by one build
of the flow:

| `h264_inter` alone | LUT6 before | after | flip-flops before | after |
|---|---|---|---|---|
| Constrained Baseline (`EN_B` 0, `EN_WP` 0) | 5 342 | **3 741** | 2 500 | 1 959 |
| full build | 7 515 | **5 144** | 3 358 | 2 597 |

Mapped depth 4 and 5, as before; the block RAM and DSP are unchanged.

**What it costs.** Interpolating a window takes twice the cycles it did
(a 16x16 luma window with a fraction, 21 rows, is 168 cycles where it
was 84). An inter macroblock waits mostly on its fills, and the check
of the next task runs while one interpolates, so the decoder sees much
less than that: through the whole decoder, the Constrained Baseline
build on the Baseline corpus (`baseline_build_decodes_every_baseline_stream`,
memory answering in 12 cycles), **the P streams take 0.6 to 5.5 % more
cycles a macroblock** — `p_64x48_ref4` 932 → 983, `p_64x48_parts` 1 063
→ 1 099, `p_80x48_pan` 789 → 795 — and the two full-dimension streams
559 and 559 where they took 559 and 557; intra streams are unchanged.
These pictures are small and carry the per-picture costs; the 720p
streams of *Measured* were not run again (they need
`RETICLE_H264_DUMPS`), so what it does at 720p is **not measured**.
Where interpolation does become the wait is a macroblock of many small
partitions whose fills are already in the cache.

**Checked**: every test of `tests/ip_h264_inter.rs` passes, and all
five simulation tests fail with a planted fault (a chroma group's half
taken from the group's own bit rather than from bx + g); every stream of
the Baseline corpus still matches ffmpeg on the Constrained Baseline
build, and the full build's tests of `tests/ip_h264_dec.rs` pass
(`ip/video/h264_dec/README.md`, *The fourth round*).

## Builds without some tools

*10 December 2026.* `h264_inter` takes `EN_B` and `EN_WP`, and
`h264_mvpred` `EN_B`, each 1 by default. Without B slices there is no
list 1 in either — no second vector bank, two-list task, scratch buffer
or implicit weights here; no direct prediction, colZeroFlag memory or
co-located vectors (40 `RAMB36E1`) in `h264_mvpred` — and without
explicit weights no `PWT` is kept. With both 0 the weights' four stages
are not built and the prediction buffer is written from stage 6, four
cycles sooner. Both rely on `h264_parse`, built the same way, refusing
what they would need: `ip/video/h264_dec/README.md`, "Builds without
some tools".

## What is checked

All in `tests/ip_h264_inter.rs`, on the compiled simulator. "Bit-exact"
below means every output word equal, not a tolerance.

| test | against | what it proves |
|---|---|---|
| `mvpred_matches_the_model_on_random_streams` | a model of 8.4.1 in the test file | the whole output token stream, token for token, over random P and I pictures 1..8 by 1..5 macroblocks, random slices, every partition and sub-partition shape, P_Skip, intra among inter, 1..4 references, vectors up to ±3000, under random gaps on both sides |
| `mvpred_matches_the_model_dump` | the model agent's dump of a real stream | bit-exact: every vector and refIdx of a P_8x8 stream over two references, and every other token passed unchanged |
| `mvpred_matches_the_model_on_b_slices` | the software model's vectors of both lists, the model run by the test | bit-exact over 1 084 inter macroblocks of eleven streams with B slices, 636 of them B, 189 direct or skipped, 56 of those temporal (9 with a refIdxL0 above 0, MapColToList0 not the identity), under random gaps and with the lists arriving late: both lists' prediction, spatial direct with colZeroFlag, temporal direct with the bench standing in for `h264_dpb`'s lists by slot and its scale factors (8-197, 8-201, 8-202 written out in the test), B_8x8 with direct sub-macroblocks, sub_mb_types 4 to 12. Seven one-line faults tried on the spatial side; six failed it as first written, and the seventh — colZeroFlag taken from the co-located block's list 0 alone — passed until `craft_b_direct` was added (3 December 2026), whose co-located picture is a B picture predicted from list 1; all seven fail now. *Until 4 December 2026 the macroblocks of temporal-direct pictures were counted and left out*; the faults tried on temporal direct are `tests/ip_h264_dec.rs`'s |
| `mvpred_matches_large_dumps` (ignored) | the same, for 720p | bit-exact over 17 738 inter macroblocks of `pan720` and 5 797 of `zoom720hq` (5 P pictures each) |
| `inter_matches_the_model_on_random_vectors` | a model of 8.4.2.2 in the test file | bit-exact prediction over random pictures, every partition shape, every fraction, vectors far outside the picture, a reference map that changes per picture, and an SDRAM with random latency and stalls; and the hardware's bursts and words equal to the fetch model's |
| `inter_matches_the_model_dump` | the model agent's dump | bit-exact prediction for a real stream's P_8x8 macroblocks |
| `inter_weights_explicit_p_prediction` | 8-453 written out in the test file, over the sample model above | bit-exact weighted prediction over several slices a picture at random edges, each with its own random table or none, a list naming each picture twice, weights from −128 to 127, offsets from −128 to 127, logWD 0 to 7 separately for luma and chroma, entries not sent. Fifteen one-line faults were tried on it (listed in the test's comment); fourteen fail it, and the fifteenth — the wait at a slice header ending one filter stage early — is not a fault: that row reads the table in the cycle the wait ends |
| `inter_matches_the_model_on_b_slices` | the software model's prediction, the model run by the test | bit-exact prediction of every inter macroblock of three streams with B pictures, 216 macroblocks, 1 392 blocks predicted from two lists and 476 from list 1 alone, one stream for each way of combining: `b_cavlc_64x48` implicit weights (w1 21 to 42, from a table standing in for `h264_dpb`'s), `b_spatial_64x48` the rounded mean, `craft_b_syntax` explicit weights of both lists with entries not sent and a negative weight. Seven one-line faults tried; six fail (the offset's rounding, logWD + 1, an unsent entry's weight, a list-1 block weighted with list 0's entry, a list-1 block fetched as list 0, list 1 through list 0's map). The seventh, the merge ignoring list 0's equality of a top pair once list 1 has vectors, passes here and is the next test's |
| `inter_merges_two_lists_on_random_b_macroblocks` | this file's sample model for each list and the rounded mean | bit-exact prediction of 60 random B macroblocks, each list with its own partitioning and each 8x8 from list 0, list 1 or both; four in ten with one of two vectors a block at random, three in ten with one of two an 8x8, three in ten with list 0 differing in one 8x8 alone. A fault in each of the merge's eight kinds of bit (top, bottom, left and right pairs; the four between 8x8s) fails it. **On partition-shaped vectors alone six of the eight passed**: the bits are redundant with one another there, which is why the draws are not all shaped |
| `inter_traffic_on_real_streams` (ignored) | the 720p dumps | bit-exact prediction of 12 600 inter macroblocks of five streams, with and without the cache, and the tables above |
| `handshakes_are_functions_of_registers` | the timing graph | `in_ready`, `out_valid`, `tok_ready`, `map_ready`, `cmd_valid` and `pred_valid` depend on no input combinationally; checked by breaking `in_ready`, which fails it |

The two models in the test file were written from the Recommendation by
the same hand as the hardware, but deliberately in another shape: the
vector model keeps the whole picture's vectors and decides availability
by macroblock address and slice, where the hardware keeps a line buffer
and decides it by position; the sample model computes every sample from
the equations of Figure 8-4 one at a time, with clamping on every
coordinate, and computes j both ways 8-245 and 8-246 allow and asserts they
agree. A misreading the two share would pass them both, which is what the
model agent's dumps are for: they come from a decoder written separately
and checked against ffmpeg's decoded pictures.

What none of this covers (*until 3 December 2026 this began "B slices,
which are not implemented"*, and until 4 December it went on with
"temporal direct prediction"): a long-term picture in a temporal direct
slice's lists, which no stream has; random B macroblocks — the two random tests draw P pictures only, so two lists
are checked on what three streams happen to hold, and the merge over
two lists by a random test of its own with the plain mean only; a B slice's or a
weighted slice's *traffic*, since the fetch model merges by picture and
vector and is held to the hardware only on unweighted slices; anything
about a real SDRAM controller, since the memory here is a behavioural
model of the contract's port; and the board. Reading back what
`h264_recon` actually wrote, with the map `h264_dpb` actually made, is
`tests/ip_h264_dec.rs`.

## What is not done

- ~~**B slices.** List 1, bi-prediction's average and direct prediction
  (8.4.1.2), which needs the co-located picture's vectors.~~ Built on 3
  December 2026 but for **temporal direct prediction**, which is what
  needs those vectors; spatial direct needs one bit of them an 8x8.
  Temporal direct was built on 4 December, for the two reference
  pictures decoded last (*B slices*, above).
- ~~**Weighted bi-prediction**, explicit (8.4.2.3.2 with two lists) and
  implicit (8.4.2.3.1): B slices'.~~ Built the same day; *B slices* above
  says which of the three ways of combining two predictions has met a
  reference decoder (the implicit one) and which have not. *Until 2
  December 2026 this item was
  "Weighted prediction: Baseline forbids it. Main allows it in P slices,
  and it is a multiply and a shift after this datapath" — which it was,
  plus the two consequences under* Weights *above; explicit weights in P
  slices are done.*
- **A refIdxL0 above 15** in a weighted slice: the table, like the
  reference map, has sixteen entries, and frames have no more. A `PWT`
  for an index of 16 or more is dropped.
- **The model agent's dumps hold no weighted macroblock.** The three
  committed inter dumps are unweighted streams, so the independent check
  of the weights is the whole decoder against ffmpeg
  (`tests/ip_h264_dec.rs`), not this block alone against the model.
- **The cache's tags hold a row's high bits in six**, `y[10:5]` for luma:
  rows to 2047, so a picture 1280 lines tall is inside it. Checked by
  reading `tagof`, and by the 720x1280 run of `tests/ip_h264_dec.rs`.
- **The worst case** above: nothing here bounds the time of a picture of
  unrelated 4x4 vectors.
- The per-picture flush costs 3 072 cycles, under one a macroblock at
  720p.
- A vertical vector component beyond 13 bits, which no level allows,
  arrives truncated in the `MV` token.
