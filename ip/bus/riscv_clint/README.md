# riscv_clint — the RISC-V core-local interruptor

The machine timer and the machine software interrupt of a RISC-V
platform, in the layout a device tree's `riscv,clint0` (also
`sifive,clint0`) names: one ACLINT MSWI device at offset 0 and one ACLINT
MTIMER device beside it, which is the layout OpenSBI and Linux drive. It
is one of three platform blocks written for a Linux-capable RV64 core,
with [`riscv_plic`](../riscv_plic/README.md) and
[`uart16550`](../uart16550/README.md).

It was specified from the **RISC-V Advanced Core Local Interruptor
Specification**, version 1.0-rc4 of 10 January 2022 (`riscv-aclint`,
CC-BY-4.0). No other implementation's source was read.

## Registers

Byte offsets in a 64 KiB window, for harts `h` = 0 .. `HARTS`-1:

| Offset | Register | Width | Reset |
|---|---|---|---|
| `0x0000 + 4*h` | `msip[h]` | 32, bit 0 only | 0 |
| `0x4000 + 8*h` | `mtimecmp[h]` | 64 | all ones |
| `0xBFF8` | `mtime` | 64 | 0 |

Every other offset reads zero and ignores a write. A register is written
a byte lane at a time under `be`, so a 32-bit store writes one half of a
64-bit register and a 64-bit store writes all of it in one clock.

| Parameter | Default | |
|---|---|---|
| `HARTS` | 1 | harts served, 1 to 4095 (4095 compare registers end at `0xBFF0`) |

| Port | Dir | |
|---|---|---|
| `tick` | in | the timebase: `mtime` counts the clocks in which it is high |
| `msip[HARTS]` | out | each hart's machine software interrupt, `mip.MSIP` |
| `mtip[HARTS]` | out | each hart's machine timer interrupt, `mip.MTIP`: `mtime >= mtimecmp[h]`, unsigned, registered |
| `mtime_o[64]` | out | the counter, for every hart's `time` CSR |

A device tree for one hart, with the block at `0x0200_0000` and `tick`
pulsed at 1 MHz:

```dts
cpus { timebase-frequency = <1000000>; };
clint@2000000 {
    compatible = "sifive,clint0", "riscv,clint0";
    reg = <0x0 0x2000000 0x0 0x10000>;
    interrupts-extended = <&cpu0_intc 3>, <&cpu0_intc 7>;
};
```

## The bus

The same slave port on all three platform blocks: the request/ready
handshake of `rv32imac` ([its README](../../cpu/rv32imac/README.md), "The
bus"), widened to 64 bits.

| Port | Dir | |
|---|---|---|
| `req` | in | an access is wanted; held, with everything below, until an edge sees `ready` |
| `we` | in | a write |
| `addr[16]` | in | the byte address in the block's window; bits 2:0 are ignored |
| `wdata[64]` | in | the store data, in its byte lanes |
| `be[8]` | in | the byte lanes of the doubleword the access is for |
| `rdata[64]` | out | the doubleword read, valid while `ready` is high |
| `ready` | out | the next edge is the transfer |

**One wait state, always.** The edge that sees `req` with `ready` low
performs the access — the write, or the read into `rdata` — and raises
`ready`; the next edge is the transfer, and `ready` falls with it. So an
access is two clocks, back-to-back accesses are possible, and nothing is
combinational from the request to `rdata` or `ready`. A master that
expects `rdata` in the clock of the request (as `rv32imac`'s fetch from a
memory with no clocked read does) is not what this port is for; every
load from a device register costs one wait state.

**`be` is meaningful for reads.** `rv32imac`'s data port presents a whole
word on a load and `be` only on stores. Nothing in this block has a read
side effect, so here it does not matter; in `riscv_plic` (a claim) and
`uart16550` (four registers) it does, and the core in front of them must
present the load's byte lanes on `be` as it does a store's — 0x0F for a
32-bit load of a low word, 0xF0 for a high one.

## What the document says, and what this block chose

Quoted from the ACLINT document, and held by the tests to this block's
reading of it:

* MSIP: "Each MSIP register is a 32-bit wide WARL register where the
  upper 31 bits are wired to zero", cleared to zero on reset.
* MTIME "is cleared to zero" on reset; MTIMECMP is "in unknown state".
* The timer interrupt "is pending whenever MTIME is greater than or equal
  to the value in the corresponding MTIMECMP register". The ACLINT
  document does not say "unsigned"; the privileged manual (machine.tex,
  "Machine Timer Registers", in the copy `reticle fetch` caches) does:
  "treating the values as unsigned integers". It also says that "for
  RV64, naturally aligned 64-bit memory accesses to the `mtime` and
  `mtimecmp` registers are additionally supported and are atomic", which
  a 64-bit store here is.
* A SiFive CLINT "can be logically seen as one MSWI device and one MTIMER
  device placed next to each other": MSWI at `0x0000`–`0x3FFF`, MTIMER at
  `0x4000`–`0xBFFF`.

Not in the ACLINT document, and this block's choice:

* **`mtime` at `0xBFF8`.** ACLINT gives an MTIMER two separate bases, one
  for MTIME and one for the compare registers. The single-window SiFive
  layout puts MTIME at the window's last doubleword, `0x4000 + 0x7FF8`,
  which is the offset OpenSBI's and Linux's `riscv,clint0` support
  expect. That expectation is quoted, not checked: no driver has run
  against this block.
* **`mtimecmp` resets to all ones**, not to an unknown value, so that no
  timer interrupt is pending out of reset before software writes one.
* **A write to `mtime` in a ticked clock** takes the written bytes and
  drops that tick.
* **`mtip` is registered**: it follows a write to either register, and
  the count, one clock later.
* **Two 32-bit stores to `mtimecmp` are two writes**, and between them
  the register holds a value nobody meant. That is the hardware every
  CLINT presents to an RV32 hart; the privileged manual's sample code is
  to store all ones into the low half ("No smaller than old value"), then
  the high half, then the low half, and `a_two_halves_mtimecmp_write_races_and_the_three_store_sequence_does_not`
  shows both the race and that answer on this block. An RV64 hart stores
  the doubleword in one access and never sees it.

## How it was checked

`tests/ip_riscv_clint.rs`, eight tests on the compiled simulator, each
listed with what it proves in the file's header: the reset values and the
holes; every register by halves, by bytes and whole; msip's single bit;
the count against an irregular `tick`; `mtip` clock by clock across the
carry out of the low half and against compare values whose halves
disagree with `mtime`'s in both directions; the two-halves race and the
three-store sequence; a torn high/low read of `mtime` across the carry;
three harts with three compares.

**What that would not catch**: a misreading of the ACLINT document shared
by the RTL and the tests, which are the same author's; and anything that
only a core shows — the `time` CSR, `mip`, OpenSBI's timer code. The
block has not been under software.

Two deliberate faults were put in to see the tests fail: `mtime > cmp`
for `>=` (two tests failed) and msip written without its byte lane (one
failed).

## Resources

Built through `reticle fpga` on 2026-12-09, behind the four-pin harness
in `fpga/` (inputs out of a shift register, outputs into a register XORed
down to one pin, as `testdata/fpga/rv32imac/`), at the default
`HARTS = 1`:

```sh
reticle fpga ip/bus/riscv_clint/fpga/riscv_clint_harness.v \
    ip/bus/riscv_clint/rtl/riscv_clint.v --top riscv_clint_harness \
    --device xc7a100t-fgg484 --speed-grade 2 --timing-driven --report \
    --constraints ip/bus/riscv_clint/fpga/harness_fgg484.rcf --bitstream out.bit
```

| Device | LUTs | Flip-flops | Distributed RAM | Carry | Depth | Routed estimate |
|---|---|---|---|---|---|---|
| XC7A100T-FGG484, grade 2 | 367 LUT6 | 418 (195 the block's) | 0 | 24 CARRY4 | 3 | **3.76 ns** |

The block's own 195 flip-flops are `mtime` and `mtimecmp` (64 each),
`rdata` (64), `msip`, `mtip` and `ready`. The carry chains are `mtime`'s
increment (16 CARRY4) and the compare (8). The bitstream's 27 290 set
bits all decode back through the database, 0 unexplained, and the arcs
they select are exactly the ones the router chose.

The harness is in the counts: 91 flip-flops of input shift register, 131
of output register and one for `dout`, and the XOR tree. The routed
estimate is the flow's own timer, with a delay model fitted to Vivado's,
on a placement this flow made; the bitstream was checked to decode bit
for bit and was not loaded into anything.

## What is not here

* No ACLINT SSWI (supervisor software interrupts); Linux in S mode gets
  its IPIs through the SBI, which OpenSBI does with `msip`.
* One MTIMER, one `mtime`: no multi-MTIMER synchronisation.
* `tick` is a clock enable in `clk`'s domain. A timebase from another
  clock must be crossed into this one first (one pulse per tick, as
  `ip/util/cdc_pulse` does).
