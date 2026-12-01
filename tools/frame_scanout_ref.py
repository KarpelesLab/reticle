#!/usr/bin/env python3
"""ffmpeg's own conversion of two test pictures, for `ip/video/frame_scanout`.

    python3 tools/frame_scanout_ref.py testdata/ip/frame_scanout_ffmpeg.txt

ffmpeg is run as a black box: raw yuv420p in, `scale` told the matrix and
the ranges, `format=rgb24`, raw RGB out. Nothing of its source is read.
`tests/ip_frame_scanout.rs` holds the integer arithmetic of
`ip/video/frame_scanout/README.md` to what this writes, within one.

Two pictures:

  patches   1024 patches of 8 x 8 pixels, each one (Y, Cb, Cr) throughout:
            every combination of fourteen edge values first, then random
            ones. Only the centre pixel of each is recorded, so whatever a
            converter does between chroma samples cannot reach it.
  picture   32 x 16 with every sample random, recorded whole: a converter
            that interpolated chroma instead of repeating it would differ
            here by far more than one.
"""

import random
import subprocess
import sys
import tempfile
import os

P, N = 8, 32
EDGE = [0, 1, 15, 16, 17, 128, 234, 235, 236, 239, 240, 241, 254, 255]


def ffmpeg(yuv, w, h, matrix):
    with tempfile.TemporaryDirectory() as d:
        src, dst = os.path.join(d, "in.yuv"), os.path.join(d, "out.rgb")
        with open(src, "wb") as f:
            f.write(yuv)
        vf = f"scale=in_color_matrix={matrix}:in_range=limited:out_range=full,format=rgb24"
        subprocess.run(
            ["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "yuv420p",
             "-s", f"{w}x{h}", "-i", src, "-vf", vf, "-f", "rawvideo", dst],
            check=True)
        with open(dst, "rb") as f:
            return f.read()


def main(out_path):
    rng = random.Random(1)
    combos = []
    for i in range(N * N):
        if i < len(EDGE) ** 2:
            c = EDGE[i // len(EDGE)]
            combos.append((EDGE[i % len(EDGE)], c, 255 - c if i % 2 else c))
        else:
            combos.append((rng.randrange(256), rng.randrange(256), rng.randrange(256)))
    w = h = P * N
    luma, cb, cr = bytearray(w * h), bytearray(w * h // 4), bytearray(w * h // 4)
    for i, (y, u, v) in enumerate(combos):
        px, py = (i % N) * P, (i // N) * P
        for dy in range(P):
            for dx in range(P):
                luma[(py + dy) * w + px + dx] = y
        for dy in range(P // 2):
            for dx in range(P // 2):
                at = (py // 2 + dy) * (w // 2) + px // 2 + dx
                cb[at], cr[at] = u, v
    patches = {m: ffmpeg(bytes(luma + cb + cr), w, h, m) for m in ("bt709", "bt601")}

    rng = random.Random(7)
    rw, rh = 32, 16
    ry = bytes(rng.randrange(256) for _ in range(rw * rh))
    rcb = bytes(rng.randrange(256) for _ in range(rw * rh // 4))
    rcr = bytes(rng.randrange(256) for _ in range(rw * rh // 4))
    whole = {m: ffmpeg(ry + rcb + rcr, rw, rh, m) for m in ("bt709", "bt601")}

    version = subprocess.run(["ffmpeg", "-version"], capture_output=True, text=True).stdout.split("\n")[0]
    with open(out_path, "w") as f:
        f.write("# ffmpeg's conversion of two test pictures from limited-range yuv420p to\n")
        f.write("# full-range rgb24, with each matrix. Written by tools/frame_scanout_ref.py;\n")
        f.write("# that file says what the pictures are.\n")
        f.write(f"# {version}\n")
        f.write("#\n")
        f.write("#   patch <Y> <Cb> <Cr> <rgb, BT.709> <rgb, BT.601>   a patch's centre pixel\n")
        f.write("#   picture <w> <h>, then its planes and ffmpeg's rgb24 of it, in hex\n")
        for i, (y, u, v) in enumerate(combos):
            at = (((i // N) * P + P // 2) * w + (i % N) * P + P // 2) * 3
            f.write(f"patch {y} {u} {v} {patches['bt709'][at:at + 3].hex()} {patches['bt601'][at:at + 3].hex()}\n")
        f.write(f"picture {rw} {rh}\n")
        f.write(f"luma {ry.hex()}\n")
        f.write(f"cb {rcb.hex()}\n")
        f.write(f"cr {rcr.hex()}\n")
        f.write(f"bt709 {whole['bt709'].hex()}\n")
        f.write(f"bt601 {whole['bt601'].hex()}\n")


if __name__ == "__main__":
    main(sys.argv[1])
