# `dct8_common`

What [`jpeg_dec`](../jpeg_dec/README.md) and
[`mpeg2_dec`](../mpeg2_dec/README.md) share. Both standards code 8x8
blocks of DCT coefficients, quantise them with one formula, and both
decoders write their pictures into `sdram_burst`'s tiled frame layout, so
these pieces exist once.

| module | what it is |
|---|---|
| `idct8` | the 8x8 inverse DCT, coefficients in by address, rows of eight nine-bit samples out; 128 cycles a block, four multipliers |
| `coef_iq` | inverse quantisation: a level at a scan position in, the coefficient at its natural address out, saturated to twelve bits; four weighting matrices written in zig-zag order; the parity H.262's mismatch control needs |
| `scan8` | the zig-zag and alternate scans (T.81 Figure A.6, H.262 Figures 7-2 and 7-3) |
| `bitwin` | a 64-bit window onto a bitstream, held aligned so that its next 32 bits are a register: bytes in, up to 32 bits consumed a cycle |
| `row_add` | prediction plus residual, limited to [0, 255], eight lanes |
| `blk_wr` | a row of eight samples written as one four-word burst at the place `frame_addr` gives it |
| `idct_red` | the reduced transforms of a decode at 1/2, 1/4 or 1/8 of the size: a block's coefficients in, its 4x4, 2x2 or single sample out, each the box average of the block's IDCT over the samples it stands for; 49, 41 and 1 cycles a block, four multipliers (`jpeg_dec` only) |
| `row_wr` | `blk_wr` for rows of 8, 4, 2 or 1 samples, a lone sample by its byte enable (`jpeg_dec` only) |

Written from ITU-T H.262 (02/2000, and the 02/2012 prepublished text for
comparison) and ITU-T T.81 (09/1992); clause numbers are theirs. No other
decoder's source was read.

**Nothing here has been on a board.** What is proved is what
`tests/ip_dct8_common.rs` checks in simulation; *What is checked* says
which is which.

## The inverse DCT

H.262 Annex A defines the transform over real numbers and lets a decoder
use any integer approximation that meets its requirements. The 02/2000
edition lists four: (1) the output is in [-256, 255]; (2) it conforms to
IEEE Std 1180-1990; (3) when every value of the rounded real-number
transform f' is in [-384, 383], f' > 256 gives 255, f' < -257 gives
-256, and elsewhere the output is within 2 of the saturated f''; (4) on
the 4 096 blocks of "set F" (a DC from -2048 to 2047, F[7][7] = 1 when
the DC is even) the peak error is at most 1. The 02/2012 text replaces
the IEEE reference with ISO/IEC 23002-1, which is not staged here, so
this package is held to the 02/2000 list.

`idct8` is row-column: eight one-dimensional transforms down the columns,
then eight along the rows, each `out[n] = sum_k in[k] K[n][k]` with
`K[n][k] = round(8192 * C(k)/2 * cos((2n+1) k pi/16))`. Pass 1 rounds
its sums to four fractional bits, pass 2 to an integer, then saturates.
Both roundings add half and shift arithmetically.

**How thirteen and four were chosen.** Measured with the model over the
whole random-block test, for every pair of constant bits 11 to 15 and
fractional bits 2 to 5: the overall mean square error is what binds.

| constant bits, fractional bits | overall MSE (bound 0.02) | peak MSE (0.06) | verdict |
|---|---|---|---|
| 13, 3 | 0.022 | 0.026 | **fails** |
| 12, 4 | 0.0216 | 0.0255 | fails |
| 14, 3 | 0.0192 | 0.0219 | passes, narrowly |
| **13, 4** | **0.0149** | **0.0185** | passes |
| 14, 4 | 0.0107 | 0.0133 | passes |

13 and 4 keeps every product within an 18 x 13 multiply (pass 2's
inputs reach 86 564 sixteenths at the extremes, under 2^17) and every
accumulator within 32 bits.

### The schedule

Four multipliers take one input a cycle: the even inputs build E[n] and
the odd ones O[n] for n = 0..3, and `out[n] = E[n] + O[n]`,
`out[7-n] = E[n] - O[n]` (the rounded constants keep the symmetry
`K[7-n][k] = (-1)^k K[n][k]`). A vector's eight reads take eight cycles;
its last product reaches the accumulators in the cycle a shadow copy
takes them, and the eight outputs are formed one a cycle from the shadow
while the next vector accumulates. So vectors follow with no gap, and
pass 2 starts the cycle after pass 1's last read: row y reads column 7
of the transpose memory at cycle 8y + 8 after that read, and that word
was written at cycle 3 + (y < 4 ? y : 11 - y), at least five cycles
before. **128 cycles a block, 129 with the cycle that starts the next**,
counted by `idct8_takes_128_cycles_a_block` (25 812 cycles for 200
blocks). At 100 MHz that is 775 000 blocks a second: H.262 Main Level
(720 x 576 x 25, 4:2:0) needs 243 000.

The coefficient memory is two banks of 64 twelve-bit words with a
64-bit mask each, so a bank needs no clearing: the caller writes only
the non-zero coefficients, in any order, and `c_done` ends the block.
The only stall is the output: a row complete while the one before is
still waiting stops everything but the coefficient port.

## The reduced transforms

**T.81 defines no decode at a fraction of the size.** Its only reduced
resolution is hierarchical mode's, whose downsampling filter it leaves
unspecified (J.1.1.1, read); a sequential image is decoded at its coded
size. So what `idct_red` computes is **this design's choice**, made for
`jpeg_dec`'s decode to 1/2, 1/4 and 1/8 (its README, "A fraction of the
size"): **each output sample is the average of the block's inverse DCT
over the s x s samples it stands for** (s = 2, 4, 8; N = 8/s samples to
a side), computed straight from the coefficients. That is what a
picture shown smaller should be — a box filter of the whole decode —
and it is derived here from T.81 A.3.3's IDCT, not taken from anywhere.

**The derivation.** A.3.3's IDCT is separable,
`s(y,x) = sum_v sum_u C(v)/2 cos((2y+1)v pi/16) C(u)/2 cos((2x+1)u pi/16) S(v,u)`,
with C(0) = 1/sqrt(2) and C(k) = 1 otherwise, so its average over an
s x s square is the product of two one-dimensional averages. In one
dimension output n covers x = sn .. sn+s-1:

    out[n] = sum over k = 0..7 of F[k] M[n][k],
    M[n][k] = 1/s sum over x = sn .. sn+s-1 of C(k)/2 cos((2x+1) k pi / 16)

and the s cosines, equally spaced, sum in closed form (cos a + cos b =
2 cos((a+b)/2) cos((a-b)/2), twice for s = 4):

| s | M[n][k] |
|---|---|
| 2 | C(k)/2 cos(k pi/16) cos((2n+1) k pi/8) |
| 4 | C(k)/2 cos(k pi/16) cos(k pi/8) cos((2n+1) k pi/4) |
| 8 | C(0)/2 = 1/(2 sqrt 2) at k = 0, and 0 for every other k, so out = F[0][0]/8: the DC alone is already the box average |

**All eight coefficients count.** For k = N .. 7 the factor
cos((2n+1) k pi/2N) is +-cos((2n+1)(2N-k) pi/2N): the higher frequencies
fold onto the lower outputs, each with its own weight. Only k = 4 (and,
at s = 4, k = 2 and 6 too) averages to zero over the square. A transform of the lowest N x N coefficients only — what
this module computed as first written, the "standard" reduced IDCT — is
a sharp low-pass instead of a box filter, and it rings: on this corpus it
was 3 to 7.5 levels from the box average on average and up to 42 from
libjpeg's 1/2. Keeping the low frequencies only, but with the box
factors cos(k pi/16) (and cos(k pi/8)) applied, is no better (measured
while choosing, by a script outside the repository on libjpeg's own
whole decodes: 3.8 to 9.8 from the box average on average at 1/2,
against 3.1 to 7.5 for the plain truncation and 0.16 to 0.26 for the
box-average transform).

**In fixed point**, as `idct8`: the constants are round(8192 M[n][k]),
thirteen-bit signed, and M[N-1-n][k] = (-1)^k M[n][k] holds after
rounding (asserted), so the RTL holds rows n < N/2 only:

| | k = 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 |
|---|---|---|---|---|---|---|---|---|
| N = 4, n = 0 | 2896 | 3711 | 2676 | 1303 | 0 | -871 | -1108 | -738 |
| N = 4, n = 1 | 2896 | 1537 | -2676 | -3146 | 0 | 2102 | 1108 | -306 |
| N = 2, n = 0 | 2896 | 2624 | 0 | -922 | 0 | 616 | 0 | -522 |

Pass 1 (down the eight columns, N outputs each) rounds to four
fractional bits, `(s + 2^8) >>> 9`; pass 2 (along the N rows, eight
inputs each) to an integer, `(s + 2^16) >>> 17`; then the result is
saturated to [-256, 255], as `idct8`'s are, and the caller adds 128.
`>>>` is an arithmetic shift, so each rounding is half up. Every row of
constants sums to at most 13 771 in magnitude, so pass 1's outputs stay
under 2^16 and pass 2's sums under 2^30. At N = 1 the two passes would
give F[0][0] 2896^2 / 2^26, not quite F[0][0]/8, so the exact value is
computed instead: `(F[0][0] + 4) >>> 3`.

**How it relates to libjpeg's scaled decode.** libjpeg (`djpeg -scale
1/2`, `1/4`, `1/8`) decodes to the same sizes and was compared as a black
box; its source was not read. *Measured* with libjpeg-turbo 3.1.4.1 on
`jpeg_dec`'s corpus (`reduced_model_is_within_tolerance_of_djpeg`, luma):
**within 1 at every scale**, 0.04 on average over the worst picture,
identical at 1/8. So, up to rounding, the two compute the same thing;
whether libjpeg derives it the same way is not known here.

### The reduced schedule

Four multipliers take two inputs a cycle, F[2j] and F[2j+1] of a vector
of eight: the even one builds E[0..1], the odd one O[0..1], and out[n] =
E[n] + O[n], out[N-1-n] = E[n] - O[n] (at N = 2 the n = 1 multipliers
are given the n = 0 constants and each output is formed twice). A
shadow takes the four sums when a vector's last products arrive, and
the outputs are formed one a cycle from it while the next vector
accumulates, so one rounding serves all of them and the transpose
memory (32 words, distributed RAM) has one write port. Pass 1 is eight
vectors of four cycles, pass 2 is N; with one cycle to start the next
block that is **49 cycles a 4x4 block and 41 a 2x2**, counted by
`idct_red_cycles_a_block` (9 808 and 8 208 for 200). Pass 2 starts the
cycle after pass 1's last read, at cycle c; row y reads mid[y][7] at
cycle c + 4 + 4y, written at the end of cycle c + 3 + y (c + 3 + 2y at
N = 2): in time.

The 1x1 needs no multiplier: F[0][0] is caught in a register as it is
written, and the sample comes the cycle after (1 cycle a block), once
nothing of a larger block is still in the pipeline, so rows stay in
order when blocks of different sizes follow each other. The coefficient
port is `idct8`'s: two banks of 64 words, any order, only the non-zero
ones, a mask so a bank needs no clearing.

## Inverse quantisation

H.262 7.4.2.3 reconstructs `((2 QF + k) W quantiser_scale) / 32`, k = 0
intra and Sign(QF) non-intra, truncating toward zero; its intra DC
(7.4.1) is `intra_dc_mult QF`, which is the same formula with W =
intra_dc_mult, scale 16 and k = 0; and T.81's dequantisation is `QF Q`,
the same with W = Q and scale 16. So `coef_iq` is one pipeline: the
weight (from one of four 64-entry matrices or given directly), times the
scale, times |2 QF + k|, shifted, signed, saturated to [-2048, 2047]
(7.4.3). Three cycles, one level a cycle. `o_par` is the running parity
of the block's outputs; mismatch control (7.4.4) is then `idct8`'s
`c_mm = ~o_par`, which toggles the least significant bit of F[7][7] (7.4.4
NOTE 1).

The matrices are held in natural order and written in zig-zag order,
which is how both standards transmit them (H.262 7.3.1, T.81 B.2.4.1),
so a coefficient read with the alternate scan finds its weight at its
own natural address.

## The bitstream window and the writer

`bitwin` keeps the window aligned: the oldest unconsumed bit is bit 63
of a 64-bit register, `count` bits are valid below it and the rest are
zero, so `peek` is the register's top 32 bits. A byte goes in just
below the `count` bits there are; consuming `skip` shifts the register
left by `skip`, in three four-way steps, and subtracts it from `count`.
`count mod 8` is what remains of the current byte. With `SAT` = 1 (the
default, `mpeg2_dec`'s build) a `skip` past `count` empties the window,
a byte taken in that cycle becoming its first; with `SAT` = 0
(`jpeg_dec`'s) the consumer never asks for that and the comparison is
not built. The codecs put their own start-code and byte-stuffing
handling in front of it.

**Why aligned (10 December 2026).** A decoder's next `skip` is a
function of `peek`, so the path from the window through the decoder's
tables back into the window bounds every bit parser's clock. As first
written the register held the bytes as they came, the oldest unconsumed
bit at `count - 1`, and `peek` was a shift of it by `count`: that path
began with a 64-bit shift by a seven-bit amount and ended in `count`'s
subtraction. Routed on the XC7A100T, `mpeg2_dec` alone, it was the
decoder's latest path at 14.0 ns of 10, about 3 ns of them that shift
(`mpeg2_dec`'s README, *Timing*). The same bits come out of either
form, cycle for cycle; both decoders decode their corpora exactly as
before, in the same cycles.

`blk_wr` takes a row of eight samples of one plane at (x, y), x a
multiple of 8, so its four words are consecutive inside one tile line,
and issues one command (`cmd_len` 3) and four beats on an `sdram_burst`
client port. A row every six cycles when the port never waits. `idle`
says every beat taken has been accepted, which is what a decoder waits
for before it calls a picture done.

`row_wr` is the same for rows of 8 >> `r_w` samples, x a multiple of
the width: 8, 4 and 2 samples are 4, 2 and 1 whole words (`cmd_len` 3,
1, 0), and one sample is one word with `wr_be` 01 at an even x and 10 at
an odd one, so the other sample of the word is kept. A width that
divides 32 never crosses a tile line. `blk_wr` is left as it was, so
`mpeg2_dec` builds exactly what it did.

## What is checked

| claim | test | checked or quoted |
|---|---|---|
| the model meets Annex A's requirements 1, 3 and 4 | `idct8_model_meets_annex_a` | **checked**: requirement 3 applies to all 60 000 random blocks and holds; requirement 4's peak error is 1 |
| the model passes the IEEE 1180 random-block test | the same | **checked against the test as commonly published; the test itself is quoted**, not read: IEEE 1180-1990 is not staged here (oxideav's `mpeg12video/idct-accuracy-spec.md` says why). The generator (x = 1103515245 x + 12345 from 1), the six conditions ([-256, 255], [-5, 5], [-300, 300] and their negations), 10 000 blocks each, coefficients by a double-precision forward DCT rounded and limited to twelve bits, and the five bounds (peak 1, peak MSE 0.06, overall MSE 0.02, peak mean 0.015, overall mean 0.0015) are that reading |
| the RTL is the model, bit for bit | `idct8_is_its_model`: 3 000 random-test blocks, the 4 096 of set F, 300 sparse blocks, F[7][7] toggled at random, coefficients written in random order, input and output stalled three cycles in ten | **checked** |
| the RTL itself passes the random-block test | `idct8_runs_the_whole_random_block_test` (ignored: a minute of simulation) | **checked**, run on 10 December 2026: the figures below, measured on the RTL's own outputs, identical to the model's |
| 128 cycles a block | `idct8_takes_128_cycles_a_block` | **checked**, counted |
| `coef_iq` is H.262 7.4 and T.81's dequantisation | `coef_iq_is_the_reconstruction_formula`: 20 000 levels against a transcription of 7.4.5, both scans against Figures 7-2 and 7-3 as printed, matrices written in zig-zag order, -2048 and 2047 and small levels, the parity | **checked** against the reading; a misreading the transcription shares would not show (the decoders' comparisons with ffmpeg are the independent check) |
| `bitwin` returns the bits it was given, saturating when asked for more than it holds, and `clr` empties it | `bitwin_gives_back_the_bits_it_was_given`: 5 767 windows, random bytes and consumption from 0 to 32 bits, one ask in eight unclamped (531 past the window), `clr` one cycle in a hundred | **checked**; a window that does not saturate fails it (`fault_bitwin_does_not_saturate`) |
| `blk_wr` writes each row where `frame_addr` says | `blk_wr_puts_each_row_where_frame_addr_says` | **checked** against the layout written again in Rust from `sdram_burst`'s README |
| the model of `idct_red` is the reduced transform defined above: the real-number IDCT averaged over each square | `idct_red_model_is_within_1_of_the_real_reduced_transform`: the random-block test's 60 000 blocks at each of 1/2, 1/4, 1/8, and every DC alone; the constants against the table and the symmetry | **checked**: within 1 everywhere (1.6 %, 1.0 % and 6.2 % of samples differ by 1; at 1/8 only halves, rounded up here and away from zero in the reference); a DC alone gives a flat block |
| `idct_red` is its model, bit for bit | `idct_red_is_its_model`: 2 418 blocks, sizes interleaved at random, every non-zero coefficient written in random order, extremes, input and output stalled three cycles in ten; `o_last` and the unused lanes checked | **checked** |
| 49 cycles a 4x4 block, 41 a 2x2, 1.5 a 1x1 | `idct_red_cycles_a_block` | **counted**; the 4x4 and 2x2 figures asserted, the 1x1 bound by the test's own loading (a write and `c_done` a cycle each) |
| `row_wr` writes rows of 8, 4, 2 and 1 samples where `frame_addr` says, keeping a lone sample's neighbour | `row_wr_puts_each_row_where_frame_addr_says`: 4 000 rows in a small area, the memory merging by `wr_be` | **checked** |

The random-block figures, all 60 000 blocks through the RTL (bounds:
peak 1, peak MSE 0.06, overall MSE 0.02, peak mean 0.015, overall mean
0.0015):

| samples in | peak | peak MSE | overall MSE | peak mean | overall mean |
|---|---|---|---|---|---|
| [-256, 255] | 1 | 0.0182 | 0.0149 | 0.0028 | 0.00024 |
| the same, negated | 1 | 0.0181 | 0.0149 | 0.0026 | 0.00018 |
| [-5, 5] | 1 | 0.0109 | 0.0090 | 0.0025 | 0.00012 |
| the same, negated | 1 | 0.0109 | 0.0090 | 0.0025 | 0.00008 |
| [-300, 300] | 1 | 0.0177 | 0.0142 | 0.0036 | 0.00005 |
| the same, negated | 1 | 0.0177 | 0.0142 | 0.0033 | 0.00014 |

### The deliberate faults

| fault | the model comparison | the random-block statistics |
|---|---|---|
| one constant, K[1][7] (and so K[6][7]), off by one | **fails** at the first block it affects | **pass**, all six conditions over the whole test (asserted): the error is a fraction of a count at two positions |
| pass 1 truncates instead of rounding | **fails** | **fail**: a mean error of 0.05 to 0.06 at a position against 0.015 |
| F[7][7]'s toggle ignored | **fails** | cannot see it: the test never toggles |

The first row is why the RTL is held to a bit-exact model and not only
to the statistics: a transform can be wrong and still conform.

`idct_red`'s and `row_wr`'s deliberate faults are in `jpeg_dec`'s test,
where they show as pictures (its README, "The deliberate faults"): a 4x4
constant off by one, a folded coefficient's sign, the coefficients
above u, v = 3 dropped (the transform as first written), a lone sample
in the wrong byte.

## Resources

`idct8` alone, `reticle fpga ip/video/dct8_common/rtl/idct8.v --top idct8
--device xc7a100t-fgg484 --speed-grade 2 --report`, on the mapped
netlist (10 December 2026). **Mapped only**: not placed or routed.

| | `idct8` |
|---|---|
| LUT6 | 1 103 (and 16 `MUXF7`, 8 `MUXF8`) |
| flip-flops | 1 028 `FDCE`: the accumulators, their shadow, the pipeline, the masks |
| `CARRY4` | 89 |
| distributed RAM | 14 `RAM64M`: the two coefficient banks and the transpose memory |
| `DSP48E1` | 4, the multipliers |
| mapped logic depth | 4 |

`idct_red` alone (`--top idct_red --param TAGW=24`, `jpeg_dec`'s tag
width; 10 December 2026, mapped only): **876 LUT6**, 846 `FDCE` and 2
`FDPE`, 61 `CARRY4`, 16 `RAM64M` (the two banks of 64 words, read two
at a time) and 6 `RAM32M` (the transpose memory), 4 `DSP48E1`, depth 3.
*Its history*: as first written, the truncated transform with its banks
and transpose store in registers mapped to 1 425 LUT6 and 1 276
flip-flops; forming the outputs one a cycle made both stores RAM (844
LUT6, 2 `DSP48E1`); the box-average transform, which reads all 64
coefficients two at a time, costs 32 LUT6 and two multipliers more than
that. `row_wr` maps to 132 LUT6 against `blk_wr`'s 71.

The other pieces are measured inside the decoders: `jpeg_dec` maps to
3 538 LUT6 (4 625 with its reduced paths) and `mpeg2_dec` to 6 813 (both
measured on 10 December 2026, after `bitwin`'s window was held aligned;
their READMEs), each with its own copy of these.

## What these tests would not catch

- A misreading of Annex A or of 7.4 that the model and the RTL share.
- Whether the reduced transform suits a picture: it is held to its own
  definition, the box average; `jpeg_dec`'s test measures how close its
  pictures come to a box average of the whole decode and to libjpeg's.
  The decoders' comparisons with ffmpeg's decodes, through ffmpeg's own
  IDCT, are what stands outside it.
- Anything about timing on a part. (The decoders' READMEs give their
  routed estimates, which these pieces are inside.)
