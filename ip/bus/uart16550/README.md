# uart16550 — a 16550A-compatible UART

A serial port with the register interface of the NS16550A, which is what
a device tree's `ns16550a` names and what the 8250 driver of Linux and
OpenSBI's `uart8250` drive: the receive and transmit registers behind a
divisor latch, sixteen-byte FIFOs on both sides, five interrupt sources
in the part's priority order, the modem lines and loopback. It is one of
three platform blocks written for a Linux-capable RV64 core, with
[`riscv_clint`](../riscv_clint/README.md) and
[`riscv_plic`](../riscv_plic/README.md).

It was written from the register descriptions of the **PC16550D data
sheet** (National Semiconductor, now Texas Instruments) **as this author
knows them**: the data sheet could not be fetched while this was written
(Texas Instruments' links to it answered 404), so nothing below was
re-read against it, and every statement this page attributes to it is a
recollection to be checked, not a quotation. That is weaker than the
other two platform blocks, whose specifications were read. No other
implementation's source was read. The library's own `uart` was not
reused: its divisor is clocks per bit rather than the part's sixteenths,
it has no 1.5 stop bits, and it carries no per-character error bits for
a FIFO to hold, so the serial engines here are written fresh.

## Registers

Register `r` is at byte `r << REG_SHIFT`, one byte wide, in the lowest
byte of its slot.

| r | DLAB=0 read | DLAB=0 write | DLAB=1 | Reset |
|---|---|---|---|---|
| 0 | RBR | THR | DLL | DLL = `DIV_RESET[7:0]` |
| 1 | IER (bits 3:0) | IER | DLM | IER 0x00, DLM = `DIV_RESET[15:8]` |
| 2 | IIR | FCR | IIR / FCR | IIR 0x01 |
| 3 | LCR | LCR | LCR | 0x00 |
| 4 | MCR (bits 4:0) | MCR | MCR | 0x00 |
| 5 | LSR | ignored | LSR | 0x60 |
| 6 | MSR | ignored | MSR | 0x00 with the modem inputs inactive |
| 7 | SCR | SCR | SCR | 0x00 |

| Parameter | Default | |
|---|---|---|
| `REG_SHIFT` | 0 | registers every byte (0), every two (1) or every four (2): the device tree's `reg-shift` |
| `DIV_RESET` | 1 | the divisor latch out of reset |

| Port | Dir | |
|---|---|---|
| `sin`, `sout` | in, out | the serial line, marking high |
| `cts_n`, `dsr_n`, `ri_n`, `dcd_n` | in | the modem inputs, active low, synchronised here |
| `rts_n`, `dtr_n`, `out1_n`, `out2_n` | out | MCR's bits, active low; all high in loop mode |
| `irq` | out | high while IIR shows an interrupt; **not** gated by OUT2 |

The rate is `clk / (16 * divisor)`, a divisor of 0 counting as 65536. A
device tree for a 50 MHz `clk` and REG_SHIFT 2:

```dts
serial@10000000 {
    compatible = "ns16550a";
    reg = <0x0 0x10000000 0x0 0x20>;
    clock-frequency = <50000000>;
    current-speed = <115200>;
    reg-shift = <2>;
    reg-io-width = <4>;
    interrupts-extended = <&plic 1>;
};
```

With `reg-io-width = <4>` the driver uses 32-bit loads and stores, whose
`be` covers the register's byte; with `<1>` it uses byte accesses, which
work at every stride.

## The bus

The slave port of [`riscv_clint`](../riscv_clint/README.md#the-bus),
with `addr` five bits wide (the 32-byte window of REG_SHIFT 2; fewer bits
are looked at for a smaller stride): the request/ready handshake of
`rv32imac` widened to 64 bits, one wait state on every access.

**`be` qualifies reads here, and must.** Four registers have read side
effects — RBR pops the receive FIFO, IIR clears a THRE interrupt it
shows, LSR clears its error bits, MSR clears its deltas — and a
register's side effect happens only if its byte lane is selected. At
REG_SHIFT 0 all eight registers share a doubleword, so a load presenting
`be = 0xFF` would read all eight and do all four. A core in front of this
block must present a load's byte lanes on `be` as it does a store's. A
64-bit store at REG_SHIFT 0 writes every register its lanes select, in
one access.

## The data sheet, and this block's choices

Behaviour as this author recalls the data sheet describing it (not
re-read in this round, and not measured against a part):

* LCR: word length 5 to 8, one stop bit or two (1.5 for 5-bit words),
  parity enable, even select, stick parity (the complement of EPS sent
  as the parity bit), break, DLAB.
* FCR: bit 0 enables the FIFOs and **must be set for the other bits to
  take**; changing it clears both FIFOs; bits 1 and 2 clear the receive
  and transmit FIFO (not the shift registers); bits 7:6 set the receive
  trigger at 1, 4, 8 or 14. IIR bits 7:6 read 11 with the FIFOs on.
* IIR priority: receiver line status (OE, PE, FE, BI; cleared by reading
  LSR), received data available (cleared when the FIFO drops below the
  trigger), character timeout (cleared by reading RBR), THRE (cleared by
  reading IIR while it is shown, or writing THR), modem status (cleared
  by reading MSR).
* In FIFO mode PE, FE and BI belong to a character and are revealed in
  LSR when that character reaches the top of the FIFO; LSR bit 7 says an
  error character is in the FIFO; OE is set when a character arrives at
  a full FIFO, which keeps what it has. Without FIFOs, OE is set and the
  new character replaces the one held.
* A break — a character time and more of spacing — loads one zero
  character with BI and FE, and the receiver waits for the line to mark
  before the next start bit.
* Loop mode (MCR bit 4): `sout` marks, the transmitter feeds the receiver
  inside the block, the modem outputs go inactive, and MSR's upper bits
  show DTR, RTS, OUT1 and OUT2 as DSR, CTS, RI and DCD.
* MSR's deltas set on any change, TERI on RI's trailing edge only.

This block's own choices, where the data sheet leaves room or where it
was simplified:

* **The character timeout** is four character times of sixteen ticks a
  bit counting start, data, parity and stop (1.5 stop bits counted as
  two), from the last character in or out of the FIFO.
* **LSR bit 7** stays set while any error character is in the FIFO, the
  top one included, and clears when the last one is read.
* **The THRE interrupt** is also raised when IER's ETBEI is set with the
  transmitter's holding register empty. Linux's 8250 start-up checks
  exactly this; `enabling_thre_with_an_empty_holding_register_interrupts`
  pins it.
* **A character starts on a tick**, and the next one starts in the last
  tick of the previous stop time, so every bit is exactly sixteen ticks
  and back-to-back frames have no gap.
* **No DMA mode** (FCR bit 3 is ignored), no TXRDY or RXRDY pins, no
  BAUDOUT, no separate receive clock.
* **`irq` is not gated by OUT2.** A PC board gates INTR with OUT2 outside
  the chip; a device tree platform wires it straight to a PLIC.

## How it was checked

`tests/ip_uart16550.rs`, nine tests on the compiled simulator, listed
with what each proves in the file's header. The serial side is decoded
and driven **in Rust, at the bit period the divisor should give**, not by
the block's own receiver: the transmitter's output is sampled at the
middle of each bit for 8N1, 7E1, 5O1.5, 6-bit with mark parity and 8-bit
with space parity and two stop bits, at both strides, with the frame
period checked; and parity errors, framing errors and a break reach the
receiver as waveforms built bit by bit. The registers, the reset values,
the FIFOs filling and emptying with and without FIFO mode, each error
revealed with its own character, the five interrupts in priority order
with each one's clearing action, and the modem deltas are each a test.

**What that would not catch**: a misreading of the data sheet shared by
the RTL and the tests, which are the same author's; and anything only a
driver shows. Neither Linux's 8250 driver nor OpenSBI's has run against
the block, and nothing has been on a part or a wire.

Two deliberate faults were put in to see the tests fail: even and odd
parity exchanged (two tests failed — the loopback through the block's
own receiver would not have seen it, the Rust decoder did) and 1.5 stop
bits sent as two (one failed).

## Resources

Built through `reticle fpga` on 2026-12-09, behind the four-pin harness
in `fpga/` (inputs out of a shift register, outputs into a register XORed
down to one pin, as `testdata/fpga/rv32imac/`), at `REG_SHIFT = 0`:

```sh
reticle fpga ip/bus/uart16550/fpga/uart16550_harness.v \
    ip/bus/uart16550/rtl/uart16550.v --top uart16550_harness \
    --device xc7a100t-fgg484 --speed-grade 2 --timing-driven --report \
    --constraints ip/bus/uart16550/fpga/harness_fgg484.rcf --bitstream out.bit
```

| Device | LUTs | Flip-flops | Distributed RAM | Carry | Depth | Routed estimate |
|---|---|---|---|---|---|---|
| XC7A100T-FGG484, grade 2 | 379 LUT6 | 390 (234 the block's) | 3 RAM32M, 2 RAM32X1D (the two FIFOs) | 19 CARRY4 | 5 | **4.61 ns** |

The two FIFOs are distributed RAM, as Vivado would map them (their 128 and
176 bits are under its 1024-bit threshold for block RAM). 64 of the
block's flip-flops are `rdata`. The bitstream's 27 118 set bits all
decode back through the database, 0 unexplained, and the arcs they select
are exactly the ones the router chose.

The harness is in the counts: 84 flip-flops of input shift register, 71
of output register and one for `dout`, and the XOR tree. The routed
estimate is the flow's own timer on a placement this flow made; the
bitstream was checked to decode bit for bit and was not loaded into
anything.
