# `apu2a03`

The sound and timing unit of an NES-compatible console: two pulse
channels, a triangle, a noise channel and the delta modulation channel
that plays samples out of the cartridge, the frame counter that clocks
their envelopes, sweeps and length counters, both interrupt flags, and
the status register at `$4015`.

It is implemented from the published description of the Ricoh 2A03's
observable behaviour — the NESdev wiki's APU pages — and from what the
AccuracyCoin test cartridge says it expects. No emulator's and no other
core's source was read, and the package holds no sample, no music and no
game data.

**Nothing in this package has been run on a board, and nothing has
listened to it.** The second half of that sentence is the one to read
twice; see *What is checked* below.

## Why it is more than a sound chip

A program does not only hear this block. It *times itself* by it:

- the **frame counter** raises an interrupt every 29,830 processor
  cycles, and a program can read the flag a cycle before the interrupt
  line moves;
- the **length counters** stop a channel after a counted number of
  frame-counter clocks, and `$4015` says which have stopped;
- the **sample channel** fetches its bytes by taking the bus away from
  the processor for three or four cycles at a time, at moments the
  program does not choose — and raises an interrupt when a sample ends.

All three are observable without a loudspeaker, and all three are what
this block is tested on.

## The sample channel does not touch the bus

`dmc_req` goes up when the channel wants a byte, with the address on
`dmc_addr`. Whoever owns the bus stops the processor, reads that address
on a *get* cycle — `put` low — and answers with `dmc_ack` and the byte.
The stolen cycles, the dummy cycle and the alignment cycle are the
console's, because they are about the processor and the bus and this
block has neither. [`examples/nes/rtl/nes_console.v`](../../../examples/nes/rtl/nes_console.v)
is the one place that is done, with `mos6502`'s `halt` input.

What this block does decide is *when* to ask, which is what makes the
cycle counts come out:

| | first attempt to stop the processor | cycles stolen |
|---|---|---|
| the first byte, after `$4015` starts a sample | the get cycle of the second sound-clock cycle after the write | 3 |
| a refill, after the output unit empties the buffer | a put cycle | 4 |

## What is checked, and what is only quoted

`tests/ip_apu2a03.rs` drives the block alone, a processor cycle at a
time, and checks what a program could observe. `tests/nes_accuracy.rs`
runs AccuracyCoin against the whole console when the cartridge is
present; `examples/nes/README.md` has the scoreboard and says which of
the behaviours below a passing test there stands behind.

**Only quoted from the documentation, and checked by nothing:**

- every waveform. The pulse duty sequences, the triangle's 32 steps,
  the noise register's taps and its period table, the envelopes and the
  sweep units are built as the wiki describes them. No test looks at
  `pcm`, and none compares a channel's output with a recording.
- the mixer. It is a weighted sum; the part's is two resistor networks
  and is not linear.

**Not built:**

- the 2A07's (PAL) tables and frame counter;
- the later chips' second fetch of a one-byte sample started at the
  wrong moment (the one-cycle fetch that is started and abandoned when
  a sample ends just before a refill *is* built);
- the randomness of power-on: `put` starts low, and the frame counter
  starts as if `$4017` had just been written with zero.

## Cost

From the footprint table in `docs/ip-library.md`, which
`footprints_match_the_documentation` regenerates: on an ECP5, 996
`LUT4`, 129 `CCU2C` and 349 flip-flops, at a logic depth of 13.
