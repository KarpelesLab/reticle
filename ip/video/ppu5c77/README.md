# `ppu5c77`

The picture unit of a Super Nintendo compatible console: the function of
both picture chips of the machine, the 5C77 and the 5C78, behind the one
register map a program sees at `$2100`–`$213F`. It is one piece of the
console planned in [`docs/snes.md`](../../../docs/snes.md), whose §3.4 is
this block's contract.

Steps 4, 6 and 11 of that plan are built:

| Built | Not built |
|-------|-----------|
| the H and V counters, `hblank`, `vblank`, `field`, the long dots | the matrix products showing through `$2134`–`$2136` while mode 7 is drawn |
| every access rule of VRAM, OAM and CGRAM: latches, increments, translation, the prefetch | what drawing does to the OAM address |
| the multiplier at `$2134`–`$2136` | the part's fetch-ahead: a register written mid-line is in force at the next dot |
| the counter latches at `$2137`, `$213C`, `$213D` | whatever [FS] means by a window glitch at 512 dots |
| both open-bus latches | |
| backgrounds of all eight modes: four, sixteen and 256 colours, 8 × 8 and 16 × 16 tiles, 32 × 32 to 64 × 64 maps, scroll, flips, per-tile palette and priority, master brightness | |
| offset-per-tile in modes 2, 4 and 6 | |
| direct colour, on either screen | |
| mode 7: the matrix, centre and scroll, both flips, the three things outside the map, EXTBG | |
| modes 5 and 6 and pseudo-hi-res: 512 pixels a line, the sub screen's and the main screen's by turns | |
| interlace where it changes the picture: half-lines in modes 5 and 6, half-height sprites | |
| mosaic, across and down, with mode 7's BG2 as [ANO] has it | |
| sprites: all eight size pairs, both character tables, flips, 32 to a line and 34 tiles to a line with both flags of `$213E`, the first sprite chosen by `$2103` | |
| the two windows, per layer: used, inverted, combined four ways, masking main and sub screen separately | |
| main and sub screens and colour math: add, subtract, halve, the fixed colour, per-layer enables, the colour window clipping to black or preventing math | |

"Built" means held to a model its own author wrote; the section on
testing says what that is worth.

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
  reticle.ip         the manifest: one source, one top, 22 ports
  rtl/ppu5c77.v      the unit
```

One clock and a **dot enable**, as `ppu2c02` and `video_timing` take
one. Two things about that enable are this block's own:

- **A dot must be at least sixteen clocks long.** The unit keeps nothing
  of the backgrounds from one dot to the next: each dot reads every
  layer's map entry and then the character rows those name — up to ten
  words in mode 2, where BG3's offset entries come first — through a
  memory that answers two clocks after its address, and has decided its
  pixel fifteen clocks after it began. The colour is looked up, mixed
  and dimmed in four clocks more, while the next dot is reading, so
  **`pix_valid` comes twenty clocks after its dot's `dot_en`** and
  carries its own `pix_x` and `pix_y`. Sprites are the exception to
  "nothing kept": the next line's are found during this line and their
  tiles read into a line buffer after its last pixel. Mosaic is the
  other. The console's clock plan is four
  system clocks to the master clock and four master clocks to the dot,
  which is sixteen exactly.
- **The unit says which dots are long.** Two dots of every line last six
  master clocks, not four; which two depends on the H counter, and the H
  counter is in here. `dot_long` is high during them and whoever makes
  `dot_en` waits two master clocks more.

The pixel comes out as fifteen bits of colour with its own coordinates,
`pix_x` and `pix_y`, for a frame buffer to store; nothing here knows what
a monitor wants.

**A line of 512 dots is two pixels a dot.** In modes 5 and 6, and with
pseudo-hi-res in any mode, `hires` is high with `pix_valid`, `pix_valid`
is high for two clocks running, and `pix_x` runs 0 to 511: the sub
screen's pixel at 2x, then the main screen's at 2x + 1. A frame buffer
256 wide keeps the pixels whose `pix_x[0]` is set, at `pix_x[8:1]`, and
has the main screen. With `hires` low the port is what it always was.
`interlace` says that `$2133` bit 0 is set, when `field` under `pix_y`
makes 448 lines of 224.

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
| when a line's sprite tiles are read | from dot 278 of the line before, done within forty dots | nobody: [FS] gives only when sprites are *looked at* (two dots each from dot 0), which the unit follows |
| which tiles go missing past 34 | those of the sprites in front: tiles are read from the last sprite found back to the first | [ANO] |
| the first sprite under `$2103` bit 7 | the one the OAM address points at when the line begins | [ANO], less an oddity it describes for an address left mid-sprite |
| sprites for a line that is not drawn | not looked at, and set no flag | nobody |
| colour math and the two pixels' priorities | no condition | [ANO]; [FS] has one, with three question marks in it |
| halving | not for a pixel clipped to black, nor when the fixed colour stands in for an empty sub screen | both |
| offset per tile: which BG3 entry a tile takes | number the layer's tiles across the screen as its fine scroll cuts them; tile *n* takes entry *n* − 1 | [ANO]'s prose. The formula printed beside it ("hopefully these calculations are right") rounds the screen position instead, and differs when the fine scroll is not zero |
| mode 7's arithmetic | [ANO]'s formula, sums kept whole in 28 bits | [ANO], and [FS] in other words. The two differ in whether `A*x` loses its low six bits; the six bits cannot reach the pixel either way, which a planted fault showed before arithmetic did |
| mode 7's BG2 pixel | transparent when its low seven bits are zero | [FS] says only the low seven are its colour; neither says what is transparent |
| mosaic's lines | counted at dot 0, from line 1; a block is finished at the size it began with | [FS] for the last; nobody for the dot. [ANO] has the count restart when `$2106` is written, and doubts it |
| the sub screen's pixel on a line of 512 | what was done to the main pixel on its left is done to it; CGRAM 0 where the sub screen is empty | [ANO] for the first, [FS] for the second. [FS] also says colour math "is not supported" in modes 5 and 6, against [ANO]'s account of it |
| the first sub screen pixel of such a line | nothing is done to it | nobody: [ANO] says "unknown" |
| which field is which half-lines, and which rows of a half-height sprite | the second of each pair when `field` is high | [ANO] says the flag "indicates" it and not how |
| registers at reset | [FS]'s values where it gives one, zero elsewhere | [FS] |
| chip versions in `$213E`, `$213F` | 1 and 3 | [FS] says 1 is the only 5C77 known and 1 to 3 exist of the 5C78 |

## Testing

[`tests/ip_ppu5c77.rs`](../../../tests/ip_ppu5c77.rs) holds the RTL to
[`tools/ppu5c77_model.py`](../../../tools/ppu5c77_model.py), a model
written from the same two documents. The model runs a **script** — write
this register, read that one, advance so many dots, sample the counters —
and writes a **trace**: every byte read, every sample, and a hash of every
line of pixels. Thirty-seven scripts and their traces are committed under
`testdata/ip/ppu5c77/`; the test drives the RTL in the compiled simulator
with each script and requires the same trace.

| Test | What it proves |
|------|----------------|
| `the_register_port_reads_back_what_the_model_says` | 781 reads: VRAM's three steps, both stepping bytes, the three translations, the prefetch a read behind, the port shut on a drawn line; OAM's held low byte, its high table and its mirrors, both address registers; CGRAM's fifteen bits and the open-bus bit in the sixteenth; the multiplier; the counter latches, their flip-flops and `wrio7`; and which of the 64 addresses drive the bus |
| `the_counters_and_flags_turn_on_the_dots_the_model_says` | `h`, `v`, `hblank`, `vblank`, `field`, `dot_long` and `interlace` sampled around every edge of lines 0 to 3, and a line that dims, goes black and comes back partway along |
| `mode_0_and_mode_1_lines_hash_as_the_model_says` | fifty lines: five scripts of ten, **every line under new scroll values, tile sizes, map sizes, enables and brightness**, written in the horizontal blank as HDMA would |
| `sprites_and_their_two_limits_follow_the_model` | a hand-built scene of 32 sprites and then 33, 34 tiles and then 35, with `$213E` read on the dot before each flag goes up and on the dot it does; and three random scenes — 128 sprites over mode 1 (most lines over both limits), 24 over mode 0, 60 with `$2133` bits 1 and 0 coming and going — every line under a new `$2101` and sometimes a new first sprite |
| `windows_and_colour_math_follow_the_model` | four scenes of backgrounds and sprites, every line under new window edges (crossed and one dot wide among them), enables, inversions and logic; and under a new sub screen, fixed colour, `$2130` and `$2131` |
| `modes_2_3_and_4_follow_the_model` | six scenes: BG3 maps of random offsets with every combination of the three bits that say whose and which, 16 × 16 tiles on any of the three layers, 256-colour tiles, direct colour on and off by the line; three of them under sprites, windows, colour math or mosaic |
| `mode_7_and_mosaic_follow_the_model` | two mode 7 scenes of fourteen lines, each line a new matrix (a gentle turn and scale four times in five, sixteen random bits each otherwise), centre, scroll, flips, outside rule and EXTBG, one of them under mosaic, direct colour, sprites, windows and math; and two mosaic scenes over modes 1 and 2 in which a size is kept for a few lines and then changed |
| `lines_of_512_dots_follow_the_model` | six scenes of 512 pixels a line: modes 5 and 6 plain, and under interlace, mosaic, sprites, windows and math; pseudo-hi-res over modes 1 and 3 with math on most lines, which is what the sub screen's pixels show |
| `dots_of_any_length_from_sixteen_clocks_draw_the_same` | eight of those scripts again with each dot between 16 and 24 clocks long |
| `the_committed_corpus_is_what_the_model_writes` | the committed scripts and traces are what the model writes today, and every one of them is run by a test |
| `planted_faults_are_caught` | 121 one-line faults put into the RTL one at a time — a step of 64 for 32, a flip ignored, 31 sprites to a line, XNOR for XOR, tile *n* taking BG3's *n*-th entry, mode 7's centre not added back, the main screen showing a dot's left half — and a script fails for each. The slow one: about two minutes |
| `whole_frames_follow_the_model` (`#[ignore]`) | two frames each at 60 Hz, with overscan, with interlace and at 50 Hz with interlace, BG1 and 128 sprites spread down the frame: 1 822 lines hashed, the vertical blank on its line, the OAM address reloaded at its dot 10, the sprite flags cleared at line 0, the short line, the extra line and the 341-dot one |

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
  scene for more than two dozen lines outside the ignored test. The
  planted faults found six such holes while this was written — a
  translation mode the reads never looked behind; a forced blank that
  was only ever tested at brightness zero; colour-math scripts in which
  a pixel clipped to black was never once also halved; scenes with
  direct colour and colour math in which no direct colour was ever on
  the sub screen; and mode 7 scenes in which nothing showed whether
  BG2's low pixels lie behind BG1 or in front, because the two are the
  same byte and differ only in which takes the math; and mode 5 and 6
  scenes whose sub screen was never given a layer, so that four faults
  in half of every dot went unseen. Each generator now draws its case. There is no reason to think
  those were the last.
- **A planted fault that changes nothing.** Two of the faults first
  written for mode 7 and offset-per-tile were caught by no script
  because they are not faults: masking the low six bits of `A*x`, and
  adding BG3's fine scroll to an address that is then divided by eight.
  They were taken out. The first is worth knowing — it is the one place
  [FS] and [ANO] write mode 7 differently, and they agree.
- **Mode 7 far from the map's corner.** The test map is the first 32
  rows of 128 and the first 64 characters of 256; the rest of VRAM's
  first half reads zero on both sides. A wrong high bit of a map
  address shows as a missing tile, not as the wrong tile.
- **When the sprite tiles are read.** The model reads a line's sprite
  tiles in one instant at dot 278; the RTL takes up to forty dots from
  there. Every script therefore writes its registers at dot 325, after
  both are done. So the tests cannot see *when* in those forty dots the
  RTL reads what, and a program that writes `$2101` or OAM there gets
  behaviour nothing has checked — nor is there anything to check it
  against, since the documents do not say when the part does it.
- **The second field.** Every scene is drawn in the first frame after
  reset, where `field` is high. That interlace reads the *other*
  half-lines when it is low is in the logic, and a planted fault shows
  the field is looked at, but no line of a second field is hashed with
  mode 5 on it.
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
| `LUT6` | 2802 | eight levels deep |
| flip-flops | 1285 | 1216 `FDCE`, 54 `FDPE`, 15 `FDRE` |
| `CARRY4` | 165 | |
| `RAMB36E1` | 16 | VRAM: two 32 KiB byte memories of eight each |
| `RAMB18E1` | 3 | OAM's 256 words, CGRAM's 256, the sprite line buffer's 256 |
| `RAM32M`, `RAM32X1D` | 2, 3 | OAM's 32 high-table bytes and the list of 32 sprites on a line, as distributed RAM: each is under the flow's block RAM threshold |
| `DSP48E1` | 4 | the `$2134` multiplier, which the flow sees as 24 × 24, and mode 7's two of 16 × 11 |

**With the save-state port (`SS_ENABLE = 1`) the memories are the same
blocks**: sixteen `RAMB36E1`, three `RAMB18E1` and the two small
distributed RAMs, and the port costs about 1100 lookup tables beside
them (2687 → 3789 as
[`tests/ip_ppu5c77_footprint.rs`](../../../tests/ip_ppu5c77_footprint.rs)
maps the unit, which holds both builds to the table's memories).
*It was not so at first.* The port as first written read each memory
into two registers, the unit's and the stream's, each on its own enable,
and let a restore load the unit's: to the mapper that is a memory read
on no clock, and VRAM became 6144 `RAM64M` where the part has 4750 such
sites — a console for a board with an XC7A100T, built with the port, did
not fit. The same shape cost the build *without* the port a second copy
of CGRAM and of the line buffer, five `RAMB18E1` where this table says
three. Each memory now has one read register, loaded every clock from
the array and from nothing else, which is what a block RAM's output is;
the unit reads it directly while it runs, and through a kept copy while
the stream has the register. The copy is what the save vector carries
at the offsets the registers had, so **the vector's layout and its 1361
bits did not change**, and a state saved before restores after. With
the port that is a two-way multiplexer behind each of those memories'
outputs, which the build without it does not have.

**Timing: 9.36 ns routed, of the 11.64 ns the console's clock asks for**
— by the flow's own timing model, one seed, not by Vivado and not on a
part. The history is the useful part:

| | Routed |
|-|--------|
| registers, modes 0 and 1 | 7.51 ns |
| + sprites, windows, colour math | 9.67 ns |
| + modes 2–4 and 7, mosaic, as first written | **12.64 ns — late** |
| the same, with the fetch table looked up a clock ahead | 9.87 ns |
| + modes 5 and 6, pseudo-hi-res, interlace | 9.36 ns |

The late path was one: mode and clock count through the table that says
what to fetch, through the choice of layer, three adders (fine scroll,
the tile before, the offset's place in BG3) and two more (the character,
its base) into the VRAM address. The table took 3.4 ns of it and is now
registered. The last row is faster than the one before although it does
more, because a character fetch no longer waits for the adders only a
map fetch needs. **Every endpoint but the VRAM address is under 6.8 ns.**
One seed each; a nanosecond either way between two builds of the same
design would not be surprising.

```sh
reticle fpga testdata/ip/ppu5c77_fpga.v ip/video/ppu5c77/rtl/ppu5c77.v \
    --top ppu5c77_fpga --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints testdata/ip/ppu5c77_fpga.xdc --bitstream /tmp/ppu.bit
```

[`ppu5c77_fpga.v`](../../../testdata/ip/ppu5c77_fpga.v) is the unit
behind four pins, its inputs shifted in and its outputs folded out, since
routed bare it would be timed through 87 pads. The bitstream's 193 688 set
bits all decode back through the database, none unexplained, and the
arcs they select are the ones the router chose. **It has not been loaded
into a part.**
