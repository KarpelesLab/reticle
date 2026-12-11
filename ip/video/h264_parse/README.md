# `h264_parse`

The front end of an H.264 decoder: an Annex B byte stream in, the syntax
token stream of [`docs/h264-decoder.md`](../../../docs/h264-decoder.md) §1
out. Written from ITU-T Recommendation H.264, edition V16 (06/2026); clause
and table numbers here are that edition's. No other decoder's source was
read. ffmpeg is used as a black box, to make streams and to say what is in
them.

| module | what it is |
|---|---|
| `h264_parse` | the package's `top`: parameter sets, slice header, slice data, macroblock layer, the neighbour context and the output slot |
| `h264_nal` | start codes and emulation prevention (7.3.1, B.2): bytes in, each NAL unit's bytes out with its first and last marked |
| `h264_bits` | the bit reader: a registered 32-bit window over an eight-byte ring, any number of bits consumed a cycle, `more_rbsp_data()` |
| `h264_cavlc` | one `residual_block_cavlc()` (7.3.5.3.2, 9.2) into `COEF_BLK` and `COEF` tokens |
| `h264_vlc` | the CAVLC tables and the coded_block_pattern mapping as decoders, **generated** by `tools/gen_vlc.py` from `testdata/ip/h264_parse_vlc_tables.txt` |
| `h264_cabac` | CABAC (9.3): the arithmetic decoding engine, the context memory and its initialisation, every binarisation of the macroblock layer, the neighbour-dependent context increments, and `residual_block_cabac()` into `COEF_BLK` and `COEF` tokens |
| `h264_cabac_tables.v` | Tables 9-12 to 9-33 (m and n), 9-44 (rangeTabLPS), 9-45 (state transitions) and the residual context offsets of 9-34, 9-40 and 9-43, **generated** by `tools/gen_cabac.py` from the tables the software model decodes with |

## What it decodes, and what it reports instead

Decoded: I, P and B slices of 4:2:0 8-bit frame pictures, **with CAVLC or
CABAC**, which is Baseline and the frame-coded parts of Main and High —
the 8x8 transform (`transform_size_8x8_flag`, Intra_8x8 modes,
and with CABAC the 8x8 residual block), explicit weighted prediction
tables, multiple reference frames with list modification, and adaptive
reference marking. Every sequence and picture parameter set is stored by
id (32 SPS, 256 PPS, or `PPS_IDS`) and the one a slice names is activated, so a stream
may change entropy coder from picture to picture. **Scaling matrices**
are decoded too (since 2 December 2026): the lists of both parameter
sets, and Table 7-2's fall-back rules applied at each picture, come out
as `SCL` tokens — for sets with ids 0 to 3 (SPS) and 0 to 7 (PPS);
*Scaling matrices* below says why only those. **B slices** are
tokenised too, with CAVLC since 3 December 2026 and with CABAC since 4
December (*B slices* below). *Until 4 December this said "B slices with
CAVLC ... — which is the parser's part and no more: nothing behind it
decodes one yet"; the stages behind decode them now.*

Under CABAC that is the whole of 9.3 for these slices: the context
variables from SliceQPY and cabac_init_idc, mb_skip_flag, mb_type,
sub_mb_type, the intra prediction mode flags, intra_chroma_pred_mode,
ref_idx, mvd, coded_block_pattern, transform_size_8x8_flag, mb_qp_delta,
end_of_slice_flag, coded_block_flag, the significance maps and levels of
ctxBlockCat 0 to 5, and I_PCM with its alignment and the engine starting
again (9.3.1.2). The tokens are the ones CAVLC gives, in the same order,
with one difference that the syntax makes: an 8x8 block is one category-7
`COEF_BLK` of up to 64 coefficients, where CAVLC's is four category-2
blocks of 16 (docs/h264-decoder.md §1.6).

Reported with an `ERROR` token and the NAL unit dropped
(docs/h264-decoder.md §1.8): SP and SI slices (and B slices with CABAC
until 4 December 2026, with either coder until 3 December), slice groups (FMO),
interlace, chroma other than 4:2:0, bit depth other than 8, lossless
(`qpprime_y_zero_transform_bypass_flag`), a scaling matrix in a parameter
set whose id is past those lists are kept for (every scaling matrix,
until 2 December 2026), a slice that would change the matrices inside a
picture, a picture wider
than `MAX_W_MBS` (128 macroblocks, 2048 samples), a `level_prefix` above
16, and every way a stream can break the CAVLC or macroblock syntax.
Redundant slices are dropped silently; SEI, access unit delimiters and every
other NAL unit type are skipped. The VUI is not parsed: nothing after
`vui_parameters_present_flag` is needed, so the SPS is stored at that point.

Not done here, by design (docs/h264-decoder.md §1.7): picture order count,
reference list construction and marking (the syntax is surfaced as `SLICE_POC`,
`RPLM`, `DRPM` and `MMCO` tokens for a DPB manager), motion vector
prediction, and everything after the residual.

## Builds without some tools

*10 December 2026.* `EN_CABAC`, `EN_B`, `EN_8X8`, `EN_WP` and
`EN_SCALING`, each 1 by default: at 0 the parser has no logic of that
tool — `h264_cabac` is not instantiated, the tool's states are empty,
the active sets' flags for it read as 0 — and refuses a slice that
needs it at activation with `ERROR` 7, the tools in its detail, then
drops every NAL unit until reset. A set with scaling lists, in a build
without them, is kept only as far as saying it has some.

Later the same day, two more. `EN_POC1` 0: an SPS's
pic_order_cnt_type 1 fields are read past and not kept (no offset
cycle store, no `SPS_POC1` tokens), and a slice whose SPS has type 1 is
refused, `ERROR` 7 detail bit 5; a cycle of up to 255 entries is then
read past where a build with type 1 drops an SPS with more than 64.
`PPS_IDS` (256 by default, a power of two): only ids 0 to `PPS_IDS` − 1
are stored, a PPS with a larger id is dropped as it arrives, and a
slice naming one is refused, `ERROR` 7 detail bit 6, and everything
after it dropped as for a tool. At 1 — libx264 writes id 0 only, and so
does every stream of the corpus — the store is one entry of registers
where it was a block RAM, and the 256 valid bits one.
`ip/video/h264_dec/README.md`, "Builds without some tools", has the
figures and the tests.

Later still the same day, three changes that shrink every build
(`ip/video/h264_dec/README.md`, *The third round*): ue(v) and se(v) are
one subtraction and one negation after the count chooses the field, for
the long code too (whose `S_LONG3` is gone: a long code is a cycle
quicker), where both were worked out for each of the sixteen lengths;
the CAVLC block's levels are a sixteen-word distributed RAM and three
signs, where they were 256 flip-flops; and the macroblock context's
TotalCoeffs and modes are written through one choice each. With
`EN_POC1` 0 the `SPS_POC1` states are now inside the parameter's test
too. `h264_parse` alone, `MAX_W_MBS` 80: 7 168 → 5 609 LUT6 in the
Constrained Baseline build, 14 005 → 12 655 in the full one, mapped
depth 10 both.

## What is checked, and against what

| check | test | corpus |
|---|---|---|
| the table transcription: every VLC prefix-free, Kraft sums as each table's shape implies, cbp columns permutations of 0..47 | `the_vlc_transcription_is_a_set_of_prefix_codes` | `h264_parse_vlc_tables.txt` |
| `h264_vlc` decodes every code of that transcription, under five paddings | `h264_vlc_decodes_every_code_of_the_tables` | the same |
| every macroblock's class and QPY are what ffmpeg's decoder reports, picture for picture, and the token grammar holds | `h264_parse_agrees_with_ffmpeg_on_every_macroblock` | eight streams, below: six CAVLC, two CABAC |
| the values of Exp-Golomb codes too long for the window (the two-state long path): offset_for_non_ref_pic −100000 and delta_pic_order_cnt[0] 70000, 35-bit se(v) codes, as their tokens carry them. The row above cannot see a wrong value, only a wrong length; added 10 December 2026, when the long path lost its own arithmetic, after codeNum + 1 taken as two more passed every other test | `h264_parse_reads_long_exp_golomb_codes_whole` | `pcm` |
| the same tokens under random backpressure on both sides | `h264_parse_holds_a_stream_under_backpressure` | the smallest CAVLC corpus and the smallest CABAC one |
| a slice cut short is one `ERROR` code 6 and costs only its own picture; 40 single-bit corruptions of slice data never stop the parser or lose the last picture's end | `h264_parse_reports_truncation_and_survives_corruption` | `tiny` (CAVLC) and `cabac` |
| token for token against the software model's dumps | `h264_parse_matches_the_models_token_dumps` | the seventeen committed `h264_tokens_*.txt`: 43 518 tokens, 34 319 of them from eleven CABAC dumps, as the test prints. (*This row said fourteen dumps, 39 628 tokens and ten CABAC dumps: it was written before the two High-profile CAVLC dumps were committed, and before `cqm_p_64x48`'s, whose two pictures carry 448 `SCL` tokens.*) |
| scaling lists: every fall-back of Table 7-2 under both rules, the default-list flag, lists that end early, and a picture with none after pictures with some | `h264_parse_resolves_scaling_lists_as_the_model_does` | `craft_scl`, whole, against the model run there and then (needs `python3`): its 2 016 `SCL` tokens and everything else. Twelve one-line faults in the lists' storage and resolution were tried on it, and each fails it (*Scaling matrices*) |
| a matrix in a parameter set with no room for lists is refused, `ERROR` 4 a slice and nothing else | `h264_parse_refuses_scaling_lists_it_has_no_room_for` | `craft_scl_far` (seq_parameter_set_id 5) |
| the default lists in the RTL are the model's | `the_default_scaling_lists_are_what_the_generator_writes` | `rtl/h264_scl_rom.v` against `tools/gen_scl.py`; needs `python3` |
| B slices with CAVLC: the header's list-1 fields, B_Skip, every B kind, ref_idx and mvd of both lists | `h264_parse_decodes_cavlc_b_slices_as_the_model_does` | `b_cavlc_64x48`, `b_cavlc_skip_64x48` and the crafted `craft_b_syntax`, whole, against the model run there and then (needs `python3`); *B slices* says what is still unchecked |
| B slices with CABAC: Table 9-37 (b) and 9-38, both lists' ref_idx and mvd contexts, B_Skip and B_Direct_16x16 as neighbours, intra macroblocks in B slices | `h264_parse_decodes_cabac_b_slices_as_the_model_does` | the six libx264 streams of the corpus with CABAC B slices and `craft_cabac_b`, whole, against the model run there and then (needs `python3`); *B slices* says what the crafted one adds. *Until 4 December 2026 this row was `h264_parse_decodes_cabac_and_refuses_b_slices`: `high_8x8_64x48`'s I and P slices decoded and its B slices refused, one `ERROR` code 4 each* |
| three deliberate faults in `h264_cabac.v` each fail the model comparison | `a_wrong_cabac_context_or_sign_is_caught` | `h264_tokens_cabac_aq_64x48.txt` |
| the generated tables are the generator's output, and the CABAC dumps the model's | `the_cabac_tables_are_what_the_generator_writes`, `the_cabac_token_dumps_are_what_the_model_writes` | need `python3`; skip, saying so, without it |
| every stream of `testdata/ip/h264/` whole, against the model run there and then | `h264_parse_matches_the_model_on_whole_streams` (`#[ignore]`d: minutes) | run on 3 December 2026 on that day's RTL: **58 streams matched whole, 249 584 tokens**, fifteen of them CABAC (80 788 tokens); the six with CABAC B slices and `craft_scl_far` refused with code 4 and nothing else. *Not run again since CABAC B slices (4 December): the seven streams with them are matched whole by the row above, and the other streams by the tests they always had.* (*Before scaling matrices and CAVLC B slices: 40 streams matched, 178 937 tokens, the six with B slices and the two with scaling matrices refused.*) And the 720p stream of *Throughput*, which is not committed: 178 770 tokens, matched |

**The truncation test found two faults** that every valid stream had
missed, both in how a failure is left behind. A NAL unit that ended inside
a residual block left `h264_cavlc` in the middle of that block, so the next
slice's first block was decoded by a machine already half way through
another; and a failure that landed between a state's two phases left the
second phase armed, so the next NAL unit's header was taken from the old
latched window. The first P slice after the cut then parsed one macroblock
past the end of its picture. `h264_cavlc` now has an `abort`, and a
failure clears the phase.

The eight structural corpora (`testdata/ip/h264_parse_*.txt`, each the stream
in hex and ffmpeg's `-debug mb_type` and `-debug qp` maps; the two CABAC
ones were made with ffmpeg 9.0.1, whose maps carry a row and a column of
coordinates that 6.1.1's did not, which `make_corpus.py` now takes off):

| corpus | made by | what it exercises |
|---|---|---|
| `tiny` | libx264 Baseline, 64x48, 3 pictures | I_NxN, I_16x16, P_L0_16x16, P_Skip |
| `slices` | libx264 Baseline, 176x144, 5 pictures, 3 slices, 3 references, all partitions | slices, every P partition shape and sub-macroblock type, ref_idx te(v) |
| `lowqp` | libx264 Baseline, QP 1, intra | large levels, the level_prefix escapes (levels to 739) |
| `openh264` | libopenh264, 128x96, 6 pictures | a second encoder; POC lsb, reference list modification |
| `high8x8` | libx264 High with CAVLC, 8x8 transform, weighted prediction, 2 references | `transform_size_8x8_flag`, `PWT_DENOM`/`PWT`, `RPLM` |
| `cabac` | libx264 Main, 64x48, 3 pictures: `tiny`'s pictures with CABAC | CABAC I_NxN, I_16x16, P_L0_16x16, P_Skip |
| `cabac8x8` | libx264 High with CABAC, 128x96, 3 pictures, 8x8 transform, weighted prediction, 2 references, all partitions | every P partition shape under CABAC, `transform_size_8x8_flag` and the 8x8 residual block, ref_idx |
| `pcm` | `tools/make_pcm.py`, by hand from the syntax tables | I_PCM in I and P slices (with emulation prevention in the samples), an I_16x16 whose nC comes from an I_PCM neighbour, MMCO, deblocking offsets, pic_order_cnt_type 1, and Exp-Golomb codes of 33 to 37 bits (idr_pic_id 65535, offset_for_non_ref_pic -100000, delta_pic_order_cnt 70000), which take the two-state long path |

**What the ffmpeg comparison would and would not catch.** ffmpeg prints a
class and a QPY per macroblock, so a wrong coefficient, a wrong intra mode or
a wrong motion vector difference is invisible to it — **unless** it changes
how many bits are read, and in CAVLC almost every mistake does: the next
element is then read from the wrong place and the stream leaves the rails
within a macroblock or two, which is a class or QP mismatch or an `ERROR`.
A wrong level *sign*, a wrong scan position or a wrong resolved intra mode
reads the same bits, and only the model's token dumps can catch it.

One ffmpeg number is not compared: the QPY of an I_PCM macroblock. ffmpeg
prints 0, which is the qP deblocking uses for one (8.7.2.2); 7.4.5 infers
mb_qp_delta = 0 for every macroblock without one, so its QPY is its
predecessor's, and that is what `MB_QP` carries. ffmpeg's own map agrees:
the macroblock after an I_PCM one continues from the predecessor's QPY, not
from 0.

**What each check would and would not catch under CABAC.** An arithmetic
decoder has one failure mode the CAVLC path lacks: every bin after a wrong
one is noise. So a wrong context index, a context state off by one, a
range table entry or a renormalisation off by a bit all end the same way,
in an `ERROR` or in macroblocks ffmpeg does not report, and **the ffmpeg
comparison catches them** as surely as the model does. What only the model
catches is what is decoded right and used wrong: a level's or an mvd's
sign (bypass bins, which change no later context), a scan position, the
block index of a `COEF_BLK`, a resolved intra mode.
`a_wrong_cabac_context_or_sign_is_caught` puts three faults into
`h264_cabac.v`, one at a time, and runs the first two pictures of
`cabac_aq_64x48` (1 941 tokens):

| fault | the model comparison | macroblock kinds and QPY alone (what ffmpeg prints) |
|---|---|---|
| coded_block_flag's ctxIdxInc with the two neighbours' weights swapped | fails at token 35 | differ too |
| mb_skip_flag's ctxIdxInc counting skipped neighbours for unskipped | fails at token 1 207, in the P picture | differ too |
| a level's sign inverted | fails at token 31 | **still agree** |

The test asserts each row, so it also pins which faults the weaker check
is blind to. It is three faults, not a survey: it shows the comparison has
teeth, and nothing about faults it does not inject.

What the ten CABAC dumps reach: every syntax element of I and P
macroblocks, every partition shape, both transforms, Intra_8x8, I_PCM
(first, middle and last of a slice, and as the neighbour of Intra_4x4 and
P macroblocks), three slices a picture, a picture seventeen macroblocks
wide, cabac_init_idc 0, 1 and 2, ref_idx 0 to 3, levels to 672 (QP 1:
nine bits into the Exp-Golomb escape) and an mvd of 40 (into its
escape). What they do not: a ref_idx above 3, a level beyond 672 or an
mvd beyond 40, a slice that starts in the middle of a macroblock row (the
three-slice stream's start at rows), and a picture wider than seventeen
macroblocks. That last is covered outside the gate: the 720p stream of
*Throughput*, eighty macroblocks wide, was run once through the ignored
whole-stream test and its 178 770 tokens are the model's. It is 54 KB and
its dump would be megabytes, so neither is committed.

**A corrupted arithmetic stream is bounded, not detected.** The same
single-bit corruptions that CAVLC reports 28 times in 40 on `tiny`, CABAC
reports 38 times in 40 on `cabac`, usually far from the bit that was
flipped; the other two decode to the end of their slice as a valid stream
of the wrong picture. Nothing in CABAC says where it went wrong. What ends
a damaged slice is that every binarisation has a longest form (a unary
ref_idx past 31, an mb_qp_delta past 62 and an escape past 15 bits are
`ERROR` code 5), every macroblock a fixed number of elements, the picture
a last macroblock, and the NAL unit a last bit (code 6): the test gives
the parser 400 cycles a byte and fails if it has not finished.

**Found by these checks, and where.** The first CABAC stream with a
nonzero cabac_init_idc failed the model comparison at a `SLICE_HDR`: the
model's dumps carried cabac_init_idc and direct_spatial_mv_pred_flag in
bits of `SLICE_HDR` that docs/h264-decoder.md §1.2 leaves zero, and not in
`SLICE_DBLK` where it puts them. No committed dump had shown it, because
all four were CAVLC I and P. The dumps now follow the document. And the
document said CABAC's `COEF` tokens would come in ascending scan position;
they come in descending order, because the levels are coded from the last
coefficient down (7.3.5.3.3), which the model already had right. Neither
was a fault in the RTL. The RTL matched every CABAC dump the first time it
simulated, which is worth saying because it is the less convincing
outcome: a comparison that has never failed has not shown it can. The
fault test above is why it is believed.

`tools/h264_craft.py` grew an arithmetic *encoder* (9.3.4) to write
`craft_cabac_pcm`, since libx264 writes no I_PCM. That is the same reader
of the Recommendation as the decoder here, so its agreement with this
parser would prove little; what it is checked by is ffmpeg, which decodes
the stream to the pictures the model does.

**Against the software model, token for token.** `tools/h264_model.py`
was written by another agent from the same Recommendation, without this
parser's source, and is checked byte for byte against ffmpeg's decoded
pictures; its dumps are what catches what ffmpeg's maps cannot. The four
committed dumps match exactly, and so did a wider sweep, run once and not
committed because it is the model's whole corpus: every stream in
`testdata/ip/h264/` that is CAVLC, I and P — 29 streams, 116 154 tokens,
including crops, MMCOs under all three POC types, constrained intra, four
references, slices, Intra_8x8 and High CAVLC — and the six structural
corpora above, dumped by the model, 48 136 tokens. The two streams of the
sweep that did not match were CABAC, which the parser then reported with
`ERROR` code 4. *That was before CABAC was written; the sweep is a test
now, `h264_parse_matches_the_model_on_whole_streams`, and the table above
has what it found the last time it was run.*

One difference was found and settled on the model's side of the format:
`MB_TYPE`'s partition prediction bits for P_8x8 and P_8x8ref0 are 0, since
Table 7-13 gives their MbPartPredMode as *na*; the prediction is each
sub-macroblock's. docs/h264-decoder.md §1.4 now says so.

Before the model landed, a second implementation of the format in Python,
by the same author as the RTL and so not independent, was the token-level
check. It found two bugs, both in the Python: dcPredModePredictedFlag taken
per macroblock instead of per block, and a picture's end missed when its
last macroblocks are a skip run.

**Checked a second way, and why that is weaker than it sounds.** During
development a second implementation of the token format was written in
Python from the same syntax tables, and the RTL's output matches it token
for token on all six corpora (48 134 tokens). It found two bugs, both in
the Python and not the RTL: dcPredModePredictedFlag taken per macroblock
instead of per block, and a picture's end missed when its last
macroblocks are a skip run. But it is the same reader of the same
specification, so where both are wrong in the same way it agrees; it is not
committed, and it is not the model. The model's dumps are the independent
check, and until they land the claim is the ffmpeg one above.

## B slices

**CAVLC only, so far.** Written from 7.3.3 (the header), 7.3.5.1 and
7.3.5.2 (mb_pred and sub_mb_pred) and Tables 7-14 and 7-18.

- *The header*: direct_spatial_mv_pred_flag (`SLICE_DBLK[21]`),
  num_ref_idx_l1_active_minus1 (`SLICE_REF[19:16]`), list 1's
  modifications after list 0's (`RPLM[23]`), and a `pred_weight_table`
  with weighted_bipred_idc 1, list 1's weights after list 0's
  (`PWT[23]`).
- *mb_type* to kinds 10 to 14 with each partition's lists in
  `MB_TYPE[18:15]`, mb_skip_run to B_Skip macroblocks (kind 15), and
  sub_mb_type raw in `SUB_MB_TYPE`.
- *ref_idx and mvd*: one loop over (list, partition) for both, which
  reads and emits only where the partition uses the list; a partition
  that does not costs a cycle. A P macroblock is the same loop with
  every partition on list 0 and no second pass, so its tokens and its
  cycles are what they were.
- *transform_size_8x8_flag* is asked for as 7.3.5 says for B: not with a
  sub-macroblock smaller than 8x8, and with a direct one, or
  B_Direct_16x16, only under direct_8x8_inference_flag.

**Checked**: the tokens of `b_cavlc_64x48` and `b_cavlc_skip_64x48`,
whole, against the model (14 500 tokens, 122 `REF_IDX` and 244 `MVD` of
list 1, every kind from 10 to 15); and `craft_b_syntax` (6 170 tokens),
written by `tools/h264_craft.py` for what libx264 never writes:
sub_mb_types 4 to 12, a `pred_weight_table` in a B slice,
num_ref_idx_l1_active_minus1 1 with ref_idx_l1 1, and list-1 `RPLM`.
The test asserts that each of those occurred. *Those four were written
from the syntax alone and unchecked for a day; the stream found nothing
wrong in the parser or in the model, which matches ffmpeg on it.*
**Still not checked**: num_ref_idx_l1_active_minus1 above 1 (ref_idx_l1
as ue(v)), and a B macroblock with a residual beside those types.

**CABAC B slices** (4 December 2026; *until then refused with `ERROR`
4, because `h264_cabac` had neither their mb_type and sub_mb_type
binarisations nor a second list in its neighbour line*). The parser's
states were already B's; what was added is in `h264_cabac`:

- mb_skip_flag at ctxIdx 24..26 with the same neighbour rule;
- mb_type, Table 9-37 (b): the prefix at 27..35 — the first bin's
  ctxIdxInc counting neighbours that are not B_Skip or B_Direct_16x16
  (the bit the line buffer kept as "not I_NxN" for I slices is that in
  a B slice: a neighbour is always of the same slice), the second at 27
  + 3, the third at 27 + 5 after a 0 and 27 + 4 after a 1, every later
  one at 27 + 5 — and an intra type's suffix at 32..35, which is the I
  slice's binarisation as in a P slice, numbered from 23;
- sub_mb_type, Table 9-38, at 36..39: the third bin at 38 after a 1 and
  39 after a 0, the later ones at 39;
- ref_idx and mvd of list 1: a second set of the ref_idx > 0 flags and
  of the absolute mvd components, in the macroblock, for the macroblock
  to the left and in the line buffer above (71 bits a column became
  121). A partition that does not use a list, or a direct one, writes
  nothing of it; so the mvd components are cleared at each macroblock,
  which P macroblocks never needed, since every partition of theirs
  writes;
- the partition shapes of B kinds 12 to 14 and B sub-macroblocks
  (Table 7-18) for those contexts' neighbours inside the macroblock;
- the contexts of a B slice initialised from its cabac_init_idc column.

**Where the bins and their contexts were read.** The binarisations and
the context increments were written from 9.3.2.5 and 9.3.3.1, with
Tables 9-37 to 9-39. Where the reading was unsure — which of 27 + 4 and
27 + 5 the third bin of a B mb_type takes, which the reading this was
first planned from had the other way round — the software model's
`cabac_mb_type_b` was read (this project's code, held to ffmpeg's
pictures on every CABAC B stream of the corpus), and the tests below
measured it.

**Checked**, token for token against the model, whole
(`h264_parse_decodes_cabac_b_slices_as_the_model_does`): the six
libx264 streams of the corpus with CABAC B slices (`high_8x8_64x48`,
`b_spatial_64x48`, `b_temporal_64x48`, `b_pyramid_64x48`,
`high_cqm_64x48`, `high_mix_128x96`: 61 065 tokens, every B kind, sub
types 0 to 3), and `craft_cabac_b` (4 415 tokens), written by
`tools/h264_craft.py`'s own arithmetic encoder for what libx264 never
writes: sub_mb_types 4 to 12, ref_idx_l1 1 (28 of them), every B
mb_type from 0 to 22, Intra_4x4 and I_PCM in B slices (the intra
prefix), cabac_init_idc 0 to 2 in B slices. **Ten one-line faults** in `h264_cabac.v` were tried on that test, 4
December 2026, by hand, and each fails it: the third bin of a B mb_type
after a 0 read at 27 + 4; mb_type's first bin counting neighbours as an
I slice does; ref_idx_l1 with list 0's flags; mvd_l1 with list 0's
neighbours; list 1's horizontal mvd left from the macroblock before;
mb_skip_flag of a B slice at P's contexts; sub_mb_type 1 1 1 1 b4 as 11
whatever b4; a B slice's contexts from the I column; B 8x4 and 4x8
sub-partitions swapped; and the intra suffix of a B slice at P's
contexts.

**Cost of CABAC B slices**, mapped (`--report`) behind
`testdata/ip/h264_parse_fpga.v`, the commit before and this one, both
with this flow: **13 675 lookup tables for 11 814** (1 861 more),
3 033 flip-flops for 2 767, 539 `CARRY4` for 491, 8 `RAMB36E1` for 7
(the line buffer of 121 bits a column), mapped depth 10 for 10. Most of
the tables are list 1's mvd state: 192 more bits a macroblock, with a
choice of list in front of every neighbour lookup and every write.
**Not routed**: the parser's routed figures are seed-sensitive by
several nanoseconds (*Timing*), and one more build would not separate
this change from the seed. Whether it adds a late path is not measured.

**Cost of CAVLC B slices** (3 December 2026), mapped as *Resources* is: 11 965 lookup tables for 11 732,
2 686 flip-flops for 2 664, block RAM unchanged, depth 10. Routed,
in the harness and at the seed where the parser before this made 10.67
ns (*Resources*, the seed table; seed 3): **14.88 ns, 2 286 endpoints
late — one build, and its worst path is the old one scattered.** It
runs from `want_q` through `consume` and the bit reader's rotation to
`win_q`, as the parser's longest path always has, with two connections
of 4.3 and 5.2 ns that cross 130 and 150 rows of the die; no register or
table of this change is on it. That is the placement scatter the seed
table shows for one netlist, and it is all one build can say. **What it
cannot rule out**: `rt` in the ref_idx and mvd states now depends on
whether the partition uses the list, and `rt` feeds `go`, so that path
is some three lookup tables longer than it was. Whether it is behind
any of the late endpoints was not traced, and no second seed was run.

## Scaling matrices

Written from 7.3.2.1.1.1 (scaling_list()), 7.4.2.1.1 and 7.4.2.2 (Table
7-2 and the two fall-back rules) and Tables 7-3 and 7-4.

**What is kept.** For each parameter set, two bits a list — not present,
present with values, present and saying "the default list" — in the
set's own word of the SPS and PPS stores, and the values in one block
RAM, 256 bytes a set. A list that ends early (a delta_scale that makes
nextScale 0 after its first entry) is filled with its last value as it is
parsed, one entry a cycle, so the memory always holds whole lists.

**For which sets.** seq_parameter_set_id 0 to 3 and pic_parameter_set_id
0 to 7: twelve sets, 3 072 bytes of a 4 096-byte RAM. Lists for all 32
and 256 ids would be 73 728 bytes, eighteen block RAMs, for something
encoders send under id 0. A set with a matrix and a larger id is stored
like any other and refused when a slice activates it, with `ERROR` 4 —
which is what every set with a matrix got before. That is a limit of
this implementation and not of the format: `craft_scl_far` is a stream
ffmpeg decodes and this refuses.

**When they are resolved.** At each picture's first slice, not when a
set arrives: fall-back rule B makes a PPS's absent lists the *active
SPS's*, which is only known then. The eight lists are walked in order.
Each is read from where Table 7-2 puts it — the PPS's values, the SPS's
values, a default list (a 160-entry table, `h264_scl_rom`, generated
from the model's), or wherever the list before it was read from, which
one five-bit register remembers — and goes out as 224 `SCL` tokens
behind `SPS_CROP`, three cycles a token: 672 cycles a picture, against
the 3.3 million a 720p picture has. A picture whose sets have no matrix
sends none.

**Once a picture.** The matrices go out with the picture's first slice,
so a later slice of the same picture that names another PPS, where
either PPS has a matrix, is refused (`ERROR` 4) and not decoded with the
first slice's lists. No stream here does that.

**What was tried against the test** (`craft_scl` against the model's
tokens), one line of `h264_parse.v` at a time, on 2 December 2026; each
fails it: a PPS list read from the SPS's bytes; the inter default taken
as the intra one, for 4x4 and for 8x8; a PPS list, and an SPS list,
falling back to a default where Table 7-2 says the list before; rule B
as rule A; a list that ends early not filled; the default-list flag
taken as values; the list before never remembered; `SCL` tokens for a
picture with no matrix; none for a picture whose SPS alone has one; and
the 8x8 lists stored over the 4x4 ones.

**What is not checked:** sets with ids other than 0 (the four SPS and
eight PPS slots are told apart by address bits no stream here uses); a
set sent again with other lists under the same id; 6 lists in a PPS
with transform_8x8_mode_flag 0; and the refusal of a mid-picture change
of PPS, which is read from the source and never run.

## CABAC

`h264_cabac` is a second decoder of syntax elements beside the bit window.
The parser's macroblock states are shared: where a CAVLC slice reads an
element off the window, a CABAC slice asks `h264_cabac` for it and gets
back the same number (mb_type as Table 7-11 or 7-13 numbers it,
coded_block_pattern as the pattern), so what a state does with the element
and the token it emits are written once. Only the slice data loop
(mb_skip_flag and end_of_slice_flag in place of mb_skip_run and
more_rbsp_data()) and the walk over an 8x8 block's residual differ.

**Two cycles a bin: 0.5 bins a cycle at best, 0.37 to 0.49 measured.** A
bin is asked for on one cycle and decoded on the next. In the first the
machine acts on the bin before it, decides which bin is next and puts its
ctxIdx on the context memory's address; in the second the context is
there and the engine does 9.3.3.2: rangeTabLPS, the comparison, the new
range, the context's next state. The decision of what to decode and the
arithmetic of decoding it are never in one cycle. Bypass and terminate
bins take the same two cycles: they need no context, but which bin comes
next still hangs on their value. One bin a cycle would need the next
context read before this bin's value is known, for both values; it was
not attempted.

codIOffset is 9 bits, as 9.3.1.2 has it, so the engine never holds bits
the Recommendation has not read: I_PCM finds its alignment where 7.3.5
says, and the bit reader's own end-of-NAL bookkeeping stays true. The bits
come through a 24-bit buffer filled a byte a cycle.

**The contexts are a block RAM**, 512 entries of {pStateIdx, valMPS}, of
which a frame picture's slices use 314: ctxIdx 0 to 276 and 399 to 435
(the rest are the field-coded and 4:4:4 contexts). **A slice start costs
325 to 332 cycles**, measured from the last header token to the first
macroblock's: 314 contexts at one a cycle through a four-stage pipeline —
m and n from a generated ROM of 4 x 512 entries (cabac_init_idc 0, 1, 2
and the I column), m x SliceQPY as six shifted adds (no multiplier
block), the clip of 9.3.1.1, the write — then the 9 bits of the engine.
At a slice a picture and 30 pictures a second that is 10 000 cycles of
the second's 100 million; a stream of many small slices pays it each
time, and 1 000 slices a second would be a third of a percent. It is not
interleaved with the first macroblock because nothing is short of those
cycles.

**The neighbours** a ctxIdxInc looks at are, for the macroblock to the
left, registers, and for the one above a second line buffer of 71 bits a
macroblock column (block RAM, beside the CAVLC one of 57): mb_skip_flag,
whether it is I_NxN, whether intra_chroma_pred_mode is nonzero,
coded_block_pattern, transform_size_8x8_flag, ref_idx > 0 per 8x8, the two
absolute mvd components per 4x4 of its bottom row, and its edge blocks'
coded_block_flags. Each is stored in the form 9.3.3.1.1 gives a skipped,
I_PCM or inter neighbour, so only availability is decided at use. The mvd
magnitudes are kept in 6 bits, saturating at 63: 9.3.3.1.1.7 only compares
the sum of two with 3 and with 32.

**The tables are generated.** `tools/gen_cabac.py` imports
`tools/h264_cabac_tables.py` and `tools/h264_model.py` — the tables the
model decodes with — and writes `rtl/h264_cabac_tables.v`: the m and n ROM,
rangeTabLPS with the renormalisation shift each entry implies, the two
state transition tables, and the residual context offsets and 8x8 maps of
Tables 9-34, 9-40 and 9-43. A test regenerates it and compares.

**B slices** are decoded since 4 December 2026 (*B slices*, above).
*This paragraph was "Where B slices go": the ROM already held every
cabac_init_idc column for ctxIdx 0 to 276, B's contexts among them, and
what was missing was the binarisations of Table 9-37, a second copy of
the ref_idx and mvd neighbour state for list 1, and the B_Skip and
B_Direct rules of the ctxIdxInc. That was all it took.*

## Throughput

Measured by `h264_parse_cycles_per_macroblock` (`#[ignore]`d; it prints and
asserts nothing), with the consumer always ready and a byte offered every
cycle:

| stream | bytes | MBs | cycles / MB | cycles / byte |
|---|---|---|---|---|
| `tiny` | 626 | 36 | 127 | 7.3 |
| `slices` | 8 510 | 495 | 135 | 7.9 |
| `openh264` | 6 272 | 288 | 172 | 7.9 |
| `high8x8` | 6 850 | 240 | 203 | 7.1 |
| `lowqp` (QP 1, intra) | 5 177 | 24 | 670 | 3.1 |
| `pcm` | 1 603 | 8 | 286 | 1.4 |
| 720p, libx264 4 Mbit/s, 3 pictures (not committed) | 76 009 | 10 800 | 69 | 9.8 |
| 720p, one I picture of noise at QP 24 (not committed) | 443 338 | 3 600 | 1 025 | 8.3 |

720p30 is 108 000 macroblocks a second, so at 100 MHz the budget is **925
cycles a macroblock**. The parser spends 7 to 10 cycles a byte, a little
over one a bit, so the budget is about 750 bits a macroblock, or **80
Mbit/s sustained** -- and Level 3.1, which is 720p30's level, caps the
stream at 14 Mbit/s, so the margin is between five and six times. The last
row is the stress case and the one place the budget is missed: a single
3.5 Mbit picture, a quarter of Level 3.1's whole second of bit rate in one
frame, takes 1 025 cycles a macroblock, 11 % over. The pictures around such
a one would have to be correspondingly small for the stream to be legal,
and a frame of buffering between the parser and reconstruction absorbs
it. The two 720p rows were measured on streams too large to commit (76 KB
and 443 KB), by copying them into `testdata/ip/` for one run of the same
test.

Skipped macroblocks cost 5 cycles, one a token. An intra macroblock is
dominated by its residual: about five cycles a coefficient (h264_cavlc.v's
header counts them).

Those rows are CAVLC, and they are to the cycle what they were before
CABAC was added. With CABAC the same test also counts bins (`u_cab.d_exec`):

| stream | bytes | MBs | cycles / MB | cycles / byte | bins / byte | cycles / bin |
|---|---|---|---|---|---|---|
| `cabac` (`tiny`'s pictures) | 568 | 36 | 367 | 23.3 | 8.4 | 2.55 |
| `cabac8x8` | 3 283 | 144 | 527 | 23.1 | 9.7 | 2.35 |
| `cabac_p_64x48`, 3 pictures | 2 098 | 36 | 1 324 | 22.7 | 9.5 | 2.33 |
| `i8_cabac_128x96`, 1 picture | 3 143 | 48 | 1 415 | 21.6 | 9.5 | 2.25 |
| `cabac_i_qp1`, 1 picture (QP 1, intra) | 3 188 | 6 | 18 301 | 34.4 | 17.0 | 2.03 |
| `craft_cabac_pcm` | 3 582 | 24 | 389 | 2.6 | 0.1 | — |
| 720p, libx264 Main 4 Mbit/s, 3 pictures (not committed) | 53 617 | 10 800 | **150** | 30.3 | 11.1 | 2.73 |

**Half a bin a cycle is the ceiling, and 0.37 to 0.49 is what is
measured**: two cycles a bin, and around them the cycles that are not
bins — a request and its answer for each syntax element, one for each
residual block's `COEF_BLK`, a token a cycle for a skipped macroblock
(16 cycles, where CAVLC's is 5: its mb_skip_flag and end_of_slice_flag
are two bins of five cycles each). Those come to 40 to 230 cycles a
macroblock on these streams, and 280 where I_PCM's 128 tokens are among
them.

The 720p row is the one that answers the system's question: **150 cycles a
macroblock of the 925 that 720p30 at 100 MHz allows, six times inside**,
where the CAVLC stream of the same kind is thirteen times inside. That is
measured, on one stream, at 4 Mbit/s, whose tokens are the model's. It
counts cycles, and *Timing* says they are not yet 10 ns each.

**The worst case the level allows is not bounded here, and the margin to
it is thin.** What CABAC costs is bins, not bits, and a byte holds more
bins the better the contexts predict: 8 to 11 on ordinary streams, 17 at
QP 1 where nearly every significance flag is a foregone conclusion. So the
parser spends 21 to 34 cycles a byte against CAVLC's 7 to 10, and 100 MHz
is 23 to 37 Mbit/s sustained. Level 3.1 caps the stream at 14 Mbit/s for
Main and 17.5 for High, which leaves a factor of 1.3 to 2.6 on these
measurements — against CAVLC's five to six — and less on a stream with
more bins to the byte than any here. The Recommendation limits that: as
remembered, 7.4.2.10 holds a picture's bins to 32/3 a byte plus 96 a
macroblock, which would put Level 3.1's worst second at 29 million bins
(Main) or 34 million (High), 58 to 91 million cycles at the 2.0 to 2.7
measured, inside 100 million. **That clause is quoted from memory and was
not re-read, and one stream here breaks it as quoted**: `cabac_i_qp1` has
54 061 bins in 3 188 bytes of six macroblocks, half as many again. Either
the quotation is wrong or libx264 does not pad such a picture; until one
of the two is settled the bound is a reading, not a result.

A single large picture is beyond one frame time, as with CAVLC and more
so: at 23 to 30 cycles a byte a 100 KB picture takes 0.7 to 0.9 of a
frame time and one of 440 KB, the size of CAVLC's stress case, would take
three to four. That was computed, not measured: the 720p noise picture
was not run with CABAC. The decoder around the parser has to be elastic
by that much, in coded bytes before it or tokens after it, or drop to a
lower frame rate through such a picture.

What would move the ceiling is one bin a cycle, which needs the next
bin's context read for both values of this one, or bypass bins taken
several at a time, which is where a QP 1 stream spends itself. Neither
was tried: the two-cycle engine is already at the clock (*Timing*).

## Timing

**As it is on 3 December 2026, with B slices and scaling matrices in:
9.5 to 10.1 ns routed alone, asked for 9.0, and not below 9.5 on two
seeds of any one netlist.** `testdata/ip/h264_parse_fpga.v` behind the
four pins of `testdata/ip/h264_dec_fpga.xdc` with the clock at 9.000 ns
(`testdata/ip/h264_dec_fpga_9ns.xdc`; the flow stops improving once it meets the period it is given, so 9.0
was asked to see where it stops), `--timing-driven --place-rounds best`
and **no `--region`**, on the flow of `feat/xc7-flow-speed` at
`c73c8546`, which loads 65,67 to 147,182 for the parser's 11 887 lookup
tables — under a third of the die, where the whole die was handed to
the placer by hand and the parser made 10.67 to 14.88 (*B slices*,
*Resources*).
The flow's model of Vivado's timer at grade 2, not Vivado's and not a
part's.

| netlist | seed 1 | seed 2 | latest endpoints |
|---|---|---|---|
| the commit this started from (`aa2be0aa`) | **9.70 ns**, 22 endpoints over 9.0 | not run | `uev` from `stype_q` through `h264_cabac`'s `val`; the context memory's write data; its address from `mbx_q` |
| three registers in `h264_cabac` (below) | **9.48 ns**, 22 over | **10.08 ns**, 172 over | `win_q` from `h264_cabac`'s `cnt_q` (the byte it takes); `sev` and `d_signs` from `win_q` |
| and the bit reader's byte path, **tried and not kept** | **9.92 ns**, 156 over | **9.51 ns**, 20 over | `d_signs`, `sev`, `uev` from `win_q`; `tok_q` from `h264_cabac`'s `v_q`; `st_q`'s enable from `kind_q` |

In all five builds every signal with a reader routed (18 386, 18 403 and
18 854 by row),
**every set bit decoded back with none unexplained and no tile without a
segbits file** (760 967; 757 721 and 760 769; 832 655 and 783 293),
**and the interconnect arcs those bits select were exactly the ones the
router chose** and the block RAM ties added.

What was changed and kept (the second row), each a path that crossed
between the parser and `h264_cabac`, none of it a cycle a symbol, and
ten lookup tables in all (11 976 for 11 966, the parser mapped alone):

- **An Intra_16x16 mb_type** was four additions from the slice type to
  the parser's register of the value; all but its last bin is summed a
  state earlier (`ms_q`).
- **The contexts' initial value** was a sum and a clip in front of the
  memory's write data, beside the bin's own next state — the table this
  section guessed at below ("the last table before the RAM's data input
  ... also takes the slice-start initialisation's value"). It is a
  register; a slice's initialisation is one cycle longer.
- **mbAddrA and mbAddrB available** were the parser's comparisons of its
  position in front of every context increment that asks a neighbour;
  they are registered as the macroblock begins.

**Tried and taken out again** (the third row; commit `11a963d3` and its
revert): the byte `h264_cabac` takes goes through `consume`, the read
pointer's sum and the 64-bit rotator, and was given an input of its own
on the bit reader, which chose the window one byte on — four bytes of
the ring, no rotator, because the reader is at a byte's first bit
whenever CABAC takes one — at the last table. It did what it was for:
`win_q` from `cnt_q`, 10.08 ns and latest at seed 2, is not among the
late paths of either build with it. **It also cost 418 lookup tables**
(12 394 for 11 976), on a part where the decoder's size is itself what
hurts routing, and the totals with it, 9.92 and 9.51, are not better
than those without, 9.48 and 10.08. So it is not in. The tokens were
the same with it, on the gate's dumps and on the 60 streams of
`h264_parse_matches_the_model_on_whole_streams` that are in scope.

**What that table does and does not show.** Each change removed the path
it was aimed at from the late list: the first row's three are gone from
the second, the second's `win_q` from `cnt_q` is gone from the third.
**The total did not follow**: 9.70, then 9.48 and 10.08, then 9.92 and
9.51. As committed the parser is the second row. What is left is the wall this section has described since round
8: a dozen paths of nine to eleven lookup tables from the window
register (`win_q` to the leading-zero count to the selected field to
`sev`; `win_q` through the CAVLC decode to `d_signs`) and from the state
register's decode to enables, each of them three or four connections of
1 to 2 ns longer than its logic, and a different one of them latest in
each placement. Half a nanosecond lies between two seeds of one netlist
and between two netlists at one seed, so no row of this table is better
than another. **The parser alone is at 100 MHz and not inside it**, and
shortening it further is the logic of those paths — a third phase for
an Exp-Golomb read, the CAVLC sign path split — which costs a cycle a
symbol and was not done.

*What follows is the section as it stood before, on earlier builds of
the flow and with a region given by hand.*

**With CABAC the parser does not hold 100 MHz: 9.65, 11.42 and 10.07 ns
routed at speed grade 2 on the three placement seeds tried.** One seed is
inside the clock, one is at it and one is 1.4 ns over. On `xc7a100t-fgg484`
(the target XC7A100T-2FGG484I's own device file): `reticle fpga
ip/video/h264_parse/rtl/*.v --top h264_parse --device xc7a100t-fgg484
--speed-grade 2 --timing-driven --bitstream`, a 10 ns clock and the 47
ports on banks 34 and 35. Measured by Reticle's delay model fitted to
Vivado's -- not by Vivado, and not on a part. The CAVLC column is the
commit before CABAC, built again the same day with the same flow, because
the flow has moved since the 9.37 / 9.10 / 9.12 ns this section used to
give for it:

| `--place-seed` | CAVLC only | with CABAC | bitstream decoded back (with CABAC) |
|---|---|---|---|
| 1 (the default) | 9.74 ns | **9.65 ns** | 746 435 bits, none unexplained |
| 2 | 9.55 ns | **11.42 ns** | 727 549 bits, none unexplained |
| 3 | 9.17 ns | **10.07 ns** | 721 657 bits, none unexplained |

and in each, the interconnect the bits select is exactly what the router
chose.

**What is late, by seed.** At seed 3 one endpoint is over the clock, by
0.07 ns, and it is the path this section has always ended on: the
fixed-length read of a header field, from the state register through the
field's width and the shift of the window by it into `uval`. At seed 2
that path is 11.42 ns and it is not alone: the context memory's write
data is 11.10, and a dozen enables decoded from the state register
(`mpred_q`, `wrem_q`, `t8_q`, the output slot) are between 10.3 and 11.1.

Read side by side, the builds whose late paths were listed (seeds 2 and
3, and round 9's seed 1 below) say the same thing. The paths from the
state register all go through one lookup table of its decode, and each
time the placer put that table 47 to 56 rows from the register, in the
rows where CABAC's block RAMs are, so the first three levels of every one
of those paths take 4.8 to 5.8 ns, most of it the routes there and back.
**The likely reason, which was not checked, is that `h264_cabac` reads
the same decode through `op` and its request**, and one table is being
pulled between two halves of the design. The context's write data, which
is the arithmetic decoder's own path, has the same shape at seed 2: the
comparison that decides the bin is ready at 6.5 ns, and the last table
before the RAM's data input was placed 38 rows from the RAM. That table
also takes the slice-start initialisation's value, which may be why; that
was not checked either.

So the summary is: **the range and offset loop is not what loses
100 MHz** — nothing of `h264_cabac` is late at seeds 1 and 3, and at seed
2 its logic is done at 7.5 ns — **but the design is half as large again
as it was, the state register now reaches both halves, and the placement
no longer keeps its decode together.** The parser was 0.3 to 0.8 ns inside
the clock before; it had no room to give.

What would be tried next, none of it measured: `op` and the request
registered on the parser's side, so that CABAC reads a register of its
own and not the state's decode (a cycle more for each syntax element);
the initialisation's value held in a register that the write data's last
table can sit beside; and the header read as
`{32'd0, win} << rn` taking the top half, which is the same value without
the subtraction of `rn` from 32 in the middle of the late path. Each
build of this design took one to two hours on the machine as it was
loaded when this was written, which is why they are a list.

The first CABAC engine was further out, and that round is worth keeping:

| round | change | routed, seed 1 |
|---|---|---|
| 9 | CABAC: a bin decoded whole in its second cycle -- the context out of the block RAM, rangeTabLPS, the two subtractions, the renormalising shift of codIOffset and of the bit buffer | 11.16 ns, into the buffer |
| 10 | the shift moved to the cycle after, from registers: the machine needs only the bin there; the bit buffer 24 bits and filled whenever it holds 16 or fewer, so `take` is a comparison of one register | **9.65 ns** (11.42 and 10.07 at seeds 2 and 3) |

A block RAM's output arrives 2.3 ns into the cycle, where a flip-flop's
arrives in 0.5, and the context has to come from one or the other. Round
10 kept the RAM and shortened what follows it: the comparison that decides
the bin is at 6.6 ns of round 9's path, and everything after it there was
the shifter. Round 10 added no cycle: every stream is the same number of
cycles after it as before. Round 9 was built at seed 1 only.

Before CABAC it took eight rounds, each found by reading the latest path
the router reported, and the path to the answer is the useful part:

| round | change | routed |
|---|---|---|
| 1 | one cycle a syntax element, the window a combinational rotator | 22.0 ns |
| 2 | the window registered in `h264_bits`; each reading state in two phases, decode latched then acted on | 15.9 ns |
| 3 | leading zeros as a tree, not a 32-step priority chain; a CAVLC level in three steps; bytes zeroed as they are consumed instead of a mask on the window | 12.6 ns |
| 4 | `consume` latched with the decode, so it is a function of registers and the output slot only | 12.9 ns |
| 5 | a read past a NAL unit's end flagged by the bit reader and reported a state later, instead of compared before consuming | 11.3 ns |
| 6 | ue(v) by selecting one of sixteen fixed fields rather than shifting; se(v) from codeNum + 1 at 17 bits; the nC walk latched a cycle before a block starts | 9.53 ns at seed 1, but 9.9 to 10.6 by seed one commit later |
| 7 | `S_RESW` kept as a register of its own (`resw_q`), and the CAVLC block's `go` made of it, the phase and the output slot; a second phase's `go` needs nothing else; the 256 bits of levels written whenever their state is current, so their enables no longer hang on `go` | 9.93 / 10.64 / 10.07 ns |
| 8 | ue(v) and se(v) worked out for every code length in parallel with the leading-zero count, which then only selects; the window rotated from the ring before this cycle's zeroing; the predicted intra mode latched in the first phase; the long Exp-Golomb path's arithmetic in a third state (`S_LONG3`), reading codeNum + 1 whole; the bits after a level's prefix by a shift without an adder; suffixLength updated from the latched levelCode; the residual's neighbour lookup on its own block index; nC latched and its class worked out as the block starts | **9.37 / 9.10 / 9.12 ns** |

Round 4 is not a regression worth worrying about: the path it removed was
replaced by the next one down, which round 5 then cut. Round 6's number
was one seed, and the next commit's three seeds showed how far that is
from a margin: a design within a quarter of a nanosecond of the clock
moves across it with the placement. Rounds 7 and 8 were judged on three
seeds each.

The cycles a symbol went from one to two, and three for a level, at
rounds 2 and 3; rounds 4 to 8 added none, except a third state on the
long Exp-Golomb path (codes over 31 bits, which no libx264 stream here
has): the 720p stream is 745 014 cycles after round 8 against 745 080
before it, and the six committed corpora are the same to the cycle but
for `pcm`, one more. That was cheap, because the one-cycle design was
nine times inside the budget on the streams 720p30 actually sends.

## Resources

On `xc7a100t-fgg484`, from the seed-1 build (`--report`), before CABAC
and with it:

| | CAVLC only | with CABAC | of the XC7A100T |
|---|---|---|---|
| LUTs | 7 827 | **11 458** | 18.1 % of 63 400 |
| flip-flops (`FDCE` + `FDPE`) | 1 971 (1 926 + 45) | **2 559** (2 506 + 53) | 2.0 % of 126 800 |
| `CARRY4` | 332 | 479 | |
| `MUXF7` / `MUXF8` | 381 / 154 | 584 / 208 | |
| `RAMB36E1` / `RAMB18E1` | 3 / 1 | **5 / 2** | 135 RAMB36 |
| DSP | 0 | 0 | |
| mapped logic depth | 10 | 10 | |

The left column was built again from the commit before CABAC with the
same flow as the right, so the two are comparable; it is what this
section said before (one `MUXF7` aside).

CABAC is 3 631 lookup tables, 588 flip-flops and three block RAMs: the
context memory (512 x 7, a `RAMB18E1`), its line buffer of upper
neighbours (128 x 71, a `RAMB36E1`) and the initialisation ROM (2 048 x
16, a `RAMB36E1` with contents). The other block RAMs are the CAVLC line
buffer (one 57-bit word per macroblock column, 128 columns), the PPS store
(256 x 43) and the SPS store (32 x 95). No multiplier: m x SliceQPY is six
shifted adds on carry chains, once a context at a slice's start.

**With scaling matrices** (2 December 2026), mapped the same way, the
commit before and this one:

| | before | with scaling lists |
|---|---|---|
| LUTs | 11 458 | **11 732** |
| flip-flops | 2 559 | **2 664** |
| `CARRY4` | 479 | 481 |
| `MUXF7` / `MUXF8` | 584 / 208 | 586 / 210 |
| `RAMB36E1` / `RAMB18E1` | 5 / 2 | **7 / 1** |
| mapped logic depth | 10 | 10 |

274 lookup tables and 105 flip-flops: the list walk, the fill, the
resolution and the default lists' table. Two block RAMs more and one
smaller: the lists themselves (4 096 x 8, a `RAMB36E1`), and the SPS
store, which the sixteen bits of list flags take from 95 bits to 111 and
so from a `RAMB18E1` to a `RAMB36E1`.

**Routed, no path of the lists is late and the parser with them makes
the 10.67 ns it made without them — at one seed of three. At the other
two it is 12.35 and 14.27 ns, on paths that are route and not logic.** `testdata/ip/h264_parse_fpga.v` (the parser behind four
pins), `testdata/ip/h264_dec_fpga.xdc`, `--region 0,0,147,208 --max-pips
90000000 --timing-driven`, grade 2, measured 2 to 3 December 2026.
Neither column is comparable with *Timing* above, which is the parser
with its 47 ports on two banks in the box the flow draws round them; the
whole die was needed here because the box round four pins holds 10 640
lookup-table sites and the parser with the lists wants 11 175.

| `--place-seed` | before the lists | with them | latest endpoints with them |
|---|---|---|---|
| 1 | 10.68 ns, 38 late | **14.27 ns**, 2 001 late | CAVLC neighbour registers (`ltcy_v`, `lmd_v`): one path with three crossings of the die |
| 2 | 10.96 ns, 294 late | **12.35 ns**, 137 late | `u_cav.d_signs`: one connection of 5.1 ns over 148 rows |
| 3 | not run | **10.67 ns**, 16 late | `uval`, `st_q`, `uev`: the bit window's path, which *Timing* has always ended on |

Before the lists, seed 2 ends on `ph_q` and the sub-macroblock counters.  Every bitstream decodes whole, none unexplained, the arcs exactly the
router's (with the lists 739 473, 741 097 and 740 149 set bits; before
716 587 and 714 499).

**This section first said, from seed 1 alone, that the lists had made
the worst path 3.6 ns worse and recorded it as a regression.** Five
builds say something narrower:

- With the lists the parser is 10.67 ns at seed 3, which is what it was
  without them at seed 1, and on the same path.
- The three seeds' worst paths are three different paths, and in the two
  slow ones the time is route, not logic: seed 1's has eight lookup
  tables at 0.1 ns each in 14.27 ns, a table placed 79 rows from both the
  register that drives it and the table it drives; seed 2's has one
  connection of 5.1 ns.
- No endpoint of the lists' own logic is late at seed 2 or 3. At seed 1
  the latest is `pic_pps_q`'s enable, 11.78 ns, among 2 000 others of
  every part of the parser in a placement that late everywhere.
- Read from the source: the lists' registers and the CAVLC neighbour
  registers are written in the same clocked block, so they share the
  state register `st_q` and `go`, and nothing else. `go` is made of
  `rt`, a decode of the state that the four new states do not enter
  (they read no bits and take the default); `ltcy_v`'s enable is `go`
  with the state being `S_MB_END`, as it was.

So the logic is not slower, and nothing was changed in the RTL: there
is no path to shorten, and moving the lists to a machine of their own
would be a change aimed at nothing measured. **What is not settled is
whether the larger netlist places worse on average.** Before the lists
both seeds tried were tight (10.68, 10.96); with them two of three were
not, and 3.6 ns lie between seeds of one netlist. Two seeds against
three cannot tell a harder placement from luck. What the timing work
should take from this: on the whole die this flow's placer can leave a
lookup table 80 rows from everything it talks to, one seed is not a
figure for this block, and a fixed region or a floorplan is the first
thing to try.

The lookup tables are the machine that picks the next bin and its context
— some twenty ctxIdx sums, one for each place a bin is asked for — the two
96-bit vectors of mvd magnitudes with a write mask a partition wide, and
the 64-bit significance map with its priority encoder. Nothing was done
to make it small; round 8 of *Timing* had already spent 1 200 on the
sixteen parallel Exp-Golomb subtractors.

The flip-flops are mostly the current macroblock's context (16
TotalCoeffs and 16 modes, the chroma counts, the left neighbour's column,
and for CABAC the mvd magnitudes, coded_block_flags and the significance
map), the CAVLC block's 16 levels, the active parameter sets and the 256
PPS valid bits.

**The bit reader's window in two steps** (10 December 2026). `h264_bits`
took its 32-bit window as one 64-bit rotation, a shift each way ORed,
of which only the top half was used. It is now the five bytes from the
read pointer's byte, chosen round the ring, then shifted by the bit
offset inside the first: eight places where there were 64. Mapped alone
(`--top h264_parse`, `MAX_W_MBS` 80, by one build of the flow):
**5 609 → 5 455 LUT6** in the Constrained Baseline build, 12 675 →
12 414 in the full one; mapped depth 10, as before. A cycle's window is
the same bits; every test of `tests/ip_h264_parse.rs` passes and every
stream decodes as it did. The share was smaller than *The third round*
of `ip/video/h264_dec/README.md` guessed (some 500): the netlist split
there counted the decoders behind the window with it.

**Registers written in part or inside the state machine's case** (10
December 2026, later; `ip/video/h264_dec/README.md`, *The fifth
round*). The flow builds a register written in part, or written inside
a `case` branch, as one enable for the whole register and a choice per
bit between the bit and its new value. Two such places were changed,
each measured alone as above, and one kept:

- the macroblock's context (each 4x4 block's TotalCoeff and
  Intra4x4PredMode, four vectors a block's field of which its condition
  wrote) is now arrays, an element a block, written in the same loop
  on the same conditions: **5 455 → 5 279 LUT6**. The elements are not
  reset — every macroblock, skipped and I_PCM ones too, starts (I_PCM:
  ends) with `clear_mb`, which writes all of them before anything reads
  one, and an initial block gives them reset's values. *With the reset
  kept, the flow mapped the elements onto a synchronous reset* (`FDRE`
  and `FDSE` with `rst_n` on R or S) where the RTL says an asynchronous
  one: observed in the mapped netlist, not looked into further, and
  avoided rather than relied on. *Looked into since* (11 December 2026):
  "not looked into further" left it open whether the RTL or the flow was
  at fault, and it was the flow. Process lowering made every write to an
  array element a clocked memory write port, the reset branch's included,
  so an array reset asynchronously came out of synthesis with a
  synchronous reset on every backend, silently; `sdram_burst` and
  `rv64imac_debug` were already built that way. Fixed in the commit
  "fix(synth): an array reset asynchronously keeps its asynchronous
  reset": such a reset is now the elements' asynchronous reset, and what
  cannot be built so is refused (`S0046`). `docs/equivalence.md`, *What
  neither check sees*, has how it was found and why no check caught it.
  The elements here still do not reset, which `clear_mb` makes
  unnecessary; whether keeping the reset now costs anything was not
  measured;
- *tried and reverted:* sixteen fields that one state writes whole
  (the SPS's profile, level, id, size, max_num_ref_frames and
  log2_max_frame_num; the PPS's id, SPS id, initial QP and chroma
  offset; first_mb_in_slice, the PPS id, frame_num and SliceQPY of a
  slice; the picture's PPS id; a long Exp-Golomb code's value) written
  after the case by a plain `if` on that state and on the case's own
  condition: 5 279 → 5 145, every parser test passing — and the
  decoder routed at 10.43 ns with it, this block's window
  (`u_bits.win_q`) at the top, where without it the same sources route
  at 9.60 ns (seed 1 each; `ip/video/h264_dec/README.md`, *The fifth
  round*). The enables take `go` and `overrun`, which are on that
  path's nets; whether that or the placement made the difference was
  not separated.

Mapped depth 10 throughout. Every test of `tests/ip_h264_parse.rs`
passes, the model's token dumps among them. More of the parser is
written this way (the fields its states write besides others, the
token register that every state emits into) and was not looked at;
the reverted change says to route anything done to it.

## Regenerating

```sh
python3 ip/video/h264_parse/tools/gen_vlc.py > ip/video/h264_parse/rtl/h264_vlc.v
python3 ip/video/h264_parse/tools/gen_cabac.py > ip/video/h264_parse/rtl/h264_cabac_tables.v
tools/h264_dumps.sh        # the model's token dumps, testdata/ip/h264_tokens_*.txt
python3 ip/video/h264_parse/tools/make_corpus.py NAME 'FFMPEG ARGS' > testdata/ip/h264_parse_NAME.txt
python3 ip/video/h264_parse/tools/make_pcm.py /tmp/pcm.264
python3 ip/video/h264_parse/tools/make_corpus.py pcm file:/tmp/pcm.264:2 > testdata/ip/h264_parse_pcm.txt
```

`H264_DUMP_DIR=<dir>` makes `h264_parse_agrees_with_ffmpeg_on_every_macroblock`
write each corpus's tokens there, one hex word a line, for comparing with
another decoder. `RETICLE_H264_STREAMS=<dir>` points
`h264_parse_matches_the_model_on_whole_streams` at another directory of
`.264` streams, and `RETICLE_H264_EXTRA=<dir>` adds its streams to what
`h264_parse_cycles_per_macroblock` measures (`RETICLE_H264_EXTRA_ONLY`
measures nothing else).

## Open

- Interlace and MBAFF, 4:2:2 and 4:4:4, high bit depth. (*This list
  ended "scaling matrices" until 2 December 2026, and began "B slices
  with CABAC" until 4 December.*)
- Scaling lists for a seq_parameter_set_id above 3 or a
  pic_parameter_set_id above 7, and matrices that change inside a
  picture.
- CABAC at more than half a bin a cycle. *Throughput* has what that costs.
- `level_prefix` 17 to 19, which a High profile stream at very low QP may
  use: the window is 32 bits and the code is up to 36.
- Nothing here has run on a part.
