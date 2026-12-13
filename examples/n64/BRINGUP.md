# N64 color bar diagnostic

The program in [`sw/bringup.s`](sw/bringup.s) boots with the console's
own stub. A successful run prints `N64` followed by a newline on the
IS-Viewer port and draws four equal bars in red, green, blue and white.
It needs no game, BIOS or external assembler.

## Run in simulation

Run these commands from the repository root.

```sh
cargo test --locked --all-features --test n64_bringup --test n64_xbus --test n64_hold -- --nocapture
cargo test --locked --all-features --test ip_sdram_burst -- the_xc7_pins_capture_reads_after_calibration
```

The first run assembles the source and compares it with the committed
hex. It starts with an empty cartridge area, waits for the controller's
200 µs startup and calibration, and checks all 2,048 loader writes. The
SDRAM model checks commands and supplies an ideal fixed-latency read
path. A separate run streams the same image from a simulated SD host.
The second command exercises the XC7 PHY against simulated pins.
None of these tests measures a board's signal timing.

### Replay XBUS after mapping

For a slower check, simulate the exported RDP with the XC7 primitive
models. This compares the three DMEM list placements and a register test
with the reference executor. It checks the mapped datapath before routing.

```sh
cargo build --locked --bin reticle
mkdir -p target/n64/rdp
target/debug/reticle fpga ip/video/n64_rdp/rtl/n64_rdp.v --top n64_rdp \
    --device xc7a100t-fgg484 --speed-grade 2 --output-dir target/n64/rdp --verify
RETICLE_RDP_NETLIST="$PWD/target/n64/rdp/n64_rdp.v" RETICLE_RDP_CASES=xbus,registers \
    cargo test --locked --all-features --test ip_n64_rdp -- --exact the_mapped_netlist_runs_the_corpus --nocapture
```

## Use an existing cartridge loader

To make a 4 KiB, big-endian `.z64` file, run this from the repository root.

```sh
python3 - <<'PY'
from pathlib import Path
rom = bytes.fromhex(Path("examples/n64/sw/bringup.hex").read_text())
assert len(rom) == 1024 and rom[:4].hex() == "80371240"
out = Path("target/n64/reticle-bars.z64")
out.parent.mkdir(parents=True, exist_ok=True)
out.write_bytes(rom.ljust(4096, b"\0"))
PY
```

Select the image's own boot code (`boot_ipl3 = 1`), NTSC
(`tv_type = 1`) and seed `0x3F`. Use the default CPU caches, RSP and RDP.
The image targets this console's boot stub. Its header contains no
commercial boot code or retail cartridge checksum. For the SDRAM
loader, write the first halfword `0x8037` at word address `0x600000`.
For the SD backend, use a contiguous extent starting at `rom_base_lba`.

The stub copies the image to RSP DMEM and jumps to `0xA4000040`. The
program uses PI DMA to copy the first KiB to RDRAM at `0x1000` and
continues through the instruction cache. It draws three bands with a
display list in RDRAM. The white band uses a second list at DMEM
`0xff8`, `0x000` and `0x008` over XBUS. After SYNC_FULL the CPU checks
DPC_STATUS for `0x81`, DPC_CURRENT for `0x1010` and four uncached words
in the framebuffer at `0x100000`. A mismatch prints `FAIL`. The VI
repeats the 320-pixel row vertically and doubles each pixel horizontally.

## Map a standalone XC7 test

For a board without a cartridge loader, the diagnostic wrapper includes
the cartridge in block RAM. Build Reticle and export the mapped design.

```sh
cargo build --locked --bin reticle
RETICLE="$PWD/target/debug/reticle" examples/n64/board/build.sh target/n64/xc7 --verify
```

The output directory contains structural Verilog, XDC and a Vivado
script for the XC7A100T-FGG484 speed grade 2. The report should list
both `test_cart.image` and `console.core.boot.rom` as initialised.
`--verify` checks the combinational mapping. It does not check routing,
timing or memory initialization on the device.

The standalone top mapped to 38,751 LUT6, 12,117 flip-flops, 40 DSP48E1,
8 RAMB36E1 and 31 RAMB18E1. With the simulated read pipeline the
diagnostic reached `passed` after 212,050 clocks, including startup
and calibration, with 94,405 retired instructions and no traps.

Provide two buffered clocks, `clk` at 62.5 MHz and `clk_ref` at 200 MHz.
Hold `rst_n` low until both are stable. The wrapper resets IDELAYCTRL
for 16 reference cycles, synchronises its ready signal and then starts
the console. Connect the SDRAM ports to a 32 MiB W9825G6KH x16.
The supplied [clock constraints](board/bringup.rcf) leave pins, I/O
standards and external timing to the board project. Add them before
implementation. The build script accepts extra `--constraints` files
by absolute path. The four pins in `board/timing.rcf` belong to a
separate timing harness.

| Output | What to look for |
|---|---|
| `ready` | SDRAM initialisation and calibration both succeeded. If all status pins stay low, check clock lock, reset and IDELAYCTRL first. |
| `loaded` | The loader transferred every halfword and released the console. |
| `passed` | The signature and first 640 active RGB samples agreed, 160 per band. |
| `failed` | Calibration failed, a byte or pixel differed, or one second elapsed after the synchronised delay-ready signal. |

`passed` and `failed` latch until reset. For a display, consume
`vid_r/g/b` only on `vid_valid`. The wrapper provides sync and frame
signals. The board supplies the display interface. A passing line checks
the path through scan-out, leaving audio, controls, later frames and
the full system-test ROM for separate checks.
