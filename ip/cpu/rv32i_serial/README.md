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
| ECP5 45F, as its own top | 2041 `LUT4`, `REGFILE_BRAM=1` | **425 `LUT4`** (`CSR = 0`), **598** (`CSR = 1`) | 3088 `LUT4`, smallest build |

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
| `EXEC2` | a branch's next pc, taken or not; JALR's link and target, once `EXEC` has seen that the target is aligned; a register shift's result, its amount read in `EXEC`. A taken branch to a misaligned target traps at this pass's prime instead, from the comparison `EXEC` registered, and that clock becomes the trap pass's prime |
| `MEM` | `dmem_req` until `dmem_ready`; a load's word is captured whole |
| `LOAD` | a load's value, or a CSR's old value, into rd, placed by the byte offset and extended; the pc advances |
| `TRAP1` | `mtval` is written (`CSR = 1` only: without CSRs a trap goes straight to `TRAP2`) |
| `TRAP2` | `mepc` is written with the pc while the pc becomes `mtvec`, chunk for chunk; with `CSR = 0` the pc becomes `TRAP_VECTOR` and nothing is written |

The pc, the address register, the data register and the immediate are
shift registers; the immediate is taken whole from the instruction
register at every pass's prime, so the ALU's operand is a flip-flop.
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
load, store or JALR) adds its 2N + 2 to the `EXEC` it took. A taken
branch to a misaligned target is found at `EXEC2`'s prime, which then
serves as the trap's first prime, so it costs the same: 3N + 4 from the
branch's fetch to the handler's, 2N + 3 without CSRs (**checked** by
`misaligned_branches_trap_only_when_taken`, at every width; until
2026-12-10 it was found at `EXEC`'s last step, in the same clocks). An
interrupt adds 2N + 2 between the instruction it follows and the
handler's first fetch. With `CSR = 0` (exceptions only) there is no
`TRAP1`, and each exception costs N + 1 clocks less: N + 3 from the
fetch of one found at decode to the handler's (11 at `CHUNK = 4`), and
2N + 3 for one found later, a misaligned load, store, JALR or taken
branch (19). **Checked**: `every_trap_takes_the_clocks_the_readme_gives`
holds every kind — an illegal word, each SYSTEM word, ECALL, EBREAK, a
misaligned JAL, LW, LH, LHU, SW, SH, JALR and two taken branches — to
these figures and to the `CSR = 1` ones above, at every width. Until
2026-12-10 the `CSR = 0` figures were counted from the RTL and, like
the `CSR = 1` ones, measured only for the misaligned branch; the count
was right.
JALR takes two passes with or without CSRs: the first finds whether the
target is aligned, so that a misaligned one can trap before the link is
written (until 2026-12-10, `CSR = 0` took one pass and did not check).

On the generated programs it was first run on (113 281 instructions,
traps and handlers included; "Before these were committed", below),
with no wait states, the core averaged 57.4 clocks an instruction at
`CHUNK = 1`, 30.2 at 2, **16.6 at 4** (1 879 274 clocks) and 9.8 at 8.
On compiled C (`tests/ip_rv32i_serial_sw.rs`, which prints and does
not assert them) it averages 38 to 47 clocks at `CHUNK = 1`, 11.5 to
13.7 at 4 and 7.0 to 8.2 at 8, measured 2026-12-10.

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

With `RVFI = 1` a trap here has one record, and it says what happened
without inventing state the build does not have: `rvfi_trap` set,
`rvfi_insn` and `rvfi_pc_rdata` the instruction (the same address
`dbg_pc` gives at the `dbg_trap` pulse), `rvfi_pc_wdata` `TRAP_VECTOR`,
no destination (`rd_addr` and `rd_wdata` zero), no memory access (both
masks zero, and the address and data with them), and the sources a
legal encoding reads with their values — rs1 for a load or JALR, rs1
and rs2 for a store or branch, none for a JAL or an illegal word, which
here includes every SYSTEM word: what the `CSR = 1` record of the same
trap names. The next record, the handler's first
instruction, has `rvfi_intr` set. **The four `rvfi_csr_*_wdata` ports
are zero on every record**, a trap's included: there are no CSRs to
report. A trace checker reads a `CSR = 0` trap from `rvfi_trap`,
`pc_rdata` and `pc_wdata`, not from `mepc`. (`rv32imac`'s list, which
these ports follow, has no CSR masks to say "not written" with, so zero
is the only way to say "not there"; it is also what both cores drive
when the ports are not built.) **Checked**:
`without_csrs_every_trap_record_says_the_same_thing`, every kind of trap
at every width, with and without wait states. Until 2026-12-10
`rvfi_csr_mstatus_wdata` read 0x1800 here, the constant MPP of a
`mstatus` this build does not have, beside an `mepc`, `mcause` and
`mtval` of zero, and the test failed on that core.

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
| ECP5 12F | 1 | 0 | 363 `LUT4` | 11 | 239 | 2 `DP16KD` | 10 |
| | 2 | 0 | 379 | 16 | 238 | 2 | 9 |
| | **4** | **0** | **425** | 14 | 238 | 2 | 9 |
| | 8 | 0 | 541 | 15 | 240 | 2 | 9 |
| | 1 | 1 | 547 | 11 | 265 | 2 | 11 |
| | 2 | 1 | 551 | 16 | 264 | 2 | 9 |
| | **4** | **1** | **598** | 14 | 264 | 2 | 9 |
| | 8 | 1 | 731 | 15 | 266 | 2 | 9 |
| iCE40 UP5K (and HX8K, identical) | 1 | 0 | 374 `SB_LUT4` | 15 | 239 | 2 `SB_RAM40_4K` | 10 |
| | 2 | 0 | 393 | 18 | 238 | 2 | 10 |
| | **4** | **0** | **436** | 17 | 238 | 2 | 10 |
| | 8 | 0 | 545 | 21 | 240 | 2 | 10 |
| | 1 | 1 | 553 | 15 | 265 | 2 | 11 |
| | 2 | 1 | 562 | 18 | 264 | 2 | 10 |
| | **4** | **1** | **609** | 17 | 264 | 2 | 10 |
| | 8 | 1 | 734 | 21 | 266 | 2 | 10 |
| Artix-7 35T | 1 | 0 | 257 `LUT6` | 6 | 237 | 2 `RAMB18E1` | 6 |
| | 2 | 0 | 272 | 5 | 236 | 2 | 6 |
| | **4** | **0** | **317** | 5 | 236 | 2 | 6 |
| | 8 | 0 | 411 | 6 | 238 | 2 | 6 |
| | 1 | 1 | 395 | 6 | 265 | 2 | 6 |
| | 2 | 1 | 400 | 5 | 264 | 2 | 6 |
| | **4** | **1** | **449** | 5 | 264 | 2 | 6 |
| | 8 | 1 | 539 | 6 | 266 | 2 | 6 |

**Correctness before size.** Until 2026-12-10 the `CHUNK = 4` figures
were 351 and 553 `LUT4` (361 and 563 `SB_LUT4`). The changes that took
them to 412 and 587 (and then to 425 and 598, below, for the clock) stopped the core relying on the RAM's initial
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

**For the clock**, afterwards (2026-12-10), two changes measured on
`examples/rv32_mcu` (below) and against every test: the misaligned-branch
trap decided at `EXEC2`'s prime from the registered comparison, not at
`EXEC`'s last step from the adder's (412 / 585, saving 0 / 2), and the
immediate in a 32-bit shift register loaded at each pass's prime rather
than selected by step (425 / 598: 13 tables and 32 flip-flops). Together
they took the depth from 12 to 9 on the ECP5 at `CHUNK = 4`. A third,
folding the CSR immediate into that register and zeroing it in passes
that take none, so that the ALU's second operand loses a select, was
measured over four placement seeds, came out slower on the iCE40, and
is not here.

Read against the target this core was written to — FazyRV at 4 bits a
clock in under 500 lookup tables, **as quoted**, with its register file
in RAM: without CSRs this core is 425 `LUT4` on the ECP5 and 436
`SB_LUT4` on an iCE40, inside it; with the whole machine-mode trap
architecture it is 598 and 609, a fifth over. Before the changes above,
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

`CHUNK = 1` is the smallest (363 `LUT4`) and 3.4 times slower than
`CHUNK = 4`; `CHUNK = 8` is 27 per cent larger than 4 without CSRs (22
with) and 1.7 times faster. Most of what grows with the width is
multiplexers, a few a bit: the operand selection, the result selection,
the shift funnel and the immediate's final selection.

Two things not to read into the table. The flip-flops include the
32-bit instruction register, pc, address register, data register,
immediate and instruction address (`pc_q`, which is also `dbg_pc`);
those are the bulk of them and cost no table. And none of these builds
was placed, routed or timed: the depth column is lookup-table levels.
On the ECP5 it counts every cell on the longest path, carry cells
included: 9 at `CHUNK = 4`, with CSRs and without.

### The clock it runs at

The core was placed, routed and timed inside `examples/rv32_mcu`
(`rv32i_serial_mcu` around it, `CHUNK = 4`, the MCU on the board's
clock); [the MCU's README](../rv32i_serial_mcu/README.md) §3 has the
table, and `tests/rv32i_serial_timing.rs` holds it. Measured
2026-12-10, `CSR = 1`: an Artix-7 grade 1 at **8.43 ns** (routed, delays
fitted to Vivado's timer: an estimate, not a part), an iCE40 HX8K at
**52.0 MHz** and an UP5K at **17.9 MHz** (the bitstream, IceStorm's slow
corner), an ECP5 at **9 levels** and no time (Reticle has no delay model
for it). The latest path on the iCE40s ends at the register store's
write data, and on the Artix-7 (listed at a tighter constraint, so that
the analysis names it) runs from one copy of the store's read port
through the operand selection, the adder and the result selection to
the store's write port: the store's own read-to-write path, which a
block RAM's clock-to-out starts. Before the two changes above it was
8.36 ns, 44.6 and 16.7 MHz and 12 levels, on a path from `state`
through the immediate's step multiplexer, the adder, the branch
condition and the misaligned-branch check into `state`'s enable. On the
Artix-7 the placement seed moves the figure as much as those changes
did: 8.27 to 9.20 ns over four seeds before, 7.97 to 8.43 after.

## How it was checked

Four committed test files, each run at every width. The first is the
author's directed programs; the other three are the layers every core
in this library is held to, as `rv32imac` is: the instruction-set
model, the official architecture tests, and compiled C. Their headers
are the exact claims; this is the summary. Every figure below was
measured on 2026-12-10 by running the tests, unless it says *quoted*.

### Directed programs — `tests/ip_rv32i_serial_smoke.rs`

Hand-assembled programs (the encoders of `tests/rv32i_asm`) run on the
core in the compiled simulator, at `CHUNK` 1, 2, 4 and 8, each with no
wait states and with up to three on both ports, and what they leave in
memory compared with values the test computes itself. Every run also
checks the bus contract a cycle at a time: no request withdrawn, none
moved while it waits or when it is answered, both addresses word
aligned (`imem_addr` is the pc itself, so that checks the pc too), and
no address of the register store read in a clock that writes it.

| Test | What runs |
|---|---|
| `alu_results_at_every_width` | every register-register and register-immediate operation over eight operand pairs and six immediates, each register form also into its first and its second source; a write to x0 dropped |
| `shifts_by_every_amount` | SLL, SRL, SRA and the immediate forms by every amount 0..31 over three values, into another register and into each source; register amounts with junk above bit 4 |
| `loads_and_stores_every_width_and_offset` | SB at every offset and SH at both over a word, then LB, LBU, LH, LHU, LW back at every offset, against a byte model in the test; a load into its own base register with a negative offset |
| `branches_jumps_and_links` | the six branches over ten operand pairs, taken and not; a backward loop; JAL; LUI; AUIPC; JALR with bit 0 of its sum set, linking into its own base; a negative JALR offset |
| `a_recursive_function_on_the_stack` | Fibonacci of 12 by the definition, 465 calls through a stack |
| `traps_csrs_and_interrupts` | ECALL, EBREAK, an undefined word, an illegal JALR encoding, misaligned LW, LH, LHU, SW, SH (and the aligned ones that must not trap), misaligned JALR (two ways), JAL and a taken branch, and an untaken misaligned branch that must not trap, each with the `mcause`, `mepc`, `mtval` and `mstatus` the handler logs; every CSR form over `mscratch`; each CSR's read value and writable bits; an unknown CSR and two writes to a read-only one; the three interrupts one at a time and all together, with their priority; WFI woken by a line with interrupts disabled and enabled; a `dbg_trap` pulse for every trap and none more, `dbg_pc` its `mepc` each time |
| `without_csrs_every_exception_goes_to_the_trap_vector` | `CSR = 0`: an illegal word, ECALL, EBREAK, MRET, WFI and four CSR instructions, misaligned LW, LH, LHU, SW, SH, a misaligned JAL, JALR and two taken branches each go to `TRAP_VECTOR` writing no register and no memory, with a `dbg_trap` pulse at the vector's fetch naming each; an untaken misaligned branch, a JALR with bit 0 set and aligned narrow accesses do not trap |
| `misaligned_branches_trap_only_when_taken` | all six branches to misaligned targets (offsets 6, -2, 10, -6, 2) over six operand pairs that make each go both ways, with and without CSRs: a trap exactly when taken, with `mcause` 0, `mepc` the branch and `mtval` the target (or to `TRAP_VECTOR`), `dbg_trap` at the handler's fetch naming the branch, the program going on after the branch either way, and 3N + 4 clocks (2N + 3 without CSRs) from the branch's fetch to the handler's |
| `garbage_in_the_register_store_changes_nothing` | the RAM filled with ones and with random values before reset, with and without CSRs, with and without RVFI: x0 on both ports, written and read back; the CSR immediates; the reset values of `mstatus`, `mie`, `mcause`; bits 1:0 of `mtvec` and `mepc` before any write; a trap and its MRET; RVFI reporting x0 as zero |
| `the_register_store_never_reads_where_it_writes` | the three cases that used to read the RAM where it was being written (above); every other run checks the same thing a clock at a time |
| `cycles_per_instruction_class` | the table above, at every width, with and without CSRs |
| `every_trap_takes_the_clocks_the_readme_gives` | every kind of exception (an illegal word, ECALL, EBREAK, every other SYSTEM word without CSRs, misaligned JAL, LW, LH, LHU, SW, SH, JALR, two taken branches), with and without CSRs: the clocks from its fetch to the handler's, as "Clocks an instruction" gives them, at every width |
| `without_csrs_every_trap_record_says_the_same_thing` | `CSR = 0`, `RVFI = 1`: each of those traps' record has the form "Without CSRs" gives, the next record is marked as the handler's first, and every record reports the four CSRs as zero |

**What these would catch**: a wrong result in any instruction they
execute, at any width, in place or not; a trap with the wrong cause,
address or value, or one too many; a wait state that changes a result.
`misaligned_branches_trap_only_when_taken` was written when the trap
moved from `EXEC`'s last step to `EXEC2`'s prime: it passes on the core
before and after the move, and fails on each of four faults planted in
the RTL — the trap taken when the branch is not, never taken, a clock
late, and with the wrong `mcause`. **What they would not**: anything the
programs do not do. The operand tables are small and the programs were
written by the person who wrote the core, so a misreading of the manual
made twice would pass. The illegal-JALR case is there because generated
programs found that `mtval` lost bit 0 of such an instruction and these
did not; with the fault planted back, the test fails.

### The instruction-set model — `tests/ip_rv32i_serial.rs`

The core, built with `RVFI = 1`, retires programs from
`tools/rv32imac_gen.py` and is compared record for record with
`tools/rv32imac_model.py` (configuration `""`: RV32I, M mode): pc,
instruction, next pc, trap and handler flags, mode, both source
registers and values, the destination and its value, the memory access,
and `mstatus`, `mepc`, `mcause` and `mtval` after each instruction, at
every width, with no wait states and with random ones on both ports;
the `dbg_*` ports against the same trace. The corpus is committed under
`testdata/ip/rv32i_serial/` (18 programs), and a test holds it to what
the generator and the model write today. On top of the comparison:

- **a coverage list** (`tests/rv32i_serial_bench/coverage.rs`), 629
  items, every one hit: every instruction, every trap cause by each of
  its sources and the three interrupts, every CSR form on every CSR the
  core has, thirty CSRs neither hart has, shift amounts 0 and 31, x0 as
  each class's destination, a source that is the destination, operands
  where signed and unsigned order disagree, every load and store width
  at every byte offset;
- **every CSR number**, all 4096, read and written at each width, trapping
  exactly as this page's list and the manual's read-only convention say
  (held to the README, not the model, since the model has the counters);
- **interrupts**: at random clocks, held or dropped or raised only
  while an access waits, the core retires outside the handler exactly
  what the model retires with no interrupt at all, and at every
  instruction boundary takes one exactly when an enabled line is up;
  and a line raised at every clock around each of eighteen exceptions,
  so that one arriving as an exception is found is taken after it;
- **the register RAM collision rule**, checked at every clock of every
  corpus run on the nets this page names: no address read as it is
  written, with no exceptions listed;
- **21 planted faults**, one-line mutations of the RTL (a carry, a
  comparison's signedness, a decode hole, a byte lane, a WARL bit, a
  trap's cause and value, the misaligned-branch condition, an
  interrupt's priority and gating, among them), each of which some
  corpus program catches, and the unmodified core caught by none.

**What this would catch** that the directed tests would not: decode
slips in either party (the model matches (mask, match) pairs, the core
decodes fields), an interrupt at the wrong boundary, any RVFI field
wrong. **What it would not**: a misreading the model and this core
share. The model was written for `rv32imac`, not for this core, which
helps; but where the manuals leave a choice (what `mtval` gets, which
CSRs exist, WARL fields) this core was made to choose as the model
does, so agreement there proves nothing about the manuals.

### The architecture tests and compiled C — `tests/ip_rv32i_serial_sw.rs`

- **`riscv-arch-test` 2.7.4**: `rv32i_m/I`, 38 tests, and
  `rv32i_m/privilege`, 16 tests, at each width against memories that
  answer at once, and again at `CHUNK` 2 and 4 with up to three random
  wait states on both ports (seeded per test and width, the bus contract
  checked at every clock) — 228 and 96 runs, every one leaving the
  expected signature. The wait-state runs were added on 2026-12-10;
  with a fault planted that lets `MEM` end without `dmem_ready`, all 64
  runs without wait states still passed and all 32 privilege runs with
  them failed. The `I` signatures are the ones
  **the suite ships**, produced upstream by the Sail model or Spike, so
  independent of anything here. Eight of the privilege tests — the
  misaligned BEQ, BNE, BLT, BGE, BLTU, BGEU, JAL and JALR — are compared
  with `tools/rv32imac_model.py`'s signature instead, because the suite
  ships theirs for a hart with C, where those jumps do not trap; those
  eight are not independent of the model layer. The suite is other
  people's work (BSD-3-Clause), fetched into a cache and never
  committed; without it the tests pass saying they skipped, so **a
  green run may have skipped them** — the line each prints says which.
- **Compiled C**: four programs (`tests/rv32imac_bench/c/`: `crc`,
  `sort`, `kernels`, `divide`) built for plain RV32I print exactly what
  the same sources print built for the host — at every width, `divide`
  (a million instructions) at `CHUNK = 4` only; `kernels` again at every
  width with up to two random wait states, and `crc` and `sort` at
  `CHUNK` 2 and 4 with up to three. A third opinion that
  involves neither the model nor the suite.

**What these would catch**: a misreading of the manual the model's
author shared (for `I` and the independent half of `privilege`), and
what a compiler actually emits. **What they would not**: anything that
does not reach a signature or a printed line — timing, a spurious write
later overwritten, most privileged state; the suite at this version has
no Zicsr and no interrupt tests for RV32, which rest on the model layer
alone.

### Before these were committed

During development the core was also run, on a scratch harness with a
patched copy of the model, over 26 generated programs (113 281 records,
4 673 traps) and 3 interrupt programs (5 136 interrupts) at every width;
that is what first found the illegal-JALR `mtval` fault. The harness is
not in the repository: the model layer above replaced it.

### Not done

- No formal check.
- No hardware: nothing here has run on a part. The clock figures under
  "The clock it runs at" are a routed estimate (Artix-7), a slow-corner
  analysis of the bitstream (iCE40) and a level count (ECP5).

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
