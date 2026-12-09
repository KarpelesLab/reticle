# rv32imac

A pipelined RV32IMAC_Zicsr_Zifencei processor core with machine and user
modes: the library's general-purpose RISC-V core, beside
[`rv32i`](../rv32i), which stays what it is — the small multi-cycle
teaching core.

It was written from the ratified manuals and from nothing else — *The
RISC-V Instruction Set Manual*, Volume I (Unprivileged Architecture) and
Volume II (Privileged Architecture), both CC-BY-4.0. No other core's
source was read.

This page says what the core is, what was checked against what, what
each check would and would not have caught, what was measured, and what
is not done.

## What it is

| | `rv32i` | `rv32imac` |
|---|---|---|
| instruction set | RV32I, Zicsr | RV32I, M, A, C, Zicsr, Zifencei, Zicntr's `cycle` and `instret` |
| privilege | M | M and U |
| datapath | multi-cycle, three states | five-stage pipeline, forwarding, branch prediction |
| clocks an instruction | 2, or 3 with a data access | 1.2 to 1.4 on the compiled C measured below, 1.9 on a division torture |
| traps | six causes, `mtvec` direct | every synchronous exception of an M/U hart without PMP, `mtvec` direct and vectored, `mtval` |
| trace | `dbg_*` | `dbg_*`, and the RISC-V Formal Interface |
| bus | request/ready, two ports | the same handshake, the same port names |

Three files: `rtl/rv32imac.v` (the pipeline, the CSRs and the trap unit),
`rtl/rv32imac_expand.v` (a compressed instruction as the base
instruction it abbreviates) and `rtl/rv32imac_muldiv.v` (the M
extension). Each header says what the module does and does not do.

### Parameters

Every one of them compiles cost out or in. None changes what a program
that does not use the feature sees.

| Parameter | Default | What it builds |
|---|---|---|
| `RESET_VECTOR` | `0` | where the core fetches from after reset |
| `EXT_M` | 1 | MUL, MULH, MULHSU, MULHU |
| `DIVIDER` | 1 | with `EXT_M`: DIV, DIVU, REM, REMU. `EXT_M=1, DIVIDER=0` is Zmmul, and `misa` then does not claim M |
| `MUL_FAST` | 1 | 1: one 33 x 33 product between two registers, three clocks in execute — DSP blocks where the flow infers them. 0: shift and add in the divider's registers, thirty-four clocks |
| `EXT_A` | 1 | LR.W, SC.W and the nine AMOs |
| `EXT_C` | 1 | the compressed instructions |
| `EXT_U` | 1 | user mode: `mstatus.MPP`, `MPRV`, `TW`, `mcounteren`, the U-mode checks |
| `BRANCH_PRED` | 2 | 0: nothing is predicted. 1: JAL from decode, backward branches predicted taken. 2: JAL from decode, branches from a table of two-bit counters |
| `BHT_BITS` | 6 | log2 of the number of counters when `BRANCH_PRED=2` |
| `RVFI` | 0 | 1 drives the `rvfi_*` ports; 0 ties them low and builds none of it |

An instruction of an extension that is not built is an illegal
instruction, cause 2, like any other word the core does not know.

### The pipeline

Five stages, and the reason for each boundary:

| Stage | What happens | Why here |
|---|---|---|
| F fetch | a word is requested; words land in a queue of up to four half-words | the queue is what lets a 32-bit instruction straddle two words and two 16-bit ones share one, with no special case anywhere else |
| D decode | the head of the queue is expanded if compressed, decoded, checked; the register file is read; JAL and predicted branches redirect the fetch | the register file is read on the edge into X, which is the shape a block RAM has |
| X execute | forwarding, the ALU, the branch decision, the address; JALR and mispredictions redirect; M-extension operations wait here | everything a later instruction might need forwarded exists at the end of X, except what memory or a CSR returns |
| M memory | **the commit point**: data memory, CSR read and write, and every trap | one place where architectural state changes, so a trap is precise by construction |
| W write | the register file is written; the retirement trace is presented | |

What it costs, in clocks, against memories that answer at once:

| Event | Lost clocks |
|---|---|
| a load, CSR read, LR, SC or AMO result used by the next instruction | 1 |
| a taken JAL, or a branch correctly predicted taken (`BRANCH_PRED` 1 or 2) | 1 |
| JALR, a mispredicted branch, any taken jump or branch with `BRANCH_PRED=0` | 2 |
| any of those when the target is a 32-bit instruction starting in the upper half of a word | 1 more: it takes two fetches |
| a trap, MRET, FENCE.I | 3 |
| a multiply | 2 with `MUL_FAST`, 33 without |
| a divide | 33 |
| an AMO | 1 (a read and then a write) |

These are read off the design, not timed one by one; what was measured
is their sum over whole programs, under "Instructions per clock".

### The bus

`rv32i`'s handshake, unchanged, on ports of the same names: the core
holds a request and its address until a rising edge sees `*_ready`, and
that edge is the transfer. Addresses are word aligned, a read is a whole
word, `dmem_be` selects the lanes of a store.

Two things differ from `rv32i`, and a system has to know both:

- **Both ports are used in the same clock.** `rv32i` fetches or accesses
  data, never both. A system that relied on that — `examples/soc` shares
  one ROM read port between the two buses and says so — needs the fetch
  held off while the data port has the shared resource. Nothing about the
  handshake changes; see "In `examples/soc`" below.
- **A fetch may be for nothing.** The core asks for words down a path a
  branch then leaves, so an instruction fetch must have no side effects.
  A request that is under way when the pipeline is redirected is held
  until it is answered, as the handshake requires, and the answer is
  dropped.

The handshake has no way to say "the answer comes next clock, keep
going": an answer is in the clock of the request or it is a wait state.
Against a memory with a clocked read the fetch is therefore one word
every two clocks, and the core retires at about two thirds of its rate:
0.37 to 0.56 of an instruction a clock on the four programs measured
below, against 0.52 to 0.84. A system that wants the full rate from
block RAM needs the read in front of the core (a small instruction
buffer or cache), which this package does not have.

### Privileged architecture

M and U modes. The CSRs that exist:

| CSR | Notes |
|---|---|
| `mstatus` | MIE, MPIE, MPP, MPRV, TW. MPP holds M or U; a write of another value leaves it. Without `EXT_U`, MPP reads 11 and MPRV and TW read 0 |
| `misa` | read-only: RV32 and the letters built |
| `mie`, `mip` | MEI, MTI, MSI. `mip` is the three inputs and is not writable |
| `mtvec` | BASE and MODE bit 0: direct, or vectored (interrupts enter at BASE + 4 x cause) |
| `mcounteren` | CY and IR, with `EXT_U` only |
| `mscratch`, `mepc`, `mcause`, `mtval` | `mepc` bit 0 is zero, and bit 1 too without `EXT_C`; `mcause` keeps the interrupt bit and a four-bit code |
| `mcycle`, `mcycleh`, `minstret`, `minstreth` | 64 bits each, writable |
| `cycle`, `cycleh`, `instret`, `instreth` | the same counters read-only; in U mode only where `mcounteren` allows |
| `mvendorid`, `marchid`, `mimpid`, `mhartid`, `mconfigptr` | zero |
| `mstatush`, `mcountinhibit`, `mhpmcounter3..31` and `h`, `mhpmevent3..31`, `hpmcounter3..31` and `h` | read zero, ignore writes; the unprivileged ones are never visible in U mode |

Anything else — `medeleg`, `mideleg`, every S-mode CSR, `pmpcfg*`,
`pmpaddr*`, `time`, the debug and trigger registers — does not exist, and
touching it is an illegal instruction. `time` in particular is left for a
trap handler to emulate from the platform's `mtime`, as the privileged
manual allows.

Exceptions, with `mcause` and what `mtval` receives:

| Cause | | `mtval` |
|---|---|---|
| 0 | instruction address misaligned — only without `EXT_C`, on the jump or taken branch | the target |
| 2 | illegal instruction | the instruction's bits (sixteen of them for a compressed one) |
| 3 | breakpoint: EBREAK, C.EBREAK | the instruction's address |
| 4 | load address misaligned, LR.W included | the address |
| 6 | store/AMO address misaligned, SC.W and the AMOs included | the address |
| 8, 11 | environment call from U, from M | 0 |

Interrupts are the three inputs, `irq_external`, `irq_software` and
`irq_timer` in that order of priority, taken when `mie` enables one and
the hart is in U mode or `mstatus.MIE` is set. An interrupt wins over an
exception of the instruction it displaces.

Choices the manuals leave to the implementation, made here:

- An interrupt is taken on the first instruction to arrive at the commit
  point after it is pending and enabled; `mepc` is that instruction,
  which has not run. An instruction that has already started a memory
  access finishes first.
- WFI waits at the commit point until `mip & mie` is non-zero, whether or
  not interrupts are globally enabled, and then retires. `sleep` is high
  while it waits. In U mode with `TW` set it is an illegal instruction at
  once.
- The LR reservation is one word. SC.W, a trap and MRET give it up; a
  store by the hart itself does not.
- Misaligned loads and stores trap; nothing is emulated.
- There is no bus error input and so no access faults.
- `mstatus.MPRV` is a bit that is held and cleared by MRET as specified,
  and it changes nothing, because without PMP or address translation the
  effective privilege of a data access decides nothing.

## How it was checked

Three layers, built to be independent of each other where that could be
arranged, plus the fabric flow's own report. `tests/ip_rv32imac.rs` and
`tests/ip_rv32imac_sw.rs` have the detail in their headers; all of it
but the `examples/soc` test runs the core on the bench in
`tests/rv32imac_bench/`, which reads the RVFI port and checks the bus.

### 1. An instruction-set model, retirement by retirement

`tools/rv32imac_model.py` is a clean-room model of the same hart: one
instruction at a time, no pipeline. `tools/rv32imac_gen.py` generates
programs — random mixes with directed pieces: jumps across gaps so the
high offset bits of every jump format matter, the division corners,
LR/SC sequences that should and should not succeed, illegal encodings of
each kind, self-modifying code behind FENCE.I, excursions into user mode,
interrupts raised by the program, WFI woken by the bench.

The core's RVFI stream must equal the model's trace **record for
record**: pc, instruction bits, next pc, whether it trapped, whether it
is the first instruction of a handler, the privilege mode, both source
registers and their values, the destination and its value, the memory
address, byte lanes and data, and `mstatus`, `mepc`, `mcause` and `mtval`
afterwards.

| Test | What runs |
|---|---|
| `the_corpus_retires_as_the_model_says` | ten committed programs for five configurations of the core (everything; nothing; M and C; Zmmul, A and U; M alone), 12 699 records, each compared four times: with no wait states, with up to three random ones on both ports, with `BRANCH_PRED` 0, and with `BRANCH_PRED` 1 and the iterative multiplier |
| `interrupts_at_random_cycles_change_nothing_but_the_handler` | two programs that enable every interrupt and never raise one, with the bench raising a line at random cycles: 3 491 interrupts over eight runs, and outside the handler the core retires exactly what the model retires with no interrupt at all |
| `the_committed_corpus_is_what_the_model_writes` | the corpus is regenerated and compared byte for byte, so the model cannot change under it |
| `a_long_random_run_agrees_with_the_model` (`#[ignore]`) | freshly generated programs, 300 by default (`RV32IMAC_LONG` sets the count), for seven configurations, each with a branch predictor, a multiplier and a wait-state setting chosen by its seed. A program the model cannot run to a halt — a random word that turned out to be a jump into nowhere — is counted, at most one in ten is allowed, and the core must not halt on it either. It is not in the gate and no result of it is recorded here |

Every run also checks the bus a cycle at a time: no request may change
when its answer is put on the bus in the same clock, no request may be
withdrawn or change while it waits, and both addresses are word aligned.

Two things about the comparison that are narrower than they sound.
*CSR effects* are the value of `mstatus`, `mepc`, `mcause` and `mtval`
after every instruction; a write to any other CSR is seen only when a
later instruction reads it back, which the generated programs do. And an
*interrupt* is not a record: it shows as the next record being marked the
first of a handler, with `mcause` and `mepc` saying which and where. In
the deterministic programs the program raises its own interrupt lines
through a device register, so the model knows the boundary; under
`interrupts_at_random_cycles` it cannot, which is why that test compares
everything *except* the handler and the CSRs.

The model decides what the manuals leave open the way the core does
(the list under "Privileged architecture"), so agreement on those is by
construction and proves nothing about them.

**What this layer would catch**: the pipeline disagreeing with a machine
that has none — forwarding, stalls, flushes, the fetch queue, a trap
that is not precise, an interrupt at the wrong boundary — and a decoder
slip in either party, since the model matches `(mask, match)` pairs and
executes a compressed instruction from its own fields while the core
expands it.

**What it would not catch**: a misreading of the manual made twice. One
person wrote both. Layers 2 and 3 exist for that, and they do not reach
everything; "What rests on what" below is the list.

### 2. The official architecture tests

[`riscv-arch-test`](https://github.com/riscv-non-isa/riscv-arch-test)
is fetched (`tools/riscv_arch_fetch.sh`) and never committed. Its
licence, as checked: each release carries `COPYING.BSD`,
`COPYING.APACHE` and `COPYING.CC`, and every one of the 99 tests run
here says `SPDX-License-Identifier: BSD-3-Clause` in its header. Nothing
of the suite is copied into this repository; the target header and the
linker script under `tests/rv32imac_bench/arch/` were written here.

Each test is assembled by GCC with the suite's own `arch_test.h` and a
target header written for this bench (`tests/rv32imac_bench/arch/`), run
on the core, and the memory between `begin_signature` and
`end_signature` compared with the expected signature.

| Suite | Release | Expected signatures | Result |
|---|---|---|---|
| `rv32i_m/I` | 2.7.4 | shipped with the suite | 37 of 38 pass; `jalr-01` is **not assembled** (below) |
| `rv32i_m/M` | 2.7.4 | shipped with the suite | 8 of 8 |
| `rv32i_m/C` | 2.7.4 | shipped with the suite | 27 of 27 |
| `rv32i_m/Zifencei` | 2.7.4 | shipped with the suite | 1 of 1 |
| `rv32i_m/privilege` | 2.7.4 | shipped with the suite | 16 of 16 |
| `rv32i_m/A` | 3.9.1 | **this package's model** | 9 of 9 |

89 tests against shipped signatures, 23 488 signature words in all, on
the full build (every extension, user mode). Measured on 2026-12-01 with
`riscv64-elf-gcc` 16.2.0 and GNU Binutils 2.47.

**Every figure on this page was measured with GCC 16.2.0 on
2026-12-01**, and stays as it was measured. On 2026-12-09 no RISC-V GCC
was installed any more, and `tests/ip_rv32imac_sw.rs` learned to fall
back to clang with its RISC-V back end and `ld.lld` (it still tries
`RETICLE_RISCV_GCC`, `riscv64-elf-gcc` and `riscv64-unknown-elf-gcc`
first, and says which it used). Re-run that day with **clang 22.1.8 and
LLD 20.1.8**:

- The architecture tests: I 38 of 38, M 8 of 8, C 27 of 27, Zifencei 1
  of 1, privilege 16 of 16 against the shipped signatures, and A 9 of 9
  against the model's. **`jalr-01` assembles under clang** (it accepts
  `la x0, ...`) **and passes**, so with clang the I suite has no test
  left out.
- Compiled C: this clang has no `compiler-rt` built for RV32, so a
  program that calls a run-time routine cannot be linked, and the test
  reports it as not run rather than passed. `crc` and `sort` for
  RV32IMAC and `crc` for RV32I linked and printed the host's output;
  `divide` (`__udivdi3`, `__umoddi3`) and `kernels` (`memcpy`) for
  RV32IMAC, and `sort`, `divide` and `kernels` for RV32I (`__mulsi3`,
  `__divsi3`, `__umodsi3` and the rest), did not run.
- Instructions per clock (`instructions_per_clock`, memories with no
  wait state), on what clang emits, which is not what GCC emits: `crc`
  is 26 517 instructions for RV32IMAC where GCC's is 38 431, so **these
  are not comparable with the tables below**. Full build, `BRANCH_PRED`
  0 / 1 / 2 / 2 with `MUL_FAST=0`: `crc` 0.795 / 0.828 / 0.827 / 0.827;
  `sort` (45 454 instructions) 0.742 / 0.706 / 0.789 / 0.712. Smallest
  build, RV32I: `crc` (26 515) 0.900 / 0.942 / 0.942. One wait state on
  both ports, full build: `crc` 0.541, `sort` 0.469.

Later the same day a RISC-V GCC was installed again
(`riscv64-unknown-elf-gcc`, Gentoo 16.2.1_p20260926), and the test
picked it ahead of clang. With it every test passed as on 2026-12-01:
`jalr-01` not assembled again (GNU as refuses `la x0`), the other 37
of I and every other suite passing, all four C programs on both cores,
and `compiled_c_runs` printing the instruction and clock counts of the
tables below exactly (`crc` 38 431 in 45 867 clocks, `kernels` on the
smallest build 77 606 in 98 781, and the rest).

**Why two releases.** Release 2.7.4 (commit `96e3589a`) is the last
whose tests come with `references/*.reference_output`, which its README
says were generated with the Sail model or Spike. Those are the signatures
compared, and nothing written here had a hand in them: for I, M, C,
Zifencei and the privilege tests this layer is independent of the model.
Later releases ship no signatures and expect a reference simulator to
make them when the tests run. Release 3.9.1 (commit `eb66181d`) is used
for the A tests, which 2.7.4 does not have, and their expected
signatures come from `tools/rv32imac_model.py`. **For A, then, this
layer is not independent of layer 1**: it proves the core and the model
agree on nine more programs written by somebody else, and no more. The
test prints that sentence when it runs.

**The one that is not run.** `jalr-01` asks for JALR with `rd = x0`
through a macro that first loads an address into `rd` with `la`, and
current binutils rejects `la x0, ...`. The harness reports it as not
assembled — neither pass nor failure — and fails on any *other* test
that does not assemble. JALR is still held by `cjalr-01` and `cjr-01`,
which expand to it, by the two `misalign*-jalr` tests, by the model
layer, and by every function return in the compiled C.

**What the privilege suite is.** Sixteen tests: ECALL, EBREAK, and
misaligned loads, stores, branches and jumps, with `mcause`, `mepc` and
`mtval` in the signature. The reference was made on a hart with C, so a
branch to an address that is a multiple of two is expected not to trap,
and does not. It has nothing about interrupts, WFI, user mode or the
CSR instructions themselves.

**What this layer would catch**: a wrong result of any instruction the
suite exercises, with the operand values its generator chose for
coverage. **What it would not**: anything that never reaches memory
between the two signature labels — timing, a spurious register write
that is overwritten, the trace port.

### 3. Compiled C

Four C programs in `tests/rv32imac_bench/c/`, written for this
repository, compiled by `riscv64-elf-gcc` 16.2.0 at `-O2` twice — for
RV32IMAC onto the full core, and for RV32I onto a core with no M, A, C
or U, where every multiply and divide is a call into libgcc:

| Program | What it does |
|---|---|
| `crc.c` | CRC-32 bit by bit and by table; prints the check value of "123456789", which is `cbf43926` by the definition of the CRC |
| `sort.c` | 100 words sorted by insertion, heap and recursive quicksort, each checked ordered, a permutation, and equal to the others |
| `divide.c` | some 150 pairs — eleven corner values against each other, then pseudo-random ones of every magnitude — through `/` and `%`, signed and unsigned, and through 64-bit products and quotients, each against long division done with shifts |
| `kernels.c` | list, matrix, state-machine and string kernels, for the instructions-per-clock figure |

What each must print is what **the same source prints when built for the
host** (arm64 clang, also under the address and undefined-behaviour
sanitizers), so the expected output comes from neither the core nor the
model.

All four print the host's output on both cores, with no wait states and
(`kernels`) with random ones — except `divide` on the core without M,
where it is 410 368 instructions, most of them libgcc's, and is run by
the `#[ignore]`d measurement instead of the gate. It printed the host's
output there too when that was run for the tables below.

The model is given the binaries of `crc` and `kernels`
(`the_model_runs_the_compiled_c`) and prints the same text, which is the
one place the *model* is held to something its author did not write.

**What this layer would catch**: what a compiler really emits — calls
and returns, a stack, byte and half-word accesses, long compare-and-branch
sequences, libgcc's shift-and-subtract division on the core without M.
**What it would not**: anything GCC does not emit at `-O2` for this
code, which is all of the privileged architecture beyond `mtvec` and
`mcause` in the start-up file, every AMO, LR and SC, and the two results
of division C leaves undefined.

### Is the harness alive?

A comparison that cannot fail proves nothing, so
`planted_faults_are_caught` plants one-line faults in the RTL text, one
at a time, and requires some corpus program to notice each — after
first requiring that the *unmodified* core is not reported faulty by the
same procedure:

| Planted fault | First program to notice | How |
|---|---|---|
| forwarding prefers W over M | `full_flow` | record 436 differs |
| no load-use stall | `full_flow` | record 67 differs |
| a write landing with the register read is lost | `full_flow` | record 145 differs |
| mepc of an interrupted instruction is the one after it | `full_flow` | record 317 differs |
| a compressed instruction is four bytes to the link register | `full_flow` | record 85 differs |
| C.JAL offset bits 9:8 swapped | `full_mix_2` | record 561 differs |
| a fetch outstanding at a redirect is kept | `full_flow` | record 1 differs |
| a mispredicted branch is not corrected | `full_flow` | record 165 differs |
| SC.W succeeds without a reservation | `full_mem` | record 495 differs |
| division by zero negates the quotient | `m_arith` | record 196 differs |
| MRET leaves MPP alone | `full_flow` | record 82 differs |
| a store under an interrupt still writes | `async_full` | the bench stops the run: a request was withdrawn unanswered |
| user mode may read machine CSRs | `full_flow` | record 292 differs |

Thirteen of thirteen; a "record" is one retirement, and the comparison
stops at the first that is not the model's.

One of them no trace comparison can see. A store that still writes when
an interrupt displaces it writes the same value again when it is
re-executed after the handler, so memory and every record come out
right. What caught it is the bench's check of the bus: the core raised a
request and withdrew it. The same fault on an AMO would add twice, and
on a device register would be a side effect that happened once too
often; the corpus has no directed case for either.

Two of them were **not** caught by the first corpus, and that is the
other useful result: the C.JAL bit
swap, because no compressed jump that corpus executed had offset bits 9
and 8 different, and the division fault, because no program divided a
negative number by zero with DIV — the one case it changes. The
generator gained jumps across gaps of up to nine kilobytes in each jump
format and the division corners as directed cases, and the corpus was
regenerated. A corpus that had passed against the core would have gone
on passing against a core with either fault.

What this does not show is that the corpus catches faults nobody thought
to plant.

### In `examples/soc`

`the_soc_example_runs_on_this_core` takes `examples/soc/rtl/soc_top.v`,
swaps the `rv32i` instance for `rv32imac` — every port the example
connects has the same name and meaning — and requires the example's
`Hello from Reticle` on the serial wire, from the example's own ROM image.

It does, with **one more edit that is the example's and not the
handshake's**. `soc_top` reads its ROM through one port for both buses,
and says why that is enough: `rv32i` "never asks on both ports in the
same cycle". A pipeline does. The test holds `imem_ready` off while
`dmem_req` is high, one term in one line, and then checks the claim from
the other side: without that term the same system does **not** print the
line, because a fetch is handed the word a load asked for.

So the bus-compatibility claim, stated exactly: the ports, the
handshake and the address and byte-lane conventions are `rv32i`'s, and a
memory or peripheral written for one works with the other; a *system*
that relied on `rv32i` using one port at a time needs to stop relying on
it. `examples/soc` itself is unchanged and still builds around `rv32i`.

What this test would not catch: anything the example's program does not
do. It is twenty-seven words of ROM: a loop that polls a status bit and
stores bytes, a call, a return, and the string.

### What rests on what

| Claim | Model (1) | Arch tests (2) | Compiled C (3) |
|---|---|---|---|
| RV32I computation, loads, stores, branches, jumps | yes | yes, shipped signatures | yes |
| M: products, quotients, remainders | yes | yes, shipped signatures | yes, but not divide by zero or overflow (undefined in C) |
| M: divide by zero | yes | yes, shipped signatures: 23 to 27 cases in each of the four tests | no |
| M: the overflow, -2^31 / -1 | yes | **no case in the suite** (checked: no test has that pair of operands) | no |
| C: every RV32C instruction | yes | yes, shipped signatures | what GCC emits |
| C: instructions straddling a word, mixed lengths | yes | incidentally | incidentally |
| A: the AMOs | yes | only against the model's signatures | no (GCC emits none here) |
| A: LR/SC and the reservation | yes | **no test exists** | no |
| Zifencei | yes | one test, shipped signature | no |
| Zicsr: the six instructions, which CSRs exist, WARL fields | yes | **no test exists**; the suite's trap handler uses a few | start-up code only |
| Exceptions: causes, `mepc`, `mtval`, priority | yes | ECALL, EBREAK, misaligned loads, stores and jumps, shipped signatures | no |
| Interrupts, WFI, vectored `mtvec` | yes | **no test exists** | no |
| User mode, MRET, `MPP`, `MPRV`, `TW`, `mcounteren` | yes | **no test exists** | no |
| Wait states on both ports change nothing | yes | no | yes |
| Parameters (`BRANCH_PRED`, `MUL_FAST`, each extension off) | yes | no (full build only) | the full build and the one without M, A, C or U |

Everything in the lower half of that table, and the division overflow,
rests on the model alone, and so on one person's reading of the manuals.
That is the largest gap in this package's verification. The thing that
would close it is a reference nobody here wrote: the generated programs
run on Sail or Spike and compared trace for trace, which the trace format
was kept simple enough to allow and which was not done.

## Instructions per clock

Counted, never timed: instructions retired (trace records that are not
traps) over clock edges, from reset to the store that halts, on the
bench, with memories that answer in the clock they are asked.
`instructions_per_clock` in `tests/ip_rv32imac_sw.rs` prints all of this;
nothing here is a wall-clock figure and nothing is asserted about it.

The programs are the four of layer 3, compiled by GCC 16.2.0 at `-O2`.
They are small — tens of thousands of instructions each — and they are
this repository's own: **none of these is a Dhrystone or a CoreMark
figure**, and they should not be compared with one.

Full build (`rv32imac`, every extension), compiled for RV32IMAC:

| Program | Instructions | `BRANCH_PRED=0` | `=1` | `=2` | `=2`, `MUL_FAST=0` |
|---|---|---|---|---|---|
| `crc` | 38431 | 0.780 | 0.838 | **0.838** | 0.838 |
| `sort` | 43334 | 0.733 | 0.786 | **0.792** | 0.750 |
| `divide` | 92752 | 0.481 | 0.496 | **0.516** | 0.428 |
| `kernels` | 41596 | 0.613 | 0.672 | **0.698** | 0.602 |

Smallest build (no M, A, C or U), compiled for RV32I, where a multiply
or a divide is a call into libgcc:

| Program | Instructions | `BRANCH_PRED=0` | `=1` | `=2` |
|---|---|---|---|---|
| `crc` | 38431 | 0.788 | 0.858 | 0.858 |
| `sort` | 47175 | 0.767 | 0.823 | 0.829 |
| `divide` | 410368 | not run | not run | 0.786 |
| `kernels` | 77606 | 0.682 | 0.760 | 0.786 |

Each figure is instructions per clock; its reciprocal is clocks per
instruction. In the default build that is 1.19 for `crc`, 1.26 for `sort`,
1.43 for `kernels` and 1.94 for `divide`, which is bound by the divider:
thirty-three clocks a division.

**What the tables say.** Predicting nothing costs seven to fourteen per
cent against the two-bit table on these programs (0.780 against 0.838
on `crc`, 0.613 against 0.698 on `kernels`). Predicting backward
branches taken gets all of that back on `crc`, whose branches are loop
ends, and between two fifths and nine tenths of it on the others. The
iterative multiplier costs `sort` five per cent for its hundred
multiplies — 3100 clocks, which is thirty-one a multiply, exactly the
difference between the two multipliers in the table of lost clocks —
and costs `crc`, which has none, nothing. `divide` is near half an
instruction a clock in every column because a division is thirty-three
clocks whatever is predicted.

The smallest build retires *more* per clock than the full one on the
same C. That follows from the design — it has no multiplier or divider
to wait for, and none of its instructions straddles a word and needs a
second fetch after a jump — and was not separated out by measurement.
It needs more instructions wherever the program multiplies or divides.
In clocks, which is what a program costs: `kernels` takes 98 781 on the
smallest build and 59 568 on the full one, `divide` 521 822 and 179 823,
and `crc`, which neither multiplies nor divides, 44 800 and 45 867.

**What they do not say.** These programs are short, so a table of
sixty-four counters never aliases and a cold predictor is a visible part
of each run. Nothing here has a cache or a memory slower than the core,
which is where a real program on a real system spends its time. And
four programs are four programs.

`rv32i` by its own header is two clocks an instruction and three with a
data access against the same memories: 0.33 to 0.5 of an instruction a
clock. That is quoted from its header and its tests. It was not
re-measured on these programs.

The full build again with **one wait state on every access**, which is
what a memory with a clocked read is under this handshake:

| Program | Instructions | Clocks | Per clock |
|---|---|---|---|
| `crc` | 38431 | 68610 | 0.560 |
| `sort` | 43334 | 92582 | 0.468 |
| `divide` | 92752 | 252482 | 0.367 |
| `kernels` | 41596 | 92365 | 0.450 |

## Resources and timing

Built through `reticle fpga` on 2026-12-01, each core behind the same
four-pin harness (`testdata/fpga/rv32imac/`: inputs out of a shift
register, outputs into a register XORed down to one pin), so that the
figures are the core's own logic and its own register-to-register paths.
The harness is in the counts: 208 flip-flops around `rv32i`, 209 around
`rv32imac`, and an XOR tree.

```sh
reticle fpga testdata/fpga/rv32imac/rv32imac_harness.v \
    ip/cpu/rv32imac/rtl/rv32imac_expand.v ip/cpu/rv32imac/rtl/rv32imac_muldiv.v \
    ip/cpu/rv32imac/rtl/rv32imac.v --top rv32imac_harness \
    --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints testdata/fpga/rv32imac/harness_fgg484.rcf --bitstream out.bit
```

"Smallest" is `EXT_M=0 EXT_A=0 EXT_C=0 EXT_U=0 BRANCH_PRED=0`; "full" is
the defaults.

| Device | Core and build | LUTs | Flip-flops | Block RAM | DSP | Carry | Depth | Routed estimate |
|---|---|---|---|---|---|---|---|---|
| XC7A100T-FGG484, grade 2 | `rv32i`, `REGFILE_BRAM=1` | 1487 LUT6 | 571 | 2 RAMB18E1 | 0 | 60 CARRY4 | 8 | **10.16 ns** |
| | `rv32imac`, smallest | 2476 LUT6 | 1077 | 2 RAMB18E1 | 0 | 92 CARRY4 | 9 | **11.28 ns** |
| | `rv32imac`, full | 3841 LUT6 | 1448 | 2 RAMB18E1 | 4 DSP48E1 | 174 CARRY4 | 10 | **11.24 ns** |
| LFE5U-12F-CABGA256 | `rv32i`, `REGFILE_BRAM=1` | 2101 LUT4 | 568 | 4 DP16KD | 0 | 117 CCU2C | 33 | none |
| | `rv32imac`, smallest | 3149 LUT4 | 1074 | 4 DP16KD | 0 | 179 CCU2C | 45 | none |
| | `rv32imac`, full, `MUL_FAST=0` | 5037 LUT4 | 1380 | 4 DP16KD | 0 | 213 CCU2C | 43 | none |
| iCE40 HX8K-CT256 | `rv32i`, `REGFILE_BRAM=1` | 2420 SB_LUT4 | 568 | 4 SB_RAM40_4K | 0 | 220 SB_CARRY | 34 | not routed |
| | `rv32imac`, smallest | 3341 SB_LUT4 | 1074 | 4 SB_RAM40_4K | 0 | 336 SB_CARRY | 45 | not routed |
| | `rv32imac`, full, `MUL_FAST=0` | 5255 SB_LUT4 | 1380 | 4 SB_RAM40_4K | 0 | 399 SB_CARRY | 43 | not routed |

The same two builds without the harness, as the top of their own design
with a buffer on every port, are in the footprint table of
[`docs/ip-library.md`](../../../docs/ip-library.md), which a test
regenerates: 3088 LUT4 and 865 flip-flops for the smallest on an ECP5,
4981 and 1171 for the full build with the iterative multiplier, against
2041 and 360 for `rv32i`.

**What the routed estimate is.** On the 7 series the flow places, routes
and times the design itself, with a delay model fitted to Vivado's timer
at the speed grade asked for; the bitstream it writes was checked to
decode bit for bit, and was not loaded into anything. It is an estimate
by a model, and "depth" beside it is lookup-table levels.

**`rv32imac` is not faster by the clock than `rv32i`**: 11.28 ns for the
smallest build and 11.24 ns for the full one against 10.16 ns, by
the same estimate. Its execute stage does what `rv32i`'s EXEC state
does — add, compare, choose the next pc — with forwarding in front of it.
The latest path is the same in both builds (`--timing-endpoints`): out of
the register file's block RAM, which is 2.3 ns before anything is
computed, through the forwarding multiplexer and the branch comparison,
to the redirect and from there to everything that depends on whether the
instruction in decode moves. What it buys is clocks per instruction, not
clock rate.

Three changes were made for the clock and measured. The single product
first took its operands straight from forwarding, and that was the
latest path of the full build at 12.66 ns; with the operands registered
(one more clock a multiply) the multiplier is no longer among the late
paths, and the full build with all three changes is 11.24 ns. Comparing
the register
file's write address with both possible readers before knowing which one
it is, and choosing a mispredicted branch's target without waiting for
its comparison, took the smallest build from 11.55 ns to 11.28. Breaking
the path properly means resolving branches a stage later, for one more
lost clock a misprediction, and was not done.

**The ECP5 has no figure in nanoseconds** because this flow has no delay
model for the family ([`docs/fpga-trellis.md`](../../../docs/fpga-trellis.md),
"What is still a reading"). The depth there counts every cell on the
longest path, each carry cell included, so it is not comparable with
the 7-series column.
What the flow does say about the ECP5 builds is that they fit and
route: each was placed and routed on the 12F to a bitstream whose set
bits all decode back through the database with none unexplained, and
whose arcs are exactly the ones the router chose — 74 149 bits for
`rv32i`, 116 918 for the smallest `rv32imac` and 183 351 for the
full one. That is a statement about the fabric and not about speed, and
no bitstream was loaded into a part.

**The iCE40 rows are mapping only.** No IceStorm database was fetched,
so nothing was placed or timed. By count the three are 31%, 44% and 68%
of an HX8K's 7680 lookup tables; whether the full build routes there is
not known.

**Where the multiplier goes.** `MUL_FAST=1` is one signed 33 x 33
product. On the 7 series the flow puts it on four `DSP48E1`. On the ECP5
and the iCE40 it does not reach a DSP block: this flow looks through
Verilog's widening of a multiply only for the 7 series' block
(`docs/fpga-trellis.md`, "Why nobody met it sooner"), and unsigned
16 x 16 into 32, 17 x 17 into 34, signed 17 x 17 and the 33 x 33 itself
were each tried here and each stayed in logic. Built that way the full
core is 9612 LUT4 at depth 123 on the ECP5, which is why the full rows
for those two families are `MUL_FAST=0`: thirty-four clocks a multiply
instead of three, and 4575 fewer lookup tables.

**What the parameters buy.** From the smallest build to the full one on
the ECP5 is 1888 LUT4 and 306 flip-flops for M with its divider, A, C,
user mode and the branch history table together. They were not measured
one at a time.

**Two things the mapping report found**, which is the method this
project uses and the reason the report is worth reading rather than
diffing. With `EXT_A=0` the first build still contained the AMO adder
(`amo_new` in its carry list): an instruction of an extension that is not
built is never decoded as legal, but nothing told synthesis that its
flag is therefore never set. The flags are now ANDed with the parameter
where they are used. And each 64-bit counter had two incrementers, one
for each half a CSR write could replace; each now has one. Together
those took the smallest build on an ECP5 from 3837 LUT4 to 3119.

## What is not done

- **PMP.** Zero regions; `pmpcfg*` and `pmpaddr*` do not exist. Without
  it user mode separates privilege (CSRs, MRET, WFI) and not memory: a
  U-mode program can read and write everything. The place it would go is
  marked below.
- **No debug module, no triggers**, no hardware breakpoint beyond EBREAK.
- **No bus error input**, so no access faults.
- **No instruction buffer in front of a clocked memory**; see "The bus".
- **Nothing was run on a part.** Every figure here is simulation or the
  flow's own estimate. No bitstream made from this core was loaded into
  anything.
- **RVFI is a trace, not a proof.** The port has the standard signals and
  the tests compare it with a model; no formal property was run on it.
  `rvfi_csr_*` carries four CSRs after the instruction and is not the
  standard's read/write mask form.

## Towards a Linux-capable successor

This core was laid out so that an RV64GC core with S mode and an MMU is
an extension of it and not a rewrite. That successor has not been
started. What it would need, and what carries over:

| Needed | What exists here | What is new |
|---|---|---|
| **RV64I** | the datapath is written against a 32-bit XLEN throughout | widen x-registers, pcs and CSRs to an `XLEN` parameter; the `*W` instructions and 6-bit shifts in decode and the ALU; LD, SD, LWU; the RV64C variants in `rv32imac_expand` (C.LD/C.SD/C.ADDIW replace C.JAL and the reserved points). `rv32imac_muldiv` needs 64-bit operands and the `*W` forms |
| **S mode** | the trap unit commits every trap in one place (M), with one `enter` and one `return` path; privilege is one register (`priv_m_r`) | privilege becomes two bits; `medeleg` / `mideleg` choose the target mode in the trap unit, which then writes `sepc` / `scause` / `stval` / `sstatus` instead; SRET beside MRET; the S-level interrupt bits of `mip` / `mie`, with `sip` / `sie` as views; `mstatus` gains SIE, SPIE, SPP, SUM, MXR, TVM, TSR, and TW applies to S |
| **Sv39 (Sv32 on RV32)** | fetch and data each have exactly one request point (`imem_req` from the fetch state, `dmem_req` from M), and each already waits an arbitrary number of clocks | a TLB in front of each, a page-table walker that borrows the data port, `satp`, page faults (causes 12, 13, 15) raised where the misaligned-address checks are raised today, SFENCE.VMA flushing like FENCE.I does, `mstatus.MPRV` finally meaning something. A straddling instruction can fault on its second half: the fetch queue must carry a fault bit per half-word, and `mtval` must name the faulting half |
| **PMP** | — | checks beside the TLBs, access faults (1, 5, 7), which also need the bus error input |
| **F and D** | the M-extension unit shows the shape: a multi-cycle unit that X waits for | an FPU, the f-registers, `fcsr`, `mstatus.FS` and its dirty tracking, the C.F* instructions that are reserved today |
| **A, 64-bit** | LR/SC and the AMOs in M | the `.D` forms |
| **Platform** | three interrupt lines | a CLINT (`mtime` / `mtimecmp`, also what `time` is emulated from), a PLIC, an SBI in M mode, a device tree. Supervisor software expects `time` to read without trapping: `mcounteren.TM` and a `time` input |
| **Caches** | the handshake tolerates any latency | instruction and data caches; this is also what makes block-RAM memories run at one clock an access |
| **Debug** | RVFI, `dbg_*` | the debug module of the Debug Specification, if the system needs one |

What carries over unchanged: the pipeline and its hazard logic, the
request/ready bus, the fetch queue, the compressed expander's structure,
the commit-in-M discipline, and the verification method — the model
grows the same features (`Hart.enter_trap` is already the one place a
trap is taken), the generator already makes privilege excursions, and
the RVFI comparison does not care how wide a register is.

What would change in kind: the model stops being enough on its own much
sooner. An MMU and S mode are where one person's reading of the
privileged manual is least to be trusted, so the successor should be held
to Sail or Spike trace for trace from its first day, and boot an
unmodified kernel before anything is claimed for it.
