# `armv4t`: an ARMv4T-compatible processor core

A 32-bit processor core that runs the ARMv4T instruction set — ARM state
and Thumb state, the seven processor modes, the seven exceptions — on the
two-port request/ready bus [`rv32i`](../rv32i) uses, so that it drops
into the same kind of system. A stock `arm-none-eabi-gcc -march=armv4t`
compiles for it.

**This is not an Arm product.** It is an independent implementation,
written for this library from public documentation: the *ARM Architecture
Reference Manual* (ARM DDI 0100, the edition that covers ARMv4T) and the
*ARM7TDMI Data Sheet* (ARM DDI 0029). "ARM", "Thumb" and "ARM7TDMI" are
trademarks of Arm Limited; they are used here only to say what the core
is compatible with, which is why the package is named for the
architecture and not for any part. Arm has not reviewed, licensed or
endorsed it. No Arm RTL, no netlist and no microcode is in this
repository, and **no other core's and no emulator's source was read** to
write it: what an instruction does with the registers and the flags is a
publicly documented fact about an architecture, and this is an
implementation of those facts from that documentation.

Why ARMv4T and nothing newer is at the end of this page, with what a
later architecture would need.

**What "from the manual" means here, exactly.** The model and the RTL
were written from the architecture as those two documents describe it,
by an author working from knowledge of them rather than with the PDFs
open: no page of either was re-read and checked off during the work,
and this page therefore gives no section numbers. So every statement
below of the form "the manual says" is a *reading, quoted and not
checked*, in this project's sense — until something measured it. What
measured most of them is the independent vector set of layer 2, which
agrees with the core on every instruction the manual defines, in every
class but one; where that layer does not reach, the tables below say so.

The interface, every instruction, the exception table, the clocks each
instruction takes and the list of UNPREDICTABLE cases with what this core
does in each are in the header of [`rtl/armv4t.v`](rtl/armv4t.v). This
page is about the three things a header cannot hold: **what the claim
is**, **what it was checked against**, and **what was not checked**.

## The claim, and the one it does not make

**Software-visible behaviour, not cycles.** After every instruction the
registers of every mode, the status registers and memory hold what the
architecture says they hold, and exceptions are taken with the vectors,
return addresses and status changes it gives. That is the whole claim.

It is **not cycle-exact and it is not an ARM7TDMI**. That part has a
three-stage pipeline, takes a number of sequential, non-sequential and
internal cycles per instruction that its data sheet tabulates, fetches
the two words after a branch before it takes it, and multiplies in a
time that depends on the multiplier. None of that is here: this is a
multi-cycle machine that fetches each instruction once, makes only the
data accesses the instruction architecturally makes, and takes eight
cycles over any product.

That is the right trade for a general-purpose core and the wrong one for
a console. A later example that needs a program to see the *time* an
instruction takes — raster effects timed by counting instructions, a
prefetch buffer a program can read back, a timer compared against a loop
— would have to add, on top of what is here:

- the data sheet's cycle count for every instruction, including the
  internal cycles of shifts by register, loads, and multiplies with their
  early termination by multiplier value — a table of counts and a counter
  that stretches each instruction to it, since this core is in most cases
  *slower* per instruction, not faster, and would then need to be made
  faster first (a real pipeline) or clocked several times per machine
  cycle;
- the bus trace: the opcode fetches at PC+8 and PC+12 that a real
  pipeline performs and software can observe through open-bus reads and
  self-modifying code, and the sequential/non-sequential marking a wait
  state generator keys on;
- the base *updated* abort model and the exact partial state of an
  aborted LDM, if anything depended on them;
- the UNPREDICTABLE cases as that silicon resolves them, where programs
  came to rely on them.

The SingleStepTests vectors below carry bus transactions and cycle
numbers for exactly this purpose. **This package does not use them**: it
compares the architectural result and the data accesses, and reads
neither the cycle field nor the access kind, nor the instruction fetches.

## The microarchitecture

Multi-cycle, with one refinement. The alternatives were a short
pipeline — two or three stages, as the original has — or a plain
fetch/decode/execute sequence like `rv32i`'s.

A pipeline was not chosen because nearly everything hard about this
architecture is hard *in* a pipeline: a status register any instruction
may write and every instruction reads, a register file whose address
depends on the mode, a PC that is a general register, block transfers
of up to sixteen words, and aborts that have to leave all of it
restartable. A multi-cycle machine has no hazards, so each of those is a
state and not a forwarding path, and the abort model is a matter of
*when a write happens* rather than of what to undo. On an FPGA the
register file is distributed RAM with asynchronous reads, which is what
makes a two-clock data-processing instruction possible without a
pipeline register.

The refinement is that **the fetch overlaps the last cycle of the
previous instruction** whenever that cycle uses neither memory port and
does not change the PC. Straight-line code then spends no cycle in a
state that only fetches: a data-processing instruction is two clocks, a
skipped one is one. The core still never requests both ports in the same
cycle, so one physical memory port can serve both.

**Measured, instructions per clock**, against memories that answer in the
cycle they are asked (`cargo test --test ip_armv4t -- --nocapture`
prints them; none is asserted):

| workload | events | clocks | per clock |
|---|---|---|---|
| the compiled C program, `main.c` as ARM code | 10 924 | 25 460 | **0.429** |
| the compiled C program, `main.c` as Thumb code | 14 504 | 33 621 | **0.431** |
| the committed random corpus (heavy in exceptions and block transfers) | 3 900 | 10 144 | **0.384** |

So about 2.3 clocks per instruction on compiled code. An "event" is a
retired instruction or an exception entry.

There is **no hard multiplier**: the product is made by shift and add,
four bits of the multiplier per clock. That is a decision about this
flow as much as about the core. `docs/fpga-trellis.md` records that the
ECP5 backend cannot place a `MULT18X18D`, and that a multiply left to
lookup tables costs 962 LUT4 at 49 levels for one 18 by 18; a 32 by 32
written as `a * b` measured 7 435 LUT4 at depth 91 for this core's
first version, against 4 565 at depth 24 for the same version with the
serial one. A
`DSP48E1` on the 7-series would make MUL two or three clocks instead of
ten; that is not built, and a parameter choosing it would be the right
shape for it.

## How it is verified

Three layers, and a statement of which claims rest on which, because
**the first layer shares a reader with the core** — the model and the RTL
were written by the same hand from the same manual, and a misreading
passes any comparison between them.

### 1. A model, and the core held to it instruction for instruction

[`tools/armv4t_model.py`](../../../tools/armv4t_model.py) is a clean-room
model of the instruction set: Python, standard library only, written
from the manual. It has no cycles in it at all.

[`tools/armv4t_gen.py`](../../../tools/armv4t_gen.py) writes instruction
streams. It does not write a program and then run it; it runs the model,
and when the PC reaches a word nothing has defined it makes up an
instruction *for the state the machine is in at that moment*, tries it on
a copy, and keeps it only if the model does not call it UNPREDICTABLE in
that state, its data accesses land in the data half of memory, and any
jump lands on fresh code. So a stream loads, stores, branches and changes
mode and state through values it computed, and every instruction in it
is one the manual defines the result of. Interrupt lines are raised and
dropped at random, fetches and data accesses are aborted at random, and
the handlers return — so every aborted instruction is run again, which is
the test that an abort left the machine restartable.

`tests/ip_armv4t.rs` runs each stream on the RTL and compares the
**retirement trace** with the model's, line for line: the address, the
word, the state, the exception entered, the CPSR and SPSR afterwards,
every register written (by physical register, so a write to the wrong
bank is a difference) and every data access with its byte lanes and
data.

- **In the gate:** five committed streams, 3 900 records
  (`testdata/ip/armv4t/*.trace`), with memories that are always ready,
  then two of them again against memories that stall at random on both
  ports. A sixth test checks the committed streams are byte for byte
  what the model and generator write today, so a model fix cannot leave
  a stale stream behind.
- **`#[ignore]`d:** `a_long_random_run_matches_the_model` generates 160
  fresh streams. Last run: **250 170 records, no difference.**

The `directed` stream starts with sequences aimed at what a random
stream reaches too rarely: every shift type at amounts 0, 1 and 31 by
constant (which is LSL #0, LSR #32, ASR #32 and RRX) and at 0, 1, 31,
32, 33, 64, 255 and 256 by register, each followed by an `ADC` that
folds the carry out into a register; the arithmetic operations at the
overflow boundaries; and block transfers with the base register in the
list, first and not first, with and without writeback, in both states,
through the User bank, and as an exception return.

**What this layer would catch:** any difference between the RTL and the
model — a wrong wire, a missed case, a flag, a bank, a writeback, a byte
lane, an interrupt taken an instruction late. **What it would not:** a
misreading of the manual, because both sides have it; and anything
UNPREDICTABLE, because the generator keeps those out.

**The harness was checked against deliberate faults**, each made by
editing the RTL text in the test and requiring the committed corpus to
fail:

| fault put in | caught by |
|---|---|
| the carry out of `LSR #32` cleared instead of taken from bit 31 | `directed`, record 21: `MOVS r1, r0, LSR #32`, CPSR `60000013` expected, `40000013` got |
| a block load leaves the written-back address in the base instead of the loaded word | `directed`, record 439: Thumb `LDMIA r5!, {r5, r6}` |
| `STM` with the base first in the list stores the base's new value | `directed`, record 405: `STMIA r5!, {r5, r6}` |
| a Thumb-state interrupt's link register one instruction short | `directed`, record 436: an IRQ taken in Thumb state, `r14_irq` |

Two things those runs taught that are worth more than the four rows.
The first fault tried on the block transfer — removing the "not when the
base is loaded" term from the writeback enable — **was not caught,
correctly**: the term is redundant, because the held loaded value
already takes the write, and a harness that had flagged it would have
been wrong. It is kept in the test as a fault that must *pass*. And the
ARM form of the second row, `LDMDB r5, {r5, r6}`, **did not catch its
fault**: the word that sequence loads into the base happens to equal the
address the faulty core writes there. The Thumb sequence beside it does
catch it; a directed test whose expected value coincides with the wrong
one is the kind of thing to look for when adding to that list.

### 2. Independent vectors: SingleStepTests

[SingleStepTests/ARM7TDMI](https://github.com/SingleStepTests/ARM7TDMI)
is a set of 2 250 000 single-instruction tests in 45 classes of 50 000:
a full register state, one opcode, the data the instruction read, and
the register state and writes afterwards. Nobody here wrote them, and
they are used as black-box data.

- **Licence:** MIT (`Copyright (c) 2024 SingleStepTests`).
- **Never committed.** `RETICLE_SST_ARM7TDMI` names the directory holding
  the `.json.bin` files; without it the tests look in
  `~/.cache/reticle/singlestep-arm7tdmi/<commit>/v1`, the layout `reticle
  fetch` uses for the chip databases, and skip with a printed reason if
  it is not there. `reticle fetch` does not know this set; it was put
  there by hand, from commit
  `e3097d88d428752736b949d94c094d5da50f0db6`:

  ```sh
  d=~/.cache/reticle/singlestep-arm7tdmi
  curl -L https://codeload.github.com/SingleStepTests/ARM7TDMI/tar.gz/e3097d88d428752736b949d94c094d5da50f0db6 \
      | (mkdir -p $d/e3097d88d428752736b949d94c094d5da50f0db6 && tar -xz --strip-components 1 -C $d/e3097d88d428752736b949d94c094d5da50f0db6)
  ```

  It is 890 MB unpacked.
- **Format:** each class is one binary file (the set's own
  `transcode_json.py` turns it into JSON, and is the description of the
  layout): a magic number and a count, then per test two blocks of forty
  32-bit words — r0–r15, r8–r14 of FIQ, r13–r14 of Supervisor, Abort,
  IRQ and Undefined, the CPSR, the five SPSRs, the two prefetched words
  — a list of bus transactions of six words each, and the opcode with
  its address. `tests/ip_armv4t.rs` and `tools/armv4t_sst.py` each read
  the binary form directly, with nothing but the standard library; no
  JSON is involved and no dependency was added.
- **Caveats its own README records**, quoted so that nobody takes the
  set for more than it says it is: it is "EXPERIMENTAL"; the tests "are
  generated from fleroviux's excellent NanoBoyAdvance", an emulator, so
  they are **one implementation's behaviour and not a recording of
  silicon**; "some illegal edge cases … where write-back register is r15
  and destination register is r15, may not have perfectly correct
  behavior"; "the tests do not properly restrict read and write
  alignment"; and "the correct number of cycles and transactions
  happening on the correct cycle are not recorded" (the order is).
  Instruction fetches other than the opcode itself return their own
  address as data.
- **What of them is used:** the initial state, the opcode and its
  address, the data of each read in order, and — compared — r0–r14 of
  every mode, the address of the next instruction, the CPSR, the five
  SPSRs, and the address, size and data of each write in order. **Not
  used:** the cycle numbers, the access kinds, the instruction-fetch
  transactions and the prefetched words, for the reason in the first
  section. Reserved status-register bits are not compared, and bit 4 of
  a mode field is compared as one: the core does not store them.

Every test is run through the model, which sorts it into a bin, and
through the RTL, which is held to the vector where the model agrees with
it and to the model where it does not:

- **agree** — the model's result is the vector's, and the RTL's is too;
- **flag** — the only difference is a flag the manual leaves
  UNPREDICTABLE after a *defined* instruction: C after `MUL`/`MLA` and
  the long multiplies, V after the long ones. The vectors carry what
  the emulated part's multiplier leaves there; this core leaves the
  flag alone, which is the cheapest thing the manual allows;
- **choice** — the model had flagged the instruction UNPREDICTABLE in
  that state, and the vector records what one implementation does with
  it. The header lists what this core does. In most of these the core
  and the vector differ;
- **manual** — the model follows the manual and the vector does not.

The whole set, through the model and through the RTL
(`the_core_agrees_with_the_single_step_vectors_all_of_them`), per class:

| class | vectors | agree | flag | choice | manual |
|---|---|---|---|---|---|
| `arm_b_bl` | 50 000 | 50 000 | 0 | 0 | 0 |
| `arm_bx` | 50 000 | 50 000 | 0 | 0 | 0 |
| `arm_cdp` | 50 000 | 50 000 | 0 | 0 | 0 |
| `arm_data_proc_immediate` | 50 000 | 47 888 | 0 | 2 112 | 0 |
| `arm_data_proc_immediate_shift` | 50 000 | 47 811 | 0 | 2 189 | 0 |
| `arm_data_proc_register_shift` | 50 000 | 46 588 | 0 | 3 412 | 0 |
| `arm_ldm_stm` | 50 000 | 47 896 | 0 | 2 104 | 0 |
| `arm_ldr_str_immediate_offset` | 50 000 | 48 810 | 0 | 1 190 | 0 |
| `arm_ldr_str_register_offset` | 50 000 | 48 839 | 0 | 1 161 | 0 |
| `arm_ldrh_strh` | 50 000 | 48 847 | 0 | 1 153 | 0 |
| `arm_ldrsb_ldrsh` | 50 000 | 48 890 | 0 | 1 110 | 0 |
| `arm_mcr_mrc` | 50 000 | 50 000 | 0 | 0 | 0 |
| `arm_mrs` | 50 000 | 48 420 | 0 | 1 580 | 0 |
| `arm_msr_imm` | 50 000 | 50 000 | 0 | 0 | 0 |
| `arm_msr_reg` | 50 000 | 47 614 | 0 | 2 386 | 0 |
| `arm_mul_mla` | 50 000 | 39 781 | 4 816 | 5 403 | 0 |
| `arm_mull_mlal` | 50 000 | 39 552 | 3 894 | 6 554 | 0 |
| `arm_stc_ldc` | 50 000 | 50 000 | 0 | 0 | 0 |
| `arm_swi` | 50 000 | 50 000 | 0 | 0 | 0 |
| `arm_swp` | 50 000 | 46 927 | 0 | 3 073 | 0 |
| `thumb_add_cmp_mov_hi` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_add_sp_or_pc` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_add_sub` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_add_sub_sp` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_b` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_bcc` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_bl_blx_prefix` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_bl_suffix` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_bx` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_data_proc` | 50 000 | 48 412 | 1 588 | 0 | 0 |
| `thumb_ldm_stm` | 50 000 | 49 816 | 0 | 184 | 0 |
| `thumb_ldr_pc_rel` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_ldr_str_imm_offset` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_ldr_str_reg_offset` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_ldr_str_sp_rel` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_ldrb_strb_imm_offset` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_ldrh_strh_imm_offset` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_ldrh_strh_reg_offset` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_ldrsb_strb_reg_offset` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_ldrsh_ldrsb_reg_offset` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_lsl_lsr_asr` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_mov_cmp_add_sub` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_push_pop` | 50 000 | 49 902 | 0 | 98 | 0 |
| `thumb_swi` | 50 000 | 50 000 | 0 | 0 | 0 |
| `thumb_undefined_bcc` | 50 000 | 0 | 0 | 0 | 50 000 |
| **total** | **2 250 000** | **2 155 993** | **10 298** | **33 709** | **50 000** |

In 44 of the 45 classes the RTL's result was, for every vector, the one
its bin calls for: the vector's own in the first column, the model's in
the other three. In the 45th, `arm_ldm_stm`, **the full run found what
the 150-per-class sample in the gate had not**: `STM` with the PC as its
base register and writeback, which is UNPREDICTABLE, where the RTL
stores the PC as it stores it anywhere and the model stored the
written-back address. Neither is right or wrong, and the vectors do
something else again; the model was changed to do what the RTL does.
The two classes that can reach that case (`arm_ldm_stm` and
`thumb_ldm_stm`) were then run again in full, 100 000 vectors, with no
difference and the same counts. **The other 43 classes have not been
run in full since that change to the model**; it touches only a block
store whose base is r15.

**No vector disagrees with the core on anything the manual defines**,
with one class of exception, the last row, where the vectors and the
manual disagree with each other and the core follows the manual:

- **`thumb_undefined_bcc` (50 000 vectors).** A Thumb conditional branch
  with condition field `1110`. The data sheet's description of that
  format says the condition is undefined and should not be used, and the
  manual gives the encoding to the undefined instruction; the vectors
  execute it as a branch. This core takes the undefined instruction
  trap. Followed: the manual, because a core that claims an architecture
  is bound by that architecture's document, and because an operating
  system that uses the encoding as a breakpoint depends on the trap.
  What the silicon does was not measured here.

Where the manual leaves a result open, three things were decided by the
vectors rather than by convenience, and this page should say so because
it is the one place this package leans on an emulator's behaviour:
`LDRH` from an odd address (the aligned half-word rotated by eight) and
`LDRSH` from an odd address (the byte, sign extended). They are
UNPREDICTABLE, they cost nothing either way, and matching the only other
statement of them available seemed better than inventing a third. Everywhere else in the **choice**
bin the core does what is cheapest and says what that is — notably an
empty register list (the vectors transfer one word and move the base by
0x40; this core does nothing), `MSR` trying to change T (the vectors change
it; this core does not), and an `S`-bit data-processing instruction to
the PC in a mode with no SPSR.

**What this layer would catch:** a misreading shared by the model and
the RTL, for any single instruction started from an arbitrary state in
any mode — which is the hole in layer 1. **What it would not:** anything
that is not one instruction from one state: sequences, the interrupt
inputs, either abort, wait states. It has SWI and undefined-instruction
entries and no other exception. And it is an emulator's opinion: where
the emulator and the manual agree and are both wrong about silicon, all
three layers pass.

### 3. Compiled C

[`testdata/ip/armv4t/sw/`](../../../testdata/ip/armv4t/sw) is a program
written for this test: a CRC-32, an insertion sort of signed half-words,
a sum of signed bytes, a 32×32→64 multiply out of 16-bit pieces and a
64÷32 divide by shift and subtract (nothing from libgcc is linked — the
program is four files and a linker script), the same products through
`UMULL`, `SMULL` and `UMLAL`, a callback through a function pointer, two
SWIs whose handler reads the SWI number out of the instruction, and two
interrupts.

It is built twice with `arm-none-eabi-gcc -march=armv4t
-mthumb-interwork -O2`: `main.c` as ARM code with `other.c` as Thumb,
and the other way round, so **every call between the two files changes
state in both builds, in both directions**, through the linker's
interworking veneers and through `BX`. The exception entries are ARM
code, so a Thumb build takes its SWIs and interrupts *from Thumb state*
and returns to it.

The test runs each image on the RTL and checks every word the program
reports, in order, against the same arithmetic done in Rust — which
shares nothing with the program but its specification — and that exactly
three SWIs and two interrupts were taken and nothing else. It skips,
saying so, when the compiler is not installed (`RETICLE_ARM_CC` names
another one). Measured with GCC 16.2.0.

**What this layer would catch:** instructions that do not compose — a
flag left over, a stack pointer in the wrong bank, a return to the wrong
state — in the combinations a compiler actually emits, and the SWI and
IRQ return paths as real handlers use them. **What it would not:**
anything the compiler does not emit. GCC at `-O2` uses a small part of
the instruction set: no `RRX` to speak of, no `SWP`, no `MSR` outside
the startup code, no `LDM` with the S bit except the two exception
returns.

### Which claim rests on what

| claim | model (1) | vectors (2) | C (3) |
|---|---|---|---|
| every ARM and Thumb instruction's result, flags included, from any state and mode | ✓ | ✓ | part |
| banked registers and SPSRs: the right one in every mode | ✓ | ✓ | svc, irq, usr |
| SWI and undefined instruction: vector, mode, SPSR, return address | ✓ | ✓ | SWI |
| IRQ: entry, masking, return, in both states | ✓ | — | ✓ |
| FIQ: entry, masking, priority over IRQ, return | ✓ | — | — |
| prefetch abort and data abort: entry, return, restartable, base restored | ✓ | — | — |
| interrupts between the two halves of a Thumb BL | ✓ | — | — |
| ARM↔Thumb state changes | ✓ | one instruction | ✓ |
| wait states change nothing | ✓ | — | — |
| instructions compose over thousands of instructions | ✓ | — | ✓ |

The rows with one tick are the ones to distrust most: **FIQ and the two
aborts are held only to the model**, which shares a reader with the
core. One test narrows that without closing it:
`every_exception_in_the_corpus_returns_where_the_manual_says` reads the
streams, not the core, and checks that after each abort and interrupt
the manual's own return instruction — `SUBS PC, LR, #4`, or `#8` after a
data abort — resumes at the instruction the manual says it should, in
both states. That ties the link-register arithmetic to something the
manual states in a form that cannot be misread the same way twice. It
says nothing about which mode was entered or what was masked.

## Resources

`reticle fpga ip/cpu/armv4t/rtl/armv4t.v --top armv4t --device <dev>`,
the core as the top of its own design with `TRACE = 0`, so each of its
416 port bits takes an IO buffer that a system would not have (175 of
them are the bus and 241 the trace port, tied to zero).

| device | LUTs | flip-flops | carry | register file | block RAM | DSP | LUT depth |
|---|---|---|---|---|---|---|---|
| `ecp5-45f-CABGA381` (and `ecp5-12f-CABGA256`, identical) | 4 544 `LUT4` | 420 | 265 `CCU2C` | 48 `TRELLIS_DPR16X4` | 0 | 0 | 24 |
| `xc7a100t-fgg484 --speed-grade 2` | 3 279 `LUT6`, 76 `MUXF7`, 9 `MUXF8` | 429 | 106 `CARRY4` | 15 `RAM32M`, 6 `RAM32X1D` | 0 | 0 | 12 |

With `TRACE = 1` the ECP5 figure is 4 644 `LUT4` and 629 flip-flops, and
the 7-series one 3 422 `LUT6` and 638: the trace port is about a hundred
lookup tables and 209 flip-flops, and costs nothing when it is off. The
register file is the thirty registers in distributed RAM with three
read ports. The footprint table in
[`docs/ip-library.md`](../../../docs/ip-library.md) has the same core at
generic LUT4 and LUT6 and on an iCE40, generated by a test; the iCE40
figure is 8 516 `SB_LUT4` and 1 444 flip-flops, because that family has
no distributed RAM and the register file becomes flip-flops and
multiplexers.

**Timing, 7-series.** The flow's own routed estimate
(`--bitstream --timing-driven`, its delay model fitted to Vivado's timer
at grade 2) for the core behind a four-pin harness, so that what is
timed is the core's register-to-register paths and not 416 pads:
[`testdata/ip/armv4t/timing/`](../../../testdata/ip/armv4t/timing) has
the harness and its constraints, asking for 10 ns.

| | routed estimate | late endpoints at 10 ns |
|---|---|---|
| `armv4t`, `TRACE = 0`, XC7A100T-FGG484 grade 2 | **10.80 ns** (92 MHz) | 76 |

**It does not close 100 MHz**, by 0.8 ns. All 4 754 signals routed, and
of the 219 356 bits the bitstream sets none is unexplained and the arcs
they select are exactly the ones the router chose — but the bitstream
was only written and decoded, never loaded.

The latest path is worth describing because it is not one an instruction
takes. It runs from the block-transfer list register through the
priority encoder that picks the next register, into the register file's
second read address, out of the RAM, through the multiply-accumulate
adder and the write-data multiplexer, and back into the register file.
The first half is only meaningful during an `LDM`/`STM` and the second
only during a multiply, so nothing ever has to make that trip in one
clock; a static timer cannot know that, and this flow has no way to be
told. Before the last change to the core the estimate was 10.66 ns on a
different path — instruction decode into the register file's read
address, the RAM, the operand multiplexer and the shifter, ending at the
shifted-operand register — which *is* a real one, taken by every
data-processing instruction. That change took the sequencer's state out
of two of the three read addresses to shorten it, and the estimate did
not improve: 10.66 ns before, 10.80 ns after, on two different
placements, with no measurement here of how much one placement differs
from another. So: about 10.7 ns, decode-plus-shifter is the limit that
is real, and a core that wanted 100 MHz on this part would give shifted
operands a cycle of their own.

**Timing, ECP5: there is no estimate in nanoseconds, and this page will
not invent one.** `docs/fpga-trellis.md` says of this flow that its
delay model for the family "is placeholders — one unit per cell", so
what it can report is the level count: **24 levels**, lookup tables and
carry cells together, against 33 for `rv32i` and 17 for `z80` in the
same table. The same document records a design with 19 LUT4 levels
between registers failing on a part at 60 MHz, and says in as many
words that a depth figure is not a timing figure. So the supportable
statement is a negative one: this core is not known to run at any
particular frequency on an ECP5, and nothing here suggests it would run
at the Cynthion's 60 MHz.

Neither build was loaded into a part.

## Not done, and not verified

- **Nothing has run on a part.** Every result here is simulation, or a
  synthesis and routing estimate. On this project's ECP5 that matters
  more than usual — `CLAUDE.md` describes a class of fabric defect
  simulation cannot see.
- **No cycle counts and no bus-cycle model**, as the first section says.
- **FIQ and both aborts rest on the model alone**, as the table says.
- **UNPREDICTABLE behaviour is not that of any silicon**, and where the
  vectors differ from this core in those cases nothing says which, if
  either, a real part does.
- **The vectors come from an emulator.** No test here compares with a
  real ARM7TDMI.
- **No real software has been run**: no operating system, no C library,
  no existing binary. The C program is 1.5 KiB.
- **No formal proof.** The mapped-netlist equivalence check the library
  runs on every block covers the technology mapping, not the design.
- **No coprocessor interface, no big-endian operation, no debug
  interface**, and no hard multiplier.
- **`reticle fpga`'s iCE40 flow has no distributed RAM**, so on that
  family the 30 registers are 960 flip-flops; the footprint table in
  `docs/ip-library.md` has what that costs. A block-RAM register file,
  as `rv32i`'s `REGFILE_BRAM` is, is not built.
- **No example system.** The core has the bus `examples/soc` is built
  around and no example yet uses it.

## Why ARMv4T, and what a Cortex-M-class successor would take

ARMv4T is the architecture of 1994–95. It was chosen for this library
because it is the newest ARM architecture version that is all three of:
completely described in public manuals; still a target of a stock GCC
(`-march=armv4t`, checked here with 16.2.0, which builds both states and
the interworking between them); and old enough that the project's owner
judges its patents to have run out. That last point is the owner's
reason for the line and is recorded here as such: **nothing in this
package is legal advice, and no search was done to write it.**
Everything from ARMv5 on — and ARMv6-M and ARMv7-M in particular — is
deliberately absent. No encoding from them is implemented; they take the
undefined instruction trap.

A Cortex-M-class successor (ARMv6-M or ARMv7-M) is **a different
decision, for the owner, and its legal position is different and
unresolved**: those architectures date from 2004–2007 and later, Arm
licenses them, and whether anything in them is still protected, and
what building a compatible core would require, has not been looked at
by anyone here. This section is only the engineering.

Technically it would be a new core that reuses this one's datapath, not
a parameter on this one, because almost everything *around* the
instructions changes:

- **Thumb only.** There is no ARM state. ARMv6-M is the 16-bit Thumb set
  — nearly the one implemented here, plus the ARMv6 additions (`SXTH`,
  `UXTB`, `REV`, `CPS`) — and a handful of 32-bit encodings (`BL`,
  `MRS`, `MSR`, the barriers). The half-word-to-ARM rewriting this core
  does would carry over; the ARM decoder would go.
- **Thumb-2, for ARMv7-M.** A second, 32-bit instruction format mixed
  freely with the 16-bit one, with its own immediate encoding, `IT`
  blocks that make following instructions conditional (and have to
  survive an interrupt, in the status register), bit-field instructions,
  table branches, `CBZ`, and hardware divide. That is a new decoder
  about the size of the ARM one.
- **A different exception model entirely.** The vector table holds
  addresses, not instructions, and its first word is the initial stack
  pointer. Exception entry pushes eight registers on the stack *in
  hardware* and return is a load of a magic value into the PC; so a
  handler is an ordinary C function and there are no banked registers,
  no SPSRs and no mode-changing `MOVS PC`. There are two stack pointers
  and two modes instead of seven. Everything this core does for modes
  would be replaced by a stacking sequencer, which is where the
  restartability problem moves to: an abort *during* stacking.
- **An interrupt controller inside the core.** The NVIC: up to hundreds
  of interrupt lines with programmable priorities, pre-emption, nesting,
  tail-chaining, late arrival, and `PendSV`, `SysTick` and the fault
  exceptions with their escalation rules. `irq` and `fiq` here are two
  wires.
- **Memory-mapped system registers** at `0xE000E000`: the system control
  block, the SysTick timer, optionally a memory protection unit — a
  peripheral the core itself implements, where this core has none.
- **A different status register** (`xPSR` in three views, `PRIMASK`,
  `BASEPRI`, `FAULTMASK`, `CONTROL`) and unaligned access rules.

What carries over is the ALU, the shifter, the multiplier, the block
transfer sequencer, the bus and the abort inputs, the trace port and
the three-layer test method — and, of the method, less than it looks:
there are single-step vector sets for some Cortex-M parts, but the
exception model is exactly what single-instruction vectors do not
cover, so the model would carry more of the weight than it does here.
