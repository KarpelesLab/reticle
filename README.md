# reticle

[![CI](https://github.com/KarpelesLab/reticle/actions/workflows/ci.yml/badge.svg)](https://github.com/KarpelesLab/reticle/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/reticle.svg)](https://crates.io/crates/reticle)
[![docs.rs](https://img.shields.io/docsrs/reticle)](https://docs.rs/reticle)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A VHDL / Verilog compiler written **from scratch in Rust**. The default
build has no crate dependencies. Optional device support uses two sibling
Karpeles Lab crates, `rawusb` and `compcol`.

Reticle is intended to grow into one self-contained hardware toolchain:

- **Frontends** for Verilog-2005 / synthesisable SystemVerilog and VHDL-2008,
  both lowering to a single intermediate representation so mixed-language
  designs need no special handling.
- **Simulation** with an event-driven 4-state simulator, VCD / FST waveforms,
  and a Rust co-simulation API for writing testbenches as `#[test]`s.
- **Synthesis** with flip-flop, memory and FSM inference, an AIG-based logic
  optimiser, and LUT and standard-cell mapping.
- **Targets** for FPGA (device databases, placement constraints, an own
  placer and router for open families, interop with nextpnr and vendor tools)
  and ASIC (Liberty, LEF / DEF, static timing analysis).
- **Verification** through bounded model checking and equivalence checking
  on an in-crate SAT solver.
- **IP integration**: a manifest format for third-party IP, bus interface
  abstractions (AXI, Wishbone, APB), black-box handling for encrypted vendor
  cores, a static registry index, an IP-XACT importer, and a first-party IP
  library tested through the simulator.

The full plan, ordered by dependency and with a definition of done for each
phase, is in [ROADMAP.md](ROADMAP.md).

## Status

Early, but the middle of the pipeline runs end to end. What works today:

| Stage | State |
|-------|-------|
| Verilog / SystemVerilog | preprocessor, lexer, parser, 28-rule linter, elaboration and lowering to the IR |
| VHDL-2008 | lexer, parser, semantic analysis, elaboration and lowering to the IR, with std, std_logic_1164, numeric_std, numeric_bit, math_real and the Synopsys packages bundled |
| Unified IR | design model, validator, round-tripping `.rtl` text format |
| Simulation | event-driven 4-state simulator, VCD and FST waveforms, concurrent assertions over an SVA and PSL subset, line and toggle coverage, an interactive session, Rust co-simulation API |
| Synthesis | process lowering, flip-flop / latch / memory / FSM inference, optimisation passes, AIG optimiser, LUT and standard-cell mapping, post-synthesis equivalence checking |
| Emission | Verilog, VHDL, Yosys JSON, BLIF, EDIF |
| Formal | CDCL SAT solver, bit-blaster, bounded model checking, k-induction, equivalence checking |
| ASIC | Liberty, LEF and DEF readers and writers, standard-cell mapping with flip-flop matching, SDC output and an OpenROAD hand-off |
| Timing | static timing analysis with setup and hold, path reports, clock domain crossing checks |
| IP | manifests with dependency resolution and a lock file, bus interfaces, generated interconnect, encrypted-core black boxes, a static registry index, IP-XACT import |
| Tooling | Verilog and VHDL formatters, a language server for both, an incremental build cache, an HTML schematic and reference viewer |
| Embedding | C ABI for use from another tool, and a WebAssembly build with a browser playground under `web/` |
| FPGA | device database (iCE40, ECP5, Xilinx 7 series, Zynq UltraScale+, generic), primitive mapping, placement and IO constraints, nextpnr and vendor export |

Both languages go all the way through, from source to a synthesised
netlist, a simulation or a proof.

```sh
reticle build   --synth reticle.proj
reticle search  --index registry/ fifo
reticle add     --index registry/ uart_lite ^1.2.0
reticle check   counter.v counter.vhd design.rtl
reticle fmt     --write counter.v
reticle synth   --report --lut 4 --output netlist.rtl counter.vhd
reticle emit    --format verilog netlist.rtl
reticle sim     --vcd waves.vcd --coverage cov.info testbench.v counter.v
reticle sim     --interactive testbench.v counter.v
reticle verify  --depth 20 --trace cex.vcd design.rtl
reticle verify  --lower-assertions --expect-asserts 1 monitor.sv
reticle fpga    --device ice40-hx1k-tq144 --constraints pins.rcf blinky.v
reticle asic    --liberty cells.lib --verilog netlist.v counter.v
reticle timing  --constraints clocks.rcf design.v
reticle timing  --cdc design.v
reticle cache   --top top --output design.rtl leaf.v mid.v top.v
reticle viewer  --synth --output-dir docs/design counter.v
reticle lsp     # started by an editor, speaks the Language Server Protocol
```

Use `reticle verify --lower-assertions` to check combinational and clocked
assertions in SystemVerilog or VHDL, including independent clock domains.
SystemVerilog also supports fixed-cycle implications. Use
`reticle synth --verify` to check that synthesis preserves behaviour.
[The verification guide](docs/equivalence.md#checking-design-assertions)
covers sampling, property counts and the treatment of unknown initial bits.

`reticle fpga` runs the whole target flow and writes the netlist and
constraints the next tool reads, checking first that every cell is a
primitive the device actually has. Which tool that is depends on the
family: `nextpnr-ice40` and `nextpnr-ecp5` read a JSON netlist and a
`.pcf` / `.lpf`, and the Xilinx 7 series takes structural Verilog, an
`.xdc` and a Vivado script instead.

```sh
# A Digilent Basys 3 (Artix-7 XC7A35T): three files and the command
# that turns them into a bitstream.
reticle fpga --device xc7a35t-cpg236 --constraints board/basys3.rcf blinky.v
vivado -mode batch -source blinky.tcl
```

Reticle can also write the 7-series bitstream itself, from Project
X-Ray's chip database (public domain). The first run downloads a pinned,
hash-checked copy into `~/.cache/reticle`; `reticle fetch` does it ahead
of time, and `--chipdb` points at a copy of your own:

```sh
reticle fpga --device xc7a35t-cpg236 \
    --constraints examples/basys3/sw_led.rcf \
    --bitstream sw_led.bit examples/basys3/sw_led.v
```

On a Basys 3, `sw_led` followed two switches and `blink.v` blinked at
the expected rate using a 100 MHz pad clock, a global buffer and
twenty-six flip-flops. A separate test, `carry_where.v`, checked all
26 bits of a routed `CARRY4` chain against a control.
[`docs/fpga-xray.md`](docs/fpga-xray.md) sets out exactly what is and is
not established, and `docs/fpga.md` says the same for the rest of the
7-series support.

A second real fabric is read the same way, Gowin's, from Project
Apicula's prebuilt chip database: `src/fpga/devices/gowin.dev` describes
the GW2A-18 of a Sipeed Tang Primer 20K and `fpga::apicula` turns that
database into the same architecture, and the same place and route write
a `.fs` for it. One design has run on that board and been watched
working: a button through a lookup table to an LED
(`examples/primer20k`). Nothing clocked routes on it yet;
[`docs/fpga-gowin.md`](docs/fpga-gowin.md) says exactly what is and is
not established.

```sh
cargo build --features cli,apicula,program
reticle fpga --device gw2a-18-pg256 \
    --constraints examples/primer20k/key_led.rcf \
    --bitstream key_led.fs examples/primer20k/key_led.v
reticle program key_led.fs
```

A third is the programmable logic of a Xilinx Zynq UltraScale+, the
XCZU7EV on a ZCU104, from Project U-Ray's databases. There a design talks
to Linux rather than to pins: its ports are the processor's EMIO GPIO
lines and its clock is the processor's `PL_CLK0`, and the output is a
`.bin` that Linux's FPGA manager loads. A 32-bit counter built this way
counted at 100.000 MHz on the board, read from Linux.
[`docs/fpga-uray.md`](docs/fpga-uray.md) says exactly what is established,
including that the clock network is still borrowed from the board's own
PYNQ image (`--borrow-clock`).

```sh
reticle fetch prjuray-db prjuray-db-2020
reticle fpga --device xczu7ev-ffvc1156 \
    --constraints examples/zcu104/counter.rcf \
    --bitstream counter.bit --borrow-clock base.bit examples/zcu104/counter.v
```

### Loading one into a board

`reticle program` puts a bitstream into an attached Xilinx 7-series or
Gowin GW2A part over JTAG, through the FTDI adapter a Digilent Basys 3 or
a Tang Primer 20K dock carries on board, with no vendor tool and nothing
else installed:

```sh
cargo build --features cli,program
reticle program --probe        # read IDCODE and status, write nothing
reticle program design.bit     # or design.fs
```

It writes the part's volatile configuration memory only; a power cycle
undoes it, and there is no flash programming in the crate at all. The
FTDI MPSSE encoding, the IEEE 1149.1 TAP state machine and the UG470
configuration sequence are pure library code in `src/program` with no
I/O and no `unsafe`, tested against a model TAP rather than against a
board. Only the USB transport touches a device. The optional `program`
feature enables it through `rawusb`.

It was proved first on a Basys 3, loaded with Project X-Ray's own
Vivado-built harness bitstream, which asserts `DONE`.
[`docs/programming.md`](docs/programming.md) says exactly what that
does and does not establish.

There is a second transport, for boards with no FTDI part on them: a
Great Scott Gadgets **Cynthion** reaches its Lattice ECP5 through a debug
microcontroller running Apollo firmware, over USB control requests.
[`docs/apollo-protocol.md`](docs/apollo-protocol.md) is Reticle's own
specification of that wire protocol, written before the implementation
and the thing the implementation was written from, with the provenance
and confidence of every fact and a section on what the board later
contradicted. The two transports share `jtag::Plan` and nothing below it,
because an MPSSE is a shift engine told about TMS and Apollo is a TAP
controller told about states.

Over that transport the Cynthion's **LFE5U-12F has taken a bitstream this
project compiled from Verilog and asserted `DONE`** — six output pads tied
to a constant, constrained to the board's six FPGA LEDs, built from
Project Trellis' own database. The first time, the board's owner looked and
the **LEDs were dark**: a bank's `BANK.VCCIO` setting, which lives in a
tile no pad owns, was not being written. That bit is written now and
checked against what Lattice's own packer wrote for the same board, and
with the corrected bitstream in the part the owner reported **all six LEDs
on**. `DONE` had been high both times, which is the lesson: it says a
bitstream was accepted, not that it configures what the design asked for.
Only a person looking told the two runs apart.
On 2026-09-26 the backend gained **interconnect**, and a design with
something to route was built and loaded into the same part:
`testdata/fpga/cynthion/button_led.v`, the board's USER button through
about thirty rows of the die and a lookup table to two of its LEDs. The
owner held the button and **the two LEDs swapped**, so a routed design
works on this part: two signals, twenty-three programmable connections,
Verilog to configured silicon with no vendor tool anywhere. Two further
bugs of the same family as the dark LEDs were caught *before* asking the
board, by reading what Lattice's own packer writes in full for a cell
rather than diffing against it — the second being an input pad's pull
mode, whose default fights this board's pull-up and would have held the
pin low whatever anybody pressed.
On the same day it gained the **global clock network**, and
`testdata/fpga/cynthion/clock_blink.v` — a counter off the board's own
60 MHz oscillator, blinking two LEDs in antiphase at 0.89 Hz — was loaded
into the same part and accepted, with every one of its 26 flip-flops clocked
off a global network and all 2491 of its configuration bits decoding back
into exactly the arcs the router chose. The owner watched them **blink and
swap, at a rate that looked right** — 0.89 Hz was chosen because a counter
bit out by one reads 0.45 or 1.8 Hz and is obvious by hand.
[`docs/fpga-trellis.md`](docs/fpga-trellis.md) says what was checked
besides looking.

Sources of one language are elaborated together, so a testbench and the
modules it instantiates go on one command line. A design already in the
`.rtl` IR text format is accepted anywhere a source file is.

## Worked examples and guides

Complete systems are built out of the IP library in `examples/`, each
with a project manifest, a little user HDL and a test that drives it from
the manifest to the files `nextpnr` reads — or, for the one that ends on
a board, to a bitstream this compiler wrote and a terminal a person
typed at:

- [`examples/soc`](examples/soc) — a RISC-V system on chip around
  [`ip/cpu/rv32i`](ip/cpu/rv32i) and [`ip/bus/uart`](ip/bus/uart) that
  prints a line over a serial port.
- [`examples/mos6502_computer`](examples/mos6502_computer) — the same
  system around [`ip/cpu/mos6502`](ip/cpu/mos6502): one bus, RAM at the bottom
  for zero page and the stack, ROM at the top for the vectors.
- [`examples/mos6502_monitor`](examples/mos6502_monitor) — that machine
  with a keyboard: a machine-language monitor in 272 bytes of ROM, a
  65C51-style ACIA, and its console on a USB serial port through
  [`ip/usb/usb_cdc_acm`](ip/usb/usb_cdc_acm) on a Cynthion's ULPI transceiver.
  It examines memory, deposits bytes and runs code, and it is checked
  against a transcript recorded from a second implementation of the same
  interface. **This one runs on a real part**, and the host's baud rate
  reaches both a register the 6502 reads and a real 8N1 waveform on a
  pin.
- [`examples/apple2`](examples/apple2) — an Apple II-compatible machine
  with 48 KiB, the interleaved text page at `$0400` and video through
  [`ip/video/dvi_tx`](ip/video/dvi_tx) on an ECP5 or
  [`ip/video/vga_out`](ip/video/vga_out) on a Digilent Basys 3, running
  a monitor ROM and a character generator written for the example. Its
  tests decode the 40 x 24 character screen back out of a whole frame of
  video — once off the DVI colour bus and once off the VGA pins.
- [`examples/nes`](examples/nes) — an NES-compatible console around
  [`ip/cpu/mos6502`](ip/cpu/mos6502) with `DECIMAL_MODE = 0`, which is what
  the processor in an NES is, plus [`ip/video/ppu2c02`](ip/video/ppu2c02)
  and [`ip/video/dvi_tx`](ip/video/dvi_tx) on an ECP5 or
  [`ip/video/vga_out`](ip/video/vga_out) on a Digilent Basys 3. It runs a
  demo written for the example and contains no part of any commercial
  cartridge; the test compares every one of a frame's 61,440 pixels against
  a frame buffer computed from the documentation, and a second one reads a
  whole 640 x 480 frame back off the VGA pins with the palette truncated to
  the board's four bits a channel.
- [`examples/n64`](examples/n64) — the first part of a Nintendo 64
  compatible console: [`ip/cpu/vr4300`](ip/cpu/vr4300) running from
  RDRAM that is [`ip/memory/n64_rdram`](ip/memory/n64_rdram) on an SDRAM,
  with [`ip/bus/n64_mi`](ip/bus/n64_mi),
  [`ip/bus/n64_pi`](ip/bus/n64_pi), [`ip/video/n64_vi`](ip/video/n64_vi),
  [`ip/audio/n64_ai`](ip/audio/n64_ai) and
  [`ip/bus/n64_si`](ip/bus/n64_si). It boots a cartridge image through a
  boot stub written for the example, prints what the program writes to
  its debug port, scans out a framebuffer the program draws, plays its
  samples and reads a controller. The console includes the
  [RSP](ip/cpu/n64_rsp) and the [RDP](ip/video/n64_rdp), which draws
  shaded and textured triangles with blending and depth testing.
  Video filtering is off by default. No game, third-party boot ROM or
  cartridge boot code is included.
  See [`docs/n64.md`](docs/n64.md) for the plan through step 7.

### Somebody else's VHDL

Everything in `examples/` was written here, which is a weak test of a
compiler. [`docs/vhdl-corpus.md`](docs/vhdl-corpus.md) points the VHDL
front end at a real, independent library instead — CERN's
[Colibri](https://gitlab.com/colibri-cern/colibri), 103 sources of
production gateware with its own self-checking testbenches — and reports
what happens, which today is: **all 231 of its files parse, 77 of its 103
design sources analyse without an error, 20 of its 90 entities elaborate,
and two of them (the 8b/10b codec) have been simulated.** None of its
testbenches run, because every one of them needs VUnit, UVVM or OSVVM. The
exercise found eighteen defects in Reticle, all fixed, each pinned by a
test that needs no corpus; that page lists them and the VHDL that is still
unsupported. One clone and one environment variable are enough to run it
yourself.

[`docs/writing-a-cpu.md`](docs/writing-a-cpu.md) is the guide behind the
processors in them: how to package a processor as IP, from the manifest
and the bus contract to testing a core so the test cannot agree with a
wrong core, cycle accuracy, interrupts and reset, reproducing documented
quirks, and what the two cores cost on real parts. The machinery itself
is in [`docs/ip.md`](docs/ip.md) and the blocks in
[`docs/ip-library.md`](docs/ip-library.md).

[`docs/synthesis-performance.md`](docs/synthesis-performance.md) is where
synthesis spends its time, sampled rather than guessed: how to profile this
compiler on a machine with no `perf`, which stage actually dominates a
lookup-table mapping (it was not the one that looked guilty), what the
mapping equivalence check costs once it is told apart from the generic one,
and what is left.

## Building

```sh
cargo build --release
cargo test
./target/release/reticle --help
```

The default features are `verilog`, `vhdl`, `sim`, `synth` and `cli`. The CLI
also enables `formal`, `fpga`, `asic`, `timing`, `ip`, `lsp`, `cache` and
`viewer`. Use `--no-default-features --features verilog` for a library
with just the Verilog frontend. The `ffi` and `wasm` interfaces are optional,
as are `program` for USB and `apicula` and `icestorm` for compressed device
databases. See [`Cargo.toml`](Cargo.toml) for the feature definitions.

## Design principles

- **One IR.** Everything after elaboration works on the same data structure.
- **Precise diagnostics.** Every IR object carries a span back to source, and
  errors are rendered rustc-style with excerpts.
- **No foreign code.** Hand-written lexers, parsers, simulator, SAT solver
  and codecs, so the toolchain is auditable and builds anywhere Rust does,
  including WebAssembly.
- **Library first.** The CLI is a thin wrapper; testbenches, generators and
  build scripts use the crate directly.
- **Sans-I/O core.** The library never touches the filesystem.

## License

MIT, see [LICENSE](LICENSE).
