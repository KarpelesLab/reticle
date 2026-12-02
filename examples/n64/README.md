# A Nintendo 64 compatible console from the IP library — the first part of one

A console that boots a cartridge image out of SDRAM, runs it on a
VR4300 from RDRAM, and prints what the program writes to its debug port.
**That is all it does yet.** There is no picture, no sound and no
controller: this is step 3 of the plan in
[`docs/n64.md`](../../docs/n64.md), and the RSP, the RDP, the VI, the AI
and the SI are steps 4 to 8.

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

**Nothing here has run on a board.** There is no board top in this
repository — the one with a display lives elsewhere — and every claim
below is about simulation or about what the FPGA flow reports.

## What is here

```text
examples/n64/
  reticle.proj          the project: vr4300, sdram_burst, n64_rdram, n64_mi, n64_pi
  rtl/n64_core.v        the console without its SDRAM controller: the map, the clock, the reset
  rtl/n64_cart.v        the cartridge bus's devices: a ROM image in SDRAM, and IS-Viewer
  rtl/n64_boot.v        the reset vector: the stub, a configuration word, PIF RAM's stand-in
  rtl/n64_console.v     the board-neutral top: n64_core and sdram_burst, wired
  rtl/n64_timing.v      the top behind four pins, to be timed
  board/timing.rcf      those four pins and the clock
  sw/boot.s             the boot stub, in MIPS assembly
  sw/boot.hex           it assembled, which n64_boot loads with $readmemh
ip/cpu/vr4300           the processor: integer core and CP0, no FPU yet
ip/memory/n64_rdram     RDRAM on SDRAM, the arbiter, the RI registers
ip/bus/n64_mi           interrupt flags and masks
ip/bus/n64_pi           the cartridge bus: registers, direct access, DMA
ip/memory/sdram_burst   the SDRAM controller under it all
tests/n64_asm           the assembler the stub and the test programs are written for
tests/n64_bench         the console in simulation, with a model of the SDRAM on its pins
tests/n64_console.rs    programs run on it
```

## The machine, as built

### The map

`n64_core` decodes the processor's bus by the console's physical map
(the n64brew wiki's *Memory map* page):

| Address | What answers |
|---|---|
| `0000_0000`–`03EF_FFFF` | RDRAM: 8 MiB, or 4 with `EXPANSION` 0; the rest reads zero |
| `03F0_0000`–`03FF_FFFF` | RDRAM's own registers: answered, read zero, writes dropped |
| `0430_0000` | [`n64_mi`](../../ip/bus/n64_mi) |
| `0460_0000` | [`n64_pi`](../../ip/bus/n64_pi) |
| `0470_0000` | the RI registers, in [`n64_rdram`](../../ip/memory/n64_rdram) |
| `0500_0000`–`1FBF_FFFF` | the cartridge bus, through `n64_pi` |
| `1FC0_0000`–`1FC0_07FF` | `n64_boot` |
| `1FD0_0000`–`7FFF_FFFF` | the cartridge bus again |

**Anything else is never answered**, and the processor waits for ever.
For the addresses the console's RCP does not decode that is what a
console does. For `0400_0000` (the RSP), `0410_0000` (the RDP),
`0440_0000` (the VI), `0450_0000` (the AI) and `0480_0000` (the SI) it
is what *this* does because those blocks are not built: a program that
touches one hangs, visibly, rather than being told something untrue.

RDRAM's own registers are the one place an answer is given with nothing
behind it. There are no Rambus devices to have them; a console's boot
code writes them, the stub here does not, and they read zero.

### One clock

Everything runs on one clock of **62.5 MHz**: the processor, the RCP's
blocks and the SDRAM.

A console has three rates — the processor's 93.75 MHz, the RCP's 62.5
and a video clock. `docs/n64.md` §4 planned the first two from one PLL.
As built, the processor is on the RCP's clock, because the multi-cycle
[`vr4300`](../../ip/cpu/vr4300) closes 68 MHz on this part and not
93.75: giving it a clock of its own that it cannot use would buy two
clock domains and a crossing on every bus access, for nothing. The
SDRAM runs at the same 62.5 MHz with CAS latency 2 (`CLK_PS` 16000), so
there is no crossing there either.

**Time is kept honest all the same.** The processor's `Count` advances
on `count_tick`, pulsed three cycles in every four: 46.875 MHz, half the
real part's clock, which is the rate the VR4300 manual gives for it.
Software that times itself by `Count` sees real time and a slow
processor, not a slow clock. `COUNT_NUM` and `COUNT_DEN` are the ratio,
for a board whose clock is something else.

### The SDRAM

One W9825G6KH, 32 MiB, holds all of the console's large memory. In
sixteen-bit words of the SDRAM's own address:

| Words | Size | What |
|---|---|---|
| `00_0000`–`3F_FFFF` | 8 MiB | RDRAM |
| `40_0000`–`5F_FFFF` | 4 MiB | reserved for RDRAM's ninth bits; **nothing uses it yet** |
| `60_0000`–`FF_FDFF` | 20 MiB less 1 KiB | the cartridge's ROM image, its offset 0 at word `60_0000` |
| `FF_FE00`–`FF_FFFF` | 1 KiB | the row the controller's read calibration writes its pattern in |

**Everything is big-endian in its word**: the byte at the lower address
is bits 15:8. A `.z64` image goes in as it is, two bytes to a word.

The controller has three clients: `n64_rdram` (which arbitrates the
console's own clients onto one port), the cartridge's ROM, and the
loader.

### What a board supplies

`n64_console` has no pins. Its ports are:

| Port | |
|---|---|
| `clk`, `rst_n` | 62.5 MHz, and a reset |
| `run` | low holds the processor and the RCP in reset and leaves the SDRAM and the loader working: a board loads a ROM, then raises it |
| `tv_type`, `cic_seed` | what a console's PIF knows: 0 PAL, 1 NTSC, 2 MPAL; and the cartridge's CIC seed, `3F` for the common 6102 |
| `sdram_*`, `dq_rise`, `dq_fall`, `dly_*` | the SDRAM as `sdram_burst` hands it to a PHY — [`sdram_phy_xc7`](../../ip/memory/sdram_burst) on a 7-series part — or instantiate `n64_core` beside `sdram_burst_xc7`, which is the controller with those pins on it |
| `sdram_ready`, `sdram_cal_ok` | the controller's `init_done` and whether calibration found a window |
| `ld_valid`, `ld_ready`, `ld_addr[23:0]`, `ld_data[15:0]` | the loader: one SDRAM word per handshake, at the SDRAM's own address — `60_0000` plus half the ROM offset |
| `text_valid`, `text_data[7:0]`, `text_ready` | IS-Viewer's text, a byte per handshake; a board puts a UART here |
| `vid_*`, `aud_*` | **tied to zero**: a pixel stream and 16-bit stereo samples, when there is a VI and an AI |
| `pad_*` | **not read**: one controller's buttons and stick as plain wires, when there is an SI |

The last two rows are there so that a board top does not change shape
when those blocks arrive.

**What a board must get right, that simulation does not test:** the
SDRAM PHY and its calibration (`SDRAM_CAL_EN` 1 and `SDRAM_PHY_RD_LAT`
8 are the defaults, for `sdram_phy_xc7`; the tests run with an ideal
PHY and no calibration), a 62.5 MHz clock, and `run` held low until the
image is loaded and `sdram_ready` is high.

## Booting

A console boots in three stages: code in the PIF ROM, which reads the
cartridge's first 4 KiB into the RSP's memory; that code, IPL3, which
initialises RDRAM, copies a megabyte of the cartridge to the address in
its header and jumps there (the wiki's *PIF-NUS* page, "Console
startup"). The PIF ROM and every commercial IPL3 are Nintendo's.

[`sw/boot.s`](sw/boot.s) stands where the PIF ROM stands and does what
the three stages *leave behind*, not what they do. Each thing it leaves,
and where that was read:

| What | Value | From |
|---|---|---|
| PI domain 1's `LAT`, `PWD`, `PGS`, `RLS` | bytes 3, 2 and the two nibbles of byte 1 of the ROM's header | wiki, *ROM Header*: "used by IPL2 to configure access to the ROM" |
| `RI_SELECT` | `0x14` | wiki, *RDRAM Interface*: "IPL3 configures TSEL to `0b0001` and RSEL to `0b0100`" |
| `RI_MODE`, `RI_REFRESH` | `0x0E`, `0x0006_3634` | the same page's "normally enabled" and "usually set to" for each field — assembled from its field descriptions, not values it states whole |
| `RI_CONFIG` | `0x40`, automatic current calibration | **chosen**: the page describes the bit and gives no usual value. Nothing here reads it |
| `8000_0300` television system, `8000_030C` reset type, `8000_0318` memory size | from `tv_type`; 0 (cold); measured | libdragon's `boot/README.md`, which lists these three as what a ROM expecting Nintendo's IPL3 reads |
| the memory size | 4 or 8 MiB | found by writing above 4 MiB and reading back; `RI_ERROR`'s Ack is left set on a 4 MiB console, which the wiki says is how a real one is left |
| the copy | 1 MiB from ROM offset `0x1000` to the header's word at offset 8, by PI DMA | wiki, *ROM Header*, "Boot Address" |
| the entry point | that word, less `0x100000` for CIC seed `78` (6103) and `0x200000` for `85` (6106) | wiki, *ROM Header* and *CIC-NUS* for the adjustment, *PIF-NUS* for the seeds |
| `8000_0304` ROM type, `8000_0308` ROM base, `8000_0310`, `8000_0314` | 0, `B000_0000`, 0, 0 | **recalled, not cited**: no document was opened that states them |
| `s3` ROM type, `s4` television system, `s5` reset type, `s6` CIC seed, `s7` 0, `sp` `A400_1FF0` | | **recalled, not cited** |
| `Status` | `0x3400_0000` | **recalled, not cited**; `Cause` and `Compare` are zeroed |
| `MI_MASK` | every interrupt masked | libdragon's `boot/README.md`: its IPL3 "Clear[s] MI_MASK before booting"; whether Nintendo's does was not found stated, and a program that wants interrupts unmasks them |

The three rows marked recalled are the weak part of the stub. They are
what a careful program does not rely on — libdragon's own README says
"register state at boot is undefined" after its IPL3 — and they are
marked so that whoever finds a document for them, or a program that
needs something else, knows these were never checked.

**One page was opened and closed, and what was seen of it is this.** A
search of the wiki for the state a console boots into fetched its
*Initial Program Load* page and printed a dozen lines of it that
matched "status" or "register" before it was recognised as an annotated
disassembly of the PIF ROM. `docs/n64.md` asks for the state to be cited
"from documentation, not copied from the ROM", and a disassembly is the
ROM: the page was deleted and not read further. The lines seen were
that ROM's writes to the RSP's, the PI's, the VI's and the AI's
registers. **One of them coincides with the stub**: the ROM writes 3 to
`PI_STATUS`, and so does `boot.s`. That value is the register's two
documented write bits — stop a DMA, clear the interrupt — and is what
any initialisation of the PI writes; it is recorded here because the
coincidence is real and the reader should know of it. Nothing else in
the stub corresponds to anything on those lines, and the stub's
`Status` value was not among them.

**No checksum** is computed over the cartridge, because there is no CIC
to disagree with, and `cic_seed` is only ever compared with `78` and
`85`.

**A cartridge that carries libdragon's open-source IPL3 is not yet
booted by its own boot code.** The stub does what Nintendo's IPL3 would
have left, and jumps to the header's entry point. A cartridge's own
IPL3 is run from the RSP's data memory (the wiki's *PIF-NUS* page), and
libdragon's keeps its stack there, passes its boot flags there (its
README) and uses the RSP's DMA (`docs/n64.md` section 7). That needs
`n64_rsp`'s memories and DMA, which are step 6. What is in place for it
is `RI_SELECT` reading non-zero.

## Text

IS-Viewer is a debug device on the cartridge bus that test ROMs print
through. `n64_cart` has as much of it as n64-systemtest's
`src/isviewer.rs` uses: a buffer at `13FF_0020` that reads back what was
written (which is how that ROM detects it), and a length at `13FF_0014`
whose write sends that many bytes out of `text_*`. The buffer is 512
bytes, the largest chunk that ROM sends. The device's other registers
read zero.

A program must wait for the PI's I/O busy bit before each write, as that
ROM does, because the PI drops a write made while another is on its way.

## Size

`reticle fpga <files> --top n64_console --device xc7a100t-fgg484
--speed-grade 2 --report`, with no constraints — every port an unplaced
pin — from this directory (the files are the twelve
`the_console_synthesises_for_the_xc7a100t` lists):

| | used | of the XC7A100T |
|---|---|---|
| LUT6 | 12 733, 12 levels deep at most | 63 400 (20%) |
| flip-flops | 4 627 | 126 800 |
| CARRY4 | 433 | |
| MUXF7, MUXF8 | 602, 75 | |
| distributed RAM | 38 RAM32M, 32 RAM32X1S, 6 RAM64M, 16 RAM64X1S | |
| DSP48E1 | 3 | 240 |
| block RAM | 1 RAMB36E1 (the stub), 1 RAMB18E1 (IS-Viewer's buffer) | 135 RAMB36 |

Each block mapped alone, on the same part:

| Block | LUT6 | Flip-flops |
|---|---|---|
| `vr4300` | 8 955 (its README) | 2 760 |
| `sdram_burst`, three ports, CAS latency 2 | 2 016 | 1 227 |
| `n64_pi` | 1 072 | 343 |
| `n64_rdram`, seven ports | 370 | 126 |
| `n64_mi` | 35 | 50 |

The rest of the 12 733 is `n64_core`'s map, the cartridge and the
processor's bridge. **So the console without video, sound, RSP or RDP is
a fifth of the part**, and `docs/n64.md` §5 puts the RDP alone at 20 000
to 30 000.

## Timing

**14.87 ns between registers, against the 16 ns of 62.5 MHz.** That is
the flow's own timing model (`--timing-driven`, fitted to Vivado's timer
at grade 2), not Vivado's figure and not a part's, for the console
placed and routed whole behind [`rtl/n64_timing.v`](rtl/n64_timing.v):
every input of `n64_console` out of a shift register fed from one pin,
every output registered and folded into one pin, so that no pinout
decides the answer. From this directory:

```sh
reticle fpga rtl/n64_timing.v rtl/n64_console.v rtl/n64_core.v \
    rtl/n64_cart.v rtl/n64_boot.v ../../ip/cpu/vr4300/rtl/*.v \
    ../../ip/memory/n64_rdram/rtl/*.v ../../ip/bus/n64_mi/rtl/n64_mi.v \
    ../../ip/bus/n64_pi/rtl/n64_pi.v ../../ip/memory/sdram_burst/rtl/sdram_burst.v \
    --top n64_timing --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints board/timing.rcf --region 0,0,147,208 --max-pips 90000000 \
    --timing-driven --place-effort 1 --bitstream n64_timing.bit \
    --timing-endpoints endpoints.txt
```

`routed timing estimate: sys 14.87 ns of 16 ns`, with no endpoint late.
The placer's own last estimate before routing was 19.80 ns, which is
the overstatement the other large designs here have seen.

**The limit is the processor's, not the console's.** The latest 47
endpoints, everything over 14 ns, are inside `vr4300`: its TLB search
first (`xl_pfn`, `xl_d`, at 14.87 ns), which is the worst path of the
core alone in its own README at 14.56 ns, then the registers TLBR
loads. Outside the processor the latest endpoint is 12.10 ns, on the
way from its bus address into the PI and the boot ROM. The bus's answer
is chosen by which block answers and not by the address, which keeps
the address decode off the way back into the processor. A build before
that change (and with three register bits since removed) was 14.99 ns
with the processor's `state` and `pc` enables latest — one placement
each, so the 0.12 ns between them is as likely the placement's as the
change's; what the change did is move which paths are last.

What qualifies the figure:

- **One seed, at `--place-effort 1`**, a tenth of the default, on a
  machine running other builds; the run took 25 minutes. A
  full-effort placement is normally better.
- **`--region 0,0,147,208 --max-pips 90000000` is needed.** With four
  pins the flow loads the fabric around them, which holds 12 000
  lookup-table sites, and it refused an earlier build of this console,
  a hundred tables larger: "the design needs 12116 `lut` site(s) and the
  part has 12000". The whole die is a large thing to load:
  `ip/video/h264_dec/README.md` measured 5 GB for it.
- **It leaves 1.1 ns, and it is the console at a fifth of its size.**
  The blocks to come will not make the processor's paths shorter, and a
  fuller part routes worse.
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

**The machine: an instruction from RDRAM costs 19 clocks.** Counted by
`a_program_prints_through_the_text_port` over 2 000 clocks of its final
loop, a branch and a `nop`: 105 instructions. Two of the 19 are the
processor's; the other 17 are the fetch — one word of its bus as a
two-word read through `n64_rdram_cpu`, `n64_rdram`'s arbiter,
`sdram_burst`'s three-step arbiter and queue, CAS latency 2 and the
read path's latency, and back. At 62.5 MHz that is **3.3 million
instructions a second**, where the real processor's ceiling is 93.75
million.

That is the cost of having no instruction cache, and it is the first
thing to fix when speed matters: the real machine fetches from a 16 KiB
cache and touches RDRAM on a miss. `docs/n64.md` section 4 expected the
processor to be the limit at a third of real speed. As built, memory is
the limit, at a thirtieth. Nothing in the tests depends on it, and
`Count` still runs at its real rate, so software sees a slow processor
and not a slow clock.

**Simulation.** `cargo test --test n64_console -- --ignored --nocapture
simulated_clocks_per_second`, on an 18-core machine at a load average of
41:

| | |
|---|---|
| the console as the tests run it | 4 667 clocks a second |
| `n64_core` alone on the compiled simulator, nothing driving it (4 081 combinational and 2 946 edge operations a clock) | 16 277 clocks a second |

The difference is `sdram_burst` on the event simulator, the SDRAM model,
and carrying the client ports between the two every cycle. At 19 clocks
an instruction that is some 250 instructions a second of a program
running from RDRAM, so the tests' programs are a few hundred
instructions and the stub is run with a copy of a few hundred bytes
instead of its megabyte.

**The megabyte, once.** `the_stub_copies_a_megabyte` runs the committed
stub unshortened: 8 786 042 clocks from reset to the program's text,
with every byte of the megabyte then compared in RDRAM. At 62.5 MHz that
is 0.14 seconds of a board's time, and it was 38 minutes of this
machine's. It is 16.8 clocks for each of the megabyte's 524 288 words: a
bus read through `n64_cart`, which costs one SDRAM command a word, and
that word's share of a burst into RDRAM. Reading the ROM in bursts is
the obvious saving and is not done.

**What that run was, and what has not been run since.** It was made on
the RTL as it stood before four later changes: the PI's buffer made
distributed RAM, three registers narrowed, the bus's answer chosen by
who answers, and the test's program given byte stores into its own
message. A second run, on the final sources, went its whole length and
failed. Its message was lost to a `tail` on the command line, so what
it failed on is an inference and not a reading: the test compared RDRAM
with the megabyte byte for byte, the program by then rewrote five bytes
of its own text, and the short test shows those five bytes in RDRAM
differing from the ROM — so that comparison could not have passed. It
allows for those five now.
**The corrected test has not been run to its end**: a third run was
stopped after forty minutes on a machine at a load average over a
hundred. So the megabyte is checked for a console four small changes
older than this one, and the short tests, which pass on both, are what
cover the difference.

## What the tests prove

[`tests/n64_console.rs`](../../tests/n64_console.rs). Every program is
written there and assembled by `tests/n64_asm`.

| Test | Catches | Does not catch |
|---|---|---|
| `the_assembler_encodes_what_the_manual_says` | a wrong encoding of any form of instruction the assembler has, against words worked out by hand from the manual's formats | a format misread by the hand that worked them out |
| `boot_hex_is_the_assembled_source` | `boot.hex` not being `boot.s`; the stub outgrowing the ROM; the committed stub not copying a megabyte | |
| `a_program_prints_through_the_text_port` | anything between reset and a program's text: the stub, the cartridge, PI DMA, RDRAM on SDRAM, the processor running from it, byte and halfword stores reaching the right bytes, IS-Viewer; the low-memory words; an exception taken | what a program of some seventy instructions does not do |
| `a_console_without_the_expansion_pak_says_four_megabytes` | the 4 MiB build's memory probe, and `RI_ERROR` as the probe leaves it | |
| `a_program_copies_a_block_by_pi_dma_and_checks_it` | a DMA of 300 bytes landing wrong, by the program's own comparison with direct reads of the ROM *and* by reading RDRAM out of the SDRAM model; the PI's interrupt not reaching `Cause` through MI's mask; its clear; the open bus | the misaligned and odd cases, which are `tests/ip_n64_pi.rs`'s |
| `a_cic_6103_entry_point_is_adjusted` | the stub not subtracting what a 6103's boot code would | 6106, which is the same four instructions and is not run |
| `the_console_top_is_the_two_halves_wired` | `n64_console.v` wiring the core and the controller differently from how the tests carry them | |
| `the_project_resolves_and_elaborates` | `reticle.proj` not building | |
| `the_console_synthesises_for_the_xc7a100t` | the console not mapping onto the part; the stub not being in the boot ROM's block RAM; the size leaving the range this page states | timing, placement, routing |
| `the_stub_copies_a_megabyte` (`#[ignore]`) | the committed stub, unshortened | |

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

* **The RSP, the RDP, the VI, the AI and the SI.** Their addresses hang
  the processor. `docs/n64.md` §6 has the order.
* **RDRAM's ninth bits.** Reserved, not stored.
* **Caches**, in the processor or in front of the SDRAM, which is why an
  instruction from RDRAM costs nineteen clocks.
* **The FPU**: [`vr4300`](../../ip/cpu/vr4300) raises Coprocessor
  Unusable for every CP1 instruction, so nothing that uses `float` runs.
* **A PIF.** PIF RAM is sixteen words of plain memory: no command byte,
  no joybus, no handshake at `0x3F`. A program that waits for the PIF to
  answer waits for ever.
* **Save memory and the 64DD**: nothing answers there, which is the open
  bus.
* **MI's repeat, EBus and upper modes**, which are held and do nothing.
* **Two things the processor's bus cannot express**: a 64-bit read of an
  RCP register, which freezes a console, and a 16-bit read of cartridge
  space at an address ending in 2, which returns the wrong half on one.
  Both need the access size and the low address bits, which
  `vr4300`'s bus does not carry.
* **Running a test ROM.** The plan's step 3 ends with a CPU test ROM
  running in RTL in lockstep with a fast executor; the executor is
  step 1 and was being written at the same time. What runs here are
  programs written here.
* **A board.**
