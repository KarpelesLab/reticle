#!/usr/bin/env python3
"""Writes ip/video/h264_recon/rtl/h264_intra_sel_rom.v.

Usage: tools/h264_recon_tables.py [--check]

The table says, for every sample of an Intra_4x4 or Intra_8x8 block and
every prediction mode, which of the block's neighbours the sample is made
of. It is worked out here from the equations of Rec. ITU-T H.264 (V16,
06/2026), clauses 8.3.1.2.1 to 8.3.1.2.9 (4x4) and 8.3.2.2.2 to 8.3.2.2.10
(8x8), and from nothing else.

The neighbours of a block lie along one line, bottom-left to top-right:

    lane 7 - y   p[-1, y]     the column to the left, lane 7 next to the corner
    lane 8       p[-1, -1]    the corner
    lane 9 + x   p[x, -1]     the row above and above-right

so an NxN block uses lanes 8 - N .. 8 + 2N. Every prediction equation of
both clauses is

    (E[lo] + 2 * E[mid] + E[hi] + 2) >> 2

for three lanes that depend on the mode and (x, y) only, or it is the DC:

    a neighbour itself           p               lo = mid = hi
    a two-tap average            (a + b + 1) >> 1          lo = hi = b, mid = a = b - 1
    a three-tap average          (a + 2b + c + 2) >> 2     lo = a, mid = b, hi = c
    an end weighted by three     (a + 3b + 2) >> 2         lo = a, mid = hi = b

since (2a + 2b + 2) >> 2 is (a + b + 1) >> 1 and (4p + 2) >> 2 is p. lo
and hi are never more than a lane from mid, so the table holds mid and
which of those shapes (KINDS below), and h264_intra has one adder a
sample.

--check compares the file with what this would write and fails if they
differ, so the committed table cannot drift from its derivation.
"""

import os
import sys

DC = None


def top(x):
    return 9 + x


def left(y):
    return 7 - y


CORNER = 8


def E(lane):
    """A neighbour as it stands."""
    return (lane, lane, lane)


def f3(*lanes):
    """The three-tap average over three consecutive lanes, any order."""
    lo = min(lanes)
    assert sorted(lanes) == [lo, lo + 1, lo + 2], lanes
    return (lo, lo + 1, lo + 2)


def f3_end(inner, end):
    """(inner + 3 * end + 2) >> 2."""
    assert abs(inner - end) == 1
    return (inner, end, end)


def f2(a, b):
    """(a + b + 1) >> 1, the lower lane in the middle."""
    assert abs(a - b) == 1
    return (max(a, b), min(a, b), max(a, b))


def ref(x, y):
    """The lane of p[x, y], one of the neighbours."""
    if y == -1:
        return CORNER if x == -1 else top(x)
    assert x == -1
    return left(y)


def sample(n, mode, x, y):
    """(lo, mid, hi) of pred[x, y] for an NxN block, n = 4 or 8, or DC."""
    p = ref
    if mode == 0:                       # Vertical
        return E(p(x, -1))
    if mode == 1:                       # Horizontal
        return E(p(-1, y))
    if mode == 2:                       # DC
        return DC
    if mode == 3:                       # Diagonal_Down_Left
        if x == n - 1 and y == n - 1:
            return f3_end(p(2 * n - 2, -1), p(2 * n - 1, -1))
        return f3(p(x + y, -1), p(x + y + 1, -1), p(x + y + 2, -1))
    if mode == 4:                       # Diagonal_Down_Right
        if x > y:
            return f3(p(x - y - 2, -1), p(x - y - 1, -1), p(x - y, -1))
        if x < y:
            return f3(p(-1, y - x - 2), p(-1, y - x - 1), p(-1, y - x))
        return f3(p(0, -1), p(-1, -1), p(-1, 0))
    if mode == 5:                       # Vertical_Right
        z = 2 * x - y
        if z >= 0 and z % 2 == 0:
            return f2(p(x - (y >> 1) - 1, -1), p(x - (y >> 1), -1))
        if z >= 0:
            return f3(p(x - (y >> 1) - 2, -1), p(x - (y >> 1) - 1, -1), p(x - (y >> 1), -1))
        if z == -1:
            return f3(p(-1, 0), p(-1, -1), p(0, -1))
        # 4x4 writes this p[-1, y - 1], p[-1, y - 2], p[-1, y - 3]: the
        # same thing, x being 0 wherever zVR < -1 in a 4x4 block.
        return f3(p(-1, y - 2 * x - 1), p(-1, y - 2 * x - 2), p(-1, y - 2 * x - 3))
    if mode == 6:                       # Horizontal_Down
        z = 2 * y - x
        if z >= 0 and z % 2 == 0:
            return f2(p(-1, y - (x >> 1) - 1), p(-1, y - (x >> 1)))
        if z >= 0:
            return f3(p(-1, y - (x >> 1) - 2), p(-1, y - (x >> 1) - 1), p(-1, y - (x >> 1)))
        if z == -1:
            return f3(p(-1, 0), p(-1, -1), p(0, -1))
        return f3(p(x - 2 * y - 1, -1), p(x - 2 * y - 2, -1), p(x - 2 * y - 3, -1))
    if mode == 7:                       # Vertical_Left
        if y % 2 == 0:
            return f2(p(x + (y >> 1), -1), p(x + (y >> 1) + 1, -1))
        return f3(p(x + (y >> 1), -1), p(x + (y >> 1) + 1, -1), p(x + (y >> 1) + 2, -1))
    if mode == 8:                       # Horizontal_Up
        z = x + 2 * y
        last = 2 * n - 3                # 5 for 4x4, 13 for 8x8
        if z > last:
            return E(p(-1, n - 1))
        if z == last:
            return f3_end(p(-1, n - 2), p(-1, n - 1))
        if z % 2 == 0:
            return f2(p(-1, y + (x >> 1)), p(-1, y + (x >> 1) + 1))
        return f3(p(-1, y + (x >> 1)), p(-1, y + (x >> 1) + 1), p(-1, y + (x >> 1) + 2))
    return DC                           # modes 9..15 do not exist


# kind -> (lo - mid, hi - mid). Kind 7 is the DC.
KINDS = {0: (0, 0), 1: (1, 1), 2: (-1, 1), 3: (-1, 0), 4: (1, 0)}
KIND_DC = 7


def rom():
    """512 words: address {is8, mode[3:0], y[2:0], word}; sample i of the
    word (x = 4 * word + i) at bits [8i +: 8] as {kind[2:0], mid[4:0]}."""
    words = []
    for is8 in (0, 1):
        n = 8 if is8 else 4
        for mode in range(16):
            for y in range(8):
                for w in range(2):
                    v = 0
                    for i in range(4):
                        x = 4 * w + i
                        t = sample(n, mode, x, y) if x < n and y < n else DC
                        if t is DC:
                            f = KIND_DC << 5
                        else:
                            assert all(8 - n <= k <= 8 + 2 * n for k in t), (n, mode, x, y)
                            kind = [k for k, d in KINDS.items()
                                    if d == (t[0] - t[1], t[2] - t[1])]
                            assert len(kind) == 1, (n, mode, x, y, t)
                            f = (kind[0] << 5) | t[1]
                        v |= f << (8 * i)
                    words.append(v)
    return words


HEADER = """\
// Generated by tools/h264_recon_tables.py: do not edit.
//
// Which of a block's neighbours a predicted sample of Intra_4x4 or
// Intra_8x8 is made of, for every mode: ITU-T H.264 8.3.1.2.1 to
// 8.3.1.2.9 and 8.3.2.2.2 to 8.3.2.2.10 with their index arithmetic
// worked out, as the generator's header derives it.
//
// Address {is8, mode[3:0], y[2:0], word}: the four samples x = 4 * word
// + i of row y, sample i at q[8i +: 8] as {kind[2:0], mid[4:0]}: the
// sample is (E[lo] + 2 E[mid] + E[hi] + 2) >> 2 over the line h264_intra
// lays the neighbours along — lanes 0..7 p[-1, 7..0], lane 8 p[-1, -1],
// lanes 9..24 p[0..15, -1] — with (lo, hi) by kind:
//   0  (mid, mid)          the neighbour itself
//   1  (mid + 1, mid + 1)  the two-tap average of mid and mid + 1
//   2  (mid - 1, mid + 1)  the three-tap average
//   3  (mid - 1, mid)      an end weighted by three, from below
//   4  (mid + 1, mid)      an end weighted by three, from above
//   7  the DC
// One block RAM, read a cycle ahead of the lanes.
module h264_intra_sel_rom (
    input  wire        clk,
    input  wire [8:0]  addr,
    output reg  [31:0] q
);
    reg [31:0] rom [0:511];
    initial begin
"""

FOOTER = """\
    end

    always @(posedge clk) begin
        q <= rom[addr];
    end
endmodule
"""


def text():
    lines = [HEADER]
    for a, v in enumerate(rom()):
        lines.append("        rom[%d] = 32'h%08x;\n" % (a, v))
    lines.append(FOOTER)
    return "".join(lines)


def main(argv):
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..",
                        "ip", "video", "h264_recon", "rtl", "h264_intra_sel_rom.v")
    want = text()
    if "--check" in argv:
        with open(path, encoding="utf-8") as f:
            if f.read() != want:
                print("h264_intra_sel_rom.v is not what tools/h264_recon_tables.py writes")
                return 1
        print("h264_intra_sel_rom.v ok")
        return 0
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(want)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
