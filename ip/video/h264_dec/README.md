# `h264_dec`

The H.264 decoder joined: an Annex B byte stream in, decoded pictures in
SDRAM through two `sdram_burst` client ports, and the order to show them
in.

| module | what it is |
|---|---|
| `h264_dec` | the package's `top`: `h264_parse`, `h264_mvpred`, `h264_dpb`, `h264_recon` and `h264_inter` wired as [`docs/h264-decoder.md`](../../../docs/h264-decoder.md) lays the contract out |
| `h264_dpb` | the decoded picture buffer manager: picture order count (8.2.1), reference list construction and modification for P and B slices (8.2.4), the scale factors B slices' implicit weights are made of (8.4.2.3.1), reference marking (8.2.5), which frame slot each picture is written to and each ref_idx names, and output order (C.4.5.3) |

Written from ITU-T Recommendation H.264, edition V16 (06/2026); clause
numbers are that edition's. No other decoder's source was read. ffmpeg is
run as a black box, to decode streams for comparison.

**Nothing here has been on a board.** What is proved is what
`tests/ip_h264_dec.rs` and `tests/ip_h264_dpb.rs` check in simulation, and
what the FPGA flow reports; *What is checked* says which is which.

*Builds without some tools* (10 December 2026) has six parameters
that leave CABAC, B slices, the 8x8 transform, explicit weights,
scaling matrices and pic_order_cnt_type 1 out, one that keeps fewer
picture parameter set ids, the Constrained Baseline build that is all
of them, and the libx264 options that make streams for it.

It decodes what its stages decode: CAVLC or CABAC I and P slices of 8-bit
4:2:0 frame pictures, with the 4x4 or the 8x8 transform, explicit
weighted prediction and scaling matrices; and **B slices**, bi-predicted
with the default, implicit or explicit weights: CAVLC ones with spatial
direct prediction since 3 December 2026, and since 4 December CABAC ones
and temporal direct prediction. *Not done* is at the end. (This
package was written when the stages decoded CAVLC and the 4x4 transform
only; CABAC in `h264_parse` and the 8x8 tools in `h264_recon` landed
beside it, then weighted prediction in `h264_inter` and scaling matrices
in `h264_parse` and `h264_recon` on 2 December 2026, and the sections
below say where a statement dates from before them.)

## `h264_dpb`

`docs/h264-decoder.md`, "The decoded picture buffer", is its interface:
ports, what it does at each token, and what B slices will need of it. In
short, it sits in the token stream last before the fork to `h264_recon`
and `h264_inter`, passes every token unchanged, and

- holds a picture's `SLICE_FIRST` until it has found the picture a frame
  slot that is not a reference, not waiting for output and not with the
  display;
- builds each P slice's list 0 from the `SLICE_REF`, `RPLM` tokens as
  they pass, and has it on `map_frames` by the slice's `SLICE_QP`;
- builds a B slice's two lists the same way (3 December 2026) — list 1
  on `map1_frames`, RefPicList1[0] on `col_frame` for direct prediction
  — and a table of DistScaleFactor for the pairs of entries the slice
  may name, which `map_valid` waits for;
- gives `h264_recon` each motion vector with the *frame slot* its
  reference index names, so that boundary strengths compare pictures;
- after `PIC_END`, takes nothing more until `h264_recon` says the picture
  is all in memory, then does the marking and hands pictures to the
  display in output order.

**How it is built.** Sixteen slots: two 16-bit vectors say which are
short-term and long-term references, two more which wait for output and
which the display has; FrameNum, LongTermFrameIdx and PicOrderCnt of each
are distributed RAM. Everything that searches — the next entry of the
initial list, the picture an `RPLM` or an `MMCO` names, the sliding
window's oldest picture, the smallest order count to output — is one scan
of the sixteen slots, a slot a cycle, with one FrameNumWrap subtractor
and one comparator shared by all of them. The list is seventeen 5-bit
registers (`{names a picture, slot}`), the seventeenth being the entry
8.2.4.3 makes the list temporarily longer by.

**What it costs in cycles**, all between tokens, none per macroblock:
a P slice's initial list is 17 cycles an entry (at most 16 entries), a
list modification about 20 plus one per entry behind it, marking 17 a
memory_management_control_operation, a picture output 18. At 720p that
is a few hundred cycles a picture against 3 600 macroblocks of some 900
each. A B slice adds a 16-cycle count of the references either side of
it, its second list at 17 cycles an entry, and about 30 cycles for each
scale factor: one for each entry of list 0 (against refIdxL1 0), or with
weighted_bipred_idc 2 one for each pair — 7 700 cycles for sixteen
entries in each list, which is eight macroblocks' worth and no stream of
the corpus comes near (the most is six pairs).

**The frame slots.** `NSLOT` of them, at most 16 (the frame index is four
bits in `h264_recon` and `h264_inter`), and no more than the memory holds:
`frame_addr`'s README gives 23 frames of 1280x720, and the same
arithmetic gives 22 of 720x1280 (40 x 6 + 2 x 20 x 3 = 360 rows a frame
in each bank, of 8 192). The buffer of C.4.5.3 is min(MaxDpbFrames,
`NSLOT` − 2) frames. At Level 3.1, 720p, MaxDpbFrames is 18 000 / 3 600
= 5.

## `h264_dec`

```text
bytes ─► h264_parse ─► h264_mvpred ─► h264_dpb ─┬─► h264_recon ─► port 0 (writes)
                                                │        ▲ prediction
                                                └─► h264_inter ◄─ port 1 (reads)
```

| port | |
|---|---|
| `in_byte`, `in_valid`, `in_last`, `in_ready` | the Annex B byte stream; `in_last` with the final byte |
| `cmd_*`, `wr_*`, `rd_*` | two `sdram_burst` client ports, packed as the controller packs them (port *p* is bits `[p*W +: W]`): port 0 is `h264_recon`'s and only writes, port 1 `h264_inter`'s and only reads |
| `disp_valid`, `disp_ready`, `disp_frame[3:0]`, `disp_poc[31:0]` | the next picture to show |
| `rel_valid`, `rel_frame[3:0]` | the display gives a slot back |
| `status[7:0]` | `h264_dpb`'s, sticky; `[5]` a slice refused for a tool this build left out (*Builds without some tools*) |
| `pic_w_mbs[11:0]`, `pic_h_mbs[11:0]`, `pic_crop[23:0]` | the active picture's size in macroblocks and its cropping (`{left, right, top, bottom}`, six bits each, in crop units), latched from the parser's `SPS_DIMS` and `SPS_CROP` tokens, which it sends when a slice activates the SPS; zero until then (10 December 2026, for `h264_accel`). The end-to-end tests compare them with the tokens at every picture displayed |

| parameter | |
|---|---|
| `MAX_W_MBS` | the widest picture in macroblocks, for the stages' line buffers (80) |
| `TW`, `TH` | `frame_addr`'s luma tiles across and down — the picture's size in 32-sample tiles, rounded up — handed to **both** of its users, `h264_recon` and `h264_inter`. 40 and 23 for 1280x720 (the default); **23 and 40 for 720x1280** |
| `NSLOT` | frame slots, 3 to 16 |
| `REORDER` | what the VUI's max_num_reorder_frames would say; 16 is "not known" |
| `EOS_WAIT` | quiet cycles after the byte marked `in_last` before the pictures still waiting are output |
| `EN_CABAC`, `EN_B`, `EN_8X8`, `EN_WP`, `EN_SCALING`, `EN_POC1` | the tools a build may leave out, each 1 by default: *Builds without some tools* |
| `PPS_IDS` | picture parameter set ids the parser keeps, a power of two, 256 by default: *Builds without some tools* |

### For a display

**`disp_valid` means: the picture in slot `disp_frame` is completely
written to SDRAM, and it is the next one to show.** Both halves hold by
construction — a picture is only entered into the buffer after
`h264_recon`'s `pic_done`, which follows the last beat of its last burst
— and the end-to-end test reads every sample of the frame out of the
memory model in the very cycle `disp_valid` is taken, so a frame offered
early would fail it (and did: the fault that starts the next picture
before `pic_done` is caught at "never written").

The display takes the frame with `disp_ready`, reads it through its own
`sdram_burst` port with `frame_addr` at the same `TW` and `TH`, and from
that cycle owns the slot: the decoder will not write there until the
display returns it on `rel_valid` / `rel_frame`. The usual pattern is to
return the previous frame once the flip to the new one has happened. A
display that holds `disp_ready` low stalls the decoder between pictures,
which is how it paces a stream that arrives faster than it is shown. A
display that never returns slots stops the decoder when they run out.
With Constrained Baseline as libx264 writes it (pic_order_cnt_type 2, or
no reordering) each picture is offered as soon as it is written, in
decoding order.

Nothing orders port 0 against port 1 in the controller. What keeps a
reference read behind the write it needs is that `h264_dpb` lets no token
of the next picture through until the current one's `pic_done`.

### Picture height

Asked of every stage for 720x1280 (45 x 80 macroblocks), read from the
source, and then run:

| where | what counts rows | limit |
|---|---|---|
| `h264_parse` | FrameHeightInMbs and the macroblock row, 12 bits; the macroblock address, 16 | 4 095 rows; its line buffer is by width (`MAX_W_MBS` 128) |
| `h264_mvpred` | the macroblock row, 12 bits | line buffer by width (80) |
| `h264_recon` | `mb_y` and the height, 7 bits; CurrMbAddr and first_mb_in_slice, 13; a row record's sample row, 11 | 127 rows, 8 191 macroblocks, 2 047 lines; line buffers by width (80) |
| `h264_inter` | the height, 7 bits; sample rows, 11; the cache tag's row, `y[10:5]` | 127 rows, 2 047 lines |
| `h264_dpb` | PicSizeInMbs for MaxDpbFrames, 16 bits | none on height |
| `frame_addr` | `y` 11 bits, the row 13 | 2 047 lines; 22 frames at `TW` 23, `TH` 40, of which this uses at most 16 |

So nothing limits the height below 2 032 lines. **What was wrong was the
layout**: `h264_recon`'s `frame_addr` was instantiated at its defaults
with no way to change them, and so was `h264_inter`'s once the stub was
replaced, so a 720x1280 picture would have been addressed as if it were
1280x720 — rows past 736 running into the chroma planes and the next
frame's. Both now take `TW` and `TH`, and `h264_dec` hands the same pair
to both.

## What is checked

"Matches ffmpeg" below means the md5 of each cropped I420 frame, read out
of the memory model in the order the decoder displays them, equals the
md5 of the frame ffmpeg's decoder wrote (`testdata/ip/h264/*.md5`, which
`tools/h264_model.py` is held to as well).

| claim | test | checked or quoted |
|---|---|---|
| Annex B bytes in, every sample of every picture out, in output order | `dec_decodes_streams_end_to_end`: 5 streams, 44 pictures, in the gate. `dec_decodes_every_baseline_stream` (ignored: six minutes): **all 29 streams of the corpus inside the scope, 183 pictures, every frame matches ffmpeg** | **checked** |
| the same with the input, both memory ports and the display stalling three cycles in ten, a slower memory, and `REORDER` 2 and 16 | `dec_keeps_output_order_with_*` | **checked** |
| `REORDER` is used, and order is compared and not only content | `dec_shows_pictures_out_of_order_when_told_there_is_no_reordering`: `craft_reorder` with `REORDER` 0 must fail | **checked** |
| the comparison fails when the design is wrong | fourteen `fault_*` tests, below | **checked** |
| lists, slots, order counts, output order, token pass-through, against a model in the Recommendation's shape | `dpb_matches_the_model_on_random_sequences`: 1 600 pictures, 2 939 list modifications (548 naming a long-term picture), 159 pictures output ahead of one decoded earlier | **checked**, against a model by the same hand |
| no_output_of_prior_pics_flag | `dpb_drops_what_an_idr_says_not_to_output`: 53 pictures dropped | **checked** against that model only: no stream sets the flag, so ffmpeg has not been asked |
| a B slice's two lists, RefPicList1[0], the scale factors and the implicit weights they stand for | `dpb_builds_b_lists_as_the_model_does`: the seven streams of the corpus with B slices (30 B slices, lists of up to two entries in list 1 and three in list 0, four `RPLM`s of list 1, implicit w1 of 16, 21, 32, 38, 42, 48, 53), tokens and lists both from `tools/h264_model.py dump` run by the test | **checked** against the software model, which is held to ffmpeg's pictures. The exchange of list 1's first two entries is in one slice, `craft_b_direct`'s last; until that stream was added the test asserted that no stream had it |
| DistScaleFactor over distances the corpus lacks, and that exchange | `dpb_scale_factors_and_the_exchange_match_the_formulas`: 300 B pictures at random order counts before, between and after two references up to 800 apart; 245 exchanges, 107 distinct implicit weights from −64 to 128 | **checked** against 8-197, 8-201, 8-202 and 8.2.4.2.3 written out in the test, by the same hand. Eight one-line faults were tried on the two tests (list 1 started from the wrong side, list 1's `RPLM`s continuing list 0's, RefPicList1[0] taken from list 0, the exchange left out, tx without \|td / 2\|, a division step short, the clip one off): each fails one of them, and "tx without \|td / 2\|" passes the corpus's streams, whose pictures are at most six apart |
| handshakes are functions of registers | `dpb_handshakes_are_functions_of_registers` | **checked** on the timing graph |
| CABAC and the 8x8 transform through the whole decoder | `dec_decodes_cabac_and_the_8x8_transform`: `cabac_i_qp1`, `high8_cabac_64x48`, `i8_cavlc_128x96`, `high8_cip_48x32`, in the gate | **checked**, every frame against ffmpeg's, `status` 0. By hand once, on 2 December 2026 (`dec_tries_the_streams_named`): all thirteen streams tried with CABAC or the 8x8 transform and no weighted prediction matched — those four, `craft_cabac_pcm`, `i8_48x32_modes`, `i8_cabac_128x96`, `high8_cip_64x48`, `high8_p_64x48`, `high8_qp1_48x32`, `high8_qp51_48x32`, `high8_slices_64x48`, `high8_aq_64x48` — and `cabac_wide_272x32`, which raises `status[7]` and matches all the same |
| explicit weighted prediction in P slices | `dec_applies_explicit_weighted_prediction`: `weightp_64x48` and `cabac_p_64x48`, in the gate. `dec_decodes_every_weighted_stream` (ignored: minutes), run on 2 December 2026: **all eight streams of the corpus whose P slices carry weights, 40 pictures, every frame matches ffmpeg, `status` 0** — those two, `cabac_aq_64x48`, `cabac_idc1_64x48`, `cabac_idc2_64x48`, `cabac_slices_64x48`, `high_cavlc_64x48`, `high_p8x8_64x48`. `fault_weights_not_applied` and `fault_weight_by_picture_not_by_ref_idx` | **checked**, for the weights libx264 wrote, 73 of them: luma logWD 0 and 3 to 6, chroma logWD 0 and 5 to 7, weights 1 to 117, offsets −128 to 13, a picture named twice in list 0. Not a negative weight, nor logWD 1 or 2: those are only in `tests/ip_h264_inter.rs`, against a model by the same hand. *Until then this row was "weighted prediction is flagged": `dec_flags_weighted_prediction_it_does_not_apply` asserted that `cabac_p_64x48` gave `status[7]`, and the same eight streams all raised it and all differed from ffmpeg from their first or second P picture on* |
| scaling matrices | `dec_applies_scaling_matrices`: `cqm_p_64x48` (x264's `cqm=jvt`, the default lists in the PPS, with weighted prediction) and `craft_scl` (lists in the SPS, in the PPS and in both, every fall-back of Table 7-2, lists that end early, then a period with none), 16 pictures, in the gate; three `fault_*` tests. By hand the same day (`dec_tries_the_streams_named`): `i8_cqm_128x96`, both frames | **checked**, every frame against ffmpeg's, `status` 0, for weights from 6 to 48 under parameter set ids 0 |
| B slices: both lists, spatial direct prediction, implicit weighted bi-prediction, two-list boundary strengths, output order | `dec_decodes_b_slices`: `b_cavlc_64x48` and `b_cavlc_skip_64x48`, 16 pictures, 8 of them B, in the gate; `dec_decodes_b_slices_under_back_pressure`: the same with every port stalling three cycles in ten and `REORDER` 2; six `fault_*` tests | **checked**, every frame against ffmpeg's in ffmpeg's order, `status` 0, for what libx264 wrote: weighted_bipred_idc 2 with w1 of 21 to 53, lists of one to three entries, B_Skip, B_Direct_16x16, direct sub-macroblocks, list modification. Not explicit B weights, the plain mean, two entries in list 1 or sub-macroblocks below 8x8: those are checked against the software model stage by stage (`tests/ip_h264_inter.rs`, `tests/ip_h264_dpb.rs`) and not end to end |
| a reference B picture as the co-located picture, the list exchange, one picture through both lists across an edge | `dec_decodes_b_direct_from_a_b_picture_and_crossed_lists`: `craft_b_direct`, 5 pictures, with the plain mean of two predictions; three `fault_*` tests | **checked**, every frame against ffmpeg's, `status` 0 |
| temporal direct prediction | `dec_decodes_temporal_direct`: `craft_b_syntax` (7 pictures: two temporal-direct B pictures beside two spatial ones, sub_mb_types 4 to 12, explicit B weights, two entries in list 1), `craft_b_temporal` (5: a co-located picture predicted from list 1 alone), `b_temporal_cavlc_64x48` (8) and `b_temporal_pyr_64x48` (10), in the gate; five `fault_temporal_*` tests | **checked**, every frame against ffmpeg's, `status` 0. *Until 4 December 2026 this row was "temporal direct prediction is flagged, not hidden": `dec_flags_temporal_direct_it_does_not_decode` asserted that `craft_b_syntax` differed from ffmpeg at frame 2 with `status` 0x80; the test was rewritten to assert that it decodes* |
| B slices with CABAC | `dec_decodes_cabac_b_slices`: `craft_cabac_b` and `b_pyramid_64x48` in the gate; `dec_decodes_every_cabac_b_stream` (ignored: ten minutes here), run on 4 December 2026: **all seven streams of the corpus with CABAC B slices, 53 pictures, every frame matches ffmpeg, `status` 0** — those two, `b_spatial_64x48` (the plain mean), `b_temporal_64x48`, `high_8x8_64x48`, `high_cqm_64x48` (scaling matrices), `high_mix_128x96`. `high_cqm_64x48` is the stream `dec_reports_a_stream_it_cannot_decode` stopped at its first B slice until 2 December, and the parser refused until 4 December | **checked**, every frame against ffmpeg's, `status` 0 |
| a stream outside the scope is refused | `dec_reports_a_stream_it_cannot_decode`: scaling lists in an SPS of id 5 (`craft_scl_far`), which is past the ids lists are kept for, give `status[0]` and no frame | **checked** for that stream. The test asserted this of `high_cqm_64x48` until scaling matrices were decoded (2 December 2026), and of a CABAC stream before that. `high_cqm_64x48` itself now shows its I and two P pictures and stops at its first B slice with `status` 0x07, three of six frames out (by hand) |
| 80 macroblock rows, and 45 macroblock columns, in the 720x1280 frame layout | `dec_decodes_the_full_height_and_the_full_width`: `tall_32x1280` (2 x 80 macroblocks, I and P) and `wide_720x32` (45 x 2, I and two P) with `TW` 23 and `TH` 40, in the gate; `fault_tall_picture_in_the_landscape_layout`: the tall one fails in the default layout | **checked**, every frame against ffmpeg's |
| 720x1280 whole | `dec_decodes_720x1280` (ignored; the stream is made by `tools/h264_streams.sh --hd`) | see *Full-size pictures* |
| a reference read never overtakes its write in the real controller | — | **argued** from `sdram_burst`'s header, not measured: the memory in these tests is a model of the port |
| Table A-1's MaxDpbMbs | — | **quoted** |

### The deliberate faults

Each is one edit to one source file, applied by the test before it
elaborates, and each must make a stream fail:

| fault | stream | how it shows |
|---|---|---|
| the MMCOs ignored | `craft_mmco_poc0` | frame 5 differs |
| the sliding window never drops a picture | `craft_mmco_poc0` | frame 6 differs |
| list modification left out | `craft_mmco_poc0` | frame 5 differs |
| the initial list starts with its long-term pictures | `craft_mmco_poc0` | frame 4 differs |
| FrameNumWrap taken as FrameNum | `craft_mmco_poc0` | frame 18 differs: the first picture after frame_num wraps |
| a picture written over a short-term reference | `craft_mmco_poc0` | the decoder stops with `status[2]` after 3 frames |
| ref_idx 0 and 1 given each other's slots | `p_32x32_dump` | frame 2 differs |
| the next picture started before this one is in memory | `p_32x32_dump` | frame 0: a sample "never written" |
| boundary strengths from ref_idx, not the picture | `craft_dup_list` | frame 1 differs |
| `SCL` tokens ignored by `h264_recon` (the decoder as it was) | `cqm_p_64x48` | frame 0 differs |
| a PPS's absent scaling list read from a default list where the SPS has one (rule B as rule A) | `craft_scl` | frame 3 differs: the first picture under both sets' lists |
| a picture's weights kept for a picture that sends none | `craft_scl` | frame 9 differs: the first flat picture |
| `PWT` tokens ignored (the decoder as it was) | `weightp_64x48` | frame 1 differs: the first P picture |
| one weight for both names of a picture in list 0 | `cabac_p_64x48` | frame 2 differs |
| list 1 built in list 0's order | `b_cavlc_64x48` | frame 1 differs: the first B picture in output order |
| a block with two vectors predicted from one | `b_cavlc_64x48` | frame 1 differs |
| implicit weights taken as the mean | `b_cavlc_64x48` | frame 1 differs |
| colZeroFlag ignored | `b_cavlc_skip_64x48` | frame 4 differs |
| boundary strengths from list 0 alone | `b_cavlc_64x48` | frame 1 differs |
| list 0's prediction kept a sample out of place for list 1's | `b_cavlc_64x48` | frame 1 differs |
| colZeroFlag from the co-located block's list 0 alone | `craft_b_direct` | frame 1 differs |
| list 1's first two entries not exchanged | `craft_b_direct` | frame 4 differs |
| boundary strengths list for list only, not across lists | `craft_b_direct` | frame 4 differs |
| MapColToList0 taken as 0 | `b_temporal_cavlc_64x48` | frame 4 differs |
| temporal direct's mvL1 left zero | `b_temporal_cavlc_64x48` | frame 1 differs |
| the scaled vector without its rounding term | `b_temporal_cavlc_64x48` | frame 1 differs |
| the co-located block's motion from list 0 alone | `craft_b_temporal` | frame 1 differs (`b_temporal_pyr_64x48` and `b_pyramid_64x48` both still matched with it in) |
| one picture's co-located vectors kept, not two | `b_temporal_pyr_64x48` | frame 1 differs, `status` 0x80 |

Eleven more were tried on `tests/ip_h264_dpb.rs` once, by hand, and each
failed it: operation 4's bound off by one, picNumL0NoWrap not wrapped,
the largest order count bumped instead of the smallest, operation 3
keeping the old holder of its index, the display's slot reused,
PicOrderCntMsb never moving, FrameNumOffset never moving, the closing-up
of 8.2.4.3 left out, operation 1 ignored, an IDR picture's
long_term_reference_flag ignored, no_output_of_prior_pics_flag ignored.

### What these tests would not catch

- A marking mistake that no later picture predicts from and that does not
  change the output order. The random test sees every list, so a wrong
  marking shows at the next P slice; a mistake only visible in *when* a
  slot is freed would not show at all unless slots ran out.
- Anything about *when* a picture is output, beyond its order: C.4.5.3's
  timing is not compared with another decoder's.
- `tests/ip_h264_dpb.rs`'s model is by the same hand as the hardware. It
  **was wrong three times while it was written**, each time about what a
  legal stream is and not about the hardware: an operation 5's picture
  put in the old output period, a full buffer of long-term pictures left
  to a sliding window that cannot empty it, and an operation 4 that
  removed the long-term index operation 6 had just given the current
  picture. The crafted streams against ffmpeg are the independent check.
- The real controller. The memory model answers as the port's contract
  says and checks the port's rules; it has no refresh, no arbitration and
  no calibration.

## What joining the stages exposed

1. **`h264_inter` asked for its reference map at `SLICE_HDR`, which
   deadlocks.** The list is built from tokens that follow the header
   (`SLICE_POC`, `SLICE_REF`, `RPLM`), and `h264_inter` took none of them
   until it had the map. Its tests supplied the map from outside, so it
   never showed. It now waits at `SLICE_QP`, the first token after
   everything a list depends on.
2. **`frame_addr` was at its defaults in `h264_recon` with no parameter to
   change them** — found by the question about 720x1280, not by a test.
   Any picture not laid out as 40 x 23 tiles would have been written over
   its own chroma. `TW` and `TH` now reach both instances.
3. **`h264_recon` is not eligible for the compiled simulator**, so the
   joined decoder runs on the event-driven one: about 7 000 cycles a
   second here, which is why the full-size runs are an hour and ignored.
   Not a fault of the design; it is why the gate's end-to-end test is
   five small streams.
4. **A picture offered to the display is the first place cropping
   matters**, and nothing in the RTL crops: the frame in SDRAM is the
   whole coded picture, and `SPS_CROP` is the display's to apply. The
   test applies it from the parser's token.
5. **Streams outside the scope are not all refused.** *As first written:*
   CABAC and B slices were refused (`ERROR`), but a CAVLC stream using the
   8x8 transform was decoded *wrongly*, with nothing said:
   `i8_cavlc_128x96` came out with frames that differed and `status` 0.
   *Since:* `h264_recon` has the 8x8 transform and Intra_8x8 and
   `h264_parse` has CABAC, and those streams now decode (the table above).
   What was still decoded wrongly then was **weighted prediction**:
   `h264_inter` ignored `PWT`, and `h264_dpb` raised `status[7]` at a P
   slice whose `SLICE_HDR[13]` is set, which was the only warning. libx264
   uses it by default in Main and High profile, so most streams made
   without `weightp=0` were in this class. *Since 2 December 2026*
   `h264_inter` applies the weights, the flag is gone, and the eight such
   streams of the corpus match ffmpeg.
6. **A stream that is refused never ends.** After an `ERROR` the picture
   has no `PIC_END`, `h264_recon` never raises `pic_done`, and pictures
   already decoded stay undisplayed (`b_cavlc_64x48`: 4 of 8 frames out,
   `status` 0x07). Both READMEs said so of their own stage; joined, it
   means one bad slice stops the decoder until reset.

No fault was found in `h264_parse`, `h264_mvpred` or `h264_recon`'s
arithmetic: the first joined run of an I stream and of a P stream both
matched ffmpeg.

## Measured

**Cycles a macroblock**, whole decoder, memory answering in 12 cycles and
never refusing, from `dec_decodes_every_baseline_stream`. These pictures
are 4 to 30 macroblocks, so each carries a large fixed cost — the
4 096-cycle wait at the end of the stream and `h264_inter`'s 3 072-cycle
cache flush per picture are spread over a handful of macroblocks — and
the numbers say little about 720p:

| stream | macroblocks | cycles / macroblock |
|---|---|---|
| `p_80x48_pan` (6 pictures of 15) | 90 | 873 |
| `p_64x48_ref4` (10 of 12) | 120 | 989 |
| `p_64x48_parts` (6 of 12) | 72 | 1 107 |
| `craft_mmco_poc0` (22 of 4) | 88 | 1 557 |
| `intra_48x32_qp1` (2 of 6, QP 1) | 12 | 2 549 |

The budget at 720p30 and 100 MHz is 925. See *Full-size pictures* for a
measurement that means something.

## Not done

- ~~**B slices**, as a decoder: `h264_dpb`'s part is built (3 December
  2026: both lists, the co-located picture's slot, the scale factors),
  and `status[7]` still says a B slice passed, because the stages behind
  do not decode one yet.~~ **Stale — the stages behind decode one now**,
  and this bullet was left under *Not done* after they caught up. By 4
  December 2026 every B slice of the scope decodes bit-exact to ffmpeg
  with `status` 0 — CAVLC and CABAC, spatial and temporal direct,
  default, implicit and explicit weights — as the *B slices* rows of
  *What is checked* record and `dec_decodes_b_slices`,
  `dec_decodes_temporal_direct`, `dec_decodes_cabac_b_slices` and
  `dec_decodes_b_direct_from_a_b_picture_and_crossed_lists` assert.
  `status[7]` now means a `col_miss` or direct_8x8_inference_flag 0, not
  "a B slice passed" (`rtl/h264_dpb.v`'s `status` legend). *Verified 10
  December 2026: those five tests pass and `tests/h264_model.rs` matches
  ffmpeg on all 71 streams.* *Until 3 December this item read "list 1,
  the POC-ordered initial lists, the co-located picture".* Of
  `h264_dpb`'s part, **the exchange of list 1's first two entries**
  (8.2.4.2.3) had met no stream when this was written; `craft_b_direct`
  has it now, the model matches ffmpeg on it and
  `fault_list_1_not_exchanged` fails. And a B slice's reference lists are
  by order count, so a **pic_order_cnt_type 1** (below) B stream whose
  output order is not its decoding order would get wrong lists and wrong
  pictures, not only a wrong order — no stream of the corpus is such.
- ~~**pic_order_cnt_type 1.**~~ **Stale: its order count is built since
  10 December 2026** (`h264_dpb`, `S_P1_*`; `craft_poc1_reorder` is shown
  in ffmpeg's order), and a build may leave it out (`EN_POC1`, *Builds
  without some tools*). What this bullet said: Its expected deltas are SPS syntax the parser
  skips, so `h264_dpb` cannot compute the order count: `status[5]`, and
  the pictures are output in decoding order. A P slice's lists do not use
  the order count, so the *pictures* are right — `craft_mmco_poc1` matches
  ffmpeg frame for frame — but a type 1 stream whose output order is not
  its decoding order would be shown in the wrong order.
- **The VUI**: max_num_reorder_frames and max_dec_frame_buffering are not
  parsed, so `REORDER` is a parameter. Left at 16, pictures of a stream
  with pic_order_cnt_type 0 are only output when the buffer of
  MaxDpbFrames is full, which is correct and late: five pictures at 720p,
  Level 3.1. A stream of type 2, which is what libx264 writes for
  Baseline, is not affected.
- **Gaps in frame_num** (8.2.5.2): `status[1]`, and no frames are
  invented.
- **Errors.** One refused or damaged slice stops the decoder (above).
  Nothing is concealed, and nothing resynchronises the picture buffer at
  the next IDR picture.
- ~~B slices (with them weighted bi-prediction, explicit and implicit)~~
  — decoded since 3 December 2026 but for what the next items say —
  and interlace: the stages'. *This item began "Weighted prediction
  (`status[7]`, and the pictures are wrong)" and listed scaling matrices
  until 2 December 2026; explicit weights in P slices and scaling
  matrices are applied now.*
- *As written earlier on 3 December 2026:* **A CAVLC B slice is no
  longer refused by the parser** (`h264_parse` tokenises it, the first
  stage of B slices), and nothing behind the parser decodes it:
  `status[7]`, and the decoder stops at the first B picture. By hand,
  `b_cavlc_64x48` and `b_cavlc_skip_64x48`: no frame out, `status` 0x80
  — where the first used to show four frames and stop with `status`
  0x07. *Since later that day both decode and match ffmpeg
  (`dec_decodes_b_slices`).*
- ~~**Temporal direct prediction**~~ — built on 4 December 2026
  (`dec_decodes_temporal_direct`), for co-located pictures among the two
  reference pictures decoded last: an older one raises `status[7]`
  (`col_miss`), and a pyramid deeper than three B pictures would need
  `h264_mvpred`'s `MCB` raised (its header works out why).
  direct_8x8_inference_flag 0 still raises `status[7]`. *This item read:
  "the co-located picture's vectors are not kept, the direct macroblocks
  get spatial vectors, and `status[7]` says so".*
- ~~**CABAC B slices**~~ — decoded since 4 December 2026
  (`dec_decodes_cabac_b_slices`). *This item read: "refused by the
  parser as before (`ERROR` 4, `status[0]`), which is most of the
  corpus's streams with B pictures".*
- **A real reorder depth**: `REORDER` is still a parameter. B streams
  come out in the right order at any value that is large enough —
  left at 16, when the buffer fills — and `b_cavlc_64x48` needs 2.
- **Bi-prediction at full size**: nothing with B pictures has been run
  larger than 64x48, and a picture of bi-predicted macroblocks is at
  the edge of the SDRAM and cycle budgets (`ip/video/h264_inter`'s
  README, "What bi-prediction does to the fetch budget").
- **Scaling lists past seq_parameter_set_id 3 or pic_parameter_set_id
  7**: refused, `status[0]` (`h264_parse`'s README, "Scaling matrices").
- **Two slices of one picture with different PPSs**: `h264_recon` notes
  its chroma QP assumption; the lists are per slice here and correct.
- **More than 32 memory_management_control_operations** in one slice
  header: `status[4]`, the rest ignored. The syntax has no bound; 32 is
  twice the most references there can be.
- **A display.** The third `sdram_burst` client, with cropping from
  `SPS_CROP`, is somebody else's; this hands it frames.
- **`sdram_burst` itself is not in any test here**, and the two were
  never simulated together: the memory behind `h264_dec` in these tests
  is a model of the port.
- **Nothing has run on a part.**

## Regenerating

```sh
python3 tools/h264_craft.py craft_dup_list testdata/ip/h264/craft_dup_list.264
tools/h264_streams.sh            # the whole corpus and ffmpeg's md5s
tools/h264_streams.sh --hd DIR   # hd_720x1280, hd_1280x720: not committed
RETICLE_H264_HD=DIR cargo test --all-features --test ip_h264_dec dec_decodes_720x1280 -- --ignored --nocapture
RETICLE_H264_STREAMS=b_cavlc_64x48,high_cavlc_64x48 \
    cargo test --all-features --test ip_h264_dec dec_tries -- --ignored --nocapture
cargo test --all-features --test ip_h264_dec dec_decodes_every_weighted_stream -- --ignored --nocapture
ONLY="cqm_p_64x48 craft_scl craft_scl_far" tools/h264_streams.sh   # in this order: the two crafted ones are made from the first
```

## Builds without some tools

*10 December 2026.* Six parameters of `h264_dec`, each 1 by default, so
that the default build is the decoder as it was: at 0, a tool's logic is
not built in any stage, and a stream that needs it is **refused, never
decoded wrongly**; and `PPS_IDS`, 256 by default. All six at 0 with
`PPS_IDS` 1 is the **Constrained Baseline build**: CAVLC, I and P
slices, the 4x4 transform, flat scaling, no weights, pic_order_cnt_type
0 or 2, picture parameter set 0 — what libx264 writes for
`-profile:v baseline`, and what a system that encodes its own streams
for it needs (*Encoding for the Constrained Baseline build*, below).
(`EN_POC1` and `PPS_IDS` were added later the same day; until then the
build was the first five at 0, and kept type 1 and 256 ids.)

| parameter | the tool | what is not built when it is 0 |
|---|---|---|
| `EN_CABAC` | entropy_coding_mode_flag 1 | `h264_parse`'s `h264_cabac` and its tables and context memory, the CABAC states; `h264_recon`'s whole-8x8 coefficient blocks (category 7) |
| `EN_B` | B slices | `h264_parse`'s B header fields, mb_type and sub_mb_type tables; `h264_mvpred`'s list 1, spatial and temporal direct prediction, its colZeroFlag memory and co-located vectors (40 `RAMB36E1`), half its line buffer; `h264_dpb`'s list 1, initial lists by order count, RefPicList1[0], the scale factors' divider, multiplier and table; `h264_inter`'s second vector bank, two-list tasks, scratch buffer and implicit weights; `h264_recon`'s list 1 vectors and the three comparisons of boundary strengths across lists |
| `EN_8X8` | transform_8x8_mode_flag: the 8x8 transform and Intra_8x8 | `h264_parse`'s transform_size_8x8_flag and the 8x8 intra modes; `h264_recon`'s `h264_itrans8`, Intra_8x8 (its reference filter and corner), the 8x8 coefficient placement and the deblocking of 8x8 edges |
| `EN_WP` | explicit weighted prediction (weighted_pred_flag in a P slice, weighted_bipred_idc 1 in a B one) | `h264_parse`'s pred_weight_table states; `h264_inter`'s weight tables and their products, offsets and rounding. With `EN_B` 0 as well, the four stages the weights took are not built and a prediction reaches the buffer four cycles sooner |
| `EN_SCALING` | scaling matrices in either parameter set | `h264_parse`'s lists' store and walk (a set with lists is kept only as far as saying so), `h264_recon`'s weight table: every weight is 16 |
| `EN_POC1` | pic_order_cnt_type 1 (8.2.1.2) in the active SPS | `h264_parse`'s store of the offset cycle and the SPS's type-1 fields (read past, not kept) and its `SPS_POC1` tokens; `h264_dpb`'s cycle parameters, serial divider and multiplier and expected count. Types 0 and 2 are kept: libx264 writes 2 for Baseline |
| `PPS_IDS` (not 0 or 1: a count, a power of two from 1 to 256) | pic_parameter_set_id at or above it | `h264_parse`'s PPS store and valid bits for those ids: at 1 one entry of registers where 256 were a block RAM. A PPS with such an id is dropped as it arrives; a slice naming one is refused like a tool left out |

Implicit weights (weighted_bipred_idc 2) are B slices' and go with
`EN_B`. A stage built without a tool takes that tool's tokens and
ignores them: it relies on the parser in front of it being built the
same way, which is how `h264_dec` builds them, and alone it is not a
guard.

**The refusal.** `h264_parse` decides at each slice's activation, from
the slice type and the two active parameter sets, which of the tools it
lacks the slice needs, and if any sends `ERROR` 7 with them in its
detail — bit 0 CABAC, 1 B slice, 2 the 8x8 transform, 3 explicit
weights, 4 scaling matrices, 5 pic_order_cnt_type 1, or bit 6 alone for
a pic_parameter_set_id beyond `PPS_IDS` (`docs/h264-decoder.md` §1.8) — and from
then on **drops every NAL unit until reset**. `h264_dpb` raises
`status[5]` at that `ERROR` (and `status[0]`, as at any): sticky, and
the one bit a system needs to watch. Nothing after the refused slice is
decoded, so no picture is made from a stream the build cannot decode
all of; the pictures finished before it are still shown when the
stream ends, and they are right. A stream that carries a parameter set
it never uses decodes: the check is of what a slice activates.

### What is checked

| claim | test | |
|---|---|---|
| the default build behaves as before | every existing test of the five stages and of `h264_dec` (44, and 12 of `h264_recon`), run on 10 December 2026 on the parameters' commit; after the cleanup below the fast stage tests, `h264_dec`'s end-to-end, CABAC and 8x8, weights, scaling, B-slice and full-height tests, and `tests/ip_h264_accel.rs`. Mapped at the defaults the parameters alone made `h264_dec` 3 lookup tables larger (the `status[5]` decode); with the cleanup it is 667 smaller | **checked** |
| the Constrained Baseline build decodes what it should, every frame against ffmpeg's | `baseline_build_decodes_streams_end_to_end` (5 streams, in the gate); `baseline_build_decodes_every_baseline_stream` (ignored: every stream of the corpus that needs none of the five tools, 32, including 80 macroblock rows and 45 columns in the portrait layout), run on 10 December 2026 on the parameters' commit and again with the cleanup below: **32 streams, 192 frames, every one ffmpeg's, `status` 0**, and the cycles a macroblock of `tall_32x1280` and `wide_720x32` the full build's, 629 and 638. Run again on 10 December 2026 after the second round (`EN_POC1` 0, `PPS_IDS` 1, the type-1 streams moved to the refused ones): **30 streams, 166 frames, every one ffmpeg's, `status` 0**, 558 and 557 cycles a macroblock against 925; and `dec_decodes_every_baseline_stream`, the full build on the whole Baseline corpus, passes | **checked** |
| it refuses each tool with the right bit, decodes nothing after, and what it showed before is ffmpeg's | `baseline_build_refuses_what_it_left_out`: `cabac_i_qp1`, `craft_b_direct`, `i8_48x32_modes`, `b_cavlc_64x48` (at its first P slice, which has weights) and `craft_scl` (CABAC, 8x8 and scaling at once) | **checked** |
| one tool left out alone refuses that tool only, and the build still decodes the others | `one_tool_builds_refuse_only_what_they_lack`: five builds, a refused and a decoded stream each | **checked** |
| the refusal tests fail on a build that decodes instead of refusing | `fault_baseline_build_parses_cabac_as_cavlc`, `fault_baseline_build_takes_a_b_slice_for_another` (the parser's check for that tool taken out), `fault_refusal_without_its_status_bit` | **checked** |
| pic_order_cnt_type 1 and `PPS_IDS` (10 December 2026, later) | `baseline_build_refuses_what_it_left_out` now refuses `craft_mmco_poc1` and `craft_poc1_reorder` with bit 5 (both were in the Baseline build's corpus until then, and leave it); `one_tool_builds_refuse_only_what_they_lack` has a sixth build, `EN_POC1` 0, refusing `craft_poc1_reorder` and decoding `craft_b_temporal`; `builds_refuse_a_pps_id_they_do_not_keep` rewrites `p_32x32_dump`'s ids to 1 (bit by bit, emulation prevention made again; rewritten to 0 it gives back the corpus's bytes): `PPS_IDS` 1 refuses it with bit 6 and `status[5]`, `PPS_IDS` 2 decodes it, every frame ffmpeg's. Faults: `fault_baseline_build_takes_poc_type_1_for_type_2` and `fault_pps_id_not_checked` take each check out, and the refusal test fails (no `ERROR` at all, and `ERROR` 3 three times) | **checked** |
| the encoding recipe stays inside the build | `baseline_build_decodes_the_recipe`: a stream libx264 makes with it at test time (when ffmpeg has libx264), decoded with `NSLOT` 5 and three references, every frame against ffmpeg's decode of the same bytes | **checked**, at 80x48 |
| a 720x1280 stream made with the recipe decodes | — | **not run**: the options do not depend on the size, and the corpus's full-width and full-height streams are Constrained Baseline |

What these would not catch: a tool two parameters interfere over only
when both are 0 and the corpus's Baseline streams do not exercise; the
stages' parameters used apart from `h264_dec`, where nothing refuses;
and a PPS id between 1 and 255 other than 1, or a stream with two PPS
ids, which the corpus does not have (every stream of it uses id 0).

### Encoding for the Constrained Baseline build

The streams a system makes for this build, with ffmpeg and libx264:

```sh
ffmpeg -i SOURCE -c:v libx264 -profile:v baseline -level 3.1 -pix_fmt yuv420p \
    -x264-params "cabac=0:bframes=0:8x8dct=0:weightp=0:cqm=flat:ref=3:keyint=60" \
    -f h264 OUT.264
```

| option | why |
|---|---|
| `-profile:v baseline` | libx264's Constrained Baseline: CAVLC, no B pictures, no 8x8 transform, no weighted prediction, flat scaling, frames only. It writes constraint_set0 and set1 (Constrained Baseline) and pic_order_cnt_type 2, so every picture is shown as soon as it is decoded and `REORDER` does not matter |
| `cabac=0:bframes=0:8x8dct=0:weightp=0:cqm=flat` | the same five tools said again, so that an option added later (a preset, a tune) cannot turn one back on: each is one of the five this build refuses |
| `-pix_fmt yuv420p` | 8-bit 4:2:0, the only format any build decodes |
| `ref=N` | N at most `NSLOT` − 2: the picture being decoded and the one on the display hold a slot each, and `NSLOT` is at most 16 and no more than the memory holds (22 frames of 720x1280; `frame_addr`'s README). The recipe test uses 3 with `NSLOT` 5 |
| `-level 3.1` | 720x1280 at 30 pictures a second is Level 3.1's 3 600 macroblocks a picture and 108 000 a second. With pic_order_cnt_type 2 the level changes nothing in this decoder: MaxDpbFrames only bounds a buffer that type 2 never fills |
| the size | width at most 16 `MAX_W_MBS` samples (1 280 at the default 80); `TW` and `TH` of `h264_dec` and of the display both the picture's size in 32-sample tiles, rounded up: 23 and 40 for 720x1280 |
| `keyint` | anything: IDR pictures and P pictures over up to N references are all in the corpus |
| slices | any number (`slices=2` in the test), and libx264 gives every slice of a picture the same PPS, which the scaling matrices' rule needed and Baseline does not |

What not to add: `--interlaced`, `--fake-interlaced` or `--tff`/`--bff`
(field coding: `ERROR` 1, refused by every build); lossless coding
(transform bypass, High 4:4:4 Predictive only: `ERROR` 1 too); any of
the five tools.
libx264 never writes FMO, ASO or redundant pictures; a redundant slice
is dropped and an FMO picture parameter set refused (`ERROR` 2).
**Checked**: `baseline_build_decodes_the_recipe` encodes with exactly
these options (`ref=3:keyint=8:slices=2`, 80x48, a rotating test
pattern) at test time and every frame matches ffmpeg's; the stream's SPS
reads profile_idc 66, constraint flags `0xc0`, pic_order_cnt_type 2 and
three reference frames (by hand, with `tools/h264_model.py`'s
parser). **Not run**: the recipe at 720x1280.

### What each tool costs

`reticle fpga <a stage's files> --top <stage> --device xc7a100t-fgg484
--speed-grade 2 --report --param EN_…=0`, the default (`vivado`) memory
mapping, measured on the mapped netlist on 10 December 2026 — every row
by one build of the flow (`master` at `325c1d1d` with this work on top),
each stage mapped alone and the whole decoder without a harness.
"Before" is the sources as they were when this work started
(`3081582b`), mapped by the same build. Lookup tables (LUT6), then
block RAM as `RAMB36E1` + `RAMB18E1` and `DSP48E1`, where they differ:

| | before | full | Constrained Baseline | `EN_CABAC` 0 | `EN_B` 0 | `EN_8X8` 0 | `EN_WP` 0 | `EN_SCALING` 0 |
|---|---|---|---|---|---|---|---|---|
| `h264_parse` | 14 052 (9 + 3 BRAM, 0 DSP) | 14 052 (9 + 3 BRAM, 0 DSP) | 7 718 (5 + 2 BRAM, 0 DSP) | 8 301 (6 + 2 BRAM, 0 DSP) | 13 865 | 13 829 | 13 858 | 13 785 (8 + 3 BRAM, 0 DSP) |
| `h264_mvpred` | 4 983 (41 + 1 BRAM, 2 DSP) | 4 983 (41 + 1 BRAM, 2 DSP) | 2 452 (1 + 0 BRAM, 0 DSP) | — | 2 452 (1 + 0 BRAM, 0 DSP) | — | — | — |
| `h264_dpb` | 5 180 (0 + 0 BRAM, 0 DSP) | 5 182 (0 + 0 BRAM, 0 DSP) | 3 920 | — | 3 920 | — | — | — |
| `h264_inter` | 7 515 (10 + 0 BRAM, 1 DSP) | 7 515 (10 + 0 BRAM, 1 DSP) | 5 342 | — | 6 452 | — | 7 061 | — |
| `h264_recon` | 21 716 (11 + 7 BRAM, 8 DSP) | 21 028 (11 + 7 BRAM, 8 DSP) | 18 567 (11 + 6 BRAM, 8 DSP) | 20 874 | 20 551 (11 + 6 BRAM, 8 DSP) | 19 278 | — | 20 817 |
| **`h264_dec`** | 53 167 (71 + 11 BRAM, 11 DSP) | 52 500 (71 + 11 BRAM, 11 DSP) | 38 070 (27 + 8 BRAM, 9 DSP) | 46 772 (68 + 10 BRAM, 11 DSP) | 47 039 (31 + 9 BRAM, 9 DSP) | 50 496 | 51 844 | 51 993 (70 + 11 BRAM, 11 DSP) |
| `h264_dec` flip-flops | 18 857 | 18 894 | 14 094 | 18 019 | 16 906 | 17 638 | 18 740 | 18 748 |

**The Constrained Baseline decoder is 38 070 lookup tables, 60 % of the
XC7A100T's 63 400, where the full one is 52 500 (83 %)**: 14 430 fewer,
27 %, and 44 `RAMB36E1`, three `RAMB18E1` and two DSP blocks fewer — 40 of the block
RAMs `h264_mvpred`'s colZeroFlag and co-located vectors. Of the tools alone,
CABAC (5 728) and B slices (5 461) are most of it; the 8x8 tools are
2 004, weights 656, scaling matrices 507. The "full" column includes
the picture-size ports (48 flip-flops) and the cleanup below, which is
why it is under "before".

**Checked**: every figure is a build's own report, run that day.
**Not done**: none of these builds was placed or routed. The full
build's timing is *Timing*'s; the Constrained Baseline build is smaller
and has no path the full one lacks, which is a reading, not a
measurement.

### What the Constrained Baseline build still is, and what was done about it

Mapped with its netlist (`--netlist`) and the lookup tables counted by
the instance their output belongs to (a table with an unnamed output
counted with the most of its inputs' — so the split is approximate, and
the totals exact), `h264_recon` as it stood after the parameters:
`h264_deblock` 7 100, `h264_intra` 5 500, `h264_residual` 3 800
(`h264_itrans4` 1 390 of it), `h264_tokin` 2 800, `h264_frame_wr` 180.
`h264_parse`: the CAVLC block 1 110, the bit reader 1 090, the state
machine's decode 770, and the 256 PPS ids' valid bits and store some
520. `h264_dpb`: pic_order_cnt_type 1's divider, multiplier and
expected-count arithmetic some 700 (`p1_*`), the rest spread.

Kept, each with every test of the stages it touches and the quick
end-to-end streams of both builds passing unchanged (the figures as
each change was measured on its own, against the build before it; the
table above is all of them together):

| change | Constrained Baseline | full build |
|---|---|---|
| the parser's states of a left-out tool emptied, a set with scaling lists kept only as far as saying so, B partition decodes gated | `h264_parse` 8 003 → 7 718, one `RAMB36E1` fewer (the lists' store) | unchanged (14 052) |
| `h264_inter` writes its prediction buffer from stage 6 when it has neither weights nor B slices: the four stages of the weights are not built, and a prediction is four cycles sooner | `h264_inter` 5 407 → 5 342 | unchanged |
| `h264_tokin`'s 8x8 block registers, `h264_dpb`'s list 1 writes gated | `h264_recon` −158, `h264_dpb` −14 | unchanged |
| **`h264_deblock` reads one word of P through one sixteen-way choice where it had four** (one each for the write-back of `PH_XFER` and `PH_FIN` and two for `PH_EMITP`'s luma and chroma rows): the phases never overlap, so the index is chosen and the 512 bits chosen among once | `h264_recon` −424, depth 7 kept | `h264_recon` 21 716 → 21 292 |
| **`h264_tokin`'s eight chroma QPs through one Table 8-15**, a QP a cycle round and round, where there were eight tables every cycle: each is at most eight cycles old, and its inputs have been still for the 33 cycles of `S_BS` before the descriptor takes them | `h264_recon` −267 | `h264_recon` −267 |

Tried and not kept:

- **`h264_itrans4`'s column pass a column a cycle through one
  butterfly**, where four butterflies work on one edge and wait fifteen
  of sixteen: 138 lookup tables and 123 `CARRY4` fewer, and the mapped
  depth of `h264_recon` went from 7 to 8 — the column choice in front of
  the adders — and every block's results three cycles later (the
  residual stage's drain count with them). A level of logic on a block
  whose paths are near the period for 0.6 % of the stage was not worth
  it; reverted.

~~Not tried, in the order they would be: `h264_deblock`'s band registers
(Q, P and L, 1 152 flip-flops, each byte with five to seven sources)
as lookup-table memory read a line at a time, the one change that
would take thousands rather than hundreds, and a redesign of the block;
pic_order_cnt_type 1 as a sixth parameter (`h264_dpb`'s 700, and libx264
never writes it); the PPS ids the parser keeps (256, where an encoder
made for this decoder uses one).~~ **All three done later the same day**,
below; the deblocker's estimate of thousands held, and the parser's
"some 520" for the PPS ids measured 537 to 563.

### The second round: the deblocker, the prediction stage's setup, type 1, PPS ids

*10 December 2026, later.* Mapped the same way, the commit this round
started from (`080937a0`) and the last of it, by one build of the flow
(the "before" column is within 64 of the table above, which was another
build). LUT6, then flip-flops:

| | before | Constrained Baseline now | | full now |
|---|---|---|---|---|
| `h264_parse` | 7 718, 2 188 (5 + 2 BRAM) | **7 181**, 1 985 (4 + 2 BRAM) | full 14 052 | 14 026 |
| `h264_mvpred` | unchanged | | | |
| `h264_dpb` | 3 919, 1 133 (8 `RAM64M`) | **2 985**, 825 (none) | full 5 182 | 5 182 |
| `h264_inter` | unchanged | | | |
| `h264_recon` | 18 565, 7 129 | **12 752**, 5 811 (and 48 `RAM64M` more) | full 21 027 | 15 215, 7 445 |
| **`h264_dec`** | 38 134, 14 094 (27 + 8 BRAM, 9 DSP) | **30 974**, 12 264 (26 + 8 BRAM, 9 DSP; 112 `RAM64M` for 72) | full 52 498, 18 894 | **46 677**, 17 575 |

**The Constrained Baseline decoder is 30 974 lookup tables, 49 % of the
XC7A100T's 63 400, where it was 38 134 (60 %)**: 7 160 fewer, 19 %, and
one block RAM fewer; the 40 `RAM64M` more are the deblocker's banks
(48) less `h264_dpb`'s type-1 cycle (8), 160 lookup tables' worth of
`SLICEM` sites. The full build gives back the deblocker's and the
prediction stage's share too. Each change on its own, Constrained
Baseline:

| change | | cycles a macroblock |
|---|---|---|
| **`h264_deblock` in eight banks of lookup-table memory** (`ip/video/h264_recon/README.md`, *C — deblocking*): the macroblock copied in once, sample (X, Y) in bank (X + Y) mod 8 so that any line across an edge is eight banks, a line a cycle, the left macroblock where its own filtering left it, nothing written back to a slot | `h264_deblock` alone 6 058 → 1 994 (and 48 `RAM64M`), 1 718 → 703 flip-flops | 575 → **487** in `h264_recon`'s steady state, 626 → 556 with every port stalling |
| **`h264_intra`'s three planes set up with one set of adders**, Cb's and Cr's while the plane before is predicted, the walk 16 bits, each Intra_4x4 sum a wire of its own | `h264_intra` alone (`t8` 0) 5 356 → 4 181 | Intra_4x4 394 → 384, inter 122 → 112 |
| `EN_POC1` 0 | `h264_dpb` 3 919 → 2 985 and 8 `RAM64M`; `h264_parse` −75 | none |
| `PPS_IDS` 1 | `h264_parse` −563, one `RAMB36E1` | none |

**The cycle budget.** 925 cycles a macroblock is 720p30 at 100 MHz.
The deblocker sets `h264_recon`'s rate and now takes 478 inside a
picture and 606 at the end of a macroblock row, where two macroblocks
leave (575 before, for every macroblock): fewer cycles, not more.
The stage nearest under it is the residual's 450 (worst 8x8 macroblock),
then the prediction stage's 384. Through the whole decoder the two
full-dimension streams take 558 and 557 cycles a macroblock where they
took 629 and 638 (memory answering in 12 cycles, never refusing).

Tried and not kept this round: the plane prediction's per-sample sums
and the residual's additions in `h264_intra` written as separate wires
as the Intra_4x4 sums were — 3 lookup tables. Not tried: `h264_deblock`'s
three indexA/indexB pairs made one at a time (some 60); fewer slots in
`h264_recon`, now that the deblocker reads only its own (they are block
RAM: it would give back block RAM, not lookup tables); and the stages
this round did not touch — `h264_residual` (3 500 in the Baseline
build's netlist split), `h264_tokin` (1 900), the parser's CAVLC block
and bit reader. **Not done**: none of these builds was placed or
routed. The deblocker's mapped depth is 4 where it was 7, and
`h264_recon`'s stays 7, which is a reading and not a timing figure.
(*Later the same day* the indexA/indexB pairs, `h264_residual` and
`h264_tokin` were taken on, and more besides: *The third round*, below.)

### The third round: the residual stage, the parser, and registers that were memories

*10 December 2026, later still.* `reticle fpga <a stage's files> --top
<stage> --device xc7a100t-fgg484 --speed-grade 2 --report`, each stage
alone and the whole decoder without a harness (`h264_parse` with
`MAX_W_MBS` 80, as `h264_dec` builds it), the commit this round started
from (`10b19cbc`) and its last, both mapped by one build of the flow
(`origin/master` at the round's end, which the work was rebased onto).
LUT6 cells, flip-flops, then block RAM as `RAMB36E1` + `RAMB18E1` and
`DSP48E1`:

| | Constrained Baseline, before | **now** | full, before | **now** |
|---|---|---|---|---|
| `h264_parse` | 7 168, 1 985 (4 + 2) | **5 609**, 1 516 (3 + 1) | 14 005, 3 171 | **12 655**, 2 847 |
| `h264_mvpred` | 2 452, 1 049 | **1 712**, 667 | 4 983, 2 024 | **3 553**, 1 248 |
| `h264_dpb` | 2 986, 825 | unchanged | 5 182, 1 438 | unchanged |
| `h264_inter` | 5 342, 2 500 | unchanged | 7 515, 3 358 | unchanged |
| `h264_recon` | 12 754, 5 811 (11 + 6, 8 DSP) | **8 931**, 4 251 (8 + 5, 3 DSP) | 15 216, 7 445 (11 + 7, 8 DSP) | **11 160**, 5 698 (8 + 7, 3 DSP) |
| **`h264_dec`** | 30 910, 12 264 (26 + 8, 9 DSP) | **24 665**, 9 856 (22 + 6, 4 DSP) | 46 679, 17 575 (71 + 11, 11 DSP) | **39 949**, 14 724 (68 + 11, 6 DSP) |

**The Constrained Baseline decoder is 24 665 lookup tables, 39 % of the
XC7A100T's 63 400, where it was 30 910 (49 %)**: 6 245 fewer, 20 %, and
2 408 flip-flops, four `RAMB36E1`, two `RAMB18E1` and five `DSP48E1`
fewer. Some of what left the lookup tables went into distributed RAM:
the whole decoder has 114 `RAM32M`, 37 `RAM32X1D`, 16 `RAM32X1S`, 118
`RAM64M` and 4 `RAM64X1D` where it had 95, 34, none, 112 and 2 — 126
lookup-table sites more of `SLICEM`s, so some 6 100 sites fewer in all.
The full build gives back 6 730. (The "before" column is within 64 of
the second round's table, which was another build of the flow.)

Each change, Constrained Baseline, measured on its own against the
build before it (the table is all of them together):

| change | | cycles |
|---|---|---|
| `h264_itrans4`'s column pass a row of outputs a cycle, from the row pass's registers, where four whole butterflies made all sixteen into four more 80-bit registers | `h264_residual` alone 4 053 → 3 656 | none |
| **every scaling of `h264_residual` on one multiplier and one shifter**: the Intra_16x16 DC values (four multipliers and four shifters of their own) and the chroma DC values (one of each, behind both 2x2 transforms worked out whole) enter the level pipeline at its weight stage; a 32-word distributed RAM of DC values where they were 384 flip-flops; and without scaling matrices no weight table, `scl_on` or `w00` (registers never written, which the flow kept, with a `RAMB18E1`) | `h264_residual` 3 656 → 2 108, 6 → 1 DSP; `h264_recon` 12 754 → 10 850 with the change before | an Intra_16x16 macroblock with DC levels 12 more in the residual stage: its test's worst 453 where it was 441, under the deblocker's 487 |
| **ue(v) and se(v): one subtraction and one negation** after the leading-zero count chooses the field, for short and long codes alike, where both were worked out for each of sixteen lengths (and again for the long code in `S_LONG3`) | `h264_parse` 7 168 → 6 469 | a long code one cycle less |
| `EN_POC1` 0: the `SPS_POC1` token states and the offset cycle's sum inside the parameter's test (never entered, but they kept the SPS's type-1 fields) | `h264_parse` 6 469 → 6 270 | none |
| the CAVLC block's sixteen levels in a distributed RAM, the trailing ones as their three signs, where they were 256 flip-flops behind a sixteen-way choice | `h264_parse` 6 270 → 5 697 | none |
| `h264_deblock`'s indexA/indexB made once a cycle, for the line two cycles on, where all three kinds of edge had theirs | `h264_recon` 10 850 → 10 746 | none |
| `h264_tokin`: the row above's intra bits in its line buffer (one more read, for mbAddrC) where they were 80 flip-flops behind two 80-way choices; a 16-bit coefficient mask without the 8x8 transform | `h264_tokin` alone 2 251 → 1 908 | one in stage A, which waits on tokens |
| `h264_mvpred`'s neighbours (above-left, above, above-right, left) in a distributed RAM a list, where they were ten registers a list behind six- and four-way choices | `h264_mvpred` 2 451 → 1 710 (full 4 982 → 3 552) | none |
| `h264_tokin`'s neighbour blocks' vectors in a distributed RAM | `h264_tokin` 1 908 → 1 598 | none |
| the boundary strengths written straight into a memory in `h264_deblock`, at {macroblock % 8, segment}, where they were 96 flip-flops in `h264_tokin` and 96 bits of the descriptor (ring3 three `RAMB36E1` for eight entries) | `h264_recon` 10 093 → 9 916, 11 → 8 `RAMB36E1` | none |
| the Intra4x4PredModes the same, into `h264_intra` | `h264_recon` 9 916 → 9 703 | none |
| `h264_intra`'s left column written in place, where it went into `rowr*_n` and was copied at the end; `colb`'s four words written through one shared choice of the word, where every bit chose between the line buffer and the bottom row with logic of its own | `h264_recon` 9 703 → 8 931 (−262 and −510) | none |
| the parser's macroblock context (TotalCoeffs, modes) written through one choice each, the same way | `h264_parse` 5 697 → 5 609 | none |

**The cycle budget.** Through the whole decoder the two full-dimension
streams take **559 and 557 cycles a macroblock** (`tall_32x1280`,
`wide_720x32`; memory answering in 12 cycles, never refusing), where
they took 558 and 557, against 925. `h264_recon`'s steady state is 487,
as before, and the stage nearest under the deblocker is the residual's
453.

**What is checked**, on the last commit after the rebase: every test of
`tests/ip_h264_recon.rs`, `ip_h264_parse.rs`, `ip_h264_inter.rs`,
`ip_h264_dpb.rs`, `ip_h264_dec.rs` (55, the full build's end-to-end,
CABAC, 8x8, weights, scaling, B-slice, refusal and fault tests and the
Baseline build's five streams) and `ip_h264_accel.rs`; and the Baseline
corpus, `baseline_build_decodes_every_baseline_stream`: **30 streams,
166 frames, every one ffmpeg's, `status` 0**, with
`dec_decodes_every_baseline_stream` (the full build on the same corpus)
passing. Each change was held to planted faults, one at a time (the
commit messages name them): every one failed a test. Three of the
changes reached what no test looked at, and each has a test now:

- whether a chroma DC value is rounded (8-326 says not, and the shared
  shifter rounds the others) shows only at qPc 1 and 2 with flat
  weights, and then as one in dcC, once in 64 blocks: a shifter that
  rounded them passed the residual test's 48 macroblocks. It has 192
  macroblocks of chroma DC levels alone at those QPs now, and fails at
  the 24th;
- a long Exp-Golomb code's value: the corpus that has them was compared
  by macroblock, which a code's length decides and its value does not,
  so codeNum + 1 taken as two more passed every parser test.
  `h264_parse_reads_long_exp_golomb_codes_whole` reads the two 35-bit
  se(v) codes of the `pcm` corpus;
- mbAddrC's availability under constrained intra prediction taken as
  mbAddrB's (a risk of moving the intra bits into the line buffer):
  two more random pictures did not meet the case; a directed picture,
  `cip_above_right_picture`, has it.

**Not done**: none of these builds was placed or routed. The mapped
depth is 10 for the decoder, 7 for `h264_recon` and 10 for `h264_parse`,
as before, which is a reading and not a timing figure; the residual
stage's mapped depth alone went from 5 to 7 (the chroma 2x2 sums and
the Hadamard value's choice in front of the multiplier), within the
stage's 7.

Tried and not kept: `h264_inter`'s nine per-sample clamps worked out in
the reference lines' own frame, small adds and compares in place of
nine 15-bit clamps — 5 342 → 5 319, the flow had already shared most of
them; reverted. The CAVLC levels' shared-write trick applied to
`h264_intra`'s other line-buffer loads (`ar`, `colb_cb`, `colb_cr`) —
one lookup table, since each of those has one source; not kept.

Not tried, largest first: `h264_inter`'s filters four outputs wide
(the 6-tap and bilinear filters, their clips and the segment's nine
16-way byte choices are some 2 800 of its 5 342; two outputs a cycle
would halve most of it and double the interpolation's cycles, which are
not what an inter macroblock waits on, but no real stream's cycles were
measured with it); `h264_intra`'s other neighbour registers (`colb`,
`rowr`, `cg`, read at several indices at once); the parser's token and
next-state choice (`tok_q` some 460, `st_q` 530) and the bit reader's
64-to-32 rotator (some 500), both on its timing path; `h264_dpb`'s list
of seventeen registers.

*Later the same day* the filters, the rotator and the list were taken
on: *The fourth round*, below.

### The fourth round: the interpolation filters, the bit reader, the list

*10 December 2026, last.* Goal: room beside JPEG and MPEG-2 behind
`gpu2d` with the RV64 core on the XC7A100T. Mapped as the third round
was, before (`3d31505f`) and after, all by one build of the flow
(LUT6, flip-flops):

| | Constrained Baseline, before | **now** | full, before | **now** |
|---|---|---|---|---|
| `h264_parse` | 5 609, 1 516 | **5 455**, 1 517 | 12 675, 2 847 | **12 414**, 2 847 |
| `h264_inter` | 5 342, 2 500 | **3 741**, 1 959 | 7 515, 3 358 | **5 144**, 2 597 |
| `h264_dpb` | 2 986, 825 | **2 687**, 825 | 5 182, 1 438 | **4 768**, 1 438 |
| `h264_mvpred`, `h264_recon` | unchanged | | | |
| **`h264_dec`** | 24 662, 9 856 (22 + 6, 4 DSP) | **22 441**, 9 312 (the same) | 39 946, 14 724 | **36 976**, 13 963 |

**The Constrained Baseline decoder is 22 441 lookup tables, 35 % of the
XC7A100T's 63 400, where it was 24 662 (39 %)**: 2 221 fewer, 9 %, and
544 flip-flops; block RAM, DSP and distributed RAM unchanged. The full
build gives back 2 970. (24 662 is the third round's 24 665 by this
build of the flow.)

**Measuring the shares first.** The candidates the third round named
were measured before any was cut. A lookup table was counted by the
signal its output belongs to, in the whole decoder's mapped netlist,
which is approximate, so the decisions were made on stage mappings with
and without a piece: `h264_inter`'s filters, clips, averages and segment
choices some 3 000 of its 5 342 (by names); `h264_dpb`'s list
modification 625 of its 2 986 (its two states emptied in a copy and the
copy mapped); the bit reader's rotator 154 (it, written another way: the
"some 500" of the third round counted the decoders behind the window
with it); and of `h264_intra`'s neighbour registers, the two Intra_16x16
readers of `colb` and `rowr` 80 (both replaced in a copy with the
gather's multiplexer, which also made the stage's depth 9).

| change | | cycles |
|---|---|---|
| **`h264_inter`'s filters two outputs a cycle, where they were four** (`ip/video/h264_inter/README.md`, *Two outputs a cycle*): half the 6-tap, bilinear, clip and average logic, a 7-sample segment for a 9-sample one, two lanes of the weighting stages for four | `h264_inter` alone 5 342 → 3 741 (full 7 515 → 5 144) | interpolation twice the cycles; P streams of the corpus 0.6 to 5.5 % more cycles a macroblock, below |
| the bit reader's window as five bytes chosen round the ring, then a shift of 0 to 7, where it was a 64-bit rotation written as a shift each way, ORed (`ip/video/h264_parse/README.md`, *Resources*) | `h264_parse` 5 609 → 5 455 | none |
| **`h264_dpb`'s list modification an entry a cycle, through one write port a list**: 8.2.4.3's insertion moved every entry above refIdxLX at once, and the initial list, the insertion and the closing-up each wrote the list through a choice of its own | `h264_dpb` 2 986 → 2 687 (full 5 182 → 4 768) | num_ref_idx_active − refIdxLX more an operation, a few a slice header |

**The cycle budget.** `baseline_build_decodes_every_baseline_stream`,
before and after (memory answering in 12 cycles, never refusing): every
intra stream takes exactly the cycles it did; the P streams take more,
`p_64x48_ref4` 932 → 983 (+5.5 %), `p_64x48_cip` 990 → 1 018,
`p_64x48_parts` 1 063 → 1 099, `p_48x32_parts` 1 562 → 1 591,
`p_80x48_pan` 789 → 795, `craft_mmco_poc0` 1 482 → 1 516; and the two
full-dimension streams **559 and 559 cycles a macroblock where they were
559 and 557**, against 925. These are small pictures, where the
per-picture costs weigh; the 720p streams were not run (*Full-size
pictures*), so the cost at 720x1280 is **not measured**. It should be
smallest there: the filters stream while the next task's fills are
fetched, and a 720p inter macroblock waited 255 to 443 cycles on its
fills (`ip/video/h264_inter/README.md`, *Measured*) — a reading, not a
measurement.

**Timing.** `fpga/h264_dec_baseline_fpga.v` is `testdata/ip/h264_dec_fpga.v`
with `h264_dec`'s six tools left out and one PPS id, behind the same
four pins, 9.0 ns asked:

```sh
reticle fpga ip/video/h264_dec/fpga/h264_dec_baseline_fpga.v ip/memory/sdram_burst/rtl/frame_addr.v \
    ip/video/h264_parse/rtl/*.v ip/video/h264_inter/rtl/*.v \
    ip/video/h264_recon/rtl/*.v ip/video/h264_dec/rtl/*.v \
    --top h264_dec_baseline_fpga --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints testdata/ip/h264_dec_fpga_9ns.xdc --place-seed 1 \
    --place-rounds best --bitstream dec.bit --timing-endpoints dec.endpoints
```

| | before (`3d31505f`) | now |
|---|---|---|
| LUT6, harness included | 24 689 | 22 489 |
| signals routed | 46 623 of 46 623 | 42 483 of 42 483 |
| **routed estimate**, seed 1 | **9.77 ns**, 38 endpoints over 9.0, none over 10 | **9.66 ns**, 14 over 9.0, none over 10 |
| latest endpoint | `h264_inter`'s request queue (`rq_n`), from the tag RAM | the same |
| set bits decoded | 1 679 389, over 10 339 tiles | 1 518 697, over 8 983 tiles |
| the build | 1 100 s, 4.1 GB at the most | 770 s, 3.9 GB |

**Both builds: every set bit decoded back, 0 unexplained, no tile
without a segbits file, no frame with a wrong ECC, and the interconnect
arcs those bits select exactly the ones the router chose** and the block
RAM ties added. So the Constrained Baseline build **closes 100 MHz**
before and after, by the flow's model of Vivado's timer at grade 2 —
one seed each, so the 0.11 ns between them is two placements, not a
measurement of the change. The first routed figures of this build: the
earlier rounds mapped it only.

**What is checked**, on the last commit: every test of
`tests/ip_h264_dec.rs` (55, the full build's end-to-end, CABAC, 8x8,
weights, scaling, B-slice, refusal and fault tests and the Baseline
build's five streams), `ip_h264_dpb.rs`, `ip_h264_parse.rs`,
`ip_h264_inter.rs`, `ip_h264_recon.rs` and `ip_h264_accel.rs`; the
11 tests `cargo test --release --test rv64_soc` runs, H.264 through the
device and through the GPU among them; and
`baseline_build_decodes_every_baseline_stream`: **30 streams, 166
frames, every one ffmpeg's, `status` 0**. Two changes were held to a
planted fault: a chroma group's half taken from the group's own bit
fails all five of `h264_inter`'s simulation tests, and the list's shift
reading the entry it writes fails three of `h264_dpb`'s. The rotator was
not held to one; that a wrong window would fail every parser test at
its first token is argued, not checked.

What is left, measured above or in the third round and not done:
`h264_intra`'s neighbour registers, whose readers are each small
(80 for two); the parser's token and next-state choice; `h264_recon`'s
residual (1 800) and deblocker (1 700), which earlier rounds took most
of already. `h264_recon` is 8 927 of the 22 441 and the largest stage.
(*The fifth round*, below, took 2 194 of them, and the residual stage's
and the deblocker's shares among them.)

### The fifth round: registers the flow gave a choice they did not need

*10 December 2026, last.* Goal as the fourth round's: room beside JPEG
and MPEG-2 behind `gpu2d` with the RV64 core on the XC7A100T. Mapped as
the third and fourth rounds were, before (`d8ff0f92`, the fourth
round's sources) and after, all by one build of the flow (LUT6,
flip-flops):

| | Constrained Baseline, before | **now** | full, before | **now** |
|---|---|---|---|---|
| `h264_recon` | 8 927, 4 245 | **6 733**, 4 060 | 11 157 | **8 904** |
| `h264_parse` | 5 455, 1 517 | **5 279**, 1 517 | 12 394 | **12 188** |
| `h264_mvpred`, `h264_dpb`, `h264_inter` | not touched | | | |
| **`h264_dec`** | 22 441, 9 312 (22 + 6, 4 DSP) | **20 110**, 9 126 (the same) | 36 976 | **34 528** |

**The Constrained Baseline decoder is 20 110 lookup tables, 31.7 % of
the XC7A100T's 63 400, where it was 22 441 (35.4 %)**: 2 331 fewer,
10 %; 186 flip-flops fewer; block RAM, DSP and distributed RAM as they
were, mapped depth 10. The full build gives back 2 448. (With the
reverted parser change below it mapped at 19 978.)

**Measuring the shares first.** `h264_recon`'s parts were mapped alone
(`ip/video/h264_recon/README.md`, *Resources*, has the table):
`h264_intra` 3 375, the largest, not the residual stage (2 108, of it
`h264_itrans4` 947) nor the deblocker (1 851, of it the filter's two
halves 723); then `h264_tokin` 1 289 and `h264_frame_wr` 181, and in
`h264_recon` itself 160 lookup tables gating the slots' writes. Then
each part's mapped netlist was read for what its tables feed, which
found the round's main point: **a register written in part, or written
inside a `case` branch, is built by this flow as one enable for the
whole register and a choice per bit between the bit and its value** —
a lookup table a bit that holds nothing. `h264_intra`'s neighbour
registers (1 088 flip-flops, a byte of `rowr` written as its row's last
word is made, a word of `colb` from the line buffer, ...) were most of
its tables. Written as registers of their own a byte or a word, or by a
plain `if` on an enable outside the `case`, the same registers are an
enable and the value on their input: the same values on the same
cycles.

| change | | cycles |
|---|---|---|
| `h264_itrans4` and the residual stage's DC paths **sixteen bits**, where they were twenty: 8.5.10, 8.5.11.1 and 8.5.12 bound every d, e, f, g and h of a conforming stream to sixteen signed bits, and the Hadamard and the chroma 2x2 transform, additions only, give exactly that f modulo 2^16 | `h264_itrans4` 947 → 787; `h264_residual` 2 108 → 1 945 | none |
| the residual stage's zero flags a 64 x 1 distributed RAM read beside the residual buffer (`rr_zero`), where they were 48 flip-flops read through a 24-way choice; its `coded` vectors gone (`coded && mask[pos]` is `cnz && mask[pos]`) | `h264_residual` 1 945 → 1 749 | an empty 8x8 block marks its quarters a cycle each: 3 cycles, full build only |
| the four slots' writes gated by their enable alone, where address and word were gated too | `h264_recon` −160 (by the netlist split) | none |
| **`h264_intra`'s neighbour registers a byte or a word each**, each with its own enable | `h264_intra` 3 364 → 2 558 | none |
| `h264_intra`'s line buffer regions powers of two (1 024 words for 640: the same `RAMB36E1`), its addresses bits side by side | 2 558 → 2 524 | none |
| `h264_itrans4`'s row registers and the residual stage's chroma DC levels written out of their cases | `h264_itrans4` 787 → 547; `h264_residual` 1 749 → 1 397 | none |
| `h264_tokin`'s descriptor, `h264_intra`'s corners and `h264_deblock`'s output records written out of their cases; the header's y bits side by side | `h264_tokin` 1 289 → 1 179; `h264_intra` 2 524 → 2 474; `h264_deblock` 1 851 → 1 670 | none |
| `h264_tokin`'s token fields (picture size, slice header fields, position, QP, ...) by enables of their own | `h264_tokin` 1 179 → 1 062 | none |
| `h264_parse`'s macroblock context an array element a block, not reset | `h264_parse` 5 455 → 5 279 | none |
| *reverted:* `h264_parse`'s fields that one state writes, after the case | 5 279 → 5 145 | none; routed at 10.43 ns (*Timing*, below) |

*Corrected:* the commit message of the out-of-case change (`22f8d927`)
gives `h264_tokin`'s depth as 5 → 6 and `h264_deblock`'s as 4 → 5; those
were readings against mappings of other variants. Mapped the same way
before and after, the depths are 6 and 5 both times, and `h264_recon`'s
and the decoder's 7 and 10.

Tried and not kept, each measured on a copy: `h264_tokin`'s eight
chroma QP registers as eight registers (they were written in a case
already the flow handled: 1 289 → 1 292); the setup engine's four
chroma DC units as one (37 lookup tables, which was not worth the
extra steps); the raster prediction two samples a cycle (a copy with
lanes 2 and 3 of the raster modes copied from 0 and 1 was 116 smaller,
for twice the cycles of every inter and Intra_16x16 macroblock) and the
whole prediction stage two samples a cycle (377 smaller in a copy, for
an Intra_4x4 macroblock at some 480 cycles by reckoning, the deblocker's own rate; not built).

**The cycle budget.** No change made a cycle anywhere in the Constrained
Baseline build. `h264_recon`'s own throughput tests, before and after:
487 cycles a macroblock in steady state (dense I, P, P_Skip, and both
8x8 pictures), 556 with every port stalling, the residual stage's
worst 453 (450 with the 8x8 transform), the prediction stage's 384,
123, 112, 112, the deblocker's 633 with back-pressure.
`baseline_build_decodes_every_baseline_stream` on the last commit: **30
streams, 166 frames, every one ffmpeg's, `status` 0**, and every
stream's cycles a macroblock exactly the fourth round's (`p_64x48_ref4`
983, `p_64x48_cip` 1 018, `p_64x48_parts` 1 099, `p_48x32_parts` 1 591,
`p_80x48_pan` 795, `craft_mmco_poc0` 1 516, `tall_32x1280` and
`wide_720x32` 559 and 559, against 925).

**Timing.** The command of *The fourth round*, 9.0 ns asked, seed 1,
before and after:

| | before (`d8ff0f92`) | **now** | with the parser's fields change (reverted) |
|---|---|---|---|
| LUT6, harness included | 22 489 | **20 142** | 20 010 |
| signals routed | 42 483 of 42 483 | 39 610 of 39 610 | 39 479 of 39 479 |
| **routed estimate**, seed 1 | **9.66 ns**, 14 endpoints over 9.0 | **9.60 ns**, 7 over 9.0 | 10.43 ns, 20 over 9.0 |
| latest endpoint | `h264_inter`'s request queue (`rq_n`) | `h264_parse`'s bit reader window (`u_bits.win_q`) | the same |
| set bits decoded | 1 518 697, over 8 983 tiles | 1 398 581, over 8 166 tiles | 1 408 449, over 8 172 tiles |

**All three: every set bit decoded back, 0 unexplained, no tile without
a segbits file, no frame with a wrong ECC, and the interconnect arcs
those bits select exactly the ones the router chose** and the block RAM
ties added. The before column is the fourth round's figures again, to
the endpoint, by this build of the flow. The middle column's sources
are the last commit's (`h264_intra`'s renamed loop index, which maps to
the same netlist, aside): **it closes 100 MHz** by the flow's model of
Vivado's timer at grade 2, one seed, the 0.06 ns between it and before
being two placements and not a measurement. The parser's sixteen fields
written after its case routed at 10.43 ns, the bit reader's window at
the top by 0.8 ns, and were reverted (`ip/video/h264_parse/README.md`,
*Resources*); whether their enables, which take that path's `go` and
`overrun`, or the placement made the difference was not separated. A
build between (`2ecbb1de`, the residual, slot, intra and parser-context
changes only) routed at 9.31 ns, 12 over 9.0, `rq_n` latest, every bit
decoded, 0 unexplained. With the decoder smaller, the parser's window is
now within 0.06 ns of the latest endpoint, the next thing timing will
meet.

**What is checked**, on the last commit: every test of
`tests/ip_h264_recon.rs` (12), `ip_h264_parse.rs` (15),
`ip_h264_inter.rs` (9), `ip_h264_dpb.rs` (6), `ip_h264_accel.rs` (13)
and `ip_h264_dec.rs` (55: the full build's end-to-end, CABAC, 8x8,
weights, scaling, B-slice, refusal and fault tests and the Baseline
build's), the Baseline corpus above, the 12 tests `cargo test --release
--test rv64_soc` runs and `h264_streams_decode_through_the_gpu` of
`tests/ip_gpu2d.rs`, all passing. One of `rv64_soc`'s,
`the_two_engines_agree_on_the_whole_system`, failed after the neighbour
registers' change: it compares every net on both simulation engines
except a loop index named i, j or k, and `h264_intra`'s byte choices
counted with `fk`, which read 8 on one engine and 0 on the other at
clock 0. It is `k` now (`be56f8c6`); the design does not read it and the
netlist is the same. Each change was held
to a planted fault, one at a time, and every one failed a test:

| change | fault | caught by | would not catch |
|---|---|---|---|
| sixteen bits | the column pass's results at fifteen bits | `residual_matches_8_5_for_every_kind`, `…_8_5_13_…` | a fifteen-bit Hadamard result passes both residual tests and the dumps, and must: with flat weights 8-322 makes dcY 2.5 f at qP 0, so a conforming f is under 13 107 and never needs the sixteenth bit. Only a scaling matrix with a (0, 0) weight under 16 reaches it, and no test draws one. A stream that breaks the constraints decodes differently from the twenty-bit design, which the standard leaves open |
| zero flags | I_PCM blocks not marked (stale flags) | the residual test, the dumps, `recon_decodes_pictures_through_the_sdram_port` | |
| no `coded` | a level read whatever its block's mask | all four of those | |
| empty 8x8 quarters | the old one-cycle step without the four writes | `residual_matches_8_5_13_…`, the dumps | |
| slot enables | slot 1 written with slot 0's enable | the dumps, the SDRAM test | |
| neighbour bytes | `cg`'s inner corner one byte off | `intra_constructs_pictures_as_8_3_says`, the dumps, the SDRAM test | a reset value: every byte is written before it is read |
| | `colb_cr`'s two words swapped | the intra test, the dumps | |
| line buffer regions | Cb's and Cr's regions one | the intra test, the dumps | Cb and Cr swapped consistently, which is not a fault |
| `h264_itrans4` registers | row 2 written at row 1 | both residual tests, the dumps | |
| chroma DC levels | Cr's second level written at the first's position | both residual tests, the dumps | |
| descriptor | last_row against the width | the four end-to-end recon tests | |
| corners | Cb's corner a word early | the intra test alone: the dumps pass (only chroma plane prediction, 8-144, reads p[-1, -1]; a reading) | |
| emission | the rows above's y as 8..11 | `deblock_filters_pictures_as_8_7_says`, the dumps, the SDRAM test | |
| token fields | FilterOffsetA and B swapped | `recon_keeps_within_the_720p30_budget`, the SDRAM test; the dumps pass (whether their streams have offsets was not looked at) | |
| parser context | a chroma block's TotalCoeff stored as the fill value | four parser tests | the elements before the first `clear_mb`, which nothing reads |
| parser fields (reverted) | frame_num one more | four parser tests | |

What is left, measured above and not done: `h264_intra`'s prediction
choice (some 600 lookup tables by the netlist split) and its plane
setup (some 600), the gather's choice (some 280); the deblocker's
filter (723) and its two rotations (some 270); `h264_parse`'s CAVLC
block (1 196), its token register and next state (some 550 and 390,
written by every state, which this round's change does not fit), and
the parser's other fields written in more than one place;
`h264_inter` 3 741, `h264_dpb` 2 687 and `h264_mvpred` 1 712, which
this round did not look at, and which may hold registers written the
same way.

## Resources

`reticle fpga <files> --top <top> --device xc7a100t-fgg484 --speed-grade 2
--report`, the default (`vivado`) memory mapping, measured on the mapped
netlist:

| | `h264_dpb` alone | `h264_dec`, everything | of the XC7A100T |
|---|---|---|---|
| LUT6 | 2 826 | 42 107 (66 %) | 63 400 |
| flip-flops | 814 | 12 795 | 126 800 |
| `CARRY4` | 173 | 3 457 | |
| `MUXF7` / `MUXF8` | 33 / 10 | 1 308 / 254 | |
| distributed RAM | 13 `RAM32M`, 2 `RAM32X1D` | 96 `RAM32M`, 10 `RAM32X1D`, 69 `RAM64M`, 3 `RAM64X1D` | |
| block RAM | none | 21 `RAMB36E1`, 6 `RAMB18E1` | 135 `RAMB36` |
| `DSP48E1` | none | 21 | 240 |
| mapped logic depth | 10 | 10 | |

**That table is the decoder as it was first joined**, before CABAC, the
8x8 tools and weighted prediction. Mapped again on 2 December 2026 the
same way (`--report`, `--top h264_dec`, no harness), as it stood before
weighted prediction and with it:

| `h264_dec` | LUT6 | flip-flops | `CARRY4` | `MUXF7` / `MUXF8` | block RAM | `DSP48E1` | mapped depth |
|---|---|---|---|---|---|---|---|
| before weighted prediction | 45 849 (72 %) | 14 363 | 3 250 | 1 601 / 360 | 24 `RAMB36E1`, 7 `RAMB18E1` | 21 | 10 |
| with it | 46 191 (73 %) | 14 749 | 3 341 | 1 621 / 363 | 24 `RAMB36E1`, 7 `RAMB18E1` | 21 | 10 |
| and with scaling matrices | 46 853 (74 %) | 14 972 | 3 380 | 1 591 / 347 | 26 `RAMB36E1`, 6 `RAMB18E1` | 21 | 10 |

**With B slices** (3 December 2026), mapped the same way:

| `h264_dec` | LUT6 | flip-flops | `CARRY4` | `MUXF7` / `MUXF8` | block RAM | `DSP48E1` | mapped depth |
|---|---|---|---|---|---|---|---|
| with B slices (CAVLC, spatial direct) | 53 563 (84 %) | 17 413 | 3 645 | 1 766 / 407 | 34 `RAMB36E1`, 8 `RAMB18E1` | 21 | 10 |

**B slices are 6 710 lookup tables, 2 441 flip-flops and ten block
RAMs, and the decoder is now 84 % of the part's lookup tables**, where
it was 74 %. By stage, each mapped alone before and after (their
READMEs have the rows):

| stage | lookup tables before | after | added | what |
|---|---|---|---|---|
| `h264_dpb` | 2 877 | 4 204 | 1 327 | list 1, the B initial lists, the scale factors |
| `h264_mvpred` | 2 438 | 3 882 | 1 444 | both lists' motion, spatial direct; eight `RAMB36E1` of colZeroFlag |
| `h264_inter` | 6 004 | 7 515 | 1 511 | a second vector bank, two-list tasks, the scratch buffer, the second product |
| `h264_recon` | 23 949 | 26 080 | 2 131 | list 1's vectors and the four-way comparison of boundary strengths, in `h264_tokin` |

The four sum to 6 413; the whole grew by 6 710, and where the other 300
are was not looked into. **`h264_recon`'s share is the largest and the
least considered**: list 1's sixteen vectors are 528 more flip-flops
read through sixteen-way multiplexers on both sides of four
comparators, all in one cycle a segment, where the stage has thirty-two
cycles of the same work a macroblock and could share one comparator
over two. That is the first place to take lookup tables back, and it
was not done. Not placed or routed: the whole decoder has no routed
figure (*Timing*), and at 84 % it has less room than when that section
doubted it would close.

**That share was taken back the same day.** `h264_tokin`'s vectors of
both lists are two distributed RAMs with two read ports, the two sides
of an edge, and a bit a block for "has a vector", where they were 1 056
flip-flops behind sixteen-way multiplexers (528 of them from before B
slices). Mapped again:

| | LUT6 before B | first B version | now | B slices cost |
|---|---|---|---|---|
| `h264_recon` alone | 23 949 | 26 080 | 23 527 | −422 |
| `h264_dec` | 46 853 | 53 563 | **50 947 (80 %)** | **4 094** |

with 16 373 flip-flops and the same block RAMs. The comparison itself
was not shared over two cycles: the storage was the cost, not the four
comparators. Two more things were tried and gave nothing, so they are
not in: `h264_dpb`'s order-count comparisons written once and shared
(4 218 against 4 204: the flow had already shared them), and
`h264_mvpred`'s colZero test without adders (3 880 against 3 882, kept
because it reads better). `h264_dpb`'s DistScaleFactor is already one
serial divider and one serial multiplier, used once a pair a slice.
What is left of B's cost is `h264_inter` 1 511, `h264_mvpred` 1 444 and
`h264_dpb` 1 327; the next candidate is `h264_dpb`'s second list of
seventeen registers with three sources each, which one working list
and a plain copy would replace, and it was not done.

Scaling matrices are **662 lookup tables, 223 flip-flops and two block
RAMs** (the lists' store, and the SPS store grown past a `RAMB18E1`),
and no DSP block; the two stages mapped alone grow by 274 and 325 (their
READMEs).

In the decoder the weights of weighted prediction are **342 lookup
tables and 386 flip-flops**, and no DSP block; `h264_inter` mapped alone grows by 828
(its README), and why the whole grows by less was not looked into. The
3 742 lookup tables between the first table and the "before" row are
not this change's: CABAC and the 8x8 tools landed, and the flow moved,
without this table being measured again, and which of them accounts for
how much was not measured either. Neither row was placed or routed: the
whole decoder still has no routed figure (*Timing*).

**`h264_dpb` with B slices' lists** (3 December 2026), behind
`testdata/ip/h264_dpb_fpga.v` both times, the harness's own flip-flops
included, mapped and routed the same day with the same flow:

| `h264_dpb` | LUT6 | flip-flops | `CARRY4` | `MUXF7` / `MUXF8` | block RAM | routed, default seed |
|---|---|---|---|---|---|---|
| before | 2 877 | 1 047 | 173 | 49 / 10 | none | 8.36 ns |
| with list 1 and the scale factors | 4 204 | 1 457 | 249 | 90 / 32 | 1 `RAMB18E1` | 7.77 ns |

**1 327 lookup tables and 410 flip-flops**: the second list's seventeen
registers with their three sources, sixteen-way selections of both lists
for `out_tok_pic` and for the scale factors, two 33-bit subtractions of
order counts, and the divider and multiplier, which are a subtractor and
an adder used fifteen and eight times. The table of 256 factors is the
block RAM; it is read without a clock, and the flow made a block RAM of
it here because the harness registers what it reads — behind
`h264_inter`, which puts logic between the read and its register, it
may be distributed RAM instead. The two routed figures are one seed
each: both close, and the difference between them is not a measurement.
The second build's 247 474 set bits all decode back, none unexplained.

`h264_dpb`'s logic is mostly comparators: the FrameNumWrap subtractor and
its uses, the 32-bit order counts, the list's seventeen entries each
loadable from three places. Its 16 x {16, 4, 32} bits of per-slot numbers
and its 32 stored MMCOs are the distributed RAM. Most of the way from
the 4 263 LUTs of the first version to this was two things: the list as seventeen registers
instead of one 85-bit vector indexed by `5 * i` (which the flow builds
as shifters over the whole vector), and the slots' numbers given one
write port each so that they map to RAM and not to 832 flip-flops.

Of the whole, `h264_recon` is some 24 000 LUTs, `h264_parse` 7 800,
`h264_inter` 5 100, `h264_mvpred` 2 400 (their own READMEs), and
`h264_dpb` 2 800. (Figures of the first table's date; `h264_inter` alone
is 6 000 with the weights.)

**The whole decoder needs more of the die than the flow loads by
default.** Placed with four pins, the flow loads the fabric around those
pins, which holds 3 000 carry sites, and refused: "the design needs 3462
`carry` site(s) and the part has 3000". `--region 0,0,400,400
--max-pips 90000000` loads the whole XC7A100T, which takes 5 GB.

*Corrected 3 December 2026.* The flow now grows the region it loads to
fit the design, here to the whole die, and neither option is needed
(`docs/fpga-xray.md`, "The whole die, when the design needs it"). The
refusal quoted said "the part has 3000" of a part with 15 850.

## Timing

Target: 100 MHz. The figures are the flow's own model of Vivado's timer
at speed grade 2 (`--timing-driven`), not Vivado's and not a part's.

**The whole decoder routes at 9.94 and 10.14 ns on seeds 1 and 2, where
it was 18.36** (4 December 2026, the sources as at `8522d4ca`, 9.0 ns
asked; *The seed table*, below). One seed is under 10 ns and the other
has four endpoints over it, all one path of `h264_mvpred`'s.

*What this paragraph said on 3 December, from one seed of one netlist:*
"The whole decoder routes at 12.60 ns, where it was 18.36: it does not
make 100 MHz, by 2.6 ns, and what is left is one path of the parser's and
the size of the design." The parser's path was shortened the same night
(the Exp-Golomb read in three phases, `1aa01b34`), and the 65 endpoints
of every other block that were a few tenths over 10 ns are under it at
both seeds now. How much of that is the RTL, how much the flow (master's
at `5e2e9972`, not `feat/xc7-flow-speed`'s) and how much the seed was not
separated: see the table.

`testdata/ip/h264_dec_fpga.v` behind the four pins of
`testdata/ip/h264_dec_fpga_9ns.xdc` — **asked for 9.0 ns**, because the
flow stops improving once it meets its period — with `--timing-driven
--place-rounds best` and no `--region`, on the flow of
`feat/xc7-flow-speed` at `c73c8546`. The flow loads the whole die of its
own accord (the box round the pins has 3 000 carry sites and the design
wants 4 350 with room to route):

```sh
reticle fpga testdata/ip/h264_dec_fpga.v ip/memory/sdram_burst/rtl/frame_addr.v \
    ip/video/h264_parse/rtl/*.v ip/video/h264_inter/rtl/*.v \
    ip/video/h264_recon/rtl/*.v ip/video/h264_dec/rtl/*.v \
    --top h264_dec_fpga --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints testdata/ip/h264_dec_fpga_9ns.xdc --place-seed 1 \
    --place-rounds best --bitstream dec.bit --timing-endpoints dec.endpoints
```

| | before (2 December; `docs/fpga-xray.md`) | 3 December, seed 1 |
|---|---|---|
| the design | before B slices, 49 426 lookup tables with the harness | with B slices and this branch's changes as of `70460615`, 49 574 |
| asked | 10 ns | 9.0 ns |
| signals routed | 80 693 of 80 693 | 88 598 of 88 598 |
| **routed estimate** | **18.36 ns** | **12.60 ns** |
| endpoints over 10 ns | not counted | 114 |
| bits set | 3 305 936 | 3 323 618 |
| the build | 4 975 s elapsed, 6.98 GB | 1 521 s elapsed, 7.57 GB |

For the 3 December build **every one of its 3 323 618 set bits decoded
back, over 17 580 tiles, with none unexplained and no tile without a
segbits file, and the interconnect arcs those bits select are exactly
the ones the router chose** and the block RAM ties added.

*That build's netlist is one commit off what is committed*: it has the
bit reader's byte path, which was taken out again afterwards for its 418
lookup tables (`ip/video/h264_parse/README.md`, *Timing*). The decoder
as committed maps at **49 114 lookup tables without the harness, 77 % of
the part, where this branch started at 50 947, 80 %**, both mapped by
this build of the flow: `h264_recon` gave back 1 842 alone (its README,
*Resources*) and the parser's three registers cost 10 alone; what the
token queue is of the difference was not measured apart. Twelve `DSP48E1` fewer (9 for 21) and
three block RAMs more (37 `RAMB36E1` and 9 `RAMB18E1` for 34 and 8).

### The seed table

The command above at each seed, 9.0 ns asked. Rows marked *quoted* are
from a commit message of this branch and were not kept as a log; every
other figure is from the build's own report. Commits are named by their
hashes on `wip/h264-timing` as it was pushed on 3 December; the work was
rebased since, so the same sources have other hashes on `master`.

| sources | what changed | seed 1 | seed 2 | latest endpoints |
|---|---|---|---|---|
| `70460615` and the bit reader's byte path, 3 December | (the build above) | **12.60 ns**, 114 endpoints over 10 | 12.05 ns (*quoted*, the message of `1aa01b34`) | the bit reader into `uev`, `sev` |
| `1aa01b34` | an Exp-Golomb read in three phases | 10.96 ns (*quoted*, the message of `8522d4ca`) | not run | the macroblock kind into `sub_mb_type`'s range check |
| **`8522d4ca`**, 4 December | `sub_mb_type`'s range as two orderings | **9.94 ns**, 279 endpoints over 9.0, **none over 10** | **10.14 ns**, 613 over 9.0, **4 over 10** | `h264_mvpred`: `p_direct` (seed 1) or `p_part` (seed 2) into `na` to `nd` and `cz_acc` |
| the commit after it, 4 December | `h264_mvpred`'s partition geometry a register | **10.08 ns**, 437 over 9.0, 1 over 10 | **10.16 ns**, 957 over 9.0, 4 over 10 | the parser's bit window into `h264_cavlc`'s latched decode (`d_tz`, `d_signs`, `d_ctv`); one `h264_residual` path into a multiplier |
| that and one more, 4 December, **reverted** | `h264_cavlc`'s trailing-ones signs from the latched token length | 11.02 ns, 774 over 9.0, 61 over 10 | 10.79 ns, 666 over 9.0, 55 over 10 | the token queue's valid into the bit reader's window; `h264_tokin`'s state into its mask; the harness's reset |
| **`master` at `ab1ca62e`**, 6 December | temporal direct (`cee950e0`), CABAC B slices (`ec9451c6`), and the flow's DSP active-low reset fix (`85efd3d1`, `e89849b4`) | **11.46 ns**, 1 174 over 9.0, 243 over 10, **none over 12** | **11.49 ns**, 1 053 over 9.0, 192 over 10, 2 over 11, **none over 12** (run 8 December, `master` at `db0ccfb3`: the flow's own code differs from `ab1ca62e` only in the command line's output check and the single-pad IO tiles' serialisers) | the parser's macroblock kind (`kind_q`) and sub_mb_types (`sub4_q`) into the enables of its own registers (`err_code_q`, `resw_q`, `scl_code_q`, `scl_i_q`) |
| **`68af2f1b`**, 9 December | `h264_parse`'s which-lists-a-partition-uses a register (`use_q`), not a decode of `kind_q` and `sub4_q` | **11.46 ns**, 1 860 over 9.0, 135 over 10, 5 over 11, **none over 12**; the parser's latest 11.05 | **11.10 ns**, 1 759 over 9.0, 213 over 10, 3 over 11, **none over 12** | seed 1: `h264_deblock`'s `s3_k` (99 sinks) into `pb`, one connection of 9.63 ns over 40 tiles; then the parser's partition and list (`lst_q`, `part_q`) into the enables of `tok_q` and `err_code_q`. Seed 2: those parser paths |
| **`2e1f16ad`**, 9 December (this worktree's hash) | `h264_deblock`'s `s3_k` four kept copies, one for each row it writes back into | **10.99 ns**, 1 587 over 9.0, 378 over 10, **none over 11**; `h264_deblock`'s latest 10.48 | **11.62 ns**, 1 800 over 9.0, 438 over 10, 34 over 11, **none over 12**; `h264_deblock`'s latest 10.70 | both seeds: the parser's `st_q` (seed 1) or `lst_q` (seed 2) through five lookup tables and a wide multiplexer into `tok_q`'s enable, one connection of 72 or 79 tiles; `s3_k` is in no late path |

**The decoder with B slices: 11.46 ns, which meets 12.00 ns (83.33
MHz) by 0.54 ns on one seed** (*run*, 6 December 2026: the command
above at seed 1, 9.0 ns asked, with `--output-dir` to a scratch
directory, on a release binary of the same commit, `master` at
`ab1ca62e`). The file list still covers every source: the globs take
every file of the four `rtl/` directories, a superset of what the four
`reticle.ip` manifests list, and the build elaborated with no `I0034`.
From the build's own report: **92 401 of 92 401 signals routed**;
56 456 lookup tables before the `LUT6_2` pairing (harness included, and
the 4 464 the carry pass adds, 3 363 buffers and 1 101 constants — that
pass runs first), 75 686 instances placed; the placement kept round 2's
(22.21 ns estimated, against 23.39, 30.41 and 29.50 for rounds 0, 1 and
3). **Every one of the 3 478 796 set bits decoded back, over 18 032
tiles, with 0 unexplained, no tile without a segbits file and no frame
with a wrong ECC, and the interconnect arcs those bits select are
exactly the ones the router chose** and the block RAM ties added. 1 997
s elapsed, 6.76 GB at the most (VmHWM, polled from `/proc` every 5 s),
started at a load of 44 on a shared machine, so the time says little
about the flow.

Counted from its `--timing-endpoints` file (54 901 endpoints; the
counts over 9.0 agree with the report's own "1174 late"): **1 174 over
9.0 ns, 243 over 10, 27 over 11, none over 12.** By the block a path
starts in and the one it ends in, the 243 over 10:

| from → to | over 10 | latest |
|---|---|---|
| `h264_parse` → itself | 208 (26 over 11) | **11.46 ns**, `sub4_q` into `err_code_q`'s enable; 11.40 `kind_q` into `resw_q`'s; 11.12 into `scl_code_q`'s |
| `h264_parse` → `h264_cabac` | 17 | 10.79, `sub4_q` into the line buffer's write enable |
| `h264_inter` → itself | 10 | 10.38, the tag RAM into `rq_n` |
| `h264_mvpred` → itself | 3 | 10.39, `state` into `ce_acc` |
| `h264_parse` → `h264_cavlc` | 3 | 10.37, `kind_q` into `st_q`'s enable |
| `h264_deblock` → itself | 1 | 10.06 |
| `h264_mvpred` → `h264_dpb` | 1 | 10.06, `oq0` into `q0` |

Every other pair is under 10: `h264_residual` 9.82 (130 over 9.0),
`h264_dpb` 9.98 (62), `h264_tokin` 9.62 (51), the harness's reset into
`h264_cabac` 9.32 (13), the token queue into the parser 9.41 (3). The
latest path is eight lookup tables from `sub4_q` (at 83,54) to
`err_code_q`'s enable, under a nanosecond of it logic; two of its nine
connections cross 72 and 75 tiles at 2.24 and 2.21 ns. That much was
read from the endpoint file; what the eight tables compute was not
traced into the source. **So the 1.38 ns this build is later than the last
kept netlist's seed 1 (10.08) is nearly all the parser's** — 228 of the
243 endpoints over 10 start in it, from the macroblock kind and the
sub_mb_types into its own enables — not spread over the blocks. What made it later was not separated: the
netlist is two features larger and the flow is newer, and this is one
seed of one netlist.

**Seed 2 agrees: 11.49 ns, 0.51 ns inside 12.00** (*run*, 8 December
2026, the same command at `--place-seed 2`, on a release binary of
`master` at `db0ccfb3`, the RTL of the decoder unchanged from
`ab1ca62e`; started at a load of 6, alone). 92 401 of 92 401 signals
routed; **every one of the 3 480 792 set bits decoded back, over 17 963
tiles, 0 unexplained, no tile without a segbits file, no frame with a
wrong ECC, and the arcs exactly the router's** and the block RAM ties;
every one of the 19 122 global clock pins on the clock network. 56 456
lookup tables, the same count; round 2's placement kept again (22.17
ns estimated). 1 751 s, 6.77 GB at the most. From its endpoint file:
1 053 over 9.0 ns, 192 over 10, 2 over 11, none over 12; 168 of the 192
start in the parser, 13 in `h264_mvpred`, 11 in `h264_inter`. The latest
are the same two as seed 1's: `err_code_q`'s enable at 11.49 and
`resw_q`'s at 11.48; then nothing until `idr_q`'s at 11.00. **So the
parser's enables are the decoder's limit on both seeds**, and 83.33 MHz
holds on both with about half a nanosecond; shortening those two paths
is where any more margin would come from.

**With which lists each partition uses kept in a register, the parser's
latest is 11.05 and 11.10 ns, and the decoder 11.46 and 11.10** (*run*,
9 December 2026, the command above at `--place-seed 1` and `2`, on a
release binary of this branch at `68af2f1b`, the flow's code that of
`84220ad3`; started at loads of 14 and 21 with other work running, 4 390
and 2 919 s, 6.96 and 6.85 GB at the most). Whether partition `part_q`
uses list `lst_q` was decoded every cycle from `kind_q`, `sub4_q` and the
partitions' lists, in front of `rt` and so of `reads`, `go` and every
state's enable; `use_q`, eight bits written by mb_type and by each
sub_mb_type, now holds it, and the decode is a choice among its bits
(`perf(ip): h264_parse keeps which lists each partition uses in a
register`; four flip-flop bits more in `reticle synth`'s count, 2 942
for 2 938, and 56 377 lookup tables before the `LUT6_2` pairing for
56 456). `tests/ip_h264_parse.rs` and `tests/ip_h264_dec.rs` pass
unchanged, and the parser's two B-slice tests fail if a B_8x8's lists
are written wrong into `use_q`.

| | seed 1, before → after | seed 2, before → after |
|---|---|---|
| the decoder's latest | 11.46 → **11.46** ns | 11.49 → **11.10** ns |
| the parser's latest, into itself | 11.46 → 11.05 | 11.49 → 11.10 |
| `err_code_q`'s enable | 11.46 → 10.67 | 11.49 → 10.14 (from `ap_qp`) |
| `resw_q`'s enable | 11.40 → 9.72 | 11.48 → 9.87 |
| endpoints over 10 starting in the parser (itself and `h264_cabac`) | 228 → 78 | 168 → 171 |
| endpoints over 9.0 / 10 / 11 / 12 | 1 174 / 243 / 27 / 0 → 1 860 / 135 / 5 / 0 | 1 053 / 192 / 2 / 0 → 1 759 / 213 / 3 / 0 |

Both builds routed every signal, 92 331 of 92 331, and every one of the
19 125 clock pins on the global clock network; **every set bit decoded
back — 3 594 352 over 18 001 tiles at seed 1, 3 549 754 over 17 954 at
seed 2 — with 0 unexplained, no tile without a segbits file and no
frame with a wrong ECC, and the arcs exactly the router's** and the
block RAM ties added. Round 2's placement was kept at both (19.05 and
19.85 ns estimated).

So the paths this was aimed at are shorter on both seeds, by 0.8 ns
and more for `err_code_q` and 1.6 ns for `resw_q`, and seed 2 has 0.90
ns inside 12.00 where it had 0.51. **Seed 1's figure did not move**:
its latest is now `h264_deblock`'s, `s3_k` into `pb`, two lookup tables
whose first input crosses 40 tiles in 9.63 ns from a register of 99
sinks — a placement of that seed's, not logic depth (`h264_deblock`'s
latest at this seed was 10.06 before). The parser's own latest is now the
partition and list registers (`part_q`, `lst_q`) through `use_q`'s
choice, `rt`, `reads` and `go` into the enables of `tok_q` and
`err_code_q`, seven lookup tables and a wide multiplexer at seed 2: what is left in the parser
is `go` itself, which every state's writes hang on. More endpoints are
over 9.0 than before at both seeds, and fewer over 10 at seed 1; what
the placer made of the change below 10 ns was not separated from the
seed.

**With `s3_k` in four copies, `h264_deblock` is off the top at both
seeds, and the decoder as a whole is no faster: 10.99 and 11.62 ns,
where it was 11.46 and 11.10** (*run*, 9 December 2026, the command
above at `--place-seed 1` and `2`, on a release binary of this
worktree at `2e1f16ad`, the flow's code that of `b8bcd268`; one build
at a time under `nice`, started at loads of 13 and 14 with other work
running, 2 366 and 2 512 s, 6.81 and 6.82 GB at the most — `VmHWM`
polled every 5 s). `s3_k`, the count of how far a line has turned
since it was taken, was one 3-bit register read by the 99 lookup
tables of the write-back decode; each row of Q, P and L now decodes
from its own copy, `(* keep *)` so that synthesis does not merge them
(`src/synth/keep.rs`: a kept register is "not merged into another
register"; the flow's own fan-out copying, `src/fpga/xray/replicate.rs`,
starts at 221 readers, so it never touched this one). The copies are in
the routed netlist, twelve flip-flops for three. `reticle synth --lut 6`
of `h264_deblock` alone: 6 357 lookup tables for 6 271 — the decode is
now made four times — and 53 flip-flop cells for 50. 56 402 lookup
tables before the `LUT6_2` pairing for 56 377. `tests/ip_h264_recon.rs`
(12, among them `deblock_filters_pictures_as_8_7_says`) and
`tests/ip_h264_dec.rs` (44) pass unchanged; the copies always hold the
same value, so neither would notice a row wired to another row's copy.

| | seed 1, before → after | seed 2, before → after |
|---|---|---|
| the decoder's latest | 11.46 → **10.99** ns | 11.10 → **11.62** ns |
| `h264_deblock`'s latest | 11.46 (`s3_k` into `pb`) → 10.48 (into `qb`) | not recorded → 10.70 (into `s3_out`) |
| endpoints over 9.0 / 10 / 11 / 12 | 1 860 / 135 / 5 / 0 → 1 587 / 378 / 0 / 0 | 1 759 / 213 / 3 / 0 → 1 800 / 438 / 34 / 0 |
| endpoints over 10 starting in the parser | — → 344 of 378 | — → 353 of 438 |

Both builds routed every signal, 92 356 of 92 356, and every one of the
19 129 clock pins on the global clock network; **every set bit decoded
back — 3 543 972 over 18 037 tiles at seed 1, 3 538 036 over 17 979 at
seed 2 — with 0 unexplained, no tile without a segbits file and no
frame with a wrong ECC, and the arcs exactly the router's** and the
block RAM ties added. Round 2's placement was kept at both (20.60 and
21.31 ns estimated).

So the path this was for is gone: no `s3_k` connection is in a late
path, and seed 1 meets 12.00 ns by 1.01 ns where it had 0.54. But the
latest at both seeds is now the parser's, `tok_q`'s enable through the
same chain of lookup tables as before (`$lut62349`, `$lut67823` and the
wide multiplexer at both), whose one long connection crosses 72 tiles at
seed 1 and 79 at seed 2; seed 2 is 0.52 ns later than before on a path
this change does not touch. Two seeds a side do not separate that from
the placer's spread (the region measurement in `examples/n64/README.md`
needed four a side), so **what this is measured to do is take
`h264_deblock` off the top, not make the decoder faster**; both seeds
still meet 12.00 ns, the worse by 0.38. It was kept for that, at 86
lookup tables; reverting it is the one commit. What would move the
decoder now is the parser's `go` into `tok_q`'s enable, as above.

The two builds of `8522d4ca` were made on 4 December 2026 with a binary
of `origin/master` at `5e2e9972` (the branch rebased onto it, nothing of
the flow changed), on a machine shared with other work at a load of 35
to 160, so their elapsed times say nothing about the flow: 3 101 and
2 871 s, 6.70 GB at the most, both. Both routed every signal (87 938 of
87 938), placed 53 330 lookup tables (with the harness and the 4 267 the
flow adds for carry chains), and **every set bit decoded back — 3 280 032
over 17 286 tiles at seed 1, 3 298 194 over 17 565 at seed 2 — with none
unexplained, no tile without a segbits file and no frame with a wrong
ECC, and the interconnect arcs those bits select are exactly the ones
the router chose** and the block RAM ties added.

**The ignored multi-stream tests, run on the same sources** (they were
running when the work stopped on 3 December, with no result):
`dec_decodes_every_baseline_stream`, 29 streams, 183 frames, every one
matching ffmpeg's; `dec_decodes_every_weighted_stream`, 8 streams, 40
frames, every one matching. Both again on 4 December with
`h264_mvpred`'s change and the reverted `h264_cavlc` one in: the same.
`tests/ip_h264_parse.rs`'s `h264_parse_matches_the_model_on_whole_streams`
(the streams of `testdata/ip/h264/` against the model run there and
then; it reported on 61 of the 67 files) passed with the `h264_cavlc` change
in and again without it.

Their endpoints over 9.0 ns, by the block a path starts in and the block
it ends in (the latest, and how many):

| from → to | seed 1 | seed 2 |
|---|---|---|
| `h264_mvpred` → itself | **9.94 ns**, 116 | **10.14 ns**, 157 (4 over 10) |
| `h264_inter` → itself (`u_plane` to `t_r1`, `lr2` to `q_h`, the tag RAM to `rq_n`) | 9.71, 43 | 9.84, 52 |
| `h264_recon` → itself (`h264_itrans8`'s `s` to `yq`, the 4x4 transform into a multiplier) | 9.67, 104 | 9.72, 102 |
| `h264_parse` → itself (seed 1: the bit window into `h264_cavlc`'s `d_signs`; seed 2: `ap_qp` into `err_code_q`'s enable) | 9.71, 13 | 9.49, 31 |
| the token queue → `h264_parse` (`parse_out.v1` into `rq_cat`'s enable) | none | 9.71, 156 |
| the harness's reset → `h264_recon` | none | 9.64, 95 |
| `h264_dpb` → itself | 9.12, 3 | 9.38, 20 |

`h264_mvpred`'s path at seed 2, the latest: `p_part` through six lookup
tables and three wide multiplexers into `nd`. 1.5 ns of it is logic and
0.4 the register's clock to output; the rest is seven connections of
0.8 to 1.9 ns, between rows 131 and 179. Read from the source (not
traced cell by cell), it is the partition's geometry — the
sub-macroblock shape `p_part` picks, the macroblock kind's decode, the
corner — then the neighbour's place, then the choice among the row
above, the left column and the current macroblock.

**With the geometry a register (*perf(ip): h264_mvpred's partition geometry is a register written with the partition*) that path is gone, and the
whole is no faster.** `h264_mvpred` has no endpoint over 9.0 ns at seed
1 and seven at seed 2, the latest 9.29. What is latest now is the
parser's bit window into the decode `h264_cavlc` latches from it — the
coeff_token table and the shift to the trailing ones' signs (`d_signs`,
`d_ctv`), total_zeros (`d_tz`) — at 10.08 and 10.16 ns, with
`h264_residual`'s 4x4 transform into a multiplier at 10.03 and the
parser's own enables (`part_q` and `sub4_q` into `rq_*`, `ap_qp` into
`err_code_q`) within a tenth of 10. Those are the same paths
`ip/video/h264_parse/README.md` has the parser alone ending on, a few
tenths later here. These two builds, and the two reverted ones below,
were made with the flow fix now on `master` as `ce4bb5df` picked onto
the branch (as `ba2e42e0`, before it landed): a flip-flop beside an
unread carry lane, `docs/fpga-xray.md`, which by its account acts only
where such a flip-flop reads another lane's sum. 88 015 of 88 015
signals routed, 53 291 lookup tables placed, and every set bit decoded back with none
unexplained — 3 302 950 over 17 443 tiles at seed 1, 3 256 996 over
17 269 at seed 2 — the arcs exactly the router's and the block RAM
ties'. 3 812 and 2 642 s, 6.70 GB at the most.

So **the decoder routes at about 10.1 ns on both seeds, whichever of
these two netlists**: 99 MHz, not 100, with the last tenth spread over
the parser's table lookups and one transform path rather than in one
place.

**The next change was tried and is not in.** `h264_cavlc` took the three
signs after coeff_token from the token's length and the window as
latched, instead of shifting the window by the table's length in the
cycle it decodes it (no cycle added; `tests/ip_h264_parse.rs`, the whole
`tests/ip_h264_dec.rs` and both of its ignored multi-stream tests
passed with it). It did what it was for — `h264_cavlc`'s latest endpoint
at seed 2 was 9.48 ns — and **the whole routed later at both seeds,
11.02 and 10.79 ns**, on paths it does not touch: the token queue's
valid (`parse_out.v1`) into the bit reader's window, 14 endpoints over
10 at seed 1; `h264_tokin`'s state into its mask, 46; the harness's
reset into `h264_intra`, 37 at seed 2. The placement each build kept
was estimated later too (22.16 and 20.46 ns, where the build before kept
20.48 and 18.23), so the placer did worse, not only the router. Two seeds of each
netlist cannot say whether 23 flip-flops more and a shift moved made the
placement harder or the placer was unlucky twice; it was reverted
rather than kept on the strength of the one path it removed. Both
builds routed every signal (87 946) and decoded back whole, 3 299 788
and 3 259 450 set bits with none unexplained, the arcs the router's;
3 972 and 5 255 s.

**The late endpoints of the 12.60 ns build, by block and by interface between blocks.** Every
endpoint over the 9.0 asked, 1 768 of them, by the block its path starts
in and the block it ends in:

| from | to | endpoints over 9.0 | over 10.0 | latest |
|---|---|---|---|---|
| `h264_parse`'s bit reader | `h264_parse` (`uev`, `sev`) | 50 | 49 | **12.60 ns** |
| the bit reader | `h264_cavlc` | 30 | 5 | 10.79 ns |
| `h264_recon`'s `h264_residual` | itself (`h264_itrans8`'s chain and column) | 199 | 21 | 10.57 ns |
| `h264_deblock` | itself (`ix_left`, `ix_top`) | 45 | 8 | 10.48 ns |
| `h264_inter` | itself | 82 | 11 | 10.47 ns |
| `h264_mvpred` | itself | 156 | 3 | 10.41 ns |
| `h264_parse` | `h264_cabac` | 98 | 9 | 10.39 ns |
| `h264_parse` | itself (enables off the state's decode) | 906 | 5 | 10.22 ns |
| `h264_dpb` | itself (`poc_lsb` to `msb`) | 34 | 3 | 10.09 ns |
| **the token queue** | **`h264_parse`** | 141 | **none** | 9.94 ns |
| **`h264_mvpred`** | **the token queue** | 2 | **none** | 9.34 ns |
| the harness's reset | `h264_deblock`, `h264_parse` | 16 | none | 9.25 ns |
| nine more, inside `h264_cabac` and `h264_tokin` | | 9 | none | 9.98 ns |

**No path between two blocks is over 10 ns.** The only interface on the
list at all is the one the token queue (`h264_tok_slice`) was put on —
the parser's "may I send" — and it now ends at a flip-flop of the queue:
9.94 ns into the parser, 9.34 from `h264_mvpred`. Nothing from
`h264_mvpred` to `h264_dpb`, from `h264_dpb` to the fork, between
`h264_recon` and `h264_inter`, or from `h264_dpb`'s lists to either, is
within a nanosecond of the period asked. So **the register stages this
section expected to need at the block boundaries are not what is
missing**, and none but that one was added.

**What is over 10 ns is of two kinds.**

- *One path of the parser's, alone above 10.8.* The window register to
  the leading-zero count to the selected Exp-Golomb field into `uev` and
  `sev`: nine lookup tables, 1.0 ns of logic, and **four connections of
  2.3, 2.1, 1.2 and 2.2 ns** — the tables of one path placed at rows 93,
  138, 129, 180, 148 and 88. Alone, in under a third of the die, the
  same path is 9.1 to 9.8 ns (the parser's README). It is the path that
  block's *Timing* has ended on since its eighth round, and here the
  placer has the whole die to spread it over.
- *Everything else, 65 endpoints between 10.0 and 10.8*, in every block
  at once, each block's own latest path a few tenths to a nanosecond and
  a half longer than it routes alone (`h264_recon` 8.6 to 9.0 alone,
  10.6 here; `h264_inter` 8.7, 10.5; `h264_mvpred` 8.2 to 8.5, 10.4;
  `h264_dpb` 8.1, 10.1 — each alone at 9.0 asked, one seed or two, every
  bit decoded and the arcs the router's). That is what 77 % of the
  part costs: the mean routed connection of 20 to 40 tiles is 1.8 ns.

**What would bring it under 10 ns, in the order it would be tried.**
None of it done; the first two are the brief's own next steps.

1. **The parser's Exp-Golomb read in three phases instead of two** —
   leading zeros registered, then the field selected — which halves the
   12.6 ns path's logic and costs a cycle for each ue(v) and se(v):
   header fields, mb_type, mvd, the intra modes, coded_block_pattern,
   mb_qp_delta in a CAVLC stream. The parser is 150 cycles a macroblock
   at 720p against 925 (its README), so the cycles are there. This is
   the one RTL change that the table says is needed.
2. **Area.** The other 65 endpoints are spread, not deep. `h264_dpb`'s
   second list — seventeen registers of three sources each, which one
   working list and a plain copy would replace (*Resources*) — is still
   the named candidate and **was not done on this branch**; nor was
   anything taken out of `h264_parse` (11 976 tables) or `h264_inter`.
3. **A region constraint for each block** in the placer, which this flow
   does not have: the measurement above — every block a nanosecond
   slower joined than alone — is the case for it.

*4 December 2026:* the first was done the same night (`1aa01b34`) and is
in the seed table; the second and third were not, and the builds since
did not need them to come within 0.16 ns of 10.

**If it is not reached: a lower logic clock, and the numbers.** The
board's picture is 720x1280 at 30 a second, 3 600 macroblocks a picture,
108 000 a second; the two full-dimension streams of
`tests/ip_h264_dec.rs` take **629 and 638 cycles a macroblock** through
the whole decoder (*Full-size pictures*: a model of the memory port that
answers in 12 cycles and never refuses, so a floor).

| logic clock | period | cycles a macroblock at 720x1280@30 | over the 638 measured |
|---|---|---|---|
| 100 MHz | 10.00 ns | 925 | 45 % |
| 90 MHz | 11.11 ns | 833 | 31 % |
| 83.33 MHz, half the SDRAM controller's 166.67 | 12.00 ns | 771 | 21 % |
| 80 MHz | 12.50 ns | 740 | 16 % |
| 75 MHz | 13.33 ns | 694 | 9 % |
| the least that 638 allows, 68.9 MHz | 14.51 ns | 638 | none |

So **the decoder as it routes today (12.60 ns, one seed) would carry
720x1280@30 at 75 MHz with 9 % to spare over a floor, and misses 80 MHz
by a tenth of a nanosecond**; with the parser's one path shortened and
nothing else, 10.8 ns is 92 MHz and 857 cycles, 34 %. What the margin has to cover
and this table does not: the real controller's refresh and arbitration
with a display beside it; a CABAC picture at the bit rate's worst
(the parser's README, *Throughput*); and bi-predicted pictures, which
are at the edge of the SDRAM budget at 100 MHz already
(`ip/video/h264_inter/README.md`, "What bi-prediction does to the fetch
budget") and are worse at any lower clock. **The pin-compatible
XC7A200T is not in the fabric database**, so nothing here says what
twice the room would do.

**75 against 83.33 MHz, on 4 December's builds** (the seed table): of
the four builds of the two netlists kept, the latest is 10.16 ns and the
earliest 9.94; the reverted netlist's two were 10.79 and 11.02, which is
how far one seed can move it. The clock is the owner's to choose; these
are the numbers for it, taking the worst of all six builds as well.
**Decided (6 December 2026): 83.33 MHz**, half the SDRAM controller's
166.67 MHz, for the 21 % of cycles it leaves over the 638 measured:
bi-predicted pictures, now decoded, are the case 75 MHz's 9 % would not
cover. 75 MHz stays the fallback if the decoder as it now is (with B
slices) does not route within 12 ns; that build has not been made.
*It was made the same day (the seed table): 11.46 ns at seed 1, 9.0 ns
asked, none of its endpoints over 12. So 83.33 MHz holds on that one
seed, with 0.54 ns, 4.5 % of the period, to spare — less than the 0.98
the table below takes from the worst of the six builds before it. The
fallback is not needed on this evidence; a second seed was not run.*
*Seed 2 was run on 8 December: 11.49 ns, none over 12 either (the seed
table).*

| | 83.33 MHz (12.00 ns) | 75 MHz (13.33 ns) |
|---|---|---|
| room over the latest routed path kept, 10.16 ns | 1.84 ns, 15 % of the period | 3.17 ns, 24 % |
| room over the latest of all six, 11.02 ns | 0.98 ns, 8 % | 2.31 ns, 17 % |
| cycles a macroblock at 720x1280@30 | 771 | 694 |
| over the 638 measured | 133 cycles, 21 % | 56 cycles, 9 % |

The 629 and 638 were measured again on 4 December 2026 with
`h264_mvpred`'s change and the reverted `h264_cavlc` one in
(`dec_decodes_the_full_height_and_the_full_width`: `tall_32x1280`
201 571 cycles for 320 macroblocks, `wide_720x32` 172 368 for 270, both
matching ffmpeg): neither added a cycle; both are the figures measured
before them. What both
columns share and neither covers is what the paragraph above lists —
refresh and the display's share of the memory, CABAC at its worst
bit rate, bi-prediction's fetches.

**Measured again with temporal direct and CABAC B slices in** (4
December 2026, `4525b908` and after), because `h264_mvpred` now makes
every macroblock wait for `map_valid`, P and I slices too, where only a
B slice's did: the same test, the same memory model — `tall_32x1280`
**201 571 cycles for 320 macroblocks (629)**, `wide_720x32` **172 368
for 270 (638)**, the same cycle for cycle as before. And one B stream
each way, `dec_decodes_b_slices` with the sources of `f2aaab8d` and of
this branch: `b_cavlc_64x48` 104 233 cycles for 96 macroblocks (1 085,
a picture of 12 macroblocks pays its overheads twelve times over) both
times, `b_cavlc_skip_64x48` 96 991 both times. **The wait costs no
cycle**, and why: `h264_dpb` raises `map_valid` for an I or P slice as
it takes the slice's `SLICE_QP`, with nothing to compute; `SLICE_DBLK`
and the first `MB_START` are behind that token, so by the cycle
`h264_mvpred` looks (the one after it takes `MB_START`) the flag is
already up, and it stays up until the next slice's `SLICE_HDR`. A B
slice waited before and waits the same. Temporal direct itself adds
some twelve cycles an 8x8 to a direct macroblock of a temporal slice
(`ip/video/h264_inter/README.md`, *B slices*); no full-size temporal
stream was run, and the libx264 temporal streams of the corpus are
64x48 (`b_temporal_cavlc_64x48`: 108 082 cycles for 96 macroblocks,
1 125, with no figure before it to compare, since it did not decode).

The timing column is the flow's
estimate asked for 9.0 ns; a build asked for 12 or 13.33 would stop
improving sooner (the flow stops once it meets its period) and would be
another build, and none was made. None of this has run on a part or
through Vivado.

*What follows is the section as it stood before 3 December 2026.*

**`h264_dpb` alone: 8.36 ns routed**, one seed (the default), behind the
four-pin harness `testdata/ip/h264_dpb_fpga.v` (its inputs shifted in,
its outputs registered and XORed out, as the other H.264 blocks were
timed), with the pins and the 10 ns clock of
`testdata/ip/h264_dec_fpga.xdc`. The bitstream's 169 646 set bits all
decode back, none unexplained, and the interconnect they select is
exactly what the router chose. The first version was **10.24 ns and
failed**: PicSizeInMbs was an 8 x 8 product straight into the
MaxDpbFrames division's compare, and is a register now. The routed build
was made one line before the final source (the `status[7]` term for
weighted prediction was added after it), so the figure is for a design
one lookup table different.

```sh
reticle fpga testdata/ip/h264_dpb_fpga.v ip/video/h264_dec/rtl/h264_dpb.v \
    --top h264_dpb_fpga --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints testdata/ip/h264_dec_fpga.xdc --bitstream /tmp/dpb.bit
```

**The whole decoder: no routed figure, and it does not look like one
that closes.** `testdata/ip/h264_dec_fpga.v` is `h264_dec` behind the same
four pins:

```sh
reticle fpga testdata/ip/h264_dec_fpga.v ip/memory/sdram_burst/rtl/frame_addr.v \
    ip/video/h264_parse/rtl/*.v ip/video/h264_inter/rtl/*.v \
    ip/video/h264_recon/rtl/*.v ip/video/h264_dec/rtl/*.v \
    --top h264_dec_fpga --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints testdata/ip/h264_dec_fpga.xdc --region 0,0,400,400 \
    --max-pips 90000000 --bitstream /tmp/dec.bit
```

**It routes now, at 18.36 ns of 10** (*run*, 2 December 2026, one seed,
the same command without `--region` and `--max-pips`). The heading above
and the account below were true when written and are left as they were.
49 426 lookup tables after legalising, 67 719 cells placed on the whole
die, 80 693 of 80 693 signals routed in 29 passes; the bitstream's
3 305 936 set bits all decode back, none unexplained, and the
interconnect they select is exactly what the router chose. Placement
took 2 152 s and the two routes 1 594 s and 985 s on a shared machine
(1 768 s of processor time for the whole build), at a peak of 7.0 GB.
The placer's rounds estimated 24.8, 24.4 and 25.3 ns. So the expectation
below was right: it **does not close at 100 MHz**, by a wide margin, and
nothing was done here about that.

It maps and it places. The placer's own timing estimates in its rounds 1
to 3 were 26.1, 23.3 and 25.0 ns against 10, and after its last pass over
the cells on late paths the longest was 16.3 ns; for comparison
`h264_dpb`'s placement estimate was 11.3 ns and it routed at 8.4, so a
placement estimate overstates, by about a third there. A third off 16.3
is still over 10.
The run had not routed when this was written — the machine was shared
with several other builds, and it had taken an hour to get that far —
so there is **no routed delay, no bitstream and no decode-back for the
whole decoder**. Each stage but `h264_recon` has routed under 10 ns on
its own (9.1 to 9.4, 6.7, 9.2 and 8.4 ns; their READMEs); `h264_recon`,
which is more than half of the logic, has never been routed at all, and
at two thirds of the part's lookup tables the whole has much less room
than any of them had alone. The honest expectation is that the joined
design **does not close at 100 MHz as it stands**, and that the first
thing to do about it is to route `h264_recon` alone and read its latest
paths, as was done eight times for the parser.

## Full-size pictures

The board's picture is 720x1280, 45 x 80 macroblocks.

**Each dimension on its own, checked, in the gate.** With `TW` 23 and
`TH` 40: `tall_32x1280` (2 x 80 macroblocks, an I and a P picture) and
`wide_720x32` (45 x 2, an I and two P pictures) both match ffmpeg frame
for frame, and the tall one fails in the default layout, as it must
(frame 0 differs: rows past 736 land in the chroma planes). They also
give the first cycle counts that are not dominated by picture overheads:
**629 and 636 cycles a macroblock** over the whole run, end-of-stream
wait included, with the memory answering in 12 cycles and never
refusing (631 and 637 since 2 December 2026: every prediction passes
three more stages, for the weights). The budget at 720p30 and 100 MHz is
925. That is a model of
the memory port and not `sdram_burst` with a display beside it, so it is
a floor on what the decoder itself needs and not a claim about the
system.

**Both at once, 3 600 macroblocks a picture: the I picture checked, the
P pictures not.** `dec_decodes_720x1280` runs `hd_720x1280` (an I and two
P pictures over two references, Constrained Baseline, Level 3.1, made by
`tools/h264_streams.sh --hd`; the model matches ffmpeg on all three
frames). On a machine shared with several other builds the run showed
its first frame after about two hours: **frame 0, all 3 600 macroblocks
of the I picture, read out of slot 0 with the digest ffmpeg's frame 0
has** (`bb65bcf7b5174c8fa57c546396e30af8`), displayed at cycle 2 061 932,
which is 573 cycles a macroblock. The machine was then restarted and the
run lost before either P picture was displayed. So the parser, intra
reconstruction, deblocking, the frame writer and the 23 x 40 layout are
checked at full size, and **inter prediction at full size is not**: what
the two small tests above cannot show and this run would — macroblock
addresses past 255 in `h264_mvpred`'s and `h264_recon`'s neighbour
logic for P macroblocks, and the reference cache at full width and
height at once — is still unverified.
