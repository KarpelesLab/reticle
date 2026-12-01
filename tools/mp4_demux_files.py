#!/usr/bin/env python3
"""The files `ip/video/mp4_demux` is tested on, and the corpus they become.

Three kinds of file, and the reason for each:

* **ffmpeg's own** (`ff_*`): libx264 and the native AAC encoder muxed by
  ffmpeg's MP4 muxer, run as a black box. These are what the format looks
  like when somebody else writes it, and they are the ones whose
  demultiplexed streams are compared with ffmpeg's own extraction
  (`-c copy -bsf:v h264_mp4toannexb`, and the raw AAC packets).
* **re-muxed** (`mux_*`): the same samples written again by the writer in
  this file with a layout ffmpeg does not produce on request -- `co64`,
  a 64-bit `mdat` size, one- and two-byte NAL lengths, several samples a
  chunk, a version 1 `ctts`, a uniform `stsz`. ffmpeg still reads each of
  them, so its extraction is the reference for these too.
* **broken** (`bad_*`): one fault each, for the error port.

The writer follows ISO/IEC 14496-12 (boxes, sample tables), 14496-14
(`esds`) and 14496-15 (`avcC`); it shares no code with the model in
`mp4_demux_model.py`, which reads what this writes.

    mp4_demux_files.py files  <dir>            make every file (needs ffmpeg)
    mp4_demux_files.py check  <dir>            the model against ffmpeg, per file
    mp4_demux_files.py corpus <dir> <out.txt>  write the committed corpus
"""

import json
import os
import struct
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mp4_demux_model as model  # noqa: E402


# ---------------------------------------------------------------------------
# Boxes
# ---------------------------------------------------------------------------

def box(kind, payload=b"", large=False):
    """One box. `large` writes the 64-bit size form (size field 1)."""
    kind = kind.encode() if isinstance(kind, str) else kind
    if large:
        return struct.pack(">I4sQ", 1, kind, 16 + len(payload)) + payload
    return struct.pack(">I4s", 8 + len(payload), kind) + payload


def full(kind, version, flags, payload=b""):
    return box(kind, struct.pack(">I", (version << 24) | flags) + payload)


def descriptor(tag, payload, long_form=True):
    """An MPEG-4 descriptor (14496-1 8.3.3): tag, then the length seven
    bits a byte. ffmpeg always writes four length bytes; `long_form`
    false writes the shortest."""
    n = len(payload)
    if long_form:
        length = bytes([0x80 | (n >> 21) & 0x7F, 0x80 | (n >> 14) & 0x7F,
                        0x80 | (n >> 7) & 0x7F, n & 0x7F])
    else:
        assert n < 128
        length = bytes([n])
    return bytes([tag]) + length + payload


class Track:
    """What the writer needs to know about a track.

    `samples` is a list of (bytes, duration, composition offset, sync);
    `chunks` the number of samples in each chunk, in order.
    """

    def __init__(self, kind, timescale, samples, chunks=None, **opt):
        self.kind = kind
        self.timescale = timescale
        self.samples = samples
        self.chunks = chunks or [1] * len(samples)
        assert sum(self.chunks) == len(samples)
        self.opt = opt

    def o(self, name, default=None):
        return self.opt.get(name, default)


def runs(values):
    out = []
    for v in values:
        if out and out[-1][1] == v:
            out[-1][0] += 1
        else:
            out.append([1, v])
    return out


def avcc(sps, pps, lsz, tail=b""):
    profile = sps[0][1:4] if sps else b"\x42\xc0\x0a"
    out = b"\x01" + profile + bytes([0xFC | (lsz - 1), 0xE0 | len(sps)])
    for s in sps:
        out += struct.pack(">H", len(s)) + s
    out += bytes([len(pps)])
    for p in pps:
        out += struct.pack(">H", len(p)) + p
    return box("avcC", out + tail)


def esds(asc, oti=0x40, flags=0, long_form=True):
    dsi = descriptor(5, asc, long_form)
    dcd = descriptor(4, bytes([oti, 0x15]) + b"\0\0\0" + struct.pack(">II", 64000, 64000) + dsi,
                     long_form)
    extra = b""
    if flags & 0x80:
        extra += b"\0\x01"          # dependsOn_ES_ID
    if flags & 0x40:
        extra += b"\x03abc"         # URL
    if flags & 0x20:
        extra += b"\0\x02"          # OCR_ES_Id
    es = descriptor(3, struct.pack(">HB", 0, flags) + extra + dcd + descriptor(6, b"\x02", long_form),
                    long_form)
    return full("esds", 0, 0, es)


def sample_entry(t):
    if t.o("entry") is not None:
        return t.o("entry")
    head = b"\0" * 6 + struct.pack(">H", 1)
    if t.kind == "video":
        body = head + b"\0" * 16 + struct.pack(">HH", t.o("width", 64), t.o("height", 48))
        body += struct.pack(">II", 0x00480000, 0x00480000) + b"\0" * 4 + struct.pack(">H", 1)
        body += b"\0" * 32 + struct.pack(">Hh", 24, -1)
        body += t.o("pre_config", b"")
        body += avcc(t.o("sps", []), t.o("pps", []), t.o("lsz", 4), t.o("avcc_tail", b""))
        body += box("pasp", struct.pack(">II", 1, 1))
        return box(t.o("format", "avc1"), body)
    body = head + struct.pack(">HHI", t.o("qt_version", 0), 0, 0)
    body += struct.pack(">HHHHI", t.o("channels", 1), 16, 0, 0, (t.o("rate", 48000) & 0xFFFF) << 16)
    body += esds(t.o("asc", b"\x11\x88"), t.o("oti", 0x40), t.o("es_flags", 0), t.o("long_form", True))
    return box(t.o("format", "mp4a"), body)


def stbl(t, offsets):
    """The sample table. `offsets` is each chunk's file offset."""
    n = len(t.samples)
    out = full("stsd", 0, 0, struct.pack(">I", t.o("stsd_count", 1)) + sample_entry(t))

    stts = runs([s[1] for s in t.samples])
    if t.o("stts_short"):
        stts[-1][0] -= 1
    out += full("stts", 0, 0, struct.pack(">I", len(stts)) + b"".join(struct.pack(">II", *r) for r in stts))

    if any(s[2] for s in t.samples) or t.o("ctts"):
        ctts = runs([s[2] for s in t.samples])
        version = t.o("ctts_version", 0)
        fmt = ">Ii" if version else ">II"
        out += full("ctts", version, 0, struct.pack(">I", len(ctts)) + b"".join(struct.pack(fmt, *r) for r in ctts))

    if not all(s[3] for s in t.samples) or t.o("stss"):
        sync = [i + 1 for i, s in enumerate(t.samples) if s[3]]
        out += full("stss", 0, 0, struct.pack(">I", len(sync)) + b"".join(struct.pack(">I", i) for i in sync))

    stsc = []
    for i, c in enumerate(t.chunks):
        if not stsc or stsc[-1][1] != c:
            stsc.append((i + 1, c, 1))
    if t.o("stsc_first") is not None:
        stsc[0] = (t.o("stsc_first"),) + stsc[0][1:]
    out += full("stsc", 0, 0, struct.pack(">I", len(stsc)) + b"".join(struct.pack(">III", *e) for e in stsc))

    sizes = [len(s[0]) for s in t.samples]
    if t.o("stz2"):
        out += full("stz2", 0, 0, struct.pack(">II", 16, n) + b"".join(struct.pack(">H", s) for s in sizes))
    elif t.o("uniform") and len(set(sizes)) == 1:
        out += full("stsz", 0, 0, struct.pack(">II", sizes[0], n))
    else:
        if t.o("size_patch"):
            i, v = t.o("size_patch")
            sizes[i] = v
        out += full("stsz", 0, 0, struct.pack(">II", 0, n) + b"".join(struct.pack(">I", s) for s in sizes))

    offsets = [o + t.o("offset_bias", 0) for o in offsets[: len(offsets) - t.o("stco_short", 0)]]
    if t.o("co64"):
        hi = t.o("co64_high", 0)
        out += full("co64", 0, 0, struct.pack(">I", len(offsets)) + b"".join(struct.pack(">II", hi, o) for o in offsets))
    else:
        out += full("stco", 0, 0, struct.pack(">I", len(offsets)) + b"".join(struct.pack(">I", o) for o in offsets))
    for name in t.o("drop", []):
        out = drop_box(out, name)
    return box("stbl", out + t.o("stbl_extra", b""))


def drop_box(data, name):
    pos, out = 0, b""
    while pos < len(data):
        size, kind = struct.unpack(">I4s", data[pos:pos + 8])
        if kind != name.encode():
            out += data[pos:pos + size]
        pos += size
    return out


def trak(t, number, offsets, movie_timescale):
    duration = sum(s[1] for s in t.samples)
    tkhd = full("tkhd", 0, 3, struct.pack(">IIIII", 0, 0, number, 0,
                                           duration * movie_timescale // t.timescale)
                + b"\0" * 8 + struct.pack(">hhhh", 0, 0, 0x100 if t.kind == "audio" else 0, 0)
                + struct.pack(">9I", 0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000)
                + struct.pack(">II", t.o("width", 64) << 16, t.o("height", 48) << 16))
    out = tkhd
    if t.o("elst") is not None:
        out += box("edts", t.o("elst"))
    if t.o("mdhd_version", 0) == 1:
        mdhd = full("mdhd", 1, 0, struct.pack(">QQIQ", 0, 0, t.timescale, duration) + struct.pack(">HH", 0x55C4, 0))
    else:
        mdhd = full("mdhd", t.o("mdhd_version", 0), 0,
                    struct.pack(">IIII", 0, 0, t.timescale, duration) + struct.pack(">HH", 0x55C4, 0))
    handler = t.o("handler", "vide" if t.kind == "video" else "soun")
    hdlr = full("hdlr", 0, 0, b"\0" * 4 + handler.encode() + b"\0" * 12 + b"reticle\0")
    media_header = (full("vmhd", 0, 1, b"\0" * 8) if t.kind == "video" else full("smhd", 0, 0, b"\0" * 4))
    dinf = box("dinf", full("dref", 0, 0, struct.pack(">I", 1) + full("url ", 0, 1)))
    minf = box("minf", media_header + dinf + stbl(t, offsets))
    mdia = [mdhd, hdlr, minf]
    if t.o("hdlr_last"):
        mdia = [mdhd, minf, hdlr]
    out += box("mdia", b"".join(mdia))
    return box("trak", out)


def elst(entries, version=0):
    """An `elst`: entries of (segment duration, media time, rate 16.16)."""
    fmt = ">QqI" if version else ">IiI"
    return full("elst", version, 0, struct.pack(">I", len(entries))
                + b"".join(struct.pack(fmt, *e) for e in entries))


def mux(tracks, moov_first=False, large_mdat=False, moov_extra=b"", top_extra=b"",
        tail=b"", order="time", mdat_to_end=False, movie_timescale=1000, free=b""):
    """Writes a file. Chunks are laid in `mdat` in order of their first
    sample's decode time (`order` "time") or track by track ("track")."""
    chunk_list = []
    for ti, t in enumerate(tracks):
        first, time = 0, 0
        for ci, count in enumerate(t.chunks):
            data = b"".join(s[0] for s in t.samples[first:first + count])
            chunk_list.append((time / t.timescale if order == "time" else ti, ti, ci, data))
            time += sum(s[1] for s in t.samples[first:first + count])
            first += count
    chunk_list.sort(key=lambda c: (c[0], c[1], c[2]))

    ftyp = box("ftyp", b"isom" + struct.pack(">I", 512) + b"isomiso2avc1mp41")
    mdat_header = 16 if large_mdat else 8

    def build(base):
        offsets = [[0] * len(t.chunks) for t in tracks]
        pos = base
        for _, ti, ci, data in chunk_list:
            offsets[ti][ci] = pos
            pos += len(data)
        duration = max([sum(s[1] for s in t.samples) * movie_timescale // t.timescale for t in tracks] + [0])
        mvhd = full("mvhd", 0, 0, struct.pack(">IIII", 0, 0, movie_timescale, duration)
                    + struct.pack(">IH", 0x10000, 0x100) + b"\0" * 10
                    + struct.pack(">9I", 0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000)
                    + b"\0" * 24 + struct.pack(">I", len(tracks) + 1))
        body = mvhd + b"".join(trak(t, i + 1, offsets[i], movie_timescale) for i, t in enumerate(tracks))
        return box("moov", body + moov_extra)

    payload = b"".join(c[3] for c in chunk_list)
    if mdat_to_end:
        mdat = struct.pack(">I4s", 0, b"mdat") + payload
    else:
        mdat = box("mdat", payload, large=large_mdat)
    if moov_first:
        moov = build(0)
        moov = build(len(ftyp) + len(free) + len(top_extra) + len(moov) + mdat_header)
        return ftyp + free + top_extra + moov + mdat + tail
    moov = build(len(ftyp) + len(free) + len(top_extra) + mdat_header)
    return ftyp + free + top_extra + mdat + moov + tail


# ---------------------------------------------------------------------------
# ffmpeg, as a black box
# ---------------------------------------------------------------------------

def run(args, **kw):
    return subprocess.run(args, check=True, capture_output=True, **kw)


def ffmpeg(*args):
    run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", *args])


def ffmpeg_version():
    return run(["ffmpeg", "-version"]).stdout.decode().split()[2]


def extract(path, has_video=True, has_audio=True):
    """What ffmpeg makes of a file: the Annex B video stream, the audio
    packets, and each packet's timing. Returns a dict, or raises if
    ffmpeg refuses the file."""
    out = {}
    if has_video:
        ffmpeg("-i", path, "-map", "0:v:0", "-c", "copy", "-bsf:v", "h264_mp4toannexb", "-f", "h264", path + ".264")
        out["annexb"] = open(path + ".264", "rb").read()
        out["vpkt"] = packets(path, "v:0")
    if has_audio:
        ffmpeg("-i", path, "-map", "0:a:0", "-c", "copy", "-f", "data", path + ".aac")
        out["aac"] = open(path + ".aac", "rb").read()
        out["apkt"] = packets(path, "a:0")
    return out


def packets(path, stream):
    text = run(["ffprobe", "-v", "error", "-select_streams", stream, "-show_entries",
                "packet=pts,dts,size,flags", "-of", "json", path]).stdout
    return [(int(p["size"]), int(p["dts"]), int(p["pts"]), "K" in p["flags"])
            for p in json.loads(text)["packets"]]


# ---------------------------------------------------------------------------
# The files
# ---------------------------------------------------------------------------

def tracks_of(data):
    """A file's tracks as the writer wants them, read with the model: the
    samples of an ffmpeg file, to be written again another way."""
    r = model.demux(data)
    assert r.error == 0, r.error
    out = {}
    for t in r.tracks:
        samples = []
        for i, s in enumerate(t.samples):
            dur = (t.samples[i + 1].dts - s.dts) if i + 1 < len(t.samples) else t.last_duration
            samples.append((s.raw, dur, s.cto, s.sync))
        # An edit as long as the track: ffmpeg drops what lies past an
        # edit's end, and this demultiplexer does not look at the length.
        whole = sum(x[1] for x in samples) * 1000 // t.timescale + 1
        opt = {"elst": elst([(whole, t.edit, 0x10000)])}
        if t.kind == "video":
            opt.update(sps=t.sps, pps=t.pps, lsz=t.lsz)
        else:
            opt.update(asc=t.asc)
        out[t.kind] = Track(t.kind, t.timescale, samples, **opt)
    return out


def relength(samples, old, new):
    """Video samples with their NAL length fields rewritten `new` bytes wide."""
    out = []
    for raw, dur, cto, sync in samples:
        pos, data = 0, b""
        while pos < len(raw):
            n = int.from_bytes(raw[pos:pos + old], "big")
            data += n.to_bytes(new, "big") + raw[pos + old:pos + old + n]
            pos += old + n
        out.append((data, dur, cto, sync))
    return out


def nal(kind, n, seed, first=True):
    """A made-up NAL unit: the header byte and `n - 1` bytes that are not
    video but are not all the same either. A slice's first payload bit is
    the start of first_mb_in_slice, which is a one for the first slice of
    a picture (ue(v) of 0) and a zero for any other; ffmpeg looks at it."""
    body = bytearray((seed * 37 + i * 11 + 1) & 0xFF for i in range(n - 1))
    if kind in (1, 5) and body:
        body[0] = (body[0] | 0x80) if first else (body[0] & 0x7F)
    return bytes([0x60 | kind if kind in (5, 7, 8) else kind]) + bytes(body)


def nals(units, lsz=4):
    return b"".join(len(u).to_bytes(lsz, "big") + u for u in units)


def toy_video(n=5, lsz=4, samples=None, chunks=None, **opt):
    """A video track of made-up NAL units: enough for a demultiplexer,
    which never looks inside one, and nothing a decoder would take."""
    if samples is None:
        samples = []
        for i in range(n):
            key = i % 3 == 0
            units = [nal(5 if key else 1, 9 + 3 * i, i)]
            if i == 1:
                units.insert(0, nal(6, 5, 99))
            samples.append((nals(units, lsz), 512, 0, key))
    base = dict(sps=[nal(7, 12, 1)], pps=[nal(8, 5, 2)], lsz=lsz)
    base.update(opt)
    return Track("video", 12800, samples, chunks, **base)


def toy_audio(n=6, chunks=None, **opt):
    samples = [(bytes((i * 29 + j * 7 + 3) & 0xFF for j in range(6 + i % 3)), 1024, 0, True) for i in range(n)]
    return Track("audio", 48000, samples, chunks, **opt)


def make_files(out_dir):
    os.makedirs(out_dir, exist_ok=True)
    files = {}

    def ff(name, *args):
        path = os.path.join(out_dir, name + ".mp4")
        ffmpeg("-f", "lavfi", "-i", "testsrc=size=64x48:rate=10",
               "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000", *args, "-bitexact", path)
        files[name] = open(path, "rb").read()
        return files[name]

    x264 = ["-c:v", "libx264", "-pix_fmt", "yuv420p"]
    aac = ["-c:a", "aac", "-b:a", "48k", "-ac", "1"]
    # moov after mdat, ffmpeg's default; Baseline, an IDR every four pictures.
    base = ff("ff_tail", "-t", "0.6", *x264, "-profile:v", "baseline", "-g", "4", *aac)
    # moov before mdat; B pictures, so a ctts and a video edit that is not
    # zero; two slices a picture, so NAL units that are neither the first
    # of their sample nor behind the parameter sets, which is where a
    # three-byte start code comes from a rule and not from a constant.
    ff("ff_head", "-t", "0.6", *x264, "-profile:v", "main", "-bf", "2", "-g", "6",
       "-x264-params", "slices=2", *aac,
       "-movflags", "+faststart")
    # one track of each kind alone, and stereo at another rate.
    ff("ff_video", "-t", "0.5", *x264, "-profile:v", "baseline", "-an")
    # B pictures again, with ffmpeg's version 1 ctts and its negative offsets.
    ff("ff_negcts", "-t", "0.6", *x264, "-profile:v", "main", "-bf", "2", "-g", "6", "-an",
       "-movflags", "+negative_cts_offsets")
    ff("ff_audio", "-t", "0.3", "-vn", "-c:a", "aac", "-b:a", "64k", "-ac", "2", "-ar", "44100")

    tr = tracks_of(base)
    v, a = tr["video"], tr["audio"]

    def remux(name, tracks, **kw):
        files[name] = mux(tracks, **kw)

    def vid(**opt):
        o = dict(v.opt)
        chunks = opt.pop("chunks", None)
        samples = opt.pop("samples", v.samples)
        o.update(opt)
        return Track("video", v.timescale, samples, chunks, **o)

    def aud(**opt):
        o = dict(a.opt)
        chunks = opt.pop("chunks", None)
        samples = opt.pop("samples", a.samples)
        o.update(opt)
        return Track("audio", a.timescale, samples, chunks, **o)

    # The re-muxed files carry the first of ff_tail's samples: six
    # pictures, two of them IDR, and sixteen audio frames.
    v.samples, a.samples = v.samples[:6], a.samples[:16]
    v.chunks, a.chunks = [1] * 6, [1] * 16
    nv, na = len(v.samples), len(a.samples)
    # 64-bit chunk offsets and a 64-bit mdat size, each with a zero high word.
    remux("mux_co64", [vid(co64=True), aud(co64=True)], large_mdat=True)
    # NAL lengths of one, two and three bytes.
    for n in (1, 2, 3):
        if n == 1 and any(len(s[0]) > 250 for s in v.samples):
            # a one-byte length cannot hold these pictures: made-up units instead
            remux("mux_len1", [toy_video(lsz=1), aud(samples=a.samples[:4])], moov_first=True)
            continue
        remux("mux_len%d" % n, [vid(samples=relength(v.samples, 4, n), lsz=n), aud()], moov_first=n == 2)
    # every picture and four audio frames: short enough to put the two
    # decoders behind the demultiplexer in simulation.
    remux("mux_short", [vid(), aud(samples=a.samples[:4])])
    # several samples a chunk, in runs the stsc has to describe entry by entry.
    vc = [3, 1, 2]
    assert sum(vc) == nv, nv
    ac = [5] * (na // 5) + ([na % 5] if na % 5 else [])
    remux("mux_chunks", [vid(chunks=vc), aud(chunks=ac)])
    # audio first in the moov, track by track in the mdat (not interleaved),
    # a version 1 mdhd, an mdat that runs to the end of the file.
    remux("mux_tracks", [aud(mdhd_version=1, chunks=[na]), vid(mdhd_version=1, chunks=[nv])],
          order="track", moov_first=True, mdat_to_end=True)
    # a version 1 elst, and no stss: every sample a sync sample.
    every = [(x[0], x[1], x[2], True) for x in v.samples]
    remux("mux_elst1", [vid(samples=every, elst=elst([(2000, 0, 0x10000)], 1)), aud()])
    # every audio sample the same size: stsz with no table. Made-up audio.
    same = [(bytes((i * 31 + j) & 0xFF for j in range(16)), 1024, 0, True) for i in range(7)]
    remux("mux_uniform", [toy_video(), aud(samples=same, uniform=True, chunks=[3, 3, 1])], moov_first=True)
    # boxes to step over: free, a uuid, a text track, udta with a nested
    # box named like one of ours, hdlr after minf, short descriptor lengths.
    text = Track("audio", 1000, [(b"\0\x05hello", 1000, 0, True)], handler="text",
                 entry=box("tx3g", b"\0" * 38))
    remux("mux_extras", [text, toy_video(hdlr_last=True, stbl_extra=box("sdtp", b"\0" * 9)),
                         toy_audio(long_form=False, stbl_extra=box("sbgp", b"\0" * 20))],
          moov_extra=box("udta", box("trak", b"\0" * 12) + box("meta", b"\0" * 4)),
          top_extra=box("free", b"\0" * 5) + box("uuid", b"\x11" * 20), free=box("free"),
          tail=box("free", b"\0" * 3))
    # parameter sets: two SPS and two PPS, and bytes after them in the avcC.
    remux("mux_sets", [toy_video(sps=[nal(7, 12, 1), nal(7, 9, 3)], pps=[nal(8, 5, 2), nal(8, 4, 4)],
                                 avcc_tail=b"\xfc\xf8\xf8\x00")])
    # samples that carry their own parameter sets, two slices a picture,
    # an access unit delimiter: what goes in front of what, and how long
    # each start code is.
    special = [
        (nals([nal(7, 12, 1), nal(8, 5, 2), nal(5, 20, 1)]), 512, 0, True),
        (nals([nal(9, 2, 1), nal(6, 7, 2), nal(1, 15, 3), nal(1, 11, 4, False)]), 512, 0, False),
        (nals([nal(5, 14, 5), nal(5, 13, 6, False)]), 512, 0, True),
        (nals([nal(9, 2, 1), nal(6, 4, 8), nal(5, 10, 9), nal(5, 8, 10, False)]), 512, 0, True),
        (nals([nal(7, 12, 1), nal(8, 5, 2), nal(1, 10, 10)]), 512, 0, False),
        (nals([nal(5, 10, 11) + b"\0\0"]), 512, 0, True),
    ]
    remux("mux_inband", [toy_video(samples=special, chunks=[1] * len(special), n=0)])

    # --- one fault each -----------------------------------------------------
    def bad(name, code, data):
        files["bad_" + name] = data
        expected["bad_" + name] = code

    expected = {}
    tv, ta = toy_video, toy_audio
    E = model
    bad("no_moov", E.ERR_NOMOOV, box("ftyp", b"isom\0\0\0\0") + box("mdat", b"\0" * 40))
    bad("empty", E.ERR_NOMOOV, b"")
    bad("moof", E.ERR_FRAG, mux([tv(), ta()], top_extra=box("moof", box("mfhd", b"\0" * 8))))
    bad("mvex", E.ERR_FRAG, mux([tv(), ta()], moov_extra=box("mvex", full("trex", 0, 0, b"\0" * 20)),
                                moov_first=True))
    bad("mdat_4g", E.ERR_BIG, box("ftyp", b"isom\0\0\0\0") + struct.pack(">I4sQ", 1, b"mdat", 1 << 32) + b"\0" * 64)
    bad("co64_high", E.ERR_BIG, mux([tv(co64=True, co64_high=1), ta()]))
    bad("box_small", E.ERR_BOX, mux([tv(), ta()], moov_extra=struct.pack(">I4s", 4, b"free") + b"\0" * 8))
    whole = mux([tv(), ta()])
    bad("cut_moov", E.ERR_TRUNC, whole[: len(whole) - 40])
    moov_first = mux([tv(), ta()], moov_first=True)
    bad("cut_mdat", E.ERR_TRUNC, moov_first[: len(moov_first) - 5])
    bad("encrypted", E.ERR_ENCRYPTED, mux([tv(format="encv"), ta()]))
    bad("two_video", E.ERR_MULTI, mux([tv(), ta(), tv()]))
    bad("two_audio", E.ERR_MULTI, mux([ta(), ta()]))
    bad("no_track", E.ERR_NOTRACK, mux([text]))
    bad("stsd_two", E.ERR_STSD, mux([tv(stsd_count=2), ta()]))
    bad("hevc", E.ERR_VCODEC, mux([tv(format="hvc1"), ta()]))
    bad("mp3", E.ERR_ACODEC, mux([tv(), ta(format=".mp3")]))
    bad("qt_sound", E.ERR_ACODEC, mux([tv(), ta(qt_version=1)]))
    bad("avcc_version", E.ERR_AVCC, mux([tv(pre_config=b""), ta()]).replace(
        b"avcC\x01", b"avcC\x02"))
    bad("avcc_short", E.ERR_AVCC, mux([tv(sps=[nal(7, 12, 1)], pps=[]), ta()]).replace(
        b"\xe1\x00\x0c", b"\xe1\x00\x40"))
    bad("sets_large", E.ERR_AVCC, mux([tv(sps=[nal(7, 1500, 1)], pps=[nal(8, 600, 2)]), ta()]))
    bad("esds_url", E.ERR_ESDS, mux([tv(), ta(es_flags=0x40)]))
    bad("esds_oti", E.ERR_ESDS, mux([tv(), ta(oti=0x6B)]))
    bad("asc_he", E.ERR_ASC, mux([tv(), ta(asc=b"\x29\x88")]))            # object type 5
    bad("asc_rate", E.ERR_ASC, mux([tv(), ta(asc=b"\x17\x80\x5d\xc0\x08")]))  # explicit frequency
    bad("asc_six", E.ERR_ASC, mux([tv(), ta(asc=b"\x11\xb0")]))           # six channels
    bad("asc_960", E.ERR_ASC, mux([tv(), ta(asc=b"\x11\x8c")]))           # frameLengthFlag
    bad("edit_two", E.ERR_EDIT, mux([tv(elst=elst([(100, 0, 0x10000), (100, 512, 0x10000)])), ta()]))
    bad("edit_empty", E.ERR_EDIT, mux([tv(elst=elst([(100, -1, 0x10000)])), ta()]))
    bad("edit_rate", E.ERR_EDIT, mux([tv(elst=elst([(100, 0, 0x20000)])), ta()]))
    bad("no_stts", E.ERR_TABLE, mux([tv(drop=["stts"]), ta()]))
    bad("no_stco", E.ERR_TABLE, mux([tv(), ta(drop=["stco"])]))
    bad("stts_short", E.ERR_TABLE, mux([tv(), ta(stts_short=True)]))
    bad("stco_short", E.ERR_TABLE, mux([tv(stco_short=1), ta()]))
    bad("stsc_first", E.ERR_TABLE, mux([tv(stsc_first=2), ta()]))
    bad("stz2", E.ERR_STZ2, mux([tv(), ta(stz2=True)]))
    bad("empty_sample", E.ERR_SAMPLE, mux([tv(), ta(size_patch=(2, 0))]))
    over = [(nals([nal(5, 9, 1)]), 512, 0, True), (nals([nal(1, 9, 2)])[:-2], 512, 0, False)]
    bad("nal_past", E.ERR_NAL, mux([tv(samples=over, chunks=[1, 1], n=0), ta()]))
    zero = [(nals([nal(5, 9, 1)]) + b"\0\0\0\0", 512, 0, True)]
    bad("nal_zero", E.ERR_NAL, mux([tv(samples=zero, chunks=[1], n=0), ta()]))

    for name, data in files.items():
        with open(os.path.join(out_dir, name + ".mp4"), "wb") as f:
            f.write(data)
    with open(os.path.join(out_dir, "expected.json"), "w") as f:
        json.dump(expected, f, indent=1, sort_keys=True)
    return files, expected


def load(out_dir):
    expected = json.load(open(os.path.join(out_dir, "expected.json")))
    files = {}
    for name in sorted(os.listdir(out_dir)):
        if name.endswith(".mp4"):
            files[name[:-4]] = open(os.path.join(out_dir, name), "rb").read()
    return files, expected


# ---------------------------------------------------------------------------
# The model against ffmpeg
# ---------------------------------------------------------------------------

def compare(name, data, path):
    """Holds the model's demultiplexing of one file to ffmpeg's. Returns
    ffmpeg's extraction and a line saying what was compared."""
    r = model.demux(data)
    assert r.error == 0, (name, r.error)
    kinds = {t.kind: t for t in r.tracks}
    ref = extract(path, "video" in kinds, "audio" in kinds)
    said = []
    if "video" in kinds:
        t = kinds["video"]
        ours = b"".join(s.out for s in t.samples)
        assert ours == ref["annexb"], "%s: Annex B differs from ffmpeg's (%d bytes against %d)" % (
            name, len(ours), len(ref["annexb"]))
        check_packets(name, t, ref["vpkt"])
        said.append("video %d bytes" % len(ours))
    if "audio" in kinds:
        t = kinds["audio"]
        ours = b"".join(s.out for s in t.samples)
        assert ours == ref["aac"], "%s: audio differs from ffmpeg's" % name
        check_packets(name, t, ref["apkt"])
        said.append("audio %d bytes" % len(ours))
    return ref, ", ".join(said)


def check_packets(name, t, pkts):
    """ffprobe's packets against the model's samples: sizes, decode times,
    presentation times and key flags. ffprobe reports times with the edit
    applied, so its pts is ours plus the composition offset less the
    edit's media time. Its dts is ours less the same -- and, measured,
    less the most negative composition offset of the track as well, where
    a version 1 ctts has one: ffmpeg moves the decode times back so that
    none comes after its presentation time. The file does not say that;
    the demultiplexer gives the file's decode times."""
    assert len(pkts) == len(t.samples), (name, len(pkts), len(t.samples))
    shift = max(0, -min(s.cto for s in t.samples))
    for i, (p, s) in enumerate(zip(pkts, t.samples)):
        size, dts, pts, key = p
        assert size == len(s.raw), (name, i, size, len(s.raw))
        assert dts == s.dts - t.edit - shift, (name, i, "dts", dts, s.dts, t.edit, shift)
        assert pts == s.dts + s.cto - t.edit, (name, i, "pts", pts, s.dts, s.cto, t.edit)
        # A track with no stss is all sync samples (14496-12 8.6.2); ffmpeg,
        # measured, marks the packets of such an H.264 track by what its
        # own parser finds in them instead. Compared only where the file
        # says which samples are sync samples.
        if "stss" in t.tables or t.kind == "audio":
            assert key == s.sync, (name, i, "sync", key, s.sync)


def check(out_dir):
    files, expected = load(out_dir)
    for name, data in files.items():
        path = os.path.join(out_dir, name + ".mp4")
        r = model.demux(data)
        m = model.Machine(data).run()
        assert m.error == r.error, (name, "microcode", m.error, "model", r.error)
        if name.startswith("bad_"):
            assert r.error == expected[name], (name, r.error, expected[name])
            print("%-18s refused, code %d (%s)" % (name, r.error, model.ERROR_NAMES[r.error]))
            continue
        assert m.events == r.events(), (name, "the microcode's output differs from the model's")
        try:
            _, said = compare(name, data, path)
        except subprocess.CalledProcessError as e:
            print("%-18s ffmpeg refuses it: %s" % (name, e.stderr.decode().strip().splitlines()[-1:]))
            continue
        print("%-18s equal to ffmpeg's extraction: %s; %d reads" % (name, said, len(m.reads)))


# ---------------------------------------------------------------------------
# The corpus
# ---------------------------------------------------------------------------

HEADER = """\
# mp4_demux corpus: MP4 files, what the model in tools/mp4_demux_model.py
# makes of each, and what ffmpeg's own extraction of the same file was.
#
# Written by `tools/mp4_demux_files.py corpus`; the files by its `files`
# command: ffmpeg's muxer run as a black box (`ff_`), the same samples
# written again by that script's own writer (`mux_`), and files with one
# fault each (`bad_`). ffmpeg %s made and read these.
#
#   file <name>
#   data <hex>            the file, every byte (several lines)
#   error <code>          the code the demultiplexer must report; 0 for none
#   track <video|audio> timescale <n> edit <media time> sfi <i> chan <n> samples <n>
#   sample <v|a> <dts> <cto> <sync> <bytes> <hash>
#                         in the order the model gives them out with
#                         nothing held: decode time, composition offset
#                         (signed), sync flag, the bytes that leave the
#                         demultiplexer for it and their FNV-1a 64
#   reads <n> <hash>      the read requests the microcode makes with
#                         nothing held, FNV-1a 64 over (address, length)
#                         as two big-endian 32-bit words each
#   ffmpeg <v|a> <hex>    ffmpeg's extraction: `-c copy -bsf:v
#                         h264_mp4toannexb -f h264`, and `-c copy -f data`
#   ffhash <v|a> <bytes> <hash>
#                         the same for the other files, as a length
#                         and an FNV-1a 64
#   packet <v|a> <size> <dts> <pts> <key>
#                         ffprobe's packets, times with the edit applied;
#                         key 2 where the track has no stss and ffprobe's
#                         flag is its own parser's, not the file's
#   end
"""


def fnv64(data):
    h = 0xCBF29CE484222325
    for b in data:
        h ^= b
        h = (h * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def hex_lines(key, data, width=64):
    return ["%s %s" % (key, data[i:i + width].hex()) for i in range(0, len(data), width)]


def corpus(out_dir, out_path):
    files, expected = load(out_dir)
    lines = [HEADER % ffmpeg_version()]
    for name, data in files.items():
        r = model.demux(data)
        m = model.Machine(data).run()
        assert m.error == r.error, name
        lines.append("file %s" % name)
        lines += hex_lines("data", data) or ["data"]
        lines.append("error %d" % r.error)
        if r.error == 0:
            assert m.events == r.events(), name
            for t in r.tracks:
                lines.append("track %s timescale %d edit %d sfi %d chan %d samples %d" % (
                    t.kind, t.timescale, t.edit, t.sfi, t.chan, len(t.samples)))
            for kind, s in r.order():
                lines.append("sample %s %d %d %d %d %016x" % (
                    kind[0], s.dts, s.cto, int(s.sync), len(s.out), fnv64(s.out)))
            trace = b"".join(struct.pack(">II", a, n) for a, n in m.reads)
            lines.append("reads %d %016x" % (len(m.reads), fnv64(trace)))
            try:
                ref, _ = compare(name, data, os.path.join(out_dir, name + ".mp4"))
            except subprocess.CalledProcessError:
                ref = {}
            for key, short in (("annexb", "v"), ("aac", "a")):
                if key in ref and name in ("ff_tail", "ff_head"):
                    lines += hex_lines("ffmpeg " + short, ref[key])
                elif key in ref:
                    lines.append("ffhash %s %d %016x" % (short, len(ref[key]), fnv64(ref[key])))
            for key, short in (("vpkt", "v"), ("apkt", "a")):
                t = [t for t in r.tracks if t.kind[0] == short]
                # 2: ffprobe's key flag is not the file's (check_packets)
                told = t and (short == "a" or "stss" in t[0].tables)
                for size, dts, pts, k in ref.get(key, []):
                    lines.append("packet %s %d %d %d %d" % (short, size, dts, pts, int(k) if told else 2))
        else:
            assert r.error == expected[name], name
        lines.append("end")
        lines.append("")
    with open(out_path, "w", newline="\n") as f:
        f.write("\n".join(lines))


def main(argv):
    if len(argv) >= 3 and argv[1] == "files":
        files, _ = make_files(argv[2])
        print("%d files, %d bytes" % (len(files), sum(len(d) for d in files.values())))
    elif len(argv) >= 3 and argv[1] == "check":
        check(argv[2])
    elif len(argv) >= 4 and argv[1] == "corpus":
        corpus(argv[2], argv[3])
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv)
