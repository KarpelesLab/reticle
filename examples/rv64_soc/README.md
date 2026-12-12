# A Linux-shaped RISC-V system from the IP library

An RV64 system on chip built to run the software a Linux machine boots
with: [`rv64imac`](../../ip/cpu/rv64imac) (RV64IMAC, M/S/U, Sv39),
[`riscv_clint`](../../ip/bus/riscv_clint),
[`riscv_plic`](../../ip/bus/riscv_plic) and
[`uart16550`](../../ip/bus/uart16550) from Reticle's IP library, the 2D
GPU [`gpu2d`](../../ip/video/gpu2d), which owns the display and the video
decoders (JPEG and MPEG-2 by default, H.264 Baseline as an option), a
boot ROM holding a reset stub and the device tree, and main memory behind
two ports. The CPU never talks to a decoder: it writes commands into the
GPU's ring, and the GPU feeds the decoders, waits for their pictures and
blits them into the framebuffer. `rtl/rv64_soc.v` is the only HDL written
for it. The H.264 decoder [`h264_accel`](../../ip/video/h264_accel) as a
device of the core, the arrangement that came first, is a build option,
off by default ([The H.264 decoder](#the-h264-decoder) says why it is
kept).

[`tests/rv64_soc.rs`](../../tests/rv64_soc.rs) simulates it on Reticle's
compiled simulator, GPU, decoders and all.
**What runs, what was measured and what is left is in
[How far it gets](#how-far-it-gets)**; the GPU, the arbiter policy it
needed and the program on the core that drives it are in
[The GPU](#the-gpu).

## What is here

```text
examples/rv64_soc/
  reticle.proj         the project: six library packages by name
  rtl/rv64_soc.v       the SoC: core, boot ROM, decoders, CLINT, PLIC, UART,
                       the GPU, the optional H.264 decoder and the arbiter
                       in front of RAM; the simulations' builds of it
  sw/rv64_soc.dts      the device tree
  sw/bootrom.S         the reset stub; the compiled tree follows it
  sw/bootrom.hex       the two built, for $readmemh (generated, checked)
  sw/init.c            the whole user space: a static /init
  sw/linux.config      the kernel configuration, over allnoconfig
  sw/gpu_demo.c        a bare-metal program: drawing, a JPEG and MPEG-2
                       video through the GPU's command ring
  sw/album.c           a bare-metal program: a photo album, JPEGs decoded
                       at a reduced scale, panned, zoomed and crossfaded
                       on the GPU's display layers
  sw/gpu.h             what those two share: the console, the device
                       tree walk, the GPU's registers, ring and interrupt
  sw/h264_bare.c       a bare-metal program: H.264 through h264_accel,
                       an MD5 a frame on the console
  sw/bare.S            the bare-metal programs' entry
  sw/bare.ld           and their link script
  sw/usbdev.h          the registers of ip/usb/usb_device_regs, a packet in
                       and a packet out
  sw/usbdev_stack.h    on that: endpoint 0 and the standard requests, from
                       descriptors the program hands over
  sw/usb_cdc_acm.h     on that: a serial port's class requests and bytes
  sw/usb_serial.c      a bare-metal program: a USB serial port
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
| `0x1001_0000` | H.264 decoder, 4 KiB window | `h264_accel`'s registers when `EN_H264_ACCEL` builds it; otherwise it reads zero ([The H.264 decoder](#the-h264-decoder)) |
| `0x1002_0000` | GPU, 4 KiB window | `gpu2d`'s registers ([The GPU](#the-gpu)) |
| `0x1003_0000` | TRNG, 4 KiB window | `trng`'s registers when `EN_TRNG` builds it (the default); otherwise it reads zero ([The random number generator](#the-random-number-generator)) |
| `0x8000_0000` | RAM: the RTL decodes 64 MiB (`RAM_ABITS` = 26), and the simulations answer all of it; the device tree says the target board's 32 MiB | the `ram_i_*` and `ram_d_*` ports |
| `0x8125_8000` | of which 1 MiB, `disabled` | `h264_accel`'s frames, reserved only by a build with it |
| `0x8135_8000` | of which 2.53 MiB reserved | the GPU's MPEG-2 slots (`reserved-memory`, `no-map`) |
| `0x815E_0000` | of which 2.8 MiB reserved | the GPU's JPEG slots (`no-map`) |
| `0x818B_0000` | of which 7.3 MiB reserved | the GPU's framebuffers, photo surfaces and command ring (`no-map`) |

[The board's memory](#the-boards-memory) has the arithmetic, and what
Linux is left: 19.34 MiB.

The addresses are QEMU `virt`'s, chosen because they cost nothing and a
reader who knows that machine then knows this one. Only the addresses
are shared: nothing else of `virt` (no virtio, no test device, no RTC, no
flash) is here, and the root node does not claim to be `virt`.

Interrupts: `msip[0]` and `mtip[0]` are the core's `irq_software` and
`irq_timer`; PLIC context 0 (hart 0 in M) is `irq_external` and context
1 (hart 0 in S) is `irq_s_external`; the UART's `irq` is PLIC source 10,
which is UART0's line on `virt` too, `h264_accel`'s is source 11 (held
low when it is not built), the GPU's is source 12, and the TRNG's is
source 13 (held low when it is not built), both levels. The
core's `mtime` input is the CLINT's counter, which counts every clock
(`TICK_DIV` = 1).

**Main memory is not in the RTL.** The SoC has two memory ports, one for
fetches and one for data, each with the core's request/ready handshake;
`tests/rv64_soc.rs` answers both from a 64 MiB vector in the clock they
ask. Two ports because both of the core's buses are busy in the same
clock. The fetch port is the core's alone; the data port is shared by
the core's data port and the devices' master ports through an arbiter,
the GPU first ([The arbiter](#the-arbiter)). A board whose memory has one port needs a
second arbiter, between fetches and data, which is not written; a board
also needs a memory controller, which the library has for SDRAM and
HyperRAM but not wired here (for SDRAM, with a bridge from this port's
shape to the controller's: `sdram_burst`'s `sdram_dw_bridge`, which
reads ahead and so must see every write to the part: below both
arbiters, where every master's accesses pass). So this is a system to
simulate, and **not yet something to put on a part**.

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
| `cpu@0` | `"riscv"` | the generic RISC-V hart binding; no vendor core string, since none is true. `riscv,isa` is `rv64imac_zicsr_zifencei_zicntr_zkr`, and `riscv,isa-base` / `riscv,isa-extensions` say the same for the newer parsers. `zkr` is the TRNG behind the core's `seed` CSR ([The random number generator](#the-random-number-generator)); a build with `EN_TRNG = 0` has no Zkr and would have to drop it, since OpenSBI v1.9 writes `mseccfg` on a hart that says `zkr` `mmu-type = "riscv,sv39"` |
| `cpu@0/interrupt-controller` | `"riscv,cpu-intc"` | the hart-local interrupt controller every RISC-V binding hangs off: cause 3 MSI, 7 MTI, 9 SEI, 11 MEI |
| `clint@2000000` | `"sifive,clint0", "riscv,clint0"` | the single-window SiFive layout `riscv_clint` implements. OpenSBI v1.9's `fdt_timer_mtimer` (the timer) and `fdt_ipi_mswi` (the software interrupt) match both strings (read in the source). Linux's `timer-clint` matches both strings but is built only for an M-mode kernel; this kernel runs in S and its timer is the SBI |
| `interrupt-controller@c000000` | `"sifive,plic-1.0.0", "riscv,plic0"` | the register map `riscv_plic` implements, under the specific name first and the generic one second, as the binding asks. Both strings are in the match tables of OpenSBI v1.9's `fdt_irqchip_plic` and Linux 7.3.8's `irq-sifive-plic` (read in the source). Contexts: `<&cpu0_intc 11>` (M), `<&cpu0_intc 9>` (S) |
| `serial@10000000` | `"ns16550a"` | the part `uart16550` imitates: FIFOs that work, which `ns16550` (no `a`) would tell a driver not to trust. In the match tables of OpenSBI v1.9's `uart8250` and Linux 7.3.8's `8250_of`, where it selects `PORT_16550A` (read in the source) |
| `gpu@10020000` | `"reticle,gpu2d"` | `gpu2d` and nothing else claims to be it (`gpu` is in the Devicetree Specification's list of generic node names: quoted, not checked). `reg` is the 4 KiB window, `interrupts` = `<12>` on the PLIC, `memory-region` the three reserved nodes below with `memory-region-names` `"display"`, `"jpeg"` and `"mpeg2"`. Nothing in OpenSBI or mainline Linux matches it; this repository's DRM driver, [`sw/linux/gpu2d`](sw/linux/gpu2d/README.md) ([The Linux driver for the GPU](#the-linux-driver-for-the-gpu)), does, and finds its regions by name (`"display"`, `"jpeg"`, `"mpeg2"`, `"h264"`). `sw/gpu_demo.c` and `sw/album.c` find the device and its regions, by name, through this node, and the GPU tests check what they found |
| `rng@10030000` | `"reticle,trng"` | `trng` and nothing else claims to be it (`rng` is the Devicetree Specification's generic name for a random number generator: quoted, not checked). `reg` is the 4 KiB window, `interrupts` = `<13>` on the PLIC. Nothing in OpenSBI or mainline Linux matches it; [`sw/linux/trng`](sw/linux/trng/README.md) does |
| `reserved-memory/gpu-display@818b0000` | none | 7.3 MiB, `no-map`: two 720 x 1280 RGB565 framebuffers (1 843 200 bytes each), two photo surfaces of 768 x 1280 (1 966 080 bytes each) and the 4 KiB command ring, which the kernel must neither use nor map cacheable (the GPU reads them behind any cache). No `compatible`: it is not a `shared-dma-pool` until a driver wants `dma_alloc_coherent` from it |
| `reserved-memory/gpu-jpeg@815e0000` | none | 2.8 MiB, `no-map`: JPEG's 2 slots at its layout in the board build, 24 x 40 tiles, 1 440 KiB a slot |
| `reserved-memory/gpu-mpeg2@81358000` | none | 2.53 MiB, `no-map`: MPEG-2's 4 slots at its own layout, 23 x 18 tiles, 648 KiB a slot. No region for H.264: the board's build has none in the GPU ([The board's memory](#the-boards-memory)) |
| `video-codec@10010000` | `"reticle,h264-accel"` | `h264_accel` and nothing else claims to be it. `reg` is the 4 KiB window, `interrupts` = `<11>` on the PLIC, `memory-region` the reserved node below. **`status = "disabled"`**: the default build has no such device. A build with `EN_H264_ACCEL` would say `"okay"`; `sw/h264_bare.c`, written for that build, finds the node whatever its status, and the decoding test checks what it found. Nothing in OpenSBI or Linux matches it, and nothing will: the decoders belong to the GPU |
| `reserved-memory/h264-frames@81258000` | none | 1 MiB just below the GPU's regions, `no-map`, **`status = "disabled"`**: `h264_accel`'s frame memory (960 KiB, its `REGION`). Linux 7.3.8 skips a reserved-memory child that is not available (`of_fdt_device_is_available` in `drivers/of/of_reserved_mem.c`: read in the source), so the default build does not lose the megabyte. (It was at `0x83F0_0000`, the top of the 64 MiB, until the tree took the board's 32 MiB, then at `0x80F4_0000` until MPEG-2's region shrank) |

The memory node is the target board's 32 MiB, `0x8000_0000` to
`0x8200_0000`; the simulations answer 64 MiB, and nothing uses the
upper half but OpenSBI, which copies the tree to `0x8220_0000` (below).

Two numbers in it describe the simulation, not a board, and the file
says so: `timebase-frequency` is 10 MHz (with `mtime` counting every
clock, a jiffy at `HZ=100` is 100 000 clocks), and the UART's
`clock-frequency` is 1.8432 MHz, so that OpenSBI and Linux both compute
a divisor of 1 for 115200 baud and a bit is 16 clocks. The 16550's real
clock is the SoC clock; a board's tree would say that and get a larger
divisor. In simulation the serial line's rate costs clocks, and the
drivers wait for each character to leave.

`chosen/bootargs` is `earlycon=sbi console=ttyS0,115200
random.trust_cpu=off`, and `stdout-path` names the UART, which is how
OpenSBI picks its console. `random.trust_cpu=off` keeps Linux from
crediting the core's Zkr `seed` CSR as entropy at boot, which on
`rv64_soc_sim` is the TRNG's stand-in ([The random number
generator](#the-random-number-generator), *Linux and Zkr*). A kernel
configuration may append to the tree's line (`CONFIG_CMDLINE_EXTEND`):
the TRNG kernel adds `reticle_trng.allow_standin=1`, the GPU kernel
`gpu2d_drv.hang_ms=100`.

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

**Run to the end with the board's memory map** (10 December 2026,
release build, `rv64_soc_base`, the tree as committed in `ba375235`:
memory 32 MiB, the GPU's node and its three regions, `h264_accel`'s node
and megabyte disabled; at a load average of about 22): `/init`'s line
came out right after `Run /init as init process`, no framing error, in
**26 136 478 clocks and 20 177 237 instructions** (0.772 instructions a
clock), **2 226 s** (37 minutes), 11 700 clocks a second, `VmHWM` 73 MB.
The kernel took the regions as the tree says, and OpenSBI's own two:

```text
OF: reserved mem: 0x0000000080000000..0x000000008003ffff (256 KiB) nomap non-reusable mmode_resv1@80000000
OF: reserved mem: 0x0000000080040000..0x000000008005ffff (128 KiB) nomap non-reusable mmode_resv0@80040000
OF: reserved mem: 0x0000000081040000..0x00000000815dffff (5760 KiB) nomap non-reusable gpu-mpeg2@81040000
OF: reserved mem: 0x00000000815e0000..0x00000000818affff (2880 KiB) nomap non-reusable gpu-jpeg@815e0000
OF: reserved mem: 0x00000000818b0000..0x0000000081ffffff (7488 KiB) nomap non-reusable gpu-display@818b0000
Memory: 11440K/32768K available (1649K kernel code, 624K rwdata, 536K rodata, 231K init, 234K bss, 20404K reserved, 0K cma-reserved)
```

So of the 16.25 MiB the GPU leaves, OpenSBI holds 384 KiB and the
kernel's image and early allocations most of the rest of the 4.2 MiB
that `reserved` counts beyond the GPU's 15.75 MiB; **11 440 KiB is free
for the kernel to allocate at `/init`**, against 58 724 KiB with 64 MiB
and only `h264_accel`'s region. The disabled `h264-frames` was skipped,
as before. The tree was read at `0x8220_0000`, above the 32 MiB it
describes, where OpenSBI put it then (it is at `0x80F0_0000` now: [The
board's memory](#the-boards-memory)). The boot took 0.86 million clocks
more than the run with 64 MiB and the decoder's region (25 278 299);
where, not traced. *Since then MPEG-2's region has shrunk from 5 760 to
2 592 KiB ([The board's memory](#the-boards-memory)); that tree was not
booted, so the 11 440 KiB is the old tree's, and the 3 168 KiB more
that the kernel should have free is arithmetic.*

**Not yet run to the end with the GPU's node and regions in the tree**
(the section's previous state, before the run just above). A run was
started on 10 December 2026 (release build, `rv64_soc_base`,
the tree with `gpu@10020000`, its two reserved regions and `h264_accel`'s
node and region disabled) and stopped from outside after 22 000 000
clocks and 17 081 192 instructions (1 891 s, 11 600 clocks a second,
`VmHWM` 72 MB), short of the 25.3 million the run above took to reach
`/init`. Its samples follow the run above's closely (2 000 000 clocks:
1 647 154 instructions; 16 000 000: 12 777 962, against 12 649 247 for
the run above; the core in the kernel from the 8-million sample on; the
stretch with more groups run a clock, which above came with the console
handover at about 16 million, appeared here between 18 and 20 million:
why later was not traced). The test
prints the console only at its end, so nothing of what the kernel said
about the new regions was seen. **What this shows is that the boot got
as far as the kernel's late initcalls with the new tree, not that it
reaches `/init`**; the run is to be repeated.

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

## The GPU

[`gpu2d`](../../ip/video/gpu2d/README.md) owns the display and the video
decoders. The core writes commands into a ring in RAM and moves the
GPU's `CMD_TAIL`; the GPU fetches them through its master port and
fills, copies and scales RGB565 rectangles, feeds a decoder a stream
from RAM (DEC_START), waits for its picture (DEC_WAIT), converts and
scales it into a rectangle (YUV_BLIT), gives the slot back
(DEC_RELEASE), and flips the display at vertical blanking (FLIP). The
CPU never touches a decoder; it sets the decoders' frame bases once.
gpu2d is instantiated as it stands on `master`, unchanged.

### What is built

`rtl/rv64_soc.v`:

| module | |
|---|---|
| `rv64_soc` | the system: `rv64_soc_base`, the GPU, and `rv64_soc_h264` or its absence, joined by their register ports, master ports and interrupt lines; the pixel stream out. Its parameters' defaults are the target board's build |
| `rv64_soc_sim` | `rv64_soc` as the simulations build it (below): one clock, a small raster, a small frame layout |
| `rv64_soc_sim_h264` | the same with `h264_accel` built too |
| `rv64_soc_base` | everything but the devices with master ports: core, ROM, CLINT, PLIC, UART, decoders, the arbiter |
| `rv64_soc_h264` | `h264_accel` at this system's parameters, and nothing else |
| `rv64_soc_ram_arbiter` | N masters onto the RAM data port: one first, within a bound, the rest round robin ([The arbiter](#the-arbiter)) |
| `rv64_soc_or_columns` | the arbiter's AND-OR mux, a column at a time |

The GPU's build, `rv64_soc`'s parameters, gpu2d's passed through:

| parameter | the board (`rv64_soc`'s default) | the simulations (`rv64_soc_sim`) | |
|---|---|---|---|
| `GPU_JPEG`, `GPU_MPEG2`, `GPU_H264` | 1, 1, 0 | 1, 1, 0 | JPEG and MPEG-2: the build meant to fit the XC7A100T beside the core. gpu2d's README estimates it at ~32 800 LUT6 of 63 400 with the core (figures mapped apart, never placed together: *quoted*); all three decoders, ~65 000, do not fit; H.264 alone, ~52 100, would. `GPU_H264` = 1 is the option: checked to build and to report itself (`the_gpu_h264_option_builds`), not run decoding in this system |
| `H_ACTIVE`, `H_FP`, `H_SYNC`, `H_BP` | 720, 24, 16, 40 | 64, 8, 8, 34 | |
| `V_ACTIVE`, `V_FP`, `V_SYNC`, `V_BP` | 1280, 8, 4, 8 | 48, 2, 2, 4 | the board's 720 x 1280 portrait panel with gpu2d's **assumed** blanking (800 x 1300, 62.4 MHz for 60 frames a second; the panel's real timing is its DSI client's to state); the simulations' 64 x 48 in 114 x 56, 6 384 clocks a frame |
| `pix_clk`, `pix_ce` | the panel's clock, from the DSI client | the system clock, `pix_ce` high: a pixel a clock | the compiled simulator runs one clock, so the simulations do not exercise gpu2d's clock crossings; gpu2d's own tests run two clocks |
| `LINES` | 4 | 4 | display lines buffered ahead |
| `JPEG_TW`, `JPEG_TH` | 24, 40 | 2, 2 | JPEG's frame layout (gpu2d's, each decoder its own since its 0.3.2): 768 x 1280, 1 440 KiB a slot; in the simulations 64 x 64, 16 KiB |
| `MPEG2_TW`, `MPEG2_TH`; `H264_TW`, `H264_TH` | 23, 18; 23, 18 | 5, 2; 5, 2 | MPEG-2's and the H.264 option's: Main Level's 720 x 576, 648 KiB a slot; in the simulations 160 x 64 (two tile quads across, 24 KiB), a layout other than JPEG's so that the programs' sizing of each region by its own decoder's rows, and the GPU's reading each decoder's pictures at its own layout, are what the GPU tests exercise. (One layout for all of them, `DEC_TW` x `DEC_TH` = 24 x 40 and 2 x 2, before: [The board's memory](#the-boards-memory)) |
| `GPU_JPEG_NSLOT`, `GPU_MPEG2_NSLOT` | 2, 4 | 2, 4 | each decoder's slots (gpu2d's `JPEG_NSLOT`, `MPEG2_NSLOT`, whose defaults are 3 and 5): the fewest each decoder allows |
| `GPU_RUN` | 16 | 16 | the arbiter's run ([The arbiter](#the-arbiter)) |
| `EN_H264_ACCEL` | 0 | 0 (`rv64_soc_sim_h264`: 1) | [The H.264 decoder](#the-h264-decoder) |

The simulations' line is 16 doublewords in 114 clocks: at the four
clocks a doubleword the board's SDRAM takes, 56 % of the memory's time,
the board panel's own share (gpu2d's README: 724 of 1 282 clocks), so
that the margin measurement below loads the arbiter as the board would.

### The board's memory

The target board has 32 MiB of SDRAM (a W9825G6KH), and the device tree
describes exactly that: memory from `0x8000_0000` to `0x8200_0000`, the
GPU's three regions at the top of it, `no-map`, which its node names
with `memory-region` (`memory-region-names` `"display"`, `"jpeg"`,
`"mpeg2"`), and Linux the rest:

| region | at | size | holds |
|---|---|---|---|
| Linux | `0x8000_0000` | **19.34 MiB** (19 808 KiB) | OpenSBI (its first 512 KiB), the kernel, OpenSBI's copy of the tree at `0x80F0_0000`, everything else |
| (`h264-frames`, `disabled`) | `0x8125_8000` | 1 MiB | `h264_accel`'s frames in a build with it; the default build gives it to Linux |
| `gpu-mpeg2` | `0x8135_8000` | 2.53 MiB (2 592 KiB) | MPEG-2's 4 slots of 648 KiB (23 x 18 tiles) |
| `gpu-jpeg` | `0x815E_0000` | 2.8125 MiB | JPEG's 2 slots of 1 440 KiB (24 x 40 tiles) |
| `gpu-display` | `0x818B_0000` | 7.3125 MiB | two framebuffers of 720 x 1280 RGB565 (1 843 200 bytes each), two photo surfaces of 768 x 1280 (1 966 080 bytes each), the 4 KiB ring: 7 622 656 bytes, rounded up to 64 KiB |

12.66 MiB for the GPU, 19.34 MiB for Linux (*arithmetic from
`frame_addr`'s formula and the sizes above*;
`the_board_memory_map_holds_the_board_build` checks the tree against
the board build's parameters in `rtl/rv64_soc.v` and against these
figures). Booted with the tree before MPEG-2's region shrank (16.25 MiB
for Linux), this configuration's kernel had **11 440 KiB free** at
`/init` (*measured*: [Linux](#linux-boots-to-init)), the rest of the
16.25 MiB being OpenSBI's 384 KiB and the kernel's own; with this tree
it should have 3 168 KiB more, about 14 600 KiB (*arithmetic: not
booted*). How each was sized:

- **A frame layout for each decoder** (gpu2d's `JPEG_TW` ... `H264_TH`,
  since its 0.3.2; one layout, `DEC_TW` x `DEC_TH`, for all of them
  before). **JPEG: 24 x 40 tiles, 768 x 1280**, 1 440 KiB a slot. It
  holds a photograph at about the panel's size once JPEG's reduced
  decode has chosen the scale (below), upright or not. 24 tiles across
  cost what 23 do (both are six tile quads), and buy room for a 3000 x
  4000 photograph at 1/4, 750 x 1000, which 23 (736) would refuse. A
  4000 x 3000 one is 1000 x 750 at 1/4, wider than 768, so it is decoded
  at 1/8, 500 x 375, and shown zoomed in; a layout of 32 x 40 (1 920 KiB
  a slot) would take it at 1/4, for 0.9 MiB more over the two slots and
  1 MiB more of surfaces. **MPEG-2: 23 x 18 tiles, 736 x 576**, Main
  Level's 720 x 576 (the size its README is written for), 648 KiB a
  slot: 2.53 MiB for four where the photographs' layout took 5.625, which
  is the 3.09 MiB Linux gained.
- **The fewest slots each decoder allows**: JPEG 2 (it has no
  references, and the GPU gives a picture back once it is blitted),
  MPEG-2 4 (two references, one to decode into, the one being blitted;
  its README's default of 5 lets it decode a B picture while one is
  offered and one held, a slot of 1.4 MiB more for throughput this
  build does not ask for).
- **The regions are exactly the slots**, each page aligned (MPEG-2's at
  `0x8135_8000` is 32 KiB aligned, not 64): nothing is rounded up but the
  display region, so every byte the slots do not need is Linux's.
- **H.264 only when built**: the board's default build has no H.264 in
  the GPU (gpu2d's README: all three decoders do not fit the
  XC7A100T), so the tree has no region for it. Its layout is set to
  MPEG-2's video size, 23 x 18 (`H264_MAX_W_MBS` stays gpu2d's 80, wider
  than the layout needs); a build with it needs its 6 slots of 648 KiB,
  3.8 MiB, and would leave Linux 15.5 MiB beside the rest, or 18.1 MiB
  built instead of MPEG-2 (*arithmetic*). (At one layout for all, 24 x
  40, it was 8.4 MiB, leaving 7.8 or 13.4.)
- **The display region** holds the two framebuffers the scanout flips
  between (what `sw/gpu_demo.c` draws in) and, beside them, the two
  photo surfaces the layers show (what `sw/album.c` decodes into), each
  as large as a slot holds, since a photograph's decoded size is
  bounded by the slot. In layer mode the framebuffers are not scanned,
  so a program that never uses both at once could share their memory;
  the region does not assume it.

**OpenSBI's copy of the tree** is at `0x80F0_0000`, inside the 32 MiB,
below the GPU's regions and above the kernel: `tools/rv64_soc_build.sh`
builds every OpenSBI with `FW_PAYLOAD_FDT_ADDR` (and `FW_JUMP_FDT_ADDR`)
there ([The Linux driver for the GPU](#the-linux-driver-for-the-gpu) has
the run that checked it). *What this said before:* it was at
`0x8220_0000`, the generic platform's `FW_PAYLOAD_FDT_OFFSET` of 34 MiB
(read in `platform/generic/objects.mk`), above the board's memory, which
the simulations answered (they answer 64 MiB) and Linux read through its
fixmap (`arch/riscv/mm/init.c`, read in the source), and a board's
OpenSBI would have had to be built otherwise. The shrunk MPEG-2 region
moved `h264-frames` (disabled) from `0x80F4_0000`, just above the tree,
to `0x8125_8000`; the tree's copy stays clear of every reserved region
either way.

**The display region and the Linux driver.** The driver
([`sw/linux/gpu2d`](sw/linux/gpu2d/README.md)) makes the display region
its DMA pool. Its arithmetic for the board, which was never run: at
720 x 1280 the pool rounds each 1.8 MB framebuffer up to 2 MiB, and the
console, two program buffers and the ring come to just over 6 MiB, which
fits the region's 7.3 MiB, but not if `sw/album.c`'s photo surfaces
(3.75 MiB) were in it at the same time. They are not: the album is a
bare-metal program, run instead of Linux, so the region was not grown,
and the memory freed here went to Linux. *Quoted from the driver's
author, not checked here.* **That arithmetic was wrong**, and the album
now runs under Linux too: the pool aligns each allocation to its own
size, so it is aligned 2 MiB blocks that count, not bytes, and the ring
(then the pool's first allocation) spoiled the first of them — two
2 MiB buffers fitted, not three. With the ring moved out of the pool the
region holds the console and the album's two pictures, and a JPEG of up
to 1 MiB while it decodes; photographs of a few megabytes need 10 to
12 MiB of region ([the driver's README](sw/linux/gpu2d/README.md#device-tree)
has the arithmetic; *read in the kernel's source, not run at the board's
size*). **The driver sizes every decoder's slots from
`DEC_LAYOUT`**, which gpu2d 0.3.2 keeps as the largest layout (24 x 40,
1 440 KiB) for programs written before; on the board MPEG-2's four slots
at that size do not fit its 2.53 MiB region, so the driver would leave
MPEG-2 unset with a warning until it reads `DEC_LAYOUT_MPEG2` (`0x90`)
instead, as `sw/gpu.h` does. *Read in its source; the simulations' regions
are large enough either way, so no test shows it.* (It reads each
decoder's own word from interface version 5 since: `gpu2d_place_slots`.)

The simulations use the start of each region: two 8 KiB framebuffers,
then (the album's) two 8 KiB photo surfaces and the ring; 32 KiB of JPEG
slots; 96 KiB of MPEG-2 slots (5 x 2 tiles, 24 KiB each). The programs
place all of it from what the GPU's registers say (`SIZE`,
`DEC_PARAMS`, each decoder's own layout word, `DEC_LAYOUT_JPEG` to
`DEC_LAYOUT_H264`; `DEC_LAYOUT` for every decoder on a GPU older than
interface version 5) and refuse to start if it does not fit. The streams themselves are in ordinary RAM
at `0x8080_0000` (the GPU reads any of it); they are the programs', not
the tree's.

**What this section said before**, with the tree's memory at 64 MiB: two
regions, 4 MiB of display at `0x83B0_0000` and 20 MiB of frames at
`0x8270_0000` holding every decoder's slots at a 40 x 23 layout (JPEG 3,
MPEG-2 5, the H.264 option 6), "sized for the board's build so that one
tree serves every build, at the cost of 8 MiB the default build does not
use", and "the two regions as reserved here, 24 MiB, would leave 8 MiB"
of the board's 32 to everything else. That was the arithmetic then; the
regions above replace it.

### The arbiter

`rv64_soc_ram_arbiter` shares the RAM data port among N masters
(`NMASTER` = 3 in `rv64_soc_base`): master 0 is the core's data port,
master 1 `h264_accel` (which never asks when it is not built), master 2
the GPU. Each master has the core's handshake (a request held,
unchanged, to its `ready`, never withdrawn; one doubleword a request).
The policy:

- **A granted request keeps the port until its `ready`.** Nothing is
  taken back mid-request, and the RAM port's request never changes under
  a `ready` it has not given.
- **The GPU first**, in the same clock: if it asks and has had fewer than
  `GPU_RUN` (16) transfers since another master's last, or nobody else
  asks.
- **The park**: in the clock after a GPU transfer, while its run is under
  16, nobody else is granted. gpu2d lowers its request for a clock after
  every transfer (its arbiter spends that clock choosing the next client:
  gpu2d's README, "Memory"), and without the park the core takes the port
  in that clock and holds it for a whole access. The clock is idle when
  the GPU does not ask again.
- **Otherwise round robin among the others**: the first asking master
  after the one of them that had the last transfer, in the order 0, 1,
  ..., N-1, 0 (the core first after reset). A master alone is granted at
  once, so with RAM that answers in the clock the arbiter costs nothing.
- **No master starves**, counted in transfers of the others a master
  waits through once it asks: the GPU at most 1 (when its run is used
  up, one other master goes and the run starts again); any other master
  at most (N - 2) + 16 (N - 1) = 33 here (each other non-GPU master one
  turn, the GPU 16 before each of those and before its own). While the
  GPU is busy the core gets at least one transfer in 17, and every other
  clock when the RAM answers in the clock.
- **No buffer**: a write is in RAM when its `ready` is seen, so a write
  by any master is visible to every later read by any master, which both
  `h264_accel`'s and gpu2d's ordering arguments ask of the system. The
  RAM behind the port must keep that promise too; the testbench's does.

`PRIO` = N gives round robin over all N masters, the policy this arbiter
had before the GPU (below).

**Why the GPU first, measured.** `the_display_keeps_its_margin_beside_a_busy_core`
runs `rv64_soc_sim` with the RAM data port shaped like the board's SDRAM
(`tests/ip_gpu2d.rs`'s model of it: 4 clocks a doubleword in a
sequential run, 9 for any other read, 5 for any other write, 4 more for
a row not open, a refresh of 8 clocks every 780 — figures *quoted* from
the part's data sheet; the real core is the other master, no other is
invented), the display on, and the core copying a 2 KiB block a
doubleword at a time, flat out. Every line due is timed as gpu2d's own
margin tests time it (the clocks between its last doubleword and the
event it is due at), and the GPU's `UNDERRUNS` must agree. Measured on
10 December 2026, six frames each (`the_display_margin_measured_longer`;
the default run does two frames of the built policy and of round
robin):

| policy | lines due | late | slack, least / mean (clocks) | a line's fetch, mean / most (of 114) | core transfers in 38 304 clocks |
|---|---|---|---|---|---|
| round robin (as before) | 288 | **273** | — / 362 | 357 / 391 | 1 716 |
| the GPU first, 2 in a row | 288 | 252 | — / 388 | 202 / 242 | 1 534 |
| the GPU first, 4 in a row | 288 | 215 | — / 310 | 135 / 161 | 1 238 |
| the GPU first, 8 in a row | 288 | **0** | 220 / 293 | 95 / 121 | 1 220 |
| **the GPU first, 16 in a row** (built) | 288 | **0** | 236 / 313 | 77 / 104 | 1 282 |
| the GPU first, 32 in a row | 288 | 0 | 236 / 313 | 77 / 104 | 1 262 |

Round robin lets the core in between every two GPU transfers, and each
core access also breaks the GPU's sequential run, so a 16-doubleword
line takes 357 clocks on average against the 114 it has: the display
falls behind at once and stays behind. The GPU first holds from a run
of 8; 16 is the run built, because a run of 16 is one of these lines and
a run of 8 makes a line take most of its period (121 clocks at worst, the
four buffered lines covering it). On the board a line is 181
doublewords, so a run of 16 lets the core in eleven times a line; by the
same model that costs a core access and a broken run (about 18 clocks)
per 64 clocks of data, so a line would take some 930 of its 1 282 clocks
(*arithmetic, not measured on the board's raster*). The core pays: 1 282
transfers against round robin's 1 716 in the same clocks, a quarter
fewer, while the display runs.

**Why the park, measured.** The park was written in from the start, from
reading gpu2d's arbiter; planted out (the GPU first whenever it asks,
nothing kept), the policy measured exactly as round robin did, line for
line (91 of 96 lines late in two frames): gpu2d never asks in the clock
after a transfer, so "first when it asks" never applies. With the park,
none late.

**Checked**, three ways. `the_ram_arbiter_keeps_its_policy_for_any_number_of_masters`
drives the arbiter alone, round robin at three and four masters and with
a priority master at (N, PRIO, RUN) = (3, 2, 4) and (4, 1, 3), random
requests and a randomly refusing RAM, and requires every clock the grant
a model of the policy written from its comment gives, the RAM port
carrying exactly that master's fields, and at every transfer each
master's bound — and requires the bounds reached (N - 1 round robin; 1
for the priority master, 9 and 11 for the others), so that the test is
known to load them. With the rotation removed (a fixed priority) it
fails at clock 2 ("grant 0b1 for requests 0b101, not the policy's");
with the park removed, at clock 12 of the (3, 2, 4) case. The margin test
fails with the park removed (91 lines late). And the H.264 decoding test
and the GPU demo run the real masters with the RAM refusing three clocks
in ten, checking the bounds on the system's RAM port (the GPU waited
through 1 transfer at most, the core through 16, against 33).

A master's access outside RAM is answered at once and never reaches the
RAM port, which carries only the offset into RAM. The fetch port stays
the core's alone.

### The program on the core

`sw/gpu_demo.c` (with `sw/bare.S` and `sw/bare.ld`), bare metal in M
mode, no library, built by the test as `sw/h264_bare.c` is
(`riscv64-unknown-elf-gcc` 16.2.1 here, else clang with `ld.lld`; `-O2
-Wall -Wextra -Werror`). The test puts a JPEG image and an MPEG-2 stream
at `0x8080_0000` (`0x8100_0000` before the tree took the board's 32 MiB)
behind a doubleword `"GPUDEMO1"` and the number of pictures to show.
Through the GPU's command ring only, it:

1. finds the GPU **through the device tree**: the node compatible with
   `reticle,gpu2d`, its `reg`, its `interrupts` and its `memory-region`s
   by their `memory-region-names` (`"display"`, `"jpeg"`, `"mpeg2"`);
2. reads `ID`, `VERSION`, `SIZE`, `PARAMS`, `DEC_PARAMS`, `DEC_LAYOUT`
   and each decoder's layout word, checks that JPEG and MPEG-2 are
   built, places two framebuffers and the ring in the display region and
   each decoder's slots, at its own layout, at the start of its own
   region, and sets `FB_JPEG` and `FB_MPEG2`;
3. reads the pictures' sizes from the streams' own headers (the JPEG's
   SOF, the MPEG-2 sequence header), because the commands that blit a
   picture are queued before it is decoded;
4. enables the GPU's PLIC source for context 0 and the GPU's `EN` for
   FENCE and ERROR, sets the display's stride and ENABLE without a
   commit, and RUN;
5. queues a stage at a time, each ending with FENCE n, and sleeps in WFI
   until the interrupt says FENCE reached n (the handler masks `EN`; the
   main loop clears PEND and unmasks):
   - **stage 1**, into framebuffer 0: FILL the screen; DEC_START the
     JPEG, DEC_WAIT, YUV_BLIT it scaled 48 x 32 to 56 x 36 (bilinear,
     BT.601 full range), DEC_RELEASE; FILL a 12 x 8 rectangle and COPY it
     to the opposite corner; FLIP with WAIT — which turns the display on,
     the commit taking the pending ENABLE and stride with the base;
   - **stage 2**, into framebuffer 1: COPY the screen across; scroll a
     48 x 24 window up four lines (an overlapping COPY, forwards) and
     FILL the strip it leaves; FLIP with WAIT;
   - **stage 3**, into framebuffer 0: across again; scroll the window
     right three pixels (overlapping, backwards) and FILL the column it
     leaves; FLIP with WAIT;
   - **the video**: DEC_START the MPEG-2 stream, then for each picture,
     into the buffer not on screen: DEC_WAIT, YUV_BLIT to the whole
     screen (BT.601 limited range), DEC_RELEASE, FLIP with WAIT;
6. prints `FRAMES`, `UNDERRUNS`, `STATUS`, the interrupts and the clocks,
   and halts.

The rectangles are fractions of `SIZE`, so the same program draws on the
board's 720 x 1280; it was run only at 64 x 48.

### How every frame is checked

`the_core_draws_and_plays_video_through_the_gpu` runs it on
`rv64_soc_sim` and checks, every clock and at the end:

- **the pixel stream**, decoded from the top's `vid_*` pins at every
  pixel clock: every `de`, `hs`, `vs`, `sof` and `sol` against the
  raster, every whole frame recorded;
- **the decoded pictures**: in the clock the GPU takes a picture (its
  engine's `d_pop`, with the picture's slot, size, format and order count
  — gpu2d's internals, which `tests/ip_gpu2d.rs` probes the same way),
  its planes are copied out of RAM through the frame layout written
  again in the test (`tests/rv64_soc/gpu.rs`) and held to **ffmpeg's
  decode** of the same file (committed beside it in `testdata/ip`): within
  2 for JPEG and 3 for MPEG-2, each decoder's own tolerance;
- **every frame against the reference**: the script above, written again
  in the test, is rendered by a reference renderer written from gpu2d's
  README (FILL, COPY, the scaling and the colour conversion, held to
  exactly as `tests/ip_gpu2d.rs` holds the GPU) from those decoded
  pictures, giving the picture each FLIP shows. Every frame of the stream
  must be the border (before the first flip) or one of those pictures —
  the one shown last or the next — so every picture is shown, whole, in
  order, none skipped, and nothing else is;
- **every write on the RAM data port**, by who made it: the GPU only into
  its framebuffers and slots, the core never there;
- **the console**: the GPU's window, interrupt and regions as the program
  found them in the tree, its registers (`ID`, `VERSION`, `SIZE`, `PARAMS`,
  `DEC_PARAMS`, `DEC_LAYOUT` and the three decoders' layout words), where it placed everything, the streams'
  sizes, each MPEG-2 picture's size and order count, and at the end the
  flips and FENCE interrupts counted, no underrun, and `STATUS` the
  display on and nothing else.

It runs twice, two at a time: the RAM answering in the clock (for the
clocks below) and refusing three clocks in ten (the arbiter's bounds
checked at every transfer).

**Against planted faults** (each made once by hand, the test run, the
change undone): the window scrolled by three lines in the C (`wy + 3`
for `wy + 4`) where the reference scrolls four — "frame 19 is not
picture 1 (first pixel differing 520)", pixel (8, 8), the window's first
row; the GPU's interrupt wired to PLIC source 13 — the program never
wakes from its first FENCE, "no end within 400000 clocks".

### What it draws, and what it costs

Measured on 10 December 2026, release build, the two runs side by side at
a load average of 15 to 20; every console line decoded from the
`uart_tx` pin. Clocks are the system's, from the program's `mcycle`:

| | clocks (RAM at once) | clocks (RAM stalling) |
|---|---|---|
| stage 1: clear, JPEG decoded and blitted scaled, rectangle and copy | 20 411 to 20 569 | 20 114 to 20 274 |
| stage 2: screen across, window scrolled up | 12 852 | 12 856 |
| stage 3: screen across, window scrolled right | 14 135 | 14 148 |
| an MPEG-2 frame (DEC_WAIT, YUV_BLIT 64 x 48, DEC_RELEASE, FLIP with WAIT, FENCE): pictures 0, 1, 2 | 26 378, 31 665, 18 868 | 32 709, 31 667, 18 857 |
| pictures 3 to 9 | 18 860 to 18 942 | 18 855 to 18 965 |

**All ten pictures of `ipb_64x48` and the JPEG: every one within
tolerance of ffmpeg's decode; 70 frames of the stream, every one the
border or the picture due; no underrun** (checked; the ignored
`the_core_plays_the_whole_mpeg2_stream_through_the_gpu`, 30 s, both runs;
the default test shows three pictures, 18 s). A steady MPEG-2 frame is
about 18 900 clocks from its first command to its FENCE's interrupt,
three of this raster's 6 384-clock frames, the FLIP waiting for a
vertical blanking at the end of it; the program then prints its line,
some 43 characters at 160 clocks each, before it queues the next
picture, so each picture was on screen for four frames of the stream.
How the 18 900 divide between the blit and the wait for the blanking
was not measured apart. The first two pictures take longer while the
decoder fills its slots. Printing is the demo's, not the GPU's: a
player would queue the next picture before the FENCE of this one.
268 153 clocks were simulated for the default test (3 pictures) at
12 800 to 15 200 a second; `VmHWM` 111 MB for the two runs in one
process.

**Run again with JPEG's 2 slots and MPEG-2's 4** ([The board's
memory](#the-boards-memory); the table above is from 3 and 5), on 10
December 2026, the whole stream, both runs (RAM at once / stalling):
all ten pictures and the JPEG within tolerance, every frame the border
or the picture due, no underrun; stage 1 18 793 / 17 978 clocks, stage
2 12 860 / 12 852, stage 3 14 139 / 14 143; MPEG-2 pictures 0 to 2
26 344, 31 708, 12 520 / 26 359, 31 676, 18 904, and from picture 3 on
12 491 to 18 936 at once, 12 520 to 18 906 stalling: a frame either
two or three of the raster's, as the FLIP's blanking falls. One slot
fewer did not slow the stream, which this program paces by its prints
and flips anyway.

## The photo album

`sw/album.c` (bare metal in M mode, no library, built as `gpu_demo.c` is,
and sharing `sw/gpu.h` with it) is the use gpu2d's display layers were
written for (gpu2d's README, "Display layers"): pictures that zoom, pan
and crossfade a frame at a time with no pixel copied per frame. The
test puts two JPEGs at `0x8080_0000` behind a doubleword `"ALBUM001"`,
the frames a phase (P) and their number. Through the ring and the
layers' registers only, it:

1. finds the GPU and its regions through the device tree, by name, and
   checks that JPEG and the layer mode are built (`SCAN_CTRL[2]` reads
   back);
2. places in the display's region two framebuffers (this program draws
   none), two photo surfaces as large as a decoder slot holds
   (`DEC_LAYOUT_JPEG`'s tiles, 32 samples each: 768 x 1280 on the board,
   64 x 64 in the simulations) and the ring;
3. for each photograph reads its size from its frame header and
   **chooses the reduced scale** (DEC_START's `[14:13]`): the smallest
   picture that still covers the screen across or down at 1:1, then
   smaller still while the slot cannot hold it. Covering the screen at
   1:1 means the picture is never shown below 1x, which is all the
   board's memory allows (gpu2d's README, "What fits": a zoom below 1x
   does not fit at either memory clock), and never decoded larger than
   the screen can show. On the board a 3000 x 4000 photograph is decoded
   at 1/4, 750 x 1000; a 4000 x 3000 one would be 1000 x 750 at 1/4,
   wider than the slot, so 1/8, 500 x 375 (*arithmetic, from the rule*);
4. queues for each DEC_START at its scale, DEC_WAIT, a YUV_BLIT of the
   whole picture 1:1 into its surface (BT.601 full range, JFIF's),
   DEC_RELEASE and FENCE, and sleeps until the FENCE's interrupt; checks
   `PIC_SIZE` is the size the scale gives;
5. shows the album, **one configuration a frame**: it writes what
   changed of the layers' registers and COMMIT, and sleeps until the
   FLIP interrupt (`PEND[2]`, the commit taken at the frame event); the
   first commit also turns the display on in layer mode. The script,
   P frames a phase, positions in 16.16 and steps in 1.16, every value
   an integer the test computes the same way:

   | frames | layer 0 | layer 1 |
   |---|---|---|
   | 0 | photo A, 1:1, its centre at the screen's | off |
   | 1 to P | A zoomed from 1x to 2x (step `0x10000` to `0x8000`) while the point at the screen's centre moves from A's centre to (5/8, 3/8) of it | off |
   | P + 1 to 2P | A at 2x, panned to (3/8, 5/8), a sub-pixel step a frame | off |
   | 2P + 1 to 3P | A as it was left | photo B at 2x, its alpha 0 to 255: **the crossfade** |
   | 3P + 1 to 4P | off | B zoomed out from 2x to 1x while it pans down |

   Both layers bilinear, over a dark grey background. Two layers are
   shown together only at 2x: gpu2d's README measured two layers at 2x
   to fit the board's memory at 100 MHz and two at 1x not to;
6. prints the frames' cost and halts.

### How every frame of the album is checked

`the_core_shows_a_photo_album_through_the_gpu` runs it on `rv64_soc_sim`
with two of the JPEG corpus's generated pictures (the Mandelbrot set,
`testdata/ip/jpeg/make.sh`; no photograph of anything): 128 x 96, which
the program decodes at 1/2 (64 x 48, the screen), and an upright 192 x
256 made for this, at 1/4 (48 x 64). P = 4: 17 configurations. Checked,
every clock and at the end:

- **every frame of the pixel stream**: after the border (the display
  off), frame k must be configuration k exactly as the reference
  renders it, for every k, and every frame after the last must be the
  last. So every configuration is shown, whole, for **exactly one
  frame**, in order, none missed, none shown twice. The reference is the
  script written again in the test and the layers' arithmetic written
  again from gpu2d's README (`tests/rv64_soc/gpu.rs`: sampling, the
  bilinear filter, the blend, the background), sampling surfaces the
  reference fills by its own YUV_BLIT of the decoded pictures;
- **the decoded pictures**, copied out of RAM in the clock the GPU takes
  each: the scaled size and 4:2:0, and every sample within 6 of
  ffmpeg's whole picture (committed beside the JPEG) averaged over the
  same squares, which is what a reduced decode stands for (jpeg_dec's
  README, "A fraction of the size"). **3 measured** for both, at 1/2 and
  at 1/4; 6 is `tests/ip_gpu2d.rs`'s bound for its own album;
- **the surfaces in RAM** at the end against the reference's blits,
  pixel for pixel;
- **every write on the RAM data port**: the GPU only into the photo
  surfaces and JPEG's slots, the core never there;
- **the console**: the GPU, its interrupt and its regions as found, its
  registers, where it placed everything, each photograph's size, scale
  and decoded size (the test chooses the scale again and requires 1/2
  and 1/4), and at the end the configurations, no underrun, `STATUS`
  0x30 (the display on, in layer mode, nothing else) and the
  interrupts (two FENCEs and a FLIP a configuration).

It runs twice, two at a time: the RAM answering in the clock and
refusing three clocks in ten (the arbiter's bounds checked at every
transfer). `the_core_shows_a_longer_photo_album_through_the_gpu`
(ignored) is the same with P = 24, 97 configurations.

**Against planted faults** (each made once in the C, the test run, the
change undone): the vertical step 1/256 of a pixel too large — "frame
44 is not configuration 0's picture (first pixel differing (27, 9)); it
is no configuration's picture"; a commit made a frame late at frame 5
(a busy wait of 8 000 clocks) — "frame 49 is not configuration 5's
picture ...; it is configuration 4's picture: a frame missed or shown
twice"; DEC_START's scale one bit too high — A decoded at 1/4, and the
GPU halted on its YUV_BLIT (error 3, the source outside the picture),
which the program reports. **And one it did not catch**: the vertical
step one 65 536th too large passed, since over 48 lines no sample moves
by the 1/256 of a pixel the filter's weights resolve. A bigger screen
would see a smaller error; this one does not.

### What the album costs

Measured on 10 December 2026, release build, both runs side by side at
a load average of about 20; clocks from the program's `mcycle`:

| | RAM at once | RAM stalling |
|---|---|---|
| photo A, 128 x 96 at 1/2: DEC_START to FENCE | 40 294 | 40 622 |
| photo B, 192 x 256 at 1/4 | 116 060 | 116 416 |
| a frame, FLIP interrupt to FLIP interrupt (the raster's is 6 384) | 6 316 to 6 436 | 6 298 to 6 441 |
| the core awake, P = 4 (17 configurations) | 11 423 of 103 850 clocks, **11.0 %**; 671 a frame on average, 871 at most | 12 464 of 108 682, 11.5 %; 733 and 927 |
| the core awake, P = 24 (97 configurations) | 65 796 of 614 570, **10.7 %**; 678 a frame on average, 884 at most | 71 547 of 619 397, 11.6 %; 737 and 982 |

"Awake" is every clock not inside `wfi`: the trap handler, reading and
clearing `PEND`, the frame's integer arithmetic and the register
writes (what changed of the two layers' control, origin and steps, and
`SCAN_CTRL`: eleven at most, a store each with a wait state). **A
frame costs the core about 680 clocks whatever the screen's size**,
since it writes the same registers: 11 % of the simulations' 6 384-clock
frame, and on the board, whose frame is 1 300 lines of 1 282 clocks at
100 MHz (1.67 million clocks, gpu2d's assumed timing), **0.04 %**
(*arithmetic: the board's frame was not run*). The frame period varies
by a hundred clocks around 6 384 because the wake-up's own latency
does; every configuration was still shown for exactly one frame.
Simulated: 428 000 clocks for the default test at 14 000 to 15 700 a
second (27 to 31 s), 939 000 for the longer one at 16 900 (56 s);
`VmHWM` 118 MB for a test's two runs.

### What gpu2d would need

Nothing to work in the SoC as it is; what this integration found, for
gpu2d's owners to weigh:

- **Its master port drops its request for a clock after every transfer**
  (gpu2d_arb's registered hand-over). That is what forced the park in
  this arbiter. A port that could present the next request in the clock
  of `m_ready` (choosing ahead) would make the park unnecessary and give
  the memory back that idle clock when the GPU has nothing more.
- **The SoC cannot tell the display's urgency from the engine's bulk.**
  The arbiter gives the whole GPU port priority, so a blit flat out
  holds the core to one access in 17. An output saying "the display is
  behind or about to be" (its fetch busy with fewer than `LINES` - 1
  lines ahead, say) would let a system give priority only then and round
  robin otherwise. Not measured: a suggestion. (gpu2d's interface
  version 4 has such an output, `urgent`; this system does not use it
  yet.)
- **The test depends on gpu2d's internal names**: `u_engine.d_pop`,
  `pic_dec`, `pic_slot`, `pic_w`, `pic_h`, `pic_fmt`, `pic_poc` (to copy a
  picture out as the GPU takes it) and `u_scan.fl`, `ev_hit`, `ev_line`,
  `busy`, `a_en` and `unders` (to time each line). A rename breaks
  `tests/rv64_soc.rs` loudly ("no net ..."), as it would
  `tests/ip_gpu2d.rs`.
- **A frame layout for each decoder: done, in gpu2d 0.3.2.** It asked
  for this: `DEC_TW` x `DEC_TH` was one layout for all three, so every
  decoder's slot was as large as the largest picture any of them took:
  on the board, MPEG-2's four slots were the photographs' 1 440 KiB
  (24 x 40 tiles) where Main Level's 720 x 576 needs 648 KiB (23 x 18),
  3.1 MiB that Linux would otherwise have. What was done, as asked:
  parameters `JPEG_TW`, `JPEG_TH`, `MPEG2_TW`, `MPEG2_TH`, `H264_TW`,
  `H264_TH`, defaulting to `DEC_TW` and `DEC_TH` (a build that sets only
  those builds the one `frame_addr` it did before), each passed to its
  decoder's `TW`/`TH` and to a `frame_addr` of the YUV_BLIT row loader's,
  which takes the frame row from the one the command's decoder names
  (chosen once a command, in a register); each decoder's `FRAME_ROWS`
  and slot from its own layout; and the registers that say them, in
  `DEC_LAYOUT`'s format: `DEC_LAYOUT` (`0x5C`) **kept as the largest
  layout** (the most tiles across and down of any decoder built), so
  that a program written before sizes every region large enough, and
  `DEC_LAYOUT_JPEG`, `DEC_LAYOUT_MPEG2`, `DEC_LAYOUT_H264` at `0x8C`,
  `0x90`, `0x94`, zero for a decoder not built; `VERSION` reads 5. This
  system now builds JPEG at 24 x 40 and MPEG-2 and H.264 at 23 x 18, the
  device tree's MPEG-2 region is 2.53 MiB instead of 5.625, and Linux
  has **19.34 MiB instead of 16.25** ([The board's
  memory](#the-boards-memory)). `sw/gpu.h` sizes each decoder's slots
  from its own word, and `sw/album.c` its photo surfaces from JPEG's.
  The simulations give MPEG-2 a layout other than JPEG's (5 x 2 against
  2 x 2), so the GPU tests run two layouts at once in this system;
  gpu2d's own tests check the rest (its README, *Each decoder's layout*).

## The H.264 decoder

**A build option, off by default** (`EN_H264_ACCEL`; `rv64_soc_sim_h264`
in the tests). This was the interim arrangement before the GPU existed:
`h264_accel` straight on the core's bus, with a program on the core
standing in for the GPU, to prove three things the GPU needs too — a
decoder working out of the system's RAM, the RAM arbiter with a second
master on it, and memory shared between a device and the core. The
decoders now belong to the GPU, and the CPU is not to drive one, so the
default build leaves it out: nothing of it is built, its window reads
zero, its PLIC source is held low, its arbiter slot never asks, and its
device-tree node and frames are `disabled`.

**Why it is kept as an option rather than dropped.** Its tests are the
only ones in this system that decode H.264 on the core's side of the
bus and compare every frame's MD5 with ffmpeg's, and the only ones with
a second device master beside the GPU on the arbiter (three masters, all
asking). They cost nothing in the default build, which does not contain
it. H.264 behind the GPU is the GPU's own option (`GPU_H264`), which the
board's XC7A100T cannot hold beside JPEG and MPEG-2 (gpu2d's README);
once that build is what the system uses, `h264_accel` here can go,
and its tests with it, as the GPU's H.264 test in `tests/ip_gpu2d.rs`
then covers the decoder.

### Its build

The split into `rv64_soc_base` and the devices was made for simulation,
and is kept because the firmware tests run `rv64_soc_base` alone. **What
this section said before**, and why it no longer holds: "`h264_recon` is
not eligible for the compiled engine (it has asynchronous-reset logic and
`x` constants the engine refuses — checked, by asking the engine), so the
test runs `rv64_soc_base` on the compiled engine and `rv64_soc_h264` on
the event-driven one, and passes the join's wires between them every
clock." Asked again (10 December 2026, `check` on `h264_accel`), the
engine named three things: asynchronous resets whose condition comes
out of logic (the decoder's reset is `rst_n & dec_run`), memories
cleared in a reset arm (`h264_residual`), and, in `h264_deblock` and
`h264_intra`, unknown-bit literals and nets assigned on some paths only.
The literals were the Verilog elaborator's padding of indexed
part-selects and the nets were inlined functions' arguments; none was a
property of the decoder. The compiled engine now takes all of them
(`docs/simulation.md`, "Asynchronous resets"), so the tests run the
whole system on it, and `the_two_engines_agree_on_the_whole_system`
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

### Its program on the core

`sw/h264_bare.c` (with `sw/bare.S` and `sw/bare.ld`), bare metal in M
mode, no library: built by the test with `riscv64-unknown-elf-gcc` (16.2.1
here) or, failing that, clang with `ld.lld`, as the core's own tests
find them; `-O2`, `-Wall -Wextra -Werror`. Loaded at `0x8000_0000`,
where the ROM's stub jumps; the test puts the stream at `0x8080_0000`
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

**Run again in the system with the GPU** (10 December 2026,
`rv64_soc_sim_h264`: the GPU built and idle beside it, three masters on
the arbiter, the GPU first): `p_32x32_dump`'s three frames equal to
ffmpeg's, 180 496 clocks START to DONE, the most transfers either the
core or the decoder waited through one (their bound is now 33), 264 104
clocks simulated at 4 640 a second, `VmHWM` 171 MB. The table's rows are
from before the GPU and were not run again.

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

None for this device: the CPU is not to drive the decoders, and the
driver will be the GPU's. What that one needs is in the tree: the GPU's
node with `reg`, `interrupts` on the PLIC and three named
`memory-region`s, the framebuffers', photo surfaces' and ring's and
each decoder's slots, which the kernel must neither use nor map
cacheable. The driver itself is not written.

## The random number generator

`ip/crypto/trng` at `0x1003_0000`, PLIC source 13, built when `EN_TRNG`
is 1, **which is the default**: without it nothing in the system has any
entropy, and it costs no master port and about
3 550 LUT6 of the XC7A100T's 63 400 (its README, §10). Its README is the
account: ring oscillators, SP 800-90B's health tests, SHA-256
conditioning, the registers, and **§8, the measurement of one part's
entropy — a Basys 3's XC7A35T on one day, 0.818 bits per raw sample —
which is all that is known about whether it is random**.

- **`rv64_soc` builds the rings**; `rv64_soc_sim` and
  `rv64_soc_sim_h264` set `TRNG_STANDIN_NOT_ENTROPY` and build the
  block's deterministic simulation stand-in instead, a raw sample a clock
  (`TRNG_DIV` 1). The stand-in says so in `VERSION[31]`;
  `the_project_resolves_and_elaborates` checks the board build has eight
  rings and no stand-in.
- **It is the core's Zkr `seed` CSR (0x015) too.** `rv64_soc` builds the
  core with `EXT_ZKR = EN_TRNG` and wires the block's Zkr-shaped seed port
  to the core's (`ip/cpu/rv64imac/README.md`, "Zkr", has the CSR: legal
  only with a write, `mseccfg.SSEED` / `USEED` below M, consumed only by an
  access that retires). The core returns the port's value of the clock
  before the access retires and pulses `seed_rd` in that clock, while
  `trng` consumes by what it shows now. The one change between the two
  that would lose entropy is WAIT turning ES16 — the core returns WAIT
  and `trng` would take sixteen bits nobody saw — so `rv64_soc` passes the
  pulse on only when the value the core returned was not WAIT
  (`seed_seen`, beside the instance). The other changes `trng` makes on
  its own (ES16 to DEAD or BIST on a health failure, a restart, RAW mode)
  empty the port, so a pulse then takes nothing, and the core has the word
  the source gave a clock before it failed, as a read a clock earlier
  would have. `rv64_soc_base` builds the core with Zkr too (its `EXT_ZKR`
  defaults to 1, because the device tree in its ROM says `zkr`); the tests
  that run it alone drive its `trng_seed` with zero, which is BIST.
- **`trng::the_core_reads_the_trng_through_its_seed_csr`**: a program
  assembled in the test reads `seed` with `csrrw` from reset until it has
  eight ES16 values. With no padding: 53 reads BIST (the start-up test),
  64 WAIT, 8 ES16, none DEAD; every value the stand-in's shape (bit 23
  set, reserved bits zero, zero-extended); and the eight entropy halves
  exactly the halves `trng` gave up on its port, recorded from inside it,
  in order, as the low and then the high half of each word its pool
  loaded: none skipped, none twice. It runs 24 times with 0 to 23 no-ops
  before the loop, so the read that meets the first word lands at every
  phase of the loop; in one of them a read returns WAIT in the very clock
  `trng` turns ES16. **With `seed_seen` removed, that run fails**: `trng`
  took `8dc8`, which no read returned (planted and run, 2026-12-10).
  **`trng::the_two_engines_agree_on_the_seed_csr`** runs the unpadded
  program on both engines side by side, every net and memory element
  compared every clock (2 440 clocks, 6 328 nets, 32.7 million values),
  with the same checks.
- **Linux and Zkr: run** (11 December 2026). What each does, *read in
  the sources the build uses* — OpenSBI v1.9 at its pinned commit and
  Linux 7.3.8 as `tools/rv64_soc_build.sh` fetches it:
  - **OpenSBI** finds `zkr` in the hart's `riscv,isa-extensions`
    (`lib/utils/fdt/fdt_helper.c`). In `sbi_hart.c`, inside the block it
    runs only on a hart of privileged spec 1.12 or later (which it
    detects by `menvcfg` not trapping; the core has `menvcfg`), it sets
    `mseccfg.SSEED` and clears `USEED`: the kernel in S may read `seed`,
    its user space may not. `sbi_init.c` also reads `seed` itself in M,
    on the cold boot, for four ES16 halves to seed `__stack_chk_guard`
    (up to 1 000 polls that are not ES16, giving up on DEAD); the build
    compiles with `-fno-stack-protector` (its `Makefile`), so the guard
    is set and not used.
  - **Linux 7.3.8** (`arch/riscv/include/asm/archrandom.h`) implements
    `arch_get_random_seed_longs` with Zkr when the hart has it (the
    extension is taken from the tree by `cpufeature.c`, and the check is
    an alternative patched in `setup_arch`, before the first use): one
    `long` a call, `csrrw` of `seed` up to 100 times for four ES16
    halves, giving up on DEAD, never looking at the custom bits.
    `drivers/char/random.c` calls it in `random_init_early` for 512 bits
    and **credits them as entropy unless `random.trust_cpu=off`**, and on
    every reseed in `extract_entropy`, uncredited. The KASLR seed
    (`arch/riscv/kernel/pi/archrandom_early.c`) reads Zkr only with
    `CONFIG_RANDOMIZE_BASE`, which the build's configuration leaves off.
    `arch_get_random_longs` is always empty. Nothing else in the tree
    names `CSR_SEED` but KVM's emulation of it.
  - **The default command line**, so that the stand-in is never
    credited: the tree's `bootargs` now say `random.trust_cpu=off`, for
    every kernel that boots from it. With it the kernel still reads and
    mixes `seed`; only the credit is gone. On the board it is the
    conservative choice too — one part's measurement (`ip/crypto/trng`'s
    README, §8) does not justify crediting 512 bits before anything has
    run — and the `hw_random` driver credits the TRNG at its own, halved,
    quality. A board tree that wants the credit drops the option.
  - **Checked**, `trng::linux_reads_the_trng_through_dev_hwrng`, the TRNG
    kernel on `rv64_soc_sim` (stand-in, `TRNG_DIV` 1), the test counting
    every access to `seed` that retires at the core's `seed_rd`: in M,
    **4 ES16** and nothing else (OpenSBI's guard); in S, **86 WAIT and
    208 ES16** (52 `long`s: 8 for `random_init_early` and 4 for each of
    eleven reseeds, *inferred from the counts*), the first ES16 at clock
    10 904 234; none in U, none DEAD; `mseccfg` SSEED 1, USEED 0 at the
    end. OpenSBI printed `Boot HART ISA Extensions : zicntr,zkr`, the
    kernel's command line
    `earlycon=sbi console=ttyS0,115200 random.trust_cpu=off reticle_trng.allow_standin=1`,
    no `crng init done` line came out before `/init` finished, nothing
    faulted, and `/init`'s `seed` read from user mode in a child was
    killed with SIGILL (`init[19]: unhandled signal 4 code 0x1`). The
    driver bound and `/dev/hwrng` gave its 64 bytes as before. **28 683 307
    clocks and 21 618 448 instructions** to `trng init: done`, 3 769 s
    (7 600 clocks a second at a load of 25 to 32); `VmHWM` 75 MB. What it
    would not show: that the kernel did not credit what it read
    (`trust_cpu` was on the command line; its effect is read in
    `random.c`, not traced), or anything about entropy.
  - On `rv64_soc_base`, which the plain Linux and OpenSBI tests run with
    `seed` held at BIST, OpenSBI polls 1 000 times and the kernel 100
    times a `long` before falling back (*read, not counted*).

  *What this said before*, when nothing had run: "Linux (read in mainline
  as of 2026-12-10, not in the 7.3.8 tree the build uses)" and "a
  simulation that cares should boot with `random.trust_cpu=off`". The
  7.3.8 tree reads the same as that mainline reading in every point
  above; OpenSBI's own read of `seed` in M was not mentioned then.
- **`trng::the_core_reads_words_from_the_trng`**: a program assembled in
  the test reads the TRNG's ID and VERSION, sets PLIC source 13 for
  context 0 and `CTRL = EN | IE`, spins on `mip.MEIP`, claims 13, and
  reads four words from DATA, on the compiled engine (2 316 clocks).
  **`trng::the_two_engines_agree_on_the_system_with_the_trng`** runs the
  same program on `rv64_soc_sim` on both engines side by side, every net
  and memory element compared every clock (2 316 clocks, 5 929 nets, 30
  million values, under two seconds).
- **Linux**: [`sw/linux/trng`](sw/linux/trng/README.md) is a `hw_random`
  driver, built into a kernel by `tools/rv64_soc_build.sh linux-trng`;
  `trng::linux_reads_the_trng_through_dev_hwrng` boots it on
  `rv64_soc_sim` and reads `/dev/hwrng` from `/init`. The driver's README
  says what that run showed: the driver bound, registered the stand-in
  only because the command line allowed it, and `/dev/hwrng` gave 64
  bytes (27.25 million clocks, an hour). Run again on 11 December 2026
  with the Zkr checks above: passed, 28.7 million clocks.

## A USB device in software

The SoC has no USB controller: the four `sw/usb*` files are the software
of [`ip/usb/usb_device_regs`](../../ip/usb/usb_device_regs/README.md), a
device controller that does packets in hardware and leaves everything
above them to a processor, and they are here because this is where the
library's bare-metal C is built and run. Three layers, each a header
that uses only the one below — the registers (`usbdev.h`), endpoint 0's
standard requests answered from descriptors the program hands over
(`usbdev_stack.h`), and one class, CDC ACM (`usb_cdc_acm.h`) — and a
program on top, `usb_serial.c`, which is a serial port that sends back
what it is sent with the case of its letters exchanged, from the
controller's two interrupts through the PLIC.

It runs on
[`testdata/ip/usb_device_regs/soc/rv64_soc_usb.v`](../../testdata/ip/usb_device_regs/soc/rv64_soc_usb.v),
which is `rv64_soc_base` with the controller in its first device window
(`0x1001_0000`, sources 11 and 12) and nothing in the others, the
processor and the transceiver each on a clock of its own.
`tests/rv64_soc_usb.rs` builds the program, plays the host through a
model of a ULPI transceiver, and reads the console off `uart_tx`: an
enumeration as Linux orders one, the class's requests, three packets of
bytes out and back, 127 thousand processor clocks, 22 s. The
controller's README §9 says what that shows and what only a part can.
A system that wants the controller gives it a window, two interrupt
sources and a node in its device tree; none of the three is in
`rtl/rv64_soc.v`.

## Testing

```sh
cargo test --features ip,verilog,sim --test rv64_soc
cargo test --features ip,verilog,sim --test rv64_soc_usb   # the section above
```

| Test | Needs | What it shows |
|---|---|---|
| `the_project_resolves_and_elaborates` | — | the manifest builds from the seven library packages it names, the devices' own dependencies, and `rtl/rv64_soc.v`: the board's build, whose TRNG is its eight rings and not the simulation stand-in |
| `trng::the_core_reads_words_from_the_trng`, `trng::the_two_engines_agree_on_the_system_with_the_trng`, `trng::the_core_reads_the_trng_through_its_seed_csr`, `trng::the_two_engines_agree_on_the_seed_csr` | — | [The random number generator](#the-random-number-generator) |
| `trng::linux_reads_the_trng_through_dev_hwrng` (`#[ignore]`, about an hour) | `tools/rv64_soc_build.sh linux-trng` | the same section |
| `the_ram_arbiter_keeps_its_policy_for_any_number_of_masters` | — | [The arbiter](#the-arbiter) |
| `the_display_keeps_its_margin_beside_a_busy_core` | — | [The arbiter](#the-arbiter): no line late with the GPU first, lines late with round robin; two frames each, 2 s. `the_display_margin_measured_longer` (`#[ignore]`, 10 s) is the table |
| `the_gpu_h264_option_builds` | — | `rv64_soc_sim` with `GPU_H264` = 1: it elaborates, the compiled engine takes it, and `DEC_PARAMS` read by the core says JPEG, MPEG-2 and H.264 with 3, 5 and 6 slots. H.264 through the GPU is not decoded in this system (`tests/ip_gpu2d.rs` decodes it through the GPU alone) |
| `the_two_engines_agree_on_the_whole_system` | — | `rv64_soc_sim_h264`, every device inside, on the event-driven and the compiled engine side by side for 126 clocks, every one of its 9 348 nets and every element of its 129 memories compared before every edge (15 million values, a second): the core reads the GPU's `ID` at `0x1002_0000` and the decoder's `ID` and `PARAMS` at `0x1001_0000`; the decoder, started on 8 bytes in RAM, fetches them through the arbiter (`BS_ADDR` advances by 8); `FETCHED` reaches `mip.MEIP` and a claim through context 0 returns 11; then `CTRL.RESET` resets the decoder through its reset out of logic and PEND reads 0. With the compiled engine's reset polarity planted wrong, it failed at clock 89, in that reset (before the GPU was added; not planted again) |
| `the_core_draws_and_plays_video_through_the_gpu` | a RISC-V GCC, or clang with `ld.lld` | [The GPU](#how-every-frame-is-checked): `sw/gpu_demo.c`, three MPEG-2 pictures, twice (RAM at once and stalling), 18 s; `RETICLE_RV64_SOC_PICTURES` for more. `the_core_plays_the_whole_mpeg2_stream_through_the_gpu` (`#[ignore]`, 30 s) shows all ten |
| `the_core_shows_a_photo_album_through_the_gpu` | the same | [The photo album](#how-every-frame-of-the-album-is-checked): `sw/album.c`, two JPEGs at the scales it chooses, 17 configurations of the layers, each shown for exactly one frame, twice (RAM at once and stalling), 30 s. `the_core_shows_a_longer_photo_album_through_the_gpu` (`#[ignore]`, a minute) shows 97 |
| `the_board_memory_map_holds_the_board_build` | — | [The board's memory](#the-boards-memory): the device tree's memory is 32 MiB; its GPU regions hold the board build's framebuffers, photo surfaces, ring and each decoder's slots (from `rtl/rv64_soc.v`'s defaults), apart, inside the memory; the GPU's node names them; Linux is left 19.34 MiB |
| `the_core_decodes_h264_through_the_device` | the same | `rv64_soc_sim_h264`: `p_32x32_dump` (I, P, P) decoded under `sw/h264_bare.c`, every frame's MD5 equal to ffmpeg's, status 0, with the RAM refusing three clocks in ten and the arbiter's rules checked every clock; the device's address, interrupt, frame region and registers as the program found and printed them |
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
`rv64_soc_base` with the devices absent (their windows answering at once
with zero), as do the OpenSBI and Linux tests: none of that software
touches a device but the UART, and the devices, even idle and compiled,
cost most of each clock's simulation time (below). The Linux test runs
the device tree with the GPU's node and regions all the same: the tree is
in the ROM, which is in `rv64_soc_base`.

What the decoding tests would catch: the program, the device tree and
the RTL disagreeing about where the decoder, its interrupt or its frames
are; an interrupt not reaching the core (the program only wakes on it);
the de-tiling, the SPS parse or the cropping wrong in the C; a decoder
write not visible to a later read by the core; the arbiter moving or
dropping a granted request or starving a master. What they would not: a
fault that only larger, longer or B-slice streams show (the decoder's
own tests cover the corpus), a RAM that is not plain memory, or anything
on a part.

What the GPU test would catch, and what it would not, is with it
([How every frame is checked](#how-every-frame-is-checked) and the
test's own comment): in short, the GPU, its interrupt, its regions or
its commands wrong anywhere between the device tree, the program, the
RTL and the screen; not gpu2d's own corner cases, nor its two clocks,
nor anything on a part. The album's test adds the layers: a layer
register wrong, a commit a frame early or late, a frame the program
missed, a scale chosen or encoded wrong; not an error too small to move
a sample by 1/256 of a pixel on the 64 x 48 screen, nor whether the
layers keep up with the board's memory at its size (gpu2d's own margin
tests measure that).

## The Linux driver for the GPU

A DRM driver for gpu2d is in [`sw/linux/gpu2d`](sw/linux/gpu2d/README.md),
**GPL-2.0-only OR MIT** (GPL terms for the kernel it is built into, MIT
for the repository's own; its uapi header is dual-licensed the same way):
one fixed RGB565 mode at the size `SIZE` reads; a primary plane and, with
the GPU's display layers, **two overlay planes** that scale (from just
over 0.5x up, 16.16 source rectangles), blend (the `alpha` property) and
filter (`SCALING_FILTER`), shown by the layers whenever more than the
primary is visible; buffers and the ring in the `display` region made
the device's DMA pool; commits through COMMIT completed from the FLIP
interrupt; VSYNC as vblank; the fbdev console; and three ioctls to submit
checked command buffers, wait on a fence (`EIO` after an engine error,
the engine then reset) and find a buffer's GPU address. Each decoder's
slots are placed from its own layout word (interface version 5).
`tools/rv64_soc_build.sh linux-gpu2d` builds a second kernel with it (the
fetched tree is never written), and `tests/rv64_soc_linux_gpu.rs` boots
that kernel on `rv64_soc_sim`, the GPU in the simulation, whose `/init`
draws through the ring, halts the engine on purpose and draws again after
the reset, flips through KMS, and shows two configurations of the
overlays through atomic commits.

**Run three times on 10 December 2026, and passed each time**: the
first two with the program without the engine error and the planes
(30 790 636 clocks both, before and after gpu2d's timing stages); the
third with them, on interface version 5 — the probe, DRM and fbdev
lines, the console's text on the display, `EIO` and the driver's line
naming error 3 at its ring offset, and the four frames A, B, C and D
equal to the reference's in every pixel, in 33.9 million clocks at 8 140
a second. Simulation only, at 64 x 48; the driver's README says what was
and was not tested. It uses the device tree as it is. *(This said
before: "and what the photo album would still need to run through the
planes (its decodes through the ring; not done)". Done since: below.)*

**A fourth time on 11 December 2026: passed**, after the ring moved to
the display region's last page (`ring at 0x81fff000`) and with the
driver's watchdog exercised for the first time: the kernel, given
`gpu2d_drv.hang_ms=100` on its command line (the default stays 2 s),
found a hang that the program makes within the driver's rules — a
Motion JPEG stream left in the decoder with its slots full, so that the
next DEC_START waits for ever — said `engine stuck at ring offset 0x60
for 200 ms; resetting`, WAIT returned `EIO` 171 ms after the hung
submission, and a decode after the reset reached its fence. A, B, C and
D as before, **37 529 914 clocks** (24 445 428 instructions, 4 466 s).
The driver's README, *What a submission may do* and *The runs*, has the
detail.

**OpenSBI's copy of the tree** is at `0x80F0_0000`:
`tools/rv64_soc_build.sh` builds every OpenSBI with `FW_PAYLOAD_FDT_ADDR`
(and `FW_JUMP_FDT_ADDR`) there, inside the memory the tree leaves Linux
(*The board's memory* above). Checked, with every firmware rebuilt
(`tools/rv64_soc_build.sh all` and `linux-gpu2d`) and on the tree with
the decoders' own layouts (`master` at `9f47fcfb`), each run printing
`Domain0 Next Arg1 : 0x0000000080f00000`:

| test | result | clocks | instructions |
|---|---|---|---|
| `opensbi_prints_its_banner` | passed: `Test payload running` | 7 422 264 | 6 228 149 |
| `linux_boots_to_init` | passed: `reticle init: hello`; `Memory: 14568K/32768K available` | 26 297 904 | 20 275 302 |
| `linux_shows_and_draws_through_the_gpu` | passed (above); `Memory: 14104K/32768K available` | 33 919 305 | 23 616 905 |

and before the decoders' layouts (`master` at `a973eaa9`, the tree's
MPEG-2 region at 5 760 KiB): OpenSBI the same 7 422 264 clocks; Linux
26 143 281 clocks, `Memory: 11400K/32768K available`; the GPU test
30 790 636. Both kernels' `_end` (`System.map`) is below `0x8060_0000` as
loaded at `0x8020_0000`.

**`linux_boots_to_init` again, 12 December 2026: passed**, on `master`
at `ba5f0d2c` (documentation commits only on top), after the tree's
`bootargs` gained `random.trust_cpu=off`: the kernel's command line
read `earlycon=sbi console=ttyS0,115200 random.trust_cpu=off`, `/init`
printed `reticle init: hello`, `Memory: 14568K/32768K available` as in
the table. **27 903 683 clocks and 20 769 370 instructions**, in 2 678 s
(10 418 clocks a second, alone on a machine at a load of about 10),
`VmHWM` 78 MB: **1 605 779 clocks more** than the table's 26 297 904.
The kernel and its `/init` were not rebuilt (the `Image` of 10 December;
the change is the boot ROM's tree), so the difference is the boot with
the option and whatever else changed in the core and the SoC since that
row, *not broken down*: whether it is the kernel no longer believing it
has entropy (and so taking another path through `random.c`) was not
traced.

### The photo album under Linux

**The album runs as a Linux program now**:
[`sw/linux/album/album.c`](sw/linux/album/album.c), `/init` of the
kernel `tools/rv64_soc_build.sh linux-album` builds, reads two JPEGs
from its initramfs, decodes each through the driver's SUBMIT
(DEC_START, DEC_WAIT, YUV_BLIT, DEC_RELEASE) into a dumb buffer of the
driver's pool at the reduced scale `sw/album.c` would choose (the
slots' size from the driver's new `GET_PARAM`), and shows them on the
two overlay planes, one atomic commit and its event a configuration:
zoomed, panned by sub-pixel steps, **crossfaded by plane alpha**, and
**scrolled by moving the CRTC rectangles**. Before that it has nine bad
decoder submissions refused and one stream the decoder itself refuses
(the 128 x 96 picture whole, larger than the simulation's 64 x 64 slots)
come back as `EIO`, the GPU reset, and the decodes after it run.

The driver now holds a submission's decoder commands to rules that keep
the slots its own (the decoder named must be set up; DEC_START a whole
stream in the display region, every doubleword its DMA reads; DEC_WAIT
only after a DEC_START in the same submission; no slot named; every
picture taken given back before the submission ends), recovers from a
decoder's refusal as from every engine error, and has a watchdog for a
ring that stops moving. What the rules protect and what they do not —
one client's decode from another's, video across submissions, a hang
(the watchdog: run since, in the drawing test above) — is in [its
README](sw/linux/gpu2d/README.md#what-a-submission-may-do).

**Run twice on 10 December 2026: passed both times**, `linux_shows_the_photo_album`
(`tests/rv64_soc_linux_gpu.rs`): the two pictures the GPU took within 3
of ffmpeg's averaged, both buffers equal to the reference's YUV_BLIT,
and **all 21 configurations on the pixel stream in order, each equal to
the reference renderer's layers in every pixel**; 32.7 million clocks
in 66 minutes. A commit took 46 200 to 75 431 clocks to its event (55 211
on average), so each configuration stayed up for 7 to 12 of the
simulation's 6 384-clock frames, not one. **On the board, by
arithmetic**: a frame is 1.67 million clocks at 100 MHz, so the worst
commit is 4.5 % of one and the album would keep up with the panel's 60
frames a second if the board's core, with no cache and SDRAM behind it,
is no more than about 22 times slower than the simulated one, whose RAM
answers in the clock — a factor not measured. The driver's README,
*The album under Linux*, has the console, the frames and the arithmetic.

**The display region on the board** turned out to be the limit, read in
the kernel's source while doing this: the DMA pool aligns each
allocation to its own size, so it holds three 720 x 1280 buffers (the
console's and the album's two pictures) only since the driver moved the
ring out of it, and a JPEG of at most 1 MiB beside them while it
decodes. Photographs of a few megabytes need 10 to 12 MiB of region,
2.7 to 4.7 MiB that Linux would give up (*arithmetic*; the driver's
README, *Device tree*).
