# A Super Nintendo compatible console

The console planned in [`docs/snes.md`](../../docs/snes.md), put
together and board-neutral: the processor chip
[`cpu5a22`](../../ip/cpu/cpu5a22) (with [`w65c816`](../../ip/cpu/w65c816)),
the picture unit [`ppu5c77`](../../ip/video/ppu5c77), the sound module
[`snes_apu`](../../ip/audio/snes_apu) (with
[`spc700`](../../ip/cpu/spc700)), 128 KiB of work RAM, a LoROM
cartridge in block RAM, two controllers, and a serial port on a spare
register for a test program to speak through.

**There is no game here and there will not be**, and nothing in this
directory came from one. The programs are written for this example.
**Nothing here has run on a part.**

**It is not a finished console**, because its pieces are not: the
picture unit draws modes 0 and 1 with sprites, windows and colour math
and nothing else yet; the sound module has no DSP and its samples are
silence; the processor chip has no HDMA. Each package's README says
what it does and what was checked. This page is about what putting
them together adds.

## What is here

```text
examples/snes/
  reticle.proj          the project: four packages by name, the XC7A100T
  rtl/snes_console.v    the top: the three chips, the two enables, reset, the outputs
  rtl/snes_main.v       the processor's side: decoder, work RAM, ROM, controllers
  sw/hello.hex          a test program, as the ROM loads it with $readmemh
  sw/ipl.s              the sound processor's loader (see ip/audio/snes_apu)
  tb/snes_far_side.v    snes_main with a raster and two register files instead of the chips
  tb/snes_tb.v          a clock, a reset and a receiver that prints the line
```

There is no 65C816 assembler in this repository, so the main
processor's programs have no source files: each is built, opcode bytes
with labels and its mnemonics beside them, by a function in
[`tests/snes.rs`](../../tests/snes.rs).

## What a board gives it and gets from it

```text
clk, rst_n
hold                in    high: everything is held in reset
mclk_en             out   high on the clocks that are master clocks
joy1[11:0], joy2[11:0]    in    one wire a button, 1 = pressed:
                                {B, Y, Select, Start, Up, Down, Left, Right, A, X, L, R}
vid_valid           out   one clock for each pixel, with
vid_x[8:0], vid_y[8:0]          its place: 0-255, and 0-223 (0-238 with overscan)
vid_rgb[14:0]                   its colour: {blue, green, red}, five bits each
vid_hblank, vid_vblank    out   the machine's own blanking flags
vid_hsync, vid_vsync      out   see below
vid_frame           out   one clock at dot 0 of line 0
audio_valid         out   one clock at 32 kHz, with
audio_l[15:0], audio_r[15:0]    signed samples (silence: no DSP yet)
uart_tx             out   the TEST register, 8N1
```

- **Take `vid_x`, `vid_y` and `vid_rgb` together at `vid_valid`.** A
  pixel comes out fifteen clocks after the start of its dot today and
  will come twenty after in the picture unit's next version, which is
  into the next dot. Nothing is scaled, doubled or turned: 256 pixels a
  line, one every sixteen clocks, 224 lines, 60.0988 frames a second at
  the nominal clock. A monitor will not take that as it comes; a board
  puts a frame buffer or line buffers behind it.
- **`vid_hsync` and `vid_vsync` are this console's choice and not the
  part's.** No public document puts the part's sync in dots. `vid_hsync`
  is high for dots 290 to 314 of every line; `vid_vsync` for three
  lines a few lines into the vertical blank. They follow the raster,
  so they lead the pixels by the picture unit's delay.
- **`hold`** is for a board that is still filling the cartridge's
  memory: while it is high the processor, the picture unit and the
  sound module are all in reset, and they start a clock after it falls.
  The memories are not cleared.

### The clock

`clk` is **four times the master clock: 85.909 MHz** for an NTSC
machine, and the console divides it by `MCLK_DIV` (4) itself.

- From a 50 MHz crystal that is exact in one MMCM: × 23.625, ÷ 13.75.
- **The console does not need that exact number.** Everything in it
  counts master clocks. A different clock makes it that much faster or
  slower, and three parameters follow the clock: `ACLK_INC` = 2²⁴ ×
  2.048 MHz ÷ clock keeps the sound's pitch, `CLK_DIV` the serial rate,
  `MCLK_DIV` may be raised to 5, 6 or 7.
- What it does need: **at least four clocks to a master clock**, and a
  period the logic meets. The packages' own estimates behind four-pin
  harnesses are 10.85 ns (`cpu5a22`), 9.67 ns (`ppu5c77`) and 10.52 ns
  (`snes_apu`, with the multicycle exception its README gives, which a
  board top must carry over) against 11.64 ns. **The console as a whole
  has not been placed and routed**, and its longest path is not in any
  of those three: it is from the processor's address through the
  picture unit's read multiplexer and back to the processor chip's data
  register, 24 lookup tables deep as mapped.
- 83.333 MHz, half of a 166.67 MHz clock a board may already make for
  its SDRAM, is a console 3 % slow with `ACLK_INC` = 412317.

## The map

| Address | What |
|---------|------|
| `$00–$3F`, `$80–$BF` : `$0000–$1FFF` | work RAM, the first 8 KiB |
| … `$2100–$213F` | the picture unit |
| … `$2140–$217F` | the sound module's four ports |
| … `$2180–$2183` | work RAM through its serial port |
| … `$3000`, `$3001` | **TEST**: serial data (write), and status, bit 0 = a byte would be taken |
| … `$4016–$437F` | the processor chip's own registers |
| … `$8000–$FFFF`, and `$40–$7D`, `$C0–$FF` | ROM, LoROM |
| `$7E–$7F` | work RAM, all of it |

`$3000` and `$3001` are not part of a Super Nintendo. They sit where
the machine leaves room for the expansion port, and `UART = 0` removes
them. An address nothing answers reads as the last byte on the bus.

## Running it

From this directory:

```sh
reticle build
reticle sim tb/snes_tb.v tb/snes_far_side.v rtl/snes_main.v \
  ../../ip/cpu/cpu5a22/rtl/cpu5a22.v ../../ip/cpu/w65c816/rtl/w65c816.v \
  ../../ip/bus/uart/rtl/uart_tx.v ../../ip/bus/uart/rtl/uart_rx.v \
  ../../ip/bus/uart/rtl/uart.v --top snes_tb
```

which prints `Hello from the 5A22`. That testbench is the processor's
side alone, one master clock a clock; the whole console is run by the
tests.

## What is tested, and what that proves

[`tests/snes.rs`](../../tests/snes.rs), all in simulation.

**The whole console** — `snes_console` as a board would build it, four
clocks to the master clock:

| Test | What it holds | What it would not catch |
|------|---------------|-------------------------|
| `the_main_processor_uploads_a_sound_program_and_talks_to_it` | a 65C816 program on the real `cpu5a22` performs the documented upload handshake against the real `snes_apu` and its loader: 19 bytes land in the sound RAM, the program starts, reports the stack pointer the loader left and a byte of itself, and answers a byte sent to it. 253 489 clocks; and the 32 kHz strobe's count over them | a misreading of the handshake shared by `docs/snes.md` §3.7, which both sides were written from; blocks over 255 bytes; a second block; the original boot ROM |
| `a_mode_1_picture_set_up_by_a_program_hashes_as_the_model_says` | a program sets mode 1 by register writes and loads tiles, a tile map, the palette and two sprites by DMA; six lines of the picture, each pixel taken with its own coordinates at `vid_valid`, hash as `tools/ppu5c77_model.py` says for the same writes; `vid_hsync` once every 1364 master clocks | anything the model has wrong too; a write made while a line is drawn (everything is written under forced blank); the other 218 lines; `vid_vsync` and `vid_frame`, which a run this short does not reach |
| `the_picture_script_and_trace_are_what_the_model_says` | the committed script is the program's writes and the committed trace is the model's, today | — |
| `the_whole_console_tests_catch_each_deliberate_fault` (`#[ignore]`: four minutes) | five faults — every sound port wired as port 0, the ports never written, a long dot made short, a DMA pattern broken, a transfer's last byte dropped — each failing one of the two tests above. *Run*, 3 December 2026: all five caught | a fault not on the list |
| `the_console_maps_onto_the_xc7a100t` | the Artix-7 flow leaves nothing generic and the memories are block RAM | timing |

**This was the first time `cpu5a22` met the other two packages.** Each
had only been driven by a test playing the processor. Nothing had to
change in any of the three: the handshake completed and the six lines
matched on the first run. That says the three were built to the same
contract. It does not say the contract is the machine's.

Those two tests take a quarter and a half of a minute each in a debug
build; the simulator runs the whole console at about ten thousand
clocks a second, and the loader alone clears its page zero for two
hundred thousand.

**The processor's side alone** (`tb/snes_far_side.v`, one master clock
a clock): every bus cycle's length, multiply and divide, the NMI, the
timer, the controllers, DMA, and thirty-seven deliberate faults.
[`ip/cpu/cpu5a22/README.md`](../../ip/cpu/cpu5a22/README.md) has that
table and what it leaves open.

**Not tested at all**: a whole frame from the console (the picture
unit's own ignored test hashes whole frames; this one does not);
`hold`; the controllers through the real console; PAL; any program
that was not written here.

## Footprint

Measured by `the_console_maps_onto_the_xc7a100t` — the Artix-7 flow on
`snes_console`, memories mapped as `reticle fpga` maps them (*run*,
3 December 2026):

| Target | Cells | LUT depth |
|--------|-------|-----------|
| XC7A100T-FGG484 | **8633 LUT6**, 318 CARRY4, 1718 flip-flops, 2 DSP48E1, 101 distributed RAMs, **72 RAMB36E1 and 3 RAMB18E1** | 24 |

The block RAM: work RAM 32 RAMB36E1, VRAM 16, sound RAM 16, the 32 KiB
test ROM 8, and OAM, CGRAM and the sprite line buffer one RAMB18E1
each. The part has 63 400 LUT6 and 135 RAMB36E1: 14 % of its logic and
54 % of its block RAM, before a frame buffer and with the picture unit
and the sound module both unfinished.
