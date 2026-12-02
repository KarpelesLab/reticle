# `sdsp`

The Super Nintendo's S-DSP: eight voices of BRR samples, each through
the four-point Gaussian interpolation and an ADSR or GAIN envelope, with
noise, pitch modulation, key on and key off, the echo, and a sixteen-bit
stereo mix — one sample for each `tick`. It is step 10 of the console
planned in [`docs/snes.md`](../../../docs/snes.md), and
[`snes_apu`](../snes_apu) puts it behind `$F2` and `$F3`.

**Read this before trusting it.** This block has no independent oracle.
Nobody publishes single-step data for the S-DSP; what it is compared
with, sample for sample, is [`tools/sdsp_model.py`](../../../tools/sdsp_model.py),
a model written for this repository from the same public documentation
by the same hand. A pass means the Verilog and the Python are one
reading written twice. **It does not mean the reading is right**, and
nothing here has been compared with a console, an emulator, a `.spc`
rendering or a test ROM. A search for a test program that could be
fetched and run found none whose terms could be read
(`docs/snes.md` §6.7). Nothing here has run on a part.

The header of [`rtl/sdsp.v`](rtl/sdsp.v) lists every rule the block
follows.

## Where it comes from

Three documents, all read while this was written:

- Fullsnes — "SNES APU DSP BRR Samples", "BRR Pitch", "ADSR/Gain
  Envelope", "Volume Registers", "Control Registers", "Echo Registers",
  "Low Level Timings" — for the formulas and the Gaussian table;
- the SNESdev wiki's "DSP envelopes" for the shared rate counter;
- anomie's S-DSP document, in the revision with jwdonal's notes of
  28 September 2015. It was read *after* the first build, and
  `docs/snes.md` §3.5 lists the eleven places it disagrees with that
  build: six changed to its reading, five left, and why.

**No emulator's source and no other core's was read.** anomie's document
credits emulators for some of what it says and quotes a few lines of one
for the rate counter; those lines are in the document and were read
there, and the counter here was built before they were, from the wiki's
description.

## What is built and what is not

| | |
|---|---|
| BRR: shift, the four filters, the clamp to sixteen bits and the wrap to fifteen, shifts 13–15, loop and end, ENDX | built |
| pitch counter, four-point Gaussian interpolation with its wrapping additions | built |
| envelope: ADSR; GAIN direct and its four custom modes; release; the shared rate counter | built |
| noise; pitch modulation | built |
| key on and off polled every second sample, the five silent samples, soft reset, mute | built |
| per-voice and master volume, the saturating mix | built |
| echo: the ring in sound RAM, the eight-tap filter, feedback, echo volume, EON, ESA a sample late, EDL at the ring's start, the write-disable flag | built |
| **the part's 32-step schedule within a sample** | **not reproduced**: registers are read when their voice is reached |
| **BRR decoded four samples at a time into a ring of twelve** | **not built**: one sample is decoded when the interpolation first needs it. The samples heard are the same; a block's header is met up to about eight samples later than on the part, so ENDX and the silence at an end without a loop come that much late |

## The port

```text
clk, rst_n
tick                in    ask for one sample
stall               in    keep off the memory this clock
mem_addr[15:0]      out   the sound RAM
mem_rd              out   read: the byte is on mem_rdata the clock after
mem_wr, mem_wdata[7:0]    out   write (the echo): one clock
mem_rdata[7:0]      in
reg_addr[6:0], reg_wdata[7:0], reg_wr    in    write a register: one clock
reg_rd              in    read one: one clock
reg_rdata[7:0]      out   the byte, from two clocks later
audio_valid         out   one clock: the sample is on audio_l / audio_r
audio_l, audio_r    out   16 bits signed, held until the next
busy, overrun       out   working; a tick came too soon (sticky)
```

**A sample takes clocks**: up to **649**, measured over all 27 260
samples of the corpus (each test prints its group's figure under
`--nocapture`), plus one for every clock it is held. That is a measurement of those scenarios and not a
bound: eight voices each decoding seven samples across a loop in one
sample would take more. `tick` must not come sooner; if it does
`overrun` rises and stays, and the samples are wrong. At the console's
planned clock a sample is about 2 700 clocks.

## The Gaussian table is data, not a formula

`rtl/sdsp_gauss.v` holds the 512 entries as Fullsnes prints them
(*checked*: the model's table is the page's, compared by a script while
this was written; anomie's document prints the same 512). `docs/snes.md`
§3.5 planned to generate them from a closed form if one reproduced all
512. **None was found.** A search — a pure Gaussian, floored or rounded,
sampled on and between the entries, over a grid of scales and widths;
and one under a Hann or a Hamming window — matched 28 of the 512 at
best, and 181 with the window. That is a search that failed, not a
proof that no formula exists. The numbers are facts about the part,
published in every description of it, and are committed as that.

## What is checked, and against what

[`tests/ip_sdsp.rs`](../../../tests/ip_sdsp.rs) runs the RTL in the
compiled simulator with a memory behind it, applies each scenario's
register writes before the sample they belong to, and compares **every
stereo sample** with the model's, then every voice's ENVX and OUTX and
the ENDX register.

| Test | Scenarios | Samples |
|------|-----------|---------|
| `brr_and_one_voice_match_the_model` | one voice with filter 0; all four filters with a loop into the second block; shifts 0 and 13–15 with the filters driven into the clamp; an end without a loop | 940 |
| `envelopes_match_the_model` | ADSR on four voices through attack, decay, sustain and two key offs; direct gain, the four custom modes and a change to ADSR in flight; a decay entered with the envelope already below its level | 1 760 |
| `interpolation_matches_the_model` | one voice at six pitches from stopped to the fastest; a run of the most negative sample with the fraction creeping up from zero, where the second addition wraps | 710 |
| `mixing_and_keying_match_the_model` | eight voices into the clamp, volumes of both signs, master volume at −128, mute; key on and off on odd and even samples, a second write replacing the first, a key on under a key off that stays and under one that is lifted, soft reset, ENDX cleared | 780 |
| `noise_and_pitch_modulation_match_the_model` | noise at six rates on two voices through an envelope; one voice modulating the next two; a modulated voice pushed past the position's limit, and a noise voice that must not be modulated | 1 270 |
| `the_echo_matches_the_model` | a 512-entry buffer with feedback through two filters, moved, lengthened and frozen; a one-entry buffer with a filter that overflows, frozen and thawed, then the longest buffer from `$FF00`, wrapping past `$FFFF` | 1 800 |
| `the_long_scenarios_match_the_model` (`#[ignore]`) | the envelopes, noise and pitch modulation again at the slow rates — an attack, a decay and a sustain at each of eight rates, the slowest (a step every 2 048 samples) included | 20 000 |
| `holding_the_block_changes_no_sample` | two scenarios again with `stall` in a pattern and a register read in every sample | |
| `each_deliberate_fault_is_caught` | thirty-one faults, each one line of the RTL, each against its group | |

**All match: 7 260 of 7 260 in the gate, 20 000 of 20 000 in the
ignored run.** Both builds — the first, and the one rewritten for the
echo and for anomie's reading — matched on their first run, which says
the RTL and the model were written from one understanding, and nothing
more.

What the thirty-one faults taught is the useful part, because a fault
that passes is a scenario that was not testing what it said:

- **The overflow scenario did not overflow.** The table's three largest
  entries sum to 2 049 where their share is 2 048, so three of the most
  negative sample overflow the second addition — but only while the
  fraction is near zero, and the first version ran at a pitch that put
  it there on exactly one sample, the one where the envelope is still
  zero. The scenario now creeps the fraction up from zero.
- **"Decay ends at or below the level" passed twice.** The first
  scenario written for it reached *sustain* before the envelope was
  taken from under it: its level was 7, and decay starts inside that
  band. The second holds the voice in decay with level 0 first.
- **"Bent by the envelope, not by the value before" passed** at a rate
  stepping every sample, where the two are the same number, and at one
  stepping every third, where they happen to agree at `$5E0`. It shows
  at a rate that steps every second sample.
- **"EDL taken at once" passed** because the scenario changed EDL so
  late that the ring had not come round by its end.
- **"Written with FLG bit 5 set" passed** because a frozen buffer of
  512 entries is not heard again for 512 samples. The one-entry buffer
  is now frozen instead.
- **Two mutations were not faults.** Modulating voice 0 changes
  nothing, because the "voice before" it is given is zero. Dropping the
  *low-bit* offset of the five-times-a-power rates changes nothing at
  the rates the gate reaches — 536 is a multiple of eight — and could
  show only at rates of 15 and below, which only the long scenarios
  use; it was not run against them.
- **The gate does not reach the slow rates.** A rate below about 24
  steps less often than the gate's scenarios are long. The ignored test
  is what covers them; a change to the rate counter should run it.

### What none of this can catch

- **A misreading of the documentation**, which is in the model and the
  RTL alike. `docs/snes.md` §3.5 has the list of where the three
  documents differ. The ones most worth doubting:
  - *how the interpolation rounds* and *the low bit of a voice's
    volume*: Fullsnes and anomie give arithmetic one bit apart, the
    results differ by a unit or two in the last place, and Fullsnes's
    is built for no better reason than that it was built first;
  - *when BRR is decoded* (above): a known shortfall against anomie;
  - *decay to sustain*: equality of three bits (anomie) against "at or
    below" (Fullsnes);
  - *when ENDX is set*, on which anomie contradicts itself.
- **What the echo leaves in the memory.** The tests compare what is
  heard. A wrong byte written to the buffer is caught when it comes
  round and is heard, and not otherwise.
- **Timing inside a sample.** A register written while a sample is being
  worked out is seen by the voices not yet reached. On the part each
  register is read at its own step of 32. A driver that writes a
  register within one sample of the part reading it will differ. The
  echo buffer is read after all eight voices have read their samples
  and written last; a program that puts sample data and the echo buffer
  on the same bytes will see a different order from the part's.
- **The final inversion.** Fullsnes ends its mixer with the output
  inverted, "as done by built-in post-amp". That is the console's
  amplifier and is not applied here: the samples are the DSP's.
- Anything on a real FPGA.

## Footprint and timing

Measured by `reticle fpga`, the block alone, on the XC7A100T at speed
grade 2:

```sh
reticle fpga ip/audio/sdsp/rtl/sdsp_gauss.v ip/audio/sdsp/rtl/sdsp.v \
    --top sdsp --device xc7a100t-fgg484 --speed-grade 2 --report
```

**3066 LUT6, 206 CARRY4, 926 flip-flops, 1 DSP48E1, 1 RAMB18E1, and as
lookup-table memory 143 RAM32X1S and 5 RAM32M.** The DSP48E1 is the one
multiplier every product goes through. The RAMB18E1 is the 128
registers. The lookup-table memory is the eight voices' state — 8 words
of 143 bits — and the echo filter's history of eight.

*The voices' state used to be four RAMB36E1*: 1 032 bits in 144
kilobits of block RAM, because it was read on a clock edge and the flow
maps a memory that wide onto four 36-bit block RAMs side by side. It is
read as it is addressed now, which the flow builds from lookup tables,
and the block's only block RAM is the registers' half of one.

It is not in the footprint table of `docs/ip-library.md`, which maps
every block onto an iCE40 HX1K as well.

### Timing: 8.35 ns routed, by the flow's own model

```sh
reticle fpga testdata/sdsp/timing_harness.v ip/audio/sdsp/rtl/sdsp_gauss.v \
    ip/audio/sdsp/rtl/sdsp.v --top timing_harness \
    --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/sdsp/timing_xc7a100t_fgg484.rcf \
    --timing-driven --bitstream /tmp/harness.bit
```

`routed timing estimate: sys 8.35 ns of 11.64 ns` — 120 MHz against the
85.9 MHz the console plans, behind a four-pin harness as the other
blocks are timed, **with no multicycle exception**: unlike the
processor beside it, this block works every clock and every path in it
is one period. The build decoded cleanly: 206 726 configuration bits
set, **0 unexplained**, and the interconnect arcs they select are
exactly the ones the router chose and the block RAM ties added. Before
the echo and with its voices' state in block RAM the same harness gave
7.81 ns.

It is the flow's timing model — **an estimate, not a sign-off**, not
Vivado's and not a measurement on a part. One placement seed.

## Regenerating

```sh
python3 tools/sdsp_model.py selftest
python3 tools/sdsp_model.py corpus testdata/sdsp/scenarios.txt
python3 tools/sdsp_model.py rom ip/audio/sdsp/rtl/sdsp_gauss.v
cargo test --release --test ip_sdsp -- --include-ignored --nocapture
```

`selftest` compares the rate counter's two forms — the wiki's modulo,
and the low bits and residues the RTL uses instead of a divider — over
every rate and every count. Nothing checks in the gate that
`sdsp_gauss.v` is what the model's table generates; a wrong entry would
show as wrong samples wherever it is used, and only there.
