# `cpu5a22`

The rest of the Super Nintendo's processor chip, the Ricoh 5A22, around
the [`w65c816`](../w65c816) core: the clock generator that makes each
bus cycle six, eight or twelve master clocks long by its address, the
refresh pause, the 8 × 8 multiplier and 16 ÷ 8 divider, the
vertical-blank NMI, the H/V timer interrupt, the controller port with
its automatic read, and eight channels of DMA between the 24-bit bus A
and the 8-bit bus B, general-purpose and HDMA.

It is the second piece of the console planned in
[`docs/snes.md`](../../../docs/snes.md), whose section 3.2 is this
block's contract. [`examples/snes`](../../../examples/snes) is the
board it sits on.

**Nothing here has run on a part, and nothing here has been compared
with one.** No test ROM has run against it either: the ones that
measure a 5A22's timing report on the picture unit's screen, and there
is no picture unit yet. What is checked is that the RTL does what a
*reading* of the public documents says, and *What is checked and what
is quoted* below is exact about the difference.

The header of [`rtl/cpu5a22.v`](rtl/cpu5a22.v) is the reference for
behaviour, register by register. This page is about evidence.

## Where it comes from

Three public documents, all re-read on 2 December 2026 while the block
was written: Martin Korth's *Fullsnes*, the SNESdev wiki (Timing, MMIO
registers, DMA registers, Multiplication, Division, Controller
reading), and anomie's timing notes as the Super Famicom Development
Wiki carries them. **No emulator's source and no other core's was
read.**

## The port

```text
clk, rst_n
mclk_en             in    one pulse per master clock
a_addr[23:0], a_dout[7:0], a_din[7:0]
a_rd, a_wr          out   strobes, in the access's last master clock
a_valid             out   the cycle is an access
b_addr[7:0], b_dout[7:0], b_din[7:0], b_rd, b_wr, b_valid     $2100-$21FF
hblank, vblank, h[8:0], v[8:0]      in, from the picture unit
joy_latch, joy1_clk, joy2_clk       out
joy1_d[1:0], joy2_d[1:0]            in, 1 = pressed
io_out[7:0], io_in[7:0]             $4201 and $4213
irq_ext             in    the cartridge's interrupt line
open_bus[7:0]       out   the last byte on the data bus
quiet               out   one clock: a_addr holds for five master clocks more
dbg_cycle, dbg_sync, dbg_dma, dbg_refresh, dbg_waiting, dbg_stopped
```

`REFRESH = 0` removes the refresh pause. `FASTROM = 0` makes `$420D`
do nothing, so that every ROM cycle is eight master clocks: **not the
part's behaviour**, and there for a board whose ROM cannot answer in
six (`examples/snes/README.md`). `VERSION` is what `$4210`
reports, 2 by default.

The byte read is taken at the edge that ends the strobe, into a
register, and the core is advanced **two** system clocks later; the
core's address, data and strobes come out through a register in their
turn. So `a_addr` changes three system clocks *after* each strobe, and
every cycle is still its exact length from strobe to strobe.

That shape is for timing, and it gives a board one thing to carry over:
**the core's registers may take two clock periods.** They change only
when the core is advanced, which is once in six master clocks at the
least, and the byte they read has by then stood in `din_q` for a clock:

```text
set_multicycle_path 2 -setup -to <this instance>.u_core.*
```

`examples/snes/README.md` has the whole console's routed estimate with
it, the test that holds the console to the spacing it rests on, what
the exception relaxes that it should not (the core's clock-enable pin),
and the form Vivado wants. Without it the core's own longest path —
its opcode register through the arithmetic to the Z flag — is what
limits a console.

**With `SS_ENABLE = 1` the exception also covers the save-state load.**
The paths from `ss_i` and `ss_we` into the core end at the same
registers, so they are given two periods with the rest, and a load of
one clock — which is all a simulation needs — is not one a part is
bound to make. Whoever drives `ss_we` holds it, and `ss_i`, for more
clocks than the exception gives, with the core not enabled. The
console does that itself (`examples/snes/rtl/snes_console.v`,
`SS_LOAD`), so that a board need not know.

## What is checked and what is quoted

### Checked: the RTL against a model of the documents

[`tests/snes.rs`](../../../tests/snes.rs) runs programs on
`examples/snes` in the compiled simulator and compares what the chip
did with what a model written in the test says the documents require.

| What | How it is held |
|------|----------------|
| the length of every cycle | each of the 750 bus cycles of a program from reset to `STP` must end on the master clock the model predicts from the address, `vda`, `vpa`, `$420D` and the refresh pause: 5756 master clocks in all, four cycles across a pause, all eleven rows of the table reached |
| multiply and divide | seven products and seven quotients after the documented wait of five and thirteen cycles; `RDDIV` after a multiplication; division by zero; a product read one cycle early with and without the factor's top bit; a quotient read one cycle early |
| the NMI | the flag in `$4210` up at master clock 2 of line 225 in two frames; down on a read and at the end of a blank in which nothing read it; the frame's NMI; another on enabling with the flag up and none with it read |
| the H/V timer | the flag up at `14 + 4 × 100` on line 50 in mode 3, at 10 on line 60 in mode 2, at `14 + 4 × 20` of consecutive lines in mode 1; five IRQs taken; `$4211` and mode 0 clearing it |
| the controllers | sixteen bits from each port by the automatic read and again by hand; the busy flag up for 4224 master clocks from the clock the model predicts |
| DMA | five transfers: each byte's master clock, bus B address and value; both directions; two channels in one write; a fixed and a falling A address; the count and address registers afterwards; the master clocks the processor was stopped for — 112, 96, 60, 150 and 42 |

**HDMA** is held by `hdma_follows_its_tables_line_by_line_and_takes_the_documented_time`:
three channels over two frames and the start of a third — a direct
table with a wait, a repeat and an end; an indirect one whose data is
elsewhere; and one whose third entry falls in the vertical blank. Every
byte written is compared, with its register and its master clock; so
is every line's stop — eighteen master clocks and eight for each byte
moved, each table byte read and each channel's line step — line 0's
set-up, the vertical blank in which nothing runs, the next frame
starting the tables again, and the channels' registers at the end.

### Checked: the tests against deliberate faults

Forty-three faults, each one line of the RTL replaced by a wrong one,
each run against the test that should notice. **All forty-three fail
it.**

| Test | Faults it catches |
|------|-------------------|
| cycle lengths | work RAM's mirror at six clocks; the joypad port at six; an internal cycle at eight; `$420D` ignored; `$420D` making every bank fast; no refresh pause; the pause a clock late; the pause 39 clocks long |
| multiply and divide | seven steps; stepping on master clocks instead of cycles; `RDDIV` left alone; the divider starting a bit low |
| NMI | `$4210` not clearing on read; the enable ignored; the flag a master clock early; the flag left up after the blank |
| timer | the flag a master clock early; mode 2 with mode 3's delay; mode 3 ignoring the line; mode 2 looking at HTIME; `$4211` not clearing; mode 0 not clearing; the interrupt lines reaching the core at once instead of a cycle late (see below) |
| controllers | fifteen bits; JOY2 read from port 1; no latch; the enable ignored; `$4017` clocking port 1 |
| HDMA | the repeat flag ignored; an indirect channel reading the table; running in the vertical blank; a zero line counter not ending a channel; sixteen clocks of overhead; "do transfer" clear after the set-up |
| DMA | pattern 1 on one address; pattern 3 alternating; no wait for a multiple of eight; no wait for the processor's clock; the address never falling; a fixed address stepping; stopping a cycle early; reading the chip's own registers; source and destination strobed together |

**One fault is caught by nothing**, and
`some_faults_are_caught_by_nothing_here` keeps it that way on purpose:
letting the automatic controller read begin 100 master clocks into the
line instead of 130. From reset the read begins at clock 299 either
way; the lower bound of the documented window decides nothing in the
one phase a test reaches.

The first run of the timer test found a real fault of the same kind as
these: the flag came up a master clock late, at 415.

### Somebody else's programs, on the console

Two test ROMs by gilyon (MIT; fetched, never committed) run on
`examples/snes`'s console with this chip in it, and **both say
`Success`**: `cputest-basic.sfc`, with one byte changed to wait for the
vertical blank less often, and `spctest.sfc` unchanged, which uploads
78 KiB to the sound module through `$2140`–`$2143`
(`tests/snes_oracle.rs`, `#[ignore]`d; `docs/snes.md` §6.8). What that
exercises of this chip: reset, the bus cycle and the map, a general
DMA of 64 KiB and one of 2 KiB into video RAM, the blanking flag at
`$4210`, the four ports. **It measures no timing** — the ROMs say they
test none — so every number below is as unmeasured as it was.

### Quoted, and not measured by anything

The model and the RTL were written by the same reading of the same
documents. Everything below is in the RTL because a document says so,
and **if the reading is wrong, no test here would say so**:

- **That the documents are right**: every number in the table above.
- **The refresh pause's place.** The documents put it "about 536"
  master clocks into the line, starting at 538 after reset and drifting
  by eights. Here it is 536 to 575 of every line.
- **Whether a DMA is paused by the refresh.** None of the three
  documents says. Here it is.
- **Partial products and quotients.** The order the product is built
  in follows from one documented rule; nothing describes a partial
  quotient. The early-read assertions pin this implementation.
- **Starting a multiplication or division while one runs.** The part
  corrupts the result in an undescribed way; here it starts again.
- **Interrupt timing to the cycle.** The lines reach the core one
  processor cycle late, after anomie's "just before the final CPU
  cycle". The tests accept a vector being read 60 to 80 master clocks
  after its flag, out of WAI: 63 as built. Taking the delay out makes
  that 61 for the NMI, which the NMI test does not notice, and 55 for
  the IRQ, which the timer test does — but the window was put round
  what the RTL does, so that is a change noticed and not a delay shown
  to be right.
- **The timer near the end of a line**, on the short line, and with
  HTIME above 339.
- **The automatic read's start** beyond the one phase, and what the
  result registers hold while it runs.
- **A transfer's unreachable addresses**: Fullsnes has `$4210–$421F`
  readable by a DMA. Here nothing in `$4000–$43FF` is.
- **The emulation-mode read-modify-write's second write** does not reach
  a register here: the core marks that cycle internal, and it is timed
  and treated as one.

- **HDMA's time and place.** Anomie's "~18" is taken as 18, and "at
  about H = 278" as the first bus cycle to end from master clock 1112
  of the line. The processor resumes with a whole cycle and is not
  re-synchronised as after a DMA; anomie presumes it is.
- **HDMA against a DMA under way.** It is built — the DMA stops between
  two of its bytes — and no test does it. Nor does any test run HDMA in
  the direction of bus A, or with a table in work RAM.
- **A channel enabled in the middle of a frame** runs on whatever its
  line counter and table address hold. That is the documents' reading,
  and the test's first frame does it without looking at the result.

### Not built

HDMA's one-byte indirect read on the last channel of a line (the header
of the RTL has it). The drift of the refresh pause and of the automatic read between
frames. Open bus beyond one latch. The CPU-revision faults the
documents list (a DMA ending as an HDMA begins; `BBAD` of zero).

## Footprint and timing

Measured by `reticle fpga`, the chip with its core, no constraints
(*run*, 2 December 2026):

| Target | Command | Cells | LUT depth |
|--------|---------|-------|-----------|
| XC7A100T | `--device xc7a100t-fgg484 --speed-grade 2` | 3879 LUT6, 160 CARRY4, 514 flip-flops (441 FDCE, 73 FDPE), 96 RAM32X1S | 9 |

```sh
reticle fpga ip/cpu/cpu5a22/rtl/cpu5a22.v ip/cpu/w65c816/rtl/w65c816.v \
    --top cpu5a22 --device xc7a100t-fgg484 --speed-grade 2 --report
```

`w65c816` alone is 2970 LUT6 and 215 flip-flops on the same part, so
what this package adds is about 900 LUT6 and 300 flip-flops. The 96
RAM32X1S are the eight channels' twelve bytes of DMA registers, as
distributed RAM. No block RAM, no multiplier block: the 8 × 8 multiply
is eight additions over eight cycles, as the part's is.

**This package is not in the footprint table of `docs/ip-library.md`
and not in `every_block_maps_to_the_logic_it_was_mapped_from`.** Both
come from the `VARIANTS` list of `tests/ip_library.rs`, and adding to
it means regenerating the table with the whole library's mappings,
which was not run here. Until it is, the mapped netlist of this block
has not been proved equivalent to its logic.

### Timing: 10.85 ns routed on the XC7A100T, by the flow's own model

```sh
reticle fpga testdata/cpu5a22/timing_harness.v ip/cpu/cpu5a22/rtl/cpu5a22.v \
    ip/cpu/w65c816/rtl/w65c816.v --top timing_harness \
    --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/cpu5a22/timing_xc7a100t_fgg484.rcf \
    --timing-driven --bitstream /tmp/harness.bit
```

*This estimate is of the package as it was on 2 December 2026, before
HDMA and before the registers of the paragraph above; it has not been
run again alone. The console's estimate in `examples/snes/README.md` is
the current one.*

`routed timing estimate: sys 10.85 ns of 11.64 ns` — **92 MHz**, asked
for the 85.909 MHz that `docs/snes.md` plans, so it meets the plan with
0.8 ns in hand. The harness is `w65c816`'s: inputs shifted in from one
pin, outputs registered and folded onto another. The build decoded
cleanly: 253 028 configuration bits set, **0 unexplained**, and the
interconnect arcs they select are exactly the ones the router chose.

What that number is and is not:

- It is the flow's timing model, **an estimate, not a sign-off**, and
  not a measurement on a part. Vivado was not run.
- It is one placement seed.
- It is close to the core's own 10.66 ns, as it should be: the wrapper
  registers the byte it hands the core, so the core's paths are still
  the longest. In a console `a_din` comes from a decoder and a block
  RAM rather than from a neighbouring register, and that path ends at
  this package's `din_q`, not in the core's arithmetic.
- No bitstream of it has been loaded into anything.
