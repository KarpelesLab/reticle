# n64_pi — the Nintendo 64's Parallel Interface

The cartridge bus's side of the console: thirteen registers, the
processor's direct 32-bit access to the bus, and the DMA between the bus
and RDRAM — with what a console does when the RDRAM address is
misaligned or the length is odd, which is strange and which software and
test ROMs can see. It is step 3 of [`docs/n64.md`](../../../docs/n64.md).

It was written from the n64brew wiki's *Parallel Interface* page (which
its *Peripheral Interface* title redirects to) and its *Memory map*
page. **No emulator's source and no other core's source was read.**

**The misaligned and odd cases are the wiki's description, not a
measurement of this block against a console.** The wiki's page names a
public set of hardware dumps for exactly this, and they have not been
used; [Not verified](#not-verified) says what that leaves open.

## The bus is a port, not pins

The PI bus is sixteen bits wide, multiplexed with its address, and timed
by four registers per domain. None of that is here. A device on the bus
answers transactions:

```text
cart_req                 held, with the three below, until an edge sees cart_ready
cart_we                  1 = write
cart_addr[31:1]          the word's address on the PI bus
cart_wdata[15:0]
cart_ready, cart_rdata[15:0]
cart_none                with cart_ready, on a read: nothing is at this address
```

`cart_none` is how the open bus is done. The PI "has no way of knowing if
one or more devices are attached to the bus", and a read of nothing
returns what was last on the wires: "the 16-bit lowest part of the
address put on the bus". A device model cannot know what that was; the
PI does, so the device says "nothing here" and the PI supplies the
value.

A console built on this — [`examples/n64`](../../../examples/n64) — puts a
ROM image in SDRAM and an IS-Viewer behind this port. A board with a
real cartridge slot would put the bus's pins and its timing behind it,
and would then have a use for `LAT`, `PWD` and `RLS`.

## The registers

At `0460_0000` on the register port of `docs/n64.md` §3.2, mirrored
every 0x40 bytes (the *Memory map* page's mask is `0x001FFFC0`): only
the register number is decoded.

| Offset | Register | Held | Notes |
|---|---|---|---|
| 00 | `PI_DRAM_ADDR` | bits 23:1 | "bit 0 cannot be written and is fixed to zero" |
| 04 | `PI_CART_ADDR` | bits 31:1 | the same; "automatically updated by PI after any PI transfer (both DMA and direct I/O)" |
| 08 | `PI_RD_LEN` | — | a write starts RDRAM → bus; "Reading appears to always return `0x7F`" |
| 0C | `PI_WR_LEN` | — | a write starts bus → RDRAM; reads `0x7F`, or `0x7F` less the RDRAM misalignment after a transfer of fewer than 8 bytes |
| 10 | `PI_STATUS` | | read: DMA busy (0), I/O busy (1), DMA error (2), interrupt (3). Write: bit 0 "Reset DMA controller and stop any transfer being done", bit 1 clears the interrupt |
| 14, 18, 1C, 20 | `PI_BSD_DOM1_LAT`, `_PWD`, `_PGS`, `_RLS` | 8, 8, 4, 2 bits | |
| 24, 28, 2C, 30 | the same for domain 2 | | |

`irq` is `PI_STATUS` bit 3, a level, for [`n64_mi`](../n64_mi).

**DMA error is never set.** The wiki names the bit and does not say what
sets it.

**While a DMA is busy, a write to either address or either length is
dropped.** What a console does with one was not found in the wiki; this
is a choice. A write of `PI_STATUS` bit 0 stops a transfer at the end of
the block in hand, without the interrupt; the wiki says the bit stops
"any transfer being done" and not where.

## Direct access

The processor's reads and writes of cartridge space (`0500_0000` to
`1FBF_FFFF` and `1FD0_0000` to `7FFF_FFFF`) come in on `io_*`, one word
of [`vr4300`](../../cpu/vr4300)'s bus at a time.

* **A read is two bus reads**, at the address and two bytes on, upper
  half first.
* **The address is the access's own, down to bit 1.** The processor's
  bus carries a word's address; `io_odd` is the bit below it,
  `vr4300`'s `bus_lo[1]`, set by a halfword or a byte load in the second
  half of a word. With it set the two reads are two bytes further on,
  so a halfword load at an address ending in 2 returns the halfword
  after the one it asked for. That is not the wiki's: it is what
  n64-systemtest's `cart: Read16` and `cart: Read8` record of a console
  (`src/tests/cart_memory/mod.rs`), read as a statement of behaviour.
  **Checked** against the executor of `tests/n64`, which passes those
  two tests, by `tests/n64_lockstep.rs`. The open-bus value and
  `PI_CART_ADDR` are left as for the word's own address, which those
  tests do not measure; a write does not look at the bit.
* **A write is latched and the processor released at once.** "Making a
  write in this area will in fact just cause the PI to latch the value
  internally, and release the VR4300 immediately. The write will then
  happen in background ... reflected by the PI 'I/O busy' status bit."
* **Until that write is done**, "further writes are ignored, and reads
  (from any address) return the 32-bit value that is being written".
* **And for a while after it, here.** The bus behind this port is as
  fast as whatever answers it, and an SDRAM-backed cartridge answers a
  write in a few clocks: the word was gone before the processor could
  read it. A console's bus is slower, and n64-systemtest measures what
  that leaves: the word read back after a loop of 10, gone after one of
  110, gone after one read, and I/O busy clear after that read
  (`cart_memory/write.rs`: "Temp value decay", "Write32, Read32",
  "Write32, check PI.STATUS IOBUSY") **[T]**. So I/O busy stays set for
  `IO_HOLD` clocks after the bus writes are done, 256 by default —
  **chosen**, to fall between those two loops; a console's figure comes
  from the bus timing in `LAT`, `PWD` and `RLS`, which this block does
  not model. On `examples/n64` the ROM's loop of 10 puts its load 66
  clocks after the store when the code is in the caches and about 104
  when it is not, and the loop of 110 about 700 (**measured**,
  `a_word_written_to_the_cartridge_is_read_back_until_it_decays` in
  `tests/n64_console.rs`). It was 128 first, and the ROM on the console
  still failed the byte store's loop of 10 and the word's of 0: its own
  code, cold, is slower than that test's. (Why the word's loop of
  *0* failed at 128 was not traced: the code after the ROM's print, whose
  last write leaves I/O busy set, is a candidate.) A read in that time returns the word and ends it; a read
  while the bus writes are still going waits for them and does the
  same. Before it, the ROM's reads of the word were among the values
  `n64_systemtest_boots_in_lockstep` gave the executor: the RTL had
  read the cartridge's own word (`examples/n64/README.md`).
* `PI_CART_ADDR` is left four past the address either way.
* **Open bus**: a word nothing answers is the address's low sixteen bits
  in both halves — "a direct I/O 32-bit read from PI address
  `0x6666_DCBA` will return the value `0xDCBA_DCBA`".

A direct access that arrives while a DMA is running waits for the DMA.
The wiki does not say what a console does then; holding the processor
loses nothing, and it is a choice.

**One documented behaviour cannot be built on this processor's bus.**
The wiki's *Memory map* page describes a 16-bit read at an address
ending in 2 returning the 16 bits at that address plus two, because the
RCP ignores the access size and reads two words from the address *as
given*. `vr4300`'s bus gives a word-aligned address and no size, so the
PI never sees the 2: it reads the aligned word, which is what MIPS says
the processor should get and not what a console returns. Fixing it
means carrying the low address bits on the bus of `docs/n64.md` §3.1.

## DMA from the bus into RDRAM

Started by writing `PI_WR_LEN`: length minus one, from `PI_CART_ADDR` to
`PI_DRAM_ADDR`. The wiki describes "an internal 128 byte buffer" and a
process whose observable behaviour it says matches consoles; this block
is that process. Each of the following is a sentence or an example from
the wiki's "DMA Transfers" section, and the name of the place in
`tests/ip_n64_pi.rs` that asserts it:

| The wiki | Here |
|---|---|
| a block is "the smallest between the remaining length, the end of the current RDRAM page, and 128 bytes"; "RDRAM pages are 2 KiB" | the 0x147E0 example: a first block of 0x20 |
| "if the block size was odd ... one extra byte will be fetched", and in a block after the first "that byte is also written to RDRAM" | 129, 131, 255, 257 bytes write one more |
| the first block "is filled starting from the index matching the misalignment", so it holds 128 less the misalignment | 1024 bytes at misalignment 6: a first block of 122 |
| the first block is written "at the byte granularity", so "odd length transfers in the first block appear to work correctly" | 1, 3, 77, 125 bytes write exactly that |
| "if the first block reaches the end of the 128 byte buffer, the last 2 bytes of the buffer are always written back in full" | 127 bytes write 128; at misalignment 6, 121 are counted as 122. **And at a page's end likewise [T]**: a first block one byte short of the page's end writes that byte too |
| "the hardware is counting the block length starting from index 0 of the buffer, even though the first byte was actually placed at the index matching the misalignment" | 8 bytes at misalignment 6 write 2; of 122 the last 6 are not written, leaving a hole |
| ~~"RDRAM address register is always rounded up to the next 8 byte alignment at the end of the first block"~~, read here as the misalignment and the block together rounded up — **the ROM measures otherwise [T]**, below | `PI_DRAM_ADDR` after 8 bytes at misalignment 6 is 2 on, not 16 |
| a second length written continues from where the registers were left | `a_dma_continues_where_the_last_one_ended` |
| `PI_WR_LEN` reads `0x7F`, or after fewer than 8 bytes `0x7F` less the misalignment | `0x7B` after 6 bytes at misalignment 4 |

Words go into RDRAM through one port of
[`n64_rdram`](../../memory/n64_rdram), in bursts that end at every
sixteenth word of the console's memory, so that none crosses a 512-word
row. The last byte of an odd first block is a word written with one byte
enable.

**Two rules are n64-systemtest's and not the wiki's** (2026-12-04).
The ROM's "DMA CART -> RDRAM" tests (`cart_memory/dma.rs`) give, for
transfers its authors ran on a console, the bytes written and how far
each address register moved **[T]**; the executor of `tests/n64` was
fitted to them and passes all of them (`tests/n64/machine.rs`,
`pi_dma_to_rdram`). This block followed the wiki's reading instead, and
on the console those tests failed — seen in the lockstep run of the ROM
on the RTL as reads of `PI_DRAM_ADDR` and of the bytes the executor had
to be given (`examples/n64/README.md`, "How far a libdragon ROM gets").
Now:

* **After every block, `PI_DRAM_ADDR` is the block's eight-byte boundary
  plus the bytes it counts as written, rounded up to eight** — the extra
  byte of an odd block included, the misalignment not. An aligned
  transfer of 129 bytes leaves it 136 on, where the wiki's reading left
  130; 8 bytes at misalignment 6 leave it 2 on, at the next boundary,
  where the reading above left 16 on. The wiki's sentence is about the
  first block and says "rounded up"; which bytes are rounded it does not
  say, and the reading taken here was wrong.
* **When a first block was cut by the page's end inside its first eight
  bytes, the next block is short by the misalignment too** — the ROM's
  "end of page" cases at misalignments 2 and 6. Nothing in the wiki
  describes it, and nothing here explains it: it is fitted.

`dma_does_what_n64_systemtest_measures` transcribes the ROM's own
expected values for its "small sizes", "misaligned" and "misaligned,
end of page" cases, so the reference the RTL is compared with is held
to them too.

**Where the wiki's two statements meet, this is the reading taken.** It
says odd lengths up to 119 at misalignment 6 "work correctly" and also
that the block's end is counted from the buffer's index 0. Both are kept:
119 bytes at misalignment 6 writes buffer bytes 6 to 118 — the right
bytes, to the byte, and six fewer than asked. The wiki's own example of
8 bytes writing 2 is that rule; that it holds at 119 is an inference.

**During a DMA the open bus is the page's address.** "When reading
unmapped areas via DMA ... the address returned is the address of the
page being accessed ... repeated for all words read until page change."
The address is taken to be put on the bus at the start of each block and
at each boundary of 2^(PGS + 2) bytes, by the domain the address is in
(`0500_0000`–`05FF_FFFF` and `0800_0000`–`0FFF_FFFF` are domain 2).
That a new block puts a new address on the bus is an assumption.

## DMA from RDRAM to the bus

Started by writing `PI_RD_LEN`. The wiki: "only DMA write transfers
(PI -> RDRAM) have been analyzed in detail ... It is expected that read
transfers (RDRAM -> PI) behave in a similar way, though it's not been
fully tested yet."

So this is **chosen**: the same blocks of up to 128 bytes ending at an
RDRAM page, read from RDRAM in whole words and put on the bus in whole
words, an odd block with one byte more; no special first block; both
addresses advanced by the words moved. For an aligned transfer of even
length it cannot be far wrong. For anything else nothing says.

## What is not here

* **Timing.** `LAT`, `PWD` and `RLS` are registers with no effect, and
  `PGS` only decides when the open-bus address is renewed. A transfer
  takes as long as the device behind the port and the SDRAM take. A
  megabyte through `examples/n64`'s cartridge, which reads its SDRAM a
  word at a time, is 8.8 million clocks (that example's
  `the_stub_copies_a_megabyte`), 0.14 s at 62.5 MHz; a console's
  megabyte is a different number for different reasons.
* **RDRAM above 8 MiB.** `PI_DRAM_ADDR` is 24 bits and the console's
  memory port is 8 MiB: a DMA to an address with bit 23 set writes
  nothing and reads zeros.
* **The 16-bit read described above**, and anything else that needs the
  processor's low address bits or access size.
* **The iQue Player's registers**, at `40` and up.

## What the tests would and would not catch

`tests/ip_n64_pi.rs`: the block alone on the compiled simulator, between
a model of an `n64_rdram` port that checks the port's rules and a model
bus whose every word is a function of its address. Both answer after a
varying number of cycles.

| Test | Catches | Does not catch |
|---|---|---|
| `dma_does_what_the_wiki_says_a_console_does` | the block departing from the wiki's own worked examples, each asserted as the number the wiki gives | the wiki being wrong, or right and misread where it gives no example |
| `dma_matches_the_reference_at_every_misalignment_and_length` | any difference from a reference written from the same page and the ROM's two rules, over 2 528 transfers: four misalignments, every length to 140 and eighteen beyond to 640, at four distances from an RDRAM page's end — which bytes are written, their values, both addresses, the length's readback, the status | **the reading itself**: the reference and the RTL are one reader's. A wrong carry or block boundary shows; a wrong rule does not, except where the next test's cases reach |
| `dma_does_what_n64_systemtest_measures` | the bytes and both addresses departing from the ROM's expected values for 49 of its transfers (it looks 16 bytes either side, and so does this) | transfers the ROM does not make |
| `a_dma_continues_where_the_last_one_ended` | the registers not being left where the transfer ended | |
| `dma_out_of_rdram_puts_the_words_on_the_bus` | the words, their order, their addresses, the registers after | whether a console does the same for odd or misaligned ones |
| `a_read_asked_for_in_a_words_second_half_is_two_bytes_on` | `io_odd` ignored, applied to a write, or left set for the next read | whether two bytes on is what a console does: that is the lockstep test's, through the executor |
| `direct_access_reads_two_words_and_latches_a_write` | a read that is not two bus reads; a write that holds the processor; a read during it that is not the latch; a second write getting through; a read that leaves I/O busy set, or the word readable after it | |
| `a_written_word_stays_readable_for_a_while_and_then_goes` | I/O busy ending with the bus writes, or lasting much longer than `IO_HOLD`; the word not readable inside that time, or still readable after it | whether 256 clocks is a console's figure: it is not one |
| `an_open_bus_returns_the_address` | the open bus's value on a direct read, and on a DMA across page boundaries | when a console really renews the address |
| `the_registers_hold_what_the_wiki_says_they_hold` | widths, reset values, the mirror, the interrupt and its clear, a stopped DMA going on | where a console stops one |

Broken on purpose, all eight caught: no rule for 127; `PI_DRAM_ADDR` not
rounded; whole words always written; the open bus not renewed at a
page; no misalignment; a read during a write not the latch; later blocks
written to the byte; no RDRAM page. (That was against the wiki's
reading.) Since: the PI as it was before the ROM's two rules fails
both DMA comparisons and the wiki test; the block after a short first
one not shortened fails both comparisons; I/O busy ending with the bus
writes fails both direct-access tests.

## Not verified

* **Against a console.** The repository the wiki names,
  `rasky/n64_pi_dma_test`, holds "data dumps acquires on real hardware
  of DMA transfers with all possible misalignments (0, 2, 4, 6), all
  lengths from 1 to 384 bytes, and all distances from RDRAM page end
  from 0 to 128 bytes". That is the check this package wants and does
  not have: its licence has not been looked at and nothing of it is
  read here. Until a test reads those dumps, every claim above about a
  misaligned or odd transfer is the wiki's prose as one reader took it,
  but for the transfers n64-systemtest makes, which are that ROM's
  authors' measurements as its expected values record them.
* **RDRAM → bus** beyond an aligned, even transfer.
* **Anything on a board**, and anything about time.
