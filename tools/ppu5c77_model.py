#!/usr/bin/env python3
"""A model of the Super Nintendo's picture unit, for `ip/video/ppu5c77`.

Written from the public documentation of the machine and from nothing
else -- no emulator and no other hardware description was read:

  [FS]   Martin Korth, "Fullsnes": SNES I/O Map, SNES Memory (OAM, VRAM,
         CGRAM access), SNES PPU (Control, BG Control, Video Memory,
         Colour Palette Memory, Timers and Status), SNES Timings
  [ANO]  anomie's `regs.txt` and `timing.txt`, and the pages of the Super
         Famicom Development Wiki that carry the same text ("Registers",
         "Backgrounds")

It is the *checker* for the RTL: it runs a script of register accesses and
dots and writes what a bench should then see -- every value read back,
every sample of the counters, and a hash of every line of pixels. The RTL
fetches eight words a dot through a pipeline; this file looks a pixel up
with plain arithmetic, one function call per layer. They share an author
and a reading of the documents, and nothing else.

    ppu5c77_model.py corpus DIR     write the committed scripts and traces
    ppu5c77_model.py run SCRIPT     print the trace of one script
    ppu5c77_model.py ppm SCRIPT OUT write the pixels of one script as a PPM

What is modelled so far (the RTL's header has the same list, and
`ip/video/ppu5c77/README.md` the reasons): the raster counters and
blanking flags; the register port with the VRAM, OAM and CGRAM access
rules; the multiplier; the counter latches; the two open-bus latches; the
backgrounds of modes 0 and 1; sprites with their two limits and flags;
the two windows; the main and sub screens and colour math. In every other
mode a frame is sprites over the backdrop colour.

A script is text, one operation a line:

    config pal          a 50 Hz machine: 312 lines (before anything else)
    w AA DD             write DD to register $21AA
    wb AA DD DD ...     write each byte to $21AA in turn
    wp AA DDDD DDDD ... write words, low byte to $21AA, high to $21AA+1
    ww AA DDDD DDDD ... write words, both bytes to $21AA, low first
    r AA                read $21AA; the trace gets `r AA DD` (or `r AA --`
                        when the unit does not drive the bus)
    io B                set the `wrio7` pin
    dots N              advance N dots
    to V H              advance to the next time the counters read V, H
    s                   sample; the trace gets `s H V flags`, flags being
                        hblank, vblank, field, dot_long as four bits

The trace also gets `l Y N HASH` for each line of pixels, when the line's
last pixel has come out or the script ends: Y is `pix_y`, N the number of
pixels and HASH the FNV-1a 64 of their colours, two bytes each, low first.
"""

import os
import random
import sys

# The raster [FS "SNES Timing H/V Events", ANO timing.txt].
H_DOTS = 340          # dots 0..339
H_FIRST_PIXEL = 22    # pixels at dots 22..277
H_BLANK_ON = 274
H_BLANK_OFF = 1
H_OAM_RELOAD = 10
H_OBJ_FETCH = 278     # the next line's sprite tiles are read from here
LONG_DOTS = (323, 327)

# Bits per pixel of BG1..BG4 by mode; 0 is "no such layer". Modes 2-7 are
# not modelled yet and have no layers here.
DEPTH = {
    0: (2, 2, 2, 2),
    1: (4, 4, 2, 0),
}

# Front to back [ANO "Backgrounds"]. `S3` is a sprite of priority 3 (none
# yet), `1H` a BG1 pixel whose tile has its priority bit set.
ORDER = {
    (0, 0): "S3 1H 2H S2 1L 2L S1 3H 4H S0 3L 4L",
    (0, 1): "S3 1H 2H S2 1L 2L S1 3H 4H S0 3L 4L",
    (1, 0): "S3 1H 2H S2 1L 2L S1 3H S0 3L",
    (1, 1): "3H S3 1H 2H S2 1L 2L S1 S0 3L",
}


# Sprite sizes by $2101 bits 7-5: (small, large), each (width, height)
# [FS "SNES PPU Sprites"]. The last two rows are the undocumented ones.
OBJ_SIZES = (
    ((8, 8), (16, 16)),
    ((8, 8), (32, 32)),
    ((8, 8), (64, 64)),
    ((16, 16), (32, 32)),
    ((16, 16), (64, 64)),
    ((32, 32), (64, 64)),
    ((16, 32), (32, 64)),
    ((16, 32), (32, 32)),
)

# Where no background mode is modelled, sprites are still drawn.
ORDER_OBJ_ONLY = "S3 S2 S1 S0"

BACKDROP = 5          # the "layer" of CGRAM entry 0, as $2131 numbers it
OBJ = 4


def s16(x):
    return x - 0x10000 if x & 0x8000 else x


def s8(x):
    return x - 0x100 if x & 0x80 else x


class Ppu:
    """The unit: memories, registers, the two counters."""

    def __init__(self, pal=False):
        self.pal = pal
        self.vram = [0] * 0x8000        # words
        self.oam = [0] * 544            # bytes
        self.cgram = [0] * 256          # 15-bit words
        self.h = 0
        self.v = 0
        self.field = 0
        self.hblank = 1                 # dot 0 is inside the blank
        self.vblank = 0
        # Reset values are [FS "SNES I/O Map"]'s where it gives one and
        # zero where it gives a question mark.
        self.fblank = 1
        self.bright = 0
        self.bgmode = 0x0F
        self.bgsc = [0] * 4
        self.nba = [0] * 4
        self.hofs = [0] * 4             # 11 bits: see `write`
        self.vofs = [0] * 4             # 10 bits
        self.bg_old = 0
        self.vmain = 0x0F
        self.vmadd = 0                  # 15 bits: bit 15 goes nowhere
        self.prefetch = 0
        self.m7a = 0xFFFF
        self.m7b_hi = 0xFF
        self.m7_old = 0
        self.oam_reload = 0             # 9 bits
        self.oam_addr = 0               # 10 bits
        self.oam_lsb = 0
        self.cg_addr = 0                # 9 bits: colour and byte
        self.cg_lsb = 0
        self.obsel = 0
        self.oam_rot = 0                # $2103 bit 7
        self.wsel = [0] * 6             # BG1-4, OBJ, colour: w2 en/inv, w1 en/inv
        self.wlog = [0] * 6
        self.wh = [0] * 4
        self.tm = 0
        self.ts = 0
        self.tmw = 0
        self.tsw = 0
        self.cgwsel = 0
        self.cgadsub = 0
        self.fixed = 0                  # the fixed colour, 15 bits
        self.range_over = 0
        self.time_over = 0
        self.time_pending = 0
        self.spr_first = 0
        self.spr_range = []             # the sprites found on the next line
        self.objbuf = [None] * 256      # this line's sprite pixels
        self.overscan = 0
        self.interlace = 0
        self.ophct = 0x1FF
        self.opvct = 0x1FF
        self.oph_ff = 0
        self.opv_ff = 0
        self.latch_flag = 0
        self.ob1 = 0                    # PPU1's open-bus latch
        self.ob2 = 0                    # PPU2's
        self.wrio7 = 1
        self.pixels = []                # (x, y, rgb) since the last take

    # -- the raster --------------------------------------------------------

    def vblank_line(self):
        return 240 if self.overscan else 225

    def last_line(self):
        n = 312 if self.pal else 262
        if self.interlace and not self.field:
            n += 1
        return n - 1

    def last_dot(self):
        # The one long line: 341 dots [FS "Long and Short Scanlines"].
        if self.pal and self.interlace and self.field and self.v == 311:
            return 340
        return 339

    def dot_long(self):
        """This dot is six master clocks long and not four."""
        if not self.pal and not self.interlace and self.field and self.v == 240:
            return 0                    # the short line has none
        return 1 if self.h in LONG_DOTS else 0

    def rendering(self):
        """Lines being drawn: the memories belong to the renderer."""
        return not self.fblank and not self.vblank

    def dot(self):
        if self.h == self.last_dot():
            self.h = 0
            self.v = 0 if self.v == self.last_line() else self.v + 1
        else:
            self.h += 1
        h, v = self.h, self.v
        if h == 0:
            self.vblank = 1 if v >= self.vblank_line() else 0
            if self.time_pending:
                self.time_over = 1
                self.time_pending = 0
            if v == 0 and not self.fblank:
                self.range_over = self.time_over = 0
            self.spr_range = []
            self.spr_first = (self.oam_addr >> 2) & 0x7F if self.oam_rot else 0
        # Sprites of the next line: one looked at every two dots from dot
        # 0 [FS "STAT77": "H=OAM.INDEX*2"], their tiles read after the
        # last pixel of this one.
        obj_line = not self.vblank and v < self.vblank_line() - 1
        if obj_line and not self.fblank and h < 256 and h % 2 == 0:
            self.obj_in_range((self.spr_first + h // 2) & 0x7F)
        if h == H_OBJ_FETCH:
            self.objbuf = [None] * 256
            if obj_line and not self.fblank:
                self.obj_fetch()
        if h == H_BLANK_OFF:
            self.hblank = 0
            if v == 0:
                self.field ^= 1
        if h == H_BLANK_ON:
            self.hblank = 1
        if h == H_OAM_RELOAD and v == self.vblank_line() and not self.fblank:
            self.oam_addr = self.oam_reload << 1
        if H_FIRST_PIXEL <= h < H_FIRST_PIXEL + 256 and v >= 1 and not self.vblank:
            x = h - H_FIRST_PIXEL
            self.pixels.append((x, v - 1, self.pixel(x, v)))

    # -- the picture -------------------------------------------------------

    def bg_sample(self, k, depth, x, y):
        """Colour number, palette and priority of layer k at screen x, y."""
        big = (self.bgmode >> (4 + k)) & 1
        size = 16 if big else 8
        px = (x + self.hofs[k]) & 0x3FF
        py = (y + self.vofs[k]) & 0x3FF
        tx, ty = px // size, py // size
        sc = self.bgsc[k]
        addr = ((sc >> 2) << 10) + ((ty & 31) << 5) + (tx & 31)
        wide, tall = sc & 1, (sc >> 1) & 1
        if wide and tx & 32:
            addr += 0x400
        if tall and ty & 32:
            addr += 0x800 if wide else 0x400
        entry = self.vram[addr & 0x7FFF]
        fx, fy = px % size, py % size
        if entry & 0x4000:
            fx = size - 1 - fx
        if entry & 0x8000:
            fy = size - 1 - fy
        # A 16 x 16 tile is four characters: N, N+1, N+16, N+17, carrying
        # into the whole ten bits [FS "16x16 (and bigger) Tiles"].
        char = ((entry & 0x3FF) + fx // 8 + 16 * (fy // 8)) & 0x3FF
        row = (self.nba[k] << 12) + char * 4 * depth + fy % 8
        col = 0
        for pair in range(depth // 2):
            word = self.vram[(row + 8 * pair) & 0x7FFF]
            bit = 7 - fx % 8
            col |= ((word >> bit) & 1) << (2 * pair)
            col |= ((word >> (8 + bit)) & 1) << (2 * pair + 1)
        return col, (entry >> 10) & 7, (entry >> 13) & 1

    # -- sprites -----------------------------------------------------------

    def obj(self, n):
        """Sprite n: x (nine bits), y, tile, attributes, width, height."""
        high = self.oam[512 + n // 4] >> (2 * (n % 4))
        width, height = OBJ_SIZES[self.obsel >> 5][(high >> 1) & 1]
        x = self.oam[4 * n] | ((high & 1) << 8)
        return x, self.oam[4 * n + 1], self.oam[4 * n + 2], self.oam[4 * n + 3], width, height

    def obj_in_range(self, n):
        """Is sprite n on the line after this one? At most 32 are."""
        x, y, _, _, width, height = self.obj(n)
        if (self.v - y) & 0xFF >= height:
            return
        # Wholly off the left edge -- except at exactly -256, which counts
        # as on the line and then shows nothing [ANO "Sprites"].
        if x > 256 and x - 512 <= -width:
            return
        if len(self.spr_range) < 32:
            self.spr_range.append(n)
        else:
            self.range_over = 1

    def obj_fetch(self):
        """Draw the next line's sprites: last found first, 34 tiles at most."""
        tiles = 0
        for n in reversed(self.spr_range):
            x, y, tile, attr, width, _ = self.obj(n)
            left = x - 512 if x >= 256 else x
            row = (self.v - y) & 0xFF
            if attr & 0x80:
                # A flip turns a 16 x 32 or 32 x 64 sprite as two squares.
                row ^= width - 1
            for t in range(width // 8):
                at = left + 8 * t
                if at <= -8:
                    continue
                if at >= 256:
                    break
                if tiles == 34:
                    self.time_pending = 1
                    return
                tiles += 1
                across = width // 8 - 1 - t if attr & 0x40 else t
                # The tile number is a row and a column of a 16 x 16 table,
                # and neither carries into the other.
                column = ((tile & 15) + across) & 15
                line = ((tile >> 4) + ((row >> 3) & 7)) & 15
                addr = ((self.obsel & 7) << 13) + ((16 * line + column) << 4) + (row & 7)
                if attr & 1:
                    addr += (((self.obsel >> 3) & 3) + 1) << 12
                low = self.vram[addr & 0x7FFF]
                high = self.vram[(addr + 8) & 0x7FFF]
                for p in range(8):
                    bit = p if attr & 0x40 else 7 - p
                    col = (((low >> bit) & 1) | (((low >> (8 + bit)) & 1) << 1)
                           | (((high >> bit) & 1) << 2) | (((high >> (8 + bit)) & 1) << 3))
                    if col and 0 <= at + p < 256:
                        self.objbuf[at + p] = (col, (attr >> 1) & 7, (attr >> 4) & 3)

    # -- windows, screens, colour math -------------------------------------

    def window(self, k, x):
        """Is x inside layer k's window area? k: 0-3 BG, 4 OBJ, 5 colour."""
        sel = self.wsel[k]
        one = (self.wh[0] <= x <= self.wh[1]) != bool(sel & 1)
        two = (self.wh[2] <= x <= self.wh[3]) != bool(sel & 4)
        if sel & 2 and sel & 8:
            return (one or two, one and two, one != two, one == two)[self.wlog[k]]
        if sel & 2:
            return one
        if sel & 8:
            return two
        return False

    def front(self, x, y, enabled):
        """The front-most opaque layer among `enabled`: layer, colour
        number, and a sprite's palette."""
        mode = self.bgmode & 7
        depths = DEPTH.get(mode)
        order = ORDER[(mode, (self.bgmode >> 3) & 1)] if depths else ORDER_OBJ_ONLY
        for item in order.split():
            if item[0] == "S":
                dot = self.objbuf[x]
                if (enabled >> OBJ) & 1 and dot and dot[2] == int(item[1]):
                    return OBJ, 128 + 16 * dot[1] + dot[0], dot[1]
                continue
            k = int(item[0]) - 1
            if not (enabled >> k) & 1:
                continue
            col, pal, prio = self.bg_sample(k, depths[k], x, y)
            if col and prio == (item[1] == "H"):
                if mode == 0:
                    return k, 32 * k + 4 * pal + col, 0
                return k, (pal << depths[k]) + col, 0
        return BACKDROP, 0, 0

    def pixel(self, x, y):
        if self.fblank:
            return 0
        inside = [self.window(k, x) for k in range(6)]

        def screen(designated, masked):
            bits = 0
            for k in range(5):
                if (designated >> k) & 1 and not ((masked >> k) & 1 and inside[k]):
                    bits |= 1 << k
            return bits

        def region(code):
            return (False, not inside[5], inside[5], True)[code]

        layer, index, pal = self.front(x, y, screen(self.tm, self.tmw))
        black = region(self.cgwsel >> 6)
        colour = 0 if black else self.cgram[index]
        math = (self.cgadsub >> layer) & 1
        if layer == OBJ and pal < 4:
            math = 0
        if math and not region((self.cgwsel >> 4) & 3):
            halve = bool(self.cgadsub & 0x40) and not black
            other = self.fixed
            if self.cgwsel & 2:
                sub, sub_index, _ = self.front(x, y, screen(self.ts, self.tsw))
                if sub == BACKDROP:
                    halve = False           # the fixed colour, never halved here
                else:
                    other = self.cgram[sub_index]
            out = 0
            for shift in (0, 5, 10):
                a, b = (colour >> shift) & 31, (other >> shift) & 31
                c = a - b if self.cgadsub & 0x80 else a + b
                if halve:
                    c >>= 1
                out |= max(0, min(31, c)) << shift
            colour = out
        if self.bright == 0:
            return 0
        out = 0
        for shift in (0, 5, 10):
            out |= ((((colour >> shift) & 31) * (self.bright + 1)) >> 4) << shift
        return out

    # -- the register port -------------------------------------------------

    def translate(self, addr):
        """VMAIN's address translation: rotate the low 8, 9 or 10 bits."""
        n = (0, 8, 9, 10)[(self.vmain >> 2) & 3]
        if n == 0:
            return addr
        low = addr & ((1 << n) - 1)
        low = ((low << 3) | (low >> (n - 3))) & ((1 << n) - 1)
        return (addr & ~((1 << n) - 1)) | low

    def vram_step(self):
        self.vmadd = (self.vmadd + (1, 32, 128, 128)[self.vmain & 3]) & 0x7FFF

    def latch_counters(self):
        self.ophct = self.h
        self.opvct = self.v
        self.latch_flag = 1

    def set_wrio7(self, level):
        if self.wrio7 and not level:
            self.latch_counters()
        self.wrio7 = level

    def write(self, a, d):
        if a == 0x00:
            was = self.fblank
            self.fblank = d >> 7
            self.bright = d & 15
            if was and not self.fblank and self.v == self.vblank_line():
                self.oam_addr = self.oam_reload << 1
        elif a == 0x01:
            self.obsel = d
        elif a == 0x02:
            self.oam_reload = (self.oam_reload & 0x100) | d
            self.oam_addr = self.oam_reload << 1
        elif a == 0x03:
            self.oam_reload = (self.oam_reload & 0xFF) | ((d & 1) << 8)
            self.oam_rot = d >> 7
            self.oam_addr = self.oam_reload << 1
        elif a == 0x04:
            at = self.oam_addr
            if not at & 1:
                self.oam_lsb = d
            if at >= 0x200:
                self.oam[0x200 + (at & 0x1F)] = d
            elif at & 1:
                self.oam[at - 1] = self.oam_lsb
                self.oam[at] = d
            self.oam_addr = (at + 1) & 0x3FF
        elif a == 0x05:
            self.bgmode = d
        elif 0x07 <= a <= 0x0A:
            self.bgsc[a - 0x07] = d
        elif a in (0x0B, 0x0C):
            k = 2 * (a - 0x0B)
            self.nba[k] = d & 7             # bit 3 would select VRAM that
            self.nba[k + 1] = (d >> 4) & 7  # is not there
        elif 0x0D <= a <= 0x14:
            k, vertical = (a - 0x0D) // 2, (a - 0x0D) & 1
            if vertical:
                self.vofs[k] = ((d << 8) | self.bg_old) & 0x3FF
            else:
                # [FS], and [ANO "Backgrounds"] in the same words. The
                # third term is why this register is eleven bits wide.
                self.hofs[k] = (((d << 8) | (self.bg_old & ~7)
                                 | ((self.hofs[k] >> 8) & 7)) & 0x7FF)
            self.bg_old = d
            if k == 0:
                self.m7_old = d             # $210D/E are M7HOFS/VOFS too
        elif a == 0x15:
            self.vmain = d & 0x8F
        elif a == 0x16:
            self.vmadd = (self.vmadd & 0x7F00) | d
            self.fetch()
        elif a == 0x17:
            self.vmadd = (self.vmadd & 0xFF) | ((d & 0x7F) << 8)
            self.fetch()
        elif a in (0x18, 0x19):
            high = a & 1
            if not self.rendering():
                at = self.translate(self.vmadd)
                if high:
                    self.vram[at] = (self.vram[at] & 0x00FF) | (d << 8)
                else:
                    self.vram[at] = (self.vram[at] & 0xFF00) | d
            if high == self.vmain >> 7:
                self.vram_step()
        elif a == 0x1B:
            self.m7a = (d << 8) | self.m7_old
            self.m7_old = d
        elif a == 0x1C:
            self.m7b_hi = d
            self.m7_old = d
        elif 0x1D <= a <= 0x20:
            self.m7_old = d
        elif a == 0x21:
            self.cg_addr = d << 1
        elif a == 0x22:
            if self.cg_addr & 1:
                self.cgram[self.cg_addr >> 1] = ((d & 0x7F) << 8) | self.cg_lsb
            else:
                self.cg_lsb = d
            self.cg_addr = (self.cg_addr + 1) & 0x1FF
        elif 0x23 <= a <= 0x25:
            self.wsel[2 * (a - 0x23)] = d & 15
            self.wsel[2 * (a - 0x23) + 1] = d >> 4
        elif 0x26 <= a <= 0x29:
            self.wh[a - 0x26] = d
        elif a == 0x2A:
            for k in range(4):
                self.wlog[k] = (d >> (2 * k)) & 3
        elif a == 0x2B:
            self.wlog[4] = d & 3
            self.wlog[5] = (d >> 2) & 3
        elif a == 0x2C:
            self.tm = d & 0x1F
        elif a == 0x2D:
            self.ts = d & 0x1F
        elif a == 0x2E:
            self.tmw = d & 0x1F
        elif a == 0x2F:
            self.tsw = d & 0x1F
        elif a == 0x30:
            self.cgwsel = d & 0xF2          # bit 0, direct colour: not yet
        elif a == 0x31:
            self.cgadsub = d
        elif a == 0x32:
            for bit, shift in ((0x20, 0), (0x40, 5), (0x80, 10)):
                if d & bit:
                    self.fixed = (self.fixed & ~(31 << shift)) | ((d & 31) << shift)
        elif a == 0x33:
            self.overscan = (d >> 2) & 1
            self.interlace = d & 1

    def fetch(self):
        if not self.rendering():
            self.prefetch = self.vram[self.translate(self.vmadd)]

    def read(self, a):
        """The byte read, or None when the unit leaves the bus alone."""
        if (a & 0x0F) in (4, 5, 6, 8, 9, 10) and a < 0x30:
            return self.ob1
        if a < 0x34 or a > 0x3F:
            return None
        if 0x34 <= a <= 0x36:
            product = (s16(self.m7a) * s8(self.m7b_hi)) & 0xFFFFFF
            value = (product >> (8 * (a - 0x34))) & 0xFF
        elif a == 0x37:
            if self.wrio7:
                self.latch_counters()
            return None
        elif a == 0x38:
            at = self.oam_addr
            value = self.oam[at if at < 0x200 else 0x200 + (at & 0x1F)]
            self.oam_addr = (at + 1) & 0x3FF
        elif a in (0x39, 0x3A):
            high = 1 if a == 0x3A else 0    # not `a & 1`: $2139 is odd
            value = (self.prefetch >> (8 * high)) & 0xFF
            if high == self.vmain >> 7:
                self.fetch()
                self.vram_step()
        elif a == 0x3B:
            word = self.cgram[self.cg_addr >> 1]
            if self.cg_addr & 1:
                value = (word >> 8) | (self.ob2 & 0x80)
            else:
                value = word & 0xFF
            self.cg_addr = (self.cg_addr + 1) & 0x1FF
        elif a == 0x3C:
            value = (self.ob2 & 0xFE) | (self.ophct >> 8) if self.oph_ff else self.ophct & 0xFF
            self.oph_ff ^= 1
        elif a == 0x3D:
            value = (self.ob2 & 0xFE) | (self.opvct >> 8) if self.opv_ff else self.opvct & 0xFF
            self.opv_ff ^= 1
        elif a == 0x3E:
            value = (self.time_over << 7) | (self.range_over << 6) | (self.ob1 & 0x10) | 0x01
        else:
            value = ((self.field << 7) | (self.latch_flag << 6) | (self.ob2 & 0x20)
                     | ((1 if self.pal else 0) << 4) | 0x03)
            self.oph_ff = self.opv_ff = 0
            if self.wrio7:
                self.latch_flag = 0
        if a in (0x34, 0x35, 0x36, 0x38, 0x39, 0x3A, 0x3E):
            self.ob1 = value
        else:
            self.ob2 = value
        return value


# -- scripts ----------------------------------------------------------------

def fnv(colours):
    h = 0xCBF29CE484222325
    for c in colours:
        for byte in (c & 0xFF, c >> 8):
            h = ((h ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def run(script, keep=None):
    """The trace of a script, as lines. `keep` collects every pixel."""
    ppu = None
    trace = []
    line = []           # the colours of the line being drawn
    line_y = [None]

    def flush():
        if line:
            trace.append("l %d %d %016x" % (line_y[0], len(line), fnv(line)))
            del line[:]

    def collect():
        for x, y, rgb in ppu.pixels:
            if line and (y != line_y[0] or x != len(line)):
                flush()
            if x != len(line):
                raise ValueError("a line that does not start at its left edge")
            line_y[0] = y
            line.append(rgb)
            if keep is not None:
                keep.append((x, y, rgb))
            if x == 255:
                flush()
        del ppu.pixels[:]

    for raw in script.splitlines():
        words = raw.split("#")[0].split()
        if not words:
            continue
        op, args = words[0], words[1:]
        if op == "config":
            if ppu is not None:
                raise ValueError("config after the first operation")
            ppu = Ppu(pal=args == ["pal"])
            continue
        if ppu is None:
            ppu = Ppu()
        if op == "w":
            ppu.write(int(args[0], 16), int(args[1], 16))
        elif op == "wb":
            for d in args[1:]:
                ppu.write(int(args[0], 16), int(d, 16))
        elif op in ("wp", "ww"):
            a = int(args[0], 16)
            for d in args[1:]:
                ppu.write(a, int(d, 16) & 0xFF)
                ppu.write(a + (op == "wp"), int(d, 16) >> 8)
        elif op == "r":
            a = int(args[0], 16)
            value = ppu.read(a)
            trace.append("r %02x %s" % (a, "--" if value is None else "%02x" % value))
        elif op == "io":
            ppu.set_wrio7(int(args[0]))
        elif op == "dots":
            for _ in range(int(args[0])):
                ppu.dot()
                collect()
        elif op == "to":
            v, h = int(args[0]), int(args[1])
            limit = 2 * 313 * 341
            while (ppu.v, ppu.h) != (v, h):
                ppu.dot()
                collect()
                limit -= 1
                if limit == 0:
                    raise ValueError("the counters never read %d, %d" % (v, h))
        elif op == "s":
            flags = (ppu.hblank << 3) | (ppu.vblank << 2) | (ppu.field << 1) | ppu.dot_long()
            trace.append("s %d %d %x" % (ppu.h, ppu.v, flags))
        else:
            raise ValueError("unknown operation `%s`" % op)
    flush()
    return trace


# -- the corpus -------------------------------------------------------------

class Script:
    """A script being written."""

    def __init__(self, about):
        self.lines = ["# " + line for line in about.strip().splitlines()]

    def add(self, text):
        self.lines.append(text)

    def w(self, a, d):
        self.add("w %02x %02x" % (a, d))

    def r(self, *addrs):
        for a in addrs:
            self.add("r %02x" % a)

    def wb(self, a, data):
        data = list(data)
        for i in range(0, len(data), 24):
            self.add("wb %02x %s" % (a, " ".join("%02x" % d for d in data[i:i + 24])))

    def wp(self, a, data, op="wp"):
        data = list(data)
        for i in range(0, len(data), 12):
            self.add("%s %02x %s" % (op, a, " ".join("%04x" % d for d in data[i:i + 12])))

    def ww(self, a, data):
        self.wp(a, data, "ww")

    def vram(self, addr, words):
        """Words to VRAM from a word address, stepping by one."""
        self.w(0x15, 0x80)
        self.wp(0x16, [addr])
        self.wp(0x18, words)

    def palette(self, rng, first=0, count=256):
        self.w(0x21, first)
        self.ww(0x22, [rng.randrange(0x8000) for _ in range(count)])

    def text(self):
        return "\n".join(self.lines) + "\n"


def script_vram_port():
    s = Script("""
The VRAM port with the display blanked: the three steps, stepping on the
low or the high byte, the three address translations, the prefetch that
reads one access behind, bit 15 of the address going nowhere; then the
same accesses on a drawn line, which must change nothing.
""")
    rng = random.Random(0x5C77)
    s.w(0x00, 0x80)
    # Something to find: 0x180 words from 0, each naming its address.
    s.vram(0x0000, [(i * 0x0101 + 0x1234) & 0xFFFF for i in range(0x180)])
    s.vram(0x7FF8, [0xA000 + i for i in range(16)])    # wraps to 0
    for vmain in (0x80, 0x00, 0x81, 0x01, 0x82, 0x03, 0x83):
        s.w(0x15, vmain)
        s.wp(0x16, [rng.randrange(0x100)])
        s.r(0x39, 0x3A, 0x39, 0x3A, 0x3A, 0x39, 0x39, 0x3A, 0x3A)
    # The address is set a byte at a time and each byte prefetches.
    s.w(0x15, 0x80)
    s.w(0x16, 0x05)
    s.r(0x39, 0x3A)
    s.w(0x17, 0x01)
    s.r(0x39, 0x3A, 0x39, 0x3A)
    s.wp(0x16, [0xFFFE])
    s.r(0x39, 0x3A, 0x39, 0x3A, 0x39, 0x3A, 0x39, 0x3A)
    # Translation: where does word N go? Each burst is written through a
    # translation and then looked for, untranslated, where this model says
    # it went -- so an RTL that puts it elsewhere reads something else.
    shadow = Ppu()
    for vmain in (0x84, 0x88, 0x8C, 0x04, 0x89, 0x8E, 0x85, 0x8B):
        shadow.vmain = vmain
        bits = (0, 8, 9, 10)[(vmain >> 2) & 3]
        step = (1, 32, 128, 128)[vmain & 3]
        for start in (rng.randrange(8), (rng.randrange(1, 8) << (bits - 3)) | rng.randrange(8)):
            start += 0x1000 + 0x400 * rng.randrange(4)
            s.w(0x15, vmain)
            s.wp(0x16, [start])
            s.wp(0x18, [rng.randrange(0x10000) for _ in range(5)])
            s.w(0x15, 0x80)
            for i in range(5):
                s.wp(0x16, [shadow.translate((start + i * step) & 0x7FFF)])
                s.r(0x39, 0x3A)
            # And read back through the same translation.
            s.w(0x15, vmain)
            s.wp(0x16, [start])
            s.r(*([0x39, 0x3A] * 6))
    # A write does not touch the prefetch register.
    s.w(0x15, 0x80)
    s.wp(0x16, [0x0010])
    s.wp(0x18, [0xBEEF, 0xCAFE])
    s.r(0x39, 0x3A, 0x39, 0x3A)
    # On a drawn line the port is shut: nothing is written, nothing is
    # prefetched, and the address steps all the same.
    s.wp(0x16, [0x0020])
    s.w(0x00, 0x0F)
    s.add("to 1 30")
    s.wp(0x18, [0x5555, 0x6666])
    s.wp(0x16, [0x0021])
    s.r(0x39, 0x3A, 0x39, 0x3A)
    s.add("to 1 300")
    s.w(0x00, 0x8F)
    s.wp(0x16, [0x001F])
    s.r(*([0x39, 0x3A] * 8))
    return s


def script_oam_cgram():
    s = Script("""
OAM and CGRAM through their ports: the low byte held until the high one
is written, the 32 bytes of the high table written at once and mirrored to
the top of the ten-bit address, the address reloaded by either address
register, CGRAM's fifteenth bit and the open-bus bit that reads in its
place, the read ports stepping the same addresses the write ports do.
""")
    rng = random.Random(0x0A11)
    s.w(0x00, 0x80)
    s.wb(0x02, [0x00])
    s.w(0x03, 0x00)
    s.wb(0x04, [rng.randrange(0x100) for _ in range(64)])
    s.wb(0x02, [0x00])
    s.r(*([0x38] * 66))
    # An odd count: the last low byte is held, not stored.
    s.wb(0x02, [0x08])
    s.wb(0x04, [0x11, 0x22, 0x33])
    s.wb(0x02, [0x08])
    s.r(0x38, 0x38, 0x38, 0x38)
    # A read between the two writes moves the address under them
    # [ANO $2104]: "01 02 01 03".
    s.wb(0x02, [0x10])
    s.wb(0x04, [0x01, 0x02])
    s.r(0x38)
    s.wb(0x04, [0x03])
    s.wb(0x02, [0x10])
    s.r(0x38, 0x38, 0x38, 0x38)
    # The high table: bytes at once, 0x220.. mirroring 0x200..
    s.w(0x03, 0x01)
    s.wb(0x04, [rng.randrange(0x100) for _ in range(40)])
    s.w(0x03, 0x01)
    s.r(*([0x38] * 34))
    s.wb(0x02, [0xF8])
    s.w(0x03, 0x01)
    s.wb(0x04, [0xA1, 0xB2, 0xC3])
    s.r(*([0x38] * 14))          # runs off 0x3FF into 0x000
    # $2103 puts the whole reload value back, low byte included.
    s.wb(0x02, [0x04])
    s.w(0x03, 0x00)
    s.wb(0x04, [0x77, 0x88, 0x99, 0xAA])
    s.w(0x03, 0x00)
    s.r(0x38, 0x38, 0x38, 0x38)
    # CGRAM.
    s.w(0x21, 0x00)
    s.ww(0x22, [rng.randrange(0x10000) for _ in range(256)])
    s.wb(0x22, [0x5A])           # wrapped to colour 0: held, not stored
    s.w(0x21, 0x00)
    s.r(*([0x3B] * 12))
    s.w(0x21, 0xFE)
    s.r(*([0x3B] * 6))
    s.w(0x21, 0x40)
    s.wb(0x22, [0x12])
    s.r(0x3B)                    # steps the address the write uses next
    s.wb(0x22, [0x34, 0xFF, 0xFF])
    s.w(0x21, 0x40)
    s.r(*([0x3B] * 6))
    # The bit CGRAM does not hold comes from the last PPU2 read.
    s.r(0x3F)
    s.w(0x21, 0x41)
    s.r(0x3B, 0x3B, 0x3B, 0x3B)
    return s


def script_status():
    s = Script("""
The read-only registers that are not memory: the multiplier and the latch
its two operands share with the mode 7 registers, the counter latches with
their two read flip-flops, `wrio7` gating and causing a latch, the two
open-bus latches and every address that reads one, and the addresses the
unit leaves undriven.
""")
    rng = random.Random(0x77)
    s.r(0x34, 0x35, 0x36)                    # FFFF x FF at reset
    for a, b in ((0x0002, 0x03), (0x7FFF, 0x7F), (0x8000, 0x80), (0xFFFF, 0x01),
                 (0x1234, 0xFE), (0xFEDC, 0x56)):
        s.wb(0x1B, [a & 0xFF, a >> 8])       # both bytes to $211B
        s.w(0x1C, b)
        s.r(0x34, 0x35, 0x36)
    for _ in range(6):
        s.w(0x1B, rng.randrange(0x100))
        s.w(0x1B, rng.randrange(0x100))
        s.w(rng.choice((0x0D, 0x0E, 0x1D, 0x1E, 0x1F, 0x20)), rng.randrange(0x100))
        s.w(0x1B, rng.randrange(0x100))
        s.w(0x1C, rng.randrange(0x100))
        s.r(0x34, 0x35, 0x36)
    # Counters.
    s.r(0x3C, 0x3C, 0x3D, 0x3D, 0x3F)        # 1FF, 1FF at reset
    s.add("to 0 300")
    s.r(0x37, 0x3F, 0x3F, 0x3C, 0x3C, 0x3D, 0x3D)
    s.add("to 1 7")
    s.r(0x37, 0x3C, 0x3D, 0x3F, 0x3C, 0x3D, 0x3C, 0x3D)   # $213F resets the flip-flops
    s.add("io 0")                            # the pin falling latches
    s.add("dots 3")
    s.r(0x3F, 0x3C, 0x3C, 0x3D, 0x3D)
    s.r(0x37, 0x3F, 0x3C, 0x3C)              # held low: $2137 latches nothing,
    s.add("io 1")                            # and $213F clears no flag
    s.add("dots 5")
    s.r(0x37, 0x3F, 0x3C, 0x3C, 0x3F)
    # Open bus: PPU1's latch through the write-only addresses and $213E.
    s.w(0x1B, 0x00)
    s.w(0x1B, 0x12)
    s.w(0x1C, 0x34)                          # product 0x03A800
    s.r(0x35, 0x3E, 0x04, 0x05, 0x06, 0x08, 0x09, 0x0A, 0x14, 0x15, 0x16)
    s.r(0x36, 0x18, 0x19, 0x1A, 0x24, 0x25, 0x26, 0x28, 0x29, 0x2A, 0x3E)
    s.w(0x1C, 0x10)
    s.r(0x34, 0x35, 0x3E, 0x3E)
    # PPU2's through the counters' missing bits and $213F.
    s.w(0x21, 0x00)
    s.ww(0x22, [0x7FFF])
    s.w(0x21, 0x00)
    s.r(0x3B, 0x3F, 0x3C, 0x3C, 0x3D, 0x3D, 0x3B, 0x3F)
    # And every address, once: which are driven.
    s.r(*range(0x40))
    return s


def script_raster():
    s = Script("""
The counters and the blanking flags around every edge of the first lines:
the horizontal blank ending at dot 1 and beginning at dot 274, the field
flag turning over at dot 1 of line 0, the two long dots, the wrap from dot
339, and where pixels begin and end on a line with the display forced
blank (black) and with it on.
""")
    s.add("s")
    for _ in range(4):
        s.add("dots 1")
        s.add("s")
    for h in (21, 272, 321, 326, 337):
        s.add("to 0 %d" % h)
        for _ in range(5):
            s.add("s")
            s.add("dots 1")
    s.add("to 1 20")
    s.add("s")
    s.add("to 1 280")
    s.w(0x00, 0x0F)
    s.w(0x21, 0x00)
    s.ww(0x22, [0x7C1F])
    s.add("to 2 21")
    s.add("s")
    s.add("dots 3")                          # three pixels of line 2
    s.w(0x00, 0x07)                          # dimmer from the fourth
    s.add("to 2 150")
    s.w(0x00, 0x8F)                          # blanked mid-line, at full brightness
    s.add("to 2 200")
    s.w(0x00, 0x0A)
    s.add("to 3 0")
    s.add("s")
    return s


# Where a script writes the registers of the next line: after this line's
# last pixel (dot 277) and after the unit has finished reading the next
# line's sprite tiles, which it starts at dot 278 and which a script must
# not disturb -- the model does that read all at once.
H_WRITE = 325


def scene(s, rng, mode, lines, sprites=0, windows=False, math=False):
    """Random tiles, maps, palette and registers for a few lines of a mode.

    Maps are filled for the rows the lines can reach and character data for
    the first characters only, so that most of what is drawn was written;
    what was not reads as zero on both sides.
    """
    depths = DEPTH.get(mode)
    s.w(0x00, 0x80)
    s.palette(rng)
    if depths is None:
        # No backgrounds in this mode yet: something for sprites to show.
        depths = (0, 0, 0, 0)
        for base in (0x0000, 0x2000, 0x5000):
            s.vram(base, [rng.randrange(0x10000) for _ in range(0x300)])
    # Character data: 0x60 characters a layer (a 16 x 16 tile of character
    # 0x4F reaches 0x60), layers that share a base overlapping.
    bases = [rng.randrange(4), rng.randrange(4), 4 + rng.randrange(2), 7]
    for k, depth in enumerate(depths):
        if depth:
            s.vram(bases[k] << 12, [rng.randrange(0x10000) for _ in range(0x60 * 4 * depth)])
    s.w(0x0B, bases[0] | (bases[1] << 4))
    s.w(0x0C, bases[2] | (bases[3] << 4))
    # Maps: four layers of up to four screens from 0x6000 would overlap
    # the characters, so each layer gets one 0x400-word screen of its own
    # and the size bits fold the others onto whatever lies beyond.
    for k, depth in enumerate(depths):
        base = 0x18 + k
        s.w(0x07 + k, (base << 2) | rng.randrange(4))
        if depth:
            words = []
            for _ in range(0x400):
                char = rng.randrange(0x50)
                if rng.randrange(8) == 0:
                    char = rng.choice((0x3FF, 0x3F0, 0x00F, 0x1FF))
                words.append(char | (rng.randrange(64) << 10))
            s.vram(base << 10, words)
    if sprites:
        oam(s, rng, sprites)
    for at in range(lines):
        configure(s, rng, mode, sprites, windows, math)
        s.add("to %d %d" % (at, H_WRITE))
        if sprites:
            s.r(0x3E)
    s.add("to %d %d" % (lines, H_WRITE))


def oam(s, rng, count, top=-24, bottom=14):
    """`count` sprites around the first lines, the rest parked at line 129.

    Their characters are whatever the backgrounds' are: the tables overlap.
    """
    live = set(rng.sample(range(128), count))
    low, high = [], [0] * 32
    for n in range(128):
        x = rng.choice((rng.randrange(512), rng.randrange(512), rng.randrange(256),
                        256, 249 + rng.randrange(16), 505 + rng.randrange(7)))
        y = rng.randrange(top, bottom) & 0xFF if n in live else 0x80
        tile = rng.choice((rng.randrange(0x60), rng.randrange(0x60), 0x0F, 0xF0, 0xFF, 0xEF))
        low += [x & 0xFF, y, tile, rng.randrange(0x100)]
        high[n // 4] |= ((x >> 8) | (rng.randrange(2) << 1)) << (2 * (n % 4))
    s.wb(0x02, [0x00])
    s.w(0x03, 0x00)
    s.wb(0x04, low + high)


def configure(s, rng, mode, sprites=0, windows=False, math=False):
    """New scroll, tile sizes, enables and brightness: an HDMA's worth."""
    s.w(0x05, mode | (rng.randrange(2) << 3) | (rng.randrange(16) << 4))
    for k in range(4):
        h, v = rng.randrange(0x400), rng.randrange(0x400)
        s.wb(0x0D + 2 * k, [h & 0xFF, h >> 8])
        s.wb(0x0E + 2 * k, [v & 0xFF, v >> 8])
        if rng.randrange(4) == 0:
            s.w(0x07 + k, ((0x18 + k) << 2) | rng.randrange(4))
    tm = rng.randrange(0x20)
    s.w(0x2C, tm if rng.randrange(4) else 0x1F)
    s.w(0x00, rng.choice((0x0F, 0x0F, 0x0F, 0x0F, 0x08, 0x01, 0x00, 0x8F)))
    if sprites:
        s.w(0x01, rng.randrange(0x100))
        # Which sprite is in front: sprite 0, or the one $2102/3 points at.
        if rng.randrange(3) == 0:
            s.wb(0x02, [rng.randrange(0x100)])
            s.w(0x03, 0x80 if rng.randrange(3) else 0x00)
    if windows:
        for a in (0x23, 0x24, 0x25, 0x2A, 0x2B, 0x2E, 0x2F):
            s.w(a, rng.randrange(0x100))
        for a in (0x26, 0x28):
            left = rng.randrange(0x100)
            right = rng.randrange(0x100) if rng.randrange(4) else left
            s.wb(a, [left])
            s.wb(a + 1, [right])
    if math:
        s.w(0x2D, rng.randrange(0x20))
        # Not uniform: with every field random, a rule that needs four of
        # them to line up (halving under a clip to black, say) goes a
        # whole script without being drawn once.
        clip = rng.choice((0, 0, 1, 2, 3, 3))
        prevent = rng.choice((0, 0, 0, 0, 1, 2, 3))
        s.w(0x30, (clip << 6) | (prevent << 4) | (rng.choice((2, 2, 0))) | rng.randrange(2)
            | (rng.randrange(4) << 2))
        s.w(0x31, (rng.choice((0x00, 0x00, 0x80)) | rng.choice((0x00, 0x40))
                   | (0x3F if rng.randrange(2) else rng.randrange(0x40))))
        for bit in (0x20, 0x40, 0x80):
            s.w(0x32, bit | rng.randrange(32))


def script_mode(mode, seed, lines, about, **features):
    def build():
        s = Script(about)
        scene(s, random.Random(seed), mode, lines, **features)
        return s
    return build


def script_sprite_limits():
    s = Script("""
The two limits and their flags, on the dots [FS] gives. Thirty-two sprites
on a line and then thirty-three: bit 6 of $213E goes up on the dot the
thirty-third is looked at, two dots a sprite from dot 0 of the line
before. Thirty-four tiles and then thirty-five: bit 7 goes up at dot 0 of
the line they are on, and the tiles that go missing are the front
sprites'. Sprites are 8 x 8 and 16 x 16 here.
""")
    rng = random.Random(0x213E)
    s.w(0x00, 0x80)
    s.palette(rng)
    s.vram(0x0000, [rng.randrange(0x10000) for _ in range(0x100 * 16)])
    low = [0, 0x80, 0, 0] * 128
    high = [0] * 32

    def put(n, x, y, large):
        low[4 * n:4 * n + 4] = [x & 0xFF, y, rng.randrange(0x100), rng.randrange(0x100) & 0xFE]
        high[n // 4] |= ((x >> 8) | (large << 1)) << (2 * (n % 4))

    for i in range(32):                      # 32 sprites, 32 tiles: line 3 on
        put(i, 8 * i, 2, 0)
    for i in range(16):                      # 18 sprites, 34 tiles: line 13 on
        put(40 + i, 16 * i, 12, 1)
    put(56, 3, 12, 0)
    put(57, 250, 12, 0)
    for i in range(33):                      # 33 sprites: line 31 on
        put(64 + i, (7 * i) & 0xFF, 30, 0)
    for i in range(17):                      # 18 sprites, 35 tiles: line 41 on
        put(100 + i, 15 * i, 40, 1)
    put(117, 100, 40, 0)
    s.wb(0x02, [0x00])
    s.w(0x03, 0x00)
    s.wb(0x04, low + high)
    s.w(0x01, 0x00)
    s.w(0x05, 0x09)
    s.w(0x2C, 0x10)
    s.w(0x00, 0x0F)
    for v, h in ((2, 300), (9, 300), (12, 300), (13, 1), (27, 300), (30, 191), (30, 192),
                 (30, 300), (31, 0), (40, 339), (41, 0), (42, 0)):
        s.add("to %d %d" % (v, h))
        s.r(0x3E)
    return s


def script_scroll_latch():
    s = Script("""
The scroll registers' shared latch, read off the picture: one byte written
where two belong, the two bytes of one register split by a write to
another, and the horizontal registers keeping their low three bits from
their own high byte.
""")
    rng = random.Random(0x210D)
    s.w(0x00, 0x80)
    s.palette(rng, 0, 32)
    s.vram(0x0000, [rng.randrange(0x10000) for _ in range(0x40 * 8)])
    words = [rng.randrange(0x40) | (rng.randrange(64) << 10) for _ in range(0x400)]
    s.vram(0x4000, words)
    s.w(0x05, 0x00)
    s.w(0x07, 0x40)
    s.w(0x0B, 0x00)
    s.w(0x2C, 0x01)
    s.w(0x00, 0x0F)
    line = 1
    for _ in range(10):
        for _ in range(rng.randrange(1, 5)):
            s.w(rng.choice((0x0D, 0x0D, 0x0E, 0x0E, 0x0F, 0x10, 0x11, 0x14)), rng.randrange(0x100))
        s.add("to %d %d" % (line, H_WRITE))
        line += 1
    return s


def script_frame(pal, overscan, interlace, about):
    def build():
        s = Script(about)
        if pal:
            s.lines.append("config pal")
        rng = random.Random(0xF4A3 + 4 * pal + 2 * overscan + interlace)
        s.w(0x00, 0x80)
        s.palette(rng, 0, 32)
        s.vram(0x0000, [rng.randrange(0x10000) for _ in range(0x40 * 8)])
        s.vram(0x4000, [rng.randrange(0x40) | (rng.randrange(64) << 10) for _ in range(0x400)])
        s.w(0x05, 0x10)
        s.w(0x07, 0x41)
        s.w(0x2C, 0x11)
        s.w(0x33, (overscan << 2) | interlace)
        oam(s, rng, 128, 0, 256)
        s.w(0x01, 0x60)
        s.wb(0x02, [0x23])
        s.w(0x00, 0x0F)
        last = (312 if pal else 262) - 1
        vbl = 240 if overscan else 225
        for frame in range(2):
            for v, h in ((0, 1), (0, 2), (1, 0), (vbl - 1, 339), (vbl, 0), (vbl, 1),
                         (vbl, 9), (vbl, 10), (240, 322), (240, 323), (240, 327),
                         (last, 339)):
                s.add("to %d %d" % (v, h))
                s.add("s")
                s.r(0x3E)
                if (v, h) == (vbl, 9):
                    s.r(0x38)            # moves the OAM address; dot 10 puts it back
                if (v, h) == (vbl, 10):
                    s.r(0x38)
            s.add("dots 1")              # line 0, or the extra line, or dot 340
            s.add("s")
            s.r(0x3F)
        return s
    return build


# name, builder. The `frame_` scripts run for whole frames and belong to
# the ignored test; the rest are a few lines each.
CORPUS = [
    ("vram_port", script_vram_port),
    ("oam_cgram", script_oam_cgram),
    ("status", script_status),
    ("raster", script_raster),
    ("scroll_latch", script_scroll_latch),
    ("mode0_a", script_mode(0, 0xA0, 10, """
Mode 0: four layers of four colours, each with its own eight palettes,
every line under new scroll values, tile sizes, map sizes, enables and
brightness.
""")),
    ("mode0_b", script_mode(0, 0xB0, 10, "Mode 0 again, other numbers.")),
    ("mode1_a", script_mode(1, 0xA1, 10, """
Mode 1: two layers of sixteen colours and one of four, with BG3's
priority bit of $2105 both ways.
""")),
    ("mode1_b", script_mode(1, 0xB1, 10, "Mode 1 again, other numbers.")),
    ("sprite_limits", script_sprite_limits),
    ("sprites_a", script_mode(1, 0x0B1, 10, """
Sprites over mode 1: all 128 of them around the first lines, so that most
lines have more than 32 and more than 34 tiles; every line under a new
$2101 (all eight size pairs, both tables) and sometimes a new first sprite.
""", sprites=128)),
    ("sprites_b", script_mode(0, 0x0B2, 10, """
Sprites over mode 0: 24 of them, so that the limits are mostly not reached.
""", sprites=24)),
    ("sprites_c", script_mode(7, 0x0B3, 6, """
Sprites alone, in a mode whose backgrounds are not built.
""", sprites=40)),
    ("windows_a", script_mode(1, 0x2123, 10, """
The two windows over mode 1 and sprites: every line new edges (sometimes
crossed, sometimes one dot wide), new enables and inversions per layer,
new combining logic and new main-screen masking.
""", sprites=40, windows=True)),
    ("windows_b", script_mode(0, 0x2124, 10, "Windows over mode 0.",
                              sprites=16, windows=True)),
    ("math_a", script_mode(1, 0x2130, 12, """
Colour math over mode 1, sprites and windows: every line a new sub screen,
a new fixed colour, add or subtract, halved or not, per-layer enables, and
the colour window clipping the main screen or preventing the math.
""", sprites=40, windows=True, math=True)),
    ("math_b", script_mode(0, 0x2131, 12, "Colour math over mode 0.",
                           sprites=16, windows=True, math=True)),
    ("frame_ntsc", script_frame(False, False, False, """
Two whole frames at 60 Hz: 262 lines, vertical blank from line 225, the
OAM address reloaded at dot 10 of that line, the field flag, and the short
line 240 of the second field, which has no long dots.
""")),
    ("frame_overscan", script_frame(False, True, False, """
Two whole frames with overscan: 239 lines drawn, blank from line 240.
""")),
    ("frame_interlace", script_frame(False, False, True, """
Two whole frames with interlace on: 263 lines in the field that reads 0.
""")),
    ("frame_pal", script_frame(True, False, True, """
Two whole frames of a 50 Hz machine with interlace on: 312 and 313 lines,
and a line 311 of 341 dots.
""")),
]


def write_corpus(directory):
    os.makedirs(directory, exist_ok=True)
    for name, build in CORPUS:
        text = build().text()
        trace = "\n".join(run(text)) + "\n"
        for ext, body in ((".script", text), (".trace", trace)):
            with open(os.path.join(directory, name + ext), "w", newline="\n") as f:
                f.write(body)


def main(argv):
    if len(argv) == 3 and argv[1] == "corpus":
        write_corpus(argv[2])
    elif len(argv) == 3 and argv[1] == "run":
        with open(argv[2]) as f:
            print("\n".join(run(f.read())))
    elif len(argv) == 4 and argv[1] == "ppm":
        keep = []
        with open(argv[2]) as f:
            run(f.read(), keep)
        height = 1 + max((y for _, y, _ in keep), default=0)
        image = [[0] * 256 for _ in range(height)]
        for x, y, rgb in keep:
            image[y][x] = rgb
        with open(argv[3], "wb") as f:
            f.write(b"P6 256 %d 31\n" % height)
            for row in image:
                for rgb in row:
                    f.write(bytes((rgb & 31, (rgb >> 5) & 31, (rgb >> 10) & 31)))
    else:
        sys.stderr.write(__doc__)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
