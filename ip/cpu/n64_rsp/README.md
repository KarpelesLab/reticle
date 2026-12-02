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

One instruction is in flight at a time, and every memory access is made
a byte at a time, because nothing the RSP does to memory is aligned and
the twelve kinds of vector load and store each walk memory and a
register in a pattern of their own. That is the simple way to have them
right, and it is slow. Counted by
`instructions_take_the_clocks_the_header_says`:

| Instruction | Clocks |
|---|---|
| scalar arithmetic, branches, the moves, BREAK, COP0 to the SP's registers | 2 |
| a vector computation or select | 3 |
| VRCP, VRCPL, VRSQ, VRSQL | 5 |
| a store of n bytes | 3 + n: SW 7, a 16-byte SQV 19 |
| a load of n bytes | 3 + 2n: LW 11, a 16-byte LQV 35 |

Over the corpus that is 6.4 clocks an instruction. The part runs one a
cycle at 62.5 MHz. **This is therefore several times slower than an RSP
before its clock is even considered**, and audio or graphics microcode
that fills a frame on a console will not on this. The first things to
do about it, none done: DMEM as two byte-pairs read a word at a time so
that an aligned 16-byte access is four cycles; fetch during execute.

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
xc7a100t-fgg484 --speed-grade 2 --report`, measured on 2026-12-02:

| | used | of the XC7A100T |
|---|---|---|
| LUT6 | 16 785, 12 levels deep at most — **before SP DMA, which adds 525: 17 310 now**. The other rows and the timing below are the build without it and have not been repeated | 63 400 (26%) |
| flip-flops | 1 002 | 126 800 |
| RAM32M, RAM32X1D (distributed RAM) | 58, 4: 48 for the vector registers, the rest the scalar ones | |
| DSP48E1 | 8, a 17 x 17 multiply a lane | 240 |
| block RAM | 1 RAMB36E1 (IMEM), 4 RAMB18E1 (DMEM, a byte each) | 135 RAMB36 |
| CARRY4 | 800 | |

**That is well over the 8 000 to 12 000 `docs/n64.md` guessed, and the
lanes are why.** One lane of the vector unit by itself synthesises to
1 274 lookup tables, and there are eight: ten thousand of the sixteen.
Each lane has, side by side and all computed every time, a 48-bit adder
for the multiplies, another for VRNDP and VRNDN, a 32-bit one for VMACQ,
a 34-bit one for VMULQ, six 16- to 19-bit adders and subtractors for
the adds, compares and clips, and a multiplexer of some twenty results
into the accumulator's low sixteen bits. **Nothing here has been
reduced.** The three wide adders are never needed in the same
instruction and could be one; so could the six narrow ones be two. The
reciprocal tables are 1 024 words in lookup tables where a block RAM
would hold them. A unit that had to be small could be perhaps two
thirds of this; this one was written to be checked against the
executor a rule at a time.

**Timing: 15.73 ns between registers, 63.6 MHz — which is the part's
62.5 MHz, just.** That is the flow's own timing model (`--timing-driven`,
fitted to Vivado's timer at grade 2) for the RSP behind a four-pin
harness, `testdata/ip/n64_rsp_timing.v`, with the clock asked for at
16 ns:

```sh
reticle fpga testdata/ip/n64_rsp_timing.v ip/cpu/n64_rsp/rtl/*.v \
    --top n64_rsp_timing --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/n64_rsp_timing.rcf \
    --timing-driven --place-effort 1 --region 40,52,147,155 \
    --bitstream harness.bit --timing-endpoints endpoints.txt
```

`routed timing estimate: sys 15.73 ns of 16 ns`, no endpoint later than
the 16 ns asked for. The latest paths, by where they end:

| Ends at | ns | What the path is |
|---|---|---|
| a multiplier's `b` input | 15.73 | EXEC: the instruction out of IMEM's block RAM, which register it names, that register out of distributed RAM, the broadcast's choice of lane, and into the DSP block |
| DMEM's write data | 13.59 | a store: the step's register and byte chosen, the register read, the byte picked out of it |

What qualifies the figure:

- **Reaching the clock is not reaching the speed.** At 62.5 MHz this
  runs an instruction every 6.4 clocks where the part runs one every
  clock. Both numbers have to be said together.
- **It is at `--place-effort 1`**, a tenth of the default, and took 44
  minutes on a machine at a load average near 40. A full-effort
  placement is normally better and has not been run.
- **The loaded region matters, twice.** The flow loads a box of the
  fabric and the default box around four pins does not hold this
  design; `--region` names a larger one. The first one tried,
  `40,60,147,180`, placed and then did not route a single signal: it
  included part of a clock region without the row its clocks arrive on,
  and an explicit region is taken as given where the default one is
  grown to whole clock regions. `40,52,147,155` is two whole clock
  regions.
- **Nothing has been run on a part.** The bitstream that build wrote
  was never loaded anywhere. Its own check passed: 1 113 476
  configuration bits set, all of them decoded back through the database
  with none unexplained, and the interconnect arcs they select are
  exactly the ones the router chose.
