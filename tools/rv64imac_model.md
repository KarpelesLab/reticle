# rv64imac_model

A clean-room instruction-set model of a Linux-capable RISC-V hart —
RV64IMAC, Zicsr, Zifencei, Zicntr, M/S/U, trap delegation, Sv39 — and a
generator of programs for it. It is the oracle the RTL core
`ip/cpu/rv64imac` is to be held to, retirement by retirement, as
`ip/cpu/rv32imac` is held to `tools/rv32imac_model.py`.

It was written from the ratified manuals and nothing else: *The RISC-V
Instruction Set Manual*, Volume I, and Volume II from its `Priv-v1.12`
sources (both CC-BY-4.0). No other model's or core's source was read —
not Spike, not Sail, and not the RTL core it is to judge, which was
being written at the same time by someone else.

This page says what is here, what was checked against what, what each
check would and would not have caught, and what rests on a reading of
the manual alone. The model's own header is the authority on the hart,
the choices and the trace format; it is not repeated here.

## Files

| File | What it is |
|---|---|
| `tools/rv64imac_model.py` | the model. Its header lists **every choice the manuals leave open** (C1–C10 carried over from rv32imac, N1–N16 new), defines the **trace format** and the **platform** |
| `tools/rv64imac_gen.py` | the program generator. Its header gives the memory map, the address space under Sv39 and how the handlers work |
| `testdata/ip/rv64imac_model/` | the committed corpus: 21 programs (`.hex`) and the model's traces of them (`.trace`), 52 829 records. *18 programs and 43 217 records until 2026-12-10*, when the three `irq` programs were added (below, "The corpus, 2026-12-10") |
| `tests/rv64imac_model.rs` | keeps all of the below in CI; each test skips cleanly, saying why, when python3, the suite or a compiler is missing |
| `tests/rv64imac_model/arch.py`, `model_test.h`, `link.ld` | the architecture-test harness, its target header and linker script |
| `tests/rv64imac_model/compiled_c.py`, `c/` | compiled C on the model, with a start-up file, a linker script and a console header for this platform |
| `tools/spike_fetch.sh` | fetches and builds Spike, pinned, into `~/.cache/reticle/spike/<commit>/`; never committed |
| `tools/rv64imac_spike.py` | the model against Spike, retirement by retirement ("Compared with Spike", below) |
| `tests/rv64imac_spike.rs` | keeps that comparison; skips cleanly without python3 or a Spike build (CI has neither) |

```sh
python3 tools/rv64imac_model.py trace testdata/ip/rv64imac_model/full_vm_1.hex
python3 tools/rv64imac_model.py gen --kind vm --seed 7 --ad svade -o /tmp/p.hex
python3 tools/rv64imac_model.py soak --count 400       # fresh programs must halt
python3 tools/rv64imac_model.py selftest               # the Sv39 worked cases
python3 tests/rv64imac_model/arch.py                   # riscv-arch-test 2.7.4
python3 tests/rv64imac_model/compiled_c.py             # C against the host
tools/spike_fetch.sh                                   # once: Spike into the cache
python3 tools/rv64imac_spike.py corpus                 # the corpus, against Spike
python3 tools/rv64imac_spike.py fresh --count 200      # fresh programs, against Spike
```

## For whoever compares a core with it

- **The A/D policy is an option** (`--ad hw`, `--ad svade` or `--ad
  svadu`, and an `ad=` field in a program's header). The RTL core
  implements Svade (`SVADU=0`) and Svadu (`SVADU=1`), so the corpus is
  mostly `svade`, with one `hw` program (`full_vm_hw`, the unrestricted
  hardware path, which the core does not do) and one `svadu` program
  (`full_vm_svadu`, which the core's `SVADU=1` build matches record for
  record). `svadu` differs from `hw` (N20): hardware update is gated by
  `menvcfg.ADUE`, and an SC sets A/D while translating. *Until 2026-12-11
  it differed in a third way, a fetch being Svade; that was wrong (N20).*
- **`asid_bits=16`** in every header (the RTL core's ASIDLEN; it was 0
  before ASIDs were added): `satp.ASID` keeps sixteen bits (N8). The model
  caches no translation, so the ASID reaches the trace only through the
  `satp` value; the core's TLB tagging and ASID-specific SFENCE.VMA are
  checked by a directed program (`tests/.../sv39/asid.S`), not here. A
  core with a different ASIDLEN sets `Config(asid_bits=...)` to match.
- **Memory fields differ from rv32imac's.** There a load showed the whole
  bus word (`rmask` 0xF). Here `r` and `w` show **the access's own byte
  lanes** within the 8-byte doubleword, which is what RVFI's
  `rvfi_mem_rmask` means. The physical address is shown with `@` only
  when it differs from the virtual one.
- **Implicit accesses are not in the trace.** A page-table walk and a
  hardware A/D write are seen only through what they cause, and the
  programs read every test slot's PTE back after using it so that A
  and D reach the trace.
- **No TLB in the model.** The `tlb` kind (`Gen.i_tlb`) edits page
  tables in S, three times *without* SFENCE.VMA, in ways that a hart
  with the TLB the RTL core documents must see as the model does; its
  docstring says which assumption each makes, and a hart with another
  TLB may legitimately disagree with those three. Otherwise: Every PTE write in a generated program is
  followed by SFENCE.VMA before anything can use it, so a core that
  caches translations must agree; a core that does not invalidate on
  SFENCE.VMA would be caught by the S-mode PTE rewrites.
- **The platform** (RAM at 0, devices at 0x1000_0000, `time` from a
  register the program writes) is defined in the model's header. The
  bench must provide the same, including the `ARM` register that raises
  lines when the hart sleeps in WFI.
- The `async_*` programs are for interrupts raised by the bench at
  random cycles, as rv32imac's are: outside the handler, the core must
  retire what the model retires with no interrupt at all.

## How it was checked

Measured on 2026-12-09 with clang 22.1.8 and LLD 20.1.8 (LLVM's
integrated assembler; `riscv64-elf-gcc` was not installed on the machine
that day, so **no figure here was measured with GNU as**), the host's
`cc` (GCC 15.3.0, x86_64), and Python 3.14.7.

### 1. The official architecture tests, against shipped signatures

[`riscv-arch-test`](https://github.com/riscv-non-isa/riscv-arch-test)
release 2.7.4 (commit `96e3589a`), fetched by `tools/riscv_arch_fetch.sh`
into the per-user cache and never committed. It is the last release that
ships `references/*.reference_output`, which its README says were made
with the Sail model or Spike — so nothing written here had a hand in
the expected answers. All 116 tests run say
`SPDX-License-Identifier: BSD-3-Clause` (checked with grep).

| Suite | `-march` | Result | Words equal to the shipped signature | Code-offset words (below) |
|---|---|---|---|---|
| `rv64i_m/I` | rv64i | 50 of 50 | 35 716 | 0 |
| `rv64i_m/M` | rv64im | 13 of 13 | 19 132 | 0 |
| `rv64i_m/C` | rv64ic | 33 of 33 | 15 715 | 1, in `cebreak` |
| `rv64i_m/Zifencei` | rv64i | 1 of 1 | 4 | 0 |
| `rv64i_m/privilege` | rv64i | 19 of 19 | 2 268 | 28, in 10 tests |

116 of 116, 368 233 instructions. `jalr-01`, which the rv32 harness
cannot assemble with GNU as (`la x0`), assembles with clang and passes.

**The one allowance, and why it is not a loophole.** For every trap the
suite's handler stores `mepc` minus the address of the label
`rvtest_prolog_done`, and for a breakpoint `mtval` minus the same label.
Those are code offsets: they depend on how the assembler expanded every
`li` and `la` between the label and the trap, and LLVM does not expand a
64-bit `li` the way GNU as does — the first difference was exactly 40
bytes of register set-up. So a signature word may differ from the shipped
one **only** if it is one of those offsets, and then it is checked against
this binary instead: the instruction at the offset must be one that raises
the recorded `mcause` (a load for 4, EBREAK for 3, ECALL for 11, ...), and
a breakpoint's `mtval` must equal its `mepc`. Every other word — `mcause`,
the vector taken, data-relative `mtval`, every computed result — must be
the shipped one exactly. 29 words in 11 tests were checked the weaker
way; the harness prints the count.

*Checked later, 2026-12-10:* with GCC 16.2.1 and GNU as
(`riscv64-unknown-elf-gcc`) installed, the same harness finds **0**
code-offset words: every test that assembles matches the shipped
signature word for word, which bears out the explanation (LLVM's
shorter `li` expansion). GNU as refuses `jalr-01` (`la x0`), so that
run is 115 of 115 assembled, 1 not assembled. The RTL core's harness
now applies this same rule (`tests/ip_rv64imac_arch.rs`).

**Is the harness alive?** One-line faults planted in a copy of the model,
one at a time:

| Planted fault | Caught by |
|---|---|
| `mepc` of an exception is the next instruction | the code-offset check, in 6 privilege tests |
| C.LDSP drops offset bits 8:6 | `cldsp-01` |
| SRAIW and SRAW shift in zeros | `sraiw-01`, `sraw-01` |
| DIVW / DIVUW by zero give 0 | `divw-01`, `divuw-01` |
| MULW not sign-extended | `mulw-01` |
| a misaligned load's `mtval` rounded down | 5 privilege tests |
| DIV / DIVW of the most negative number by −1 gives 0 | **nothing**: the suite has no such case, in either width |

The last is the same gap the rv32 README records for RV32: signed
division overflow rests on the model and the reading alone.

**What this layer would catch**: a wrong result of any unprivileged
instruction the suite exercises, with its generator's operand values;
misaligned-access and ECALL/EBREAK traps in M mode.
**What it would not**: anything about S or U mode, delegation,
interrupts, Sv39, the CSRs themselves, LR/SC and the AMOs (2.7.4 has no
A tests for RV64).

### 2. Compiled C, against the host

The four C programs of `tests/rv32imac_bench/c/` (crc, sort, divide,
kernels — read, not changed), compiled at -O2 for RV64IMAC and for
RV64IM, run on the model, print **exactly what the same sources print
compiled for the host**: 8 of 8, 450 882 instructions. The expected
output comes from neither the model nor the suite. This is what a
compiler really emits for RV64 — `*W` arithmetic, LD/SD, the RV64C forms,
calls, a stack — and nothing of the privileged architecture.

### 3. Sv39, against hand-worked cases

`selftest`: 25 cases worked by hand from the manual's "Virtual Address
Translation Process" before the model was run on them — a 4 KiB page, a
mega- and a gigapage and a misaligned one of each, the high half,
non-canonical addresses, V=0, W without R, a pointer at level 0, U with
and without SUM, execution of a U page from S, MXR, a store to a
read-only page, A and D under both policies, a fault leaving A clear,
reserved PTE bits, M mode and MPRV. All pass.

**What this is worth**: it checks the code against the reading, so it
would catch a slip in the translation code (one of the cases did catch a
mistake — in the test, not the model). It cannot catch a misreading,
because the same person wrote both.

### 4. The generator: halting, and coverage

`soak` runs fresh programs on the model; 600 of 600 halted, across every
kind, configuration and A/D policy. That shows the generator makes
programs that terminate, and nothing about whether the model is right.
Getting there found five generator faults: an S handler whose own SRET
is illegal under TSR, an interrupt in M between setting MPP and the MRET,
a loop counter in the register a fetch probe links into, a U-mode
excursion meant to be bare left under Sv39, and compressed branches
whose offsets wrapped silently (the encoders now refuse an offset that
does not fit).

What the committed corpus contained before 2026-12-09, counted on the
model: page faults 12, 13 and 15 taken in M and in S, from every mode
that can raise them, among them a fault on the second half of an
instruction straddling a page (3); 20 hardware A/D writes; SC
succeeding (41) and failing (13); SSI, STI and SEI delegated to S; each
of the six interrupts taken to M at least once (MEI and MSI from all
three modes, MTI only from U, STI only from S); ECALL from U delegated
and not; MPRV loads and stores at S and at U. Those counts were not
taken again after the corpus was regenerated for Svade.

Counted on the corpus as it was on 2026-12-09 (from the traces): 50
instruction page faults, 25 of them straddling a page; 25 returns while
the fetch runs ahead into an unmapped page; 12 megapages written over a
cached 4 KiB leaf; MTI taken to M from M (5), from S (12) and from U
(6), MEI and MSI from all three modes. Added because the RTL comparison
showed them missing or because a planted fault went uncaught (below).

### 5. The corpus, 2026-12-10: what changed, and why

**A generator fault, fixed for every platform.** A random instruction
word (`Gen.i_illegal`) could name as its destination a loop's counter,
which `i_loop` holds out of `free` while the loop runs; overwritten
with a large value, the counter kept the loop going for ever. It was
found when a Spike variant never halted, and was fixed then for the
Spike variants only, with the note that the same could happen to a
program for the model. It now holds for both: a random word never
writes a register the generator holds (the pointers and a loop's
counter). Measured: of 6000 fresh programs (seeds 2000-7999, every
kind and configuration in turn, 200 items, `svade`), 35 are written
differently with the fix, and 2 of those did not halt before it (seed
3742, `priv`, no extensions; seed 4734, `vm`, `mc`); both halt with
it. **No program of the committed corpus changed** because of this:
regenerated, all 18 were byte for byte what was committed.

**Three programs added**, `full_irq_1`, `full_irq_2` and `min_irq`
(kind `irq`: `Gen.i_prio` and `Gen.i_divov`, at weights no other kind
has, so that no existing program changed). They are for what the
comparisons had not reached:

| Counted on the model running the corpus | the 18 programs before | the three added |
|---|---|---|
| an S-level interrupt taken with SEI and SSI both pending and enabled | 0 | 19 (SEI taken each time) |
| ... with SEI and STI pending | 0 | 17 (SEI each time) |
| ... with SSI and STI pending | 0 | 12 (SSI 4, and SEI above both 8) |
| an M-level interrupt with SEI and SSI pending, undelegated | 0 | 12 (SEI 6; MEI or MSI above both 6) |
| SEI taken in S, from S / from U | 0 / 0 | 31 / 8 |
| SEI taken with the line up | 6 (all in M) | 45 |
| WFI that sleeps in S, SIE set / clear | 1 / 8 | 12 / 3 |
| WFI that sleeps in M, MIE set / clear | 13 / 9 | 10 / 16 |
| WFI in M woken only by an interrupt delegated to S | 1 | 10 |
| a signed overflow: DIV or REM / DIVW or REMW | 4 / 8 | 8 / 18 |

(Counted with a throw-away script around the model that is not
committed; the figures are for orientation, not a claim anything
rests on.) Signed division overflow and `time` were in the corpus
before, through `Gen.i_md`'s corner operands and `Gen.i_counter`:
the planted faults below show both were already caught by the RTL
comparison, which this page did not say.

**Planted in a copy of the model, one at a time**, against the corpus
programs the core is compared on (the core retires exactly the
committed traces, so a program whose trace the faulty model writes
differently is one the RTL comparison would fail; this was also run
literally for the SSI/SEI swap, below) and against Spike:

| Planted fault in the model | RTL comparison: programs that catch it | of them, added 2026-12-10 | Spike: programs |
|---|---|---|---|
| SSI taken before SEI | 3 | 3 | 3 |
| STI taken before SEI | 3 | 3 | 3 |
| MSI taken before MEI | 8 | 3 | 8 |
| the SEI line ignored | 6 (the model stops: a WFI nothing wakes) | 3 | 13 |
| the MEI line raises SEIP | 15 | 3 | 16 |
| CSRRS on `mip` starts from the line, not SEIP's own bit (N4) | 2 | 2 | 3 |
| WFI does not sleep (the armed lines never come) | 14 | 3 | **0**: see below |
| `time` reads 0 | 10 | 3 | 0: no Spike variant reads `time` where it succeeds |
| DIV / DIVW overflow gives quotient 0 | 4 | 2 | 3 |
| REM / REMW overflow gives the dividend | 6 | 2 | 5 |

So the SSI/SEI and STI/SEI orders and N4's read-modify-write rule were
caught by nothing before these programs; the rest were caught already
and are now caught more often. The Spike comparison does not catch a
model whose WFI does not sleep because, for Spike, the sleep is the
comparison tool's (`SpikeChoices.do_wfi` raises the timer the model's
platform cannot know about); what Spike checks is everything around
it — that the WFI retires, in which mode, and which interrupt is then
taken where, with what `xepc`. 29 WFIs slept in the three programs'
Spike variants, and all agreed.

## Compared with the RTL core

`tests/ip_rv64imac.rs` runs the corpus on `ip/cpu/rv64imac` and compares
the core's RVFI with these traces record for record;
`ip/cpu/rv64imac/README.md` ("How it was checked", layer 3) has the
figures and the planted faults. What the comparison changed here:

| Where | Before | After, and why |
|---|---|---|
| C1 | an interrupt is taken at the first boundary at which it is pending and enabled | not before a multiply or divide the hart implements. The core livelocked when an interrupt on a division threw sixty-six clocks of work away; the manual sets no bound on when a pending interrupt is taken, so the two agree on this instead. A choice, not a correction |
| SFENCE.VMA | an illegal one's record named no operands | it names rs1 and rs2, as an illegal CSR instruction's record already named its source. A trace convention, not architecture |
| the corpus | mostly `hw`; no program made a TLB hold two entries for one page, ran ahead into an unmapped page, or had an M and an S interrupt pending together | all `svade` but one, and the generator does all three (and more: the `tlb` kind) |

Where the model was right and the core wrong: `menvcfg` / `senvcfg`
FIOM (N7), which the core read as zero though the manual allows that
only without S mode or with `satp` read-only Bare; and the record of a
straddling instruction page fault (N12), where the core showed half an
instruction. Every other record of the corpus, and of 300 fresh
programs, agreed from the start.

## Compared with Spike

Measured on 2026-12-10. Spike is riscv-isa-sim, the RISC-V reference ISA
simulator (BSD 3-clause, `LICENSE` of the pinned tree), at master commit
`8d3aef65` (its `--help` says `1.1.1-dev`; the last tag, v1.1.0, is from
2021). `tools/spike_fetch.sh` takes it and its SoftFloat submodule into
the cache and builds it there. It was used **only as a program**: its
command line, its `--help`, `--dump-dts` and the text of `-l
--log-commits`. Its source was not read, for the comparison tool or for
the model, so it is a third reading of the manual beside the model's and
the RTL core's. This is the comparison the sections above say was
missing.

### What was run

The 18 programs of the corpus cannot run on Spike as they are: Spike's
boot ROM sits at physical 0x1000, inside the program, and its UART at
0x1000_0000, where the model's device page is. So the generator builds
each again for Spike's platform (`Gen(..., platform="spike")`): the same
kind, seed, configuration and A/D policy, with these changes, all in
`tools/rv64imac_gen.py` and none of them touching the committed corpus
(checked: `corpus` writes it byte for byte as before):

| Model's platform | Spike variant |
|---|---|
| RAM at 0, 1 MiB | the same, less [0x1000, 0x2000), Spike's boot ROM: the code jumps over it (`-m0:0x1000,0x2000:0xfe000`) |
| halt register | a store of 1 to `tohost` at 0xF_F000 |
| IRQ lines MSI, MTI, MEI, SEI | the CLINT: MSI is `msip`; MTI is `mtimecmp` set to 0 (raised) or all ones (lowered). MEI and SEI: the PLIC's contexts 0 (M) and 1 (S), with the UART's source 1 enabled in one or not (below). From U under Sv39, where the PLIC is not mapped, MEI folds onto MSI and SEI is dropped. *Until 2026-12-10 that was so everywhere*: "no line a program can raise in Spike" for SEI, which was wrong |
| ARM: lines raised when WFI sleeps | `Gen.i_wfi`: no sleeping WFI (in M the line goes up first with MIE clear, so WFI retires at once, C2; none in S). `Gen.i_prio` (the `irq` kind): WFI that sleeps, in M and in S, woken by the timer, armed by setting `mtimecmp` far ahead |
| `time` set by the program | `time` read only where the read traps |
| random words may be loads | no random loads (their address is random, and outside RAM Spike raises an access fault where this platform reads zero, C4), nor random words writing a register the generator holds |
| `scontext` (0x5A8) and `tselect` (0x7A0) as absent CSRs | 0xFFF instead: Spike has both even with `--triggers=0` |
| hardware A/D (`ad=hw`) | Svadu, with `menvcfg.ADUE` set in the prologue |

Spike runs with `--isa=rv64i[m][a][c]_zicsr_zifencei_zicntr_zihpm` plus
`_zmmul` for the `z` configurations, `_zkr` for the `zkr` kind,
`_svinval_svnapot_svpbmt` (since 2026-12-11) and `_svade` or `_svadu` for
the A/D policy, `--pmpregions=0 --no-dm`, `--triggers=2` for the `trig`
kind and `--triggers=0` otherwise (the model is given the same count),
and `-l --log-commits`.
**The PLIC and the sleeping WFI, found by running (2026-12-10).**
`--dump-dts` lists a `riscv,plic0` at 0x0C00_0000 whose contexts are
the hart's MEI (11) and SEI (9), and an `ns16550a` at 0x1000_0000 as its
source 1. A program that set source 1's priority to 1, enabled it in
context 1 and set the UART's IER to 2 (interrupt while the transmitter
is empty, which it always is: nothing is ever sent) read `mip` = 0x280
on the next instruction, SEIP up; clearing the enable cleared SEIP at
once, and context 0 did the same for MEIP (0x880). With SSIP set too and
MIE then set, Spike took interrupt 9, SEI. So the generator's Spike
variants raise MEI and SEI by the enable bits (`set_lines`; the handler
clears them, and nothing ever claims the source, so it stays pending).
And WFI with `mtimecmp` 3000 ahead of `mtime` (which read 0) and MIE
clear retired with MTIP up and `mtime` reading exactly 3000: Spike
sleeps by running the timer forward. `Gen.i_prio` arms it at multiples
of 0x1_0000 (`SPIKE_ARM`), far beyond what `mtime` reaches otherwise,
and the comparison raises MTI in the model when it sleeps
(`SpikeChoices.do_wfi`), as the model's ARM register would. 29 WFIs
sleep this way in the corpus variants.

`--help` lists neither Svade nor Svadu; that the two ISA strings select
them was found by running: under `_svade` a leaf with A or D clear
faults, under `_svadu` it faults until ADUE is set and is updated after.

### What is compared

Each retirement, trap and interrupt, in order: pc, instruction bits,
privilege; the register written and its value; a load's address; a
store's address, size and data; a trap's cause and `xtval` (and through
the next record, where it went); an interrupt's cause and `xepc`; and
every CSR Spike's log names as written, against the model's value of
that CSR after the instruction. Not compared: a load's data except
through the register it lands in, and the one CSR Spike logs that the
model has not (`mvip`, 0x309, which Spike writes beside `mip`).

The tool streams: it reads Spike's log as Spike writes it, holds one
event, and kills Spike at the model's halt. Peak resident memory was
31 MiB for the tool and for Spike, over 200 programs. *An earlier
version read each log whole and reached tens of gigabytes on a shared
machine; it was stopped, and that is why it streams.*

### Results

| Run | Programs | Records | Traps | Interrupts | CSR writes | Disagree |
|---|---|---|---|---|---|---|
| the corpus, Spike variants | 18 | 40 649 | 706 | 55 | 5 236 | 0 |
| fresh, seeds 5000-5199 | 200 | 944 576 | 17 444 | 1 412 | 126 841 | 0 |
| the corpus with the `irq` programs, MEI and SEI through the PLIC (2026-12-10) | 21 | 54 584 | 821 | 183 | 7 666 | 0 |

after the allowances below. Before them, 15 of the 18 corpus programs
disagreed, and every disagreement was one of these.

**Is the comparison alive?** One-line faults planted in a copy of the
model, one at a time, run against the corpus variants:

| Planted fault | Programs that catch it |
|---|---|
| a delegated interrupt taken in M | 9 |
| SRET does not restore SIE | 14 |
| `sstatus` hides SUM | 7 |
| MXR ignored | 2 |
| TSR ignored | 3 |
| TW ignored | 1 |
| a misaligned superpage translated | 5 |
| MTI taken before MSI | 8 |
| Svade: D not checked on a store | 6 |
| SPP not recorded on a trap to S | 11 |
| an exception in M delegated to S | 11 |
| U pages readable from S without SUM | 5 |
| a page fault's `xtval` 0 | 15 |
| `sie` writable where not delegated | 4 |
| a non-canonical address translated | 9 |
| SSI taken before SEI | **nothing**, at first: it needs SEI and SSI pending together, and the Spike variants then raised SEI only through `mip`'s software bit. Since 2026-12-10, 3 (the `irq` programs, with SEI through the PLIC); STI before SEI, 3; MSI before MEI, 8 (5.) |

### Disagreements, and the verdicts

None of these was the model being wrong; *"no change to the RTL core
follows from this comparison" was true until 2026-12-11*, when Svadu's
fetch was (below, "The four programs of 2026-12-11"). Each is a point the
manual leaves to the
implementation, and the comparison gives the model Spike's answer
(`SpikeChoices` in the tool, or a `Config` option of the model) so that
everything around it can still be compared. Each allowance was checked
to matter: turned off, it makes programs disagree again.

| What | Spike | Model | Verdict |
|---|---|---|---|
| `mstatus.MPP` at reset | U | M (N16) | "The mstatus fields MIE and MPRV are reset to 0" (and MBE); MPP is not named; both allowed (quoted from Priv 1.12, *Reset*) |
| `medeleg` bit 0 with C | read-only zero | writable (N2) | WARL; with C no fetch can be misaligned, so Spike's is the tidier choice, but both are allowed |
| the LR reservation set | an SC succeeds only at the LR's own address | the LR's doubleword (N13) | the A chapter lets the set be any size that holds the LR's bytes; both allowed. Now `Config(lr_exact=True)` in the model |
| a failing SC under hardware A/D | sets A and D in the leaf | sets neither (N13) | see below |
| `satp.ASID` | 16 bits | 0 (N8, `asid_bits`) | ASIDLEN is the implementation's; the comparison runs the model with 16 |
| `mcause` / `scause` after writing a code the hart lacks | keeps what was written | bit 63 and four bits (C9) | WLRL: a read after an illegal write may return anything |
| `marchid` | 5 | 0 (C7) | 0 means "not implemented"; both allowed |
| `mstatus.FS` without F | writable, with SD | read-only zero (N1) | "If S-mode is implemented but the F extension is not, FS may optionally be read-only zero" (Priv 1.12); both allowed |
| an interrupt raised by a store to the CLINT | taken at the next explicit write to an interrupt CSR, xRET or trap (here up to 6 instructions later); in U, often never before the line is lowered | taken at once (C1) | the manual requires the conditions to be evaluated "in a bounded amount of time" after a line changes and *immediately* after an xRET or an explicit write to a CSR they depend on. The comparison lets the model wait only where the manual lets the hart wait, and the generator follows each raised line in M or S with a write of no bits to `mstatus`/`sstatus`, which obliges Spike to look |
| an interrupt before a multiply or divide | taken | held back (C1) | no bound on the wait is set by the manual; the comparison runs the model without the hold |
| `scontext`, `tselect` | present | absent (C7) | Sdtrig is optional; avoided in the variants but for the `trig` kind, which both run with two triggers |
| an action-0 trigger in M with `mstatus.MIE` clear | does not match | matches (N24) | the debug spec's *Native Triggers*: a hart "should implement one of the following two solutions" to reentrancy, the first being that hardware "prevents triggers with action=0 from matching or firing while in M-mode and while MIE in mstatus is 0" (and in S with SIE clear when `medeleg[3]` is set). A recommendation, not a requirement; Spike follows the first (measured: the same load trigger quiet with MIE clear, firing with it set; `tcontrol`, the second, is an illegal instruction), the model and core neither. `SpikeChoices.trig_quiet` |
| `tdata1` after a write of 0 | type 15, `0xf000000000000000` | type 2, no match bits | the spec's `tdata1`: "Writing 0 to this register must result in a trigger that is disabled. If this trigger supports multiple types, then the hardware should disable it by changing type to 15." Spike's support several (its `tinfo` reads `0x100807c`); the model's only type 2. Both allowed; `SpikeChoices.csr_read` |
| loads outside RAM | access fault | read zero (C4) | a platform difference, not the hart's; avoided in the variants |

**A failing SC and the D bit.** Under Svadu Spike sets D (and A) in the
leaf PTE for an SC.D that fails; the model sets nothing, because the SC
writes nothing. The manual (Priv 1.12 and the current 1.13 text, the
latter fetched for this question) says "when the virtual page is written
and the D bit is clear, the PTE is updated to set the D bit", and that D
updates "must be exact (i.e. non-speculative)". It does not name SC.
A failing SC does not write the page, so the model's reading follows
the letter; Spike's costs at most an unneeded write-back and is never a
correctness problem for software. The model keeps its reading; the
comparison gives the model Spike's for the comparison only. The RTL core
implements Svade, where a failing SC with D clear faults in both readings
(N13), so the question does not reach it today.

### The four programs of 2026-12-11

Four corpus programs disagreed when this comparison was run on
2026-12-11, and the script committed before then gave the same result, so
they predate that day's work. The specifications were read at
riscv-isa-manual `69cd1071` (`src/priv/machine.adoc`, `supervisor.adoc`,
`svadu.adoc`) and riscv-debug-spec `40e5c354` (`Sdtrig.adoc`,
`xml/hwbp_registers.xml`), fetched for the question.

| Program | First disagreement | Verdict | What changed |
|---|---|---|---|
| `full_vm_svadu` | an instruction page fault at `0x40000ffe`, a 4-byte instruction across a page boundary: Spike's `stval` `0x40001000`, the model's `0x40000ffe` | **the model and the core were wrong.** The first page's leaf had A clear; Spike set it and faulted on the second page, the model faulted on the first, because N20 made a fetch Svade even with ADUE set. The manual's `menvcfg` section: "When ADUE=1, hardware updating of PTE A/D bits is enabled during S-mode address translation, and the implementation behaves as though the Svade extension were not implemented"; and Sv32's A and D bits: "Updates of the A bit may be performed as a result of speculation, even if the associated memory access ultimately is not performed architecturally. However, updates to the D bits ... that result from an explicit store must be exact". N20's reason — every A/D update must be non-speculative — holds for D only | the model (N20) and the RTL core's walker (`wk_update` loses `~wk_src_i`): a fetch sets A under Svadu. `full_vm_svadu.trace` regenerated (the `stval` of that fault, four records); `svadu.S` checks 9-10 rewritten to the new behaviour and 12 added (a fetch with ADUE clear still faults); the planted fault that restores the old walker is caught by `full_vm_svadu` and `svadu.S` check 9 |
| `mc_mix` | a write of `menvcfg` with PBMTE: Spike read back `0x1`, the model `0x4000000000000001` | **configuration.** The model and the core always have Svpbmt (N19), and Spike was run without it; the `menvcfg` section: "If Svpbmt is not implemented, PBMTE is read-only zero" | `_svinval_svnapot_svpbmt` in Spike's ISA string (the model has all three, N17-N19) |
| `full_trig_1` | `csrw tselect` retired in Spike, an illegal instruction in the model | **configuration, then two allowed choices.** Spike ran with `--triggers=0` (and keeps `tselect` with none), the model with no triggers, though the corpus program is built for two. With two on both sides, the next difference was a load-address trigger armed in M that fired in the model and not in Spike: `mstatus.MIE` was clear, and Spike follows the debug spec's first reentrancy solution, which is a "should" (table above). After it, `tdata1` written with 0: Spike type 15, the model type 2 (table above) | `--triggers=2` and `Config(triggers=2)` for the `trig` kind; `SpikeChoices.trig_quiet` and the type-15 read-back |
| `full_trig_2` | as `full_trig_1`; then an execute trigger in M with MIE clear | as `full_trig_1` | as `full_trig_1` |

**What the trigger allowance costs.** Every trigger the `trig` kind arms
is in M with MIE clear, so with Spike's reading none of them fires, and
the two corpus programs compare only the CSRs' plumbing. A directed
program in the tool, `trig_fires`, arms each kind of match in M with MIE
set (and `mie` 0) and makes it fire: execute, load address, store
address, 64-bit store data, and the load again with MIE clear. Four
breakpoints are taken in both, with the same `mtval`. Faults planted in
the model, one at a time (2026-12-11):

| Planted fault | Programs that catch it |
|---|---|
| triggers fire in M with MIE clear (the allowance off) | `full_trig_1`, `full_trig_2`, `trig_fires` |
| a load/store trigger's `xtval` is the pc | `trig_fires` only |
| a store-data trigger never fires | `trig_fires` only |
| an execute trigger never fires | `trig_fires` only |

**Checked, not quoted.** Each verdict's spec text is quoted above; what
Spike does was measured by running it (a directed program read `tcontrol`,
`tinfo` and `tdata1` at reset, and fired a load trigger with MIE set and
not with it clear), never by reading its source. After the changes the
corpus (33 programs with `trig_fires`) and 24 fresh programs agree with
Spike.

**Left as it is.** The model and the core implement neither of the debug
spec's reentrancy solutions: a breakpoint from a trigger with `m` set
that matches inside an M-mode trap handler overwrites `mepc` and
`mcause`. The spec recommends against that ("should") but allows it; the
directed `trig.S` and the `trig` kind rely on firing in M with MIE clear.
Adopting the first solution would be a change of design, not a fix.

### What it would not catch

- The "never taken" interrupts: 6 in the corpus run, 125 in the fresh
  run, nearly all raised in U, where no CSR write can oblige Spike to
  look. The model's decision to take those is checked by nothing here.
- *Until 2026-12-10:* MEI and SEI from a line, the priority between SEI
  and the others (the planted SSI/SEI swap above), WFI that sleeps.
  Since then: MEI and SEI in U under Sv39 only; WFI woken by anything
  but the timer; and a fault in the model's own sleep, which the
  comparison stands in for (5., "WFI does not sleep").
- `time` (Spike's runs on its own; the variants read it only where the
  read traps) and `cycle`.
- Anything where the model and Spike make the same choice that a third
  hart would make differently — the `tlb` kind's edits without
  SFENCE.VMA agree with Spike's TLB, which says nothing about other TLBs.
- The original corpus programs themselves: only their Spike variants
  run on Spike. A variant draws its random choices as the corpus program
  does until its first WFI item or the first random instruction word it
  rejects, and from there is a program of its own.

A run of `--instructions=1600000` stopped Spike after about 18 000
retirements of one program; that limit is not understood and is now
100 million, with Spike killed at the model's halt.

## What rests on reading alone

*Until 2026-12-10 this section said that everything below was "checked
by nothing written by anyone else". Since the Spike comparison above,
most of it is checked by Spike where the generated programs go; what
follows says which, and what is still the model's reading alone.*

Now agreed with Spike, record for record, on 218 programs (above), and
since 2026-12-10 on the 21 of the corpus with MEI and SEI from Spike's
PLIC:

- S mode: SRET, `sstatus` as a view, `sie` / `sip` as views, `stvec`,
  `sepc`, `scause`, `stval`, `scounteren`.
- Delegation: `medeleg` and `mideleg` (bit 0 of `medeleg` aside, a WARL
  difference), that a trap never goes from M to S, that delegated
  interrupts are masked in M.
- Interrupts: the enable conditions for M- and S-targeted interrupts,
  MSI before MTI, M before S, `mip.SEIP`'s software bit; since
  2026-12-10 the MEI and SEI lines, MEI before MSI, SEI before SSI and
  STI (planted swaps caught, 5.), N4's read-modify-write of `mip` with
  the line up, and WFI that sleeps and is woken by the timer, with and
  without MIE / SIE.
- Sv39 on everything the generator makes: page faults of each kind from
  each mode, superpages, non-canonical addresses, straddling fetches.
- Svade, and hardware A/D as Svadu with ADUE set; MPRV, SUM, MXR, TVM,
  TSR, TW (planted faults in each are caught, above).
- C3: a misaligned access in a test slot traps as misaligned, never as a
  page fault.
- N9: WFI in U is illegal.

Still the model's reading alone:

- *Until 2026-12-10:* the SEI line and its priority against SSI and
  STI; MEI from a line; WFI that sleeps. All now agreed with Spike
  (above) but WFI woken by a line other than the timer, which is
  compared only with the RTL core.
- `senvcfg` and `menvcfg` beyond ADUE (Spike's other bits were never
  set by a program).
- Signed division overflow: *this said "not looked for in the Spike
  runs"*; it was there all along, through `Gen.i_md`'s corners, and a
  planted fault in it is caught by 3 Spike variants (5.). The
  architecture suite still has no such case.
- Whether the model takes the interrupts Spike never took (above, "What
  it would not catch").

The readings most worth a second opinion, and where they now stand:

| Where | Reading or choice | Since Spike |
|---|---|---|
| N11 | a non-leaf PTE with D, A or U set faults (step 3's "reserved" bits). The generator never makes one | unchecked |
| N13 | SC is translated and checked as a store even when it will fail; a failing SC sets no A/D bit | the first half agreed (Svade programs fault alike); the second differs, both defensible (above) |
| N12 | the trace record of an instruction page fault has `insn` 0 | a trace convention; Spike logs no bits either |
| N9 | WFI in U is always illegal, because S exists | agreed |
| N17 | Svinval: SINVAL.VMA is SFENCE.VMA; the two ordering fences are no-ops; all three share SFENCE.VMA's privilege (U and TVM). The last point — TVM on the ordering fences — is the reading worth a second opinion | model's reading (the RTL core shares it; the directed programs check it) |
| N18 | Svnapot: the 64 KiB encoding (N, level-0 leaf, ppn[3:0]=1000) maps sixteen contiguous pages; any other N is a reserved-bit fault. No `menvcfg` gate, advertised by presence | model's reading (RTL core and directed programs check it; `selftest` has three hand-worked cases) |
| N19 | Svpbmt: PBMT (62:61) gated by `menvcfg.PBMTE`; NC and IO behave as PMA on this cacheless hart, 11 is reserved, PBMT on a non-leaf is reserved | model's reading (RTL core and directed programs check it; `selftest` has three hand-worked cases) |
| N20 | Svadu (`--ad svadu`): hardware A/D gated by `menvcfg.ADUE`, a fetch setting A; an SC sets A/D while translating (so a failing SC does, unlike `hw`'s N13). The SC point is the reading worth a second opinion | agreed with the RTL core's `SVADU=1` (`full_vm_svadu` record for record, planted faults caught) and, since 2026-12-11, with Spike's `_svadu` on `full_vm_svadu`; `selftest` has five hand-worked cases. *The fetch was Svade until 2026-12-11: the model and the core agreed on it, and Spike showed it wrong ("Compared with Spike")* |
| N4 | `mip.SEIP` reads the software bit OR the line; CSRRS/CSRRC start from the software bit | agreed, line included, since 2026-12-10 (a planted fault is caught by 3 programs) |
| N2, N3 | the writable bits of `medeleg` and `mideleg` | agreed but for `medeleg` bit 0 with C (WARL) |
| C3 | misalignment is checked before translation, so a misaligned access never page-faults | agreed |

The rv32 README's way to close the gap was to run the same programs on
Sail or Spike; Spike is done (above). What remains is Sail, a third
model that is not a simulator built for speed, and booting an
unmodified kernel before anything is claimed for the core.

## Access faults (N21)

The platform's FAULT register (`DEV_BASE + 0x28`) arms a bus error on a
physical doubleword; the hart turns it into the access fault of the access
kind — 1 (instruction), 5 (load/LR), 7 (store/SC/AMO) — with the faulting
virtual address in `xtval`, as a page fault has it. A bus error on an
implicit PTE read (or an Svadu A/D writeback) is the access fault of the
original kind, not a page fault: translation reached a physical access that
then failed, which the priority table orders after the page fault that
would deny translation. The generator's `af` kind (`full_af_1` /
`full_af_2`) arms the register before fetches, loads, stores and AMOs; the
RTL core agrees record for record (`ip_rv64imac.rs`, two planted faults
caught), and the directed `accessfault.S` carries the stronger guard,
including the walker PTE-read faults the generator does not reach and the
page-fault-beats-access-fault priority. This reading — that a bus-errored
PTE read is an access fault, and `xtval` is the virtual address — is worth a
second opinion; it was written the same way in the model and the core.

## PMP (N22)

PMP is built when `pmp_regions > 0` (the `pmp` corpus kind, and the RTL
core's PMP_REGIONS, use 16); 0 is none and every access is allowed, so the
rest of the corpus and the model's other checks are unchanged. Up to 16
entries — `pmpcfg0` / `pmpcfg2` and `pmpaddr0..15` — match OFF / TOR / NA4 /
NAPOT with R/W/X and the L bit; the lowest-numbered match decides, M
bypasses an unlocked match, a locked match applies in M, and an unmatched
access is allowed in M and denied below M. A denial, and a PMP-denied PTE
read, is the access fault of the kind (1/5/7). The `pmp` generator kind
locks three NAPOT regions and faults on them in M; the RTL core agrees
record for record (`ip_rv64imac.rs`, two planted faults caught), and the
directed `pmp.S` carries the stronger guard — all four match modes, below-M
deny, fetch-execute deny, PTE-read deny and `pmpaddr` locking, which the
generator does not reach. Checked on the access's base address only; this
granularity, and the reading that a PMP-denied PTE read is an access fault,
were written the same way in the model and the core and are worth a second
opinion.

## Sstc (N23)

Sstc is built when `sstc` is set (the `sstc` corpus kind, and the RTL core's
EXT_SSTC, use it); off is as today, with STIP a software bit. With `stimecmp`
(0x14D, a 64-bit compare on RV64) and `menvcfg.STCE` (bit 63) built, setting
STCE makes STIP in `mip` read-only and hardware-driven from (`time` >=
`stimecmp`); a software write of STIP is then ignored. `stimecmp` is reached
from M always and from S only with STCE and `mcounteren.TM`. The `sstc`
generator kind drives `stimecmp` and the platform TIME and reads the
hardware STIP in M (no STI enabled, so it is observed but not taken); the RTL
core agrees record for record (`ip_rv64imac.rs`, two planted faults caught),
and the directed `sstc.S` carries the stronger guard — the S-mode gating,
STIP read-only under STCE, and a delegated supervisor timer interrupt taken
in S, which the generator does not reach.

## Triggers (N24)

Triggers are built when `triggers` > 0 (the `trig` corpus kind, and the RTL
core's TRIGGERS, use 2); 0 is none, with `tselect` / `tdata1` / `tdata2` /
`tinfo` illegal, so the rest of the corpus is unchanged. Each trigger is a
type-2 `mcontrol`: `tdata1` reads back canonical (type 2 in 63:60; timing,
chain, hit and maskmax 0), and holds an exact match (`match` = 0) on the
execute address, the load/store virtual address, or — with `select` set — a
64-bit store-data value, selected per privilege by its m/s/u bits. A match
fires a breakpoint exception (cause 3, `action` 0) **before** the
instruction's own effects, with `xtval` the pc (execute) or the virtual
address (load/store); `action` 1 (enter debug) is the RTL core's hart-side
business and the model, which has no debug mode, forces `action` to 0 and
`dmode` to 0 on a write. The `trig` generator kind arms an execute, load or
store address trigger in M and makes the matching access, which the trap
handler steps over (a store-data trigger would re-fire on the handler's own
register saves, so the generator leaves it to the directed `trig.S`); the RTL
core agrees record for record (`ip_rv64imac.rs`, a planted fault caught), and
the directed `trig.S` carries the stronger guard — `tselect` / `tinfo` WARL,
the store-data match, a non-matching access not firing, and the `action` 1
gating.

## Zkr (N25)

Zkr is built when `zkr` is set (the `zkr` corpus kind, header `zkr=1`, and
the RTL core's EXT_ZKR use it); off is as today, with `seed` (0x015) and
`mseccfg` (0x747) illegal, so the rest of the corpus is unchanged. Read
from the ratified scalar cryptography chapter and Volume II's `mseccfg`
section: `seed` is legal only with an instruction that writes (a read-only
CSRRS / CSRRC / CSRRSI / CSRRCI is illegal in every mode), the write value
is ignored, and below M it needs `mseccfg.SSEED` (bit 9) in S or
`mseccfg.USEED` (bit 8) in U; `mseccfg` has those two bits and no other.
Every access that completes consumes what it read; one that traps does
not, and neither does one an interrupt is taken on (the model never
executes it).

**The source is agreed, not random.** A lock-step comparison cannot
follow a physical source, so the platform's "entropy source" is a
function both sides compute: the `n`th access (from 0) reads
`seed_value(n)` — two BIST, then WAIT, ES16, ES16, WAIT, ES16, DEAD,
ES16, BIST over and over, the custom byte `(37 n) & 0xFF`, and in ES16
the sixteen bits `(0x9E37 n ^ n >> 2 ^ 0x5A5A) & 0xFFFF` (0 otherwise, as
the chapter requires). The RTL bench (`tests/rv64imac_bench`'s
`seed_value`) drives the core's `seed` port from the same definition and
advances it on each `seed_rd` pulse, so any access consumed that should
not have been, or not consumed that should, moves every later value and
shows in the next record that reads one. DEAD followed by more values is
not something a source does (DEAD is unrecoverable); it is here so that
every state is read many times, and the core does not interpret OPST.

The generator's `zkr` kind (`Gen.i_zkr`, `seed_access`) reads `seed` in
every legal form, one to four times back to back; in the read-only
forms; writes and reads back `mseccfg`; polls until ES16; puts an access
where an interrupt is taken on it (MSI raised with MIE clear, then MIE
set, which refetches, so the access is the next instruction to reach the
commit point); behind an always-taken branch; and right behind an
instruction that traps; and, in excursions into S and U with `mseccfg`
set at random, reads it legally and not. `full_zkr_1` (`mac`) and
`full_zkr_2` (`mc`), counted from their traces: 103 accesses completed in
M, 7 in S, 1 in U; 11 trapped in M (the read-only forms), 23 in S and 8
in U; every OPST read (16 BIST, 27 WAIT, 51 ES16, 13 DEAD); 18 interrupts
taken on an access. The RTL core agrees record for record
(`ip_rv64imac.rs`, eight planted faults caught: the README lists them).
*Reading worth a second opinion:* that an access an interrupt is taken
on is not an access at all (the chapter speaks of polling, and a
precise interrupt leaves no trace of the instruction); both sides were
written so.

The **debug module and debug mode** this model does not have: they are
driven over the DMI, which an RVFI-only trace cannot reach. The RTL core's
hart-side debug mode, `dcsr` / `dpc` and program-buffer execution are checked
by directed DMI programs on the bench (`ip_rv64imac_sv39.rs`,
`debug_hart_scenarios`) and the standalone DM by `ip_rv64imac_debug.rs`, not
here.

## What is not done

- No debug module or debug mode (DMI-driven; see "Triggers" above). No F or
  D, no Sv48.
- No comparison with Sail. Spike's is done (above), on Spike variants
  of the corpus, not the corpus programs themselves.
- The corpus covers the A/D policies unevenly: one `hw` program, the
  rest `svade`, because that is what the RTL core implements.
- `cycle` is never compared: the model does not count clocks.
- Nothing about a TLB is in the model. Outside the `tlb` kind (above),
  generated programs never rely on
  stale translations, so a core's TLB is tested only for not *keeping*
  what SFENCE.VMA should have removed.
