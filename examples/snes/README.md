# A Super Nintendo compatible console: the skeleton

The board of the console planned in [`docs/snes.md`](../../docs/snes.md),
as far as it goes without a picture unit or a sound module: the
processor chip [`cpu5a22`](../../ip/cpu/cpu5a22) (which brings
[`w65c816`](../../ip/cpu/w65c816) with it), 128 KiB of work RAM with
its port at `$2180`, a LoROM cartridge in block RAM, two controllers,
and a serial port on a spare register so that a program can say
something before there is a picture to say it on.

**There is no game here and there will not be**, and nothing in this
directory came from one. The program in `sw/` was written for this
example. **Nothing here has run on a part.**

It is a *skeleton* on purpose. The picture unit (`ppu5c77`) and the
sound module (`snes_apu`) are being written against the contracts in
`docs/snes.md` sections 3.4 and 3.5; `snes_console` brings both of
those ports out, named for the package port each connects to, so that
putting the packages in is two instances.

## What is here

```text
examples/snes/
  reticle.proj          the project: cpu5a22 and uart by name, the XC7A100T
  rtl/snes_console.v    the one piece of user HDL: decoder, work RAM, ROM, controllers
  sw/hello.hex          the program, as the ROM loads it with $readmemh
  tb/snes_far_side.v    a raster and two register files where the missing packages go
  tb/snes_tb.v          a clock, a reset and a receiver that prints the line
```

The program has no assembly source file: there is no 65C816 assembler
in this repository. It is built, opcode bytes with labels, by `hello()`
in [`tests/snes.rs`](../../tests/snes.rs), each line with its mnemonic
beside it, and `hello_hex_is_the_assembled_program` holds the hex file
to that.

`snes_console` is **board-neutral**: a clock, a `mclk_en` that says
which clocks are master clocks, controller state as twelve plain wires
a port. No pin, no PLL, no video timing. The board top for the
XC7A100T-FGG484 lives in another repository.

| Address | What |
|---------|------|
| `$00–$3F`, `$80–$BF` : `$0000–$1FFF` | work RAM, the first 8 KiB |
| … `$2100–$213F` | the picture unit's registers → `ppu_b_*` |
| … `$2140–$217F` | the sound module's four ports → `apu_port_*` |
| … `$2180–$2183` | work RAM through its serial port |
| … `$3000`, `$3001` | **TEST**: serial data (write), and status, bit 0 = a byte would be taken |
| … `$4016–$437F` | the processor chip's own registers |
| … `$8000–$FFFF`, and `$40–$7D`, `$C0–$FF` | ROM, LoROM |
| `$7E–$7F` | work RAM, all of it |

`$3000` and `$3001` are not part of a Super Nintendo. They sit where
the machine leaves room for the expansion port, and `UART = 0` removes
them.

## Running it

From this directory:

```sh
reticle build
reticle sim tb/snes_tb.v tb/snes_far_side.v rtl/snes_console.v \
  ../../ip/cpu/cpu5a22/rtl/cpu5a22.v ../../ip/cpu/w65c816/rtl/w65c816.v \
  ../../ip/bus/uart/rtl/uart_tx.v ../../ip/bus/uart/rtl/uart_rx.v \
  ../../ip/bus/uart/rtl/uart.v --top snes_tb
```

which prints `Hello from the 5A22` (*run*, 2 December 2026).

The testbench runs one master clock per clock and eight clocks to a
serial bit, because a simulation has no baud rate to meet.

## What is tested, and what that proves

[`tests/snes.rs`](../../tests/snes.rs), all in simulation:

| Test | What it holds |
|------|---------------|
| `the_line_comes_out_and_every_cycle_is_as_long_as_the_table_says` | the line, decoded from the pin; and each of the run's 750 bus cycles ending on the master clock a model predicts — 5756 from reset to `STP` |
| `the_multiplier_and_the_divider_give_the_documented_answers` | `$4202–$4206`, `$4214–$4217` |
| `the_nmi_follows_the_vertical_blank_flag`, `the_timer_raises_its_flag_where_the_formula_says` | `$4200`, `$4207–$420A`, `$4210–$4212` |
| `the_controllers_are_read_by_the_chip_and_by_hand` | the automatic read and `$4016` / `$4017`, through this board's two pad models |
| `dma_copies_in_the_documented_pattern_and_takes_the_documented_time` | five transfers, one of them into work RAM through `$2180` |
| six `..._catches_each_deliberate_fault` | each of those tests fails when one line of `cpu5a22` is made wrong |
| `the_project_resolves_and_synthesises`, `the_console_maps_onto_the_xc7a100t` | the manifest; generic synthesis with no complaint; the Artix-7 flow with every cell a primitive of the part |

**What it does not prove.** The model the cycles are compared with was
written from the same documents as the RTL; `ip/cpu/cpu5a22/README.md`
says what that leaves open. The picture unit's register port and the
sound module's ports are exercised only against `tb/snes_far_side.v`,
which is 64 bytes that read back and four that read back complemented —
**not a model of either package**. The work RAM port's refusal to copy
work RAM to itself is built and not tested. There is no battery RAM, no
HiROM, and no ROM larger than block RAM: those are step 12 of the plan.

## Footprint

Measured by `the_console_maps_onto_the_xc7a100t` — the Artix-7 flow on
`snes_console`, no board, nothing left generic:

| Target | Cells | LUT depth |
|--------|-------|-----------|
| XC7A100T-FGG484 | 4439 LUT6, 168 CARRY4, 82 MUXF7, 4 MUXF8, 637 flip-flops, 96 RAM32X1S, **40 RAMB36E1** | 14 |

The block RAM is the work RAM (32 RAMB36E1 for 128 KiB) and the 32 KiB
test ROM (8). The part has 135 RAMB36E1 and 63 400 LUT6, so the
skeleton is 30 % of its memory and 7 % of its logic; `docs/snes.md`
section 5 budgets the rest. The 96 RAM32X1S are the processor chip's
DMA registers.

**No timing estimate of the console.** It has not been placed and
routed: it has no pins to be placed at. `ip/cpu/cpu5a22/README.md` has
an estimate for the processor chip behind a harness.
