# n64_ai — the Nintendo 64's Audio Interface

Six registers and a DMA: 16-bit stereo samples read out of RDRAM at the
rate software sets, one buffer playing and one waiting, and an interrupt
when a buffer starts. It is part of step 5 of
[`docs/n64.md`](../../../docs/n64.md).

It was written from the n64brew wiki's *Audio Interface* page. **No
emulator's source and no other core's source was read**, and nothing
here has been heard.

## What it gives a board

| Signal | |
|---|---|
| `aud_valid` | high for one `clk` cycle with each sample |
| `aud_l`, `aud_r` | the sample, sixteen bits a channel, two's complement; they hold until the next |

A sample comes every `AI_DACRATE + 1` pulses of `vclk_en`, the console's
video clock — "the sample rate is the Video clock, divided by one more
than this number", 1 103 giving 44.1 kHz on an NTSC console — while the
DMA is enabled and a buffer is playing. The strobe follows the sample
period by however long RDRAM takes to answer, a few tens of cycles, so
it jitters by that much and does not drift.

**With nothing playing there is no strobe**, and the outputs hold the
last sample. That is not silence: a board that wants silence watches for
the strobes to stop. The wiki says "the DMA is directly connected to the
DAC" and not what the DAC is given between buffers.

## The registers

At `0450_0000` on the register port of `docs/n64.md` §3.2, mirrored
every 0x20 bytes.

| Offset | Register | Write | Read |
|---|---|---|---|
| 00 | `AI_DRAM_ADDR` | bits 23:3 | as `AI_LENGTH` |
| 04 | `AI_LENGTH` | bits 17:3: gives the buffer at `AI_DRAM_ADDR` to the DMA | "the number of bytes remaining" of the buffer playing |
| 08 | `AI_CONTROL` | bit 0 enables the DMA | as `AI_LENGTH` |
| 0C | `AI_STATUS` | anything: clears the interrupt | `FULL` in bits 31 and 0, `BUSY` in 30, `ENABLED` in 25, and ones in 24 and 20, where the wiki's table has ones |
| 10 | `AI_DACRATE` | 14 bits | as `AI_LENGTH` |
| 14 | `AI_BITRATE` | 4 bits, held | as `AI_LENGTH` |

"The register is write-only. Reading it returns a mirror of AI_LENGTH"
is the wiki's for each of the four.

## One playing, one waiting

* A length written while nothing plays starts that buffer, and `BUSY`
  is set.
* Written while one plays, it waits: `FULL` is set, and it starts when
  the one playing gives its last sample.
* Written while one waits, it is dropped.
* **The interrupt is raised whenever a buffer starts** — "the AI IRQ is
  triggered when a DMA transfer *starts*, not when it ends" — so
  software queues the next buffer while this one plays.
* A buffer given while the DMA is disabled is held, `BUSY`, until it is
  enabled.

A sample is four bytes, left then right, each big-endian, read through
one port of [`n64_rdram`](../../memory/n64_rdram) as one two-word burst.

## What is not done

* **The serial DAC.** `AI_BITRATE` is held and unused, and
  `AI_STATUS`'s `COUNT`, word clock and bit clock read zero. The wiki
  says `COUNT` "always ticks unless AI_BITRATE is 0"; here a sample
  period is counted whatever `AI_BITRATE` is.
* **The delayed carry.** On the part, a buffer ending exactly at an
  8 KiB boundary makes the next one play from 0x2000 further on, and
  libdragon works round it. Not imitated: software's workaround is
  harmless here, and software that relied on the bug would be wrong.
* **A length of zero** is dropped. What the part does with one was not
  found.
* **A buffer above 8 MiB** wraps into the console's memory.

## What the tests would and would not catch

`tests/ip_n64_ai.rs`, the block alone on the compiled simulator against
a model of an RDRAM port whose memory is a function of the address.

| Test | Catches | Does not catch |
|---|---|---|
| `a_buffer_plays_at_the_rate_dacrate_sets` | a sample from the wrong address, the channels exchanged, a period one clock wrong over 64 samples, the interrupt at the end instead of the start, the remaining length | |
| `one_buffer_waits_while_one_plays` | `FULL`, a third buffer accepted or replacing the second, a sample lost or repeated where the two join, no interrupt for the second | |
| `nothing_plays_until_the_dma_is_enabled` | playing while disabled; the outputs not holding | |
| `the_registers_read_as_the_wiki_says` | the mirrors of `AI_LENGTH`, the fixed bits, a zero length queuing | whether the fixed bits are a console's: the wiki's table is the source |

Broken on purpose, each caught: left given as right; the period a clock
short (only after the test's buffer was made long enough for one clock
in forty to show); no interrupt for the waiting buffer; a third buffer
replacing the second; playing while disabled; the length reading zero.

One reader wrote the RTL and the tests from one page.

## Resources

On the XC7A100T at grade 2, alone: 213 LUT6, 196 flip-flops.
