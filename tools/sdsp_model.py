#!/usr/bin/env python3
"""A model of the Super Nintendo's S-DSP, one output sample at a time.

Written from public documentation -- Fullsnes ("SNES APU DSP ..." and "SNES
APU Low Level Timings") for the formulas, the SNESdev wiki's "DSP
envelopes" for the rate counter, and anomie's S-DSP document (the
revision with jwdonal's notes) -- and from nothing else: no emulator's
source and no other core's was read. Where those three differ,
docs/snes.md section 3.5 says which is followed here and why. It is a *reading*, and there is no
independent data to hold it to: nobody publishes single-step vectors for
this part. `ip/audio/sdsp/README.md` says what that leaves unproved.

What it is for: `ip/audio/sdsp/rtl/sdsp.v` is held to this model sample for
sample by `tests/ip_sdsp.rs`, which makes the RTL consistent with one
reading written twice. The two were written by the same hand, so a
misreading of the documentation is in both.

The granularity is **one sample**: registers are read when a sample is
computed, the eight voices in order, and what the part does in which of
its 32 steps per sample is not modelled. The header of the RTL lists the
rules; they are the ones below.

  sdsp_model.py selftest        the rate counter's two formulations agree,
                                and other internal checks
  sdsp_model.py rom OUT         write the Gaussian table as a Verilog ROM
  sdsp_model.py corpus OUT      write the committed scenarios with the
                                model's output

The Gaussian table is 512 numbers the part contains, as Fullsnes prints
them. A search for a closed form was made and not kept: a pure Gaussian,
floored or rounded, sampled on and between the entries, over a grid of
scales and widths, matched 28 of the 512 entries at best; one under a
Hann or a Hamming window, 181. So the table is committed as data about
the part and is not generated. That is a search that failed, not a proof
that no formula exists.
"""

import random
import sys

GAUSS = [
    0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000, 0x000,
    0x001, 0x001, 0x001, 0x001, 0x001, 0x001, 0x001, 0x001, 0x001, 0x001, 0x001, 0x002, 0x002, 0x002, 0x002, 0x002,
    0x002, 0x002, 0x003, 0x003, 0x003, 0x003, 0x003, 0x004, 0x004, 0x004, 0x004, 0x004, 0x005, 0x005, 0x005, 0x005,
    0x006, 0x006, 0x006, 0x006, 0x007, 0x007, 0x007, 0x008, 0x008, 0x008, 0x009, 0x009, 0x009, 0x00A, 0x00A, 0x00A,
    0x00B, 0x00B, 0x00B, 0x00C, 0x00C, 0x00D, 0x00D, 0x00E, 0x00E, 0x00F, 0x00F, 0x00F, 0x010, 0x010, 0x011, 0x011,
    0x012, 0x013, 0x013, 0x014, 0x014, 0x015, 0x015, 0x016, 0x017, 0x017, 0x018, 0x018, 0x019, 0x01A, 0x01B, 0x01B,
    0x01C, 0x01D, 0x01D, 0x01E, 0x01F, 0x020, 0x020, 0x021, 0x022, 0x023, 0x024, 0x024, 0x025, 0x026, 0x027, 0x028,
    0x029, 0x02A, 0x02B, 0x02C, 0x02D, 0x02E, 0x02F, 0x030, 0x031, 0x032, 0x033, 0x034, 0x035, 0x036, 0x037, 0x038,
    0x03A, 0x03B, 0x03C, 0x03D, 0x03E, 0x040, 0x041, 0x042, 0x043, 0x045, 0x046, 0x047, 0x049, 0x04A, 0x04C, 0x04D,
    0x04E, 0x050, 0x051, 0x053, 0x054, 0x056, 0x057, 0x059, 0x05A, 0x05C, 0x05E, 0x05F, 0x061, 0x063, 0x064, 0x066,
    0x068, 0x06A, 0x06B, 0x06D, 0x06F, 0x071, 0x073, 0x075, 0x076, 0x078, 0x07A, 0x07C, 0x07E, 0x080, 0x082, 0x084,
    0x086, 0x089, 0x08B, 0x08D, 0x08F, 0x091, 0x093, 0x096, 0x098, 0x09A, 0x09C, 0x09F, 0x0A1, 0x0A3, 0x0A6, 0x0A8,
    0x0AB, 0x0AD, 0x0AF, 0x0B2, 0x0B4, 0x0B7, 0x0BA, 0x0BC, 0x0BF, 0x0C1, 0x0C4, 0x0C7, 0x0C9, 0x0CC, 0x0CF, 0x0D2,
    0x0D4, 0x0D7, 0x0DA, 0x0DD, 0x0E0, 0x0E3, 0x0E6, 0x0E9, 0x0EC, 0x0EF, 0x0F2, 0x0F5, 0x0F8, 0x0FB, 0x0FE, 0x101,
    0x104, 0x107, 0x10B, 0x10E, 0x111, 0x114, 0x118, 0x11B, 0x11E, 0x122, 0x125, 0x129, 0x12C, 0x130, 0x133, 0x137,
    0x13A, 0x13E, 0x141, 0x145, 0x148, 0x14C, 0x150, 0x153, 0x157, 0x15B, 0x15F, 0x162, 0x166, 0x16A, 0x16E, 0x172,
    0x176, 0x17A, 0x17D, 0x181, 0x185, 0x189, 0x18D, 0x191, 0x195, 0x19A, 0x19E, 0x1A2, 0x1A6, 0x1AA, 0x1AE, 0x1B2,
    0x1B7, 0x1BB, 0x1BF, 0x1C3, 0x1C8, 0x1CC, 0x1D0, 0x1D5, 0x1D9, 0x1DD, 0x1E2, 0x1E6, 0x1EB, 0x1EF, 0x1F3, 0x1F8,
    0x1FC, 0x201, 0x205, 0x20A, 0x20F, 0x213, 0x218, 0x21C, 0x221, 0x226, 0x22A, 0x22F, 0x233, 0x238, 0x23D, 0x241,
    0x246, 0x24B, 0x250, 0x254, 0x259, 0x25E, 0x263, 0x267, 0x26C, 0x271, 0x276, 0x27B, 0x280, 0x284, 0x289, 0x28E,
    0x293, 0x298, 0x29D, 0x2A2, 0x2A6, 0x2AB, 0x2B0, 0x2B5, 0x2BA, 0x2BF, 0x2C4, 0x2C9, 0x2CE, 0x2D3, 0x2D8, 0x2DC,
    0x2E1, 0x2E6, 0x2EB, 0x2F0, 0x2F5, 0x2FA, 0x2FF, 0x304, 0x309, 0x30E, 0x313, 0x318, 0x31D, 0x322, 0x326, 0x32B,
    0x330, 0x335, 0x33A, 0x33F, 0x344, 0x349, 0x34E, 0x353, 0x357, 0x35C, 0x361, 0x366, 0x36B, 0x370, 0x374, 0x379,
    0x37E, 0x383, 0x388, 0x38C, 0x391, 0x396, 0x39B, 0x39F, 0x3A4, 0x3A9, 0x3AD, 0x3B2, 0x3B7, 0x3BB, 0x3C0, 0x3C5,
    0x3C9, 0x3CE, 0x3D2, 0x3D7, 0x3DC, 0x3E0, 0x3E5, 0x3E9, 0x3ED, 0x3F2, 0x3F6, 0x3FB, 0x3FF, 0x403, 0x408, 0x40C,
    0x410, 0x415, 0x419, 0x41D, 0x421, 0x425, 0x42A, 0x42E, 0x432, 0x436, 0x43A, 0x43E, 0x442, 0x446, 0x44A, 0x44E,
    0x452, 0x455, 0x459, 0x45D, 0x461, 0x465, 0x468, 0x46C, 0x470, 0x473, 0x477, 0x47A, 0x47E, 0x481, 0x485, 0x488,
    0x48C, 0x48F, 0x492, 0x496, 0x499, 0x49C, 0x49F, 0x4A2, 0x4A6, 0x4A9, 0x4AC, 0x4AF, 0x4B2, 0x4B5, 0x4B7, 0x4BA,
    0x4BD, 0x4C0, 0x4C3, 0x4C5, 0x4C8, 0x4CB, 0x4CD, 0x4D0, 0x4D2, 0x4D5, 0x4D7, 0x4D9, 0x4DC, 0x4DE, 0x4E0, 0x4E3,
    0x4E5, 0x4E7, 0x4E9, 0x4EB, 0x4ED, 0x4EF, 0x4F1, 0x4F3, 0x4F5, 0x4F6, 0x4F8, 0x4FA, 0x4FB, 0x4FD, 0x4FF, 0x500,
    0x502, 0x503, 0x504, 0x506, 0x507, 0x508, 0x50A, 0x50B, 0x50C, 0x50D, 0x50E, 0x50F, 0x510, 0x511, 0x511, 0x512,
    0x513, 0x514, 0x514, 0x515, 0x516, 0x516, 0x517, 0x517, 0x517, 0x518, 0x518, 0x518, 0x518, 0x518, 0x519, 0x519,
]
assert len(GAUSS) == 512

# Samples between two steps of an envelope or of the noise generator, by
# five-bit rate; rate zero never steps.
PERIOD = [
    0, 2048, 1536, 1280, 1024, 768, 640, 512,
    384, 320, 256, 192, 160, 128, 96, 80,
    64, 48, 40, 32, 24, 20, 16, 12,
    10, 8, 6, 5, 4, 3, 2, 1,
]
# What is added to the shared counter before it is taken modulo the
# period: by rate modulo three.
OFFSET = [536, 0, 1040]
COUNTER_WRAP = 0x77FF  # the counter runs 0, $77FF, $77FE ... 1, 0

ATTACK, DECAY, SUSTAIN, RELEASE = 0, 1, 2, 3


def clamp16(x):
    return -0x8000 if x < -0x8000 else 0x7FFF if x > 0x7FFF else x


def wrap16(x):
    x &= 0xFFFF
    return x - 0x10000 if x & 0x8000 else x


def sext(x, bits):
    x &= (1 << bits) - 1
    return x - (1 << bits) if x & (1 << (bits - 1)) else x


def fires(counter, rate):
    """Whether a step at `rate` is due at this value of the counter."""
    if rate == 0:
        return False
    return (counter + OFFSET[rate % 3]) % PERIOD[rate] == 0


def fires_hw(counter, rate):
    """The same, the way the RTL works it out: the counter's low bits
    and its residues modulo three and five, with no division."""
    if rate == 0:
        return False
    c3, c5 = counter % 3, counter % 5
    kind, k = rate % 3, rate // 3
    if rate == 31:  # every sample: the table's last step is 4, 3, 2, 1
        return True
    if kind == 1:  # a power of two: 2048 down to 4
        return counter & ((1 << (11 - k)) - 1) == 0
    if kind == 2:  # three times a power of two: 1536 down to 3
        return (counter + 0x10) & ((1 << (9 - k)) - 1) == 0 and c3 == 1
    if rate == 30:  # the one period that is not five times a power: 2
        return counter & 1 == 0
    # five times a power of two: 1280 down to 5
    return (counter + 0x18) & ((1 << (9 - k)) - 1) == 0 and c5 == 4


class Voice:
    def __init__(self):
        self.addr = 0  # the block being decoded
        self.first = True  # `addr` is a start address: do not step past it
        self.cnt = 16  # nibbles decoded of the block; 16 is "none left"
        self.hdr = 0
        self.byte = 0
        self.frac = 0  # twelve fraction bits of the position
        self.gpos = 0  # the position's place in its group of four samples
        self.need = 4  # samples to decode before the next output
        self.taps = [0, 0, 0, 0]  # oldest first
        self.env = 0
        self.hidden = 0  # the envelope's last computed value, before limiting
        self.state = RELEASE
        self.kd = 0  # the five silent samples after a key on, counted down


class Dsp:
    """The registers, the eight voices and a 64 KiB memory."""

    def __init__(self, ram=None):
        self.ram = ram if ram is not None else bytearray(0x10000)
        self.regs = [0] * 128
        self.flg = 0xE0
        self.kon_pend = 0
        self.kon_now = 0
        self.koff_now = 0
        self.endx = 0
        self.poll = False
        self.counter = 0
        self.lfsr = 0x4000
        self.voices = [Voice() for _ in range(8)]
        self.echo_idx = 0
        self.echo_max = 0
        self.esa = 0  # ESA as it was read in the sample before
        self.fir = [(0, 0)] * 8  # oldest first

    # -- the register port ------------------------------------------------

    def write(self, reg, value):
        reg &= 0x7F
        value &= 0xFF
        self.regs[reg] = value
        if reg == 0x4C:
            self.kon_pend = value
        elif reg == 0x6C:
            self.flg = value
        elif reg == 0x7C:
            self.endx = 0

    def read(self, reg):
        reg &= 0x7F
        return self.endx if reg == 0x7C else self.regs[reg]

    # -- memory -----------------------------------------------------------

    def ram16(self, addr):
        return self.ram[addr & 0xFFFF] | (self.ram[(addr + 1) & 0xFFFF] << 8)

    # -- one sample -------------------------------------------------------

    def tick(self):
        r = self.regs
        self.counter = COUNTER_WRAP if self.counter == 0 else self.counter - 1
        # Key on and key off are looked at on every second sample.
        self.poll = not self.poll
        if self.poll:
            self.kon_now = self.kon_pend
            self.kon_pend = 0
            self.koff_now = r[0x5C]
        else:
            self.kon_now = 0
            self.koff_now = 0
        if fires(self.counter, self.flg & 0x1F):
            bit = (self.lfsr ^ (self.lfsr >> 1)) & 1
            self.lfsr = (self.lfsr >> 1) | (bit << 14)
        noise = sext(self.lfsr, 15)

        main = [0, 0]
        echo = [0, 0]
        prev_out = 0
        for v in range(8):
            out = self.voice(v, noise, prev_out)
            prev_out = out
            for ch in range(2):
                p = (out * sext(r[(v << 4) | ch], 8)) >> 6
                main[ch] = clamp16(main[ch] + p)
                if (r[0x4D] >> v) & 1:
                    echo[ch] = clamp16(echo[ch] + p)

        fir = self.echo(echo)
        result = []
        for ch in range(2):
            a = wrap16((main[ch] * sext(r[0x0C + (ch << 4)], 8)) >> 7)
            b = wrap16((fir[ch] * sext(r[0x2C + (ch << 4)], 8)) >> 7)
            result.append(0 if self.flg & 0x40 else clamp16(a + b))
        return result[0], result[1]

    def voice(self, v, noise, prev_out):
        r = self.regs
        vc = self.voices[v]
        base = v << 4
        pitch = (r[base | 2] | (r[base | 3] << 8)) & 0x3FFF
        bit = 1 << v
        playing = vc.kd == 0

        out = 0
        if playing:
            for _ in range(vc.need):
                self.decode(v)
            i = (vc.frac >> 4) & 0xFF
            t = vc.taps
            out = (GAUSS[255 - i] * t[0]) >> 10
            out = wrap16(out + ((GAUSS[511 - i] * t[1]) >> 10))
            out = wrap16(out + ((GAUSS[256 + i] * t[2]) >> 10))
            out = clamp16(out + ((GAUSS[i] * t[3]) >> 10))
            out >>= 1
            if r[0x3D] & bit:
                out = noise
            out = (out * vc.env) >> 11
        r[base | 8] = vc.env >> 4
        r[base | 9] = (out >> 7) & 0xFF

        # Soft reset on every sample; key off and then key on at a poll.
        if self.flg & 0x80:
            vc.state = RELEASE
            vc.env = 0
        if self.koff_now & bit:
            vc.state = RELEASE
        if self.kon_now & bit:
            vc.kd = 5
            vc.env = 0
            vc.hidden = 0
            vc.state = ATTACK
            vc.first = True
            vc.cnt = 16
            vc.frac = 0
            vc.gpos = 0
            vc.need = 4
            self.endx &= ~bit
        elif not playing:
            # One of the five silent samples. The start address is read
            # in the first, and the envelope begins to move in the last.
            if vc.kd == 5:
                vc.addr = self.ram16((r[0x5D] << 8) + (r[base | 4] << 2))
            vc.kd -= 1
            if vc.kd == 0:
                self.envelope(v)
        else:
            self.envelope(v)
            step = pitch
            if r[0x2D] & bit and not r[0x3D] & bit and v > 0:
                step = pitch + (((prev_out >> 4) * pitch) >> 10)
            idx = min(((vc.gpos << 12) | vc.frac) + step, 0x7FFF)
            vc.need = (idx >> 12) - vc.gpos
            vc.gpos = (idx >> 12) & 3
            vc.frac = idx & 0xFFF
        return out

    def decode(self, v):
        """One more sample of the voice's BRR stream into its taps."""
        r = self.regs
        vc = self.voices[v]
        if vc.first or vc.cnt == 16:
            if vc.first:
                pass
            elif vc.hdr & 1:
                vc.addr = self.ram16((r[0x5D] << 8) + (r[(v << 4) | 4] << 2) + 2)
            else:
                vc.addr = (vc.addr + 9) & 0xFFFF
            vc.first = False
            vc.hdr = self.ram[vc.addr]
            vc.cnt = 0
            if vc.hdr & 1:
                self.endx |= 1 << v
                if vc.hdr & 3 == 1:
                    vc.state = RELEASE
                    vc.env = 0
        if vc.cnt & 1 == 0:
            vc.byte = self.ram[(vc.addr + 1 + (vc.cnt >> 1)) & 0xFFFF]
            nibble = vc.byte >> 4
        else:
            nibble = vc.byte & 15
        nibble = sext(nibble, 4)
        shift = vc.hdr >> 4
        if shift <= 12:
            s = (nibble << shift) >> 1
        else:
            s = -2048 if nibble < 0 else 0
        old, older = vc.taps[3], vc.taps[2]
        filt = (vc.hdr >> 2) & 3
        if filt == 1:
            s += old + ((-old) >> 4)
        elif filt == 2:
            s += 2 * old + ((-3 * old) >> 5) - older + (older >> 4)
        elif filt == 3:
            s += 2 * old + ((-13 * old) >> 6) - older + ((3 * older) >> 4)
        s = sext(clamp16(s), 15)
        vc.taps = vc.taps[1:] + [s]
        vc.cnt += 1

    def envelope(self, v):
        r = self.regs
        vc = self.voices[v]
        base = v << 4
        adsr1, adsr2, gain = r[base | 5], r[base | 6], r[base | 7]
        env = vc.env
        if vc.state == RELEASE:
            vc.env = max(env - 8, 0)
            vc.hidden = vc.env
            return
        exp = env - (((env - 1) >> 8) + 1)
        always = False
        if adsr1 & 0x80:
            level = adsr2 >> 5
            if vc.state == ATTACK:
                rate = (adsr1 & 15) * 2 + 1
                new = env + (1024 if rate == 31 else 32)
            elif vc.state == DECAY:
                rate = ((adsr1 >> 4) & 7) * 2 + 16
                new = exp
            else:
                rate = adsr2 & 31
                new = exp
        else:
            level = gain >> 5
            rate = gain & 31
            mode = (gain >> 5) & 3
            if not gain & 0x80:
                always = True
                new = (gain & 0x7F) << 4
            elif mode == 0:
                new = env - 32
            elif mode == 1:
                new = exp
            elif mode == 2:
                new = env + 32
            else:
                # Bent: by the value computed the sample before, not by
                # the envelope itself.
                new = env + (32 if vc.hidden < 0x600 else 8)
        # The four uses of the computed value, in the order given; only
        # the first waits for the rate counter.
        if always or fires(self.counter, rate):
            env = min(max(new, 0), 0x7FF)
        if vc.state == DECAY and env >> 8 == level:
            vc.state = SUSTAIN
        if vc.state == ATTACK and (new > 0x7FF or new < 0):
            vc.state = DECAY
        vc.hidden = new & 0xFFF
        vc.env = env

    def echo(self, echo_in):
        r = self.regs
        addr = ((self.esa << 8) + (self.echo_idx << 2)) & 0xFFFF
        left = sext(self.ram16(addr), 16) >> 1
        right = sext(self.ram16(addr + 2), 16) >> 1
        self.fir = self.fir[1:] + [(left, right)]
        out = []
        for ch in range(2):
            acc = 0
            for k in range(8):
                p = (self.fir[k][ch] * sext(r[(k << 4) | 0x0F], 8)) >> 6
                acc = wrap16(acc + p) if k < 7 else clamp16(acc + p)
            out.append(acc & ~1)
        if not self.flg & 0x20:
            for ch in range(2):
                fb = wrap16((out[ch] * sext(r[0x0D], 8)) >> 7)
                w = clamp16(echo_in[ch] + fb) & 0xFFFE
                a = (addr + 2 * ch) & 0xFFFF
                self.ram[a] = w & 0xFF
                self.ram[(a + 1) & 0xFFFF] = w >> 8
        self.esa = r[0x6D]
        if self.echo_idx == 0:
            self.echo_max = (r[0x7D] & 15) << 9
        self.echo_idx += 1
        if self.echo_idx >= self.echo_max:
            self.echo_idx = 0
        return out


# ---------------------------------------------------------------------------
# Self-checks
# ---------------------------------------------------------------------------


def selftest():
    for rate in range(32):
        for counter in range(COUNTER_WRAP + 1):
            assert fires(counter, rate) == fires_hw(counter, rate), (rate, counter)
        if rate:
            hits = sum(fires(c, rate) for c in range(COUNTER_WRAP + 1))
            assert hits * PERIOD[rate] == COUNTER_WRAP + 1, rate
    print("the rate counter's two formulations agree for every rate and count")


# ---------------------------------------------------------------------------
# The Gaussian table as a ROM
# ---------------------------------------------------------------------------


def rom(out):
    with open(out, "w", encoding="utf-8", newline="\n") as f:
        f.write(
            "// sdsp_gauss — the S-DSP's Gaussian interpolation table: 512 entries\n"
            "// of eleven bits, read a clock after the address.\n"
            "//\n"
            "// These are numbers the part contains, as Fullsnes prints them. No\n"
            "// closed form was found that reproduces them (see\n"
            "// tools/sdsp_model.py), so they are committed as data.\n"
            "// Generated by `tools/sdsp_model.py rom`; do not edit.\n"
            "module sdsp_gauss (\n"
            "    input  wire        clk,\n"
            "    input  wire [8:0]  addr,\n"
            "    output reg  [10:0] data\n"
            ");\n"
            "    always @(posedge clk) begin\n"
            "        case (addr)\n"
        )
        for i, g in enumerate(GAUSS):
            f.write("            9'h%03X: data <= 11'h%03X;\n" % (i, g))
        f.write("            default: data <= 11'h000;\n        endcase\n    end\nendmodule\n")
    print("wrote", out)


# ---------------------------------------------------------------------------
# The committed scenarios
# ---------------------------------------------------------------------------


def brr_block(rng, shift, filt, flags, nibbles=None):
    if nibbles is None:
        nibbles = [rng.randrange(16) for _ in range(16)]
    out = [(shift << 4) | (filt << 2) | flags]
    for i in range(0, 16, 2):
        out.append((nibbles[i] << 4) | nibbles[i + 1])
    return out


class Scenario:
    """A memory image, register writes at chosen samples, and a length."""

    def __init__(self, name, samples):
        self.name = name
        self.samples = samples
        self.ram = {}
        self.writes = []  # (sample, reg, value)

    def put(self, addr, data):
        for i, b in enumerate(data):
            self.ram[(addr + i) & 0xFFFF] = b

    def w(self, sample, reg, value):
        self.writes.append((sample, reg, value & 0xFF))

    def sample_dir(self, n, start, loop):
        self.put(0x0200 + 4 * n, [start & 0xFF, start >> 8, loop & 0xFF, loop >> 8])

    def common(self, mvol=0x7F):
        """The directory at $0200, master volume, no mute, echo writes off."""
        self.w(0, 0x5D, 0x02)
        self.w(0, 0x0C, mvol)
        self.w(0, 0x1C, mvol)
        self.w(0, 0x6C, 0x20)

    def voice(self, sample, v, srcn, pitch, voll, volr, adsr1=0, adsr2=0, gain=0x7F):
        b = v << 4
        self.w(sample, b | 0, voll)
        self.w(sample, b | 1, volr)
        self.w(sample, b | 2, pitch & 0xFF)
        self.w(sample, b | 3, pitch >> 8)
        self.w(sample, b | 4, srcn)
        self.w(sample, b | 5, adsr1)
        self.w(sample, b | 6, adsr2)
        self.w(sample, b | 7, gain)

    def run(self):
        ram = bytearray(0x10000)
        for a, b in self.ram.items():
            ram[a] = b
        dsp = Dsp(ram)
        by_sample = {}
        for s, reg, value in self.writes:
            by_sample.setdefault(s, []).append((reg, value))
        out = []
        for n in range(self.samples):
            for reg, value in by_sample.get(n, []):
                dsp.write(reg, value)
            out.append(dsp.tick())
        final = [(reg, dsp.read(reg)) for reg in range(128) if reg & 15 in (8, 9) or reg == 0x7C]
        return out, final, dsp


def looped_sample(sc, rng, addr, blocks, filters, shifts, loop_block=0):
    """Random BRR blocks at `addr`, the last looping back; first is filter 0."""
    data = []
    for i in range(blocks):
        filt = 0 if i == 0 else rng.choice(filters)
        flags = 3 if i == blocks - 1 else 0
        data += brr_block(rng, rng.choice(shifts), filt, flags)
    sc.put(addr, data)
    return addr + 9 * loop_block


def scenarios():
    """The committed scenarios. Those whose names start `long ` are the
    same subjects over thousands of samples -- the slow rates need them --
    and are run by an ignored test; the rest are the gate's."""
    rng = random.Random(0x53445350)
    out = []

    # -- stage 1: BRR decoding and one voice ------------------------------
    sc = Scenario("brr one voice, filter 0, direct gain", 200)
    sc.common()
    loop = looped_sample(sc, rng, 0x1000, 4, [0], [8, 9, 10, 11, 12])
    sc.sample_dir(0, 0x1000, loop)
    sc.voice(0, 0, 0, 0x1000, 0x7F, 0x40)
    sc.w(1, 0x4C, 0x01)
    out.append(sc)

    sc = Scenario("brr all four filters, looping into the second block", 400)
    sc.common()
    loop = looped_sample(sc, rng, 0x1000, 9, [1, 2, 3], [4, 6, 8, 9, 10], loop_block=1)
    sc.sample_dir(3, 0x1000, loop)
    sc.voice(0, 0, 3, 0x1000, 0x60, -0x60)
    sc.w(1, 0x4C, 0x01)
    out.append(sc)

    sc = Scenario("brr shifts 0 and 13 to 15, and the filters driven to their clamps", 240)
    sc.common()
    data = []
    data += brr_block(rng, 12, 0, 0, [7] * 16)
    data += brr_block(rng, 12, 2, 0, [7] * 16)  # rises until it clamps
    data += brr_block(rng, 12, 3, 0, [8] * 16)
    data += brr_block(rng, 12, 2, 0, [8] * 16)  # and the other way
    data += brr_block(rng, 13, 0, 0)
    data += brr_block(rng, 14, 1, 0)
    data += brr_block(rng, 15, 2, 0)
    data += brr_block(rng, 0, 3, 0)
    data += brr_block(rng, 12, 0, 0, [8] * 16)
    data += brr_block(rng, 12, 1, 3)
    sc.put(0x2000, data)
    sc.sample_dir(1, 0x2000, 0x2000)
    sc.voice(0, 0, 1, 0x1000, 0x7F, 0x7F)
    sc.w(1, 0x4C, 0x01)
    out.append(sc)

    sc = Scenario("brr end without loop: the voice is silenced and ENDX is set", 100)
    sc.common()
    data = brr_block(rng, 10, 0, 0) + brr_block(rng, 10, 1, 0) + brr_block(rng, 10, 1, 1)
    sc.put(0x3000, data)
    sc.sample_dir(0, 0x3000, 0x3000)
    sc.voice(0, 0, 0, 0x1000, 0x7F, 0x7F)
    sc.w(1, 0x4C, 0x01)
    out.append(sc)

    # -- stage 2: envelopes ------------------------------------------------
    def adsr(name, samples, slow, off1, off2):
        sc = Scenario(name, samples)
        sc.common(mvol=0x40)
        for n in range(4):
            loop = looped_sample(sc, rng, 0x1000 + 0x100 * n, 3, [0, 1], [9, 10])
            sc.sample_dir(n, 0x1000 + 0x100 * n, loop)
        a = [0x0F, 0x0E, 0x0C, 0x0A] if slow else [0x0F, 0x0F, 0x0E, 0x0D]
        d = [7, 5, 2, 0] if slow else [7, 6, 5, 7]
        r = [0x1C, 0x18, 0x1F, 0x00] if slow else [0x1F, 0x1E, 0x1D, 0x1B]
        level = [3, 6, 0, 7]
        pitch = [0x1000, 0x1000, 0x0800, 0x2000]
        vol = [(0x40, 0x40), (0x40, 0x20), (0x20, 0x40), (0x30, 0x30)]
        for v in range(4):
            sc.voice(0, v, v, pitch[v], vol[v][0], vol[v][1],
                     adsr1=0x80 | a[v] | (d[v] << 4), adsr2=(level[v] << 5) | r[v])
        sc.w(2, 0x4C, 0x0F)
        sc.w(off1, 0x5C, 0x05)
        sc.w(off2, 0x5C, 0x0F)
        return sc

    out.append(adsr("adsr: four voices, attack decay sustain, then key off", 800, False, 500, 620))
    out.append(adsr("long adsr: four voices at slower rates", 4000, True, 3000, 3400))

    def gain(name, samples, fast, t1, t2, t3):
        sc = Scenario(name, samples)
        sc.common(mvol=0x40)
        for n in range(5):
            loop = looped_sample(sc, rng, 0x1000 + 0x100 * n, 2, [0], [10, 11])
            sc.sample_dir(n, 0x1000 + 0x100 * n, loop)
        # The bent rise at a rate that steps every second sample: near
        # $600 the value it is judged by alternates between the two
        # sides, and which increment is taken turns on the sample.
        up = (0x1D, 0x1E) if fast else (0x1A, 0x1B)
        down = (0x1F, 0x1E, 0x1D) if fast else (0x1C, 0x1D, 0x16)
        sc.voice(0, 0, 0, 0x1000, 0x30, 0x30, gain=0x55)
        sc.voice(0, 1, 1, 0x1000, 0x30, 0x30, gain=0x80 | (2 << 5) | up[0])  # linear up
        sc.voice(0, 2, 2, 0x1000, 0x30, 0x30, gain=0x80 | (3 << 5) | up[1])  # bent up
        sc.voice(0, 3, 3, 0x1000, 0x30, 0x30, gain=0x7F)
        sc.voice(0, 4, 4, 0x1000, 0x30, 0x30, gain=0x7F)
        sc.w(2, 0x4C, 0x1F)
        sc.w(t1, 0x37, 0x80 | (0 << 5) | down[0])  # voice 3: linear down
        sc.w(t1, 0x47, 0x80 | (1 << 5) | down[1])  # voice 4: exponential down
        sc.w(t2, 0x17, 0x80 | (1 << 5) | down[2])  # voice 1: exponential down
        sc.w(t3, 0x05, 0x80 | (0x0F if fast else 0x0B) | (3 << 4))  # voice 0: to ADSR in flight
        sc.w(t3, 0x06, (2 << 5) | (0x1C if fast else 0x14))
        return sc

    out.append(gain("gain: direct, and the four custom modes", 700, True, 200, 350, 500))

    # A voice in decay whose envelope is put *below* its sustain level's
    # band: decay ends when the top three bits equal the level, so it
    # never ends here, and the voice falls at the decay rate to nothing.
    sc = Scenario("adsr: decay with the envelope already below the sustain level", 260)
    sc.common(mvol=0x40)
    loop = looped_sample(sc, rng, 0x1000, 2, [0], [11])
    sc.sample_dir(0, 0x1000, loop)
    # Level 0 and the slowest decay: the voice is still in decay, near
    # the top, when its envelope is taken away from under it.
    sc.voice(0, 0, 0, 0x1000, 0x40, 0x40, adsr1=0x8F | (0 << 4), adsr2=(0 << 5) | 0x00)
    sc.w(2, 0x4C, 0x01)
    sc.w(40, 0x07, 0x10)  # direct gain: the envelope is $100
    sc.w(40, 0x05, 0x0F | (7 << 4))
    sc.w(60, 0x06, (3 << 5) | 0x12)  # level 3, a slow sustain
    sc.w(60, 0x05, 0x8F | (5 << 4))  # ADSR again, a faster decay
    out.append(sc)
    out.append(gain("long gain: the same at slower rates", 3000, False, 900, 1500, 2000))

    sc = Scenario("long rates: eight attacks, eight decays and eight sustains, the slowest included", 9000)
    sc.common(mvol=0x40)
    loop = looped_sample(sc, rng, 0x1000, 2, [0], [11])
    sc.sample_dir(0, 0x1000, loop)
    rates = [0x0D, 0x0B, 0x09, 0x08, 0x06, 0x04, 0x02, 0x00]
    for v in range(8):
        sc.voice(0, v, 0, 0x1000, 0x10, 0x10, adsr1=0x80 | rates[v] | (v << 4), adsr2=(5 << 5) | (0x1F - 2 * v))
    sc.w(2, 0x4C, 0xFF)
    out.append(sc)

    # -- stage 3: Gaussian interpolation at every fraction -----------------
    sc = Scenario("pitch: fractions, the fastest, stopped, and changed in flight", 560)
    sc.common()
    loop = looped_sample(sc, rng, 0x1000, 6, [0, 1, 2], [9, 10, 11])
    sc.sample_dir(0, 0x1000, loop)
    sc.voice(0, 0, 0, 0x0123, 0x7F, 0x7F)
    sc.w(1, 0x4C, 0x01)
    for n, pitch in ((150, 0x0FFF), (225, 0x1555), (300, 0x3FFF), (375, 0x0000), (425, 0x0001), (475, 0x2ABC)):
        sc.w(n, 0x02, pitch & 0xFF)
        sc.w(n, 0x03, pitch >> 8)
    out.append(sc)

    # Three of the most negative sample with the fraction near zero: the
    # table's three largest entries sum to more than their share, and the
    # second addition wraps. The pitch is a hair over one sample a
    # sample, so the fraction creeps up from zero through the run.
    sc = Scenario("gauss overflow: a run of the most negative sample, the fraction creeping", 150)
    sc.common()
    data = brr_block(rng, 12, 0, 0, [8] * 16) + brr_block(rng, 12, 0, 0, [8] * 16)
    data += brr_block(rng, 12, 0, 0, [8] * 16) + brr_block(rng, 12, 0, 0, [7, 7, 8, 8] * 4)
    data += brr_block(rng, 12, 0, 3, [8] * 8 + [7] * 8)
    sc.put(0x1000, data)
    sc.sample_dir(0, 0x1000, 0x1000)
    sc.voice(0, 0, 0, 0x1008, 0x7F, 0x7F)
    sc.w(1, 0x4C, 0x01)
    out.append(sc)

    # -- mixing, key on and off, the flags ---------------------------------
    sc = Scenario("eight voices loud enough to clamp, volumes of both signs", 260)
    sc.common()
    for n in range(8):
        loop = looped_sample(sc, rng, 0x1000 + 0x100 * n, 3, [0, 1, 2, 3], [11, 12])
        sc.sample_dir(n, 0x1000 + 0x100 * n, loop)
        sc.voice(0, n, n, 0x0800 + 0x333 * n, 0x7F if n & 1 else -0x80, 0x7F if n & 2 else -0x7F)
    sc.w(1, 0x4C, 0xFF)
    sc.w(150, 0x0C, 0x80)
    sc.w(150, 0x1C, 0x20)
    sc.w(200, 0x6C, 0x60)  # mute
    sc.w(225, 0x6C, 0x20)
    out.append(sc)

    sc = Scenario("key on and off: the polling, a key on again in flight, soft reset", 520)
    sc.common()
    for n in range(3):
        loop = looped_sample(sc, rng, 0x1000 + 0x100 * n, 3, [0, 1], [10, 11])
        sc.sample_dir(n, 0x1000 + 0x100 * n, loop)
        sc.voice(0, n, n, 0x1000, 0x40, 0x40, adsr1=0x8F, adsr2=0xE0)
    sc.w(1, 0x4C, 0x01)  # written on an odd sample and on an even one
    sc.w(2, 0x4C, 0x02)
    sc.w(60, 0x4C, 0x04)
    sc.w(60, 0x4C, 0x01)  # the second write replaces the first
    sc.w(120, 0x5C, 0x02)
    sc.w(160, 0x5C, 0x00)
    sc.w(161, 0x4C, 0x02)
    sc.w(230, 0x5C, 0x01)  # key on under a key off
    sc.w(231, 0x4C, 0x01)
    sc.w(290, 0x5C, 0x00)
    sc.w(291, 0x4C, 0x07)
    sc.w(330, 0x5C, 0x04)  # key off and key on at one poll, the key off
    sc.w(330, 0x4C, 0x04)  # lifted before the next: the voice plays
    sc.w(331, 0x5C, 0x00)
    sc.w(400, 0x6C, 0xA0)  # soft reset
    sc.w(440, 0x6C, 0x20)
    sc.w(441, 0x4C, 0x04)
    sc.w(480, 0x7C, 0x00)  # any write clears ENDX
    out.append(sc)

    # -- stage 4: noise and pitch modulation -------------------------------
    def noise(name, samples, changes, last):
        sc = Scenario(name, samples)
        sc.common(mvol=0x40)
        loop = looped_sample(sc, rng, 0x1000, 2, [0], [10])
        sc.sample_dir(0, 0x1000, loop)
        sc.voice(0, 0, 0, 0x1000, 0x40, 0x40, adsr1=0x8D, adsr2=0xE0)
        sc.voice(0, 1, 0, 0x1000, 0x20, -0x20)
        sc.w(0, 0x3D, 0x03)
        sc.w(0, 0x6C, 0x20 | 0x1F)
        sc.w(1, 0x4C, 0x03)
        for n, rate in changes:
            sc.w(n, 0x6C, 0x20 | rate)
        sc.w(last, 0x3D, 0x01)
        return sc

    out.append(noise("noise at several rates, through an envelope", 520,
                     ((80, 0x1E), (160, 0x1D), (240, 0x1C), (320, 0x1A), (400, 0x18)), 470))
    out.append(noise("long noise at slower rates", 2500,
                     ((300, 0x1E), (600, 0x1D), (900, 0x18), (1300, 0x11), (1700, 0x0C), (2100, 0x00)), 2300))

    def pmod(name, samples, t1, t2):
        sc = Scenario(name, samples)
        sc.common(mvol=0x40)
        for n in range(3):
            loop = looped_sample(sc, rng, 0x1000 + 0x100 * n, 4, [0, 1], [11, 12])
            sc.sample_dir(n, 0x1000 + 0x100 * n, loop)
        sc.voice(0, 0, 0, 0x0040 if samples > 1000 else 0x0200, 0x00, 0x00)  # the modulator, unheard
        sc.voice(0, 1, 1, 0x1000, 0x40, 0x40)
        sc.voice(0, 2, 2, 0x3000, 0x40, -0x40)  # fast enough to reach the limit
        sc.w(0, 0x2D, 0x07)  # bit 0 does nothing
        sc.w(1, 0x4C, 0x07)
        sc.w(t1, 0x2D, 0x04)
        sc.w(t2, 0x07, 0x20)
        return sc

    out.append(pmod("pitch modulation by the voice before", 450, 250, 350))

    sc = Scenario("pitch modulation leaves a noise voice alone, and a step past the limit", 300)
    sc.common(mvol=0x40)
    for n in range(3):
        loop = looped_sample(sc, rng, 0x1000 + 0x100 * n, 4, [0, 1], [12])
        sc.sample_dir(n, 0x1000 + 0x100 * n, loop)
    sc.voice(0, 0, 0, 0x0300, 0x00, 0x00)
    sc.voice(0, 1, 1, 0x3FFF, 0x40, 0x40)  # twice the fastest when the modulator is high
    sc.voice(0, 2, 2, 0x2000, 0x40, -0x40, adsr1=0x8F, adsr2=0xE0)
    sc.w(0, 0x2D, 0x06)
    sc.w(0, 0x3D, 0x04)  # voice 2 is noise: its BRR position must not be modulated
    sc.w(0, 0x6C, 0x20 | 0x1D)
    sc.w(1, 0x4C, 0x07)
    sc.w(150, 0x3D, 0x00)  # and now it is not, and where it is shows
    out.append(sc)
    out.append(pmod("long pitch modulation by a slow voice", 1500, 800, 1100))

    # -- stage 5: the echo -------------------------------------------------
    sc = Scenario("echo: a 512-sample buffer, feedback, two filters, then moved and frozen", 1400)
    sc.common()
    loop = looped_sample(sc, rng, 0x1000, 5, [0, 1, 2], [10, 11])
    sc.sample_dir(0, 0x1000, loop)
    loop = looped_sample(sc, rng, 0x1100, 3, [0, 1], [11])
    sc.sample_dir(1, 0x1100, loop)
    sc.voice(0, 0, 0, 0x0C00, 0x50, 0x30, adsr1=0x8F, adsr2=0xF2)
    sc.voice(0, 1, 1, 0x1400, 0x30, -0x50)  # heard, and not sent to the echo
    sc.w(0, 0x6D, 0x40)  # the buffer at $4000
    sc.w(0, 0x7D, 0x01)  # 512 entries
    sc.w(0, 0x4D, 0x01)
    sc.w(0, 0x0D, 0x50)
    sc.w(0, 0x2C, 0x60)
    sc.w(0, 0x3C, -0x60)
    sc.w(0, 0x0F, 0x7F)  # the oldest tap alone
    sc.w(2, 0x6C, 0x00)  # echo writes on
    sc.w(3, 0x4C, 0x03)
    for k, c in enumerate((0xFF, 0x08, 0x17, 0x24, 0x24, 0x17, 0x08, 0xFF)):
        sc.w(600, (k << 4) | 0x0F, c)  # the low-pass Fullsnes quotes from the manual
    sc.w(800, 0x6D, 0x60)  # the buffer moved: one sample late
    sc.w(900, 0x7D, 0x02)  # a longer buffer, taken only at the next lap
    sc.w(1100, 0x6C, 0x20)  # writes off: the buffer repeats
    sc.w(1250, 0x5C, 0x03)  # the voices stop; the echo goes on
    out.append(sc)

    sc = Scenario("echo: a one-entry buffer and a filter that overflows", 400)
    sc.common()
    loop = looped_sample(sc, rng, 0x1000, 4, [0, 1, 2, 3], [11, 12])
    sc.sample_dir(0, 0x1000, loop)
    sc.voice(0, 0, 0, 0x1000, 0x7F, -0x80)
    sc.w(0, 0x6D, 0x50)
    sc.w(0, 0x7D, 0x00)  # four bytes
    sc.w(0, 0x4D, 0x01)
    sc.w(0, 0x0D, 0x7F)
    sc.w(0, 0x2C, 0x7F)
    sc.w(0, 0x3C, 0x80)
    for k in range(8):
        sc.w(0, (k << 4) | 0x0F, 0x7F if k != 3 else 0x80)
    sc.w(0, 0x6C, 0x00)
    sc.w(1, 0x4C, 0x01)
    sc.w(200, 0x0D, 0x80)
    sc.w(250, 0x6C, 0x20)  # writes off: the one entry stays as it is
    sc.w(280, 0x6C, 0x00)
    sc.w(300, 0x7D, 0x0F)  # the longest, from $FF00: it wraps past $FFFF
    sc.w(300, 0x6D, 0xFF)
    out.append(sc)

    return out


def corpus(path):
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(
            "# Scenarios for ip/audio/sdsp, with what tools/sdsp_model.py says the\n"
            "# output is. Generated by `tools/sdsp_model.py corpus`; do not edit.\n"
            "#\n"
            "#   scenario NAME\n"
            "#   m ADDR BYTE...        memory before the first sample, hexadecimal\n"
            "#   w SAMPLE REG VALUE    a register write before that sample (decimal,\n"
            "#                         then two hexadecimal bytes), in file order\n"
            "#   run N                 N samples follow, one per line: left right\n"
            "#   r REG VALUE           what the register reads afterwards\n"
            "#   end\n"
        )
        total = 0
        for sc in scenarios():
            out, final, _ = sc.run()
            f.write("scenario %s\n" % sc.name)
            addrs = sorted(sc.ram)
            i = 0
            while i < len(addrs):
                j = i
                while j + 1 < len(addrs) and addrs[j + 1] == addrs[j] + 1 and j - i < 15:
                    j += 1
                f.write("m %04x %s\n" % (addrs[i], " ".join("%02x" % sc.ram[a] for a in addrs[i:j + 1])))
                i = j + 1
            for s, reg, value in sc.writes:
                f.write("w %d %02x %02x\n" % (s, reg, value))
            f.write("run %d\n" % sc.samples)
            for left, right in out:
                f.write("%04x %04x\n" % (left & 0xFFFF, right & 0xFFFF))
            for reg, value in final:
                f.write("r %02x %02x\n" % (reg, value))
            f.write("end\n")
            total += sc.samples
            loud = sum(1 for left, right in out if left or right)
            print("%-72s %5d samples, %5d not silent" % (sc.name, sc.samples, loud))
        print("%d samples written to %s" % (total, path))


def main(argv):
    if len(argv) == 2 and argv[1] == "selftest":
        selftest()
        return 0
    if len(argv) == 3 and argv[1] == "rom":
        rom(argv[2])
        return 0
    if len(argv) == 3 and argv[1] == "corpus":
        corpus(argv[2])
        return 0
    sys.stderr.write(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
