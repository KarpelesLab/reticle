# A Super Nintendo compatible console: the plan and the contracts

A console compatible with the Super Nintendo Entertainment System / Super
Famicom, built from IP packages the way [`examples/nes`](../examples/nes)
is. This file is the **plan** and the **interface between the packages**:
what the console divides into, what each piece promises the others, the
order to build them in, and how each will be shown to be right.

Seven pieces exist: [`ip/cpu/w65c816`](../ip/cpu/w65c816), the processor;
[`ip/cpu/cpu5a22`](../ip/cpu/cpu5a22), the chip around it;
[`ip/video/ppu5c77`](../ip/video/ppu5c77), the picture unit;
[`ip/cpu/spc700`](../ip/cpu/spc700), the sound module's processor;
[`ip/audio/sdsp`](../ip/audio/sdsp), the DSP; and
[`ip/audio/snes_apu`](../ip/audio/snes_apu), the sound module that holds
the last two; and the console in [`examples/snes`](../examples/snes)
that puts them together. §2 says what state each is in. Everything else
on this page is a plan, and is written in the future tense on purpose.

```text
                 ┌──────────────────────── examples/snes: the board ───────────────────────┐
                 │                                                                          │
 cartridge ◄────►│  cpu5a22 ─────────── bus A (24-bit) ──────────► work RAM, cartridge      │
 (ROM, SRAM)     │   ├ w65c816                                                              │
                 │   ├ clock stretch, multiply/divide, timers                               │
 controllers ───►│   ├ DMA / HDMA, auto-joypad ── bus B ($21xx) ──► ppu5c77 ──► video       │
                 │                                     │                                    │
                 │                                     └─ $2140-$2143 ──► spc700 + sdsp ──► audio
                 └──────────────────────────────────────────────────────────────────────────┘
```

## 0. What is checked and what is only quoted

**Every hardware fact in this document is *quoted* unless it carries the
word *measured*.** Quoted means: it is what public documentation of the
machine says, nothing in this repository has compared it with anything,
and a piece of this console that depends on it must find a test that
measures it before the fact is promoted. The sources:

| Key | What |
|-----|------|
| [WDC] | Western Design Center, *W65C816S 8/16-bit Microprocessor* datasheet |
| [FS] | Martin Korth (nocash), *Fullsnes — Nocash SNES Specs* |
| [SDW] | the SNESdev Wiki, `snes.nesdev.org` |
| [ANO] | anomie's SNES documents: `regs.txt`, `timing.txt`, `memmap.txt`, `spc700.txt`, `apudsp.txt` |
| [DS] | the FPGA and memory vendors' datasheets: Lattice *ECP5 Family Data Sheet*, Xilinx DS180, Winbond W9825G6KH |

**A second caveat, and it is the larger one.** The quotations below were
written from knowledge of those documents and **none of them was
re-read while this page was written**. A figure here is therefore a
quotation *from memory of* a source — good enough to plan with and to
size memories with, not good enough to build a timing-critical state
machine from. Whoever implements a section re-reads its sources first
and corrects this page, leaving the wrong reading visible with its
reason.

What *is* measured so far is in §6.1 and §6.3: the processor, against
5 080 400 single-step vectors, bus cycle by bus cycle, and the sound
processor against 256 000.

## 1. The legal position

**There is no game here and there will not be.** Every commercial Super
Nintendo cartridge is copyrighted. None is in this repository, none is
needed, and no test depends on one. What a 5A22 does with an opcode and
what the picture unit does with a tile map are publicly documented facts
about a machine; this is an implementation of them from that
documentation. **No emulator's source and no other FPGA core's source is
read** — not for the processor, which is finished, and not for anything
that follows. Test suites are used as black-box data.

Three pieces of the real machine are somebody's property in a way an
opcode table is not, and the plan has to say what stands in for each:

- **The sound processor's boot ROM.** The S-SMP has 64 bytes of mask ROM
  at `$FFC0`–`$FFFF` [FS] that run at reset and implement the upload
  handshake every game uses to load its sound driver. It is copyrighted
  firmware and is **not** committed. The plan (§3.7) is a functionally
  compatible loader **written for this repository from the documented
  handshake** — what the main processor sees on the four ports — kept in
  `examples/snes/sw/ipl.s` and assembled by the tests, as the NES demo
  is. A user who owns the original may supply it as a file instead
  through a parameter naming a hex file; the default build never needs
  it. *Decided, 2 December 2026 (§9): the loader written here is the
  default, and the original is an optional file the user supplies.*
- **The lockout chip (CIC).** The console and every cartridge carry a
  pair of microcontrollers that hold the console in reset unless they
  agree. Its program is copyrighted, it does nothing a game can observe,
  and it is **not implemented**: there is no CIC in this console and no
  cartridge-side one is expected.
- **Enhancement chips' firmware.** The DSP-1 family and the ST-01x are
  NEC µPD77C25-class signal processors with mask ROM programs; those
  programs are copyrighted. See §3.6: they are out of scope, and if one
  is ever built, its program is a file the user supplies.

## 2. The packages

| Package | Where | What it is | State |
|---------|-------|-----------|-------|
| `w65c816` | `ip/cpu/` | the WDC 65C816 processor core | **built, measured** (§6.1) |
| `cpu5a22` | `ip/cpu/` | the rest of the Ricoh 5A22: clock stretching, multiply and divide, the H/V timers and NMI, auto-joypad read, DMA and HDMA, the `$42xx` / `$43xx` registers. Instantiates `w65c816` | **built; held to a reading, not measured** (§3.2, §6.5) |
| `ppu5c77` | `ip/video/` | the function of both picture chips (5C77 and 5C78): VRAM, OAM and CGRAM access, backgrounds in modes 0–7, sprites, windows, colour math, mode 7, hi-res and interlace | **built**, and held to a model its author wrote (§6.2): nothing has been compared with a console. Not built: `$2134–6` showing mode 7's products |
| `spc700` | `ip/cpu/` | the Sony SPC700 processor core alone | **built, measured** (§6.3) |
| `sdsp` | `ip/audio/` | the S-DSP: eight voices, BRR decoding, envelopes, Gaussian interpolation, echo, noise, pitch modulation | **built**, but for the part's 32-step schedule; held sample for sample to a model written here, measured against nothing (§6.6) |
| `snes_apu` | `ip/audio/` | the audio module: `spc700`, `sdsp`, 64 KiB of RAM, three timers, the four ports, the boot ROM slot | **built**, with `sdsp` as far as that goes; held to this page's reading by `tests/ip_snes_apu.rs`, measured against nothing (§6.4) |
| the board | `examples/snes/` | work RAM, the address decoder, the cartridge (LoROM / HiROM, SRAM), controllers, the frame buffer and video output, audio output | **the console is put together** (§3.8): `cpu5a22`, `ppu5c77` and `snes_apu` on one clock with work RAM, a LoROM image in block RAM and two controllers; pixels, sync and samples out. No frame buffer and no board: those are another repository's |

The names follow the library's habit of naming a block after the part
(`mos6502`, `ppu2c02`, `z80`). `ppu5c77` is one package for two chips
because the split between them is an accident of 1990 packaging, not an
interface anybody programs against; the registers are one map.

**`w65c816` is not `mos6502` with more opcodes**, and `mos6502` is not
touched. The 65C816's emulation mode is close to a 65C02, not to the
NMOS 6502 that `mos6502` reproduces fault for fault (the indirect `JMP`
bug, the decimal flags), and the NES and Apple II examples depend on
those faults.

## 3. The contracts

### 3.1 `w65c816` ⇄ `cpu5a22`: the processor bus

Fixed, because the core exists. One **bus cycle** per rising edge of
`clk` at which `ce` and `rdy` are both high.

```text
ce, rdy             in    a cycle ends when both are high
addr[23:0]          out   bank and address, valid for the whole cycle
dout[7:0], we       out   a write, valid for the whole cycle
din[7:0]            in    a read, taken at the edge that ends the cycle
vda, vpa            out   11 opcode fetch, 01 operand, 10 data, 00 internal
vp, ml              out   vector pull; read-modify-write in progress
emu, mf, xf         out   the E, M and X flags
irq, nmi            in    active high, synchronous; nmi is an edge
waiting, stopped    out   WAI is waiting; STP has stopped
```

What the wrapper may rely on, all *measured* (§6.1):

- **The address of an internal cycle is the real one.** The 5A22 chooses
  each cycle's length from `addr`, `vda` and `vpa` *before* the cycle
  ends, so the core's address and cycle type are functions of registers
  only — never of `din`. (The one decode that looks at `din`, the opcode
  fetch choosing the *next* state, affects only what follows.)
- An internal cycle transfers nothing: `din` is ignored.
- In emulation mode a read-modify-write's middle cycle has `we` high with
  `vda` low — the 6502's write-back. A wrapper that wants it to reach a
  register honours `we` alone; one that wants the native-mode behaviour
  everywhere gates writes with `vda`.

What it must **not** rely on: interrupt timing to the cycle. The core
decides in an instruction's last cycle; the part samples a cycle
earlier [WDC]. Until a test ROM measures it, `cpu5a22` owns the question
of when `nmi` and `irq` are presented, and should expect to delay them.

*What `cpu5a22` does about it*: [ANO] says the same thing of the 5A22 —
"the actual check occurs just before the final CPU cycle of the
instruction" — so both lines reach the core one processor cycle late:
what it sees during a cycle is what stood when the cycle before ended.
That is a reading built in, and still not measured.

**`rdy` is not used.** This section's last line of §3.2 used to say
"`rdy` is how DMA takes the bus". `cpu5a22` ties `rdy` high and stops
the core for a DMA the way it stretches a cycle, by not giving `ce`;
one mechanism was enough, and `rdy` is measured only by the core's own
stall test.

### 3.2 `cpu5a22` ⇄ the board: bus A

`cpu5a22` re-exports the processor bus with the cycle length applied,
plus what the chip adds:

**State: built** — [`ip/cpu/cpu5a22`](../ip/cpu/cpu5a22).
This section was **re-read** against [FS], [SDW] and [ANO] on
2 December 2026 while that was written; the corrections are marked.
Re-read is not measured.

```text
clk, rst_n
mclk_en             in    one pulse per master clock (21.477 MHz), §4
a_addr[23:0], a_dout[7:0], a_din[7:0]
a_rd, a_wr          out   strobes: high in the last system clock of an access
a_valid             out   the cycle is an access, not internal
hblank, vblank      in    from ppu5c77, with the H and V counters
h[8:0], v[8:0]      in
joy_latch           out   the controllers' latch line, both ports
joy1_clk, joy2_clk  out   one clock line per port
joy1_d[1:0], joy2_d[1:0]  in
io_out[7:0], io_in[7:0]   the programmable I/O port, $4201 and $4213
irq_ext             in    the cartridge's interrupt line, active high
open_bus[7:0]       out   the last byte on the data bus
quiet               out   one clock: a_addr holds for five master clocks more
b_addr … b_valid          bus B, §3.3
dbg_cycle, dbg_sync, dbg_dma, dbg_refresh, dbg_waiting, dbg_stopped   out
```

The processor's `irq` and `nmi` do not appear: the chip raises them
itself, from its timers and from the vertical blank.

What building it **added to or changed in this contract**:

- **`joy_clk` became `joy1_clk` and `joy2_clk`.** Reading `$4016` clocks
  port 1 and reading `$4017` clocks port 2 [FS "Controllers I/O Ports -
  Manual Reading"]; one wire could not say which.
- **The controller lines are logical, not the pins' levels**: `joy_latch`
  high loads a pad's shift register, a *rising* edge of `joyN_clk` asks
  for the next bit, and `joyN_d` is 1 for a pressed button. On the part
  the data pins are low for pressed; a board with real ports inverts.
- **`io_out`, `io_in`** — `$4201` and `$4213`. Bit 7 of `io_out` is the
  `wrio7` that §3.4 asks for.
- **`irq_ext`**, because [ANO] has `$4211`'s line ORed with the
  cartridge's.
- **`open_bus`**, so that a board (and the picture unit's `b_oe`) can
  answer an unmapped read with what the part would.
- **When the strobe is, exactly.** `a_rd` / `a_wr` are high for the one
  system clock in which the access's last `mclk_en` is high, and `a_din`
  is taken at the edge that ends it. The core is advanced one system
  clock *after* that, from a register, so **`a_addr` changes one system
  clock after a strobe**, not with it. Every cycle is still its exact
  length from strobe to strobe. A memory read on a clock edge has at
  least six master clocks of stable address before the strobe.
- **`a_rd` / `a_wr` strobe for every access**, the chip's own registers
  and bus B included; a board decodes the address.

**The refresh pause** — *this section did not mention it, and the
milestone of step 2 cannot be met without it.* The part stops its
processor clock for 40 master clocks in the middle of every line, to
refresh the work RAM [ANO "Clocks & Refresh", FS "CPU Clock Notes"]:
1324 of a line's 1364 master clocks are the processor's. `cpu5a22`
pauses for master clocks 536–575 of each line, counted from the clock
in which `h` is first seen at zero; the cycle under way is 40 clocks
longer. [ANO] has the pause start at 538 on the first line after reset
and then move by multiples of eight to stay near 536. That drift is not
modelled. Whether a DMA pauses too is in none of the three documents;
here it does.

**Cycle length** [ANO `timing.txt`, SDW "Memory map"], in master clocks:

| Access | Length |
|--------|--------|
| internal cycle (`vda` = `vpa` = 0) | 6 |
| `$00–$3F`/`$80–$BF`: `$0000–$1FFF` (work RAM mirror) | 8 |
| … `$2000–$3FFF` (bus B and unused) | 6 |
| … `$4000–$41FF` (the old-style joypad registers) | 12 |
| … `$4200–$5FFF` (the chip's own registers) | 6 |
| … `$6000–$7FFF` (cartridge expansion) | 8 |
| … `$8000–$FFFF`, and all of `$40–$7D` | 8 |
| `$7E–$7F` (work RAM) | 8 |
| `$80–$FF` where the same range of `$00–$7D` is ROM | 8, or 6 once `$420D` bit 0 selects fast ROM |

*Re-read against [FS "CPU Clock Cycles"] and [SDW "Timing"]: the table
is right.* One row's wording was loose: the fast region is `$80–$BF`:
`$8000–$FFFF` and all of `$C0–$FF` [FS "SNES Memory Control"], whatever
the cartridge puts there; the lower half of `$80–$BF` is the system
area again and is timed like `$00–$3F`'s.

`cpu5a22` implements this by **withholding `ce`**: it counts master
clocks after an access begins and raises `ce` for one system clock when
the count for that address is reached. ~~`rdy` is how DMA takes the bus:
low for as long as a transfer runs.~~ A DMA withholds `ce` too (§3.1).

**Inside the chip** [FS "CPU registers", ANO `regs.txt`]: `$4200`
interrupt enables; `$4201` the programmable I/O port; `$4202–$4206`
unsigned 8 × 8 multiply and 16 ÷ 8 divide, results at `$4214–$4217`,
which take eight and sixteen processor cycles on the part and may be
read mid-way by a program that wants a partial result; `$4207–$420A` the
H and V timer compare values; `$420B` DMA enable, `$420C` HDMA enable;
`$420D` ROM speed; `$4210` NMI flag and chip version, `$4211` IRQ flag,
`$4212` blanking and auto-joypad status; `$4218–$421F` the auto-joypad
results; `$43x0–$43xA` eight DMA channels.

What the re-reading settled about those registers, each built as
stated and none measured:

- **Multiply** [SDW "Multiplication"]: the product is built one bit of
  `$4202` per processor cycle, least significant first — which is what
  the documented rule "if the top *n* bits of `$4202` are zero the
  result is ready *n* cycles sooner" implies — and a program that reads
  with `lda absolute` needs five cycles between the write and that
  instruction. A multiplication also loads the quotient register with
  the byte written to `$4203` [FS, SDW]. **Divide**: sixteen cycles,
  thirteen before an `lda absolute`; a divisor of zero gives `$FFFF`
  and the dividend. What a read *during* either sees is known here only
  as far as that rule goes.
- **The NMI flag** in `$4210` goes up at H = 0.5 of the first line of
  vertical blank — two master clocks in — and down at the end of the
  blank or when read [FS "PPU Interrupts"]. The NMI itself is the
  rising edge of *flag AND enable*, so enabling with the flag up raises
  another [FS, SDW].
- **The timer flag** in `$4211` goes up `14 + 4 × HTIME` master clocks
  into the line, or 10 when HTIME is zero or the mode ignores it [ANO];
  cleared by a read and by writing mode 0.
- **Auto-joypad read** begins between dots 32.5 and 95.5 of the first
  line of vertical blank, at a multiple of 256 master clocks, and lasts
  4224 [ANO]; `$4016` bit 0 must be low for it to work [SDW].

**DMA** [FS, ANO]: eight channels, each a control byte (direction, fixed
or stepping A address, one of eight transfer patterns over one to four
B registers), a B address, a 24-bit A address and a 16-bit count. A
general transfer stops the processor, costs 8 master clocks per byte
plus 8 per channel plus a start-up alignment, and runs channels in
order.

> **Corrected.** "Plus a start-up alignment" was a third of it. [ANO
> "DMA"]: after the write to `$420B` the processor gets **one more
> cycle**; then the transfer waits one to eight master clocks for the
> count since reset to be a multiple of eight; then **eight for the
> whole transfer**, eight per channel and eight per byte; then it waits
> again, for a whole number of *processor* cycles — of the length of the
> cycle about to run — to have passed since the processor stopped, and
> that wait is never zero. `cpu5a22` does exactly that, and
> `tests/snes.rs` holds it to the arithmetic. One channel and six bytes
> stop the processor for 112 master clocks where "8 per byte plus 8 per
> channel" says 56.

Also from the re-reading: the A address steps inside its bank; a count
of zero is 65536; a transfer cannot reach `$2100–$21FF` or
`$4000–$43FF` on the A side and reads `$FF` there [FS "Open Bus for
DMA"] (that section says `$4210–$421F` can be read by a transfer;
`cpu5a22` does not let it).

**HDMA** runs the same channels from a table, one entry per
scanline, in the horizontal blanking of each visible line, with a
direct and an indirect table form and a repeat flag in the line count.
**Built** (3 December 2026), from [ANO]'s account of it, re-read then:
at H = 6 of line 0 each channel set in `$420C` takes its table address
and reads its first line counter (and, indirect, its first pointer);
at H = 278 of every line outside the vertical blank each channel still
alive moves one unit if its "do transfer" is set, counts the line, and
reads its next entry when the count's low seven bits reach zero, a
zero entry ending it for the frame. The stop is 18 master clocks and 8
for each byte moved, each table byte read and each channel's line
step. Two things are not as [ANO] has them and are stated in the RTL:
the processor is not re-synchronised afterwards, and the last channel
of a line reading a zero entry for an indirect table reads both bytes
of the pointer after it.

### 3.3 Bus B: `$2100–$21FF`

Eight address bits and eight data bits, shared by the picture unit
(`$2100–$213F`), the audio ports (`$2140–$2143`, mirrored through
`$217F`) and the work RAM's serial access port (`$2180–$2183`). During
DMA it is driven *together with* bus A — one is read while the other is
written — which is the reason it is a separate bus at all.

```text
b_addr[7:0], b_dout[7:0], b_din[7:0], b_rd, b_wr
b_valid             out   this cycle, or this DMA byte, is on bus B
```

As `cpu5a22` drives it (names from its side: `b_dout` is what it
writes). A processor access to `$2100–$21FF` of banks `$00–$3F` and
`$80–$BF` strobes `b_rd` or `b_wr` in the same system clock as `a_rd`
or `a_wr`, and `b_din` is taken at the edge that ends the strobe, so a
register's read data must be a function of `b_addr` — which is what
§3.4 promises. `b_valid` was **added**: it is high for the whole of
such a cycle, so that a board can steer a memory's address (work RAM
behind `$2180`) before the strobe arrives.

"Driven *together with* bus A" is nearly right. In a DMA byte's eight
master clocks `cpu5a22` strobes the **source** bus in the seventh and
the **destination** in the eighth, with the byte in a register between
them. Strobes on one bus are never closer than eight master clocks.
The part has one data bus and no register; no program can tell.

### 3.4 `ppu5c77`

**State: steps 4, 6 and 11 of §7 are built** —
[`ip/video/ppu5c77`](../ip/video/ppu5c77): the counters and blanking,
the whole register port with its three memories, the backgrounds of all
eight modes with offset-per-tile, direct colour, the mode 7 matrix and
EXTBG, the 512-dot modes and pseudo-hi-res, interlace where it changes
the picture, mosaic, sprites with their two limits and flags, the two
windows, the main and sub screens and colour math. Not built: `$2134–6`
showing mode 7's products while it draws, and the behaviours its README
lists as not reproduced.
Everything in this section was **re-read** against [FS] and [ANO] on 2 December 2026 while
that was written. Re-read is not measured: it means the sentence now
says what the documents say, and the corrections below are where it did
not.

```text
clk, rst_n
dot_en              in    one pulse per dot, at least sixteen clocks apart
dot_long            out   this dot is six master clocks long, not four
interlace           out   $2133 bit 0: `field` says which half-lines
b_addr[5:0], b_din[7:0], b_dout[7:0], b_rd, b_wr     registers $2100–$213F
b_oe                out   the unit drives the bus when this address is read
wrio7               in    bit 7 of $4201, from cpu5a22: gates the counter latch
h[8:0], v[8:0], hblank, vblank, field                 out, to cpu5a22
pix_valid, pix_x[8:0], pix_y[8:0], pix_rgb[14:0]      out, to the frame buffer
hires                                                  out: this pixel is one of 512
```

**How a consumer gets 512 pixels a line.** Two pixels per dot, on the
same port:

| | `hires` low | `hires` high |
|-|-------------|--------------|
| `pix_valid` | one clock a dot | two clocks running a dot |
| `pix_x` | 0–255 | 0–511: 2x, then 2x + 1 |
| which pixel | the picture | the **sub** screen's at even `pix_x`, the **main** screen's at odd |
| when | 20 clocks after `dot_en` | 20 and 21 clocks after |

`hires` is valid with `pix_valid` and is the same for every pixel of a
line unless a program changes mode in the middle of one. It is high in
modes 5 and 6 and whenever `$2133` bit 3 (pseudo-hi-res) is set.
**Nothing changes while it is low**, so a board wired before it existed
is still right for every 256-dot mode. A board that has only 256
columns writes when `!hires || pix_x[0]`, at column
`hires ? pix_x[8:1] : pix_x[7:0]`, and has the main screen — which is
the whole picture of a pseudo-hi-res program that only wanted its two
screens blended by a blurry television, and every other column of a
mode 5 one.

For the lines: `pix_y` is always the line, 0–223 (238). When `interlace`
is high a frame is one of two fields and `field` says which; in modes 5
and 6 the field's lines are then the half-lines `2 * pix_y + field`, and
a consumer that wants 448 lines writes them there. In every other mode
interlace changes nothing that is drawn except, with `$2133` bit 1,
sprites.

Four ports were **added to the contract** as the unit was built —
`interlace` with the 512-dot modes, the rest with the first slice — and
each is something the plan had not seen it needed:

- **`dot_long`.** The unit owns the H counter, and which dot is long
  depends on it, so the unit cannot be handed finished dots by something
  that does not know where the line is. Whoever divides the master clock
  into `dot_en` — the board — counts four master clocks, or six while
  `dot_long` is high. A board that ignores it gets lines of 1360 master
  clocks, which is a console 0.3 % fast and nothing worse.
- **`wrio7`.** The counter latch at `$2137` works only while bit 7 of
  the processor chip's I/O port is high, and that bit falling is itself
  a latch [FS "SNES PPU Timers and Status"]. The bit lives in `cpu5a22`
  (`$4201`). Tie it high without one.
- **`b_oe`.** Most of the unit's registers are write-only and a read of
  one returns whatever was last on the *processor's* bus [FS "PPU Normal
  Open Bus"], which the unit never sees. §8 says open bus is not
  modelled until a test needs it; this wire is so that `cpu5a22` can
  model it when one does, without a second decode of the register map.
  The unit's own two open-bus latches are inside it.

The bus port's timing, which §3.3 leaves open: `b_wr` and `b_rd` are
strobes one clock long with `b_addr` (and `b_din`) valid; `b_dout` is a
function of `b_addr` and registers at all times, so it is valid in the
clock of `b_rd`, and a read's side effect happens at the edge that ends
the strobe. Strobes at least four clocks apart; a 5A22 cycle is 24.

`pix_x` is the dot minus 22 and `pix_y` the line minus 1, so the first
pixel of a frame is 0, 0. `pix_valid` is high for one clock, **twenty
clocks after the `dot_en` of its dot** — so with dots of sixteen clocks
it arrives four clocks into the next dot, and `pix_x` and `pix_y` are
that pixel's own and not the counters'. (It was fourteen clocks with
modes 0 and 1 alone and fifteen with sprites. Offset-per-tile needs
three reads in a chain — BG3's entry, then the map, then the character —
and a dot's reads now take thirteen clocks of its sixteen; the colour
look-up moved out behind them. The sixteen-clock minimum did not move.) With the display forced blank the
pixels still come, black.

Memories the package holds [FS "SNES Memory"]: **64 KiB of VRAM** (two
32 KiB halves, addressed as 32 K words), **544 bytes of OAM** (128
sprites × 4 bytes, plus 32 bytes of ninth X bits and size bits), **512
bytes of CGRAM** (256 colours × 15 bits).

The raster [ANO `timing.txt` "S-PPU", FS "SNES Timing H/V Counters"]:
**340 dots** to a line, numbered 0–339, of four master clocks each
except dots **323 and 327, which are six**, so **1364 master clocks per
line**. 262 lines to an NTSC frame and 312 to a PAL one. Without
interlace, line 240 of every other NTSC frame (the one whose field flag
reads 1) has no long dots and is 1360. With interlace the frame whose
field flag reads 0 has one line more, and on a PAL machine line 311 of
the other has 341 dots. Pixels on dots 22–277 of lines 1–224, or 1–239
with overscan; line 0 is drawn by nobody. The horizontal blank runs from
dot 274 to dot 1, the vertical from dot 0 of line 225 (240) to dot 0 of
line 0, and the field flag turns over at dot 1 of line 0.

> **Corrected.** This paragraph said "340 dots of four master clocks to
> a line, with two dots one master clock longer, so 1364". That does not
> add up — 340 × 4 + 2 is 1362 — and it was the arithmetic that gave it
> away before the source did: [ANO] has "dots 323 and 327 are 6 master
> cycles instead of 4". It was written from memory, where "two dots are
> longer" had survived and by how much had not. [FS] words the same
> thing a third way ("340 dots, four dots are 5-cycles long") in one
> table and lists 323 and 327 as "seen as long" six times out of four in
> another; the unit follows [ANO], and only the total is common to all
> three.
>
> It also said `dot_en` is "every fourth master clock", which the two
> long dots make untrue, and which is why `dot_long` exists.

Function, in the order §7 builds it: the register file and the three
memories' access ports with their latches and increment modes; **modes 0
and 1** (two-bit and four-bit-per-pixel tiled backgrounds, 8 × 8 and
16 × 16 tiles, 32 × 32 to 64 × 64 maps, scroll, per-tile priority and
palette and flips); **sprites** (two sizes chosen from eight pairs, 32
per line and 34 tiles per line with the range-over and time-over flags,
priority rotation); **main and sub screen** with **colour math** (add or
subtract, halve, fixed colour, per-layer enables); the two **windows**
with their four combining logics per layer and the colour window;
**modes 2, 4 and 6** (offset-per-tile), **mode 3** (eight bits per pixel
and direct colour), **modes 5 and 6** (hi-res: 512 dots, main and sub
screen interleaved); **mode 7** (one 128 × 128 map of 8-bit tiles under
an affine matrix with signed 16-bit coefficients, wrap or
transparent-outside, EXTBG); **mosaic**; **interlace** and
pseudo-hi-res; and the multiplier at `$2134–$2136`, which is mode 7's
own and is exposed to programs.

**Where the documents disagree or stop**, found while building the first
slice. Each is a choice the unit makes, stated in its source, and none
is measured:

- **The scroll registers' latch.** [FS] and the wiki's "Backgrounds"
  page: one previous-byte latch shared by all eight registers, and a
  horizontal register's low three bits come from its own bits 10–8.
  anomie's `regs.txt`: two latches, the second shared by the four
  horizontal registers. They agree whenever a register is written twice
  in a row, which is what programs do. The unit takes the first, and so
  holds eleven bits of a ten-bit scroll value.
- **The OAM address reload outside the vertical blank's first dot.**
  [FS]: leaving forced blank during the first line of the blank reloads
  it. [ANO]: any write to `$2100` on that line while blanked does; and,
  as a report, any 1-to-0 of bit 7 anywhere. The unit takes [FS]'s.
- **What drawing does to the OAM address.** Both say it is destroyed and
  neither can say how. The unit leaves it alone.
- **When the memories are shut.** [FS] says VRAM, OAM and CGRAM are
  accessible only in the blank or forced blank, then describes programs
  writing CGRAM in the horizontal blank. The unit drops VRAM writes on
  any line from 0 to the blank with the display on, and takes OAM and
  CGRAM writes at any time.
- **The fetch pipeline.** [ANO `timing.txt`] has the part reading two to
  three tiles ahead of the pixel it outputs, marked as conjecture. The
  unit reads each dot's tiles in that dot — sixteen system clocks are
  time for eight reads — so a register written mid-line takes effect at
  the next dot and not some dots later. A write in the horizontal blank
  is the same either way.
- **Master brightness** is `(N + 1) / 16` with `N = 0` black [FS]. The
  part applies it in its converter; the unit applies it to the five
  bits and keeps five.
- **When sprites are read.** [FS] gives the dot the range flag goes up —
  line Y, dot twice the sprite's place in the scan — and the unit looks
  at one sprite every two dots from dot 0 accordingly, for the line
  after. When their *tiles* are read neither document knows ([ANO]
  guesses the horizontal blank). The unit starts at dot 278 and is done
  within forty dots; `$2101`, OAM or VRAM changed in that time changes
  the next line's sprites in a way that is the unit's own. The
  time-over flag goes up at dot 0 of the line the tiles were for, which
  is [FS]'s.
- **Which tiles go missing past 34.** [ANO]: tiles are loaded from the
  last sprite in range back to the first, so the ones dropped belong to
  the sprites *in front*. The unit does that. It also means the first
  sprite is on top simply by being drawn last.
- **The first sprite under `$2103` bit 7** is the one the OAM address
  points at. On the part drawing disturbs that address, and [ANO]
  describes a further oddity when it is left in the middle of a sprite;
  neither is reproduced.
- **Sprites for a line that is not drawn.** Whether the last drawn line
  looks at sprites for the first blank one, and can set a flag doing so,
  the documents do not say. The unit does not.
- **Colour math and priority.** [FS] says math happens "only if the
  front-most sub screen pixel has same or higher (XXX or is it same or
  lower -- or is it ANY priority?) priority than the main screen pixel".
  [ANO] has no such condition. The unit has none.
- **Offset per tile.** [ANO] gives it twice, as prose — number the
  layer's visible tiles from 0, tile *n* takes BG3's entry *n* − 1 — and
  as a formula that rounds the screen position, with "hopefully these
  calculations are right" beside it. They differ whenever the layer's
  fine scroll is not zero. The unit takes the prose. [FS] says only
  "under construction, see anomie".
- **Mode 7's arithmetic.** [ANO]'s formula; [FS] has the same thing
  with one visible difference, whether `A*x` loses its low six bits,
  which cannot change the pixel. How wide the part's sums are neither
  says; the unit keeps them whole.
- **Mosaic's lines.** Counted from line 1 at dot 0 of each line, and a
  block is finished at the size it began with [FS]. [ANO] restarts the
  count when `$2106` is written and marks that doubtful.
- **Lines of 512 dots.** [ANO]: the sub screen's pixel has done to it
  what was done to the main screen's pixel on its left, and what
  happens to the first of a line "is unknown" — the unit does nothing
  to it. [FS]: where the sub screen is empty that pixel is CGRAM 0 and
  not the fixed colour — taken. [FS] also says modes 5 and 6 "don't
  support screen addition/subtraction", which [ANO]'s account
  contradicts; the unit follows [ANO]. And [FS] reports "an odd glitch"
  of the windows at 512 dots without saying what it is.
- **Which field is which.** In modes 5 and 6 under interlace, and for
  sprites under `$2133` bit 1, the unit shows the second half-line (or
  row) of each pair when the field flag reads 1. [ANO] says the flag
  "indicates" which; neither says how.
- **`$2134–6` during mode 7.** [FS] lists which matrix product the
  three registers show at which half-dot of a line. The unit has no
  half-dots and does not place a read within a dot, so this is **not
  built**: the registers always read A times the high byte of B.
- **Halving.** Both documents: not when the main pixel was clipped to
  black, and not when the fixed colour is standing in for a sub screen
  that had nothing on it; but the fixed colour *is* halved when `$2130`
  bit 1 selects it outright. The unit does that.

### 3.5 `snes_apu`: `spc700` + `sdsp`

```text
clk, rst_n
aclk_en             in    one pulse per 2.048 MHz: the audio oscillator ÷ 12, §4
port_addr[1:0], port_din[7:0], port_dout[7:0], port_rd, port_wr   $2140–$2143
audio_valid, audio_l[15:0], audio_r[15:0]                          32 kHz, signed
dsp_overrun         out   the DSP was asked for a sample before it had finished one
```

*`dsp_overrun` was added when the DSP was built; the rest is as first
written.* The four ports are the only connection to the rest of the console: four
bytes written by the main processor and read by the sound processor at
`$F4–$F7`, and four the other way. They cross from the master-clock
domain to the audio one; on one FPGA clock that is a register, not a
synchroniser.

As built, and what `cpu5a22` may rely on:

- **`port_wr` is a strobe one system clock wide** with `port_addr` and
  `port_din` valid in that clock; the byte is in the module's register
  at the next edge. `port_dout` is a combinational function of
  `port_addr` and four registers, valid in the clock it is asked in.
  `port_rd` is accepted and unused: a read changes nothing.
- **What the main processor writes reaches the sound processor up to
  one `aclk_en` interval later** (about 0.5 µs): the sound processor is
  shown the four bytes as they stood at the audio clock between two of
  its cycles. That register is what lets the sound processor's paths be
  multicycle paths (below), and no program can see it — the two
  oscillators of a console are not locked.
- `audio_valid` pulses once for every 32 sound-processor cycles —
  32 kHz — with a sample on `audio_l` and `audio_r` that stays until
  the next. They are the DSP's samples; the console's amplifier inverts
  them and this does not.
- **`aclk_en` must not be high in two clocks running**, and the DSP
  needs it far slower than that: it works a sample out in up to 649
  clocks (*measured*, over the model's scenarios; not a bound) and is
  kept off the RAM in two clocks of every processor cycle. A sample is
  64 `aclk_en`; at the planned clock that is about 2 700 clocks, which
  is plenty, and `dsp_overrun` says so if it ever is not. The parameter
  `DSP = 0` builds the module without it.
- **A timing constraint the board must give.** `spc700` routes at
  11.49 ns against the 11.64 ns clock of §4, alone; inside this module,
  behind the RAM's output multiplexer, it does not meet one period. It
  does not have to: it takes a cycle once in about 84 clocks. The board
  says so with `set_multicycle_path 4 -setup -to <the apu>.u_cpu.*`;
  `ip/audio/snes_apu/README.md` has the arithmetic and the flow's own
  estimate with and without it. `sdsp` has no such excuse — it works
  every clock — and is timed at one period.

**`spc700`** is a processor package like `mos6502`: 16-bit address, 8-bit
data, one cycle per enable, A, X, Y, SP, PC and a status byte with a
direct-page flag that moves page zero to page one. 256 opcodes, no
undefined ones. It runs at **1.024 MHz**: one cycle per two `aclk_en`.
Built; its port, which `snes_apu` is written against:

```text
clk, rst_n
ce                  in    a cycle ends at an edge where it is high
addr[15:0], dout[7:0], din[7:0]
rd, we              out   this cycle reads; this cycle writes; neither: a wait
sync                out   this cycle fetches an opcode
sleeping, stopped   out   SLEEP or STOP has been executed
```

*This paragraph used to say "every SPC700 cycle is a bus cycle, the
part has no cycle without one [ANO `spc700.txt`]". That was a quotation
from memory and the vectors do not bear it out as written:* of the
1 182 940 cycles the SingleStepTests suite records, 195 940 are of a
kind it calls `wait`, with no address and no byte (*measured*, by
counting them). Whether the part idles in those cycles or reads from an
address the suite's authors did not record is **not known here**; the
core transfers nothing in them, and `rd` and `we` are both low. It
matters to `snes_apu` in one place: the timer outputs at `$FD–$FF`
clear when read, and a wait does not read them.

**The module around it** [FS "APU"]: 64 KiB of RAM; **three timers** —
two counting at 8 kHz and one at 64 kHz, each an 8-bit divider feeding a
4-bit counter that clears on read; the control register at `$F1` (timer
enables, port clears, boot ROM enable); the DSP's address and data at
`$F2`/`$F3`; and the boot ROM overlaid on `$FFC0–$FFFF` while its enable
bit is set, with writes passing through to the RAM underneath.

*Re-read against the SNESdev wiki's "S-SMP" page and the head of
Fullsnes's I/O map on 2 December 2026, and built so:* `$F1` bit 7 maps
the ROM, bit 5 clears what the main processor sent to ports 2 and 3 and
bit 4 to ports 0 and 1, bits 2–0 enable the timers, and an enable going
from 0 to 1 clears that timer's count and output. `$F1`, `$FA–$FC` and
`$F0` are write-only and read zero; the outputs at `$FD–$FF` are four
bits. Writes to every address, the registers included, also reach the
RAM. **Two things the sources disagree on or do not say:**

- The value of `$F1` at reset is `$B0` in the wiki and `$80` in
  Fullsnes. They differ only in the two port-clear bits, which are
  momentary, so the state is the same: ROM mapped, timers off, ports
  clear. That is what is built.
- **The timer's stages** — a divider that ticks at 8 or 64 kHz, a count
  that returns to zero at the target with zero meaning 256, a four-bit
  output. *This item used to say the Fullsnes section was not re-read
  and the rule was from memory. It has been read since ("SNES APU
  SPC700 I/O Ports", 2 December 2026):* Fullsnes gives the divider as
  "01h..FFh = divide by 1..255, or 00h = divide by 256" and the output
  as four bits "reset to 0 after reading", which is what is built and
  what the test holds it to. So **zero means 256 is quoted, checked
  against the page**; that the count sits between a free-running
  divider and the output is still this page's reading of two sentences.
  What happens when a tick and a read of the output land in one cycle
  is in neither source: here the count is kept.
- **A disagreement found by that re-reading, and left as built.** The
  wiki says a timer's count and output are cleared when its enable bit
  goes *from 0 to 1*. Fullsnes says of the bit "0 = Disable, set
  TnOUT = 0 & reload divider": cleared when it is *disabled*. Both give
  a timer that starts from zero; they differ in what a program reads
  from the output of a timer it has just stopped — the old count by the
  wiki, zero by Fullsnes. The wiki's is built. Nothing here measures
  which is right.
- Fullsnes also says of `$F1` that "on power on or reset, it seems to
  be set to B0h" in the register's own section, against the `$80` of
  its summary table; the wiki has `$B0`. The state is the same either
  way, as above.
- Fullsnes speaks of the processor's "internal cycles (those that do
  not access RAM, ROM, nor I/O)", which is the nearest thing in the
  documentation to the *wait* cycles the single-step vectors record
  (above). It counts them differently from the vectors — it calls the
  second cycle of a NOP internal, and the vectors record a read there —
  so it does not settle what the bus does in one.
- `$F0` (TEST) is not built.

**`sdsp`** [ANO `apudsp.txt`, FS "DSP"]: 128 registers; **eight voices**,
each decoding **BRR** — nine-byte blocks of a header (shift, filter 0–3,
loop and end flags) and sixteen 4-bit samples through one of four
second-order filters — and resampling by a 14-bit pitch through a
**four-point Gaussian interpolation** from a 512-entry table; an
envelope per voice in **ADSR** or **gain** mode (direct, linear and
exponential rise and fall, on a shared 30-step rate table and counter);
**pitch modulation** by the previous voice; a 15-bit LFSR **noise**
source; per-voice left and right volume, master volume, mute and reset
flags; and the **echo**: a ring buffer in the sound RAM itself up to
240 ms long, an eight-tap FIR, feedback and its own volume. One output
sample every 32 sound-processor cycles — **32 kHz** — produced by a
fixed 32-step schedule that visits the voices in order; the schedule is
what a cycle-accurate S-DSP reproduces.

*Built, re-reading Fullsnes's DSP sections and the wiki's "DSP
envelopes" (2 December 2026), with these corrections to the paragraph
above:*

- **"A shared 30-step rate table" is 32 rates**, of which rate 0 never
  steps and rate 31 steps every sample; the periods run 2048, 1536,
  1280, 1024 … 5, 4, 3, 2, 1, and the counter they share goes round in
  30 720 samples. "30-step" was a slip of memory for that number.
- **"Second-order filters"** is right of filters 2 and 3; filter 1 uses
  one sample before and filter 0 none.
- **The 32-step schedule is not reproduced**: `sdsp` reads each
  register when it reaches its voice. So it is not the cycle-accurate
  S-DSP this paragraph ends on, and its README says what a program
  would have to do to see the difference. *(This item also said the
  echo was not built. It is now.)*
- anomie's `apudsp.txt` was **not** read; what was built is from the
  other two sources. *That was so for the first build. It has been read
  since — the revision with jwdonal's notes, 28 September 2015 — and
  the next list is what came of it.*

**Where anomie's document disagrees with what had been built**, each
with what was done and why. "Fullsnes" below is what the first build
followed.

*Changed to anomie's reading:*

1. **Key off and key on.** Built first: key off held between polls and
   applied after a key on, so a voice keyed on under a key off stayed
   silent even when the key off was lifted before the next poll. Both
   documents list the order — soft reset or key off, then key on — and
   both give that case as one that plays. *The first build was wrong
   against both; it was a slip, not a reading.* Now: key off acts only
   at a poll, before the key on of the same poll.
2. **The samples after a key on.** Built first: silence from the sample
   the key on is seen in, the directory read when the first block was
   fetched, the first heard sample one step of pitch in. anomie counts
   them out: the sample the key on is seen in is still the old voice;
   five silent ones follow; the start address is read in the first; the
   envelope begins to move in the fifth; the sixth is heard, at
   position zero. Built so now. Fullsnes says only "5 'empty' samples",
   which this does not contradict.
3. **The envelope's four steps.** anomie has a value computed *every
   sample* and used four ways in order: applied if the rate is due;
   decay to sustain; attack to decay; kept for the bent rule.
   - *Attack to decay* when that value is past `$7FF` before limiting
     (or negative). Fullsnes says "at level ≥ `$7E0`". Computed every
     sample, the two are the same event — `$7E0 + 32` is the first
     value past `$7FF` — one sample apart from how it was first built,
     which changed phase in the sample the envelope reached `$7E0`.
   - *Decay to sustain* when the envelope's top three bits **equal**
     the level. Fullsnes: "at level ≤ boundary". They differ for an
     envelope already below the level's band, which by anomie never
     leaves decay. Built: equality — it is stated twice and as bits.
   - *Bent increase* by the value computed the sample before, not by
     the envelope. Both documents say so (Fullsnes in its "Misc Notes");
     the first build compared the envelope. At a rate that steps every
     second sample the two take different increments near `$600`.
4. **Pitch modulation** does not apply to a voice playing noise (anomie;
   Fullsnes is silent), and the limit is on the *position* — `$7FFF`,
   seven samples and a fraction into its group — where the first build
   limited the step to `$3FFF` on Fullsnes's "cropped somewhere".
5. **Products wrap.** A sum times the master volume, the filter's
   output times the echo volume or the feedback: sixteen bits, not
   saturated (anomie's casts; Fullsnes's "-128 causes multiply
   overflows"). The first build saturated the master volume's product.
6. **The echo filter's output has its low bit cleared** before it is
   used (anomie). Fullsnes clears a bit only of what is written back.
   Built: anomie's, which includes Fullsnes's.

*Left as built, against anomie:*

7. **How the interpolation rounds.** anomie: each product `>> 11`, the
   first three wrapping at fifteen bits, the fourth saturating at
   fifteen. Built (Fullsnes): each `>> 10`, wrapping and saturating at
   sixteen, the result halved. The same arithmetic one bit apart; the
   results differ by a unit or two in the last place. **Neither is
   measured and the choice is arbitrary**: Fullsnes's stays because it
   is built and tested, not because it is likelier.
8. **A voice's volume.** anomie: `(S * VOL) >> 7` and then a zero bit
   appended. Built (Fullsnes): `(S * VOL) >> 6`. They differ in the low
   bit of every voice's contribution. As 7: arbitrary, and said so.
9. **When BRR is decoded.** anomie: four samples at a time into a ring
   of twelve, three groups filled in the silence after a key on. Built:
   one sample when the interpolation first needs it, three ahead of the
   position. The samples heard are the same; what differs is *when a
   block's header is met* — the part sets ENDX, and silences a voice at
   an end without a loop, up to about eight samples sooner than this
   does — and the filter's history at a key on, which anomie takes from
   the ring's physical end and this takes from the last two samples
   decoded. **This one is a known shortfall, not a judgement**: anomie's
   is the more detailed account and the ring was not built.
10. **When ENDX is set.** anomie says both "when the block is complete"
    and "at the START of decoding the BRR block, not at the end".
    Built: at the start, which is also Fullsnes's.
11. The 32-step schedule, the two possible phases of the key on poll
    against the timers, and the steps at which ENVX, OUTX and ENDX
    become readable: not built, as before.

*Agreed, and so now quoted twice:* the BRR filters to the bit, shifts
13 to 15, the rate table and its offsets, the noise generator, FLG
acting as `$E0` after reset, the echo's eight taps with only the last
addition saturating, ESA used a sample late and EDL taken at the
ring's start.

The Gaussian table is 512 numbers the part contains. They are
*data about* the part, published in every one of the sources above; the
plan was to generate them from a closed form if one reproduces all 512
exactly and to commit the table as measured data otherwise, saying
which. **Done: no closed form was found, and the table is committed as
data** (`ip/audio/sdsp/rtl/sdsp_gauss.v`, the entries as Fullsnes
prints them, *checked* against the page by a script). The search — a
pure Gaussian floored or rounded over a grid of widths and scales, and
one under a Hann or Hamming window — matched 28 and 181 of the 512 at
best. That is a search that failed, not a proof.

### 3.6 The cartridge, and work RAM

**Work RAM**: 128 KiB at `$7E0000–$7FFFFF`, its first 8 KiB mirrored at
`$0000–$1FFF` of banks `$00–$3F` and `$80–$BF`, and reachable a byte at
a time through `$2180–$2183` on bus B.

**The cartridge** is a board, not a package, until there are two:

```text
cart_addr[23:0], cart_din[7:0], cart_dout[7:0], cart_rd, cart_wr
cart_rom_sel, cart_ram_sel      out, from the mapper
```

> **Built otherwise** (`examples/snes/rtl/snes_main.v`, 3 December
> 2026). The mapper is inside the console and what comes out is a ROM
> port with the image's own offset on it, because the memory behind it
> is an SDRAM that takes its time and is addressed by offset:
>
> ```text
> cart_hirom, cart_rom_mask[21:0], cart_ram_en, cart_ram_mask[14:0]   in
> rom_addr[21:0], rom_rd          out   read the byte at this offset
> rom_data[7:0], rom_ready        in    it is here, and stays until the next rom_rd
> rom_late                        out   sticky: a byte was taken before it came
> rom_quiet                       out   no rom_rd for twelve clocks: refresh now
> ```
>
> The map is an input and not the parameter this section's third
> bullet promises, so that a board can set it per image; it is still
> not read from the header by the console. Battery RAM is 32 KiB of
> block RAM inside the console. **The processor is not made to wait**
> (the owner's decision): §5 has what that asks of the memory and what
> an SDRAM gives.

- **LoROM** [SDW "Memory map"]: 32 KiB pages at `$8000–$FFFF` of each
  bank; address line 15 is dropped, so ROM offset = `{bank[6:0],
  addr[14:0]}`. Battery RAM at `$70–$7D:$0000–$7FFF`.
- **HiROM**: 64 KiB pages filling banks `$C0–$FF`, their upper halves
  mirrored at `$00–$3F:$8000–$FFFF`; offset = `{bank[5:0], addr[15:0]}`.
  Battery RAM at `$20–$3F:$6000–$7FFF`.
- The header at ROM offset `$7FC0` (LoROM) or `$FFC0` (HiROM) names the
  mapping, the sizes and the checksum; the board reads the mapping from
  a parameter, not from the header, so that a wrong header cannot
  silently choose.
- **Out of scope**: ExHiROM and ExLoROM (more than 4 MiB), and every
  enhancement chip — SA-1, Super FX (GSU), DSP-1/2/3/4, ST-010/011/018,
  S-DD1, SPC7110, Cx4, OBC-1, S-RTC, the Satellaview and Sufami Turbo
  adapters, the Super Game Boy. Each is a second processor or a
  decompressor with its own documentation problem, and several carry
  copyrighted programs (§1). *Whether any is ever in scope is the
  owner's decision (§9).*

### 3.7 The sound processor's loader

What the main processor sees [FS "APU boot ROM", SDW]: after reset the
ports read `$AA`, `$BB`; the main processor writes a destination
address to ports 2–3, a non-zero byte to port 1 and `$CC` to port 0, and
waits for port 0 to echo it; then for each byte, the byte to port 1 and
an incrementing counter to port 0, waiting for the echo; a write to
port 0 that jumps the counter by two or more with port 1 non-zero
starts another block at the address in ports 2–3, and with port 1 zero
jumps to that address.

*Re-read against the SNESdev wiki's "Booting the SPC700" on 2 December
2026, which adds two things this paragraph did not have:* the value
that starts another block or the jump must be **at least two more than
the last index written, and not zero**; and each block's index starts
again at zero. Fullsnes adds that the original clears `$02–$EF` of page
zero and leaves the entry address at `$00`–`$01`.

**Built**: [`examples/snes/sw/ipl.s`](../examples/snes/sw/ipl.s), 62
bytes, assembled by `tests/ip_snes_apu.rs` into
`ip/audio/snes_apu/rtl/snes_apu_ipl.v`. It was written from the
description above and from nothing else; the original's bytes and its
listing were not looked at. It sets the stack pointer to `$EF`, clears
`$01–$EF`, and jumps with A = 0, X = 0, Y = the last value echoed. The
stack pointer value is **from memory of the documentation and was not
re-read**; a program that relies on it is relying on that memory.

A loader that does this — written from that description, sixty-four
bytes or fewer so that it fits the same window — is functionally
compatible with every program that uses the handshake as documented. It
is **not** byte-identical, so a program that reads the ROM's bytes, or
jumps into the middle of it, or depends on the registers it leaves
behind, will differ. Those dependencies are reported to exist [SDW];
how many programs have them is not known here.

**Driven by `cpu5a22`, 3 December 2026.** Until then the loader had
only met a main processor played by a test. In
`the_main_processor_uploads_a_sound_program_and_talks_to_it`
(`tests/snes.rs`) a 65C816 program written from the paragraph at the
head of this section runs on the real `cpu5a22` in `snes_console`,
uploads nineteen bytes to the real `snes_apu`, starts them, and
converses with the program it started — at the planned ratio of the two
clocks. **Nothing disagreed**: the program and the loader were written
by different hands from this one description and met without a change
to either. That makes the description self-consistent; it is still not
a console.

### 3.8 `snes_console`: what a board gets

[`examples/snes/rtl/snes_console.v`](../examples/snes/rtl/snes_console.v)
is the three packages and `snes_main` (work RAM, cartridge, controllers,
the bus B decoder) on one clock. Its ports are the contract with a
board top, which is in another repository:

```text
clk, rst_n
hold                in    high: everything is held in reset (a ROM is loading)
mclk_en             out   the clocks that are master clocks
joy1[11:0], joy2[11:0]    in    {B, Y, Select, Start, Up, Down, Left, Right, A, X, L, R}
vid_valid, vid_x[8:0], vid_y[8:0], vid_rgb[14:0]      one clock a pixel; {b, g, r}
vid_hblank, vid_vblank    out   the machine's own flags
vid_hsync, vid_vsync      out   this console's choice: dots 290-314; three lines of the blank
vid_frame           out   one clock at dot 0 of line 0
audio_valid, audio_l[15:0], audio_r[15:0]             32 kHz, signed
uart_tx             out   the TEST register at $3000
cart_*, rom_*             the cartridge: §3.6
save_addr[14:0], save_we, save_din[7:0], save_dout[7:0], save_dirty
                          battery RAM for the board to keep, while hold is high
```

The pixel's place and colour are taken **together at `vid_valid`**,
which comes some clocks after its dot. `clk` is four times the master
clock and the console divides it; §4 has what frequency that is.

## 4. Clocking: one FPGA clock, and enables

As in the NES example ("Clocking: one clock for the whole design"),
there is **one clock** and everything below it is an enable. The real
machine has two unrelated oscillators:

| Oscillator | Frequency | What it runs |
|-----------|-----------|--------------|
| master (NTSC) | 21.477272 MHz = 945/44 MHz [FS] | processor cycles of 6, 8 or 12 master clocks (3.58, 2.68, 1.79 MHz); a dot every 4 (5.37 MHz) |
| master (PAL) | 21.281370 MHz [FS] | the same ratios |
| audio | 24.576 MHz ceramic resonator [FS] | ÷ 12 = 2.048 MHz to the sound module; the SPC700 at 1.024 MHz; samples at 32 kHz (÷ 768) |

**The plan**: a system clock of **four times the master clock,
85.909 MHz**, so that `mclk_en` is every fourth clock exactly and every
5A22 cycle and every dot is a whole number of system clocks. The
processor's fastest cycle is then 24 system clocks long, which is what
makes an SDRAM read inside one access possible. The period is 11.64 ns;
`w65c816` routes at **10.66 ns** on the XC7A100T at speed grade 2
(*measured* by the flow's own timing model behind a four-pin harness,
one seed, not by Vivado and not on a part —
`ip/cpu/w65c816/README.md`). That is a nanosecond of margin for the
only piece that exists, so the clock is a plan and not a promise.

**For the XC7A100T board** (50 MHz in), as `snes_console` is built:

- The console wants **85.909 MHz** — 945/11 — and divides by four
  itself. From 50 MHz that is exact in one MMCM: multiply by 23.625,
  divide by 13.75 (a VCO of 1181.25 MHz; the arithmetic is DS181's
  ranges for a -2 part, *quoted, not built*).
- **Nothing in the console needs that number.** Every piece counts
  master clocks, so another clock gives a console that much faster or
  slower: the sound's pitch is kept right by `ACLK_INC`, the serial
  port's rate by `CLK_DIV`, and the picture goes through the board's
  frame buffer whatever its rate. What it needs is **at least four
  clocks to a master clock** (the picture unit's sixteen to a dot) and
  a period the logic meets: the three packages' estimates behind
  harnesses are 10.85, 9.67 and 10.52 ns, the last with the sound
  processor's multicycle exception. The console as a whole has not been
  placed and routed.
- **The whole console routes at 10.80 and 10.57 ns on two seeds**
  (3 December 2026, the flow's own model; `examples/snes/README.md` has
  the table), against 12.0 ns at 83.333 MHz and 11.64 ns at 85.909 MHz,
  with two multicycle exceptions a board top carries over. It was
  15.45 ns before the processor chip's bus went through a register.
- So **83.333 MHz — half of a 166.67 MHz the board already makes for
  its SDRAM — is a console 3.0 % slow** (58.3 frames a second) with its
  sound at the right pitch (`ACLK_INC` = 412317), and has the SDRAM
  controller's clock at exactly twice the console's. Whether 3 % matters
  is the owner's call; nothing here measures a program that minds.

`aclk_en` (2.048 MHz) comes from a **phase accumulator** on the same
clock: add a constant each system clock, pulse on carry. The two
oscillators of a real console are not locked, so no fixed ratio is
"right" and an enable that jitters by one system clock (11.6 ns in
488 ns) is a smaller error than the resonator's own tolerance. The
increment is a parameter: consoles are reported [SDW] to run their audio
a little fast of nominal, near 32 040 Hz, and a few programs are
sensitive to the ratio.

**Video is decoupled by a frame buffer**, as `nes_video.v` does it: the
picture unit writes 15-bit pixels at its own dot rate and the monitor's
raster reads them at its own. That costs memory (§5) and buys freedom
from the 60.0988 Hz / 15.7 kHz timing no monitor accepts. Whether the
system clock is 85.909 MHz from a PLL with the video clock derived
separately, or a video-friendly clock with `mclk_en` from a second phase
accumulator, depends on the board and its PLLs and is **open** (§9); the
second is easier to build and makes every processor cycle jitter by a
system clock, which no program can observe but a cycle-exact trace
comparison can.

## 5. Memory, against the boards this repository targets

What the console needs [FS], before any frame buffer:

| Memory | Size | Notes |
|--------|------|-------|
| work RAM | 128 KiB | written every frame; read latency inside one 6-clock cycle |
| VRAM | 64 KiB | two byte-wide halves, read up to several times per dot by the renderer |
| sound RAM | 64 KiB | read by the SPC700 and by the DSP in the same sample |
| OAM, CGRAM | 544 B, 512 B | small enough for anything |
| cartridge ROM | 256 KiB – 4 MiB | 6 MiB with the extended maps, out of scope |
| cartridge RAM | 0 – 32 KiB typical | |
| frame buffer | 256 × 224 × 15 bits = 105 KiB; four times that for hi-res interlace | or line-doubling with two line buffers and no frame buffer |

**256 KiB of RAM before the cartridge.** Against that [DS]:

| Board | Part | Block RAM | Logic | Verdict |
|-------|------|-----------|-------|---------|
| Cynthion | ECP5 LFE5U-12F | 32 × 18 Kbit = 72 KiB | 12 k LUT4 | **No.** Not the three RAMs, and the NES does not fit it either. Useful for one thing: `w65c816` and a serial console, as `examples/mos6502_monitor` is — a real part running the core |
| ULX3S-class | ECP5 LFE5U-45F | 108 × 18 Kbit = 243 KiB | 44 k LUT4 | **Not on block RAM alone**: 13 KiB short of the three RAMs with no ROM and no frame buffer. A ULX3S carries an SDRAM and [`sdram_ctrl`](../ip/memory/sdram_ctrl) targets the ECP5, so it is possible in principle; but this repository's own ECP5 place-and-route knows only the 12F (*measured*: `no Project Trellis part is known for device ecp5-45f-CABGA381`), its 45F package database holds nine pins (`examples/apple2/board/ulx3s.rcf` says so), and the flow would end at a netlist for nextpnr |
| Basys 3 | XC7A35T | 50 × 36 Kbit = 225 KiB | 20.8 k LUT6 | **No** for the console: 31 KiB short before a ROM, and no external RAM on the board. Yes for milestones 1–3 of §7 with a cut-down work RAM |
| XC7A100T-FGG484 board | XC7A100T + W9825G6KH | 135 × 36 Kbit = 607 KiB, **plus 32 MiB SDRAM** | 63.4 k LUT6 | **Yes, and the only one.** The three RAMs on block RAM (256 KiB), a frame buffer (105 KiB), and the cartridge ROM in SDRAM |

So **the target is the XC7A100T-FGG484 with its SDRAM** (confirmed by
the owner, §9). The split:

- **Block RAM**: work RAM, VRAM, sound RAM, the frame buffer. All are
  read under timing the console dictates — VRAM several times a dot —
  and block RAM answers in a clock.
- **SDRAM, through [`ip/memory/sdram_burst`](../ip/memory/sdram_burst)**:
  the cartridge ROM and its battery RAM. One client port, single-word
  bursts (`cmd_len` = 0), sixteen-bit words used as two bytes. A ROM
  read has the whole of a processor cycle — at least 24 system clocks,
  279 ns — against the part's 60 ns row cycle [DS], so even a read that
  has to open a row should fit, issued when the cycle begins and held
  for `ce`. ***Measured since, in simulation, and the arithmetic was
  optimistic*** — see the paragraph after this list. *That is arithmetic, not a measurement*: the controller was
  written for 166 MHz and has not been built at this clock, a refresh
  can land in front of a read and that case has not been worked, and
  the controller itself has never run on a board (its README says so).
  So **the full console on hardware depends on a part of the library
  that is unproved on silicon**. The
  ROM is loaded into the SDRAM at power-up by something — a UART, an SD
  card, JTAG — that is also not designed.

**What the SDRAM takes, measured** (3 December 2026,
`the_snes_rom_port_meets_its_deadline` in `tests/ip_sdram_burst.rs`:
the console's ROM adapter and `sdram_burst` at 166 MHz against the
model of the part, the console at exactly half that clock). The console
does not stretch a cycle, so the ROM has 28 console clocks on an
eight-master-clock cycle and 20 on a six. A read in the open row takes
8 console clocks and in another row 10 to 12. The "279 ns against
60 ns" above counted the part's row cycle and not the controller's
arbiter, queue and capture pipeline, which are most of the eight.

> **A read that met a refresh took 22, and the fast cycle was missed
> by two clocks, once in 3000 reads.** That was the first measurement,
> and it is why three things exist: `rom_quiet`, by which the console
> says no ROM read can come for twelve clocks; `ref_hold` and
> `REF_HOLD_MAX` on `sdram_burst`, by which a client holds a refresh
> off for a bounded time; and the adapter between them. With those,
> over 3713 reads and 390 refreshes, the worst read is 12 console
> clocks and no refresh falls inside one. `cpu5a22`'s `FASTROM = 0`,
> which ignores `$420D`, was the stopgap and is kept as an option.

The fallback that needs no SDRAM: a ROM of up to about 128 KiB in block
RAM beside everything else on the XC7A100T. The test ROMs of §6 are
expected to fit that — their sizes have not been checked — so
**verification should not have to wait for the SDRAM**; only large
programs do.

## 6. How each piece is verified

The method is the project's: find what an independent party recorded of
the real part, compare everything, and say what the comparison cannot
see. **No suite is committed.** Each is fetched into
`~/.cache/reticle/<name>/<commit>/` or pointed at by an environment
variable, the way `RETICLE_TRELLISDB` is found, and a test that does not
find it **skips, printing why** — so a green gate may have skipped
them, and a change to one of these packages runs them by hand. The gate
itself carries small sets written for this repository.

| Piece | Suite | Licence | State |
|-------|-------|---------|-------|
| `w65c816` | [SingleStepTests/65816](https://github.com/SingleStepTests/65816): 10 000 cases per opcode per mode, each with every bus cycle | MIT (*checked*: the repository's `LICENCE`) | **run: 5 080 400 of 5 080 400 pass** |
| `spc700` | [SingleStepTests/spc700](https://github.com/SingleStepTests/spc700): 1 000 cases per opcode, each with every cycle | MIT (*checked*: the repository's `LICENSE`, read on 2 December 2026) | **run: 256 000 of 256 000 pass** (§6.3) |
| `cpu5a22` | programs written here, against a model of the documents in [`tests/snes.rs`](../tests/snes.rs) | — | **run** (§6.5): a reading held, not a measurement |
| `cpu5a22`, `ppu5c77` | Peter Lemon's `PeterLemon/SNES` test ROMs: processor instruction tests, PPU feature demos per mode, with source | **no licence file** (*checked*: GitHub reports none). They may be fetched and run; nothing derived from them may be committed, and that includes expected-output images | `CPUTest` **run** (§6.8): all 23 `CPU` ROMs to their end with no `FAIL`; `SPC700/INC`'s sound program on the module, all 14 tests. *This cell read "planned"*; the PPU demos are not run |
| the console, `w65c816`, `spc700`, the loader | `gilyon/snes-tests` (processor and SPC instruction tests that report on screen). *This row used to read "`cpu5a22` timing": the ROMs' READMEs say they test no timing* | MIT (*checked*: the `LICENSE` file) | **run: `cputest-basic` and `spctest` both say `Success` on the console** (§6.8) |
| `cpu5a22`, `ppu5c77` timing | `undisbeliever/snes-test-roms`: HDMA, IRQ and auto-joypad timing, with source | zlib (*checked* through GitHub's licence field) | planned |
| `snes_apu` (loader, timers, ports) | none independent: a main-processor model and programs written here, `tests/ip_snes_apu.rs` | — | **run: 13 of 13 tests, and a fourteenth `#[ignore]`d that was run too; a reading held to itself** (§6.4). *This cell read "11 of 11", then "12 of 12"; tests have been added since* |
| `snes_apu` | blargg's SPC and DSP test ROMs (`spc_dsp6`, `spc_smp`, `spc_timer`, `spc_mem_access_times`) | **looked for and not found** (§6.7): no licence is stated where they are discussed or linked. *This row used to say "not checked"* | **not fetched** |
| `sdsp` | none that is single-step, and **none independent**: `tools/sdsp_model.py`, a model written here from the same documentation, compared sample for sample (`tests/ip_sdsp.rs`) | — | **run: 7 260 of 7 260 samples in the gate, 20 000 of 20 000 in the ignored run; one reading written twice** (§6.6) |

"*Checked* through GitHub's licence field" means the API was asked on
1 December 2026 and that is all; the licence text was read only for the
65816 vectors.

### 6.1 `w65c816`: what was measured

[`tests/w65c816.rs`](../tests/w65c816.rs) runs the RTL in the compiled
simulator against each case: the registers are loaded, the bus is
answered from the case's memory, and **every cycle's address, data,
read/write, VDA, VPA, VPB, E, M, X and MLB** is compared, then the final
registers and memory. The instruction must end exactly when the case's
cycles do.

- **512 of 512 files pass completely** — 256 opcodes × 2 modes —
  **5 080 400 of 5 080 400 cases**, at commit `307c63f5` of the suite.
- **No case is excused.** The harness makes one accommodation, and it
  is about the vectors: emulation-mode cases start with a stack pointer
  whose high byte is not `$01`, which the part cannot hold, and behave
  exactly as if it were. That is loaded as `$01`.
- **The suite does not reach everything**, and deliberate faults found
  where. Thirteen faults were put into the RTL one at a time; eleven
  are caught by the suite, by between 1 and 10 000 cases of a file.
  **Two are caught by none of its five million cases**: that the
  pointer of `(d)` and of `(d),y` wraps inside the direct page in
  emulation mode when DL = 0. Those two rules are in the core as a
  reading of [WDC] and of the 6502 it is emulating, are held by
  hand-written cases in the gate, and are **quoted, not measured**. The
  neighbouring rule for `(d,x)` is measured by exactly one case in
  80 000.
- **Nothing about interrupts, reset, WAI's wake-up, `rdy` or `ce` is
  measured**: no vector has them. A program in the gate holds them to
  the datasheet's description.

`ip/cpu/w65c816/README.md` has the per-fault counts and the footprint.

### 6.2 What the later pieces can and cannot be held to

- **`spc700`** has the same quality of oracle as the processor and
  should be built the same way: harness first, core second. *(Built;
  §6.3 says how the order actually went.)*
- **`cpu5a22`'s arithmetic and registers** can be driven directly in
  simulation from documented behaviour; that is a reading. Its
  **timing** — when an IRQ fires relative to a dot, how long DMA stalls
  — is only checkable by the timing test ROMs, each of which prints a
  pass or a number on the *picture unit's* screen. So the timing of the
  wrapper cannot be measured before a background layer and a font work
  (milestone 4), and the plan orders the work that way.
- **`ppu5c77`** has **no vector-style oracle at all.** The ROMs show a
  picture a person compares with a description. The NES example's
  method applies: a model in the test computes the expected frame from
  the same VRAM, OAM and registers, and the RTL's frame is compared
  pixel for pixel. That proves the RTL matches *this repository's
  reading*, twice. What would make it a measurement is frames captured
  from a real console, and none is in hand.

  **Built that way, for steps 4, 6 and 11**: `tools/ppu5c77_model.py`
  writes a trace for each script of register accesses and dots,
  `tests/ip_ppu5c77.rs` requires the RTL's to be the same, and
  121 faults planted in the RTL are each caught. The limit
  showed itself on the first run. Both the model and the RTL decided
  whether a VRAM read steps the address by testing bit 0 of the register
  number — right for `$2118`/`$2119`, where the high byte is the odd
  address, and wrong for `$2139`/`$213A`, where it is the even one. Two
  programs agreeing on that would have passed. It was caught only
  because the RTL's read multiplexer was written by address and not by
  bit, so one half of the RTL disagreed with the other half and with the
  model. **A misreading made once and typed twice is exactly what this
  method cannot see**, and that one was a slip of the hand, not even a
  misreading.
- **`sdsp`** is the weakest: no single-step data, an output that is a
  stream of samples, and a reference that would have to be a real
  console's digital output. Plan to say so in its README rather than to
  imply more. *(Built; §6.6 and its README say what that is worth.)*

### 6.3 `spc700`: what was measured

[`tests/ip_spc700.rs`](../tests/ip_spc700.rs) runs the RTL in the
compiled simulator against each case of the SingleStepTests `spc700`
suite at commit `67d15f49`: the registers are loaded, the bus is
answered from the case's memory, and **every cycle's kind — read, write
or wait — address and byte** is compared, then the final registers and
memory. The instruction must end exactly when the case's cycles do.

- **256 of 256 files pass completely: 256 000 of 256 000 cases.** No
  case is excused.
- **The documentation does not say what the cycles are**, only how many.
  So the order was built the other way round from §6.2's "harness
  first, core second": [`tools/spc700_model.py`](../tools/spc700_model.py)
  is a model of one instruction, written from the documented behaviour
  and corrected against the vectors until all 256 000 agreed, and the
  RTL was written from the model. The gate carries 1 724 cases the
  model generates, since the suite is 97 MB.
- **What the suite cannot see**: the address of a wait cycle (§3.5),
  reset, and interrupts — the sound module has no interrupt source and
  the core has no request input. Reset here clears the registers and
  jumps through `$FFFE`; that is a reading.
- Fifteen deliberate faults are each caught by the suite and by the
  committed cases. The page-wrapping rules are caught by between one
  and eleven cases in a thousand: measured, thinly.

`ip/cpu/spc700/README.md` has the per-fault counts, the footprint (1541
LUT6 on the XC7A100T) and the timing estimate (11.49 ns routed behind a
harness, by the flow's own model).

### 6.4 `snes_apu`: what was checked, and against what

Nothing independent. [`tests/ip_snes_apu.rs`](../tests/ip_snes_apu.rs)
plays the main processor: it performs the upload handshake of §3.7 on
the four ports, sends two blocks — 300 bytes across a page boundary,
and a program — and jumps; the program then reports through the ports
the data's sum and exclusive-or, the stack pointer, that page zero was
clear, and the address it was entered through. Other programs, loaded
the same way, read back a byte uploaded *under* the boot ROM once it is
unmapped, show which ports each clear bit of `$F1` clears, and enable
the timers while the test counts processor cycles between their
outputs' changes.

- **Both sides of the handshake were written here from one
  description.** A misreading shared by the loader and by the test's
  main processor passes. What would measure it is a sound driver
  somebody else wrote, or blargg's ROMs, and neither has been run.
- Fifteen deliberate faults (thirteen until 9 December 2026, when two in
  a timer's enable were added), three in the loader's source and twelve
  in the RTL — four of those in how the DSP shares the RAM and the
  registers, and a fifth, added with the echo on 2 December, in where
  the echo's write lands — each fail the check they should. (This
  sentence said twelve and nine until 4 December; it was written before
  the echo's fault and not updated with it. `tests/ip_snes_apu.rs`
  counts thirteen.) One did not at first: a loader
  that does not wait for a block's first index passed, because the
  test's main processor wrote its next byte in the clock after it was
  answered and the loader never saw the stale value. The test now also
  runs with a main processor that takes its time. **A real 5A22 is
  neither**, so `cpu5a22` driving this loader is a test this page still
  owes.
- The timers are held to rates and to the zero-means-256 rule as
  §3.5 states them, which is a quotation; their phase is not asserted.
  *Added 3 December 2026:* a program somebody else wrote now depends on
  timer 0 — Peter Lemon's SPC700 ROMs wait a second between tests on it
  — and all seven of those ROMs' sound programs run to their end on the
  module, 162 tests, each wait within 24 cycles of the 1 048 576 the
  rules say (§6.8). That is a program that works with these rules,
  not a measurement of the part's.

### 6.5 `cpu5a22`: what was checked, and it is not a measurement

[`tests/snes.rs`](../tests/snes.rs) runs programs written for it on
`examples/snes` in the compiled simulator, one master clock per step,
with a raster and two register files standing in for the picture unit
and the sound module.

- **Every bus cycle from reset to `STP`** of the program that prints a
  line — 750 cycles, 5756 master clocks — ends on the master clock a
  model in the test predicts from the address, `vda`, `vpa`, `$420D` and
  the refresh pause. All eleven rows of the speed table are reached.
- Products, quotients, the documented waits, an early read; the NMI
  flag's master clock and its three ways down; the timer flag's master
  clock in each mode; the automatic controller read's 4224 clocks and
  its bits; five DMA transfers with every strobe's clock, address and
  byte and the clocks each stopped the processor for.
- **Forty-three deliberate faults**, each one line of the RTL made wrong,
  each failing the test named for it — and one that fails nothing,
  kept as a test so that it is known.

**What that is.** The model is a second statement of the same reading
of [FS], [SDW] and [ANO] that the RTL is a first statement of. It
catches the RTL departing from the reading. It cannot catch the reading
being wrong, and §6.2's sentence stands: the timing of this chip is
measured only when a timing test ROM reports on the picture unit's
screen. `ip/cpu/cpu5a22/README.md` lists what is quoted and unmeasured.

### 6.6 `sdsp`: what was checked, and against what

Against itself. [`tools/sdsp_model.py`](../tools/sdsp_model.py) is the
documentation's formulas as arithmetic on integers, one output sample
at a time; [`tests/ip_sdsp.rs`](../tests/ip_sdsp.rs) runs the RTL — a
state machine over one multiplier, a few hundred clocks a sample —
against twenty-one scenarios the model generates and compares every
stereo sample and, afterwards, every voice's ENVX and OUTX and ENDX.

- **7 260 of 7 260 samples match in the gate and 20 000 of 20 000 in
  the ignored run**, which has the slow envelope and noise rates the
  gate's scenarios are too short for.
- **That proves the two agree, not that either is right.** Both were
  written by one hand from one reading. Thirty-one deliberate faults in
  the RTL are each caught, which shows the scenarios can fail; a fault
  in the *reading* is in both sides. Five of them were *not* caught
  when first planted, and each time it was the scenario that was too
  weak; the README says which.
- The rules where the three documents differ are listed in §3.5 with
  what was built and why. Two of them — how the interpolation rounds
  and the low bit of a voice's volume — are arbitrary choices between
  two documents, and one — when BRR is decoded — is a known shortfall.
- Through the module: a program uploaded by the handshake writes the
  DSP's registers at `$F2`/`$F3` and keys a voice on while seven others
  read the RAM unheard, and the samples on `audio_l`/`audio_r` are the
  model's (`the_dsp_plays_through_the_module`).
- **What would make it a measurement** is a console's digital output
  for known register writes, or a test program somebody else wrote.
  §6.7 is the search for one, and what it found: nothing that can be
  used for the DSP or the timers.

### 6.7 An independent oracle for the sound module: looked for, not found

*For the DSP and the timers. §6.8 is what was found and run for the
rest.*

Asked for on 2 December 2026: test programs somebody else wrote, whose
terms allow them to be fetched and run, that say for themselves whether
they passed. What was read, and what it said:

| Program | What it tests | Terms, as read | Usable here |
|---------|---------------|----------------|-------------|
| blargg's SPC and DSP tests (`spc_dsp6`, `spc_smp`, `spc_timer`, `spc_mem_access_times`, and the `test_timer_*` / `test_ram_*` set) | the DSP, the timers, memory access timing: exactly what is unproved here | **None found.** Two NESdev forum threads that discuss them (t=16138 and t=16870, read through an archive of the forum) state no licence; the thread they point to as where the tests were posted (t=10697) was not opened; the SNESdev wiki's page on blargg's SPC upload gives none for his programs; `spc_dsp6` is spoken of in one thread as something its readers were still trying to find. His *emulation library* is LGPL, which is a different work and — being an emulator's source — was not opened | **No: terms unclear, not fetched.** The archives' own readme files would be the place to look, and reading them means fetching them |
| `gilyon/snes-tests`, `spctest` | every SPC700 opcode but SLEEP and STOP, by register and memory results. Its README lists as **not** covered: cycle counts and timing, dummy reads, the memory-mapped registers such as the timers, and the DSP | MIT (*checked*: the `LICENSE` file, "MIT License", "Copyright (c) 2023 gilyon") | **Allowed, and of no use for what lacks an oracle.** It is a second opinion on `spc700`, which 256 000 vectors already measure. It would also be the first *main processor* written by somebody else to drive the loader of §3.7 — but it is a `.sfc` that runs on the 65C816 and reports on the picture unit's screen, so it needs `cpu5a22` and at least a text layer. **Not fetched and not run in this round**; it belongs with step 4 of §7 |
| `PeterLemon/SNES`, SPC700 tests | instruction tests, on screen | no licence file (§6) | fetch-and-run only, as the owner has said (§9.6). *This cell read "needs the screen too": the sound program reports each test on port 0 before the main processor reads it, so it was run on the module alone* (§6.8). **A user of timer 0, not an oracle for it** |

**Plainly: no independent oracle for the timers, the ports or the DSP
could be used.** *(Still so of an oracle. Since 3 December 2026 the
timers have one user written by somebody else: §6.8, the SPC700 ROMs'
wait.)* The one set that would be one, blargg's, has no terms
that could be found without fetching it. If the owner knows its terms,
or holds a copy, `#[ignore]`d tests that load it and read its result
are an afternoon's work — the module can be loaded through its real
loader or straight into its RAM, and both are already done in
`tests/ip_snes_apu.rs`.

### 6.8 Somebody else's programs, run: what they said

*§6.7 said nothing independent could be used. For the DSP and the
timers that is still so. For the two processors and for the console
round them it stopped being so on 3 December 2026.*

[`tests/snes_oracle.rs`](../tests/snes_oracle.rs) runs gilyon's
`snes-tests` v1.4 (MIT), fetched by `tools/snes_tests_fetch.sh` into
`~/.cache/reticle/snes-tests/` against the release's SHA-256 and never
committed, and takes **the ROM's own verdict**: the word it prints at
tile-map word `$32` and the test number at `$6E`, read out of the
picture unit's video RAM through the simulator, not from pixels.

| ROM | Where it ran | Its verdict | Clocks |
|-----|--------------|-------------|--------|
| `cputest-basic.sfc`, 1 107 tests of the 65C816 | `snes_console`: `cpu5a22`, `ppu5c77`, `snes_apu`, work RAM | **`Success`**, test `$0452`, the last | 24.2 million |
| `spctest.sfc` whole and unchanged, 1 368 tests of the SPC700 | the same console: the ROM's 65C816 program uploads its three SPC700 programs, 78 KiB, through the loader in the boot ROM slot, and runs them | **`Success`**, test `$0557`, the last | 183 million |
| `spctest.sfc`'s three SPC700 programs, put straight into sound RAM | `snes_apu` alone, the test playing the main processor's side of the result protocol the ROM's source documents | port 0 = 1 from each: all 1 368 | 0.74 million |

- **One byte of `cputest` was changed**, and of `spctest` none. The ROM
  waits for the vertical blank every ten tests so that a person sees
  the number move: 160 million clocks of nothing. The immediate of
  `lda #vblank_every_n_tests` in its `init_test` is made zero, which
  its own counter takes as 256. `RETICLE_SNES_ORACLE_AS_IS=1` runs it
  untouched. *This item said that run had not been made; it has since
  (below): `Success`, all 1 107.*
- **What this is evidence of.** That a program written by somebody
  else runs on this console: reset, the memory map, a 64 KiB DMA into
  video RAM, the blanking flag — and, in the second row, **the loader
  of §3.7 driven end to end by a main processor this repository did
  not write**, which §6.4 said was owed. And a second opinion on
  `w65c816` and `spc700`, which the single-step vectors already
  measure far more closely.
- **What it is not evidence of**, by the ROMs' own READMEs: cycle
  counts or any timing, interrupts, memory-mapped registers, the
  timers, the DSP. The loader passing says it is *compatible with this
  uploader*, not that it is the original.
- *This item read, until later on 3 December 2026: "**Not run**:
  `cputest-full.sfc` (1 610 tests); the untouched `cputest`; Peter
  Lemon's `CPUTest` ROMs".* All three have been run since; the next
  subsection is what they said.
- *This item read: "Nothing failed, so nothing was changed in any
  package on account of these runs."* Nothing has been changed in a
  package still, but no longer because nothing failed: `cputest-full`
  marks twelve tests `Failed`, and the core was left as it is on
  purpose (below). *And that sentence too is out of date: on
  9 December 2026 `w65c816` was changed for those twelve (below).*

Every test there is `#[ignore]`d and skips, saying why, without the
ROMs: **a green gate has not run them.**

#### The rest of the runs, 3 December 2026

| ROM | What changed in it | Its verdict | Clocks |
|-----|--------------------|-------------|--------|
| `cputest-basic.sfc`, untouched | nothing (`RETICLE_SNES_ORACLE_AS_IS=1`) | **`Success`**, all 1 107 | 162.8 million |
| `cputest-full.sfc`, 1 610 tests | the same one byte as `cputest-basic`: the blank-wait every 10 tests made every 256 | ran to its last test, `$0649`, and printed `Success` — **but marked 12 tests `Failed` on the way** (below), so `gilyon_cputest_full_passes_on_the_console` **failed when run**, naming the twelve. *This cell said it was "left red on purpose, the question being open"; it was settled on 9 December 2026 (below)* | — |
| `spctest.sfc`, whole | nothing | **`Success`**, all 1 368 (the table above) | 183 million |
| Peter Lemon `CPUTest/CPU`, 23 ROMs | nothing | **all 23 run to their end with no `FAIL`**: 22 to their jump to itself, and `CPUMSC` as below | up to 150 million each |
| Peter Lemon `CPUTest/SPC700`, all seven sound programs on `snes_apu` alone | nothing; each program taken out of its ROM as its own uploader reads it | port 0 counts 1 up to each program's number of tests, bit 7 never set: **`ADC` 26, `AND` 28, `DEC` 14, `EOR` 26, `INC` 14, `ORA` 28, `SBC` 26 — 162 of 162 reported passed** (4 December 2026; `INC` alone on 3 December) | 56.0 to 114.7 million each, at four clocks a processor cycle |
| the same ROM on the console | nothing | the first `PASS`; see below for why not the rest | 150 million |

**What each tests, by its own README or source.** gilyon's `cputest`:
every 65C816 opcode but `STP` and `WAI` in every addressing mode, with
edge cases and flags, and — in `-full` only — "wrapping behavior in
emulation mode"; **not** cycle counts or timing, hardware interrupts or
memory-mapped registers. `spctest`: every SPC700 opcode but `SLEEP` and
`STOP`; not timing, dummy reads, the timers or the DSP (§6.7). Peter
Lemon's `CPUTest` has no README; its sources print a table per
instruction group of results and flags, each marked `PASS` or `FAIL`
against a value the source holds. They test results, not timing —
except that the SPC700 ones *depend* on a timer, which is how the
question below arose.

**`cputest-full`: twelve `Failed`, one rule, and a disagreement
settled for the ROM.** *(The heading said "an open disagreement" until
9 December 2026.)* The twelve are `$0027`, `$0074`, `$015F`, `$0194`,
`$0216`, `$02CC`, `$0397`, `$046F`, `$04E0`, `$0518`, `$05D2` and
`$0621`, and every one is an instruction through `($F7,x)` in
emulation mode with D = `$011A`, X = `$EE`: the pointer's low byte at
`$02FF`. The ROM's README, under "What undocumented behavior is
tested?":

> In emulation mode when the low byte of D is nonzero, the (direct,X)
> addressing mode behaves strangely: The low byte of the indirect
> address is read from `direct_addr+X+D` without page wrapping (as
> expected). The high byte is read from `direct_addr+X+D+1`, but the +1
> is done *with* wrapping within the page. For example: Emulation=1,
> D=$11A, X=$EE, and the instruction is `lda ($F7,X)`. Here
> $F7 + $11A + $EE = $2FF. The low byte of the address is read from
> $2FF and the high byte from $200.

`w65c816` reads the high byte from `$0300`, and so do **the
SingleStepTests vectors, 264 times**. Counted over the eight
emulation-mode `(d,x)` files at commit `307c63f5` (`01.e`, `21.e`,
`41.e`, `61.e`, `81.e`, `a1.e`, `c1.e`, `e1.e`: 30, 35, 32, 46, 32, 28,
30 and 31 cases): every case with DL ≠ 0 and the pointer's low byte on
the last byte of a page reads the high byte from the next address,
across the page — 263 into the next page, one from `$FFFF` to `$0000`.
None wraps in the page. (The one case with DL = 0 on a page's last
byte, `e1 e 8669`, wraps, as both witnesses agree it should.)

*Until 9 December 2026 this paragraph read:* "**This is left open, and
the core unchanged.** Two independent witnesses disagree; neither's
README says it was measured on a console … The core follows the
vectors because they are what it is built against and outnumber the
ROM's one rule 264 cases to one." *That was a reading of two READMEs,
and both repositories' histories say more:*

- the ROM's author records the rule as **found on a console**: commit
  `bf38f8c0` of gilyon/snes-tests (26 October 2023), "Disable (dp,X)
  E=1 test that fails on real SNES - requires research", and
  `6079eefa` three days later, which replaces the documented
  expectation with this rule (*quoted from the commit log*);
- the vectors are **an emulator's output**: SingleStepTests/65816
  issue #3 and pull request #11 trace a `(d,x)` defect to "the
  generator, CLK's 65816 core". So the 264 cases are one emulator's
  reading sampled 264 times, not 264 witnesses;
- Mesen2 (`c0ea1245`, October 2023), ares (#1410, February 2024) and
  bsnes (`ccbe394e`, March 2024) all adopted the ROM's rule, the last
  two citing `cputest-full`; none disputes it;
- WDC's datasheet (§8.2, quoted through NESdev thread t=14281) says
  nothing of DL ≠ 0 or of a pointer's second byte.

**Decided: the ROM.** `w65c816` now keeps the step to a `(d,x)`
pointer's high byte inside the page in emulation mode whatever DL is;
nothing else changed. The 264 vectors are an explicit, named exception
list in `tests/w65c816.rs`, each still run — as the vector has it, where
it must fail at exactly that read, and with that read moved, where
everything else must match: 160 000 of 160 000 of the sixteen `(d,x)`
files, 264 held to the rule. **Run on the console the same day:**
`cputest-full`, with the one byte changed as before, prints `Success`
at its last test, `$0649`, with **no test marked `Failed`** — all
1 610, the twelve included — in 32.8 million clocks
(`gilyon_cputest_full_passes_on_the_console`, 1 000 s). **Still
unverified**: no part has run it here; the rule is one person's recorded observation and
three emulators' belief. `ip/cpu/w65c816/README.md` has the whole
account. Every other test of `-full`, its other wrapping rules and its
other undocumented one (`PLB` in emulation mode with S = `$1FF` reading
`$200`) included, passed, then and now.

**`CPUMSC` ends in `STP`, and asks for a reset.** The previous run
counted "6 `PASS` of 6" and did not reach an end. *Both halves were
wrong, and in a way worth saying:* the sixth `PASS` it counted was in
the ROM's own line "** Please Reset To PASS STP **", and the end it did
not reach is `STP` — the ROM tests `STP` by executing it, having saved
its flags in work RAM, and a person is to press reset, after which the
ROM finds the flags, prints the test's `PASS` and sits on its jump to
itself. The harness now counts only a `PASS` in column 25, where every
one of the 1 139 `PrintText(Pass, …)` of the fetched sources writes; it
takes the processor stopped (`dbg_stopped`, which the console exposes)
or waiting in `WAI` for four frames (the core's `waiting`, read inside
it: `cpu5a22`'s `dbg_waiting` is not wired out of `snes_main`) as an
end; and when the processor stops with "Please Reset" on the screen it
presses reset once, keeping the memories as a console's are kept.
**Run: five `PASS` — the fifth is `WAI`, woken by the vertical blank's
NMI — then `STP` at 8.4 million clocks, the reset, the sixth `PASS` at
9.65 million and the jump to itself at 9.8 million.** No `FAIL`.

**The SPC700 ROMs: their wait is a second, and the timer gives a
second.** Each ROM's sound program runs a test, writes the test's
number to port 0 (bit 7 set if it failed), and then waits with
`SPCWaitSHIFTMS(256, 2)` before the next. That macro (in the
repository's `LIB/SNES_SPC700.INC`, read at the same commit; it is not
fetched with the ROMs) is `ldy #256` — assembled `8D 00` — then
`mov $FA, #$20`, `mov $F1, #$01`, and `bbc $FD.0` / `dbnz y` round it:
timer 0, target 8 << 2 = 32, bit 0 of its output polled 256 times, each
`bbc` read clearing the output. By §3.5's rules that is 32 ticks of
128 processor cycles a pass, **1 048 576 cycles a wait — a second of
the part's time** — and on the console, at two `aclk_en` a cycle and
one `aclk_en` in 2²⁴ / 399 955 clocks, **88.0 million clocks**. The
previous run gave each ROM 150 million, which holds the upload, the
first test and one wait: the one `PASS` it saw each time was all the
budget allowed, not a fault.

Measured: the ROM's loop, byte for byte, on `snes_apu` takes
**1 048 563 cycles** — thirteen short of 1 048 576 by the free-running
divider's phase (`the_test_roms_millisecond_wait_takes_a_second` in
`tests/ip_snes_apu.rs`, ignored; the gate runs the same loop with four
passes). And `SPC700INC`'s whole sound program on the module reports
its fourteen tests one after another, port 0 going `$01` to `$0E` with
bit 7 never set, **1 048 568 to 1 048 600 processor cycles apart** —
the wait, and the next test's few dozen cycles — in 56.0 million
clocks at four a cycle (`lemon_spc700_programs_count_every_test_on_the_sound_module`;
1 303 s on a machine at a load of several hundred). *Run again on
4 December 2026 for all seven ROMs*, after a rebase onto `master`: all
162 tests of the seven programs reported passed, in order, each report
**1 048 560 to 1 048 600 processor cycles** after the last (4 488 s for
the seven, at a load of about 45); and the ignored wait test measured
1 048 563 cycles again. So **the timer is not at fault**: it gives what the rules say, and the
ROM's program, written by somebody else for a console, runs to its end
on it. What that does not show: that the *rules* are a console's —
this ROM would pass a timer up to a few percent fast or slow, and it
reads only bit 0 of one timer's output — so the timers still have no
measurement of their own (§6.7).

On the console the whole ROM needs about 150 + 13 × 88 = 1 300 million
clocks, which at the simulator's 22 000 clocks a second here (`CPUMSC`
took 442 s for 9.8 million) is sixteen hours; it has not been run that
far. `lemon_cputest_roms_mark_every_result_pass` now gives an SPC700
ROM 150 million clocks and 88 million more for each wait in its sound
program's source, so a run made is a run that fits.

*Re-checked on 9 December 2026*, the question having been listed as
open again in a handoff written before the above landed. The timer
rules (rates of 128 and 16 processor cycles, zero meaning 256, a
four-bit output cleared by reading, an enable from 0 to 1 clearing the
count and the output) were read again against the SNESdev wiki's
"S-SMP" page and the RTL: as built. `ACLK_INC` = 399 955 = 2²⁴ × 2.048
/ 85.909, so the 88 million clocks a wait is right. The enable, which
no test held, now has a gate test and two deliberate faults
(`tests/ip_snes_apu.rs`). Run again: the wait test **1 048 563
cycles**; the seven sound programs **162 of 162**, each report
1 048 560 to 1 048 600 cycles after the last (3 707 s). **The timers
are not at fault, and nothing in the RTL changed.** The whole ROM on
the console has still not been run (sixteen hours), and no part's
timer has been measured.

## 7. The order to build in

Each step ends in something a test asserts. Sizes are guesses and are
marked as such.

| # | Step | The milestone a test asserts |
|---|------|------------------------------|
| 1 | `w65c816` | **done**: the vectors, §6.1 |
| 2 | `cpu5a22` without DMA: clock stretching, multiply/divide, the map decoder; a board with work RAM and a ROM in block RAM, and a UART on a spare register | **done** (§6.5): a program written here prints a line over the serial wire in simulation — `tests/mos6502_computer.rs` again — and the count of master clocks it took is the one the speed table predicts, cycle for cycle |
| 3 | The same on a part: `w65c816` + monitor on the Cynthion or the Basys 3 | **skipped** — the owner's decision, §9 |
| 4 | `ppu5c77`: registers, VRAM/CGRAM ports, mode 0/1 backgrounds, the frame buffer | a frame hashed off the video port equals the frame a model in the test computes; then the processor test ROMs can report. **The unit's half is done** (lines hashed off the pixel port equal the model's, `tests/ip_ppu5c77.rs`); the frame buffer is the board's and is not |
| 5 | NMI, the H/V timers, auto-joypad, general DMA | **built, and held to the documents by programs written here** (§6.5). The milestone itself — the timing test ROMs' own pass screens, read from the frame by the test — waits for step 4's picture |
| 6 | Sprites, main/sub screen, colour math, windows | model against RTL, per feature. **Done**, in that sense and no other: `tests/ip_ppu5c77.rs` |
| 7 | HDMA | **built, and held to [ANO]'s description by a program written here** (`tests/snes.rs`): three tables, every byte and every line's stop. The milestone — the HDMA timing ROMs, and a gradient on the screen — waits for a test that runs them |
| 8 | `spc700` | **done**: the SingleStepTests vectors, §6.3 |
| 9 | `snes_apu` without the DSP: RAM, timers, ports, the loader of §3.7 | **done**, against a reading (§6.4): the documented upload handshake, driven from the main processor's side, puts a program in sound RAM and starts it |
| 10 | `sdsp`: BRR and one voice; then envelopes; then Gaussian; then echo, noise, pitch modulation | **done**, against a model written here (§6.6): BRR, envelopes, Gaussian, noise, pitch modulation, echo. **Not done**: the part's 32-step schedule and its group-of-four BRR decoding (§3.5); the SPC/DSP test ROMs, whose terms could not be found (§6.7) |
| 11 | Modes 2–7, mosaic, hi-res, interlace | model against RTL; Peter Lemon's per-mode ROMs by eye and then by hash. **Done against the model**; no ROM has been run, by eye or otherwise |
| 12 | LoROM/HiROM with battery RAM; the ROM in SDRAM; a loader | **the port, the two maps, battery RAM and the SDRAM adapter are built** (§3.6, §5), each tested against a description and the adapter against the controller and the part's model; no loader, which is the board's. The milestone — a multi-megabyte image of generated data read back whole through the map — is not run: the console's simulator and the controller's do not share a clock |
| 13 | The console on the XC7A100T board | a picture and sound from a program written here |

Steps 8–10 depend on nothing in 2–7 but the four ports and can be built
in parallel by someone else; that is why §3.5 is a contract.

## 8. What will not be modelled

Decided now, so that nobody assumes otherwise: no CIC; no enhancement
chips; no ExHiROM; no composite or S-Video output and none of the
analogue behaviour that goes with it; no expansion port; no multitap, no
mouse, no Super Scope — two standard controllers; no open-bus
behaviour until a test needs it; PAL only as a parameter that changes
line counts, not as a tested configuration.

## 9. Decisions the owner has made

Taken on **2 December 2026**. The questions are kept as they were asked.

1. **The target board.** §5 says only the XC7A100T-FGG484 with its
   SDRAM can hold the console. Confirm it, or name another with external
   memory. That choice fixes the system clock (§4).
   **Decided: the XC7A100T-FGG484 with the W9825G6KH SDRAM** (the
   "rui30" board), built with `--device xc7a100t-fgg484 --speed-grade
   2`. The console core stays board-neutral — a pixel stream out,
   sixteen-bit stereo samples out, controller state in as plain wires —
   and the board top with the display lives in another repository.
2. **The boot ROM** (§1, §3.7): the loader written here as the default
   with the original as an optional user-supplied file — the proposal —
   or the user-supplied file required and no loader shipped.
   **Decided: the proposal.** The loader written here is the default;
   the original is an optional file the user supplies.
3. **Enhancement chips**: all out of scope — the proposal — or one
   named as a later goal. A DSP-1 needs its program supplied by the
   user whichever way that goes.
   **Decided: none.**
4. **Whether step 3 is wanted**: a hardware milestone on a small board
   that the finished console cannot use.
   **Decided: no.** Step 3 is skipped.
5. **What an oracle for the picture is** (§6.2). Without frames from a
   real console the picture unit is proved against this repository's
   reading only. If a console and a capture device exist, that changes
   what milestone 4 can claim.
   *Still open.*
6. **Unlicensed test ROMs** (`PeterLemon/SNES`): fetch-and-run only, as
   proposed, or not used at all.
   **Decided: fetch-and-run only.** Never committed, and nothing
   derived from them either.
