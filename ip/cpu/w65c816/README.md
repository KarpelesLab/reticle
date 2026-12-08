# `w65c816`

A bus-cycle-accurate WDC 65C816: all 256 opcodes, emulation and native
modes, eight- and sixteen-bit accumulator and index registers, the
24-bit address with its bank byte, and `vda` / `vpa` saying which cycles
are internal. One bus cycle per enabled clock.

It is the processor inside the Super Nintendo's 5A22, and the first
piece of the console planned in [`docs/snes.md`](../../../docs/snes.md).
It is a package of its own and not an extension of
[`mos6502`](../mos6502): that core reproduces the NMOS part's faults,
its users depend on them, and it is unchanged.

**Nothing here has run on a part.** What is proved is what
[`tests/w65c816.rs`](../../../tests/w65c816.rs) checks in simulation and
what the FPGA flow reports. *What is measured and what is quoted* below
says which is which.

The header of [`rtl/w65c816.v`](rtl/w65c816.v) is the reference for
behaviour: the cycle table, every wrapping rule, the interrupt
sequences, and what the core does not do. This page is about evidence.

## Where it comes from

WDC's W65C816S datasheet — the register model, the opcode matrix, and
its table of every addressing mode drawn cycle by cycle — and public
documentation of the part. **No emulator's source and no other core's
was read** to write it. The test vectors are used as data: a state, a
result, a list of bus cycles. *One exception, made on 9 December 2026:*
for the single rule where the vectors and a console-tested ROM disagree
(below, the `(d,x)` pointer in emulation mode), what bsnes, ares and
Mesen2 do was read, as a description of behaviour, to learn which
witness they had followed. No code was taken from them.

## The port

```text
clk, rst_n
ce, rdy             in    a bus cycle ends at an edge where both are high
addr[23:0]          out   {bank, address}, valid for the whole cycle
dout[7:0], we       out   a write
din[7:0]            in    a read, taken at the edge that ends the cycle
vda, vpa            out   11 opcode fetch, 01 operand, 10 data, 00 internal
vp, ml              out   vector pull; read-modify-write in progress
emu, mf, xf         out   the E, M and X flags
irq, nmi            in    active high, synchronous to clk; nmi is an edge
waiting, stopped    out   WAI is waiting; STP has stopped
```

`addr`, `we`, `vda` and `vpa` depend on registers only, never on `din`,
so a wrapper can choose the length of a cycle from them before the data
arrives. `ce` is how it applies that length; `rdy` is for whatever takes
the bus away from outside.

## What is measured and what is quoted

### Measured: 5 080 400 single instructions, every bus cycle

[SingleStepTests/65816](https://github.com/SingleStepTests/65816) —
MIT, Thomas Harte et al. (the repository's `LICENCE`, read) — at commit
`307c63f5673c8c6b861c52f71ddb89212a227480`. For each opcode in each
mode, 10 000 cases (100 for `MVN` and `MVP`): the registers and memory
before, after, and **each cycle's address, data and pins**.

`every_singlestep_vector_matches_cycle_for_cycle` loads each case into
the RTL in the compiled simulator, answers the bus from the case's
memory, and compares every cycle's address, data, read/write, VDA, VPA,
VPB, E, M, X and MLB, then the registers and all of memory. The
instruction must be back at an opcode fetch exactly when the case's
cycles end.

| | files | cases |
|---|---|---|
| emulation mode | 256 of 256 pass completely | 2 540 200 of 2 540 200 |
| native mode | 256 of 256 pass completely | 2 540 200 of 2 540 200 |
| **all** | **512 of 512** | **5 080 400 of 5 080 400** |

By class, since every file passes the classes are simply all of them:
the 120 group-one encodings (ORA, AND, EOR, ADC, STA, LDA, CMP, SBC in
fifteen modes), the index and bit instructions, the 35 read-modify-write
encodings, 9 branches and BRL, 8 jumps and calls and 3 returns, 13
pushes and pulls and PEA / PEI / PER, BRK and COP, the 2 block moves,
REP / SEP / XCE / XBA, WAI, STP, WDM, and the 29 other implied ones.

**No case is excused and no vector was found to be wrong** — *so this
read until 9 December 2026. Since then 264 cases are held to a
different rule from the vector's, by name, and the section on
`($F7,x)` below says why: they are the vectors' reading of the `(d,x)`
pointer in emulation mode with DL ≠ 0, and a ROM whose author tested it
on a console says otherwise.* The first full run had 27 710 failures in
eleven files, and every one was the core:

| Files | What the core had wrong |
|-------|------------------------|
| `42.e`, `42.n` (20 000) | WDM's second byte was fetched as an operand; the part steps over it in an internal cycle |
| `40.n` (7 486) | RTI changed M and X when it pulled the status byte; the pins show them changing when the instruction ends |
| `00.e`, `02.e` (217) | after BRK or COP in emulation mode, S was not put back in page one |
| `17.e`, `27.e`, `57.e`, `77.e`, `97.e`, `d4.e` (7) | the pointer of `[d]`, `[d],y` and PEI wrapped inside the direct page in emulation mode with DL = 0, as `(d)`'s does. It does not |

The last row is the reason the vectors are worth their 2.6 GB: seven
cases in 90 000 hold a rule that reading the datasheet got wrong.

**One accommodation, and it is about the vectors.** Emulation-mode cases
begin with a stack pointer whose high byte is random. The part cannot
be in that state — S is `$01xx` for as long as E is set — and the cases
behave exactly as if the high byte were `$01`: every one of the
2 540 200 passes with it loaded so. This is the only place the harness
does not load what the file says.

### Measured: the harness against deliberate faults

A harness that passes everything proves nothing until it has been seen
to fail. Fourteen faults (thirteen until 9 December 2026), each one line
of the RTL replaced in the test,
each run against the committed cases (which must catch it — that is in
the gate) and against the files of the suite where it would show:

| Fault put in | Cases of the suite that fail | Committed case that fails |
|--------------|------------------------------|---------------------------|
| the pointer of `(d),y` does not wrap in its page (E = 1, DL = 0) | **0 of 80 000** (`11.e` … `f1.e`) | `lda ($FF),y, emulation, DL = 0` |
| the pointer of `(d)` does not wrap in its page | **0 of 80 000** (`12.e` … `f2.e`) | `lda ($FF), emulation, DL = 0` |
| the pointer of `(d,x)` does not wrap in its page, whatever DL is | 265 of 80 000: the 264 listed below, held to the rule, and `e1 e 8669` (DL = 0). *This row read "1 of 80 000 (`e1.e`)" while the rule was DL = 0's alone* | `lda ($F0,x), emulation, DL = 0, X = $0F` |
| the pointer of `(d,x)` wraps in its page only when DL = 0 — the vectors' rule, and the core's until 9 December 2026 | 264 of 80 000 (`01.e` … `e1.e`: 30, 35, 32, 46, 32, 28, 30, 31): each listed exception then passes as the vector has it, which fails it | `lda ($F7,x), emulation, DL != 0` |
| `d,x` does not wrap in the direct page | 21, 19, 18 of 10 000 (`b5.e`, `96.e`, `a1.e`) | `lda $F0,x, emulation, DL = 0` |
| the pointer of `[d]` and PEI wraps in its page, like `(d)` | 0, 0, 1 of 10 000 (`a7.e`, `b7.e`, `d4.e`) | `lda [$FF], emulation, DL = 0` |
| a read-modify-write's modify cycle is internal in emulation mode | 10 000 of 10 000 (`fe.e`, `06.e`) | `inc $C373,x, emulation` |
| an indexed write spends its extra cycle only across a page | 5 027, 5 066, 2 516 (`9d.e`, `91.e`, `fe.n`) | `sta $1000,x, eight-bit index, no page crossed` |
| a decimal digit past nine is not corrected | 4 743, 4 869 (`69.e`, `69.n`) | `adc #$46 to $58 with carry, decimal` |
| an implied instruction's second cycle claims `vda` | 10 000 of 10 000 (`ea.n`, `48.e`) | `xce with C set, native` |
| a sixteen-bit operand's bytes are swapped | 4 939, 4 999 (`a9.n`, `ad.n`) | `lda #$9234, native` |
| every emulation-mode stack access wraps in page one | 75, 37, 100 (`22.e`, `ab.e`, `6b.e`) | `jsl, emulation, S = $0100` |
| RTI's M and X reach the pins a cycle early | 7 486 (`40.n`) | `rti, native` |
| a taken branch across a page costs a cycle in native mode | 1 262 (`d0.n`) | `bne taken across a page, native` |

**Two faults are caught by none of the suite's cases.** In emulation
mode with DL = 0, the pointer of `(d)` and of `(d),y` is read from two
bytes that wrap inside the direct page. Counting the suite's cases
directly: of 80 000 emulation-mode cases of `(d)`, 279 have DL = 0 and
**none** of those has an operand of `$FF`; of 80 000 of `(d),y`, 321
and none. (`(d,x)` has one. The opposite rule — that `[d]`, `[d],y`
and PEI do *not* wrap — has seven.) So:

- **the wrap of `(d)` and `(d),y` is quoted, not measured.** It is in
  the core because the 6502 does it and the datasheet says emulation
  mode is the 6502's, and because the one `(d,x)` case that reaches the
  same rule agrees. Two committed cases pin it. If it is wrong, no test
  here would say so.
- `the_singlestep_vectors_catch_each_deliberate_fault` asserts which
  faults the suite reaches, so a later release of the vectors that
  reaches these two will fail that test and get this paragraph
  rewritten.

### Checked against the datasheet's drawing, not against a part

No vector contains an interrupt, a reset, a second instruction, or a
stalled bus. `a_program_runs_from_reset_to_stp` is a program, on the
four-state event simulator: reset, into native mode, a sum, a decimal
add, a `JSL` to a block move in another bank, an NMI, `WAI` ended by an
IRQ, back to emulation mode, `BRK`, `STP`. It asserts the answers and
the *shape* of the reset and of both native interrupt sequences — which
cycles are internal, what is pushed and in which order, the vector
address, `vp`. `stalling_the_bus_changes_no_cycle` runs it again with
`rdy` and `ce` held low in three patterns and requires the identical
bus trace.

That makes the interrupt sequences **consistent with a reading of the
datasheet**. It does not make them right.

### A second opinion: a test ROM on the console

gilyon's `cputest-basic.sfc` (MIT; fetched, never committed) — 1 107
tests of the instructions by their results in registers and memory —
runs on `examples/snes`'s console with this core inside `cpu5a22`, and
**the ROM says `Success`** (`tests/snes_oracle.rs`, `#[ignore]`d;
`docs/snes.md` §6.8). One byte of the ROM is changed, a wait for the
vertical blank made rarer. *This paragraph said until 3 December 2026
that the untouched ROM and `cputest-full` had not been run. Both have
been since:* the untouched `cputest-basic` says `Success` too, all
1 107 tests in 162.8 million clocks, and `cputest-full` is the next
section. It tests no cycle, no pin and no interrupt, so it adds
nothing to the five million vectors above but this: the core runs a
program somebody else wrote, from reset. Peter Lemon's `CPUTest/CPU`
ROMs (no licence: fetched and run only) are a third opinion of the
same kind: all 23 run to their end with no `FAIL`, `CPUMSC` included,
whose `WAI` is woken by an NMI and whose `STP` is followed by the reset
it asks for (§6.8 of `docs/snes.md` has the count).

### `($F7,x)` in emulation mode with DL ≠ 0: decided for the ROM, against the vectors

*This section was headed "An open disagreement" until 9 December 2026.*

`cputest-full`, 1 610 tests with the same one byte changed, runs to its
last test and prints `Success` — and on the way marked **12 tests
`Failed`**: `$0027`, `$0074`, `$015F`, `$0194`, `$0216`, `$02CC`,
`$0397`, `$046F`, `$04E0`, `$0518`, `$05D2`, `$0621`. Every one is an
instruction through `($F7,x)` with E = 1, D = `$011A` and X = `$EE`, so
that the pointer's low byte is at `$02FF` (*checked* on 9 December 2026
in the twelve entries of the ROM's own `tests-full.txt`, each of which
also carries the note "This tests undocumented behavior"). The ROM's
README says, under "What undocumented behavior is tested?":

> In emulation mode when the low byte of D is nonzero, the (direct,X)
> addressing mode behaves strangely: The low byte of the indirect
> address is read from `direct_addr+X+D` without page wrapping (as
> expected). The high byte is read from `direct_addr+X+D+1`, but the +1
> is done *with* wrapping within the page. For example: Emulation=1,
> D=$11A, X=$EE, and the instruction is `lda ($F7,X)`. Here
> $F7 + $11A + $EE = $2FF. The low byte of the address is read from
> $2FF and the high byte from $200.

and "This behavior only applies to this addressing mode, and not to
other indirect modes." The core read the high byte from `$0300`, and so
do **264 SingleStepTests vectors** — every emulation-mode `(d,x)` case
at `307c63f5` with DL ≠ 0 and the pointer's low byte on the last byte
of a page: `01.e` 30, `21.e` 35, `41.e` 32, `61.e` 46, `81.e` 32,
`a1.e` 28, `c1.e` 30, `e1.e` 31 (counted again on 9 December 2026, the
same; 263 into the next page of bank 0, and `e1 e 4055` from `$FFFF` to
`$0000`).

**What was found on 9 December 2026, and how much of it is a reading.**
This section said two independent witnesses disagreed and "**neither
says it measured a console**". Of the ROM, that was a reading of its
README alone; its history says more.

- **The ROM's author found the rule on a console** — *quoted from the
  ROM repository's commit log, not measured here*. Commit `bf38f8c0`
  (26 October 2023), "Disable (dp,X) E=1 test that fails on real SNES -
  requires research", comments out the test that expected the
  documented behaviour — D = `$0101`, X = `$10`, `($EE,x)`, the pointer
  from `$01FF` and `$0200` — with the note "This fails on SNES despite
  matching the documentation". Commit `6079eefa`, three days later, puts
  the `($F6,x)` and `($F7,x)` tests in its place and writes the README
  paragraph above. The ROM's README never says it ran on a console; its
  commit log does.
- **The vectors are an emulator's output.** SingleStepTests/65816 issue
  #3 and pull request #11 (October 2026) trace a `(d,x)` defect in the
  vectors to "the generator, CLK's 65816 core", and its maintainer
  regenerated the `(d,x)` files from it. Nothing in that repository
  says the cases were compared with a part, and none of its issues
  raises DL ≠ 0. (The defect was the DL = 0 case `e1 e 8669`, which
  `307c63f5` has right, and with which the core agrees.) So 264 cases
  to one rule was never 264 witnesses: it is one emulator's reading,
  sampled 264 times.
- **The emulators held closest to consoles follow the ROM.** Mesen2
  commit `c0ea1245` (29 October 2023, the day of the ROM's commit),
  "Fixed CPU 6502 emulation mode edge case regarding wrapping behavior
  for (direct, x) addressing mode": in emulation mode with DL ≠ 0, when
  the high byte's address would cross into the next page it is taken
  from the start of the low byte's page instead. ares pull request
  #1410 (February 2024) and bsnes commit `ccbe394e` (March 2024),
  "emulate (direct,X) wraparound bug in emulation mode", do the same,
  both citing `cputest-full`. None is independent of the ROM — each
  adopted it — but none disputes it.
- **WDC's datasheet does not cover it.** Its §8.2, *quoted through a
  NESdev forum post* (thread t=14281; the datasheet itself was not
  reopened), keeps emulation-mode direct addressing in the direct page
  except for `[d]`, `[d],y` and PEI, and says nothing of DL ≠ 0 or of a
  pointer's second byte. It neither supports nor contradicts the rule.

**Decided: the ROM.** Between an emulator's reading and a recorded
observation of a console, taken up by every emulator measured against
consoles, the observation wins. In emulation mode the step from a
`(d,x)` pointer's low byte to its high byte now stays in the page
**whatever DL is**. With DL = 0 that is what it did already; the low
byte's own address is unchanged (with DL ≠ 0, `D + d + X`, no wrap).
Nothing else moved: `(d)`, `(d),y`, `[d]`, `d,x` and native mode are as
they were, and the ROM says the rule is this mode's alone.

**How the vectors are used now.** The 264 are named, file by file, in
`DX_PAGE_WRAP_EXCEPTIONS` in `tests/w65c816.rs`, and none is skipped.
Each runs twice: **as the vector has it**, where it must fail at exactly
the pointer's high-byte cycle with exactly the address the rule gives;
and **with that one read moved there**, where every other cycle, the
registers and all of memory must still match the vector. A case the
rule reaches that is not on the list fails the run, and so does a name
on the list that the rule does not reach. Run on 9 December 2026 on the
sixteen `(d,x)` files at `307c63f5`: **160 000 of 160 000, 264 of them
held to the rule.** The rest of the suite was not run again: the change
is one term that only the `(d,x)` mode reaches. A committed case,
`cputest-full`'s own `lda ($F7,x)`, pins the rule in the gate, and the
fourteenth fault above — the old rule put back — must fail it.

**Run on the console the same day.** `cputest-full`, the same one byte
changed, now prints `Success` at its last test, `$0649`, with **no test
marked `Failed`** — all 1 610, the twelve included — in 32.8 million
clocks (`gilyon_cputest_full_passes_on_the_console`, `#[ignore]`d,
1 000 s). That is the ROM agreeing with a core built to its rule, which
is what it can say; it is not a second witness.

**What remains unverified.** No 65C816 or 5A22 has run this here. The
rule rests on one person's observation of a console, recorded in a
commit message and believed by three emulators; this repository has not
seen a part do it. It is not known for a WDC W65C816S outside a SNES —
the 5A22 contains the core, but a difference between dies is not ruled
out. *This section ended, until 9 December 2026: "A real 65C816 or 5A22
running that one instruction would settle it, and nothing here can. If
the ROM is right, the change is in the pointer's `+1` in emulation mode
with DL ≠ 0, for `(d,x)` alone, and those 264 vectors would then
fail." The change made is the one it predicted; a console is still
what would settle it.*

### Not verified at all

- **Interrupt timing to the cycle.** The core decides once, in an
  instruction's last cycle. The datasheet has the part sampling a cycle
  earlier. Which an edge in the last cycle should be is not measured,
  and the 5A22 wrapper is told to expect to delay its lines
  (`docs/snes.md` §3.1).
- NMI and IRQ taken in emulation mode: the program takes both in
  native mode. (BRK and COP are measured in both modes; they are
  instructions, and the vectors have them.)
- An NMI arriving *during* an interrupt sequence or a block move.
- ABORT: not implemented. See the RTL header.
- Any behaviour on a real FPGA. The core has been mapped, placed and
  routed; no bitstream of it has been loaded.

## What each test would and would not catch

| Test | Catches | Does not catch |
|------|---------|----------------|
| `the_committed_vectors_match_cycle_for_cycle` (gate) | a wrong address, byte, pin, register or cycle count in the 67 cases written here — at least one per addressing mode and per instruction with a shape of its own | anything in an instruction it has no case for: no ORA, AND, EOR or CMP, no eight-bit SBC, no sixteen-bit decimal ADC. The cases were written from the RTL's own rules, so they are a regression set and **not independent evidence** |
| `the_committed_vectors_catch_each_deliberate_fault` (gate) | a committed case that stopped being able to fail | a fault not on the list |
| `a_program_runs_from_reset_to_stp` (gate) | reset, interrupts, WAI, mode switches and a block move working together; an `x` reaching the bus | cycle-exact interrupt timing; anything the program does not do |
| `stalling_the_bus_changes_no_cycle` (gate) | a cycle lost, repeated or changed by `rdy` or `ce` | a stall pattern that matters and is not one of the three |
| the two `#[ignore]`d tests | everything in the first row, over five million independent cases; for the 264 listed `(d,x)` cases, a core that differs from the vector anywhere but the one read the rule moves, and a list gone stale | the two unreached rules above; interrupts; whether the `(d,x)` rule is the part's (above) |

The exhaustive run is `#[ignore]`d because it needs 2.6 GB of vectors
and minutes of simulation. To run it:

```sh
git clone https://github.com/SingleStepTests/65816 \
    ~/.cache/reticle/singlestep-65816/307c63f5673c8c6b861c52f71ddb89212a227480
cargo test --release --test w65c816 -- --include-ignored --nocapture
```

or set `RETICLE_65816_VECTORS` to a checkout. Without either, both
ignored tests print what is missing and pass, so **a green run may have
skipped them**. `W65C816_ONLY=a1.e,b1` restricts the run to named files.

## Footprint and timing

Measured by `reticle fpga`, the core alone, no constraints:

| Target | Command | Cells | LUT depth |
|--------|---------|-------|-----------|
| ECP5 45F | `--device ecp5-45f-CABGA381` | 3837 LUT4, 280 CCU2C, 215 TRELLIS_FF (3847 LUT4 before the `(d,x)` change of 9 December 2026, which the generated table measured too; the XC7A100T row and the timing below were measured before it and not again) | 14 |
| XC7A100T | `--device xc7a100t-fgg484 --speed-grade 2` | 2970 LUT6, 130 CARRY4, 215 flip-flops (204 FDCE, 11 FDPE) | 9 |

```sh
reticle fpga ip/cpu/w65c816/rtl/w65c816.v --top w65c816 --device ecp5-45f-CABGA381 --report
reticle fpga ip/cpu/w65c816/rtl/w65c816.v --top w65c816 --device xc7a100t-fgg484 --speed-grade 2 --report
```

No block RAM, no multiplier, no memory of any kind. The footprint table
in [`docs/ip-library.md`](../../../docs/ip-library.md) has the generic
LUT4 and LUT6 mappings and the iCE40 one beside these, regenerated by
`tests/ip_library.rs`.

It is about two and a half times `mos6502` (1588 LUT4 on the same
ECP5), for a datapath twice as wide, 256 opcodes instead of 151, and
decimal arithmetic in two widths. Nothing has been done to make it
small.

### Timing: 10.66 ns routed on the XC7A100T, by the flow's own model

```sh
reticle fpga testdata/w65c816/timing_harness.v ip/cpu/w65c816/rtl/w65c816.v \
    --top timing_harness --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/w65c816/timing_xc7a100t_fgg484.rcf \
    --timing-driven --bitstream /tmp/harness.bit
```

`routed timing estimate: sys 10.66 ns of 10 ns` — **94 MHz**, asked for
100. The core has 56 ports and would be timed mostly through pads if it
were routed bare, so
[`timing_harness.v`](../../../testdata/w65c816/timing_harness.v) shifts
its inputs in from one pin and folds its registered outputs onto
another; what is timed is the core's own paths, with `din` coming from a
register beside it. The latest endpoint is the Z flag, through the
arithmetic. The build decoded cleanly: 187 894 configuration bits set,
**0 unexplained**, and the interconnect arcs they select are exactly
the ones the router chose.

What that number is and is not:

- It is the flow's timing model, fitted to Vivado's timer at speed
  grade 2 — **an estimate, not a sign-off**, and not a measurement on a
  part. Vivado was not run.
- It is one placement seed.
- `docs/snes.md` plans a system clock of 85.9 MHz (11.64 ns), which
  this meets with a nanosecond in hand *behind a harness*. In the
  console `din` comes from an address decoder and a memory, not from a
  neighbouring register; the wrapper should register it, and has at
  least 24 system clocks per bus cycle to do so.
- **The first version was 23.95 ns.** Two changes brought it down, both
  re-run against all 5 080 400 vectors: the opcode decoder now sits in
  front of a register (`op`, `am`) instead of in front of the
  arithmetic, and the four decimal digits are worked out for both
  carries and selected, instead of rippling. The first is why the core
  has eleven more flip-flops than it needs.

**No ECP5 timing estimate.** The repository's own ECP5 place-and-route
knows only the 12F (`no Project Trellis part is known for device
ecp5-45f-CABGA381`), and the 45F flow stops at the netlist for nextpnr,
which was not run. The LUT depth of 14 is all there is; `mos6502` has 16
on the same part.
