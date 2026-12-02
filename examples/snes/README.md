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
silence. Each package's README says
what it does and what was checked. This page is about what putting
them together adds.

## What is here

```text
examples/snes/
  reticle.proj          the project: four packages by name, the XC7A100T
  rtl/snes_console.v    the top: the three chips, the two enables, reset, the outputs
  rtl/snes_main.v       the processor's side: decoder, work RAM, the cartridge, controllers
  rtl/snes_rom_sdram.v  the ROM port on one client port of ip/memory/sdram_burst
  sw/hello.hex          a test program, as the ROM loads it with $readmemh
  sw/ipl.s              the sound processor's loader (see ip/audio/snes_apu)
  tb/snes_far_side.v    snes_main with a raster and two register files instead of the chips
  tb/snes_tb.v          a clock, a reset and a receiver that prints the line
  tb/snes_ext_rom.v     the console with its ROM outside, for the tests that play the ROM
  tb/snes_rom_sdram_tb.v  snes_rom_sdram on sdram_burst, with a second port for a loader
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
cart_hirom          in    the cartridge's map: 0 LoROM, 1 HiROM
cart_rom_mask[21:0] in    the image's size less one
cart_ram_en, cart_ram_mask[14:0]   in    battery RAM: present, and its size less one
rom_addr[21:0], rom_rd    out   the ROM, when it is outside (ROM_INTERNAL = 0):
rom_data[7:0], rom_ready  in      see "The cartridge in SDRAM"
rom_late            out   high, and stays high, if a ROM byte ever came too late
rom_quiet           out   one clock: no rom_rd for twelve clocks more
save_addr[14:0], save_we, save_din[7:0]   in    battery RAM, while `hold` is high
save_dout[7:0]      out   the byte at save_addr, a clock after the address
save_dirty          out   one clock for each byte the program writes there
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
  period the logic meets. "Timing" below has the estimate: 11.88 ns
  routed, against the 12.0 ns of 83.333 MHz. `snes_apu`'s multicycle
  exception is part of that, and a board top must carry it over.
- **The first board runs it at 83.333 MHz**, exactly half of the
  166.67 MHz its SDRAM controller runs at and from the same PLL, with
  `ACLK_INC` = 412317. That is a console 3.0 % slow — 58.3 frames a
  second — with its sound at the right pitch, and **it is the board's
  choice, not the console's**: it is what lets the ROM port below go
  to the SDRAM controller with no clock crossing. 85.909 MHz from an
  MMCM of its own is the exact console, and then the ROM port needs a
  crossing to the controller's clock that is not written.

## The cartridge in SDRAM

`ROM_INTERNAL = 0` takes the ROM out of block RAM and puts it behind
`rom_*`. [`rtl/snes_rom_sdram.v`](rtl/snes_rom_sdram.v) connects that
port to one client port of
[`sdram_burst`](../../ip/memory/sdram_burst), and
[`tb/snes_rom_sdram_tb.v`](tb/snes_rom_sdram_tb.v) is the wiring.

**Where the image goes.** Byte `i` of the cartridge image is in the
SDRAM's sixteen-bit word `BASE + i / 2` — bits 7:0 when `i` is even,
bits 15:8 when it is odd — where a word's address is the controller's
24-bit `{row, bank, column}` read as one number and `BASE` is the
adapter's parameter, 0 by default. A 4 MiB image is words 0 to
`1F_FFFF`: rows 0 to 1023 of all four banks. The image is the bare
ROM, with no copier header in front of it. **Battery RAM is not in the
SDRAM**: it is 32 KiB of block RAM inside the console.

**How the board writes it.** The controller is built with two client
ports. Port 0 is the console's adapter, which only reads, and has the
priority. Port 1 is the board's: its loader — from an SD card, a UART,
whatever it has — writes the image there with ordinary write commands
while it holds the console's `hold` high. Nobody has to own the
controller and there is no multiplexer: the console asks for nothing
while it is held, and the loader asks for nothing once it lets go. The
board then sets `cart_hirom` and `cart_rom_mask` (from the image's
size; from its header if it trusts it) and drops `hold`.

**The processor is not made to wait.** A bus cycle is as long as the
part's whatever the memory does. The console asks for a byte in the
third clock of the access that needs it, once per new address, and
takes it in the access's last clock; if it has not come, the processor
gets the byte before and `rom_late` goes high for good. From the clock
of `rom_rd` to the last clock `rom_ready` may first be high in:

| Bus cycle | Console clocks the ROM has |
|-----------|----------------------------|
| eight master clocks: every ROM cycle until a program sets `$420D` | 28 |
| six master clocks: banks `$80`–`$FF` once it has | 20 |

**Refresh is kept out of the way.** An SDRAM has to be refreshed
every 7.8 µs, a read that arrives as a refresh begins waits for it,
and that wait was more than a fast cycle has: measured without what
follows, such a read took 22 console clocks of the 20. So:

- the console raises **`rom_quiet`** for a clock when no `rom_rd` can
  come for twelve clocks more: in the fourth clock of every bus cycle
  that asked for no byte, and when a byte arrives within eleven clocks
  of its cycle's start. It is high throughout reset and `hold`;
- the adapter holds the controller's refresh off everywhere else
  (`ref_hold`), and the controller, built with `REF_HOLD_MAX` = 600,
  wants each refresh 600 of its cycles sooner than it must have it and
  takes it at the first `rom_quiet` — or, if none came in all that
  time, takes it anyway. A refresh, from closing the rows to the end of
  its cycle time, is under eleven console clocks.

**What the SDRAM then takes**, measured by
`the_snes_rom_port_meets_its_deadline` in
[`tests/ip_sdram_burst.rs`](../../tests/ip_sdram_burst.rs): the adapter
and the controller at 166 MHz against the model of the W9825G6KH that
holds every command to the datasheet, the console's clock exactly half
the controller's. The test plays the console for 5000 bus cycles at the
fastest pace it has; 3713 of them read a byte — runs of consecutive
bytes broken by jumps anywhere in 4 MiB — and 99 are 160 clocks longer,
as a cycle across the console's own refresh pause is:

| Read | Console clocks | How many of 3713 |
|------|----------------|------------------|
| in the row the bank has open | 8 | 2328 |
| in another row, or the first after a refresh | 10 to 12 | 1384 |
| the first after the loader's writes | 24 | 1 |

- **The fast cycle's 20 is met, with eight clocks in hand**, and so is
  the slow cycle's 28. Of 390 refreshes **none fell between a read's
  asking and its answer**, and the longest gap between two was 1072
  controller cycles of the 1302 the part allows.
- The first read after the board's last write took 24: the controller
  was still finishing the writes. It is the reset vector's, which is a
  slow cycle, so it is in time by four clocks; a board that waits a
  moment between its last write and dropping `hold` does not see it.
- `FASTROM = 0` is still there — it makes the console ignore `$420D`,
  so that every ROM cycle is a slow one — for a memory this is not true
  of. **It is no longer what a board with this SDRAM needs.**

What this does not show is in the test's own header: the console's side
of the port is played by the test, from the port's description, and the
console is held to that description separately (`rom_quiet` kept, by
the tests below). The two have not run together.

## Battery RAM, and keeping it

Battery RAM is 32 KiB of block RAM inside the console and has no
battery: **the board keeps it**, through `save_*`, and only while it
holds the console with `hold`. With `hold` low the port is ignored.

- **To restore:** with `hold` high, for each byte of the file put its
  offset on `save_addr` and the byte on `save_din` with `save_we` high
  for a clock. Then drop `hold`.
- **To save:** raise `hold`; a clock or two later, for each offset, put
  it on `save_addr` and take `save_dout` in the next clock. Then drop
  `hold` — which starts the program again from reset, since `hold` is a
  reset. A board that wants to save without stopping the game cannot,
  with this port.
- **When to save:** `save_dirty` is high for a clock each time the
  program writes a byte of battery RAM. A board latches it.
- `save_addr` is the offset in the memory, 0 to 32767, with no mask
  applied; a cartridge with less RAM uses the low part
  (`cart_ram_mask`).

`the_board_reads_and_writes_battery_ram_while_the_console_is_held`
does all of that: a program writes four bytes, the board reads them
out while holding, puts another in, lets go, and the program finds it;
a write through the port while the console runs is seen to do nothing.
It does not try a size other than 32 KiB, or HiROM.

## The map

| Address | What |
|---------|------|
| `$00–$3F`, `$80–$BF` : `$0000–$1FFF` | work RAM, the first 8 KiB |
| … `$2100–$213F` | the picture unit |
| … `$2140–$217F` | the sound module's four ports |
| … `$2180–$2183` | work RAM through its serial port |
| … `$3000`, `$3001` | **TEST**: serial data (write), and status, bit 0 = a byte would be taken |
| … `$4016–$437F` | the processor chip's own registers |
| … `$8000–$FFFF`, and `$40–$7D`, `$C0–$FF` | the cartridge: LoROM or HiROM by `cart_hirom` |
| `$70–$7D`, `$F0–$FF` : `$0000–$7FFF` (LoROM); `$20–$3F`, `$A0–$BF` : `$6000–$7FFF` (HiROM) | battery RAM, with `cart_ram_en` |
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
| `a_rom_outside_is_in_time_at_the_deadline_and_late_a_clock_past_it` | with the ROM on `rom_*` and a memory that answers in a set number of clocks: the same program in the same number of clocks whether it answers in 4 or in 20; `rom_late` low at 20 and high at 21; and with `FASTROM = 0`, low at 28 and high at 29 | what a real memory takes — that is the SDRAM test's, below |
| `the_console_keeps_its_promise_of_quiet_through_a_dma_from_rom`, and the test above | `rom_quiet` comes at least four times as often as an SDRAM needs a refresh, and no `rom_rd` ever follows one by fewer than thirteen clocks (the soonest seen: 19) — through a program's fast and slow sections and through nine DMA transfers out of the ROM | a memory slow enough that few bytes arrive early: it would be told less often, and the controller's own bound would then decide |
| `both_cartridge_maps_and_the_battery_ram_are_where_the_documents_put_them` | HiROM and LoROM offsets, the image's mask, battery RAM and its mirrors, by a program for each | an image over 4 MiB; ExHiROM; RAM over 32 KiB |
| `hold_keeps_the_console_in_reset_and_lets_it_start_again` | while `hold` is high: no bus cycle, no pixel, no sample, the raster at 0, 0; after it, the program again from reset | the memories' contents across it, which are kept and not checked |
| `a_whole_frame_comes_out_with_its_sync_and_its_frame_pulse` (`#[ignore]`: six minutes) | a frame of 224 lines of 256 pixels; every line from the sixteenth to the last hashing as the model says; 262 `vid_hsync`; one `vid_vsync`; `vid_frame` once, a frame after reset. *Run*, 3 December 2026 | a second frame; the short line |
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
timer, the controllers, DMA, HDMA, and forty-three deliberate faults.
[`ip/cpu/cpu5a22/README.md`](../../ip/cpu/cpu5a22/README.md) has that
table and what it leaves open.

**The ROM port against a real controller** is
`the_snes_rom_port_meets_its_deadline` in
[`tests/ip_sdram_burst.rs`](../../tests/ip_sdram_burst.rs), described
above. It plays the console's side of the port from the port's
description; the console's own side is held to the same description by
the first test of the table. **The two have not run together**: the
simulator that runs the console is single-clock and the controller is
on a clock of twice the rate.

**Not tested at all**: the controllers through the real console; PAL;
a board; any program that was not written here.

## Footprint

Measured by `the_console_maps_onto_the_xc7a100t` — the Artix-7 flow on
`snes_console`, memories mapped as `reticle fpga` maps them (*run*,
3 December 2026):

| Target | Cells | LUT depth |
|--------|-------|-----------|
| XC7A100T-FGG484 | **12 274 LUT6**, 471 CARRY4, 2882 flip-flops, 5 DSP48E1, 101 distributed RAMs, **84 RAMB36E1 and 4 RAMB18E1** | 25 |

That is the console as the library stands with every picture mode and
the sound DSP in it. Before them the same test measured 8709 LUT6, 80
RAMB36E1 and 3 RAMB18E1 at depth 26, and that is the console the routed
estimate below was made on: the picture unit's later modes and the DSP
added about 3 600 LUT6, and the DSP's voice state four RAMB36E1 it does
not need. The paragraph below still counts the earlier 80.

That is the console with a 32 KiB ROM inside. The block RAM: work RAM
32 RAMB36E1, VRAM 16, sound RAM 16, battery RAM 8, the test ROM 8, and
OAM, CGRAM and the sprite line buffer one RAMB18E1 each; with the ROM
in SDRAM it is 72. The part has 63 400 LUT6 and 135 RAMB36E1: 14 % of
its logic and 59 % of its block RAM, before a frame buffer and with
the picture unit and the sound module both unfinished.

## Timing: 11.88 ns routed on the XC7A100T, by the flow's own model

```sh
reticle fpga testdata/snes/timing_harness.v \
    examples/snes/rtl/snes_console.v examples/snes/rtl/snes_main.v \
    ip/cpu/cpu5a22/rtl/cpu5a22.v ip/cpu/w65c816/rtl/w65c816.v \
    ip/video/ppu5c77/rtl/ppu5c77.v ip/audio/snes_apu/rtl/snes_apu_ipl.v \
    ip/audio/snes_apu/rtl/snes_apu.v ip/cpu/spc700/rtl/spc700.v \
    ip/bus/uart/rtl/uart_tx.v ip/bus/uart/rtl/uart_rx.v ip/bus/uart/rtl/uart.v \
    --top timing_harness --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/snes/timing_xc7a100t_fgg484.rcf \
    --timing-driven --bitstream /tmp/harness.bit
```

`routed timing estimate: sys 11.88 ns of 12 ns` — the whole console,
ROM outside, behind a four-pin harness
([`testdata/snes/timing_harness.v`](../../testdata/snes/timing_harness.v)),
asked for the 83.333 MHz the first board gives it. The build decoded
cleanly: **550 266 configuration bits set, 0 unexplained**, and the
interconnect arcs they select are exactly the ones the router chose and
the block RAM ties added. *Run*, 3 December 2026.

What that number is and is not:

- **It is met by 0.12 ns.** That is no margin: one seed, and the
  placement's own estimate before routing was 16 ns.
- It is the flow's timing model, **an estimate, not a sign-off**, and
  not a measurement on a part. Vivado was not run. No bitstream of it
  has been loaded into anything.
- **It is not 85.909 MHz**, which is 11.64 ns: by this estimate the
  exact console does not meet its clock on this part as it stands.
- It includes `set_multicycle_path 4 -setup -to
  u_console.u_apu.u_cpu.*`, which `ip/audio/snes_apu/README.md`
  explains and says relaxes one path it should not.
- **The harness has a quarter of the work RAM and a sixteenth of the
  battery RAM.** The console holds 80 RAMB36E1 with its ROM in block
  RAM and 72 with it outside; this repository's place and route
  refuses more than 45 on this part (`the design needs 72 bram36
  site(s) and the part has 45`), though the part has 135: that is the
  region of the part the flow loads, **the flow's limit as of
  3 December 2026**, and it is being lifted. So the
  harness is built with `WRAM_BYTES` = 32768 and `SRAM_BYTES` = 2048:
  41 blocks. The logic is the console's; what the estimate does not
  see is the multiplexer behind work RAM's four blocks to a bit, and
  the wires to 31 more blocks. **The full console has not been placed
  by this flow**, and this estimate should be run again when it can
  be. It was also run before `rom_quiet` existed, which is a counter of
  four bits and a flip-flop.
- Before this was run the console's longest path, 24 lookup tables as
  mapped, went from the processor's address through the picture unit's
  read multiplexer and back into the processor chip's data register.
  `snes_main` now registers bus B's address on its way out and its
  read data on its way back; an access holds both for a whole bus
  cycle, so the two clocks cost nothing a program can see, and every
  test of the processor chip's timing passes unchanged.
