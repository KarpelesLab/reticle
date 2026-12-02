# vr4300 — the Nintendo 64's processor, integer core and CP0

The MIPS III integer instruction set in 64 bits, big-endian, with the
NEC VR4300's system coprocessor: three privilege modes in their 32-bit
and 64-bit address spaces, the 32-entry TLB, precise exceptions, the
timer and five interrupt pins, NMI. It is the first package of the
console [`docs/n64.md`](../../../docs/n64.md) plans.

**The floating-point unit is a parameter.** With `FPU = 1` the core has
CP1 (`rtl/vr4300_fpu.v`); without it, which is the default, every CP1
instruction raises Coprocessor Unusable whatever `Status.CU1` says —
how a machine with no FPU behaves, and not how an N64 behaves. [The last
section](#the-fpu) says what the unit is held to, what it costs, and
what nothing has checked.

It was written from the *VR4300 User's Manual* (NEC, U10504EJ7V0UM00,
7th edition), from the n64brew wiki's VR4300 page, and from what public
test ROMs record of real consoles. **No emulator's source and no other
core's source was read.** One emulator was *run*: QEMU, as a black box,
as a second opinion on what MIPS III says.

## What is here

```text
ip/cpu/vr4300/
  reticle.ip
  rtl/vr4300.v           the core: decode, datapath, CP0, the state machine
  rtl/vr4300_tlb.v       32 entries, compared at once, read at one address
  rtl/vr4300_muldiv.v    HI, LO and the eight multiplies and divides
  rtl/vr4300_fpu.v       CP1, when the parameter FPU is 1
tools/vr4300_model.py    the same machine as a program: the specification
testdata/ip/vr4300_corpus.txt   what the model says 46 programs do
testdata/ip/vr4300_cp1_corpus.txt   and 14 more on a processor with CP1
testdata/ip/vr4300_timing.v     the core behind four pins, to time it
tests/ip_vr4300.rs       the core held to the model, the model to hardware
```

## A multi-cycle machine, and what that costs

The part is a five-stage pipeline. This is not: one instruction is in
flight at a time, through at most five states.

**Why.** What N64 software can observe of the pipeline is small and is
all kept: a branch takes effect one instruction late, a link register
and a branch target are counted from that delay slot, and an exception
in the slot reports the branch. What it cannot observe — forwarding,
stalls, which stage an exception was caught in — is where a pipeline's
faults live, and a multi-cycle machine has none of it: an exception is
precise because nothing else is in progress. For a first core whose
purpose is to be *right*, held to a model instruction for instruction,
that is the trade worth making.

**What it costs is speed, and the cost is not small.** Clocks per
instruction against a memory that answers at once, counted by
`instructions_take_the_clocks_the_header_says`:

| Instruction | Clocks |
|---|---|
| arithmetic, logic, shifts, branches, jumps, traps, CP0 moves, TLBR/WI/WR, ERET | 2 |
| a load or store of a word or less | 3 |
| a load or store of a doubleword (two bus transfers) | 4 |
| TLBP | 3 |
| anything through the TLB | +1 for each of the fetch and the data access |
| MULT, MULTU | 8 |
| DMULT, DMULTU | 11 |
| DIV, DIVU | 35 |
| DDIV, DDIVU | 67 |

With three instructions in ten touching memory that is about **2.3
clocks an instruction, 0.43 instructions a clock**, before the bus adds
anything. (Over the test corpus it is 2.48 — but the corpus is a quarter
exception handlers and TLB traffic, so that is a number about the corpus.)

The part runs at 93.75 MHz and at best retires an instruction a cycle.
To keep up with that best case this core would need about 215 MHz, which
no Artix-7 gives. At the 71 MHz its routed estimate allows (the end of
this page) it delivers about 30 million instructions a second, against
the part's ceiling of 93.75 million. **How far the real console falls
short of its own best case is not known here** — its caches miss into
slow RDRAM, loads interlock, and MULT and DIV stall it for 5 and 37
cycles (manual, table 3-12) — so how much slower than a console this
core is has not been measured, and "a third to a half of its speed on
processor-bound code" is the honest guess.

What makes it faster, in order of what each buys:

1. **Fetch during execute.** Reading the next instruction while the
   current one executes makes the common case one clock. That is a
   two-stage pipeline, it needs the bus to accept a fetch every cycle,
   and it is the first thing to do when speed matters.
2. **An instruction cache in front of the SDRAM**, which the console
   needs anyway: the SDRAM answers in several cycles, not one.
3. **A real pipeline.** The right time is after the FPU, the caches and
   the test ROMs exist, so that it can be held to them.

`Count` is not tied to any of this. It advances on `count_tick`, which
the console pulses at 46.875 MHz — half the part's clock, as the manual
has it (6.3.3) — whatever `clk` is. Software that measures time with
Count therefore measures real time even on a slow core.

## The bus

One port, for instructions and data, since a multi-cycle core never
wants both at once.

| Signal | |
|---|---|
| `bus_addr[31:0]` | physical, always a multiple of four |
| `bus_req` | held, with everything else, until an edge sees `bus_ready`; that edge is the transfer |
| `bus_we`, `bus_be[3:0]`, `bus_wdata[31:0]` | a write; `bus_be[3]` enables bits 31:24, the byte at the lowest address |
| `bus_rdata[31:0]` | a read is always a whole word |
| `bus_fetch` | this transfer is an instruction fetch |
| `irq[4:0]` | `Cause.IP6..IP2`, level sensitive, synchronous |
| `nmi` | taken once per rising edge |
| `count_tick` | one pulse per increment of Count |
| `dbg_*` | the step completing on the next edge; for a testbench |

A doubleword is two transfers, upper word first. A partial doubleword
store (SDL, SDR) skips a transfer that would enable no byte. There is no
bus error: a memory that cannot answer does not raise `bus_ready` and
the core waits, as the console does on an access nothing decodes.

## What is implemented

**Every MIPS III integer instruction**: ADD ADDU SUB SUBU AND OR XOR NOR
SLT SLTU and their immediate forms, LUI, the fourteen shifts, DADD DADDU
DSUB DSUBU DADDI DADDIU, MULT MULTU DIV DIVU DMULT DMULTU DDIV DDIVU,
MFHI MTHI MFLO MTLO, J JAL JR JALR, the twelve branches and their eight
likely and four linking forms, the twelve traps, SYSCALL BREAK SYNC,
LB LBU LH LHU LW LWU LD, LWL LWR LDL LDR, SB SH SW SD, SWL SWR SDL SDR,
LL LLD SC SCD, CACHE (privileged, otherwise nothing: there is no cache),
MFC0 DMFC0 MTC0 DMTC0, TLBR TLBWI TLBWR TLBP, ERET.

**CP0**, each register as wide as what it can hold:

| No. | Register | Writable bits | From |
|---|---|---|---|
| 0 | Index | `0x8000003F` | measured |
| 1 | Random | none; counts down to Wired, then 31 | measured |
| 2, 3 | EntryLo0, EntryLo1 | `0x3FFFFFFF`; a TLB entry keeps `0x03FFFFFE` and G as the AND of the two | measured |
| 4 | Context | bits 63:23; BadVPN2 by exceptions | measured |
| 5 | PageMask | `0x01FFE000`; an entry keeps one bit per pair, the upper | measured |
| 6 | Wired | `0x3F`; a write sets Random to 31 one instruction later | measured |
| 8 | BadVAddr | none | measured |
| 9 | Count | all 32 | manual |
| 10 | EntryHi | `0xC00000FFFFFFE0FF` | measured |
| 11 | Compare | all 32; a write clears IP7 | manual |
| 12 | Status | all but bit 19 | bit 19 measured; see below |
| 13 | Cause | IP1:0 | manual |
| 14, 30 | EPC, ErrorEPC | all 64 | measured |
| 15 | PRId | none; reads `0x00000B22` | measured |
| 16 | Config | `0x0F00800F`; reads `0x7006E463` at reset | measured |
| 17 | LLAddr | all 32; DMFC0 does not sign-extend it | measured |
| 18, 19 | WatchLo, WatchHi | `0xFFFFFFFB`, `0xF`; registers only | manual |
| 20 | XContext | bits 63:33; R and BadVPN2 by exceptions | measured |
| 26, 27 | PErr, CacheErr | `0xFF`, none | measured |
| 28, 29 | TagLo, TagHi | `0x0FFFFFC0`, none | manual |
| 7, 21–25, 31 | unused | read back the last value written to *any* CP0 register | measured |

**Exceptions**: interrupt, TLB modification, TLB miss and invalid for
loads, fetches and stores, address error, syscall, breakpoint, reserved
instruction, coprocessor unusable, overflow, trap; the refill, XTLB
refill and general vectors, normal and bootstrap; `Cause.BD` and the
branch's address in EPC for a fault in a delay slot; EPC and BD left
alone when EXL is already set; BadVAddr, Context, XContext and EntryHi
on every address fault. NMI through the reset vector with ErrorEPC, and
ERET by ERL or EXL.

**Address spaces**: kernel, supervisor and user, each in 32-bit and
64-bit addressing, as the manual's figures 5-4 to 5-7 draw them, with
kuseg unmapped while ERL is set. 64-bit instructions are reserved in
supervisor and user mode without that mode's X bit.

## What is not done

- **The FPU's speed**: it is there (`FPU = 1`) and it is slow.
- **Caches**, and so anything that depends on a stale one. CACHE is a
  privileged no-op.
- **Anything the pipeline shows**: the CP0 hazards (a read one
  instruction after a write returns the old value on the part, the new
  one here — one of them is measured, see Random below), the load
  interlock, cycle counts. `Count` and `Random` therefore see
  *instructions* where the part's see pipeline cycles; with
  `COUNT_ON_STEP=0` Count is driven from outside instead.
- **Bus errors, watch exceptions, reverse-endian mode, the soft-reset
  pin, TLB shutdown** (`Status.TS` is never set; two entries matching is
  resolved to the lower).
- **CP2's loads and stores** (LWC2, LDC2, SWC2, SDC2) raise Reserved
  Instruction. On the part they do *something* — n64-systemtest probes it
  and calls its own findings unclear — and that is not built.

## Where each behaviour came from

A model and an RTL written by one reader share that reader's mistakes,
so what matters is how much of the model rests on something else. Three
kinds of fact, and the model's comments say which is which line by line.

**Measured on consoles by somebody else.** n64-systemtest (MIT) is a
test ROM whose source states, test by test, the value hardware returns.
Its source was read as data — what the ROM expects — and the model is
compared with it:

- `vr4300_model.py selftest`, **762 values**, transcribed by hand:
  DIV/DIVU/DDIV/DDIVU by zero and on overflow; SRA, SRL and SLL on
  operands that are not sign-extended words; LWL, LWR, LDL, LDR at every
  offset; every CP0 write mask in the table above; Random against Wired
  at all 64 values of Wired; exception vectors, Cause, Status, EPC,
  BadVAddr, Context, XContext and EntryHi for overflow, address errors
  and TLB misses, in and out of delay slots; 34 addresses of the 64-bit
  kernel map and 39 of the segment tables of the three modes; the 28
  instructions that are or are not reserved in each mode and width;
  PageMask and the entry registers through TLBWI and TLBR; JAL in the
  delay slot of J; LL, SC and LLAddr; CP2's single latch.
- `vr4300_model.py systemtest <checkout>`, **371 tests**: the whole of
  the ROM's `arithmetic/nemu_port.rs`, read out of the checkout
  mechanically and run. Not committed; `RETICLE_N64_SYSTEMTEST` names it.

Three things in that list contradict the manual, and the part wins:

- **SRA and SRAV shift all 64 bits** and sign-extend the low word of the
  result, so `SRA` of `0x0123456789ABCDEF` by 16 is `0x00000000456789AB`
  and not `0xFFFFFFFFFFFF89AB` (n64brew, and the ROM's shift tests).
- **LWR only sign-extends when it loads bit 31**; at the other three
  offsets the register's upper word is left as it was.
- **A link is the delay slot's address plus four**, which is not the
  instruction's address plus eight when the linking jump is itself in a
  taken branch's delay slot: the ROM measures 44 where pc + 8 gives 20.

**The manual, and corroborated nowhere else.** Status's reset value and
its fields; that Cause's only writable bits are IP1:0; Compare clearing
IP7; Count against Compare; the masks of WatchLo, WatchHi and TagLo;
NMI's effect on Status and ErrorEPC; interrupt priority and masking; the
TLB Modification exception; `kuseg` under ERL; the BEV vectors; which X
bit selects the XTLB vector when they differ (the manual says the
current mode's; the ROM only tries all three together).

**QEMU's R4000, run as a black box.** `vr4300_model.py qemu` runs random
programs on the model and on `qemu-system-mips64 -cpu R4000` and compares
every register, HI, LO and the data page. 200 programs agreed. The
programs keep to what MIPS III defines, so this checks the encodings,
the arithmetic, branches and likely branches, delay slots, loads and
stores, traps, overflow and address errors against an implementation
nobody here wrote — and says nothing about anything the VR4300 does
differently from an R4000. Broken on purpose (a remainder off by one;
signed comparisons made unsigned) the comparison failed both times.

**Chosen, because nothing said.** These are the claims that rest on the
model alone:

| Behaviour | What this does |
|---|---|
| ADD, ADDI, SUB on operands that are not sign-extended words | adds the low words; overflow is theirs |
| MULTU, DIVU on such operands | zero-extends the low words |
| MULT, DIV on such operands | MULT is 64 by 35 bits, DIV 32 by 35, as n64brew describes; n64brew also says DIV's quotient is wrong in an uncharacterised way when bits 63 and 31 of the divisor differ, and that case is simply the formula here |
| Status bits 21 (TS) and 23 | writable. The manual calls TS read-only and 23 zero; the ROM's masking test only finds bit 19 fixed. Unresolved |
| Random | compared with Wired as the instruction found it; moves once an instruction |
| Random read *immediately* after a write to Wired | the old sequence, as measured — but that is the part's CP0 hazard, reproduced here for this one register by delaying the write's effect, not by modelling the hazard |
| a PageMask with a gap in it | widens the match; the page is as large as the run of pairs set from the bottom |
| two TLB entries matching | the lower index |
| an interrupt and a fault on the same fetch | the interrupt |
| DMFC0, DMTC0 outside kernel mode without the X bit | Reserved Instruction, like the other 64-bit instructions |
| the latch behind the unused CP0 numbers, on DMTC0 | all 64 bits |
| SC, SCD | do not clear the link bit; only ERET does |
| a jump or branch in a delay slot | follows from the two program counters; measured for J, JAL, JR and JALR only |
| a COP0 instruction with bit 25 set whose function is none of TLBR, TLBWI, TLBWR, TLBP, ERET | nothing at all, and no exception. **Inferred from a ROM's behaviour, not measured.** The old reading, Reserved Instruction, stood until 2026-12-02 and is believed wrong for this reason: n64-systemtest executes functions `0x20`, `0x25` and `0x2C` — an emulator's debug channel, `emux.rs` — before it has installed an exception handler and from inside the handler itself, and it is a ROM that runs on consoles. No test of the ROM *measures* it, so it is here and not in the measured list; found when the ROM first ran on the executor (`tests/n64_executor.rs`) and died on its first line of text. COP0 with bit 25 clear and `rs` not a move is still Reserved Instruction, on nothing but the old guess |

## What the tests would and would not catch

`tests/ip_vr4300.rs`, on the compiled simulator.

| Test | Catches | Does not catch |
|---|---|---|
| `the_core_runs_the_corpus_as_the_model_does` | any difference between the RTL and the model in what a step did: which address, which register, what value, exception or not — over 46 programs and 21 518 steps, then the registers, HI, LO, the program counter and every word written | anything both got wrong; anything no program does. The random programs do not reach user mode or the TLB; the directed ones do |
| `…_on_a_bus_that_makes_it_wait` | a dependence on the bus answering at once | a memory that answers *wrongly* |
| `a_broken_core_does_not_pass` | a harness that cannot fail: five faults, each the manual's reading of something the part does differently or an off-by-one, each caught by the case that exists for it | faults outside those five behaviours |
| `instructions_take_the_clocks_the_header_says` | the table above drifting from the RTL | |
| `count_follows_count_tick_when_it_is_not_counting_steps` | Count not being the number of ticks, or IP7 rising on the wrong one, in the build a console uses — every other test sets `COUNT_ON_STEP` | a tick lost during a multiply or a TLB search, which its program never does |
| `the_committed_corpus_is_what_the_model_writes` | a model fix that leaves old vectors behind | |
| `the_model_returns_what_consoles_returned` | the model drifting from the 762 measured values | a wrong transcription of one that happens to match the model |
| `the_model_runs_n64_systemtests_arithmetic` | (opt-in) the same, 371 tests, not transcribed by hand | |
| `the_model_agrees_with_qemus_r4000` | (opt-in) a misreading of MIPS III itself | anything VR4300-specific |
| `an_extended_corpus_runs_too` | (opt-in) whatever a larger corpus reaches: 678 programs and 194 812 steps agreed | |

The corpus is small on purpose (178 KB). `vr4300_model.py gen --random N
--tlb M --seed S --out FILE` writes any size, `--trace` adds every step so
that a failure names the first one that differs, and
`RETICLE_VR4300_VECTORS=FILE` runs it.

**Not verified at all:** anything on a part; the core inside a system
(its only memory so far is a test's array); a real program *on the RTL* —
every instruction the core has run was assembled by the model's own
assembler, whose encodings QEMU accepts.

**The model has since run a real program, and the RTL has not.** The
model's transcription to Rust (`tests/n64/`, held to the model by this
corpus) runs n64-systemtest's own ROM, compiled by rustc and booted by
libdragon's boot code, to its last line: of its 3 721 tests the 18 that
fail are all tests of something that executor does not have — an RDP,
reverse endian, MI's repeat mode — and every test of the integer core, the
exceptions, the TLB, CP0, the privilege modes and CP1 passes. That is the model held to
consoles by a ROM rather than by the 762 values transcribed from its
source, and it found one thing the transcription could not: the COP0
row in the table above. `docs/n64.md` section 10 has the account.

## Resources and timing

`reticle fpga ip/cpu/vr4300/rtl/*.v --top vr4300 --param FPU=<0|1>
--device xc7a100t-fgg484 --speed-grade 2 --report`, measured on
2026-12-02:

| | without the FPU | with it | the FPU | of the XC7A100T |
|---|---|---|---|---|
| LUT6 | 8 960, 12 levels deep at most | 13 255, 12 deep | **4 295** | 63 400 (14%, 21%) |
| flip-flops | 2 760 | 3 215 | 455 | 126 800 |
| RAM32M (distributed RAM) | 38: 22 for the 32 x 64 register file, 16 for the TLB's entries | 60 | 22, its 32 x 64 registers | |
| DSP48E1 | 3 | 5 | 2 | 240 |
| CARRY4 | 247 | 473 | 226 | |
| block RAM | none | none | | 135 RAMB36 |

(An earlier measurement of the core alone gave 8 955 lookup tables and
listed 490 MUXF7 and 38 MUXF8; the five more are the fetch that a
floating-point exception makes, which is in the core whether or not the
unit is, and today's flow reports no wide multiplexers for either
build.)

**The FPU is 4 300 lookup tables, where `docs/n64.md` guessed 6 000 to
10 000.** It is under the guess because it is slow, not because it is
clever: one shifter serves alignment and the conversions, the divider
and the square root make a bit a cycle on one subtractor each, and the
multiplier takes eight bits of the 53 a cycle, which is why it needs two
DSP blocks and not the nine a 53 x 53 product would. The first version
of it measured 8 250: the 32 registers had two write ports and became
2 048 flip-flops behind multiplexers, which one write port cured, and
the product was written at its full width.

Half the flip-flops are the TLB's match fields — 32 entries of 44 bits,
all compared at once — and the three DSP blocks are the multiplier's
24 x 8, 24 x 8 and 16 x 8 partial products. **Nothing here has been
reduced.** The divider negates four 64-bit values on separate adders,
there are two 64-bit barrel shifters where one would do, and the
register file is read through two ports where a clocked read would let
it be block RAM. A core that had to be small could be made noticeably
smaller; this one was written to be checked.

**Timing: 13.6 ns between registers without the FPU and 14.2 ns with
it — 73 and 71 MHz.** That is the flow's own timing model
(`--timing-driven`, fitted to Vivado's timer at grade 2) for the core
behind a four-pin harness, `testdata/ip/vr4300_timing.v` — its inputs
out of a shift register, its registered outputs XORed to one pin, on
pins R4, T1, U2 and U3 of bank 34:

```sh
reticle fpga testdata/ip/vr4300_timing.v ip/cpu/vr4300/rtl/*.v \
    --top vr4300_timing --param FPU=1 \
    --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/vr4300_timing.rcf \
    --timing-driven --place-effort 1 --region 60,78,147,162 \
    --bitstream harness.bit --timing-endpoints endpoints.txt
```

Measured on 2026-12-02, each build alone, on a machine at a load
average near 40:

| | region | routed estimate | endpoints later than 10 ns | the build took |
|---|---|---|---|---|
| without the FPU | the default, a box around the pins | 14.86 ns | | 12 min |
| without the FPU | `60,78,147,162` | **13.64 ns** | 3 226 | 13 min |
| with the FPU | the default | does not place: 12 560 table sites wanted, 11 200 loaded | | |
| with the FPU | `60,78,147,162` | **14.15 ns** | 4 182 | 16 min |

**The FPU does not set the limit.** The latest paths with it, by the
register they end at:

| Ends at | ns | What the path is |
|---|---|---|
| `xl_v`, `xl_pfn`, `xl_d` | 14.15 | the TLB search: 27 masked bits compared in 32 entries, a priority encode, a read of the matching entry out of distributed RAM, the frame select |
| `ehi_vpn2`, `ehi_r`, `ehi_asid`, `pagemask` | 13.63 | TLBR, through the same RAM read |
| `u_md.hi_r` | 13.25 | the multiplier's partial sum or the divider's subtract, with its operand selection |
| `st_lo`, `entrylo0` | 12.7 | CP0 writes out of EXEC |
| `u_fpu.mag`, `u_fpu.k_res`, the floating-point registers' write data | **12.1** | the unit's own worst: the shifter and the adder into the magnitude register, and rounding into the result |

Without it the same search is 13.45 ns and the register file's write
enable — EXEC's operands, the adder, overflow and trap — is the latest at
13.64. The core's paths are half a nanosecond later with the unit beside
them, which is a fuller region and another placement and not a path
through the unit.

What qualifies these figures:

- **The loaded region moves the estimate by more than the FPU does.**
  `reticle fpga` loads the fabric around the constrained pins, 11 200
  table sites here, and places inside that; the core alone is 14.86 ns
  there and 13.64 in a box with half as much again. An earlier version
  of this page gave 14.56 ns for the default box and 74 minutes for the
  build, at a load average over 150. All of these are one core.
- **It is at `--place-effort 1`**, a tenth of the default. A
  full-effort placement is normally better, and most of the worst path
  is routing. It has not been run.
- **The search is the worst path, and it already has a state to
  itself.** Registering the 32 match bits and encoding them in a second
  cycle would take it off the top of the list, at one more clock for
  every access through the TLB. Not done.
- **Nothing has been run on a part.** The bitstreams these builds wrote
  were never loaded anywhere. Their own check passed, for each: with the
  FPU 848 814 configuration bits set, without it 615 722, all of them
  decoded back through the database with none unexplained, and the
  interconnect arcs they select are exactly the ones the router chose.

So: about 71 MHz as built with the FPU, and not 93.75.

## The FPU

CP1 is 32 registers of 64 bits with `Status.FR` choosing whether the odd
ones exist on their own, FCR0 and FCR31 with its rounding mode, cause,
enable and flag fields, add, subtract, multiply, divide, square root,
absolute value, negate, the conversions between single, double, word and
long with their four explicit roundings, the sixteen compares, and the
branches on the condition bit.

The arithmetic is IEEE 754 and a careful implementation gets it right.
**What makes it the VR4300's is what it refuses to do**, and
n64-systemtest's `cop1/mod.rs` states it from hardware in its opening
comment: an underflow is only *performed* when FCSR's flush bit is set
and neither the underflow nor the inexact exception is enabled, and is
otherwise the **unimplemented operation** exception; a signalling NaN
operand is unimplemented too; a quiet NaN is accepted but raises
Invalid; every operation except MOV clears the cause bits first; and
when a floating-point exception fires, `Cause.CE` is whatever the *next*
instruction's coprocessor number is — which is the pipeline showing, and
which a multi-cycle core has to imitate deliberately because it will not
happen by itself.

**The model has it; the RTL does not.** `tools/vr4300_model.py` with
`Cpu(fpu=True)` is CP1 in exact integer arithmetic — no host floating
point — with the conditions above, the register pairing `Status.FR`
selects, the compares, the conversions and the branches. How it got
there is not the order this section asked for, and that should be said:

1. It was written in Rust first, in the executor of `docs/n64.md`
   section 10 (`tests/n64/fpu.rs`), because n64-systemtest cannot print
   a line without an FPU and only the executor is fast enough to run it.
   Every CP1 test in that ROM's default build passes there — the
   arithmetic, the four roundings, the unimplemented-operation
   conditions, the NaNs, the compares, `Status.FR` — which is the
   holding to consoles.
2. It was then transcribed into the Python model, and the two are held
   together by `testdata/ip/vr4300_cp1_corpus.txt` (five directed
   programs and 768 random operations, each with its own operands,
   rounding mode, enables and flags) and by 4 608 more operations the
   model writes whenever the test runs
   (`tests/n64_executor.rs`). A quarter of the random operations are
   built to land exactly halfway between two results, where the
   rounding modes part and random operands never do: breaking
   round-to-even in the executor fails 7 of the 14 committed cases and
   43 of the 54 generated ones. (Before those were added it was 2 and
   16.)

**What that does and does not establish.** A slip in transcription is
caught. A misreading is not, where the ROM does not test it: the model
and the executor share a reader. The Python model itself has never run
the ROM — it would take hours — so "the model agrees with consoles on
CP1" is true through the executor and not directly. Three things in it
were written from memory of the manual rather than from the ROM's
comments, so
each was removed from the executor to see whether the ROM notices: that
a long outside 55 bits is not converted to floating point (17 of its
tests then fail — measured), the 2^53 limit on conversion *to* a long
(7 fail — measured), and tininess being judged before rounding. The
last is **half measured, and an earlier version of this page said
"measured" too soon**. What the ROM shows (2 of its `DIV.S` cases fail
otherwise) is that a result which rounds *up to* the smallest normal
number is still an underflow. IEEE's own "after rounding" — round as if
the exponent were unbounded — differs from "before rounding" only for a
result within a quarter of a unit below that number; that was tried as
well and all of the ROM still passes. Between those two the model picks
"before", and the corpus's `cp1_tiny` case pins the choice so that the
three implementations cannot drift apart on it. The ROM's
`cop1_stress_test` build has not been run.

**The RTL** is `rtl/vr4300_fpu.v`, behind the parameter `FPU`, and is
held to the model as the integer core is. A CP1 operation writes no
general register, so the corpus follows each one with moves of FCSR and
of the result into general registers, which is where the `dbg_*` ports
see them; the 32 floating-point registers and FCSR are read out of the
simulation at the end as well.

| Test | Catches | Does not catch |
|---|---|---|
| `the_fpu_runs_the_cp1_corpus_as_the_model_does` | any difference from the model over the 14 committed CP1 programs: 14 637 steps | what the model and the RTL share; operands the corpus does not have |
| `…_on_a_bus_that_makes_it_wait` | the fetch a floating-point exception makes — see below — depending on the bus's timing | |
| `the_fpu_runs_the_cp1_vectors_the_model_generates_now` | the same over 2 400 more random operations from another seed, step by step (needs `python3`) | |
| `the_core_with_an_fpu_runs_the_integer_programs_too` | the unit disturbing the integer core, and random words that happen to be CP1 instructions with garbage in every field | |
| `a_broken_fpu_does_not_pass` | a corpus that cannot fail: eight faults in the unit — a tie rounded up, tininess after rounding, quiet NaNs in quiet compares, Cause.CE fixed at 1, `Status.FR` ignored, a lost sticky bit, a denormal operand accepted, MOV clearing the causes — each caught | faults outside those eight |
| `fpu_instructions_take_the_clocks_the_header_says` | the table below drifting from the RTL | |

The second of those faults was *not* caught when the test was first
written, which is how `cp1_tiny` came to be in the corpus and how the
claim about tininess above came to be corrected.

**Cause.CE costs a fetch.** On the part, when a floating-point exception
fires, `Cause.CE` is the coprocessor number of the *next* instruction.
The model reads that word; so does the RTL, in FETCH, before it takes
the exception, and a word that cannot be read (an address error, a TLB
miss) counts as none and raises nothing of its own.

**Clocks**, against a memory that answers at once, in either precision:

| Instruction | Clocks |
|---|---|
| MFC1, DMFC1, CFC1, BC1F, BC1T and their likely forms | 2 |
| MTC1, DMTC1, CTC1, MOV, ABS, NEG, the compares | 3 |
| LWC1, SWC1; LDC1, SDC1 | 3; 4 |
| a conversion between single and double | 4 |
| a conversion to or from a word or a long | 5 |
| ADD, SUB | 7 |
| MUL | 12 |
| DIV, SQRT | 61, 60 |

The part's own figures are not imitated, and DIV and SQRT make a bit a
cycle because that was the simple thing: nothing here was made fast.

**Not verified:** anything on a part; the FPU inside a console; a real
program on the RTL — n64-systemtest's CP1 tests pass on the executor,
which is a different implementation of the same reading, and have never
run on this RTL, which simulation is too slow for (`docs/n64.md` section
8.1). So the chain is: consoles to the ROM by its authors, the ROM to
the executor by running it, the executor to the model and the model to
the RTL by vectors. A fault the vectors do not reach is in none of
those links.

Those conditions are the whole difficulty and they are measured, not
specified: that ROM has 5 800 lines of CP1 tests saying what hardware
does, and a model of the FPU must agree with them before any RTL is
written. An FPU that is merely IEEE-correct would pass a casual test
and fail there; it should not be merged as done.
