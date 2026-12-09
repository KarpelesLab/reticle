# `h264_accel`

[`h264_dec`](../h264_dec/README.md), the H.264 decoder, as a
memory-mapped device of a 64-bit RISC-V system: registers on the slave
port the platform blocks use, the bitstream and the decoded frames in
system RAM through one master port, and an interrupt line for a PLIC
source. Written for [`examples/rv64_soc`](../../../examples/rv64_soc/README.md)
and [`rv64imac`](../../cpu/rv64imac/README.md); nothing in it is specific
to them beyond the two port shapes.

```text
           slave port ──► registers ──► CTRL, BS_ADDR/LEN, FRAME_BASE, DISP, RELEASE ...
                              │
            ┌─────────────────┴───────────────────────────────┐
            │  bitstream DMA ──► in_byte ─► h264_dec ─► disp_* │──► irq
            │                     port 0 (writes) ─► collector │
            │                     port 1 (reads)  ◄─ hand-over │
            └────── sequencer: one burst at a time ────────────┘
                              │
                        master port ──► system RAM
```

**Nothing here has been on a board, nor in the SoC.** What is proved is
what `tests/ip_h264_accel.rs` checks in simulation against a model of
the CPU and of RAM, and what the FPGA flow reports; *What is checked*
says which is which.

| file | |
|---|---|
| `rtl/h264_accel.v` | the device: register file, bitstream DMA, the bridge from the decoder's two `sdram_burst` client ports to 64-bit accesses, the sequencer that shares the master port, soft reset |
| `fpga/h264_accel_harness.v`, `fpga/harness_fbg484.rcf` | a four-pin harness for measuring it through `reticle fpga`; not sources of the package |

## Parameters

`h264_dec`'s six, passed through unchanged and readable in `PARAMS`, so
that a program (or a driver probing the device) knows what it was built
with. A parameter `h264_dec` gains later is added the same way: a
`param` line, a pass-through, and a field of `PARAMS`.

| parameter | default | |
|---|---|---|
| `MAX_W_MBS` | 80 | the widest picture, in macroblocks |
| `TW`, `TH` | 40, 23 | `frame_addr`'s luma tiles across and down (1280x720; 23, 40 is 720x1280) |
| `NSLOT` | 16 | frame slots, 3 to 16 |
| `REORDER` | 16 | what the VUI's max_num_reorder_frames would say; 16 is "not known" |
| `EOS_WAIT` | 4096 | quiet cycles after the last byte before the decoder outputs what waits |
| `AW` | 32 | physical address bits the master port drives (26 to 56); bits 63:`AW` are zero |

## Registers

A 4 KiB window, doubleword registers, byte offsets; `s_addr[2:0]` is
ignored. A register is written a byte lane at a time under `be` where it
says "lanes"; otherwise a write takes effect when lane 0 is written. Every
other offset reads zero and ignores writes. Fields not listed read zero.

| offset | name | access | bits |
|---|---|---|---|
| `0x00` | `ID` | R | `[31:0]` `0x4832_3634` ("H264"); `[47:32]` interface version, `0x0001` (0.1) |
| `0x08` | `CTRL` | R/W | write: `[0]` START, `[1]` RESET, `[2]` LAST (with START: this chunk ends the stream). Read: `[0]` a chunk is being fetched, `[1]` a reset is in progress, `[2]` the chunk being fetched is the last |
| `0x10` | `STATUS` | R | `[7:0]` `h264_dec`'s `status`, sticky until reset (its README; `[0]` is a refused or damaged slice); `[8]` fetching; `[9]` resetting; `[10]` ENDED: the byte marked last has gone into the decoder; `[11]` DONE: and the decoder has been quiet since |
| `0x18` | `PEND` | R / W1C | `[0]` PIC: a picture is offered (a level: it falls when DISP is popped; writing it does nothing); `[1]` FETCHED: a chunk's last byte has gone in; `[2]` DONE; `[3]` DSTAT: a bit of `status` has risen. `[3:1]` are sticky and cleared by writing ones |
| `0x20` | `EN` | R/W | `[3:0]`: the PEND bits that drive `irq` |
| `0x28` | `BS_ADDR` | R/W lanes | `[AW-1:0]` the next bitstream byte; any alignment. Advances as the DMA reads. Writes are ignored while fetching or resetting |
| `0x30` | `BS_LEN` | R/W lanes | `[AW-1:0]` bytes left in the chunk. Counts down as the DMA reads. Writes are ignored while fetching or resetting |
| `0x38` | `FRAME_BASE` | R/W lanes | `[AW-1:3]` where the decoder's frame memory starts in RAM; doubleword aligned, `[2:0]` read zero. Change it only while the decoder is reset or has finished a stream |
| `0x40` | `DISP` | R, **side effect** | `[3:0]` slot, `[4]` valid, `[63:32]` PicOrderCnt (signed). A read whose `be[0]` is set and that finds `[4]` set **pops** the picture: it is the `disp_ready` handshake, and from that read the slot is the program's. Reads zero when nothing is offered. Read it with a 64-bit load, or read `[31:0]` and then `DISP_POC` |
| `0x48` | `DISP_POC` | R | `[31:0]` the order count of the picture DISP popped last, for a reader of 32 bits |
| `0x50` | `RELEASE` | W | `[3:0]` a slot the program gives back (`rel_valid`, `rel_frame`). Give back only slots DISP gave you, each once |
| `0x58` | `PARAMS` | R | `[7:0]` `MAX_W_MBS`, `[14:8]` `TW`, `[22:16]` `TH`, `[28:24]` `NSLOT`, `[36:32]` `REORDER`, `[46:40]` `AW`, `[63:48]` `EOS_WAIT` |
| `0x60` | `LAYOUT` | R | `[12:0]` `LUMA_ROWS`, `[28:16]` `CHROMA_ROWS`, `[44:32]` `FRAME_ROWS`, `[52:48]` `TQ` of luma = ceil(`TW`/4), `[59:56]` `TQ` of chroma = ceil(ceil(`TW`/2)/4): `frame_addr`'s derived values (`ip/memory/sdram_burst/README.md`, "The frame layout") |
| `0x68` | `REGION` | R | `[25:0]` the bytes the frame memory spans from `FRAME_BASE`: `NSLOT` × `FRAME_ROWS` × 4 096. 22 937 600 (21.9 MiB) at the defaults |

Every width is what the field holds: a slot is four bits because the
decoder has at most sixteen, `NSLOT` five because it may be 16.

### A START

`START` with `BS_LEN` non-zero begins fetching `BS_LEN` bytes at
`BS_ADDR`; with `BS_LEN` zero, or while a chunk is being fetched or a
reset is in progress, it is ignored. A stream may be given in chunks: a
program writes the next chunk's address and length after FETCHED and
starts it, with `LAST` on the final one only. The byte that ends a `LAST`
chunk goes in with `in_last`, which is what starts `h264_dec`'s
end-of-stream wait; between chunks the decoder simply waits for bytes,
however long. A new stream after DONE is another START: the decoder takes
a byte after `in_last` as the start of a new stream.

### DONE

DONE rises once a stream, `EOS_WAIT` + 4 096 cycles after the byte marked
last went in, counted over cycles in which nothing happens: no request on
the master port, no burst in the collector, no command from the decoder,
no picture offered, and **no more than one slot with the program**
(popped by DISP and not given back by RELEASE). So it means "everything
the decoder will output has been popped". A picture the program does not
pop holds DONE off, and so does a second slot it has not given back.
The wait is the decoder's own end-of-stream wait and `h264_inter`'s
3 072-cycle cache flush, with room; it is a count of quiet clocks, as
`h264_dec`'s own is, because the decoder has no "idle" output.

**Why the slots count.** A decoder waiting for a slot is quiet too. As
first written, the count did not look at slots, and DONE meant what the
paragraph above says only while the program gave a slot back within the
wait: `examples/rv64_soc`'s bare-metal program first gave back the frame
on screen some 40 000 clocks after popping the next (it read the new
frame first), and on `craft_reorder` at `NSLOT` 6 — three references,
pictures waiting to be shown out of order — the decoder needed that slot
to go on, every byte had gone in, and DONE rose with three pictures still
to come; the program stopped at DONE after 10 of 13. Neither README said
so. Neither `h264_dec` nor `h264_dpb` has an output that says the decoder
is waiting for a slot, so the device keeps its own account, from the
register port alone: a bit a slot, set by the pop that hands it out,
cleared by the RELEASE that gives it back. The program may keep **one**
— the frame on screen — without holding DONE off, because with
`NSLOT` ≥ max_num_ref_frames + 2 (*Finding a sample*, "How many slots")
one slot held never stops the decoder: it always has one to decode into
or a picture to offer, and an offered picture holds the count anyway.
With two held, it may be waiting for one of them, so the count starts
again until the program is back to one. (Derived inside the device, not
read from the decoder; the rule's premise is the sizing rule, which a
program that sizes `NSLOT` below it breaks in other ways first.)
*Checked* by `accel_done_waits_for_slots_given_back_late`: that stream,
that `NSLOT`, the slot given back 40 000 cycles after each pop: all 13
pictures, every one equal to ffmpeg's, then one DONE; with the slot
condition taken back out of a copy of the RTL, 9 pictures and then DONE.

So a program that keeps two frames until DONE (a double-buffered display
waiting for DONE to give both back) never sees it: give back all but one
before waiting for DONE. The slots are forgotten at a reset, with the
rest.

A stream the decoder refuses (`status[0]`) **may or may not reach
DONE**, so a program does not wait for it: it sees DSTAT, reads STATUS,
and resets. Refused inside a picture, an `ERROR` leaves the picture
without a `PIC_END`, `h264_dpb` waits for a `pic_done` that never comes,
the parser stops taking bytes and DONE never comes (the decoder's README,
"A stream that is refused never ends"). Refused when its slices activate
the SPS, as `craft_scl_far` is, no picture is ever begun, every byte goes
in, and DONE does come, with nothing shown. *This paragraph first said
"never reaches DONE", from the decoder's README alone;
`accel_reports_an_error_and_recovers_by_reset` found DONE pending after
`craft_scl_far`.*

The count restarts at every START. *As first written it did not: a
count left full by the stream before called the next stream done one
clock after its START, before a byte of it had gone in. Found by
`accel_interrupts_follow_pending_and_enable`, whose second stream saw
DONE without FETCHED.*

### RESET

Writing `CTRL.RESET` resets the decoder and the device's own state —
the DMA, the collector, the read and fetch buffers, PEND, `status` —
and keeps `FRAME_BASE`, `EN`, `BS_ADDR`. It waits for the request on the
master port, if any, to finish (a request cannot be withdrawn), and for
the burst under way to finish: then the decoder is held in reset for 16
clocks. `CTRL[1]` reads 1 until it is over. Slots the program holds are
forgotten with the rest: after a reset every slot is the decoder's.

## Finding a sample

The decoder's frame memory is `frame_addr`'s word address space, 16-bit
words, placed at `FRAME_BASE`: word `w` is the two bytes at
`FRAME_BASE + 2w`, the even sample in the lower byte. For sample (x, y)
of plane p (0 luma, 1 Cb, 2 Cr; chroma in its own coordinates) of the
picture in slot s:

```text
tx, ty = x / 32, y / 32
TQ     = LAYOUT.TQ_luma if p == 0 else LAYOUT.TQ_chroma
base   = 0 if p == 0, LUMA_ROWS if p == 1, LUMA_ROWS + CHROMA_ROWS if p == 2
row    = s * FRAME_ROWS + base + ty * TQ + tx / 4
bank   = (tx + 2 * ty) mod 4
w      = row * 2048 + bank * 512 + (y mod 32) * 16 + (x mod 32) / 2
byte   = FRAME_BASE + 2 * w + (x mod 2)
```

which is `ip/memory/sdram_burst/README.md`'s layout written for a
program. `tests/ip_h264_accel.rs` reads every frame through exactly this
formula and the register values, and nothing else.

**The picture's size and cropping come from the stream's SPS**, which the
program parses (pic_width_in_mbs_minus1, pic_height_in_map_units_minus1,
frame_mbs_only_flag, the frame_crop offsets): the device does not report
them. `h264_parse` makes them into its `SPS_DIMS` and `SPS_CROP` tokens,
but they stay inside `h264_dec`, which has no port for them, and this
package does not change that package. The change that would let it is
small and is described under *Not done*. The test parses the SPS the
same way, in Rust, as a program would.

## The bus

### The slave port

`riscv_clint`'s (its README, "The bus"): `s_req`, `s_we`, `s_addr[11:0]`,
`s_wdata[64]`, `s_be[8]`, `s_rdata[64]`, `s_ready`. One wait state,
always: the edge that sees `s_req` with `s_ready` low performs the access
and raises `s_ready`, the next edge is the transfer. **`be` is
meaningful on reads**: DISP pops only on a read with `be[0]` set, so a
32-bit load of its upper half (`be` = `0xF0`) reads the order count of
the picture offered and does not take it. The pop, and a RELEASE write,
reach the decoder one clock after the access is performed, as registered
pulses: nothing is combinational from the bus to `h264_dec`.

### The master port

`rv64imac`'s data port shape: `m_req` held with `m_we`, `m_addr[64]`
(doubleword aligned), `m_wdata[64]`, `m_be[8]` until an edge sees
`m_ready`, which is the transfer; `m_rdata` is taken on that edge. `be`
is meaningful on reads here too: a request asks only for the lanes it
needs. All requests are to RAM: the bitstream and the frame memory. The
SoC arbitrates it with the core's data port.

**One burst at a time.** A sequencer serves, start to finish, one of:

| | what | on the bus |
|---|---|---|
| a write burst of port 0 | `h264_recon`'s, 4 or 8 words (`cmd_len` 3 or 7; up to 16 accepted) | one write a doubleword it touches, under the lanes its words cover, back to back |
| a read burst of port 1 | `h264_inter`'s, 1 to 16 words | one read a doubleword, each handed to the decoder a word a cycle as `rd_valid` / `rd_data` / `rd_last` |
| a bitstream fetch | one doubleword, or its part from `BS_ADDR` to the end of the chunk | one read |

Port 0's beats are **collected** first, into a five-doubleword buffer
with a byte mask, at whatever pace `h264_recon` gives them, without the
sequencer — as `sdram_burst` collects a write before it joins its queue,
so that a slow writer delays nothing else. A collected burst joins the
queue and has priority over everything; a read command is taken only
when no collected burst waits; a fetch goes first when the decoder has
no bytes left and the last thing served was a memory burst, so that
neither memory traffic nor the parser starves the other.

The decoder's 16-bit ports, not the bus, are what bound the traffic: a
read doubleword gives four words in four cycles, and the next is
requested while the last of them is handed over.

### Ordering

`h264_dec` relies on one ordering of its memory and gets it from
`h264_dpb`: a picture's tokens are not let through until the picture
before is whole in memory, i.e. until `h264_recon`'s `pic_done`, which
follows the acceptance of the last beat of its last burst. Nothing
orders port 0 against port 1 inside the decoder.

Here a write burst **joins the queue in the cycle its last beat is
accepted** (that is when the collector becomes full), and a read burst
joins it **in the cycle its command is taken**, which is the cycle the
sequencer starts on it. Since the sequencer takes a read command only
when no collected burst waits, and serves each burst to its last `ready`
before it takes another, **every write that joined before a read command
was taken has had its last `ready` before that read's first request.**
So the first reference read of picture n + 1, whose command cannot come
before `pic_done` of picture n, follows every write of picture n on the
bus. A write that joins while a read command waits (not yet taken) goes
first; that read is of a reference picture, which no write of the
picture being decoded touches.

What this asks of the SoC: **a master-port write whose `ready` has been
seen is visible to every later read, by any master.** An interconnect
with a posted-write buffer that lets a later read pass it would break it.

**The CPU reading a frame** is a second reader, on another master. A
picture is offered (`disp_valid`) some cycles after `pic_done`, and its
last burst may still be in the collector or on the bus then. DISP and
PIC hide an offer until every write accepted before `disp_valid` rose
has had its `ready`: if the collector held a burst in that cycle, the
offer stays hidden until the collector is next empty. So when DISP pops
a slot, every sample of that picture is in RAM.

*That last sentence was not true for one clock until 10 December 2026.*
The hiding was a register set at the edge after `disp_valid` rose, so in
the clock it rose DISP showed the picture whatever the collector held,
and a read of DISP in exactly that clock popped a picture whose last
burst was not yet in RAM. Found by reading the RTL, after the GPU's
decoder (`gpu2d_dec`) was found to have the same one-clock window; the
device now looks at the collector directly in that clock.
`accel_disp_read_in_the_offer_s_first_clock` reads DISP back to back
under a slow bus, twice a stream with the reads shifted by a clock, and
reads each frame at its pop: every frame matches ffmpeg's, and with the
fix taken out of a copy of the RTL a run fails. No earlier test could
see it: the driver waits for the interrupt, which is registered and so
comes a clock after the offer at the earliest.

## Interrupts

`irq` is a level, registered: `|(PEND & EN)`, a clock after either
changes. Wire it to a PLIC source as a level. PIC is the offer itself
and falls when DISP pops the picture (a clock after the access);
FETCHED, DONE and DSTAT stay until written with ones.

## A program

Bare metal, one stream, interrupt-driven; this is what
`tests/ip_h264_accel.rs`'s driver does:

```text
check ID; read LAYOUT, PARAMS, REGION
FRAME_BASE = a REGION-sized buffer in RAM (doubleword aligned)
copy the stream into RAM; parse its SPS for the size and cropping
EN = PIC | FETCHED | DONE | DSTAT
BS_ADDR = stream; BS_LEN = its length; CTRL = START | LAST
loop on interrupt:
    p = PEND
    if p & PIC:     d = DISP (64-bit load); slot = d & 15
                    show / copy the frame in slot (formula above)
                    RELEASE = the slot shown before this one
    if p & FETCHED: PEND = FETCHED        (feed the next chunk here)
    if p & DSTAT:   PEND = DSTAT; if STATUS & 1: CTRL = RESET; stop
    if p & DONE:    PEND = DONE; release what is held; stop
```

A program that pops late stalls the decoder between pictures; one that
never releases stops it when the slots run out. Both are back-pressure,
not errors (`h264_dec`'s README, "For a display").

**How many slots, and how many to hold.** The decoder needs a slot for
each reference the stream keeps (max_num_ref_frames), one to decode into,
and one for the frame on screen: `NSLOT` ≥ max_num_ref_frames + 2, and
more for a stream whose pictures wait to be shown out of order.
`craft_reorder` (three references) decodes at `NSLOT` 5 and **stops for
good at 4**, with `status` 0 and nothing offered: `h264_dpb` does not
call that "no slot can ever be freed", because the display's slot could
come back, and it does not, because the program is waiting for the next
picture before it gives the last one back. *Found by
`accel_display_queue_paces_the_decoder`, which was first written at
`NSLOT` 4.* So a program holds **one** slot, the one on screen, and gives
it back once it has the next; giving back a slot that the decoder still
keeps as a reference frees nothing to decode into until the decoder lets
the reference go.

## What the SoC integration needs

- A decode window for the slave port (4 KiB), e.g. at `0x1001_0000`
  beside the UART, decoded on every bit above it as the SoC's other
  decoders are; and a PLIC source for `irq` (the UART has 10).
- An arbiter between the core's data port and this master port in front
  of the RAM data port, holding a granted request to its `ready` (neither
  side withdraws one). The RAM must make a write visible once its
  `ready` is seen (above).
- `REGION` bytes of RAM for the frames: 21.9 MiB at the defaults, which
  is a third of the SoC's 64 MiB. A smaller `TW`/`TH`/`NSLOT` for the
  pictures the system will show is the first thing to choose — 23 x 40
  for 720x1280 is about the same (360 rows a frame for 350); a QVGA build (`TW` 10, `TH` 8, `NSLOT`
  6) needs 0.9 MiB (40 rows a frame, 160 KiB a slot).
- For Linux: the frame region uncached or mapped as such (the core has
  no caches today), and a device-tree node with `reg` and `interrupts`.

## What is checked

"Matches ffmpeg" means what it means in `h264_dec`'s README: the md5 of
each cropped I420 frame equals the md5 of ffmpeg's frame
(`testdata/ip/h264/*.md5`, committed). Here the frame is read **out of the
RAM model by the test's driver, through the formula above and the
register values**, in the order DISP gave the slots, the moment DISP
popped each one.

The RAM model answers each request after a random number of wait states
(three cycles in ten refused, at random) and checks, every cycle: a
request is held unchanged until its `ready`; addresses are doubleword
aligned and in RAM; no lane is read that nothing wrote (a reference
read before its write, or a frame read before it is in RAM); no write
lands outside `FRAME_BASE` + `REGION`.

| claim | test | checked or quoted |
|---|---|---|
| ID, PARAMS, LAYOUT and REGION say what the parameters are, at the defaults and with all seven moved; FRAME_BASE and BS_ADDR hold `AW` bits, byte lanes | `accel_registers_say_what_the_parameters_are` | **checked** against `frame_addr`'s formula written again in the test |
| a driver decodes Annex B from RAM to frames in RAM, interrupt-driven, the bus stalling | `accel_decodes_small_streams_under_a_driver`: `intra_32x32_qp26`, `p_32x32_dump`, 6 frames, 9 216 samples, in the gate | **checked**, every frame matches ffmpeg, `status` 0, one FETCHED and one DONE each |
| the same, over the whole Baseline corpus | `accel_decodes_every_baseline_stream` (ignored: seven minutes here with the next row, two at a time, release build), run on 10 December 2026: **all 29 CAVLC I and P streams `h264_dec`'s README counts, 183 frames, 473 280 samples, every frame matches ffmpeg**, one FETCHED and one DONE each, `status` 0 but `craft_mmco_poc1`'s 0x20 (pic_order_cnt_type 1, which the decoder flags and decodes) with its one DSTAT | **checked** |
| beyond Baseline: CABAC, the 8x8 transform, weighted prediction, B slices shown out of decoding order | `accel_decodes_cabac_and_b_streams` (ignored), at `REORDER` 2, the same day: `cabac_i_qp1`, `high8_cabac_64x48`, `weightp_64x48`, `b_cavlc_64x48`, `b_pyramid_64x48`, `craft_b_direct`, **38 frames, 170 496 samples, every frame matches ffmpeg**, `status` 0 | **checked** |
| a bus that takes 40 cycles or more over every request | `accel_decodes_under_a_slow_bus`: `intra_32x32_qp26`, `p_32x32_dump`, in the gate | **checked**; the control for the third fault below |
| the display queue paces the decoder; the slots come back | `accel_display_queue_paces_the_decoder` at `NSLOT` 5: `craft_reorder` whole (13 frames, P pictures shown out of decoding order) with the CPU 5 000 cycles late to every pop; the bus silent for 15 000 cycles with a picture offered and not popped, twice; DISP popping one picture a read; the decoder stopping, nothing offered, with four slots held, and resuming when they are given back | **checked** |
| a DISP read in the offer's first clock waits for the last write | `accel_disp_read_in_the_offer_s_first_clock`: `intra_32x32_qp26`, `p_32x32_dump`, DISP polled back to back under the slow bus, two phases each; fails with the fix taken out (*Ordering*) | **checked** |
| DONE waits for a slot given back late | `accel_done_waits_for_slots_given_back_late` at `NSLOT` 6: `craft_reorder` with every RELEASE 40 000 cycles after its pop: 13 frames, then one DONE; 9 frames before DONE with the fix taken out (*DONE*) | **checked** |
| polling with every interrupt off; each source against EN; W1C | `accel_interrupts_follow_pending_and_enable` | **checked** |
| a refused stream raises DSTAT and `status[0]`; reset clears both; the next stream decodes | `accel_reports_an_error_and_recovers_by_reset`: `craft_scl_far`, then `p_32x32_dump` | **checked** |
| reset with a request on the bus, three times mid-stream; nothing on the bus after it until START; the next stream decodes | `accel_reset_mid_stream_then_decodes` | **checked** |
| the comparison fails when the bridge is wrong | `fault_*`, below | **checked** |
| ordering of port 0's writes before port 1's reads | — | **argued** (*Ordering*), not isolated by a test: every P picture of every stream above reads what the picture before wrote, through the same sequencer, and the RAM model refuses a read of a lane never written; a read that overtook a write of a lane written before would read the older picture's sample and differ from ffmpeg |
| the master port against the SoC's arbiter and RAM | `examples/rv64_soc` (its README, "The H.264 decoder") | **checked** there, eight streams; *this row said "not checked: the SoC does not have the device yet", which was true when written* |

### The deliberate faults

Each is a one-line change to a copy of `h264_accel.v`, made by the test
before it elaborates:

| fault | stream | how it shows |
|---|---|---|
| port 1 hands over the word in the next lane | `p_32x32_dump` | frame 1 differs, the first P picture (the I picture reads nothing, and matches) |
| the bitstream's bytes taken from the wrong end of each doubleword | `intra_32x32_qp26` | no frame is shown |
| DISP shows a picture as soon as `h264_dec` offers it, not once the collector has drained | `intra_32x32_qp26`, on the 40-cycle bus | frame 0: Cr sample (8, 15) never written — the picture's last burst was still in the collector when the CPU read it. The slow bus is there because on a quick one the last burst would mostly be on the bus within the cycles `h264_dpb` takes to mark and offer the picture, and the fault could pass: *argued; the fault was not run on the quick bus* |

### What these tests would not catch

- The SoC: arbitration with the core, an interconnect that posts writes.
  The RAM model has one master.
- A lost write that no later picture reads and no frame shows.
- Timing on a part; the 16-bit ports' real throughput against an SDRAM
  controller. The RAM here answers in a cycle or a few.

## Resources

`fpga/h264_accel_harness.v` behind the four pins of
`fpga/harness_fbg484.rcf`, the decoder's sources with it, at the
defaults, on the XC7A200T in the FBG484 (10 December 2026, the sources
as at this package's first commit, a release build of the flow):

```sh
reticle fpga ip/video/h264_accel/fpga/h264_accel_harness.v \
    ip/video/h264_accel/rtl/h264_accel.v ip/memory/sdram_burst/rtl/frame_addr.v \
    ip/video/h264_parse/rtl/*.v ip/video/h264_inter/rtl/*.v \
    ip/video/h264_recon/rtl/*.v ip/video/h264_dec/rtl/*.v \
    --top h264_accel_harness --device xc7a200t-fbg484 --speed-grade 2 \
    --timing-driven --place-effort 1 --place-seed 1 \
    --constraints ip/video/h264_accel/fpga/harness_fbg484.rcf --report \
    --bitstream accel.bit --timing-endpoints endpoints.txt
```

**Mapped and placed; not routed.** The run was capped at 8 GB of memory
on a shared machine, and passed it — 8.31 GB — as routing began, 23
minutes in; it was stopped there and not repeated. So there is no routed
timing figure and no bitstream, and nothing below has been checked bit
by bit. From the mapping report and the placer:

| | used | the XC7A200T has (DS180, *quoted*) | share | of an XC7A100T (63 400 LUT6, 135 RAMB36, 240 DSP) |
|---|---|---|---|---|
| LUT6 | 53 101 (harness included; 57 685 tables placed in 56 524 sites, the carry pass's and the `LUT6_2` pairing's difference) | 134 600 | 39 % | 84 % |
| flip-flops | 19 657 (11 185 `FDCE`, 8 305 `FDRE`, 97 `FDSE`, 70 `FDPE`) | 269 200 | 7 % | 16 % |
| `CARRY4` | 3 371 | 33 650 | 10 % | |
| `MUXF7` / `MUXF8` | 1 957 / 388 | | | |
| distributed RAM | 101 `RAM32M`, 34 `RAM32X1D`, 130 `RAM64M`, 12 `RAM64X1D`, 136 `SRL16E` | | | |
| block RAM | 70 `RAMB36E1`, 9 `RAMB18E1` | 365 | 20 % | 55 % |
| `DSP48E1` | 11 | 740 | 1.5 % | |
| mapped logic depth | 10 | | | |

The placer's estimate was 21.07 ns at its best round of four against
10 ns asked (`--place-effort 1`): a placement figure, not a routed one,
and how the two compare for this design was not measured, so it says
nothing about whether the device closes. (`h264_dec` alone routes at
9.94 and 10.14 ns on the XC7A100T, asked for 9.0, its README's *Timing*;
the slave and master paths here are register to register.) The device's own logic is small next to the decoder
— a 24-bit and an `AW`-bit adder, a five-doubleword collector, the
register file — and was not separated from it: `h264_dec`'s README last
gives 49 114 lookup tables for the decoder alone on the XC7A100T, from a
different commit, so the difference here (some 4 000 with the harness's
355 flip-flops and its XOR tree) is not a measurement of the device.

**The SoC on the XC7A200T versus the XC7A100T** (an estimate, from
figures each measured on its own, by the same flow, never together):

| | LUT6 | block RAM (RAMB36) | DSP |
|---|---|---|---|
| `h264_accel` with the decoder (above) | 53 100 | 74.5 | 11 |
| `rv64imac` (its README: 9 496 in the netlist, 10 076 tables placed; ~10 700 is the figure given for this estimate) | 10 700 | 2 | 16 |
| `riscv_clint` + `riscv_plic` + `uart16550` (`docs/ip-library.md`, each with its harness) | 2 380 | 0 | 0 |
| boot ROM, address decoders, the arbiter in front of RAM | ~500, not measured | 1 | 0 |
| **sum** | **~66 700** | **~78** | **27** |
| XC7A100T | 63 400: **105 %, does not fit** | 135: 58 % | 240 |
| XC7A200T | 134 600: **~50 %** | 365: 21 % | 740 |

and before a memory controller for the board's RAM, which is not in
either figure. The decoder at its full feature set does not fit the
XC7A100T beside the core; on the XC7A200T the whole system takes about
half the lookup tables. A Constrained Baseline build of the decoder
(CAVLC, I and P, 4x4 only — compile-out parameters planned for
`h264_dec`, not written) would take back most of what CABAC, B slices,
the 8x8 transform, weighted prediction and scaling matrices cost, which
`h264_dec`'s README puts at some 4 100 for B slices and 660 for scaling
matrices, the rest not measured apart; whether that brings the 100T
within reach is not known.

## Not done

- **The picture's size from the device.** `h264_dec` would need three
  output ports — `pic_w_mbs[11:0]`, `pic_h_mbs[11:0]` and `pic_crop[23:0]`
  latched from the `SPS_DIMS` and `SPS_CROP` tokens as they leave
  `h264_parse` (`p_tok` with `p_valid && p_ready`, tags `0x01` and
  `0x09`), some forty lookup tables — and this package a `PICTURE`
  register. The tokens come out when a slice activates the SPS, so the
  register would be the active picture's and not merely the last SPS
  seen. Until then the program parses the SPS.
- **One write buffer.** A second write burst waits until the first is on
  the bus. Measured below, it costs nothing visible against the 16-bit
  ports; a double buffer is the change if it ever does.
- **Bus errors**: the bus has none. A `FRAME_BASE` or `BS_ADDR` that is
  not RAM is answered however the SoC answers it.
- **Concealment**, and resynchronisation without a reset: `h264_dec`'s.
