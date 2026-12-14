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
counts on work done during a transfer is slower by it. **The console's
processor does not stop**: it is answered while a transfer runs, sees
DMA_BUSY, may queue the next, and reads and writes DMEM and IMEM
meanwhile ([the processor during a transfer](#the-processor-during-a-transfer)).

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
testdata/ip/n64_rsp_corpus.txt   26 of them, written out
tests/ip_n64_rsp.rs     the RTL held to the corpus
testdata/ip/n64_rsp_timing.v     the RSP behind four pins, to time it
```

## The ports

| Signal | |
|---|---|
| `reg_req`, `reg_we`, `reg_addr[19:2]`, `reg_wdata`, `reg_ready`, `reg_rdata` | the console's register port (`docs/n64.md` 3.2) for the megabyte at `0400_0000`: DMEM and IMEM, repeating to `0403_FFFF`; the eight SP registers at `0404_0000`; `SP_PC` at `0408_0000`. `reg_req` is held until `reg_ready`, which comes three clocks later at the soonest: the port is registered both ways. Anything else in the megabyte answers zero |
| `irq` | the SP's interrupt, level, to `n64_mi` |
| `dp_req`, `dp_we`, `dp_addr[2:0]`, `dp_wdata`, `dp_ready`, `dp_rdata` | COP0 registers 8 to 15, which are the RDP's command registers and belong to `n64_rdp`: a register port of the same kind, mastered from here |
| `cmd_*`, `wr_*`, `rd_*` | the console's RDRAM port (`docs/n64.md` 3.3) as `n64_rdram` builds it, for SP DMA: `cmd_addr[21:0]` a sixteen-bit word's address, `cmd_valid` raised and held until the one cycle of `cmd_ready`, then four, eight, twelve or sixteen beats. A command covers one to four eight-byte units within a 32-byte block and a single DMA row. The ninth bits are sent as zero and ignored |
| `xbus_req`, `xbus_addr[11:3]`, `xbus_ready`, `xbus_data[63:0]` | DMEM for the RDP, when its command list is there (DPC_STATUS's XBUS): `xbus_req` held with the address until the cycle `xbus_ready` is up, in which `xbus_data` is the eight bytes at that address, the first highest. Read in any cycle in which neither the core, a DMA nor the processor has DMEM; answered two cycles after that, from a register. The core is not stopped |
| `dbg_step`, `dbg_pc`, `dbg_reg`, `dbg_data` | the instruction completing on the next edge, for a testbench |

An access by the processor waits for the instruction in flight to end.
It does not wait for a DMA: a memory is the processor's in any clock in
which the transfer is not itself reading or writing one, which is
within three. On the part nothing arbitrates and a collision loses the
RSP's access; here nothing is lost and the order is a matter of clocks.

**The XBUS port is as `n64_rdp`'s owner proposed it** (`docs/n64.md`
section 10 on their branch), with one thing settled that the proposal
left open: the answer is registered, so it comes two cycles after the
read and not one, and `xbus_data` is a register's output for the RDP to
use as it likes. A request is seen once; it must drop for a cycle
after `xbus_ready`, or change, before the next.

## A multi-cycle machine

Instructions retire in order. IMEM supplies the next instruction while
the current one runs. As it ends, the core requests the one after that. Every start from idle costs one clock more. Counted by
`instructions_take_the_clocks_the_header_says`:

| Instruction | Clocks |
|---|---|
| scalar arithmetic, branches, the moves, BREAK, COP0 to the SP's registers | 1 |
| scalar or vector store except STV | 1 |
| STV, which first sets up a read of eight registers | 2 |
| a load answered by the aligned line read in EXEC | 2 |
| a load that needs a window across two lines | 3 |
| a vector computation or select | 1 or 2 |
| VRCP, VRCPL, VRSQ, VRSQL | 4 |

**The 9,448 instructions in the corpus cases without DMA average
1.51 clocks each**, counting every clock the core is running. The same
mix took 1.79 before reading DMEM in EXEC and 1.64 with that change alone.
The mix includes sweeps of the vector loads, stores and functions.

Once the vector lanes have latched their inputs, a following vector
operation with function number below 48 can read both operands while
the lanes finish. This saves a clock unless either source is the
register being written. The new operation sees the updated accumulator
and flags when its lanes run. A halt, single step or register request
still stops the core at an instruction boundary.

**The memory window.** DMEM is sixteen memories of
bytes, one for each address modulo sixteen, each with its own address,
so any sixteen bytes are read or written together wherever they begin.
Every kind — the plain ones, the packed, the fourth and the transposed —
is then that window, one turn of a single sixteen-byte rotator shared by
both directions, and a pattern of which bytes count; LTV and STV, which
move a lane of each of eight registers, address the eight lane memories
of the vector registers separately. It costs sixteen small block RAMs.

EXEC reads the 16-byte line containing the effective address. Scalar
loads and short vector loads can use that line if the transfer fits.
LQV stops at the boundary and LRV takes bytes from the beginning of
the line. Packed and transposed loads use a window aligned to eight
bytes. If the window crosses a line, MEM reads it with a separate
address for each byte. In either case MEMW consumes the latched bytes
while the RDP can use the address port for an XBUS read.

**Vector throughput.** The previous implementation shared four lanes
between the two halves of a vector. It took 2.02 clocks per instruction
on the same cases. All eight lanes now use the operands and products
registered in EXEC and write their results together in VEC. A reciprocal
still finishes in its fourth clock. The timing and area measurements
below describe the older implementations.

**Saving a running core.** The 1,702 scalar bits include IMEM and DMEM
read latches and the address that produced the reciprocal table output.
The old restore read IMEM again using the current address. At retirement
that address already points beyond the prefetched instruction. With
eight lanes the vector replay test hit that boundary and diverged on
the first clock. It now retraces all 40 clocks.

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

The port groups consecutive eight-byte units into one burst up to
the next 32-byte boundary or the end of the DMA row, whichever comes
first. The skip applies only between rows. On a read the two SP memory
writes for one unit can overlap the first two beats of the next unit,
even across bursts. The next request can be granted before any data
comes back. Its address and remaining length are separate from the
registers visible to software, which advance as the data arrives.
Requests stop at the end of the row and at the 8 MiB boundary.
`sp_dma_can_accept_consecutive_read_bursts` checks three pending reads,
a save and restore during a transfer, continuous returns and stalls.
`sp_dma_never_prefetches_past_installed_ram` checks that an overrun
returns zero without issuing a wrapped request.

On a write the DMA used to pause between units to fetch two more words
from SP memory. It now reads them while the previous four beats go out.
Each burst runs at one beat per ready clock. If the third beat stalls,
the high word goes into the free half of the buffer. The low word stays
on the SP memory port until the fourth beat leaves.

**While a transfer runs the processor is answered.** A read of any SP
register comes at once, SP_STATUS with DMA_BUSY set and the two
addresses as far as the transfer has got. A write of SP_STATUS takes
effect at once. A write of an address is kept, and is the register when
the transfer ends. A write of a length queues a second transfer, sets
DMA_FULL (bit 3 of SP_STATUS, and SP_DMA_FULL), and that transfer
begins as the first ends, at the addresses written for it or, if none
were, where the first stopped. That is the wiki's *double buffering*;
on the executor, where a transfer is done as it is asked for, the same
writes leave the same memory, which is what two cases of the corpus
hold. It used to be that every write of a DMA register waited for the
running transfer, so a processor queueing transfers stood still for
each of them.

### The processor during a transfer

**The rule: a read or a write of DMEM or IMEM by the processor is
answered while a transfer runs, with the memory as it is in that
clock.** DMA takes two clocks to put an incoming unit or request
the first outgoing one. During a streaming write the first beat of
each unit leaves the memory free for the processor. The other three
can use it for the next unit, for longer if the receiver stalls.
The old three-clock bound assumed no such overlap.

**This package used to make such an access wait for the transfer's
end**, and its table of choices said so: "it waits for the transfer;
the wiki says the part corrupts the access". That was a choice made
where nothing had been read to settle it, and it was the wrong one. It
stopped the console's processor for two million clocks a megabyte in
the one program known to do this, which is a boot code. What was read
since, and what each says:

| Source | What it says | What it supports |
|---|---|---|
| the n64brew wiki, *Reality Signal Processor/Interface*, on DMEM and IMEM | the memory is single-port; "there is no bus arbiter"; when both processors reach it "VR4300 wins the race, so the RSP write is lost"; "if a DMA was in progress, the address of the memory access performed by VR4300 becomes the current address of the DMA transfer, corrupting it"; and so the VR4300 "should access DMEM/IMEM only when RSP is halted". Under SP_STATUS: HALT does not pause a transfer, and software should "wait for `DMA_BUSY` to be cleared before accessing the memory banks, or corruption can happen" | **the processor is never made to wait** — there is nothing that could make it. What suffers on the part is the transfer |
| libdragon's boot code, `boot/ipl3.c` (read: its header comment, `rsp_bzero_init`, `rsp_bzero_async`, `mem_bank_init`, `stage1pre`) and `boot/minidragon.h` | it runs from DMEM through the uncached segment with its stack at the top of DMEM, and clears RDRAM by transfers of a megabyte each out of a zeroed IMEM "in background ... while the rest of the IPL3 code is running", asking only SP_DMA_FULL before each and SP_DMA_BUSY once at the end. It gives a megabyte as "~2.5 ms" | **fetches, loads and stores in DMEM go on beside a transfer out of IMEM and neither disturbs the other**, on consoles: this is the boot code of every libdragon ROM |
| n64-systemtest, `src/tests/sp_memory/dma.rs` and `src/rsp/rsp.rs` | every test starts a transfer, waits in `wait_until_dma_completed` on SP_STATUS, and only then reads SP memory | nothing either way: **no test reads or writes a memory during a transfer** |

The wiki and the boot code do not quite agree: by the wiki's sentence a
processor's fetch from DMEM would move a running transfer's address,
and the boot code fetches thousands of times beside each megabyte and
still expects memory cleared. The wiki does not say whether DMEM and
IMEM are one memory for this purpose. Two readings fit both — the two
are separate memories and only an access to the one the transfer uses
disturbs it; or the disturbance is real and harmless there because the
source is all zeros — and nothing read tells them apart. **So what is
supported is the half that is built: the processor is answered, and an
access to the memory a transfer is not using leaves the transfer
alone.** What an access to the memory a transfer *is* using does on the
part — corruption, by the wiki — is not built: here it is simply made
between two of the transfer's own accesses, and both are right.

Where that leaves the executor, on which a transfer is over inside the
write that starts it: it and this RTL agree wherever software keeps out
of the words a running transfer writes and does not write the words it
reads, which is everything the wiki allows and everything the boot code
does. Inside those words they differ by what the clock decides, the
part differs from both, and no test here goes there.

## What is not done

- **Running during a DMA**, as above. And **a third transfer**: a
  write of a DMA register while one transfer runs and another waits is
  not refused or lost, as it may be on the part; it waits.
- **Any of the part's timing**: the pipeline; the latency n64-systemtest
  notes between a multiply and the accumulator being readable; one
  instruction a cycle.
- **Single step's faults.** The wiki says the part's single-step mode
  is "very buggy" — MFC0 and MTC0 misbehave in it. This does the
  documented intent, one instruction each time HALT is cleared.
- **The collision of the processor and the RSP on one memory**, which on
  the part loses an access; and of the processor and a transfer on one
  memory, which on the part moves the transfer's address.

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
| the processor reaching the memory a DMA is using | it is answered between two of the transfer's own accesses and neither is disturbed; the wiki says the part corrupts the transfer. (This row said the processor waits for the transfer to end, for either memory. It no longer does: see [the processor during a transfer](#the-processor-during-a-transfer)) |
| an address register written while no transfer runs | reads back at once; the wiki says the new value is not seen until a transfer takes it. No test here or in the ROM tells the two apart |
| how many RSP instructions run for one of the processor's | in the executor, one; in a console, whatever the two clocks give. Nothing is timed |
| the DP's registers through COP0 8 to 15 | passed to another block; no test here reaches them |

## What the tests would and would not catch

`tests/ip_n64_rsp.rs`, on the compiled simulator.

| Test | Catches | Does not catch |
|---|---|---|
| `the_rsp_runs_the_corpus_as_the_executor_does` | any difference between the RTL and the executor over 26 programs: every instruction's address and the scalar register it wrote, then all 32 scalar and 32 vector registers, the accumulator, VCO, VCC, VCE, SP_PC, SP_STATUS, the interrupt and every word of DMEM, of IMEM and of the RDRAM the cases use | anything the executor has wrong; anything no program does; the DP registers; a DMA the processor starts while the RSP *runs* (the two cases that start them do so before it does) |
| `the_rsp_runs_vectors_the_executor_generates_now` | the same over 18 more programs from another seed, so that the RTL cannot have been fitted to the committed ones | |
| `a_broken_rsp_does_not_pass` | a corpus that cannot fail: eighteen faults, including a dependent vector read issued too soon, five of them in the DMA (a transfer running from DMEM on into IMEM, one reading from beyond RDRAM, the skip forgotten, the processor's write of a DMA register made to wait for the transfer, a queued transfer beginning where the last ended), each a rule somebody would write who had not been told — the wiki's lane for a reciprocal, a clamp of the wrong kind, a load that wraps like a store — each caught | faults outside those eighteen |
| `the_committed_corpus_is_what_the_executor_writes` | a fix to the executor leaving stale vectors behind | |
| `the_committed_tables_are_the_executors` | `n64_rsp_rom.v` drifting from the executor's tables | the tables being wrong: the ROM's exhaustive tests stand against that, with the caveat above |
| `instructions_take_the_clocks_the_header_says` | the table above drifting from the RTL | |
| `the_rdp_reads_dmem_while_the_rsp_runs` | the XBUS port: seven cases run with an RDP asking for eight bytes of DMEM after eight bytes at random addresses without a pause — 24 348 reads — every answer compared with what DMEM held in the cycle of the read, and every case still ending as the executor says, so the port takes nothing from the core, a DMA or the processor | what the RDP does with it; that only 801 of those reads fall while the core runs, the cases being short; it learns the cycle of a read from an internal net |
| `a_broken_xbus_does_not_pass` | that test being unable to fail: a read made while the core has the memory, the second half of a line answered with the first, the RDP's address taking the memory from a DMA — each caught | |
| `sp_dma_groups_units_without_crossing_a_row_or_a_skip` | read and write command lengths and data at an SDRAM row boundary, IMEM wrap, a skip, and gaps during the overlapping puts | contention with the processor |
| `sp_dma_streams_writes_and_holds_a_stalled_beat` | a bubble at a unit boundary or a changed word under backpressure, stopping at each of the sixteen beats in turn | queueing a second transfer |
| `the_processor_reaches_a_memory_while_a_transfer_runs` | a processor held by a transfer, which is what this package did: 8 KiB go out of IMEM and 2 KiB into half of DMEM while the processor makes 3 328 reads and writes of both memories, each answered within seven clocks (six is the slowest counted) and each read compared with a model of the memory; then RDRAM, DMEM and IMEM are compared, so an access that took the memory from the transfer shows in what the transfer moved | what the processor sees in a word the running transfer writes, or what a transfer sends of a word written under it: the test keeps out of both. Anything with the core running, since a transfer stops it. It would not have caught the old behaviour being *wrong* — only a document could — it catches it coming back |
| `a_broken_arbiter_does_not_pass` | that test being unable to fail: the memories made to wait for the transfer again, the processor given the memory in the clock a transfer asks for its second word, and in the clocks of a put — each caught | |

**Two more cases are of SP DMA started by the processor**
(`cpu_dma_*`): a dozen transfers each, written to the registers one
after another before the RSP is started. The test plays them as
software would — it asks SP_DMA_FULL before each write, SP_STATUS
beside it, SP_DMA_BUSY at the end — and fails if any access through the
port waits more than four clocks, or if BUSY and FULL are not each seen
set ten times: so it would not pass a port that made the processor wait
for a transfer, which is what this one did. What it does not hold is
anything the console does with a third transfer.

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

*(As measured on 2026-12-03, before the work of [the last
section](#the-consoles-clock-again), which has today's figures. Left as
it was written.)*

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

## The console's clock, again

The section above is the RSP as first timed: 14.60 ns alone.
Inside the console it was what set the clock — the whole console routed
at 15.99 ns of 16, with 306 of the 307 endpoints later than 14 ns in
this package. Measured again alone, on 2026-12-03, with the flow of
branch `feat/xc7-flow-speed` (`b67185f9`), no `--region`, and
`--place-seed`:

| The RSP | seed 1 | seed 2 | clocks an instruction | latest path |
|---|---|---|---|---|
| as it was | 14.81 ns | 14.83 ns | 1.93 (old count) | IMEM's output, through the decode, a vector register's read, MTC2's merge, to that register's write |
| the instruction in a register | 13.30 | 12.89 | 1.97 (old count) | the state, through "is this load transposed", a vector register's read, to its write |
| the register port registered; the transposition a flag | 12.04 | 12.09 | 2.02 | the state, choosing which four lanes, the lanes, to the vector registers' write |
| which four lanes, a flag | 12.29 | 11.65 | 2.02 | the instruction, decoded for the lanes, the lanes, the write |
| the lanes' control word registered | 12.38 | 12.38 | 2.02 | the lanes: operand select, the 48-bit sum, the clamps, the write |
| **and the XBUS port: as it is** | **12.43** | **12.43** | 2.02 | the lanes, as in the row above |

(Two counts of clocks are in that column, and they are not the same
thing. The old one, which gave this page its 1.93, began counting when
the register port answered the write that started the core, which left
a clock of every start out. The test now counts every clock in which
the core is not halted. The first two rows were measured by the old
count and not again by the new; the others by the new. So the cost of
the instruction register is the 0.04 between the first two rows, and
the 2.02 is not 0.09 worse than 1.93 — how much of the difference is
the count was not measured. And asked for 10 ns or for 16 the flow gave
the same figure, 12.29.)

**What was wrong was one thing.** Every late path began at IMEM's
output. The instruction in flight was the block RAM's own output during
its first cycle — 2.2 ns after the clock — and a multiplexer chose
between that and a register for every later cycle, so every path of
every state was timed from the memory. The instruction is now always in
a register: while one runs the next is already IMEM's output, and as it
ends the one after that is asked for, at the address this one branches
to if it does. An instruction that ended in one clock still does. What
it costs is one clock each time the core starts from idle — after a
halt, a single step, a DMA, an access by the processor — which over
the corpus, which starts the core 407 times, is the 0.04 between the
table's first two rows.

The three after it took state decodes out from in front of long paths,
at no clocks: that a load or store is transposed (LTV, STV), which
stood before every read of a vector register; which half of the lanes a
cycle computes; and the fifteen bits that say what the lanes do. They
moved the latest path each time and the figure hardly at all, which is
what the end of this road looks like: **what is left is the lane
itself**, a little over 12 ns from operand to register. Shortening that
means writing a result the cycle after it is computed, a fourth clock
on every vector computation — about 2.3 an instruction on this corpus.
Not done; the figure asked for was 13.

**The register port is registered both ways**, which no figure here
shows, because a stand-alone run drives the port from registers
already. In the console the request arrives behind the processor's
address decode and the answer goes on into the processor. Now neither
passes through anything here: two clocks more on an access by the
processor, three from request to answer at the least, and none on an
instruction. Whether that is what the console's 15.99 was made of is
for a console build to say.

Resources, by `--report` of 2026-12-03: 9 032 LUT6 (8 589 before),
1 288 flip-flops (1 036). The flip-flops are the port's registers, the
instruction's, the XBUS word's 64 and the queued transfer's.
