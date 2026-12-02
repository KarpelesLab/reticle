# n64_rsp — the Nintendo 64's signal processor

The RSP: a 32-bit MIPS core without multiply, divide or exceptions, the
eight-lane 16-bit fixed-point vector unit that is its COP2, its two
4 KiB memories, and the SP registers through which the console's
processor loads and starts it. It is the second processor of the
console [`docs/n64.md`](../../../docs/n64.md) plans.

**The core stops while an SP DMA runs.** On the part it goes on
executing beside its DMA; here it waits between instructions until the
transfer is done, so that what a program sees cannot depend on how long
RDRAM takes. Software that polls DMA_BUSY is unaffected; software that
counts on work done during a transfer is slower by it.

**Read [where the rules came from](#where-the-rules-came-from) before
trusting the vector unit.** Most of its arithmetic is in no document
this project was allowed to read. It was written from recollection and
is held by one test ROM.

## What is here

```text
ip/cpu/n64_rsp/
  reticle.ip
  rtl/n64_rsp.v         the core, the memories, the SP registers
  rtl/n64_rsp_lane.v    one lane of the vector unit's arithmetic
  rtl/n64_rsp_vreg.v    the 32 vector registers, a memory a lane
  rtl/n64_rsp_rom.v     the two reciprocal tables (generated)
tests/n64/rsp.rs        the same machine as a program: the specification
tests/n64/rsp_corpus.rs programs for it, and what it says they do
testdata/ip/n64_rsp_corpus.txt   22 of them, written out
tests/ip_n64_rsp.rs     the RTL held to the corpus
testdata/ip/n64_rsp_timing.v     the RSP behind four pins, to time it
```

## The ports

| Signal | |
|---|---|
| `reg_req`, `reg_we`, `reg_addr[19:2]`, `reg_wdata`, `reg_ready`, `reg_rdata` | the console's register port (`docs/n64.md` 3.2) for the megabyte at `0400_0000`: DMEM and IMEM, repeating to `0403_FFFF`; the eight SP registers at `0404_0000`; `SP_PC` at `0408_0000`. `reg_req` is held until `reg_ready`. Anything else in the megabyte answers zero |
| `irq` | the SP's interrupt, level, to `n64_mi` |
| `dp_req`, `dp_we`, `dp_addr[2:0]`, `dp_wdata`, `dp_ready`, `dp_rdata` | COP0 registers 8 to 15, which are the RDP's command registers and belong to `n64_rdp`: a register port of the same kind, mastered from here |
| `cmd_*`, `wr_*`, `rd_*` | the console's RDRAM port (`docs/n64.md` 3.3) as `n64_rdram` builds it, for SP DMA: `cmd_addr[21:0]` a sixteen-bit word's address, `cmd_valid` raised and held until the one cycle of `cmd_ready`, then four beats. Always four words a command — eight bytes, which is the unit a DMA moves in and can never cross a row. The ninth bits are sent as zero and ignored |
| `dbg_step`, `dbg_pc`, `dbg_reg`, `dbg_data` | the instruction completing on the next edge, for a testbench |

An access to a memory waits for a cycle in which the RSP is not using
that memory, and one to a register for a cycle in which it is not
decoding. On the part nothing arbitrates and a collision loses the
RSP's access; here nothing is lost and the order is a matter of clocks.

## A multi-cycle machine

One instruction is in flight at a time, and the next is read out of
IMEM while it runs. Counted by
`instructions_take_the_clocks_the_header_says`:

| Instruction | Clocks |
|---|---|
| scalar arithmetic, branches, the moves, BREAK, COP0 to the SP's registers | 1 |
| a store, scalar or vector, of any kind | 2 |
| a load, scalar or vector, of any kind | 3 |
| a vector computation or select | 3 |
| VRCP, VRCPL, VRSQ, VRSQL | 4 |

**Over the corpus's cases without DMA that is 1.93 clocks an
instruction.** It was 6.4 when every memory access went a byte at a time
and nothing was fetched ahead (a 16-byte LQV took 35 clocks; it takes 3).
The part runs one a cycle, so at the same clock this is about half an
RSP on that mix — which is heavy with vector work, much of it sweeps
of every load, store and function.

**How a load or store became one access.** DMEM is sixteen memories of
bytes, one for each address modulo sixteen, each with its own address,
so any sixteen bytes are read or written together wherever they begin.
Every kind — the plain ones, the packed, the fourth and the transposed —
is then that window, one turn of a single sixteen-byte rotator shared by
both directions, and a pattern of which bytes count; LTV and STV, which
move a lane of each of eight registers, address the eight lane memories
of the vector registers separately. It costs sixteen small block RAMs.

**Speed was given up for area in one place.** The eight lanes are
computed four at a time, in two cycles, by four copies of the lane's
logic. Eight copies made a vector computation 2 clocks and cost about
2 100 lookup tables more; the corpus took 2 139 fewer clocks with them,
which is about 1.7 an instruction.
## What is implemented

**The scalar core**: SLL SRL SRA SLLV SRLV SRAV, JR JALR, ADD ADDU SUB
SUBU AND OR XOR NOR SLT SLTU, J JAL, BEQ BNE BLEZ BGTZ, BLTZ BGEZ BLTZAL
BGEZAL, ADDI ADDIU SLTI SLTIU ANDI ORI XORI LUI, LB LH LW LBU LHU LWU,
SB SH SW, MFC0 MTC0, BREAK. ADD is ADDU: there is no overflow. Anything
else is nothing: no instruction traps.

**The vector unit**: VMULF VMULU VRNDP VMULQ VMUDL VMUDM VMUDN VMUDH
VMACF VMACU VRNDN VMACQ VMADL VMADM VMADN VMADH, VADD VSUB VABS VADDC
VSUBC VSAR, VLT VEQ VNE VGE VCL VCH VCR VMRG, VAND VNAND VOR VNOR VXOR
VNXOR, VRCP VRCPL VRCPH VMOV VRSQ VRSQL VRSQH, VNOP VNULL; the function
numbers that are no instruction and yet leave the sum of their operands
in the accumulator; MFC2 MTC2 CFC2 CTC2; the loads LBV LSV LLV LDV LQV
LRV LPV LUV LHV LFV LTV and the stores SBV SSV SLV SDV SQV SRV SPV SUV
SHV SFV SWV STV.

**The SP registers**: SP_STATUS with HALT, BROKE, single step, interrupt
on break, the eight signals and the interrupt, each through its set and
clear bits; the semaphore; SP_PC.

**SP DMA**: a write of SP_DMA_RDLEN or SP_DMA_WRLEN, by the processor
or by the RSP, moves rows of ((length | 7) + 1) bytes, count + 1 of
them, with a skip between rows in RDRAM. Both addresses are taken
rounded down to eight. The SP address wraps inside DMEM or inside IMEM
and never passes from one to the other; the RDRAM address is 24 bits
and wraps there; RDRAM past 8 MiB reads as zeros and is not written.
Afterwards the two addresses read where the transfer stopped and the
two lengths read `FF8`. All of it as the executor has it, which is the
wiki's *DMA transfers* and what n64-systemtest's `sp_memory/dma.rs`
measures, and libdragon's boot code does both of the odd cases — a read
from beyond RDRAM to clear IMEM, and a transfer longer than a memory —
on the executor every time the ROM boots.

## What is not done

- **Running during a DMA**, as above, and **a queued second DMA**:
  DMA_FULL never rises, and the processor's write of a DMA register
  while a transfer runs waits for its end.
- **Any of the part's timing**: the pipeline; the latency n64-systemtest
  notes between a multiply and the accumulator being readable; one
  instruction a cycle.
- **Single step's faults.** The wiki says the part's single-step mode
  is "very buggy" — MFC0 and MTC0 misbehave in it. This does the
  documented intent, one instruction each time HALT is cleared.
- **The collision of the processor and the RSP on one memory**, which on
  the part loses an access.

## Where the rules came from

The RTL is held to the executor's RSP (`tests/n64/rsp.rs`), so the
question is what *that* was held to. Three kinds of source, and they
are not equally good.

**The n64brew wiki** — *Reality Signal Processor/CPU Core* and
*/Interface* — for what it covers: which MIPS instructions the scalar
core lacks, the 12-bit program counter, unaligned access to DMEM, the
element field and its broadcasts, MFC2 MTC2 CFC2 CTC2, the scalar and
128-bit vector loads and stores, SP_STATUS and its pairs, the
semaphore, SP_PC, single step's intent.

**n64-systemtest**, the test ROM, run as a ROM on the executor: every
one of its RSP and SP tests passes there — 294 of them, a file an
operation, with stress tests of the multiplies. That is the only thing
that holds the executor to consoles.

**Recollection, for most of the vector unit.** The wiki's page stops at
the loads and stores. How the multiplies fill the accumulator and how
each clamps it; VRNDP, VRNDN, VMULQ and VMACQ; the carries of VADD and
VADDC; what VLT, VEQ, VNE and VGE do with VCO; the clips VCL, VCH and
VCR and what they leave in VCC, VCO and VCE; the packed, fourth and
transposed loads and stores; the reciprocal and its tables — none of
that is described in a document this project could read, and the ROM
states results, not rules. **Those rules were written from what is
generally known of how the unit behaves, and then run against the
ROM.** No emulator's source and no other core's was read, here or for
the executor. What the ROM corrected in the recollection is in
`docs/n64.md` section 10; it was little.

So for the vector unit's arithmetic the statement that can be made is
this one and no stronger: *every rule in it is exercised by a test of
n64-systemtest that passes, and a rule the ROM does not reach is a
recollection.* To see how far the ROM reaches, sixteen rules of the
executor were broken one at a time and the ROM run on each: fifteen
were caught by the test named for them. The sixteenth was not, and is
this model's choice: a link register written by a jump that is itself
in a delay slot. Single step is not tested by the ROM at all.

**The reciprocals' expectation is an emulator's.** The ROM's file for
VRCP and VRSQ says, in its own comment, that its tables were ported
from an emulator's source. That part of the ROM was not read. The
tables in `rtl/n64_rsp_rom.v` are the executor's, which come from a
recalled formula — the reciprocal of 1.x to nine bits, and of the
square root of 1.x and 2.x — and the ROM's tests of all 65 536 inputs
of each then pass. But what those tests compare with is that emulator's
arithmetic, which consoles were found to agree with. It is weaker
evidence than a value somebody read off a console, and it is the
evidence there is.

**The ROM corrected the wiki once**, and the RTL follows the ROM: the
wiki gives one rule for the source lane of every single-lane
instruction. That rule is VMOV's. VRCP, VRCPL, VRCPH, VRSQ, VRSQL and
VRSQH read the lane that the low three bits of the element field name.

**Chosen, because nothing said:**

| Behaviour | What this does |
|---|---|
| a link taken by a jump inside another branch's delay slot | the address after the slot being executed, as the VR4300 was measured to do; the ROM passes either way |
| single step | one instruction each time HALT is cleared |
| the processor and the RSP reaching one memory or register in one cycle | the processor waits |
| how many RSP instructions run for one of the processor's | in the executor, one; in a console, whatever the two clocks give. Nothing is timed |
| the DP's registers through COP0 8 to 15 | passed to another block; no test here reaches them |

## What the tests would and would not catch

`tests/ip_n64_rsp.rs`, on the compiled simulator.

| Test | Catches | Does not catch |
|---|---|---|
| `the_rsp_runs_the_corpus_as_the_executor_does` | any difference between the RTL and the executor over 24 programs: every instruction's address and the scalar register it wrote, then all 32 scalar and 32 vector registers, the accumulator, VCO, VCC, VCE, SP_PC, SP_STATUS, the interrupt and every word of DMEM, of IMEM and of the RDRAM the cases use | anything the executor has wrong; anything no program does; the DP registers; a DMA the *processor* starts while the RSP runs |
| `the_rsp_runs_vectors_the_executor_generates_now` | the same over 16 more programs from another seed, so that the RTL cannot have been fitted to the committed ones | |
| `a_broken_rsp_does_not_pass` | a corpus that cannot fail: fifteen faults, three of them in the DMA (a transfer running from DMEM on into IMEM, one reading from beyond RDRAM, the skip forgotten), each a rule somebody would write who had not been told — the wiki's lane for a reciprocal, a clamp of the wrong kind, a load that wraps like a store — each caught | faults outside those twelve |
| `the_committed_corpus_is_what_the_executor_writes` | a fix to the executor leaving stale vectors behind | |
| `the_committed_tables_are_the_executors` | `n64_rsp_rom.v` drifting from the executor's tables | the tables being wrong: the ROM's exhaustive tests stand against that, with the caveat above |
| `instructions_take_the_clocks_the_header_says` | the table above drifting from the RTL | |

**The corpus is six sweeps, sixteen random programs and two of SP
DMA** — 24 transfers each, both ways, into and out of both memories, in
rows counted and skipped, wrapping inside DMEM and inside IMEM, across
the end of RDRAM and beyond it; the test's RDRAM is a model of
`n64_rdram`'s port with its handshake, and fails the test if a burst
crosses a row or anything is written outside the windows the cases
use. The sweeps
exist because the random ones were not enough, and it was the
deliberate faults that showed it: a fault in SFV at one element, and
one in VCH's VCE, both passed the first corpus, which was random
programs only. The sweeps go through every kind of vector load and
store at every element, and every vector function number at every
element with operands made equal and made complementary — which random
lanes almost never are, and which is what the compares and clips turn
on.

**Not verified at all:** anything on a part; the RSP inside a console;
real microcode; the RSP against the real `n64_rdram` rather than a model of
its port; n64-systemtest's RSP tests
*on the RTL* — they pass on the executor, and simulation is too slow to
run the ROM (`docs/n64.md` 8.1).

## Resources and timing

`reticle fpga ip/cpu/n64_rsp/rtl/*.v --top n64_rsp --device
xc7a100t-fgg484 --speed-grade 2 --report`, measured on 2026-12-03:

| | used | of the XC7A100T |
|---|---|---|
| LUT6 | 8 589, 11 levels deep at most | 63 400 (14%) |
| flip-flops | 1 036 | 126 800 |
| RAM32M, RAM32X1D (distributed RAM) | 58, 4: 48 for the vector registers, the rest the scalar ones | |
| DSP48E1 | 8, a 17 x 17 multiply a lane | 240 |
| block RAM | 1 RAMB36E1 (IMEM), 17 RAMB18E1 (DMEM, a byte lane each, and the reciprocal tables) | 135 RAMB36 |
| CARRY4 | 167 | |

**It was 17 310, and this is how it came down.** Each row is the whole
design synthesised after that step, all of them holding the same
corpus:

| Step | LUT6 | Clocks an instruction |
|---|---|---|
| as first built, with SP DMA | 17 310 | 6.4 |
| DMEM sixteen bytes wide, every load and store one access, the next instruction fetched during the last | 17 143 | about 1.7 |
| the reciprocal tables as a memory with contents, not a `case` | 14 202 | |
| each lane on two adders, its controls decoded once and not per lane | 11 167 | |
| one rotator for loads and stores | 10 706 | |
| four lanes in two cycles, not eight in one | 8 589 | 1.93 |

What each was:

- **The tables were the largest single thing and nobody had looked.**
  1 024 words written as a `case` synthesised to 2 627 lookup tables by
  themselves. The same words as a memory with an `initial` block are one
  block RAM.
- **A lane was 1 274 lookup tables and is about 585.** It had a 48-bit
  adder for the multiplies, another for VRNDP and VRNDN, a 34-bit one
  for VMULQ, a 32-bit one for VMACQ and six 16-bit ones. All four wide
  ones are a base plus a term and are one adder now; the six narrow
  ones are one add-or-subtract with a carry in, since everything the
  clips and compares need — equal, less, the sum's sign, whether it is
  zero or all ones — can be read off that one result. Decoding the
  function number in the top and passing fifteen control bits took
  another 300 a lane off what the mapper made of it.
- **Four lanes for eight** is the step that traded speed: 2 100 lookup
  tables for a clock on every vector computation.
- **The wide memory was nearly free**, 170 lookup tables fewer than the
  byte-at-a-time sequencer it replaced, for sixteen small block RAMs.
- **The element broadcast**, which the question was about: eight lanes
  of an eight-way 16-bit multiplexer, 370 lookup tables, measured by
  taking it out. Every lane can be asked for any lane, so it is an
  eight-way choice whatever is done, and it was left.

What is left, by taking pieces out of the design without its lanes
(6 000): the two scalar shifters 280, the broadcast 370, the load's
byte masks 150, SP DMA about 500, and no one thing after those. The
lanes, with the choosing of their operands, are 2 550.

**Timing: 14.60 ns between registers, 68.5 MHz, against the part's
62.5.** That is the flow's own timing model (`--timing-driven`, fitted
to Vivado's timer at grade 2) for the RSP behind a four-pin harness,
`testdata/ip/n64_rsp_timing.v`, with the clock asked for at 16 ns:

```sh
reticle fpga testdata/ip/n64_rsp_timing.v ip/cpu/n64_rsp/rtl/*.v \
    --top n64_rsp_timing --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/n64_rsp_timing.rcf \
    --timing-driven --place-effort 1 --region 40,52,147,155 \
    --bitstream harness.bit --timing-endpoints endpoints.txt
```

`routed timing estimate: sys 14.60 ns of 16 ns`, no endpoint later than
the 16 ns asked for. It was 15.73 ns at 16 785 lookup tables, in the
same region at the same effort: the smaller design routes shorter. The
latest paths, by where they end:

| Ends at | ns | What the path is |
|---|---|---|
| the vector registers' write | 14.60 | a load in MEMW: the window out of DMEM's block RAMs, the rotator, the packed formats, the merge with the bytes that stay |
| the scalar registers' write | 13.52 | the same window as a scalar load |
| `npc` | 12.98 | EXEC: the instruction out of IMEM, its operands, the branch decision |
| a multiplier's input | 12.90 | EXEC: the register an instruction names, the broadcast, into the DSP block |
| DMEM's write | 12.76 | a store: the register, its packing, the rotator |

What qualifies the figures:

- **At 62.5 MHz and 1.93 clocks an instruction this is about half an
  RSP** on the corpus's mix. Both numbers have to be said together.
- **It is at `--place-effort 1`**, a tenth of the default; the build
  took 13 minutes. A full-effort placement has not been run.
- **The region is given by hand.** The flow loads a box of the fabric,
  and an explicit `--region` is taken as given where the default is
  grown to whole clock regions: the first box tried for the larger
  design, `40,60,147,180`, cut a clock region off from the row its
  clocks arrive on and routed nothing. `40,52,147,155` is two whole
  clock regions.
- **Nothing has been run on a part.** The bitstream that build wrote
  was never loaded anywhere. Its own check passed: 576 624
  configuration bits set, all of them decoded back through the database
  with none unexplained, and the interconnect arcs they select are
  exactly the ones the router chose.
