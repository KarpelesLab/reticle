# A RISC-V microcontroller to drop into a design you already have

`rv32i_serial_mcu` is the smallest useful thing that turns "my FPGA design
needs a little software" into one instance: a RV32I core, one RAM holding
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
- §7 the core, and the switch to `rv32i_serial`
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
| `MEM_FILE` | `firmware.hex` | the image `$readmemh` loads, relative to where the tool runs |
| `GPIO_OUT_W`, `GPIO_IN_W` | 8, 8 | 1 to 32 pins each; pins nobody reads are removed by synthesis |
| `UART_EN`, `CLK_DIV` | 1, 521 | the transmit-only UART and its clocks per bit (at least 2) |
| `TIMER_EN` | 1 | the free-running timer and its compare interrupt |
| `PBUS_AW` | 8 | payload bus address width, in words |
| `CHUNK`, `CSR` | 4, 1 | passed to `rv32i_serial` (§7); ignored by the stand-in |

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
module in the same cycle. That matters because in a multi-cycle core
`dmem_addr` is the output of the address adder: the first version decoded
it combinationally into `dmem_ready` and `dmem_rdata`, and the payload bus
was the core's outputs wired straight out. Registering both took the
example from 2332 LUTs and 470 flip-flops to **2240 and 541**, the read
mux having shrunk. The depth did not fall (42 then, 43 now), and should
not have been expected to: what is left of it is the core's own address
adder into the RAM's address pins, which no register here can shorten
without a second wait state.

The two core ports share the RAM's one port. A data access has it while
the core asks for one, chosen on `dmem_req` alone so that no decode sits
in front of the RAM's address; a fetch waits. Both candidate cores fetch
and access data in different states, so neither ever waits.

**The clock rate is not this module's to set, and with the stand-in core
it is low.** `rv32i` maps to about 33 LUT levels on an ECP5 on its own
and the MCU around it to 43, and `docs/fpga-trellis.md` found 19 levels
too many for 60 MHz on that part and 12 enough. Reticle's ECP5 delay model
is a count of levels, not nanoseconds, so no slack figure exists to quote.
The example therefore runs the MCU on the board clock divided by four
(§7 says what changes with the serial core).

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

Measured by `reticle fpga --bitstream` on `examples/rv32_mcu` for the
Cynthion's `ecp5-12f-CABGA256`, with the stand-in core, the defaults above
but four GPIO outputs, two inputs and a two-bit payload address:

| Resource | Used | LFE5U-12F has |
|----------|------|---------------|
| `LUT4` | 2240 | 12144 |
| `CCU2C` | 158 | — |
| `TRELLIS_FF` | 541 | 12144 |
| `DP16KD` | 8 | 32 |
| global clocks | 2 | 16 |
| pads | 9 | 197 |

On a Basys 3 (`xc7a35t-cpg236`, the same example with the parameters
`board/basys3.rcf` names) it is 1641 LUT6 at depth 8, 76 CARRY4 and 481
flip-flops, with the firmware RAM in one initialised RAMB36E1 and the
register file in two RAMB18E1; that bitstream too decodes with 0
unexplained bits, and has not been loaded either.

The eight block RAMs are the firmware RAM (four, one per byte lane, each a
2048 x 9 block of which 1024 words are used: 8 KiB costs the same) and the
core's register file (four: two copies, one per read port, each 32 bits
wide in two 18-bit blocks). Almost every LUT is the core: `rv32i` alone is
2041 LUT4 and 360 flip-flops on an ECP5 (`docs/ip-library.md`'s footprint
table). Everything else — the MCU's arbiter, decode, four peripherals and
registered payload bus, and the example's own payload, window counter,
divider and reset — is about 200 LUTs and 180 flip-flops. The timer is
the largest single part of the MCU's share: a 32-bit counter, its compare
register and the equality.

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

Checked by hand, once, and not by a test: `reticle fpga --bitstream` on the
example places, routes and writes a bitstream in which all 80998 set bits
decode back through the database, with 0 unexplained, into exactly the
arcs the router chose.

Only read, not measured: **anything on silicon.** No board has run this.
In particular the order of a block RAM's initial contents on an ECP5 is
still a reading (`docs/fpga-trellis.md`, "The ordering of the contents"):
the netlist check above uses the same layout the backend writes, so a
layout wrong on the part would pass it. The first board run is the
experiment that settles it — a program that prints its banner is a
program whose words were where the core looked for them.

## 7. The core

The core is one instance in `rtl/rv32i_serial_mcu.v`, marked `CORE`, and
one `depends` line in `reticle.ip`. Today they are `rv32i`, the
multi-cycle core, standing in for `rv32i_serial`, the chunk-serial one
being written alongside: the ports are the same, so switching is those two
lines (the comment at the instance has the replacement). The tests
resolve the MCU by name and print which core they ran on.

What the switch should change, and what to measure when it lands: the LUT
count (the stand-in is most of the 2240), the depth (and with it whether
the example can drop its clock divider, `SYS_DIV`), and the cycles per
instruction, which the selftest's printed clock count shows (51 246 with
`rv32i`).

## 8. What it does not do

- No second memory, flash, cache or bus error. The RAM is loaded at
  configuration only.
- No UART receiver: the console is for the firmware to talk, and a
  receiver is twice the transmitter's logic. Put one on the payload bus
  if a design needs it (`ip/bus/uart`).
- GPIO inputs and `irq_ext` must already be synchronous to `clk`.
- No debug module; `dbg_pc`, `dbg_retire` and `dbg_trap` are the core's
  trace, for a testbench or a logic analyser.
