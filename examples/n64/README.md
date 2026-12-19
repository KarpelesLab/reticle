# A Nintendo 64 compatible console from the IP library — the first part of one

A console that boots a cartridge image out of SDRAM, runs it on a
VR4300 from RDRAM, prints what the program writes to its debug port,
scans a framebuffer the program drew out as a pixel stream, plays the
samples it queues, and tells it what one controller's buttons are.
The [RSP](../../ip/cpu/n64_rsp) and [RDP](../../ip/video/n64_rdp)
are included. The RDP draws shaded and textured triangles, blends them
with the framebuffer and checks depth. It fetches display lists from
RDRAM or from RSP DMEM over XBUS. Texture level-of-detail selection
remains open. Scan-out is unfiltered by default.
Set `VI_FILTER` on `n64_console` or `n64_core` for the optional horizontal filter.
Set `VI_READ_AHEAD=1` to overlap two ordered video reads. On a missed
deadline `vi_late` pulses, the previous complete row repeats and outstanding
replies drain before the next fetch. See [`docs/n64.md`](../../docs/n64.md) for the design plan.

**There is no game here and there will not be one.** Every commercial
N64 cartridge is copyrighted. So is the boot ROM in the console's PIF
chip and so is the boot code at the start of every cartridge, and the
CIC that pairs with it is lockout silicon. None of it is in this
repository, none of it is needed, and none of it was read. What runs at
the reset vector is [`sw/boot.s`](sw/boot.s), written for this example;
what runs after it in the tests are programs written in
[`tests/n64_console.rs`](../../tests/n64_console.rs). The *hardware* is
a different matter: what a VR4300 does with an opcode and what the PI
does with a misaligned DMA are publicly documented facts about a
machine, and this is an implementation of them from that documentation.
**No emulator's source and no other FPGA core's source was read**, for
any part of it.

**Start with the [color bar diagnostic](BRINGUP.md).** It boots without
an external cartridge, runs a program in RDRAM and checks the graphics
and text outputs. The standalone XC7 wrapper needs a board pinout and
clocks. A separate board with a display ran an earlier revision on
10 December 2026. The [design notes](../../docs/n64.md) record three
XBUS failures in that run. The new connection has simulation coverage.

## What is here

```text
examples/n64/
  reticle.proj          console sources and IP dependencies, including the optional SD host
  rtl/n64_l2.v          optional second level for CPU cache refills (see L2.md)
  rtl/n64_cpu_link.v    optional clock crossing for the cached processor
  rtl/n64_core.v        the console without its SDRAM controller: the map, the clock, the reset
  rtl/n64_cart.v        the cartridge bus's devices: a ROM image in SDRAM, and IS-Viewer
  rtl/n64_cart_sd.v     the same cartridge bus with the ROM streamed off an SD card (ROM_SOURCE = 1 or 2)
  rtl/n64_sd_cache.v    that card's blocks kept in the SDRAM the console does not use (ROM_SOURCE = 2)
  rtl/n64_cartsave.v    optional save SRAM
  rtl/n64_cartflash.v   optional save FlashRAM
  rtl/n64_blkdev.v      a block-device port on the cartridge bus: N64 software reads/writes 512-byte blocks (BLKDEV = 1)
  rtl/n64_boot.v        the reset vector: the stub and a configuration word
  rtl/n64_console.v     the board-neutral top: n64_core and sdram_burst, wired
  rtl/n64_bringup.v     autonomous loader and text and pixel checks
  rtl/n64_bringup_xc7.v the diagnostic, the console and the 7-series SDRAM PHY
  board/build.sh        map the diagnostic for the XC7A100T
  board/bringup.rcf     its two input clock periods
  sw/bringup.s          original cartridge program, assembled in bringup.hex
  rtl/n64_timing.v      the top behind four pins, to be timed
  board/timing.rcf      those four pins and the clock
  sw/boot.s             the boot stub, in MIPS assembly
  sw/boot.hex           it assembled, which n64_boot loads with $readmemh
ip/cpu/vr4300           the processor: integer core, CP0 and, as a parameter, the FPU
ip/memory/n64_rdram     RDRAM on SDRAM, the arbiter, the RI registers
ip/bus/n64_mi           interrupt flags and masks
ip/bus/n64_pi           the cartridge bus: registers, direct access, DMA
ip/video/n64_vi         the raster and the framebuffer's scan-out, optional filter
ip/video/n64_rdp        the display list, rasteriser and pixel pipeline
ip/audio/n64_ai         the audio DMA and its sample stream
ip/bus/n64_si           the SI, PIF RAM and its command byte, a controller
ip/cpu/n64_rsp          the RSP: its core, vector unit, two memories, registers and DMA
ip/memory/sdram_burst   the SDRAM controller under it all
tests/n64_asm           the assembler the stub and the test programs are written for
tests/n64_bench         the console in simulation, with a model of the SDRAM on its pins
tests/n64_console.rs    programs run on it
tests/n64_lockstep.rs   the same program on it and on the executor of tests/n64, step for step
```

## The machine, as built

### The map

`n64_core` decodes the processor's bus by the console's physical map
(the n64brew wiki's *Memory map* page):

| Address | What answers |
|---|---|
| `0000_0000`–`03EF_FFFF` | RDRAM: 8 MiB, or 4 with `EXPANSION` 0; the rest reads zero |
| `03F0_0000`–`03FF_FFFF` | RDRAM's own registers: answered, read zero, writes dropped |
| `0400_0000`–`040F_FFFF` | [`n64_rsp`](../../ip/cpu/n64_rsp): its two memories, its registers, its program counter |
| `0410_0000`–`041F_FFFF` | [`n64_rdp`](../../ip/video/n64_rdp): the DP registers |
| `0420_0000`–`042F_FFFF` | **a stub**, where the RDP's span registers are: see below |
| `0430_0000` | [`n64_mi`](../../ip/bus/n64_mi) |
| `0440_0000` | [`n64_vi`](../../ip/video/n64_vi) |
| `0450_0000` | [`n64_ai`](../../ip/audio/n64_ai) |
| `0460_0000` | [`n64_pi`](../../ip/bus/n64_pi) |
| `0470_0000` | the RI registers, in [`n64_rdram`](../../ip/memory/n64_rdram) |
| `0480_0000` | [`n64_si`](../../ip/bus/n64_si) |
| `0500_0000`–`1FBF_FFFF` | the cartridge bus, through `n64_pi` |
| `1FC0_0000`–`1FC0_07BF` | `n64_boot`: the stub, until the PIF is told to lock its ROM, then zeros |
| `1FC0_07C0`–`1FC0_07FF` | PIF RAM, in `n64_si` |
| `1FD0_0000`–`7FFF_FFFF` | the cartridge bus again |

**Anything else is never answered**, and the processor waits for ever,
which is what a console does with an address its RCP does not decode.

**The RDP** is `n64_rdp` as far as that package is built, which its
README says exactly. It is on both of its register ports — the
processor's at `0410_0000` and the RSP's COP0 8 to 15 — fetches its
list from RDRAM and writes its pixels there on `n64_rdram`'s third
port, raises the DP interrupt into `n64_mi`, and has it cleared by
MI_MODE's bit 11. **Its ninth bits are stored**: it writes them on bits
17 and 16 of its port and `n64_rdram` keeps them, a byte of SDRAM for
each word, where the RDP's port and the VI's read them back and nobody
else's does. The RDP uses those bits for coverage when reading 16-bit
pixels, as does the VI when filtering is enabled. `RDP` 0 leaves the
rasteriser out.

**The stub.** The RDP's span registers at `0420_0000` are answered by a
stub so that a program which touches them does not hang: every word
reads zero and what is written is dropped. **That is an answer with
nothing behind it.** `RSP_STUB` 0 takes the stub away. `RSP` 0 or `RDP`
0 leaves that block out, and the stub then answers for it too, with
`SP_STATUS` reading halted.

RDRAM's own registers are the one place an answer is given with nothing
behind it. There are no Rambus devices to have them; a console's boot
code writes them, the stub here does not, and they read zero.

### Processor and console clocks

The default build runs the processor, RCP and SDRAM on **62.5 MHz**.

A console has three rates — the processor's 93.75 MHz, the RCP's 62.5
and a video clock. `docs/n64.md` §4 planned the first two from one PLL.
A processor clock of 93.75 MHz leaves 10.667 ns per cycle. The processor
and the console each need to meet their own clock period.

A board can supply a separate, faster `cpu_clk` to `n64_core` with
`CPU_ASYNC=1` and `CACHE=1`. Enabling snapshots also requires
`SS_CPU_STREAM=1` and `SS_PREPARE=1` to use the second clock. Other
configurations run both domains on `clk`. The uncached processor can
withdraw a speculative read. Include
`rtl/n64_cpu_link.v`, `ip/memory/fifo_async/rtl/fifo_async.v` and
`ip/util/cdc_sync/rtl/cdc_sync.v` in a split-clock build. Keep reset
asserted until both clocks are stable. Set `COUNT_NUM=1`, `COUNT_DEN=2`
for a 93.75 MHz processor so Count still advances at 46.875 MHz.

The bridge queues one request for an entire cache line read. It queues
each write beat separately, waiting for the console to accept the last
beat before reporting completion. This also orders single-word I/O.
Each receiver clocks the FIFO head into its own registers before exposing
the request or response. A stalled receiver holds its word. On acceptance
it can load the next word on the same edge, sustaining a beat per clock.
This adds one console clock and one CPU clock per round trip.
`tests/n64_cpu_link.rs` checks
ordering, stalls, reset in flight, dirty evictions and a VI interrupt
waking the processor through MI at a 3:2 clock ratio in simulation.
Check both clocks in the routed design before using it on a board.

**Checked on the CPU alone.** On 15 December 2026 the
[`vr4300_timing`](../../testdata/ip/vr4300_timing.v) harness with FPU
and caches enabled and `PREFETCH=2` routed at 13.10 ns with the held
fetch stream. Selecting the instruction before EXEC and keeping the
overflow check off branch control reduced that estimate to 11.65 ns
(85.8 MHz). The longest path ended at a floating-point register file
data input. Both runs used Reticle `d308aaad`, XC7A100T-FGG484 grade 2,
a 10.667 ns constraint, placement effort 1 and seed 3. All 21,399 and
21,390 signals with readers routed respectively. Every set bit decoded,
the selected arcs matched the route and block RAM ties, and all frame
ECCs checked. This measures one placement of the processor. The full
console needs a separate timing check.

On the same harness and device, Reticle `c8e8d913` routed the processor
from `f773d340` at 10.72 ns. Giving floating-point arithmetic its own
first operand read port brought the estimate down to **10.45 ns**.
All 21,574 signals with readers routed, all frame ECCs checked and the
decoded interconnect matched the route and block RAM ties. This trial
changed only the FPU read ports relative to `f773d340`. The margin
of 0.22 ns applies to that standalone placement.

The earlier estimates of 68 and 82.6 MHz were for previous versions.
At 82.6 MHz the longest path ran from the adder's overflow and trap
decision through exception entry to the Status write enable. Splitting
every instruction across two cycles would cost more throughput than
that change in frequency could recover.

The SDRAM runs at 62.5 MHz with CAS latency 2 (`CLK_PS` 16000).

**The video clock is an enable, not a clock.** The VI counts quarter
pixels and the AI sample periods by `vclk_en`, a pulse `VCLK_NUM` times
in every `VCLK_DEN` cycles of `clk`: 12 170 453 in 15 625 000 by
default, which is NTSC's 48.681812 MHz out of 62.5 MHz. The pulses are
as even as that fraction allows — three or four cycles in every five —
so a pixel's strobe moves by a `clk` cycle against an ideal pixel clock
and never drifts. A PAL console is another pair of numbers
(49.656530 MHz) and is not selected by `tv_type`: it is a parameter.

**Time is kept honest all the same.** The processor's `Count` advances
on `count_tick`, pulsed three cycles in every four: 46.875 MHz, half the
real part's clock, which is the rate the VR4300 manual gives for it.
Software that times itself by `Count` sees real time and a slow
processor, not a slow clock. `COUNT_NUM` and `COUNT_DEN` are the ratio,
for a board whose clock is something else.

### CPU memory options

These parameters on `n64_console` and `n64_core` default to zero.
They can be enabled independently.

| Parameter | Effect |
| --- | --- |
| `CPU_BYPASS = 1..3` | Bound how many RDP, RSP, PI or SI requests can go ahead of a waiting CPU. VI and AI retain priority. Select the next owner while the current request finishes. |
| `L2 = 1` | Serve repeated instruction and data refills from [64 KiB and 32 KiB of block RAM](L2.md). Writes from any client invalidate overlapping lines. |
| `BUFFER_LINES = 1` | After a writeback wins arbitration, accept one CPU word per clock into a [line buffer](../../ip/memory/n64_rdram/README.md#buffered-line-writes) while the port sends its halfwords. |

The last two options require `CACHE = 1`. Bounded arbitration adds two bits to the save vector.
The processor's own cache sizes and the software rules for DMA are
unchanged. The cartridge cache described below is independent.

In [the console test](../../tests/n64_console.rs),
`refills_observe_writebacks_uncached_aliases_and_pi_dma` runs with
all three options enabled. A program drops its L1 copy to force an L2
hit, then checks the next refill after a dirty writeback, an uncached
store and a PI transfer to the same address.

### Snapshot port

`SS_ENABLE=1` exposes the console state. A snapshot belongs to the same
cartridge and core configuration, including the memory size and optional
devices. A host must store three parts together.

| Part | Transfer |
|---|---|
| Scalar registers | Copy `ss_o` at the pause boundary and restore with `ss_i` and `ss_we`. Use the exact generated port width. |
| On-chip memories | Select regions 0–15 with `ss_mem_sel` and words with `ss_mem_addr`. The [core header](rtl/n64_core.v) lists widths and lengths. The three [CPU regions](../../ip/cpu/vr4300/README.md#snapshot-of-cp1-and-the-primary-caches) include CP1 operations, both primary caches and their read latches. |
| External memory | Transfer `0x300000` 16-bit words without expansion or `0x600000` with it. The first two thirds are RDRAM, the rest the packed ninth bits. The port translates the address for each cartridge layout. |

1. With the loader idle, assert `pause` on an edge where `ss_idle` is high.
   Keep it asserted through the transfer. This avoids outstanding controller
   responses. The CPU writeback buffer and VI read-ahead must drain.
   The L2 contains only clean data and starts cold after resume.
   A cached SD cartridge must finish its current transfer and
   waits to prefetch again until the console runs.
   With `SS_PREPARE=1`, first raise `ss_prepare` to inhibit new background
   reads. Wait for `ss_idle`, then register `pause` so the next rising edge
   is the first paused edge. Hold `ss_prepare` through that edge. This
   also excludes a video command that could leave a reply outstanding
   at the pause boundary. The high fanout pause can then come from a
   flip-flop. With the default `SS_PREPARE=0` this extra input is ignored.
2. Hold each on-chip address and selector through one rising edge before
   sampling `ss_mem_rd`. Set `SS_SYNC=1` to reuse the registered read ports
   for RSP IMEM and DMEM, texture memory and the VI line buffer. The cache
   arrays always use clocked reads. During restore, hold `ss_we` and the
   saved scalar vector while pulsing `ss_mem_we` with each word.
3. For each external word hold `ss_ram_req`, `ss_ram_addr`, `ss_ram_we`
   and write data `ss_ram_wd` through the edge with `ss_ram_ready` high.
   Read data is on `ss_ram_rd`. An out-of-range address raises
   `ss_ram_error` with the acknowledgement and issues no SDRAM command.
   Read back the last word after a restore to drain prior writes on the
   same port before releasing the CPU.
4. Release `pause` with both write strobes and the request low.

A serial host can use the registers themselves as a shift register when
all the cores are present. Shift only the fields below `SS_GLUE`, hold
`ss_we` high under `pause` and keep the 46 glue bits separate. Those
bits include reset, loader state and padded clocks. Suppress external
audio, video and debug output during the shift. Reload all registers
before releasing the machine. A partial restore requires a cold boot.

#### Separate processor clock

With the split-clock options above, preparation stops the processor
between transactions. Keep both clocks running. Wait for `ss_idle`,
assert `pause` and then drop `ss_prepare` as in step 1. Keep `pause`
high while transferring all three parts of the image.

For banks 0, 1 and 13 through 15, replace step 2 with a handshake.
Present `ss_mem_sel`, `ss_mem_addr`, `ss_mem_we` and `ss_mem_wd`
together with `ss_mem_req`. Keep them stable until `ss_mem_ready` is
high. Take read data then. Lower the request and wait for ready to
fall before the next request. The other banks keep their existing
protocol with `ss_mem_req` low.

Bank 0 now has 211 extra addresses, 32 through 242. Each access shifts
one byte on the processor clock. Read all 211 in order to save, or
write all 211 to restore. The low byte of each word carries the data.
The first 1,677 bits hold the processor state including the registered
decode results. The last 11 bits hold the Count accumulator, padded
with high zeros. Skip the 2,581 processor bits and ignore the Count
slot in the console vector. A serial host starts the console chain at
bit 2,581. A partial transfer requires a reset.

The processor stops between transactions and between floating-point
operations. A stop that lands on the clock an operation starts is
released and taken again, and `ss_idle` reports only a stop that held.
Bank 13 then carries the floating-point registers and control register
and nothing of an operation. Write bank 13 after bank 0 and before
banks 14 and 15: its word 36, the cache read registers, borrows the
cache words the stopped read ports address until those banks restore
them.

The processor starts with an empty branch predictor after either
operation. Execution can take a different number of clocks. The
[clock crossing tests](../../tests/n64_cpu_link.rs) check a stop
during a read, the complete byte chain, held requests, writes to
every processor bank and continuation of the interrupted program.
They also stop a cached loop four times, one of them during a divide,
overwrite the saved words with a pattern, put the image back and
compare every later register write with an uninterrupted run.

[Simulation tests](../../tests/n64_savestate.rs) cover a fresh console
resuming an in-flight divide, a dirty cache line, an uncached load from
restored external memory, and a pause with background SD reads. They do
not establish replay of an arbitrary graphics workload. The controller's
refresh phase and the cartridge cache are outside the image, so external
accesses can have different latency. Cartridge save chips, optional
peripherals and the debug text buffer need separate handling. A board
still needs a transport and persistent storage for the image.

### The SDRAM, and loading a ROM into it

One W9825G6KH, 32 MiB, holds all of the console's large memory. In
sixteen-bit words of the SDRAM's own address:

| Words | Size | What |
|---|---|---|
| `00_0000`–`3F_FFFF` | 8 MiB | RDRAM |
| `40_0000`–`5F_FFFF` | 4 MiB | RDRAM's ninth bits, a byte for each sixteen-bit word of RDRAM: word `a`'s two in SDRAM word `40_0000 + (a >> 1)`, bits 9:8 for an even `a` and 1:0 for an odd one |
| `60_0000`–`FF_FDFF` | 20 MiB less 1 KiB | the cartridge's ROM image, its offset 0 at word `60_0000` |
| `FF_FE00`–`FF_FFFF` | 1 KiB | the row the controller's read calibration writes its pattern in |

**A loader writes the ROM from SDRAM word `60_0000`**: the image's
bytes 2*i* and 2*i* + 1 are word `60_0000` + *i*, with **the byte at
the lower offset in bits 15:8**. A `.z64` image, which is big-endian,
goes in as it is, two bytes to a word. The image may be up to
20 970 496 bytes (`9F_FE00` words); the console reads nothing past it
as ROM, and an image shorter than what a program reads leaves the rest
as whatever the SDRAM held.

The sequence, on the loader port of `n64_console`:

1. Hold `hold` high from reset. The processor and the RCP stay in
   reset; the SDRAM controller initialises and calibrates.
2. Wait for `sdram_ready`. With calibration enabled (the board default),
   require `sdram_cal_ok` as well. The controller signals ready even if
   its tap search failed. In a simulation with calibration disabled,
   `sdram_cal_ok` stays low.
3. For each word: put its address on `ld_addr[23:0]` and its data on
   `ld_data[15:0]`, raise `ld_valid`, and hold all three until a cycle
   in which `ld_ready` is high; that is the word written. Then the
   next, with `ld_valid` low for at least one cycle in between or
   not — either works.
4. Drop `hold`. The boot stub runs and starts the ROM, one of two ways
   by the `boot_ipl3` input ("Booting", below).

How long a word takes was not measured; the ROM's reads the other way
take about seventeen cycles each, which would make twenty megabytes a few seconds
at 62.5 MHz. Raising `hold` again resets the console while preserving
SDRAM. A warm reset waits for outstanding RDRAM and SDRAM cartridge
reads to finish before restarting. A partially accepted RDRAM write
keeps its accepted beats and masks the rest, freeing the controller for
the loader. The loader may write any SDRAM word, including RDRAM.
The stub leaves the rest of RDRAM intact.

**Everything is big-endian in its word**, RDRAM as well: the byte at
the lower address is bits 15:8.

The controller has three clients: `n64_rdram` (which arbitrates the
console's own clients onto one port), the cartridge's ROM, and the
loader.

### ROM on an SD card

The SDRAM path above caps the ROM near 21 MiB — 8 MiB of RDRAM, 4 MiB of
its ninth bits and a calibration row leave only `9F_FE00` words of the
32 MiB chip for the image. A full 32 MiB ROM does not fit. For those,
`n64_core`'s `ROM_SOURCE` parameter picks a second cartridge backend,
`rtl/n64_cart_sd.v`, that streams the ROM off an SD card instead:

- **`ROM_SOURCE = 0` (the default)** is `n64_cart`, the ROM-in-SDRAM path.
  The console is byte-for-byte the one described above; nothing here is
  built and the SD pins are tied off. The project also includes the sources for the optional backends.
  The top-level tests elaborate both SD choices with the real `sd_host`.
- **`ROM_SOURCE = 1`** is `n64_cart_sd` with an `sd_host`
  ([`ip/memory/sd_host`](../../ip/memory/sd_host)). A PI cartridge read at
  `1000_0000 + off` becomes a byte offset `off` into the ROM file, read two
  bytes at a time through `sd_extent_reader` and returned as one word, the
  byte at the lower address in bits 15:8 — the order a `.z64` has, as in
  SDRAM. The offset is byte-addressed, so any ROM up to `SD_ROM_BYTES`
  (32 MiB by default, and up to the 256 MiB the 28-bit offset reaches) is
  served without the SDRAM cap. Beyond `SD_ROM_BYTES` the bus is open and a
  write to the ROM is dropped, as a real cartridge's is. The SDRAM's ROM
  client port goes idle; RDRAM and the loader keep their two.
- **`ROM_SOURCE = 2`** is the same cartridge with `rtl/n64_sd_cache.v`
  in place of `sd_extent_reader`: every block read off the card is kept
  in **all of the SDRAM the console does not use**, on the SDRAM's ROM
  client port, so the card is asked for a block once. What a program
  reads is the same, word for word; only how long it waits changes. "The
  card cached in the SDRAM", below.

**Where the ROM sits on the card is the board's to say, at run time.**
`rom_base_lba` is an input the board drives with the file's first 512-byte
block. The board works that out however it likes — a FAT/exFAT directory
lookup, a partition entry, a fixed place — and hands in the block number;
**no file system is parsed in hardware**, and the ROM must be one
contiguous run of blocks (a fragmented file would need the offset-to-block
mapping done in front of `sd_extent_reader`, which is out of scope here).

For either SD source, set `SD_LIMIT_BLOCKS = 1` to use the file length
at run time. Drive `rom_blocks[19:0]` with the file size rounded **up** to
512-byte blocks while `hold` is high. Keep it stable until the next reset.
A zero count selects an empty extent. A read beyond the extent sees open
bus, and neither a miss nor background read-ahead can request a block
past it. The last block includes its padding. `SD_ROM_BYTES` remains the
upper bound and sizes the cache tags. With the default `SD_LIMIT_BLOCKS = 0`
the input is ignored and the caller must reserve the full extent.

**SD is slow, and that is correct.** `sd_extent_reader` keeps a small block
cache: a cache miss is a 512-byte block read off the card (CMD17), tens of
thousands of `clk` cycles; a hit is a couple. A PI-DMA burst is a run of
sequential reads, so the first word of each 512-byte block misses and the
next 255 hit — the ROM arrives a block at a time and the PI stalls longer
on the miss. The PI's ready/valid handshake is held across however long
the card takes, so a slow read never drops or corrupts a word; a read the
card fails returns a zero word rather than hanging the bus. Random reads
are slow but correct.

This mode is **checked in simulation only** (`tests/n64_cart_sd.rs`), with
a pin-level model of an SD card holding a synthetic ROM: it proves a word
is the extent's two bytes across a block boundary, that a 24 MiB offset —
past what the SDRAM path can hold — reads the right block off the card, and
that the cap and a ROM write behave. No real game ROM is used, and the mode
has not been run on a part. Save memory (`0800_0000`), the 64DD and a 64 MiB
ROM with its own mapper are not built.

#### The card cached in the SDRAM

At `ROM_SOURCE = 1` the only cache is `sd_extent_reader`'s sixteen blocks
of block RAM, so a game goes back to the card for nearly everything it
loads, one block and one command at a time. Beside RDRAM a 32 MiB SDRAM
has 20 MiB that nothing uses when no ROM image is loaded into it.
`ROM_SOURCE = 2` makes all of it a cache of the ROM file
([`rtl/n64_sd_cache.v`](rtl/n64_sd_cache.v), whose header is the full
account).

**The area is everything the console leaves**, from parameters and not
from a number written down twice:

| | RDRAM | its ninth bits | the cache | slots of 512 bytes | of the part |
|---|---|---|---|---|---|
| `EXPANSION = 1` | `00_0000`–`3F_FFFF` | `40_0000`–`5F_FFFF` | `60_0000`–`FF_FDFF`, 20 MiB less 1 KiB | 40 958 | 62.5 % |
| `EXPANSION = 0` | `00_0000`–`1F_FFFF` | `20_0000`–`2F_FFFF` | `30_0000`–`FF_FDFF`, 26 MiB less 1 KiB | 53 246 | 81.2 % |

It ends at `SDRAM_END` (`FF_FE00` by default: a 32 MiB part less the last
512-word row, in which `sdram_burst`'s calibration writes its pattern), so
**every word the console and the controller do not use is cache, and the
1 KiB of that row is the only SDRAM in neither.** Without the Expansion Pak
the ninth bits would sit at `40_0000` with a hole on either side; at
`ROM_SOURCE = 2`, and only there, `n64_core` puts them against RDRAM
(`n64_rdram`'s `NINTH_BASE`) so that the free SDRAM is one piece.

**The number of slots is not rounded to a power of two.** Block *b* of the
file lives in slot *b* mod SLOTS with tag *b* / SLOTS, and the division is
a comparison with the few multiples of SLOTS inside `SD_ROM_BYTES` — one
for a 32 MiB cap over 40 958 slots — and a subtraction, so no slot is left
out to make the arithmetic easy. A tag is a valid bit and clog2(WAYS) bits
in a block RAM. **A ROM that fits the area (`SD_ROM_BYTES` at most the
area's size) has one block to a slot and nothing is ever evicted**: set
`SD_ROM_BYTES` to the image's size, rounded up, when it is known to. A
larger one evicts the one block that shares a slot — with the default
32 MiB cap, block *b* and block *b* + 40 958.

**A read.** The sixteen words around the last word served are held in a
line buffer; a read inside it is answered in 4 cycles, `cart_req` to
`cart_ready`, without the SDRAM. A read outside it looks the block up and,
if it is held, reads a sixteen-word line from the SDRAM into the buffer:
35 cycles with the test bench's four-cycle PHY and nothing else on the
SDRAM. A PI DMA is sequential, so fifteen words of sixteen are the 4-cycle
kind: 256 words took 1 791 cycles in the bench, 7 a word, where `n64_cart`
pays one SDRAM command a word.

**A miss** reads the block and the blocks behind it, `SD_RUN` (8) in one
request to the host (CMD18), stopping early at the end of the ROM, at the
last slot, and at a block already held. The bytes go through a 512-word
FIFO into the SDRAM in bursts of sixteen words. The run's slots are marked
empty before the first byte and **held only once the host's `done` has
said the whole request was good**: the host learns of a bad CRC after the
bytes and does not say which block it was in, so a failed request leaves
every slot of the run empty and the read ends in the zero word a failed
read is at `ROM_SOURCE = 1`. The first word of a miss therefore waits for
the whole run — eight blocks' worth of card time — and the 2 047 words
behind it wait for nothing.

**Read-ahead in the background** (`SD_PREFETCH`, on by default). Once the
cartridge bus has asked for nothing in 4 096 cycles, the cache walks the
file from where the last miss ended — from block 0 after a reset —
wrapping at the cap, and reads runs into slots that are **empty**; it
never evicts. After a pass with nothing left to fill it stops until the
next miss. So a console left to itself ends with the whole ROM, or as much
of it as there are slots, in the SDRAM. A read that arrives while a run is
in flight waits for the run to end — `sd_host`'s port has no way to cut a
request short — which is at most one run, and is why the read-ahead waits
for a quiet bus: begun between two words of a DMA it would make every word
wait. Previously this always walked to `SD_ROM_BYTES`, even for a shorter
file. With `SD_LIMIT_BLOCKS` enabled the walk wraps at the supplied extent.

**The host need not honour `rd_ready`.** A byte is taken in the cycle the
host shows it. `rd_ready` falls only when the FIFO is full — the SDRAM kept
from the cache for some hundreds of cycles while bytes arrive — and
`sd_host` then stops the card clock. A board's own module in `sd_host`'s
place that hands bytes over as they arrive loses one there; the run is
then short of its count at `done`, is not kept, and is read again a block
at a time, which the FIFO holds whole. Nothing but speed depends on
`rd_ready`.

**Emptying it.** `hold` (the console's reset) marks every slot empty, which
takes a cycle a slot — 0.66 ms at 62.5 MHz — after `hold` falls, and the
first read waits for it. So does a change of `rom_base_lba` on its own. A
board that changes the game raises `hold`, drives the new block number and
lowers `hold`, exactly as at `ROM_SOURCE = 1`. A burst in flight on the
SDRAM port is finished whatever `hold` does, so the controller is never
left waiting for a write's words.

**What it costs**, the cartridge with the cache alone behind a shift
register, placed and routed for the XC7A100T at grade 2 with the default
numbers (CHECKED 2026-12-10, the flow's own model, one seed): 1 255
lookup tables, 765 flip-flops, 95 `CARRY4`, 4 `RAMB36E1` — the tags, two
bits for each of 40 958 slots — and 2 `RAMB18E1`; `routed timing estimate:
sys 4.79 ns of 16 ns`, the latest endpoint the cache's own state register.
The console with it has not been placed and routed here: `n64_timing`
builds `ROM_SOURCE = 0`.

**Checked in simulation only**, in `tests/n64_cart_sd.rs`, on an
`sdram_burst` with the SDRAM model that holds the controller to the part's
datasheet, behind a host that ignores `rd_ready` and, once, behind
`sd_host` and the pin-level card:

| test | what would fail it |
|---|---|
| `the_cache_returns_the_cards_words_when_blocks_share_slots` | a word that is not the card's, over 64 blocks in 23 slots: runs of sequential reads and single ones across blocks, lines and the last slot, with eviction throughout |
| `a_rom_that_fits_is_read_from_the_card_once` | a block read twice or evicted when the ROM fits; a card access, or a wait of a hundred cycles, on a second read |
| `a_stream_of_reads_does_not_wait_for_read_ahead` | read-ahead begun between the words of a DMA (it was, at first: every word waited for a run) |
| `the_extent_bounds_demand_reads_and_read_ahead` | a final run extending past the file, read-ahead crossing its end, or the cartridge answering beyond it, including empty and oversized extents |
| `a_miss_reads_a_run_that_stops_at_what_is_held` | a run of the wrong length: past a held block, past the end of the ROM |
| `a_new_base_block_or_a_reset_empties_the_cache` | a block served from another file's, or from before a reset |
| `a_reset_in_the_middle_of_a_read_leaves_the_sdram_port_whole` | a burst cut short by `hold`, which leaves the controller waiting for words: nothing answered afterwards, or wrong words. It counts the resets that fell inside a burst and fails if they are few |
| `a_read_the_card_fails_is_not_kept` | a failed read that is not a zero word, or any block of its run served afterwards |
| `a_failed_read_does_not_spoil_the_block_it_evicted` | a slot still marked as holding the block a failed run wrote over |
| `a_host_that_outruns_the_sdram_loses_nothing` | a byte lost to a full FIFO going unnoticed, or the retry not fitting |
| `the_cache_behind_a_real_host_and_card` | the same against `sd_host` and a card: a run is one CMD18, a bad CRC16 in its second block fails the whole run, nothing of it is kept, and a second read sends no command |

and in `tests/n64_console.rs`, `a_program_boots_from_a_card_cached_in_the_sdram`:
the console at `ROM_SOURCE = 2` with a stand-in for `sd_host`, with and
without the Expansion Pak, boots the stub, copies the program by PI DMA and
prints, and the ROM's words are then in the SDRAM from the first word of
the area and nowhere outside it. Each of the first nine was seen to fail
against the fault it names, put into the RTL by hand; the tenth was not
tried that way, and the console test is where the read-ahead that starved
a DMA was found.

**What they would not catch**: anything a card does that neither host
model does; the cache's behaviour while RDRAM traffic competes for the
SDRAM beyond one stall of the cache's port; a game. No real ROM is used,
and **the mode has not been run on a part.** A DMA from an odd address or
of an odd length is the PI's business (`tests/ip_n64_pi.rs`) — the
cartridge sees the same whole words either way — and is not repeated here.

### A block device on the cartridge bus

The SD-ROM above only reads. A console that stores a save, a patch or a log
needs to write too, so `n64_core`'s `BLKDEV` parameter adds a second
cartridge-bus device, `rtl/n64_blkdev.v`, that N64 software reads **and**
writes 512-byte blocks through, by LBA. It is the same "the board supplies
the storage" idea as the SD-ROM: the console RTL stays storage-agnostic and
a generic block port out of `n64_console` is where the board connects the
actual device.

- **`BLKDEV = 0` (the default)** compiles the device out entirely — the
  cartridge bus reaches the ROM cart unchanged and the `blk_*` port ties
  off — so the console is byte-for-byte the one without it, exactly as
  `ROM_SOURCE = 0` is for the SD path. The project also includes the sources for the optional backends.
  The top-level tests elaborate both SD choices with the real `sd_host`.
- **`BLKDEV = 1`** puts `n64_blkdev` on the cartridge bus at a 64 KiB window
  at `13FE_0000`, the page just below IS-Viewer's `13FF_0000`. Both sit in
  the top of the 64 MiB Cartridge Domain 1 Address 2 ROM region, which no
  commercial ROM reaches and where homebrew already puts memory-mapped
  devices (that is why IS-Viewer is there); a small cart-bus mux in
  `n64_core` answers that window from the device and leaves the ROM,
  IS-Viewer and open-bus windows exactly as they were.

**How software drives it.** Sixteen-bit cartridge-word registers in the
window, read back as written (so software can detect the device):

| Byte | Register | |
|---|---|---|
| `00`–`02` | LBA[31:0] | the transfer's first 512-byte block |
| `04` | COUNT | blocks, 1..`BLK_BLOCKS` (the buffer's size; clamped at GO) |
| `06` | DIR | bit 0: 0 read (device→buffer), 1 write (buffer→device) |
| `08` | GO | a write starts a transfer with the current LBA/COUNT/DIR |
| `0A` | STATUS | bit 0 BUSY, bit 1 DONE, bit 2 ERR |

and a data buffer, `BLK_BLOCKS` × 512 bytes at byte `1000`, big-endian (the
byte at the lower address in bits 15:8, the `.z64` order the ROM cart uses).
For a write the N64 fills the buffer — direct cartridge writes, or a PI DMA
into it — then writes GO; for a read it writes GO, polls DONE, then drains
the buffer with a PI DMA. STATUS is answered even while BUSY, so a poll
never stalls the bus.

**The generic block port** out of `n64_console` is `blk_req` with
`blk_lba`/`blk_count`/`blk_write` (held until `blk_ack`), a write-data byte
stream (`blk_wdata`/`blk_wvalid`/`blk_wready`), a read-data byte stream
(`blk_rdata`/`blk_rvalid`/`blk_rready`) and `blk_done` one cycle at the end
with `blk_err`. 512-byte blocks, in LBA order. Every handshake waits on a
slow backing, so storage as slow as a card drops nothing. The board wires
storage to it both ways; the LBA is handed over as-is, so where the block
lives is the board's to decide, like `rom_base_lba`.

**An SD card serves both directions.** `ip/memory/sd_host` now writes
(`WRITE = 1`, CMD24/CMD25) as well as reads, and its `sd_block` adapter
presents exactly this generic block port on top of it — so a board backs
`n64_blkdev` with a card for reads *and* writes. A RAM or a different flash
controller is equally a backing. There is no file system and no placement
in hardware, and a transfer moves up to `BLK_BLOCKS` blocks — a longer run
is several transfers.

This is **checked in simulation only** (`tests/n64_blkdev.rs`): against a
RAM-backed block device modelled in Rust with a slow request and stalled
data streams — a read puts the backing's bytes in the buffer, a write lands
in the backing and reads back (both directions round-tripped through the
port), the BUSY/DONE/ERR handshake behaves, a block past the backing raises
ERR without hanging the bus, and an address the device does not own is open
bus — and, the whole way down, against `sd_block` on `sd_host` (`WRITE = 1`)
on a model SD card, where a DIR=1 transfer writes through to the card and a
DIR=0 read brings it back. No real image is used and it has not run on a
part.

### What a board supplies, and what it gets

`n64_console` has no pins. Its ports are:

| Port | |
|---|---|
| `clk`, `rst_n` | 62.5 MHz, and a reset |
| `hold` | high holds the processor and the RCP in reset and leaves the SDRAM and the loader working, as above |
| `tv_type`, `cic_seed` | what a console's PIF knows: 0 PAL, 1 NTSC, 2 MPAL; and the cartridge's CIC seed, `3F` for the common 6102 |
| `boot_ipl3` | how the stub starts the ROM: 1 runs the cartridge's own boot code, which is what a libdragon ROM needs; 0 copies the megabyte itself, for a ROM laid out the historical way |
| `sdram_*`, `dq_rise`, `dq_fall`, `dly_*` | the SDRAM as `sdram_burst` hands it to a PHY — [`sdram_phy_xc7`](../../ip/memory/sdram_burst) on a 7-series part — or instantiate `n64_core` beside `sdram_burst_xc7`, which is the controller with those pins on it |
| `sdram_ready`, `sdram_cal_ok` | the controller's `init_done` and whether calibration found a window |
| `ld_valid`, `ld_ready`, `ld_addr[23:0]`, `ld_data[15:0]` | the loader |
| `rom_base_lba[31:0]`, `rom_blocks[19:0]`, `sd_clk`, `sd_cmd_o`, `sd_cmd_oe`, `sd_cmd_i`, `sd_dat_i[3:0]` | the SD card, only when `ROM_SOURCE` is 1 or 2 ("ROM on an SD card", above); the board drives `rom_base_lba` with the ROM file's first block and wraps `sd_cmd_o`/`sd_cmd_oe` into the CMD pad with `sd_dat_i` from the four DAT pads (DAT3 pulled up). Tied off at the default `ROM_SOURCE = 0` |
| `blk_req`, `blk_lba[31:0]`, `blk_count[7:0]`, `blk_write`, `blk_ack`, `blk_wdata[7:0]`, `blk_wvalid`, `blk_wready`, `blk_rdata[7:0]`, `blk_rvalid`, `blk_rready`, `blk_done`, `blk_err` | the external block device, only when `BLKDEV = 1` ("A block device on the cartridge bus", above); the board connects storage to it, both directions — an SD card through `sd_block`/`sd_host`, or a RAM or other flash controller. 512-byte blocks by LBA. Tied off at the default `BLKDEV = 0` |
| `text_valid`, `text_data[7:0]`, `text_ready` | IS-Viewer's text, a byte per handshake; a board puts a UART here |
| `vid_valid`, `vid_r`, `vid_g`, `vid_b` | **the picture**: one `clk`-cycle strobe with eight bits a channel for each active pixel of the console's own raster |
| `vid_hsync`, `vid_vsync` | levels, as long as the program's `VI_BURST` makes them, from the start of each line and field |
| `vid_frame`, `vid_field` | a pulse at the start of every field, and which field: constant in progressive modes, alternating in interlaced ones |
| `aud_valid`, `aud_l[15:0]`, `aud_r[15:0]` | **the sound**: a strobe with each stereo sample, two's complement; no strobe while nothing plays |
| `pad_present`, `pad_buttons[15:0]`, `pad_x[7:0]`, `pad_y[7:0]` | **one controller**, in the console's first port |

**The raster is the console's, untouched**: for the usual NTSC
registers 640 pixels on each of 237 lines of a 263-line field, sixty
fields a second, a pixel every 5.1 `clk` cycles on average. Nothing is
scaled, rotated, doubled or buffered for a display, and a program may
change the raster at any time by writing the VI's registers. Blanking
is the absence of strobes. [`ip/video/n64_vi/README.md`](../../ip/video/n64_vi/README.md)
has the timing exactly.

**The controller's wires** are a wire a button, high when pressed, in
the order the controller sends them:

| Bit | Button | Bit | Button |
|---|---|---|---|
| 15 | A | 7, 6 | not buttons: ignored |
| 14 | B | 5 | L |
| 13 | Z | 4 | R |
| 12 | Start | 3 | C up |
| 11 | D-pad up | 2 | C down |
| 10 | D-pad down | 1 | C left |
| 9 | D-pad left | 0 | C right |
| 8 | D-pad right | | |

and the stick as two signed bytes: **`pad_x` positive to the right,
`pad_y` positive when the stick is pushed away from the player, up.**
A USB HID host that gives Y negative when pushed away must be negated
on the way in (−128 has no negation in a byte: clamp it).
[`ip/bus/n64_si/README.md`](../../ip/bus/n64_si/README.md) says where
that sign comes from, which is recall and not a document.

**A USB pad** is one [`usb_hid_host`](../../ip/usb/usb_hid_host/README.md)
on one ULPI port, its outputs brought into `clk` by the board top. A
second player has no place here yet: the console has one controller
port, and a second is `n64_si`'s to add before
`usb_hid_pads` (that README's §7, "Two players") has anything to plug
into.

**What a board must get right, that simulation does not test:** the
SDRAM PHY and its calibration (`SDRAM_CAL_EN` 1 and `SDRAM_PHY_RD_LAT`
8 are the defaults, for `sdram_phy_xc7`; the tests run with an ideal
PHY and no calibration), a 62.5 MHz clock, and `hold` kept high until
the image is loaded and the SDRAM readiness checks above have passed.

## Booting

A console boots in three stages: code in the PIF ROM, which reads the
cartridge's first 4 KiB into the RSP's memory; that code, IPL3, which
initialises RDRAM, copies a megabyte of the cartridge to the address in
its header and jumps there (the wiki's *PIF-NUS* page, "Console
startup"). The PIF ROM and every commercial IPL3 are Nintendo's.

[`sw/boot.s`](sw/boot.s) stands where the PIF ROM stands, and boots one
of two ways, chosen by the console's `boot_ipl3` input.

**The cartridge's own way (`boot_ipl3` 1)** is what a console does: the
stub does the PIF ROM's part and the cartridge's boot code does the
rest. It puts the ROM's first 4 KiB in the RSP's data memory, the CIC
seed in PIF RAM's bytes `26` and `27`, leaves RDRAM alone, and jumps to
`A400_0040`. Every ROM built with libdragon carries boot code of its
own that this machine can run.

**The historical way (`boot_ipl3` 0)** is for a ROM laid out as
cartridges were, whose boot code is Nintendo's and cannot be here: the
stub does that code's part too. It finds the memory size by writing
above 4 MiB, writes four low-memory words, copies a megabyte from
ROM offset `0x1000` to the header's entry point by PI DMA and jumps
there.

Each thing it leaves, and where that was read:

| What | Value | From |
|---|---|---|
| PI domain 1's `LAT`, `PWD`, `PGS`, `RLS` | bytes 3, 2 and the two nibbles of byte 1 of the ROM's header | wiki, *ROM Header*: "used by IPL2 to configure access to the ROM" |
| `RI_SELECT` | `0x14` | wiki, *RDRAM Interface*: "IPL3 configures TSEL to `0b0001` and RSEL to `0b0100`" |
| `RI_MODE`, `RI_REFRESH` | `0x0E`, `0x0006_3634` | the same page's "normally enabled" and "usually set to" for each field — assembled from its field descriptions, not values it states whole |
| `RI_CONFIG` | `0x40`, automatic current calibration | **chosen**: the page describes the bit and gives no usual value. Nothing here reads it |
| the processor's caches | every line of both invalid: `TagLo` zero stored to each by Index_Store_Tag | VR4300 manual, chapter 16, CACHE. **Why** is this console's: the caches are memories nothing resets, so a console released from `hold` a second time would run the last program's lines. That a cartridge's boot code does this on a console is **recalled, not cited** |
| `MI_MASK` | every interrupt masked | libdragon's `boot/README.md`: its IPL3 "Clear[s] MI_MASK before booting"; whether Nintendo's does was not found stated |
| `s3` ROM type, `s4` television system, `s5` reset type, `s6` CIC seed, `s7` 0, `sp` `A400_1FF0`, `Status` `0x3400_0000`; every other general register zero | | **recalled, not cited** in this stub. `docs/n64.md` section 7's table has the same values with a citation of the wiki's *Initial Program Load* page; that page was declined here as a disassembly of the PIF ROM (below), and the owner's decision is that each text keeps its own marking |
| *the cartridge's way:* DMEM, PIF RAM `26`–`27`, the jump to `A400_0040` | the ROM's first 4 KiB; the seed | `docs/n64.md` section 7's table, and wiki, *PIF-NUS*, "Console startup" |
| *the historical way:* `8000_0300` television system, `8000_030C` reset type, `8000_0318` memory size | from `tv_type`; 0 (cold); measured | libdragon's `boot/README.md`, which lists these three as what a ROM expecting Nintendo's IPL3 reads |
| *the historical way:* the copy and the entry point | 1 MiB from ROM offset `0x1000` to the header's word at offset 8, less `0x100000` for CIC seed `78` (6103) and `0x200000` for `85` (6106) | wiki, *ROM Header* and *CIC-NUS*; *PIF-NUS* for the seeds |

**6103 direct boot.** With seed `78` the stub also writes `FFFF_FFFF`
to the first word of SP DMEM and `0000_17D7` to the first word of SP IMEM.
These are observations in the executor at the entry point of two cartridges
after IPL3 ran. Changing either word in a direct boot prevented one program
from reaching its first drawn frame. The synthetic test
`a_cic_6103_entry_point_is_adjusted` reads both through the processor.

For seed `78`, prefer `boot_ipl3=1` when the cartridge has its original
boot code. Direct boot skips the initialisation of RDRAM below
`8000_0300`. In an executor comparison, one program reached video
output on both paths but lost parts of the scene on direct boot.
Transferring just the first 768 bytes of RDRAM from the IPL3 handoff
to the direct handoff restored the missing background.

**Cartridge base in low memory.** The historical path also stores the uncached
cartridge address `B000_0000` at `8000_0308`. This is a compatibility requirement
observed in the executor. A program read the word, converted it to a physical
address and added a ROM offset for a PI transfer. With the word zero it read
outside the cartridge. Supplying the base let it progress to video.
`a_program_copies_a_block_by_pi_dma_and_checks_it` exercises that sequence
using synthetic data and compares the result with direct cartridge reads.
The other words once set from recollection (`8000_0304`, `8000_0310` and
`8000_0314`) remain untouched.

**One page was opened and closed, and what was seen of it is this.** A
search of the wiki for the state a console boots into fetched its
*Initial Program Load* page and printed a dozen lines of it that
matched "status" or "register" before it was recognised as an annotated
disassembly of the PIF ROM. `docs/n64.md` asked for the state to be
cited "from documentation, not copied from the ROM", and a disassembly
is the ROM: the page was deleted and not read further. The lines seen
were that ROM's writes to the RSP's, the PI's, the VI's and the AI's
registers. **One of them coincides with the stub**: the ROM writes 3 to
`PI_STATUS`, and so does `boot.s`. That value is the register's two
documented write bits — stop a DMA, clear the interrupt — and is what
any initialisation of the PI writes; it is recorded here because the
coincidence is real and the reader should know of it.

**No checksum** is computed over the cartridge, because there is no CIC
to disagree with, and `cic_seed` is only ever compared with `78` and
`85`.

**How far a libdragon ROM gets**, measured on n64-systemtest's by
`n64_systemtest_boots_in_lockstep`:

* The stub takes **57 115 clocks** to put the 4 KiB in DMEM and reach
  `A400_0040` (70 423 since it also stores an invalid tag to each line
  of the processor's two caches).
* The boot code then runs **129 instructions** and starts an SP DMA of
  a megabyte into RDRAM, which is how it clears memory. After 2 600 000
  more clocks (27 minutes of simulation on a loaded machine) the RTL
  had retired **141** instructions of the boot code: the first megabyte
  was done and the second under way. **All 141 agree with the
  executor**, address, register and value, with one value given to the
  executor: a read of `Count` at `A400_0064`, which is time and differs
  by construction.
* So the boot is right as far as it was taken and was not taken to its
  end. A megabyte of SP DMA is about 2.0 million clocks here — fifteen
  clocks for each eight bytes, through `n64_rdram`'s one transaction at
  a time — and the boot code clears all eight: some 16 million clocks,
  a quarter of a second on a board and about three hours of this
  simulation. The executor does the same boot in 5 636 steps because
  its DMA takes no time.
* **The processor stands still while that DMA runs.** The boot code
  runs from DMEM, and `n64_rsp` answers no read of either of its
  memories while an SP DMA is in progress, the instruction fetch
  included. Nothing is wrong in what is computed; whether a console's
  processor also waits there was not found documented, and the boot
  code is written as if it does not have to. It is reported to that
  package's author as a question of speed.
* **Those figures are from `n64_rsp` as it was first built, and the
  console as it now is gives the same ones.** With the RSP after its
  area and speed pass, the processor's caches on both sides and the
  RDP's first stage in, the run was repeated for 2 400 000 clocks after
  the stub's 70 423 (21 minutes): **141 instructions, all agreeing**,
  the same one read of `Count` given, the processor again waiting at
  `0400_0358` behind the second megabyte. So a megabyte of SP DMA is
  still about two million clocks, and the caches change nothing here:
  the boot code runs from DMEM through the uncached segment, and what
  it waits for is the DMA.
* **With `n64_rsp` as it is after its timing pass** — its register port
  registered both ways, a second DMA queued — the same 2 400 000 clocks
  after a stub of 72 693 give the same answer: 141 instructions, all
  agreeing, the processor waiting at `0400_0358`. The queue is not what
  the boot code was waiting on. It runs *from DMEM*, and that package
  still makes the processor's access to either memory wait for a
  transfer to end (its README, "the processor reaching a memory during
  a DMA"), so the fetch of the next instruction stands behind each
  megabyte. The boot code is written as if a console does not do that.
* **A console does not do that, and `n64_rsp` no longer does.** The
  n64brew wiki's page on the RSP's interface says its memories have no
  arbiter, and libdragon's boot code runs from DMEM while its
  transfers out of IMEM clear RDRAM; that package's README, "The
  processor during a transfer", has both. The processor's access to
  either memory is now answered within three clocks of a transfer's
  own, and the same 2 400 000 clocks after a stub of 72 693 retire
  **359 962 instructions, all agreeing with the executor**, in 560 s of
  simulation. All but one of the 119 936 values the executor was given
  are reads of SP_DMA_FULL in the boot code's own loop at `A400_033C`,
  which is where it now waits: for room to queue the next megabyte.
  The megabytes themselves are as slow as they were.
* **What skipping idle clocks in the simulator would change: little, as
  far as can be told without it.** The console is not idle while it
  clears memory. The RSP's DMA, `n64_rdram`'s arbiter and `sdram_burst`
  move a word every few clocks, and the half of the bench that costs
  most — `sdram_burst` on the event simulator, and the SDRAM's model —
  is the half doing it. What stands still is the processor, which is on
  the compiled simulator and cheap. The 16 million clocks of the clear
  would still be 16 million clocks of work; what would shorten them is
  the DMA taking fewer clocks a word, or a bench that preloads cleared
  memory and starts after the clear, which would no longer be the ROM's
  own boot. This is a reading of where the clocks go, not a measurement.
* **The ROM reaches its tests on the RTL console** (2026-12-04, on the
  console with the RDP's third stage, before the two PI fixes below). 45 000 000 clocks after a stub of 72 693, in 11 492 s
  of a loaded machine — 3.9 kHz — retire **11 115 044 events of the
  ROM's own code, every one agreeing with the executor**, eight of them
  exceptions the ROM's tests take on purpose. Where the clocks went,
  from the run's line a million clocks: the SP DMA clear to about 15
  million; libdragon's second stage, at `807F_FE58` in RDRAM, waiting on
  PI_STATUS while the PI loads the 2.7 MiB ELF, from 16 to 30 million —
  the PI's DMA through this cartridge is some 20 clocks a word; the
  ELF's entry before 31 million, which prints `Heap range: 801ad170 to
  80300000`; and the first test, `StartupTest`, before 34 million. **By
  45 million the ROM had started 417 of its tests**, the last `DMA CART
  -> RDRAM (misaligned, end of page)`.
* **And the ROM reported 41 failures on the RTL**, in its own
  text, while every event agreed. The executor was given the RTL's
  value 2 261 797 times. Nearly all are time — Count, SP_DMA_FULL and
  SP_DMA_BUSY in the clear, PI_STATUS in the ELF's load and around each
  DMA — but not all, and a value given is a difference hidden: the
  executor then computes the RTL's answer, and the ROM reports the
  RTL's failure on both. Two kinds were not time:
  * **Fifteen in the cart-writing tests**: a word written to the cartridge is
    what the next read returns, for a while. `n64_pi` kept it only
    while its two bus writes went out, a few clocks here, so the
    processor read the cartridge's own word back. Fixed: the PI holds
    it for `IO_HOLD` clocks, until a read (`ip/bus/n64_pi/README.md`);
    128 at first, 256 after the run below.
  * **Twenty-six in the DMA tests**: `PI_DRAM_ADDR` after a transfer, and in
    two the bytes at a page's end. `n64_pi` followed the wiki's reading;
    the ROM's measurements, which the executor is fitted to, differ. An
    aligned 129 bytes moves it 136 on, not 130; 8 bytes at misalignment
    6 move it 2, not 10. Fixed, both rules (the same README).
* **What the lockstep check can and cannot see, then.** A patch is
  allowed wherever the two machines run the same instruction into the
  same register with another value, because that is what time looks
  like. It is also what a wrong device register looks like. The run
  now prints, for each patch, the two values the first time it was
  applied; a value of the machine's then shows as one, but nothing
  stops the run on it, and the ROM's own text is the better witness of
  a failure. 556 values were given at `B000_1110` and `B000_1128`, in
  code run from the cartridge whose instruction the check cannot read
  — the executor had 0, the RTL `0x1000` once and then 1 — and were
  not examined further; a busy bit polled is the likely reading.
* **With both PI fixes, 60 000 000 clocks** (the same day, on the
  console after the rebase onto the RDP's fifth stage) retire
  **15 073 777 events, all agreeing**, in 11 047 s, and start **482**
  of the ROM's tests, the last `COP1: ADD.S`. The ROM reported **two
  failures where it had reported 41**: none in the DMA tests, and of
  the cart-writing tests only "Temp value decay", for the word store's
  loop of 0 and the byte store's loop of 10 — the word gone. The run's
  list of values given now shows each one's two sides, and those two
  are the only ones that are not time: the executor read the stored
  word, the RTL `0x01234567`. Everything else given is Count, a DMA's
  busy bit, or PI_STATUS's I/O busy while the ROM's print waits on
  it, which the executor never sets for IS-Viewer.
* **And with the hold at 256 clocks, 40 000 000** retire 10 763 895
  events, all agreeing, in 7 054 s, and start 414 tests, past the decay
  test: **no failure reported**, and no read of the cartridge given to
  the executor. A console test now measures what the choice rests on
  (`a_word_written_to_the_cartridge_is_read_back_until_it_decays`): the
  ROM's loop of 10 puts the load about 104 clocks after the store with
  the code cold and 66 with it cached, its loop of 110 about 700.
* **The whole ROM, every test, on the RTL processor** (2026-12-12). The
  core harness `the_rtl_runs_n64_systemtest_in_step_with_the_executor`
  (`tests/n64_rtl_lockstep.rs`) is the RTL `vr4300` — FPU and caches in —
  against the executor's device models for its bus. Given 320 500 000
  steps, past the executor's own run of 319 614 436, it reached the ROM's
  verdict with **every event agreeing and the two consoles' text
  identical**: the RTL printed **`Failed 0 of 3721 tests (100% success
  rate)`** and the slowest-tests line that follows it. 5.49 hours at
  16 214 steps and 29 655 clocks a second, 37 413 995 bus transfers, some
  586 million clocks. So the processor — the part on the compiled
  simulator — clears all 3 721 on the RTL; what the executor stands in
  for over this run is the RCP and the memory, not the CPU.
* **The whole RTL console, to the cartridge open-bus latch** (2026-12-12).
  The console harness `n64_systemtest_boots_in_lockstep` drives the RTL
  `n64_core` — RTL RSP, RDP, PI, VI, SI — and `sdram_burst`, at about
  5 kHz. In 36 000 000 clocks (4 710 s) after a stub of 72 693 it retired
  **9 413 890 events of the ROM's code, every one agreeing with the
  executor**, through the whole of the CPU opcode suite — StartupTest, the
  unaligned-access and exception tests, every `ADDI`…`DSRAV` opcode test,
  `DIV`/`DDIV`, `LL`/`SC`/`LLD`/`SCD`, and `cart: Read32`/`Read16`/`Read8`
  — and the `cart-writing: Write32, Read32` family, before it stopped at
  one test. *(This bullet had read that the rest of the ROM was "not run"
  and would be "days of this simulation". The clock estimate — "some
  hundreds of millions" — held; the "days" were the console harness's,
  not the processor's, which does it in hours. It went stale on
  2026-12-12, when the two runs were made.)*
* **Where it stops: `cart-writing: Temp value decay`, a step-against-clock
  boundary.** A word written to cartridge space is held on the open bus
  "a short while" and then the ROM's own content returns. The executor
  times that window in **100 retired steps** (`LATCH_STEPS`); the RTL's
  `n64_pi` times it in **`IO_HOLD` = 256 clocks**, and clears it on the
  first read, as the executor does. The two agree almost everywhere, but
  this test reads the written word a chosen few loop iterations after the
  store, and at that point one currency still holds the latch while the
  other has let it go — the read is about 66 clocks after the store with
  the loop's code cached and 104 cold, and a flat clock count and a flat
  step count cannot both land on the ROM's boundary across cache states.
  The RTL returned the written `0x01234567`; the executor, in its own
  run, had let it decay to the ROM (`0x0ffe0000`, `0xbadc0ffe`). The
  lockstep stops at the first read that is not time, which this is. It is
  the one cart discrepancy named above, and it is a fit on both sides to a
  capacitive effect whose only specification is "a short while": there is
  no clock constant that matches a step constant here, so it is left as a
  known boundary, not chased. The console test
  `a_word_written_to_the_cartridge_is_read_back_until_it_decays` pins
  what the choice rests on.

## Text

IS-Viewer is a debug device on the cartridge bus that test ROMs print
through. `n64_cart` has as much of it as n64-systemtest's
`src/isviewer.rs` uses: a buffer at `13FF_0020` that reads back what was
written (which is how that ROM detects it), and a length at `13FF_0014`
whose write sends that many bytes out of `text_*`. The buffer is 512
bytes, the largest chunk that ROM sends. The device's other registers
read zero.

A program must wait for the PI's I/O busy bit before each write, as that
ROM does, because the PI drops a write made while another is on its way
or still readable, `n64_pi`'s `IO_HOLD` clocks after it.

## Size

`reticle fpga <files> --top n64_console --device xc7a100t-fgg484
--speed-grade 2 --report` from this directory, with every port unplaced.
`the_console_synthesises_for_the_xc7a100t` measures the default console.
The [standalone diagnostic](BRINGUP.md) includes a PHY and a cartridge ROM.

| | used | of the XC7A100T |
|---|---|---|
| LUT6 | 41 343 | 63 400 (65%) |
| flip-flops | 12 245 | 126 800 |
| CARRY4 | 1 947 | |
| DSP48E1 | 40 | 240 |
| block RAM | 7 RAMB36E1 and 31 RAMB18E1 | 135 RAMB36 |

This includes the CPU caches, XBUS, all eight RSP lanes, the texture
queue and support for a warm reset during an SDRAM burst. Both the RTL and the mapper have changed since the
following measurements.

| | LUT6 | flip-flops |
|---|---|---|
| with the RSP, `CACHE` 0, no RDP | 28 057 | 6 986 |
| and the caches | 28 957 | 7 115 |
| and `n64_rdp`'s first stage | 31 592 | 8 291 |
| on the processor after its timing pass | 31 896 | 8 361 |
| and `n64_rdp`'s second stage, its pixel pipeline and shade | 33 496 | 9 006 |
| on `n64_rsp` after its timing pass, with its XBUS port tied off | 33 253 | 9 191 |
| and `n64_rdp`'s third stage: TMEM, the three loads and copy mode | 34 814 | 9 609 |
| and its fourth, texture in 1-cycle mode (measured 2026-12-04) | 37 152 | 10 549 |
| and its fifth, 2-cycle mode, image read and the blender (measured 2026-12-04) | 38 433 | 11 143 |
| with RDRAM's ninth bits stored, the processor answered in SP memory during a DMA, MI's repeat mode, the VI's row length over three clocks, and the PI's held write and measured DMA rules (2026-12-04; 38 793 and 11 275 with the hold at 128 clocks) | 38 811 | 11 276 |
| and `n64_rdp`'s sixth stage, the Z-buffer and dither (measured 2026-12-04, 1 771 CARRY4, the DSP48E1 and block RAM unchanged) | 39 589 | 11 718 |
| and `n64_rdp`'s second reading's rules, with a rectangle's start registered (measured 2026-12-09 on this branch's whole tree, so with whatever else changed since; 1 789 CARRY4, 40 DSP48E1, the block RAM unchanged) | 39 870 | 11 910 |

The last row's changes were first measured on the RDP's first two
stages, on top of the 33 253 row: the ninth bits and the answer in SP
memory 33 499 and 9 258, MI's repeat mode 33 517 and 9 278, the VI's
row length 33 517 and 9 311. The two lines of work met in a rebase.

So the caches are 900 lookup tables here, four RAMB36 and six RAMB18;
the first stage of the RDP 2 635 and two DSP48E1; and its second 1 600
more and six more DSP48E1.

Before the RSP went in it was 19 042 LUT6 and 5 956 flip-flops, and
without the processor's FPU (`--param FPU=0`) 14 435 and 5 498. With the
RSP as it was first built, 16 800 lookup tables of it, the console was
36 453 and 57% of the part; its author's area pass took 8 400 of them
back.

Each block mapped alone, on the same part:

| Block | LUT6 | Flip-flops |
|---|---|---|
| `n64_rsp` | 8 589 (its README) | 1 036 |
| `vr4300`, with its FPU and without | 13 255 and 8 960 (its README) | 3 215 and 2 760 |
| `sdram_burst`, three ports, CAS latency 2 | 2 016 | 1 227 |
| `n64_pi` | 1 072 | 343 |
| `n64_vi` | 995, and one DSP48E1, one RAMB36E1, one RAMB18E1 | 483 |
| `n64_si` | 501 | 199 |
| `n64_rdram`, seven ports | 370 | 126 |
| `n64_ai` | 213 | 196 |
| `n64_mi` | 35 | 50 |

The rest is `n64_core`'s map, the cartridge, the processor's bridge and
the two clock-enable accumulators. (`sdram_burst` was measured before
it gained an optional input that this console ties off.) **So the
console with the first two stages of its RDP is 52% of the part's
lookup tables**. `docs/n64.md` §5 put the whole RDP at 20 000 to
30 000, of which 4 235 are here: 49 000 to 59 000 of 63 400 for the whole if that
estimate holds, which is a fit on paper at one end of it and not one a
router would thank anybody for at the other. (At 36 453, with the RSP
as first built, this paragraph said the console did not fit.)

## Timing

**On the current tree (commit `8b35caf1`, the RSP's word taken off the
vector rotator) the console is nowhere near a 62.5 MHz wall. Deployed as
it ships — the RDP in, the processor's caches in — it meets its 16 ns on
three placement seeds: 13.09, 13.21 and 14.41 ns** (CHECKED 2026-12-10).
That is a mean of 13.57 ns, 73.7 MHz, with 1.6 to 2.9 ns of the period to
spare; **62.5 MHz is a design choice, not a timing wall** — it is the
clean 3:2 ratio the VI and AI count against (the RCP's 62.5 and the video
rate, "One clock" below), and the fabric closes it with room. Measured on
xc7a100t-fgg484 grade 2, placed and routed whole behind
[`rtl/n64_timing.v`](rtl/n64_timing.v) by the command at the end of this
section with `ip/video/n64_rdp`'s sources on it and no `--param`: the flow
grows and loads the whole die itself (no `--region`, no `--max-pips`),
`--place-effort 1`, on the flow of `8b35caf1`, one run at a time under
`nice` on a shared machine.

| seed | config | routed estimate | latest endpoint | over 13 / 14 / 16 ns | signals routed | bits set, unexplained |
|---|---|---|---|---|---|---|
| 1 | RDP in, caches in | **14.41 ns** | the RSP's vector-register write | 155 / 5 / 0 | 64 020 of 64 020 | 2 901 897, 0 |
| 2 | RDP in, caches in | **13.21 ns** | the RSP's vector-register write | 15 / 0 / 0 | 64 020 of 64 020 | 2 631 055, 0 |
| 3 | RDP in, caches in | **13.09 ns** | the AI's `cur` enable | 17 / 0 / 0 | 64 020 of 64 020 | 2 620 255, 0 |
| 1 | no RDP, caches off | **13.57 ns** | the RSP's vector-register write | 33 / 0 / 0 | 42 423 of 42 423 | 1 821 067, 0 |
| 2 | no RDP, caches off | **13.14 ns** | the RSP's vector-register write | 3 / 0 / 0 | 42 423 of 42 423 | 1 833 077, 0 |

Every row: every bit set decoded with none unexplained (the deployed
console's seed 1 into 1 797 559 features over 18 326 tiles), the arcs
those bits select exactly the router's and the block RAM ties, every clock
pin on the global network (12 455 of 12 455 deployed, 7 808 of 7 808
without the RDP and caches), no endpoint late. 56 235 instances placed
deployed, 37 733 without.

**What binds, and it is not the RDP.** On the deployed console three
blocks co-limit, within a tenth of a nanosecond of each other on the two
faster seeds and swapping which is last with the placement: the RSP's
vector-register write (`g_rsp.rsp.u_vreg.g_lane[5].mem`, latest on seeds 1
and 2), the processor's CP0 `Status` enables and register-file writes
(`cpu.st_lo`, `cpu.regs`, the latest group on seed 3), and the AI's `cur`
and `rem` enables (latest on seed 3). By block, latest first on seed 1:
the RSP 14.41, the AI 13.74 (`rem`), the processor 13.47 (`regs`),
`sdram_burst` 13.35, the RDP 13.14 (`pp_r`, then `pp_g` and `pp_b` at
13.03 and 13.01, then `pipe_busy`), the SI 13.12, the MI 12.55, the PI
12.33, the VI 11.79, `n64_rdram` 11.79. **The RDP is half a nanosecond to
a nanosecond and a half under the limit on every seed** — its pixel
pipeline's RGB registers and `pipe_busy`, nothing the console waits on, so
shortening it cannot raise the clock. Seed 1's 14.41 is the RSP's vector
register placed poorly: the same endpoint is 13.21 and ~13.06 on seeds 2
and 3, which is the 0.7 to 1.4 ns a one-seed whole-die placement of this
console spreads over — so one seed does not fix the ceiling, and the
single-seed 14.13 ns reading below (which named the processor's `step`
enables) is one draw of that spread, not a different answer.

**With the RDP and caches out, the RSP alone binds**: 13.57 and 13.14 ns,
its vector-register write first on both seeds and the processor a tenth
behind (`cpu` 12.98 on seed 1), nothing else over 11.9. This is the same
config the stale reading at the end of this section measured at 15.99 ns;
on the current tree, after the RSP's timing pass and the rotator fix of
`8b35caf1`, it is ~2.5 ns earlier. The RSP's vector-register write is the
package's own worst path (14.60 ns alone, `ip/cpu/n64_rsp`), and the
console places it to ~13.1 to 13.6 ns; it is not the console's to shorten,
nor is the processor's (at its ~82.6 MHz floor, "One clock" below) nor the
AI's a block this work owns. **So the clock is not raised here**: no
module that may be shortened binds below the next limiter, and raising the
*declared* 62.5 MHz would break the 3:2 ratio — a design question, not a
timing one.

**The harness forwards `RDP` now.** [`rtl/n64_timing.v`](rtl/n64_timing.v)
takes `parameter RDP` (default 1) and passes it to `n64_console` beside
`CACHE`, so both configs above route through the one harness: the deployed
one with the RDP's sources on the command line, the historical one with
`--param RDP=0` and the sources off. Before this it forwarded only
`CACHE`, so `n64_console` kept its default `RDP=1` whatever the command
line said, and **the no-RDP config could not be timed at all** — which is
why the 15.99 ns reading below had gone stale unchecked. That same command
no longer elaborates either: at the default `RDP=1` the console
instantiates `n64_rdp`, so without its sources the flow stops with
`error[I0034]: no module named n64_rdp is defined`, and the build needs
`--param RDP=0`.

**The console with the RDP's second reading's rules meets its clock:
14.13 ns of 16 on seed 1** (measured 2026-12-09, before `8b35caf1`; one
seed, superseded by the three-seed table above). That is the console
of the size table's last row — `n64_rdp` with the day's texture,
blender, 2-cycle, alpha compare, depth and shade rules, and a
rectangle's start registered, which took the RDP alone from 14.12 ns
back to 11.34 (`ip/video/n64_rdp/README.md`). By the command further
down with the RDP's sources added, without `--param CACHE=0`,
`--region` or `--max-pips`, at `--place-effort 1` and `--place-seed
1`, on the flow of `b67ae18d`, run alone under `nice` on a shared
machine; the peak is `VmHWM` read every ten seconds from `/proc`. The
flow loaded the whole die by itself: the design wants 55 694
lookup-table sites with room to route, and 23,5 to 147,208 has 54 248.

| seed | region | routed estimate | latest endpoint | over 13 / 14 / 16 ns | signals routed | bits set, unexplained | minutes | peak |
|---|---|---|---|---|---|---|---|---|
| 1 | whole die, grown by the flow | **14.13 ns** | `wired_late`'s enable | 414 / 1 / 0 | 64 263 of 64 263 | 2 662 001, 0 | 26 | 6.16 GiB |

Every bit set decoded with none unexplained (into 1 678 896 features
over 17 120 tiles), the arcs those bits select exactly the router's and
the block RAM ties, 12 455 of 12 455 clock pins on the global network,
no endpoint late; 41 766 lookup tables, 1 600 of them paired into
`LUT6_2`. **The latest is the processor's `step` enables again**:
`wired_late` at 14.13, then `random` at 13.81 to 13.96 and `pc` at
13.63 to 13.75. By block, latest first: the processor 14.13,
`sdram_burst` 13.79 (its `wdf` memory's data input), the AI 13.74 (`busy`'s
enable), the SI 13.25, the RDP 13.15 (`pipe_busy`'s enable, then the
coordinate's `sf_b` and `si_b` at 13.11 and 13.00), the PI 13.13, the
MI 13.08, the RSP 12.90, the VI 12.04, `n64_rdram` 11.94. Of the 414
endpoints over 13 ns, 337 are the processor's, 50 the AI's and 3 the
RDP's. **Against the same seed before the day's RDP changes, 13.64 ns
with nothing over 14 and 68 over 13, this is 0.49 ns later and the
latest is no longer the FPU's `mag`**, but one seed is one sample:
the four seeds below spread over 0.35 ns on one netlist, and this
seed's 14.13 is inside the 13.90 to 14.40 the same console gave in the
smaller box. The RDP is not the limit; its latest is 1 ns under the
processor's. Seeds 2 to 4 were not run.

**The console before those rules — the RDP with its Z-buffer and dither — meets
its clock on two seeds of two: 13.64 ns and 13.57 ns of 16**
(measured 2026-12-04). That is the console of the size table's row
before last, 39 589 LUT6 alone and 39 605 behind the harness. By the command
further down with the RDP's sources added, without `--param CACHE=0`,
`--region` or `--max-pips`, at `--place-effort 1`, on `master`'s flow
as of commit `387b1cab`, 47 and 30 minutes on a machine running other
builds (the peak memory was not measured; the runs before it were
5.6 GB at most). **The flow loaded the whole die by itself**: the
design wants 55 224 lookup-table sites with room to route, the box it
grew first, 23,5 to 147,208, has 54 248, and so it went on to 0,0 to
147,208:

| seed | routed estimate | signals routed | bits set, unexplained | arcs |
|---|---|---|---|---|
| 1 | **13.64 ns** | 63 604 of 63 604 | 2 614 395, 0 | exactly the router's and the block RAM ties |
| 2 | **13.57 ns** | 63 604 of 63 604 | 2 630 631, 0 | the same |

Placed: 40 618 of the die's 63 400 lookup-table sites (64%), 11 959
flip-flops, 1 777 CARRY4 sites, 39 DSP48E1, 7 RAMB36 and 31 RAMB18;
every lookup table and route-through decodes to what was placed and
routed, and every clock pin arrived on the clock network.

No endpoint is late, and only one on each seed is over 13.5 ns. **The
latest is the FPU's `mag` again** (bit 52 at 13.64, bit 53 at 13.57),
as with the RDP's first two stages; **then the AI's**, the enables of
its `rem`, `cur` and `busy` at 13.35 to 13.49. 68 endpoints are over
13 ns on seed 1 and 107 on seed 2. By block, latest first on seed 1
and seed 2: the processor 13.64 and 13.57, the AI 13.49 and 13.47, the
RSP 13.25 and 13.19, the RDP 13.15 and 13.19 (an S or T multiplier's
input and the pixel pipeline's red), `sdram_burst` 13.05 and 13.08,
the SI 12.90 and 13.44, the PI 12.63 and 12.53, the MI 12.57 and
12.83, the VI 11.65 and 11.77, `n64_rdram` 11.59 and 11.73. The RDP
alone is 11.63 ns by its own README; here it is 1.5 ns later, and still
not the limit.

**The box the flow grows costs this console about 0.56 ns: measured
on four seeds a side, and the two sides do not overlap.** The question
was whether "the region cost 0.71 ns" (below, on the console before the
Z-buffer) was the region's cost or one seed's luck. It was settled on
this console, the same netlist as the table above, by running the same
command on seeds 1 to 4 twice: once as above, where the flow loads the
whole die by itself, and once with `--region 23,5,147,208` given, the
box the flow grows first and the one the earlier console was placed
in. Nothing else differs: the same 55 845 instances, the same 1 600
lookup tables paired into `LUT6_2` on both sides, the same
`--place-effort 1`, no `--max-pips` (the default, 200 million, loads
the whole die). The flow was `master` as of commit `752b1b54`, measured
2026-12-09, one run at a time under `nice` on a machine running other
work, so the minutes are not comparable between rows; the peak is
`VmHWM` read every ten seconds from `/proc`:

| seed | region | routed estimate | latest endpoint | over 13 / 14 / 16 ns | signals routed | bits set, unexplained | minutes | peak |
|---|---|---|---|---|---|---|---|---|
| 1 | whole die, grown by the flow | **13.64 ns** | the FPU's `mag` bit 52 | 68 / 0 / 0 | 63 604 of 63 604 | 2 614 395, 0 | 38 | 6.15 GiB |
| 2 | whole die, grown by the flow | **13.57 ns** | the FPU's `mag` bit 53 | 107 / 0 / 0 | 63 604 of 63 604 | 2 630 631, 0 | 30 | 6.15 GiB |
| 3 | whole die, grown by the flow | **13.45 ns** | `pc` bit 63's enable | 339 / 0 / 0 | 63 604 of 63 604 | 2 598 073, 0 | 33 | 6.14 GiB |
| 4 | whole die, grown by the flow | **13.80 ns** | `wired_late`'s enable | 736 / 0 / 0 | 63 604 of 63 604 | 2 619 419, 0 | 28 | 6.15 GiB |
| 1 | 23,5 to 147,208, given | **14.26 ns** | `wired_late`'s enable | 2 238 / 10 / 0 | 63 604 of 63 604 | 2 628 161, 0 | 30 | 5.27 GiB |
| 2 | 23,5 to 147,208, given | **14.40 ns** | `wired_late`'s enable | 2 214 / 3 / 0 | 63 604 of 63 604 | 2 609 497, 0 | 26 | 5.27 GiB |
| 3 | 23,5 to 147,208, given | **14.15 ns** | `wired_late`'s enable | 2 280 / 14 / 0 | 63 604 of 63 604 | 2 612 011, 0 | 34 | 5.27 GiB |
| 4 | 23,5 to 147,208, given | **13.90 ns** | `wired_late`'s enable | 664 / 0 / 0 | 63 604 of 63 604 | 2 628 283, 0 | 39 | 5.27 GiB |

Every row: every bit set decoded with none unexplained, the arcs those
bits select exactly the router's and the block RAM ties, 12 251 of
12 251 clock pins on the global network, no endpoint late. The "latest
endpoint" is the processor's in every row; the path into it was not
listed, because the flow lists paths only for late endpoints and none
was. **Seeds 1 and 2 on the whole die reproduce the table above
exactly** — the same nanoseconds, bits, endpoint counts and block
figures — on a flow 33 commits later, so the flow's changes since
`387b1cab` did not touch this design's result.

The whole die: 13.45 to 13.80 ns, mean 13.62, a spread of 0.35. The
box: 13.90 to 14.40 ns, mean 14.18, a spread of 0.50. **The difference
of the means, 0.56 ns, is larger than either side's spread, and the
box's best seed is later than the whole die's worst**; seed for seed
the box is later by 0.62, 0.83, 0.70 and 0.10 ns. With four against
four and no overlap, the chance of that ordering if the region did
nothing is 1 in 70 one-sided (a rank test; a t-test on the same eight
gives t = 4.4 on 6 degrees of freedom). The box also moves the latest
group off the FPU and onto the processor's `step` enables
(`wired_late`, `pc`, the TLB entries) on all four seeds, and puts
about 2 200 endpoints over 13 ns on three of them where the whole die
has 68 to 736. **Three seeds a side would have been enough** at this
effect size and spread — the first three of each already did not
overlap — and one a side was not: seed 4 alone would have put the cost
at 0.10 ns. The whole die's price is memory, 6.15 GiB at peak against
5.27.

**The console with the RDP's stages up to D — its first five: texture,
2-cycle mode, image read and the blender, before the Z-buffer and
dither — met its clock on two seeds of two: 13.52 ns and 14.96 ns of
16** (measured 2026-12-04; seed 1 on 2026-12-06). That is the console
of the size table's row before last, 38 811 LUT6 alone and 38 820 behind the harness, with the
PI's held write and measured DMA rules. By the command further down
with the RDP's sources added, without `--param CACHE=0`, `--region` or
`--max-pips`, at `--place-effort 1` and `--place-seed 1` or `2`, on
`master`'s flow as of commit `f2aaab8d`; it loaded 23,5 to 147,208 by
itself on both, 40 and 43 minutes, 5.6 GB at most. The last
row is the same netlist and seed with the whole die given by hand,
`--region 0,0,147,208`, 24 minutes:

| seed | region | routed estimate | signals routed | bits set, unexplained | arcs |
|---|---|---|---|---|---|
| 1 | 23,5 to 147,208, grown by the flow | **13.52 ns** | 61 785 of 61 785 | 2 559 667, 0 | exactly the router's and the block RAM ties |
| 2 | 23,5 to 147,208, grown by the flow | **14.96 ns** | 61 785 of 61 785 | 2 583 327, 0 | exactly the router's and the block RAM ties |
| 2 | 0,0 to 147,208, given | **14.25 ns** | 61 785 of 61 785 | 2 558 849, 0 | the same |

Placed: 39 798 of the grown region's 54 248 lookup-table sites (73%;
of the whole die's 63 400, 63%), 11 513
flip-flops, 1 677 CARRY4 sites, 39 DSP48E1, 7 RAMB36 and 31 RAMB18.
Every lookup table and flip-flop route-through decodes to exactly what
was placed and routed, and every global clock pin arrived on the clock
network.

No endpoint was late on any of the three, and none over 15 ns. **Seed
1 is the better placement by far: nothing over 14 ns, 1 120 endpoints
over 13**, all but 43 of them the processor's, and its latest group the
same kind as seed 2's — the `step` enables of TLB entry 30, `pc` and
`wired_late`, 13.49 to 13.52 ns. By block on seed 1: the processor
13.52, the AI 13.33, the SI 13.25, the RDP 12.84, the RSP 12.80,
`sdram_burst` 12.74, the MI 12.71, the PI 12.28, the VI 11.56,
`n64_rdram` 11.44, the cartridge 9.12. (Seed 1 was killed twice on
2026-12-04, by the machine's memory limit while routing and by a signal
from outside, and this table said it was not measured; it was run
alone on 2026-12-06.) On seed 2 in the grown
region, **the latest group was the processor's own, and not the FPU's
`mag`: it was the enables of its architectural registers** —
`wired_late` at 14.96 ns, then `pc`,
`npc`, `state`, `random` and TLB entry 31's `vpn2`, `mask` and `asid`
between 14.68 and 14.82. Every one of those is an enable driven by
`step` (`retire | take_exc | f_nmi` in `vr4300.v`), which reaches 136
flip-flops' `CE` directly. The path into `step` was not traced: the
flow lists paths only for late endpoints, and none was. **The margin
was thinner than the latest figure said**: 214 endpoints over 14.5 ns,
1 458 over 14 and 2 770 over 13 — on the console with the RDP's first
two stages 23 were over 13 on seed 1 and 2 on seed 2, and nothing but
the FPU's two over 14. All but 170 of the 2 770 were the processor's.
By block, latest first: the processor 14.96, the AI 14.17 (`busy`'s
enable), the SI 14.12 (its RAM's write data), `sdram_burst` 13.80, the
PI 13.58, the RDP 13.55 (`pipe_busy`'s enable), the MI 13.36, the RSP
13.17, the VI 12.52, `n64_rdram` 12.51, the cartridge 10.13; of the
170 endpoints over 13 ns that are not the processor's, 116 are the
AI's. **The RDP was not the limit**: its three new stages, about 5 000
lookup tables, put none of its endpoints in the latest 2 179. Against
seed 2 of the console with the RDP's first two stages, the processor's
latest was 0.22 ns later, the RSP's 0.17, and the small blocks' 0.8
(the VI) to 2.9 (the PI).

**This said much of that was the region, not the design** — it was
written before seed 1 finished, and seed 1 does not bear it out; the
reading is kept below with why. With the whole die
given, the same netlist on the same seed is 14.25 ns: 0.71 ns earlier,
47 endpoints over 14 ns where there were 1 458, and 1 574 over 13. The
latest are still the processor's `step` enables (`pc` at 14.25,
`wired_late` 14.18), then the AI 13.90, the SI 13.68, the RDP 13.67,
`sdram_burst` 13.34, the RSP 13.15. So the console with the Z-buffer
and dither, above, is not 1.4 ns earlier than this one because the
Z-buffer made anything faster: about half of the difference is the
flow giving that design the whole die, because it no longer fitted
three quarters of the box, and the rest is two different netlists'
placements, which these samples do not separate. **The flow's region
rule — grow the box until the design fills at most three quarters of
its slices — cost this console 0.71 ns on this seed**: one sample, and
the reproduction is this section's command at `f2aaab8d`, `--place-seed
2`, with and without `--region 0,0,147,208`. It is reported here, not
changed: what the rule should be is the flow's question, and loading
the whole die costs memory and time on every design that does not need
it. **Seed 1 then showed the samples cannot carry that conclusion**: in
the same grown box it is 13.52 ns, earlier than seed 2 with the whole
die (14.25) and 1.44 ns earlier than seed 2 in the box. The spread
between two seeds of one netlist in one region is twice the 0.71 ns
attributed to the region, so neither the 0.71 ns nor "about half of the
difference" is measured: telling the region's effect apart needs
several seeds on each side, and only the three runs in the table were
made.

**Several seeds on each side have since been run, on the console as it
is, and the region is a real cost: 0.56 ns on average** (the table
under the first one in this section, four seeds a side, 2026-12-09).
So the 0.71 ns was the right size and the wrong evidence: it is inside
the range of the four seed-for-seed differences measured since (0.10 to
0.83 ns), but one pair could not have shown it, and seed 1's 13.52 ns
here was the box's luck on this netlist, not the box costing nothing.
What was not re-run is this console itself: the measurement is on the
console with the Z-buffer and dither, 778 LUT6 larger, in the same box
at 75% of its lookup-table sites where this one filled 73%. "About half
of the difference" from 14.96 ns stays unmeasured: that compared two
netlists, and nothing here separates them.

**With the RDP's first two stages: 14.57 ns and 14.74 ns of 16, on two
seeds of two** (measured before the RDP's third stage, and before the
PI's held write). That is the console of
33 517 LUT6: with RDRAM's ninth bits stored, MI's repeat mode, the
processor answered in SP memory during a DMA, and the VI's row length
worked out over three clocks, and without the RDP's third, fourth and
fifth stages. (This said the console as the table above has it had
not been placed and routed; the paragraph before this one is it.) By
the flow as it was on `master`, which grows and
legalises its
own region (it loaded 24,26 to 147,206 by itself); the command further
down with the RDP's sources added, without `--param CACHE=0`,
`--region` or `--max-pips`, at `--place-effort 1`, 17 and 25 minutes,
5.7 GB at most:

| seed | routed estimate | signals routed | bits set, unexplained | arcs |
|---|---|---|---|---|
| 1 | **14.57 ns** | 52 387 of 52 387 | 2 197 287, 0 | exactly the router's and the block RAM ties |
| 2 | **14.74 ns** | 52 387 of 52 387 | 2 256 239, 0 | the same |

No endpoint is late on either, and none is over 15 ns. **The latest
group is the processor's FPU**, two bits of its `mag` register (52 and
53) at 14.57 and 14.74 ns, and nothing else is over 14: the next is the
processor's `pc` at 13.22 on seed 1 and the RSP's vector registers at
13.00 on seed 2. 23 endpoints are over 13 ns on seed 1 and 2 on seed 2.
By block, latest first on seed 1 and seed 2: the processor 14.57 and
14.74, the RDP 12.99 and 11.27, the RSP 12.82 and 13.00, the VI 12.05
and 11.72, the AI 11.81 and 11.88, the PI 11.61 and 10.67, the SI 11.48
and 11.58, the MI 11.16 and 11.40, `n64_rdram` with its ninth bits
10.07 and 10.06. **`vi.left`, which was the console's latest group, is
9.80 and 10.19 ns**; the VI's latest is now its row stepping's enables.
The path into the FPU's `mag` was not traced here. Two seeds at a tenth
of the default effort are two samples: the 0.75 ns between this and the
table below is the VI's path gone from the top, and the rest of the
difference between any two rows of either table is placement.

**What it was before those four changes: 15.32 ns and 14.83 ns.** That
is the console with the processor's
FPU, caches and timing pass, `n64_rsp` after its own timing pass (its
register port registered both ways), and the first two stages of
`n64_rdp`: 33 253 LUT6. By a build of the flow that grows and legalises
its own region — the command below with the RDP's sources added,
without `--param CACHE=0` and without `--region` or `--max-pips`, and
`--place-seed 1` or `2`; it loaded 24,26 to 147,206 — at
`--place-effort 1`, 20 and 17 minutes:

| seed | routed estimate | signals routed | bits set, unexplained | arcs |
|---|---|---|---|---|
| 1 | **15.32 ns** | 51 766 of 51 766 | 2 190 467, 0 | exactly the router's and the block RAM ties |
| 2 | **14.83 ns** | 51 766 of 51 766 | 2 173 611, 0 | the same |

No endpoint was late on either. **The latest group then was the VI's**:
the twelve bits of `vi.left`, its count of words still to read, at
15.32 and 14.83 ns; then two endpoints of the processor's FPU at 14.55
and 14.73; and on seed 1 four of the RSP's vector registers at 13.76.
63 endpoints were over 13 ns on seed 1 and 28 on seed 2. The path into
`vi.left` had not been traced when this was written. **It has been
since**, with the VI alone behind a harness of its own: the whole of a
row's length — two subtractions, a multiply in a DSP48E1, two
additions and a limit — in one clock; `ip/video/n64_vi/README.md`,
"Resources", has it pin by pin and what registering it cost. The path
from the processor through the RSP's rotator, in the table below, is
gone from the list: the RSP's port is registered. This paragraph ended
by saying the ninth bits and MI's repeat mode were still to come and
would add logic on the processor's way into RDRAM; they have, and the
table above is with them.

**What it was with the caches and before those timing passes: 16.35 ns
of 16, late.** Twelve endpoints were late, all of them the write data
of one lane of the RSP's vector registers. That is the console of
commit `6f78818c` — the caches in, no RDP yet, the processor before
its timing pass — by the command below without `--param CACHE=0`, one
seed, 31 minutes: all 44 227 signals routed, `decoded: 1928599 bit(s)
over 14272 tile(s) into 1218134 feature(s) ... 0 bit(s) unexplained`,
and `the interconnect arcs those bits select are exactly the ones the
router chose and the block RAM ties added`.

**The latest path then was not inside any one block.** It was listed pin by
pin for the cached console (a scratch build of the flow that prints
every path within 2.5 ns of the period, not only the late ones). It
begins in the processor and ends in the RSP's vector registers:

| ns | | where |
|---|---|---|
| 0.46 | `cpu.ir` bit 29, the instruction register, clock to Q | X68Y79 |
| 3.00 | two lookup tables: the instruction's `ft` field | to X56Y48 |
| 4.04 | `cpu.g_fpu.u_fpu.fgr`, the FPU's register file, read: the value SWC1 or SDC1 stores | X52Y48 |
| 7.45 | three lookup tables: the store data chosen onto `bus_wdata` (the last with `cpu.c_idle`) | to X83Y97 |
| 9.84 | **one wire, 2.39 ns**: `bus_wdata` across the die into `n64_rsp`'s `reg_wdata` | X83Y97 to X72Y160 |
| 10.47 | two lookup tables, the second with `rsp.state` and a byte of DMEM's read data | X68Y162 |
| 15.77 | six lookup tables and three F7 multiplexers | X68Y162 to X56Y173 |
| 16.35 | `u_vreg.g_lane[6].mem`, a RAM32M's data input | X56Y171 |

In `n64_rsp.v` that is `reg_wdata` → `wd_data` → `wd_wide` → `rot_in`
(`in_memw ? dl_q : dm_rsp ? st_in : wd_wide`) → the sixteen-byte
rotator → `ld_rot` → `ld_new` → `ld_merge` → `vw_data`. The rotator is
shared: it turns the processor's word toward DMEM's byte lanes when the
processor writes SP memory, and turns DMEM's bytes toward a vector
register when the RSP loads one. **No instruction sends the processor's
write data to a vector register** — `vw_data` takes `ld_merge` only in
`in_memw`, when `rot_in` is `dl_q` — so as far as that source reads the
path is one the timer sees and the machine never uses; that was read,
not proved. It is the limit all the same, and it is why the RSP alone
(14.60 ns, its port driven from registers beside it) is not the RSP in
a console. Of the paths within 2.5 ns of the period, 160 run from
`cpu.ir` to the vector registers (the latest 16.35 ns), 68 from
`cpu.ir` and 64 from `cpu.tlb_for` to DMEM's write enables and data
(15.65), and 62 from the RSP's own IMEM to its vector registers
(15.87), which is the RSP's own worst path. The processor's own latest
is 15.06 ns, into the FPU's register file. A register on `reg_wdata`
and `reg_addr` where they enter `n64_rsp`, or the processor's word
kept out of the shared rotator's vector side, would take the first
three groups away; that is that package's author's to choose.

**15.99 ns between registers, against the 16 ns of 62.5 MHz: the
console without the caches, with the FPU and the RSP in it, routes and
meets its clock with a hundredth of a nanosecond to spare.** That is the flow's own timing
model (`--timing-driven`, fitted to Vivado's timer at grade 2), not
Vivado's figure and not a part's, for the console placed and routed
whole behind [`rtl/n64_timing.v`](rtl/n64_timing.v): every input of
`n64_console` out of a shift register fed from one pin, every output
registered and folded into one pin, so that no pinout decides the
answer. From this directory:

```sh
reticle fpga rtl/n64_timing.v rtl/n64_console.v rtl/n64_core.v rtl/n64_l2.v \
    rtl/n64_cart.v rtl/n64_boot.v ../../ip/cpu/vr4300/rtl/*.v \
    ../../ip/cpu/n64_rsp/rtl/*.v \
    ../../ip/memory/n64_rdram/rtl/*.v ../../ip/bus/n64_mi/rtl/n64_mi.v \
    ../../ip/bus/n64_pi/rtl/n64_pi.v ../../ip/bus/n64_si/rtl/n64_si.v \
    ../../ip/video/n64_vi/rtl/n64_vi.v ../../ip/audio/n64_ai/rtl/n64_ai.v \
    ../../ip/memory/sdram_burst/rtl/sdram_burst.v \
    --top n64_timing --device xc7a100t-fgg484 --speed-grade 2 --param CACHE=0 \
    --constraints board/timing.rcf --region 0,0,147,208 --max-pips 90000000 \
    --timing-driven --place-effort 1 --bitstream n64_timing.bit \
    --timing-endpoints endpoints.txt
```

`routed timing estimate: sys 15.99 ns of 16 ns`, no endpoint late of
359 791 lines of them, all 41 760 signals routed. The placer's own last
estimate before routing was 26.82 ns, which is the overstatement the
other large designs here have seen, larger. Both checks that are never
weakened, as the flow printed them: `decoded: 1879253 bit(s) over 13728
tile(s) into 1181599 feature(s) ... 0 bit(s) unexplained`, and `the
interconnect arcs those bits select are exactly the ones the router
chose and the block RAM ties added`.

**The limit is the RSP's.** Of the 307 endpoints over 14 ns, 306 are
inside `n64_rsp`: the write data of its vector registers first
(`u_vreg.g_lane[1]`, 15.99 ns, and 122 endpoints over 15 ns, all of
them the RSP's), then the write enables of its data memory's byte lanes
at 15.31 ns. The processor's latest is its TLB search (`xl_pfn`) at
14.09 ns, and outside the two processors the latest is the VI's `left`
counter at 13.82 ns. The RSP alone, in its own README, is 14.60 ns: the
console costs it 1.4 ns, which is the fuller part.

**This 15.99 ns reading is stale, and kept for the false path it names.**
CHECKED 2026-12-10: the same no-RDP, caches-off config now routes at 13.14
to 13.57 ns of 16 on two seeds of the current tree — ~2.5 ns earlier — and
the three-seed table at the top of this section has it beside the deployed
console. Two things moved since: the RSP's own timing pass, and commit
`8b35caf1`, which took the processor's word off the shared vector rotator
— the exact false path the pin-by-pin list above ends on (`cpu.ir` →
`bus_wdata` → the rotator → a vector register, a path no instruction
drives). The vector-register write is still the RSP's worst endpoint,
because the RSP's own load reaches it too, so removing the false path
moved the figure without moving which endpoint is last. **And the command
below no longer elaborates**: the console now always instantiates
`n64_rdp` (`RDP=1` by default), so the build needs `--param RDP=0` added,
which [`rtl/n64_timing.v`](rtl/n64_timing.v) now forwards.

**What it was before.** The console of step 3 — no VI, AI, SI, FPU or
RSP, 12 733 LUT6 — was 14.87 ns by the same command without the RSP's
sources, the placer's estimate 19.80 ns. The latest 47
endpoints, everything over 14 ns, were inside `vr4300`: its TLB search
first (`xl_pfn`, `xl_d`, at 14.87 ns), which is the worst path of the
core alone in its own README at 14.56 ns, then the registers TLBR
loads. Outside the processor the latest endpoint was 12.10 ns, on the
way from its bus address into the PI and the boot ROM. The bus's answer
is chosen by which block answers and not by the address, which keeps
the address decode off the way back into the processor. A build before
that change (and with three register bits since removed) was 14.99 ns
with the processor's `state` and `pc` enables latest — one placement
each, so the 0.12 ns between them is as likely the placement's as the
change's; what the change did is move which paths are last.

What qualifies the figure:

- **One seed, at `--place-effort 1`**, a tenth of the default, on a
  machine running other builds; the run took 54 minutes, 28 of them
  placement and the rest two rounds of routing. A full-effort placement
  is normally better. **A margin of 0.01 ns on one seed is not a margin:
  another placement may as well be late by as much**, and the next block
  to go in will be.
- **The flow that grows its own region did not route it.** A build of
  the branch that loads more fabric by itself, given this command
  without `--region`, loaded 33,26 to 147,197, placed, and then routed
  nothing: `the router gave up: no path exists from the driver of
  console.core.g_rsp.rsp.imem$rd0_w0_d0[8] to $lut45432.I1[0]: the
  architecture has no wire joining them`. The same netlist with the
  whole die given by hand, on this branch's flow, is the result above.
  Which of the two differences decided it was not found.
- **`--region 0,0,147,208 --max-pips 90000000` is needed.** With four
  pins the flow loads the fabric around them, which holds 12 000
  lookup-table sites, and it refused an earlier build of this console,
  a hundred tables larger: "the design needs 12116 `lut` site(s) and the
  part has 12000". The whole die is a large thing to load:
  `ip/video/h264_dec/README.md` measured 5 GB for it.
- **There is no RDP in it.** At step 3 this list said 1.1 ns were left
  on a fifth of the part and that a fuller part routes worse; it does,
  and at 44% nothing is left.
- **The SDRAM's pins are not in it.** `n64_timing` has no PHY: the
  controller's outputs go to a register and its inputs come from one.
  `sdram_burst`'s own README times the controller with its 7-series
  pins at 5.00 ns, and that part of the question is there.
- **Nothing has been loaded into a part.** The bitstream that run wrote
  was checked the way every bitstream here is: 879 079 configuration
  bits set, all of them decoded back through the database with none
  unexplained, and the interconnect arcs they select are exactly the
  ones the router chose.

## How slow it is

**The machine: with the processor's caches, the processor's own clocks;
without them, twenty an instruction.** Counted on both builds by
`the_caches_hold_a_store_until_it_is_written_back`, over 3 000 clocks of
a loop in the cached segment — a load, an add, a store, a count, a
branch and its slot:

| | instructions in 3 000 clocks | clocks an instruction |
|---|---|---|
| `CACHE = 1`, the default | 1 286 | **2.33** |
| `CACHE = 0` | 125 | **24.00** |

2.33 is the figure `ip/cpu/vr4300/README.md` gives for the same loop
against a memory that answers at once: code and data that are in the
caches do not touch RDRAM at all. At 62.5 MHz that is 27 million
instructions a second where the real processor's ceiling is 93.75
million, and 2.6 million without the caches. A branch and a `nop`
alone, the final loop of `a_program_prints_through_the_text_port`, are
2.0 clocks each with the caches and were 19.2 without.

What a miss costs was not measured by itself. A line is one RDRAM
transaction — `n64_rdram_cpu` opens a burst of sixteen 16-bit words for
an instruction line and eight for a data line, from the processor's
`bus_len` — where without the caches every word is a transaction of
two: 17 clocks through `n64_rdram`'s arbiter, `sdram_burst`'s
three-step arbiter and queue, CAS latency 2 and the read path's
latency, and back.

**This is the second account of this section.** As first built the
console had no cache, an instruction from RDRAM cost 19 clocks, and
this page said memory, not the processor, was the limit at a thirtieth
of the part's speed. `docs/n64.md` section 4 has why the remedy had to
be the part's own caches inside the processor and not a transparent
one in front of RDRAM. `Count` runs at its real rate on either build,
so software sees a slow processor and not a slow clock.

**What the caches change for a program, and for a test here**: a store
through the cached segment is not in RDRAM when the instruction
retires. The same test holds that: the word is the cartridge's until
Hit_Write_Back and the program's after, on the cached build, and the
program's at once on the other. The VI, the AI, a DMA and a test
reading the SDRAM model all see RDRAM, so the programs here write
through the uncached segment or write their lines back, as software
for the part does.

**Simulation.** `cargo test --test n64_console -- --ignored --nocapture
simulated_clocks_per_second`, on an 18-core machine at a load average of
41:

| | |
|---|---|
| the console as the tests run it | 4 667 clocks a second |
| `n64_core` alone on the compiled simulator, nothing driving it (4 081 combinational and 2 946 edge operations a clock) | 16 277 clocks a second |

The difference is `sdram_burst` on the event simulator, the SDRAM model,
and carrying the client ports between the two every cycle. Those
figures are from before the caches and were not taken again. At 19
clocks an instruction they were some 250 instructions a second of a
program running from RDRAM, so the tests' programs are a few hundred
instructions and the stub is run with a copy of a few hundred bytes
instead of its megabyte; with the caches a program in them runs eight
times that.

**The megabyte.** `the_stub_copies_a_megabyte` (`#[ignore]`) runs the
committed stub unshortened: **8 786 409 clocks** from reset to the
program's text, with every byte of the megabyte then compared in RDRAM
(but for the five bytes of its own message the program rewrites, which
must be what it wrote). It passed on the sources of commit `dc170b85` —
this console with the VI, the AI, the SI and the processor's FPU — run
alone, in 68 minutes of a loaded machine. At 62.5 MHz that is 0.14
seconds of a board's time. It is 16.8 clocks for each of the megabyte's
524 288 words: a bus read through `n64_cart`, which costs one SDRAM
command a word, and that word's share of a burst into RDRAM. Reading
the ROM in bursts is the obvious saving and is not done.

**It passes on the present console**: 8 797 640 clocks, on the sources
of the commit that wrote this sentence — the RSP, the processor's
caches and its timing pass, the RDP's first stage, and the stub with
its cache invalidation — in 91 minutes of a loaded machine (the RDP's
second stage arrived under that commit in a rebase afterwards; the
program does not touch the RDP); and before
that at `6f78818c`, without the RDP, 8 797 643 clocks in 47 minutes.
The 11 000 clocks more than at `dc170b85` are the stub's 1 024 cache
tags. Between `5102ff72`, which put the RSP in and edited the stub's
historical path, and those two runs it had not been run, and this page
said so.

**And on the console with RDRAM's ninth bits, MI's repeat mode and the
VI's registered row length**: 8 797 640 clocks
again, to the clock, in 32 minutes — 4 610 clocks a second on a machine
doing little else, with the compiled simulator as it is on `master`.
None of the three changes is on this program's path, and the count
says so.

**And with the RDP's third stage as well** (2026-12-04): 8 797 640
clocks again, in 33 minutes, beside a long simulation on a loaded
machine. **And with its fourth and fifth, and the PI's held write**
(the same day): 8 798 440 clocks, in 29 minutes. The 800 more are, by
inference and not by trace, the program's print waiting on I/O busy,
which now lasts `n64_pi`'s 128 clocks after each word written to
IS-Viewer.

**Its history, since an earlier state of this page said it had last
failed.** It first passed at 8 786 042 clocks on an older console. The
test's program was then given byte stores into its own message, and the
next full run failed; its message was lost to a `tail` on the command
line, so the cause is an inference: the comparison was byte for byte
with the ROM and could not pass once the program rewrote five of those
bytes. The comparison was corrected to allow for them, and the run
above is the corrected test's.

## What the tests prove

[`tests/n64_console.rs`](../../tests/n64_console.rs). Every program is
written there and assembled by `tests/n64_asm`.

| Test | Catches | Does not catch |
|---|---|---|
| `the_assembler_encodes_what_the_manual_says` | a wrong encoding of any form of instruction the assembler has, against words worked out by hand from the manual's formats | a format misread by the hand that worked them out |
| `boot_hex_is_the_assembled_source` | `boot.hex` not being `boot.s`; the stub outgrowing the ROM; the committed stub not copying a megabyte | |
| `a_program_prints_through_the_text_port` | anything between reset and a program's text: the stub, the cartridge, PI DMA, RDRAM on SDRAM, the processor running from it, byte and halfword stores reaching the right bytes once their lines are written back, IS-Viewer; the low-memory words; an exception taken | what a program of some seventy instructions does not do |
| `the_caches_hold_a_store_until_it_is_written_back` | a console whose data cache writes through, or whose Hit_Write_Back does not reach RDRAM; a console built with `CACHE = 0` that holds a store back; caches that do not make a loop at least three times faster, counted in instructions over the same clocks | what a miss costs; anything about the instruction cache but that a loop runs out of it |
| `a_console_without_the_expansion_pak_says_four_megabytes` | the 4 MiB build's memory probe, and `RI_ERROR` as the probe leaves it | |
| `a_program_boots_from_a_card_cached_in_the_sdram` | the same boot and the same text at `ROM_SOURCE = 2`, with and without the Expansion Pak: the image on the card of a host that is not `sd_host`, nothing loaded into the SDRAM, and afterwards the ROM's words in the SDRAM from the first word of the cache's area and nothing written past it | a card that fails; a ROM bigger than the cache; RDRAM's ninth bits where they move to without the Expansion Pak, which the program does not read |
| `a_program_copies_a_block_by_pi_dma_and_checks_it` | a DMA of 300 bytes landing wrong, by the program's own comparison with direct reads of the ROM *and* by reading RDRAM out of the SDRAM model; the PI's interrupt not reaching `Cause` through MI's mask; its clear; the open bus | the misaligned and odd cases, which are `tests/ip_n64_pi.rs`'s |
| `a_program_draws_a_framebuffer_and_it_is_scanned_out` | a program's pixels not coming out of `vid_*` where and when the VI's registers say, each compared by cycle with a frame the test computes; the VI's interrupt not reaching `Cause`; the framebuffer not being in RDRAM | a raster of a real size: this one is 100 pixels by 10 lines so that it takes seconds. The optional filter is disabled in this test |
| `the_rdp_fills_a_rectangle_and_it_is_scanned_out` | the RDP not on the processor's register port, not fetching its list from RDRAM, not writing its pixels there, its interrupt not reaching `Cause` through MI or not cleared by MI_MODE; a framebuffer that differs in any of sixty pixels from the one the executor's RDP draws from the same ROM, or a rectangle that is not where the list put it; a pixel out of `vid_*` that is not that framebuffer's | anything but one fill rectangle in a 16-bit image; the RSP's port to the RDP, which no program here uses; the ninth bits, which are not stored |
| `a_full_width_line_is_fetched_inside_its_line` | a row of 640 pixels, of sixteen bits or of thirty-two, not fetched within a line of NTSC's length — which is what happened to every 32-bit row while the VI asked for the ninth bits of every word (4 700 clocks of 3 972). With no contention the grants for a 16-bit row span 1,193 clocks unfiltered or 1,839 filtered. A 32-bit row spans 2,404 clocks either way. | the same with anything else on RDRAM: the processor sits in a cached loop. An RDP or a DMA taking a transaction between each two of the VI's has about 1 600 clocks of a line to do it in, which this does not try |
| `a_program_reads_a_controller_and_finds_the_rsp_halted` | a joybus frame built by a program, copied both ways by SI DMA, not coming back with the pad wires' state; SP_STATUS not reading halted; the RDP's status at reset; the span registers' stub hanging; the PIF's ROM lockout | a second controller, an accessory, EEPROM |
| `a_program_plays_a_buffer_and_the_samples_come_out` | a program's eight samples not coming out of `aud_*`, in order, 200 video clocks apart; the AI's interrupt at the buffer's start | the rate on the real video clock: the tests run the enable every cycle |
| `a_cic_6103_entry_point_is_adjusted` | the adjusted address and both SP words at handoff | 6106, tested in the executor alone |
| `the_console_top_is_the_two_halves_wired` | `n64_console.v` wiring the core and the controller differently from how the tests carry them | |
| `the_project_resolves_and_elaborates` | `reticle.proj` not building | |
| `the_console_synthesises_for_the_xc7a100t` | the console not mapping onto the part; the stub not being in the boot ROM's block RAM; the size leaving the range this page states | timing, placement, routing |
| `the_stub_copies_a_megabyte` (`#[ignore]`) | the committed stub, unshortened | |

And [`tests/n64_lockstep.rs`](../../tests/n64_lockstep.rs), the console
against the executor of `tests/n64`:

| Test | Catches | Does not catch |
|---|---|---|
| `a_small_program_runs_the_same_on_both` | any difference between the RTL console and the executor in what a program's 3 553 steps did (3 369 on the build without caches, which `…_without_caches` runs against the executor with its own switched off; it was 375 and 191 before the program filled 2 KiB for MI's repeat mode to write in) — arithmetic, loads and stores of every size, a multiply and a divide, six stores through the uncached segment that MI's repeat mode makes runs of — a word, a byte at an odd address, a halfword, a doubleword of 128 bytes wrapping in its 2 KiB, a count that ends before its store, and stores to SP memory and above 8 MiB that must leave the mode armed — an exception and its return, halfwords and bytes off the cartridge from both halves of a word, a doubleword stored to the RSP's memory, a PI DMA, IS-Viewer — and in any word of RDRAM afterwards | what both get wrong; and a load returning wrong data *from PI_STATUS*, the one place a different value is let through, since the two take different times |
| `the_boot_stub_leaves_what_the_executor_starts_from` | the stub leaving another machine than the executor boots into, either way: all 32 general registers, and for the cartridge's way the 4 KiB in DMEM | the control registers the two set differently and no program has read (RI_MODE, PI's timing) |
| `a_program_runs_the_rsp_vector_unit` | the RSP's vector unit computing another lane-wise sum, difference or product than the vectors worked out by hand for `VADD`, `VSUB` and `VMUDH` of `[1..8]`, `[10..80]` and `[2…]`, loaded with `LQV` and stored with `SQV`; any divergence from the executor over the run | the other vector opcodes, element broadcasts, the other vector loads and stores, the RSP's DMA; a fault both the RTL and the executor share where the hand vectors do not pin it |
| `a_program_exercises_the_caches` | a data line not holding a store until `Hit_Write_Back` reaches RDRAM; `Hit_Invalidate` not dropping a dirty store; `Index_Load_Tag` not reading the documented tag of a valid line; an instruction-cache loop summing wrong — each pinned to a hand value and held to the executor step for step | the CACHE forms it does not issue, capacity eviction, cache coherence against DMA or self-modifying code, and the TagLo state bits beyond a valid data line's |
| `n64_systemtest_boots_in_lockstep` (`#[ignore]`) | a divergence in the fetched ROM's boot code and then its tests, for the clocks it is given — 60 million reach 482 of them | a wrong value where the check allows time to differ, which it gives the executor instead: it prints each, and the ROM's text says what failed |

**The liberty the tests take.** `sdram_burst` does not qualify for the
compiled simulator, and the processor is far too slow on the event
simulator. So `n64_core` runs on one and `sdram_burst` on the other, and
`tests/n64_bench` copies the three client ports between them each
cycle — which is all `n64_console.v` is. That is exact, because every
signal either half gives the other is a function of its registers. It
means no test simulates `n64_console.v` itself; one reads it and holds
its wiring to the list the bench uses.

Broken on purpose, each caught by the tests named above: the processor's
byte enables swapped; the two halves of a word swapped on a read; MI's
interrupt line cut; the 4 MiB limit removed.

## What is not built

* *(The RDP's depth and dither were listed here as not built, with
  `n64_rdp` said to stop at its fifth stage. That went stale on
  2026-12-04, when the sixth stage — the Z-buffer and dither — went in:
  the size table above measures the console with it, and
  `tests/ip_n64_rdp.rs` holds it to the executor in its stage E. Before
  that, this entry said the first stage only: fill mode and flat
  primitives. Noticed in issue #21.)*
* *(The RSP *running* in the console was listed here as untested — "no
  program here starts it". That went stale on 2026-12-10, when
  `a_program_starts_the_rsp_and_it_runs` (`tests/n64_lockstep.rs`)
  loaded a scalar microcode into IMEM, cleared SP_STATUS's halt bit,
  saw the RSP run and halt, and read back a sum the program checks
  against a hand-computed 36; its 586 retired processor instructions
  agree with the executor. The RSP is still also held alone in
  `tests/ip_n64_rsp.rs`. Its own DMA of microcode and its BREAK
  interrupt went in on 2026-12-12 (`a_program_dmas_microcode_and_takes_the_rsp_interrupt`,
  which loads IMEM and DMEM by the RSP's own DMA — the processor writes
  neither — and sees its BREAK raise MI's SP interrupt, 665 events), and
  it is single-stepped in `tests/ip_n64_rsp.rs` (`the_rsp_single_steps`),
  where each write of SP_STATUS's single-step bit runs exactly one
  instruction, matched to the executor and a hand-written program.)*
* *(The RSP's **vector unit** was listed in the entry above as not
  exercised in the console. That went stale on 2026-12-11, when
  `a_program_runs_the_rsp_vector_unit` (`tests/n64_lockstep.rs`) started
  the RSP on a microcode that loads two vectors and a third of twos with
  `LQV`, computes their lane-wise sum, difference and product (`VADD`,
  `VSUB`, `VMUDH`), stores the three with `SQV` and `BREAK`s, and the
  processor reads the twelve result halfwords back and checks every one
  against a vector worked out by hand; its 851 events agree with the
  executor. More of it went in on 2026-12-12, when
  `a_program_runs_more_of_the_rsp_vector_unit` (`tests/n64_lockstep.rs`)
  ran a `VMUDH`→`VMADH` multiply-accumulate chain, a `VADD` with an
  element broadcast, `VXOR`, a `VLT` that writes VCC and a `VMRG` that
  reads it, and `LDV`/`SDV` doubleword round-trips, checking thirty-two
  result words against a hand table; its 1 191 events agree with the
  executor. The rest went in on 2026-12-12:
  `a_program_runs_the_rsp_saturating_clamps_and_more` drives the
  saturating `VADD`/`VSUB`/`VMULF` clamps, the single-lane `VMOV`,
  `VSAR` reading the accumulator's three thirds and the half- and
  quarter-broadcast selectors (1 368 events);
  `a_program_runs_the_rsp_clips` the `VCH`/`VCR` clips and a `VCL`
  completing a 32-bit clip `VCH` begins (977 events);
  `a_program_runs_the_rsp_reciprocals` `VRCP`/`VRCPL`/`VRCPH` and
  `VRSQ`/`VRSQL`/`VRSQH` at the two inputs the algorithm fixes without
  its table, 0 and -32768 (829 events); and
  `a_program_runs_the_rsp_vector_loads_and_stores` the load and store
  kinds beyond `LQV`/`SQV`/`LDV`/`SDV` — `LPV`, `LUV`, `LHV`, `LFV`,
  `LRV`, `SWV` and `STV` (1 509 events) — each pinned to halfwords or
  bytes worked out by hand. `LTV` and the table-driven reciprocal of any
  other input are still swept only in `tests/ip_n64_rsp.rs`.)*
* *(On 2026-12-12, `n64_core` gained a `VI_FILTER`
  parameter that passes through to `n64_vi`'s `FILTER`, and
  `the_console_filter_reworks_a_framebuffer_as_it_is_scanned_out`
  (`tests/n64_console.rs`) built the console with it on, drew a
  framebuffer, and held every scanned-out pixel of the de-dither,
  bilinear resample and gamma to a frame computed from the bytes it
  wrote — the executor models only the raw scan-out, so there is no
  executor frame to compare against, and the raw frame is shown not to
  match. The default console still leaves the filter off, so its frame
  is the raw framebuffer the executor hashes. The anti-alias and divot
  coverage path and the VI's read of the ninth bits are now exercised in
  the console too: `the_filter_antialiases_an_rdp_edge_in_the_console`
  (`tests/n64_console.rs`) has the RDP — the one writer of the ninth
  bits, the console having no CPU path to them — draw an anti-aliased
  triangle whose edge leaves partial coverage there, then on the filter
  console with anti-alias and divot on holds every scanned-out pixel to a
  hand model of those two stages over the picture the executor's RDP drew
  (its colour and ninth bits re-proved equal to the RTL's), with coverage
  forced full as a baseline to show the partial coverage drove the
  output. The filter arithmetic itself stays the block's own
  `tests/ip_n64_vi.rs`.)*
* *(The console's VI filter is horizontal only; vertical (two-dimensional)
  filtering — the Y-axis blend when the VI upscales, and the 2-D span of a
  real console's anti-alias and de-dither — was considered on 2026-12-12 and
  declined. It is not a parameter-gated extension of this block but a
  restructure: the filter runs one row at a time as it streams in, while a
  Y-blend needs two source rows resident during scan-out plus a third
  prefetched (a third line buffer, ≈8–12 block RAMs against the filter's 4),
  and the taps move from fetch-time to scan-out. Its exact arithmetic also
  has no public capture or wiki reading to verify against — only RE'd
  emulator source this project does not copy — so it would be weaker-anchored
  than the horizontal stages. Carried only to serve a default-off reading,
  the cost was judged not worth it; `ip/video/n64_vi/README.md` lists it under
  "What is not done".)*
* *(The RDP's own read of RDRAM's ninth bits was listed here as not
  built. That reading went stale: it arrived in commit `4322bfca`, where
  the 18-bit RDRAM read keeps the ninth bits and `m_cvg`
  (`ip/video/n64_rdp/rtl/n64_rdp.v`) decodes memory's coverage — a
  16-bit pixel's two ninth bits, the colour word's low bit above them;
  a 32-bit pixel's from the top of its alpha byte — into the blender's
  B input and the coverage overflow, bit-for-bit as the executor's
  `cycle_pixel` does. Held to the executor's RDP across the corpus
  (`the_rdp_runs_the_corpus_as_the_executor_does`), where
  `a_broken_rdp_does_not_pass` catches dropping the ninth bits on the
  read (`tests/ip_n64_rdp.rs`). The optional VI filter also reads
  coverage, as described above.)*
* **The ROM's cache tests on this console.** The caches are the
  processor's own (`CACHE` 1, the default; 0 leaves them out), held to
  their model in `tests/ip_vr4300.rs`. Here they are held to directed
  programs — `the_caches_hold_a_store_until_it_is_written_back`
  (`tests/n64_console.rs`) and, over the lockstep against the executor,
  `a_program_exercises_the_caches` (`tests/n64_lockstep.rs`), which fills
  a data line, writes it back with `Hit_Write_Back`, reads its tag with
  `Index_Load_Tag`, drops a dirty store with `Hit_Invalidate` and runs a
  loop out of the instruction cache, each pinned to a value worked out by
  hand. The CACHE forms those do not issue
  (Index_Write_Back_Invalidate, Index_Store_Tag, Create_Dirty_Exclusive,
  Hit_Write_Back_Invalidate, the instruction-cache Fill and Store_Tag),
  capacity eviction, and cache coherence against DMA or self-modifying
  code are not; n64-systemtest's nine cache tests have not run on the RTL.
* *(The FPU in the console was listed here as untested — "no program
  here executes a CP1 instruction". That went stale on 2026-12-10, when
  `a_program_exercises_the_fpu` (`tests/n64_lockstep.rs`) loaded two
  single-precision constants with `LWC1`, ran the four arithmetic ops,
  a store/load round-trip, a compare-and-branch each way and a
  float→int `CVT`, every checked value an exact IEEE-754 bit pattern
  worked out by hand; its 279 CP1-bearing events agree with the
  executor. The processor is built with its FPU (`FPU` 1, the default;
  0 leaves it out and every CP1 instruction is then Coprocessor
  Unusable); it is still also held to its model in `tests/ip_vr4300.rs`.
  Double precision, the rounding modes, the exceptions and
  denormals/NaNs went in on 2026-12-12:
  `a_program_exercises_double_precision_and_rounding` reads double
  ADD/SUB/MUL/DIV back whole through `SDC1`, widens and narrows with
  `CVT`, and distinguishes all four rounding modes by `1/3` and `-1/3`
  (360 CP1-bearing events), and `a_program_exercises_fpu_exceptions`
  raises Invalid, Division, Overflow and Inexact and reads their causes
  with `CFC1`, propagates a quiet NaN, and takes the
  unimplemented-operation trap a denormal operand raises through a
  handler it installs (326 events). The long formats, the flush-to-zero
  path and the enabled traps went in on 2026-12-12:
  `a_program_exercises_the_long_fpu_formats` converts into and out of
  the W and L formats and rounds to them each way, every value built
  from an integer so no float bit pattern is assumed (347 events);
  `a_program_exercises_fpu_underflow_and_enabled_traps` flushes a tiny
  result to +0 and to the smallest normal under `FS`, traps on it as the
  unimplemented operation with `FS` clear, and takes the enabled Invalid
  and Division exceptions through an installed handler with the
  destination left untouched (332 events); and
  `a_program_compares_signalling_nans` holds the VR4300's compare rules
  for a top-fraction-bit-set NaN and the signalling predicates (286
  events). All are held to the executor step for step.)*
* **Most of a PIF**: no CIC challenge. The five-second boot watchdog and
  the reset button were in this line too; they are built in `n64_si`
  behind parameters (`WATCHDOG`, `RESET`, both default off, so the block
  stays byte-for-byte the one without them) and proved in
  `tests/ip_n64_si.rs` (`the_boot_watchdog_halts_unless_boot_terminates_in_time`
  compares two runs against a cycle count, `the_reset_button_drives_pre_nmi_then_nmi_and_unlocks_the_rom`).
  The watchdog holds the NMI if the boot code does not write `0x08`
  within `WD_CYCLES` (5 s at 62.5 MHz by default); the reset button, once
  armed by that same `0x08`, opens the pre-NMI window on a press and
  pulses the NMI and unlocks the PIF ROM on release. `n64_si` has
  `pre_nmi`/`nmi` outputs for these, and `n64_core` now carries them out:
  `SI_RESET` and `SI_WATCHDOG` (with `WD_CYCLES`, all default off) build
  them, a `reset_btn` input drives the button, and the block's `pre_nmi`
  sits on the VR4300's Int2 (Cause.IP4) and its `nmi` on the reset line.
  With both off the processor's NMI is exactly `1'b0` and its Int2 zero,
  so the console is byte-for-byte the one without them.
  `the_reset_button_warns_then_resets_the_processor` in
  `tests/n64_console.rs` presses the button and shows the Int2 handler
  run and then the release's NMI reach the reset vector;
  `the_boot_watchdog_resets_a_console_that_never_terminates_boot` shows
  the watchdog reset a console whose boot never writes `0x08`. The
  board-neutral `n64_console.v` carries the three parameters and
  `reset_btn` out too. The CIC challenge stays unbuilt: the n64brew PIF-NUS page
  does not give its challenge/response algorithm, so there is nothing
  here to check an RTL copy against. A second controller, a Controller
  Pak, and the cartridge channel's EEPROM and real-time clock were in
  this line too. They are
  built: `n64_si` has held each behind a parameter, and `n64_core` now
  carries those parameters out (`PAD2`, `EEPROM`, `RTC`, `CPAK`, all
  default off so the console stays byte-for-byte the one without them)
  and drives a second controller from its own `pad2_*` ports. Each is
  proved through the console's SI DMA path in `tests/n64_console.rs`
  (`a_second_controller_answers_through_console_si_dma`,
  `an_eeprom_holds_its_blocks_through_console_si_dma`,
  `an_rtc_holds_what_is_written_through_console_si_dma`,
  `a_controller_pak_reads_and_writes_through_console_si_dma`), against
  the documented identities and a software model — the executor models
  no joybus device. The EEPROM, RTC and pak are not battery-backed: a
  board or a save-state persists them. The board-neutral `n64_console.v`
  top now carries these parameters out too (`PAD2`, `EEPROM`, `RTC`,
  `CPAK`, all default off) and drives a second controller from its own
  `pad2_*` ports, so a board instantiating the console reaches them
  directly; `the_console_top_carries_the_joybus_devices_out` pins the
  forwarding, and the save vector grows with the SI's devices the same
  way `n64_core`'s does.
* **Save memory and the 64DD**: the 32 KiB cartridge SRAM and the 128 KiB
  cartridge FlashRAM of domain 2 (`0800_0000`) are modelled on both sides.
  The SRAM is plain memory (`n64_cartsave.v`, `tests/n64_cartsave.rs`); the
  FlashRAM answers not as flat memory but through a command register at
  `0801_0000` and a status/identifier word — the executor's device in
  `tests/n64/machine.rs` and the RTL `n64_cartflash.v`, whose 128 KiB store
  infers as block RAM and whose page commit streams one word per cycle.
  `tests/n64_cartflash.rs` drives the documented core command set (status
  read, read mode, page program, page erase) through both and holds a
  representative set of pages byte for byte, with the pattern and the
  silicon identifier pinned by hand. The two chips are never both fitted,
  and absent by default — each save chip off — domain 2 is still the PI's
  open bus. The SRAM is now in the running console: `n64_core` (and
  `n64_console.v`) take a `SAVE_KIB` parameter (default 0 = no chip), and
  when nonzero `n64_cartsave` is muxed onto the cartridge bus for the
  domain-2 window from `0800_0000`, everything else falling through to the
  ROM cart the way `BLKDEV` claims its own window — so at the default the
  console is byte-for-byte the one without a chip.
  `a_console_program_saves_and_loads_in_lockstep` in `tests/n64_cartsave.rs`
  builds the console with `SAVE_KIB = 32`, PI-DMAs a pattern to `0800_0000`
  and back, and holds it to the executor step for step and byte for byte.
  The FlashRAM goes in the same way: `n64_core` (and `n64_console.v`) take
  a `FLASH_KIB` parameter (default 0 = no chip) alongside `SAVE_KIB`, and
  because a domain-2 cartridge carries at most one save chip the two share
  a single selector — fitting both is an elaboration error.
  `a_console_program_flashes_and_reads_in_lockstep` in
  `tests/n64_cartflash.rs` builds the console with `FLASH_KIB = 128`,
  programs two pages through the real command+DMA sequence and DMAs them
  back, and holds it to the executor step for step and byte for byte.
  The 64DD (a disk drive behind its own domain-2 registers) is a follow-up;
  nothing answers there yet.
* **MI's EBus and upper modes**, which are held and do nothing. (Its
  repeat mode was in this line too. It is built: armed in `n64_mi`,
  carried out in `n64_rdram_cpu`, held to the executor by the lockstep
  program.)
* *(Two things were listed here as things "the processor's bus cannot
  express": a 64-bit read of an RCP register, which freezes a console, and
  a 16-bit read of cartridge space at an address ending in 2, which returns
  the wrong half on one — both wanting an access's size and its low address
  bits, which the bus was said not to carry. That reading went stale one
  day after it was written, on 2026-12-03, when `vr4300` grew `bus_size`
  and `bus_lo` (`ip/cpu/vr4300/README.md`, "The bus"). The low address
  bits reach the cartridge now, so a halfword or byte read at an odd half
  of a word gets the half two bytes on, as n64-systemtest's `cart: Read16`
  and `cart: Read8` measure of a console; both pass, and
  `the_bus_carries_low_address_bits_and_which_half_of_a_doubleword`
  (`tests/n64_executor.rs`) holds the same rule on a program built here.
  The 64-bit RCP read no longer freezes: the doubleword is two word
  transfers, the second named by `bus_size` 3, and a 32-bit register
  answers each, so the read returns defined data — the two registers, low
  word in the second half — rather than stalling the bus. A real console
  freezes instead; this one is the non-freezing answer on purpose.
  `a_doubleword_read_of_an_rcp_register_does_not_hang`
  (`tests/n64_lockstep.rs`) runs it on the RTL console in step with the
  executor and would fault if the console stalled, and
  `a_doubleword_read_of_an_rcp_register_is_defined_and_does_not_hang`
  (`tests/n64_executor.rs`) holds the MI_VERSION half, `0202_0102`, which
  that second transfer carries, to its known constant.)*
* **A test ROM through its tests.** n64-systemtest's ROM boots
  through its own boot code and reaches its tests: 60 million clocks
  start 482 of its 3 721, every event agreeing with the executor, and
  it reports no failure in them but the decay test that 256 clocks of
  hold then passed ("Booting"). Its last tests are some hundreds of millions of clocks
  further, and have not been run.
* **A new board run.** Recheck the three XBUS cases on hardware with
  the connected RSP and RDP and record the full test ROM's verdict.
