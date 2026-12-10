# `sd_host`

An SD memory card host for a board whose microSD socket is wired for the
four-bit SD bus -- CLK, CMD, DAT[3:0], 3.3 V. It brings the card from
power-up to the transfer state and then gives out blocks as a stream of
bytes, a start block and a count at a time; with `WRITE = 1` it also
takes blocks in on a byte stream and writes them to the card. A read
serves a media file for a player or a ROM image for a console; a write
serves a save or a log back to the card.

**Nothing in this package has been run on a board, and no card has been
tried.** What is proved is what `tests/ip_sd_host.rs` checks in
simulation against a model of a card, and what the FPGA flow reports.
The model was written by the author of the host from the same reading of
the same document, so the two agreeing proves that reading *consistent*
and not that it is *right*; *Checked, and only quoted* says which
statement is which, and *Open* says what only a card can settle.

| module | what it is |
|---|---|
| `sd_host` | the package's `top`: identification, the read and (with `WRITE`) write commands, the two CRCs, the card clock, the limits |
| `sd_extent_reader` | a byte address and a length in front of it -- the read port `mp4_demux` has -- for one contiguous run of blocks, with a block cache |
| `sd_block` | a plain 512-byte block port (a request, then a byte stream each way) on `sd_host` with `WRITE = 1`, read and write; what a board puts between a generic block client and a card |

The source is the SD Association's *Physical Layer Simplified
Specification* (public, from sdcard.org behind a licence page). **The
section numbers here and in the sources are quoted from memory of
version 9 of it; the document was not open while this was written**,
because fetching it means accepting its licence and that was not this
work's to do. Nobody else's SD host or card model was read.

## The ports

```text
restart                     begin identification again; looked at while
                            ready or failed
ready                       the card is in the transfer state and no
                            request is in progress
failed                      identification failed, or a request failed and
                            the card could not be found again: err_code
                            says why, restart is the way out
card_hc, card_hs            the card is block addressed; high speed is on

cmd_valid, cmd_ready        a request, taken when both are high
cmd_lba[31:0]               its first block, of 512 bytes, whatever the card
cmd_count[CNT_W-1:0]        how many, at least one
cmd_write                   its direction (WRITE only): 0 read, 1 write

rd_data[7:0], rd_valid,     a read's bytes, 512 * cmd_count of them in order,
rd_ready, rd_last           rd_last with the last; all four registers but
                            rd_ready
wr_data[7:0], wr_valid,     a write's bytes (WRITE only), taken when both are
wr_ready                    high; a byte held back stops the card clock
done                        one cycle: the request is over
err_code[3:0]               0 if it went well; holds until the next request
err_cmd[5:0], err_resp      the command the error was raised on, and the
                            last 32 bits a response carried when it was

sd_clk                      to the card
sd_cmd_o, sd_cmd_oe,        CMD, through a three-state buffer the design
sd_cmd_i                    supplies
sd_dat_i[3:0]               DAT in
sd_dat_o[3:0], sd_dat_oe    DAT out for a write (WRITE only), through the
                            design's three-state buffers; sd_dat_oe is 0 and
                            the lines stay inputs at WRITE 0 and for a read
```

`WRITE` defaults to 0, where the write ports are ignored, `sd_dat_oe`
never rises, and the module is the read-only host it was before, FSM for
FSM. The read path and its 24 tests are unchanged by the addition.

`rd_ready` low with `rd_valid` high **stops the card clock**; that is
all the back-pressure there is, and the specification allows it (4.4: a
host may stop the clock at any time, and a card is not sending while it
is not clocked). No limit runs while the clock is stopped, since the
limits are counted in card clocks, so a client may hold a byte for as
long as it likes. A client that will never take a byte must still take
them: there is no abort.

The bytes of a block are given out as they arrive and its CRC16 comes
after them. So **a client must not act on the bytes of a request until
`done` says zero**; `sd_extent_reader` shows the one way to make that
painless (hold back the last byte).

The pins: `sd_clk`, `sd_cmd_o` and `sd_cmd_oe` are registers and
`sd_cmd_i` and `sd_dat_i` go to registers and nowhere else, so all of
them can sit in the pads. CMD and the four DAT lines need pull-ups (10
to 100 kilohms, by the specification's bus circuit); the card has one of
its own on DAT3 only. **DAT3 must be high when CMD0 is sent**, or the
card takes CMD0 as the request to enter SPI mode -- on a board with
pull-ups it is, and with none the FPGA's own pull-up on that pin must be
on.

### Parameters

| | default | |
|---|---|---|
| `CLK_HZ` | 50 000 000 | the system clock |
| `INIT_HZ`, `DS_HZ`, `HS_HZ` | 400 000, 25 000 000, 50 000 000 | the most the card clock may be in identification, at default speed and at high speed |
| `HIGH_SPEED` | 0 | 1 asks for high speed with CMD6 |
| `WRITE` | 0 | 1 builds the write path (CMD24/CMD25); 0 is read-only |
| `SAMPLE_DS`, `SAMPLE_HS` | 1, 0 | the sample point, below |
| `PWRUP_US` | 1 000 | clocks before CMD0, as a time; 74 at least |
| `ACMD41_MS`, `READ_MS`, `BUSY_MS` | 1 000, 100, 500 | the limits |
| `CNT_W` | 16 | bits of `cmd_count` |

### The card clock

`sd_clk` is a register that a divider toggles, so its period is
`2 * ceil(CLK_HZ / (2 * f))` cycles of `clk`: never faster than asked,
never faster than `clk / 2`, and slower than asked wherever `CLK_HZ` is
not an even multiple.

| `CLK_HZ` | identification | default speed | high speed |
|---|---|---|---|
| 50 MHz | 63 x 2 cycles, 396.8 kHz | 2 cycles, 25 MHz | 2 cycles, 25 MHz: nothing gained |
| 100 MHz | 125 x 2, 400 kHz | 4, 25 MHz | 2, 50 MHz |
| 166 MHz | 208 x 2, 399.0 kHz | 8, 20.75 MHz | 4, 41.5 MHz |

So a block of 512 bytes, which is 1 042 clocks, takes 42 us at 25 MHz
and 25 us at 41.5 MHz: 12 and 20 MB/s before the card's own access time,
which the specification lets be 100 ms and which is the larger number on
any real card.

### The sample point

The card's outputs go to a register every cycle. Which cycle's value is
used is `SAMPLE_DS` (`SAMPLE_HS` once high speed is on): the number of
cycles after the cycle that raises `sd_clk`, at most one card clock
period less one.

At default speed a card changes its outputs on the **falling** edge and
has them valid 14 ns later (6.6: t_ODLY). The default, 1, takes them
one cycle after the rising edge, which at 50 MHz is the cycle that
launches the falling edge: a whole 40 ns period after the edge that
launched the data, less the board's round trip, with a hold time that is
the round trip itself. At 100 and 166 MHz it leaves 30 ns.

At high speed a card changes them on the **rising** edge, valid 14 ns
after it and held 2.5 ns after the next (6.6). The window is narrow
and it is the board's: with a round trip of 5 to 8 ns through the two
pads, data launched by one rising edge is good from 19 to 22 ns after
the cycle that raised the clock until 7.5 to 10.5 ns after the cycle
that raises it next. At 166 MHz and its 24 ns period, `SAMPLE_HS = 0`
sits 2 to 5 ns inside that. **At 100 MHz and a 20 ns period neither 0
nor 1 is inside it by any margin**: high speed there wants an input
delay or a capture clock of another phase, which this package does not
have. These are sums over the specification's numbers and guessed pad
delays. **Nothing here measured a setup or a hold time**, and the
simulation cannot: its sample point is a cycle, and any cycle gives a
consistent stream of bits.

## What it sends, and from where

| step | what | section |
|---|---|---|
| power-up | `PWRUP_US` of clocks at `INIT_HZ` with CMD high, 74 at least | 6.4.1 |
| CMD0 | to the idle state; no response | 4.2.1 |
| CMD8 | `0x1AA`: 2.7-3.6 V and a pattern. No answer is a card from before version 2.00; an answer without the pattern is error 4 | 4.2.2, 4.3.13 |
| CMD55, ACMD41 | `HCS` if CMD8 was answered, the window 3.2-3.4 V, again until the card says it has powered up or `ACMD41_MS` has gone. Its answer has the capacity bit `CCS` | 4.2.3 |
| CMD2, CMD3 | the card's identification (discarded) and its address | 4.2.3 |
| | *the clock goes to `DS_HZ`* | 4.2.1 |
| CMD7 | select: the transfer state. Busy may follow | 4.3 |
| CMD55, ACMD6 | four data lines | 4.3.1 |
| CMD16 | 512, to a standard-capacity card only; the others have no other length | 4.3.2 |
| CMD6 | with `HIGH_SPEED`: set function 1 of group 1. The 512-bit status comes back as a data block; bits 379-376 say 1 if it was taken. Eight clocks, then `HS_HZ` and the high-speed sample point, then a CMD13 as the first command at the new timing | 4.3.10 |
| CMD17 | one block. The argument is the block number for a high-capacity card and the byte offset for a standard-capacity one | 4.3.3, 4.3.14 |
| CMD18, CMD12 | several: the card sends until it is stopped. Busy may follow CMD12 | 4.3.3 |
| CMD24 | one block written (`WRITE`). After the response the host drives the block on DAT, then reads the CRC-status token and waits out busy | 4.3.4 |
| CMD25, CMD12 | several written (`WRITE`): block after block, then CMD12 stops it. Busy follows each block and CMD12 | 4.3.4 |
| CMD13 | the card status, after a failed request and after CMD6 | 4.10.1 |

A command is 48 bits, changed on the falling edge: start, direction,
index, argument, CRC7, end (4.7.2). A response is looked for from two
clocks after it for 127 clocks (4.12.4 gives 64 as the most); it is 48
bits, or 136 for CMD2. Its CRC7 is checked, except for ACMD41's, which
has none (4.9.4), and CMD2's covers its 120 bits of content and not its
first eight (4.9.3). The index it echoes, its direction bit and its end
bit are checked. Eight clocks follow every response before anything
else (4.12.4: N_RC, N_CC).

A data block is looked for **from the end of the command, not of the
response**: 4.12.2 counts the access time from the command's end bit, so
a card may start its block while it is still answering, and the two are
received by two machines that run at once. A block is a start bit on
every line, 1 024 nibbles high first with DAT3 the high bit, sixteen CRC
bits a line, an end bit (3.6.1, 4.5). All four CRC16s and all four end
bits are checked.

Writing a block (`WRITE`) is the same shape the other way. After the
card answers CMD24 or CMD25 the host drives the block out on DAT in that
shape -- a start bit, the 1 024 nibbles, the CRC16 of each line built
from the nibbles with the same generator the read path checks with, an
end bit -- then lets go of the lines and reads the card's **CRC-status
token** on DAT0: a start bit, three status bits, an end bit, where
`010` accepts the block and `101` is a CRC error (4.3.4, 4.6.2.2). The
card then holds DAT0 low while it programs the block; the host waits that
out, bounded by `BUSY_MS`. A write client's `wr_ready` is held low -- and
the card clock stopped -- whenever the host owes a byte it has not been
given, the mirror of a read client's back-pressure.

### What ends a request

| `err_code` | | raised on |
|---|---|---|
| 0 | nothing | |
| 1 | no response within 127 clocks | any command |
| 2 | a response's CRC7 is wrong | any but ACMD41 |
| 3 | a response echoes another index, or its direction or end bit is wrong | any |
| 4 | CMD8's answer is not `0x1AA` | CMD8 |
| 5 | the card did not power up within `ACMD41_MS` | ACMD41 |
| 6 | the card's voltage window has no 3.2-3.4 V | ACMD41 |
| 7 | the card status has an error bit set (31 to 19, or 16; a locked card is bit 25); `err_resp` is the status | CMD3, CMD7, CMD55, ACMD6, CMD16, CMD6, CMD13, CMD17, CMD18, CMD12 |
| 8 | no start bit of a data block within `READ_MS` | CMD17, CMD18, CMD6 |
| 9 | a data block's CRC16 is wrong on some line | the same |
| 10 | a data block's end bit is low on some line | the same |
| 11 | DAT0 held low for `BUSY_MS` | CMD7, CMD12, CMD24, CMD25 |
| 12 | the request is for no blocks, or for a block past 2^23 of a standard-capacity card; nothing was sent | |
| 13 | the card answered CMD13 from another state than transfer | CMD13 |
| 14 | a written block's CRC-status token was not `010` (a CRC error or a write error) | CMD24, CMD25 |
| 15 | no CRC-status token within `BUSY_MS` after a written block | CMD24, CMD25 |

A write that ends with 14 or 15, or whose busy never clears (11), is
recovered exactly as a read's error is: CMD12 then CMD13, and `ready`
again if the card is found in the transfer state, else `failed`.

Two things that look like errors and are not. CMD55's status is not
looked at during identification, because a card that did not know CMD8
reports that ILLEGAL_COMMAND there (4.10.1: the bit comes one command
late). And OUT_OF_RANGE in CMD12's status is ignored, because a card may
raise it after a read that ended on its last block (4.3.3).

During identification an error is `failed`. During a request it is
`done` with the code, and then the host **finds the card again**: CMD12
whatever the card was doing (a card that was not sending does not answer
it, and that is expected), then CMD13. If CMD13 is answered from the
transfer state the host is `ready` again; if not, `failed`. A CMD12 that
itself failed is sent once more, since a card that did not hear it is
still sending. Nothing is retried beyond that: the client knows better
than the host whether a read is worth repeating.

## `sd_extent_reader`, and `mp4_demux`

`mp4_demux` reads its file through `rd_req` / `rd_addr` / `rd_len` /
`rd_ack`, then `rd_len` bytes: a byte address, any length, and it seeks
-- some two hundred reads of one to eight bytes for a small file's
tables, in a dozen places, between the samples. `sd_host` reads whole
blocks. `sd_extent_reader` is the adapter, and its client side is that
port, signal for signal:

```text
base_lba[31:0]              the first block of the file on the card
invalidate                  empty the cache (a changed card)
rd_req, rd_addr, rd_len,    as mp4_demux has them; rd_ack comes the
rd_ack, rd_data, rd_valid,  cycle after the request is seen
rd_ready, rd_err
h_*                         to sd_host: cmd_valid, cmd_ready, cmd_lba,
                            cmd_count, rd_data, rd_valid, rd_ready, done,
                            err_code, failed
```

A request of at most `SMALL` (16) bytes that lies inside one block goes
through a cache of `2**CACHE_BITS` (16) blocks, direct mapped on the low
bits of the block number: a block that is there costs the card nothing,
one that is not is read whole with CMD17, checked, and kept. Anything
else is streamed with one command for the blocks it touches, the bytes
outside the range dropped, and **the last byte held until the host's
`done`**: `rd_err` therefore comes in place of bytes still owed and never
after the last one, which is where `mp4_demux` looks for it. With that,
`mp4_demux` reads `ff_tail` and `ff_head` of its own corpus off the
model card and gives the samples its model gives: 229 and 234 requests
become 42 and 43 reads of the card.

What it is not:

* **A file system.** No FAT, no exFAT, no partition table. Something
  else -- the board's microcontroller -- finds the file and hands over
  where it starts.
* **An extent list.** One `base_lba`: the file must lie on the card in
  one piece. A fragmented file needs, in front of this, a table of
  (file offset, first block, length) and a request split where it
  crosses from one run to the next; that table and that split are what
  is missing, and nothing else is.
* **A bound.** It does not know the file's length; `mp4_demux` never
  asks past `cfg_size`.

## `sd_block`

A board that wants to hang a plain block device off an SD card -- a
client that says "read (or write) these blocks" and streams the bytes --
puts `sd_block` between the two. Its slave side is the generic block
port: `blk_req` with `blk_lba`, `blk_count` and `blk_write` held until
`blk_ack`, then a byte stream each way (`blk_rdata`/`blk_rvalid`/
`blk_rready` for a read, `blk_wdata`/`blk_wvalid`/`blk_wready` for a
write), and `blk_done` one cycle at the end with `blk_err`. Its other
side is an `sd_host` with `WRITE = 1` and the card pins out for the
board's pads. It does the identification by itself after reset (`ready`)
and maps a request straight onto `cmd_*`, the byte streams onto the
host's, and `blk_err` onto a non-zero `err_code` or `failed`; the
clock-stopping back-pressure reaches the client unchanged. It does not
retry, place a block or parse a file system -- the LBA is the card's.
This is what backs `examples/n64`'s `n64_blkdev` block device with a
real card; `tests/n64_blkdev.rs` drives the whole stack and round-trips
a DIR=1 write through it.

## What is not provided

* **Writing beyond single and multiple block.** `WRITE = 1` gives CMD24
  and CMD25 (closed by CMD12), the DAT transmit path, the CRC16 of each
  line, the CRC-status token and the busy wait. There is still no
  **erase** (CMD32-38), no **pre-erase** count (ACMD23), no
  **reliable-write** or write-protect, and **no partial-block write**:
  a block is 512 bytes, whole. At `WRITE = 0` none of it is built.
* **SPI mode.** Not cheap enough to be a fallback: other framing, other
  responses, tokens in place of start bits, and a second set of pins'
  meanings. A socket wired for SPI only cannot use this host.
* **1.8 V signalling** and every UHS mode; **SDUC** (above 2 TB); the
  **one-bit** data mode; **MMC** and eMMC.
* The **CID and CSD**. The card's capacity is not read: a request past
  its end comes back as error 7 with OUT_OF_RANGE, from the card.
* **Card detect.** `restart` is the design's to pulse.
* **Retries**, an **abort**, a **32-bit word** stream.

## Checked, and only quoted

"Checked by the model" below means: the model enforces it on the host,
or does it to the host, in a test that fails if the host is changed.
Every such statement is still a reading of the specification by one
author, in both places.

| statement | section | |
|---|---|---|
| CRC7 and CRC16 are x^7+x^3+1 and x^16+x^12+x^5+1, most significant bit first, from zero | 4.5 | **checked against answers that are not the author's**: the command frames `40 00 00 00 00 95`, `48 00 00 01 AA 87`, `77 .. 65`, `69 40 .. 77`, and 0x7FA1 for 512 bytes of 0xFF |
| 74 clocks before the first command | 6.4.1 | checked by the model |
| 400 kHz in identification, 25 MHz after CMD3, 50 MHz after the switch | 4.2.1, 6.6 | checked by the model, every period, at 100 and 166 MHz too |
| the command frame; eight clocks between frames | 4.7.2, 4.12.4 | checked by the model |
| the order CMD0, CMD8, ACMD41, CMD2, CMD3, CMD7, ACMD6 and the states each is legal in | 4.2.3, 4.8 | checked by the model |
| a high-capacity card stays busy without `HCS` | 4.2.3 | checked by the model, and by a host with `HCS` taken out |
| a card that does not know CMD8 is a version 1 card, and reports ILLEGAL_COMMAND one command late | 4.2.2, 4.10.1 | checked by the model |
| byte addresses for standard capacity, block numbers for high | 4.3.14 | checked by the model, and by a host with the shift taken out |
| the data block's shape on four lines, and one CRC16 a line | 3.6.1, 4.5 | checked by the model; **the nibble order and which line is the high bit are one reading** |
| a written block has the same shape, the host building the CRC16 of each line | 4.3.4, 4.5 | **checked**: the model receives the block the host drives and holds its CRC16 to zero, then the bytes are read back and compared |
| the CRC-status token is a start bit, three bits, an end bit, `010` accepting | 4.3.4, 4.6.2.2 | checked by the model; **the token bits and that `010` is the accept code are one reading** |
| the card holds DAT0 low (busy) while it programs a written block | 4.6.2 | checked by the model; the limit is `BUSY_MS` |
| data may start before the response ends | 4.12.2 | the host tolerates both; quoted |
| R2's CRC7 covers the 120 bits of content only | 4.9.3 | quoted; model and host agree |
| R6 carries status bits 23, 22, 19 in bits 15-13 | 4.9.5 | quoted; model and host agree |
| the switch status: bits 379-376 are group 1's result, 0xF is refusal; timing changes within eight clocks | 4.3.10 | quoted; model and host agree |
| a card changes its outputs on the falling edge at default speed and the rising one at high speed | 6.6 | the model does both; **the timing numbers are quoted and nothing measured them** |
| OUT_OF_RANGE may be set in CMD12's status after the last block | 4.3.3 | quoted |
| the read access time is at most 100 ms; busy at most 500 ms | 4.6.2 | quoted; the limits are parameters |
| a host may stop the clock at any time | 4.4 | quoted. **This is what the back-pressure rests on** |
| the status error bits are 31-19 and 16 | 4.10.1 | quoted |
| the voltage window bits 20 and 21 are 3.2-3.3 and 3.3-3.4 V | 5.1 | quoted |

## The tests

`cargo test --test ip_sd_host`: 31 tests, some ten seconds. The first
24 are the read-only host and are unchanged; the seven below exercise
the write path (`WRITE = 1`).

| test | asserts | would not catch |
|---|---|---|
| `the_model_knows_its_crcs` | the model's CRC7 and CRC16 give the published answers; a block taken apart again has a zero remainder on each line | a CRC that is right and applied to the wrong bits by both sides |
| `the_model_takes_a_legal_session`, `the_model_catches_a_wrong_host` | driven by hand, the model accepts a legal session through high speed, and objects to each of twelve wrong things once | a rule the model does not have |
| `a_high_capacity_card_is_identified_and_read` | the commands of identification, in order, with their arguments; one block, the card's last block, five blocks; CMD17 against CMD18 and CMD12 | |
| `a_standard_capacity_card_is_addressed_in_bytes` | version 1 and 2 cards: `HCS`, CMD16, byte addresses, a block past 2^23 refused without a command | a card with a block length other than 512 by default |
| `a_slow_card_is_waited_for_and_a_dead_one_is_not` | 21 rounds of ACMD41 with the latest legal responses; error 5 at the limit; error 6; no card is error 1 on CMD55; `restart` | |
| `a_wrong_response_stops_identification_with_its_code` | each command unanswered, each CRC7 wrong, a wrong index, a low end bit, a status error, CMD8's echo, busy for ever: the code and the command | a wrong bit the CRC7 does not see |
| `the_ocr_has_no_crc_and_is_not_held_to_one` | a host that checked R3's CRC bits would fail here | |
| `a_wrong_block_is_reported_and_the_next_read_works` | one bit wrong on each line, in the data, the CRC and the end bit, in a single read and in the third block of five: the code, the bytes given, CMD12, and two good reads after | |
| `a_read_that_never_starts_ends_at_the_limit` | error 8; a block just inside the limit is taken | the limit in seconds: it is counted in clocks here |
| `a_wrong_response_to_a_read_is_reported_and_the_next_read_works` | a read command unanswered, with a wrong CRC7, with a status error; CMD12 unheard (sent again) and answered with an error | |
| `a_read_past_the_end_is_the_cards_error` | the card's OUT_OF_RANGE is error 7; on CMD12 it is ignored; a read off the end stops at the limit | |
| `a_card_that_stays_busy_or_goes_away_does_not_hang_the_host` | busy waited out; busy for ever is error 11; a card pulled out mid-block ends the request and is `failed`; another kind of card is found by `restart` | |
| `a_slow_client_stops_the_clock_and_loses_nothing` | five sample points and line delays, clients ready 7 to 100 % of the time: every byte, and the clock never rises with a byte waiting | whether a real card minds its clock stopping |
| `a_client_that_stops_altogether_stops_the_card_and_nothing_else` | 50 000 cycles with nothing taken: no clock, no limit expires, the read then completes | |
| `data_may_start_before_the_response_ends` | a block that starts two clocks after the command, and 700 clocks between blocks | |
| `high_speed_is_asked_for_and_used_when_granted` | granted (the card's timing changing 0, 3 and 8 clocks after the status), refused, a card without CMD6, the status bad or missing | **anything about the high-speed sample point** |
| `the_clock_is_never_faster_than_asked` | at 100 and 166 MHz the shortest period in each mode is 250, 4, 2 and 416, 8, 4 cycles | |
| `a_deliberate_fault_is_caught` | seven hosts with one thing wrong each -- either polynomial, the divider's rounding, the gap, the byte address, the stall, `HCS` -- are each noticed | a fault outside those seven |
| `the_reader_gives_any_range_of_the_extent` | 67 ranges at every alignment, to a client that stalls | |
| `the_reader_asks_the_card_for_what_a_request_needs_and_no_more` | which reads cost a card command and which block each asks for: hits, misses, a replaced set, long reads, `invalidate` | |
| `the_reader_says_rd_err_before_the_last_byte_of_a_bad_read` | a bad block is not cached and not given; a streamed read's error comes in place of its last byte; no card is `rd_err` at once | |
| `mp4_demux_reads_a_file_off_the_card` | the demultiplexer, this reader and this host, on two files of its corpus: every sample as its model has it | a file in more than one piece |
| `the_model_takes_a_write` | the model, by hand, accepts a good written block with `010` and reports a wrong CRC with `101` | a rule the model does not have |
| `a_single_block_write_lands_and_reads_back` | CMD24, no CMD12; the bytes land on the model card and a read returns them | |
| `a_multi_block_write_is_cmd25_closed_by_cmd12` | three blocks are CMD25 then CMD12; all three land and read back | |
| `a_standard_capacity_card_is_written_in_bytes` | CMD25's argument is the byte address on an SDSC card, as a read's is | |
| `a_rejected_write_is_reported_and_the_host_recovers` | a `101` token is error 14, the host recovers to the transfer state, and the next write works | |
| `write_busy_is_waited_out_and_a_stuck_card_is_bounded` | a long busy is waited out; one that never clears is error 11, bounded by `BUSY_MS` | the limit in seconds: it is in clocks |
| `a_write_client_that_stalls_the_stream_loses_nothing` | a client that withholds its bytes stops the card clock; every byte still lands | whether a real card minds its clock stopping mid-block |

What none of them catches: a misreading the model and the host share; a
card that departs from the specification, as cards do; anything
analogue.

## Resources

`reticle fpga <files> --top <module> --device xc7a100t-fgg484
--speed-grade 2 --report`, each module as the top of its own design at
its default parameters:

| | `sd_host` | `sd_extent_reader` |
|---|---|---|
| LUT6 | 799 (1.3 % of the part's 63 400) | 381 |
| flip-flops | 321 (310 `FDCE`, 11 `FDPE`) | 179 (160 `FDCE`, 19 `FDRE`) |
| `CARRY4` | 17 | 42 |
| block RAM | none | 2 `RAMB36E1`: the sixteen cached blocks |
| distributed RAM | none | 19 `RAM32X1S`: their tags |
| logic depth | 5 lookup tables | 4 |

With `HIGH_SPEED = 1` the host is 798 LUT6: the switch is there either
way and the parameter only decides whether it is reached. The host is
not small for what it does. Its registers are the four CRC16s, the
40-bit command shifter, the block number, the 25-bit limit counter and
the 32 bits of `err_resp`; nothing was done to make it smaller.

## Timing

`testdata/ip/sd_host_fpga.v` wires the two as a design does, at
`CLK_HZ = 166000000` and `HIGH_SPEED = 1`, with the card's pins as a
board has them (CMD through an `IOBUF`) and a register between every
other port and its pin; `testdata/ip/sd_host_fpga.xdc` puts its 32 pins
in banks 34 and 35 and asks for 6 ns:

```sh
reticle fpga ip/memory/sd_host/rtl/*.v testdata/ip/sd_host_fpga.v \
    --top sd_host_fpga --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/sd_host_fpga.xdc --timing-driven \
    --bitstream /tmp/sd/t.bit --output-dir /tmp/sd
```

| `--place-seed` | routed estimate | bitstream decoded back |
|---|---|---|
| 1 (the default) | **4.75 ns** | 74 948 bits, none unexplained |
| 2 | **5.39 ns** | 78 912 bits, none unexplained |
| 3 | **4.69 ns** | 76 738 bits, none unexplained |

**166 MHz closes in the estimate**, with 0.6 ns to spare in the worst of
three placements. In each build all 2 250 signals routed, every set bit
decoded back through the database with none unexplained, and the
interconnect the bits select is exactly what the router chose. The whole
harness is 1 247 LUT6, 590 flip-flops, 62 `CARRY4` and the two block
RAMs. This is the flow's delay model, fitted to Vivado's timer, and not
a measurement on a part; and it is the timing of the logic between
registers -- **the card's pins were given no input or output delay
constraint**, so it says nothing about *The sample point* above.

## Open

Only a card can settle these, and none has been tried:

* whether the reading of the specification here is the one cards have;
  in particular the nibble order on the data lines, the position of the
  switch status's result, and R2's CRC;
* the sample points, on the board's traces, at each clock -- and
  whether high speed can be captured at all without an input delay;
* cards that need longer than the specification's limits, which are
  said to exist;
* whether any card minds a clock that stops in the middle of a block for
  as long as a client likes;
* for the write path, whether the CRC-status token's bits and its `010`
  accept code are as read here, and whether real cards' busy stays inside
  `BUSY_MS` -- nothing on a part has written a block.
