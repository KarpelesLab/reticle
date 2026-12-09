# riscv_plic — the RISC-V platform-level interrupt controller

External interrupts for a RISC-V platform: level-triggered gateways,
priorities, per-context enables and thresholds, and claim / complete, in
the register map a device tree's `riscv,plic0` (and `sifive,plic-1.0.0`)
names, which is the one OpenSBI and Linux drive. It is one of three
platform blocks written for a Linux-capable RV64 core, with
[`riscv_clint`](../riscv_clint/README.md) and
[`uart16550`](../uart16550/README.md).

It was specified from the **RISC-V Platform-Level Interrupt Controller
Specification**, version 1.0.0 (`riscv-plic-spec`, CC-BY-4.0). No other
implementation's source was read.

## Registers

Byte offsets in a 64 MiB window; `i` a source, `c` a context:

| Offset | Register | Reset |
|---|---|---|
| `0x000000 + 4*i` | priority of source `i`, `PRIO_BITS` wide (WARL) | 0 |
| `0x001000 + 4*(i/32)` | pending, bit `i%32`; read only | 0 |
| `0x002000 + 0x80*c + 4*(i/32)` | enables of context `c`, bit `i%32` | 0 |
| `0x200000 + 0x1000*c` | threshold of context `c`, `PRIO_BITS` wide (WARL) | 0 |
| `0x200004 + 0x1000*c` | claim (read) and complete (write) for context `c` | — |

There is no source 0: its priority, pending and enable bits read zero.
Every other offset reads zero and ignores a write. A register is written
a byte lane at a time under `be`.

| Parameter | Default | |
|---|---|---|
| `SOURCES` | 31 | interrupt sources 1 .. `SOURCES`, at most 1023 |
| `PRIO_BITS` | 3 | bits of a priority and of a threshold, 1 to 16 |
| `CONTEXTS` | 2 | contexts; the default is hart 0 in M mode (0) and in S mode (1) |

| Port | Dir | |
|---|---|---|
| `src[SOURCES:1]` | in | `src[i]` is source `i`'s level, high asking; synchronous to `clk` |
| `eip[CONTEXTS]` | out | context `c`'s interrupt: `mip.MEIP` for context 0, `mip.SEIP` for context 1 at the default |

A device tree for the default, with the block at `0x0C00_0000`:

```dts
plic: interrupt-controller@c000000 {
    compatible = "sifive,plic-1.0.0", "riscv,plic0";
    reg = <0x0 0xc000000 0x0 0x4000000>;
    #interrupt-cells = <1>;
    interrupt-controller;
    interrupts-extended = <&cpu0_intc 11>, <&cpu0_intc 9>;
    riscv,ndev = <31>;
};
```

## The bus

The slave port of [`riscv_clint`](../riscv_clint/README.md#the-bus), with
`addr` 26 bits wide: the request/ready handshake of `rv32imac` widened to
64 bits, one wait state on every access, `addr`'s low three bits ignored.

**`be` qualifies reads here, and must.** The claim register has a read
side effect. It is the high half of its context's first doubleword, so a
read claims only when one of `be[7:4]` is set: a 32-bit load of the
threshold (`be = 0x0F`) does not claim, a 32-bit load of the claim
register (`be = 0xF0`) does, and so does a 64-bit load of the doubleword,
which returns the threshold and the claimed ID together. A core that
presents `be = 0xFF` on every load would claim whenever it read a
threshold.

## What the specification says, and what this block chose

Quoted from the PLIC specification, and held by the tests to this
block's reading of it:

* "A priority value of 0 is reserved to mean 'never interrupt'"; ties
  between equal priorities go to the lower ID; priority registers "should
  be WARL".
* "The PLIC will mask all PLIC interrupts of a priority less than or equal
  to `threshold`."
* A level-triggered gateway "will not forward an additional interrupt
  request until it" receives the completion; a level still high then
  forwards a new request.
* A claim returns the highest-priority pending interrupt's ID, "an ID of
  zero, if there were no pending interrupts", and "will also atomically
  clear the corresponding pending bit".
* "The PLIC does not check whether the completion ID is the same as the
  last claim ID for that target. If the completion ID does not match an
  interrupt source that is currently enabled for the target, the
  completion is silently ignored."
* Bit 0 of the pending word, the non-existent source 0, "is hardwired to
  zero".

Not in the specification, and this block's choice:

* **Pending is read only.** The document describes clearing a pending bit
  only through a claim and says nothing about writing one; a write here
  is ignored.
* **Level-triggered only.** No edge-triggered gateways.
* **The claim is computed every clock, into a register.** For each
  context a tree of comparisons, `log2(SOURCES + 1)` levels deep, finds
  the pending, enabled source of highest priority, and only the root is
  compared with the threshold — if the highest does not exceed it, none
  does, so that is the same rule with one comparator instead of one a
  source. `eip` is that register being non-zero. A claim read
  returns the register. It is one clock behind the state it came from,
  and no access can see that: the port performs an access at most every
  second clock, and the clock between refreshes it. A source that rises
  is seen by `eip` two clocks later (the gateway, then the register).
* **Completion through a context the source is not enabled for is
  ignored**, as quoted; completion of a source not in flight does
  nothing.

## How it was checked

`tests/ip_riscv_plic.rs`, nine tests on the compiled simulator, listed
with what each proves in the file's header: reset values and holes;
every register read back, WARL widths, byte lanes, and the second word of
pending and of the enables on a 40-source instance; claims in priority
order with a tie and a priority-0 source never claimed; the threshold's
`<=`; a claim of 0 with nothing pending, with nothing enabled, and after
the last claim; both contexts with different enables and thresholds and a
source enabled for both; the gateway's flight; a 32-bit threshold read
that does not claim against a 64-bit read that does; and a random walk of
3000 accesses and source changes on both contexts against a model of the
claim rule written in the test.

**What that would not catch**: a misreading of the specification shared
by the RTL, the tests and the model, which are the same author's; and
anything only software shows. No OpenSBI or Linux driver has run against
the block.

Two deliberate faults were put in to see the tests fail: a tie going to
the higher ID (two tests failed) and `>=` against the threshold (three
failed).

## Resources

Built through `reticle fpga` on 2026-12-09, behind the four-pin harness
in `fpga/` (inputs out of a shift register, outputs into a register XORed
down to one pin, as `testdata/fpga/rv32imac/`), at the defaults:

```sh
reticle fpga ip/bus/riscv_plic/fpga/riscv_plic_harness.v \
    ip/bus/riscv_plic/rtl/riscv_plic.v --top riscv_plic_harness \
    --device xc7a100t-fgg484 --speed-grade 2 --timing-driven --report \
    --constraints ip/bus/riscv_plic/fpga/harness_fgg484.rcf --bitstream out.bit
```

| Device | LUTs | Flip-flops | Distributed RAM | Carry | Depth | Routed estimate |
|---|---|---|---|---|---|---|
| XC7A100T-FGG484, grade 2 | 1635 LUT6, 32 MUXF7, 14 MUXF8 | 497 (298 the block's) | 0 | 18 CARRY4 | 8 | **6.73 ns** |

The block's own 298 flip-flops are 31 three-bit priorities, the pending
and in-flight bits, 62 enable bits, two thresholds, two five-bit claim
registers, `rdata` and `ready`. **Most of the lookup tables are the two
claim trees**: mapped for an iCE40 (no place and route), taking the trees
out of an earlier version of this block took 1872 LUT4 down to 826, and
moving the threshold compare from every leaf to the root (the version
measured above) took the whole block from 1872 to 1650. A tree costs per
context, so a platform with more harts pays for it per hart and mode. The
bitstream's 87 708 set bits all decode back through the database, 0
unexplained, and the arcs they select are exactly the ones the router
chose.

The harness is in the counts: 131 flip-flops of input shift register, 67
of output register and one for `dout`, and the XOR tree. The routed
estimate is the flow's own timer on a placement this flow made; the
bitstream was checked to decode bit for bit and was not loaded into
anything.

## What is not here

* No edge-triggered sources, no writable pending bits.
* `src` is not synchronised; a source from another clock domain, or a
  pin, needs `ip/util/cdc_sync` in front of it.
* The cost of the read path grows with `SOURCES * CONTEXTS`: every
  enable bit is a term of the read multiplexer.
