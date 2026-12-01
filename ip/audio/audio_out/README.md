# `audio_out`

The output stage `aac_dec` did not have: a PCM sink that pairs the
decoder's samples, holds them in a FIFO and plays them at the stream's own
sample rate, as I2S for a converter and as two one-bit sigma-delta streams
for a board that has none.

**Nothing in this package has been run on a board, and nobody has
listened to it.** What is proved is what `tests/ip_audio_out.rs` checks in
simulation and what the FPGA flow reports; *What is and is not proved* at
the end says which is which.

| module | what it is |
|---|---|
| `audio_out` | the sink, and the package's `top`: pairing, FIFO, I2S, the one-bit pins, the counters |
| `audio_rate` | the sample clock: a fractional divider of the system clock, 128 ticks a sample period |
| `audio_sdm` | a first-order sigma-delta modulator, sixteen bits to one pin |

The FIFO's storage is `ram_sdp` of `ip/memory/ram_wrapper` (a `depends`
line), so that it is block RAM; *Awkward things* below says why it is not
`fifo_sync`.

## The ports

| port | dir | what |
|---|---|---|
| `clk`, `rst_n` | in | one clock; reset asynchronous, active low |
| `cfg_sfi[3:0]` | in | AAC's sampling_frequency_index, 3 to 12: wire `aac_dec`'s `stat_sfi` here |
| `enable` | in | play. Low is silence with the FIFO left alone: start-up and pause |
| `in_data[15:0]`, `in_right`, `in_last`, `in_valid`, `in_ready` | | the sample stream, port for port `aac_dec`'s `out_*` |
| `i2s_bclk`, `i2s_lrclk`, `i2s_sdata` | out | I2S, 64 bit clocks a frame |
| `sd_left`, `sd_right` | out | the one-bit streams |
| `sample_tick` | out | one cycle per sample period |
| `underrun` | out | this sample period had nothing to play |
| `level[LEVEL_WIDTH-1:0]` | out | sample pairs waiting, 0 to `DEPTH` |
| `samples_played[31:0]` | out | sample pairs played, modulo 2^32 |

Every output is a register or a function of registers only; `in_ready`
depends on no input.

| parameter | default | |
|---|---|---|
| `CLK_HZ` | 100 000 000 | the frequency of `clk`; a multiple of 25 Hz for the rates to be exact, at least 12 288 000 |
| `DEPTH` | 2048 | sample pairs the FIFO holds, a power of two: two AAC frames, two RAMB36E1 |
| `UNDERRUN_HOLD` | 1 | on an underrun, 1 repeats the last pair, 0 plays zeros |
| `SD_DIV` | 4 | clocks per step of the one-bit modulators |

## Mono and stereo

Which a frame is, is read off the stream, not off a configuration input:

* a left sample followed by a right one is a stereo pair;
* a left sample followed by another left one, or carrying `in_last`, is
  mono, and is played on both channels.

So a mono sample enters the FIFO when its successor arrives (or at once,
if it is its frame's last), and `aac_dec`'s `stat_stereo` is not needed.
That is deliberate: `stat_stereo` and `stat_sfi` change when a frame is
*committed*, which is while the frame before it may still be coming out of
the decoder's output buffer, so they lead the samples by up to a frame.
`out_right` is in the stream itself and cannot be out of step.

`cfg_sfi` has no such substitute. A change of rate takes effect at once,
on whatever is still in the FIFO — up to `DEPTH` pairs of the old rate
played at the new one. Streams do not change rate in the middle; a player
that must survive one that does should drain the FIFO first.

## The sample clock

`audio_rate` is a phase accumulator, but not a binary one. All ten rates
are multiples of 25 Hz, so with

    MOD = CLK_HZ / 25        INC = 128 * fs / 25

the accumulator adds `INC` every clock and, when the sum reaches `MOD`,
subtracts `MOD` and ticks. After n clocks it has ticked exactly
`floor(n * INC / MOD)` times: 128 ticks a sample period, the half periods
of the I2S bit clock. The remainder is kept at every wrap, so nothing
accumulates.

**Long-term rate error: zero**, relative to `clk`, for every rate,
whenever `CLK_HZ` is a multiple of 25 Hz. That is arithmetic, and it is
also counted: `the_tick_count_is_exact_at_every_clock` compares the tick
count with `floor(n * INC / MOD)` at every one of the clocks of two whole
periods of the accumulator, for each rate at 100 MHz and at 50 MHz. What remains on a
board is the oscillator's own error, which this block passes through
unchanged — a 50 ppm crystal plays 50 ppm fast or slow.

**Jitter: one clock period, peak to peak, and it does not accumulate.**
A tick falls on the first clock edge at or after its ideal instant, so
each is late by less than one period of `clk` (10 ns at 100 MHz), and any
interval that is not a whole number of clocks alternates between the two
whole numbers either side. At 100 MHz, computed (the tick spacings are
also what the test measures and prints):

| rate | `cfg_sfi` | clocks a sample | sample period, clocks | tick spacing, clocks | bit clock period | 10 ns of it |
|---|---|---|---|---|---|---|
| 48 000 | 3 | 2083.33 | 2083 or 2084 | 16 or 17 | 325.5 ns | 3.1 % |
| 44 100 | 4 | 2267.57 | 2267 or 2268 | 17 or 18 | 354.3 ns | 2.8 % |
| 32 000 | 5 | 3125 | 3125 | 24 or 25 | 488.3 ns | 2.0 % |
| 24 000 | 6 | 4166.67 | 4166 or 4167 | 32 or 33 | 651.0 ns | 1.5 % |
| 22 050 | 7 | 4535.15 | 4535 or 4536 | 35 or 36 | 708.6 ns | 1.4 % |
| 16 000 | 8 | 6250 | 6250 | 48 or 49 | 976.6 ns | 1.0 % |
| 12 000 | 9 | 8333.33 | 8333 or 8334 | 65 or 66 | 1302.1 ns | 0.8 % |
| 11 025 | 10 | 9070.29 | 9070 or 9071 | 70 or 71 | 1417.2 ns | 0.7 % |
| 8 000 | 11 | 12 500 | 12 500 | 97 or 98 | 1953.1 ns | 0.5 % |
| 7 350 | 12 | 13 605.44 | 13 605 or 13 606 | 106 or 107 | 2125.9 ns | 0.5 % |

At 50 MHz — the board's oscillator, used directly — `MOD` is 2 000 000,
the long-term error is zero just the same (50 MHz is a multiple of 25 Hz,
and the same test counts it), and everything in clocks halves while the
clock period doubles: the jitter is **20 ns** peak to peak, twice the
share of each bit clock period (6.1 % at 48 kHz, 0.9 % at 7.35 kHz).

| rate | clocks a sample at 50 MHz | tick spacing, clocks |
|---|---|---|
| 48 000 | 1041.67 | 8 or 9 |
| 44 100 | 1133.79 | 8 or 9 |
| 32 000 | 1562.5 | 12 or 13 |
| 24 000 | 2083.33 | 16 or 17 |
| 22 050 | 2267.57 | 17 or 18 |
| 16 000 | 3125 | 24 or 25 |
| 12 000 | 4166.67 | 32 or 33 |
| 11 025 | 4535.15 | 35 or 36 |
| 8 000 | 6250 | 48 or 49 |
| 7 350 | 6802.72 | 53 or 54 |

Running this block from a 100 MHz PLL output rather than the 50 MHz
oscillator halves the jitter and changes nothing else.

At 32, 16 and 8 kHz (and 100 MHz) the sample period is a whole number of clocks and
`i2s_lrclk` has no jitter at all; the bit clock still has, because 128
ticks do not divide those periods evenly.

**What that jitter means depends on the converter, and none has been
tried.** A converter that only shifts data in on `i2s_bclk` and converts
on a clock of its own — one with a PLL or its own oscillator, or an
asynchronous sample-rate converter in front — is indifferent to it. One
that converts on `i2s_lrclk` or `i2s_bclk` directly turns 10 ns of edge
jitter into noise, and for that one this divider is the wrong source:
give it a clock from the device's PLL. This package makes **no master
clock** (`MCLK`) for the same reason: a 256 fs clock from this divider at
48 kHz would be eight clocks wide with one of jitter.

### The board's converter: a PCM5102A

The board this was written for has a PCM5102A, which fits the case in
the last paragraph's first sentence: with its `SCK` pin tied low it makes
its own system clock from the bit clock with an internal PLL, so the
three I2S wires are all it needs and no `MCLK` is missed.

| wire | this block | |
|---|---|---|
| `BCK` | `i2s_bclk` | **64 x fs**: 32 bit clocks a channel |
| `LRCK` | `i2s_lrclk` | fs; low is left |
| `DIN` | `i2s_sdata` | I2S format (the part's `FMT` pin low), sixteen bits in the top of each 32 |
| `SCK` | tie low | the part's PLL takes `BCK` as its reference |

**Quoted from the part's datasheet as remembered, not read again for
this and not tried**: that 64 fs is a bit clock ratio its PLL mode takes;
that its sample rates start at 8 kHz, which puts **7.35 kHz outside what
it promises** (11.025, 12, 22.05 and 24 kHz should also be checked
against its table of PLL-mode rates); and nothing at all about how its
PLL takes a reference with 10 or 20 ns of edge jitter, which is the
question a board will answer. If it does not like it, the remedy is a
bit clock from the FPGA's PLL for the rate in use, not a change to the
arithmetic here.

An `cfg_sfi` outside 3 to 12 stops the ticks, and with them the I2S
clocks: `aac_dec`'s `stat_sfi` is 0 out of reset, so nothing runs until
its first frame.

## I2S

Philips' format: `i2s_lrclk` low is the left channel; data is most
significant bit first and starts **one bit clock after** the `i2s_lrclk`
edge; `i2s_sdata` and `i2s_lrclk` change on the falling edge of
`i2s_bclk` and are to be sampled on the rising one. A channel is 32 bit
clocks: one of delay, the sixteen bits of the sample, fifteen zeros. A
24-bit converter reads the sample in its top sixteen bits.

All three pins are registers.

## The one-bit outputs

`audio_sdm` adds the sample, offset to unsigned, to a sixteen-bit
accumulator on every step, and the carry out is the pin: after N steps of
a constant sample u from an accumulator at a, the pin has been high
exactly `floor((a + N u) / 65536)` times. An RC low-pass on the pin is
the converter.

It steps every `SD_DIV` clocks, 25 MHz at the defaults, and not every
clock on purpose: a pin's rise and fall are not equal, the error that
makes is proportional to how often it toggles, and no modulator order
removes it.

It is first order because that was cheap (17 flip-flops and a carry
chain a channel), and its quality is **computed, not measured**: the
textbook signal-to-noise ratio of a first-order one-bit modulator is
6.02 + 1.76 - 5.17 + 30 log10(OSR) dB, and 25 MHz over a 24 kHz band is an
oversampling ratio of 521: 84 dB, about fourteen bits, on paper.
First-order modulators also have idle tones on constant and slowly moving
inputs, which that figure does not include, and the pin's analogue
behaviour is the board's. Expect something short of the I2S path; it is
there so that a board without a converter makes sound at all.

## Underrun, level, and the played-sample count

A sample period that starts with `enable` high and the FIFO empty is an
**underrun**: `underrun` is high for that whole period, the last pair
played is played again (`UNDERRUN_HOLD` 1, the default — a held level
rather than a step to zero and back) or zeros are (`UNDERRUN_HOLD` 0).
Before any pair has ever been played there is nothing to hold, and zeros
are played either way.

`enable` low is not an underrun: silence is played, nothing is taken, and
the I2S clocks keep running so that a converter stays locked. A player
holds `enable` low until `level` says enough is waiting.

**`samples_played` is the stream's position, and it is the timebase an
A/V synchroniser with audio as its master reads.** It counts the pairs
taken out of the FIFO and played, modulo 2^32 (24.8 hours at 48 kHz). A
sample period in which nothing was played — `enable` low, or an underrun
— does not advance it, so `samples_played / fs` is the presentation time
of the sample now at the pins, measured from the first sample of the
stream, however the playing was interrupted. It moves on the edge that
raises `sample_tick`: read while `sample_tick` is high, it is the count
*including* the pair that period plays.

Two things it does not know, which the synchroniser must add:

* **the converter's own delay**, and the sample period the serial frame
  takes to carry a pair out;
* **frames `aac_dec` refused.** A refused frame produces no samples
  (`ip/audio/aac_dec/README.md`, "Errors"), so the stream as this block
  sees it is 1024 sample periods short per `frame_err`. Nothing in the
  sample stream marks where the gap was, so this block cannot insert the
  silence itself in the right place; the synchroniser counts `frame_err`
  and adds 1024 per pulse to the position.

`level` is the pairs waiting, 0 to `DEPTH`. A left sample waiting for its
right is not in it.

## Awkward things in what this consumes

* **`aac_dec`'s `stat_sfi` and `stat_stereo` are not aligned with its
  samples**: they change at a frame's commit, up to a frame before that
  frame's first sample leaves. This block does not use `stat_stereo` for
  that reason, and uses `stat_sfi` knowing it is early.
* **`aac_dec` gives no mark in the stream for a refused frame**, only a
  `frame_err` pulse at parse time, which is not ordered against the
  samples of the frames around it. See above.
* **`fifo_sync`'s registered read is not block RAM in this flow.** With
  `FWFT` 0 its read register has a reset, and `reticle fpga` builds the
  2048 x 32 memory as 352 `RAM64M` cells ("a block RAM reads on a clock
  edge and this memory has an asynchronous read port"), where `ram_sdp`'s
  read, which has an enable and no reset, becomes two RAMB36E1. This
  package was first written on `fifo_sync` and measured both: 605 LUT6
  and 352 RAM64M against 234 LUT6 and two block RAMs.

## Resources and timing

`reticle fpga ip/memory/ram_wrapper/rtl/ram_sdp.v ip/audio/audio_out/rtl/*.v
--top audio_out --device xc7a100t-fgg484 --speed-grade 2 --report`:

| | |
|---|---|
| LUT6 | 234, three levels deep at most |
| flip-flops | 188 |
| CARRY4 | 45 |
| block RAM | 2 RAMB36E1 (the FIFO, 2048 x 32) |
| DSP48E1 | none |

Placed and routed by the same flow behind a four-pin harness
(`testdata/ip/audio_out_timing.v`, which shifts the inputs in from one pin
and XORs the registered outputs onto another, so that the figure is the
block's own register-to-register paths), a 10 ns clock asked:

```sh
reticle fpga testdata/ip/audio_out_timing.v ip/memory/ram_wrapper/rtl/ram_sdp.v \
    ip/audio/audio_out/rtl/audio_rate.v ip/audio/audio_out/rtl/audio_sdm.v \
    ip/audio/audio_out/rtl/audio_out.v --top audio_out_timing \
    --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints testdata/ip/audio_out_timing.xdc --bitstream /tmp/audio_out.bit
```

| | |
|---|---|
| routed timing estimate, speed grade 2 | **4.12 ns of 10 ns** |
| the bitstream | 23 086 set bits, every one decodes back through the database, 0 unexplained, and the arcs they select are the ones the router chose |

That is the flow's delay model, fitted to Vivado's timer, and not a
measurement on a part. The harness's pins are placeholders.

## What is and is not proved

Proved, by `tests/ip_audio_out.rs` in simulation:

| claim | test | would not catch |
|---|---|---|
| the tick count is `floor(n * 128 fs / CLK)` at every clock, for all ten rates at 100 MHz and at 50 MHz, over two periods of the accumulator; no ticks for an index that is not a rate | `the_tick_count_is_exact_at_every_clock` | the oscillator |
| counted samples for counted clocks: at each rate, a number of sample periods that is a whole number of clocks takes exactly that many, by `samples_played` and by I2S frames | `samples_are_counted_at_every_rate` | the 100 MHz increments (it runs at 12.8 MHz so that a period is a few hundred clocks; the test above holds 100 MHz) |
| stereo and mono frames, offered with stalls, come out of the I2S pins in order through a receiver written from the bus specification; mono on both channels; 64 bit clocks a frame; zeros around the sixteen bits | `i2s_carries_the_stream` | setup and hold at a real converter |
| `in_ready` falls with the FIFO at `DEPTH` and nothing is lost; with `enable` low nothing is played or counted | `a_full_fifo_holds_the_stream_and_loses_nothing` | |
| an underrun is flagged for exactly the periods with nothing to play, holds or zeroes by the parameter, and does not advance `samples_played` | `an_underrun_is_flagged_and_holds_or_zeroes` | |
| the one-bit density is the sample: `audio_sdm` alone on random samples, and the block's pins on a held pair over 65 536 steps | `the_one_bit_density_is_the_sample` | anything analogue: noise, idle tones, edges |
| **with the decoder**: `aac_dec` wired to this block, the I2S pins carry two mono frames of `sine_m48` and a stereo frame of `tones_s44` that hash to what the decoder's corpus says its model produces, at the stream's rate to within the one clock an edge may be late | `plays_what_aac_dec_decodes` | more streams than those two; a change of rate or channel count mid-stream |

**Against deliberate faults**: `the_bench_catches_deliberate_faults`
applies each of these to the sources in memory and requires the check
that should notice to fail, on every run of the tests:

| fault | what said so |
|---|---|
| the channels swapped at the shift register | "I2S frame 0 is (6e9f, 186e), not (186e, 6e9f)" |
| the most significant bit on the `i2s_lrclk` edge (left-justified, not I2S) | "the bit before the most significant one is set, frame 2" |
| a mono frame's last sample never pushed out | "59 pairs played of 60" |
| the 44.1 kHz increment one count in 225 792 too large (4.4 ppm) | "130 ticks after 2303 clocks, not 129" |
| the remainder dropped at the accumulator's wrap | "1 ticks after 33 clocks, not 2" |

The third of these was not caught by the first version of the stream
test, whose last frame was stereo: a mono sample left waiting is pushed
out by whatever comes next, so only the end of a stream shows it. The
stream now ends in a mono frame.

Quoted, not measured: the I2S format is Philips' specification as read;
the receiver in the test and the transmitter share that reading, and a
misreading both share would not show. The sigma-delta noise figure is the
textbook's.

Not proved: anything on a part. No bitstream has been loaded, no
converter has been connected, no PCM5102A has been given this bit clock, no jitter has been measured,
and nothing has been heard. The mapping and timing figures were produced by hand from
the commands above; no test repeats them.
