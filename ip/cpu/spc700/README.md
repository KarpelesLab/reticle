# `spc700`

A cycle-accurate Sony SPC700: all 256 opcodes, A, X, Y, SP, PC and the
status byte with its direct-page flag, over a 16-bit address and an
8-bit data bus. One cycle per enabled clock, and each cycle is a read, a
write or a wait.

It is the processor inside the Super Nintendo's sound module, and step 8
of the console planned in [`docs/snes.md`](../../../docs/snes.md). It is
the core alone: the RAM, the timers, the four ports and the boot ROM
belong to `snes_apu`.

**Nothing here has run on a part.** What is proved is what
[`tests/ip_spc700.rs`](../../../tests/ip_spc700.rs) checks in simulation
and what the FPGA flow reports. *What is measured and what is quoted*
below says which is which.

The header of [`rtl/spc700.v`](rtl/spc700.v) is the reference for
behaviour: every instruction's cycles, the wrapping rules, and what the
core does not do. This page is about evidence.

## Where it comes from

What each opcode does, its length, its cycle count and its flags are
public documentation: the SNESdev wiki's "SPC-700 instruction set" and
anomie's `spc700.txt`. **What happens in each of those cycles is in
neither**, and is read off the test vectors, used as data: a state, a
result, a list of cycles. [`tools/spc700_model.py`](../../../tools/spc700_model.py)
is that reading written down — a model of one instruction in a page of
Python, which the RTL was then written from. **No emulator's source and
no other core's was read.**

## The port

```text
clk, rst_n
ce                  in    a cycle ends at an edge where it is high
addr[15:0]          out   valid for the whole cycle
dout[7:0], we       out   a write
din[7:0], rd        in    a read, taken at the edge that ends the cycle
sync                out   this cycle fetches an opcode
sleeping, stopped   out   SLEEP or STOP has been executed
```

`addr`, `rd` and `we` depend on registers only, never on `din`. A cycle
with `rd` and `we` both low is a *wait*: nothing is transferred, and
`addr` means nothing.

## What is measured and what is quoted

### Measured: 256 000 single instructions, every cycle

[SingleStepTests/spc700](https://github.com/SingleStepTests/spc700) —
MIT, © 2024 SingleStepTests (the repository's `LICENSE`, read) — at
commit `67d15f492b2740964abd4efd1229e0ec9c342228`. For each opcode,
1 000 cases: the registers and memory before, after, and **each cycle's
kind, address and byte**.

`every_singlestep_vector_matches_cycle_for_cycle` loads each case into
the RTL in the compiled simulator, answers the bus from the case's
memory, and compares every cycle's kind, address and byte, then the
registers and all of memory. The instruction must be back at an opcode
fetch exactly when the case's cycles end.

| | files | cases |
|---|---|---|
| **all 256 opcodes** | **256 of 256 pass completely** | **256 000 of 256 000** |

**No case is excused and no vector was found to be wrong.** The model
was held to the vectors before any RTL existed. Its first run differed
in one opcode of 256, `DBNZ Y`, and its second in the sixteen `TCALL`s —
both about which discarded reads the vectors record a byte for, not
about what the instructions do — and the RTL written from it passed all
256 000 on its first run. That is a fact
about the method, not a boast about the core: the vectors were the
specification for the cycles, so there was nothing for them to
contradict.

**Two accommodations, and both are about the vectors.**

- **A wait has no address.** 195 940 of the suite's 1 182 940 cycles
  are of kind `wait`, with `null` for the address and the byte. The
  harness requires that the core neither reads nor writes in such a
  cycle and compares nothing else, because there is nothing else. So
  **what the part does on its bus in a wait cycle is not measured** —
  see below.
- **A discarded read has no byte.** Where the part reads a byte and
  throws it away — the second cycle of every implied instruction — the
  vectors record the address and `null` for the byte, even when the
  case's memory holds one there. The harness compares the address and
  answers with `$5A`, so a core that *used* the byte would compute with
  that. SLEEP and STOP are recorded as the fetch and three rounds of
  such a read and a wait, with no end; the harness compares those seven
  cycles and requires `sleeping` or `stopped` instead of a fetch.

### Measured: the harness against deliberate faults

A harness that passes everything proves nothing until it has been seen
to fail. Fifteen faults, each one line of the RTL replaced in the test,
each run against the committed cases (which must catch it — that is in
the gate) and against the files of the suite where it would show:

| Fault put in | Cases of the suite that fail |
|--------------|------------------------------|
| an implied instruction's second cycle is a wait, not a discarded read | 1 000 of 1 000 (`00`, `1c`, `5d`) |
| a store through `[d]+Y` waits before the pointer, as a read does | 1 000 of 1 000 (`d7`) |
| an index added to a direct-page offset carries out of the page | 495, 489, 494, 475, 489, 503 of 1 000 (`14`, `f4`, `d4`, `bb`, `c7`, `de`) |
| the second byte of a direct-page word or pointer carries out of the page | **3, 1, 4, 6, 11, 3** of 1 000 (`17`, `f7`, `3a`, `5a`, `ba`, `da`) |
| the pointer of `JMP [!a+X]` wraps inside its page | **6** of 1 000 (`1f`) |
| the bit number of `m.b` is left in the address | 870, 861, 870, 892 (`0a`, `aa`, `ca`, `ea`) |
| H after a subtraction is taken from the operand before it is inverted | 1 000 of 1 000 (`a8`, `a4`, `9a`) |
| CLRV leaves H alone | 535 (`e0`) |
| `MOVW YA, d` takes Z from the high byte alone | **4** (`ba`) |
| DIV sets H only when X's low nibble is smaller than Y's, not when equal | 74 (`9e`) |
| DIV does not subtract when its dividend's top bit was rotated out | 609 (`9e`) |
| TSET1 and TCLR1 set N and Z from the operand, not from A minus it | 488, 514 (`0e`, `4e`) |
| DAS leaves a high digit past nine alone when C is set | 229 (`be`) |
| BRK leaves I set | 478 (`0f`) |
| a taken branch costs one cycle more, not two | 510, 1 000, 522 (`10`, `2f`, `f0`) |

**Every fault is reached**, but the bold rows are reached by a handful
of cases in a thousand: the page-wrapping rules rest on single-digit
counts, and `[d]+Y`'s pointer wrap (`f7`) on **one** case. They are
measured; they are not measured often. `the_singlestep_vectors_catch_each_deliberate_fault`
asserts each is reached at all.

One fault was tried and removed because **it was not a fault**: taking
DAS's low-digit test from A before the high digit is adjusted, rather
than after. No case failed, in 1 000, because subtracting `$60` cannot
change a low nibble — the two are the same function. The RTL keeps the
two-step form the documentation describes.

### A second opinion: a test ROM

gilyon's `spctest.sfc` (MIT; fetched, never committed) — 1 368 tests of
every opcode but SLEEP and STOP, by their results in registers and
memory — **says `Success`** with this core in `snes_apu`, both with its
three programs put straight into sound RAM and with the ROM whole on
the console, uploading them itself (`tests/snes_oracle.rs`,
`#[ignore]`d; `docs/snes.md` §6.8). It tests no cycle and no dummy
read, so it adds nothing to the vectors above but that the core runs
programs somebody else wrote. Peter Lemon's `SPC700INC` (no licence:
fetched and run only) is a third of the same kind: its sound program,
fourteen tests of the increment instructions by result and flags,
reports every one passed on `snes_apu` — once it was given the second
of the part's time it waits between tests, which an earlier budget did
not (`docs/snes.md` §6.8). So do the other six `CPUTest/SPC700`
programs (`ADC`, `AND`, `DEC`, `EOR`, `ORA`, `SBC`): 162 tests in all,
every one reported passed (run 4 December 2026). Like `spctest`, they
check results and flags, not cycles.

### Not verified at all

- **A wait cycle's bus.** `docs/snes.md` quoted anomie's `spc700.txt` as
  saying the part has no cycle without a bus access. The vectors record
  one in six cycles as a wait with no address, and cannot say whether
  the part idles or reads something there. This core transfers nothing
  in a wait. What depends on it: a register that changes when read —
  the sound module's three timer outputs — is not touched by a wait
  here, and would be on a part that reads in those cycles from an
  address that happens to be one. Nothing in this repository measures
  which.
- **Reset.** No vector has one. The core clears every register, reads
  `$FFFE` and `$FFFF` and starts there; the part's own sequence and the
  values it leaves in A, X, Y, SP and the status byte are not known
  here. `a_program_runs_from_reset_to_stop` holds the core to *this*
  description, which is a reading.
- **Interrupts.** The part has an interrupt enable flag; EI and DI set
  and clear it and that is measured. The sound module connects no
  interrupt source, so the core has no request input, takes no
  interrupt, and SLEEP never wakes.
- Any behaviour on a real FPGA. The core has been mapped, placed and
  routed; no bitstream of it has been loaded.

## What each test would and would not catch

| Test | Catches | Does not catch |
|------|---------|----------------|
| `the_committed_vectors_match_cycle_for_cycle` (gate) | a wrong address, byte, direction, register or cycle count in 1 724 cases, six or more for every opcode | anything the model has wrong: the cases are **the model's word** (`tools/spc700_model.py corpus`), so they are a regression set and not independent evidence. They are evidence exactly as far as the model agrees with the suite, which it does on all 256 000 cases (`spc700_model.py check`) |
| `the_committed_vectors_catch_each_deliberate_fault` (gate) | a committed set that stopped being able to fail on one of the fifteen faults | a fault not on the list |
| `a_program_runs_from_reset_to_stop` (gate) | reset, a loop, CALL and RET, MUL working together on the four-state simulator; an `x` reaching the bus; a cycle count that is not the sum of the documented lengths | anything the program does not do; whether reset is the part's |
| `withholding_the_enable_changes_no_cycle` (gate) | a cycle lost, repeated or changed when `ce` is held low | a pattern that matters and is not one of the three |
| the two `#[ignore]`d tests | everything in the first row, over 256 000 independent cases | a wait's address; reset; interrupts |

The committed cases are half random and half *biased*: registers and
bytes that are often `$00`, `$FF`, or whatever puts an indexed address
on the last byte of a page, with more cases for the opcodes whose result
turns on a coincidence (64 for DIV, 32 each for DAA and DAS). That is
what lets 1 724 cases catch the wrapping faults the suite catches with
three in a thousand.

The exhaustive run is `#[ignore]`d because it needs 97 MB of vectors. It
takes seconds. To run it:

```sh
git clone https://github.com/SingleStepTests/spc700 \
    ~/.cache/reticle/singlestep-spc700/67d15f492b2740964abd4efd1229e0ec9c342228
cargo test --release --test ip_spc700 -- --include-ignored --nocapture
python3 tools/spc700_model.py check \
    ~/.cache/reticle/singlestep-spc700/67d15f492b2740964abd4efd1229e0ec9c342228
```

or set `RETICLE_SPC700_VECTORS` to a checkout. Without either, both
ignored tests print what is missing and pass, so **a green run may have
skipped them**. `SPC700_ONLY=9e,cf` restricts the run to named files.

## Footprint and timing

Measured by `reticle fpga`, the core alone, no constraints:

| Target | Command | Cells | LUT depth |
|--------|---------|-------|-----------|
| XC7A100T | `--device xc7a100t-fgg484 --speed-grade 2` | 1541 LUT6, 60 CARRY4, 97 flip-flops (96 FDCE, 1 FDPE), 24 MUXF7, 8 MUXF8 | 12 |

```sh
reticle fpga ip/cpu/spc700/rtl/spc700.v --top spc700 --device xc7a100t-fgg484 --speed-grade 2 --report
```

No block RAM, no multiplier: MUL is eight steps of shift and add in the
cycles the instruction has anyway, and DIV nine of shift and subtract.
The footprint table in [`docs/ip-library.md`](../../../docs/ip-library.md)
has the generic LUT4 and LUT6 mappings, the iCE40 and the ECP5 ones,
regenerated by `tests/ip_library.rs`.

### Timing: 11.49 ns routed on the XC7A100T, by the flow's own model

```sh
reticle fpga testdata/spc700/timing_harness.v ip/cpu/spc700/rtl/spc700.v \
    --top timing_harness --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/spc700/timing_xc7a100t_fgg484.rcf \
    --timing-driven --bitstream /tmp/harness.bit
```

`routed timing estimate: sys 11.49 ns of 10 ns` — **87 MHz**, asked for
100. As for `w65c816`, the core sits behind a four-pin harness so that
what is timed is its own paths. The latest endpoint is the Z flag. The
build decoded cleanly:
103 432 configuration bits set, **0 unexplained**, and the interconnect
arcs they select are exactly the ones the router chose.

What that number is and is not:

- It is the flow's timing model — **an estimate, not a sign-off**, not
  Vivado's and not a measurement on a part. One placement seed.
- `docs/snes.md` plans a system clock of 85.9 MHz (11.64 ns). This
  meets it with **0.15 ns** in hand, which is no margin. But the core
  is enabled once in about eighty-four of those clocks — it runs at
  1.024 MHz — so every path in it has many clocks to settle and is, in
  the console, a multicycle path that a constraint can say so about.
  Nothing has been done to shorten it: the opcode is decoded, the
  sequence chosen and the arithmetic done in one clock, and a register
  after the decode, as `w65c816` has, is the first thing to try if the
  number has to come down.
