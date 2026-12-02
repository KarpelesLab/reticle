# `ppu5c77`

The picture unit of a Super Nintendo compatible console: the function of
both picture chips of the machine, the 5C77 and the 5C78, behind the one
register map a program sees at `$2100`–`$213F`. It is one piece of the
console planned in [`docs/snes.md`](../../../docs/snes.md), whose §3.4 is
this block's contract.

**It is not finished.** What is here is the first slice of that plan:

| Built | Not built |
|-------|-----------|
| the H and V counters, `hblank`, `vblank`, `field`, the long dots | sprites, and the two sprite flags of `$213E` |
| every access rule of VRAM, OAM and CGRAM: latches, increments, translation, the prefetch | the sub screen and colour math |
| the multiplier at `$2134`–`$2136` | windows |
| the counter latches at `$2137`, `$213C`, `$213D` | mosaic |
| both open-bus latches | modes 2 to 7: offset-per-tile, 256 colours, direct colour, hi-res, mode 7 |
| mode 0 and mode 1 backgrounds: 8 × 8 and 16 × 16 tiles, 32 × 32 to 64 × 64 maps, scroll, flips, per-tile palette and priority, `$212C`, master brightness | interlaced drawing, pseudo-hi-res |

In a mode that is not built a frame is the backdrop colour. The registers
of a function that is not built are not stored.

[`rtl/ppu5c77.v`](rtl/ppu5c77.v) opens with the raster, the clocking, how
a pixel is made, the register map and the list of behaviours it does not
reproduce. This page is for what is not an engineering question, and for
what was checked against what.

## What this is, and what it is not

A picture unit is a machine. Which word of video memory a tile map entry
is read from, which layer wins a pixel and what a read of `$2139` returns
are **publicly documented facts about a piece of hardware**, and this is
an implementation of them from that documentation:

- **[FS]** Martin Korth, *Fullsnes*
- **[ANO]** anomie's `regs.txt` and `timing.txt`, and the pages of the
  Super Famicom Development Wiki that carry the same text

**No emulator's source and no other FPGA core's source was read.** There
is **no game data** here of any kind — no cartridge image, no tile, no
palette that came from anyone's cartridge. Every tile in the tests is a
random number from a seeded generator.

## The block

```text
ip/video/ppu5c77/
  reticle.ip         the manifest: one source, one top, 21 ports
  rtl/ppu5c77.v      the unit
```

One clock and a **dot enable**, as `ppu2c02` and `video_timing` take
one. Two things about that enable are this block's own:

- **A dot must be at least sixteen clocks long.** The unit keeps nothing
  from one dot to the next: each dot reads every layer's map entry and
  then the character rows those name — eight words — through a memory
  that answers two clocks after its address, looks up one colour, and is
  done fifteen clocks after it began. The console's clock plan is four
  system clocks to the master clock and four master clocks to the dot,
  which is sixteen exactly.
- **The unit says which dots are long.** Two dots of every line last six
  master clocks, not four; which two depends on the H counter, and the H
  counter is in here. `dot_long` is high during them and whoever makes
  `dot_en` waits two master clocks more.

The pixel comes out as fifteen bits of colour with its own coordinates,
`pix_x` and `pix_y`, for a frame buffer to store; nothing here knows what
a monitor wants.

## Where the documents were not enough

Each of these is a choice, written at the head of the source, and **none
is measured**:

| Question | What the unit does | Who says |
|----------|-------------------|----------|
| the scroll registers' shared latch | one latch, and a horizontal register's low three bits from its own bits 10–8 | [FS] and the wiki; anomie's `regs.txt` has two latches. They agree when a register is written twice running |
| the OAM address after `$2100` is written | reloaded when forced blank ends on the first line of the vertical blank | [FS]; [ANO] has two other readings |
| what drawing does to the OAM address | nothing | both documents say it is destroyed, neither says how |
| VRAM written while a line is drawn | dropped; the address still steps | [FS] says "accessible only" in the blank; what a write *does* otherwise it does not say |
| OAM and CGRAM written while a line is drawn | written | [FS] reports programs changing CGRAM in the horizontal blank |
| how far ahead of the pixel the part fetches | not at all: a register written mid-line is in force at the next dot | [ANO] guesses two to three tiles, and calls it a guess |
| registers at reset | [FS]'s values where it gives one, zero elsewhere | [FS] |
| chip versions in `$213E`, `$213F` | 1 and 3 | [FS] says 1 is the only 5C77 known and 1 to 3 exist of the 5C78 |

## Testing

[`tests/ip_ppu5c77.rs`](../../../tests/ip_ppu5c77.rs) holds the RTL to
[`tools/ppu5c77_model.py`](../../../tools/ppu5c77_model.py), a model
written from the same two documents. The model runs a **script** — write
this register, read that one, advance so many dots, sample the counters —
and writes a **trace**: every byte read, every sample, and a hash of every
line of pixels. Thirteen scripts and their traces are committed under
`testdata/ip/ppu5c77/`; the test drives the RTL in the compiled simulator
with each script and requires the same trace.

| Test | What it proves |
|------|----------------|
| `the_register_port_reads_back_what_the_model_says` | 781 reads: VRAM's three steps, both stepping bytes, the three translations, the prefetch a read behind, the port shut on a drawn line; OAM's held low byte, its high table and its mirrors, both address registers; CGRAM's fifteen bits and the open-bus bit in the sixteenth; the multiplier; the counter latches, their flip-flops and `wrio7`; and which of the 64 addresses drive the bus |
| `the_counters_and_flags_turn_on_the_dots_the_model_says` | `h`, `v`, `hblank`, `vblank`, `field` and `dot_long` sampled around every edge of lines 0 to 3, and a line that dims, goes black and comes back partway along |
| `mode_0_and_mode_1_lines_hash_as_the_model_says` | fifty lines, 12 800 pixels: five scripts of ten lines, **every line under new scroll values, tile sizes, map sizes, enables and brightness**, written in the horizontal blank as HDMA would |
| `dots_of_any_length_from_sixteen_clocks_draw_the_same` | the raster script and two of the picture scripts again with each dot between 16 and 24 clocks long |
| `the_committed_corpus_is_what_the_model_writes` | the committed scripts and traces are what the model writes today, and every one of them is run by a test |
| `planted_faults_are_caught` | 33 one-line faults put into the RTL one at a time — a step of 64 for 32, a flip ignored, two layers' priorities exchanged, a latch not shared — and a script fails for each |
| `whole_frames_follow_the_model` (`#[ignore]`) | two frames each at 60 Hz, with overscan, with interlace and at 50 Hz with interlace: 1 822 lines hashed, the vertical blank on its line, the OAM address reloaded at its dot 10, the short line, the extra line and the 341-dot one. Two minutes |

### What that proves, and what it does not

**It proves that two readings of the documentation by the same author
agree.** The model and the RTL are built differently on purpose — the
model looks a pixel up with one function call per layer and plain
arithmetic, the RTL pipelines eight memory reads through a table of
slots — so a slip in either one is caught, and the planted faults show
the comparison is not vacuous.

What it would **not** catch:

- **A misreading made once and written twice.** This is not a
  hypothetical. Both the model and the RTL decided whether a read of VRAM
  steps the address by testing bit 0 of the register number: right for
  the write registers `$2118`/`$2119`, where the high byte is the odd
  one, and wrong for the read registers `$2139`/`$213A`, where it is the
  even one. Two programs agreeing on that pass. It was found on the first
  run only because the RTL's read multiplexer happened to be written by
  address, so the RTL disagreed with itself.
- **Anything the documents have wrong**, or leave out. The table above is
  the part that is known to be uncertain; there is surely more that is
  not known to be.
- **Anything a script does not do.** No script writes a register while a
  pixel is being made, reads OAM or CGRAM on a drawn line, or runs a
  mode for more than ten lines outside the ignored test. The planted
  faults found two such holes while this was written — a translation
  mode the reads never looked behind, and a forced blank that was only
  ever tested at brightness zero — and both scripts were rewritten.
  There is no reason to think those were the last.
- **Timing against the processor.** When a write lands relative to a dot
  is the bench's choice here: always between dots.

**Nothing here has been compared with a console**, and no test ROM has
been run: the ROMs of `docs/snes.md` §6 need a processor chip to run on.
What would make any of this a measurement is frames captured from a real
machine, and none is in hand.

## Footprint

`xc7a100t-fgg484`, speed grade 2, through `reticle fpga` (the unit alone,
`--report`):

| Resource | Used | |
|----------|------|-|
| `LUT6` | 1011 | seven levels deep |
| flip-flops | 502 | 440 `FDCE`, 54 `FDPE`, 8 `FDRE` |
| `CARRY4` | 45 | |
| `RAMB36E1` | 16 | VRAM: two 32 KiB byte memories of eight each |
| `RAMB18E1` | 2 | OAM's 256 words, CGRAM's 256 |
| `RAM32X1S` | 8 | OAM's 32 high-table bytes, as distributed RAM: 256 bits is under the flow's block RAM threshold |
| `DSP48E1` | 2 | the `$2134` multiplier, which the flow sees as 24 × 24 |

**Timing: 7.51 ns routed, of the 11.64 ns the console's clock asks for**
— by the flow's own timing model, one seed, not by Vivado and not on a
part:

```sh
reticle fpga testdata/ip/ppu5c77_fpga.v ip/video/ppu5c77/rtl/ppu5c77.v \
    --top ppu5c77_fpga --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints testdata/ip/ppu5c77_fpga.xdc --bitstream /tmp/ppu.bit
```

[`ppu5c77_fpga.v`](../../../testdata/ip/ppu5c77_fpga.v) is the unit
behind four pins, its inputs shifted in and its outputs folded out, since
routed bare it would be timed through 86 pads. The bitstream's 79 982 set
bits all decode back through the database, none unexplained, and the
arcs they select are the ones the router chose. **It has not been loaded
into a part.** The number will move: this is a third of the unit.
