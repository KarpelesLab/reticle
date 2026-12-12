# `snes_apu`

The Super Nintendo's sound module: the [`spc700`](../../cpu/spc700)
processor, the [`sdsp`](../sdsp) DSP behind `$F2` and `$F3`, 64 KiB of
RAM the two share, three timers, the four ports the main processor
talks through, and the 64-byte boot ROM slot. It is steps 9 and 10 of
the console planned in [`docs/snes.md`](../../../docs/snes.md), and §3.5
there is the contract it is written to.

**The DSP is held to a model written here and to nothing
independent**: [`ip/audio/sdsp/README.md`](../sdsp/README.md)
is the account of that and should be read before the audio output is
trusted. `DSP = 0` builds the module without it — `$F3` reads zero and
the output is silence at 32 kHz.

**Nothing here has run on a part, and nothing here is measured against a
console.** The processor inside is measured (256 000 vectors); the
module around it is held to a reading of public documentation by tests
written by the same hand. *What is checked and against what* below is
the honest size of that.

The header of [`rtl/snes_apu.v`](rtl/snes_apu.v) is the reference for
behaviour: the memory map, the timers, the ports.

## Where it comes from

The SNESdev wiki's "S-SMP" and "Booting the SPC700" pages, read while
this was written, and Fullsnes's "SNES APU SPC700 I/O Ports". Where the
two disagree — what stopping a timer does to its output, the value of
`$F1` at reset — `docs/snes.md` §3.5 says which is built. **No
emulator's source and no other core's was read.**

## The port

```text
clk, rst_n
aclk_en             in    one pulse per 2.048 MHz; never two clocks running
port_addr[1:0]      in    which of $2140-$2143
port_din[7:0]       in    with port_wr: one clock wide, taken at the edge
port_wr             in
port_dout[7:0]      out   combinational from port_addr and four registers
port_rd             in    accepted and unused: a read changes nothing
audio_valid         out   one clock for every 32 processor cycles: 32 kHz
audio_l, audio_r    out   16 bits signed, held until the next
dsp_overrun         out   the DSP was asked for a sample too soon (sticky)
```

| Parameter | Default | |
|-----------|---------|--|
| `IPL_FROM_FILE` | 0 | 0: the loader built in. 1: load `IPL_FILE` instead |
| `IPL_FILE` | `"ipl.hex"` | 64 bytes for `$readmemh`, offset 0 being `$FFC0` |
| `DSP` | 1 | 1: with `sdsp`. 0: without — `$F3` reads zero, silence |

## The enable, and how many clocks the DSP needs

`aclk_en` is the 2.048 MHz audio clock as an enable. Two rules:

- **Never high in two clocks running.** The processor reads the RAM in
  the clock of the `aclk_en` in the middle of its cycle and the byte is
  kept for it from the clock after; the cycle then ends at the next
  `aclk_en`.
- **Slow enough for the DSP.** `sdsp` works a sample out in up to
  649 clocks (measured over its scenarios, and not a bound;
  `ip/audio/sdsp/README.md`) and is kept off the RAM in two clocks of
  each processor cycle, 64 of every sample. A sample is 64 `aclk_en`,
  so the DSP has `64 × (spacing − 1)` clocks: **a spacing of sixteen
  leaves it 960**, which is how the test that listens to it runs; the
  console's spacing of about 42 leaves it some 2 600. If it does not have enough, `dsp_overrun` rises and stays
  and the samples are wrong — the processor, the timers and the ports
  are not affected. Most of this module's tests run at a spacing of two
  with `DSP = 0`.

## The boot ROM, and what is in the slot

A console's sound module has 64 bytes of mask ROM that run at reset and
let the main processor upload a sound driver. **That ROM is somebody's
firmware. It is not in this repository, and what is in the slot is not a
copy of it.**

What is in the slot is [`examples/snes/sw/ipl.s`](../../../examples/snes/sw/ipl.s):
62 bytes written for this repository from the public description of what
the *main processor* does on the four ports — wait for `$AA` `$BB`, an
address and `$CC`, a byte and its index, a jump of two or more in the
index to change block or to start. The original's bytes and its listing
were not looked at. `tests/ip_snes_apu.rs` assembles the source with an
opcode table typed from the documentation and checks that
[`rtl/snes_apu_ipl.v`](rtl/snes_apu_ipl.v) holds exactly those bytes.

It is **functionally compatible with a program that uses the handshake
as documented, and nothing more**:

- it leaves A = 0, X = 0, Y = the last value echoed, SP = `$EF`, page
  zero clear from `$01` to `$EF`, the entry address at `$00`–`$01`. Of
  those, the cleared page and the entry address are what Fullsnes says
  the original leaves; the stack pointer is from memory; **the register
  values are this loader's own** and the original's are not known here;
- a program that reads the ROM's bytes, or jumps into the middle of it,
  finds different bytes;
- how long it takes to answer is its own.

A user who owns a console can supply its ROM: `IPL_FROM_FILE = 1` and a
64-line hex file. No such file is here.

## The processor's paths are multicycle, and the constraint

`spc700` alone routes at 11.49 ns on the XC7A100T at speed grade 2,
against the 11.64 ns of the console's planned 85.9 MHz clock
(`ip/cpu/spc700/README.md`). That is no margin, and inside this module
the processor's inputs come through a sixteen-way block RAM multiplexer
first. It does not matter, because **the processor takes a cycle once in
about 84 system clocks** — it runs at 1.024 MHz — and the module is
built so that every path into it has most of that time:

- every register of `u_cpu` changes only at a clock where `cpu_ce` is
  high: every second `aclk_en`;
- the RAM is shared with the DSP, so the processor's byte is read in
  one clock — that of the `aclk_en` in the *middle* of its cycle — and
  kept in a register (`cpu_ram_q`) from the clock after;
- the DSP's register at `$F3` is read in that same clock and kept in a
  register of `sdsp` from the clock after;
- the boot ROM and the timers' outputs are functions of registers that
  change only at `cpu_ce`;
- **the ports** are the one thing that changes when somebody else likes.
  The main processor's bytes are therefore shown to the sound processor
  through a second register (`from_cpu_q`) loaded at that same middle
  `aclk_en`.

So with `H` system clocks between two `aclk_en` — about 42 at
85.909 MHz — everything a register of `u_cpu` reads was launched either
at the end of the cycle before, `2H` clocks back, or into `cpu_ram_q`,
`from_cpu_q` or the DSP's read register, `H − 1` clocks back at the
least. A path into a register of `u_cpu` may therefore take `N` clocks
as long as `N ≤ H − 1`. **`N = 4` asks for an `aclk_en` no closer than
every fifth clock**, leaves the real figure an order of magnitude in
hand, and gives the path 46 ns.

**The constraint the board top gives**, with the instance path of this
module in place of `u_apu`:

```text
set_multicycle_path 4 -setup -to u_apu.u_cpu.*
```

and for Vivado, which moves the hold check with the setup one unless
told not to (**written from the command's documentation; Vivado was not
run on it**):

```tcl
set_multicycle_path 4 -setup -to [get_pins -hier -filter {NAME =~ */u_cpu/*/D}]
set_multicycle_path 3 -hold  -to [get_pins -hier -filter {NAME =~ */u_cpu/*/D}]
```

**One path into those registers is not multicycle, and the first form
relaxes it anyway.** `cpu_ce` — `aclk_en` and `phase` through one gate —
is the clock enable of every register of `u_cpu`, and `aclk_en` is new
every clock. The exception belongs on the registers' *data* inputs,
which is what the Vivado form says. This repository's flow names an end
point by its instance, so the line above gives the enable four periods
too, and its estimate does not check that path against one. It is one
lookup table and a fan-out of about a hundred; a board that uses the
first form should look at that net's delay in the report and not take
the estimate's word for it. Likewise, a synthesis that folds the enable
into the data input's logic instead of using the flip-flop's enable pin
leaves no pin the exception can be put on.

**With `SS_ENABLE = 1` the save-state load is another.** The paths from
`ss_i` and `ss_we` into `u_cpu` end at the same registers and are given
the four periods with the rest, so a load of one clock — which is all a
simulation needs — is not one a part is bound to make: `ss_we` and
`ss_i` are held for more than four clocks, with `aclk_en` low. The
console does that itself (`examples/snes/rtl/snes_console.v`,
`SS_LOAD`).

What is **not** multicycle and must not be made so: everything in
`sdsp`, which works every clock; `from_cpu`, which the main processor
writes in a single clock; `port_dout`; `phase`; `ram_q`; and the three
registers named above, which are *loaded* from single-clock paths. The
paths *from* `u_cpu` — to the RAM's address and write port, the ports,
the timers, CONTROL, the DSP's registers — have half a processor cycle
or more in fact, but they are left at one clock: this repository's
timing-driven flow applies a multicycle exception by its end point
only, those end points are also reached by single-clock paths, and they
meet the period as they stand.

**Two things were changed for the console's timing** (3 December
2026, by the console's side; `examples/snes/README.md` has the routes).
The registers and timers decode the processor's address, data and
strobes through a copy loaded every clock, which is the processor's own
by the next `cpu_ce` even at two clocks to a cycle; and the DSP
register `$F2` names is read in the middle of *every* processor cycle
and not only of one that reads `$F3`, so that the processor's address
has no part in the DSP's register address. Every test here passes
unchanged but for one fault's text.

**None of this is tested.** The tests run with an `aclk_en` every
second, fifth and twelfth clock, where the argument does not hold or
barely holds, and no simulation of this kind can see a late path at
all.

### The estimate, with and without

Behind a four-pin harness
([`testdata/snes_apu/timing_harness.v`](../../../testdata/snes_apu/timing_harness.v)),
the clock asked for at 11.64 ns, by this repository's flow and its own
timing model, one seed, XC7A100T-FGG484 at speed grade 2:

| Build | Constraints | Routed estimate |
|-------|-------------|-----------------|
| **with the DSP**, as built by default | the clock and `set_multicycle_path 4 -setup -to u_apu.u_cpu.*` (`testdata/snes_apu/timing_xc7a100t_fgg484.rcf`) | **11.03 ns of 11.64 ns** |
| with the DSP as it was before its echo | the same | 10.90 ns of 11.64 ns |
| without the DSP, before it was wired in | the same | 10.52 ns of 11.64 ns |
| without the DSP, before it was wired in | the clock alone | 15.76 ns of 11.64 ns: **late** |

```sh
reticle fpga testdata/snes_apu/timing_harness.v ip/cpu/spc700/rtl/spc700.v \
    ip/audio/sdsp/rtl/sdsp_gauss.v ip/audio/sdsp/rtl/sdsp.v \
    ip/audio/snes_apu/rtl/snes_apu_ipl.v ip/audio/snes_apu/rtl/snes_apu.v \
    --top timing_harness --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/snes_apu/timing_xc7a100t_fgg484.rcf \
    --timing-driven --bitstream /tmp/harness.bit
```

The build in the first row decoded cleanly: 349 346 configuration bits set,
**0 unexplained**, and the interconnect arcs they select are exactly the
ones the router chose and the block RAM ties added. **The clock alone
was not run again with the DSP in**; the last row is the measurement
that showed the constraint is needed, from the module as it was then.

It is **an estimate, not a sign-off**: not Vivado's timer and not a
part, one seed, and with the enable path relaxed as the paragraph above
says. The placement's own estimate before routing was 13.99 ns; what is
left after routing is the router's, and a different seed could spend
it. The flow prints the longest path only when it is late, so which
path the figure is was not looked at; `sdsp` alone routes at 8.35 ns.

## Footprint

The module on the XC7A100T (`--device xc7a100t-fgg484 --speed-grade 2
--report`), with the DSP: **5128 LUT6, 280 CARRY4, 1218 flip-flops, 1
DSP48E1, 16 RAMB36E1 and 1 RAMB18E1**, and as lookup-table memory 143
RAM32X1S and 5 RAM32M. The sixteen RAMB36E1 are the 64 KiB and nothing
else; the RAMB18E1 is the DSP's 128 registers. *The DSP's eight voices'
state used to take four more RAMB36E1*; it is in the lookup-table
memory now. Of the lookup tables 1541 are `spc700` alone and 3066
`sdsp` alone.

Without the DSP (`DSP = 0`), as measured before it was wired in: 1936
LUT6, 72 CARRY4, 283 flip-flops, 16 RAMB36E1.

It is not in the footprint table of `docs/ip-library.md`: that table
maps every block onto an iCE40 HX1K as well, and 64 KiB of RAM is not a
thing to ask of one.

## What is checked, and against what

Everything below is [`tests/ip_snes_apu.rs`](../../../tests/ip_snes_apu.rs),
with the test playing the main processor on the four ports.

| Test | Catches | Does not catch |
|------|---------|----------------|
| `the_loader_is_its_assembled_source` | a ROM that is not the source; a loader past 64 bytes; a reset vector that is not its entry | a wrong opcode in the assembler's table that the loader does not use |
| `the_assembler_has_every_opcode_once` | an opcode named twice or not at all | an opcode under the wrong name: the table was typed from the documentation and checked against nothing but the programs here running |
| `the_upload_handshake_loads_and_starts_a_program` | a byte lost or misplaced among 300 across a page boundary; a second block; the jump; the stack pointer, the cleared page and the entry address the loader leaves — with a main processor that writes at once and with one that waits, and once more with the DSP in the module | **a misreading of the protocol shared by the loader and by this test**, which were written from one description by one hand; anything about the original's timing |
| `the_handshake_does_not_depend_on_the_enable_s_rate` | a dependence on `aclk_en` coming every second clock: it is run at every fifth | |
| `the_dsp_plays_through_the_module` | the DSP's registers not reached through `$F2`/`$F3`, or reached through the read-only mirror; a sample rate that is not one in 32 processor cycles; **the processor given a byte the DSP read**, the DSP reading in the processor's clocks, or **the echo's write landing at the processor's address** — the program adds up a table while eight voices read the RAM, seven of them unheard, and a one-entry echo buffer is read and written every sample; samples that are not `tools/sdsp_model.py`'s for the same registers and data | anything `sdsp`'s own tests do not: this plays one scenario of theirs. It compares from the first sample that is not silence, so *when* the key on lands is not checked |
| `the_boot_rom_is_an_overlay_on_ram` | a write under the ROM that is lost; a ROM that stays mapped, or does not come back | |
| `a_boot_rom_can_come_from_a_file_instead` | `IPL_FROM_FILE` = 1 not running the file's 64 bytes. It was seen to fail: with the file's name misspelt the ports read zero | that a missing file is *reported*: the compiled simulator loads nothing and says nothing, and the module then runs whatever zeros are |
| `control_clears_the_ports_it_names` | the wrong pair of ports cleared, or none | what happens when the main processor writes in the same clock: a choice here, measured nowhere |
| `the_timers_count_at_their_rates` | a wrong rate, target zero not meaning 256, an output that does not wrap at sixteen, that does not clear when read or that reads other than what it held | a wrong **phase** — the first count after an enable is only required within one period — and the part's behaviour when a tick and a read coincide |
| `a_test_rom_s_millisecond_wait_takes_its_ticks` (and, ignored, `the_test_roms_millisecond_wait_takes_a_second`) | Peter Lemon's SPC700 ROMs' wait loop, byte for byte, taking other than 32 × 128 cycles a pass: a wrong 8 kHz divider or target, or a `bbc` poll that loses or doubles counts | the divider's phase within a tick; whether writing `CONTROL` with a timer's bit already set restarts it (the next row holds that) |
| `enabling_a_timer_restarts_it_and_rewriting_its_bit_does_not` | an enable going from 0 to 1 that does not clear the output or restart the count; a write of the bit over a set bit that restarts the timer — the ROMs above do that once a wait | a restart that clears the output but keeps the count (its first count comes early by less than the divider's phase allows); and it is a reading — the SNESdev wiki's "transition from clear to set" — that both it and Fullsnes's "0 = Disable, set TnOUT = 0" agree with here, not a measurement |
| `each_deliberate_fault_is_caught` | a check that stopped being able to fail on one of fifteen faults: three in the loader, twelve in the RTL, five of those in how the DSP is wired in and two in a timer's enable. *Thirteen and ten until 9 December 2026* | a fault not on the list; and nothing here puts a fault in the **timing** argument above |
| `reset_reaches_the_ready_signature_with_no_x` | an `x` from uninitialised RAM reaching a port on the four-state simulator | |

Two of the faults are worth a paragraph each, and so is one
thing the test heard that was not a fault. A loader that **does not
wait for a block's first index** — it goes straight to comparing — was
put in and every test passed. The test's main processor wrote its next
byte in the very clock after it was answered, so the loader never saw
the port still holding the command's value, which is the only case the
wait exists for. The upload now also runs with a main processor that
lets sixty clocks pass before each write, and with it the fault is
caught at once: the first data byte, which the test makes zero on
purpose, is taken for a jump. **A real 5A22 is neither of those two
models.** *This used to end "and this loader has not yet been driven by
`cpu5a22`". It has been since, by a program somebody else wrote:* see
the next section.

And **giving the processor whatever the RAM read last** — the DSP's
bytes included — passed too, as did letting the DSP read in the
processor's clocks. The first version of the test keyed one voice on
and reported at once: one voice reads the RAM once in two samples, and
the processor was idle by then. The program now adds a table up four
times *while* the voice plays and seven more voices, at the fastest
pitch and no volume, read the RAM several times a sample each; both
faults then corrupt the sum or stop the program.

And **the echo reads page zero until a program says where its buffer
is.** ESA is zero at reset, so until it is written the echo's entry is
the four bytes at `$0000` — where the loader leaves the entry address —
and they go into the filter's history sample after sample. Nothing is
heard, because the coefficients and the echo volume are zero. The
play-through test first set the coefficients six register writes after
ESA, which is under eight samples, and heard the tail of it. That is
what this module does. Whether a console's echo hears what its own
boot ROM leaves there is not known here. The test now places the buffer first; a sound
driver that sets ESA last would hear the same from this module.

## Somebody else's program, through the loader

gilyon's `spctest.sfc` (MIT; fetched, never committed) on the whole
console: its 65C816 program uploads three SPC700 programs, 78 KiB,
through the loader in the slot, starts each, and they run 1 368 tests
of the SPC700's instructions. **The ROM says `Success`**
(`gilyon_spctest_uploads_through_the_console` in
`tests/snes_oracle.rs`, `#[ignore]`d; 183 million clocks). The same
three programs put straight into this module's RAM pass too.

That is the first main processor not written here to drive the
handshake, and it is evidence the loader is compatible with *that*
uploader. The ROM tests no timer, no DSP and no timing, and says so.
`docs/snes.md` §6.8 has the whole account.

## Somebody else's program, on the timer

Peter Lemon's `CPUTest/SPC700` ROMs (no licence: fetched and run only)
wait between tests with `SPCWaitSHIFTMS(256, 2)`: timer 0 at a target
of 32, bit 0 of its output polled with `bbc` 256 times. By the rules
above that is 256 × 32 × 128 = **1 048 576 processor cycles**, a second
of the part's time. On the console with a budget of 150 million clocks
each ROM showed its first `PASS` and no second, and the question was
whether the timer was at fault. **It is not:**

- the ROM's loop, byte for byte, takes **1 048 563 cycles** on this
  module — thirteen short by the divider's phase
  (`the_test_roms_millisecond_wait_takes_a_second`, ignored; the gate
  runs the same loop with four passes,
  `a_test_rom_s_millisecond_wait_takes_its_ticks`);
- each of the seven `CPUTest/SPC700` sound programs, taken out of its
  ROM as its own uploader reads it and run on this module, reports
  every one of its tests passed on port 0 — 162 in all — each report
  1 048 560 to 1 048 600 cycles after the last
  (`lemon_spc700_programs_count_every_test_on_the_sound_module` in
  `tests/snes_oracle.rs`).

A wait is 88 million of the console's clocks, so the 150 million was
the budget. This is a program that works with this reading of the
timer, not a measurement of the part's: the ROM would pass a timer a
few percent off, and reads one bit of one timer.

*Re-checked on 9 December 2026*, when the question was put again as
"open" (the handoff of 3 December had been written before the account
above landed). The timers against what the documents say: timers 0 and
1 tick every 128 processor cycles and timer 2 every 16 (8 and 64 kHz of
the 1.024 MHz cycle rate), a target of zero is 256, the output is four
bits cleared by being read, and an enable going from 0 to 1 clears the
count and the output (the SNESdev wiki's "S-SMP" page, read again that
day; Fullsnes as quoted in `docs/snes.md` §3.5) — all as built. The
console's `ACLK_INC` of 399 955 is 2²⁴ × 2.048 MHz / 85.909 MHz, so
the harness's 88 million clocks a wait is right. The enable, which no
test held, now has one,
`enabling_a_timer_restarts_it_and_rewriting_its_bit_does_not`, with
two deliberate faults. And the runs again, after the rebase: the
ignored wait test **1 048 563 cycles**; all seven sound programs **162
of 162 reported passed**, each report 1 048 560 to 1 048 600 cycles
after the last (3 707 s for the seven at a load of about 15). **Nothing
was wrong with the timers and nothing in the RTL changed.** Still not
done: the whole ROM on the console (about sixteen hours of simulation),
and any measurement of a part's timer.

## Not verified at all

- **Anything against a console**, a sound driver somebody else wrote, or
  blargg's SPC test ROMs (`docs/snes.md` §6.7: no terms for them could
  be found, so they have not been fetched).
- Everything about the DSP that its own README lists as a reading.
- `$F0`, the TEST register: not built. Its wait states, RAM write
  protect and timer halt do not exist here.
- The wiki's remark that a port read in the same cycle as a write of it
  can be wrong: not modelled, and a program written to re-read until
  stable — which is what the remark is for — sees stable bytes.
- **A wait cycle of the processor reads nothing** here, so it cannot
  clear a timer's output. Whether the part's can is not known
  (`ip/cpu/spc700/README.md`).
- Any behaviour on a real FPGA.
