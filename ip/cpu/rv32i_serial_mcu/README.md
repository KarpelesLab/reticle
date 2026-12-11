# A RISC-V microcontroller to drop into a design you already have

`rv32i_serial_mcu` is the smallest useful thing that turns "my FPGA design
needs a little software" into one instance: `rv32i_serial`, the
chunk-serial RV32I core, one RAM holding
the program and its data, and four cheap peripherals, behind ports that
need no glue. Its payload bus reaches the host design's own registers, so
firmware can drive the design it sits in rather than only blink LEDs.

The firmware is C, built by clang and ld.lld — **no RISC-V GCC** — into a
hex file the RAM loads with `$readmemh` when the FPGA is configured.

- §1 the instance, and what each port is for
- §2 the memory map and the registers
- §3 timing, and why every answer comes from a flip-flop
- §4 the firmware flow
- §5 what it costs, measured
- §6 what was checked, and what was only read
- §7 the core, and what changed when it replaced `rv32i`
- §8 what it does not do

## 1. The instance

```verilog
rv32i_serial_mcu #(
    .MEM_WORDS (1024),             // 4 KiB of RAM, a power of two
    .MEM_FILE  ("fw/firmware.hex"),// the firmware, from tools/rv32_firmware.sh
    .CLK_DIV   (521)               // clocks per UART bit: 60 MHz / 115200
) u_mcu (
    .clk (clk), .rst_n (rst_n),
    .gpio_out (leds), .gpio_in (buttons),
    .uart_tx (tx), .irq_ext (1'b0),
    .pbus_addr (addr), .pbus_stb (stb), .pbus_we (we), .pbus_be (),
    .pbus_wdata (wdata), .pbus_ready (1'b1), .pbus_rdata (rdata),
    .dbg_pc (), .dbg_retire (), .dbg_trap ()
);
```

| Parameter | Default | Meaning |
|-----------|---------|---------|
| `MEM_WORDS` | 1024 | the RAM, in 32-bit words; a power of two |
| `MEM_FILE` | `firmware.hex` | the image `$readmemh` loads, relative to where the tool runs; empty loads none |
| `GPIO_OUT_W`, `GPIO_IN_W` | 8, 8 | 1 to 32 pins each; pins nobody reads are removed by synthesis |
| `UART_EN`, `CLK_DIV` | 1, 521 | the transmit-only UART and its clocks per bit (at least 2) |
| `TIMER_EN` | 1 | the free-running timer and its compare interrupt |
| `PBUS_AW` | 8 | payload bus address width, in words |
| `CHUNK`, `CSR` | 4, 1 | the core's: bits a clock (1, 2, 4, 8), and the machine-mode CSRs, traps and interrupts (§7) |

`examples/rv32_mcu/rtl/rv32_mcu_top.v` is the worked example: a payload
with three registers of its own, the MCU dropped in, and nothing else but a
power-on reset and two synchronisers.

## 2. The memory map

| Address | What | Access |
|---------|------|--------|
| `0x0000_0000` | RAM, `MEM_WORDS` x 32: program, data, stack; the reset vector | fetch, load, store of any width |
| `0x8000_0000` | `GPIO_OUT` | rw |
| `0x8000_0004` | `GPIO_IN` | r |
| `0x8000_0008` | `UART`: a store sends its low byte, **waiting** until the transmitter takes it; a load returns bit 0 = busy | w, r |
| `0x8000_000C` | `TIMER`: clocks since reset, wrapping | r |
| `0x8000_0010` | `TIMECMP`: `irq_timer` rises when `TIMER` equals it and stays up until `TIMECMP` is written | rw |
| `0xC000_0000` | the payload bus: word *n* is the host's register *n* | rw |

The decode is address bits 31 and 30 and the bits inside each region,
nothing more, so the RAM repeats through the lower half of the address
space and the peripheral window repeats every 32 bytes. A full decode
would be LUTs that buy nothing. `fw/mcu.h` has every register as a macro.

The interrupts are the core's machine-mode ones: `TIMECMP` is
`irq_timer` (mcause `0x8000_0007`) and the `irq_ext` port is
`irq_external` (`0x8000_000B`). The timer's interrupt is sticky and
written-to-acknowledge rather than RISC-V's `mtime >= mtimecmp`: a 32-bit
`>=` would misbehave at the wrap anyway, and equality plus a sticky bit is
a third of the logic. A compare written into the past fires after the
count wraps, 2^32 clocks later (71 s at 60 MHz).

**The payload bus.** Every output is a flip-flop. `pbus_stb` rises for one
transfer, the transfer is the rising edge where `pbus_stb` and
`pbus_ready` are both high, and `pbus_addr`, `pbus_we`, `pbus_be` and
`pbus_wdata` hold from the cycle `pbus_stb` rises until that edge. A host
whose registers answer at once ties `pbus_ready` high and writes on
`pbus_stb & pbus_we`; each access is then exactly one clock of
`pbus_stb`. A host that needs time holds `pbus_ready` low, and the core
waits; one that never answers hangs it, because there is no bus error.

## 3. Timing

Every data access has one wait state and ends the same way: `dmem_ready`
is a flip-flop and `dmem_rdata` comes from flip-flops — the RAM's output
register or `io_q`, which takes a peripheral or payload read the cycle it
is served. Nothing the core drives comes back into the core through this
module in the same cycle. It was written that way against `rv32i`, whose
`dmem_addr` is the output of its address adder: the first version decoded
that combinationally into `dmem_ready` and `dmem_rdata`, and registering
both took the example from 2332 LUTs and 470 flip-flops to 2240 and 541.
With `rv32i_serial` it is what keeps the MCU out of the depth altogether:
the example maps to **9** LUT levels on an ECP5, which is the core's own
figure (`ip/cpu/rv32i_serial/README.md`, `CHUNK = 4`, `CSR = 1`), and the
latest path of every routed and timed build is the core's, never this
module's.

The two core ports share the RAM's one port. A data access has it while
the core asks for one, chosen on `dmem_req` alone so that no decode sits
in front of the RAM's address; a fetch waits. `rv32i_serial` (like
`rv32i`) fetches and accesses data in different states, so it never waits.

**What it was timed at.** Placed, routed and timed on 2026-12-10, the
example (`examples/rv32_mcu`, `SYS_DIV = 1`, so the MCU on the board's
clock) by every analysis Reticle has:

| Target | Analysis | `CHUNK = 4`, `CSR = 1` | `CSR = 0` |
|--------|----------|------------------------|-----------|
| Artix-7 XC7A35T, grade 1 (Basys 3) | routed `--timing-driven`, delays fitted to Vivado's timer | 8.43 ns, 119 MHz | 7.59 ns, 132 MHz |
| iCE40 HX8K | the bitstream, IceStorm's slow corner | 19.24 ns, 52.0 MHz | 18.84 ns, 53.1 MHz |
| iCE40 UP5K | the same | 55.81 ns, 17.9 MHz | 48.03 ns, 20.8 MHz |
| ECP5 LFE5U-12F | **none**: lookup-table levels only | 9 levels | 9 levels |

The latest path is now the register store's own, on every timed part
and with or without CSRs: from its read port through the operand
selection, the ALU's adder and the result selection into its write data
(the iCE40 analysis ends it at the RAM's `WDATA`; on the Artix-7, built
at a 6 ns constraint so that the analysis lists it, it starts at one
`RAMB18E1` copy's `DOBDO`, whose clock-to-out is about a quarter of it).
`examples/rv32_mcu/README.md`, "The clock", has the rest.

The Artix-7 row was built with `--timing-driven`, as
`tests/rv32i_serial_timing.rs` builds it (read from the test, which
records the 8.43 ns, not re-run). Since 11 December 2026 that is also what
a 7-series build with a clock's period gets without the flag
(`docs/fpga.md`, "Timing-driven by default on the 7 series"); the flag
keeps the command saying how it was measured.

**What shortened it.** With `CSR = 1` the latest path used to be from
`state` (or a decode flip-flop) through the operand selection — the
immediate's chunk multiplexer — the ALU's adder, the branch condition and
the misaligned-branch check, back into `state`'s enable. Two changes to
the core, both on 2026-12-10 and both held to every test of the core,
took it off: (1) the misaligned-branch trap is decided at `EXEC2`'s prime
clock from the registered comparison rather than at `EXEC`'s last step
from the adder's — a branch always has an `EXEC2`, nothing has moved by
its prime, and that clock becomes the trap pass's prime, so the trap
takes the same clocks as before; (2) the immediate is a 32-bit shift
register loaded at every pass's prime and moved a chunk a step, so the
ALU's operand is a flip-flop rather than a format and a chunk
multiplexer. Measured on this example, `CSR = 1`, at the default
placement seed:

| | before | (1) | (1) and (2) |
|---|---|---|---|
| Artix-7 | 8.36 ns | 7.97 ns | 8.43 ns |
| iCE40 HX8K | 44.60 MHz | 45.80 MHz | 51.98 MHz |
| iCE40 UP5K | 16.66 MHz | 16.95 MHz | 17.92 MHz |
| ECP5 depth | 12 | 11 | 9 |
| core alone, ECP5 | 587 `LUT4`, 232 FF | 585, 232 | 598, 264 |

The Artix-7 row is within the placement's own spread: over the default
seed and seeds 1 to 3 the three columns give 8.27..9.20 (mean 8.61),
7.97..8.63 (8.17) and 7.97..8.43 (8.21) ns, so (2) buys nothing there
and (1) about 0.4 ns; on the iCE40s and in depth (2) is most of the gain.
(The first measurement of this example, on the core as it was before
its RAM and `CSR = 0` changes, gave 8.27 ns, 39.5 and 14.9 MHz and 13
levels, and a scratch copy with (1) and (2) gave 8.05 ns, 51.8 and 19.4
MHz; the figures above are of the core as committed.) The selftest runs
in the same 199 980 clocks: neither change moves a clock.

**Whether 9 levels close 60 MHz on an ECP5 is not known.**
`docs/fpga-trellis.md` measured 12 levels working at 60 MHz on that part
and 19 failing, and Reticle's ECP5 flow has no delay model, so there is
no slack figure to quote. 9 is under 12, so the depth no longer forbids
`SYS_DIV = 1`; the example still runs the MCU at half the board clock
(`SYS_DIV = 2`, 30 MHz) on a Cynthion by default, because the path now
starts and ends at a block RAM (whether the 12-level design's did was
not checked), the iCE40 HX8K times it at 52 MHz rather than above 60,
and the first board run should settle the block RAM contents at 30 MHz
before a failure at 60 could be mistaken for them. It builds at 60 MHz
too (`SYS_DIV = 1`; the bitstream decodes with 0 unexplained bits) for
the board to answer. On a Basys 3 it runs undivided at 100 MHz, which
the routed analysis supports with 16 % to spare.

At `CHUNK = 4` an instruction takes 10 to 20 clocks plus this module's
one wait state per access: the selftest takes 199 980 clocks here, against
51 246 for an earlier version of it on `rv32i` (it now waits longer
between timer interrupts; see below). Two things in firmware follow:

- **Leave room between timer interrupts.** crt0's trap entry saves and
  restores sixteen registers, about twenty clocks a load or store, so a
  handler costs on the order of a thousand clocks. A `TIMECMP` re-armed
  closer than that lands in the past and fires only after the 2^32 wrap.
- **Avoid divides in anything the design waits on.** RV32I has none, so
  `/` and `%` are `__udivsi3`, thirty-two shift-and-subtract steps, and
  `%` a multiply as well: printing a one-digit decimal number took about
  14 000 clocks in the example's testbench. The example prints in hex.

## 4. Firmware

```sh
tools/rv32_firmware.sh -w 1024 -o fw/firmware.hex fw/main.c
```

compiles `fw/main.c` with `fw/crt0.S` and `fw/mcu_rt.c`, links with
`fw/mcu.ld` for a RAM of 1024 words, and writes one 32-bit word per line,
padded to the RAM's size so a simulation starts with no `x` in it. `-e`
keeps the ELF for `llvm-objdump -d`.

| File | What it is |
|------|------------|
| `fw/crt0.S` | sets `gp` and `sp`, zeroes `.bss`, points `mtvec` at a trap entry that saves the caller-saved registers and calls `mcu_trap(mcause)`, calls `main` |
| `fw/mcu.ld` | everything in the one RAM from address 0, the stack at the top; the link fails if less than 256 bytes are left for it |
| `fw/mcu.h` | the registers, `mcu_putc`, `mcu_puts`, `mcu_puthex`, interrupt enables, `mcu_delay` |
| `fw/mcu_rt.c` | `memcpy`, `memset`, `memmove`, and `__mulsi3`, `__udivsi3`, `__umodsi3`, `__divsi3`, `__modsi3`, which clang calls for `*`, `/` and `%` on RV32I |
| `tools/rv32_memh.py` | the binary-to-`$readmemh` converter |

The tools are found through `CLANG`, `LD_LLD` and `LLVM_OBJCOPY`, then
`RETICLE_LLVM_BIN`, then `PATH`, then the newest `/usr/lib/llvm/*/bin`
holding each; they need not be one LLVM (clang 18 with ld.lld 20 is what
built the committed images). `-march=rv32i_zicsr`: the CSR instructions
left the base ISA's *name* in the specification's 2019 split, clang
follows it, and the core has them all the same.

`.data` is not copied anywhere: the image the FPGA is configured with *is*
the initialised data. So a reset restarts the program but does not
restore `.data` a run has changed; `crt0` zeroes `.bss` every time, which
is the part C depends on.

## 5. What it costs

Measured by `reticle fpga --bitstream` on `examples/rv32_mcu` (2026-12-10)
for the Cynthion's `ecp5-12f-CABGA256`, the defaults above but four GPIO outputs,
two inputs and a two-bit payload address, against the core alone (its
README's table, `CHUNK = 4`, `CSR = 1`, same part):

| Resource | Example | Core alone | MCU and payload | LFE5U-12F has |
|----------|---------|------------|-----------------|---------------|
| `LUT4` | 829 | 598 | 231 | 12144 |
| `CCU2C` | 55 | 14 | 41 | — |
| `TRELLIS_FF` | 445 | 264 | 181 | 12144 |
| `DP16KD` | 6 | 2 | 4 | 32 |
| global clocks | 2 | | | 16 |
| pads | 9 | | | 197 |
| depth | 9 | 9 | — | |

The four block RAMs of the MCU's share are the firmware RAM, one per byte
lane, each a 2048 x 9 block of which 1024 words are used (so 8 KiB costs
the same); the core's two are its register store, copied for its second
read port. "MCU and payload" is everything that is not the core: the
MCU's arbiter, decode, four peripherals and registered payload bus, and
the example's own payload registers, window counter, divider and reset.
Of the MCU's share the timer is the largest part — a 32-bit counter
(sixteen carry cells), its compare register and the equality — and
`TIMER_EN = 0` removes it. The `docs/ip-library.md` footprint table has
the MCU alone, with every option at its default, on LUT4, LUT6, an iCE40
HX1K and an ECP5.

On a Basys 3 (`xc7a35t-cpg236`, the same example with the parameters
`board/basys3.rcf` names, `SYS_DIV = 1` among them) it is 603 LUT6 at
depth 6, 22 CARRY4, 364 flip-flops and 4 SRL16E, with the firmware RAM in one initialised
RAMB36E1 and the register store in two RAMB18E1; that bitstream too
decodes with 0 unexplained bits, and has not been loaded either.

With `rv32i`, the core this was first built around, the same example was
2240 LUT4, 158 CCU2C, 541 flip-flops and 8 block RAMs at depth 43.

## 6. What was checked, and what was only read

Checked, by `tests/ip_rv32i_serial_mcu.rs`:

- `testdata/ip/rv32i_serial_mcu/selftest.c`, compiled, runs on the MCU in
  simulation and every result is read off a pin: ten exact lines decoded
  from the serial pin's waveform; GPIO_OUT carrying GPIO_IN + 1 and then
  the end marker; and exactly the eight payload transfers the program
  makes, with byte enables, against a host model that inserts a wait state.
  That covers `.rodata`, `.data` loaded by `$readmemh`, `.bss` zeroed by
  crt0, the multiply and divide routines, three timer interrupts each
  re-armed, and one external interrupt raised and dropped over the payload
  bus.
- rebuilding both committed images with the flow gives the same words
  (same clang), or an image that runs to the same output (another clang);
  skipped, with the reason printed, without the tools;
- the example, as a project resolved from the library, prints its banner
  and its button line, echoes the button on an LED, steps two LEDs on the
  timer, and drives the serial pad only inside its window;
- the ECP5 flow maps the example with no warning, every cell a device
  primitive, and the firmware byte for byte in the four lanes' `INITVAL`s.

Checked by `tests/rv32i_serial_timing.rs` (each skipping, with the
reason, without its database): `reticle fpga --bitstream` on the example
places, routes and writes a bitstream in which every set bit decodes back
through the database, with 0 unexplained, into exactly the arcs the
router chose — for the Cynthion (32992 bits on 2026-12-10), the Basys 3
(47006) and an iCE40 UP5K and HX8K — and the timing figures in §3 stay
near what was measured: the Basys 3's routed estimate at most 9.0 ns of
its 10 (measured 8.43), the iCE40s' at least 16 and 46.5 MHz (17.9 and
52.0), the ECP5's depth at most 9, with the Cynthion's divider held at 2
whenever it is more than 12.

Only read, not measured: **anything on silicon.** No board has run this.
In particular the order of a block RAM's initial contents on an ECP5 is
still a reading (`docs/fpga-trellis.md`, "The ordering of the contents"):
the netlist check above uses the same layout the backend writes, so a
layout wrong on the part would pass it. The first board run is the
experiment that settles it — a program that prints its banner is a
program whose words were where the core looked for them.

## 7. The core

The core is one instance in `rtl/rv32i_serial_mcu.v`, marked `CORE`, and
one `depends` line in `reticle.ip`: `rv32i_serial` at `CHUNK` and `CSR`.
The MCU was built and tested first around `rv32i`, the multi-cycle core,
which has the same ports, and then switched; the tests resolve the MCU by
name and print which core they ran on, and everything in §6 passed on both
without a change to the RTL around the instance.

What the switch changed: the example went from 2240 LUT4 to 812 and from
depth 43 to 16, and its divider from 4 to 2; the selftest went from about
51 000 clocks to about 200 000. What it changed in firmware: the example
prints its button count in hex, because on `rv32i_serial` the decimal
version's two divides kept the main loop away from the LEDs for the whole
of a button press in the testbench, and the selftest's timer interval went
from 2000 clocks to 8000, to leave the handler room (§3). Neither was
wrong on `rv32i`; both were too tight for a core five times slower.

`CSR = 0` builds the core without CSRs, traps or interrupts: 164 LUT4
less in the example (665 against 829, measured 2026-12-10), and then
the timer's compare and `irq_ext` reach nothing, crt0's `csrw mtvec` is
a no-op, and `wfi` retires at once. Set `TIMER_EN = 0` with
it unless the firmware polls `TIMER`.

## 8. What it does not do

- No second memory, flash, cache or bus error. The RAM is loaded at
  configuration only.
- No UART receiver: the console is for the firmware to talk, and a
  receiver is twice the transmitter's logic. Put one on the payload bus
  if a design needs it (`ip/bus/uart`).
- GPIO inputs and `irq_ext` must already be synchronous to `clk`.
- No debug module; `dbg_pc`, `dbg_retire` and `dbg_trap` are the core's
  trace, for a testbench or a logic analyser.
