# The H.264 decoder

A 720p30 H.264 decoder for an XC7A100T, built as a pipeline of IP
packages:

```text
bytes ─► h264_parse ─► h264_mvpred ─► h264_dpb ─┬─► h264_recon ─► SDRAM (writes)
                                                │        ▲ prediction samples
                                                └─► h264_inter ◄─ SDRAM (reads)
```

`ip/video/h264_dec` is the five joined (`h264_dec`) and holds `h264_dpb`,
the decoded picture buffer manager; its section is below the inter
prediction's.

Everything here is written from ITU-T Recommendation H.264, edition V16
(06/2026). Clause and table numbers below are that
Recommendation's. No other decoder's source was read; ffmpeg and ffprobe are
run as black boxes to make streams and to check answers.

This file is the **interface** between the packages. The token stream section
is owned by `ip/video/h264_parse` and every other stage conforms to it; the
software model's dump format has a section of its own further down.

## 1. The syntax token stream

`h264_parse` turns an Annex B byte stream into a stream of 32-bit tokens:

```text
tok_valid, tok_ready, tok[31:0]        tok = {tag[7:0], data[23:0]}
```

A token moves on a clock edge where `tok_valid && tok_ready`. Bits of `data`
that a tag does not define are **zero**, always, so a later version can give
them a meaning without breaking a consumer that ignores them. A consumer must
ignore a tag it does not know.

**Signed** fields are two's complement in the width given. Nothing is
saturated silently: a value the field cannot hold is an `ERROR` token instead.

### 1.1 Tag space

| range | what |
|---|---|
| `0x00` | never emitted; a zero tag is a bug |
| `0x01`–`0x0F` | sequence, picture and slice level |
| `0x10`–`0x1F` | macroblock level (`0x16` `MV` is produced by `h264_mvpred`, not the parser; `0x1A` `SPS_POC1` is a sequence-level exception, below) |
| `0x20`–`0x2F` | residual |
| `0x30`–`0x3E` | raw samples |
| `0x3F` | `MB_END` |
| `0x40`–`0x4F` | structure ends |
| `0x50` | `SCL`, a picture's scaling matrices |
| `0x51`–`0x7E` | spare, reserved for the parser (B extras) |
| `0x7F` | `ERROR` |
| `0x80`–`0xFF` | reserved for tokens a **later stage** inserts; the parser never emits them |

### 1.2 Sequence and slice tokens

| tag | name | data |
|---|---|---|
| `0x01` | `SPS_DIMS` | `[23:12]` PicWidthInMbs, `[11:0]` FrameHeightInMbs |
| `0x07` | `SPS_INFO` | `[23:16]` profile_idc, `[15:8]` level_idc, `[7:3]` max_num_ref_frames (0..16), `[2]` frame_mbs_only_flag, `[1]` direct_8x8_inference_flag, `[0]` gaps_in_frame_num_value_allowed_flag |
| `0x08` | `SPS_POC` | `[23:22]` pic_order_cnt_type, `[21:17]` log2_max_frame_num (4..16), `[16:12]` log2_max_pic_order_cnt_lsb (4..16; 0 when pic_order_cnt_type ≠ 0), `[11:10]` chroma_format_idc, `[9:7]` bit_depth_luma_minus8, `[6:4]` bit_depth_chroma_minus8, `[3]` delta_pic_order_always_zero_flag |
| `0x1A` | `SPS_POC1` | pic_order_cnt_type 1 parameters (8.2.1.2), **emitted only when pic_order_cnt_type == 1**, as a run of tokens behind `SPS_POC`: first `[7:0]` num_ref_frames_in_pic_order_cnt_cycle (N, 0..64), then `[23:0]` offset_for_non_ref_pic (signed), then `[23:0]` offset_for_top_to_bottom_field (signed), then N tokens each `[23:0]` a prefix sum of offset_for_ref_frame[0..i] (signed); the last is ExpectedDeltaPerPicOrderCntCycle. The DPB reads them and does not pass them on, so a non-type-1 stream's token sequence is byte-identical to before this token existed. An SPS whose cycle is longer than 64 is dropped (a slice that then finds no SPS reports `ERROR` code 3) |
| `0x09` | `SPS_CROP` | `[23:18]` frame_crop_left_offset, `[17:12]` right, `[11:6]` top, `[5:0]` bottom, in the crop units of 7.4.2.1.1 (two luma samples each way for 4:2:0 frames); all zero when frame_cropping_flag is 0 |
| `0x50` | `SCL` | one weight of the picture's scaling matrices: `[23:21]` list (0..5 the 4x4 lists Intra Y, Cb, Cr, Inter Y, Cb, Cr; 6 and 7 the 8x8 lists Intra Y and Inter Y), `[13:8]` index in the list, which is the zig-zag scan (0..15, or 0..63), `[7:0]` the weight (1..255) |
| `0x02` | `SLICE_HDR` | `[23:20]` slice_type % 5 (0 P, 1 B, 2 I, 3 SP, 4 SI), `[19]` IdrPicFlag, `[18:17]` nal_ref_idc, `[16]` entropy_coding_mode_flag, `[15]` constrained_intra_pred_flag, `[14]` transform_8x8_mode_flag, `[13]` weighted_pred_flag, `[12:11]` weighted_bipred_idc, `[7:0]` pic_parameter_set_id |
| `0x06` | `SLICE_FIRST` | `[23:0]` first_mb_in_slice |
| `0x0A` | `SLICE_POC` | `[23:22]` which: 0 pic_order_cnt_lsb (unsigned), 1 delta_pic_order_cnt_bottom, 2 delta_pic_order_cnt[0], 3 delta_pic_order_cnt[1]; `[21:0]` value, the deltas signed |
| `0x05` | `SLICE_REF` | `[23:20]` num_ref_idx_l0_active_minus1 (0 in I slices), `[19:16]` num_ref_idx_l1_active_minus1 (0 unless B), `[15:0]` frame_num |
| `0x0B` | `RPLM` | one ref_pic_list_modification operation: `[23]` list (0 or 1), `[22:21]` modification_of_pic_nums_idc (0, 1 or 2; the closing 3 is not emitted), `[16:0]` abs_diff_pic_num_minus1 or long_term_pic_num |
| `0x0C` | `PWT_DENOM` | `[5:3]` chroma_log2_weight_denom, `[2:0]` luma_log2_weight_denom |
| `0x0D` | `PWT` | one explicit weight: `[23]` list, `[22:18]` ref_idx, `[17:16]` component (0 Y, 1 Cb, 2 Cr), `[15:8]` weight (signed), `[7:0]` offset (signed). Emitted only where the stream's `luma_weight_lX_flag` / `chroma_weight_lX_flag` is 1; an entry not emitted has the default weight 2^denom and offset 0 |
| `0x0E` | `DRPM` | dec_ref_pic_marking, emitted for every slice with nal_ref_idc ≠ 0: `[2]` no_output_of_prior_pics_flag, `[1]` long_term_reference_flag (IDR only), `[0]` adaptive_ref_pic_marking_mode_flag (non-IDR only) |
| `0x0F` | `MMCO` | one memory_management_control_operation (1..6): `[23:21]` operation, `[20:16]` long_term_frame_idx (ops 3 and 6) or max_long_term_frame_idx_plus1 (op 4), `[15:0]` difference_of_pic_nums_minus1 (ops 1 and 3) or long_term_pic_num (op 2). The closing 0 is not emitted |
| `0x03` | `SLICE_QP` | `[23:16]` SliceQPY (signed), `[15:8]` chroma_qp_index_offset (signed), `[7:0]` second_chroma_qp_index_offset (signed; equal to the first when the PPS does not carry it) |
| `0x04` | `SLICE_DBLK` | `[23:22]` disable_deblocking_filter_idc, `[21]` direct_spatial_mv_pred_flag (0 unless B), `[20:19]` cabac_init_idc (0 unless CABAC), `[15:8]` FilterOffsetA (signed, = slice_alpha_c0_offset_div2 << 1), `[7:0]` FilterOffsetB (signed) |
| `0x40` | `SLICE_END` | the slice's last macroblock has been sent |
| `0x41` | `PIC_END` | the picture's last macroblock has been sent; follows that slice's `SLICE_END` |

### 1.3 Order at slice level

Every slice is, in this order:

```text
[SPS_DIMS SPS_INFO SPS_POC SPS_POC1*    only when first_mb_in_slice == 0
 SPS_CROP                               SPS_POC1 only when pic_order_cnt_type == 1
 SCL x224]                              ... and the active SPS or PPS has a matrix
SLICE_HDR SLICE_FIRST
SLICE_POC*                              pic_order_cnt_lsb, then the deltas, each when present
SLICE_REF
RPLM*                                   list 0's operations, then list 1's
[PWT_DENOM PWT*]                        when weighted prediction applies to the slice
[DRPM MMCO*]                            when nal_ref_idc != 0
SLICE_QP SLICE_DBLK
macroblocks…
SLICE_END [PIC_END]
```

**Why two slice fields sit in `SLICE_DBLK`.** direct_spatial_mv_pred_flag and
cabac_init_idc follow the variable-length parts of the header (the reference
list modification, the weights, the marking), so `SLICE_HDR`, which is
emitted before those, cannot carry them without the parser buffering every
`RPLM`, `PWT` and `MMCO` of the slice. `SLICE_DBLK` is the last header token
and the first place both are known.

**Scaling matrices are a picture's, and are sent whole or not at all.**
When the active SPS or the active PPS has a scaling matrix, the picture's
first slice carries all eight lists as 224 `SCL` tokens — lists 0 to 7 in
order, each list's entries in index order — **with every rule of 7.4.2.1.1
and 7.4.2.2 already applied**: a list the PPS sends, a list it leaves to
the SPS (fall-back rule B) or to a default list (rule A), a list that
falls back to the one before it, a list whose first delta_scale says "the
default" (Tables 7-3 and 7-4), and a list that ends early and repeats its
last value. A consumer needs no table of its own and no rule. When neither
set has a matrix there is no `SCL` token, and every weight is 16
(Flat_4x4_16, Flat_8x8_16): **a consumer must go back to 16 at every
`SPS_DIMS`**, which is how it learns that a picture after one with
matrices has none. The lists are in the syntax's order, the zig-zag scan,
so `SCL`'s index is a `COEF`'s scan position; weightScale(i, j) is the
weight at the index the inverse scan of 8.5.6 or 8.5.7 puts at (i, j).
With transform_8x8_mode_flag 0 lists 6 and 7 are still sent, resolved by
the same rules, and nothing uses them.

**A picture starts** at a slice whose first_mb_in_slice is 0: arbitrary slice
order is outside this decoder, so that is the first slice. **A picture ends**
when a slice's last macroblock is macroblock PicSizeInMbs − 1, and `PIC_END`
follows that `SLICE_END`. Slices with redundant_pic_cnt > 0 are dropped
whole and emit nothing.

### 1.4 Macroblock tokens

| tag | name | data |
|---|---|---|
| `0x10` | `MB_START` | `[23:12]` mb_x, `[11:0]` mb_y |
| `0x11` | `MB_TYPE` | `[23:19]` kind (table below), `[18:17]` partition 0 prediction (`bit 0` uses list 0, `bit 1` uses list 1; 0 for intra, direct and skipped macroblocks, and for P_8x8 and B_8x8, whose prediction is per sub-macroblock: Table 7-13 gives their MbPartPredMode as na), `[16:15]` partition 1 prediction (0 unless there are two partitions), `[14:13]` Intra16x16PredMode (0 unless I_16x16) |
| `0x15` | `SUB_MB_TYPE` | `[15:12]` sub_mb_type[0], `[11:8]` [1], `[7:4]` [2], `[3:0]` [3], the raw values of Tables 7-17 (P) and 7-18 (B) |
| `0x13` | `I4_MODE` | `[7:4]` luma4x4BlkIdx, `[3:0]` Intra4x4PredMode — the **final** mode |
| `0x17` | `I8_MODE` | `[5:4]` luma8x8BlkIdx, `[3:0]` Intra8x8PredMode — the final mode |
| `0x18` | `REF_IDX` | `[23]` list, `[22:21]` mbPartIdx, `[4:0]` ref_idx |
| `0x14` | `MVD` | `[23]` list, `[22:21]` mbPartIdx, `[20:19]` subMbPartIdx (0 outside P_8x8/B_8x8), `[18]` component (0 horizontal, 1 vertical), `[15:0]` mvd (signed, quarter samples) |
| `0x16` | `MV` | not the parser's: inserted by `h264_mvpred`, see its section |
| `0x19` | `MB_CBP` | `[8]` transform_size_8x8_flag, `[7:6]` intra_chroma_pred_mode (0 for inter), `[5:0]` coded_block_pattern (`[3:0]` luma, one bit per 8x8; `[5:4]` chroma 0..2): the one I_16x16's mb_type implies, and 0 for I_PCM and skipped macroblocks |
| `0x12` | `MB_QP` | `[7:0]` QPY (signed) after mb_qp_delta |
| `0x3F` | `MB_END` | — |

`MB_TYPE` kinds:

| kind | mb_type | kind | mb_type |
|---|---|---|---|
| 0 | I_NxN (I_4x4, or I_8x8 when `MB_CBP[8]`) | 8 | P_8x8ref0 |
| 1 | I_16x16 | 9 | P_Skip |
| 2 | I_PCM | 10 | B_Direct_16x16 |
| 3 | SI | 11 | B 16x16 (prediction in `[18:17]`) |
| 4 | P_L0_16x16 | 12 | B 16x8 |
| 5 | P_L0_L0_16x8 | 13 | B 8x16 |
| 6 | P_L0_L0_8x16 | 14 | B_8x8 |
| 7 | P_8x8 | 15 | B_Skip |

16..31 are spare. An intra macroblock in a P or B slice has the same kind as
in an I slice.

### 1.5 Order within a macroblock

```text
MB_START
MB_TYPE
[SUB_MB_TYPE]                           P_8x8, P_8x8ref0, B_8x8
[I4_MODE x16 | I8_MODE x4]              I_NxN, in block index order
[REF_IDX… MVD…]                         inter, in the order of 7.3.5.1 / 7.3.5.2
MB_CBP
MB_QP
[PCM x128 | (COEF_BLK COEF*)*]
MB_END
```

**`MB_TYPE` comes before the prediction tokens and `MB_CBP` after them**,
because coded_block_pattern and transform_size_8x8_flag follow mb_pred in the
syntax: putting them in `MB_TYPE` would make the parser buffer every `MVD`
of a macroblock, and a consumer of the motion vectors needs the partition
shape before the first `MVD`, not after the last.

**Inter prediction tokens.** In mb_pred order: a `REF_IDX` for each partition
that uses list 0, then for each that uses list 1, then the two `MVD`s
(horizontal, then vertical) of each partition for list 0, then for list 1.
In sub_mb_pred order: `REF_IDX` for each non-direct sub-macroblock that uses
list 0, then list 1; then for list 0 each sub-macroblock's sub-partitions'
`MVD` pairs, then for list 1. **A `REF_IDX` is emitted even where the syntax
infers it** — num_ref_idx_active_minus1 = 0, or P_8x8ref0 — with the
inferred value 0, so that no consumer has to know when a ref_idx is present.
A B_8x8 direct sub-macroblock has neither token.

**Skipped macroblocks** — each macroblock of an mb_skip_run — are
`MB_START, MB_TYPE (P_Skip or B_Skip), MB_CBP (0), MB_QP, MB_END`. Their
motion vectors are `h264_mvpred`'s to derive.

**`MB_QP` is emitted for every macroblock**, skipped and I_PCM included,
with the QPY the spec gives it: QPY,PRED when mb_qp_delta is absent. The
parser does the wraparound of 7.4.5: QPY = ((QPY,PRED + mb_qp_delta + 52) %
52) for 8-bit video. Deblocking's rule that an I_PCM macroblock counts as
qP = 0 (8.7.2.2) is recon's to apply; `MB_QP` carries the syntax's value.

### 1.6 Residual tokens

| tag | name | data |
|---|---|---|
| `0x20` | `COEF_BLK` | `[23:20]` category (table below), `[19:16]` block index, `[4:0]` TotalCoeff |
| `0x21` | `COEF` | `[23:18]` scan position, `[15:0]` level (signed) |
| `0x30` | `PCM` | three samples, the first in `[7:0]`, then `[15:8]`, `[23:16]` |

| category | block | block index | positions |
|---|---|---|---|
| 0 | Intra16x16DCLevel | 0 | 0..15 in the 4x4 zig-zag of the DC matrix |
| 1 | Intra16x16ACLevel | luma4x4BlkIdx | 1..15 |
| 2 | LumaLevel4x4 | luma4x4BlkIdx | 0..15 |
| 3 | ChromaDCLevel, Cb | 0 | 0..3, the index into chromaDCLevel (raster of the 2x2 c) |
| 4 | ChromaDCLevel, Cr | 0 | 0..3 |
| 5 | ChromaACLevel, Cb | chroma4x4BlkIdx (0..3) | 1..15 |
| 6 | ChromaACLevel, Cr | chroma4x4BlkIdx | 1..15 |
| 7 | LumaLevel8x8 | luma8x8BlkIdx | 0..63 (CABAC only) |
| 8..15 | spare (4:4:4's Cb and Cr luma-like categories) | | |

**A scan position is the coefficient's index in the block's full zig-zag
scan** (frame scan, 8.5.6), so an AC-only block's first coefficient is at 1,
not 0 as in the `i16x16AClevel` array: recon need not know which blocks are
AC-only to place a coefficient. Positions are in coded order, not
dequantised or inverse-scanned; that is recon's.

**Which blocks get a `COEF_BLK`.** Exactly the blocks whose residual_block()
the syntax of 7.3.5.3 parses: the Intra16x16 DC block always for I_16x16;
the 4x4 luma blocks of each 8x8 whose coded_block_pattern bit is set; both
chroma DC blocks when coded_block_pattern's chroma part is nonzero; all eight
chroma AC blocks when it is 2. A block that is parsed gets its `COEF_BLK`
even when its TotalCoeff is 0. A block that is not parsed has TotalCoeff 0
and no token. Order is parse order: luma DC, luma blocks by luma4x4BlkIdx,
Cb DC, Cr DC, Cb AC 0..3, Cr AC 0..3.

**`COEF` tokens follow their `COEF_BLK`, one per nonzero level, TotalCoeff of
them, in descending scan position** — the order CAVLC codes them in, and
the order CABAC does too: its significance map goes up the scan, but the
levels after it are coded from the last coefficient down (7.3.5.3.3), and
a level is a token as it is decoded. A consumer should still not depend on
the order.

*This paragraph said, before CABAC was written, that CABAC's tokens would
come in ascending order. That was a reading of the significance map alone;
the model's dumps had it right, and `h264_parse` emits what they hold.*

**8x8 transform with CAVLC.** CAVLC codes an 8x8 block as four interleaved
4x4 residual_block()s (7.3.5.3.2). The parser emits them as what they are in
the syntax: category 2, block indices 4·luma8x8BlkIdx + i, positions 0..15.
The 8x8 position is `4 * position + (block index & 3)`; recon applies it.
TotalCoeff is the 4x4 parse's.

**8x8 transform with CABAC.** CABAC codes an 8x8 block as one
residual block of 64 coefficients (7.3.5.3.1), so that is what the parser
emits: one `COEF_BLK` of category 7 for each 8x8 whose coded_block_pattern
bit is set, block index luma8x8BlkIdx, positions 0..63 in the 8x8 zig-zag
scan. It has no coded_block_flag in 4:2:0, so its TotalCoeff is at least 1;
and the field is five bits, so **it saturates at 31**: a block with 31
coefficients or more says 31, and a consumer counts the `COEF` tokens that
follow. The two forms of an 8x8 block are therefore different tokens for
the same coefficients, by `SLICE_HDR[16]`: four category-2 blocks with
CAVLC, one category-7 block with CABAC. Position p of the 8x8 scan is
position p >> 2 of CAVLC's block p & 3.

**I_PCM** is 128 `PCM` tokens: 256 luma samples in raster order within the
macroblock, then 64 Cb, then 64 Cr, three to a token. 8-bit only.

### 1.7 What the parser resolves, and what it leaves

Resolved by the parser:

- start codes, emulation prevention bytes, NAL unit types, SPS and PPS
  storage by id and activation at each slice;
- every syntax element of the slice header, with the PPS defaults applied
  (num_ref_idx_active, SliceQPY = 26 + pic_init_qp_minus26 + slice_qp_delta,
  FilterOffsetA/B doubled from the `_div2` fields, deblocking idc 0 when
  absent);
- mb_skip_run expanded into skipped macroblocks with their positions;
- mb_type to kind, prediction flags and Intra16x16PredMode, and the cbp an
  I_16x16 mb_type implies;
- coded_block_pattern's me(v) mapping (Table 9-4);
- QPY after mb_qp_delta, with the wraparound;
- **Intra4x4PredMode and Intra8x8PredMode**, from prev_intra_pred_mode_flag,
  rem_intra_pred_mode and the neighbours' modes (8.3.1.1, 8.3.2.1),
  including the unavailable, non-I_NxN and constrained_intra_pred rules;
- **the scaling matrices**: scaling_list() of 7.3.2.1.1.1 in both
  parameter sets, kept until a picture uses them, and Table 7-2's
  fall-back rules, applied when a picture starts — not when a PPS
  arrives, because rule B is about the SPS active with it (the model
  resolves a PPS against the SPS it names as it parses it, which is the
  same thing unless an SPS is sent again between a PPS and its use);
- **nC for every CAVLC coeff_token** (9.2.1) from the TotalCoeff of the
  neighbouring blocks, kept across the picture in a block RAM line buffer
  (I_PCM neighbours count 16, skipped ones 0);
- the whole of CAVLC: coeff_token, trailing ones, levels with suffixLength
  adaptation, total_zeros, run_before, to (position, level) pairs;
- **the whole of CABAC** (9.3) for I, P and (since 4 December 2026) B
  slices: the context variables
  from SliceQPY and cabac_init_idc, the arithmetic decoding engine, every
  binarisation, and every ctxIdxInc that looks at a neighbour (mb_skip_flag,
  mb_type, coded_block_pattern, mb_qp_delta, ref_idx, mvd,
  intra_chroma_pred_mode, coded_block_flag, transform_size_8x8_flag), kept
  across the picture in a second line buffer — for a B slice with
  ref_idx and mvd per list, and B_Skip and B_Direct_16x16 as 9.3.3.1.1
  counts them. A CABAC slice's tokens are a
  CAVLC slice's but for the 8x8 block above: mb_skip_flag is a P_Skip
  macroblock like one of an mb_skip_run, mb_type and coded_block_pattern
  are the same numbers, and no token says which coder a macroblock came
  through.

Left to later stages:

- motion vector prediction, P_Skip and direct vectors (`h264_mvpred`);
- weighted sample prediction: the parser surfaces the table (`PWT_DENOM`,
  `PWT`) and `h264_inter` applies it, to P slices and (3 December 2026)
  to B slices, whose implicit weights it makes with `h264_dpb`;
- picture order count, frame_num gaps, reference list construction and
  modification, and reference marking — the parser **surfaces** the syntax
  (`SLICE_POC`, `SLICE_REF`, `RPLM`, `DRPM`, `MMCO`) for the DPB manager,
  `h264_dpb` (below);
- chroma QP (Table 8-15 with chroma_qp_index_offset), dequantisation
  (with the weights `SCL` carries, by the block's list: 8.5.9), inverse
  scan and transforms, intra prediction, deblocking (`h264_recon`).

### 1.8 Errors

| tag | name | data |
|---|---|---|
| `0x7F` | `ERROR` | `[23:16]` code, `[15:0]` detail |

| code | meaning |
|---|---|
| 1 | unsupported SPS: chroma_format_idc ≠ 1, bit depth ≠ 8, frame_mbs_only_flag = 0, or a picture wider than the line buffer |
| 2 | unsupported PPS: num_slice_groups_minus1 > 0 (FMO) |
| 3 | a slice names a PPS or SPS that was never received |
| 4 | unsupported slice: SP or SI; a scaling matrix in an SPS whose seq_parameter_set_id is above 3 or a PPS whose pic_parameter_set_id is above 7, which is as far as lists are kept; or a slice that names another PPS than its picture's first slice did when either has a matrix (the matrices are sent once a picture). *Until 2 December 2026: "B, SP or SI, or scaling matrices", every one; until 4 December "a B slice with CABAC (a CAVLC one is tokenised since 3 December 2026), SP or SI"* |
| 5 | invalid syntax in slice data: no coeff_token matches, mb_type out of range, TotalCoeff + total_zeros too large, a run longer than the zeros left, a level out of range, a macroblock past the end of the picture; with CABAC, a ref_idx, mb_qp_delta, mvd or level whose binarisation runs past what the element can hold |
| 6 | the slice NAL ended inside a macroblock; with CABAC, the arithmetic decoder needed a bit the NAL unit does not have |
| 7 | the slice needs a tool this build of the parser left out (its `EN_*` parameters, `ip/video/h264_dec/README.md`, "Builds without some tools"): `detail` bit 0 CABAC, 1 a B slice, 2 transform_8x8_mode_flag, 3 explicit weighted prediction (weighted_pred_flag in a P slice, weighted_bipred_idc 1 in a B one), 4 a scaling matrix in either active parameter set, 5 pic_order_cnt_type 1 in the active SPS; or bit 6 alone, the slice names a pic_parameter_set_id at or above the build's `PPS_IDS` (a PPS with such an id is dropped as it arrives, silently, as an unused one would be). **After it the parser drops every NAL unit until reset**, so nothing more is decoded from that stream. Never sent by the default build, which leaves nothing out (10 December 2026; bits 5 and 6 later the same day) |

`detail` is the macroblock address for codes 5 and 6, the tools for code
7, and zero otherwise.
For code 6 the token of the read that ran off the end, if that read emitted
one, comes out before the `ERROR`, made from bits the NAL unit did not
have: the parser learns of the shortfall from the bit reader a state later,
which is what keeps the check off its longest path. An `ERROR` ends the
slice: nothing more is emitted for it — no `MB_END`,
`SLICE_END` or `PIC_END` — and the parser resumes at the next NAL unit.
**A damaged CABAC slice may not be reported at all**, or only macroblocks
after the damage: every bin after a wrong one is noise, and noise is a
valid stream until it asks for something impossible. What is guaranteed is
that the slice ends — in an `ERROR` or a `SLICE_END` — within the
picture's macroblocks. A
consumer resynchronises at the next `SLICE_HDR`. Unsupported SPS and PPS are
reported when a slice activates them, not when they arrive, so a stream that
carries one it never uses decodes cleanly.

### 1.9 Room left

- **CABAC** is written, for I and P slices and (4 December 2026) B
  slices; it added no token. Category 7
  (LumaLevel8x8) and positions up to 63, which were in the format for it,
  are now emitted.
- **8x8 transform**: `I8_MODE`, `MB_CBP[8]` and category 7 exist now.
- **B slices**: kinds 10..15, the list-1 bit of every list field, the
  partition prediction bits of `MB_TYPE`, `SUB_MB_TYPE`'s four bits per
  sub-macroblock (B's go to 12), and `SLICE_DBLK[21]` were in the format
  from the start, and **`h264_parse` emits them for CAVLC B slices**
  (3 December 2026) with no change to it. *As first written that day:
  "No stage behind the parser decodes a B slice yet: `h264_dpb` raises
  `status[7]`, and the decoder stops at the first B macroblock that
  needs a prediction nobody makes (observed on `b_cavlc_64x48`: no
  frame out, `status` 0x80)."* The stages behind decode them since
  later the same day — `b_cavlc_64x48` and `b_cavlc_skip_64x48` match
  ffmpeg frame for frame through `h264_dec` — with spatial direct
  prediction only; the sections below say what each stage does with a
  B slice and what is left.
- **4:2:2 and 4:4:4**, high bit depth: `SPS_POC` carries chroma_format_idc
  and the bit depths, QP fields are signed for QpBdOffset, categories 8..15
  are spare.
- **Scaling matrices** are `SCL`, the first of the spare tags to be
  used.
- Tags `0x51`–`0x7E` are spare for the parser; `0x80`–`0xFF` for later
  stages.

## Inter prediction: `h264_mvpred` and `h264_inter`

Both are in `ip/video/h264_inter`; its `README.md` has the design, what is
checked against what, and the measured SDRAM traffic.

### The `MV` token (`h264_mvpred`)

`h264_mvpred` passes every token through unchanged and in order **except
`MVD`, which it consumes**. Each P macroblock (kinds 4..9, P_Skip
included) gets its final vectors instead: for each 4x4 block in
luma4x4BlkIdx order, two `MV` tokens, horizontal then vertical, inserted
**immediately before the macroblock's `MB_CBP`**. Intra macroblocks get
none. **A B macroblock** (kinds 10..15, since 3 December 2026) gets, at
the same place, the pair of each block **that uses list 0**, in
luma4x4BlkIdx order, and then the pair of each block that uses list 1:
32 to 64 tokens, and **a block that does not use a list has no token of
it**, so a consumer starts each macroblock with no vector anywhere and
takes what comes. B_Skip, B_Direct_16x16 and direct sub-macroblocks have
theirs like any other. *This paragraph ended "and a B macroblock gets
none until list 1 is written."*

It needs wires of `h264_dpb`, which is behind it: `frame_idx`,
`map_valid`, `col_frame` and `col_short` — where direct prediction's
memory of each reference picture is kept, and which picture's a slice
reads — and, for temporal direct prediction, the slice's lists by slot
(`map_frames`, `map1_frames`, `map_used`) and its scale factors on a
read port of their own (`dsf_addr`, `dsf_data`, the table `iw_*`
reads). `ip/video/h264_inter/rtl/h264_mvpred.v`'s header says why
values from a block further down the stream are the right ones when
they are used. Spatial (8.4.1.2.2) and, since 4 December 2026,
temporal (8.4.1.2.3) direct prediction, with direct_8x8_inference_flag
1: `h264_dpb` raises `status[7]` at a slice that needs the other. The
co-located vectors temporal direct needs are kept for the two
reference pictures decoded last; a macroblock whose co-located picture
is older raises `col_miss`, which `h264_dec` makes `status[7]` too
(`ip/video/h264_inter/README.md`, *B slices*, says why two). *Until 4
December this said "Spatial direct prediction only".*

| tag | name | data |
|---|---|---|
| `0x16` | `MV` horizontal | `[23]` list, `[22:19]` luma4x4BlkIdx, `[18]` 0, `[15:0]` mvLX[0] (signed, quarter samples) |
| `0x16` | `MV` vertical | `[23]` list, `[22:19]` luma4x4BlkIdx, `[18]` 1, `[17:13]` refIdxLX, `[12:0]` mvLX[1] (signed) |

The vertical component is 13 bits because Table A-1 bounds it to
[-512, +511.75] samples at every level, which is 12; the horizontal one
reaches [-2048, +2047.75] and needs 14 of its 16. A non-conforming
vertical vector beyond 13 bits arrives truncated. `REF_IDX` and
everything else still pass, so a consumer that wants the parser's view
has it.

### `h264_inter`'s ports

- `tok`, `tok_valid`, `tok_ready`: the stream behind `h264_mvpred` (and
  `h264_dpb`, which changes nothing in it), as a tap. It takes every token
  and changes nothing, so the integration forks the stream to `h264_recon`
  and here, a token moving when both are ready. `tok_ready` falls only at
  a `SLICE_QP` (below), when both of
  its two vector banks are full, which is when the prediction for an
  earlier macroblock is still waiting for `h264_recon` to take it, and
  after the `SLICE_HDR` of a weighted P slice or of the slice following
  one (*Weights*, below).
  The fork cannot deadlock as long as `h264_recon` takes a macroblock's
  tokens up to its `MB_CBP` without waiting for that macroblock's
  prediction: the vectors are in front of `MB_CBP`, and the prediction is
  only needed to add the residual.
- `map1_frames[63:0]`: list 1's table, beside `map_frames` and under the
  same handshake. `iw_addr[7:0]`, `iw_data[12:0]`: `h264_dpb`'s scale
  factor for `{refIdxL0, refIdxL1}`, read as a row of a two-list
  rectangle leaves the filters, in a slice with weighted_bipred_idc 2.
- `map_frames[63:0]`, `map_valid`, `map_ready`: refIdxL0 0..15 to a 4-bit
  frame index, refIdxL0 0 in bits 3:0. After taking each `SLICE_QP`,
  `h264_inter` raises `map_ready` and takes no token until `map_valid`;
  `h264_dpb` has that slice's table on the wires by then. **It was
  `SLICE_HDR` until the two were joined**, and that could not have worked:
  the list is not known at the header, because the list modification and
  the marking follow it in the stream (§1.3) — a manager that needs
  `RPLM` to build the map can never answer a block that will not let
  `RPLM` pass until it has the map. `SLICE_QP` is the first token behind
  them.
- `cmd_*`, `wr_*`, `rd_*`: one `sdram_burst` client port, reads only, bursts
  of 1..16 words inside one 32x32 tile row of the contract's layout, at
  the addresses `frame_addr` gives with the parameters `TW` and `TH`.
- `pred_data`, `pred_valid`, `pred_ready`: per inter macroblock, luma 16 rows
  of 4 words, Cb 8 rows of 2, Cr 8 rows of 2, four samples a word, the
  leftmost in bits 7:0.

### Weights (`h264_inter`)

`h264_inter` reads `PWT_DENOM` and `PWT` from the same tap and applies
8.4.2.3.2 to P slices: a sample of a partition whose refIdxL0 has a `PWT`
for its component becomes Clip1(((p × w + 2^(logWD − 1)) >> logWD) + o),
or Clip1(p × w + o) when logWD is 0, and a sample whose entry was not
sent is left alone — the weight 2^logWD and offset 0 the syntax infers
come to the same thing, and 2^7 would not fit `PWT`'s signed eight bits
anyway. The `pred_*` words are the weighted samples, so `h264_recon`
knows nothing of this.

Two things about the tokens it depends on, which a change to either side
must keep:

- **A slice is weighted when `SLICE_HDR[13]` is set and its type is P or
  SP**, and only then are its `PWT` tokens of list 0 taken. In such a
  slice two blocks are one partition only if their refIdxL0 are equal as
  well as their picture and vector, because a list may name one picture
  twice with different weights; `MV`'s `[17:13]` is where the index comes
  from, which is why `h264_inter` taps the stream before `h264_dpb`'s
  `out_tok_pic` replaces it with the slot.
- **The table is per slice and the filters are a pipeline**, so at the
  `SLICE_HDR` of a weighted slice, and of the slice after one, no more
  tokens are taken until every macroblock already collected has its
  weights. That wait needs `h264_recon` to keep taking predictions
  without being given tokens, which it does: every token before the
  `SLICE_HDR` has moved by then.

**Checked** against ffmpeg through the whole decoder on the eight streams
of the corpus whose P slices carry weights (`tests/ip_h264_dec.rs`), and
against 8-453 written out in `tests/ip_h264_inter.rs` for what libx264
did not write there (negative weights; logWD drawn from 0 to 7).
*Until 3 December 2026 this ended: "Weighted bi-prediction, explicit
and implicit, is B slices' and is not done."*

### Two lists (`h264_inter`)

A block of a B macroblock with a vector in each list is predicted from
both, and the two predictions are combined (8.4.2.3):

| weighted_bipred_idc | a sample is |
|---|---|
| 0 | (p0 + p1 + 1) >> 1 |
| 2, implicit | (p0 × (64 − w1) + p1 × w1 + 32) >> 6, w1 = DistScaleFactor >> 2 from `h264_dpb`'s `iw_data`, or 32 when there is no factor (a long-term picture, equal order counts) or it is outside −64..128 |
| 1, explicit | ((p0 × w0 + p1 × w1 + 2^logWD) >> (logWD + 1)) + ((o0 + o1 + 1) >> 1), from the two lists' `PWT` entries, one that was not sent being 2^logWD and 0 |

each clipped to 0..255. A block with one vector is as in a P slice: the
sample, or with weighted_bipred_idc 1 that list's `PWT` entry applied.

What the tokens must keep for it:

- **A slice's weights are its `SLICE_HDR[23:20]` and `[13:11]`**: a B
  slice has explicit weights with weighted_bipred_idc 1, whatever
  weighted_pred_flag says, and implicit ones with 2. `PWT[23]` is the
  list.
- **The wait at a `SLICE_HDR`** (above) is made for either kind of B
  weights as for a weighted P slice, and it is also what keeps
  `h264_dpb`'s scale factors a slice's own: that table changes at the
  next slice's `SLICE_QP`, which `h264_dpb` cannot take while this
  block, two tokens in front of it, holds the `SLICE_HDR`.

**Checked** against ffmpeg through the whole decoder for the implicit
weights libx264 writes by default (`b_cavlc_64x48`, `b_cavlc_skip_64x48`:
w1 of 21, 32, 38, 42 and 53), and since 4 December 2026 for the other
two as well: explicit weights in a B slice in `craft_b_syntax`, whose
temporal direct pictures held it back until then, and the plain mean
in `craft_b_direct`, `b_spatial_64x48` and `craft_cabac_b`
(`tests/ip_h264_dec.rs`). *Until 4 December this said that the default
mean and explicit weights were checked against the software model only,
`h264_inter` alone fed the model's vectors
(`inter_matches_the_model_on_b_slices`), because no stream with either
decoded end to end — the corpus's weighted_bipred_idc 0 streams were
CABAC, and `craft_b_syntax` had temporal direct pictures.*

## The decoded picture buffer: `h264_dpb`, and the decoder joined

Both are in `ip/video/h264_dec`; its `README.md` has what is checked
against what, the faults joining the stages exposed, and the resources.

### Where it sits

`h264_dpb` is in the token stream, last before the fork: every token
passes through it unchanged and in order, and it reads the slice-level
ones on the way. That place is what makes the rest simple. The list it
holds is the list of the slice whose tokens are passing, so a consumer
needs no handshake to know which slice a map belongs to; it can hold a
token back, which is all the flow control a picture needs; and it sees
`PIC_END` go by, which is when marking is due.

| port | |
|---|---|
| `in_tok`, `in_valid`, `in_ready` | the stream from `h264_mvpred` |
| `out_tok`, `out_valid`, `out_ready` | the same stream, for `h264_inter` |
| `out_tok_pic` | the same again with one change, for `h264_recon`: in a vertical `MV` of list 0, `[17:13]` is `{0, frame slot}` of the picture refIdxL0 names, not refIdxL0. One handshake serves both views |
| `frame_idx[3:0]` | the slot the picture being decoded is written to; settled before its `SLICE_FIRST` 0 is let through, which is where `h264_recon` samples it |
| `pic_done` | from `h264_recon`: the picture's last burst has had its last beat accepted |
| `map_frames[63:0]`, `map_used[15:0]`, `map_valid` | list 0 of the passing slice: refIdxL0 *i*'s slot in bits 4*i* + 3 : 4*i*, and whether that entry names a picture at all; valid from the slice's `SLICE_QP` (in a B slice, some cycles after it: the scale factors are made first) until the next `SLICE_HDR` |
| `map1_frames[63:0]`, `map1_used[15:0]` | list 1 of a B slice, the same way, under the same `map_valid` |
| `col_frame[3:0]`, `col_short` | RefPicList1[0], the co-located picture of direct prediction: its slot, and whether it is a short-term reference. For `h264_mvpred`, which is in front of this block in the stream; its header says why that is sound |
| `iw_addr[7:0]`, `iw_data[12:0]` | the passing B slice's scale factor for `{refIdxL0, refIdxL1}`: `[10:0]` DistScaleFactor (8-197, 8-201, 8-202), signed; `[11]` list 1's picture is long-term; `[12]` list 0's is, or the two have the same order count, and there is no factor. Every pair with weighted_bipred_idc 2, refIdxL1 0 alone otherwise. A reader must be done with a slice before it lets the next one's `SLICE_QP` through |
| `dsf_addr[7:0]`, `dsf_data[12:0]` | a second read port on the same table, for `h264_mvpred`'s temporal direct vectors, which read `{refIdxL0, 0}` (4 December 2026) |
| `col_miss` | from `h264_mvpred`: a temporal direct macroblock's co-located vectors were not kept; it sets `status[7]` |
| `disp_valid`, `disp_ready`, `disp_frame[3:0]`, `disp_poc[31:0]` | the next picture in output order |
| `rel_valid`, `rel_frame[3:0]` | the display gives a slot back |
| `reorder_max[4:0]` | what the VUI's max_num_reorder_frames would say, which the parser does not read; 16 or more is "not known" |
| `flush` | the stream has ended: output what waits |
| `status[7:0]` | sticky: `[0]` an `ERROR` token passed, `[1]` a gap in frame_num, `[2]` an `RPLM` named a picture that is not a reference, `[3]` no slot can ever be freed, `[4]` more than 32 MMCOs, `[5]` an `ERROR` 7 passed: the stream needs a tool the build left out, or names a PPS id beyond its `PPS_IDS` (since 10 December 2026; unused before, and until pic_order_cnt_type 1 was built it was that), `[6]` a picture was output early to free a slot, `[7]` a B slice passed whose direct prediction is not built: direct_8x8_inference_flag 0; or `col_miss` (until 3 December 2026 any B slice; until 2 December 2026 also a P slice with weighted_pred_flag; until 4 December 2026 also direct_spatial_mv_pred_flag 0) |

### What it does at each token

| token | |
|---|---|
| `SPS_DIMS`, `SPS_INFO`, `SPS_POC` | kept: the picture's size and level_idc (for the buffer's size), max_num_ref_frames, pic_order_cnt_type and the two log2 maxima |
| `SPS_POC1` | **read, not passed on**: num_ref_frames_in_pic_order_cnt_cycle, offset_for_non_ref_pic, offset_for_top_to_bottom_field, and a prefix sum of offset_for_ref_frame[] per cycle entry, for the type-1 order count (8.2.1.2) |
| `SLICE_HDR` | slice type, IdrPicFlag, nal_ref_idc; `map_valid` falls |
| `SLICE_FIRST` 0 | **held** until the picture has a slot: one that is not a reference, not waiting for output and not with the display. An IDR picture's references are unmarked first. If none is free, the picture with the smallest order count is output early (`status[6]`) |
| `SLICE_POC` | pic_order_cnt_lsb and delta_pic_order_cnt_bottom (type 0); delta_pic_order_cnt[0] and [1] (type 1) |
| `SLICE_REF` | on the picture's first slice, PicOrderCnt (8.2.1); for a P slice the initial list 0 (8.2.4.2.1), found by scanning the slots once per entry; for a B slice both initial lists (8.2.4.2.3), by order count either side of the picture's, and the exchange of list 1's first two entries when the full lists are equal. Nothing more is taken until it is done |
| `RPLM` | one modification (8.2.4.3) of the list its bit names, before the next token is taken |
| `DRPM`, `MMCO` | kept, from the picture's first slice |
| `SLICE_QP` | the lists are final: `map_valid` — in a B slice after a scale factor for each pair of entries, some thirty cycles a pair |
| `MV` | passes, with its slot looked up in its list for `out_tok_pic` |
| `PIC_END` | passes; then nothing is taken until `pic_done`. Then marking (8.2.5), the picture's own entry, and bumping (C.4.5.3) |

**So picture *n* + 1 does not start until picture *n* is whole in memory.**
That is what keeps a reference read behind the write it depends on —
the two are on different `sdram_burst` ports, and the controller orders
nothing between ports — and it is why a frame handed to the display is
always complete.

### The display

`disp_valid` with a slot in `disp_frame` means: **this picture is
completely written, and it is the next to show.** A display flips on it.
From the cycle it takes one (`disp_ready`) the slot is the display's, and
`h264_dpb` will not give it to another picture until the display returns
it with `rel_valid` and `rel_frame` — typically once it has flipped to a
later frame. A display that is still showing a frame keeps its slot; one
that never returns slots stops the decoder when they run out, which is
back-pressure and not an error. If the display is not ready the decoder
waits, between pictures.

Pictures come out by C.4.5.3's "bumping": the one with the smallest
PicOrderCnt, whenever more wait than `reorder_max`, or the buffer holds
more than its size, and all of them before an IDR picture or a
memory_management_control_operation 5, and on `flush`. A stream of
pic_order_cnt_type 2 is output as it is decoded, whatever `reorder_max`
says, because 8.2.1.3 makes its output order its decoding order. The
buffer's size is min(MaxDpbFrames, NSLOT − 2): MaxDpbFrames from Table
A-1's MaxDpbMbs for level_idc and the picture's size, two slots kept for
the picture being decoded and the one on screen.

### What was checked, and what is only quoted

| claim | how |
|---|---|
| lists, slots, order counts and output order | **checked** against a model of 8.2.1, 8.2.4 and 8.2.5 in `tests/ip_h264_dpb.rs`, written in the Recommendation's shape: 1600 pictures of random marking, 2939 list modifications; and eleven deliberate faults each fail it |
| the same, against another reader of the Recommendation | **checked** end to end: `tests/ip_h264_dec.rs` holds every frame `h264_dec` displays to ffmpeg's, 29 streams, three of them crafted for exactly this (`craft_mmco_poc0/1/2`) |
| Table A-1's MaxDpbMbs, as `h264_dpb` has it | **quoted** from the Recommendation. No test moves a level's number: the tests show the buffer bounded and the order right, not that the bound is Table A-1's |
| *when* a picture is output | **quoted** from C.4.5.3. The tests check the order, and that every picture comes out once; nothing here measures the delay against another decoder's |
| a reference read never overtakes its write | **argued**, from `sdram_burst`'s header (a write joins the queue when its last word is collected, and the queue is in order), and from `pic_done` coming after that word. The end-to-end test's memory is a model of the port and not the controller, so this is not measured |
| pic_order_cnt_type 1 (8.2.1.2) | **checked**. The expected count from the `SPS_POC1` offset cycle, a serial divide and multiply, is held to a fixed sequence (`dpb_orders_a_pic_order_cnt_type1_sequence` in `tests/ip_h264_dpb.rs`) whose counts and output order are the same the system ffmpeg gives `craft_poc1_reorder`; the model decodes that stream bit for bit to ffmpeg (`tests/h264_model.rs`), the parser's tokens equal the model's (`h264_parse_matches_the_model_on_whole_streams`), and the whole decoder shows it and `craft_mmco_poc1` — output order ≠ decoding order for the first — bit for bit to ffmpeg (`dec_tries_the_streams_named`). A cycle over 64 entries is refused upstream |

### What B slices will need

*Written before any of it was built. Since 3 December 2026 `h264_dpb`
has the first three items and the fifth — list 1, the initial lists, the
co-located picture's slot, the order counts as scale factors (`iw_*`
above, in place of the read port on `s_poc` this list proposed), and
list 1's slot in `out_tok_pic` — checked against the software model's
lists (`tests/ip_h264_dpb.rs`). The list is left as it was written.*

The interface was laid out so that these are additions:

- **List 1** is a second `map_frames`/`map_used` pair and a second list
  register; the list-1 bit is already in `RPLM`, `REF_IDX` and `MV`, and
  `h264_dpb` already ignores list-1 `RPLM`s by that bit. The
  modification machine is the same one run on the other list.
- **The initial lists** of 8.2.4.2.3 are ordered by PicOrderCnt, which
  every slot already has (`s_poc`), around the current picture's (`poc`):
  the same scan as the P list with a different key, twice, and the rule
  that list 1 swaps its first two entries when it equals list 0.
- **The co-located picture** is RefPicList1[0]: its slot is one more
  output. Temporal direct and implicit weights need the PicOrderCnt of the
  current picture and of each list entry, and whether an entry is
  long-term: a read port on `s_poc` by slot, and `is_long`.
- **Motion vectors of reference pictures**, for direct prediction, are
  `h264_mvpred`'s to store; the slot index is the key, and `frame_idx` is
  already there for it.
- **Boundary strengths** compare two pictures per block in B slices;
  `out_tok_pic` gives list 1's `MV` its slot the same way.
- **Output order** is already by PicOrderCnt. What B streams add is a
  real `reorder_max`: the VUI's max_num_reorder_frames, which the parser
  would have to read, or the buffer's fullness decides and pictures come
  late.
- **pic_order_cnt_type 1** is built now (it followed the above). As this
  bullet foresaw, the offset_for_ref_frame cycle has a token of its own
  (`SPS_POC1`) and a memory for it: `h264_parse` keeps the cycle's prefix
  sums per SPS id (up to 64 entries) and replays them as tokens at each
  picture; `h264_dpb` reads them and works out expectedPicOrderCnt by
  8.2.1.2 with a serial divide and multiply, and no longer raises
  `status[5]`.

### `h264_dec`

| port | |
|---|---|
| `in_byte`, `in_valid`, `in_last`, `in_ready` | the Annex B byte stream, `h264_parse`'s port |
| `cmd_*`, `wr_*`, `rd_*` | two `sdram_burst` client ports, packed as the controller packs them: port 0 `h264_recon`'s (writes), port 1 `h264_inter`'s (reads) |
| `disp_*`, `rel_*`, `status` | `h264_dpb`'s |

Parameters: `TW` and `TH`, `frame_addr`'s luma tiles across and down,
given to both of its users so that what one writes the other reads (40 and
23 for 1280x720, 23 and 40 for 720x1280); `NSLOT`; `REORDER`; and
`EOS_WAIT`, the quiet cycles after the byte marked `in_last` before what
still waits is output.

And six tools a build may leave out, each 1 by default: `EN_CABAC`,
`EN_B`, `EN_8X8`, `EN_WP` and `EN_SCALING` (10 December 2026), and
`EN_POC1`, pic_order_cnt_type 1 (later the same day). Each is
handed to every stage that has logic of that tool, and at 0 that logic
is not built; a slice that needs it is refused by the parser with
`ERROR` 7 and `status[5]`, and nothing after it is decoded. `PPS_IDS`,
256 by default, is how many picture parameter set ids the parser keeps
(a power of two); a slice naming a larger one is refused the same way.
All six at 0 and `PPS_IDS` 1 is the Constrained Baseline build. A stage built without a tool takes
its tokens and ignores them, so it depends on the parser in front of it
being built the same way, as `h264_dec` builds them.
`ip/video/h264_dec/README.md`, "Builds without some tools", has what
each removes and what each costs.

Between `h264_parse` and `h264_mvpred` there are two tokens of queue
(`h264_tok_slice`, 3 December 2026), for timing and nothing else: the
parser's "may I send" is then a flip-flop beside it. A token is a cycle
later through it and the stream no slower; the end-of-stream wait
counts a token held there as activity.

## The software model

`tools/h264_model.py` is a decoder written in Python (standard library
only) from Rec. ITU-T H.264 (V16, 06/2026), downloaded from itu.int. No
other decoder's source was read: not ffmpeg, x264, openh264 or JM. Clause
numbers in its comments are that edition's. The tables it needs are in
`tools/h264_tables.py` and `tools/h264_cabac_tables.py`, each with its table
number. They were converted from the PDF's text by script: the CAVLC code
tables are checked to be prefix-free with a Kraft sum of at most 1
(`h264_model.py selftest`), and the CABAC initialisation tables were
checked for ctxIdx order, so that the one misprint found -- Table 9-26
prints the row of ctxIdx 541 as "641" -- was caught rather than silently
overwriting the real 641 (the correction is recorded in the tables file).

It is the golden reference of the hardware: the corpora in
`testdata/ip/h264_*.txt` are its dumps. That is worth exactly as much as the
model is right, so the model is held to ffmpeg, frame by frame:

* **Checked:** every frame of every stream in `testdata/ip/h264/` (71
  streams) decodes to the same bytes as ffmpeg's decoder: 6.1.1's for the
  first 42, 9.0.1's for the nine `i8_48x32_modes` and `high8_*` streams
  added for `h264_recon`'s High-profile tools and for the six added with
  the parser's CABAC, which that version also encoded, and for
  `craft_dup_list`, `craft_reorder`, `tall_32x1280` and `wide_720x32`, which were added
  later, for `cqm_p_64x48`, `craft_scl` and `craft_scl_far`, added
  with the hardware's scaling matrices, and for `b_cavlc_skip_64x48`
  and `craft_b_syntax`, and for `craft_b_direct`; 8.1.2's (the build on
  the machine they were made on, 4 December 2026) for
  `b_temporal_cavlc_64x48`, `b_temporal_pyr_64x48`, `craft_cabac_b` and
  `craft_b_temporal`
  (9.0.1 reproduces the 6.1.1 digests of the two older crafted
  streams it was tried on, `craft_mmco_poc0` and `craft_pcm`). The `.md5`
  beside each stream is the md5 of each cropped I420 frame ffmpeg wrote;
  `tests/h264_model.rs` runs the model on every stream and fails on any
  frame that differs, on a missing frame, or on an extra one. A deliberately
  corrupted md5 makes it fail (tried). ffmpeg and libx264 were run only as
  black boxes, to make streams and reference pictures.
* **Checked, not committed:** two 1280x720 streams made by
  `tools/h264_streams.sh --hd DIR` decode bit-exact too: three Baseline
  pictures (44 KB) and five High-profile pictures with CABAC, B pictures and
  the 8x8 transform (59 KB). They take the model seconds to minutes, so they
  are generated on demand.

**Found by the checks, so worth knowing.** After
memory_management_control_operation 5 the picture's own frame_num counts as
0 (7.4.3); the model first kept the coded value, and the crafted MMCO
streams' last picture, which predicts from that one, differed. And ffmpeg
6.1.1 does not apply a *left* crop: for an SPS saying 42 samples wide with a
left offset it wrote 44-wide frames (observed on a crafted stream, so no
committed stream crops on the left; the model crops as 7.4.2.1.1 says).

### What it decodes

Progressive 8-bit 4:2:0, one slice group, frame pictures:

| part | status |
|---|---|
| NAL units, emulation prevention, SPS, PPS, slice header (7.3) | checked; VUI skipped |
| CAVLC (9.2): coeff_token, every level escape, total_zeros, run_before | checked |
| CABAC (9.3): engine, context initialisation, every syntax element | checked (I, P, B) |
| Intra_4x4, Intra_8x8 (with reference filtering), Intra_16x16, chroma; I_PCM (CAVLC and CABAC) | checked |
| P: every partition and sub-partition, P_8x8ref0, P_Skip | checked |
| B: every partition, B_8x8 sub-types, B_Skip/B_Direct, spatial and temporal direct | checked |
| MV prediction (8.4.1.3), quarter-sample luma, eighth-sample chroma | checked |
| weighted prediction: explicit P, implicit B, explicit B | checked. *Explicit B (weighted_bipred_idc 1) was implemented and not checked, since libx264 never writes it, until `craft_b_syntax` (3 December 2026), which found nothing wrong in it* |
| 4x4 and 8x8 transforms, scaling matrices | checked: x264's `cqm=jvt` (the default lists, sent in the PPS), and in `craft_scl` lists in the SPS, in the PPS and in both, every row of Table 7-2 under both fall-back rules, the default-list flag and lists that end early. *Until `craft_scl` (2 December 2026) the SPS-level lists and the fall-back rules were implemented and not checked; the stream found nothing wrong in them.* Not checked: a PPS resolved against an SPS that is sent again before the PPS is used |
| mb_qp_delta, chroma QP, constrained_intra_pred, intra MBs in P slices | checked |
| deblocking (8.7): bS, alpha/beta/tC0, offsets, idc 1 and 2 | checked |
| several slices per picture, cropping (not on the left: see above) | checked |
| POC types 0, 1 and 2; IDRs mid-stream | checked |
| sliding window, every MMCO, long-term references, list modification | checked |
| output order: by POC within each IDR or MMCO 5 period | checked |
| gaps in frame_num, interlace, MBAFF, FMO/ASO, 4:2:2, 4:4:4, high bit depth, SP/SI, redundant pictures | rejected with an error |

### The streams

`tools/h264_streams.sh` holds the exact ffmpeg commands (one thread, x264's
SEI stripped), and `tools/h264_craft.py` writes the streams libx264 never
would. What each covers (the full tally is
`python3 tools/h264_model.py stats STREAM`):

| stream | covers |
|---|---|
| `intra_32x32_qp26` | all-intra, Intra_4x4 |
| `intra_48x32_qp1` | QP 1: levels above 255 (level_prefix 15, the longest escape Baseline allows, occurs in 14 streams) |
| `intra_48x32_qp12` | Intra_4x4 and Intra_16x16 DC, large levels |
| `intra_64x48_qp38` | all nine Intra_4x4 modes, chroma DC/horizontal/vertical |
| `intra_64x48_qp51` | QP 51, Intra_16x16 vertical/horizontal/DC |
| `intra_80x48_i16` | Intra_4x4 at 5x3 macroblocks |
| `intra_64x48_aq` | mb_qp_delta, Intra_16x16 plane, chroma plane |
| `p_64x48_parts` | 16x8, 8x16 and every P_8x8 sub-partition, all 16 fractional positions, vectors off the picture |
| `p_48x32_parts` | sub-partitions with exhaustive motion search, all 16 fractional positions |
| `p_80x48_skip` | mostly P_Skip, low motion |
| `p_80x48_pan` | a steady pan: P_Skip whose predicted vector is not zero, P_L0_16x16 |
| `p_64x48_ref4` | four references, ref_idx 0..3, P_8x8 with a different reference per 8x8, every partition |
| `p_64x48_aq` | mb_qp_delta in P slices, Intra_16x16 plane in P slices |
| `p_48x32_nodeblock` | disable_deblocking_filter_idc 1 |
| `p_48x32_dbk_m3p3` | FilterOffsetA -6, FilterOffsetB +6 |
| `p_48x32_dbk_p6m6` | FilterOffsetA +12, FilterOffsetB -12 |
| `p_64x48_slices` | three slices per picture: availability and deblocking across slice edges |
| `p_64x48_cip` | periodic intra refresh: intra macroblocks in P slices, constrained_intra_pred |
| `crop_30x18`, `crop_50x38` | frame cropping, picture sizes that are not multiples of 16 |
| `idr_32x32_gop3` | an IDR every three pictures, frame_num and POC restarting |
| `tall_32x1280`, `wide_720x32` | the full-size dimensions one at a time: 80 macroblock rows, and 45 macroblock columns |
| `p_32x32_dump` | the source of the P dump corpus |
| `craft_pcm` | I_PCM alone, beside Intra_4x4, and inside P slices; deblocking across PCM edges |
| `craft_mmco_poc0/1/2` | MMCO 1..6, long-term references, list modification idc 0/1/2 (with MaxPicNum wrap), frame_num wrapping, a non-reference picture; POC types 0, 1, 2 |
| `craft_dbk2_crop` | disable_deblocking_filter_idc 2 across a slice edge, cropping right, top and bottom |
| `craft_dup_list` | reference lists that name one picture twice ([A, A] and [A, B, A], by list modification with a difference of MaxPicNum), over nearly flat I_PCM so that a boundary strength taken from ref_idx instead of from the picture changes samples |
| `craft_reorder` | P pictures whose output order is not their decoding order (picture order counts 0, 8, 4, 2, 6, 16...), non-reference P pictures, and a VUI with max_num_reorder_frames 2 |
| `craft_poc1_reorder` | pic_order_cnt_type 1 (8.2.1.2) whose output order is not its decoding order: an offset_for_ref_frame cycle [1, 1] and delta_pic_order_cnt[0] 0, 3, 0, 3 give order counts 0, 4, 2, 6, output 0, 2, 4, 6; the fourth picture needs picOrderCntCycleCnt 1 |
| `cabac_i_qp1`, `cabac_p_64x48`, `cabac_aq_64x48` | CABAC: intra at QP 1, P with three references, mb_qp_delta |
| `cabac_idc1_64x48`, `cabac_idc2_64x48` | cabac_init_idc 1 and 2 (libx264 writes 0 unless told `cabac-idc`) |
| `cabac_slices_64x48` | three CABAC slices per picture: the contexts start again, and no ctxIdxInc sees across a slice edge |
| `cabac_wide_272x32` | CABAC at 17 macroblocks across and two down: a decoder's line of upper neighbours, which the other CABAC streams' four or eight columns barely use |
| `high_p8x8_64x48` | the 8x8 transform with CABAC in intra and inter macroblocks, no B pictures |
| `craft_cabac_pcm` | I_PCM with CABAC — the terminating bin, the alignment, the samples, the engine starting again — as the first, a middle and the last macroblock of a slice and beside Intra_4x4 and P macroblocks; an mvd with an Exp-Golomb suffix; cabac_init_idc 0, 1 and 2. Written by `tools/h264_craft.py`'s own arithmetic encoder (9.3.4) |
| `b_spatial_64x48`, `b_temporal_64x48` | B slices, each direct mode, every B partition shape |
| `b_pyramid_64x48` | B pyramid (reference B pictures), MMCO 1 written by x264, implicit weighted bi-prediction |
| `b_cavlc_64x48` | B slices with CAVLC |
| `craft_b_syntax` | B-slice syntax libx264 never writes, over three I_PCM references: sub_mb_type 4 to 12 (B sub-macroblocks of 8x4, 4x8 and 4x4, on either list and both); `pred_weight_table` in a B slice, for both lists, with entries left to the default and a negative weight; two entries in list 1 and three in list 0, ref_idx_l1 1; list 1 modified, alone and with list 0; both direct modes in B_Direct_16x16, B_Skip and direct sub-macroblocks. No residual |
| `craft_b_direct` | what the B streams leave unseparated, over two I_PCM references, weighted_bipred_idc 0: a **reference B picture predicted from list 1 alone as RefPicList1[0]** of a B picture with spatial direct macroblocks (colZeroFlag from the co-located block's list 1); a B picture after all its references, whose two initial lists are equal so that **list 1's first two entries are exchanged** (8.2.4.2.3) — the first stream to have that, and the model matched ffmpeg on it at once; and in that picture one reference named through list 0 in one macroblock and list 1 in the next, where boundary strengths must compare pictures across lists. No residual |
| `b_cavlc_skip_64x48` | the same with what that one lacks: B_Skip runs, B_Direct_16x16, direct sub-macroblocks, three references, list modification |
| `b_temporal_cavlc_64x48` | temporal direct prediction with CAVLC, over three references, so that the co-located block's reference is not always RefPicList0[0] (MapColToList0); implicit weights |
| `b_temporal_pyr_64x48` | temporal direct prediction in a B pyramid of three: a reference B picture as the co-located picture of the B pictures beside it, B_Skip runs |
| `craft_b_temporal` | `craft_b_direct` with temporal direct prediction in its picture of order count 4, over three entries of list 0: the co-located picture is the reference B picture predicted from list 1 alone, so mvCol and its picture are list 1's |
| `craft_cabac_b` | B slices with CABAC, over what libx264 leaves out of them, by `tools/h264_craft.py`'s arithmetic encoder: sub_mb_type 4 to 12, ref_idx_l1 1, every B mb_type from 0 to 22, Intra_4x4 and I_PCM inside B slices, cabac_init_idc 0 to 2, both direct modes; three references, one of them a P picture of P_L0_16x16 macroblocks that moved. No residual |
| `weightp_64x48` | explicit weighted P prediction (and the list modification x264 writes with it) |
| `high_8x8_64x48`, `high_cavlc_64x48` | the 8x8 transform in inter macroblocks, CABAC and CAVLC |
| `high_cqm_64x48`, `i8_cqm_128x96` | scaling matrices (the JVT defaults, sent in the PPS) |
| `cqm_p_64x48` | the same without B pictures, over a fade: a picture of Intra_16x16 macroblocks, then Intra_8x8 and inter macroblocks of both transforms, with x264's weighted prediction |
| `craft_scl` | scaling lists libx264 does not write, over `cqm_p_64x48`'s first three pictures four times: lists in the SPS alone; in the SPS and a PPS that falls back to it; in the PPS alone; and none. Every row of Table 7-2 under both fall-back rules, the default-list flag in each set, lists that end early, weights from 6 to 48. The slices are the encoder's, bit for bit, and decode to other pictures than it meant |
| `craft_scl_far` | three of those pictures with lists in an SPS of seq_parameter_set_id 5: what `h264_parse` keeps no lists for |
| `i8_cabac_128x96`, `i8_cavlc_128x96` | all nine Intra_8x8 modes |
| `high_mix_128x96` | High profile with everything at once |
| `i8_48x32_modes` | all nine Intra_8x8 modes at least three times each in 18 macroblocks, beside Intra_4x4 |
| `high8_cip_48x32`, `high8_cip_64x48` | Intra_8x8 inside P slices under constrained_intra_pred; the 8x8 transform in inter macroblocks beside 4x4-transformed ones |
| `high8_p_64x48` | the 8x8 transform in P pictures over two references |
| `high8_qp1_48x32`, `high8_qp51_48x32` | the 8x8 transform and Intra_8x8 at QP 1 and QP 51 |
| `high8_slices_64x48` | three slices: Intra_8x8 with neighbours in another slice |
| `high8_aq_64x48` | mb_qp_delta between 4x4- and 8x8-transformed macroblocks |
| `high8_cabac_64x48` | CABAC with the 8x8 transform in I and P pictures, no B |

The `high8_*` streams and `i8_48x32_modes` are what `h264_recon` can take
of High profile: no B pictures, no scaling matrices, and `weightp=0`.
**x264's weighted P prediction (its default from Main profile up) names
one picture twice in list 0**, with different weights, and `h264_recon`
tells references apart by ref_idx — `high_cavlc_64x48` is such a stream,
and its third picture comes out of `h264_recon` with boundary strengths
of 1 where the two indices are the same picture (observed 2026-12-01;
`ip/video/h264_recon/README.md`, "Not done"). That is `h264_recon` fed
the parser's tokens alone. In `h264_dec`, `h264_dpb` gives it the picture
in place of the index and, since 2026-12-02, `h264_inter` applies the
weights: `high_cavlc_64x48` and the seven other streams with weighted P
slices match ffmpeg there (`tests/ip_h264_dec.rs`).

Across them every boundary strength 0..4 occurs, every mv fraction, and
every macroblock type.

## Model dumps

`python3 tools/h264_model.py dump STREAM.264 DIR --frames N` writes up to
three text files per stream into `DIR`; `tools/h264_dumps.sh` regenerates
the committed ones, and `tests/h264_model.rs` fails if a committed dump is
not exactly what the current model writes. The committed corpora:

| stream | pictures | files |
|---|---|---|
| `intra_32x32_qp26` | 1 IDR, 2x2 MBs, Intra_4x4 | tokens, recon |
| `intra_48x32_qp12` | 1 IDR, 3x2 MBs, Intra_4x4 and Intra_16x16 | tokens, recon |
| `p_32x32_dump` | IDR + 2 P, 2x2 MBs, P_8x8 sub-partitions, two references | tokens, recon, inter |
| `craft_pcm` | 4 pictures, 2x2 MBs: I_PCM alone, beside Intra_4x4, and in P slices | tokens, recon, inter |
| `i8_48x32_modes` | 3 IDRs, 3x2 MBs, High profile: Intra_8x8 with every prediction mode, beside Intra_4x4 | tokens, recon |
| `high8_cip_48x32` | IDR + 3 P, 3x2 MBs, High profile: the 8x8 transform in inter macroblocks, Intra_8x8 under constrained_intra_pred | tokens, recon, inter |
| `cqm_p_64x48` | IDR + P, 4x3 MBs, High profile, CABAC: scaling matrices over Intra_16x16, Intra_8x8 and inter macroblocks; weighted prediction | tokens, recon, inter |

Ten more streams have their **token dump alone** committed, for
`h264_parse`'s CABAC (`tokens` lines of `tools/h264_dumps.sh`;
`tests/ip_h264_parse.rs` fails if one is not what the model writes):
`cabac_i_qp1` (1 picture), `cabac_p_64x48` (3), `cabac_aq_64x48` (2),
`cabac_idc1_64x48` (2), `cabac_idc2_64x48` (2), `cabac_slices_64x48` (2),
`cabac_wide_272x32` (2),
`high_p8x8_64x48` (2), `i8_cabac_128x96` (1) and `craft_cabac_pcm` (6).

Every file is line-oriented: a line starts with a keyword, `#` starts a
comment, blank lines separate pictures. All numbers are decimal unless they
are said to be hex. Samples are hex, two digits per sample, a row left to
right; a block is its rows separated by single spaces, top row first.
Macroblocks appear in decoding order, which for these streams is raster
order.

Lines common to all three files:

    stream NAME WIDTH_MBS HEIGHT_MBS
    pic INDEX TYPE poc POC frame_num N ref 0|1 idr 0|1
    mb ADDR MBX MBY MB_TYPE_NAME [qp QPY]

`INDEX` counts pictures in decoding order from 0; `TYPE` is `I`, `P` or
`B` (of the first slice). `MB_TYPE_NAME` is the name Table 7-11, 7-13 or
7-14 gives (`I_NxN`, `I_16x16_<pred>_<cbp chroma>_<cbp luma 0/1>`, `I_PCM`,
`P_L0_16x16`, `P_8x8ref0`, `P_Skip`, ...).

### `h264_tokens_NAME.txt`: the parser's input and output

    nal HEX        one NAL unit, header byte included, emulation prevention
                   bytes still in: the parser's input, in stream order
    slice FIRST_MB type T qp SLICEQP dbk IDC A B nref N0 N1
    reflist l0|l1 E ...     the slice's final list (8.2.4), a P slice's l0
                            and a B slice's two: each entry INDEX:POC:S|L,
                            the picture as its `pic` line numbers it, its
                            order count, short- or long-term; - for an
                            entry that names no picture
    implicit R0 W1 ...      a B slice with weighted_bipred_idc 2: for
                            refIdxL0 R0, the implicit w1 of 8.4.2.3.1 with
                            each refIdxL1 in turn (w0 is 64 - w1)
    tok WORD [comment]

`nal` lines come first (every NAL unit of the dumped pictures), then the
token stream picture by picture. Each `tok` is one 32-bit token, 8 hex
digits, exactly as section 1 lays it out and in section 1's order; the
comment after it is for people, and COEF and PCM tokens have none, nor
an SCL token after its list's first. The
`pic`, `slice` and `mb` lines are markers for people and tests and carry
nothing the tokens do not. `reflist` and `implicit` (3 December 2026)
carry what the tokens *lead to*: the lists and weights a decoder must
make of them, which is what `h264_dpb` is held to.

Where section 1 leaves a choice, the dumps make this one (a parser that
differs should say so here, and the model will follow). `h264_parse`
makes the same ones, and section 1 now states the first three; its own
tokens match every committed dump token for token, those above and
the ten CABAC ones below (`tests/ip_h264_parse.rs`):

* `SLICE_REF` of an I slice has both num_ref_idx fields 0.
* `MB_TYPE`'s partition prediction bits are 0 for P_Skip and B_Skip, as for
  direct: their motion is `h264_mvpred`'s to derive.
* `MB_CBP` of an I_PCM macroblock is 0; of an I_16x16 one, the
  coded_block_pattern its mb_type implies.
* `COEF` tokens are in descending scan position for CABAC blocks too.
* `COEF_BLK`'s TotalCoeff saturates at 31 for a CABAC 8x8 block (category
  7), which can have 64; count the `COEF` tokens instead.
* The SPS tokens come before the `SLICE_HDR` of every slice whose
  first_mb_in_slice is 0, even when the SPS has not changed.

One thing the dumps had wrong, found when the first CABAC stream with a
nonzero cabac_init_idc was compared: they carried direct_spatial_mv_pred_flag
and cabac_init_idc in `SLICE_HDR[10:8]`, bits section 1.2 does not define,
and left them out of `SLICE_DBLK`, where 1.2 puts both (1.3 says why). The
dumps now follow section 1. No committed dump changed:
the four that existed are CAVLC I and P streams, where both fields are 0.

### `h264_recon_NAME.txt`: reconstruction

Per macroblock, after the `mb` line (whose `qp` is QPY, 0 for I_PCM):

    pred y|u|v ROWS     the prediction: intra (as the intra process formed
                        it, block by block) or inter (after weighting)
    res y|u|v VALUES    the residual after the inverse transform, decimal,
                        raster order, 256 or 64 values (r_ij of 8.5.12,
                        before it is added to the prediction)
    pre y|u|v ROWS      the macroblock's samples before deblocking
    post y|u|v ROWS     after deblocking the whole picture
    bs v|h E0 E1 E2 E3  boundary strengths

I_PCM macroblocks have no `pred` or `res`. `pre` is `Clip1(pred + res)`.
`post` is the final picture, so it includes the filtering of this
macroblock's right and bottom edges by its neighbours.
For `bs`, `v` is the vertical edges (left to right, edge 0 the macroblock's
left edge) and `h` the horizontal ones (top to bottom); each edge is four
digits, the bS of its four 4-sample segments top to bottom (vertical) or
left to right (horizontal); `-` is an edge that is not filtered (picture
edge, slice edge with disable_deblocking_filter_idc 2, deblocking off, or
edges 1 and 3 with the 8x8 transform). Chroma edges use the bS of the luma
edge at twice their position, as 8.7.2 says.

### `h264_inter_NAME.txt`: motion vectors and prediction

Written when the stream has inter macroblocks. Per inter macroblock:

    mv l0 E x 16        per 4x4 block in raster order: REF:MVX:MVY (quarter
                        samples), or - when the block does not use the list
    refpic l0 I=P ...   ref_idx I refers to the picture dumped as INDEX P
    pred W x 96         the prediction as h264_inter sends it to h264_recon:
                        luma 16 rows of 4 words, Cb 8 rows of 2, Cr 8 rows
                        of 2; each word 8 hex digits, four samples,
                        little-endian (the leftmost sample in bits 7:0)

and after the macroblocks of each picture, the whole decoded (deblocked)
picture, which later pictures predict from:

    frame y|u|v ROWS

P_Skip macroblocks are included: their vector is the predicted one (8.4.1.1).
