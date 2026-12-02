# n64_mi — the Nintendo 64's MIPS Interface

Four registers: the mode, the hardware version, the six interrupt flags
and their masks. It is the smallest block of the console
[`docs/n64.md`](../../../docs/n64.md) plans, and a package of its own so
that the one thing every other block depends on — how an interrupt
reaches the processor — has an owner and a test.

It was written from the n64brew wiki's *MIPS Interface* page. **No
emulator's source and no other core's source was read.**

## The registers

At `0430_0000`, on the register port of `docs/n64.md` §3.2. "Accesses
beyond `0x0430 0010` are mirrored, so only the least significant four
bits are taken into account for address decoding" — so only the
register number is decoded.

| Offset | Register | Read | Write |
|---|---|---|---|
| 00 | `MI_MODE` | RepeatCount in 6:0, Repeat in 7, EBus in 8, Upper in 9 | RepeatCount in 6:0; clear and set Repeat in 7 and 8, EBus in 9 and 10, Upper in 12 and 13; bit 11 clears the RDP's interrupt |
| 04 | `MI_VERSION` | `0x0202_0102` | nothing |
| 08 | `MI_INTERRUPT` | SP, SI, AI, VI, PI, DP in bits 0 to 5 | nothing |
| 0C | `MI_MASK` | the six masks, in the same bits | for flag *n*, bit 2*n* clears its mask and bit 2*n* + 1 sets it |

"When writing 1's to both Set and Clear bits in a pair at the same time
results in no effect, the previous state is preserved": so here, for
all nine pairs.

`MI_VERSION` is the value the wiki says most consoles report. It also
lists others seen on other machines; this is not a parameter because
nothing has needed it to be.

## Who holds a flag

**Not this block.** Each of the six is a level on `irq_in`, held by the
block that raised it until software clears it *at that block*: a write
of `PI_STATUS` clears the PI's, a write of `VI_V_CURRENT` the VI's, and
so on. `MI_INTERRUPT` reads the six levels as they stand, masked or not
("disabling an interrupt does not prevent the interrupt to be raised in
MI_INTERRUPT").

`cpu_irq` is high while any flag whose mask is set is high, and goes to
the processor's Int0. It is combinational in the flags and the masks,
which is what makes the wiki's "if a mask is enabled while the
respective interrupt is already set in MI_INTERRUPT, the interrupt is
signaled to the CPU right away" true here without a rule of its own.

The one flag cleared *from* here is the RDP's: `dp_clear` pulses for a
cycle on a write of `MI_MODE` with bit 11 set, and the RDP, when there
is one, drops its level on it.

`docs/n64.md` §3.2 gives every register port an `irq` output "level, to
n64_mi"; this is the other end of those six wires, in the order of the
register's bits.

## What the mode bits do: nothing

They are held and read back. On the console they change how the
processor's accesses reach RDRAM:

* **Repeat** ("init mode") makes one write to RDRAM repeat its pattern
  over up to 128 bytes, and clears itself after that write. Nintendo's
  IPL3 uses it once while initialising RDRAM, and the wiki describes it
  as a fast memset.
* **EBus** puts the ninth bits of RDRAM on the processor's bus.
* **Upper** ("RDRAM register mode") shifts a word into the upper half of
  the RDRAM bus, for the Rambus devices' own registers.

None of those paths exists between this block and
[`n64_rdram`](../../memory/n64_rdram): the processor's bridge there
knows nothing of them, the ninth bits are not stored, and there are no
Rambus devices. **Repeat does not clear itself**, because nothing tells
this block that an RDRAM write happened. Software that sets a mode and
reads it back sees what it wrote; software that relies on what the mode
*does* — a memset by repeat mode — gets one ordinary write.

## What the tests would and would not catch

`tests/ip_n64_mi.rs`, the block alone on the compiled simulator.

| Test | Catches | Does not catch |
|---|---|---|
| `the_registers_read_what_the_wiki_says` | a wrong reset value or version, a version that can be written, a missing mirror | |
| `mode_bits_are_set_and_cleared_in_pairs` | a set or clear bit on the wrong flag, both-at-once changing something, the RDP's clear on the wrong bit or lasting more than a cycle | anything about what the modes do |
| `masks_gate_the_six_interrupts` | a mask on the wrong flag, a flag hidden from `MI_INTERRUPT` by its mask, `cpu_irq` not following flag AND mask at once | |

Broken on purpose, each caught: the mask ignored; the RDP's clear moved
to bit 12; a mask's set bit made to win when both are written (which the
first version of the test did not catch, and now does).

One reader wrote the RTL and the tests from one page. A bit number
misread from the wiki is wrong in both and passes. What stands behind
the page is the wiki's own sources, not anything measured here.

The console's own test adds one thing these cannot: in
`a_program_copies_a_block_by_pi_dma_and_checks_it` a real flag from a
real block goes through the mask into the processor's `Cause`, and the
program waits on that bit.
