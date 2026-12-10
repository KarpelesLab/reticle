# A Linux-shaped RISC-V system from the IP library

An RV64 system on chip built to run the software a Linux machine boots
with: [`rv64imac`](../../ip/cpu/rv64imac) (RV64IMAC, M/S/U, Sv39),
[`riscv_clint`](../../ip/bus/riscv_clint),
[`riscv_plic`](../../ip/bus/riscv_plic) and
[`uart16550`](../../ip/bus/uart16550) from Reticle's IP library, the
H.264 decoder [`h264_accel`](../../ip/video/h264_accel) as a device beside
them, a boot ROM holding a reset stub and the device tree, and main
memory behind two ports. `rtl/rv64_soc.v` is the only HDL written for it.

[`tests/rv64_soc.rs`](../../tests/rv64_soc.rs) simulates it on Reticle's
compiled simulator, decoder and all.
**What runs, what was measured and what is left is in
[How far it gets](#how-far-it-gets)**; the decoder, and the program on
the core that drives it, are in [The H.264 decoder](#the-h264-decoder).

## What is here

```text
examples/rv64_soc/
  reticle.proj         the project: five library packages by name
  rtl/rv64_soc.v       the SoC: core, boot ROM, decoders, CLINT, PLIC, UART,
                       the H.264 decoder and the arbiter in front of RAM
  sw/rv64_soc.dts      the device tree
  sw/bootrom.S         the reset stub; the compiled tree follows it
  sw/bootrom.hex       the two built, for $readmemh (generated, checked)
  sw/init.c            the whole user space: a static /init
  sw/linux.config      the kernel configuration, over allnoconfig
  sw/h264_bare.c       a bare-metal program: H.264 through the decoder,
  sw/h264_bare.S       an MD5 a frame on the console; its entry
  sw/h264_bare.ld      and its link script
```

and, outside it, `tools/rv64_soc_fetch.sh` and `tools/rv64_soc_build.sh`,
which fetch OpenSBI and Linux into `~/.cache/reticle/` and build them.
Neither the sources nor anything built from them is committed.

## The system

| Address | What | |
|---|---|---|
| `0x0000_1000` | boot ROM, 4 KiB | block RAM, two read ports (fetch and data), one wait state; `sw/bootrom.hex` |
| `0x0200_0000` | CLINT, 64 KiB window | `msip`, `mtimecmp` at +0x4000, `mtime` at +0xBFF8 |
| `0x0C00_0000` | PLIC, 64 MiB window | 31 sources, 2 contexts |
| `0x1000_0000` | 16550 UART | registers a byte apart (`reg-shift` 0) |
| `0x1001_0000` | H.264 decoder, 4 KiB window | `h264_accel`'s registers: an interim arrangement ([The H.264 decoder](#the-h264-decoder)) |
| `0x1002_0000` | reserved, 4 KiB | for a 2D GPU (not written); nothing decodes it yet, so it reads zero |
| `0x8000_0000` | RAM, 64 MiB (`RAM_ABITS` = 26) | the `ram_i_*` and `ram_d_*` ports |
| `0x83F0_0000` | of which 1 MiB reserved | the decoder's frames (`reserved-memory`, `no-map`) |

The addresses are QEMU `virt`'s, chosen because they cost nothing and a
reader who knows that machine then knows this one. Only the addresses
are shared: nothing else of `virt` (no virtio, no test device, no RTC, no
flash) is here, and the root node does not claim to be `virt`.

Interrupts: `msip[0]` and `mtip[0]` are the core's `irq_software` and
`irq_timer`; PLIC context 0 (hart 0 in M) is `irq_external` and context
1 (hart 0 in S) is `irq_s_external`; the UART's `irq` is PLIC source 10,
which is UART0's line on `virt` too, and the decoder's is source 11, a
level. Source 12 is reserved for the GPU. The core's `mtime` input is the
CLINT's counter, which counts every clock (`TICK_DIV` = 1).

**Main memory is not in the RTL.** The SoC has two memory ports, one for
fetches and one for data, each with the core's request/ready handshake;
`tests/rv64_soc.rs` answers both from a 64 MiB vector in the clock they
ask. Two ports because both of the core's buses are busy in the same
clock. The fetch port is the core's alone; the data port is shared by
the core's data port and the decoder's master port through an arbiter
([below](#the-arbiter)). A board whose memory has one port needs a
second arbiter, between fetches and data, which is not written; a board
also needs a memory controller, which the library has for SDRAM and
HyperRAM but not wired here. So this is a system to simulate, and
**not yet something to put on a part**.

Every address decode compares every bit above its window: an untranslated
address on this core is the full 64-bit effective address, and a stray
high bit must not alias a device. A data access to nothing reads zero;
a fetch from nothing returns zeros at once (an illegal instruction if it
is ever executed), because the core fetches ahead and a fetch must be
answered even if it is for nothing.

### The boot ROM

Five instructions out of reset at `0x1000`: `a0` = `mhartid`, `a1` = the
device tree (which follows the stub, at `0x1018`), `a2` = 0, jump to
`0x8000_0000`. That is the convention OpenSBI's `FW_JUMP` and
`FW_PAYLOAD` take, and QEMU `virt`'s reset stub's. OpenSBI then copies the
tree into RAM (to `0x8220_0000`, its generic platform's
`FW_PAYLOAD_FDT_OFFSET`) and edits it there.

`sw/bootrom.hex` is `sw/bootrom.S` linked at `0x1000` with the output of
`dtc` on `sw/rv64_soc.dts` included by `.incbin`.
`bootrom_hex_is_the_stub_and_the_device_tree` rebuilds both and requires
the committed file to be exactly that; `UPDATE_EXPECT=1` rewrites it.

### The device tree, and why each compatible string

| Node | `compatible` | Why |
|---|---|---|
| `/` | `"reticle,rv64-soc"` | this machine and no other. Not `"riscv-virtio"`, which would claim to be QEMU's. `reticle` is not a registered vendor prefix; `dtc` does not check, and nothing matches on it |
| `cpu@0` | `"riscv"` | the generic RISC-V hart binding; no vendor core string, since none is true. `riscv,isa` is `rv64imac_zicsr_zifencei_zicntr`, and `riscv,isa-base` / `riscv,isa-extensions` say the same for the newer parsers. `mmu-type = "riscv,sv39"` |
| `cpu@0/interrupt-controller` | `"riscv,cpu-intc"` | the hart-local interrupt controller every RISC-V binding hangs off: cause 3 MSI, 7 MTI, 9 SEI, 11 MEI |
| `clint@2000000` | `"sifive,clint0", "riscv,clint0"` | the single-window SiFive layout `riscv_clint` implements. OpenSBI v1.9's `fdt_timer_mtimer` (the timer) and `fdt_ipi_mswi` (the software interrupt) match both strings (read in the source). Linux's `timer-clint` matches both strings but is built only for an M-mode kernel; this kernel runs in S and its timer is the SBI |
| `interrupt-controller@c000000` | `"sifive,plic-1.0.0", "riscv,plic0"` | the register map `riscv_plic` implements, under the specific name first and the generic one second, as the binding asks. Both strings are in the match tables of OpenSBI v1.9's `fdt_irqchip_plic` and Linux 7.3.8's `irq-sifive-plic` (read in the source). Contexts: `<&cpu0_intc 11>` (M), `<&cpu0_intc 9>` (S) |
| `serial@10000000` | `"ns16550a"` | the part `uart16550` imitates: FIFOs that work, which `ns16550` (no `a`) would tell a driver not to trust. In the match tables of OpenSBI v1.9's `uart8250` and Linux 7.3.8's `8250_of`, where it selects `PORT_16550A` (read in the source) |
| `video-codec@10010000` | `"reticle,h264-accel"` | `h264_accel` and nothing else claims to be it. `reg` is the 4 KiB window, `interrupts` = `<11>` on the PLIC, `memory-region` the reserved node below. Nothing in OpenSBI or Linux matches it, and nothing will: the decoder is to be driven by the GPU, not by the CPU, so the Linux driver will be the GPU's. `sw/h264_bare.c` finds the device through this node, and the decoding test checks what it found |
| `reserved-memory/h264-frames@83f00000` | none | 1 MiB at the top of RAM, `no-map`: the decoder's frame memory (960 KiB, its `REGION`), which the kernel must neither use nor map cacheable. No `compatible`: it is not a `shared-dma-pool` until a driver wants `dma_alloc_coherent` from it |

Two numbers in it describe the simulation, not a board, and the file
says so: `timebase-frequency` is 10 MHz (with `mtime` counting every
clock, a jiffy at `HZ=100` is 100 000 clocks), and the UART's
`clock-frequency` is 1.8432 MHz, so that OpenSBI and Linux both compute
a divisor of 1 for 115200 baud and a bit is 16 clocks. The 16550's real
clock is the SoC clock; a board's tree would say that and get a larger
divisor. In simulation the serial line's rate costs clocks, and the
drivers wait for each character to leave.

`chosen/bootargs` is `earlycon=sbi console=ttyS0,115200`, and
`stdout-path` names the UART, which is how OpenSBI picks its console.

## The software

Fetched and built outside the repository:

```sh
tools/rv64_soc_fetch.sh            # OpenSBI v1.9 and Linux 7.3.8 into ~/.cache/reticle
tools/rv64_soc_build.sh opensbi    # OpenSBI FW_PAYLOAD with its test payload
tools/rv64_soc_build.sh            # and init, the kernel, OpenSBI with the kernel
```

| | Version | Licence | Built with |
|---|---|---|---|
| OpenSBI | v1.9, commit `cbf9f673` | BSD-2-Clause | `LLVM=1 PLATFORM=generic`, `rv64imac_zicsr_zifencei`, `lp64` |
| Linux | 7.3.8, the kernel.org tarball, SHA-256 checked | GPL-2.0 WITH Linux-syscall-note | `LLVM=1 ARCH=riscv`, `allnoconfig` plus `sw/linux.config` |
| `/init` | `sw/init.c` | this repository's | clang, `-nostdlib -static` |

No RISC-V GCC is needed or used: clang 22.1.8 and LLD 20.1.8.

**OpenSBI with clang and no F** fails its own `-Werror` on one
`-Wsometimes-uninitialized` in `lib/sbi/sbi_trap_ldst.c`: a store's
data is set only under `#ifdef __riscv_flen` on a path that only a
floating-point store reaches, and without F nothing does. The build
script turns that one warning back into a warning
(`platform-cflags-y=-Wno-error=sometimes-uninitialized`); nothing of
OpenSBI is patched.

**The kernel configuration** (`sw/linux.config`, applied with
`KCONFIG_ALLCONFIG` over `allnoconfig`, and every line checked to have
survived into `.config`): RV64I, medany, MMU, `CONFIG_FPU` off (Linux
7.3 does not need `NONPORTABLE` for that), C on, every optional extension
the hart lacks off so that no alternative is patched in, misaligned
accesses emulated rather than probed for speed at boot, uniprocessor,
`HZ=100`, optimised for size, the built-in initramfs uncompressed, ELF,
the TTY layer, SBI earlycon, the 8250 with its console and
device-tree binding, and the SiFive PLIC driver. Everything else is
off: no block layer, no network, no file system but the initramfs.

**The initramfs** is three entries: `/dev`, `/dev/console` (character
device 5,1) and `/init`. The kernel opens the console for init, which
writes `reticle init: hello` to it and then sleeps in `ppoll` forever.

## How far it gets

Measured on 2026-12-09 and 2026-12-10, on the compiled simulator,
release build (`cargo test --release`), one thread, on a shared 64-core
machine whose load average was between 17 and 60 during the runs. Every
line of console text below was decoded from the `uart_tx` pin.

### OpenSBI: boots, prints its banner, runs its payload in S mode

`opensbi_prints_its_banner`, with OpenSBI v1.9's `FW_PAYLOAD` and its own
test payload. OpenSBI relocates the device tree, finds the 16550, the
CLINT and the PLIC through it, prints its banner, delegates to S mode
and jumps to the payload, which prints through the SBI debug console:

```text
OpenSBI v1.9
   ...
Platform Name               : Reticle rv64_soc (simulation)
Platform Features           : medeleg
Platform HART Count         : 1
Platform HART Protection    : ---
Platform IPI Device         : aclint-mswi
Platform Timer Device       : aclint-mtimer @ 10000000Hz
Platform Console Device     : uart8250
...
Domain0 Next Address        : 0x0000000080200000
Domain0 Next Arg1           : 0x0000000082200000
Domain0 Next Mode           : S-mode
...
Boot HART Priv Version      : v1.12
Boot HART Base ISA          : rv64imac
Boot HART ISA Extensions    : zicntr
Boot HART PMP Count         : 0
Boot HART MIDELEG           : 0x0000000000000222
Boot HART MEDELEG           : 0x000000000000b109

Test payload running
```

**5 323 977 clocks and 4 557 348 instructions** from reset to the last
character of `Test payload running` (0.856 instructions a clock), in
387 s: **13 700 clocks a second**. (On the core before `665d40da`, the
commit this branch was rebased onto, the same run was 5 323 679 clocks,
the same instruction count, at 10 800 clocks a second under a heavier
load; a debug build ran the first two million clocks at 8 700 a
second. All of these are from before the engine fix described under
Linux below, after which the early Linux boot ran at 16 600 clocks a
second against 13 000 to 15 000; this run was not repeated after it.) The test then stops; after it, the payload asks the SBI to
shut down, which this platform cannot do (it has no reset device), and
OpenSBI says `sbi_ecall_shutdown failed to execute.`, which is right.

OpenSBI found no PMP (the core has none) and carried on without it,
probed every CSR it wanted with a trap handler, and emulates the
misaligned loads and stores the core traps on (`MEDELEG` leaves causes 4
and 6 in M).

### Linux: boots to `/init`

`linux_boots_to_init`, OpenSBI with the kernel as its payload. The
kernel's early console (SBI) prints from its first line, the kernel sets
up Sv39, its memory, the PLIC and the timer, the 8250 driver binds the
16550 through the device tree and takes the console over, the initcalls
finish, the kernel frees its init memory and starts the initramfs's
`/init`, which prints its line:

```text
Linux version 7.3.8 (...) (clang version 22.1.8, LLD 20.1.8) #1 PREEMPT ...
Machine model: Reticle rv64_soc (simulation)
SBI specification v3.0 detected
...
earlycon: sbi0 I/O:0x0 (options '')
printk: legacy bootconsole [sbi0] enabled
...
riscv: base ISA extensions acim
...
Kernel command line: earlycon=sbi console=ttyS0,115200
...
Memory: 59752K/65536K available (1649K kernel code, 624K rwdata, 536K rodata, 231K init, 234K bss, 4860K reserved, 0K cma-reserved)
...
clocksource: Switched to clocksource riscv_clocksource
riscv-plic: interrupt-controller@c000000: mapped 32 interrupts with 1 handlers for 2 contexts.
Serial: 8250/16550 driver, 1 ports, IRQ sharing disabled
10000000.serial: ttyS0 MMIO:0x0000000010000000 (irq = 1, base_baud = 115200) is a 16550A
printk: console [ttyS0] enabled
printk: legacy bootconsole [sbi0] disabled
clk: Disabling unused clocks
Freeing unused kernel image (initmem) memory: 228K
Kernel memory protection not selected by kernel config.
Run /init as init process
reticle init: hello
```

**23 028 833 clocks and 18 296 926 instructions** from reset to the last
character of `reticle init: hello` (0.795 instructions a clock), in
1 697 s of simulation (28 minutes): **13 600 clocks a second** over the
whole boot. Peak resident memory of the test process was **40 MB**
(`VmHWM`, read from `/proc/self/status` at each sample). Measured on 2026-12-10, release
build, at a load average of 25 to 45. No framing error on the line.
A second run, of the test as committed, gave exactly the same clock and
instruction counts in 2 018 s at a load average of 45 to 50.
The lines `console [ttyS0] enabled` and `bootconsole [sbi0] disabled`
come out twice, once through each console, which is what Linux does when
both are on one wire.

Along the way (the test prints a sample every two million clocks):
the console handover is at about 16 million clocks (the 16-million
sample is 12 947 692 instructions), `Freeing unused kernel image` and
`Run /init` come at about 23 million. The run before the fix below, on
the same images, reached the 16-million sample with the same 12 947 692
instructions: the fix changed how fast the clocks went, not what
happened in them.

**Run again with the decoder's node and reserved region in the tree**
(10 December 2026, release build, the compiled engine with asynchronous
resets after the settle, `rv64_soc_base` with the decoder absent as
before): `/init`'s line came out right after `Run /init as init
process`, no framing error, in **25 278 299 clocks and 19 359 176
instructions** (0.766 instructions a clock), **2 012 s** of simulation
(33.5 minutes), **12 600 clocks a second** over the whole boot, at a load
average of 25 to 48 falling to 12 at the end; `VmHWM` 70 MB. The kernel
took the reserved region as the tree says:

```text
OF: reserved mem: 0x0000000083f00000..0x0000000083ffffff (1024 KiB) nomap non-reusable h264-frames@83f00000
Memory: 58724K/65536K available (1649K kernel code, 624K rwdata, 536K rodata, 231K init, 234K bss, 5888K reserved, 0K cma-reserved)
```

1 028 KiB less available than before (59752K), the region and a page of
bookkeeping, and nothing bound `reticle,h264-accel` (read, not traced:
the configuration has no driver for it). The boot took 2.25 million
clocks and 1.06 million instructions more than the runs above; which
part of the boot grew was not established (at the 16-million-clock sample the core had
retired 12 649 247 instructions against 12 947 692, so it was already
behind there, retiring fewer instructions a clock; the cause was not
traced).

**What this section said before:** "Not yet run again with the
decoder's node and reserved region in the tree. Both runs above are from
before them" — true then; the run is above.

### The slowdown at the console handover, and its cause

**What was seen.** Up to 14 million clocks the simulation ran at 13 000
to 15 000 clocks a second; from 14 to 16 million it ran at 5 200, and
from 16 to 18 million at **2 000** (995 s for two million clocks), while
the kernel was still retiring 0.75 instructions a clock. That run was
stopped by hand at 18 million clocks.

**What this file said then, and why it was wrong.** It said the cause
pointed at the compiled engine, "its activity skipping winning less, or
some state that grows". It was the engine, but neither of those: nothing
grew (resident memory stayed between 37 and 41 MB from start to `/init`),
and the skipping was not the problem either. The number of groups of
operations run a clock did go up at the handover, from 120 to 190, but
that is a factor of 1.6 and the rate fell by a factor of five.

**How it was found** (checked). The engine was given per-group run counts
and timings for one run (a temporary change, not committed), printed
every million clocks. Before the handover the time was spread over the
core's own logic. From 15 to 16 million clocks, dozens of groups
that had barely run before were running 260 000 times a million clocks
at 4.4 µs each, every one of them 24 single-bit `Extract`s and 24
`Insert`s: `riscv_plic`'s read multiplexer, which builds each bit of the
read data as the OR of a 95-bit column picked bit by bit out of its
6 080-bit `part` bus (`64 * NPART`, with `NPART` = 95 contributors).

**The cause.** The compiled engine's extract copied its whole source
into scratch, and the word kernel under it then copied it twice more,
through two fresh allocations, and shifted all of it, to return one
bit: about 300 words moved per bit, 6 080 bits. That cost was there from
reset, but the groups reading `part` were skipped while it did not
change, and it does not change while every PLIC priority and pending
bit is zero, whatever the address. Once one is not — the kernel's PLIC
driver sets priorities and the 8250 driver enables the UART's
interrupt — `part` changes with the data address the core puts on the
bus, every clock. (That last step is read from the RTL and agrees with
the profile; which bit went non-zero first was not traced.)

**The fix** (`src/sim/compiled/words.rs` and `engine.rs`): an extract
reads only the source words its result comes from, straight from the
register file, and an insert writes a word at a time rather than a bit.
`wide_selects_cost_what_they_select` in `src/sim/compiled/tests.rs`
pins it by comparing two runs in one process, the same 64 one-bit
selects out of a 128-bit and a 6 144-bit bus: 8.8 times as long for the
wide one before, 1.4 times after. From 14 to 16 million clocks the boot
then ran at **13 100 clocks a second** (5 200 before), from 16 to 18
million at **11 000** (2 000 before), and the early boot went from about
13 700 to 16 600 clocks a second, since the core's own logic extracts
from values wider than a word too.

What is still slower after the handover: 10 500 to 11 000 clocks a
second against 16 600 before it, with 197 groups run a clock against
120. That is the PLIC and the 8250 doing real work every clock now, not
established further than that.

### Speed

At 13 600 clocks a second over the whole boot, a second of the SoC at a
nominal 10 MHz is twelve minutes of simulation, and the boot to `/init`
is 28 minutes. What would make it faster, in the order they would
probably matter (none of them tried or measured):

1. **A faster engine.** The compiled engine interprets a list of
   operations; generated native code, or the engine's settle run once
   a clock rather than twice (the harness reads the RAM requests and
   then writes the answers, which makes the engine settle the design
   twice), might each be worth a factor.
2. **Cheaper wide buses.** An insert still copies its whole base, which
   single assignment requires: the PLIC's `part` bus is built by about
   a hundred inserts into a 95-word value whenever it changes (read
   from the RTL and the profile's group shapes, not counted).
3. **Fewer clocks a character.** Each console character costs 160
   clocks at a divisor of 1 because the drivers wait for it to leave;
   OpenSBI and Linux together printed about 6 000 characters up to the
   handover, a million clocks.

## The H.264 decoder

**This is an interim arrangement, a test vehicle.** The decoders are not
meant to stay devices of the CPU: a 2D GPU, a later package, is to own
the display and the video decoders, with the CPU talking to the GPU and
the GPU driving the decoders and blitting their frames into an RGB565
framebuffer. Attaching `h264_accel` straight to the core's bus now
proves three things that arrangement needs too — the decoder working
out of the system's RAM, the RAM arbiter with a second master on it, and
memory shared between a device and the core — with a program on the
core standing in for the GPU. The arbiter, the address decode and the
device-tree work stay; the GPU will be a master on the same arbiter, at
the window and PLIC source reserved for it above.

### What is built

`rtl/rv64_soc.v` has three modules for the system and two helpers:

| module | |
|---|---|
| `rv64_soc` | the system: `rv64_soc_base` and `rv64_soc_h264` joined by the decoder's register port, master port and `irq` |
| `rv64_soc_base` | everything but the decoder: core, ROM, CLINT, PLIC, UART, decoders, the arbiter |
| `rv64_soc_h264` | `h264_accel` at this system's parameters, and nothing else |
| `rv64_soc_ram_arbiter` | N masters onto the RAM data port, round robin |
| `rv64_soc_or_columns` | the arbiter's AND-OR mux, a column at a time |

The split was made for simulation, and is kept because the firmware
tests run `rv64_soc_base` alone (below). **What this section said
before**, and why it no longer holds: "`h264_recon` is not eligible for
the compiled engine (it has asynchronous-reset logic and `x` constants
the engine refuses — checked, by asking the engine), so the test runs
`rv64_soc_base` on the compiled engine and `rv64_soc_h264` on the
event-driven one, and passes the join's wires between them every
clock." Asked again (10 December 2026, `check` on `h264_accel`), the
engine named three things: asynchronous resets whose condition comes
out of logic (the decoder's reset is `rst_n & dec_run`), memories
cleared in a reset arm (`h264_residual`), and, in `h264_deblock` and
`h264_intra`, unknown-bit literals and nets assigned on some paths only.
The literals were the Verilog elaborator's padding of indexed
part-selects and the nets were inlined functions' arguments; none was a
property of the decoder. The compiled engine now takes all of them
(`docs/simulation.md`, "Asynchronous resets"), so the tests run
`rv64_soc` whole on it, and `the_two_engines_agree_on_the_whole_system`
runs it on both engines side by side, comparing every net and memory
element every clock.

The decoder's parameters, chosen for pictures up to 320x256 (QVGA and
a little) and for the test streams:

| parameter | value | what it buys, what it costs |
|---|---|---|
| `MAX_W_MBS` | 20 | the widest picture, 320 samples: what the decoder's line buffers are sized for |
| `TW`, `TH` | 10, 8 | `frame_addr`'s tiles of 32x32 luma: 320x256 |
| `NSLOT` | 6 | four reference frames (`p_64x48_ref4` has four, the most in the corpus's Baseline streams), one to decode into, one on screen: `NSLOT` >= max_num_ref_frames + 2 |
| `REORDER` | 16 | "not known" |
| `AW` | 32 | RAM is at `0x8000_0000` |

Frame memory: a frame is 24 luma rows and 8 rows for each chroma plane
of 4 KiB (`LAYOUT`), 160 KiB a slot, **960 KiB for six** (`REGION` =
983 040), in the 1 MiB the device tree reserves at `0x83F0_0000`. Each
slot more is 160 KiB; 1280x720 at 16 slots would be 21.9 MiB, a third of
this RAM. (The layout's tiles waste some: a 320x240 frame's samples are
112.5 KiB of the 160.) The register values are checked: the program
prints them and the test compares them with the figures here.

### The arbiter

`rv64_soc_ram_arbiter` shares the RAM data port among N masters
(`NMASTER` in `rv64_soc_base`): master 0 is the core's data port,
master 1 the decoder, and master 2 is where the GPU will go. Each master
has the core's handshake (a request held, unchanged, to its `ready`,
never withdrawn; one doubleword a request). The policy:

- **A granted request keeps the port until its `ready`.** Nothing is
  taken back mid-request, and the RAM port's request never changes under
  a `ready` it has not given.
- **Otherwise round robin**, in the same clock: the first asking master
  after the one that had the last transfer, in the order 0, 1, ..., N-1,
  0 (the core first after reset). A master alone is granted at once, so
  with RAM that answers in the clock the arbiter costs nothing.
- **No master starves**: once a master asks, each other master can have
  at most one transfer before its turn, so it waits for at most N - 1
  transfers whatever the others do. A decoder burst of 16 doublewords is
  interleaved with the core's accesses rather than served ahead of them,
  and a core in a tight copy loop cannot shut a device out.
- **Why not the core first**: a core keeping the port busy — de-tiling
  a frame is exactly that — would hold every device off for as long as
  it ran, and a device's work would stall behind the program waiting for
  it. Round robin bounds both sides.
- **No buffer**: a write is in RAM when its `ready` is seen, so a write
  by any master is visible to every later read by any master, which is
  what `h264_accel`'s ordering argument asks of the system. The RAM
  behind the port must keep that promise too; the testbench's does.

A master's access outside RAM (the decoder's, here) is answered at once
and never reaches the RAM port, which carries only the offset into RAM.
The fetch port stays the core's alone.

**A priority master, for the GPU** (`PRIO`, `RUN`; not used by this
system yet, whose arbiter is built with `PRIO` = N, round robin as
above). Given a `PRIO`, the arbiter grants that master first while it
has had fewer than `RUN` transfers since another master's last, keeps
the clock after each of its transfers for it (a master in gpu2d's shape
lowers its request for a clock between transfers, and another would take
the port in that clock), and shares the rest round robin among the
others. Bounds, in transfers of the others waited through: 1 for the
priority master, (N - 2) + `RUN` (N - 1) for any other. The module's
comment has the reasoning.

**Checked**, two ways: `the_ram_arbiter_keeps_its_policy_for_any_number_of_masters`
drives the arbiter alone, round robin at three and four masters and with
a priority master at (N, PRIO, RUN) = (3, 2, 4) and (4, 1, 3), with
random requests and a randomly refusing RAM, and requires every clock
the grant a model of the policy written from its comment gives, the RAM
port carrying exactly that master's fields, and at every transfer each
master's bound — and requires the bounds reached (N - 1 round robin; 1
for the priority master, 9 and 11 for the others), so that the test is
known to load them. With the rotation removed (a fixed priority) it
fails at clock 2 ("grant 0b1 for requests 0b101, not the policy's");
with the clock after a priority transfer not kept, at clock 12 of the
(3, 2, 4) case. And the decoding test runs the real two masters with the
RAM refusing three clocks in ten, checking the round-robin bound on the
system's RAM port.

### The program on the core

`sw/h264_bare.c` (with `h264_bare.S` and `h264_bare.ld`), bare metal in M
mode, no library: built by the test with `riscv64-unknown-elf-gcc` (16.2.1
here) or, failing that, clang with `ld.lld`, as the core's own tests
find them; `-O2`, `-Wall -Wextra -Werror`. Loaded at `0x8000_0000`,
where the ROM's stub jumps; the test puts the stream at `0x8100_0000`
behind a doubleword `"H264STRM"` and its length. It:

1. finds the decoder **through the device tree** the stub hands over:
   the node compatible with `reticle,h264-accel`, its `reg`, its
   `interrupts` and the reserved node its `memory-region` names;
2. reads `ID`, `PARAMS`, `LAYOUT` and `REGION` and checks the region fits;
3. parses the stream's SPS for the size, the cropping and
   max_num_ref_frames (the device reports none of them), and refuses a
   stream the build cannot hold (wider than `MAX_W_MBS` or `TW`, taller
   than `TH`, or with more references than `NSLOT` - 2);
4. enables the decoder's PLIC source for context 0, sets `mtvec`,
   `mie.MEIE` and `mstatus.MIE`, programs the device and starts it;
5. sleeps in `wfi`. The trap handler claims the source, masks the
   device (`EN` = 0, so the level falls), sets a flag and completes; the
   main loop then services `PEND` and unmasks. For each picture it pops
   `DISP`, gives back the slot it held before (at once: see below),
   reads the cropped frame out of the new slot with the formula of
   `h264_accel`'s README ("Finding a sample"; a tile's row of 32 samples
   is 32 consecutive bytes), computes the **MD5 of the frame as I420**
   and prints it;
6. at DONE gives back the last slot and halts.

**When to give the old slot back** (found by `craft_reorder`). As first
written, the program gave back the previous slot after reading the new
frame, some 40 000 clocks after the pop. `craft_reorder` keeps three
reference frames and has pictures waiting to be shown out of order, so
the decoder needed that slot to go on; waiting for it, the decoder was
quiet, every byte of the stream had gone in, and `DONE` — which counts
`EOS_WAIT` + 4 096 quiet clocks after the last byte — rose with three
pictures still to come. The program's own check ("a picture offered
after DONE") stopped it after 10 frames, all ten equal to ffmpeg's.
Given back right after the pop, all 13 come out (below). The device's
README says DONE means "everything the decoder will output has been
popped"; that holds only while the program gives slots back within
that wait, which neither README said. `h264_accel`'s own test releases
in the same clock as the pop, so it could not see this. **Fixed in the
device since** (`h264_accel`'s README, "DONE"): the quiet count starts
again while the program holds two slots or more, so that the late
release would now see all 13 too, later. This paragraph first proposed
holding the count "while any slot is with the program"; that would
never let DONE rise under a program that keeps the frame on screen, as
this one does, so the device allows one.

The comparison is the MD5 itself, against ffmpeg's for the same frame
(`testdata/ip/h264/*.md5`, committed, the files the decoder's own tests
use): nothing is simplified for the core, and nothing of ffmpeg is run.

### What decodes, and what it costs

Measured on 10 December 2026, release build, two simulations at a
time, at a load average of 20 to 67 on the shared machine; every line
decoded from the `uart_tx` pin. Clocks are the system's, wall time the
simulation's:

| stream | frames | what it adds | RAM | START to DONE | a frame | of which the core reading it | clocks simulated | wall |
|---|---|---|---|---|---|---|---|---|
| `p_32x32_dump` (default test) | 3 | I, P, P | stalling | 180 744 | 60 248 | 45 210 | 260 933 | 85 s |
| `intra_32x32_qp26` | 3 | I only | plain | 169 783 | 56 594 | 41 587 | 249 145 | 67 s |
| `crop_30x18` | 4 | cropping; chroma 15 wide | plain | 164 858 | 41 214 | 26 693 | 245 467 | 64 s |
| `idr_32x32_gop3` | 7 | an IDR every third picture | stalling | 415 347 | 59 335 | 45 356 | 494 514 | 133 s |
| `p_48x32_parts` | 6 | P partitions | plain | 432 517 | 72 086 | 57 756 | 515 924 | 151 s |
| `p_64x48_ref4` | 10 | four reference frames (`NSLOT` 6 exactly) | stalling | 1 175 269 | 117 526 | 103 062 | 1 261 686 | 416 s |
| `p_80x48_pan` | 6 | the widest Baseline picture of the corpus | plain | 862 864 | 143 810 | 128 784 | 940 810 | 300 s |
| `craft_reorder` | 13 | P pictures shown out of decoding order | plain | 742 785 | 57 137 | 41 516 | 835 006 | 211 s |

**All eight streams, 52 frames: every frame's MD5 equal to ffmpeg's,
`status` 0** (checked). "Stalling" is the RAM data port refusing three
clocks in ten, where the arbiter's rules were checked every clock; the
most transfers either master waited through was one, the bound for two.
Which program each row is from: `p_32x32_dump` and `craft_reorder` are
the committed program; the other six are the program before the slot
was given back at the pop (below), the only change between the two
being where that one `RELEASE` store sits. They were not run again: the
rerun was stopped on the shared machine. Clock counts depend on that
order by a few hundred (`p_32x32_dump`: 181 042 before, 180 744 after);
the frames do not.

**Clocks a frame** are the program's own (`mcycle`), START to DONE over
the frames, so they include the decoder's end-of-stream wait (its
`EOS_WAIT` and `DONE`'s quiet count, about 12 000 clocks a stream). Of a
32x32 frame's ~60 000 clocks, about 41 000 are the core de-tiling the
1 536 bytes and hashing them (27 clocks a byte; it was 58 before MD5 was
unrolled and aligned runs copied a doubleword at a time) and about
15 000 are the frame's line on the console at 160 clocks a character.
The decoder itself needs a few thousand (`h264_dec`'s README: some 630
cycles a macroblock, four macroblocks here); the core, not the decoder,
is the bound in this arrangement, which is one more reason the GPU is
to do the blitting.

**Wall time.** The table's wall times are from the decoder on the
event-driven engine beside the compiled base: about 3 000 clocks a
second for the joined system, against 13 000 to 16 000 for the base
alone, and the same in a release and a dev (`opt-level` 1) build (85 to
87 s for the default test in both). `VmHWM` stayed under 180 MB a
process.

With the whole system on the compiled engine, the default test
(`p_32x32_dump`, same clocks, same frames, release build, one test at a
time) took **45.7 s, 5 700 clocks a second**, where the joined
arrangement took **59.9 s, 4 360 clocks a second** measured the same
morning on the same tree (load 25 for the joined run, 38 to 48 for the
compiled one; `VmHWM` 79 MB joined, 156 MB compiled). So the decoder on
the compiled engine is a factor of 1.3, not the factor of four or five
the base alone suggests: the base alone runs at 13 000 to 16 000. What
the decoder costs on the compiled engine (counted, one run): of the 3 150
groups of operations each clock looks at, 186 run and 2 963 are left
out, and asking whether a group may be left out — comparing every word
it reads with what it read last time — is now most of each clock. The whole
system is 51 491 operations of logic, 68 276 at the clock edge and
1 590 of resets, most of it the decoder's and most of that idle most of
the time. A cheaper way to know a group is
unchanged (a mark set by whoever writes its inputs, rather than a
comparison) is the next thing to try; not tried.

### What a Linux driver would need

None for this device as it stands: the CPU is not to drive the decoders,
and the driver will be the GPU's. What carries over to it is in the
tree already: a node with `reg`, `interrupts` on the PLIC and a
`memory-region` for frame memory the kernel must neither use nor map
cacheable.

## Testing

```sh
cargo test --features ip,verilog,sim --test rv64_soc
```

| Test | Needs | What it shows |
|---|---|---|
| `the_project_resolves_and_elaborates` | — | the manifest builds from the five library packages it names, the decoder's own dependencies, and `rtl/rv64_soc.v` |
| `the_ram_arbiter_keeps_its_policy_for_any_number_of_masters` | — | [above](#the-arbiter) |
| `the_two_engines_agree_on_the_whole_system` | — | `rv64_soc`, decoder inside, on the event-driven and the compiled engine side by side for 121 clocks, every one of its 7 166 nets and every element of its 103 memories compared before every edge (14 million values, a second): the core reads the decoder's `ID` and `PARAMS` at `0x1001_0000`; the decoder, started on 8 bytes in RAM, fetches them through the arbiter (`BS_ADDR` advances by 8); `FETCHED` reaches `mip.MEIP` and a claim through context 0 returns 11; then `CTRL.RESET` resets the decoder through its reset out of logic and PEND reads 0. With the compiled engine's reset polarity planted wrong, it fails at clock 89, in that reset |
| `the_core_decodes_h264_through_the_device` | a RISC-V GCC, or clang with `ld.lld` | `p_32x32_dump` (I, P, P) decoded under `sw/h264_bare.c`, every frame's MD5 equal to ffmpeg's, status 0, with the RAM refusing three clocks in ten and the arbiter's rules checked every clock; the device's address, interrupt, frame region and registers as the program found and printed them |
| `the_core_decodes_more_baseline_h264` (`#[ignore]`: twelve minutes, two at a time) | the same | seven more streams, [above](#what-decodes-and-what-it-costs); `RETICLE_RV64_SOC_H264=name,name` plays only those, and `RETICLE_RV64_SOC_CYCLES` caps each (default 20 million) |
| `bootrom_hex_is_the_stub_and_the_device_tree` | clang, `ld.lld`, `llvm-objcopy`, `dtc` | `sw/bootrom.hex` is what the sources build to, with no warning from `dtc` |
| `the_boot_rom_hands_over_and_every_interrupt_line_is_wired` | — | a program assembled in the test, run from RAM after the ROM's stub: `a0` = 0 and `a1` = `0x1018`; the tree's magic read through the ROM's data port; `mip` exactly MSIP after `msip` = 1, exactly MTIP after `mtimecmp` = 0; `mtime` counting; MEIP and SEIP together after the UART's transmit interrupt is enabled through the PLIC for both contexts; a claim through context 0 returning 10; and an `R` decoded off `uart_tx` |
| `opensbi_prints_its_banner` (`#[ignore]`: minutes) | `tools/rv64_soc_build.sh opensbi` | above |
| `linux_boots_to_init` (`#[ignore]`: half an hour) | `tools/rv64_soc_build.sh` | above: `/init`'s line right after the kernel's `Run /init as init process`, no framing error; set `RETICLE_RV64_SOC_CYCLES` for the cap (default 40 million), `RETICLE_RV64_SOC_EVERY` for the sampling interval and `RETICLE_RV64_SOC_ECHO=1` to watch the console as it comes |

Every byte of console output in these tests is decoded **from the
`uart_tx` pin**, a clock at a time at sixteen clocks a bit, with the
start and stop bits required; no test reads the UART's registers to find
out what was sent. A test whose tool or build is absent prints why and
passes, so **a green run in CI has skipped the firmware**.

What the wiring test would catch: an interrupt line on the wrong `mip`
bit, the UART on the wrong PLIC source, a context swapped, a decoder
answering the wrong window, the stub handing over the wrong registers.
What it would not: anything about the devices' behaviour beyond one
access each — that is their own tests' job. The wiring test runs
`rv64_soc_base` with the decoder absent (its window answering at once
with zero), as do the OpenSBI and Linux tests: none of that software
touches the device, and the decoder, even idle and compiled, costs most
of each clock's simulation time (below).

What the decoding tests would catch: the program, the device tree and
the RTL disagreeing about where the decoder, its interrupt or its frames
are; an interrupt not reaching the core (the program only wakes on it);
the de-tiling, the SPS parse or the cropping wrong in the C; a decoder
write not visible to a later read by the core; the arbiter moving or
dropping a granted request or starving a master. What they would not: a
fault that only larger, longer or B-slice streams show (the decoder's
own tests cover the corpus), a RAM that is not plain memory, or anything
on a part.
