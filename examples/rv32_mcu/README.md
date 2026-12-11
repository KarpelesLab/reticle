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
prints `button NN`, in hex, each time the payload's press counter moves
(hex because a decimal digit is a software divide, thousands of clocks on
the serial core).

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
    ../../ip/cpu/rv32i_serial/rtl/rv32i_serial.v
```

which needs the Trellis database (`reticle fetch prjtrellis-db`) and
reported, on 2026-12-10:

```text
note: wrote rv32_mcu.bit, 128408 byte(s) compressed, 32992 configuration bit(s) set,
  9 pad(s), 829 lookup table(s), 55 carry cell(s), 445 flip-flop(s),
  0 distributed RAM(s) and 6 block RAM(s) configured, 6/56 bram (32 specified),
  ..., 2/56 gb (16 specified), 9/197 io, 829/24288 lut (12144 specified)
note: all 32992 set bit(s) decode back through the database into 10412 arc(s),
  2467 field(s) and 944 word(s), with 0 unexplained, and the arcs they select
  are exactly the 10412 the router chose
```

The mapped depth is 9 LUT levels, all of them the core's
([the MCU's README](../../ip/cpu/rv32i_serial_mcu/README.md) §5 has the
split between the core and the rest).

`fw/firmware.hex` is found relative to the working directory, which is why
the command runs from here; `MEM_FILE` changes it. `reticle build --synth
reticle.proj` resolves the project the other way, by name from
`library ../../ip`.

For a Basys 3, the same files with `--device xc7a35t-cpg236
--constraints board/basys3.rcf --param CLK_HZ=100000000 --param
ACTIVE_LOW=0 --param WINDOW=0 --param SYS_DIV=1 --timing-driven` (that
file says why each). That needs Project X-Ray's database (`reticle fetch
prjxray-db`) and reported, on 2026-12-10, 603 LUT6 at depth 6, 22 CARRY4,
364 flip-flops and 4 SRL16E, one RAMB36E1 (the firmware RAM, initialised)
and two RAMB18E1 (the core's register store), with all 47006 set bits
decoding and 0 unexplained, and

```text
note: routed timing estimate: sys 8.43 ns of 10 ns
```

## The clock

**Basys 3: 100 MHz, undivided, timed.** The MCU runs on the board's
100 MHz (`SYS_DIV = 1`). Reticle's 7-series flow times a routed design
with delays fitted to Vivado 2026.1's timer at the part's speed grade
(1 for the Basys 3's XC7A35T; `docs/fpga-vivado-parity.md` has the fit
and how close it comes), and the MCU's domain comes out at **8.43 ns of
10 ns: 119 MHz, 1.57 ns (16 %) of slack**. That is an estimate against
Vivado's timer, not a measurement on a part; the fitted model's
endpoints were within 3 % of Vivado's at the median, which the margin
covers several times over. The latest path is all the core's: its
register store's read port, the operand selection, the ALU's `CARRY4`
and the result selection, into the store's write port. The placement
seed moves the figure by about half a nanosecond (7.97 to 8.43 ns over
four seeds), and `tests/rv32i_serial_timing.rs` holds the default
seed's estimate under 9 ns. Those builds were placed and routed
`--timing-driven`, as that test asks (read from the test, not re-run);
since 11 December 2026 a 7-series build with a period is timing-driven
by default as well, and `--no-timing-driven` is the other build, which
was not measured here (`docs/fpga.md`, "Timing-driven by default on the
7 series").

Do not build the Basys 3 with the top's default `SYS_DIV = 2`. The
divided clock is a flip-flop's output, which no `create_clock` names, so
the 7-series analysis times only the divider — "1.13 ns of 10 ns" — and
the processor not at all. That was this example's Basys 3 build until
2026-12-10: it built, decoded, and was untimed.

**Cynthion: 30 MHz, divided, not timed by anything.** The MCU and the
payload run on the board clock divided by `SYS_DIV`, two by default:
30 MHz. Reticle has **no delay model for the ECP5**
([`docs/fpga-trellis.md`](../../docs/fpga-trellis.md), "How many
nanoseconds"), so all it gives is a level count: the design maps to
**9 lookup-table levels** between registers, carry cells included, all
of them the core's (`rv32i_serial` at `CHUNK = 4` with CSRs; 13, then
12, until two changes to the core on 2026-12-10, which
[its MCU's README](../../ip/cpu/rv32i_serial_mcu/README.md) §3
measures). On this part 12 levels were measured working at 60 MHz and
19 failing, so 9 is inside the depth that has been seen to work at
60 MHz, and the depth alone no longer makes `SYS_DIV = 1` an experiment.

The default stays 2 all the same, for three reasons that are not levels:
the latest path now starts and ends at a block RAM (the register store's
read and write), and whether the 12-level design that ran had a block
RAM's clock-to-out on its path was not checked; the same design on an
iCE40 HX8K, timed from its bitstream with IceStorm's slow-corner delays,
closes **52.0 MHz** (19.2 ns), under 60, so the comparison with a slower
fabric (the ECP5's is faster than the iCE40 HX's by Lattice's datasheets
— *quoted, not measured here*) supports 30 MHz with room but does not by
itself reach 60; and nothing of this example has run on a board, so the
first run should settle the block RAM contents at 30 MHz before a
failure at 60 could be confused with them. The board run has to settle
60 MHz (below); `tests/rv32i_serial_timing.rs` holds the depth at 9 and
refuses a default divider of 1 should the depth go above 12.

It builds at 60 MHz too — `--param SYS_DIV=1` gives a bitstream whose
set bits all decode — and that is the experiment for the board. The UART
divisor and the blink step are derived from `CLK_HZ / SYS_DIV`, so
changing either is one parameter. (With `rv32i`, the core this example
was first built around, the depth was 43 and the divider had to be 4.)

What a board run must check, in order, because nothing static can:

1. at `SYS_DIV = 2`, the banner prints and `button NN` counts presses:
   the block RAM contents are where the backend put them, and 30 MHz
   holds;
2. at `SYS_DIV = 1`, the same, left running for minutes and with the
   button pressed many times: a path that fails only on some operand
   values (the ALU's carry into a branch decision, which is the critical
   path) shows up as a wrong branch now and then — a garbled line, a
   count that skips, an LED that stops stepping — not as a dead board;
3. if 60 MHz fails, that is the measurement the ECP5 delay model is
   missing: 9 levels with a block RAM at each end too many for 60 MHz;
   if it holds, the default can become 1.

`CHUNK` and `CSR` are parameters of the top too, passed to the MCU, so
that every configuration of the core can be built and timed in this
context; the firmware needs `CSR = 1`.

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
| `the_example_prints_its_banner_and_echoes_the_buttons` | the project, resolved from the library and simulated with `tb/rv32_mcu_tb.v`: the banner and `button 01` off the serial pin's waveform, the pad released before and after its window, LED 1 following the button, LEDs 0 and 4 stepping on the timer |
| `the_example_maps_onto_the_cynthion_part` | the ECP5 flow, short of placement: no warning, every cell an ECP5 primitive, the firmware byte for byte in the RAM's block RAMs |
| `the_example_firmware_hex_is_its_source_built` | `fw/firmware.hex` is `fw/main.c` built (or, with another clang, an image that runs the same) |

and, placed, routed and timed (`cargo test --all-features --test
rv32i_serial_timing`; each skips, saying why, without its database):

| Test | What it shows |
|------|---------------|
| `the_basys_3_build_meets_100_mhz_with_margin` | built as `board/basys3.rcf` says, the MCU's domain is the one timed and its routed estimate is at most 9.0 ns of 10 |
| `the_ice40_builds_are_timed` | at `SYS_DIV = 1`, the iCE40 UP5K and HX8K bitstreams time at no less than 16 and 46.5 MHz (measured 17.9 and 52.0) |
| `the_cynthion_build_is_shallow_and_keeps_its_divider` | the ECP5 depth is at most 9, and the default `SYS_DIV` is 2 whenever it is above 12 |

The package's own selftest is in the same file; its
[README](../../ip/cpu/rv32i_serial_mcu/README.md) §6 says what all of it
would and would not catch.

## What is not done

**Nothing here has run on a board.** The bitstream is built and every bit
of it decodes; whether the part runs it is the next round's question, and
the first thing it settles is whether an ECP5 block RAM's initial contents
sit where this backend puts them, which is still a reading. If the banner
comes out, they do. The Basys 3 bitstream is built and decodes, and has
not been loaded either. Neither has the 60 MHz build (`SYS_DIV = 1`), which
is the other open question: "The clock" above says what the board run
must check.
