# A Linux-shaped RISC-V system from the IP library

An RV64 system on chip built to run the software a Linux machine boots
with: [`rv64imac`](../../ip/cpu/rv64imac) (RV64IMAC, M/S/U, Sv39),
[`riscv_clint`](../../ip/bus/riscv_clint),
[`riscv_plic`](../../ip/bus/riscv_plic) and
[`uart16550`](../../ip/bus/uart16550) from Reticle's IP library, a boot
ROM holding a reset stub and the device tree, and main memory behind two
ports. `rtl/rv64_soc.v` is the only HDL written for it.

[`tests/rv64_soc.rs`](../../tests/rv64_soc.rs) simulates it on Reticle's
compiled simulator. **What runs, what was measured and what is left is
in [How far it gets](#how-far-it-gets).**

## What is here

```text
examples/rv64_soc/
  reticle.proj         the project: four library packages by name
  rtl/rv64_soc.v       the SoC: core, boot ROM, decoders, CLINT, PLIC, UART
  sw/rv64_soc.dts      the device tree
  sw/bootrom.S         the reset stub; the compiled tree follows it
  sw/bootrom.hex       the two built, for $readmemh (generated, checked)
  sw/init.c            the whole user space: a static /init
  sw/linux.config      the kernel configuration, over allnoconfig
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
| `0x8000_0000` | RAM, 64 MiB (`RAM_ABITS` = 26) | the `ram_i_*` and `ram_d_*` ports |

The addresses are QEMU `virt`'s, chosen because they cost nothing and a
reader who knows that machine then knows this one. Only the addresses
are shared: nothing else of `virt` (no virtio, no test device, no RTC, no
flash) is here, and the root node does not claim to be `virt`.

Interrupts: `msip[0]` and `mtip[0]` are the core's `irq_software` and
`irq_timer`; PLIC context 0 (hart 0 in M) is `irq_external` and context
1 (hart 0 in S) is `irq_s_external`; the UART's `irq` is PLIC source 10,
which is UART0's line on `virt` too. The core's `mtime` input is the
CLINT's counter, which counts every clock (`TICK_DIV` = 1).

**Main memory is not in the RTL.** The SoC has two memory ports, one for
fetches and one for data, each with the core's request/ready handshake;
`tests/rv64_soc.rs` answers both from a 64 MiB vector in the clock they
ask. Two ports because both of the core's buses are busy in the same
clock, and a dual-ported memory needs no arbiter. A board whose memory
has one port needs an arbiter in front of it, which is not written; a
board also needs a memory controller, which the library has for SDRAM
and HyperRAM but not wired here. So this is a system to simulate, and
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

## Testing

```sh
cargo test --features ip,verilog,sim --test rv64_soc
```

| Test | Needs | What it shows |
|---|---|---|
| `the_project_resolves_and_elaborates` | — | the manifest builds from exactly the four library packages and `rtl/rv64_soc.v` |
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
access each — that is their own tests' job.
