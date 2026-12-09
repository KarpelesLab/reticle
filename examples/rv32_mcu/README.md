# A payload with a RISC-V microcontroller dropped into it

This is what adding [`rv32i_serial_mcu`](../../ip/cpu/rv32i_serial_mcu) to
a design you already have looks like. The "payload" is deliberately tiny —
three registers and two LEDs of its own — because the point is the glue,
and the glue is one file, [`rtl/rv32_mcu_top.v`](rtl/rv32_mcu_top.v): a
power-on reset, the payload's registers on the MCU's payload bus, two
synchronisers, and the serial pin.

The firmware, [`fw/main.c`](fw/main.c), waits for the serial pin's drive
window, prints

```text
rv32i_serial_mcu: hello from the payload's CPU, id 5254434c
```

reading the ID from the payload over the bus, then steps LEDs 0 and 2 on a
timer interrupt, echoes the USER button on LED 1, keeps LED 3 lit from its
main loop, writes its step count to the payload's own LEDs 4 and 5, and
prints `button N` each time the payload's press counter moves.

```text
examples/rv32_mcu/
  reticle.proj         the project: the MCU from the library by name, the Cynthion
  rtl/rv32_mcu_top.v   the payload and the glue
  fw/main.c            the firmware
  fw/firmware.hex      the firmware built, which the MCU's RAM loads
  tb/rv32_mcu_tb.v     a testbench with the times shortened
  board/cynthion.rcf   Cynthion r1.4 (ECP5 LFE5U-12F)
  board/basys3.rcf     Digilent Basys 3 (Artix-7), with the parameters it needs
```

## Building

The firmware, from this directory (clang and ld.lld; no RISC-V GCC):

```sh
../../tools/rv32_firmware.sh -w 1024 -o fw/firmware.hex fw/main.c
```

A bitstream for the Cynthion, from this directory. `reticle fpga` takes a
list of files, not a project, so the MCU's sources and its core's are
named:

```sh
reticle fpga --device ecp5-12f-CABGA256 --top rv32_mcu_top \
    --constraints board/cynthion.rcf --bitstream rv32_mcu.bit \
    rtl/rv32_mcu_top.v \
    ../../ip/cpu/rv32i_serial_mcu/rtl/rv32i_serial_mcu.v \
    ../../ip/cpu/rv32i/rtl/rv32i.v
```

which needs the Trellis database (`reticle fetch prjtrellis-db`) and
reported, for the stand-in core:

```text
note: wrote rv32_mcu.bit, 155872 byte(s) compressed, 80998 configuration bit(s) set,
  9 pad(s), 2240 lookup table(s), 158 carry cell(s), 541 flip-flop(s),
  0 distributed RAM(s) and 8 block RAM(s) configured, 8/56 bram (32 specified),
  ..., 2/56 gb (16 specified), 9/197 io, 2240/24288 lut (12144 specified)
note: all 80998 set bit(s) decode back through the database into 24878 arc(s),
  4749 field(s) and 2563 word(s), with 0 unexplained, and the arcs they select
  are exactly the 24878 the router chose
```

`fw/firmware.hex` is found relative to the working directory, which is why
the command runs from here; `MEM_FILE` changes it. `reticle build --synth
reticle.proj` resolves the project the other way, by name from
`library ../../ip`.

For a Basys 3, the same files with `--device xc7a35t-cpg236
--constraints board/basys3.rcf --param CLK_HZ=100000000 --param
ACTIVE_LOW=0 --param WINDOW=0` (that file says why each). That needs
Project X-Ray's database (`reticle fetch prjxray-db`) and reported 1641
LUT6 at depth 8, 76 CARRY4, 481 flip-flops, one RAMB36E1 (the firmware
RAM, initialised) and two RAMB18E1 (the register file), with all 123420
set bits decoding and 0 unexplained. It warns that 2 clock pins are
reached through general interconnect: the divider's own two flip-flops,
on the undivided clock, which nothing else uses.

## The clock

The MCU and the payload run on the board clock divided by `SYS_DIV`,
four by default: 15 MHz on a Cynthion. That is for the stand-in core.
`rv32i` and the MCU around it map to 43 LUT levels between registers on
an ECP5, and [`docs/fpga-trellis.md`](../../docs/fpga-trellis.md) found
19 too many for 60 MHz on this part and 12 enough. Reticle's ECP5 delay
model counts levels rather than nanoseconds, so there is no slack figure;
the divider is the margin. The UART divisor and the blink step are derived
from `CLK_HZ / SYS_DIV`, so changing either is one parameter. **TODO:** with
`rv32i_serial` in the MCU, measure its depth and try `SYS_DIV = 1`.

## The serial pin on a Cynthion

T14 is the FPGA's UART transmit pin and is on the same net as the debug
microcontroller's JTAG TMS, with no resistor
([`testdata/fpga/cynthion/usb_ulpi_trace.rcf`](../../testdata/fpga/cynthion/usb_ulpi_trace.rcf)
has the story). So the top drives T14 only inside a window, 0.28 s to
17.9 s after configuration, and leaves it high impedance (with the pad's
pull-up) before and after; the firmware reads the window on a GPIO input
and waits for it before it prints. **Do not start a JTAG transaction while
the window is open.** To read it: `/dev/ttyACM0` through Apollo at 115200
8N1, after asking for another rate first (`usb_ulpi_trace.v`'s header
says why). On a Basys 3, `WINDOW = 0` drives the pin always.

## Testing

```sh
cargo test --all-features --test ip_rv32i_serial_mcu
```

| Test | What it shows |
|------|---------------|
| `the_example_prints_its_banner_and_echoes_the_buttons` | the project, resolved from the library and simulated with `tb/rv32_mcu_tb.v`: the banner and `button 1` off the serial pin's waveform, the pad released before and after its window, LED 1 following the button, LEDs 0 and 4 stepping on the timer |
| `the_example_maps_onto_the_cynthion_part` | the ECP5 flow, short of placement: no warning, every cell an ECP5 primitive, the firmware byte for byte in the RAM's block RAMs |
| `the_example_firmware_hex_is_its_source_built` | `fw/firmware.hex` is `fw/main.c` built (or, with another clang, an image that runs the same) |

The package's own selftest is in the same file; its
[README](../../ip/cpu/rv32i_serial_mcu/README.md) §6 says what all of it
would and would not catch.

## What is not done

**Nothing here has run on a board.** The bitstream is built and every bit
of it decodes; whether the part runs it is the next round's question, and
the first thing it settles is whether an ECP5 block RAM's initial contents
sit where this backend puts them, which is still a reading. If the banner
comes out, they do. The Basys 3 bitstream is built and decodes, and has
not been loaded either.
