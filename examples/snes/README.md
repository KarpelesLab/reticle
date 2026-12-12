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
- **Two USB pads are `joy1` and `joy2`** through
  [`usb_hid_pads`](../../ip/usb/usb_hid_host/README.md) (§7, "Two
  players"), on two ULPI ports, which brings each player into the
  console's `clk` whole. It is not in this example because the ports'
  pins are the board top's, and the board top is in another repository.
  The board top wires it so — its button order is `usb_hid_host`'s,
  `{select, start, R, L, Y, X, B, A, right, left, down, up}` from bit
  11, and this console's is the one above:

  ```verilog
  wire [11:0] b1, b2;   // usb_hid_pads' p1_buttons and p2_buttons
  assign joy1 = {b1[5], b1[7], b1[11], b1[10], b1[0], b1[1],
                 b1[2], b1[3], b1[4], b1[6], b1[8], b1[9]};
  assign joy2 = {b2[5], b2[7], b2[11], b2[10], b2[0], b2[1],
                 b2[2], b2[3], b2[4], b2[6], b2[8], b2[9]};
  ```

  Neither that assignment nor the pair has been built with the console
  or run on a part; the pair alone is simulated against a model of two
  transceivers. On a board whose ports only sink VBUS each port needs a
  powered hub (or another five volts) between it and the pad, which is a
  board's to supply and not a design's.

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
  period the logic meets. "Timing" below has the estimate: 10.80 and
  10.57 ns routed on two seeds, against the 12.0 ns of 83.333 MHz, with
  two multicycle exceptions that a board top must carry over.
- **The first board runs it at 83.333 MHz**, exactly half of the
  166.67 MHz its SDRAM controller runs at and from the same PLL, with
  `ACLK_INC` = 412317. That is a console 3.0 % slow — 58.3 frames a
  second — with its sound at the right pitch, and **it is the board's
  choice, not the console's**: it is what lets the ROM port below go
  to the SDRAM controller with no clock crossing. 85.909 MHz from an
  MMCM of its own is the exact console, and then the ROM port needs a
  crossing to the controller's clock that is not written.

### The ROM port's two clocks, and how `reticle fpga` times them

"No clock crossing" means no synchroniser: the console's 12 ns clock and
the adapter's 6 ns clock are two outputs of one PLL with their edges
together, and `rom_addr` and `rom_rd` go from console registers to
adapter registers, `rom_data` and `rom_ready` back, register to register
or through logic, with **6 ns from an edge of one clock to the next edge
of the other**, either way. Those are still paths between two clocks, and
they must make their 6 ns like any other path.

- **Since 2026-12-10 `reticle fpga --timing-driven` times them** (issue
  #20). Two outputs of one clock manager are related, and a path from a
  register on one to a register on the other is timed against the least
  time from a launching edge to the next capturing edge: here 6 ns from
  the console's clock to the adapter's and 6 ns back. The crossing counts
  in the capturing clock's line of the placement and routed estimates,
  the placement weighs it, and after the route the log lists each
  direction with its endpoints, its latest path and its slack ("routed
  paths between clocks of one clock manager, timed"). `docs/timing.md`
  has the rule.
- **What it says of this console** (*run*, 10 December 2026, not a test
  in the repository): `testdata/snes/timing_harness.v` changed to take
  its clock from a `PLLE2_BASE` making 12 and 6 ns from a 20 ns pad,
  with `rtl/snes_rom_sdram.v` on the 6 ns clock and its controller side
  from registers, both multicycle exceptions, seed 2, XC7A100T-FGG484
  grade 2. The ROM port's crossings: console to adapter 100 endpoints,
  latest 2.39 ns of 6.00, slack 3.61 ns; adapter to console 18
  endpoints, latest 2.43 ns, slack 3.57 ns. The console's clock routed
  at 11.33 ns of 12; every bit decoded and the arcs were the router's.
  One placement, by the flow's own model: what the board saw varied
  between placements, and this says only that this one is in time.
- **That holds only if the board's top lets the flow see the relation**:
  both clocks from `CLKOUTn` outputs of the same `PLLE2` or `MMCME2`
  instance, each through a `BUFG` (or `BUFGCE`, `BUFHCE`) and not a
  `BUFGMUX` or a `BUFR`. Anything else — two managers, or the console on
  the manager's input clock — leaves the crossing untimed, and the log
  then lists it among the paths "not known to be related, not timed".
  Before 2026-12-10 it was untimed in every case, and a board found that
  whether it made 6 ns changed with the placement: one build read bit 4
  of every ROM byte as 1.
- **A board can also make the adapter tolerant of it**, as the first
  board now does whatever the flow times: the address and data buses
  cross directly but are only used a whole console clock after their
  single-bit strobes (`rom_rd`, `rom_ready`), which each pass through a
  register on the receiving clock first, so no bus has to cross within
  one fast period. By the board's account it costs no latency against
  registering the buses. That is not what `rtl/snes_rom_sdram.v` does
  today, and it has not been built or simulated in this repository.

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
fifth clock of the access that needs it, once per new address, and
takes it in the access's last clock; if it has not come, the processor
gets the byte before and `rom_late` goes high for good. From the clock
of `rom_rd` to the last clock `rom_ready` may first be high in:

| Bus cycle | Console clocks the ROM has |
|-----------|----------------------------|
| eight master clocks: every ROM cycle until a program sets `$420D` | 26 |
| six master clocks: banks `$80`–`$FF` once it has | 18 |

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

- **The fast cycle's 18 is met, with six clocks in hand**, and so is
  the slow cycle's 26. Of 390 refreshes **none fell between a read's
  asking and its answer**, and the longest gap between two was 1072
  controller cycles of the 1302 the part allows.
- The first read after the board's last write took 24: the controller
  was still finishing the writes. It is the reset vector's, which is a
  slow cycle, so it is in time by two clocks; a board that waits a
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

## Stopping the console and putting it back: the save-state port

`SS_ENABLE = 1` builds a port through which a board stops the console
without resetting it, reads the whole machine out, writes it back and
runs on from there: `pause`, the vector `ss_o` / `ss_i` (4692 bits:
every flip-flop that is not a memory's), `ss_we`, and an addressed
stream for each memory that can be written. At the default 0 none of it
is built. [`rtl/snes_console.v`](rtl/snes_console.v) has the port's
whole account; this is what a board does and what it need not.

- **To save:** raise `pause`; wait 2048 clocks; read `ss_o` and read
  each memory out through its stream; lower `pause`.
- **To restore:** raise `pause`; wait 2048 clocks; write each memory
  through its stream; put the vector on `ss_i` with `ss_we` high **for
  one clock**; lower `pause`, in the very next clock if the board likes.
- The 2048 clocks are the sound DSP's, which finishes the sample it is
  in and until then uses the sound RAM. They are the one thing a board
  counts.

Everything else the console sees to, because each of these was once
the board's to get right and a board had no way to know it had:

- **The vector is taken into a register in the clock of `ss_we` and
  loaded from there for eight clocks** (`SS_LOAD`), after the console
  has stood still for twelve (`SS_SETTLE`). A load of one clock is not
  safe on a part. The two multicycle exceptions under "Timing" end at
  the registers of the two processors; the paths from `ss_i` and
  `ss_we` to those registers end there too and are relaxed with them,
  to two periods and to four, so a tool is free to route them slower
  than one clock, and a one-clock strobe may then load some of a
  register and not the rest. Held for more clocks than the largest
  exception, with every enable low and every other register loading
  the same vector meanwhile, the load is right by its last clock
  whatever it caught in its first. **No simulation can show the
  difference**, and none here tries: the tests hold that a vector taken
  in one clock, with `ss_i` changed under it in the next, restores the
  console bit for bit. `SS_LOAD` must stay above the largest exception
  a board gives, and what "Timing" says of each exception's
  clock-enable pin it says of this load too: the load reaches those
  registers' enables the way `ce_core` does.
- **The console runs twelve clocks after `pause` falls, not at once**,
  so that each block RAM's read register, which a stream leaves holding
  the stream's last word, reads again at the address the console had.
  (The tests used to step four clocks of "prime" with `pause` high for
  this, and a board had to know to.)
- **With the ROM outside, it waits for the ROM.** The ROM port's
  registers are not in the vector and do not stop. After a restore the
  port asks the memory for the byte at the restored address, and the
  console does not run until it has it. Before, the console ran when
  `pause` fell: with a memory sixteen clocks slow and the four clocks
  of prime, the processor was given the byte the port had before, and
  `rom_late` rose five clocks after `pause` fell. While the console
  stands still `rom_quiet` is high, so an SDRAM refreshes then and not
  into the first read after; the twelve clocks are what keep
  `rom_quiet`'s promise on both sides of a stop.
- **A master clock is finished before anything stops.** `pause` used to
  pause the picture unit in the clock it rose, and when that clock was
  a master clock the processor chip had acted on it and the picture
  unit had not: one stop in sixteen lost a dot, and a register write to
  the picture unit in that clock would have been lost with it. The stop
  now begins a clock later when it must.
- `ss_busy` is high while the console is stopped by any of this. A
  board need not look at it.

**What it costs**, the console alone with the ROM outside through
`reticle fpga --report` for the XC7A100T (*run*, 12 December 2026):

| | `SS_ENABLE = 0` | `SS_ENABLE = 1` |
|-|-----------------|-----------------|
| `LUT6` | 12 095 | 14 845 |
| flip-flops | 3352 | 6760 |
| `RAMB36E1`, `RAMB18E1` | 72, 4 | 72, 3 |
| distributed RAM cells | 254 | 152 |

The flip-flops are the vector's register. The large memories are the
blocks they are without the port; the DSP's 128 registers move from a
`RAMB18E1` to distributed RAM, since the port reads them on no clock,
and the processor chip's channel files change shape for the same
reason. `the_console_with_the_port_keeps_its_memories_in_block_ram`
holds the memories to it. *It did not fit at first*: the picture
unit's VRAM was read into two registers and became 6144 `RAM64M`, and
the console with the port wanted 6248 of them where the part has 4750
sites ([`ip/video/ppu5c77/README.md`](../../ip/video/ppu5c77/README.md),
"Footprint").

[`tests/snes_savestate.rs`](../../tests/snes_savestate.rs) holds the
round trip with the ROM inside and outside, the wait for the ROM, the
promise of quiet, and that a console stopped two thousand times draws
and plays what one left alone does; its header says what each test
would not catch.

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
| `a_rom_outside_is_in_time_at_the_deadline_and_late_a_clock_past_it` | with the ROM on `rom_*` and a memory that answers in a set number of clocks: the same program in the same number of clocks whether it answers in 4 or in 18; `rom_late` low at 18 and high at 19; and with `FASTROM = 0`, low at 26 and high at 27 | what a real memory takes — that is the SDRAM test's, below |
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

## Timing: 10.80 and 10.57 ns routed on the XC7A100T, by the flow's own model

The whole console — all of its work RAM and battery RAM, the DSP, every
picture mode, the ROM outside — behind a four-pin harness
([`testdata/snes/timing_harness.v`](../../testdata/snes/timing_harness.v)),
on an XC7A100T-FGG484 at speed grade 2. *Run*, 3 December 2026, with
the flow of branch `feat/xc7-whole-device` (commit `d03677e2`), which
is the first that can place this many block RAMs.

| Tree | Constraints | Seed | Routed estimate | Bits set | Unexplained | Arcs |
|------|-------------|------|-----------------|----------|-------------|------|
| before any of this | 12.0 ns, the sound processor's exception | 2 | **15.45 ns**: 931 endpoints late | 872 882 | 0 | the router's |
| the core's bus registered | the same | 2 | 11.98 ns | 939 286 | 0 | the router's |
| the same | 11.0 ns asked | 2 | 11.55 ns | 864 082 | 0 | the router's |
| as it stands | 11.0 ns asked, both exceptions | 2 | **10.80 ns** | 870 064 | 0 | the router's |
| as it stands | 11.0 ns asked, both exceptions | 3 | **10.57 ns** | 871 864 | 0 | the router's |

"The router's" is the flow's own sentence: *the interconnect arcs those
bits select are exactly the ones the router chose and the block RAM
ties added*.

**Pre-registering the picture unit's scroll select — 10.48 → 9.81 ns.**
The binding path was `u_console.u_ppu.vaddr_q`, the PPU VRAM address
register, about twelve logic levels headed by the per-layer scroll
multiplexer (`hofs_q`/`vofs_q` indexed by the fetch's layer). `ppu5c77`
now selects each layer's own H and V scroll a clock early — the layer is
already known a clock ahead, from the registered fetch slot `out_slot` —
and registers it (`o_hofs_q`, `o_vofs_q`), so that mux is off the path
into `vaddr_q`. Scroll is written only under forced blank, when nothing
is fetched, so the registered value is the one the fetch would have read
that clock; every `ip_ppu5c77` and whole-console hash is bit-for-bit
unchanged. On the current base the routed estimate went **10.48 ns →
9.81 ns of the 11.0 ns asked** (seed 2, same command as below; 0 bits
unexplained each time, the arcs the router's), which against the 12.0 ns
of 83.333 MHz is **1.52 ns → 2.19 ns in hand**. The bottleneck moved off
the picture unit onto the two processors' own paths, which the two
multicycle exceptions below already cover. The two flops widen the PPU
save vector 1341 → 1361 and the console's `ss_*` 4672 → 4692. **CHECKED**
on this base; the table above is an earlier tree and the seed pair it was
measured on, left as it was (that base routed at 10.80 ns on seed 2, this
one at 10.48 ns before the scroll change — a difference of the trees, not
of this change).

```sh
reticle fpga testdata/snes/timing_harness.v \
    examples/snes/rtl/snes_console.v examples/snes/rtl/snes_main.v \
    ip/cpu/cpu5a22/rtl/cpu5a22.v ip/cpu/w65c816/rtl/w65c816.v \
    ip/video/ppu5c77/rtl/ppu5c77.v \
    ip/audio/sdsp/rtl/sdsp_gauss.v ip/audio/sdsp/rtl/sdsp.v \
    ip/audio/snes_apu/rtl/snes_apu_ipl.v ip/audio/snes_apu/rtl/snes_apu.v \
    ip/cpu/spc700/rtl/spc700.v \
    ip/bus/uart/rtl/uart_tx.v ip/bus/uart/rtl/uart_rx.v ip/bus/uart/rtl/uart.v \
    --top timing_harness --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/snes/timing_xc7a100t_fgg484_tight.rcf \
    --timing-driven --place-seed 2 --bitstream /tmp/harness.bit
```

**With the save-state port built: 11.28 ns of the 11.0 ns asked, 0.72 ns
in hand against 12.0.** *Run*, 12 December 2026, the same command, seed
and constraints with
[`testdata/snes/timing_harness_ss.v`](../../testdata/snes/timing_harness_ss.v)
as the top, which is the harness with `SS_ENABLE = 1` and the port
driven from registers (less `ss_busy` for the two consoles that had
none). One seed each, by the flow's model, all six with the flow of
commit `d8f4fc7f`; every bit decoded and the arcs were the router's.

| Console | Port | Routed estimate | LUT6 | Bits set |
|---------|------|-----------------|------|----------|
| before any of this | off | 9.74 ns | 13 230 | 808 826 |
| before any of this | on | does not place: "the design needs 6248 `lutram_m64` site(s) and the part has 4750" | 21 241 | — |
| the picture unit's memories in block RAM | off | 9.74 ns | 13 230 | 808 826 |
| the same | on | 11.30 ns, 2 endpoints late of 11.0 | 16 793 | 1 215 040 |
| and the console's own sequencer for the port | off | 9.74 ns | 13 230 | 808 826 |
| the same | on | **11.28 ns**, 3 endpoints late of 11.0 | 17 020 | 1 286 990 |

Without the port the console is the same netlist it was, bit for bit
of the bitstream. With it the console is a nanosecond and a half
slower than without, and that is the port and not the sequencer: every
register gains a second source, and the latest path is the sound
processor's own, inside its four periods. The sequencer and the
vector's register add 227 lookup tables to the harness and move the
estimate by 0.02 ns, which between two placements is nothing. **One
placement each**: `--place-seed` seeds the anneal, which is not the 7
series' default refinement, and seed 3 gave the build with the port
the bitstream of seed 2, byte for byte.

**Why the constraints file asks for 11.0 ns.** The console runs at
83.333 MHz, 12.0 ns. The flow works for the period it is given and
stops when it has it — asked for 12.0 it returned 11.98 — so
`timing_xc7a100t_fgg484_tight.rcf` asks for more than is needed, to
find out what there is, and the answer is read against 12.0: **1.2 ns
and 1.4 ns in hand** on the two seeds. `timing_xc7a100t_fgg484.rcf` is
the honest 12.0. By the same estimate the exact console at 85.909 MHz
(11.64 ns) is met too.

**What was late, and what was done.** Each fix is where a bus cycle
already had the clock to spare, and every test of the console passes
with them — cycle lengths, strobes and flags on the master clocks they
were on:

| Late (of 931 at first) | Where it started and went | What was done |
|------------------------|---------------------------|---------------|
| work RAM 708, battery RAM 64, the sound ports 64, the ROM port 33, the serial register 9, and the processor chip's own data registers | a register of the core, through its address adder, then a decoder, to a memory's pins | `cpu5a22` takes the core's address, data and strobes through a register |
| work RAM's write enables, 170 at 11.58 | the registered address, through the cycle-length table, to "the cycle ends", to 32 blocks | the count a cycle ends at is a register |
| the core's flags, 11.55 | the core's opcode register through its arithmetic | **an exception, not a change**: below |
| the DSP's registers 22, a timer 4, the sound ports 2 | the sound processor's instruction register, through its address, to a decoder | `snes_apu` decodes through a copy of the processor's bus loaded every clock, and reads the DSP register `$F2` names in every cycle |

**The two exceptions a board top must carry over**, with the instance
paths its own hierarchy gives:

```text
set_multicycle_path 2 -setup -to u_console.u_main.u_cpu.u_core.*
set_multicycle_path 4 -setup -to u_console.u_apu.u_cpu.*
```

The first is new. The core takes a cycle once in 24 clocks at the
least, and `cpu5a22` now advances it two clocks after the byte it reads
went into a register, so every path into a register of the core has
two periods. `the_processors_are_enabled_as_rarely_as_their_timing_exceptions_assume`
holds the console to both halves of that — never fewer than 24 clocks
between two cycles, the byte unchanged in the clock before the core
takes it — and to the nine clocks the sound processor's exception asks
for (it has 83). **What that test cannot do is see a late path.** And
both exceptions, in the form this repository's flow takes them, name
registers and so also relax each register's clock-enable pin, which is
a single-clock path: `ip/audio/snes_apu/README.md` says so of the
second, and the same is true of the first — `ce_core`, one register
fanning out to the core's two hundred. A board should look at that net
in its own tool's report. For Vivado the exception belongs on the data
pins:

```tcl
set_multicycle_path 2 -setup -to [get_pins -hier -filter {NAME =~ */u_core/*/D}]
set_multicycle_path 1 -hold  -to [get_pins -hier -filter {NAME =~ */u_core/*/D}]
```

(written from the command's documentation; Vivado was not run).

What these numbers are and are not:

- The flow's timing model, **an estimate, not a sign-off**, and not a
  measurement on a part. Vivado was not run. No bitstream of the
  console has been loaded into anything.
- Two seeds, and each route is some twenty minutes of one core.
- The harness's own registers stand where a board's frame buffer, ROM
  adapter and pads will: a board's paths into and out of the console
  are the board's.

> **As it was, 3 December 2026, earlier the same day: 11.88 ns.** The
> first account under this heading was of a console with a quarter of
> its work RAM and a sixteenth of its battery RAM, without the DSP and
> with the picture unit's first two modes, because the flow then placed
> 45 of the part's 135 block RAMs: `routed timing estimate: sys 11.88 ns
> of 12 ns`, 550 266 bits, 0 unexplained. It was met by 0.12 ns on one
> seed and said so. The full console, when the flow could place it,
> routed at 13.50 ns and then, with the DSP and the rest of the picture
> unit, at the 15.45 ns of the table's first row.
