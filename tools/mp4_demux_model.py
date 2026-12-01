#!/usr/bin/env python3
"""The model of `ip/video/mp4_demux`, and the generator of its microcode.

Two things live here, and they are deliberately two readings of the same
format:

* `demux(data)` is **the specification**: an MP4 file in, each track's
  samples out with their decode time, composition offset and sync flag,
  video already in Annex B form. It is written the obvious way -- parse
  the whole `moov`, load every table, compute every sample's offset --
  from ISO/IEC 14496-12 (boxes and sample tables), 14496-14 (`esds`) and
  14496-15 (`avcC`, length-prefixed NAL units). No other demultiplexer's
  source was read.
* `Machine(data)` runs **the microcode the hardware runs**, the program
  in `PROGRAM` below, on a model of the hardware's datapath: an
  accumulator, a word register fed by the read port, a register file of
  128 words, and the four byte-level engines (sample copy, NAL framing,
  `avcC`, `esds`). It holds no table: it keeps a cursor into each and
  reads an entry when it needs one, which is the design README.md
  describes. Its output must equal `demux`'s on every file, and the read
  requests it makes are what the RTL is held to.

`tools/mp4_demux_files.py` holds both to ffmpeg's extraction of the same
files.

    mp4_demux_model.py rom <rtl dir>    write mp4_demux_rom.v and mp4_demux_cls.v
    mp4_demux_model.py list             the assembled program
    mp4_demux_model.py demux <file>     what the model makes of a file
"""

import struct
import sys

# ---------------------------------------------------------------------------
# What is refused, and the code each refusal carries on `err_code`
# ---------------------------------------------------------------------------

ERR_NOMOOV = 1      # the file ends, and no `moov` was found
ERR_FRAG = 2        # `moof` or `mvex`: a fragmented file
ERR_BIG = 3         # a size or an offset that needs more than 32 bits
ERR_BOX = 4         # a box smaller than its own header
ERR_TRUNC = 5       # something lies past the end of the file
ERR_READ = 6        # the reader raised `rd_err`
ERR_ENCRYPTED = 7   # an `encv` or `enca` sample entry
ERR_MULTI = 8       # a second video track, or a second audio track
ERR_NOTRACK = 9     # no video track and no audio track
ERR_STSD = 10       # a sample description table without exactly one entry
ERR_VCODEC = 11     # a video track that is not `avc1` with an `avcC`
ERR_ACODEC = 12     # an audio track that is not ISO `mp4a` with an `esds`
ERR_AVCC = 13       # an `avcC` that does not parse, or parameter sets over 2048 bytes
ERR_ESDS = 14       # an `esds` that does not parse, or is not MPEG-4 audio
ERR_ASC = 15        # an AudioSpecificConfig the decoder does not take
ERR_EDIT = 16       # an edit list that is not one plain edit
ERR_TABLE = 17      # a sample table missing, or shorter than the samples
ERR_STZ2 = 18       # compact sample sizes
ERR_SAMPLE = 19     # a sample of no bytes
ERR_NAL = 20        # a NAL unit of no bytes, or one that runs past its sample

ERROR_NAMES = {
    0: "none", 1: "no moov", 2: "fragmented", 3: "past 32 bits", 4: "box size",
    5: "truncated", 6: "read error", 7: "encrypted", 8: "two tracks of a kind",
    9: "no track", 10: "sample descriptions", 11: "video codec", 12: "audio codec",
    13: "avcC", 14: "esds", 15: "AudioSpecificConfig", 16: "edit list",
    17: "sample table", 18: "stz2", 19: "empty sample", 20: "NAL length",
}

# The parameter sets are kept, start codes and all, in a block RAM this deep.
PARAM_BYTES = 2048

M32 = 0xFFFFFFFF


class Refused(Exception):
    def __init__(self, code):
        Exception.__init__(self, ERROR_NAMES[code])
        self.code = code


# ---------------------------------------------------------------------------
# The specification
# ---------------------------------------------------------------------------

class Sample:
    def __init__(self, offset, raw, dts, cto, sync):
        self.offset = offset
        self.raw = raw      # the sample as the file holds it
        self.out = raw      # the bytes that leave the demultiplexer for it
        self.dts = dts
        self.cto = cto
        self.sync = sync


class TrackInfo:
    def __init__(self):
        self.kind = None
        self.timescale = 0
        self.edit = 0
        self.sfi = 0
        self.chan = 0
        self.lsz = 4
        self.sps = []
        self.pps = []
        self.asc = b""
        self.codec = False
        self.tables = {}
        self.samples = []
        self.last_duration = 0
        self.sizes = None


class Result:
    def __init__(self):
        self.error = 0
        self.tracks = []

    def order(self):
        """The samples in the order they are given out when neither
        stream is held: whichever track's next sample lies first in the
        file. Tracks are numbered as the `moov` lists them."""
        cursors = [0] * len(self.tracks)
        out = []
        while True:
            live = [i for i, t in enumerate(self.tracks) if cursors[i] < len(t.samples)]
            if not live:
                return out
            pick = live[0]
            if len(live) == 2:
                first = [self.tracks[i].samples[cursors[i]].offset for i in live]
                pick = live[0] if first[0] < first[1] else live[1]
            t = self.tracks[pick]
            out.append((t.kind, t.samples[cursors[pick]]))
            cursors[pick] += 1

    def events(self):
        last = {t.kind: t.samples[-1] for t in self.tracks if t.samples}
        return [(kind, s.dts, s.cto, s.sync, s is last[kind], s.out) for kind, s in self.order()]

    def info(self):
        return {t.kind: (t.timescale, t.edit, t.sfi, t.chan) for t in self.tracks}


class Reader:
    """The file, with every access checked against its length."""

    def __init__(self, data):
        self.data = data

    def get(self, pos, n):
        if pos + n > len(self.data):
            raise Refused(ERR_TRUNC)
        return self.data[pos:pos + n]

    def u(self, pos, n=4):
        return int.from_bytes(self.get(pos, n), "big")

    def u64(self, pos, code=ERR_BIG):
        v = self.u(pos, 8)
        if v > M32:
            raise Refused(code)
        return v


def boxes(f, pos, end, inside):
    """The boxes from `pos` to `end`: (type, payload start, box end)."""
    while pos < end:
        size = f.u(pos)
        kind = f.get(pos + 4, 4)
        payload = pos + 8
        if size == 1:
            size = f.u64(pos + 8)
            payload = pos + 16
        elif size == 0:
            if inside:
                raise Refused(ERR_BOX)
            size = len(f.data) - pos
        if size < payload - pos:
            raise Refused(ERR_BOX)
        if pos + size > M32:
            raise Refused(ERR_BIG)
        yield kind, payload, pos + size
        pos += size


def demux(data):
    """What the file holds, or the reason it is refused in `error`."""
    r = Result()
    try:
        parse(Reader(data), r)
    except Refused as e:
        r.error = e.code
        r.tracks = []
    return r


def parse(f, r):
    moov = None
    for kind, payload, end in boxes(f, 0, len(f.data), False):
        if kind == b"moof":
            raise Refused(ERR_FRAG)
        if kind == b"moov":
            moov = (payload, end)
            break
    if moov is None:
        raise Refused(ERR_NOMOOV)
    have = set()
    for kind, payload, end in boxes(f, moov[0], moov[1], True):
        if kind in (b"mvex", b"moof"):
            raise Refused(ERR_FRAG)
        if kind == b"trak":
            t = TrackInfo()
            parse_trak(f, t, payload, end)
            if t.kind is None:
                continue
            for name in ("stts", "stsc", "stsz", "stco"):
                if name not in t.tables:
                    raise Refused(ERR_TABLE)
            if not t.codec:
                raise Refused(ERR_VCODEC if t.kind == "video" else ERR_ACODEC)
            if t.kind in have:
                raise Refused(ERR_MULTI)
            have.add(t.kind)
            r.tracks.append(t)
    if not r.tracks:
        raise Refused(ERR_NOTRACK)
    for t in r.tracks:
        build_samples(f, t)
        if t.kind == "video":
            for s in t.samples:
                s.out = annexb(s.raw, t)


# Boxes that only hold other boxes, as far as this reader goes into them.
CONTAINERS = (b"mdia", b"minf", b"stbl", b"edts")


def parse_trak(f, t, pos, end):
    """One `trak`. A container's children are read where they lie, and a
    sample entry's children after its fixed fields, so the walk is flat:
    the next box header is either after this box or inside it."""
    while pos < end:
        for kind, payload, box_end in boxes(f, pos, pos + 8, True):
            pass
        pos = box_end
        if kind in CONTAINERS:
            pos = payload
        elif kind == b"moof":
            raise Refused(ERR_FRAG)
        elif kind == b"mdhd":
            version = f.u(payload, 1)
            if version > 1:
                raise Refused(ERR_TABLE)
            t.timescale = f.u(payload + (20 if version else 12))
        elif kind == b"hdlr":
            handler = f.get(payload + 8, 4)
            t.kind = {b"vide": "video", b"soun": "audio"}.get(handler)
        elif kind == b"elst":
            t.edit = edit_list(f, payload)
        elif kind == b"stsd":
            if f.u(payload + 4) != 1:
                raise Refused(ERR_STSD)
            pos = payload + 8
        elif kind == b"avc1":
            pos = payload + 78
        elif kind == b"mp4a":
            if f.u(payload + 8, 2) != 0:
                raise Refused(ERR_ACODEC)
            pos = payload + 28
        elif kind in (b"encv", b"enca"):
            raise Refused(ERR_ENCRYPTED)
        elif kind == b"avcC":
            avcc(f.get(payload, box_end - payload), t)
            t.codec = True
        elif kind == b"esds":
            esds(f.get(payload, box_end - payload), t)
            t.codec = True
        elif kind == b"stz2":
            raise Refused(ERR_STZ2)
        elif kind in (b"stts", b"ctts", b"stss", b"stsc", b"stco", b"co64"):
            count = f.u(payload + 4)
            name = "stco" if kind == b"co64" else kind.decode()
            t.tables[name] = (payload + 8, count, kind == b"co64")
        elif kind == b"stsz":
            t.tables["stsz"] = (payload + 12, f.u(payload + 8), False)
            t.uniform = f.u(payload + 4)


def edit_list(f, payload):
    """The media time of the one edit this reader takes: the time, in the
    track's timescale, that is presented at the start of the movie."""
    version = f.u(payload, 1)
    count = f.u(payload + 4)
    if count == 0:
        return 0
    if count != 1 or version > 1:
        raise Refused(ERR_EDIT)
    if version == 1:
        time = f.u64(payload + 16, ERR_EDIT)
        rate = f.u(payload + 24)
    else:
        time = f.u(payload + 12)
        if time == M32:
            raise Refused(ERR_EDIT)     # -1: an empty edit
        rate = f.u(payload + 16)
    if rate != 0x00010000:
        raise Refused(ERR_EDIT)
    return time


def avcc(b, t):
    """AVCDecoderConfigurationRecord, 14496-15 5.2.4.1."""
    def need(n, pos):
        if pos + n > len(b):
            raise Refused(ERR_AVCC)

    need(6, 0)
    if b[0] != 1:
        raise Refused(ERR_AVCC)
    t.lsz = (b[4] & 3) + 1
    pos, total = 5, 0
    for sets, mask in ((t.sps, 0x1F), (t.pps, 0xFF)):
        need(1, pos)
        count = b[pos] & mask
        pos += 1
        for _ in range(count):
            need(2, pos)
            n = (b[pos] << 8) | b[pos + 1]
            pos += 2
            if n == 0:
                raise Refused(ERR_AVCC)
            total += 4
            if total > PARAM_BYTES:
                raise Refused(ERR_AVCC)
            need(n, pos)
            total += n
            if total > PARAM_BYTES:
                raise Refused(ERR_AVCC)
            sets.append(b[pos:pos + n])
            pos += n


def esds(b, t):
    """ES_Descriptor, DecoderConfigDescriptor and the first two bytes of
    the AudioSpecificConfig: 14496-1 7.2.6.5 and 7.2.6.6, 14496-3 1.6.2.1."""
    pos = [4]

    def byte():
        if pos[0] >= len(b):
            raise Refused(ERR_ESDS)
        pos[0] += 1
        return b[pos[0] - 1]

    def tag(want):
        if byte() != want:
            raise Refused(ERR_ESDS)
        length = 0
        for i in range(4):
            v = byte()
            length = (length << 7) | (v & 0x7F)
            if not v & 0x80:
                return length
        raise Refused(ERR_ESDS)

    tag(3)
    byte()
    byte()
    flags = byte()
    if flags & 0x40:
        raise Refused(ERR_ESDS)         # a URL instead of a stream
    for _ in range((2 if flags & 0x80 else 0) + (2 if flags & 0x20 else 0)):
        byte()
    tag(4)
    if byte() != 0x40:
        raise Refused(ERR_ESDS)         # objectTypeIndication: MPEG-4 audio
    for _ in range(12):
        byte()
    length = tag(5)
    b0 = byte()
    if b0 >> 3 != 2:
        raise Refused(ERR_ASC)          # audioObjectType: AAC LC
    b1 = byte()
    t.sfi = ((b0 & 7) << 1) | (b1 >> 7)
    t.chan = (b1 >> 3) & 15
    if t.sfi == 15 or t.chan not in (1, 2) or b1 & 4:
        raise Refused(ERR_ASC)
    t.asc = b[pos[0] - 2:pos[0] - 2 + length]


def build_samples(f, t):
    """Every sample's place and time, from the tables read through."""
    def rows(name, width):
        addr, count, _ = t.tables[name]
        for i in range(count):
            yield [f.u(addr + i * width + 4 * j) for j in range(width // 4)]

    def expand(name):
        for count, value in rows(name, 8):
            for _ in range(count):
                yield value

    addr_size, count, _ = t.tables["stsz"]
    stts = expand("stts")
    ctts = expand("ctts") if "ctts" in t.tables else None
    sync = set(row[0] for row in rows("stss", 4)) if "stss" in t.tables else None
    stsc = list(rows("stsc", 12))
    addr_chunk, chunks, wide = t.tables["stco"]

    dts, chunk, per_chunk, entry = 0, 0, 0, 0
    while len(t.samples) < count:
        if chunk == chunks:
            raise Refused(ERR_TABLE)
        offset = f.u64(addr_chunk + 8 * chunk) if wide else f.u(addr_chunk + 4 * chunk)
        chunk += 1
        if entry < len(stsc) and stsc[entry][0] == chunk:
            per_chunk = stsc[entry][1]
            entry += 1
        if per_chunk == 0:
            raise Refused(ERR_TABLE)
        for _ in range(per_chunk):
            number = len(t.samples) + 1
            if number > count:
                break
            size = t.uniform or f.u(addr_size + 4 * (number - 1))
            if size == 0:
                raise Refused(ERR_SAMPLE)
            delta = next(stts, None)
            cto = next(ctts, None) if ctts is not None else 0
            if delta is None or cto is None:
                raise Refused(ERR_TABLE)
            if cto & 0x80000000:
                cto -= 1 << 32
            raw = f.get(offset, size)
            t.samples.append(Sample(offset, raw, dts & M32, cto, sync is None or number in sync))
            dts += delta
            t.last_duration = delta
            offset += size


def annexb(raw, t):
    """A sample's length-prefixed NAL units as an Annex B byte stream.

    The parameter sets of the `avcC` go in front of the sample's first
    IDR slice (nal_unit_type 5), unless a parameter set has already gone
    by in the same sample. A start code is four bytes for the first thing
    given out for a sample and for every parameter set, three otherwise.
    """
    out, pos, need = b"", 0, True
    while pos < len(raw):
        if pos + t.lsz > len(raw):
            raise Refused(ERR_NAL)
        n = int.from_bytes(raw[pos:pos + t.lsz], "big")
        pos += t.lsz
        if n == 0 or pos + n > len(raw):
            raise Refused(ERR_NAL)
        kind = raw[pos] & 31
        if kind in (7, 8):
            need = False
        if kind == 5 and need:
            need = False
            for unit in t.sps + t.pps:
                out += b"\0\0\0\1" + unit
        out += (b"\0\0\0\1" if (not out or kind in (7, 8)) else b"\0\0\1") + raw[pos:pos + n]
        pos += n
    return out


# ---------------------------------------------------------------------------
# The microcode
# ---------------------------------------------------------------------------
#
# An accumulator machine. `A` is the accumulator, `W` the word the read
# port last delivered (big-endian, the last four bytes of a read), `C` the
# carry of the last ADD or the borrow of the last SUB, `V` whether a read
# of more than four bytes had anything but zero in front of its last four.
#
#   LD m / ST m / ADD m / SUB m   the accumulator and a word of the register file
#   STW m                         store W
#   LDI n / ADDI n                a constant, -16384..16383
#   LDW / AW                      A <= W / W <= A
#   LDFS                          A <= the file's size
#   RD n                          read n (1..8) bytes at A into W; A += n
#   EMIT                          give out the sample of W bytes at A
#   RDX avcc|esds                 hand the W bytes at A to that parser
#   CLS                           classify W as a box type
#   JT a                          jump to a + the class
#   BCLS c, a                     branch if the class is c
#   BR c, a / BRN c, a            branch if a condition holds / does not
#   JMP a / JSR a / RET           one level of subroutine
#   SETF f / CLRF f               a flag
#   SETP n                        the register file's page: 0, 1, or 3 for
#                                 "the track being read", the number of
#                                 tracks kept so far
#   INCN / MARKV                  keep the track being read / as the video one
#   OUT r                         an output register <= A
#   ERR e / HALT                  stop
#
# A word of the register file is named `g.X` for a global (page 3) or `X`
# for a word of the current page's track.

FIELDS = ["KIND", "CODEC", "TSCALE", "EDIT",
          "STTS_A", "STTS_N", "STTS_RUN", "STTS_D", "DTS",
          "CTTS_A", "CTTS_N", "CTTS_RUN", "CTTS_O",
          "STSS_A", "STSS_N", "STSS_NEXT", "SAMPNO",
          "STSC_A", "STSC_N", "STSC_NEXT", "SPC", "CHUNK", "INCH",
          "STCO_A", "STCO_N", "CO64",
          "STSZ_A", "STSZ_U", "NSAMP", "POSS"]
GLOBALS = ["POS", "SIZE", "PAY", "NEXT", "MEND", "TEND", "T", "T2", "SZ"]

OPS = ["NOP", "LD", "ST", "STW", "ADD", "SUB", "LDI", "ADDI", "LDW", "AW", "LDFS",
       "JMP", "BR", "BRN", "JSR", "RET", "JT", "CLS", "BCLS", "RD", "EMIT", "RDX",
       "SETF", "CLRF", "SETP", "INCN", "MARKV", "OUT", "ERR", "HALT"]
CONDS = ["Z", "C", "V", "INMOOV", "INTRAK", "HAVEV", "HAVEA", "FIN0", "FIN1",
         "HOLD0", "HOLD1", "NTRK0", "NTRK2", "PAGE0", "FINP"]
FLAGS = ["INMOOV", "INTRAK", "HAVEV", "HAVEA", "SYNC", "END", "INFO", "FINP"]
OUTS = ["DTS", "CTO", "TSCALE", "EDIT"]
RDXS = ["avcc", "esds"]

# Box types and the two other constants the program compares W with.
CLASSES = ["other", "moov", "moof", "mvex", "trak", "mdia", "minf", "stbl", "edts",
           "mdhd", "hdlr", "elst", "stsd", "avc1", "mp4a", "encv", "enca", "avcC",
           "esds", "stts", "ctts", "stss", "stsc", "stsz", "stz2", "stco", "co64",
           "vide", "soun", "rate1"]


def class_value(name):
    if name == "rate1":
        return 0x00010000       # an edit's media_rate of one, 16.16
    return int.from_bytes(name.encode(), "big")


def jump_table(label, default, **targets):
    lines = ["%s:" % label]
    for name in CLASSES:
        lines.append("    JMP %s" % targets.get(name, default))
    return "\n".join(lines)


PROGRAM = """
; ---------------------------------------------------------------- the boxes
start:
    LDI 0
    ST g.POS
top:
    BRN INMOOV, toplevel
    BRN INTRAK, chkmoov
    LD g.POS
    SUB g.TEND
    BR C, box
    ; the trak has ended: keep it if it is video or audio
    CLRF INTRAK
    LD KIND
    BR Z, chkmoov
    LD STTS_A
    BR Z, e_table
    LD STSC_A
    BR Z, e_table
    LD STSZ_A
    BR Z, e_table
    LD STCO_A
    BR Z, e_table
    LD KIND
    ADDI -1
    BRN Z, t_audio
    LD CODEC
    BR Z, e_vcodec
    BR HAVEV, e_multi
    SETF HAVEV
    MARKV
    JMP t_keep
t_audio:
    LD CODEC
    BR Z, e_acodec
    BR HAVEA, e_multi
    SETF HAVEA
t_keep:
    INCN
chkmoov:
    LD g.POS
    SUB g.MEND
    BR C, box
    JMP play
toplevel:
    LDFS
    ST g.T
    LD g.POS
    SUB g.T
    BR C, box
    ERR NOMOOV

box:
    LD g.POS
    RD 4
    STW g.SIZE
    RD 4
    CLS
    ST g.PAY
    LD g.SIZE
    ADDI -1
    BRN Z, notlarge
    LD g.PAY                ; size 1: a 64-bit size follows the type
    RD 8
    BR V, e_big
    STW g.SIZE
    ST g.PAY
    JMP sized
notlarge:
    LD g.SIZE
    BRN Z, sized
    BR INMOOV, e_box        ; size 0, to the end of the file: top level only
    LDFS
    SUB g.POS
    ST g.SIZE
sized:
    LD g.PAY
    SUB g.POS
    ST g.T
    LD g.SIZE
    SUB g.T
    BR C, e_box             ; smaller than its own header
    LD g.POS
    ADD g.SIZE
    BR C, e_big
    ST g.NEXT
    BR INTRAK, in_trak
    JT tab_top
in_trak:
    JT tab_trak

c_moov:
    BR INMOOV, skip
    SETF INMOOV
    LD g.NEXT
    ST g.MEND
descend:
    LD g.PAY
    ST g.POS
    JMP top
skip:
    LD g.NEXT
    ST g.POS
    JMP top
c_trak:
    BRN INMOOV, skip
    SETF INTRAK
    LD g.NEXT
    ST g.TEND
    SETP 3
    LDI 0
    ST KIND
    ST CODEC
    ST TSCALE
    ST EDIT
    ST STTS_A
    ST CTTS_A
    ST STSS_A
    ST STSC_A
    ST STSZ_A
    ST STCO_A
    JMP descend

c_mdhd:
    LD g.PAY
    RD 1
    LDW
    BR Z, mdhd0
    ADDI -1
    BRN Z, e_table
    LD g.PAY
    ADDI 20
    JMP mdhd_r
mdhd0:
    LD g.PAY
    ADDI 12
mdhd_r:
    RD 4
    STW TSCALE
    JMP skip
c_hdlr:
    LD g.PAY
    ADDI 8
    RD 4
    CLS
    BCLS vide, h_video
    BCLS soun, h_audio
    LDI 0
    ST KIND
    JMP skip
h_video:
    LDI 1
    ST KIND
    JMP skip
h_audio:
    LDI 2
    ST KIND
    JMP skip
c_elst:
    LD g.PAY
    RD 1
    STW g.T                 ; version
    ADDI 3
    RD 4                    ; entry_count
    ST g.T2
    LDW
    BR Z, skip
    ADDI -1
    BRN Z, e_edit
    LD g.T
    BR Z, elst0
    ADDI -1
    BRN Z, e_edit
    LD g.T2
    ADDI 8
    RD 8                    ; media_time, 64 bits: -1 and anything large set V
    BR V, e_edit
    JMP elst_r
elst0:
    LD g.T2
    ADDI 4
    RD 4
    ST g.T2
    LDW
    ADDI 1
    BR Z, e_edit            ; media_time -1: an empty edit
    LD g.T2
elst_r:
    STW EDIT
    RD 4
    CLS
    BCLS rate1, skip
    JMP e_edit
c_stsd:
    JSR count
    ST g.POS                ; the first sample entry
    LDW
    ADDI -1
    BRN Z, e_stsd
    JMP top
c_avc1:
    LD g.PAY
    ADDI 78
    ST g.POS
    JMP top
c_mp4a:
    LD g.PAY
    ADDI 8
    RD 2
    LDW
    BRN Z, e_acodec         ; a QuickTime sound description, version 1 or 2
    LD g.PAY
    ADDI 28
    ST g.POS
    JMP top
c_avcc:
    LD g.NEXT
    SUB g.PAY
    AW
    LD g.PAY
    RDX avcc
    JMP coded
c_esds:
    LD g.NEXT
    SUB g.PAY
    AW
    LD g.PAY
    RDX esds
coded:
    LDI 1
    ST CODEC
    JMP skip
c_stts:
    JSR count
    STW STTS_N
    ST STTS_A
    JMP skip
c_ctts:
    JSR count
    STW CTTS_N
    ST CTTS_A
    JMP skip
c_stss:
    JSR count
    STW STSS_N
    ST STSS_A
    JMP skip
c_stsc:
    JSR count
    STW STSC_N
    ST STSC_A
    JMP skip
c_stco:
    JSR count
    STW STCO_N
    ST STCO_A
    LDI 0
    ST CO64
    JMP skip
c_co64:
    JSR count
    STW STCO_N
    ST STCO_A
    LDI 1
    ST CO64
    JMP skip
c_stsz:
    JSR count
    STW STSZ_U
    RD 4
    STW NSAMP
    ST STSZ_A
    JMP skip
count:                      ; the word after a FullBox's version and flags
    LD g.PAY
    ADDI 4
    RD 4
    RET

; ------------------------------------------------------------ the tracks
play:
    BR NTRK0, e_notrack
    SETP 0
init:
    LDI 0
    ST DTS
    ST SAMPNO
    ST CHUNK
    ST INCH
    ST SPC
    ST STTS_RUN
    ST CTTS_RUN
    LD TSCALE
    OUT TSCALE
    LD EDIT
    OUT EDIT
    LD NSAMP
    BR Z, init_next
    CLRF FINP
    LD STSC_N
    BR Z, e_table
    LD STSC_A
    RD 4
    STW STSC_NEXT
    LD STSS_A
    BR Z, init_chunk
    LD STSS_N
    BR Z, init_chunk
    LD STSS_A
    RD 4
    ST STSS_A
    STW STSS_NEXT
init_chunk:
    JSR chunk
init_next:
    BRN PAGE0, init_done
    BRN NTRK2, init_done
    SETP 1
    JMP init
init_done:
    SETF INFO

; the next sample is the one that lies first in the file, of the tracks
; that have one and are not held
select:
    BR FIN0, sel_1only
    BR FIN1, sel_0only
    BR HOLD0, sel_try1
    BR HOLD1, sel_0
    SETP 0
    LD POSS
    SETP 1
    SUB POSS
    BR C, sel_0
    JMP sample
sel_try1:
    BR HOLD1, select
    JMP sel_1
sel_1only:
    BR FIN1, finish
    BR HOLD1, select
sel_1:
    SETP 1
    JMP sample
sel_0only:
    BR HOLD0, select
sel_0:
    SETP 0

sample:
    LD STSZ_U
    BRN Z, size_known
    LD STSZ_A
    RD 4
    ST STSZ_A
    LDW
size_known:
    BR Z, e_sample
    ST g.SZ
stts:
    LD STTS_RUN
    BRN Z, ctts
    LD STTS_N
    BR Z, e_table
    ADDI -1
    ST STTS_N
    LD STTS_A
    RD 4
    STW STTS_RUN
    RD 4
    STW STTS_D
    ST STTS_A
    JMP stts
ctts:
    LD CTTS_A
    BR Z, cto               ; no table: the offset is zero, and so is A
ctts_run:
    LD CTTS_RUN
    BRN Z, ctts_have
    LD CTTS_N
    BR Z, e_table
    ADDI -1
    ST CTTS_N
    LD CTTS_A
    RD 4
    STW CTTS_RUN
    RD 4
    STW CTTS_O
    ST CTTS_A
    JMP ctts_run
ctts_have:
    ADDI -1
    ST CTTS_RUN
    LD CTTS_O
cto:
    OUT CTO
    LD DTS
    OUT DTS
    LD SAMPNO
    ADDI 1
    ST SAMPNO
    LD STSS_A
    BR Z, sync              ; no table: every sample is a sync sample
    LD STSS_N
    BR Z, nosync
    LD SAMPNO
    SUB STSS_NEXT
    BRN Z, nosync
    LD STSS_N
    ADDI -1
    ST STSS_N
    BR Z, sync
    LD STSS_A
    RD 4
    ST STSS_A
    STW STSS_NEXT
sync:
    SETF SYNC
    JMP ends
nosync:
    CLRF SYNC
ends:
    CLRF END
    LD NSAMP
    ADDI -1
    ST NSAMP
    BRN Z, emit
    SETF END
    SETF FINP
emit:
    LD g.SZ
    AW
    LD POSS
    EMIT
    LD POSS
    ADD g.SZ
    ST POSS
    LD DTS
    ADD STTS_D
    ST DTS
    LD STTS_RUN
    ADDI -1
    ST STTS_RUN
    LD INCH
    ADDI -1
    ST INCH
    BRN Z, select
    BR FINP, select
    JSR chunk
    JMP select
finish:
    HALT

; the next chunk: its offset, and how many samples it holds
chunk:
    LD STCO_N
    BR Z, e_table
    ADDI -1
    ST STCO_N
    LD CHUNK
    ADDI 1
    ST CHUNK
    LD CO64
    BRN Z, chunk64
    LD STCO_A
    RD 4
    JMP chunk_at
chunk64:
    LD STCO_A
    RD 8
    BR V, e_big
chunk_at:
    ST STCO_A
    STW POSS
    LD STSC_N
    BR Z, chunk_count
    LD CHUNK
    SUB STSC_NEXT
    BRN Z, chunk_count
    LD STSC_A               ; this chunk starts the next stsc entry
    ADDI 4
    RD 4
    STW SPC
    ADDI 4
    ST STSC_A
    LD STSC_N
    ADDI -1
    ST STSC_N
    BR Z, chunk_count
    LD STSC_A
    RD 4
    STW STSC_NEXT
chunk_count:
    LD SPC
    BR Z, e_table
    ST INCH
    RET

; ------------------------------------------------------------- refusals
e_frag:
    ERR FRAG
e_big:
    ERR BIG
e_box:
    ERR BOX
e_enc:
    ERR ENCRYPTED
e_multi:
    ERR MULTI
e_notrack:
    ERR NOTRACK
e_stsd:
    ERR STSD
e_vcodec:
    ERR VCODEC
e_acodec:
    ERR ACODEC
e_edit:
    ERR EDIT
e_table:
    ERR TABLE
e_stz2:
    ERR STZ2
e_sample:
    ERR SAMPLE
""" + jump_table("tab_top", "skip", moov="c_moov", moof="e_frag", mvex="e_frag", trak="c_trak") + "\n" + jump_table(
    "tab_trak", "skip", moof="e_frag", mdia="descend", minf="descend", stbl="descend", edts="descend",
    mdhd="c_mdhd", hdlr="c_hdlr", elst="c_elst", stsd="c_stsd", avc1="c_avc1", mp4a="c_mp4a",
    encv="e_enc", enca="e_enc", avcC="c_avcc", esds="c_esds", stts="c_stts", ctts="c_ctts",
    stss="c_stss", stsc="c_stsc", stsz="c_stsz", stz2="e_stz2", stco="c_stco", co64="c_co64")

ROM_WORDS = 512
ERR_INTERNAL = 31


def assemble(text=PROGRAM):
    """The program as a list of (op, a, addr) and the label table.

    A word is 20 bits: op[19:15], a[14:9], addr[8:0]. LDI and ADDI take
    {a, addr} as one signed 15-bit constant."""
    labels, lines = {}, []
    for line in text.splitlines():
        line = line.split(";")[0].strip()
        if not line:
            continue
        if line.endswith(":"):
            assert line[:-1] not in labels, line
            labels[line[:-1]] = len(lines)
            continue
        op, _, rest = line.partition(" ")
        lines.append((op, [x.strip() for x in rest.split(",")] if rest.strip() else []))
    errors = {k[4:]: v for k, v in globals().items() if k.startswith("ERR_")}

    def mem(name):
        if name.startswith("g."):
            return 32 + GLOBALS.index(name[2:])
        return FIELDS.index(name)

    code = []
    for op, args in lines:
        a, addr = 0, 0
        if op in ("LD", "ST", "STW", "ADD", "SUB"):
            a = mem(args[0])
        elif op in ("LDI", "ADDI"):
            n = int(args[0])
            assert -16384 <= n < 16384
            a, addr = (n >> 9) & 63, n & 511
        elif op in ("JMP", "JSR", "JT"):
            addr = labels[args[0]]
        elif op in ("BR", "BRN"):
            a, addr = CONDS.index(args[0]), labels[args[1]]
        elif op == "BCLS":
            a, addr = CLASSES.index(args[0]), labels[args[1]]
        elif op == "RD":
            a = int(args[0])
            assert 1 <= a <= 8
        elif op == "RDX":
            a = RDXS.index(args[0])
        elif op in ("SETF", "CLRF"):
            a = FLAGS.index(args[0])
        elif op == "SETP":
            a = int(args[0])
        elif op == "OUT":
            a = OUTS.index(args[0])
        elif op == "ERR":
            a = errors[args[0]]
        else:
            assert not args, (op, args)
        code.append((OPS.index(op), a, addr))
    assert len(code) <= ROM_WORDS, len(code)
    assert len(FIELDS) <= 32 and len(GLOBALS) <= 32 and len(CLASSES) <= 32
    return code, labels


class Machine:
    """The hardware's datapath, an instruction at a time.

    `hold(kind)` says whether a track is held when the program asks; the
    default holds nothing. `reads` collects every read request as
    (address, length), `events` every sample as `Result.events` gives
    them, `info` what the info ports show.
    """

    def __init__(self, data, hold=None):
        self.data = data
        self.hold = hold or (lambda kind: False)
        self.code, self.labels = assemble()
        self.mem = [None] * 128
        self.reads = []
        self.events = []
        self.info = {}
        self.error = 0
        self.steps = 0

    def read(self, addr, n):
        if addr + n > len(self.data):
            raise Refused(ERR_TRUNC)
        if n:
            self.reads.append((addr, n))
        return self.data[addr:addr + n]

    def run(self):
        try:
            self.execute()
        except Refused as e:
            self.error = e.code
        return self

    def execute(self):
        A = W = pc = ra = 0
        C = V = False
        cls = page = ntrk = 0
        video = [False, False, False, False]
        flags = {f: False for f in FLAGS}
        fin = [True, True]
        outs = {}
        self.params = b""
        self.lsz = 4
        self.sfi = self.chan = 0
        while True:
            op, a, addr = self.code[pc]
            name = OPS[op]
            self.steps += 1
            assert self.steps < 50_000_000, "the program does not end"
            nxt = pc + 1
            m = (3 if a & 32 else page) * 32 + (a & 31)
            if name in ("LD", "ADD", "SUB"):
                assert self.mem[m] is not None, "word %d read before it is written, at %d" % (m, pc)
            if name == "LD":
                A = self.mem[m]
            elif name == "ST":
                self.mem[m] = A
            elif name == "STW":
                self.mem[m] = W
            elif name == "ADD":
                s = A + self.mem[m]
                A, C = s & M32, s > M32
            elif name == "SUB":
                C = A < self.mem[m]
                A = (A - self.mem[m]) & M32
            elif name in ("LDI", "ADDI"):
                n = (a << 9) | addr
                if n & 0x4000:
                    n -= 0x8000
                A = (n if name == "LDI" else A + n) & M32
            elif name == "LDW":
                A = W
            elif name == "AW":
                W = A
            elif name == "LDFS":
                A = len(self.data)
            elif name == "JMP":
                nxt = addr
            elif name in ("BR", "BRN"):
                cond = {
                    "Z": A == 0, "C": C, "V": V,
                    "INMOOV": flags["INMOOV"], "INTRAK": flags["INTRAK"],
                    "HAVEV": flags["HAVEV"], "HAVEA": flags["HAVEA"],
                    "FIN0": fin[0], "FIN1": fin[1],
                    "HOLD0": self.hold("video" if video[0] else "audio"),
                    "HOLD1": self.hold("video" if video[1] else "audio"),
                    "NTRK0": ntrk == 0, "NTRK2": ntrk == 2, "PAGE0": page == 0,
                    "FINP": fin[page & 1],
                }[CONDS[a]]
                if cond == (name == "BR"):
                    nxt = addr
            elif name == "JSR":
                ra, nxt = pc + 1, addr
            elif name == "RET":
                nxt = ra
            elif name == "JT":
                nxt = addr + cls
            elif name == "CLS":
                cls = 0
                for i, c in enumerate(CLASSES[1:]):
                    if W == class_value(c):
                        cls = i + 1
            elif name == "BCLS":
                if cls == a:
                    nxt = addr
            elif name == "RD":
                b = self.read(A, a)
                V = any(b[:-4])
                W = int.from_bytes(b[-4:], "big")
                A = (A + a) & M32
            elif name == "EMIT":
                raw = self.read(A, W)
                kind = "video" if video[page] else "audio"
                out = self.frame(raw) if video[page] else raw
                self.events.append((kind, outs["DTS"], signed(outs["CTO"]), flags["SYNC"], flags["END"], out))
            elif name == "RDX":
                b = self.read(A, W)
                t = TrackInfo()
                if RDXS[a] == "avcc":
                    avcc(b, t)
                    self.lsz = t.lsz
                    self.params = b"".join(b"\0\0\0\1" + u for u in t.sps + t.pps)
                else:
                    esds(b, t)
                    self.sfi, self.chan = t.sfi, t.chan
            elif name in ("SETF", "CLRF"):
                if FLAGS[a] == "FINP":
                    fin[page & 1] = name == "SETF"
                else:
                    flags[FLAGS[a]] = name == "SETF"
            elif name == "SETP":
                page = ntrk if a == 3 else a
            elif name == "INCN":
                ntrk += 1
            elif name == "MARKV":
                video[page] = True
            elif name == "OUT":
                outs[OUTS[a]] = A
                if OUTS[a] in ("TSCALE", "EDIT"):
                    kind = "video" if video[page] else "audio"
                    held = self.info.get(kind, (0, 0, 0, 0))
                    audio = (0, 0) if video[page] else (self.sfi, self.chan)
                    self.info[kind] = ((A, held[1]) if OUTS[a] == "TSCALE" else (held[0], A)) + audio
            elif name == "ERR":
                raise Refused(a)
            elif name == "HALT":
                return
            pc = nxt

    def frame(self, raw):
        """The NAL framing engine: `annexb` again, as the hardware does
        it, a unit at a time from a cache of the parameter sets."""
        out, pos, need = b"", 0, True
        while pos < len(raw):
            if len(raw) - pos < self.lsz:
                raise Refused(ERR_NAL)
            n = int.from_bytes(raw[pos:pos + self.lsz], "big")
            pos += self.lsz
            if n == 0 or n > len(raw) - pos:
                raise Refused(ERR_NAL)
            kind = raw[pos] & 31
            if kind in (7, 8):
                need = False
            if kind == 5 and need:
                out += self.params
                need = False
            out += (b"\0\0\0\1" if (not out or kind in (7, 8)) else b"\0\0\1") + raw[pos:pos + n]
            pos += n
        return out


def signed(v):
    return v - (1 << 32) if v & 0x80000000 else v


# ---------------------------------------------------------------------------
# The generated Verilog
# ---------------------------------------------------------------------------

def rom_verilog():
    code, labels = assemble()
    out = [
        "// Generated by tools/mp4_demux_model.py rom: do not edit.",
        "//",
        "// The demultiplexer's program: %d instructions of 20 bits, op[19:15]," % len(code),
        "// a[14:9], addr[8:0], read on the clock. The source is PROGRAM in",
        "// that script, where each instruction is explained; `mp4_demux_model.py",
        "// list` prints it with its addresses. Words past the program stop the",
        "// machine with error code 31, which nothing reaches.",
        "module mp4_demux_rom (",
        "    input  wire        clk,",
        "    input  wire [8:0]  addr,",
        "    output reg  [19:0] q",
        ");",
        "    reg [19:0] rom [0:%d];" % (ROM_WORDS - 1),
        "    initial begin",
    ]
    filler = (OPS.index("ERR") << 15) | (ERR_INTERNAL << 9)
    for i in range(ROM_WORDS):
        word = filler
        if i < len(code):
            op, a, addr = code[i]
            word = (op << 15) | (a << 9) | addr
        out.append("        rom[%d] = 20'h%05x;" % (i, word))
    out += ["    end", "    always @(posedge clk)", "        q <= rom[addr];", "endmodule", ""]
    return "\n".join(out)


def cls_verilog():
    out = [
        "// Generated by tools/mp4_demux_model.py rom: do not edit.",
        "//",
        "// The class of a 32-bit word as the program's CLS instruction sees it:",
        "// the box types the demultiplexer acts on, the two handler types, and",
        "// an edit's media_rate of one. Everything else is class 0.",
        "module mp4_demux_cls (",
        "    input  wire [31:0] w,",
        "    output reg  [4:0]  cls",
        ");",
        "    always @(*) begin",
        "        case (w)",
    ]
    for i, name in enumerate(CLASSES[1:]):
        out.append("            32'h%08x: cls = 5'd%d; // %s" % (class_value(name), i + 1, name))
    out += ["            default: cls = 5'd0;", "        endcase", "    end", "endmodule", ""]
    return "\n".join(out)


def listing():
    code, labels = assemble()
    by_addr = {}
    for name, at in labels.items():
        by_addr.setdefault(at, []).append(name)
    lines = []
    for i, (op, a, addr) in enumerate(code):
        for name in by_addr.get(i, []):
            lines.append("%s:" % name)
        lines.append("  %3d  %05x  %-5s %2d %3d" % (i, (op << 15) | (a << 9) | addr, OPS[op], a, addr))
    return "\n".join(lines)


def main(argv):
    if len(argv) == 3 and argv[1] == "rom":
        for name, text in (("mp4_demux_rom.v", rom_verilog()), ("mp4_demux_cls.v", cls_verilog())):
            with open("%s/%s" % (argv[2], name), "w", newline="\n") as f:
                f.write(text)
        print("%d instructions" % len(assemble()[0]))
    elif len(argv) == 2 and argv[1] == "list":
        print(listing())
    elif len(argv) == 3 and argv[1] == "demux":
        data = open(argv[2], "rb").read()
        r = demux(data)
        m = Machine(data).run()
        print("model: error %d (%s); microcode: error %d, %d reads, %d instructions" % (
            r.error, ERROR_NAMES[r.error], m.error, len(m.reads), m.steps))
        for t in r.tracks:
            print("%s: timescale %d, edit %d, sfi %d, chan %d, %d samples" % (
                t.kind, t.timescale, t.edit, t.sfi, t.chan, len(t.samples)))
        if r.error == 0:
            print("events equal" if m.events == r.events() else "EVENTS DIFFER")
            for kind, dts, cto, sync, end, out in r.events():
                print("  %s dts %d cto %d %s%s %d bytes" % (
                    kind[0], dts, cto, "sync" if sync else "    ", " end" if end else "", len(out)))
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv)
