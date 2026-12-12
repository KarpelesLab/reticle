# `mpeg2_dec`

An MPEG-2 video decoder: an H.262 elementary stream in as bytes, each
picture written into `sdram_burst`'s tiled frame layout through one
client port while the references are read through another, and the
pictures offered to a display in display order. Its ports are
[`h264_dec`](../h264_dec/README.md)'s and
[`jpeg_dec`](../jpeg_dec/README.md)'s: anything written to drive one
drives the others.

| module | what it is |
|---|---|
| `mpeg2_dec` | headers, slices and macroblocks, motion vectors, the block loop, reconstruction, reference slots and display order |
| `mpeg2_mc` | frame motion compensation for a macroblock: the reference read through port 1, half-sample interpolation, the prediction buffer and the bidirectional average |
| `mpeg2_vlc` | every variable length code table of Annex B the decoder reads, decoded at once from a 16-bit window |
| from [`dct8_common`](../dct8_common/README.md) | `bitwin`, `coef_iq` (and `scan8`), `idct8`, `row_add`, `blk_wr` |

Written from ITU-T H.262 (02/2000), with the 02/2012 prepublished text and
oxideav's `h262-errata-and-clarifications.md` beside it (its two entries
concern 4:2:2 profile signalling and the 4:4:4 coded block pattern, both
outside what this decodes). Clause numbers are the 02/2000 edition's. No
other decoder's source was read; ffmpeg is the black box that made the
streams and whose decodes the pictures are compared with.

**Nothing here has been on a board.** What is proved is what
`tests/ip_mpeg2_dec.rs` checks in simulation and what the FPGA flow
reports; *What is checked* says which.

## What it decodes

Main Profile, frame pictures, 4:2:0, as far as Main Level's sizes need
and `TW`, `TH` allow:

- sequence header with both quantiser matrices loaded or defaulted
  (6.3.11), sequence extension (sizes, progressive_sequence,
  chroma_format), GOP header, picture header, picture coding extension,
  quant matrix extension (the chroma matrices read and dropped: 4:2:0
  uses two); other extensions and user data skipped to the next start
  code;
- slices with their extension bits, macroblock_escape and address
  increments, **skipped macroblocks** in P and B pictures (7.6.6);
- macroblock types of I, P and B pictures; quantiser_scale_code in slices
  and macroblocks, **both quantiser scale types** (Table 7-6);
- **intra and non-intra inverse quantisation** (7.4) with every intra DC
  precision, both scans, both intra VLC tables (B.14, B.15) with B.14's
  first-coefficient rule and escapes, and **mismatch control** (7.4.4);
- **frame DCT and field DCT** (dct_type when frame_pred_frame_dct is 0;
  a field-DCT block's rows go to alternate lines, 6.1.3);
- motion vectors (7.6.3.1) with every f_code, the predictors reset and
  carried as Tables 7-9 and 7.6.3.4 say, **concealment motion vectors**
  read and kept in the predictors (not tested: ffmpeg does not write
  them);
- **frame-based motion compensation** (Table 7-14's frame rows) at half
  sample accuracy: forward, backward, and bidirectional averaged
  (7.6.4, 7.6.7.1), chroma vectors halved toward zero (7.6.3.7);
- **display order**: a B picture is offered when it is decoded; an I or P
  picture when the next I or P picture begins, or at sequence_end_code,
  or when the stream runs out after the byte marked `in_last`.

## What it refuses

Each with a sticky bit of `status`, the picture abandoned and not shown:

| bit | refused |
|---|---|
| 0 | what this decoder does not take: no sequence extension (MPEG-1), a chroma format other than 4:2:0, a scalable extension, **a field picture** (picture_structure other than frame), a D picture or a reserved type |
| 1 | **field-based or dual-prime prediction** in a frame picture (frame_motion_type other than frame-based) |
| 2 | a picture larger than the frame layout (`2 TW` x `2 TH` macroblocks) |
| 3 | corrupt data: a code no table has, a run past the 64th coefficient, a macroblock outside the picture, a skipped macroblock in an I picture, a zero quantiser_scale_code |
| 4 | a P or B picture whose references are not there |

A refused I or P picture takes the references with it, so the P and B
pictures after it are refused (bit 4) until the next I picture. A bit
is set a cycle after the state that finds the fault. Corrupt data found
inside a block ends that macroblock with its later coded blocks empty,
so that its reconstruction finishes, and the picture is abandoned at
the next start code. (Until 10 December 2026 the later blocks were
never sent, the reconstruction waited for them, and the decoder stopped
for good: *The deliberate faults*.) Field
pictures and field prediction are what an interlaced broadcast stream
uses; ffmpeg writes them with `+ilme` (field prediction; field pictures
it does not write at all). They are the first thing to add (*Not done*).

## For a display, or a GPU

As `jpeg_dec`'s README says, word for word where it applies:
`disp_valid` means the picture in slot `disp_frame` is completely
written — every row of it accepted by port 0 — and is the next to show;
`disp_w` and `disp_h` are horizontal_size and vertical_size (the slot
holds whole macroblocks); `disp_fmt` is 1, 4:2:0; `disp_poc` counts the
pictures offered. A consumer finds each sample by `frame_addr`'s
formula. The display takes a slot with `disp_ready` and gives it back
on `rel_valid`; a slot it holds is never written, nor is a reference.

**Slots**: two references, one to decode into, one for the display:
`NSLOT` at least 4, default 5 (one more lets a B picture be decoded while
one is offered and one is held). A display that holds `disp_ready` low
stalls the decoder at the next picture that must be offered; one that
never gives a slot back stops it. Both are back-pressure.

**Ordering of the two ports**: as in `h264_dec`, nothing orders them in
the controller; a picture's macroblocks read references only after the
picture before is whole in memory, because the decoder starts a picture
only once every row of the last one has been accepted.

| parameter | |
|---|---|
| `TW`, `TH` | `frame_addr`'s luma tiles across and down; 23 x 18 holds 720 x 576 |
| `NSLOT` | frame slots, 4 to 16 |

## How

`bitwin` takes the bytes as they come; a state machine walks the syntax
of 6.2 with the window, and **no state reads bits a state before it has
not yet consumed** (the lesson `jpeg_dec`'s first version taught):
`S_AC`, a coefficient a clock, consumes a code of at most 8 bits as a
Mealy output of the clock it reads it; every other state, and a longer
code, registers what it consumes and the state machine waits the clock
it is consumed (*Timing* says why). `mpeg2_vlc` decodes every table from
the window at once; the state uses the one it needs.

A macroblock's header and vectors are parsed; the parser hands the
reconstruction a descriptor (place, intra, coded blocks, dct_type,
directions, vectors, slots) once the macroblock before is written, then
parses the coded blocks into `coef_iq` (each level with its weight,
looked up a cycle before from the decoder's own copy of the matrices)
and `idct8` while `mpeg2_mc` fetches the prediction: an issuer sends
every burst of the three planes (a row is one burst, or two where it
crosses a tile), each command from a register, and a receiver, walking
the same rows, registers each row as its last word arrives,
interpolates it the cycle after and writes it the cycle after that. A
bidirectional macroblock is fetched twice, the second
averaged into the first. Then block by block, row by row, the prediction
plus the transform's row (or zero, for a block not coded) is limited and
written by `blk_wr`.

**The Annex B tables were transcribed by a script**, run once over the
text of the 02/2000 edition, not typed: it checked each table prefix-free
with the number of codes Annex B lists, and that B.14 and B.15 hold the
same (run, level) pairs. The same transcription is in the test's model
(`tests/mpeg2_vlc/mod.rs`), so a transcription error would be shared;
the comparison with ffmpeg is what stands outside it.

## What is checked

Whole pictures, sample by sample, read out of the memory model through
the frame layout at the moment each is offered, in the order offered.
The memory refuses a read of a word nothing wrote — a reference read
from the wrong slot, or before it was written — and every port and the
display stall three cycles in ten.

**Three references, and which is which.** H.262 fixes everything but the
IDCT's arithmetic, and predicts from earlier pictures, so an IDCT's
rounding carries into the pictures predicted from it:

1. **bit for bit** against a decoder written in the test from H.262 with
   `idct8`'s bit-exact model as its IDCT;
2. against the same decoder with the real-number IDCT of Annex A:
   **within 2 on every picture** of every stream, the drift along a GOP
   that mismatch control bounds;
3. **within 3** (`FFMPEG_TOLERANCE`) and at least 50 dB (`FFMPEG_PSNR`)
   against ffmpeg's decode, committed (`testdata/ip/mpeg2/*.yuv`).
   **Measured: at most 2, and 59.7 dB at worst**, on every stream.

| claim | test | checked or quoted |
|---|---|---|
| the model is within 2 of ffmpeg on all nine streams (59.7 dB at worst) and within 2 of itself with the real IDCT | `model_is_within_tolerance_of_ffmpeg` | **checked** |
| the RTL decodes all nine bit for bit with the model, in display order, under stalls: I/P with a short GOP; B pictures two between anchors in an open GOP; the intra VLC table with the alternate scan at a fine quantiser; the non-linear scale with ten-bit DC at a coarse one; field DCT on interlaced content; long vectors from a panning window (larger f_codes); a motion code of +16 whose sign changes the vector (`pan16_64x48`, made to hold one: the model counts them, and the tolerance test asserts it still does); a size of whole macroblocks plus a part (40x24); downloaded matrices — 67 pictures, 648 macroblocks | `mpeg2_dec_decodes_the_corpus` | **checked** |
| field prediction (bit 1, and bit 4 for the P pictures after), MPEG-1, 4:2:2 and field pictures (bit 0) refused, nothing of them shown that the model does not show | `mpeg2_dec_refuses_what_it_does_not_decode` | **checked**; the field-picture stream is ffmpeg's with picture_structure rewritten, since ffmpeg writes none |
| the committed `.yuv` files are what the ffmpeg here decodes | `ffmpeg_decodes_the_corpus_as_committed` (skips without ffmpeg) | **checked**: identical with ffmpeg 8.1.2 |
| a run past the 64th coefficient (corrupt data) refused with bit 3, the P pictures after the damaged I picture with bit 4, what is shown the model's; the decoder not stopped by it | `mpeg2_dec_refuses_a_run_past_the_block` | **checked**, on two single-bit flips of `ip_64x48` (bits 440 and 443 of the file) after which the model abandons a slice for that reason and no other |
| rate | `mpeg2_dec_cycles_a_macroblock` | **counted**: 894 cycles a macroblock on I/P, 1 004 with B pictures, 913 on the pan, read latency 12, nothing stalled (889, 997 and 908 before the changes of *Timing*; 894, 1 003, 913 before those of *In `gpu2d`'s build*) |
| Main Level in real time | — | **arithmetic, not measured**: 720 x 576 x 25 is 40 500 macroblocks a second, about 40 M cycles at ~1 000 a macroblock, 40 % of 100 MHz — if the SDRAM keeps up with some 500 words a bidirectional macroblock, which this test's memory always does. Through `gpu2d` and its SDRAM model, **measured** in `gpu2d`'s README (*MPEG-2 through the bridge, measured*): 50 to 59 % with nothing else asking, 133 to 157 % beside the panel's display at 100 MHz |
| IDCT conformance | `dct8_common`'s README | **checked** there |

### The deliberate faults

| fault | stream | how it shows |
|---|---|---|
| no mismatch control (F[7][7] never toggled) | `ipb_64x48` | picture 0, sample 33: 29, the model says 28 |
| chroma vectors halved with DIV (toward minus infinity), as luma's are | `pan_64x48` | picture 1, a chroma sample: 96, the model says 104 |
| the bidirectional average rounded down | `ipb_64x48` | picture 1 (a B picture), sample 3: 63, the model says 64 |
| dct_type ignored (field-DCT rows written as frame rows) | `ildct_64x48` | picture 0, sample 64: 74, the model says 64 |
| motion_code +16 taken as -16 (the decoder as it was until 10 December 2026: `mpeg2_vlc`'s five-bit code is 5'b10000 for both) | `pan16_64x48` | a reference read of a word never written: the vector points outside what was decoded |
| a run past the 64th coefficient not refused (`ac_far` never set) | `ip_64x48`, bit 443 flipped | status 0x00, the model says 0x18: the block carries on and the picture is shown |
| the blocks after a damaged one left unsent (the decoder as it was until 10 December 2026) | `ip_64x48`, bit 440 flipped | the decoder stops: 1 515 of the 7 586 bytes taken, nothing shown |

The field-DCT fault passed at first: the stream then was progressive
content encoded with `+ildct`, and ffmpeg chose frame DCT for every
macroblock. The stream is now two fields of a fast pan woven into each
frame, and the fault is caught. *A test that passes against a broken
implementation said nothing until then.*

### What these tests would not catch

- Corrupt data beyond the two flips above: a code no table has, a bad
  DC size, a macroblock outside the picture are refused by the same
  path, but no stream here holds one. Nor would one code more or less
  consumed after a run past the block show: the search for the next
  start code hides it unless that code holds the start code.
- What ffmpeg's encoder never writes: concealment motion vectors, slices
  starting mid-row, macroblock_escape, quantiser_scale_code changes
  within a slice beyond what rate control does, B pictures before the
  first anchor (an open GOP's leading pictures), sequence headers
  repeated mid-stream with new matrices.
- Pictures at Main Level's size: the streams are at most 64x48. Nothing
  counts in fewer bits than 720 x 576 needs (macroblocks across and down
  are seven bits, positions eleven), but a full-size stream has not been
  run.
- Timing on a part (*Timing* is the flow's estimate), and a real
  `sdram_burst`.
- The end of a stream that stops inside a block with fewer than 32 bits
  left (the corpus ends with sequence_end_code): `S_AC`'s consumption
  through `skq` there is read, not run.

### How long the tests take, and why

"The MPEG-2 tests are slow" was measured on 11 and 12 December 2026,
each test alone in one process (`--exact`, `RETICLE_TEST_JOBS=2`,
`nice`, the dev profile), on the shared machine at a load between 10
and 50: **times by hand, never asserted**, and good to a few tens of
per cent at that load.

`tests/ip_mpeg2_dec.rs` runs the decoder alone on the **compiled**
engine (`sim::compiled`), and is not what is slow: every test is under
nine seconds, 37 s in all one after another (`mpeg2_dec_decodes_the_corpus`
8.7 s, `mpeg2_dec_cycles_a_macroblock` 7.0 s, each `fault_*` 0.7 to
4.0 s). Of that, the engine's settle and step are nine tenths
(callgrind); compiling the design is about 1 % a run.

The MPEG-2 tests in `tests/ip_gpu2d.rs` run the whole GPU with JPEG and
MPEG-2 built on the **event-driven** engine — it has two clocks, which
the compiled engine does not take, and its bench checks `x` in written
lanes and in the display's pixels, which a two-state engine cannot —
and they were the slow ones:

| test | before | after |
|---|---|---|
| `mpeg2_streams_decode_through_the_gpu` | 69 s | 44 s |
| `two_decoders_each_at_its_own_layout` | 66 s | 43 s |
| `a_video_plays_with_flip_between_frames` | 48 s | 32 s |
| `a_refused_stream_halts_with_the_decoders_status` | 4.8 s | 3.1 s |
| `scanout_margin_with_the_decoders_running` | 198 s | 124 s |
| `the_video_bench_catches_deliberate_faults` (six of its fourteen runs decode MPEG-2) | 319 s | 200 s |
| these and the two that take under a second, one after another | 707 s | 447 s |

98 % of those runs is the event simulator (callgrind), not the bench:
some 800 process activations a `clk` edge, and a quarter of all
instructions in the allocator, building and freeing `Logic` values
and store lists that live for one assignment. What changed is in
`src/logic.rs` and `src/sim/`, and is the same for every design the
event simulator runs: `Logic`'s constructors and operators write their
inline words directly instead of through temporary vectors
(`concat_all` once instead of a fold, `replicate` linear instead of
quadratic), a whole-signal write is not split, assignments' store
lists are reused, and a `case` stops at its first match unless it is
`unique` (IEEE 1364-2005 9.5). On
`a_refused_stream_halts_with_the_decoders_status` under callgrind,
**counted**: 163.0 G instructions before, 86.7 G after (106.0 G after
the constructors and the whole-signal write alone). Nothing the tests compare changed: every check runs
on the same data, the fourteen video faults are caught with the same
messages, and this package's seven with the ones in *The deliberate
faults*.

**The decoder itself is not the slow part.** 894 to 1 004 cycles a
macroblock (*What is checked*, counted) against the 2 469 that Main
Level at 25 pictures a second allows at 100 MHz: 36 to 41 % of real
time, bound by `idct8`'s 129 cycles a block (*Timing*). That is with
this test's memory, which never stalls. **Through `gpu2d`'s bridge**
it is measured in `gpu2d`'s README (*MPEG-2 through the bridge,
measured*, 12 December 2026): against its SDRAM model alone 1 236 /
1 455 / 1 338 clocks a macroblock on the same three streams (50 to
59 % of real time), from 1 540 / 2 015 / 1 658 before the bridge asked
for a burst's doublewords back to back; beside the panel's display, 133
to 157 % at 100 MHz memory and 96 to 114 % at 166.7 MHz. A
macroblock's rows started as its prediction's rows are written was
tried there: 818 / 876 / 836 cycles here, 0 to 4 % through the bridge,
and not taken.

## Timing

**Placed and routed alone on the XC7A100T-FGG484, speed grade 2, with
10 ns asked of `clk`** — the clock `gpu2d` runs its decoders at — behind
the four-pin harness `fpga/mpeg2_dec_harness.v` (its inputs shifted in
from one pin, its outputs registered and XORed onto another, as
`gpu2d`'s timing harness does; the pins in `fpga/harness_fgg484.xdc`
are placeholders, no board), the parameters `gpu2d` builds it with (the
defaults):

```sh
reticle fpga ip/video/mpeg2_dec/fpga/mpeg2_dec_harness.v \
    ip/memory/sdram_burst/rtl/frame_addr.v ip/video/dct8_common/rtl/bitwin.v \
    ip/video/dct8_common/rtl/coef_iq.v ip/video/dct8_common/rtl/scan8.v \
    ip/video/dct8_common/rtl/idct8.v ip/video/dct8_common/rtl/row_add.v \
    ip/video/dct8_common/rtl/blk_wr.v ip/video/mpeg2_dec/rtl/mpeg2_vlc.v \
    ip/video/mpeg2_dec/rtl/mpeg2_mc.v ip/video/mpeg2_dec/rtl/mpeg2_dec.v \
    --top mpeg2_dec_harness --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints ip/video/mpeg2_dec/fpga/harness_fgg484.xdc \
    --bitstream m.bit --timing-endpoints endpoints.txt --report
```

10 December 2026, a release build of the flow, five to eleven minutes
and at most 1.3 GB of memory a build:

| | as first written (`80089c0a`) | now |
|---|---|---|
| routed estimate, `clk` | 14.00 ns of 10 | **9.28 ns of 10** |
| endpoints later than 10 ns | 634, 468 of them in `mpeg2_mc` | **none** |
| LUT6 (harness included) | 6 975 | 6 739, and 203 `MUXF7`, 36 `MUXF8` |
| flip-flops | 2 404 (2 401 `FDCE`, 3 `FDPE`) | 2 597 (2 465 `FDCE`, 4 `FDPE`, 128 `FDRE`) |
| `CARRY4` | 608 | 608 |
| distributed RAM, `DSP48E1`, block RAM | 86 `RAM32M`, 4 `RAM32X1D`, 26 `RAM64M`; 7; none | the same |
| the bitstream | 478 250 bits set; **every one decodes, 0 unexplained, the arcs exactly the router's** | 484 194 bits set; **every one decodes, 0 unexplained, the arcs exactly the router's** |

Every path that was later than 10 ns, latest first, and what was done:

| path, as first written | latest | the change |
|---|---|---|
| the window's loop: `bitwin`'s `count`, through the shift that formed `peek`, a table, the state's skip (with an adder for a coefficient's sign), the clamp to the window, back into `count` | 14.00 ns | `bitwin` holds its window aligned, so `peek` is a register (`dct8_common`'s README); every state but `S_AC` registers what it consumes and consumes it the clock after, the state machine waiting; `S_AC`, a coefficient a clock, consumes in the clock it reads only a code of at most 8 bits, its skip from a table of 8 bits (`mpeg2_vlc`'s `dct0_fskip`, `dct1_fskip`), and selects it by a state bit of its own; a longer code waits a clock |
| the motion vector: the window, the residual, `(|code| - 1) << r_size`, two additions, the negation, the sum with the predictor, two comparisons and the wrap, into a predictor | 13.91 ns | `S_MVR` registers the residual and a new state, `S_MVA`, forms the vector from registers: the residual ORed in (it has r_size bits), `delta` as `t + 1` or `~t`, the wrap as the sum sign-extended from bit 4 + r_size (7.6.3.1's for f_code 1 to 9; others refused) |
| `mpeg2_mc`'s prediction buffer: a row's interpolation, the bidirectional average and the write in the clock its last word arrives | 12.41 ns | the row is registered and averaged and written the clock after |
| `mpeg2_mc`'s issuer: the command formed through `frame_addr`, its length from `run` and the words left, the next word from the length | 12.24 ns | the command is registered; a row's word count is 8 or 4 and one more for an odd start or a horizontal half sample, counted down; a burst that does not end the row ends at its tile, so the next word is the next tile's first |
| `status`, `lv_level`, `lv_k`, `n`, `st`, `first`, `pic_bad`, `drain`: the window's shift into each state's decisions | 11.96 to 10.93 ns | the aligned window; the run's landing place compared with 63 - n from a register, each way (table run, escape) formed beside the other |
| `my`, `mx` (`S_MBA`'s increment), `dcp0` to `dcp2` (`S_DCD`'s DC) | 10.76 to 10.38 ns | the aligned window alone |

The route of a build of the same design at a tighter 8.5 ns, to see
what is latest now, put these above 8.5: the coefficient's level and
place and the state (`lv_level` 9.28, `st` 9.20, `lv_k` 9.12 ns),
`mpeg2_mc`'s interpolated row (9.09), `coef_iq`'s W x scale (8.98) —
the window's loop is below 8.5. *The estimates move by a few tenths
from one netlist to the next on paths a change did not touch*: the
builds between, of netlists a step apart, gave 10.53, 10.27, 9.99, 10.06
and 10.05 ns, and the margin of 0.72 ns is of the same order as that
variation. Placements under other seeds were not tried.

**What it cost**: a clock for each header element that consumes bits
(`S_MBA`, `S_MBT`, a vector's code and residual, `S_CBP`, an intra
block's DC size and bits), one more a vector component (`S_MVA`), one a
coefficient code longer than 8 bits, and a clock a prediction fetch.
`mpeg2_dec_cycles_a_macroblock` counts **894, 1 003 and 913 cycles a
macroblock** on the I/P, B and panning streams, from 889, 997 and 908:
the 129 cycles a block of `idct8` bind, and the parser has time to
spare. At 100 MHz Main Level needs 40 500 macroblocks a second, 2 469
cycles each (*arithmetic*, as the rate row above).

**In `gpu2d`'s build.** `gpu2d`'s README (*Routed timing*) measured the
JPEG + MPEG-2 GPU at 14.76 ns, its latest path inside this decoder's
motion vector decode, and the GPU's own latest (11.29 ns) in its
decoder bridge, starting at this decoder's combinational read command.
The same build, `gpu2d` as it was at `fd4ed902` with these decoders
(10 December 2026, its README's command, 21 minutes, 3.7 GB): **10.38
ns of 10 on `clk`**, 3.66 of 16.026 on `pix_clk`; **7 endpoints late,
every one in `gpu2d`'s engine** — the blend's multiplier chain into
`s4_px` (10.38 ns) and SCALE's vertical sample into `ya` (10.35) — and
**none in either decoder or in the bridge**. 1 443 728 bits set; every
one decodes, 0 unexplained, the arcs exactly the router's. (21 684 LUT6
in the netlist, harness included, from 21 856.) What is left is
`gpu2d`'s to change, not this package's.

*That last reading did not last.* Once `gpu2d` had its layers and its
own late paths were fixed, the decoder was the only thing late in its
build: `gpu2d`'s README (*Routed timing*, round 3 at `b07f8918`) has
**`status` at 10.15 ns** under the default seed and 11.39 under
`--place-seed 3`, `lv_level` and `st` near 10.4 and 10.1 (*quoted*).

### In `gpu2d`'s build, closed

`gpu2d`'s README's command (*Routed timing*: the seven-pin harness, the
JPEG + MPEG-2 build with `gpu2d_layer.v` and `gpu2d_lay.v` and the
default `LAYERS` = 1, 10 ns asked of `clk`), 10 December 2026, a release
build of the flow, about twenty-five minutes a build; `gpu2d` as it is
at `a275ac1c` throughout, this package before (`a275ac1c`) and after
(`6592b8ab`). Every endpoint's arrival is read from the
`--timing-endpoints` file, which lists them all.

| | before, default seed | before, seed 3 | **after, default seed** | **after, seed 3** |
|---|---|---|---|---|
| routed estimate, `clk` | 10.61 ns of 10 | 10.98 ns | **9.89 ns** | **9.61 ns** |
| its latest path | this decoder's `status` | this decoder's `status` | `jpeg_dec`'s bit window (`u_win.a`) | `jpeg_dec`'s bit window |
| endpoints later than 10 ns | 13, every one this decoder's: `status` (8, 10.61), `lv_level` (5, 10.07) | 38, every one this decoder's: `status` (8, 10.98), `st` (7, 10.85), `lv_level` (12, 10.67), `first`, `mx` (8, 10.06), `lv_k` | **none** | **none** |
| this decoder's latest | 10.61 ns, `status` | 10.98 ns, `status` | **9.39 ns**, its bit window (`u_win.a`); then 8.80 (`u_wr.cmd_addr`, `st`) | **9.04 ns**, `blk_wr`'s command address; then 9.02, its bit window |
| LUT6, flip-flops in the netlist (harness included) | 28 873, 13 719 | | 28 601, 13 925 | |
| `RAM64M`, `CARRY4` | 76, 2 307 | | 70, 2 292 | |
| the bitstream: bits decoded, unexplained | 2 035 468, **0** | 1 918 814, **0** | 1 994 708, **0** | 1 928 306, **0** |
| the arcs those bits select | **exactly the router's** | **exactly the router's** | **exactly the router's** | **exactly the router's** |

Every path of this decoder's that was late, or became the latest as
each was fixed (two diagnostic builds between, with 9 ns asked so that
the list reaches below 10), and what was done:

| path | latest | the change |
|---|---|---|
| `S_MBA`: the window, B.1's table, the increment's sum with `incr` and its comparison with `mbw`, into the enable all eight `status` bits shared | 10.61 ns | the increment registered (`mba_q`); a new state, `S_MBB`, places it in the cycle `S_MBA` waits for its code to be consumed (a state with bits 5 and 4 set runs in that cycle). A refusal's bit is set a cycle after the state that finds it, through a register of its own (`sset`) |
| `lv_level`: the window shifted by the B.14 / B.15 code's length for the sign, the level negated after it | 10.07 ns | `mpeg2_vlc` gives each row's sign bit (the bit after the code: it takes the window's seventeenth bit) and the negated level, so the signed level is a choice between table outputs. The columns were added to the transcription by a script, from each row's length and level |
| `st` (and `pic_bad`, `status`): `S_AC`'s comparison of the run with what is left in the block | 10.08 ns (9 asked) | the comparison goes into a register (`ac_far`); the block ends the cycle after, consuming nothing more, the level having gone to `coef_iq` at a wrapped place in a picture that is abandoned |
| `lv_level`, `dcp0` to `dcp2`: `S_DCD`'s dcsz bits, their comparison with half the range, two corrections and the predictor's sum | 10.06 ns (9 asked) | `S_DCD` registers the bits and their first; a new state, `S_DCE`, in `S_DCD`'s waiting cycle, adds `(bits \| ~mask) + 1` or the bits to the predictor, the 1 as the carry in. A size of 0 takes the predictor in `S_DCD` |
| `mpeg2_mc`'s `outrow`: the port's data, the shift by x0's parity and three adders, in the cycle a row's last word arrives | 9.79 ns (9 asked); 10.20 ns once from the bridge's `r_lane` | the row registered as it comes (`x_row`), interpolated the cycle after, written the cycle after that. `gpu2d`'s README proposed moving the bridge's `rd_data` a clock instead; not needed: in the final builds `x_row` is at most 7.27 ns and `outrow` 7.04 |
| `status[7:5]`: three flip-flops held at 0, placed apart, at the end of the soft reset's net from `gpu2d_dec` (`rst_n & dec_run`) | 9.85 ns (9 asked) | constant wires |
| `coef_iq`'s `a_wq`: `lv_k` through `scan8`, the matrix and W x scale in one clock | 10.09 ns (`175c4c9d`, default seed) | `dct8_common` unchanged: the decoder keeps its own copy of the two matrices (`wq`, 6 `RAM64M`; `coef_iq`'s own, 12, is then never read and goes), looks the weight up from `lv_k` and registers it with the level, and gives `coef_iq` the weight (`i_wovr`). `S_BEND`'s three cycles of drain still cover it: two fails the corpus |

Between, at `175c4c9d` (all but the last row): 11.21 ns under the
default seed — `gpu2d`'s layer (`l_sub0`, 11.21) and `a_wq` (10.09)
late — and 9.40 ns under seed 3, none late; both bitstreams decoded
whole (1 998 976 and 1 926 536 bits, 0 unexplained, the arcs exactly
the router's). The layer's path is `gpu2d`'s and was not late in the
final builds; it is another example of what one placement can do.

**What it cost: a tenth of a per cent.** `mpeg2_dec_cycles_a_macroblock`
counts the last picture offered at cycle 85 904, 120 568 and 87 740 on
the I/P, B and panning streams, from 85 832, 120 405 and 87 671 —
894, 1 004 and 913 cycles a macroblock from 894, 1 003 and 913, or
10 738, 12 057 and 10 968 cycles a picture (8, 10 and 8 pictures, the
start of the stream included) from 10 729, 12 041 and 10 959. All of it
is `mpeg2_mc`'s extra cycle a prediction (two for a bidirectional
macroblock): the counts were the old ones at every commit before that
one (`0bb4866d` counted) and did not move after it (`6592b8ab`).
`S_MBB` and `S_DCE` run in cycles that were idle, and the weight's
stage fits in the drain that was there.

The decoder placed alone (the table at the head of *Timing*, and
*Resources*) has not been built again since these changes: those
figures are of the netlist before them.

**Found on the way, and fixed**: a block refused as corrupt sent the
parser to `S_ERR` with the macroblock's later coded blocks unsent, and
the reconstruction waited for them for ever (*What it refuses*; the
test and the fault are in *What is checked*).

What the figures are: the flow's delay model, fitted to Vivado's timer,
not a measurement on a part.

## Resources

`reticle fpga <frame_addr.v, dct8_common's six files, mpeg2_vlc.v,
mpeg2_mc.v, mpeg2_dec.v> --top mpeg2_dec --device xc7a100t-fgg484
--speed-grade 2 --report`, on the mapped netlist (10 December 2026,
release build), after the changes of *Timing*, which has the routed
figures. (Before them, the same day: the figures this table gave, 6 999
LUT6, 2 169 flip-flops, 668 `CARRY4`, depth 12.)

| | `mpeg2_dec` | of the XC7A100T (DS180, *quoted*) | `h264_dec` (its README) |
|---|---|---|---|
| LUT6 | **6 813** (11 %), and 176 `MUXF7`, 33 `MUXF8` | 63 400 | ~51 000 (53 563 with B slices) |
| flip-flops | 2 361 (2 229 `FDCE`, 4 `FDPE`, and 128 `FDRE`: `mpeg2_mc`'s row held for its write) | 126 800 | 17 413 |
| `CARRY4` | 608 | | 3 645 |
| distributed RAM | 86 `RAM32M`, 4 `RAM32X1D`, 26 `RAM64M` (the prediction buffer, the matrices, the transform's banks) | | |
| block RAM | none | 135 `RAMB36` | 34 `RAMB36E1`, 8 `RAMB18E1` |
| `DSP48E1` | 7 | 240 | 21 |
| mapped logic depth | 11 | | 10 |

**About a seventh of the H.264 decoder.** Both new decoders together
(10 351 LUT6, sharing nothing on a part since each instantiates its own
`dct8_common` pieces) are a fifth of it.

## Not done

- **Field pictures, field prediction (16x8 in frame pictures' field
  mode, field-based) and dual prime.** The motion compensation fetches
  rows of one field by stepping two lines, which `mpeg2_mc` would do with
  a field select and a doubled stride; the vectors need the r = 1
  predictors and Table 7-9's field rows; dual prime its own arithmetic.
- 4:2:2 (High and 4:2:2 profiles): chroma blocks 6 and 7, the extended
  coded block pattern, the chroma matrices.
- Error concealment and resynchronisation inside a picture: a damaged
  picture is abandoned whole.
- A full-size stream, and timing on a part.
