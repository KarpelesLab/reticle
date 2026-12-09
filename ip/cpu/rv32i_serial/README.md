# rv32i_serial

A chunk-serial RV32I processor core: the datapath handles `CHUNK` bits a
clock (1, 2, 4 or 8), the registers live in a RAM read a chunk at a
time, and the whole core is a few hundred lookup tables, for dropping a
RISC-V beside an existing design where a pipelined core would cost more
than the design it serves. It sits on [`rv32i`](../rv32i)'s bus, port
for port, so it swaps in for that core by name; with `RVFI = 1` it
presents [`rv32imac`](../rv32imac)'s retirement trace.

It was written from the ratified manuals and from nothing else — *The
RISC-V Instruction Set Manual*, Volume I (Unprivileged Architecture) and
Volume II (Privileged Architecture). No other core's source was read.
The one outside figure on this page, the size of FazyRV at 4 bits a
clock, was given as a target and is **quoted, not measured** here.

This page says what the core is, how it spends its clocks, what it
costs, what was checked against what, and what is not done.

## What it is

| | `rv32i` | `rv32i_serial` | `rv32imac` |
|---|---|---|---|
| instruction set | RV32I, Zicsr | RV32I, Zicsr (`CSR = 1`) | RV32I, M, A, C, Zicsr, Zifencei, Zicntr |
| privilege | M | M | M and U |
| datapath | 32-bit, multi-cycle | `CHUNK` bits, one chunk a clock | 32-bit, five-stage pipeline |
| registers | a 32 x 32 array | a RAM of `CHUNK`-bit words, read a chunk at a time | a 32 x 32 array |
| clocks an instruction | 2 or 3 | 10 to 20 at `CHUNK = 4` (below) | 1.2 to 1.4 |
| ECP5 45F, as its own top | 2041 `LUT4`, `REGFILE_BRAM=1` | **351 `LUT4`** (`CSR = 0`), **553** (`CSR = 1`) | 3088 `LUT4`, smallest build |

The `rv32i` and `rv32imac` figures are quoted from the footprint table in
[`docs/ip-library.md`](../../../docs/ip-library.md); this core's were
measured the same way, and are the same on the 45F as on the 12F the
rest of this page uses.

One file, `rtl/rv32i_serial.v`. Its header is the short account of the
microarchitecture; this page is the long one.

### Parameters

| Parameter | Default | What it builds |
|---|---|---|
| `RESET_VECTOR` | `0` | where the core fetches from after reset |
| `CHUNK` | 4 | bits a clock: 1, 2, 4 or 8. Any other value is refused at elaboration, with a missing module named `rv32i_serial_CHUNK_must_be_1_2_4_or_8` |
| `CSR` | 1 | 1: machine-mode Zicsr, the exceptions, the three interrupts, MRET and WFI. 0: none of it (below) |
| `RVFI` | 0 | 1 drives the `rvfi_*` ports; 0 ties them low and builds none of it |

### Ports

Exactly `rv32i`'s, then exactly `rv32imac`'s `rvfi_*` list: `clk`,
`rst_n` (asynchronous, active low), the instruction port (`imem_addr`,
`imem_req`, `imem_ready`, `imem_rdata`), the data port (`dmem_addr`,
`dmem_req`, `dmem_we`, `dmem_be`, `dmem_wdata`, `dmem_ready`,
`dmem_rdata`), `irq_timer`, `irq_software`, `irq_external`, and
`dbg_pc`, `dbg_retire`, `dbg_trap`. `rv32imac`'s `sleep` output is not
here: it is not in `rv32i`'s list.

The handshake is `rv32i`'s: a request and its address are held until a
rising edge sees `*_ready`, and that edge is the transfer; addresses are
word aligned; a read is a whole word and `dmem_be` says which lanes a
store writes. The core never asks on both ports in one cycle, so one
memory can serve both, as `examples/soc` shares its ROM between
`rv32i`'s two ports. (That this core runs `examples/soc` was not
checked here.)

## How it works

### The register store

The 31 registers are a RAM of `CHUNK`-bit words, 32 / `CHUNK` words a
register, read on two ports and written on one, a chunk a clock. Every
family measured makes it one block RAM per read port, written together
(`DP16KD`, `SB_RAM40_4K`, `RAMB18E1`); none of it becomes lookup tables.
Row 0 is x0: it is never written and reads as the zero the RAM was
initialised with, so x0 costs nothing.

With `CSR = 1` the RAM has 128 rows instead of 32:

| Rows | What |
|---|---|
| 0..31 | x0..x31 |
| 32..63 | the constants 0..31, never written: a CSR immediate instruction (`CSRRWI` and the rest) reads its five-bit literal here, through the port a register comes through, so the immediate logic has no format for it |
| 64..67 | `mscratch`, `mepc`, `mtvec`, `mtval` |

Every other piece of machine state (`mstatus.MIE` and `MPIE`, the three
`mie` bits, the five bits of `mcause` there are) is ten flip-flops.

At `CHUNK = 1` with CSRs the store is 4096 words of one bit, which is
deeper than an iCE40 block, so that one build takes two `SB_RAM40_4K` a
port; every other build takes one.

### Passes

An instruction is a fetch and one or more *passes*. A pass is a prime
clock, which presents the first read address — the RAM is read on a
clock edge, so every read is a step ahead of its use — and then
N = 32 / `CHUNK` steps, each reading, computing and writing a chunk from
the bottom up. A shift's pass primes for two clocks, because its first
output chunk needs two input chunks.

| State | What happens |
|---|---|
| `FETCH` | `imem_req` with `imem_addr` = pc until `imem_ready` |
| `EXEC` | the main pass: rd from the ALU; or an address into the address register; or a comparison into two flags; or a CSR's new value into its row and its old value into the data register. The pc advances alongside when nothing can still trap |
| `EXEC2` | a branch's next pc, taken or not; JALR's link and target, once `EXEC` has seen that the target is aligned; a register shift's result, its amount read in `EXEC` |
| `MEM` | `dmem_req` until `dmem_ready`; a load's word is captured whole |
| `LOAD` | a load's value, or a CSR's old value, into rd, placed by the byte offset and extended; the pc advances |
| `TRAP1` | `mtval` is written |
| `TRAP2` | `mepc` is written with the pc while the pc becomes `mtvec`, chunk for chunk |

The pc, the address register and the data register are shift registers.
The pc moves a chunk a step through an adder of its own (+ 4, + a branch
offset, or + 0, which rotates it unchanged) or takes the ALU's result,
so `imem_addr` is the register itself, stable for the whole of `FETCH`.
JAL computes its target in the ALU and its link in the pc adder in the
same pass. A store's data is read into the data register with the read
index masked, so a byte or half-word arrives already repeated across the
word and `dmem_wdata` is the register. A load's word is taken into the
same register at the transfer, with its sign bit picked off the bus, and
written to rd from the bottom with the write index offset by the byte
offset. An SLT's one-bit result is known only after the last chunk, so
the other chunks are written as zero and bit 0 is written in the clock
after, when the write port is idle.

Shifts by whole chunks are which chunk is read; the remainder is a
funnel across two adjacent chunks. A right shift walks up the register
and a left shift walks down, so a register shifted into itself is never
read after it has been written — the order that matters is the one that
keeps `slli x5, x5, 8` correct. A left shift is a right shift of the
bit-reversed word, so its chunks are taken in bit-reversed and its
result reversed back, and one funnel by the remainder serves both.

The decode — which class of instruction, which CSR, whether it is
illegal, how many passes it takes — is computed from `imem_rdata` and
taken into flip-flops on the fetch edge beside the instruction register,
so every step's control comes from flip-flops rather than through the
decoder. It costs no clock.

### Clocks an instruction

Against memories that answer in the cycle they are asked; each wait
state is a clock more. **Checked**: `cycles_per_instruction_class` counts
them at every width, with and without CSRs, and holds them to the
formula.

| Class | Clocks | `CHUNK` 1 | 2 | 4 | 8 |
|---|---|---|---|---|---|
| ALU, LUI, AUIPC, JAL, FENCE, MRET | N + 2 | 34 | 18 | 10 | 6 |
| shift by an immediate | N + 3 | 35 | 19 | 11 | 7 |
| branch (taken or not), CSR instruction, JALR | 2N + 3 | 67 | 35 | 19 | 11 |
| JALR with `CSR = 0` | N + 2 | 34 | 18 | 10 | 6 |
| load, store, shift by a register | 2N + 4 | 68 | 36 | 20 | 12 |

A trap costs its two passes. An exception found when the instruction is
decoded (an illegal word, ECALL, EBREAK, a misaligned JAL) is the fetch,
one clock and 2N + 2 more before the handler's first fetch: 2N + 4 in
all, 20 at `CHUNK = 4`. One found at the end of `EXEC` (a misaligned
load, store, JALR or taken branch) adds its 2N + 2 to the `EXEC` it
took. An interrupt adds 2N + 2 between the instruction it follows and
the handler's first fetch.

On the generated programs below (113 281 instructions, traps and
handlers included), with no wait states, the core averaged 57.4 clocks
an instruction at `CHUNK = 1`, 30.2 at 2, **16.6 at 4** (1 879 274
clocks) and 9.8 at 8.

### Machine mode (`CSR = 1`)

| CSR | Here |
|---|---|
| `mstatus` (0x300) | MIE, MPIE; MPP reads 3; everything else zero |
| `misa` (0x301) | 0x40000100, RV32I; writes ignored |
| `mie` (0x304), `mip` (0x344) | MSIE/MSIP, MTIE/MTIP, MEIE/MEIP; `mip` is the three inputs, writes ignored |
| `mtvec` (0x305) | direct mode only: bits 1:0 read zero |
| `mstatush` (0x310) | zero |
| `mscratch` (0x340), `mtval` (0x343) | whole words |
| `mepc` (0x341) | bits 1:0 zero |
| `mcause` (0x342) | bit 31 and bits 3:0 |
| `mvendorid`, `marchid`, `mimpid`, `mhartid`, `mconfigptr` (0xF11..0xF15) | zero, read only |

Any other CSR, and a write to one whose address says it is read only, is
an illegal instruction: in particular **there are no counters** — no
`cycle`, `time`, `instret`, `mcycle`, `minstret`, `mcountinhibit` or
`mhpm*`. Exceptions, interrupts, `mtval`'s contents and WFI are in the
RTL header's table; in short, every synchronous exception an RV32I
M-mode hart without PMP can raise, `mtval` given the address, the target,
the instruction bits or the pc as the privileged manual describes, and
the three interrupts in its order of priority, taken between
instructions. WFI waits until `mip & mie` is non-zero, whatever MIE
says, with both buses quiet.

Against `tools/rv32imac_model.py` with configuration `""` (RV32I, M
mode), the hart differs in exactly three ways, and a model held against
it must be told them: the counters and `mcountinhibit` and the `mhpm*`
registers do not exist; `mtvec` keeps neither bit 0 nor bit 1 (direct
mode only); and there is no `sleep` output, so a bench that raises lines
when the hart sleeps has to tell sleeping from the outside or by the
internal nets. Everything else the model decides — what `mtval` gets,
which CSRs exist besides those, WARL fields — this core decides the same
way.

### Without CSRs (`CSR = 0`)

None of the above is built. The SYSTEM opcode — ECALL, EBREAK, MRET,
WFI and the six CSR instructions — retires as a no-op that writes no
register; the interrupt inputs are ignored; `dbg_trap` never rises. An
illegal encoding, a misaligned load or store, or a jump to an address
that is not a multiple of four does something unspecified rather than
trapping, so `CSR = 0` is for programs that are known not to.
`without_csrs_the_system_opcode_does_nothing` checks the first part.

## What it costs

Measured with this crate's own flow, `fpga::synthesize_for` with the
options `reticle fpga` uses for each family, the core as the top of its
own design (every port takes an IO buffer, which costs no lookup table):

```sh
reticle fpga ip/cpu/rv32i_serial/rtl/rv32i_serial.v --top rv32i_serial \
    --device ecp5-12f-CABGA256 --param CHUNK=4 --param CSR=1 --report
```

`tests/ip_rv32i_serial_resources.rs` measures and prints all of it, and
holds the `CHUNK = 4` rows to bounds a few per cent above these.
Measured 2026-12-10. "Carry" is the carry cells the flow put adders on
(`CCU2C` on the ECP5, which holds two lookup tables of its own and is
not in the `LUT4` count; `SB_CARRY` on the iCE40, which is a
cell's carry logic beside its table; `CARRY4` on the 7 series).

| Target | `CHUNK` | `CSR` | Lookup tables | Carry | Flip-flops | Block RAM | Depth |
|---|---|---|---|---|---|---|---|
| ECP5 12F | 1 | 0 | 284 `LUT4` | 11 | 205 | 2 `DP16KD` | 13 |
| | 2 | 0 | 299 | 16 | 204 | 2 | 11 |
| | **4** | **0** | **351** | 14 | 204 | 2 | 10 |
| | 8 | 0 | 473 | 15 | 206 | 2 | 10 |
| | 1 | 1 | 494 | 11 | 233 | 2 | 14 |
| | 2 | 1 | 510 | 16 | 232 | 2 | 14 |
| | **4** | **1** | **553** | 14 | 232 | 2 | 13 |
| | 8 | 1 | 674 | 15 | 234 | 2 | 12 |
| iCE40 UP5K (and HX8K, identical) | 1 | 0 | 294 `SB_LUT4` | 15 | 205 | 2 `SB_RAM40_4K` | 13 |
| | 2 | 0 | 310 | 18 | 204 | 2 | 12 |
| | **4** | **0** | **361** | 17 | 204 | 2 | 11 |
| | 8 | 0 | 474 | 21 | 206 | 2 | 11 |
| | 1 | 1 | 504 | 15 | 235 | 4 | 14 |
| | 2 | 1 | 522 | 18 | 232 | 2 | 14 |
| | **4** | **1** | **563** | 17 | 232 | 2 | 13 |
| | 8 | 1 | 681 | 21 | 234 | 2 | 13 |
| Artix-7 35T | 1 | 0 | 216 `LUT6` | 6 | 196 | 2 `RAMB18E1` | 7 |
| | 2 | 0 | 245 | 5 | 195 | 2 | 6 |
| | **4** | **0** | **284** | 5 | 195 | 2 | 6 |
| | 8 | 0 | 372 | 6 | 197 | 2 | 6 |
| | 1 | 1 | 384 | 6 | 233 | 2 | 8 |
| | 2 | 1 | 395 | 5 | 232 | 2 | 8 |
| | **4** | **1** | **440** | 5 | 232 | 2 | 7 |
| | 8 | 1 | 537 | 6 | 234 | 2 | 7 |

Read against the target this core was written to — FazyRV at 4 bits a
clock in under 500 lookup tables, **as quoted**, with its register file
in RAM: without CSRs this core is 351 `LUT4` on the ECP5 and 361
`SB_LUT4` on an iCE40, well inside it; with the whole machine-mode trap
architecture it is 553 and 563, about a tenth over. What the CSRs cost
is roughly 200 tables, and where they go was measured by taking a piece
out and mapping again (`CHUNK = 4`, ECP5; the pieces interact, so these
are approximate and do not add up exactly): the CSR instructions about
120, of which the read path of the flip-flop CSRs is about 40 and their
write path about 20; the illegal-instruction check about 50 — every
encoding RV32I leaves undefined has to be recognised to trap on it,
every CSR number this hart does not have among them; interrupts about
20 and the misaligned-access traps about 20. In the `CSR = 0` core the
same method gives the immediate about 80 tables, the shifter about 45
and three carry cells, and the word capture of a load about 30 (the
multiplexers that take a whole word into a shift register).

These figures were 356 and 578 `LUT4` in the first version. Two changes
took them here, each checked against every test below: one shift funnel
for both directions (356 → 342, 578 → 567) and the decode registered at
fetch (342 → 351, 567 → 553; it costs a little without CSRs and saves
more with them, and cuts the logic depth from 12 to 10 and from 16 to
13). Many other restructurings were tried and measured — a different
immediate selector, the flip-flop CSRs read through the data register,
a one-hot state, a factored CSR-number decode, a table-driven legality
check, `keep` boundaries — and each came out the same or larger with
this flow's mapper, so none is here. Building without the illegal check
would take about 50 more off, and was not done: the check is part of
the trap behaviour the model specifies.

`CHUNK = 1` is the smallest (284 `LUT4`) and 3.4 times slower than
`CHUNK = 4`; `CHUNK = 8` is 35 per cent larger than 4 without CSRs (22
with) and 1.7 times faster. Most of what grows with the width is
multiplexers, a few a bit: the operand selection, the result selection,
the shift funnel and the immediate's final selection.

Two things not to read into the table. The flip-flops include the
32-bit instruction register, pc, address register, data register and
instruction address (`pc_q`, which is also `dbg_pc`); those are the
bulk of them and cost no table. And none of these builds was placed,
routed or timed: the depth column is lookup-table levels, and nothing
here claims a clock rate. On the ECP5 it counts every cell on the
longest path, carry cells included: 13 at `CHUNK = 4` with CSRs and 10
without. Which path that is was not traced; the register store's
read-to-write path through the operand selection, the `CHUNK`-bit carry
chain and the result selection is the obvious candidate, unchecked.

## How it was checked

### Directed programs, at every width — committed

`tests/ip_rv32i_serial_smoke.rs` runs hand-assembled programs (the
encoders of `tests/rv32i_asm`) on the core in the compiled simulator, at
`CHUNK` 1, 2, 4 and 8, each with no wait states and with up to three on
both ports, and compares what they leave in memory with values the test
computes itself. Every run also checks the bus contract a cycle at a
time: no request withdrawn, none moved while it waits or when it is
answered, both addresses word aligned.

| Test | What runs |
|---|---|
| `alu_results_at_every_width` | every register-register and register-immediate operation over eight operand pairs and six immediates, each register form also into its first and its second source; a write to x0 dropped |
| `shifts_by_every_amount` | SLL, SRL, SRA and the immediate forms by every amount 0..31 over three values, into another register and into each source; register amounts with junk above bit 4 |
| `loads_and_stores_every_width_and_offset` | SB at every offset and SH at both over a word, then LB, LBU, LH, LHU, LW back at every offset, against a byte model in the test; a load into its own base register with a negative offset |
| `branches_jumps_and_links` | the six branches over ten operand pairs, taken and not; a backward loop; JAL; LUI; AUIPC; JALR with bit 0 of its sum set, linking into its own base; a negative JALR offset |
| `a_recursive_function_on_the_stack` | Fibonacci of 12 by the definition, 465 calls through a stack |
| `traps_csrs_and_interrupts` | ECALL, EBREAK, an undefined word, an illegal JALR encoding, misaligned LW, LH, LHU, SW, SH (and the aligned ones that must not trap), misaligned JALR (two ways), JAL and a taken branch, and an untaken misaligned branch that must not trap, each with the `mcause`, `mepc`, `mtval` and `mstatus` the handler logs; every CSR form over `mscratch`; each CSR's read value and writable bits; an unknown CSR and two writes to a read-only one; the three interrupts one at a time and all together, with their priority; WFI woken by a line with interrupts disabled and enabled; a `dbg_trap` pulse for every trap and none more, `dbg_pc` its `mepc` each time |
| `without_csrs_the_system_opcode_does_nothing` | `CSR = 0`: ECALL, EBREAK, two CSR instructions, MRET and WFI retire as no-ops |
| `cycles_per_instruction_class` | the table above, at every width, with and without CSRs |

**What these would catch**: a wrong result in any instruction they
execute, at any width, in place or not; a trap with the wrong cause,
address or value, or one too many; a wait state that changes a result.
**What they would not**: anything the programs do not do. The operand
tables are small and the programs were written by the person who wrote
the core, so a misreading of the manual made twice would pass. The
illegal-JALR case is there because the generated programs below found
that `mtval` lost bit 0 of such an instruction and these did not; with
the fault planted back, the test fails.

### Generated programs against the instruction-set model — run, not committed

During development the core, built with `RVFI = 1`, was run on programs
from `tools/rv32imac_gen.py` (configuration `""`: RV32I, M mode) and its
RVFI stream compared record for record with what
`tools/rv32imac_model.py` retires: pc, instruction, next pc, trap and
handler flags, both source registers and values, the destination and
its value, the memory access, and `mstatus`, `mepc`, `mcause` and
`mtval` after each instruction. The model was a copy patched to this
hart's three differences (above). On 2026-12-10:

- 26 programs of the `mix`, `priv`, `flow` and `mem` kinds, 113 281
  records between them including 4 673 traps, at every width, with no
  wait states and with up to two on both ports: 208 runs, every record
  equal. This is what found the illegal-JALR `mtval` fault.
- 3 `async` programs, interrupts enabled throughout and the bench
  raising a line at random cycles (with the odds scaled to this core's
  clocks an instruction): at every width, four seeds each, 48 runs and
  5 136 interrupts; outside the handler every run retires exactly what
  the model retires with no interrupt at all.

The harness and the patched model were scratch and are not in the
repository; the committed comparison of this core with the model is
another layer's, in its own files. **What this would catch** that the
directed tests would not: decode slips in either party (the model
matches (mask, match) pairs, the core decodes fields), an interrupt at
the wrong boundary, any RVFI field wrong. **What it would not**: a
misreading the model and this core share. The model was written for
`rv32imac`, not for this core, which helps; but where the manuals leave
a choice (what `mtval` gets, which CSRs exist, WARL fields) this core
was made to choose as the model does, so agreement there proves
nothing about the manuals.

### Not done

- No official architecture tests (`riscv-arch-test`), no compiled C.
- No formal check.
- No place and route, no timing, no hardware: nothing here says what
  clock the core closes at or that it has run on a part.

## What it does not do

- No M, A, C or any other extension; no U or S mode; no PMP; no
  counters; no vectored `mtvec`; no debug module or trigger.
- No bus error input and so no access faults.
- Misaligned loads and stores trap; they are not emulated.
- No `sleep` output.
- `x1`..`x31` and the four CSR rows are undefined after a reset that is
  not a power-up; on a part they come up zero from the RAM's initial
  contents. A flow that cannot initialise a RAM cannot build this core
  as it is, because x0 and the literal rows are initial contents.
- `RVFI = 1` reads whole registers out of the store asynchronously,
  which no block RAM does: it is for simulation and formal work only.
  `reticle fpga` refuses such a build outright (checked: the store, read
  asynchronously and with initial contents, can become neither block
  RAM nor logic, and the flow says so).
