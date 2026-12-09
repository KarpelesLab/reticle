# An NES-compatible console from the IP library

A console that draws a scrolling landscape with sprites walking across
it, out of a picture unit, a sound unit, a processor and a video
transmitter from Reticle's IP library, and puts it on a monitor at
640 x 480.

Two boards, one console. `nes_top` drives DVI, for an ECP5 with a
digital video connector; `nes_basys3` puts VGA on the end, through
[`vga_out`](../../ip/video/vga_out), for a Digilent Basys 3 — which has a
resistor ladder and a DE-15 socket and no DVI connector at all, and
whose part has no double-data-rate register for one either. The console,
the cartridge and the frame buffer are the same in both.

And a third top with no monitor on the end at all: `nes_jpeg` encodes
the frame with [`mjpeg_enc`](../../ip/video/mjpeg_enc) and gives back a
`.jpg`. [`testdata/nes/frame.jpg`](../../testdata/nes/frame.jpg) is one
the hardware wrote.

**There is no game here.** Every commercial NES cartridge is copyrighted
and so is Nintendo's lockout silicon; none of it is in this repository,
none of it is needed, and none of it would work. What runs on this
machine is [`sw/demo.s`](sw/demo.s), written for this example, drawing
the eleven tiles in [`sw/chr.s`](sw/chr.s), drawn for this example. The
*hardware* is a different matter: what a 2A03 does with an opcode and
what a 2C02 does with a nametable byte are publicly documented facts
about a machine, and this is an implementation of them from that
documentation. It is a console, not a way to play anything.

**How close a console, is measured.** [AccuracyCoin](https://github.com/100thCoin/AccuracyCoin)
is a cartridge of 147 accuracy tests for exactly this machine, written
by somebody else and MIT licensed. It is a test program and not a game,
it is fetched and never shipped — it is not in this repository — and
[`tests/nes_accuracy.rs`](../../tests/nes_accuracy.rs) runs it on this
console in simulation. What was measured — 109 passes among the 110
tests measured on the console as it stands, and what the other 37 are
known and not known to do — is under [AccuracyCoin](#accuracycoin)
below.

This is [`examples/mos6502_computer`](../mos6502_computer) again with a
picture instead of a serial line, and the two are meant to be read side
by side: same manifest format, same testbench shape, same test list, the
same processor. [`tests/nes.rs`](../../tests/nes.rs) drives it through
every step. **What that proves, and what it does not, is at the end of
this page.**

## What is here

```text
examples/nes/
  reticle.proj            the project: mos6502, ppu2c02, apu2a03, dvi_tx, vga_out, mjpeg_enc
  rtl/nes_console.v       the console board: the map, the cartridge, the two DMA units, the controllers
  rtl/nes_video.v         the frame buffer, and the doubling onto 640 x 480
  rtl/nes_luma.v          a palette index as one eight-bit sample
  rtl/nes_top.v           one top: the three of them on one clock, DVI on the end
  rtl/nes_basys3.v        the next: two dividers, vga_out, and the same console
  rtl/nes_jpeg.v          the third: a frame buffer walked in block order, into mjpeg_enc
  sw/demo.s               the program, in 6502 assembly
  sw/demo.hex             it assembled, which the cartridge loads with $readmemh
  sw/chr.s                the tiles, drawn twice: as art and as bytes
  sw/chr.hex              them assembled
  tb/nes_tb.v             a testbench that hashes a frame off the video port
  tb/nes_vga_tb.v         one that draws a whole frame and records its VGA pins
  board/ecp5_dvi.rcf      pins and clock for an ECP5 45F with a DVI connector
  board/basys3.rcf        pins and clock for the Basys 3's XC7A35T
```

Six library packages and six files of HDL. `mos6502` is the processor,
[`ppu2c02`](../../ip/video/ppu2c02) is the picture unit,
[`apu2a03`](../../ip/audio/apu2a03) is the sound unit,
[`dvi_tx`](../../ip/video/dvi_tx) and [`vga_out`](../../ip/video/vga_out)
are the two video outputs and
[`mjpeg_enc`](../../ip/video/mjpeg_enc) is the encoder; everything else
on this page is the console *board*, which is the part that is none of
them. `vga_out` depends on `dvi_tx` for the raster itself, so
`video_timing` is in the design once and not twice.

## The processor is `mos6502` with `DECIMAL_MODE = 0`

That is not an optimisation. The 2A03 in an NES **is** a 6502 with
decimal mode disabled in silicon: D is still a flag, `SED`, `CLD`, `PHP`
and `PLP` all still see it, and `ADC` and `SBC` ignore it and always work
in binary. So the parameter that exists in the library block to save two
adders and a pair of comparators happens to be exactly the difference
between a 6502 and the processor in this console, and setting it to zero
is what makes the core *correct* here, not merely smaller.

`ip/cpu/mos6502`'s own tests run every decimal-mode case twice, once with the
parameter on and once with it off, which is the check that the zero
setting still has D as a flag and still does binary arithmetic. This
example is what that setting is for.

It is also `mos6502` with `UNOFFICIAL = 1`, for the same kind of reason.
The 2A03's processor is an NMOS 6502, whose 105 unassigned opcodes do
fixed and mostly useful things — `LAX` loads two registers at once,
`DCP` decrements and compares — and programs for this machine use them.
The library block leaves them out by default, as two-cycle NOPs, so
that [`examples/mos6502_computer`](../mos6502_computer) and
[`examples/apple2`](../apple2) do not pay for them; here they are part
of what the machine is. What they cost is under
[Resource use](#resource-use).

## The map

One bus, as on any 6502:

| Address | What | Notes |
|---------|------|-------|
| `$0000`–`$07FF` | work RAM, 2 KiB | zero page, the stack in page one, and the rest |
| `$0800`–`$1FFF` | the same RAM again | only eleven address bits are decoded, so a program really can find its stack at `$1100` |
| `$2000`–`$2007` | the picture unit | |
| `$2008`–`$3FFF` | the same eight registers again | only three address bits are decoded inside the range |
| `$4000`–`$4013` | the sound unit's channels | write only; a read gives whatever was last on the data lines |
| `$4014` | sprite DMA | writing `$XX` copies `$XX00`–`$XXFF` into OAM and stops the processor for 513 or 514 cycles |
| `$4015` | sound status and enables | the one register read *inside* the chip: it never reaches the data lines |
| `$4016` | controller strobe; controller 1 | bit 0 of a read is a button, bits 7–5 are whatever was last on the data lines |
| `$4017` | frame counter; controller 2 | |
| `$4018`–`$7FFF` | nothing | a read gives whatever was last on the data lines |
| `$8000`–`$FFFF` | the cartridge's program ROM | NROM-128, so 16 KiB seen twice and the vectors at the top |

The mirroring rows are not decoration. A program that writes `$07FF` and
reads `$0FFF` gets its byte back on a real console and gets it back here,
because both decode eleven bits and not thirteen; a program that writes
`$3F00` through `$2006` reaches the same register as one writing `$2006`.
Games depend on both.

"Whatever was last on the data lines" is **open bus**, and it is in the
table because programs can see it. Nothing drives the data lines when
the processor reads an address nobody decodes, so they keep the last
byte that was on them — usually the high byte of the address just
fetched, which is why `LDA $5000` reads `$50`. The console keeps that
byte in one register, `db`.

The cartridge is an **NROM board**, the simplest one there is: 16 KiB of
program ROM by default and 32 KiB when `PRG_BYTES` says so, with no
mapper at all, 8 KiB of pattern ROM on the picture
unit's own bus, and the two nametables wired side by side (vertical
mirroring), which is what a program scrolling sideways wants.

## Clocking: one clock for the whole design

A real console divides one master oscillator by four for the picture unit
and by twelve for the processor, so the picture unit runs three times as
fast. Here there is a single clock, `clk_x5` at five times the 640 x 480
pixel rate, and everything below it is an *enable*:

```text
clk_x5   126 MHz         dvi_tx, the frame buffer's read port
 /24     5.25 MHz        one dot of the picture unit
 /3      1.75 MHz        one cycle of the processor
```

`ppu2c02` moves on its `en` and on nothing else, and `mos6502` performs
exactly one bus access per bus cycle and holds it until it sees `ready`
high at a rising edge — so holding `ready` low for two dots out of three
is all it takes to run the processor at a third of the dot rate, and
holding it low for a few hundred cycles is all it takes to stop it for a
sprite DMA. Every cycle count inside the console is therefore the one the
6502's and the 2C02's tables print.

What the single clock costs is 2.2 %: 126 / 24 is 5.25 MHz where a real
part runs at 5.369, so a frame takes 17.02 ms instead of 16.64 and the
console runs at 58.8 frames a second rather than 60.1. Nothing inside
can tell. A stopwatch can, and so can an ear: every note the sound unit
plays is 2.2 % flat, about a third of a semitone.

Which dot of its three the processor's bus access lands on is the
console's **alignment**, and a real console has one of several at random
each time it is switched on. This one always has the same: the access
completes on the last of the three dots. Tests that time the picture
unit to the dot — AccuracyCoin has a page of them — can tell alignments
apart, and where the cartridge accepts more than one answer for that
reason it says so.

What it buys is that **nothing in this design crosses between clocks**.
There are no synchronisers, no asynchronous FIFO and no timing arcs
between domains, which for a design with a frame buffer written by one
raster and read by another is worth a great deal.

`nes_jpeg` has no raster on the far side at all, so its only divider is
the one that makes the dot: `DOT_DIV` cycles of `clk` per dot, exactly
as `nes_top` takes it. **It defaults to one, which is not a board's
number** — a board would divide down to 5.25 MHz the way the other two
tops do. One is what makes the whole thing simulable, because a frame is
then 89,342 clocks instead of two million, and the picture is identical
either way: every part of the console is clocked by `en` and none of it
can tell how often that comes.

`nes_basys3` is the same arrangement on a different oscillator, and with
no PLL at all:

```text
clk      100 MHz         vga_out, the frame buffer's read port
 /4       25.000 MHz     one pixel of the 640 x 480 raster
 /19       5.263 MHz     one dot of the picture unit
 /3        1.754 MHz     one cycle of the processor
```

25.000 MHz is 0.7 % below the mode's nominal 25.175, a 59.6 Hz frame,
which is what every Basys 3 VGA design does and what monitors take.
5.263 MHz is 2.0 % below a real picture unit's 5.369, which is very
slightly closer than the ECP5 build's 2.2 %. `dvi_tx` needed a PLL
because it runs at five times the pixel rate; VGA does not, so there is
none in that build.

## Who has the bus: the two DMA units

Two things take the bus away from the processor, and they do it the way
the 2A03 does: by holding the processor's `halt` — the 6502's RDY pin —
which stops it at its next *read* and lets a write through.

- **Sprite DMA.** A write to `$4014` copies a page into OAM, reading on
  the sound clock's *get* cycles and writing on its *put* cycles: 513
  processor cycles, or 514 when the write landed on the wrong half and a
  cycle goes on lining up. `INC $4014` writes twice before the processor
  can be stopped, and the page copied is the second.
- **Sample DMA.** The sound unit's sample channel plays bytes out of the
  cartridge, and when it wants one the console stops the processor,
  spends a dummy cycle, waits for a get cycle and reads: three cycles
  for the first byte of a sample and four for every refill. It happens
  when the *sound unit* decides, in the middle of whatever instruction
  the program was running.

The two overlap — a sample fetch in the middle of a sprite copy costs
two cycles and not four — and **a stopped processor repeats its read**.
For every cycle it is stopped and neither unit is using the bus, the
read it was stopped in goes out again. A program stopped while reading
`$2002`, `$2007` or a controller has read it two, three or four times,
with every side effect that has. That is a property of the real machine
that real programs have to work around, and it is here because the test
cartridge checks for it.

One more thing the 2A03 does is kept, because it is the same wires: its
own registers are decoded from the *processor's* high address bits and
the *bus's* low five. Those differ only while a DMA unit has the bus —
so a sample fetched from `$FFD6` while the stopped processor was reading
`$4000` reads controller 1.

## The controllers

Two standard controllers, as sixteen wires: `pad1` and `pad2` are the
eight buttons of each, A first, in the order the pad's shift register
hands them over. `$4016` bit 0 is the strobe, and each read of `$4016`
or `$4017` shifts one button out with ones coming in behind.

**No top wires them to anything.** `nes_top`, `nes_basys3` and
`nes_jpeg` tie both to zero, because the demo takes no input and neither
board file names a pin for a controller. They exist for
`tests/nes_accuracy.rs`, which is how the test cartridge's menu is
driven. A board with a controller socket would need two outputs and an
input per pad and a shift register read back, which is not here.

## The screen

The console draws 256 x 240 pixels at its own rate and a monitor wants
640 x 480 at 60 Hz, so `rtl/nes_video.v` puts a frame buffer between
them. Doubled, 256 x 240 is 512 x 480: it fills the height exactly and
leaves a 64-pixel border either side, which is why the mapping is

```text
screen column 64..575  ->  console column (column - 64) / 2
screen row    0..479   ->  console row    row / 2
anything else          ->  black
```

The frame buffer holds the console's six-bit palette index rather than a
colour, so it is 64 Ki x 6 bits and `ppu_palette` turns the index into
RGB one cycle later — inside the four cycles of `clk_x5` that `dvi_tx`
gives a fetch, and inside the four cycles of the 100 MHz clock that
`vga_out` gives one on the Basys 3. One buffer, not two, so the two
rasters walk past each other and the picture tears: the two frame rates
are 1.24 Hz apart on the ECP5 build and 0.61 Hz apart on the Basys 3, so
the seam walks down the picture about five times every four seconds on
one board and about once every one and a half seconds on the other. That
is the honest trade for having no clock crossing.

### Four bits a channel, on the Basys 3

The Basys 3's video output is twelve bits — four per channel, through a
resistor ladder — and `vga_out` **truncates** the palette's eight bits
to them rather than rounding, for the reasons
[`ip/video/vga_out/README.md`](../../ip/video/vga_out) gives. That is a
real change to the picture and not a rounding error, so here is the
size of it.

`ppu_palette`'s sixty-four entries are not sixty-four colours even at
full depth: ten of them are black — `$xE` and `$xF` are black on a real
part, and this table gives `$0D` and `$1D` black too — and `$20` and
`$30` are both the same white. So the DVI path renders **54** distinct
colours. Truncating each channel to four bits merges exactly **one**
more pair, leaving **53**:

| Entries | Full depth | On the Basys 3 |
|---------|------------|----------------|
| `$09` | `#083A00` | `#003300` |
| `$0B` | `#003C00` | `#003300` |

Two dark greens a shade apart become one dark green. Nothing else in the
palette collides, and `sw/demo.s` uses neither entry, so this demo looks
the same on both boards — but a program that used both would lose the
difference, and that is what four bits a channel costs.
`four_bits_a_channel_merges_one_pair_of_the_palette` in
[`tests/nes.rs`](../../tests/nes.rs) holds both counts and names the
pair, so the numbers on this page cannot drift away from the table.

There is no dithering and no rounding here, and there should not be:
four bits is what the board has. Rounding to nearest instead of
truncating would buy half a step in the middle of the range, and would
cost a saturating add per channel to stop `8'hFF` carrying out of a
four-bit field — and a four-bit R-2R ladder built from 1 % resistors has
more error than half a step in its own components.

## The third output: the picture as a JPEG file

`nes_top` puts the picture on a monitor over DVI and `nes_basys3` puts
it on one over VGA. `nes_jpeg` puts it nowhere: it encodes the frame
with [`mjpeg_enc`](../../ip/video/mjpeg_enc) and hands back every byte
of a `.jpg`, from its `SOI` to its `EOI`. Run it once a frame and the
bytes are Motion JPEG.

[`testdata/nes/frame.jpg`](../../testdata/nes/frame.jpg) is one of
those files, written by the hardware in simulation and committed. 8370
bytes, 256 x 240, greyscale, the demo's second frame. **It opens** —
that is the point of keeping the file rather than a hash of it.

Four things stand between the console and the file, and only one of
them is new:

| | what it is |
|---|---|
| the frame buffer | 64 Ki palette indices, the same memory `nes_video` has |
| [`nes_luma`](rtl/nes_luma.v) | `ppu_palette`'s RGB weighted into one sample |
| the address generator | the buffer walked in block order, in `nes_jpeg` |
| [`mjpeg_enc`](../../ip/video/mjpeg_enc) | the transform, the quantiser, the coder and the markers |

### The frame buffer is why this is cheap here

`mjpeg_enc` takes its samples in **block order**: 64 for one block,
row-major inside it, then the next block across. Not raster order —
eight buffered lines of a 640-wide picture is four block RAMs and a
module about line buffering rather than about JPEG, which is the
argument at the top of the encoder's own header.

This design has a frame buffer already, because the console's 5.25 MHz
raster and a monitor's 25 MHz one have nothing to do with each other.
So the encoder costs it no buffering at all: the address generator
counts `{block row, row in block}` for the Y and `{block column, column
in block}` for the X, and that is the whole of it. **256 x 240 is
exactly 32 x 30 blocks**, both dimensions a multiple of eight, so the
encoder's one rule about picture size is met without padding anything.
That is luck, and it is why this example is the one the encoder was
wired to first.

The counters stand still until the encoder takes the sample and then
spend one cycle waiting for the memory, so a sample every two cycles at
best. It does not matter: `jpeg_fdct` takes **648 cycles a block**,
which is 622,080 for this picture's 960 blocks, five times what the
feed could deliver. `in_ready` is low for most of a frame.

### Greyscale, and one palette

The encoder is greyscale and the console's picture is a six-bit palette
index, so `nes_luma` sits between them: the index goes to
`ppu_palette` — the same table the DVI and VGA tops use — and its RGB
is weighted by BT.601's coefficients at eight bits,
`(77 R + 150 G + 29 B) / 256`, as twelve shifted terms and no
multiplier. The weights sum to exactly 256, so white is 255.

**There is no second palette.** A 64-entry luma table would have been
smaller than the arithmetic and it would have been the palette written
twice, which is the thing `mjpeg_enc` refuses to do with quantisation
tables for the same reason. `the_luma_is_the_luma_of_the_palettes_own_colours`
checks all 64 against the independent transcription the VGA tests use.

### One whole frame, and the write that has to be dropped

`arm` asks for a frame. The controller waits for the start of the next
one, lets the console fill the buffer for exactly that frame, and at the
following frame boundary freezes the writes and starts the encoder. So
the file is one frame as the console drew it, with no seam — which
`nes_video` does not promise and does not need to.

What is frozen is the buffer, not the console: it goes on running and
its writes are dropped while the encode is in flight. That is what a
capture slower than its source does, and it is why there is no second
buffer — two would be another 24 `DP16KD`.

One off-by-one is worth the sentence. `frozen` is a register, so it is
still low on the edge that sets it, and that edge is dot 0 of line 0 of
the *next* frame, where `vid_de` is already high. Without the term that
drops that one write, the file is one frame plus the top-left pixel of
the one after it. `the_captured_frame_is_one_whole_frame` catches it:
it reads the buffer out of the simulated memory after `done` and hashes
it, and the hash is `FRAME_HASH` — the same frame that
`the_frame_comes_out_of_the_video_port` holds against the model pixel
by pixel.

### What came out

Measured by `the_frame_comes_out_as_a_jpeg_file`, at a flat
quantisation table of 16 and Annex K's Huffman tables:

| | |
|---|---|
| the file | 8370 bytes, 1.09 bits a pixel |
| what ffmpeg calls it | `mjpeg (Baseline), gray(bt470bg), 256x240` |
| what ffmpeg's decode is worth | **39.8 dB** against the samples that went in |
| the first byte to `done` | 713,640 clocks |
| the release of reset to `done` | 892,913 clocks, two console frames of which are the console drawing |

The quantisation table is flat on purpose: a table whose entries are
all equal cannot be put in the wrong order, which keeps the zig-zag of
T.81 A.3.4 out of this example entirely — it is the encoder's business
and its own corpus checks it against a varied table.

The Huffman tables are read out of
`testdata/ip/mjpeg_enc_corpus.txt` rather than written again here. They
are data: `mjpeg_enc` derives its codes from whatever table it is given
and writes that same table into the file, so this repository holds
Annex K once.

What it costs on an ECP5, and the part it does not fit, are under
[Resource use](#resource-use) with the other two tops.

### What it would take to get the bytes off a part

Nothing in this design is a transport: `out_byte`, `out_valid` and
`out_ready` end at a port. What would have to go behind them, and what
it would have to carry:

8370 bytes is one frame at this quantisation table, and the encode is
713,640 clocks. At 60 MHz that is 11.9 ms, which is less than the 17.0
ms the console spends drawing a frame — so the steady state with `arm`
held high is one file every two frames, about **29 a second**, or
246 KB/s. Full-speed USB carries about 1 MB/s of bulk data in practice,
so it would fit with room to spare, and the Cynthion's ULPI PHY is high
speed anyway.

**That arithmetic assumes a 60 MHz clock this design has not been shown
to reach.** 34 levels of four-input LUT is deep, and
`docs/fpga-trellis.md` puts 19 levels below 60 MHz on an ECP5 — which
that page is careful to call an inference from the level count and a
placement experiment rather than a measurement, because Reticle's delay
model for this family is placeholders and the slack it reports is a
count of levels and not a time. Halve the clock and the encode no
longer fits inside a frame and the rate falls with it.

And a host would see a byte stream, not a camera. There is no USB video
class in `ip/usb/` — it is CDC-ACM, a full-speed device, a ULPI device,
a host, a hub and a proxy — so the near thing is `usb_cdc_acm` and a
program on the other end that cuts the stream at `FF D8` and writes
files. **That near thing now exists and runs on a part**:
`testdata/fpga/cynthion/usb_mjpeg.v` is this encoder behind
`ip/video/pattern_gen` and in front of the CDC endpoint, streaming whole
JPEG files out of `/dev/ttyACM*` for ffmpeg to play. What it does not
have is this console in front of it, for the reason this section is
about — its picture is a function of `x` and `y` and needs no frame
buffer, and the frame buffer is the 39 block RAMs that do not fit. A device a video-conferencing application opens by itself is a
different and much larger piece of work, and so is H.264: baseline AVC
is intra prediction, motion estimation, CAVLC and a deblocking filter,
each of them comparable to this whole encoder, and the motion
estimation alone wants reference frames this part has not got the
memory for. Motion JPEG is the codec that fits.

## The demo

`sw/demo.s` sets the machine up and then does nothing but answer the NMI
once a frame. Each frame it moves four sprites one pixel right, DMAs them
into OAM, advances the colour of the stars, and writes the frame number
as the horizontal scroll — so frame *N* is drawn with the background
scrolled *N* pixels left and the sprites *N* pixels right of where the
tables put them. The background is a night sky with stars and clouds over
a grass line, soil and brick, built row by row from a 30-byte table and
then decorated one tile at a time from a table of addresses.

Two things in it are worth knowing before reading it:

- **it does not wait for the picture unit to warm up.** A program for a
  real console reads `$2002` until vblank twice before it touches
  anything, because a real 2C02 ignores writes for about 30,000 cycles
  after power on. This picture unit is ready the moment reset is
  released, so the wait would buy nothing and would cost a whole frame of
  simulation in every test. It is the one place the program would need a
  change to run on real silicon, and it is written in the source so
  nobody has to find it.
- **the sprites are placed so that sprite zero hits.** Sprite zero sits
  over the soil, where the background is opaque, so the sprite zero flag
  really does go up once a frame. The demo does not use it — the test
  does, on the dot.

`sw/chr.s` is the graphics, and every tile in it is drawn **twice**: once
as eight rows of art in the comment above it, where `.` is the
transparent colour and `1`, `2` and `3` are the other three, and once as
the sixteen bytes of the two bitplanes.

```text
; tile $05 — a cut stone, lit from the left
;   ...33...
;   ..3223..
;   .322223.
;   32222223
;   32222223
;   .322223.
;   ..3223..
;   ...33...
tile_gem:
        .byte $18, $24, $42, $81, $81, $42, $24, $18   ; plane 0
        .byte $18, $3c, $7e, $ff, $ff, $7e, $3c, $18   ; plane 1
```

`the_tiles_are_the_art_drawn_above_them` reads the comment, works out
what the sixteen bytes have to be, and compares — so a typo in either one
is a failing test rather than a wrong pixel nobody notices.

Both files are assembled by `tests/mos6502_asm/mod.rs`, the same opcode
matrix that runs `mos6502`'s own tests, built from the **documented
encoding table** and never from the core's decoder. To change either,
edit the source and regenerate the hex:

```sh
UPDATE_EXPECT=1 cargo test --all-features --test nes hex_is_the_assembled_source
```

## Building

From this directory:

```sh
reticle build --synth reticle.proj
```

resolves the six packages, writes `reticle.lock`, elaborates the design
and synthesises it:

```text
note: built `nes`: 10 module(s) from 18 source(s)
```

Simulation and the FPGA flow from the command line:

```sh
reticle sim tb/nes_tb.v rtl/nes_console.v \
  ../../ip/cpu/mos6502/rtl/mos6502.v \
  ../../ip/audio/apu2a03/rtl/apu2a03.v \
  ../../ip/video/ppu2c02/rtl/ppu_palette.v ../../ip/video/ppu2c02/rtl/ppu2c02.v \
  ../../ip/video/dvi_tx/rtl/tmds_encoder.v ../../ip/video/dvi_tx/rtl/video_timing.v \
  ../../ip/video/dvi_tx/rtl/dvi_tx.v
```

which runs the console for two frames and prints

```text
nes_tb: frame 2: 61440 pixels, hash 7f6f6b48
```

and

```sh
reticle fpga --device ecp5-45f-CABGA381 --top nes_top \
  --constraints board/ecp5_dvi.rcf \
  rtl/nes_top.v rtl/nes_console.v rtl/nes_video.v \
  ../../ip/cpu/mos6502/rtl/mos6502.v \
  ../../ip/audio/apu2a03/rtl/apu2a03.v \
  ../../ip/video/ppu2c02/rtl/ppu_palette.v ../../ip/video/ppu2c02/rtl/ppu2c02.v \
  ../../ip/video/dvi_tx/rtl/tmds_encoder.v ../../ip/video/dvi_tx/rtl/video_timing.v \
  ../../ip/video/dvi_tx/rtl/dvi_tx.v
```

which writes `nes_top.json` and `nes_top.lpf` for `nextpnr-ecp5`. The
Basys 3 target is the same manifest with a different top, device and
board file, so it is a command line rather than a second `device` line:

```sh
reticle fpga --device xc7a35t-cpg236 --top nes_basys3 \
  --constraints board/basys3.rcf \
  rtl/nes_basys3.v rtl/nes_console.v rtl/nes_video.v \
  ../../ip/cpu/mos6502/rtl/mos6502.v \
  ../../ip/audio/apu2a03/rtl/apu2a03.v \
  ../../ip/video/ppu2c02/rtl/ppu_palette.v ../../ip/video/ppu2c02/rtl/ppu2c02.v \
  ../../ip/video/dvi_tx/rtl/video_timing.v ../../ip/video/vga_out/rtl/vga_out.v
```

which writes `nes_basys3.v`, `nes_basys3.xdc` and `nes_basys3.tcl` for
Vivado. Note what is *not* on that command line: `tmds_encoder.v` and
`dvi_tx.v`, because the VGA path needs only `video_timing` out of that
package.

## Testing

From the repository root:

```sh
cargo test --all-features --test nes
```

| Test | What it shows |
|------|---------------|
| `demo_hex_is_the_assembled_source` | `sw/demo.hex` is `sw/demo.s` assembled, with the three vectors pointing at the labels the source names |
| `chr_hex_is_the_assembled_source` | and `sw/chr.hex` is `sw/chr.s` assembled, with sprite tile 0 blank because an unused slot still fetches it |
| `the_tiles_are_the_art_drawn_above_them` | all eleven tiles' bytes are the art in the comment over them |
| `the_project_resolves_and_elaborates` | the manifest builds from exactly six library packages and six user sources |
| `the_console_synthesises_without_errors_or_latches` | no error, no warning and no latch, and both cartridge memories hold their hex files — with every byte the files did not name still `x` |
| **`the_frame_comes_out_of_the_video_port`** | **two frames of the demo, and every one of the 61,440 pixels of the second compared against a frame buffer computed independently from the nametable, the tiles and the palette** |
| `the_screen_doubles_the_console_onto_the_tmds_lanes` | and the other half of the chain: a painted frame buffer read back off the four output pins, TMDS symbols decoded, doubled, centred, black border |
| **`the_frame_comes_out_of_the_vga_pins`** | **both halves at once on the other board: all 307,200 pixels of a 640 x 480 frame decoded off the twelve colour pins and the two syncs, against the same model doubled and truncated to four bits a channel** |
| `the_palette_is_the_one_the_tmds_test_reads_by_hand` | the two transcriptions of the palette in the test file agree |
| `four_bits_a_channel_merges_one_pair_of_the_palette` | 54 colours become 53 on this board, and which pair stops being two |
| `sprite_zero_hits_on_the_dot_the_pixels_meet` | the flag on exactly the dot the two opaque pixels meet, and never with the background off |
| `nine_sprites_on_a_line_set_the_overflow_flag` | eight on one line and nine on the next |
| `the_overflow_flag_misses_and_invents_sprites_as_the_part_does` | the sprite overflow bug both ways, and 64 sprites parked at `$FF` being on no line — which AccuracyCoin found they were |
| `bit_five_of_2000_makes_sprites_sixteen_lines_tall` | a ninth sprite that is on the line only when sprites are tall |
| `a_read_nothing_drives_gives_back_the_last_byte_on_the_pins` | the latch on the picture unit's data pins |
| `the_vblank_flag_a_read_and_the_interrupt_race_on_one_dot` | a read of `$2002` on the dot the flag goes up and on the next, the interrupt a dot behind, and every other frame a dot short |
| `oam_data_reads_ff_while_the_second_oam_is_cleared` | `$2004` in a drawn line |
| `the_write_latch_is_shared_by_2005_and_2006` | one `w` toggle between the two registers, read off the address pins |
| `the_data_port_reads_one_access_behind_and_steps_by_what_2000_says` | the buffered `$2007` read, the palette read that is not buffered, `$3F10` being `$3F00`, and `$2000`'s increment and nametable bits |
| `oam_dma_copies_a_page_and_stops_the_processor` | 513 processor cycles for the demo's write — the count is 514 for a write on the other half of the sound clock, which this test does not exercise — and nothing retired in them |
| `the_luma_is_the_luma_of_the_palettes_own_colours` | all 64 of `nes_luma`'s samples against the palette's own RGB, weighted independently |
| `the_captured_frame_is_one_whole_frame` | what `nes_jpeg` hands the encoder is one frame of the demo and not a torn pair, hashed against the frame the test above checked pixel by pixel |
| **`the_frame_comes_out_as_a_jpeg_file`** | **the picture back as 8370 bytes of `.jpg`, `SOI` to `EOI`, byte for byte against a file ffmpeg decoded** |
| `the_console_maps_onto_the_ecp5_and_exports_for_nextpnr` | the ECP5 flow fits it, every cell a primitive, every memory in block RAM, and the files `nextpnr-ecp5` reads |
| `the_jpeg_build_maps_onto_the_ecp5` | and what the encoding build comes to: 46 block RAMs, which is more than a Cynthion's part is specified to have |
| `the_console_maps_onto_the_artix7_for_the_basys3` | the 7-series flow fits `nes_basys3` on an XC7A35T with no PLL and no DDR anywhere, and writes the netlist, the XDC and the Vivado script |
| `reticle_build_builds_the_project` | `reticle build --synth` on the manifest |
| `reticle_sim_runs_the_testbench` | the same frame hash out of `reticle sim` |
| `reticle_fpga_exports_the_cartridge_with_the_program_in_it` | and `reticle fpga` exports a cartridge that is not blank |
| `dce_keeps_no_reference_to_a_memory_it_removed` | a compiler defect this example found, fixed |
| `lowering_many_small_memories_is_not_quadratic` | and the other one |

**The frame test is the one that matters.** It runs the console for two
whole frames, records `vid_de`, `vid_x`, `vid_y` and `vid_color` — four
pins and nothing else — and compares every pixel of the second frame with
a frame buffer computed in Rust from the nametable the program wrote, the
tiles the cartridge holds and the palette the program sent, by the rules
the 2C02's documentation gives: where a tile comes from, where its
attribute comes from, how two bitplanes become a colour index, which
sprite wins. That model knows nothing about how `ppu2c02` fetches
anything, which is the only reason comparing the two means anything.
[`docs/writing-a-cpu.md`](../../docs/writing-a-cpu.md) section 3 is the
argument, and this is the picture-sized version of
`the_line_comes_out_of_the_serial_wire`.

The Verilog testbench folds the same frame into a hash and prints it, the
Rust test folds its own model into the same hash, and the constant is
checked against the model's side — so the two implementations of the
picture have exactly one number between them and it does not come from
the hardware.

### And off the VGA pins

`the_frame_comes_out_of_the_vga_pins` takes that model the rest of the
way. `tb/nes_vga_tb.v` wires the console to `nes_video` and `vga_out`
exactly as `rtl/nes_basys3.v` does, and the test samples **pins**: the
twelve colour bits and the two sync bits of a VGA socket. It rebuilds
the 640 x 480 frame from the raster's own arithmetic in
[`tests/video/mod.rs`](../../tests/video/mod.rs) — the decoder
`examples/apple2` uses for the same job — doubles and centres the
console's 256 x 240, truncates the reference palette to four bits a
channel, and compares all 307,200 pixels including the black border.

The DVI half could never be one simulation: `dvi_tx` runs at five times
the pixel rate, so a whole frame through it is 2.1 million cycles. VGA
needs no faster clock, and the testbench is arranged so that only the
work that has to happen does:

- the console runs at **one dot per clock**, the fastest it goes, with
  the raster held in reset. It moves on `en` and on nothing else, so the
  frames it draws are the ones the board draws at one dot in nineteen;
- when frame 1 is complete the console's `en` goes low **for good**, on
  a frame boundary — `vid_frame` marks dot 0, where no pixel is being
  written — so the buffer is frozen and there is no tearing to reason
  about;
- only then does the raster go, for **one** frame, which is its frame 0:
  nothing is spent looking for a frame boundary and nothing is spent
  drawing a frame nobody reads.

That is 180,000 clocks of console and 420,000 of raster, and the test
costs about 62 seconds. It is the longest test in the file and runs on
its own thread, so `cargo test --test nes` goes from about 43 seconds to
about 61.

One thing about it is a property of the testbench and not of the board:
at one pixel per clock the frame buffer's read register costs a whole
pixel, so the colour a pin carries is the one the raster asked for *two*
pixels earlier rather than one. On the board the raster takes one pixel
in four and that register settles inside the other three. The test shifts
by two and says so; with the wrong number, 8,720 of the 307,200 pixels
come out wrong, which is the tile edges.

## Resource use

The ECP5 flow in `tests/nes.rs`, for `ecp5-45f-CABGA381`:

| Resource | Used | The 45F has |
|----------|------|-------------|
| `LUT4` | 6562 | 43848 |
| `TRELLIS_FF` | 1356 | 43848 |
| `CCU2C` | 324 | — |
| `DP16KD` | 39 | — |
| `ODDRX1F` | 4 | — |
| `TRELLIS_IO` | 5 | — |
| `DCCA` | 1 | 16 |

Logic depth **35** — a four-input LUT on an ECP5, so not directly
comparable with `examples/mos6502_computer`'s on an iCE40. It was 25
before the console could run a test cartridge, and the ten levels are
the price of two things: the undocumented opcodes, which take the
processor alone from 16 levels to 22, and the shared bus, where whether
the processor is writing now decides who has the bus, which decides the
address, which decides the byte the processor decodes. Nothing here
measures what clock that depth reaches; see *timing* at the end.

### What running a test cartridge cost

The same build before this work was 4946 `LUT4`, 1154 flip-flops and
313 `CCU2C`, depth 25. The difference is **1616 `LUT4` and 202
flip-flops**, and the library blocks measured on their own — the
footprint table in [`docs/ip-library.md`](../../docs/ip-library.md),
which a test regenerates — say where most of it went:

| | `LUT4` on an ECP5, alone | flip-flops | depth |
|---|---|---|---|
| `mos6502`, `DECIMAL_MODE = 0`, before | 1542 | 139 | 16 |
| the same now: `halt`, later interrupt polling, hijacking | 1606 | 142 | 16 |
| with `UNOFFICIAL = 1`, as the console has it | 2058 | 143 | 22 |
| `apu2a03` | 1001 (and 129 `CCU2C`) | 352 | 13 |

So the undocumented opcodes are **452 `LUT4`** and six levels of logic,
and a plain 6502 that asks for neither them nor a DMA unit pays 64
`LUT4` for a `halt` input and for looking at its interrupt lines when
the part does.

**The sound unit's row is not what it costs here, and the reason is
worth a sentence.** Alone it is about 1000 `LUT4` and 350 flip-flops.
In these builds its `audio` output goes nowhere, so the flow removes
everything that only makes sound — the waveform generators, the
envelopes, the sweeps, the mixer — and keeps what a program can
observe: the frame counter, the length counters, the sample channel's
reader and the interrupt flags. The whole console grew by 202
flip-flops, which is less than the sound unit alone has. A top that
brought `audio` to a pin would pay the rest; none does, and so the
figure for this console *with sound* is not on this page.

The remainder of the growth is the picture unit — a second OAM of 256
flip-flops where it had 224 bits of evaluated sprites, and the evaluator
that walks OAMADDR — and the console's own two DMA units, controllers
and open bus.

### And on the Basys 3's XC7A35T

The 7-series flow in `tests/nes.rs`, for `xc7a35t-cpg236`:

| Resource | `nes_basys3` | `nes_top` on the same part | The XC7A35T has |
|----------|--------------|----------------------------|-----------------|
| `LUT6` | 4965 | 4184 | 20800 |
| `CARRY4` | 89 | 137 | — |
| flip-flops | 1284 | 1154 | 41600 |
| `RAMB18E1` | 39 | 39 | 100 |
| `BUFG` | 1 | 1 | 32 |
| logic depth | 31 | 24 | — |

The middle column is a measurement and not a buildable target, and it is
an **older** one — **older now than the console itself**: the left
column is what `tests/nes.rs` reports today, with the sound unit and the
rest in it, and the middle is what `docs/fpga.md` recorded when the swap
was made, for the console as it then was. The two can no longer be read
against each other, and the DVI build on this part has not been measured
again. The saving below is that round's.
`nes_top` cannot be built *for a board* on this part — its four TMDS ports have
nowhere to go, which the next section quotes — so that column is what
the flow reports when it is asked for the netlist and not for pins. It
is here because it is the fair way to say what the swap saves: **398
LUT6, 57 CARRY4 and 72 flip-flops**, and a level of logic depth. That is
three TMDS encoders, their running-disparity registers and three 10:1
serialisers gone, and most of the carry chain goes with the encoders,
which count the ones in a byte. The memory does not move, because the
frame buffer is on the console's side of the swap and the console is
untouched.

For comparison, `examples/apple2` saved 269 LUT6 and 92 flip-flops on
the same change — a similar number for a much smaller design, which is
what you would expect of a block whose cost does not depend on what is
in front of it.

### It does not fit the iCE40 HX8K

`examples/soc` and `examples/mos6502_computer` both fit on an
`ice40-hx8k-ct256`, and this does not. The logic might fit — 6562
four-input LUTs against the HX8K's 7680, though an iCE40 mapping is not
an ECP5 one and that is closer than it was — but **the memory is nowhere near**: 39 `DP16KD` is 638,976
bits, and the HX8K's 32 `SB_RAM40_4K` are 131,072. The frame buffer alone
is three times the whole part.

There is no clever way around that on this design. A line buffer instead
of a frame buffer would cut it to a few kilobits, but a line buffer needs
the console's raster and the screen's raster locked together, and locking
them means running the picture unit at a rate that is not the one its
cycle counts assume. The trade is stated here rather than taken.

The other half of the problem is the clock: `dvi_tx` runs at five times
the pixel rate, 126 MHz for 640 x 480, and the transmitter's own header
says that is at the edge of what an iCE40 does.

### And the encoding build

The ECP5 flow in `tests/nes.rs`, for `ecp5-45f-CABGA381`:

| Resource | `nes_jpeg` | `nes_top` | The 45F has |
|----------|-----------|-----------|-------------|
| `LUT4` | 9307 | 6562 | 43848 |
| `TRELLIS_FF` | 2134 | 1356 | 43848 |
| `CCU2C` | 659 | 324 | — |
| `DP16KD` | 46 | 39 | — |
| logic depth | 34 | 35 | — |

The two columns are not a difference anyone can subtract: `nes_jpeg`
has no transmitter in it, so what the encoder added and what `dvi_tx`
took away are both in the gap. The block RAM is the exception and is
exact — **the encoder's five memories are 7 `DP16KD`**, which is what
`docs/ip-library.md` reports for it on its own:

| Memory | `DP16KD` |
|--------|----------|
| `u_enc.u_ent.tbl` | 3 |
| `u_enc.cfg` | 1 |
| `u_enc.u_fdct.blk` | 1 |
| `u_enc.u_quant.blk` | 1 |
| `u_enc.u_quant.tbl` | 1 |

The logic depth is the console's in both, which says the encoder's
longest path is shorter than the console's.

### It does not fit the Cynthion either

The board this repository is otherwise built against is a Cynthion,
whose part is an `LFE5U-12F`. Lattice's own table — quoted in
`src/fpga/devices/ecp5.dev` — gives it 12k LUTs and **32** sysMEM
blocks. The logic would fit with room. The memory does not: 46 against
32, and the console alone already wants 39, of which the frame buffer
is 24.

That is a statement about the part number and not about silicon.
`src/fpga/device.rs` records that an `LFE5U-12F` and an `LFE5U-25F` are
the same die and that Project Trellis carries **one** database for both
— at commit `015e033` the two directories are the same git tree — so
the fabric that comes out of it is the 25F's whichever part number
asked, and the 25F is specified at 56 blocks. The tools would place
this and raise a `SiteOverrun` *warning* rather than refuse it, and
that warning is a warning precisely because which of the die's sites
the smaller part number covers is not stated anywhere this project can
read. Nothing here has tried it on a part.
`the_jpeg_build_maps_onto_the_ecp5` asserts the 46, so this section
cannot go stale quietly.

## On a board

The flow writes `nes_top.json` (the netlist, in the Yosys JSON format)
and `nes_top.lpf` (the pins) to `target/tmp/nes/`. With the
[prjtrellis](https://github.com/YosysHQ/prjtrellis) tools and an ECP5
board with a DVI or HDMI connector, the remaining steps would be:

```sh
cd target/tmp/nes
nextpnr-ecp5 --45k --package CABGA381 --json nes_top.json --lpf nes_top.lpf --textcfg nes_top.config
ecppack nes_top.config nes_top.bit
openFPGALoader -b <board> nes_top.bit
```

Two things about this board file are choices rather than facts, and both
are in [`board/ecp5_dvi.rcf`](board/ecp5_dvi.rcf):

- **`clk_x5` is an input pin here, and on a real board it would come from
  the device's PLL.** [`ip/video/dvi_tx_pll`](../../ip/video/dvi_tx_pll)
  is `dvi_tx` with exactly that change — a `clock_mhz` attribute on an
  undriven wire, which is how a design asks Reticle's flow for a PLL —
  and `nes_top` would swap `input wire clk_x5` for `input wire clk_ref`
  and `(* clock_mhz = 126 *) wire clk_x5;`. It is a pin here because a
  design whose clock nothing drives cannot be simulated, and this one is
  simulated hard.
- **each TMDS lane is one pin here and one differential pair on a
  connector.** On the ECP5 a pseudo-differential IO standard (LVCMOS33D)
  makes the pair out of one output, which is a line in the constraints
  and not a change to the design.

**None of that has been done.** This machine has no board attached and no
prjtrellis tools installed, and Reticle's own place and route uses a
synthetic fabric that cannot program a real part
([`docs/fpga.md`](../../docs/fpga.md)). What is demonstrated stops at the
files `nextpnr-ecp5` reads.

## On a board: the Basys 3

The Basys 3 is the other target, and it exists because the first one
cannot be built for it. Asking the 7-series flow for `nes_top` ends in
four lines like this one:

```text
error[F0304]: port `tmds_d0` asks for double-data-rate registers, but
`xc7a35t-cpg236` declares neither an IO buffer that registers both edges
nor a `ddr_out` register
```

Everything else about the console mapped and fitted. VGA was the only
missing piece, and `rtl/nes_basys3.v` is what closes it: the same
`nes_console` and `nes_video`, behind [`vga_out`](../../ip/video/vga_out)
instead of `dvi_tx`, with three things only a board needs.

- **No PLL.** The Basys 3 has one oscillator, 100 MHz on W5. A two-bit
  divider makes the 25 MHz pixel rate and a /19 divider makes the
  picture unit's dot rate, and the design has no PLL in it at all —
  `dvi_tx` needed one because it runs at five times the pixel rate, and
  VGA does not. The table under *Clocking* above has the four rates.
- **A power-on reset.** A counter holds `rst_n` low for the first 32768
  clocks, 330 microseconds. An FPGA starts every flip-flop at zero when
  it is configured, so the board needs no reset pin — which is just as
  well, because the Basys 3 wires none to a dedicated pin.
- **Pins.** [`board/basys3.rcf`](board/basys3.rcf) names them,
  transcribed from the comment block in `examples/soc/board/basys3.rcf`,
  which is Digilent's published `Basys-3-Master.xdc`. This design uses
  fifteen of them: the oscillator, twelve colour bits and two syncs. The
  console has no serial port, its sound output is not brought to a pin
  and its controller ports are tied off, so none of the board's other
  connectors is touched.

The 7-series flow writes three files, and
`the_console_maps_onto_the_artix7_for_the_basys3` puts them in
`target/tmp/nes-basys3/`:

```text
nes_basys3.v      the netlist, as structural Verilog of 7-series primitives
nes_basys3.xdc    the pins and the 100 MHz clock
nes_basys3.tcl    a Vivado batch script that reads both and writes a bitstream
```

```sh
cd target/tmp/nes-basys3
vivado -mode batch -source nes_basys3.tcl
```

which ends at `nes_basys3.bit`, for `openFPGALoader -b basys3` or
Digilent's own tool.

**None of that has been done either.** No Vivado has read those files
and no bitstream exists. What the test checks is that every pin
`board/basys3.rcf` names is one the device database records, that every
port of `nes_basys3` has a pin, that every cell of the netlist is a
primitive the part has, that there is no PLL and no double-data-rate
register anywhere in it, and that the script names the part and the
steps. Whether Vivado accepts the result, and whether a monitor locks to
what comes out of the DE-15 socket, are separate claims and this
example makes neither.

## AccuracyCoin

[AccuracyCoin](https://github.com/100thCoin/AccuracyCoin) is one NROM
cartridge holding 147 scored accuracy tests for an NTSC console with an
RP2A03G and an RP2C02G, and five more that only draw something. Each
test ends in a result byte in the console's work RAM, and the menu's
Start button runs them all.

**It is not in this repository and must not be.** It is somebody else's
build output, MIT licensed, and this project commits nobody's build
output. [`tests/nes_accuracy.rs`](../../tests/nes_accuracy.rs) looks for
it in two places and skips, saying why, when it is in neither:

1. `RETICLE_NES_ACCURACYCOIN`, the path of `AccuracyCoin.nes`;
2. `~/.cache/reticle/accuracycoin/<commit>/AccuracyCoin.nes` — the
   per-user cache `reticle fetch` uses for fabric databases, or
   `$XDG_CACHE_HOME/reticle/...` where that is set. `reticle fetch`
   itself does not know this cartridge; put the file there by hand.

The measurements below are of commit `fa5e1346` of that repository
(23 November 2026), whose `AccuracyCoin.nes` has the SHA-256
`76081aeafa8e0df857eb7cace90a826cb562282aabed3b42123d5b8bd9a9d622`.

```sh
RETICLE_NES_ACCURACYCOIN=/path/to/AccuracyCoin.nes \
  cargo test --all-features --test nes_accuracy -- --ignored --nocapture
```

The harness loads the iNES file into the console's two cartridge
memories, waits for the program's menu by watching a progress counter
the program keeps at `$EC`, holds Start on controller 1, and reads each
result byte from page four of RAM as the program moves on to the next
test. The names and addresses are parsed out of the cartridge's own menu
table. A test that never returns is given a frame budget and recorded as
`HANG`, one that takes the program back into its reset routine as
`CRASH`, and either is stepped over with a warm reset and the program's
own skip marks.

### It is slow

The compiled simulator ran this console at **0.24 frames of simulated
time a second** in the one run measured with little else competing for
the machine (81 frames in 338 s), and the smaller console this work
started from at **0.45 to 0.51**. A real console does 60, so the
simulation is some 250 times slower than the machine. Those are single
measurements on a shared machine, printed by the harness and asserted
nowhere. The tests are not short either: the ones that time the picture
unit synchronise to it by waiting for a frame-long drift a dot at a
time, and take a few hundred frames each. A whole run by one press of
Start is hours.

So `RETICLE_NES_ACCURACYCOIN_ONLY` runs one page (`page:14`) or one
test (`NMI Timing`), and `RETICLE_NES_ACCURACYCOIN_HANG` sets the frame
budget of a test.

### The scoreboard, and exactly how much of it was measured

**This table is incomplete, and it says where.** It was to be two
complete columns. What exists is less, because the machine these runs
were made on was restarted and then ran short of memory while the last
sweeps were in flight, and their logs went with it.

- **After**, unmarked: the console as committed, one process per page
  for pages 1 to 11 and one per test after that, each booting the
  cartridge, walking the menu with the controller and pressing A.
  **110 tests have such a result, and 109 of them pass.**
- **After**, marked †: seen earlier the same day on a console that was
  *changed afterwards* — the comparison of a sprite's Y in nine bits,
  the cycle the interrupt vector is chosen in, three changes to the
  sample channel and one to what a status-register conflict leaves on
  the bus all came later — and not measured again. 32 tests, of which
  18 passed then. A † is a reading, not a result: two of the changes
  were made *because of* a failing row that is still shown failing here
  (`PPU Register Open Bus` and the two `NMI Overlap` tests), and
  whether they fixed it is not known.
- **After**, `not measured`: 5 tests whose run never finished at any
  point.
- **Before** is the console as it was when the harness first ran: the
  demo's console plus a 32 KiB program ROM and a controller, which is
  the least that brings the menu up. **Only page 1 was measured: 5 of
  9.** A whole run of that console got as far as test 105 and stopped
  there, when `Implied Dummy Reads` jumped into the program's reset
  routine and the routine cleared the results — which is what the
  harness's `CRASH` handling was written for — and the two reruns made
  after that were both lost before they printed anything. That console
  treated every undocumented opcode as a NOP and read zero from every
  sound register, so pages 3 to 11 and 13 to 14 cannot have passed much;
  but that is an argument and not a measurement, and the column says
  `not measured`.

None of these is one uninterrupted run of all 147, for either column. A
test's result can depend on what ran before it, and a run from a single
press of Start has not been completed.

A bracketed number or letter after `PASS` is the cartridge saying which
of several behaviours of real hardware it saw.

| Page | Test | Before | After |
|------|------|--------|-------|
| **1** | **CPU Behavior** | | |
| | ROM is not writable | **PASS** | **PASS** |
| | RAM Mirroring | **PASS** | **PASS** |
| | PC Wraparound | **PASS** | **PASS** |
| | The Decimal Flag | **PASS** | **PASS** |
| | The B Flag | FAIL 3 | **PASS** |
| | Dummy read cycles | **PASS** | **PASS** |
| | Dummy write cycles | FAIL 1 | **PASS** |
| | Open Bus | FAIL 1 | **PASS** |
| | All NOP instructions | FAIL 1 | **PASS** |
| **2** | **Addressing mode wraparound** | | |
| | Absolute Indexed | not measured | **PASS** |
| | Zero Page Indexed | not measured | **PASS** |
| | Indirect | not measured | **PASS** |
| | Indirect, X | not measured | **PASS** |
| | Indirect, Y | not measured | **PASS** |
| | Relative | not measured | **PASS** |
| **3** | **Unofficial Instructions: SLO** | | |
| | `$03` SLO Indirect,X | not measured | **PASS** |
| | `$07` SLO Zero Page | not measured | **PASS** |
| | `$0F` SLO Absolute | not measured | **PASS** |
| | `$13` SLO Indirect,Y | not measured | **PASS** |
| | `$17` SLO Zero Page,X | not measured | **PASS** |
| | `$1B` SLO Absolute,Y | not measured | **PASS** |
| | `$1F` SLO Absolute,X | not measured | **PASS** |
| **4** | **Unofficial Instructions: RLA** | | |
| | `$23` RLA Indirect,X | not measured | **PASS** |
| | `$27` RLA Zero Page | not measured | **PASS** |
| | `$2F` RLA Absolute | not measured | **PASS** |
| | `$33` RLA Indirect,Y | not measured | **PASS** |
| | `$37` RLA Zero Page,X | not measured | **PASS** |
| | `$3B` RLA Absolute,Y | not measured | **PASS** |
| | `$3F` RLA Absolute,X | not measured | **PASS** |
| **5** | **Unofficial Instructions: SRE** | | |
| | `$43` SRE Indirect,X | not measured | **PASS** |
| | `$47` SRE Zero Page | not measured | **PASS** |
| | `$4F` SRE Absolute | not measured | **PASS** |
| | `$53` SRE Indirect,Y | not measured | **PASS** |
| | `$57` SRE Zero Page,X | not measured | **PASS** |
| | `$5B` SRE Absolute,Y | not measured | **PASS** |
| | `$5F` SRE Absolute,X | not measured | **PASS** |
| **6** | **Unofficial Instructions: RRA** | | |
| | `$63` RRA Indirect,X | not measured | **PASS** |
| | `$67` RRA Zero Page | not measured | **PASS** |
| | `$6F` RRA Absolute | not measured | **PASS** |
| | `$73` RRA Indirect,Y | not measured | **PASS** |
| | `$77` RRA Zero Page,X | not measured | **PASS** |
| | `$7B` RRA Absolute,Y | not measured | **PASS** |
| | `$7F` RRA Absolute,X | not measured | **PASS** |
| **7** | **Unofficial Instructions: *AX** | | |
| | `$83` SAX Indirect,X | not measured | **PASS** |
| | `$87` SAX Zero Page | not measured | **PASS** |
| | `$8F` SAX Absolute | not measured | **PASS** |
| | `$97` SAX Zero Page,Y | not measured | **PASS** |
| | `$A3` LAX Indirect,X | not measured | **PASS** |
| | `$A7` LAX Zero Page | not measured | **PASS** |
| | `$AF` LAX Absolute | not measured | **PASS** |
| | `$B3` LAX Indirect,Y | not measured | **PASS** |
| | `$B7` LAX Zero Page,Y | not measured | **PASS** |
| | `$BF` LAX Absolute,Y | not measured | **PASS** |
| **8** | **Unofficial Instructions: DCP** | | |
| | `$C3` DCP Indirect,X | not measured | **PASS** |
| | `$C7` DCP Zero Page | not measured | **PASS** |
| | `$CF` DCP Absolute | not measured | **PASS** |
| | `$D3` DCP Indirect,Y | not measured | **PASS** |
| | `$D7` DCP Zero Page,X | not measured | **PASS** |
| | `$DB` DCP Absolute,Y | not measured | **PASS** |
| | `$DF` DCP Absolute,X | not measured | **PASS** |
| **9** | **Unofficial Instructions: ISC** | | |
| | `$E3` ISC Indirect,X | not measured | **PASS** |
| | `$E7` ISC Zero Page | not measured | **PASS** |
| | `$EF` ISC Absolute | not measured | **PASS** |
| | `$F3` ISC Indirect,Y | not measured | **PASS** |
| | `$F7` ISC Zero Page,X | not measured | **PASS** |
| | `$FB` ISC Absolute,Y | not measured | **PASS** |
| | `$FF` ISC Absolute,X | not measured | **PASS** |
| **10** | **Unofficial Instructions: SH*** | | |
| | `$93` SHA Indirect,Y | not measured | **PASS (1)** |
| | `$9F` SHA Absolute,Y | not measured | **PASS (1)** |
| | `$9B` SHS Absolute,Y | not measured | **PASS (1)** |
| | `$9C` SHY Absolute,X | not measured | **PASS** |
| | `$9E` SHX Absolute,Y | not measured | **PASS** |
| | `$BB` LAE Absolute,Y | not measured | **PASS** |
| **11** | **Unofficial Immediates** | | |
| | `$0B` ANC Immediate | not measured | **PASS** |
| | `$2B` ANC Immediate | not measured | **PASS** |
| | `$4B` ASR Immediate | not measured | **PASS** |
| | `$6B` ARR Immediate | not measured | **PASS** |
| | `$8B` ANE Immediate | not measured | **PASS** |
| | `$AB` LXA Immediate | not measured | **PASS** |
| | `$CB` AXS Immediate | not measured | **PASS** |
| | `$EB` SBC Immediate | not measured | **PASS** |
| **12** | **CPU Interrupts** | | |
| | Interrupt flag latency | not measured | **PASS** |
| | NMI Overlap BRK | not measured | FAIL 2 † |
| | NMI Overlap IRQ | not measured | FAIL 1 † |
| **13** | **APU Registers and DMA tests** | | |
| | DMA + Open Bus | not measured | **PASS** |
| | DMA + $2002 Read | not measured | **PASS (1)** |
| | DMA + $2007 Read | not measured | **PASS** |
| | DMA + $2007 Write | not measured | **PASS** |
| | DMA + $4015 Read | not measured | **PASS** |
| | DMA + $4016 Read | not measured | **PASS (1)** |
| | DMC DMA Bus Conflicts | not measured | **PASS** |
| | DMC DMA + OAM DMA | not measured | **PASS** |
| | Explicit DMA Abort | not measured | **PASS** |
| | Implicit DMA Abort | not measured | **PASS (2)** † |
| **14** | **APU Tests** | | |
| | Length Counter | not measured | **PASS** |
| | Length Table | not measured | **PASS** |
| | Frame Counter IRQ | not measured | **PASS** † |
| | Frame Counter 4-step | not measured | **PASS** |
| | Frame Counter 5-step | not measured | **PASS** |
| | Delta Modulation Channel | not measured | **PASS** |
| | APU Register Activation | not measured | not measured |
| | Controller Strobing | not measured | **PASS** |
| | Controller Clocking | not measured | **PASS (1)** |
| **15** | **CPU Behavior 2** | | |
| | Instruction Timing | not measured | **PASS** † |
| | Implied Dummy Reads | not measured | **PASS** † |
| | Branch Dummy Reads | not measured | **PASS** |
| | JSR Edge Cases | not measured | **PASS** |
| | Internal Data Bus | not measured | FAIL 2 |
| | DMA Landing on Write | not measured | **PASS (1)** |
| | DMC Reload Timing | not measured | **PASS** |
| | DMC Playback Rate | not measured | **PASS** |
| **17** | **PPU Behavior** | | |
| | CHR ROM is not writable | not measured | **PASS** |
| | PPU Register Mirroring | not measured | **PASS** |
| | PPU Register Open Bus | not measured | FAIL 4 † |
| | PPU Read Buffer | not measured | **PASS (G)** |
| | Palette RAM Quirks | not measured | **PASS** † |
| **18** | **PPU VBlank Timing** | | |
| | VBlank beginning | not measured | **PASS** † |
| | VBlank end | not measured | **PASS** † |
| | NMI Control | not measured | **PASS** † |
| | NMI Timing | not measured | not measured |
| | NMI Suppression | not measured | not measured |
| | NMI at VBlank end | not measured | not measured |
| | NMI disabled at VBlank | not measured | **PASS** † |
| **19** | **Sprite Evaluation** | | |
| | Sprite overflow behavior | not measured | **PASS** |
| | Sprite 0 Hit behavior | not measured | **PASS** † |
| | $2002 flag timing | not measured | FAIL 1 † |
| | Suddenly Resize Sprite | not measured | **PASS** † |
| | Misaligned OAM DMA | not measured | **PASS** † |
| | Arbitrary Sprite zero | not measured | **PASS** † |
| | Misaligned OAM behavior | not measured | FAIL 1 † |
| | OAM Corruption | not measured | FAIL 2 † |
| **20** | **PPU Misc.** | | |
| | t Register Quirks | not measured | **PASS** |
| | Address $2004 behavior | not measured | **PASS (G)** † |
| | INC $4014 | not measured | **PASS** † |
| | Rendering Flag Behavior | not measured | **PASS** † |
| | $2007 read w/ rendering | not measured | **PASS** † |
| | $2004 Stress Test | not measured | FAIL 2 † |
| | $2007 Stress Test | not measured | not measured |
| **21** | **Advanced Background Evaluation** | | |
| | Attributes As Tiles | not measured | **PASS** |
| | Stale BG Shift Registers | not measured | FAIL 4 † |
| | BG Serial In | not measured | FAIL 2 † |
| | ALE + Read | not measured | FAIL 2 † |
| | Hybrid Addresses | not measured | FAIL 2 † |
| **22** | **Advanced Sprite Evaluation** | | |
| | Sprites On Scanline 0 | not measured | **PASS (2)** † |
| | Stale Sprite Shift Regs | not measured | FAIL 3 † |
| | Frozen OAM2 Increment | not measured | FAIL 2 † |
| | Misaligned OAM2 Address | not measured | FAIL 3 † |

### What each failure needs

Measured on the console as committed:

- **Internal Data Bus, code 2.** The 2A03 has two data buses. Bit 5 of a
  `$4015` read comes from the *internal* one, and a sample fetch that
  collides with `$4015` changes only the *external* one. The console
  has one register, `db`, for both; it needs a second. This row passed
  earlier in the day and fails because of the change that made
  `DMC DMA Bus Conflicts` pass — the cartridge caught the regression,
  and it is recorded here rather than fixed, because fixing it would
  have meant measuring everything again.

Seen failing earlier (†), and what the cartridge's own description says
each is about:

- **PPU Register Open Bus, code 4, then 5.** Code 4 was the sprite
  overflow flag standing when it should not, which the nine-bit Y
  comparison was written to fix. Code 5, which will follow it, needs the
  latch on the picture unit's data pins to fade within a second; here it
  holds for ever.
- **NMI Overlap BRK, NMI Overlap IRQ.** The exact cycle up to which an
  NMI still takes over a BRK or an IRQ, measured a dot at a time across
  32 offsets. The vector is now chosen a cycle later than when these
  were seen failing.
- **`$2002` flag timing.** The part reads its two sprite flags about two
  dots later in the cycle than its vblank flag. Here all three are read
  on the same dot.
- **Misaligned OAM behavior, `$2004` Stress Test, Misaligned OAM2
  Address, Frozen OAM2 Increment.** The evaluator when OAMADDR starts
  between sprites, the exact byte `$2004` returns on each dot of
  evaluation, and the second OAM's own address counter, which this
  picture unit does not have as a counter at all.
- **OAM Corruption.** Switching rendering off in mid-evaluation copies
  one row of OAM over another on the part. Not modelled.
- **Stale BG Shift Registers, BG Serial In, Stale Sprite Shift Regs.**
  What the shift registers and sprite counters hold, and whether they
  move, while rendering is off inside a frame. Here they stop when
  rendering stops and the line's fetches simply do not happen.
- **ALE + Read, Hybrid Addresses.** A `$2007` read or a `$2006` write
  landing inside a background fetch changes the address of that fetch.
  Here the raster's address and the processor's never mix.

Not measured at all: `$2007 Stress Test` (the read buffer loaded from
the raster's own fetch, which is not built, so it is expected to fail),
`APU Register Activation`, `NMI Timing`, `NMI Suppression` and
`NMI at VBlank end`.

### What a passing test stands behind, and what is only quoted

**Checked** — an unmarked `PASS` above would fail without it:

- every undocumented opcode the cartridge tests, in every addressing
  mode, including the four unstable stores and what a DMA in the cycle
  before the write does to them;
- open bus on the processor's side, the dummy reads and writes of the
  indexed and read-modify-write instructions, and the B flag through an
  IRQ the sound unit raises;
- when the processor looks at its interrupt lines: after `CLI`, `SEI`,
  `PLP` and `RTI`, and at the three polls of a branch;
- sample DMA to the cycle: three cycles for a start and four for a
  refill, the repeated read of `$2002`, `$2007`, `$4015` and `$4016`,
  its overlap with sprite DMA, the bus conflict with the 2A03's own
  registers, and the one-cycle fetch that is started and abandoned;
- the length counters and their table, the frame counter's clocks in
  both modes to the cycle, the sample channel's registers, rates and
  reload, and the controllers' strobe and clock;
- the picture unit's read buffer and register mirrors, the shared write
  latch through `$2000`, sprite overflow with nine sprites and without,
  and that pattern ROM is not writable.

**Read, not checked** — a † `PASS`, so true of an earlier console:
the frame counter's interrupt flag to the cycle, the vblank flag's dot
at both ends, sprite zero hit's fourteen conditions, 8 x 16 sprites
through a resize in mid-line, sprite DMA from a non-zero OAMADDR and
`INC $4014`, `$2004`'s behaviour while the picture is drawn, and the
palette's mirrors and greyscale.

**Only quoted** from the NESdev wiki, and measured by nothing:

- every sound the sound unit makes: the duty sequences, the triangle,
  the noise register, the envelopes, the sweeps and the mixer. The
  cartridge tests the sound unit as a timer and never as a sound;
- which tile and which row an 8 x 16 sprite's lower half is fetched
  from;
- the sprite overflow *bug*. The cartridge checks only that nine sprites
  set the flag and eight do not; the diagonal walk is held by this
  repository's own
  `the_overflow_flag_misses_and_invents_sprites_as_the_part_does`,
  against the wiki's description;
- the odd frame being a dot short, which
  `the_vblank_flag_a_read_and_the_interrupt_race_on_one_dot` holds
  against the same description;
- `ANE` and `LXA` beyond operands that hide their constant, which is
  `$EE` here.

### What the cartridge found that nothing else had

- **sixty-four sprites parked at Y = `$FF` were on lines 0 to 6.** The
  evaluator compared eight bits, and 0 − 255 is 1. Nothing was drawn —
  the tile was blank — but the sprite overflow flag went up on every
  frame, and it was a failing *open bus* test, finding a bit set in
  `$2002` that should not have been, that showed it. The demo never
  looks at that flag.
- **the frame counter restarted a cycle late.** The unit test written
  for the sound unit from the wiki's numbers failed first, and the
  cartridge's two frame counter tests then passed on the corrected
  numbers.
- **one fix broke another test, and the cartridge said so**: the
  `Internal Data Bus` row above.

## What is not modelled

The picture unit's own list is at the top of
[`ip/video/ppu2c02/rtl/ppu2c02.v`](../../ip/video/ppu2c02/rtl/ppu2c02.v);
the short version, and what the console adds to it:

- **nothing listens to the sound.** [`apu2a03`](../../ip/audio/apu2a03)
  is in the console and its `audio` output ends at `nes_console`'s port:
  no top connects it to a pin, a DAC or a file. What is tested about it
  is everything a *program* can observe — the frame counter's interrupt
  to the cycle, the length counters, the sample channel's fetches — and
  nothing a listener could. The waveforms are built from the same
  documentation and no test has heard one. Its mixer is linear, which
  the part's is not.
- **no controller on a board.** The two controller ports exist and the
  test cartridge is driven through one, but every top ties them to zero.
- **no mapper.** NROM only: 16 or 32 KiB of program ROM, 8 KiB of
  pattern ROM, fixed mirroring, no bank switching and no cartridge RAM.
  Most cartridges are not NROM.
- **one alignment, and no randomness at power on.** The processor's
  access always completes on the last of its three dots, the sound clock
  always starts on a get cycle, and memory starts as the simulator or
  the FPGA leaves it. A real console differs from one switch-on to the
  next in all three.
- **the picture unit's deepest corners.** What a `$2007` or `$2006`
  access does to a fetch already in flight, the stale contents of the
  shift registers and of the second OAM when rendering is switched off
  and on inside a line, OAM's decay and corruption, and the half-dot by
  which `$2002` reads its sprite flags later than its vblank flag: none
  of these is modelled, and the failing rows of the scoreboard below are
  mostly these.
- **the sample channel's second glitch**, the double fetch of a
  one-byte sample on chips made after 1990; and **the twelve opcodes
  that jam the processor**, which are NOPs here.
- **no colour emphasis**, no warm-up period after power on, and the
  latch on the picture unit's data pins does not fade.
- **no composite video.** The output is a palette index per pixel, turned
  into RGB by a table written for this repository. A 2C02 has no colours
  in it; what a screen showed depended on the screen.

## What this proves, and what it does not

Proved here, by `cargo test`:

- the manifest resolves `mos6502`, `ppu2c02`, `apu2a03`, `dvi_tx` and `vga_out` from
  `ip/` and builds, through `ip::resolve` and `ip::elaborate` and through
  `reticle build`, with four files of user HDL and with `video_timing`
  pulled in once for both video paths;
- synthesis accepts it with no error, warning or latch, and loads both
  cartridge memories from the hex files, leaving every byte the files did
  not name `x`;
- **the console, simulated for two frames, puts on its video port exactly
  the 61,440 pixels that the nametable, the pattern table, the palette
  and the scroll say it should** — background, attributes, fine and
  coarse scroll across two nametables, four sprites with horizontal and
  vertical flip, palette selection and behind-the-background priority,
  every pixel compared, with the model computed from the documentation
  and not from the hardware;
- the sprite zero flag goes up on the dot the two opaque pixels meet, and
  not before;
- the `$2005`/`$2006` write latch is one bit shared by both registers and
  a read of `$2002` puts it back, observed on the address pins;
- sprite DMA moves a page into OAM in 513 processor cycles with the
  processor stopped for all of them;
- the frame buffer, the doubling, the palette and the transmitter carry a
  painted picture out to the four TMDS pins, decoded back from ten-bit
  symbols with the inverse of what DVI 1.0 specifies;
- **and the whole chain end to end on the other board**: the same frame
  of the demo, through the frame buffer, the doubling and `vga_out`,
  with all 307,200 pixels of the 640 x 480 raster read back off the
  twelve colour pins and compared against the model doubled, centred and
  truncated to four bits a channel — and the two sync pins checked at
  four places on each of the 525 lines;
- what four bits a channel costs the palette, counted rather than warned
  about: 54 distinct colours become 53, and the pair that merges is
  named;
- **and the picture comes back out as a file**: `nes_jpeg` freezes one
  whole frame in the buffer, walks it in block order through `nes_luma`
  into `mjpeg_enc`, and gives back 8370 bytes that are
  `testdata/nes/frame.jpg` byte for byte — a file ffmpeg decodes as
  baseline greyscale JPEG, 256 x 240, at 39.8 dB against the samples
  that went in;
- the ECP5 flow maps every cell to a device primitive, puts every memory
  into block RAM with the cartridge's contents in it, and exports the
  JSON and LPF `nextpnr-ecp5` reads, with no problem left for
  `check_nextpnr_json` to find;
- the 7-series flow does the same for `nes_basys3` on an XC7A35T — every
  cell a primitive, every memory still in block RAM, no PLL and no
  double-data-rate register anywhere — and writes the netlist, the XDC
  and the Vivado script;
- `reticle build`, `reticle sim` and `reticle fpga` do the same from the
  command line, and the testbench's own hash of the frame agrees with the
  model's.

Not proved:

- **that it runs on a board.** No board, no prjtrellis tools and no
  Vivado here, and where the ECP5 and 7-series primitive descriptions
  come from is stated, with its confidence, in
  `src/fpga/devices/ecp5.dev` and `src/fpga/devices/xc7.dev`, not checked
  against a part. Nothing here has been on a screen.
- **that a monitor locks to the VGA signal.** The timings and the sync
  polarities are VESA's and the pinout is Digilent's published board
  file, both read off pins in simulation — but the only thing that
  settles a video output is a monitor, and none has been connected.
- **timing.** Nothing checks that the design closes at 126 MHz on the
  real part, and 126 MHz through a TMDS serialiser is the most demanding
  thing in this repository. It is entirely possible that it does not. The
  Basys 3 build asks for less — 100 MHz, and no serialiser at all — but
  through logic 31 levels deep where it was 23. The console's logic is
  only *enabled* one clock in nineteen or twenty-four, so its long paths
  could be given several clocks; no constraint here says so, and that is
  the whole of the story below.

  Reticle's own timing-driven place and route — `--timing-driven
  --bitstream` for `xc7a35t-cpg236`, speed grade 1 (the part's), under
  the Vivado-2026.1-fitted delay model (`--delay-model vivado`) at the
  default `--place-effort 10` — puts the **worst register-to-register
  path at 24.06 ns, a Fmax of 41.6 MHz**, ending at the processor's zero
  flag (`u_cpu.p_z`) through its subtractors from the processor's state
  register. That is a *processor* path, and the processor advances only
  on `go` — one bus cycle in three dots, so one clock in fifty-seven, or
  570 ns — so it has about **24x the time it takes**. Every path the
  model puts past the 10 ns period is like it: a processor, sound-unit or
  picture-unit path, each enabled one clock in fifty-seven (the processor
  and sound unit) or nineteen (the picture unit and the console's
  memories). The only logic that runs *every* clock — the two clock
  dividers and `vga_out`'s pixel counters — meets the 10 ns period with
  room, which is why none of it is in that list. So the design is
  comfortable, by a wide margin, at the rate the board clocks it; what it
  does not do is close a *single-cycle* 100 MHz analysis, because nothing
  tells the timer that the deep logic is multicycle, and Reticle's own
  report says so in the same breath (24.06 ns "of 10.00"). This is
  measured by Reticle's fitted model, not on a part and not by Vivado's
  own timer; no silicon has confirmed it. Shortening the 24 ns path would
  change neither the margin that matters (still twenty-odd times over)
  nor the single-cycle verdict (the logic cannot be made to fit 10 ns),
  so it was measured and left alone.
- **that a commercial game would run.** None has been tried and none is
  here to try. Most would not start: there is no mapper, and most
  cartridges need one. This console runs the program in `sw/` and, in
  simulation, one test cartridge.
- **the whole picture through the whole chain in one simulation, on the
  DVI path.** `the_frame_comes_out_of_the_vga_pins` does exactly that for
  the VGA path, because VGA needs no clock at five times the pixel rate;
  through `dvi_tx` the same frame is 2.1 million cycles of a design this
  size, which is minutes of simulation for a link the frame test and the
  TMDS test already cover from either end.
- **that the bytes get anywhere.** `nes_jpeg` ends at a port. There is
  no transport behind it, nothing in `ip/usb/` that a host would open as
  a camera, and the rate arithmetic in the JPEG section above assumes a
  60 MHz clock that nothing has shown this design reaches.
- **anything about how it sounds.** See above: the sound unit is tested
  as a timer and an interrupt source and a taker of bus cycles, and not
  as a source of sound.
- **AccuracyCoin, in the gate.** The cartridge is not in the repository
  and a run is hours of simulation, so `cargo test` does not run it. The
  scoreboard above is a measurement made once, incompletely, by the
  ignored test, and the gate holds only the small tests written from
  what it taught.

Building this found **two defects in Reticle**, both in the FPGA flow and
both fixed, with a regression test each at the bottom of `tests/nes.rs`:
dead code elimination panicked when a dead expression still named a
memory that had just been removed, and `unique_name` looked up every
candidate with a scan of the whole module, so a memory lowered into
hundreds of cells cost a scan per cell per cell — six minutes for this
picture unit, twenty seconds after.
