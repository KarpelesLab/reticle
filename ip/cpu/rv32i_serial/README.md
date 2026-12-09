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
| ECP5 45F, as its own top | 2041 `LUT4`, `REGFILE_BRAM=1` | **412 `LUT4`** (`CSR = 0`), **587** (`CSR = 1`) | 3088 `LUT4`, smallest build |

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
| `CSR` | 1 | 1: machine-mode Zicsr, the exceptions, the three interrupts, MRET and WFI. 0: no CSRs and no interrupts; exceptions go to `TRAP_VECTOR` (below) |
| `RVFI` | 0 | 1 drives the `rvfi_*` ports; 0 ties them low and builds none of it |
| `TRAP_VECTOR` | `0` | with `CSR = 0`, where every exception goes; unused with `CSR = 1`, where `mtvec` says |

`RESET_VECTOR` and `TRAP_VECTOR` have their bits 1:0 ignored: the pc is
always a multiple of four.

### Ports

Exactly `rv32i`'s, then exactly `rv32imac`'s `rvfi_*` list: `clk`,
`rst_n` (asynchronous, active low), the instruction port (`imem_addr`,
`imem_req`, `imem_ready`, `imem_rdata`), the data port (`dmem_addr`,
`dmem_req`, `dmem_we`, `dmem_be`, `dmem_wdata`, `dmem_ready`,
`dmem_rdata`), `irq_timer`, `irq_software`, `irq_external`, and
`dbg_pc`, `dbg_retire`, `dbg_trap`. `rv32imac`'s `sleep` output is not
here: it is not in `rv32i`'s list.

`dbg_retire` pulses for one clock in the clock after an instruction
retires, with `dbg_pc` its address. `dbg_trap` follows one rule for
every trap, exception or interrupt, with or without CSRs: it pulses for
one clock in the first clock of the fetch of the handler's first
instruction (`imem_req` high, `imem_addr` the handler's address), with
`dbg_pc` the trap's `mepc` — the instruction that trapped, or for an
interrupt the one it was taken before. An interrupt therefore shows as
the `dbg_retire` of the instruction before it and then, the trap's two
passes later, its `dbg_trap`. **Checked**: `traps_csrs_and_interrupts`
and `without_csrs_every_exception_goes_to_the_trap_vector` hold every
pulse to that clock. (Until 2026-12-10 an interrupt pulsed at the first
clock of its trap instead, before the trap was under way; an exception
already pulsed where every trap now does.)

The handshake is `rv32i`'s: a request and its address are held until a
rising edge sees `*_ready`, and that edge is the transfer; addresses are
word aligned; a read is a whole word and `dmem_be` says which lanes a
store writes. The core never asks on both ports in one cycle, so one
memory can serve both, as `examples/soc` shares its ROM between
`rv32i`'s two ports. (That this core runs `examples/soc` was not
checked here.)

## How it works

### The register store

The registers are a RAM of `CHUNK`-bit words, 32 / `CHUNK` words a
register, 64 rows, read on two ports and written on one, a chunk a
clock. Every family measured makes it one block RAM per read port,
written together (`DP16KD`, `SB_RAM40_4K`, `RAMB18E1`); none of it
becomes lookup tables.

| Rows | What |
|---|---|
| 0..31 | x0..x31 |
| 32..35 | with `CSR = 1`, `mscratch`, `mepc`, `mtvec`, `mtval` |
| 36..63 | never written; a port whose read is not wanted reads row 63 |

**Nothing relies on what the RAM holds before it is written**, so it
has no initial contents and a flow that cannot give a RAM any (the ASIC
flow, [`docs/asic.md`](../../../docs/asic.md)) builds the same core:

- x0 is zero in logic. A write to x0 lands in row 0 like any other; a
  read of row 0 is forced to zero after the RAM, on both ports (a
  flip-flop a port remembers that row 0 was asked for).
- A CSR immediate instruction's operand (`CSRRWI` and the rest) is its
  rs1 field, selected a chunk at a time from the instruction register
  as the other immediates are.
- Bits 1:0 of `mtvec` and `mepc` are forced to zero where they are
  read, so they are zero even before anything writes them.
- Every reset value the privileged manual specifies — M mode,
  `mstatus.MIE` and `MPRV` zero, `misa`, `mcause` zero (the value for a
  hart that does not tell resets apart), the pc — is a flip-flop with a
  reset or a constant. x1..x31, `mscratch`, `mtval` and bits 31:2 of
  `mtvec` and `mepc` are whatever the RAM holds until written, which
  both manuals allow.

**Checked**: `garbage_in_the_register_store_changes_nothing` fills the
RAM with every bit set and with random values before reset, and the
programs still give exactly their values (below). Until 2026-12-10 x0
and 32 rows of literals for the CSR immediates were the RAM's initial
contents, and a flow that could not initialise a RAM broke both.

Every other piece of machine state (`mstatus.MIE` and `MPIE`, the three
`mie` bits, the five bits of `mcause` there are) is ten flip-flops.

#### For a bench: the RAM's ports

The RAM's ports are these nets of `rv32i_serial`, kept by name so that
a bench can watch them:

| Net | Width | What |
|---|---|---|
| `rf_ra` | 6 + log2(32 / `CHUNK`) | port a's read address: row, then chunk |
| `rf_rb` | the same | port b's read address |
| `rf_wa` | the same | the write address |
| `rf_we` | 1 | the write enable |
| `rf_wd` | `CHUNK` | the data written |
| `ra_q`, `rb_q` | `CHUNK` each | the data read, a clock after its address |

**No address is ever read on either port in a clock that writes it**,
whether or not the data read is used, so a bench may flag any clock
with `rf_we` high and `rf_wa` equal to `rf_ra` or `rf_rb`. The argument
is in the RTL header ("Register-store collisions"); in short, a read
whose data is not wanted goes to row 63, which nothing writes, and the
reads that are wanted run a chunk ahead of the write in their pass.
**Checked**: every run in `tests/ip_rv32i_serial_smoke.rs` asserts it a
clock at a time, and `the_register_store_never_reads_where_it_writes`
aims at the three cases that used to collide (all on reads whose data
was thrown away): an SLT into one of its own sources, whose bit 0 is
written in the clock after its pass; a byte load from offset 3 into its
own base at `CHUNK = 8`; a shift into its own source by an amount that
runs whole chunks off the end.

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
| `TRAP1` | `mtval` is written (`CSR = 1` only: without CSRs a trap goes straight to `TRAP2`) |
| `TRAP2` | `mepc` is written with the pc while the pc becomes `mtvec`, chunk for chunk; with `CSR = 0` the pc becomes `TRAP_VECTOR` and nothing is written |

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
| load, store, shift by a register | 2N + 4 | 68 | 36 | 20 | 12 |

A trap costs its two passes. An exception found when the instruction is
decoded (an illegal word, ECALL, EBREAK, a misaligned JAL) is the fetch,
one clock and 2N + 2 more before the handler's first fetch: 2N + 4 in
all, 20 at `CHUNK = 4`. One found at the end of `EXEC` (a misaligned
load, store, JALR or taken branch) adds its 2N + 2 to the `EXEC` it
took. An interrupt adds 2N + 2 between the instruction it follows and
the handler's first fetch. With `CSR = 0` (exceptions only) there is no
`TRAP1`, and each exception costs N + 1 clocks less (counted from the
RTL, not measured).
JALR takes two passes with or without CSRs: the first finds whether the
target is aligned, so that a misaligned one can trap before the link is
written (until 2026-12-10, `CSR = 0` took one pass and did not check).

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
| `mtvec` (0x305) | direct mode only: bits 1:0 read zero, written or not |
| `mstatush` (0x310) | zero |
| `mscratch` (0x340), `mtval` (0x343) | whole words |
| `mepc` (0x341) | bits 1:0 read zero, written or not |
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

No CSR, no interrupt (the three inputs are ignored), no MRET and no WFI
are built. What every instruction does is still defined, and it is
this:

| Instruction | With `CSR = 0` |
|---|---|
| every RV32I instruction but ECALL and EBREAK, with a legal encoding and an aligned target or address | as with `CSR = 1` |
| an illegal encoding (the same check as `CSR = 1`'s) | traps |
| every word with the SYSTEM opcode: ECALL, EBREAK, MRET, WFI, the six CSR instructions, and the rest of the opcode | traps |
| a misaligned LW, LH, LHU, SW or SH | traps |
| JAL, JALR, or a taken branch, to an address that is not a multiple of four | traps |
| an untaken branch whose target is misaligned; a JALR whose sum has only bit 0 set (it is cleared) | as with `CSR = 1`: no trap |

A trap here changes nothing but the pc: the instruction writes no
register (a jump does not link), makes no bus access, and the next
fetch is from `TRAP_VECTOR` (bits 1:0 ignored; default 0, which is also
`RESET_VECTOR`'s default, so by default a program that faults starts
again with its registers as they were). Nothing records where the trap
came from — there is no `mepc` — but `dbg_trap` pulses, by the rule
under Ports, with `dbg_pc` the instruction's address. ECALL and EBREAK
are RV32I instructions whose whole effect is a trap to the execution
environment, which is what they do here; MRET, WFI and the CSR
instructions belong to extensions this build does not have, so they are
illegal.

**Checked**: `without_csrs_every_exception_goes_to_the_trap_vector` runs
each case at every width, with and without wait states, and checks
that the trap count, the registers and memory, each `dbg_pc` and the
clock of each `dbg_trap` are as above. Until 2026-12-10 the SYSTEM
opcode retired as a no-op here and the rest was unspecified: a
misaligned JALR, for one, left bit 1 of the pc set while `imem_addr`
dropped it.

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
| ECP5 12F | 1 | 0 | 358 `LUT4` | 11 | 207 | 2 `DP16KD` | 14 |
| | 2 | 0 | 368 | 16 | 206 | 2 | 13 |
| | **4** | **0** | **412** | 14 | 206 | 2 | 12 |
| | 8 | 0 | 534 | 15 | 208 | 2 | 11 |
| | 1 | 1 | 541 | 11 | 233 | 2 | 14 |
| | 2 | 1 | 549 | 16 | 232 | 2 | 12 |
| | **4** | **1** | **587** | 14 | 232 | 2 | 12 |
| | 8 | 1 | 737 | 15 | 234 | 2 | 11 |
| iCE40 UP5K (and HX8K, identical) | 1 | 0 | 369 `SB_LUT4` | 15 | 207 | 2 `SB_RAM40_4K` | 14 |
| | 2 | 0 | 384 | 18 | 206 | 2 | 14 |
| | **4** | **0** | **425** | 17 | 206 | 2 | 13 |
| | 8 | 0 | 541 | 21 | 208 | 2 | 13 |
| | 1 | 1 | 546 | 15 | 233 | 2 | 14 |
| | 2 | 1 | 561 | 18 | 232 | 2 | 13 |
| | **4** | **1** | **597** | 17 | 232 | 2 | 13 |
| | 8 | 1 | 742 | 21 | 234 | 2 | 13 |
| Artix-7 35T | 1 | 0 | 264 `LUT6` | 6 | 205 | 2 `RAMB18E1` | 8 |
| | 2 | 0 | 279 | 5 | 204 | 2 | 8 |
| | **4** | **0** | **333** | 5 | 204 | 2 | 7 |
| | 8 | 0 | 411 | 6 | 206 | 2 | 6 |
| | 1 | 1 | 398 | 6 | 233 | 2 | 8 |
| | 2 | 1 | 410 | 5 | 232 | 2 | 8 |
| | **4** | **1** | **456** | 5 | 232 | 2 | 7 |
| | 8 | 1 | 549 | 6 | 234 | 2 | 7 |

**Correctness before size.** Until 2026-12-10 the `CHUNK = 4` figures
were 351 and 553 `LUT4` (361 and 563 `SB_LUT4`). The changes that took
them to 412 and 587 stopped the core relying on the RAM's initial
contents, defined what `CSR = 0` does with every instruction, and kept
the RAM from being read where it is written. Each piece was measured by
taking it out again and mapping (`CHUNK = 4`, ECP5, `CSR = 0` /
`CSR = 1`; approximate, since the pieces interact):

| Piece | `LUT4` |
|---|---|
| the illegal-instruction check, now built without CSRs too, and the trap to `TRAP_VECTOR` | about 32 / 0 (it was already there with CSRs) |
| x0 forced to zero after the RAM, on both ports | about 11 / 23 (folded into the operand selects, which saved 5 to 7 over masking the data) |
| reading row 63 when a read is not wanted (the collision rule) | about 19 / 14 |
| bits 1:0 of `mtvec` and `mepc` forced to zero on the read, not dropped on the write | 0 / about 11 |
| the CSR immediate from the instruction register, not from literal rows of the RAM | 0 / about 7 |

Read against the target this core was written to — FazyRV at 4 bits a
clock in under 500 lookup tables, **as quoted**, with its register file
in RAM: without CSRs this core is 412 `LUT4` on the ECP5 and 425
`SB_LUT4` on an iCE40, inside it; with the whole machine-mode trap
architecture it is 587 and 597, a sixth over. Before the changes above,
what the CSRs cost was measured the same way at roughly 200 tables: the
CSR instructions about 120, of which the read path of the flip-flop
CSRs is about 40 and their write path about 20; the illegal-instruction
check about 50 — every encoding RV32I leaves undefined has to be
recognised to trap on it, every CSR number this hart does not have
among them; interrupts about 20 and the misaligned-access traps about
20. In the `CSR = 0` core the same method gave the immediate about 80
tables, the shifter about 45 and three carry cells, and the word
capture of a load about 30 (the multiplexers that take a whole word
into a shift register). Those breakdowns were not measured again.

The first version was 356 and 578 `LUT4`. Two changes took it to 351
and 553, each checked against every test below: one shift funnel for
both directions (356 → 342, 578 → 567) and the decode registered at
fetch (342 → 351, 567 → 553; it cost a little without CSRs and saved
more with them, and cut the logic depth from 12 to 10 and from 16 to
13). Many other restructurings were tried and measured — a different
immediate selector, the flip-flop CSRs read through the data register,
a one-hot state, a factored CSR-number decode, a table-driven legality
check, `keep` boundaries — and each came out the same or larger with
this flow's mapper, so none is here.

`CHUNK = 1` is the smallest (358 `LUT4`) and 3.4 times slower than
`CHUNK = 4`; `CHUNK = 8` is 30 per cent larger than 4 without CSRs (26
with) and 1.7 times faster. Most of what grows with the width is
multiplexers, a few a bit: the operand selection, the result selection,
the shift funnel and the immediate's final selection.

Two things not to read into the table. The flip-flops include the
32-bit instruction register, pc, address register, data register and
instruction address (`pc_q`, which is also `dbg_pc`); those are the
bulk of them and cost no table. And none of these builds was placed,
routed or timed: the depth column is lookup-table levels, and nothing
here claims a clock rate. On the ECP5 it counts every cell on the
longest path, carry cells included: 12 at `CHUNK = 4`, with CSRs and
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
answered, both addresses word aligned (`imem_addr` is the pc itself, so
that checks the pc too), and no address of the register store read in
a clock that writes it.

| Test | What runs |
|---|---|
| `alu_results_at_every_width` | every register-register and register-immediate operation over eight operand pairs and six immediates, each register form also into its first and its second source; a write to x0 dropped |
| `shifts_by_every_amount` | SLL, SRL, SRA and the immediate forms by every amount 0..31 over three values, into another register and into each source; register amounts with junk above bit 4 |
| `loads_and_stores_every_width_and_offset` | SB at every offset and SH at both over a word, then LB, LBU, LH, LHU, LW back at every offset, against a byte model in the test; a load into its own base register with a negative offset |
| `branches_jumps_and_links` | the six branches over ten operand pairs, taken and not; a backward loop; JAL; LUI; AUIPC; JALR with bit 0 of its sum set, linking into its own base; a negative JALR offset |
| `a_recursive_function_on_the_stack` | Fibonacci of 12 by the definition, 465 calls through a stack |
| `traps_csrs_and_interrupts` | ECALL, EBREAK, an undefined word, an illegal JALR encoding, misaligned LW, LH, LHU, SW, SH (and the aligned ones that must not trap), misaligned JALR (two ways), JAL and a taken branch, and an untaken misaligned branch that must not trap, each with the `mcause`, `mepc`, `mtval` and `mstatus` the handler logs; every CSR form over `mscratch`; each CSR's read value and writable bits; an unknown CSR and two writes to a read-only one; the three interrupts one at a time and all together, with their priority; WFI woken by a line with interrupts disabled and enabled; a `dbg_trap` pulse for every trap and none more, `dbg_pc` its `mepc` each time |
| `without_csrs_every_exception_goes_to_the_trap_vector` | `CSR = 0`: an illegal word, ECALL, EBREAK, MRET, WFI and four CSR instructions, misaligned LW, LH, LHU, SW, SH, a misaligned JAL, JALR and two taken branches each go to `TRAP_VECTOR` writing no register and no memory, with a `dbg_trap` pulse at the vector's fetch naming each; an untaken misaligned branch, a JALR with bit 0 set and aligned narrow accesses do not trap |
| `garbage_in_the_register_store_changes_nothing` | the RAM filled with ones and with random values before reset, with and without CSRs, with and without RVFI: x0 on both ports, written and read back; the CSR immediates; the reset values of `mstatus`, `mie`, `mcause`; bits 1:0 of `mtvec` and `mepc` before any write; a trap and its MRET; RVFI reporting x0 as zero |
| `the_register_store_never_reads_where_it_writes` | the three cases that used to read the RAM where it was being written (above); every other run checks the same thing a clock at a time |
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

- Nothing on this page covers the official architecture tests
  (`riscv-arch-test`) or compiled C; `tests/ip_rv32i_serial_sw.rs` runs
  both, and says what it covers.
- No formal check.
- No place and route, no timing, no hardware: nothing here says what
  clock the core closes at or that it has run on a part.

## What it does not do

- No M, A, C or any other extension; no U or S mode; no PMP; no
  counters; no vectored `mtvec`; no debug module or trigger.
- No bus error input and so no access faults.
- Misaligned loads and stores trap; they are not emulated.
- No `sleep` output.
- `x1`..`x31`, `mscratch`, `mtval` and bits 31:2 of `mtvec` and `mepc`
  are undefined after reset, power-up included: the RAM has no initial
  contents and a reset does not clear it. Both manuals allow that;
  software writes `mtvec` before anything can trap.
- `RVFI = 1` reads whole registers out of the store asynchronously,
  which no block RAM does: it is for simulation and formal work only.
  Until 2026-12-10 `reticle fpga` refused such a build outright: the
  store, read asynchronously and with initial contents, could become
  neither block RAM nor logic. Without initial contents it is no longer
  refused — **checked**: at `CHUNK = 4`, `CSR = 1` on the ECP5 12F it
  maps the store into 1344 `TRELLIS_DPR16X4` of lookup-table RAM, which
  is a build nobody wants. Do not build `RVFI = 1` for a part.
