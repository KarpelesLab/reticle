# n64_rdram — the Nintendo 64's RDRAM, on SDRAM, and the RI registers

Each client has one port to the console's memory. The arbiter shares
one [`sdram_burst`](../sdram_burst) port among these clients by priority,
with optional CPU aging. The RDRAM Interface's eight registers sit
beside it. It is step 3 of [`docs/n64.md`](../../../docs/n64.md),
and the port is that page's §3.3.

**The ninth bit of each byte is stored, for the ports that are told
they have it.** A word on the port is 18 bits; two parameters say which
ports write bits 17:16 and which read them, and [the section
below](#the-ninth-bits) says where they are kept and what was chosen
where nothing was read.

**Nothing here has run on a board.** What is checked is what
`tests/ip_n64_rdram.rs` and `tests/n64_console.rs` check in simulation,
against the model of the SDRAM that `tests/ip_sdram_burst.rs` holds to
the part's datasheet.

It was written from the n64brew wiki's *RDRAM Interface*, *RDRAM* and
*Memory map* pages. **No emulator's source and no other core's source
was read.**

| module | what it is |
|---|---|
| `n64_rdram` | the arbiter, the address and byte order, the 4 MiB limit, the RI registers; the package's `top` |
| `n64_rdram_cpu` | the processor's client: one 32-bit word of `vr4300`'s bus as one two-word transaction, and a cache line of four or eight of them (`len`, the processor's `bus_len`) as one transaction of eight or sixteen, the processor answered once for each pair of beats; and, when MI's repeat mode is armed, [one write as a run of up to 128 bytes](#mis-repeat-mode) |

`n64_rdram` does not instantiate `sdram_burst`. A console has other
things in the same SDRAM — its cartridge image, for one — so the
controller belongs to whoever owns the part, and this block takes one of
its client ports on the `m_*` side.

## The port

Each client has one; port `p` is bits `[p*W +: W]` of each packed
vector.

```text
cmd_valid, cmd_ready        handshake; cmd_ready is a register, up for one cycle
cmd_we                      1 = write
cmd_addr[21:0]              sixteen-bit word address in RDRAM: 4M words, 8 MiB
cmd_len[3:0]                words minus one: 1 to 16 words
wr_valid, wr_ready,         the write's data, cmd_len + 1 beats, after the
wr_data[17:0], wr_be[1:0]   command is taken; wr_be[1] is the byte at the
                            lower address
rd_valid, rd_data[17:0],    the read's data, in order, rd_last on the
rd_last                     last; there is no ready
cmd_nine                    with the command, on a port that has the ninth
                            bits: this transaction wants them
```

The rules a client keeps are `sdram_burst`'s, because its port is what
this one becomes, with one difference:

* **A burst never crosses a 512-word row** of the console's memory:
  `cmd_addr[8:0] + cmd_len` is at most 511. Nothing here checks it; the
  model in the tests does.
* **`cmd_ready` follows `cmd_valid`**, and this is the one rule that is
  not `sdram_burst`'s, whose `cmd_ready` is up whenever it has room. Here
  it rises, for one cycle, only after the arbiter has seen the port
  asking and chosen it, and the command taken is the one on the port in
  that cycle. A client raises `cmd_valid` and holds it; one that waits
  for `cmd_ready` before asking waits for ever.
* **Write data only after its command**, at any pace.
* **Read data is not flow-controlled.**

And two things are the console's and not the SDRAM's:

* **Big-endian.** `wr_be[1]` and bits 15:8 are the byte at the lower
  address. A word is stored in the SDRAM as it stands, so anything else
  that writes the SDRAM — a board's loader putting a ROM image there —
  must put the byte at the lower address in bits 15:8 too.
* **The address is RDRAM's.** Word `a` of RDRAM is SDRAM word
  `SDRAM_BASE + a`, and `SDRAM_BASE` must be a multiple of 512 so that a
  row of one is a row of the other.

| parameter | default | |
|---|---|---|
| `NPORTS` | 7 | clients; port 0 has the highest priority |
| `CPU_BYPASS` | 0 | fixed priority by default, or 1 to 3 competing grants before the last port moves ahead of ports 2 through `NPORTS-2` |
| `EXPANSION` | 1 | 1 is 8 MiB, the console with an Expansion Pak; 0 is 4 MiB |
| `SDRAM_BASE` | 0 | where RDRAM's word 0 is in the SDRAM |
| `NINTH_WR` | 0 | the ports that write the ninth bits, a bit a port |
| `NINTH_RD` | 0 | the ports that read them |
| `NINTH_BASE` | `40_0000` | where the ninth bits' region begins in the SDRAM: a multiple of 512, half of RDRAM's size long |

## Ordered commands

All clients share one SDRAM port. Its controller executes commands in
order, so a read granted after a write sees the write, whoever made
each. By default the lowest-numbered requesting port wins. In the
console that gives VI first choice, followed by AI, RDP, RSP, PI,
SI and the processor. Commands already accepted keep their place.

With `CPU_BYPASS` set to 1, 2 or 3, a waiting processor takes priority
over RDP, RSP, PI and SI once that many of their commands have been
accepted. VI and AI keep priority and their grants leave the count
unchanged. A transaction with a coverage burst counts once. Stalls
and declined grants cost nothing. The count resets when the CPU wins
or drops its request. This bounds the number of competing commands,
while the wait in clocks still depends on burst lengths, VI and AI
traffic and SDRAM availability. The count occupies the top two bits of
the save state, expanding it from `NPORTS + 247` to `NPORTS + 249` bits.

This option also lets the arbiter choose the next owner on the clock
that SDRAM accepts the current read command or final write beat. A
coverage transfer and its data stay together. With a ready controller,
sustained requests and room for replies, plain reads can be granted
every two clocks and single-word writes every three. The default
setting keeps the separate selection clock.

The arbiter can queue three SDRAM reads. A tag for each records
the receiving port, whether this burst carries coverage or data,
whether data needs coverage and which byte supplies the first pair
of bits. A coverage read and its data take two slots. Once all three
are occupied, the next read waits for a slot. Write data can flow
while reads return. A separate buffer collects outgoing ninth bits
so writes leave the incoming coverage intact. A zero response for
absent memory waits for all earlier replies.

In `the_lowest_numbered_port_is_served_first` a processor word waited
91 clocks behind three eight-word reads with serial transfers and 55
when only plain reads could overlap. The same wait is now 45 clocks.
`a_full_read_queue_limits_commands_and_routes_back_to_back_results`
checks that a fourth command waits and that replies go to the right
ports when there is no gap between bursts.

In `a_stream_of_bursts_leaves_room_for_the_processor`, the processor
reads one word while port 2 requests twelve 16-word reads in the same
row. The word takes 212 clocks with fixed priority and 52 clocks with
`CPU_BYPASS=2` in the SDRAM model.

## What is not there

**Above the console's memory.** With `EXPANSION` 0 the upper 4 MiB of
the port answer as the wiki's *RDRAM Interface* page says memory with no
module behind it does — "reads will return zero, and writes will be
ignored" — and `RI_ERROR`'s Ack bit is set, which that page says is what
a real console's boot code leaves set after probing for the Expansion
Pak. The read still has its `cmd_len + 1` words and its `rd_last`, and
the write still takes its beats.

The processor's range goes on to `03EF_FFFF`, beyond what the port can
address. `n64_rdram_cpu` answers that itself — zero, nothing written —
and pulses `over`, which sets `RI_ERROR`'s Over bit ("Set when
reading/writing any addresses in the range `0x0080 0000` to
`0x03EF FFFF`").

**Not imitated:** the same page shows a real console returning a few
non-zero words from unmapped memory, every 0x80 bytes in an 8 KiB window
repeating every 512 KiB, and calls it probably an RI bug. Here unmapped
memory reads zero everywhere.

## Local cache reads

With `PAIR_READS = 1`, a local cache can return one whole processor word
per clock. Assert `rd_pair` with `rd_valid` throughout a hit and send the
high half in `rd_data[15:0]` and low half in `rd_lo`. Assert `rd_last`
on the final pair. Memory responses still use individual halfwords with
`rd_pair` low. A direct connection to the arbiter uses the default
`PAIR_READS = 0` and can tie both extra inputs to zero.

## Buffered line writes

Set `BUFFER_LINES = 1` on `n64_rdram_cpu` to let the processor
hand off a cache line at one 32-bit word per clock after the arbiter
grants the write. The eight-word buffer saves each word with its byte
enables. The arbiter keeps the port while the buffer drains in address
order, high half first. A following read or DMA request must therefore
wait behind the write even if the processor has already moved on.

Single-word stores, MI repeats and reads keep their original handshakes.
With the default `BUFFER_LINES = 0` the processor waits for the second
beat of each word even on a line write.
[`tests/n64_write_buffer.rs`](../../../tests/n64_write_buffer.rs) stalls
the grant and the data path separately, checking each halfword and byte
enable while a read waits behind the line.

## MI's repeat mode

`n64_mi` holds MI_MODE's repeat bit and its count; `n64_rdram_cpu`
takes them on `rep` and `rep_count[6:0]`, is told on `dword` which
transfers are one of a doubleword's two, and pulses `rep_used` when a
write has used the mode up. Armed, **the next write that reaches RDRAM
is not a word but a run**:

* The doubleword the store's address is in is taken as the start of
  `rep_count + 1` bytes, and of those every byte from the store's own
  first byte on is written. So a store at an address ending in 5 with
  a count of 15 writes eleven bytes, and one whose count ends before
  it begins writes nothing — and uses the mode up all the same.
* Each byte gets what the bus carries for its place in a doubleword:
  the 32-bit word of the transfer, in both halves. A byte or halfword
  store's word is the register shifted as the processor shifts it, and
  its byte enables say where the run begins and nothing more.
* A doubleword store is two transfers. The first is as above; the
  second — `dword` at an address with bit 2 set, straight after — writes
  its word over the second half of every doubleword of the same run.
* The run wraps inside the 2 KiB it began in.
* A write beyond the port's 8 MiB does not use the mode up, and
  neither does anything that is not a write here.

It goes down as sixteen-bit words, **one transaction each**, up to 64
of them, with a byte enable off only where the run begins or ends in
the middle of a word: about seven clocks a word in the bench, so some
450 for the longest run, during which the processor waits. That is
slow and simple; a run is something boot code does once.

**The rule is `docs/n64.md` section 10's, which is the executor's**
(`Console::mi_repeat`) **and through it n64-systemtest's**: its five
tests — `MI Repeat: SB`, `SH`, `SW`, `SD` at sixteen starts and every
length, and `Wrap2KiB` — pass on the executor, and this is held to the
executor by `a_repeated_write_is_the_run_the_executor_writes` and by
the console's lockstep program. The wiki's *MIPS Interface* page
describes the mechanism; the rule is the tests'.

**Not measured by anything, and so chosen:** a read while armed (the
wiki says it can hang a console; here it is an ordinary read and the
mode stays armed); a cache line written back while armed (its first
word is the run and the rest are ordinary words, which is what the
executor does and what nobody measured); SWL, SWR, SDL and SDR.

## The RI registers

At `0470_0000`, on the register port of `docs/n64.md` §3.2. The block is
mirrored every 0x20 bytes (the wiki's *Memory map* gives the mask
`0x001FFFE0`), so only the register number is decoded.

| Offset | Register | Held | Reads |
|---|---|---|---|
| 00 | `RI_MODE` | 4 bits | what was written |
| 04 | `RI_CONFIG` | 7 bits | what was written |
| 08 | `RI_CURRENT_LOAD` | nothing | bit 0 `RI_ERROR`'s Ack, bits 1 and 2 one, bit 3 `RI_MODE`'s STOP_R, bit 4 `RI_SELECT`'s TSEL[0] — the wiki's "collection of bits from other registers", of which it marks the two ones and the zeros above them TOVERIFY |
| 0C | `RI_SELECT` | 8 bits | what was written |
| 10 | `RI_REFRESH` | 23 bits | what was written; the Bank bit does not oscillate |
| 14 | `RI_LATENCY` | 4 bits | what was written; `0xF` at reset |
| 18 | `RI_ERROR` | Ack, Over | bit 0 Ack, bit 2 Over; any write clears both. NAck is never set |
| 1C | `RI_BANK_STATUS` | nothing | zero: no banks are tracked |

They are registers and nothing else. There is no Rambus channel, no
current calibration and no refresh for them to control; the SDRAM is
refreshed by its own controller. They exist because software reads them:
libdragon's boot code skips RDRAM initialisation when `RI_SELECT` is not
zero, and the console's boot stub leaves it at `0x14`, which is what the
wiki says IPL3 configures ("TSEL to `0b0001` and RSEL to `0b0100`").

The reset values are zero except `RI_LATENCY`. The wiki's register
tables give reset values for some fields and not others; where it gave
none this is zero, and that is a choice.

## The ninth bits

Each byte of RDRAM has a ninth bit, visible only to the RDP and the VI,
which keep coverage in it (the wiki's *RDRAM* page). The port carries
them as bits 17:16 of a word, bit 17 the byte at the lower address.

**Where they are.** One *byte* of SDRAM for each word of RDRAM, in a
region of their own: RDRAM's word `a` has its two bits in SDRAM word
`NINTH_BASE + (a >> 1)`, in bits 9:8 when `a` is even and bits 1:0 when
it is odd, bit 17 of the port the higher of the two. The other six bits
of each byte are written as zero and mean nothing. `examples/n64` keeps
SDRAM words `40_0000` to `5F_FFFF`, the 4 MiB after RDRAM, for this. A
byte a word, where two bits a word would fit in a megabyte, because the
SDRAM's byte enables then address one word's pair exactly and nothing
has to be read before it is written.

**Who has them** is two parameters, a bit a port:

* A port in `NINTH_WR` writes them. Its beats' bits 17:16 and byte
  enables are kept beside the data as that goes down — sixteen pairs at
  most — and a second write, to the ninth region, follows inside the
  same transaction: up to nine SDRAM words, since a burst of sixteen
  that begins at an odd word lies across nine.
* A port in `NINTH_RD` reads them. The ninth region is read first and
  then the data, each word going up with its pair.
* Any other port reads zeros in bits 17:16, and what it puts there on a
  write is ignored.

A transaction that needs these bits costs a second SDRAM command.
For reads, the controller offers the ordinary data command once the
same SDRAM port has accepted the ninth-bit command and a slot is free. The responses
are ordered. The second command can be accepted before, on or after
the last beat of the first response. `ninth_bits_and_data_can_be_queued_together` checks all three cases.

**The per-command `cmd_nine` input** lets a port skip the additional
burst. A write with this input low leaves the ninth bits untouched.
The console requests these bits for RDP writes, depth and 16-bit
image reads, and filtered 16-bit VI reads. Coverage SAVE can leave
the hidden bits in place on a colour write and sometimes skip the
corresponding read. The RDP README gives the conditions.

**Three things were decided here, and they are choices, not readings:**

| | What this does | |
|---|---|---|
| a write that enables one byte of a word | writes the word's pair: the enabled byte's bit as given, **the other byte's as zero** | the unit the SDRAM can address is the pair; keeping the other bit would take a read first. No client that exists writes one byte of a word with ninth bits it cares about |
| a write by a port that is not in `NINTH_WR` — the processor's, a DMA's | **leaves the word's ninth bits as they were** | what a console does to them then was not read anywhere: the wiki's *RDRAM* page says who can see the bits and not what an ordinary write makes of them |
| a beat with no byte enabled | leaves the pair alone | |

**This section used to be called "The ninth bits, which are not here"**
and said they read as zero and a write of them was dropped, with
`the_ninth_bits_are_not_stored` pinning that. That test is now
`the_ninth_bits_are_stored_for_the_ports_that_have_them` and pins the
opposite.

## What the tests would and would not catch

`tests/ip_n64_rdram.rs`: `n64_rdram` with three raw clients and
`n64_rdram_cpu` on a fourth port, on `sdram_burst` at 62.5 MHz and CAS
latency 2, against the datasheet model.

| Test | Catches | Does not catch |
|---|---|---|
| `clients_read_back_what_was_written` | a word stored in the wrong place, a byte enable on the wrong byte, a port given another's data or a wrong `rd_last`, over 360 random bursts with stalls from three clients at once; a word's bytes in the wrong order in the SDRAM; any command that breaks the datasheet at this clock | what the traffic does not provoke; a misreading of the datasheet the model shares with the controller |
| `the_lowest_numbered_port_is_served_first` | the arbiter's order, including the processor's port being last | starvation over a long run, which fixed priority allows by design |
| `a_stream_of_bursts_leaves_room_for_the_processor` | delayed CPU service behind a sustained stream of 16-word reads with `CPU_BYPASS=2` | latency with VI and AI active |
| `cpu_aging_preserves_video_and_audio_priority` | lost deadline priority at each limit, an idle clock between plain reads or a reply routed to the new owner | a full controller queue |
| `cpu_aging_counts_accepted_commands_and_survives_restore` | credit for a stall, declined grant or withdrawn request, or a count lost on restore | restore during a coverage transfer |
| `the_last_write_beat_can_select_the_next_owner` | a premature or late grant with stalls on the last data or coverage word | ordering within a burst |
| `the_processors_word_goes_in_big_end_first` | `n64_rdram_cpu`'s byte order and each byte enable alone | |
| `a_cache_line_is_one_transaction` | a line that is not one command of `2 * len + 1`, a word of it in the wrong place or order, either way, a line that runs past its last word, and a command opened for memory beyond the port | whether the bench drives `len`, the address and the data as `vr4300` does: it imitates the processor's README, and the console's tests are where the two meet |
| `above_eight_megabytes_nothing_answers` | the processor's unmapped range and `RI_ERROR`'s Over | the non-zero words a console returns there |
| `without_the_expansion_pak_the_upper_half_is_not_there` | a 4 MiB build mirroring or storing its upper half; a read of it with the wrong number of words; `RI_ERROR`'s Ack | |
| `the_ri_registers_hold_what_software_writes` | widths, reset values, the mirror, `RI_CURRENT_LOAD`'s read | whether those are a console's values where the wiki says TOVERIFY |
| `a_repeated_write_is_the_run_the_executor_writes` | MI's repeat mode, with `n64_mi` beside the bridge: 660 stores — a byte, a halfword, a word and a doubleword at every offset of a doubleword pair, at eleven counts, in the middle of 2 KiB and across its end — each made on the executor too and the 6 KiB around it compared, every word; MI_MODE read armed before and used up after; a store beyond the port and a read leaving it armed | what the executor has wrong, which only the ROM's five tests stand against; the three things the section above lists as chosen |
| `the_ninth_bits_are_stored_for_the_ports_that_have_them` | the ninth bits lost, or kept for the wrong word or byte; a port that should not see or write them doing so; a write by such a port or by the processor disturbing them; the pair of a word written one byte at a time; a burst from an odd word; where each pair is in the SDRAM, by value | whether a console keeps the bits when the processor writes a word; what the RDP puts in them |

`clients_read_back_what_was_written` runs with both fixed priority and
`CPU_BYPASS=2`. It sends all eighteen bits from
all three clients, of which one writes and reads the ninth bits, one
reads them and one has neither, and checks every pair against the
ninth region afterwards.

Broken on purpose, each of these was caught by the test named: the
priority reversed; a 4 MiB build with no limit; byte enables ignored;
`RI_ERROR` reading zero; in `n64_rdram_cpu`, the two halves of a word
swapped on a read, and its byte enables swapped (the last by the
console's tests, whose program stores bytes). **And twelve faults in the
ninth bits**, each caught by `the_ninth_bits_are_stored_…` and nine of
them by the random test as well: the even word's pair in the low byte;
the ninth write's two byte enables exchanged; a read, and a write, from
an odd word starting at the even word's entry; every port writing them;
every port reading them; a byte that is not enabled keeping its bit as
given; a beat with no byte enabled writing its pair (the one the random
test does not make); the ninth region's burst a word short; the two
bits of a pair exchanged on the way up; and a write, and a read, that
has the ninth bits whatever `cmd_nine` says. **And twelve in the repeated write**, each
caught by its test and each caught again by the console's lockstep
program, which does not know the test exists: a run that does not wrap
inside its 2 KiB; one begun at the doubleword and not at the store;
the first word whole when the store begins at an odd byte, and the
last when the count ends on an even one; every word the bus's upper
half; a doubleword's second half an ordinary write, and one that
writes every word of the run; a run that ends before the store begins
writing a word; the mode not used up; a store beyond the port using it
up; the start taken from the address whatever the store enables; the
count taken as bytes and not bytes less one.

**Not verified at all:** anything on a board; the timing of anything
against a console's; `RI_MODE`, `RI_CONFIG` and `RI_REFRESH` having any
effect, because they have none.
