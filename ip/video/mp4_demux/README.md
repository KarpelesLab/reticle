# `mp4_demux`

An MP4 demultiplexer: a file in through a read port, its H.264 and AAC
samples out. Video leaves as an Annex B byte stream with the `avcC`'s
parameter sets put in, which is what `h264_parse` takes; audio as raw
access units, which is what `aac_dec` takes in raw mode. Each sample
carries its decode time, its composition offset and its sync flag, for an
A/V sync stage that does not exist yet.

Written from ISO/IEC 14496-12 (boxes, sample tables), 14496-14 (`esds`)
and 14496-15 (`avcC`, length-prefixed NAL units) as the author knows
them. **No other demultiplexer's source was read.** ffmpeg and ffprobe
9.0.1 were run as black boxes, to make files and to say what is in them;
*Checked, and only quoted* below says which facts came from which.

**Nothing in this package has been run on a board**, and no reader for
its read port exists yet. What is proved is what `tests/ip_mp4_demux.rs`
checks in simulation and what the FPGA flow reports.

| module | what it is |
|---|---|
| `mp4_demux` | the package's `top`: the machine, the read port, the four byte engines, the output |
| `mp4_demux_rom` | the program the machine runs, 492 instructions; **generated** by `tools/mp4_demux_model.py rom` |
| `mp4_demux_cls` | the box types the program knows, as a comparator; **generated** by the same |

## The ports

| port | dir | what |
|---|---|---|
| `clk`, `rst_n` | in | one clock; reset asynchronous, active low |
| `start` | in | a pulse while idle: read the file from the beginning |
| `cfg_size[31:0]` | in | the file's length in bytes; must hold while `busy` |
| `busy`, `done`, `err`, `err_code[4:0]` | out | `done` or `err` when `busy` falls, until the next `start` |
| `rd_req`, `rd_addr[31:0]`, `rd_len[31:0]`, `rd_ack` | | a read request: held until `rd_ack` |
| `rd_data[7:0]`, `rd_valid`, `rd_ready` | | the `rd_len` bytes from `rd_addr`, in order, and no others |
| `rd_err` | in | the reader cannot deliver: error 6 |
| `info_valid`, `has_video`, `has_audio` | out | the `moov` has been read; which tracks there are |
| `v_timescale[31:0]`, `a_timescale[31:0]` | out | each track's ticks a second (`mdhd`) |
| `v_edit[31:0]`, `a_edit[31:0]` | out | each track's edit: the media time shown at the movie's start |
| `a_sfi[3:0]`, `a_chan[1:0]` | out | `samplingFrequencyIndex` and `channelConfiguration` (1 or 2) |
| `s_data[7:0]`, `s_first`, `s_last` | out | a sample's bytes, its first and its last marked |
| `s_end` | out | with `s_last`: the track's last sample |
| `s_dts[31:0]`, `s_cto[31:0]`, `s_sync` | out | decode time, composition offset (signed), sync sample; they hold for the whole sample |
| `v_valid`, `v_ready`, `v_hold` | | the bytes on `s_*` are video's; `v_hold` keeps the next video sample from starting |
| `a_valid`, `a_ready`, `a_hold` | | the same for audio |

`rd_req`, `v_valid`, `a_valid` and every `s_*` are registers. `rd_ready`
is not: it is `v_ready` or `a_ready` and this block's registers, because
a sample's bytes go from the reader to the consumer with one register
between them.

### Wiring the decoders

```verilog
h264_parse u_video (.in_byte(s_data), .in_valid(v_valid), .in_ready(v_ready),
                    .in_last(s_end), ...);
aac_dec    u_audio (.cfg_raw(1'b1), .cfg_sfi(a_sfi), .cfg_chan(a_chan),
                    .in_data(s_data), .in_valid(a_valid), .in_ready(a_ready),
                    .in_last(s_last), ...);
```

`feeds_the_decoders` builds exactly this and holds both decoders' output
to what they give on ffmpeg's extraction. Note the two `in_last`s: the
parser's means *end of stream* and takes `s_end`, the audio decoder's
means *end of access unit* and takes `s_last`.

A presentation time is `s_dts + s_cto - edit` ticks of the track's
timescale; ffprobe's `pts` for every packet of the corpus is that number.

## The design, and why

### The file comes through a read port, not a stream

`rd_addr` and `rd_len` out, bytes back. An MP4 file's index (`moov`) may
come after its data (`mdat`), and ffmpeg writes it there unless asked not
to: a forward stream would have to hold the whole `mdat` before it knew
what was in it. With a read port the demultiplexer steps over the `mdat`
by adding its size to an address, and either order costs the same. The
port is what an SD card or memory reader gives naturally.

The demultiplexer never asks for a byte past `cfg_size`: a box, a table
entry or a sample that lies past the end is error 5, raised before the
request. That is why it needs the size, and it is how a truncated file is
reported instead of hanging the reader.

Addresses and lengths are 32 bits. A file past 4 GiB cannot be addressed
and anything in a file that needs more -- a 64-bit box size, a `co64`
offset, a version 1 edit time with a non-zero high word -- is refused
(error 3, or 16 for the edit). The 64-bit *forms* are read: a `co64` or a
64-bit `mdat` size whose high word is zero is taken.

### No table is held; a program walks them

A track's samples are described by six tables -- sizes (`stsz`), chunk
offsets (`stco`/`co64`), samples per chunk (`stsc`), durations (`stts`),
composition offsets (`ctts`), sync samples (`stss`) -- each as long as
the track. All six are read strictly forwards as the samples go by. So
the demultiplexer keeps, per track, **a cursor into each table and the
entry it is on**, thirty words in all, and reads the next entry through
the read port when the current one runs out: four to twelve bytes at a
time. Memory does not grow with the file.

That bookkeeping is some forty decisions a sample over 32-bit numbers,
for two tracks, with nothing urgent about any of it, and as a state
machine it would be a few hundred states each with its own adder. It is
a **program** instead: 492 instructions for an accumulator machine with
one adder, a 128-word register file and a program ROM, both block RAM.
The program is `PROGRAM` in `tools/mp4_demux_model.py`, where it reads as
the algorithm does; the same script assembles it into `mp4_demux_rom.v`
and runs it in a model of the datapath, so the program was debugged
before there was any RTL. An instruction takes three cycles. A sample
costs about 80 instructions, some 240 cycles, next to the one cycle a
byte its payload takes.

**What it costs the reader.** For `ff_tail` (36 samples, 7 679 bytes):
229 requests, of which 36 are samples, 2 are the `avcC` and `esds`, and
191 are reads of one to eight bytes -- 135 of them before the first
sample, to walk the `moov` and start each table, and 56 after it, one or
two a sample (its size; its chunk's offset; now and then a duration or a
sync entry). Those small reads go
back into the `moov` between samples, so **a reader on a block device
wants a cache of a few blocks**: the six cursors of a track move forward
a few bytes at a time and stay within six blocks. Without one, every
sample costs a seek. This demultiplexer does not provide that cache.

### One sample at a time, in file order, with a hold per track

The next sample given out is the one that **lies first in the file**
among the tracks that have one left. A muxer interleaves by time, so
file order is nearly time order, and it keeps the reads of the `mdat`
moving forwards.

A file is not obliged to be interleaved well, and a sync stage will want
to stop one stream without stopping the other. `v_hold` and `a_hold` do
that: a held track is passed over when the next sample is chosen, and if
every track with a sample left is held the demultiplexer waits. They are
looked at between samples only; a sample that has started is finished.
The alternative considered was to look at `v_ready` and `a_ready` before
choosing, and it was rejected: a source that waits for `ready` before it
raises `valid` deadlocks against a consumer that waits for `valid`, which
a consumer is allowed to do.

One sample is in flight at a time, so the two streams share one data bus
and one set of sample fields, and `v_valid`/`a_valid` say whose they are.
A consumer that stalls in the middle of a sample stalls the other stream
too; a FIFO per stream, or the holds, is the remedy.

### Video: lengths out, start codes in, parameter sets when needed

Each NAL unit's length field (one to four bytes, `lengthSizeMinusOne`) is
replaced by a start code. The parameter sets of the `avcC` are kept, with
their start codes, in a 2 048-byte block RAM, and are given out **in
front of the first IDR slice of every sample that has one**, unless a
parameter set has already gone by in that sample. Every sync point then
carries what a decoder needs to start there, and a later seek costs
nothing extra. A start code is four bytes for the first thing given out
for a sample and for every parameter set, three otherwise.

Both rules are ffmpeg's `h264_mp4toannexb`'s, **measured, not read**: on
ordinary files the output is byte for byte the same. ffmpeg's rule has
more state than this one, and on unusual samples the two part; each of
these was measured with a made-up file and is recorded, not matched:

| the sample | ffmpeg | here |
|---|---|---|
| an SPS but no PPS before the IDR slice (or the reverse) | puts in the missing kind | puts in nothing |
| parameter sets in a sample of their own, the IDR picture in the next | puts in nothing | puts them in again |
| an IDR slice after a non-IDR slice in one sample | puts them in a second time | once a sample |
| IDR samples of made-up slices one after another (seen once; the cause was not isolated, and ffmpeg may be reading the slice header) | put in nothing for the later ones | puts them in |
| a NAL unit of length zero | steps over it | error 20 |
| a sample of no bytes | steps over it | error 19 |

The last two are refused so that every sample in the tables is exactly
one run of bytes from `s_first` to `s_last`.

### Timestamps

`s_dts` is the running sum of `stts` durations, `s_cto` the `ctts` entry
(zero without a `ctts`), both in the track's timescale, which is on
`v_timescale`/`a_timescale`. `s_dts` wraps at 2^32 ticks: thirteen hours
at 90 kHz. `s_cto` is the 32 bits of the file; a version 1 `ctts` makes
it negative, and nothing here depends on the version.

**Edit lists are surfaced, not applied.** Nearly every file has one:
ffmpeg writes the AAC encoder's 1 024 samples of priming as an edit
starting at media time 1 024, and the delay of B pictures as a video edit.
The demultiplexer gives out every sample of the track and puts the edit's
media time on `v_edit`/`a_edit`; subtracting it, and discarding what
falls before zero, is the sync stage's work. Only one plain edit is
taken (see below), and an edit's *duration* is not looked at, so a track
trimmed at its end is given out whole.

## What is refused

Everything refused ends in `err` with a code, never in a hang: the tests
run every one under a cycle limit. A read in progress is taken to its
end and dropped first, so the reader is left idle.

| code | refused |
|---|---|
| 1 | the file ends and there was no `moov` |
| 2 | **fragmented MP4**: a `moof`, or an `mvex` in the `moov` |
| 3 | a box size, a box end or a chunk offset past 32 bits |
| 4 | a box smaller than its own header; size 0 ("to the end of the file") inside the `moov` |
| 5 | something lies past `cfg_size`: a truncated file |
| 6 | the reader raised `rd_err` |
| 7 | **encryption**: an `encv` or `enca` sample entry |
| 8 | **a second video track, or a second audio track** |
| 9 | no video track and no audio track |
| 10 | a sample description table without exactly one entry |
| 11 | a video track that is not `avc1` with an `avcC` (HEVC, `avc3`, MPEG-4 part 2, ...) |
| 12 | an audio track that is not ISO `mp4a` with an `esds` (MP3 in `.mp3`, AC-3, a QuickTime version 1 or 2 sound description) |
| 13 | an `avcC` that is not version 1 or ends inside a parameter set, or parameter sets that with their start codes pass 2 048 bytes |
| 14 | an `esds` whose descriptors are not ES, DecoderConfig, DecoderSpecificInfo in that order, with a URL, or whose `objectTypeIndication` is not 0x40 |
| 15 | an AudioSpecificConfig that is not AAC LC (`audioObjectType` 2) with 1 024-sample frames, an indexed sampling rate and one or two channels -- what `aac_dec` cannot take is refused here, before any audio |
| 16 | **an edit list that is not one plain edit**: two or more entries, an empty edit, a rate other than one, a 64-bit time that does not fit |
| 17 | a sample table missing (`stts`, `stsc`, `stsz`, `stco`) or shorter than the samples; an `mdhd` of a version past 1 |
| 18 | compact sample sizes (`stz2`) |
| 19 | a sample of no bytes |
| 20 | a NAL unit of no bytes, or one that runs past its sample |

Tracks that are neither video nor audio (text, hint, timecode) are
stepped over, and so is every box not named in this document.

After `err` the streams are dead: a sample that had started is not
finished and gets no `s_last`. Codes 17, 19, 20 and 5 can come after
samples have gone out, because the tables are read as they are needed.

## Checked, and only quoted

**Checked against ffmpeg 9.0.1**, by `tools/mp4_demux_files.py check`
when the corpus was written, on all seventeen readable files, and held
again on the RTL by the tests through what the corpus records:

* the video stream is, byte for byte, `ffmpeg -c copy -bsf:v
  h264_mp4toannexb -f h264`; the audio, byte for byte, `-c copy -f data`
  cut at ffprobe's packet sizes;
* every sample's presentation time, `dts + cto - edit`, is ffprobe's
  `pts`; its decode time is ffprobe's `dts`; the sync flag is ffprobe's
  key flag;
* that covers, read by ffmpeg the same way as here: `moov` after and
  before `mdat`; `stco` and `co64`; a 64-bit `mdat` size; an `mdat` of
  size 0; NAL lengths of 1, 2, 3 and 4 bytes; `stsc` runs of several
  samples a chunk; a uniform `stsz`; `ctts` versions 0 and 1; `mdhd` and
  `elst` versions 0 and 1; a track order of audio first; `hdlr` after
  `minf`; short descriptor lengths in the `esds`; several SPS and PPS.

Three places where ffmpeg and the file part, measured and decided for
the file:

* with a version 1 `ctts`, ffprobe's `dts` is the file's less the most
  negative offset of the track. The demultiplexer gives the file's; the
  presentation times agree.
* a video track without an `stss` is all sync samples by 14496-12 8.6.2,
  and that is what `s_sync` says; ffprobe marks such packets by what its
  own H.264 parser finds. Not compared for such a track.
* ffmpeg honours an edit's duration and drops what lies past it. Not
  done here (above).

**Only quoted from the standards**, and so only as good as the reading:

* every refusal. ffmpeg reads several of the files this refuses, and
  nothing checks that a refused construct is rare in practice;
* the layout of the `esds` descriptors, beyond the one form ffmpeg
  writes and the short-length form the writer makes;
* the fixed sizes stepped over in a sample entry (78 bytes for `avc1`,
  28 for `mp4a`);
* `stsc`'s meaning where its `first_chunk`s are not increasing, which is
  not handled at all: an entry is taken when its chunk comes up.

**Files from one muxer.** Every readable file is ffmpeg's muxer's or the
writer's in `tools/mp4_demux_files.py`, which is the same author's
reading of the same standard as the model. A file from another muxer --
GPAC, a phone, a camera -- has not been tried; MP4Box was not installed.

## The tests

`tests/ip_mp4_demux.rs`, on `testdata/ip/mp4_demux_corpus.txt`: 55 files,
each in full, with the model's account of it and ffmpeg's extraction.

| test | holds |
|---|---|
| `ffmpegs_files_come_out_as_ffmpeg_extracts_them` | `ff_tail` (`moov` last) and `ff_head` (`moov` first): both streams byte for byte ffmpeg's, every time ffprobe's, with all four handshakes stalling |
| `every_file_matches_the_model` | the 17 readable files: every sample's fields and bytes, the order across tracks, the info ports, and the read requests, one by one |
| `refuses_what_it_does_not_take` | the 38 broken files, one fault each, every code from 1 to 20; and `rd_err` |
| `a_refusal_leaves_nothing_behind` | four files read after a refused one on the same instance |
| `holds_and_stalls_change_the_order_and_nothing_else` | video held until the audio is done, audio held for three pictures, and everything stalled irregularly |
| `a_deliberate_fault_is_caught` | two faults put into the RTL each fail the comparisons |
| `feeds_the_decoders` | `h264_parse` and `aac_dec` behind the demultiplexer: 3 293 tokens and 4 frames of PCM equal to theirs on ffmpeg's extraction |

Each test's comment says what it would and would not catch. **The fault
test earned its place**: its first version put four-byte start codes
everywhere and compared `ff_tail` with ffmpeg -- and passed. `ff_tail`'s
pictures are one slice each, so its only three-byte start codes are the
ones behind the parameter sets. `ff_head` was remade with two slices a
picture, and the test now asserts both that `ff_head` catches the fault
and that `ff_tail` does not.

What the tests do not catch: a misreading the model, the RTL and ffmpeg
share; a layout the corpus lacks; two faults in one file, where which is
reported is the program's order.

## Resources

`reticle fpga ip/video/mp4_demux/rtl/mp4_demux_rom.v
ip/video/mp4_demux/rtl/mp4_demux_cls.v ip/video/mp4_demux/rtl/mp4_demux.v
--top mp4_demux --device xc7a100t-fgg484 --speed-grade 2 --report`:

| | |
|---|---|
| LUT6 | 1 564 (2.5 % of the part's 63 400) |
| flip-flops | 541 (537 `FDCE`, 4 `FDPE`) |
| `CARRY4` | 66 |
| block RAM | 1 `RAMB36E1` + 2 `RAMB18E1`: the register file, the program, the parameter sets |
| DSP | none |
| logic depth | 6 lookup tables |

## Timing

The package has 339 port bits, more than the part has pins, so it was
placed and routed inside `testdata/ip/mp4_demux_fpga.v`, which puts a
register between every port and a pin and brings the wide outputs out a
byte at a time; `testdata/ip/mp4_demux_fpga.xdc` puts its 46 pins in
banks 34 and 35 and asks for 10 ns:

```sh
reticle fpga ip/video/mp4_demux/rtl/*.v testdata/ip/mp4_demux_fpga.v \
    --top mp4_demux_fpga --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/mp4_demux_fpga.xdc --timing-driven \
    --bitstream /tmp/mp4/t.bit --output-dir /tmp/mp4
```

| `--place-seed` | routed estimate | bitstream decoded back |
|---|---|---|
| 1 (the default) | **5.59 ns** | 105 854 bits, none unexplained |
| 2 | **5.59 ns** | 105 000 bits, none unexplained |
| 3 | **5.62 ns** | 106 348 bits, none unexplained |

**100 MHz closes with room**: the latest path is a little over half the
period. In each build every signal routed, every set bit decoded back
through the database with none unexplained, and the interconnect the
bits select is exactly what the router chose. This is the flow's delay
model, fitted to Vivado's timer, and not a measurement on a part.

## What is and is not proved

Proved, in simulation, by the tests above: the RTL gives ffmpeg's bytes
and ffprobe's times on ffmpeg's files; gives the model's samples and
makes the model's reads on seventeen files of varied layout; reports
every refusal with its code and leaves the reader idle; is unmoved by
stalls; feeds the two decoders. And by the flow: it maps, places, routes
and meets 10 ns in the estimate.

Not proved:

* anything on a part, or behind a real reader;
* a file larger than 8 KB. Addresses near 2^32, a `stts` run in the
  millions and a `s_dts` wrap are arithmetic the tests never reach;
* a file from a muxer other than ffmpeg's;
* that what is refused is rare.

## Regenerating

```sh
python3 tools/mp4_demux_model.py rom ip/video/mp4_demux/rtl      # the program and the box types
python3 tools/mp4_demux_files.py files /tmp/mp4                  # needs ffmpeg with libx264
python3 tools/mp4_demux_files.py check /tmp/mp4                  # the model and the microcode against ffmpeg
python3 tools/mp4_demux_files.py corpus /tmp/mp4 testdata/ip/mp4_demux_corpus.txt
python3 tools/mp4_demux_model.py demux file.mp4                  # what the model makes of a file
```

Changing `PROGRAM` changes the ROM and the read requests the corpus
records, so regenerate both.
