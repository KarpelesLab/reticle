#!/usr/bin/env python3
"""A model of the Sony SPC700, one instruction at a time and cycle by cycle.

Written from public documentation of the part -- the SNESdev wiki's
"SPC-700 instruction set" and anomie's `spc700.txt` for what each opcode
does, its length and its flags -- and then held to the SingleStepTests
`spc700` vectors (https://github.com/SingleStepTests/spc700, MIT), used as
black-box data: a state, a result and a list of bus cycles. No emulator's
source and no other core's was read. The *order and address of every bus
cycle* below is not in the documentation at all; it is what the vectors
record, and this file is where that reading is written down once so that
`ip/cpu/spc700/rtl/spc700.v` can be compared with something smaller than
97 MB of JSON.

A cycle is one of

  ("read",  address, byte)   the byte is `None` when it is thrown away
  ("write", address, byte)
  ("wait",  None,    None)   nothing is transferred

What the model is for:

  spc700_model.py check DIR     run every case of every `v1/XX.json` under
                                DIR and count the ones that differ
  spc700_model.py corpus OUT    write the committed corpus: cases made up
                                here from a fixed seed, in the vectors' own
                                layout, with the model's result

The corpus is the model's word, not the part's. It is evidence only so far
as `check` passes, and `ip/cpu/spc700/README.md` records what it did.
"""

import json
import os
import random
import sys

N, V, P, B, H, I, Z, C = 0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01


class Halt(Exception):
    """SLEEP or STOP: the instruction never ends."""


class Cpu:
    """The registers, a memory and the cycles of the instruction under way."""

    def __init__(self, regs, ram):
        self.pc = regs["pc"]
        self.a = regs["a"]
        self.x = regs["x"]
        self.y = regs["y"]
        self.sp = regs["sp"]
        self.psw = regs["psw"]
        self.ram = dict(ram)
        self.cycles = []

    # -- the bus ----------------------------------------------------------

    def read(self, addr):
        addr &= 0xFFFF
        byte = self.ram.get(addr)
        self.cycles.append(("read", addr, byte))
        return 0 if byte is None else byte

    def discard(self):
        """A read at PC whose byte is thrown away, and PC stays.

        The vectors record no byte for it even when memory holds one.
        """
        self.cycles.append(("read", self.pc, None))

    def write(self, addr, byte):
        addr &= 0xFFFF
        self.ram[addr] = byte & 0xFF
        self.cycles.append(("write", addr, byte & 0xFF))

    def wait(self):
        self.cycles.append(("wait", None, None))

    def fetch(self):
        byte = self.read(self.pc)
        self.pc = (self.pc + 1) & 0xFFFF
        return byte

    def dp(self, offset):
        """An address in the direct page: page one when P is set."""
        return (0x100 if self.psw & P else 0) | (offset & 0xFF)

    def push(self, byte):
        self.write(0x100 | self.sp, byte)
        self.sp = (self.sp - 1) & 0xFF

    def pop(self):
        self.sp = (self.sp + 1) & 0xFF
        return self.read(0x100 | self.sp)

    # -- flags ------------------------------------------------------------

    def flag(self, mask, on):
        self.psw = (self.psw | mask) if on else (self.psw & ~mask & 0xFF)

    def nz(self, value):
        self.flag(N, value & 0x80)
        self.flag(Z, (value & 0xFF) == 0)
        return value & 0xFF

    # -- arithmetic -------------------------------------------------------

    def adc(self, a, b):
        r = a + b + (self.psw & C)
        self.flag(H, (a ^ b ^ r) & 0x10)
        self.flag(V, ~(a ^ b) & (a ^ r) & 0x80)
        self.flag(C, r > 0xFF)
        return self.nz(r)

    def sbc(self, a, b):
        return self.adc(a, b ^ 0xFF)

    def cmp(self, a, b):
        r = a - b
        self.flag(C, r >= 0)
        self.nz(r)

    def alu(self, op, a, b):
        """The eight operations of the opcode's top three bits."""
        if op == 0:
            return self.nz(a | b)
        if op == 1:
            return self.nz(a & b)
        if op == 2:
            return self.nz(a ^ b)
        if op == 3:
            self.cmp(a, b)
            return None
        if op == 4:
            return self.adc(a, b)
        if op == 5:
            return self.sbc(a, b)
        raise AssertionError(op)

    def shift(self, op, v):
        """ASL, ROL, LSR, ROR, DEC, INC: opcode bits 7:5 of xB and xC."""
        c = self.psw & C
        if op == 0:
            self.flag(C, v & 0x80)
            v = v << 1
        elif op == 1:
            self.flag(C, v & 0x80)
            v = (v << 1) | c
        elif op == 2:
            self.flag(C, v & 1)
            v = v >> 1
        elif op == 3:
            self.flag(C, v & 1)
            v = (v >> 1) | (c << 7)
        elif op == 4:
            v = v - 1
        else:
            v = v + 1
        return self.nz(v)

    # -- addressing: each returns the operand's address -------------------

    def ea(self, mode, store):
        """The address of an operand, with the cycles that find it.

        `store` is whether the instruction only writes there: [d]+Y takes
        its idle cycle before the pointer when reading and after it when
        storing, which is the one place the two differ.
        """
        if mode == "d":
            return self.dp(self.fetch())
        if mode == "d+X":
            d = self.fetch()
            self.wait()
            return self.dp(d + self.x)
        if mode == "d+Y":
            d = self.fetch()
            self.wait()
            return self.dp(d + self.y)
        if mode == "!a":
            lo = self.fetch()
            return lo | (self.fetch() << 8)
        if mode in ("!a+X", "!a+Y"):
            lo = self.fetch()
            hi = self.fetch()
            self.wait()
            index = self.x if mode == "!a+X" else self.y
            return ((lo | (hi << 8)) + index) & 0xFFFF
        if mode == "(X)":
            self.discard()
            return self.dp(self.x)
        if mode == "[d+X]":
            d = self.fetch()
            self.wait()
            lo = self.read(self.dp(d + self.x))
            hi = self.read(self.dp(d + self.x + 1))
            return lo | (hi << 8)
        if mode == "[d]+Y":
            d = self.fetch()
            if not store:
                self.wait()
            lo = self.read(self.dp(d))
            hi = self.read(self.dp(d + 1))
            if store:
                self.wait()
            return ((lo | (hi << 8)) + self.y) & 0xFFFF
        raise AssertionError(mode)

    def bit_operand(self):
        """`m.b`: thirteen bits of address and three of bit number."""
        lo = self.fetch()
        hi = self.fetch()
        return lo | ((hi & 0x1F) << 8), hi >> 5

    def branch(self, taken, rel):
        if taken:
            self.wait()
            self.wait()
            self.pc = (self.pc + rel - (0x100 if rel & 0x80 else 0)) & 0xFFFF

    # -- one instruction --------------------------------------------------

    def step(self):
        op = self.fetch()
        hi, lo = op >> 4, op & 0x0F
        row = op >> 5

        # Column 1: TCALL n.
        if lo == 0x1:
            self.read(self.pc)  # thrown away too, but the vectors record it
            self.wait()
            self.push(self.pc >> 8)
            self.push(self.pc & 0xFF)
            self.wait()
            vector = 0xFFDE - 2 * hi
            pcl = self.read(vector)
            self.pc = pcl | (self.read(vector + 1) << 8)
        # Column 2: SET1 and CLR1 d.b.
        elif lo == 0x2:
            addr = self.dp(self.fetch())
            v = self.read(addr)
            bit = 1 << row
            self.write(addr, (v & ~bit) if hi & 1 else (v | bit))
        # Column 3: BBS and BBC d.b, r.
        elif lo == 0x3:
            v = self.read(self.dp(self.fetch()))
            self.wait()
            rel = self.fetch()
            self.branch(((v >> row) & 1) != (hi & 1), rel)
        # Columns 4 to 7, and 8 and 9: the accumulator's eight operations.
        elif lo in (0x4, 0x5, 0x6, 0x7) and row < 6:
            mode = ACC_MODES[(lo, hi & 1)]
            v = self.read(self.ea(mode, False))
            r = self.alu(row, self.a, v)
            if r is not None:
                self.a = r
        elif lo in (0x4, 0x5, 0x6, 0x7) and row == 6:  # MOV mem, A
            mode = ACC_MODES[(lo, hi & 1)]
            addr = self.ea(mode, True)
            self.read(addr)
            self.write(addr, self.a)
        elif lo in (0x4, 0x5, 0x6, 0x7):  # MOV A, mem
            mode = ACC_MODES[(lo, hi & 1)]
            self.a = self.nz(self.read(self.ea(mode, False)))
        elif lo == 0x8 and row < 6 and not hi & 1:  # op A, #i
            r = self.alu(row, self.a, self.fetch())
            if r is not None:
                self.a = r
        elif lo == 0x8 and row < 6:  # op d, #i
            imm = self.fetch()
            addr = self.dp(self.fetch())
            r = self.alu(row, self.read(addr), imm)
            if r is None:
                self.wait()
            else:
                self.write(addr, r)
        elif lo == 0x9 and row < 6 and not hi & 1:  # op dd, ds
            src = self.read(self.dp(self.fetch()))
            addr = self.dp(self.fetch())
            r = self.alu(row, self.read(addr), src)
            if r is None:
                self.wait()
            else:
                self.write(addr, r)
        elif lo == 0x9 and row < 6:  # op (X), (Y)
            self.discard()
            src = self.read(self.dp(self.y))
            addr = self.dp(self.x)
            r = self.alu(row, self.read(addr), src)
            if r is None:
                self.wait()
            else:
                self.write(addr, r)
        elif op == 0xC8:  # CMP X, #i
            self.cmp(self.x, self.fetch())
        elif op == 0xE8:  # MOV A, #i
            self.a = self.nz(self.fetch())
        elif op in (0xD8, 0xCB, 0xC9, 0xCC, 0xD9, 0xDB):  # MOV mem, X or Y
            mode = {0xD8: "d", 0xCB: "d", 0xC9: "!a", 0xCC: "!a", 0xD9: "d+Y", 0xDB: "d+X"}[op]
            addr = self.ea(mode, True)
            self.read(addr)
            self.write(addr, self.x if op in (0xD8, 0xC9, 0xD9) else self.y)
        elif op in (0xF8, 0xE9, 0xF9):  # MOV X, mem
            mode = {0xF8: "d", 0xE9: "!a", 0xF9: "d+Y"}[op]
            self.x = self.nz(self.read(self.ea(mode, False)))
        elif op in (0xEB, 0xEC, 0xFB):  # MOV Y, mem
            mode = {0xEB: "d", 0xEC: "!a", 0xFB: "d+X"}[op]
            self.y = self.nz(self.read(self.ea(mode, False)))
        # Column A: the bit instructions on the carry, and the word ones.
        elif lo == 0xA and not hi & 1 and hi != 0xE:
            addr, bit = self.bit_operand()
            m = (self.read(addr) >> bit) & 1
            c = self.psw & C
            if hi == 0x0:  # OR1 C, m.b
                self.wait()
                self.flag(C, c | m)
            elif hi == 0x2:  # OR1 C, /m.b
                self.wait()
                self.flag(C, c | (m ^ 1))
            elif hi == 0x4:  # AND1 C, m.b
                self.flag(C, c & m)
            elif hi == 0x6:  # AND1 C, /m.b
                self.flag(C, c & (m ^ 1))
            elif hi == 0x8:  # EOR1 C, m.b
                self.wait()
                self.flag(C, c ^ m)
            elif hi == 0xA:  # MOV1 C, m.b
                self.flag(C, m)
            else:  # 0xC: MOV1 m.b, C
                self.wait()
                v = self.ram.get(addr, 0)
                self.write(addr, (v & ~(1 << bit)) | (c << bit))
        elif op == 0xEA:  # NOT1 m.b
            addr, bit = self.bit_operand()
            self.write(addr, self.read(addr) ^ (1 << bit))
        elif op in (0x1A, 0x3A):  # DECW, INCW d
            d = self.fetch()
            step = 1 if op == 0x3A else 0xFFFF
            w = self.read(self.dp(d)) + step
            self.write(self.dp(d), w & 0xFF)
            w += self.read(self.dp(d + 1)) << 8
            self.write(self.dp(d + 1), (w >> 8) & 0xFF)
            self.flag(Z, (w & 0xFFFF) == 0)
            self.flag(N, w & 0x8000)
        elif op == 0x5A:  # CMPW YA, d
            d = self.fetch()
            w = self.read(self.dp(d))
            w |= self.read(self.dp(d + 1)) << 8
            r = ((self.y << 8) | self.a) - w
            self.flag(C, r >= 0)
            self.flag(Z, (r & 0xFFFF) == 0)
            self.flag(N, r & 0x8000)
        elif op in (0x7A, 0x9A):  # ADDW, SUBW YA, d
            d = self.fetch()
            lo8 = self.read(self.dp(d))
            self.wait()
            hi8 = self.read(self.dp(d + 1))
            self.flag(C, op == 0x9A)
            if op == 0x7A:
                self.a = self.adc(self.a, lo8)
                self.y = self.adc(self.y, hi8)
            else:
                self.a = self.sbc(self.a, lo8)
                self.y = self.sbc(self.y, hi8)
            self.flag(Z, self.a == 0 and self.y == 0)
        elif op == 0xBA:  # MOVW YA, d
            d = self.fetch()
            self.a = self.read(self.dp(d))
            self.wait()
            self.y = self.read(self.dp(d + 1))
            self.flag(Z, self.a == 0 and self.y == 0)
            self.flag(N, self.y & 0x80)
        elif op == 0xDA:  # MOVW d, YA
            d = self.fetch()
            self.read(self.dp(d))
            self.write(self.dp(d), self.a)
            self.write(self.dp(d + 1), self.y)
        elif op == 0xFA:  # MOV dd, ds
            v = self.read(self.dp(self.fetch()))
            self.write(self.dp(self.fetch()), v)
        # Columns B and C: shifts and steps, on memory and on A.
        elif lo == 0xB and row < 6:
            addr = self.ea("d+X" if hi & 1 else "d", False)
            self.write(addr, self.shift(row, self.read(addr)))
        elif lo == 0xC and row < 6 and not hi & 1:
            addr = self.ea("!a", False)
            self.write(addr, self.shift(row, self.read(addr)))
        elif lo == 0xC and row < 6:
            self.discard()
            self.a = self.shift(row, self.a)
        elif op in (0xDC, 0xFC, 0x1D, 0x3D):  # DEC / INC on Y and X
            self.discard()
            if op in (0xDC, 0xFC):
                self.y = self.shift(4 if op == 0xDC else 5, self.y)
            else:
                self.x = self.shift(4 if op == 0x1D else 5, self.x)
        # Column D.
        elif op in (0x0D, 0x2D, 0x4D, 0x6D):  # PUSH
            self.discard()
            self.push({0x0D: self.psw, 0x2D: self.a, 0x4D: self.x, 0x6D: self.y}[op])
            self.wait()
        elif op in (0x8E, 0xAE, 0xCE, 0xEE):  # POP
            self.discard()
            self.wait()
            v = self.pop()
            if op == 0x8E:
                self.psw = v
            elif op == 0xAE:
                self.a = v
            elif op == 0xCE:
                self.x = v
            else:
                self.y = v
        elif op == 0x5D:
            self.discard()
            self.x = self.nz(self.a)
        elif op == 0x7D:
            self.discard()
            self.a = self.nz(self.x)
        elif op == 0x9D:
            self.discard()
            self.x = self.nz(self.sp)
        elif op == 0xBD:
            self.discard()
            self.sp = self.x
        elif op == 0xDD:
            self.discard()
            self.a = self.nz(self.y)
        elif op == 0xFD:
            self.discard()
            self.y = self.nz(self.a)
        elif op == 0x8D:
            self.y = self.nz(self.fetch())
        elif op == 0xCD:
            self.x = self.nz(self.fetch())
        elif op == 0xAD:
            self.cmp(self.y, self.fetch())
        elif op == 0xED:  # NOTC
            self.discard()
            self.wait()
            self.psw ^= C
        # Column E.
        elif op in (0x0E, 0x4E):  # TSET1, TCLR1 !a
            addr = self.ea("!a", False)
            v = self.read(addr)
            self.nz(self.a - v)
            self.read(addr)
            self.write(addr, (v | self.a) if op == 0x0E else (v & ~self.a))
        elif op in (0x1E, 0x3E):
            self.cmp(self.x, self.read(self.ea("!a" if op == 0x1E else "d", False)))
        elif op in (0x5E, 0x7E):
            self.cmp(self.y, self.read(self.ea("!a" if op == 0x5E else "d", False)))
        elif op in (0x2E, 0xDE):  # CBNE d, r and d+X, r
            v = self.read(self.ea("d" if op == 0x2E else "d+X", False))
            self.wait()
            rel = self.fetch()
            self.branch(v != self.a, rel)
        elif op == 0x6E:  # DBNZ d, r
            addr = self.dp(self.fetch())
            v = (self.read(addr) - 1) & 0xFF
            self.write(addr, v)
            rel = self.fetch()
            self.branch(v != 0, rel)
        elif op == 0xFE:  # DBNZ Y, r
            self.discard()
            self.wait()
            self.y = (self.y - 1) & 0xFF
            rel = self.fetch()
            self.branch(self.y != 0, rel)
        elif op == 0x9E:  # DIV YA, X
            self.discard()
            for _ in range(10):
                self.wait()
            self.divide()
        elif op == 0xBE:  # DAS A
            self.discard()
            self.wait()
            if not self.psw & C or self.a > 0x99:
                self.a = (self.a - 0x60) & 0xFF
                self.flag(C, False)
            if not self.psw & H or (self.a & 0x0F) > 9:
                self.a = (self.a - 6) & 0xFF
            self.nz(self.a)
        elif op == 0xDF:  # DAA A
            self.discard()
            self.wait()
            if self.psw & C or self.a > 0x99:
                self.a = (self.a + 0x60) & 0xFF
                self.flag(C, True)
            if self.psw & H or (self.a & 0x0F) > 9:
                self.a = (self.a + 6) & 0xFF
            self.nz(self.a)
        # Column F.
        elif op == 0x0F:  # BRK
            self.discard()
            self.push(self.pc >> 8)
            self.push(self.pc & 0xFF)
            self.push(self.psw)
            self.wait()
            pcl = self.read(0xFFDE)
            self.pc = pcl | (self.read(0xFFDF) << 8)
            self.flag(B, True)
            self.flag(I, False)
        elif op == 0x1F:  # JMP [!a+X]
            addr = self.ea("!a+X", False)
            pcl = self.read(addr)
            self.pc = pcl | (self.read(addr + 1) << 8)
        elif op == 0x2F:  # BRA
            self.branch(True, self.fetch())
        elif op == 0x3F:  # CALL !a
            target = self.ea("!a", False)
            self.wait()
            self.push(self.pc >> 8)
            self.push(self.pc & 0xFF)
            self.wait()
            self.wait()
            self.pc = target
        elif op == 0x4F:  # PCALL u
            u = self.fetch()
            self.wait()
            self.push(self.pc >> 8)
            self.push(self.pc & 0xFF)
            self.wait()
            self.pc = 0xFF00 | u
        elif op == 0x5F:  # JMP !a
            self.pc = self.ea("!a", False)
        elif op == 0x6F:  # RET
            self.discard()
            self.wait()
            pcl = self.pop()
            self.pc = pcl | (self.pop() << 8)
        elif op == 0x7F:  # RETI
            self.discard()
            self.wait()
            self.psw = self.pop()
            pcl = self.pop()
            self.pc = pcl | (self.pop() << 8)
        elif op == 0x8F:  # MOV d, #i
            imm = self.fetch()
            addr = self.dp(self.fetch())
            self.read(addr)
            self.write(addr, imm)
        elif op == 0x9F:  # XCN A
            self.discard()
            self.wait()
            self.wait()
            self.wait()
            self.a = self.nz((self.a << 4) | (self.a >> 4))
        elif op == 0xAF:  # MOV (X)+, A
            self.discard()
            self.wait()
            self.write(self.dp(self.x), self.a)
            self.x = (self.x + 1) & 0xFF
        elif op == 0xBF:  # MOV A, (X)+
            self.discard()
            self.a = self.nz(self.read(self.dp(self.x)))
            self.wait()
            self.x = (self.x + 1) & 0xFF
        elif op == 0xCF:  # MUL YA
            self.discard()
            for _ in range(7):
                self.wait()
            ya = self.y * self.a
            self.a = ya & 0xFF
            self.y = self.nz(ya >> 8)
        elif op in (0xEF, 0xFF):  # SLEEP, STOP
            raise Halt()
        # Column 0.
        elif lo == 0x0 and hi & 1:  # the eight conditional branches
            rel = self.fetch()
            mask = (N, V, C, Z)[hi >> 2]
            self.branch(bool(self.psw & mask) == bool(hi & 2), rel)
        elif lo == 0x0:
            self.discard()
            if op == 0x20:
                self.flag(P, False)
            elif op == 0x40:
                self.flag(P, True)
            elif op == 0x60:
                self.flag(C, False)
            elif op == 0x80:
                self.flag(C, True)
            elif op == 0xA0:  # EI
                self.wait()
                self.flag(I, True)
            elif op == 0xC0:  # DI
                self.wait()
                self.flag(I, False)
            elif op == 0xE0:  # CLRV clears H too
                self.flag(V, False)
                self.flag(H, False)
        else:
            raise AssertionError("opcode %02x has no arm" % op)

    def divide(self):
        """DIV YA, X as nine steps of a shift-and-subtract divider.

        The divisor is lined up nine bits to the left of a seventeen-bit
        dividend that rotates left one bit a step; a step subtracts when
        the dividend is not smaller, and marks it in the bit rotated in.
        A quotient that fits nine bits comes out exactly. One that does
        not is what the part gives, which the vectors record.
        """
        self.flag(H, (self.x & 0x0F) <= (self.y & 0x0F))
        yva = (self.y << 8) | self.a
        x = self.x << 9
        for _ in range(9):
            yva = ((yva << 1) | (yva >> 16)) & 0x1FFFF
            if yva >= x:
                yva ^= 1
            if yva & 1:
                yva = (yva - x) & 0x1FFFF
        self.flag(V, yva & 0x100)
        self.y = (yva >> 9) & 0xFF
        self.a = self.nz(yva & 0xFF)


# The addressing mode of columns 4 to 7, by column and by the low bit of
# the opcode's high nibble.
ACC_MODES = {
    (0x4, 0): "d",
    (0x4, 1): "d+X",
    (0x5, 0): "!a",
    (0x5, 1): "!a+X",
    (0x6, 0): "(X)",
    (0x6, 1): "!a+Y",
    (0x7, 0): "[d+X]",
    (0x7, 1): "[d]+Y",
}

# SLEEP and STOP never end. What the vectors record of them is the fetch
# and then this pair three times, with PC left after the opcode.
HALT_CYCLES = 6


def run(initial):
    """One instruction from `initial`: the final state and the cycles."""
    cpu = Cpu(initial, initial["ram"])
    try:
        cpu.step()
    except Halt:
        for _ in range(HALT_CYCLES // 2):
            cpu.discard()
            cpu.wait()
    final = {
        "a": cpu.a,
        "x": cpu.x,
        "y": cpu.y,
        "sp": cpu.sp,
        "pc": cpu.pc,
        "psw": cpu.psw,
        "ram": sorted([a, v] for a, v in cpu.ram.items()),
    }
    cycles = [[addr, byte, kind] for kind, addr, byte in cpu.cycles]
    return final, cycles


def differs(case):
    """Why the model's result is not the case's, or `None`."""
    final, cycles = run(case["initial"])
    want = case["final"]
    for key in ("a", "x", "y", "sp", "pc", "psw"):
        if final[key] != want[key]:
            return "%s is %x, the vector has %x" % (key, final[key], want[key])
    if final["ram"] != sorted(want["ram"]):
        return "memory is %r, the vector has %r" % (final["ram"], want["ram"])
    if cycles != case["cycles"]:
        return "cycles are %r, the vector has %r" % (cycles, case["cycles"])
    return None


def check(root, only=None):
    total = bad = 0
    for op in range(256):
        name = "%02x" % op
        if only and name not in only:
            continue
        with open(os.path.join(root, "v1", name + ".json"), encoding="utf-8") as f:
            cases = json.load(f)
        failed = 0
        for case in cases:
            why = differs(case)
            if why:
                failed += 1
                if failed <= 2:
                    print("%s: %s" % (case["name"], why))
        total += len(cases)
        bad += failed
        if failed:
            print("%s: %d of %d differ" % (name, failed, len(cases)))
    print("%d of %d cases agree" % (total - bad, total))
    return bad == 0


# ---------------------------------------------------------------------------
# The committed corpus
# ---------------------------------------------------------------------------

CASES_PER_OPCODE = 6

# Opcodes that get more: the ones whose result depends on a coincidence a
# handful of random cases would miss -- equal nibbles in DIV, a decimal
# digit past nine, a pointer on the last byte of a page.
MORE_CASES = {
    0x9E: 64,  # DIV
    0xCF: 16,  # MUL
    0xDF: 32,  # DAA
    0xBE: 32,  # DAS
    0x1F: 16,  # JMP [!a+X]
    0x1A: 12,
    0x3A: 12,
    0x5A: 12,
    0x7A: 12,
    0x9A: 12,
    0xBA: 16,
    0xDA: 12,
    0x0E: 12,
    0x4E: 12,
}


def make_case(rng, op, n):
    """A case for `op`, with memory made up as the instruction reads it.

    Every other case is *biased*: its registers and the bytes it reads
    are often $00, $FF or a value that puts an indexed address on the
    last byte of a page, which is where the wrapping rules live.
    """
    biased = n % 2 == 1
    while True:
        regs = {
            "pc": rng.randrange(0x10000),
            "a": rng.randrange(256),
            "x": rng.randrange(256),
            "y": rng.randrange(256),
            "sp": rng.randrange(256),
            "psw": rng.randrange(256),
        }
        if biased and rng.randrange(4) == 0:
            regs["sp"] = rng.choice((0x00, 0x01, 0xFF))
        if biased and rng.randrange(4) == 0:
            regs["pc"] = rng.choice((0xFFFF, 0xFFFE, 0xFFFD, 0x00FF, 0x01FE))
        ram = {regs["pc"]: op}

        made = []

        def made_up():
            made.append(None)
            if biased and op == 0x1F and len(made) == 1:
                # JMP [!a+X]: the pointer's low byte is the last of a page.
                return (0xFF - regs["x"]) & 0xFF
            if biased:
                pick = rng.randrange(8)
                if pick < 3:
                    return (0x00, 0xFF, 0xFF)[pick]
                if pick == 3:
                    return (0xFF - regs["x"]) & 0xFF
                if pick == 4:
                    return (0xFF - regs["y"]) & 0xFF
                if pick == 5:
                    return regs["a"]
            return rng.randrange(256)

        class Lazy(Cpu):
            """Memory that makes a byte up the first time it is read."""

            def read(self, addr):
                addr &= 0xFFFF
                if addr not in self.ram:
                    self.ram[addr] = made_up()
                    ram[addr] = self.ram[addr]
                return Cpu.read(self, addr)

            def write(self, addr, byte):
                ram.setdefault(addr & 0xFFFF, 0)
                Cpu.write(self, addr, byte)

        cpu = Lazy(regs, ram)
        try:
            cpu.step()
        except Halt:
            pass
        # Run it again from the memory that run defined, as a vector. The
        # two agree unless a write landed on a byte the instruction had
        # still to fetch, and such a case is simply made again.
        initial = dict(regs, ram=sorted([a, v] for a, v in ram.items()))
        final, cycles = run(initial)
        same = (cpu.pc, cpu.a, cpu.x, cpu.y, cpu.sp, cpu.psw) == (
            final["pc"],
            final["a"],
            final["x"],
            final["y"],
            final["sp"],
            final["psw"],
        )
        if same or op in (0xEF, 0xFF):
            return {
                "name": "%02x %d" % (op, n),
                "initial": initial,
                "final": final,
                "cycles": cycles,
            }


def corpus(out):
    rng = random.Random(0x5350_4337)
    cases = []
    for op in range(256):
        for n in range(MORE_CASES.get(op, CASES_PER_OPCODE)):
            cases.append(make_case(rng, op, n))
    for case in cases:
        why = differs(case)
        assert why is None, why
    with open(out, "w", encoding="utf-8", newline="\n") as f:
        f.write("[\n")
        for i, case in enumerate(cases):
            f.write(json.dumps(case, separators=(",", ":")))
            f.write(",\n" if i + 1 < len(cases) else "\n")
        f.write("]\n")
    print("%d cases written to %s" % (len(cases), out))


def main(argv):
    if len(argv) >= 3 and argv[1] == "check":
        return 0 if check(argv[2], set(argv[3:]) or None) else 1
    if len(argv) == 3 and argv[1] == "corpus":
        corpus(argv[2])
        return 0
    sys.stderr.write(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
