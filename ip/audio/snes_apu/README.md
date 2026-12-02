# `snes_apu`

The Super Nintendo's sound module, **without its DSP**: the
[`spc700`](../../cpu/spc700) processor, 64 KiB of RAM, three timers, the
four ports the main processor talks through, and the 64-byte boot ROM
slot. It is step 9 of the console planned in
[`docs/snes.md`](../../../docs/snes.md), and §3.5 there is the contract
it is written to.

What makes sound — `sdsp`, the eight voices and the echo — is not built.
Its two registers are an address latch at `$F2` and a data byte at `$F3`
that reads zero, and `audio_l` / `audio_r` are silence with
`audio_valid` pulsing at 32 kHz.

**Nothing here has run on a part, and nothing here is measured against a
console.** The processor inside is measured (256 000 vectors); the
module around it is held to a reading of public documentation by tests
written by the same hand. *What is checked and against what* below is
the honest size of that.

The header of [`rtl/snes_apu.v`](rtl/snes_apu.v) is the reference for
behaviour: the memory map, the timers, the ports.

## Where it comes from

The SNESdev wiki's "S-SMP" and "Booting the SPC700" pages, read while
this was written, and the head of Fullsnes's I/O map. The structure of a
timer is from memory of Fullsnes and anomie's documents and was not
re-read (`docs/snes.md` §3.5 says which sentence). **No emulator's
source and no other core's was read.**

## The port

```text
clk, rst_n
aclk_en             in    one pulse per 2.048 MHz
port_addr[1:0]      in    which of $2140-$2143
port_din[7:0]       in    with port_wr: one clock wide, taken at the edge
port_wr             in
port_dout[7:0]      out   combinational from port_addr and four registers
port_rd             in    accepted and unused: a read changes nothing
audio_valid         out   one clock, 32 kHz
audio_l, audio_r    out   16 bits signed; zero until there is a DSP
```

| Parameter | Default | |
|-----------|---------|--|
| `IPL_FROM_FILE` | 0 | 0: the loader built in. 1: load `IPL_FILE` instead |
| `IPL_FILE` | `"ipl.hex"` | 64 bytes for `$readmemh`, offset 0 being `$FFC0` |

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
- the RAM is read at the processor's address on every clock, so its
  output follows the address by one clock and is then still;
- the boot ROM and the timers' outputs are functions of registers that
  change only at `cpu_ce`;
- **the ports** are the one thing that changes when somebody else likes.
  The main processor's bytes are therefore shown to the sound processor
  through a second register (`from_cpu_q`) loaded at the `aclk_en`
  *between* two processor cycles, so they too have been still for one
  `aclk_en` interval when they are read.

So with `K` system clocks between two `cpu_ce` — 83.9 on average at
85.909 MHz, never fewer than 82 from a phase accumulator — a path into a
register of `u_cpu` that starts at another register of `u_cpu`, or goes
through the RAM (address out, one clock, data back), or starts at
`from_cpu_q` (loaded `K/2` clocks before), may take `N` clocks as long
as `2N + 1 ≤ K` and `N ≤ K/2`. **`N = 4` asks for `K ≥ 9`**, which
leaves the real figure an order of magnitude in hand and gives the path
46 ns.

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

What is **not** multicycle and must not be made so: `from_cpu`, which
the main processor writes in a single clock; `port_dout`; `phase`; and
`ram_q`, which loads every clock (a late address only makes its first
load after a processor cycle wrong, and it loads again — that is the
`2N + 1`). The paths *from* `u_cpu` to the registers it writes — the
RAM's write port, the ports, the timers, CONTROL — are captured only at
`cpu_ce` and are multicycle in fact, but they are left at one clock:
this repository's timing-driven flow applies a multicycle exception by
its end point only, those end points are also reached by single-clock
paths, and they meet the period as they stand.

**If `aclk_en` is tied high**, as the tests tie it, `K` is 2 and none of
this holds: that is a simulation convenience and not a way to build the
module.

### The estimate, with and without

Behind a four-pin harness
([`testdata/snes_apu/timing_harness.v`](../../../testdata/snes_apu/timing_harness.v)),
the clock asked for at 11.64 ns, by this repository's flow and its own
timing model, one seed, XC7A100T-FGG484 at speed grade 2:

| Constraints | Routed estimate |
|-------------|-----------------|
| the clock alone | 15.76 ns of 11.64 ns: **late** |
| the clock and `set_multicycle_path 4 -setup -to u_apu.u_cpu.*` (`testdata/snes_apu/timing_xc7a100t_fgg484.rcf`) | **10.52 ns of 11.64 ns** |

```sh
reticle fpga testdata/snes_apu/timing_harness.v ip/cpu/spc700/rtl/spc700.v \
    ip/audio/snes_apu/rtl/snes_apu_ipl.v ip/audio/snes_apu/rtl/snes_apu.v \
    --top timing_harness --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/snes_apu/timing_xc7a100t_fgg484.rcf \
    --timing-driven --bitstream /tmp/harness.bit
```

With the constraint the build decoded cleanly: 142 010 configuration
bits set, **0 unexplained**, and the interconnect arcs they select are
exactly the ones the router chose and the block RAM ties added. It is
**an estimate, not a sign-off**: not Vivado's timer and not a part, and
with the enable path relaxed as the paragraph above says. The
10.52 ns is whatever single-clock path is then the longest — the flow
prints the path only when it is late, so which one it is was not looked
at.

## Footprint

The module alone on the XC7A100T (`--device xc7a100t-fgg484
--speed-grade 2 --report`): **1936 LUT6, 72 CARRY4, 283 flip-flops, 16
RAMB36E1**, LUT depth 16. The sixteen block RAMs are the 64 KiB, and
the lookup tables are 395 more than `spc700` alone maps to (1541).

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
| `the_upload_handshake_loads_and_starts_a_program` | a byte lost or misplaced among 300 across a page boundary; a second block; the jump; the stack pointer, the cleared page and the entry address the loader leaves — with a main processor that writes at once and with one that waits | **a misreading of the protocol shared by the loader and by this test**, which were written from one description by one hand; anything about the original's timing |
| `the_handshake_does_not_depend_on_the_enable_s_rate` | a dependence on `aclk_en` being tied high | |
| `the_boot_rom_is_an_overlay_on_ram` | a write under the ROM that is lost; a ROM that stays mapped, or does not come back | |
| `a_boot_rom_can_come_from_a_file_instead` | `IPL_FROM_FILE` = 1 not running the file's 64 bytes. It was seen to fail: with the file's name misspelt the ports read zero | that a missing file is *reported*: the compiled simulator loads nothing and says nothing, and the module then runs whatever zeros are |
| `control_clears_the_ports_it_names` | the wrong pair of ports cleared, or none | what happens when the main processor writes in the same clock: a choice here, measured nowhere |
| `the_timers_count_at_their_rates` | a wrong rate, target zero not meaning 256, an output that does not wrap at sixteen, that does not clear when read or that reads other than what it held | a wrong **phase** — the first count after an enable is only required within one period — and the part's behaviour when a tick and a read coincide |
| `each_deliberate_fault_is_caught` | a check that stopped being able to fail on one of eight faults: three in the loader, five in the RTL | a fault not on the list; and nothing here puts a fault in the **timing** argument above — the tests run with a processor cycle of two and of ten clocks, and no simulation of this kind can see a path that is late |
| `reset_reaches_the_ready_signature_with_no_x` | an `x` from uninitialised RAM reaching a port on the four-state simulator | |

One of the eight faults is worth a paragraph. A loader that **does not
wait for a block's first index** — it goes straight to comparing — was
put in and every test passed. The test's main processor wrote its next
byte in the very clock after it was answered, so the loader never saw
the port still holding the command's value, which is the only case the
wait exists for. The upload now also runs with a main processor that
lets sixty clocks pass before each write, and with it the fault is
caught at once: the first data byte, which the test makes zero on
purpose, is taken for a jump. **A real 5A22 is neither of those two
models**, and this loader has not yet been driven by `cpu5a22`.

## Not verified at all

- **Anything against a console**, a sound driver somebody else wrote, or
  blargg's SPC test ROMs (`docs/snes.md` §6: their terms have not been
  read, so they have not been fetched).
- `$F0`, the TEST register: not built. Its wait states, RAM write
  protect and timer halt do not exist here.
- The wiki's remark that a port read in the same cycle as a write of it
  can be wrong: not modelled, and a program written to re-read until
  stable — which is what the remark is for — sees stable bytes.
- **A wait cycle of the processor reads nothing** here, so it cannot
  clear a timer's output. Whether the part's can is not known
  (`ip/cpu/spc700/README.md`).
- Any behaviour on a real FPGA.
