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
| `bitwin` | a 64-bit window onto a bitstream: bytes in, the next 32 bits out, up to 32 consumed a cycle |
| `row_add` | prediction plus residual, limited to [0, 255], eight lanes |
| `blk_wr` | a row of eight samples written as one four-word burst at the place `frame_addr` gives it |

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

`bitwin` keeps the oldest unconsumed bit at `count - 1` of a 64-bit
register into which bytes enter at the bottom; `peek` is one shift of
it, consuming only lowers `count`, and `count mod 8` is what remains of
the current byte. The codecs put their own start-code and byte-stuffing
handling in front of it.

`blk_wr` takes a row of eight samples of one plane at (x, y), x a
multiple of 8, so its four words are consecutive inside one tile line,
and issues one command (`cmd_len` 3) and four beats on an `sdram_burst`
client port. A row every six cycles when the port never waits. `idle`
says every beat taken has been accepted, which is what a decoder waits
for before it calls a picture done.

## What is checked

| claim | test | checked or quoted |
|---|---|---|
| the model meets Annex A's requirements 1, 3 and 4 | `idct8_model_meets_annex_a` | **checked**: requirement 3 applies to all 60 000 random blocks and holds; requirement 4's peak error is 1 |
| the model passes the IEEE 1180 random-block test | the same | **checked against the test as commonly published; the test itself is quoted**, not read: IEEE 1180-1990 is not staged here (oxideav's `mpeg12video/idct-accuracy-spec.md` says why). The generator (x = 1103515245 x + 12345 from 1), the six conditions ([-256, 255], [-5, 5], [-300, 300] and their negations), 10 000 blocks each, coefficients by a double-precision forward DCT rounded and limited to twelve bits, and the five bounds (peak 1, peak MSE 0.06, overall MSE 0.02, peak mean 0.015, overall mean 0.0015) are that reading |
| the RTL is the model, bit for bit | `idct8_is_its_model`: 3 000 random-test blocks, the 4 096 of set F, 300 sparse blocks, F[7][7] toggled at random, coefficients written in random order, input and output stalled three cycles in ten | **checked** |
| the RTL itself passes the random-block test | `idct8_runs_the_whole_random_block_test` (ignored: a minute of simulation) | **checked**, run on 10 December 2026: the figures below, measured on the RTL's own outputs, identical to the model's |
| 128 cycles a block | `idct8_takes_128_cycles_a_block` | **checked**, counted |
| `coef_iq` is H.262 7.4 and T.81's dequantisation | `coef_iq_is_the_reconstruction_formula`: 20 000 levels against a transcription of 7.4.5, both scans against Figures 7-2 and 7-3 as printed, matrices written in zig-zag order, -2048 and 2047 and small levels, the parity | **checked** against the reading; a misreading the transcription shares would not show (the decoders' comparisons with ffmpeg are the independent check) |
| `bitwin` returns the bits it was given | `bitwin_gives_back_the_bits_it_was_given` | **checked** |
| `blk_wr` writes each row where `frame_addr` says | `blk_wr_puts_each_row_where_frame_addr_says` | **checked** against the layout written again in Rust from `sdram_burst`'s README |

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

The other pieces are measured inside the decoders: `jpeg_dec` maps to
3 464 LUT6 and `mpeg2_dec` to 6 999, each with its own copy of these.

## What these tests would not catch

- A misreading of Annex A or of 7.4 that the model and the RTL share.
  The decoders' comparisons with ffmpeg's decodes, through ffmpeg's own
  IDCT, are what stands outside it.
- Anything about timing on a part.
