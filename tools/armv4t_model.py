#!/usr/bin/env python3
"""A clean-room model of the ARMv4T instruction set: the reference
`ip/cpu/armv4t` is held to, instruction for instruction.

Written from the ARM Architecture Reference Manual (ARM DDI 0100, the
edition covering ARMv4T) and the ARM7TDMI data sheet, and nothing else: no
emulator's and no other core's source was read. Standard library only.

It is an *architectural* model. One call of `Cpu.event()` is one retired
instruction or one exception entry; there are no cycles, no pipeline and no
bus timing in it. What it models is what software can see: the thirty-one
general registers in their seven modes, the CPSR and five SPSRs, every
ARM-state and Thumb-state instruction of ARMv4T, the seven exceptions, and
the data accesses each instruction makes, in order.

The bus is the one the core has: an access names a word-aligned address,
a read returns the whole word, and a write carries a four-bit byte-lane
mask (`be`) with the data already placed in its lanes. Little-endian.

Where the manual says UNPREDICTABLE the model still does something
definite -- the same thing the core does, stated in the core's header --
and sets `Cpu.unpredictable`, so a generator can keep such instructions
out of a stream and a comparison can say which results rest on a choice
rather than on the manual. The choices are listed in
`ip/cpu/armv4t/README.md`.

Data aborts follow the **base restored** model: an instruction that aborts
leaves its base register as it was before the instruction. (The ARM7TDMI
itself implements the base *updated* model.)

Usage:
  armv4t_model.py selftest
"""

import sys

M32 = 0xFFFFFFFF

# Mode numbers (CPSR[4:0]).
USR, FIQ, IRQ, SVC, ABT, UND, SYS = 0x10, 0x11, 0x12, 0x13, 0x17, 0x1B, 0x1F

# Exceptions, in the numbering of the core's trace port.
EXC_NONE, EXC_UND, EXC_SWI, EXC_PABT, EXC_DABT, EXC_IRQ, EXC_FIQ = range(7)
EXC_NAMES = ["-", "und", "swi", "pabt", "dabt", "irq", "fiq"]
EXC_MODE = {EXC_UND: UND, EXC_SWI: SVC, EXC_PABT: ABT, EXC_DABT: ABT,
            EXC_IRQ: IRQ, EXC_FIQ: FIQ}
EXC_VECTOR = {EXC_UND: 0x04, EXC_SWI: 0x08, EXC_PABT: 0x0C, EXC_DABT: 0x10,
              EXC_IRQ: 0x18, EXC_FIQ: 0x1C}

# CPSR bits.
N_BIT, Z_BIT, C_BIT, V_BIT = 1 << 31, 1 << 30, 1 << 29, 1 << 28
I_BIT, F_BIT, T_BIT = 1 << 7, 1 << 6, 1 << 5
# The bits of a status register that exist: the four flags, I, F, T and the
# five mode bits. The rest are reserved in ARMv4T and read as zero here.
PSR_MASK = 0xF00000FF
# Bit 4 of the mode field is one in every mode ARMv4T has (it told the
# 26-bit modes from the 32-bit ones, and there are no 26-bit modes), so it
# is not stored: it reads as one whatever was written.
M4 = 0x10


def psr(value):
    """A value as a status register holds it."""
    return value & PSR_MASK | M4

# SPSR slot of each exception mode.
SPSR_SLOT = {FIQ: 0, IRQ: 1, SVC: 2, ABT: 3, UND: 4}


class DataAbort(Exception):
    """Raised by a bus to abort the data access in progress."""


def ror(v, n):
    n &= 31
    return ((v >> n) | (v << (32 - n))) & M32


def sext(v, bits):
    sign = 1 << (bits - 1)
    return (v & (sign - 1)) - (v & sign)


def phys(mode, r):
    """The physical register behind r0..r14 in a mode: an index in 0..31.

    0..14 are the user registers, 16..22 are r8_fiq..r14_fiq, and the four
    pairs from 24 are r13 and r14 of irq, svc, abt and und. 15 and 23 are
    not used; r15 is the program counter and is not in the file. A mode
    number that names no mode gets the user registers.
    """
    if r < 8:
        return r
    if mode == FIQ:
        return r + 8
    if r < 13:
        return r
    if mode == IRQ:
        return r + 11
    if mode == SVC:
        return r + 13
    if mode == ABT:
        return r + 15
    if mode == UND:
        return r + 17
    return r


def shift_by_register(kind, v, amount, carry):
    """A shift by an amount from a register (0..255): value and carry out."""
    if amount == 0:
        return v, carry
    if kind == 0:  # LSL
        if amount < 32:
            return (v << amount) & M32, (v >> (32 - amount)) & 1
        if amount == 32:
            return 0, v & 1
        return 0, 0
    if kind == 1:  # LSR
        if amount < 32:
            return v >> amount, (v >> (amount - 1)) & 1
        if amount == 32:
            return 0, v >> 31
        return 0, 0
    if kind == 2:  # ASR
        if amount < 32:
            return (sext(v, 32) >> amount) & M32, (v >> (amount - 1)) & 1
        return (M32 if v >> 31 else 0), v >> 31
    amount &= 31  # ROR
    if amount == 0:
        return v, v >> 31
    return ror(v, amount), (v >> (amount - 1)) & 1


def shift_by_immediate(kind, v, amount, carry):
    """A shift by the five-bit field of an instruction: zero is special."""
    if amount == 0:
        if kind == 0:
            return v, carry
        if kind == 1:  # LSR #32
            return 0, v >> 31
        if kind == 2:  # ASR #32
            return (M32 if v >> 31 else 0), v >> 31
        return ((carry << 31) | (v >> 1)), v & 1  # RRX
    return shift_by_register(kind, v, amount, carry)


def add_with_carry(a, b, c):
    """a + b + c: the result and the N, Z, C, V it produces."""
    full = a + b + c
    r = full & M32
    n = r >> 31
    z = int(r == 0)
    cy = full >> 32
    v = ((~(a ^ b)) & (a ^ r)) >> 31 & 1
    return r, n, z, cy, v


class Record:
    """What one event did: the retirement trace of one instruction."""

    def __init__(self, pc, insn, thumb):
        self.pc = pc
        self.insn = insn
        self.thumb = thumb
        self.exc = EXC_NONE
        # Physical register -> value, in the order written.
        self.regs = {}
        # ('r', addr) and ('w', addr, be, data), in the order made.
        self.mem = []
        self.cpsr = 0
        self.spsr = 0
        self.unpredictable = False

    def line(self):
        """The record as one line of a trace file."""
        out = ["%08x %08x %d %s %08x %08x" % (
            self.pc, self.insn, self.thumb, EXC_NAMES[self.exc], self.cpsr,
            self.spsr)]
        for r in sorted(self.regs):
            out.append("r%d=%08x" % (r, self.regs[r]))
        for m in self.mem:
            if m[0] == 'r':
                out.append("mr:%08x" % m[1])
            else:
                out.append("mw:%08x:%x:%08x" % (m[1], m[2], m[3]))
        return " ".join(out)


class Cpu:
    """The architectural state and the instruction set.

    `bus` supplies `fetch(addr) -> (word, abort)`, `read(addr) -> word` and
    `write(addr, be, data)`; all three take word-aligned addresses, and the
    last two may raise `DataAbort`.
    """

    def __init__(self, bus):
        self.bus = bus
        self.regs = [0] * 32
        self.spsr = [M4] * 5
        self.pc = 0
        # Reset: supervisor mode, ARM state, both interrupts disabled. The
        # flags are UNPREDICTABLE after reset; here they are clear.
        self.cpsr = SVC | I_BIT | F_BIT
        self.irq_line = False
        self.fiq_line = False
        self.pending = EXC_NONE
        self.unpredictable = False
        # CPSR bits the last instruction left UNPREDICTABLE without being
        # UNPREDICTABLE itself: C after a multiply, V after a long one.
        self.open_flags = 0
        self.rec = None

    # -- registers ---------------------------------------------------------

    @property
    def mode(self):
        return self.cpsr & 0x1F

    @property
    def thumb(self):
        return bool(self.cpsr & T_BIT)

    def flag(self, bit):
        return 1 if self.cpsr & bit else 0

    def unp(self):
        self.unpredictable = True

    def get(self, r, pc_value=None, mode=None):
        """r0..r15 as an instruction reads it; r15 is `pc_value`."""
        if r == 15:
            return pc_value & M32
        return self.regs[phys(self.mode if mode is None else mode, r)]

    def put(self, r, value, mode=None):
        """Writes r0..r14 and records it."""
        p = phys(self.mode if mode is None else mode, r)
        value &= M32
        self.regs[p] = value
        self.rec.regs[p] = value

    def branch(self, target):
        """A write to the program counter in the current state."""
        self.next_pc = target & (~1 if self.thumb else ~3) & M32

    def has_spsr(self):
        return self.mode in SPSR_SLOT

    def get_spsr(self):
        if self.mode in SPSR_SLOT:
            return self.spsr[SPSR_SLOT[self.mode]]
        # User and System mode have none: where one is read anyway, which
        # is UNPREDICTABLE, it is the CPSR that is read.
        return self.cpsr

    def restore_cpsr(self):
        """CPSR <- SPSR, as the S forms that write the PC do."""
        if not self.has_spsr():
            # No SPSR in User and System mode: UNPREDICTABLE. The CPSR is
            # left alone, which is what reading it as its own SPSR does.
            self.unp()
        self.cpsr = psr(self.get_spsr())

    def set_nz(self, r):
        self.cpsr &= ~(N_BIT | Z_BIT) & M32
        if r >> 31:
            self.cpsr |= N_BIT
        if r == 0:
            self.cpsr |= Z_BIT

    def set_c(self, c):
        self.cpsr = (self.cpsr & ~C_BIT & M32) | (C_BIT if c else 0)

    def set_nzcv(self, n, z, c, v):
        self.cpsr &= 0x0FFFFFFF
        self.cpsr |= (n << 31) | (z << 30) | (c << 29) | (v << 28)

    def condition(self, cond):
        n, z, c, v = (self.flag(N_BIT), self.flag(Z_BIT), self.flag(C_BIT),
                      self.flag(V_BIT))
        base = [z, c, n, v, c and not z, n == v, n == v and not z, True][cond >> 1]
        if cond == 15:
            # NV: UNPREDICTABLE in ARMv4. The instruction does not execute.
            self.unp()
            return False
        return bool(base) != bool(cond & 1)

    # -- memory ------------------------------------------------------------

    def bus_read(self, addr):
        addr &= 0xFFFFFFFC
        word = self.bus.read(addr) & M32
        self.rec.mem.append(('r', addr))
        return word

    def bus_write(self, addr, be, data):
        addr &= 0xFFFFFFFC
        self.bus.write(addr, be, data & M32)
        # Only the lanes written are data.
        lanes = sum(0xFF << (8 * k) for k in range(4) if be >> k & 1)
        self.rec.mem.append(('w', addr, be, data & lanes))

    def load(self, addr, size, signed=False):
        word = self.bus_read(addr)
        if size == 4:
            # A word load from an unaligned address reads the aligned word
            # and rotates it right by eight bits per byte of misalignment.
            return ror(word, 8 * (addr & 3))
        if size == 2:
            v = (word >> (8 * (addr & 2))) & 0xFFFF
            if addr & 1:
                # UNPREDICTABLE. The unsigned form rotates the aligned
                # half-word as a word load would; the signed form reads
                # the byte at the address.
                self.unp()
                if signed:
                    return sext(v >> 8, 8) & M32
                return (v >> 8) | ((v & 0xFF) << 24)
            return sext(v, 16) & M32 if signed else v
        v = (word >> (8 * (addr & 3))) & 0xFF
        return sext(v, 8) & M32 if signed else v

    def store(self, addr, size, value):
        if size == 4:
            self.bus_write(addr, 0xF, value)
        elif size == 2:
            if addr & 1:
                self.unp()
            self.bus_write(addr, 0x3 << (addr & 2), (value & 0xFFFF) * 0x10001)
        else:
            self.bus_write(addr, 1 << (addr & 3), (value & 0xFF) * 0x01010101)

    # -- events ------------------------------------------------------------

    def enter(self, exc, lr):
        """Exception entry: the banked link register, the SPSR, the CPSR
        and the vector."""
        old = self.cpsr
        mode = EXC_MODE[exc]
        self.cpsr = (old & ~0x3F & M32) | mode | I_BIT
        if exc == EXC_FIQ:
            self.cpsr |= F_BIT
        self.spsr[SPSR_SLOT[mode]] = old
        self.put(14, lr)
        self.next_pc = EXC_VECTOR[exc]
        self.rec.exc = exc

    def event(self):
        """One retired instruction or one exception entry; its record."""
        self.unpredictable = False
        self.open_flags = 0
        if self.pending != EXC_NONE:
            # An interrupt, decided at the end of the event before this
            # one. The link register is the next instruction plus four in
            # either state.
            rec = self.rec = Record(self.pc, 0, int(self.thumb))
            self.enter(self.pending, self.pc + 4)
        else:
            rec = self.step()
        self.pc = self.next_pc
        rec.cpsr = self.cpsr
        rec.spsr = self.get_spsr()
        rec.unpredictable = self.unpredictable
        # Interrupts are sampled at the end of every event, with the masks
        # as that event left them. FIQ before IRQ.
        if self.fiq_line and not self.cpsr & F_BIT:
            self.pending = EXC_FIQ
        elif self.irq_line and not self.cpsr & I_BIT:
            self.pending = EXC_IRQ
        else:
            self.pending = EXC_NONE
        return rec

    def step(self):
        pc = self.pc
        thumb = self.thumb
        word, abort = self.bus.fetch(pc & 0xFFFFFFFC)
        if thumb:
            insn = (word >> (8 * (pc & 2))) & 0xFFFF
        else:
            insn = word & M32
        rec = self.rec = Record(pc, insn, int(thumb))
        self.next_pc = (pc + (2 if thumb else 4)) & M32
        if abort:
            # Prefetch abort: taken whatever the word was. The link
            # register is the instruction plus four in either state.
            rec.insn = 0
            self.enter(EXC_PABT, pc + 4)
            return rec
        try:
            if thumb:
                self.thumb_insn(insn, pc)
            else:
                self.arm_insn(insn, pc)
        except DataAbort:
            # Data abort: the instruction plus eight in either state.
            self.next_pc = self.pc
            self.enter(EXC_DABT, pc + 8)
        return rec

    def undefined(self, pc):
        self.enter(EXC_UND, pc + (2 if self.thumb else 4))

    # -- ARM state ---------------------------------------------------------

    def arm_insn(self, insn, pc):
        if not self.condition(insn >> 28):
            return
        top = (insn >> 25) & 7
        if top == 0:
            if insn & 0x0FFFFFF0 == 0x012FFF10:
                return self.arm_bx(insn, pc)
            if insn & 0x90 == 0x90:
                # Bits 7 and 4 both set: multiplies, swaps and the
                # half-word and signed transfers.
                if insn & 0x60 == 0:
                    if insn & 0x0FC00000 == 0:
                        return self.arm_mul(insn, pc)
                    if insn & 0x0F800000 == 0x00800000:
                        return self.arm_mull(insn, pc)
                    if insn & 0x0FB00F00 == 0x01000000:
                        return self.arm_swp(insn, pc)
                    return self.undefined(pc)
                return self.arm_halfword(insn, pc)
            if insn & 0x01900000 == 0x01000000:
                # TST, TEQ, CMP, CMN without S: the status register moves.
                if insn & 0x0FB000F0 == 0x01000000:
                    return self.arm_mrs(insn, pc)
                if insn & 0x0FB000F0 == 0x01200000:
                    return self.arm_msr(insn, pc)
                return self.undefined(pc)
            return self.arm_dp(insn, pc)
        if top == 1:
            if insn & 0x01900000 == 0x01000000:
                if insn & 0x00200000:
                    return self.arm_msr(insn, pc)
                return self.undefined(pc)
            return self.arm_dp(insn, pc)
        if top == 2:
            return self.arm_ldr_str(insn, pc)
        if top == 3:
            if insn & 0x10:
                return self.undefined(pc)
            return self.arm_ldr_str(insn, pc)
        if top == 4:
            return self.arm_ldm_stm(insn, pc)
        if top == 5:
            target = pc + 8 + (sext(insn & 0xFFFFFF, 24) << 2)
            if insn & 0x01000000:
                self.put(14, pc + 4)
            return self.branch(target)
        if top == 6:
            # LDC and STC: there is no coprocessor.
            return self.undefined(pc)
        if insn & 0x01000000:
            return self.enter(EXC_SWI, pc + 4)
        # CDP, MRC, MCR: there is no coprocessor.
        return self.undefined(pc)

    def arm_bx(self, insn, pc):
        target = self.get(insn & 15, pc + 8)
        if target & 1:
            self.cpsr |= T_BIT
        elif target & 2:
            # ARM state at an address that is not a multiple of four.
            self.unp()
        self.branch(target)

    def alu(self, opcode, a, b, shifter_carry, set_flags):
        """The sixteen data-processing operations: the result (None for a
        comparison), with the flags written if `set_flags`."""
        c = self.flag(C_BIT)
        logical = opcode in (0, 1, 8, 9, 12, 13, 14, 15)
        if logical:
            r = [a & b, a ^ b, 0, 0, 0, 0, 0, 0, a & b, a ^ b, 0, 0,
                 a | b, b, a & ~b, ~b][opcode] & M32
            if set_flags:
                self.set_nz(r)
                self.set_c(shifter_carry)
        else:
            nb, na = ~b & M32, ~a & M32
            x, y, cin = {2: (a, nb, 1), 3: (b, na, 1), 4: (a, b, 0),
                         5: (a, b, c), 6: (a, nb, c), 7: (b, na, c),
                         10: (a, nb, 1), 11: (a, b, 0)}[opcode]
            r, n, z, cy, v = add_with_carry(x, y, cin)
            if set_flags:
                self.set_nzcv(n, z, cy, v)
        if 8 <= opcode <= 11:
            return None
        return r

    def arm_dp(self, insn, pc):
        opcode = (insn >> 21) & 15
        s = (insn >> 20) & 1
        rn = (insn >> 16) & 15
        rd = (insn >> 12) & 15
        c = self.flag(C_BIT)
        pc_value = pc + 8
        if insn & 0x02000000:
            rot = (insn >> 8) & 15
            b = ror(insn & 0xFF, 2 * rot)
            cout = c if rot == 0 else b >> 31
        else:
            rm = insn & 15
            kind = (insn >> 5) & 3
            if insn & 0x10:
                rs = (insn >> 8) & 15
                if 15 in (rm, rs, rn, rd):
                    self.unp()
                amount = self.get(rs, pc_value) & 0xFF
                b, cout = shift_by_register(kind, self.get(rm, pc_value),
                                            amount, c)
            else:
                b, cout = shift_by_immediate(kind, self.get(rm, pc_value),
                                             (insn >> 7) & 31, c)
        a = self.get(rn, pc_value)
        compare = 8 <= opcode <= 11
        if compare and rd != 0:
            # Rd should be zero in TST, TEQ, CMP and CMN; with 15 it is
            # the 26-bit TSTP family. UNPREDICTABLE, and Rd is ignored.
            if rd == 15:
                self.unp()
        to_pc = rd == 15 and s and not compare
        r = self.alu(opcode, a, b, cout, s and not to_pc)
        if to_pc:
            self.restore_cpsr()
        if r is not None:
            if rd == 15:
                self.branch(r)
            else:
                self.put(rd, r)

    def arm_mul(self, insn, pc):
        rd, rn, rs, rm = ((insn >> 16) & 15, (insn >> 12) & 15,
                          (insn >> 8) & 15, insn & 15)
        if 15 in (rd, rs, rm) or rd == rm:
            self.unp()
        r = self.get(rm, pc + 8) * self.get(rs, pc + 8)
        if insn & 0x00200000:
            if rn == 15:
                self.unp()
            r += self.get(rn, pc + 8)
        r &= M32
        if insn & 0x00100000:
            # N and Z. C is UNPREDICTABLE in ARMv4 and is left alone.
            self.set_nz(r)
            self.open_flags = C_BIT
        if rd != 15:
            self.put(rd, r)

    def arm_mull(self, insn, pc):
        hi, lo, rs, rm = ((insn >> 16) & 15, (insn >> 12) & 15,
                          (insn >> 8) & 15, insn & 15)
        if 15 in (hi, lo, rs, rm) or hi == lo or hi == rm or lo == rm:
            self.unp()
        a, b = self.get(rm, pc + 8), self.get(rs, pc + 8)
        if insn & 0x00400000:
            a, b = sext(a, 32), sext(b, 32)
        r = a * b
        if insn & 0x00200000:
            r += (self.get(hi, pc + 8) << 32) | self.get(lo, pc + 8)
        r &= (1 << 64) - 1
        if insn & 0x00100000:
            # N and Z of the 64-bit result. C and V are UNPREDICTABLE in
            # ARMv4 and are left alone.
            self.open_flags = C_BIT | V_BIT
            self.cpsr &= ~(N_BIT | Z_BIT) & M32
            if r >> 63:
                self.cpsr |= N_BIT
            if r == 0:
                self.cpsr |= Z_BIT
        if lo != 15:
            self.put(lo, r & M32)
        if hi != 15:
            self.put(hi, r >> 32)

    def arm_mrs(self, insn, pc):
        rd = (insn >> 12) & 15
        if insn & 0x00400000:
            if not self.has_spsr():
                self.unp()
            v = self.get_spsr()
        else:
            v = self.cpsr
        if rd == 15:
            # UNPREDICTABLE: it is a write to the PC like any other.
            self.unp()
            self.branch(v)
        else:
            self.put(rd, v)

    def arm_msr(self, insn, pc):
        if insn & 0x02000000:
            v = ror(insn & 0xFF, 2 * ((insn >> 8) & 15))
        else:
            if insn & 15 == 15:
                self.unp()
            v = self.get(insn & 15, pc + 8)
        mask = 0
        if insn & 0x00080000:
            mask |= 0xF0000000
        if insn & 0x00010000:
            mask |= 0x000000FF
        if insn & 0x00400000:
            if self.has_spsr():
                slot = SPSR_SLOT[self.mode]
                self.spsr[slot] = psr(self.spsr[slot] & ~mask | v & mask)
            else:
                self.unp()
            return
        if self.mode == USR:
            mask &= 0xF0000000
        if mask & 0xFF:
            if (v ^ self.cpsr) & T_BIT:
                # MSR must not change the T bit: UNPREDICTABLE, and here
                # the bit keeps its value.
                self.unp()
            mask &= ~T_BIT
            if (v & 0x1F) not in (USR, FIQ, IRQ, SVC, ABT, UND, SYS):
                self.unp()
        self.cpsr = psr(self.cpsr & ~mask | v & mask)

    def single(self, pc, load, rn, rd, offset, pre, up, wb, size, signed,
               base_pc, store_pc):
        """One load or store with its addressing mode. `wb` is whether the
        base is written: always for a post-indexed access."""
        base = self.get(rn, base_pc)
        moved = (base + offset if up else base - offset) & M32
        addr = moved if pre else base
        wb = wb or not pre
        if wb and rn == 15:
            self.unp()
        if wb and rn == rd:
            self.unp()
        if load:
            value = self.load(addr, size, signed)
            if wb and rn != 15:
                self.put(rn, moved)
            if rd == 15:
                # ARMv4T: a load to the PC does not change state.
                if size != 4:
                    self.unp()
                self.branch(value)
            else:
                self.put(rd, value)
        else:
            self.store(addr, size, self.get(rd, store_pc))
            if wb and rn != 15:
                self.put(rn, moved)

    def arm_ldr_str(self, insn, pc):
        if insn & 0x02000000:
            rm = insn & 15
            if rm == 15:
                self.unp()
            offset, _ = shift_by_immediate((insn >> 5) & 3,
                                           self.get(rm, pc + 8),
                                           (insn >> 7) & 31, self.flag(C_BIT))
        else:
            offset = insn & 0xFFF
        pre = bool(insn & 0x01000000)
        self.single(pc, bool(insn & 0x00100000), (insn >> 16) & 15,
                    (insn >> 12) & 15, offset, pre, bool(insn & 0x00800000),
                    bool(insn & 0x00200000),
                    1 if insn & 0x00400000 else 4, False, pc + 8, pc + 12)

    def arm_halfword(self, insn, pc):
        load = bool(insn & 0x00100000)
        sh = (insn >> 5) & 3
        if not load and sh != 1:
            # The encodings ARMv5TE later gave to LDRD and STRD.
            return self.undefined(pc)
        if insn & 0x00400000:
            offset = ((insn >> 4) & 0xF0) | (insn & 15)
        else:
            if insn & 15 == 15:
                self.unp()
            offset = self.get(insn & 15, pc + 8)
        rd = (insn >> 12) & 15
        if rd == 15:
            self.unp()
        self.single(pc, load, (insn >> 16) & 15, rd, offset,
                    bool(insn & 0x01000000), bool(insn & 0x00800000),
                    bool(insn & 0x00200000), 1 if sh == 2 else 2, sh != 1,
                    pc + 8, pc + 12)

    def arm_swp(self, insn, pc):
        rn, rd, rm = (insn >> 16) & 15, (insn >> 12) & 15, insn & 15
        if 15 in (rn, rd, rm) or rn in (rd, rm):
            self.unp()
        size = 1 if insn & 0x00400000 else 4
        addr = self.get(rn, pc + 8)
        value = self.load(addr, size)
        self.store(addr, size, self.get(rm, pc + 12))
        if rd != 15:
            self.put(rd, value)

    def block(self, load, rn, listed, pre, up, s, wb, store_pc, thumb=False):
        """LDM and STM, and the Thumb PUSH, POP, LDMIA and STMIA."""
        count = bin(listed).count("1")
        # The PC as a base is UNPREDICTABLE; it reads as it does anywhere.
        base = self.get(rn, store_pc - 4)
        final = (base + 4 * count if up else base - 4 * count) & M32
        if up:
            addr = base + 4 if pre else base
        else:
            addr = final if pre else final + 4
        if rn == 15 or count == 0:
            self.unp()
        user_bank = s and not (load and listed & 0x8000)
        if user_bank and wb:
            self.unp()
        if s and not self.has_spsr():
            self.unp()
        bank = USR if user_bank else None
        if load and wb and listed >> rn & 1:
            # The loaded value wins over the written-back one. That is
            # the rule for the Thumb LDMIA; for the ARM LDM with
            # writeback it is UNPREDICTABLE.
            if not thumb:
                self.unp()
            wb = False
        first = True
        held = None
        # The base is written in the mode the instruction started in, even
        # when loading the PC restores another.
        mode = self.mode
        for r in range(16):
            if not listed >> r & 1:
                continue
            if load:
                word = self.bus_read(addr)
                if r == 15:
                    if s:
                        self.restore_cpsr()
                    self.branch(word)
                elif r == rn and not user_bank:
                    # The base itself: written only once nothing can abort.
                    held = word
                else:
                    self.put(r, word, bank)
            else:
                if r == rn and not first and wb and not user_bank and rn != 15:
                    # The base, not first in the list: UNPREDICTABLE, and
                    # the value stored is the written-back one. (Not the
                    # PC, which is never written back: it is stored as
                    # it is stored anywhere.)
                    self.unp()
                    value = final
                else:
                    value = self.get(r, store_pc, bank)
                self.bus_write(addr, 0xF, value)
            addr += 4
            first = False
        if held is not None:
            self.put(rn, held, mode)
        elif wb and rn != 15:
            self.put(rn, final, mode)

    def arm_ldm_stm(self, insn, pc):
        self.block(bool(insn & 0x00100000), (insn >> 16) & 15, insn & 0xFFFF,
                   bool(insn & 0x01000000), bool(insn & 0x00800000),
                   bool(insn & 0x00400000), bool(insn & 0x00200000), pc + 12)

    # -- Thumb state -------------------------------------------------------

    def thumb_insn(self, insn, pc):
        top = insn >> 13
        rd = insn & 7
        rs = (insn >> 3) & 7
        c = self.flag(C_BIT)
        if top == 0:
            kind = (insn >> 11) & 3
            if kind != 3:
                # Format 1: move shifted register.
                r, cout = shift_by_immediate(kind, self.get(rs),
                                             (insn >> 6) & 31, c)
                self.set_nz(r)
                self.set_c(cout)
                return self.put(rd, r)
            # Format 2: add and subtract.
            b = (insn >> 6) & 7
            if not insn & 0x0400:
                b = self.get(b)
            return self.put(rd, self.alu(2 if insn & 0x0200 else 4,
                                         self.get(rs), b, c, True))
        if top == 1:
            # Format 3: move, compare, add, subtract an immediate.
            rd = (insn >> 8) & 7
            imm = insn & 0xFF
            op = (insn >> 11) & 3
            r = self.alu([13, 10, 4, 2][op], self.get(rd), imm, c, True)
            if r is not None:
                self.put(rd, r)
            return None
        if top == 2:
            if insn & 0x1C00 == 0x0000:
                return self.thumb_alu(insn, rd, rs, c)
            if insn & 0x1C00 == 0x0400:
                return self.thumb_hi(insn, pc)
            if insn & 0x1800 == 0x0800:
                # Format 6: PC-relative load.
                addr = ((pc + 4) & ~3) + ((insn & 0xFF) << 2)
                return self.put((insn >> 8) & 7, self.load(addr, 4))
            ro = self.get((insn >> 6) & 7)
            addr = (self.get(rs) + ro) & M32
            if insn & 0x0200:
                # Format 8: sign-extended byte and half-word.
                op = (insn >> 10) & 3
                if op == 0:
                    return self.store(addr, 2, self.get(rd))
                if op == 1:
                    return self.put(rd, self.load(addr, 1, True))
                if op == 2:
                    return self.put(rd, self.load(addr, 2))
                return self.put(rd, self.load(addr, 2, True))
            # Format 7: load and store with a register offset.
            size = 1 if insn & 0x0400 else 4
            if insn & 0x0800:
                return self.put(rd, self.load(addr, size))
            return self.store(addr, size, self.get(rd))
        if top == 3:
            # Format 9: load and store with an immediate offset.
            imm = (insn >> 6) & 31
            size = 1 if insn & 0x1000 else 4
            addr = (self.get(rs) + imm * size) & M32
            if insn & 0x0800:
                return self.put(rd, self.load(addr, size))
            return self.store(addr, size, self.get(rd))
        if top == 4:
            if not insn & 0x1000:
                # Format 10: half-word with an immediate offset.
                addr = (self.get(rs) + (((insn >> 6) & 31) << 1)) & M32
                if insn & 0x0800:
                    return self.put(rd, self.load(addr, 2))
                return self.store(addr, 2, self.get(rd))
            # Format 11: SP-relative.
            rd = (insn >> 8) & 7
            addr = (self.get(13) + ((insn & 0xFF) << 2)) & M32
            if insn & 0x0800:
                return self.put(rd, self.load(addr, 4))
            return self.store(addr, 4, self.get(rd))
        if top == 5:
            if not insn & 0x1000:
                # Format 12: an address from the PC or the SP.
                base = self.get(13) if insn & 0x0800 else (pc + 4) & ~3
                return self.put((insn >> 8) & 7, base + ((insn & 0xFF) << 2))
            if insn & 0x0F00 == 0x0000:
                # Format 13: move the stack pointer.
                imm = (insn & 0x7F) << 2
                sp = self.get(13)
                return self.put(13, sp - imm if insn & 0x80 else sp + imm)
            if insn & 0x0600 == 0x0400:
                # Format 14: PUSH and POP.
                listed = insn & 0xFF
                if insn & 0x0800:
                    if insn & 0x0100:
                        listed |= 0x8000
                    return self.block(True, 13, listed, False, True, False,
                                      True, 0)
                if insn & 0x0100:
                    listed |= 0x4000
                return self.block(False, 13, listed, True, False, False,
                                  True, 0)
            return self.undefined(pc)
        if top == 6:
            if not insn & 0x1000:
                # Format 15: multiple load and store.
                return self.block(bool(insn & 0x0800), (insn >> 8) & 7,
                                  insn & 0xFF, False, True, False, True, 0,
                                  True)
            cond = (insn >> 8) & 15
            if cond == 15:
                # Format 17.
                return self.enter(EXC_SWI, pc + 2)
            if cond == 14:
                return self.undefined(pc)
            # Format 16: conditional branch.
            if self.condition(cond):
                self.branch(pc + 4 + (sext(insn & 0xFF, 8) << 1))
            return None
        # top == 7
        kind = (insn >> 11) & 3
        if kind == 0:
            # Format 18: unconditional branch.
            return self.branch(pc + 4 + (sext(insn & 0x7FF, 11) << 1))
        if kind == 2:
            # Format 19, first half: the upper part of the offset.
            return self.put(14, pc + 4 + (sext(insn & 0x7FF, 11) << 12))
        if kind == 3:
            # Format 19, second half.
            target = self.get(14) + ((insn & 0x7FF) << 1)
            self.put(14, (pc + 2) | 1)
            return self.branch(target)
        # 11101: the BLX suffix of ARMv5T.
        return self.undefined(pc)

    def thumb_alu(self, insn, rd, rs, c):
        """Format 4: the sixteen register-to-register operations."""
        op = (insn >> 6) & 15
        a, b = self.get(rd), self.get(rs)
        if op in (2, 3, 4, 7):
            r, cout = shift_by_register({2: 0, 3: 1, 4: 2, 7: 3}[op], a,
                                        b & 0xFF, c)
            self.set_nz(r)
            self.set_c(cout)
            return self.put(rd, r)
        if op == 9:  # NEG
            return self.put(rd, self.alu(3, b, 0, c, True))
        if op == 13:  # MUL: N and Z; C is UNPREDICTABLE and left alone.
            r = (a * b) & M32
            self.set_nz(r)
            self.open_flags = C_BIT
            return self.put(rd, r)
        opcode = {0: 0, 1: 1, 5: 5, 6: 6, 8: 8, 10: 10, 11: 11, 12: 12,
                  14: 14, 15: 15}[op]
        r = self.alu(opcode, a, b, c, True)
        if r is not None:
            self.put(rd, r)
        return None

    def thumb_hi(self, insn, pc):
        """Format 5: the high registers and BX."""
        op = (insn >> 8) & 3
        rd = (insn & 7) | ((insn >> 4) & 8)
        rs = (insn >> 3) & 15
        b = self.get(rs, pc + 4)
        if op == 3:
            if insn & 0x80:
                # H1 should be zero (the encoding is BLX in ARMv5T):
                # UNPREDICTABLE, and here the bit is ignored.
                self.unp()
            if not b & 1:
                self.cpsr &= ~T_BIT & M32
                if b & 2:
                    self.unp()
            return self.branch(b)
        if not insn & 0xC0:
            self.unp()
        if op == 1:
            self.alu(10, self.get(rd, pc + 4), b, 0, True)
            return None
        r = (self.get(rd, pc + 4) + b) & M32 if op == 0 else b
        if rd == 15:
            return self.branch(r)
        return self.put(rd, r)


# ---------------------------------------------------------------------------
# A memory for programs

class Memory:
    """A bus over a dictionary of words, for the generator and the tests.

    Addresses wrap at `size` bytes, writes below `rom` are dropped, and
    `abort_fetch` / `abort_data` name the next accesses to abort: the
    first is a flag, the second counts data accesses from one.
    """

    def __init__(self, size=0x10000, rom=0x40):
        self.size = size
        self.rom = rom
        self.words = {}
        self.abort_fetch = False
        self.abort_data = 0
        self.default = lambda addr: 0

    def word(self, addr):
        addr &= self.size - 4
        if addr not in self.words:
            self.words[addr] = self.default(addr) & M32
        return self.words[addr]

    def fetch(self, addr):
        abort, self.abort_fetch = self.abort_fetch, False
        return self.word(addr), abort

    def tick(self):
        if self.abort_data:
            self.abort_data -= 1
            if self.abort_data == 0:
                raise DataAbort()

    def read(self, addr):
        self.tick()
        return self.word(addr)

    def write(self, addr, be, data):
        self.tick()
        addr &= self.size - 4
        if addr < self.rom:
            return
        old = self.word(addr)
        for lane in range(4):
            if be >> lane & 1:
                m = 0xFF << (8 * lane)
                old = old & ~m | data & m
        self.words[addr] = old


def selftest():
    """A few instructions whose results are worked out by hand."""
    mem = Memory()
    cpu = Cpu(mem)
    program = [
        0xE3A00001,  # mov   r0, #1
        0xE1B01FA0,  # movs  r1, r0, lsr #31   -> 0, Z set, C clear
        0xE1B02020,  # movs  r2, r0, lsr #32   -> 0, C = r0[31] = 0
        0xE3E03000,  # mvn   r3, #0
        0xE1B04023,  # movs  r4, r3, lsr #32   -> 0, C = 1
        0xE0A45003,  # adc   r5, r4, r3        -> 0 + ffffffff + 1 = 0
        0xE92D0021,  # stmdb sp!, {r0, r5}
        0xE8BD00C0,  # ldmia sp!, {r6, r7}
    ]
    for i, w in enumerate(program):
        mem.words[0x100 + 4 * i] = w
    cpu.pc = 0x100
    cpu.regs[phys(SVC, 13)] = 0x8000
    for _ in program:
        cpu.event()
    assert cpu.regs[1] == 0 and cpu.regs[2] == 0 and cpu.regs[4] == 0
    assert cpu.flag(C_BIT) == 1, "the carry out of LSR #32 is bit 31"
    assert cpu.regs[5] == 0
    assert cpu.regs[6] == 1 and cpu.regs[7] == 0
    assert cpu.regs[phys(SVC, 13)] == 0x8000
    print("armv4t_model: selftest passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["selftest"]:
        selftest()
    else:
        print(__doc__)
        sys.exit(2)
