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

**So are the caches.** With `CACHE = 1` it has the part's 16 KiB
instruction cache and 8 KiB data cache and the CACHE instruction's
operations; without, every access goes to the bus. [The caches](#the-caches)
has what they are held to and what the bus gains for them.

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
  rtl/vr4300_seg.v       which segment an address is in, in which mode
  rtl/vr4300_tlb.v       32 entries, compared at once, read at one address
  rtl/vr4300_muldiv.v    HI, LO and the eight multiplies and divides
  rtl/vr4300_fpu.v       CP1, when the parameter FPU is 1
tools/vr4300_model.py    the same machine as a program: the specification
testdata/ip/vr4300_corpus.txt   what the model says 47 programs do
testdata/ip/vr4300_cp1_corpus.txt   and 14 more on a processor with CP1
testdata/ip/vr4300_cache_corpus.txt and 21 on one with its caches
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

**What it costs is speed, and the cost is not small.** Clocks an
instruction, on its own, against a memory that answers at once, counted by
`instructions_take_the_clocks_the_header_says` (the cost of one
instruction in isolation, which is what `PREFETCH = 0` always pays and
what the default core pays for the first of a run and after a redirect —
[the next section](#fetch-during-execute-prefetch) overlaps the rest):

| Instruction | Clocks |
|---|---|
| arithmetic, logic, shifts, branches, jumps, traps, CP0 moves, TLBR/WI/WR, ERET | 2 |
| a load or store of a word or less | 3 |
| a load or store of a doubleword (two bus transfers) | 4 |
| TLBP | 3 |
| anything through the TLB | +1 for each of the fetch and the data access |
| the instruction after an exception is taken, an ERET, a likely branch that nullifies its slot, or a write to Status or Config | +1: its segment is judged again ([The console's clock](#the-consoles-clock-16-ns)) |
| MULT, MULTU | 8 |
| DMULT, DMULTU | 11 |
| DIV, DIVU | 35 |
| DDIV, DDIVU | 67 |

With three instructions in ten touching memory that is about **2.3
clocks an instruction, 0.43 instructions a clock**, before the bus adds
anything. (Over the test corpus it is 2.61 — but the corpus is a quarter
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

1. **An instruction cache in front of the SDRAM**, which the console
   needs anyway: the SDRAM answers in several cycles, not one.
2. **A real pipeline.** Its front end now exists as `PREFETCH = 2`: a
   fetch/decode register fed two instructions ahead by a branch predictor,
   which takes the cache block RAM off EXEC's critical path (it closes the
   console's 16 ns on every seed) while a correct prediction keeps one clock
   an instruction. See [The console's clock](#the-consoles-clock-16-ns).

The first of the three that was listed here — **fetch during execute** —
is now done, on the bus core and the cached one alike, below.

## Fetch during execute (`PREFETCH`)

`PREFETCH`, on by default, overlaps a simple EXEC-class instruction's
fetch with the execute of the one before it, so the common case is one
clock an instruction instead of two — a two-stage pipeline in effect. A
delay slot and a branch target are `npc` in their turn, so a taken branch
overlaps too; a load, a store, a multiply, a divide, TLBP and the CP1
instructions do not begin an overlap (their EXEC is not their last state),
and the instruction after one of them pays a FETCH. How the next word is
obtained differs with the caches:

- **Without the caches (the bus core)** the word at `npc` is read onto the
  bus while this instruction runs; when it retires the core enters EXEC on
  that word directly. The bus must accept a fetch every cycle: against a
  memory that makes it wait the word does not arrive by the retiring edge
  and the core goes to FETCH as before, so the win is the fast-memory one.
- **With the caches (the cached core, what the console builds)** the
  instruction cache already reads `npc`'s line during EXEC, but its data
  and tag land the clock edge *after* the address. So rather than latch
  them in a FETCH clock the core enters an overlapped EXEC (`S_EXEC_FWD`)
  and decodes straight from the cache output the next cycle, skipping the
  FETCH a hit would have cost. The lookup is speculative — the tag is not
  out until that cycle — so a miss discards the cycle and fetches for real,
  altering nothing. The overlap is taken only in a cached, direct (so no
  TLB) segment; an uncached fetch (kseg1, the boot ROM) takes an ordinary
  FETCH.

Measured against a bus that answers at once by
`prefetch_overlaps_the_fetch_of_the_next_instruction` (the bus core) and
`the_cached_overlap_folds_the_fetch_on_the_console_config` (the cached
core, a warm loop in kseg0):

| | clocks an instruction |
|---|---|
| 64 back-to-back ALU ops, bus core, `PREFETCH = 0` | 2.000 |
| the same, `PREFETCH = 1` | **1.016** (one each but the first) |
| a warm straight-line loop, cached core, `PREFETCH = 0` | 2.000 |
| the same, `PREFETCH = 1` | **1.000** |
| the same with a taken branch a round, `PREFETCH = 1` | **1.000** |
| the same with a taken branch a round, `PREFETCH = 2` (predicted) | **1.000** |

So on processor-bound code either core is about twice as fast, and the
win now lands on the console's own configuration.

**What is kept.** The hazards the FETCH clock stood between are all still
handled, which is why the corpus — on a prompt bus and on one that makes
it wait, with its interrupt, NMI, branch and exception cases — agrees with
the model step for step whether prefetch is on or off:

- **An interrupt or an NMI** is checked on entry to EXEC exactly as FETCH
  checked it, so it is taken at the same instruction boundary and preempts
  the instruction (which then neither commits nor starts the multiplier or
  the FPU). This is sound because nothing an interrupt depends on changes
  between a fetch and the execute that follows it: `irq` is held across an
  instruction and Count and Status move only on a step.
- **The overlap is taken** only when the next fetch really is `npc` with
  the mode and segment unchanged — not after an ERET, a nullified likely
  branch, a write to Status or Config, or an exception — which is the same
  `fs_good` the fetch pre-judges a state early. The cached core adds that
  the segment be cached (an uncached fetch is never in the cache) and that
  the line be a hit: the hit is not known until the overlapped cycle, so a
  miss (`cf_squash`) discards it, clears `fs_good` and refetches, the one-
  clock recovery a misprediction takes.
- **Load-use, CP0 read-after-write** and the rest need nothing new: only
  the *fetch* is overlapped, not the execute, so an instruction still
  reads its registers and CP0 in its own EXEC, after the one before it
  wrote them. The cached overlap begins only after an EXEC-class retire,
  never after a load's or store's, so the instruction after a load — the
  load-use case — always takes a FETCH and the register is written before
  it runs.

**What it costs in timing, and the honest part.** The overlap is not free:
checking the interrupt in EXEC and suppressing the preempted instruction's
commit add fan-in to EXEC's commit cone — the write enables of Status and
the CP0 registers — which is the core's critical path (and already the
console core's, [below](#the-consoles-clock-16-ns)). Routed by the harness
and command of [Resources and timing](#resources-and-timing), `FPU = 0`,
`CACHE = 0`, three placement seeds each:

| | routed estimate | Fmax | ends at |
|---|---|---|---|
| `PREFETCH = 0` | 11.18, 11.43, 11.64 ns | **89 MHz** best | `st_lo` (CP0 out of EXEC) |
| `PREFETCH = 1` | 12.36, 12.57, 13.36 ns | **81 MHz** best | `st_lo` (the same) |

So about a nanosecond, 9%, on the same path — against a 2× drop in clocks
an instruction. Net, on processor-bound code, the bus core does about
**1.8× the work a second** it did (0.91 of the clock, 1.97 of the
instructions). The cone was already the limit and the prefetch did not
move it, only widened it; it adds about 94 lookup tables and **no**
flip-flop, carry chain, DSP or block RAM, and its bitstream decodes whole
(613 936 bits set, none unexplained, the arcs exactly the router's). The
`st_lo` end is the one the console core already lives on at 12–13 ns, so
the overlapped bus core sits inside the same envelope — it is not slower
than the machine the console already fits in its 16 ns clock.

**The cached overlap costs more, and this is the honest part.** Decoding
straight from the cache output means the instruction-cache block RAM's
read is now in series with the whole execute — the decode, the 64-bit
adder and the `st_lo`/CP0 commit cone that was already the limit — where
before a FETCH clock latched the word into `ir` first. The block RAM's
~2.2 ns clock-to-out and the longer route it starts add up. Routed by the
harness and command of [the console clock](#the-consoles-clock-16-ns),
`FPU = 1`, `CACHE = 1`, place-effort 1, three placement seeds:

| | routed estimate | ends at |
|---|---|---|
| `PREFETCH = 0` (cached, no overlap) | 11.89 ns (one seed; 12.17, 12.95, 12.31 before) | `ir` → EXEC's commit |
| `PREFETCH = 1` (cached overlap) | 15.36, 15.80, **16.71** ns | the I-cache block RAM → the adder → `st_lo` |

So about **3.5–4.8 ns, a third**, on the console's critical path — far
more than the bus core's nanosecond, because the path now starts at a
block RAM, not a flip-flop. The win is real (half the clocks, proved
above and in lockstep below) and the bitstreams decode whole (0 bits
unexplained, the arcs exactly the router's, at 915k–921k bits set); it
adds **no** flip-flop (the overlapped EXEC reuses a spare `state`
encoding, so the save-state is unchanged, still `SS_W = 1512`), carry
chain, DSP or block RAM, and about the same lookup tables.

But three seeds come out 15.36, 15.80 and 16.71 ns, and **one of them
is over the console's 16 ns clock.** So on processor-bound code the
overlap is close to twice the work a second at the console's fixed clock
*when the build closes* — but it spends the cached core's timing headroom
(which [the console clock](#the-consoles-clock-16-ns) notes was never
confirmed to begin with) and tightens an already-uncertain margin to the
point a placement can miss it. It is the module's default (`PREFETCH = 1`),
because the win must land somewhere the lockstep validates it; but the
console no longer builds it — it builds `PREFETCH = 2`, which closes 16 ns on
every seed (below). **`PREFETCH = 0` is the escape hatch** — the earlier
multi-cycle cached core, bit for bit, at 12–13 ns — for a build that will not
close 16 ns with the overlap. `PREFETCH = 2` is the third
point: a fetch/decode register that takes the block RAM off this path
*and* a branch predictor that feeds it two instructions ahead, so it
closes 16 ns on every seed at CPI 1.000 — the real pipeline front end of
item 2. Its design and numbers are under
[The console's clock](#the-consoles-clock-16-ns); it is **what the console
builds**, its front-end state carried in the save-state so the restore stays
clock-exact (the module default stays `PREFETCH = 1`).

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
| `bus_len[2:0]` | how many more words of the same cache line follow this one, at the addresses after it; always 0 without the caches ([The caches](#the-caches)) |
| `bus_size[1:0]` | the access: 0 a byte, 1 a halfword, 2 a word, 3 a doubleword — whose second transfer is the one at an address with bit 2 set. A fetch, LWL/LWR/SWL/SWR and a word of a cache line are words |
| `bus_lo[1:0]` | the low two bits of a byte's or a halfword's address, which `bus_addr` does not carry; 0 otherwise |
| `irq[4:0]` | `Cause.IP6..IP2`, level sensitive, synchronous |
| `nmi` | taken once per rising edge |
| `count_tick` | one pulse per increment of Count |
| `dbg_*` | the step completing on the next edge; for a testbench |

A doubleword is two transfers, upper word first. A partial doubleword
store (SDL, SDR) skips a transfer that would enable no byte. There is no
bus error: a memory that cannot answer does not raise `bus_ready` and
the core waits, as the console does on an access nothing decodes.

**`bus_size` and `bus_lo` are for the console's RCP**, which a memory
is not. It reads cartridge space from the address as given, so that a
halfword load at an address ending in 2 gets the halfword two bytes on,
and its SP memory takes only the first half of a doubleword store.
Both are measured — n64-systemtest's `cart: Read16`, `cart: Read8` and
`spmem: SD` — and both needed the bus to say what it did not. **What is
checked here is that the core says it** (`the_bus_says_what_an_access_is`)
and that the executor's devices, told the same two things, pass those
three tests. The devices in RTL are other packages' and do not look
yet.

**A byte or a halfword store drives the register shifted into place**:
`SB` at an address ending in 1 puts the register's low 32 bits shifted
left 16 on the bus, zeros below, and enables one lane. A memory takes
that lane and cannot tell what is on the others; SP memory, PIF RAM,
the cartridge bus and MI's repeat mode take the whole word, and this is
the word the part drives (n64-systemtest's `spmem: SB` and `SH`, which
expect `5678_0000` of `1234_5678`). **Until 2026-12-03 this core drove
the byte in all four lanes**, and nothing held here could see it: the
model's memory, the test's memory and every corpus apply the enables.
It was found by running the ROM on this RTL in step with the executor,
which `tests/n64_rtl_lockstep.rs` does and a later paragraph of this
page describes;
`a_small_store_drives_the_register_shifted_into_place` holds it now.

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
- **The caches' own timing.** They are there (`CACHE = 1`); how long
  a miss takes is this core's and not the part's.
- **Anything the pipeline shows**: the CP0 hazards (a read one
  instruction after a write returns the old value on the part, the new
  one here — one of them is measured, see Random below), the load
  interlock, cycle counts. `Count` and `Random` therefore see
  *instructions* where the part's see pipeline cycles; with
  `COUNT_ON_STEP=0` Count is driven from outside instead.
- **Bus errors, watch exceptions, the soft-reset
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
| `the_core_runs_the_corpus_as_the_model_does` | any difference between the RTL and the model in what a step did: which address, which register, what value, exception or not — over 47 programs and 22 976 steps, then the registers, HI, LO, the program counter and every word written | anything both got wrong; anything no program does. The random programs do not reach user mode or the TLB; the directed ones do |
| `…_on_a_bus_that_makes_it_wait` | a dependence on the bus answering at once | a memory that answers *wrongly* |
| `a_broken_core_does_not_pass` | a harness that cannot fail: nine faults — five the manual's reading of something the part does differently or an off-by-one, three of Status.RE, and a fetch that does not wait for its segment to be judged again — each caught by the case that exists for it | faults outside those nine behaviours |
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

**The RTL has since run part of one too** — see the end of this
section. **The model has since run a real program, and the RTL has not.** The
model's transcription to Rust (`tests/n64/`, held to the model by this
corpus) runs n64-systemtest's own ROM, compiled by rustc and booted by
libdragon's boot code, to its last line: of its 3 721 tests the 4 that
fail are all tests of something that executor does not have — an
RDP — and every test of the integer core, the exceptions,
the TLB, CP0, the privilege modes, CP1, the caches and reverse endian
passes. That is the model held to
consoles by a ROM rather than by the 762 values transcribed from its
source, and it found one thing the transcription could not: the COP0
row in the table above. `docs/n64.md` section 10 has the account.

**The ROM on the RTL, in step with the executor**
(`tests/n64_rtl_lockstep.rs`, `#[ignore]`d: it needs the ROM and takes
as long as it is given). The core with its FPU and its caches on one
side, the executor's processor on the other, each with the executor's
console as its bus — the RTL's through its request/ready bus, with
`bus_lo`, `bus_size` and the runs `bus_len` announces — both started at
the reset vector on the same eleven instructions that leave what the
PIF leaves, and every step's event compared. What it found and how far
it has been:

- **One fault, at step 1 075 742**: a halfword stored to the cartridge bus, read back as `0FFE_0FFE` on the RTL and `0FFE_0000` on the executor. The RTL was wrong — the paragraph on small stores under [The bus](#the-bus) — and the ROM's own SP-memory tests say which side the part is on.
- **With that fixed, 5 000 000 steps agreed**, every one, on 2026-12-03: to the ROM's line `Running COP1: ADD.S...`, its 483rd test. The two consoles had printed the same 17 992 bytes.

It is slow: 2 609 steps and 6 222 clocks a second on this machine under load, 2.39 clocks a step (printed by the test, never asserted), so 9.4 million steps an hour. The ROM is 320 million steps
to its verdict, which at that rate is 34 hours; but its tests come in
an order, and `where_the_roms_tests_begin` prints the map (steps, as the
executor counts them from the stub):

| From step | The tests |
|---|---|
| 8 500 | the first: exceptions, every integer instruction, TLB, CP0, the privilege modes, LL/SC, the cartridge and its DMA |
| 4 620 000 | the two caches (to 4 700 000) |
| 4 774 000 | CP1: 80 tests, most of them tables of operands |
| 182 020 000 | Status.RE |
| 186 670 000 | MI's repeat mode |
| 212 730 000 | the RDP's registers and the RSP, to the end at 319 640 000 |

So a run of **4.8 million steps** is every test of the integer core,
its exceptions, the TLB, CP0, privilege and the caches, and
that run took 32 minutes: it is the one that agreed. CP1 is the 177 million after
that and is out of reach of a session; its first few tests are not.
The verdict itself is the ROM's text and comes with the last step, so a
cut run gives agreement with the executor up to the cut — on which the
executor's own verdict then stands — and not a verdict of its own.

## Resources and timing

`reticle fpga ip/cpu/vr4300/rtl/*.v --top vr4300 --param FPU=<0|1>
--device xc7a100t-fgg484 --speed-grade 2 --report`, measured on
2026-12-02 (before the prefetch, so `PREFETCH = 0`; it adds about 94
lookup tables and no flip-flop, carry chain, DSP or block RAM, and about a
nanosecond to the routed estimate — [Fetch during
execute](#fetch-during-execute-prefetch) has the numbers):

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
multiplier processed eight bits per clock in this measurement, using
two DSP blocks. The first version
of it measured 8 250: the 32 registers had two write ports and became
2 048 flip-flops behind multiplexers, which one write port cured, and
the product was written at its full width.

The FPU now spends seven clocks on the product in both configurations.
With `SS_ENABLE = 0` or the serial CPU port, it multiplies the 53-bit significand by six
nine-bit digits. Each digit's three partial products enter registers
before the accumulator adds them. This separates the DSP delay from
the carry chain. The first clock fills the registers, the next five
each accumulate and shift by nine, and the seventh adds the last digit.
The resulting sum starts at product bit 45. Its bottom three bits
contribute to sticky along with the 45 already shifted out. Bits
105 through 48 go to normalisation as before. The original parallel save format uses
seven eight-bit steps to preserve the meaning of every in-flight snapshot.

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

(That was the core of 2026-12-02. Its latest paths have since been
shortened and it is 12 to 13 ns with the FPU, with or without the
caches: [The console's clock](#the-consoles-clock-16-ns).)

## The caches

With `CACHE = 1` the core has the part's two caches, and with the
default, 0, it has neither: every access is a bus transfer and CACHE is
a privileged no-op, as before. On a console the difference is not a
refinement. An instruction out of RDRAM costs about 19 clocks through
`n64_rdram_cpu` (`docs/n64.md`), and software written for the part
depends on what a cache *does* — a store that is not in memory until
its line is written back, code that is not seen changed until its line
is invalidated — and tests it.

**What is built, and where the manual says it** (NEC U10504EJ7V0UM00;
read for this, each a reading until the tests below measured it):

| | | |
|---|---|---|
| instructions | 16 KiB, direct mapped, 512 lines of eight words, found by VA(13:5), tagged with the physical frame | chapter 1; 11.2, 11.2.3 |
| data | 8 KiB, direct mapped, 512 lines of four words, found by VA(12:4), tagged with the frame; write-back | chapter 1; 11.2, 11.2.3, 11.3.1 |
| a store that misses | loads its line, then writes into it | 11.3.2 |
| what is cached | kseg0 unless Config.K0 is 2; a mapped page unless its entry's C field is 2; kseg1 never | table 5-6; figure 5-10 |
| `xkphys` | by bits 61:59 of the address, 2 being uncached. **Recalled of the R4000 and not found in this manual; nothing tests it** | — |
| TagLo | the frame in 27:8, the state in 7:6: a valid line reads 2 from the instruction cache and 3 from the data cache; Index_Store_Tag takes 2 as valid and clean and, for data, 3 as valid and dirty | figure 5-18 and its cautions |
| CACHE | Index_Invalidate, Index_Load_Tag, Index_Store_Tag, Hit_Invalidate, Fill and Hit_Write_Back on instructions; Index_Write_Back_Invalidate, Index_Load_Tag, Index_Store_Tag, Create_Dirty_Exclusive, Hit_Invalidate, Hit_Write_Back_Invalidate and Hit_Write_Back on data. The operations about an address translate it and can fault as a load would; the ones about a line number cannot | chapter 16, CACHE |

A line's home in memory, when it is written back, is its frame and the
bits of its index *below* the page — eight of a data line's nine, seven
of an instruction line's nine — which is what "virtually indexed,
physically tagged" comes to when 512 lines of 16 bytes are 8 KiB and a
page is 4.

**Two things are chosen**, and say so in the model:

- Index_Write_Back_Invalidate writes its line back only if it is dirty.
  The manual's words are "if the state is not Invalid". A clean line
  that memory has moved on from would undo a DMA, and n64-systemtest
  passes with this reading; it was not tried the other way.
- The memories are not reset. They power up as zeros, so every line is
  invalid then; after a reset that is not a power-up the tags are what
  they were, as the part's are, and the boot code invalidates them, as
  on the part.

**How it is held.** Not to consoles directly: simulation is far too
slow for the ROM. The chain is the one the FPU has —

1. `tests/n64/cpu.rs`, the executor, has the caches and runs
   n64-systemtest: its nine cache tests pass there and failed before.
   Nine of the rules were then broken in the executor one at a time.
   The ROM notices six. It does **not** notice Config.K0 being ignored,
   Create_Dirty_Exclusive leaving its line clean, or Hit_Write_Back
   leaving it dirty: those three are the manual's word and nothing
   else's.
2. `tools/vr4300_model.py` with `Cpu(cache=True)` is the same caches,
   and `testdata/ip/vr4300_cache_corpus.txt` is what it says 20
   programs do: seven directed — one each for those three rules, which
   is all that holds them anywhere, and one of Status.RE — ten random
   and four that work the
   TLB. With the caches, "memory at the end" is memory *as it is*,
   without what the data cache still holds, so a store that reached the
   bus when it should not have, or did not when it should, is a word
   that differs. The executor is held to this file too.
3. The RTL is held to the same file.

| Test | Catches | Does not catch |
|---|---|---|
| `the_cached_core_runs_the_cache_corpus_as_the_model_does` | any difference from the model over the 21 programs, 9 880 steps: each step's event, the registers, and memory as the caches left it. And the bus's promise: a word `bus_len` announces others after is followed by them, at the next addresses, the request never dropped | what the model and the RTL share; *when* anything happens — a cache that never hit would pass |
| `…_on_a_bus_that_makes_it_wait` | a fill or a write-back that depends on the bus's timing | |
| `the_cached_core_runs_the_cache_vectors_the_model_generates_now` | the same over 52 more random programs, step by step (needs `python3`) | |
| `a_broken_cache_does_not_pass` | a corpus that cannot fail: fifteen faults — the three rules above; a store that does not make its line dirty; a dirty line replaced without being written back; Hit_Invalidate writing back; a line written back to the wrong home; TagLo's states read and stored wrongly; Fill reading nothing; an instruction line four words long; a fetch that does not wait when its segment and its line were another address's; a doubleword's second half taken from where its first was; with Status.RE an instruction or a word taken from the cache where it lies — each caught by a named case | faults outside those |
| `the_caches_make_a_loop_faster` | a cache that does not hit: a loop that is in the caches makes **no bus transfer at all**, counted, and takes the clocks of the table at the top of this page whatever the memory | how long a miss takes |
| `the_fpu_and_the_caches_run_the_cp1_programs_together` | the two options meeting: the CP1 programs generated for a processor with both (`gen --cp1 --cached`), where the fetch a floating-point exception makes comes through the instruction cache and the unit's loads and stores through the data cache — 14 programs, 312 exceptions (needs `python3`) | |
| `the_bus_says_what_an_access_is` | `bus_size` and `bus_lo` on each kind of access, with and without the caches | either during a fill, where nothing reads them |

The seventh fault was *not* caught when the test was first written: the
case that stores a dirty tag and writes its line back did so with a
line of zeros, to a home that held zeros. The case now loads the line
first, and the corpus changed with it.

**Clocks.** A hit costs nothing: the cache's memories are read on the
edge before the state that wants them — the next instruction's address
while this one completes, a load's while EXEC adds it up — so the table
at the top of this page holds unchanged for code and data that are in.
Where the address could not be given early (after an exception, ERET, a
nullified likely branch or a write to Status or Config; the second half
of a doubleword; an unaligned doubleword) the lookup takes one clock
more. A miss is the
line's words on the bus, four or eight, and three clocks around them; a
dirty line being replaced is four more words first.

The loop of `the_caches_make_a_loop_faster` runs a load, an add, a
store, a count, a branch and its slot in kseg0. The table gives clocks
per instruction for 50 rounds after warming the caches, measured on
2026-12-15.

| Memory response | No caches | Cached, PREFETCH = 1 | Cached, PREFETCH = 2 |
|---|---:|---:|---:|
| Immediate | 1.67 | 1.67 | 1.34 |
| Eight extra cycles per word | 12.33 | 1.67 | 1.34 |

Both cached cores make zero bus transfers in the measured rounds.
Keeping the fetch stream across the load and store cut the pipelined
core's time from 803 to 403 clocks for 300 instructions. Each round
takes eight clocks plus a single three-clock refill across all 50.

**The bus, and what `n64_rdram_cpu` must follow.** Three outputs are
new, and a client that connects none of them works as it did — the
transfers are the same word-at-a-time handshake, a line is just several
of them in a row:

- `bus_len[2:0]`: how many more words of the same line follow this one.
  It is 7 down to 0 across an instruction line and 3 down to 0 across a
  data line, in both directions, and 0 on every access that is not part
  of a line. While it is not 0, `bus_req` stays up across the edge that
  takes the word, and the next cycle shows the next word: `bus_addr`
  four higher, `bus_len` one less, the same `bus_we`, and for a
  write-back the next `bus_wdata` (it comes out of the cache's memory on
  that edge, so a client may take a word a cycle).
- A line never leaves its 16 or 32 bytes, which begin at a multiple of
  that, so a run is at most sixteen of RDRAM's 16-bit words inside one
  row. `n64_rdram_cpu` can therefore open **one** transaction with
  `cmd_len = 2 * bus_len + 1` on the first word of a run, and answer
  the core's words with `bus_ready` as each pair of beats arrives,
  where today it opens one of `cmd_len = 1` for every word. Nothing
  else about it changes, and until it does the caches still work, a
  word at a time.
- `bus_size[1:0]` and `bus_lo[1:0]` are for what is on the bus besides
  memory (the table under [The bus](#the-bus)); RDRAM has no use for
  them.

What a console must *not* assume any longer: that a store is in RDRAM
when the instruction retires. A DMA out of RDRAM reads what was written
back, as on the part, and software written for the part flushes first.

**Resources**, `--param CACHE=<0|1>`, measured on 2026-12-03:

| | without | with the caches | the caches |
|---|---|---|---|
| LUT6 | 8 936 | 9 759 | **823** |
| flip-flops | 2 762 | 2 877 | 115 |
| RAMB36E1 | none | 4 | the 16 KiB of instructions |
| RAMB18E1 | none | 6 | the data cache's four byte lanes, and the two tags |

The build without them was 8 960 lookup tables and 2 760 flip-flops
before they were written, so it is 24 tables smaller and two flip-flops
larger for a description that changed only by the seven new output bits
and by logic the parameter turns off. Those differences were not traced
further; what was checked is that it still runs every corpus and takes
the same clocks.

With the FPU as well it is 13 318 lookup tables without the caches and
14 158 with them.

**Timing: 15.8 ns with the caches, against 14.0 without, and the
console's clock is 16.** By the harness and the command of the section
above with `--param CACHE=<0|1>`, no FPU, region `60,78,147,162`, each
once, on 2026-12-03:

| | routed estimate | endpoints later than 10 ns |
|---|---|---|
| without the caches | 13.96 ns | 3 477 |
| with them | **15.77 ns**, 63.4 MHz | 3 869 |

(The build without them is the 13.64 ns of the section above, measured
again: the harness has seven more outputs and the placement is another.
So a third of a nanosecond is what two runs of one core differ by, and
the 0.2 ns by which the cached build fits 62.5 MHz is less than that.
**It is not established that the core with its caches closes the
console's clock.**)

**That was so on 2026-12-03 and is no longer the state of things.** The
path named below was shortened afterwards and the build the console
uses was timed on two seeds: [The console's clock](#the-consoles-clock-16-ns).
What follows is left as it was written.

With the caches the latest endpoints are the enables of `npc`, `pc`,
`random`, `lladdr` and `bd`, 15.5 to 15.8 ns, and the register file at
15.0: one path, from the state register through the address's segment
decode, the comparison of its frame with the tag out of block RAM, the
hit, the access completing, and `retire`. Without the caches that chain
ends in `bus_ready`, which comes from a register, and the register file
is at 12.8.

Two things were tried on it:

- The instruction cache's read address first waited for `retire`, to
  ask for the next instruction only once this one was known to
  complete. That measured **17.10 ns**, ending at that address. It now
  asks from the state alone and is told when it guessed wrong, for the
  one clock described above.
- Comparing the tag with each of the three frames an address can have
  at once, so that the decode only picks the answer: 15.77 ns again,
  with other endpoints first. Taken out.

What would shorten it is registering the hit — one more clock on every
fetch and every load, 3.3 clocks an instruction on the loop above
where it is 2.3 — or decoding the segment a state early. Neither is
done.

Both builds wrote bitstreams that were never loaded anywhere. Their own
check passed: 691 646 configuration bits with the caches and 638 512
without, all decoded back through the database with none unexplained,
and the arcs they select are the router's and the block RAMs' ties.
The build with the FPU *and* the caches has not been timed.

**Not verified:** anything on a part; the caches in a console, which
`examples/n64` does not yet build; a real program on this RTL —
n64-systemtest's cache tests pass on the executor and have never run
here.

## The console's clock: 16 ns

`examples/n64` runs everything on one 62.5 MHz clock, and builds this
core with its FPU and its caches. That build had never been timed, and
the nearest thing that had — the caches without the FPU, 15.77 ns in
[The caches](#the-caches) — fitted by less than two runs of one build
differ by. Measured on 2026-12-03, with the flow of branch
`feat/xc7-flow-speed` (`b67185f9`), which loads as much of the part as
the design wants, so no `--region`:

```sh
reticle fpga testdata/ip/vr4300_timing.v ip/cpu/vr4300/rtl/*.v \
    --top vr4300_timing --param FPU=1 --param CACHE=1 \
    --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/vr4300_timing.rcf \
    --timing-driven --place-effort 1 --place-seed <1|2> \
    --bitstream harness.bit --timing-endpoints endpoints.txt
```

| FPU | caches | the core | seed 1 | seed 2 | seed 3 | latest endpoint |
|---|---|---|---|---|---|---|
| yes | yes | as it was (`c2d46caa`) | 15.95 ns | 15.68 ns | | `bpc`, `pc`, `npc`: a cache hit to `retire` |
| yes | yes | the segment judged early, the TLB's match registered | 13.12 ns | 13.45 ns | | `u_md.hi_r`: the multiplier |
| yes | yes | and Status.RE | 14.39 ns | 14.08 ns | | the floating-point registers' write data, by way of the adder; `u_md.hi_r` |
| yes | yes | **and the two below: `PREFETCH = 0`** | **12.17 ns** | **12.95 ns** | **12.31 ns** | the TLB entries' write enables: EXEC's commit |
| yes | yes | **and the cached fetch overlap: `PREFETCH = 1`** | **15.80 ns** | **16.71 ns** | **15.36 ns** | the I-cache block RAM → the adder → `st_lo` |
| yes | yes | **and the pipelined front end: `PREFETCH = 2`, what the console builds** | **14.28 ns** | **13.96 ns** | **13.81 ns** | `st_lo` / `state`: EXEC's commit — the block RAM gone from it |
| yes | no | as it is | 12.08 ns | | | the same |
| no | yes | as it is | 13.60 ns | 13.03 ns | | the register file's write enable: EXEC's commit |
| no | no | as it is | 11.97 ns | | | the TLB's registered match; `st_lo` |

The second row is the cached fetch overlap of [Fetch during
execute](#fetch-during-execute-prefetch), on by default
(`PREFETCH = 1`), measured 2026-12-10 with the same command and `--param
PREFETCH=<0|1>`: it halves the clocks an instruction but puts the
instruction cache's block-RAM read in series with EXEC's commit, so the
estimate rises from 12–13 ns to 15.4–16.7 ns and **one of three seeds is
over the console's 16 ns.** `PREFETCH = 0` (the row above it) is the escape
hatch, the multi-cycle cached core at 12–13 ns. Both bitstreams decode
whole, 0 unexplained.

The third row is the pipelined front end, `PREFETCH = 2`, measured
2026-12-11 with the same command and `--param PREFETCH=2`, three seeds.
**It does both: 13.8–14.3 ns, every seed inside the console's 16 ns, at
CPI 1.000 on the console-config loop** — the win the register alone could
not reach on its own. Its endpoint is `st_lo`/`state`, EXEC's commit cone,
the one the `PREFETCH = 0` row lives on: the block RAM is gone from the
path. The bitstreams decode whole (0 bits unexplained, the arcs exactly
the router's, 951k–1001k bits set). How it does both is below.

### The pipelined front end (`PREFETCH = 2`)

The idea item 2 of [the costs section](#a-multi-cycle-machine-and-what-that-costs)
names — capture the instruction word coming out of the I-cache block RAM
into a fabric flip-flop before EXEC, and start EXEC from that register —
takes the block RAM's clock-to-out off EXEC's commit cone. A register-fed
EXEC is the `PREFETCH = 0` row, 12–13 ns, closing 16 ns on every seed. The
difficulty a bare register has is throughput, and the front end's job is to
give it back.

To latch the word into a flip-flop a cycle *before* EXEC wants it — so EXEC
reads the register, not the block RAM — the fetch must present its address
two instructions ahead of EXEC: one cycle for the block RAM's registered
read, one for the register. The old overlap presents only the *resolved*
next address `npc` (a register, one instruction ahead), which is why it has
no branch bubble but keeps the block RAM in the path. Two ahead, the second
address is past the branch, and a MIPS branch resolves in its own EXEC with
a *single* delay slot behind it — one cycle of slack where the register
needs two. So a bare two-ahead register costs one bubble on every taken
branch, jump and redirect: CPI ≈ 1.1, a third point between `PREFETCH = 1`
(CPI 1.000, 15.4–16.7 ns) and `PREFETCH = 0` (CPI 2.000, 12–13 ns). Steering
the block-RAM address combinationally from the branch's adder to avoid the
bubble is the late-signal-into-the-read-address path [The caches](#the-caches)
measured at 17.10 ns and took out — so the two-ahead address has to come
from a register, which means it has to be *predicted*.

**So the front end predicts it.** A free-running fetch stream presents an
address to the instruction cache every instruction the core retires.
The stream captures the word in `id_word` with its address `id_pc` and hit
flag. EXEC always decodes `ir` in this mode. A single-cycle instruction
can load the same cache word into both registers on the same edge.
A multi-cycle instruction keeps its own word in `ir` until retirement,
then copies the waiting successor from `id_word`. This moves the choice
of instruction ahead of both operand reads. Restoring an older snapshot
with a valid forwarded slot reconstructs that copy from `id_word`.
While the host holds `ss_we` high, the serial chain returns the exact
bits shifted into `ir`. A partial shift can look like a forwarded slot
even when the saved state was in a different instruction.

A small direct-mapped
branch target buffer (16 entries), keyed on the fetched address and holding
the target of a branch last seen taken there, supplies the two-ahead
address: it redirects the stream one fetch *after* the branch — past the
delay slot — so a correctly predicted taken transfer lands the target in
the register exactly when EXEC wants it, no bubble. A mispredict, or a cold
or missed line, costs a two-cycle refill: the stream is re-pointed at the
wanted `pc` and EXEC bubbles until the register holds it.

**Speculation is architecturally invisible, by one guard.** EXEC commits
a forwarded word only when its carried address `id_pc` is the architectural `pc`
and it hit — `pipe_ready`. Anything else (a misprediction, a refill, a
flush) fails the guard and is squashed exactly as a missed overlap already
is (`cf_squash`): no commit, no unit start, no exception, no interrupt
taken. `id_word` and `id_pc` are always a coherent (address, word) pair —
`ff_pc_q` tracks the address the cache actually read and `str_q` marks the
port as the stream's — so a matching address can never hand EXEC a stale
word. The predictor is therefore a pure hint: it changes only *when* the
right instruction reaches EXEC, never *which*. Every exception, interrupt,
NMI, ERET, nullified likely slot, Status/Config write, I-cache miss and TLB
event redirects `pc`; the next instruction the stream holds then fails the
guard and the stream refills from the new `pc`. Loads and stores never
speculate — only the fetch does.

With `SS_ENABLE = 0` the address comparison runs alongside the tag
check as the word enters ID. A bubble leaves `pc` in place. A retire
into forwarded EXEC advances to `npc`, including after a multi-cycle
hold. A redirect goes through FETCH and discards the slot. Registering
the match keeps a 30-bit comparison off the EXEC control path. With
save states enabled, the core still compares the restored addresses
directly, so the saved format stays the same.

On the standalone `vr4300_timing` harness with FPU, caches and
`PREFETCH = 2`, the longest routed path fell from 10.431 to 10.143 ns
on the XC7A100T-2 (Reticle `01c4c921`, timing-driven placement, best
rounds, effort 1, seed 3). The full console needs a separate timing run.

**Holding a prediction across a multi-cycle instruction.** For a
cached kseg0 successor, ordinary loads and stores, multiply and divide
and successful CP1 operations keep the next decoded word in place.
The instruction cache repeats the read behind it. A data refill can
borrow that port, so `str_q` stays clear until the stream reads it
again. Execution resumes through the same address and tag check.
CACHE operations return through FETCH, and a floating-point exception
keeps the lookup of `npc` needed to determine Cause.CE.
`a_poorly_predictable_branch_stays_correct_through_the_refill` compares
retired events against the one-ahead core with LW, LD and SW in an
alternating branch's delay slot on a slow bus.

For correctness the front-end state (the fetch pointer, `id_word`/`id_pc`,
the refill/stream flags, the predictor) is a pure hint — the guard commits
only the architecturally-wanted instruction whatever it holds. But it **is**
carried in the save-state so that a restore is *clock-exact* and not merely
to identical results: a cold front end after a restore would refill and
mispredict until it relearnt the loop, resuming on a different clock trace.
So in this mode `ss_o` grows by 1069 bits — the 30-bit fetch pointer and its
two companions (`ff_pc_q`, `rp_tgt`), the IF/ID register (`id_word`,
`id_pc`, `id_ok`, `id_v`), the refill/stream flags, and the 16-entry branch
target buffer (its valid bits, 16 tags of 26 bits and 16 targets of 30) — so
`SS_W` is **2581** with the pipeline (1512 + 1069), and 1512 in every other
mode. The region exists only when the pipeline is built (`DO_PIPE`): modes 0
and 1, and the bus core at any mode, keep `SS_W = 1512` byte for byte, and
the capture reads the buffer combinationally only when the save-state is
armed, so at `SS_ENABLE = 0` the buffer stays distributed RAM and the output
folds away. `the_pipelined_core_restores_clock_exact` holds the clock-exact
restore from a warm folded-fetch chain, comparing the whole `ss_o` vector
every clock. The front end itself adds about 625 lookup tables, ~150
flip-flops and 14 `CARRY4`, and **no** block RAM (the buffer is distributed
RAM) or DSP.

**It is the console's default.** `examples/n64` builds the processor at
`PREFETCH = 2`, because that is the mode that closes 16 ns on every seed
(the table above) and, with the front end in the save-state, still resumes a
clock-identical trace — which `tests/n64_savestate.rs` checks each clock.
(That test builds the base integer core, `CACHE = 0`, where `PREFETCH = 2`
reduces to the bus overlap and carries no extra flip-flop, so its vector
stays 1512; the clock-exact restore of the *pipelined* front end is held by
`the_pipelined_core_restores_clock_exact` and by the lockstep run.) The
console's `SS_W` tracks the vr4300's — 1512 without the caches, 2581 with
them — in terms of the `CACHE` parameter, so the width cannot silently
drift. The module default stays `PREFETCH = 1` for a consumer that wants the
plain overlap; `PREFETCH = 0` is still the escape hatch. Mode 2 was
validated as the default is — n64-systemtest on the RTL in lockstep with the
executor, agreeing on every retired instruction.

**With its FPU and its caches the core is 12.2, 12.3 and 13.0 ns on three placement
seeds, against the console's 16 and the 14 that was asked for.** The
uncached builds are still there and are faster. These are this flow's
estimates at a tenth of the default placement effort; nothing has been
loaded into a part. Every one of the bitstreams decoded back with no bit
unexplained and the arcs the router chose (the first seed of the last
FPU-and-caches row: 935 430 bits).

Two changes made the difference, and neither is on the path of a hit;
two more took out what the third row shows:

**The segment is judged a state early** (`rtl/vr4300_seg.v`). Which
segment an address is in — a comparison of its upper 33 bits, then the
mode — used to be worked out in the state that used the address, ahead
of everything else that state did; it was the first six nanoseconds of
the path from a cache hit to the program counter. It is now worked out
beside the address and registered with it: for a load or a store, out
of the adder in EXEC as `maddr` is; for a fetch, out of `npc` while the
instruction before is in flight. `npc` is where the program counter
goes next unless the instruction faults, returns or nullifies its slot,
and the mode it is judged in stands unless Status or Config is written;
in those cases FETCH waits one clock while it is judged again
(`fs_good`). That clock is the one the instruction cache's lookup
already cost in the first three cases, so with the caches only a write
to Status or Config is slower than before.

**The TLB's match is registered** (`rtl/vr4300_tlb.v`). The 32
comparisons, the priority encode, the read of the entry they pick and
the choice of frame were one path in the TLB state, and had been the
core's latest since its first build. The comparisons are now made in
the state *before* — the FETCH or MEM that finds it needs a
translation, the EXEC that decodes TLBP, each of which had the address
in a register and nothing to do with it — and the entry is read in the
TLB state from the registered match. No clock is added anywhere.

**Status.RE moved nothing itself, and the row with it is a lesson about
these figures.** It is three XORs on address bits; the paths that came
out latest with it are in the FPU and the multiplier, which it does not
touch, and they were 13.0 and 13.1 ns one row up. A netlist a little
different is placed differently, and at this placement effort that is
worth a nanosecond on a path with a long hop in it. So those two paths
were shortened rather than argued with:

- **What starts the FPU, the multiplier and the divider no longer waits
  for the adder.** They were started by "EXEC found no exception", and
  two of EXEC's exceptions — overflow and trap — come out of the 64-bit
  adder. No instruction that goes to one of those units can raise
  either, so they are started by the four exceptions the decode alone
  knows. Nothing changes but the path.
- **The multiplicand is registered** when a multiply starts (64
  flip-flops). It came out of the register file through the
  instruction's decode on every one of the multiplier's cycles, ahead
  of three products and two sums.

Neither adds a clock.

What each costs, in clocks, counted by the tests on the corpora as they
were before the reverse-endian cases were added:

| | the loop in the caches | integer corpus, no caches (21 518 steps) | cache corpus (8 422 steps) | CP1 corpus (14 637 steps) |
|---|---|---|---|---|
| before | 2.33 an instruction | 53 325: 2.478 a step | 30 328: 3.601 | 47 022: 3.213 |
| the segment judged early | 2.33 | 54 893: 2.551 | 30 362: 3.605 | 47 728: 3.261 |
| the TLB's match registered | 2.33 | 54 893 | 30 362 | 47 728 |
| the units' start; the multiplicand | 2.33 | the same | the same | the same |

The loop pays nothing. The integer corpus pays 2.9 per cent because a
quarter of it is exception handlers, and without the caches every
exception and every ERET now costs the clock; the cache corpus pays a
thousandth. Status.RE adds no state and no clock; with its two cases
the corpora are 22 976 steps in 60 000 clocks and 9 880 in 36 831.

In lookup tables and flip-flops, by `--report` with one binary, all of
it and Status.RE together:

| FPU | caches | LUT6 before | now | flip-flops before | now |
|---|---|---|---|---|---|
| no | no | 8 936 | 9 081 | 2 762 | 2 832 |
| no | yes | 9 759 | 9 861 | 2 877 | 2 947 |
| yes | no | 13 318 | 13 511 | 3 216 | 3 284 |
| yes | yes | 14 158 | 14 439 | 3 335 | 3 403 |

What is latest now, in every build, is EXEC's commit: operands out of
the register file, the 64-bit adder, overflow and trap, and then
whatever the instruction enables — the TLB's entries, the register
file, Status. It is 12 to 13 ns, and 13.6 on one seed of the cached
build without the FPU. The row for Status.RE says how far to trust a
single figure here: about half a nanosecond either way.
### Checked arithmetic in the pipelined core

With `PREFETCH=2` and both caches, ADD, ADDI, SUB, their doubleword
forms and conditional traps take one extra clock. EXEC registers the
fault bit. On the next edge the core writes the result or takes the
exception. Ordinary unsigned arithmetic, branches and memory operations
retain their previous schedules. The adder no longer drives exception
entry and the register file write enable on the same edge.

The unused fourth selector in the TLB state identifies this check.
No translation is active, so the pending fault occupies `xl_ok` until
the instruction completes. This keeps the saved state the same size.
`checked_operations_retire_once_and_keep_the_delay_slot` saves a pending
overflow and a pending trap in a delay slot, then checks the destination,
EPC, Cause.BD and the exception code before and after restoring.

Instruction and data cache tags now compare directly with their own
physical frames. The register file and CP1 data selectors also use the
operation and state before the cache response arrives. In a seed 3
processor timing trial with those changes, the split checks and the
simplified adder inputs, 12 endpoints exceeded 10.667 ns. The longest
path was 11.34 ns, ending at the FPU flags. The trial used Reticle
`c8e8d913` on the grade 2 XC7A100T-FGG484 with FPU, caches and the
pipelined front end enabled. All 21,515 signals with readers routed.

## Reverse endian

`Status.RE` in user mode makes memory little-endian. On a big-endian
bus that is nothing but the address: the byte at address A is the one
at `A ^ 7`, the halfword the one at `A ^ 6`, the word — and so an
instruction — the one at `A ^ 4`, and the doubleword where it was. The
unaligned loads and stores (LWL, LWR, LDL, LDR and the four stores) are
their big-endian selves at `A ^ 7`. What is checked for alignment,
translated, and reported in BadVAddr is the address the program used. A
cache line holds memory as memory has it, since only where in its
doubleword an access lands has changed.

**Where it comes from.** That RE exists and is user mode's: the manual,
figure 6-5 and 12.9.2. Everything else above: n64-systemtest's
`endian_re/mod.rs`, eight tests — execution from cached and uncached
pages, every size of load and store with CP1's, the unaligned ones at
every offset, a cache line filled with RE set and written back with it
clear, and BadVAddr. All eight pass on the executor (`tests/n64/cpu.rs`);
six failed before and the excuse is gone, which leaves that ROM at 9
failures of 3 721, none of them the processor's.

Seven of the rules were then broken in the executor one at a time. The
ROM notices six: a byte placed as a halfword, an instruction fetched
where it lies, the unaligned loads given the word's rule, the unaligned
doubleword stores not reversed, the reversed address reported, LWC1 not
reversed. It does **not** notice supervisor mode being reversed too —
it only tries user mode — so that RE leaves supervisor and kernel mode
alone is the manual's word and nothing else's.

**How the RTL is held.** The model has it (`Cpu.rev`), and one program
of every size of load and store, the unaligned ones at every offset, a
TLB miss and two address errors is in both committed corpora
(`reverse_endian`, and `cache_reverse_endian` out of the caches). It
runs four times: in user mode with RE in 32-bit and in 64-bit
addressing, from a page where its instructions lie in exchanged pairs;
and in supervisor mode with RE and user mode without, from a page where
they lie straight — which is the case that holds the supervisor rule.
In the RTL it is an XOR on three address bits after everything that
checks them. Five deliberate faults: supervisor mode reversed, a fetch
not reversed, a byte placed as a halfword (`a_broken_core_does_not_pass`),
and an instruction or a word taken from the cache where it lies
(`a_broken_cache_does_not_pass`).

**Not checked:** LWR's rule that only a load reaching bit 31
sign-extends is applied to the reversed offset, and the ROM's operand
there has a zero upper word, so that is unmeasured; `bus_lo` under RE
is the reversed low bits, and what a device makes of them nobody has
measured; and, as everywhere here, nothing on a part.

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

### Snapshot of CP1 and the primary caches

With `SS_ENABLE=1`, hold `ce` low for the entire transfer. In addition to
`ss_o`, the general registers and TLB entries, read the following regions
on `aux_save_dout`. The 128-bit transfer word has the same layout for reads
and writes. Hold the bank and address through a rising clock edge before
sampling. Raise `aux_save_we` for one edge to write `aux_save_din`.

| Bank | Addresses | Contents |
|---|---|---|
| 0 | all | idle |
| 1 | 0–31 | physical CP1 registers in bits 63–0 |
| 1 | 32–35 | FCSR, operands and pending operation, including partial results; with `SS_SERIAL` the FCSR alone |
| 1 | 36 | registered I-cache and D-cache outputs |
| 2 | 0–2047 | I-cache word in bits 31–0, D-cache word in 63–32, I tag in 84–64 and D tag in 106–85 for the first 512 words |
| 3 | 0–2047 | I-cache words 2048–4095 in bits 31–0 |

With the pipelined cached processor and `SS_SERIAL=1`, a snapshot is
taken between floating-point operations. Lower `ce` and read `ss_quiet`
on the next clock. An operation can start on the clock `ce` falls, so if
`ss_quiet` is low raise `ce` again and stop later. Words 33 to 35 and the
work fields of word 32 then read zero, as do the high halves of words 0
to 31, and a load takes only the control register from bits 119–100 of
word 32. Every operation writes the work registers it later reads, so
none of them crosses a stop. The
[serial port tests](../../../tests/n64_cpu_link.rs) run each pair of
seven operations with a save between them, reach the same point through
another operation on other operands, load the image and compare every
output on every clock. A console test stops a cached loop during a
divide and checks that the stop waits.

Each cache memory has a write port and the processor's read port. The
snapshot reads and writes banks 2 and 3 through the write port alone, so
the read ports keep their addresses and registered outputs through a
stop. Nothing of the snapshot is on the path from the next address to
the memories or from their outputs to a hit.

Word 36 is the read registers themselves, for the case where the last
running clock read and wrote one address and the register holds the
older word. They can only be loaded by a read. Writing word 36 puts it
into the arrays where the stopped read ports point and clocks those
ports once, which takes one more clock with `ce` low. Write word 36
after the processor's scalar state and before banks 2 and 3, which then
restore the words it borrowed. Capturing dirty lines preserves data that
has yet to reach main memory. The console maps these banks to selectors
13–15. The snapshot format requires matching processor parameters at
both ends.
