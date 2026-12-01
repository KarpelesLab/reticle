#!/usr/bin/env python3
"""Instruction streams for `ip/cpu/armv4t`, with what each instruction does.

A stream is a program and its retirement trace according to
`armv4t_model.py`: for every instruction the address, the word, the state,
the exception it took, the CPSR and SPSR afterwards, each register it
wrote and each data access it made. `tests/ip_armv4t.rs` runs the program
on the core and holds the core's trace port to the file line for line.

The program is not written and then run: it is written *as* it runs. The
generator executes the model; when the model's PC reaches a word nothing
has defined yet, an instruction is made up for the state the machine is in
at that moment, tried on a copy of the machine, and kept only if

  * the model does not call it UNPREDICTABLE in that state,
  * its data accesses fall in the data half of the memory, and
  * a jump lands in the code half, on a word nothing has defined.

So every instruction in a stream is one the manual defines the result of,
whatever the registers held when it was reached, and the streams still
load, store, branch and change mode and state through values they
computed. Interrupts and aborts are injected at random and the handlers
return, so an aborted instruction is run again -- which is the test that
an abort left the machine restartable.

The machine around the core, which the Rust test builds too:

  * 64 KiB of memory at every address (the address is taken modulo 64 KiB);
    0x0100..0x7FFF holds code and 0x8000..0xFFFF data;
  * writes below 0x40 are dropped: the vectors and their handlers are ROM;
  * execution starts at the reset vector, in Supervisor mode.

The trace file:

  m ADDR WORD        a word of the initial memory
  i N / f N          the IRQ / FIQ line is N from the moment the previous
                     record retires
  a N                the Nth data access of the next record is aborted
  p                  the fetch of the next record is aborted
  PC INSN T EXC CPSR SPSR [rN=V ...] [mr:ADDR ...] [mw:ADDR:BE:DATA ...]
                     one retired instruction or exception entry

Usage:
  armv4t_gen.py corpus DIR              the committed corpus, from fixed seeds
  armv4t_gen.py stream SEED EVENTS KIND OUT
                                        KIND is arm, thumb, mixed or faults
"""

import os
import random
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import armv4t_model as A  # noqa: E402

M32 = A.M32
SIZE = 0x10000
ROM = 0x40
CODE_LO, CODE_HI = 0x0100, 0x7800
DATA_LO = 0x8000

# The vectors and the two handlers that are more than one instruction.
ROM_CODE = {
    0x00: 0xEA00003E,  # b     0x100
    0x04: 0xE1B0F00E,  # movs  pc, lr           undefined: carry on
    0x08: 0xEA000004,  # b     0x20             SWI
    0x0C: 0xE25EF004,  # subs  pc, lr, #4       prefetch abort: again
    0x10: 0xE25EF008,  # subs  pc, lr, #8       data abort: again
    0x14: 0xE7F000F0,  # (undefined)
    0x18: 0xE25EF004,  # subs  pc, lr, #4       IRQ
    0x1C: 0xE25EF004,  # subs  pc, lr, #4       FIQ
    # SWI returns in System mode, whatever mode called it, so that a
    # stream that has dropped to User mode gets its privileges back.
    0x20: 0xE14FD000,  # mrs   sp, spsr
    0x24: 0xE38DD00F,  # orr   sp, sp, #15
    0x28: 0xE161F00D,  # msr   spsr_c, sp
    0x2C: 0xE1B0F00E,  # movs  pc, lr
}


def mix(seed, addr):
    """The word an untouched address holds: a hash of the address."""
    x = (addr * 0x9E3779B1 + seed * 0x85EBCA6B + 0x1234567) & M32
    x ^= x >> 15
    x = (x * 0x2C1B3C6D) & M32
    x ^= x >> 12
    x = (x * 0x297A2D39) & M32
    x ^= x >> 15
    return x


class TrialBus:
    """A bus over a copy: nothing an instruction does through it lasts."""

    def __init__(self, gen, at, word):
        self.gen = gen
        self.at = at
        self.word = word
        self.over = {}
        self.reads = []
        self.writes = []

    def peek(self, addr):
        addr &= SIZE - 4
        if addr in self.over:
            return self.over[addr]
        if addr in self.gen.mem.words:
            return self.gen.mem.words[addr]
        return mix(self.gen.seed, addr)

    def fetch(self, addr):
        if addr & (SIZE - 4) == self.at:
            return self.word, False
        return self.peek(addr), False

    def read(self, addr):
        self.reads.append(addr & (SIZE - 4))
        return self.peek(addr)

    def write(self, addr, be, data):
        addr &= SIZE - 4
        self.writes.append(addr)
        if addr < ROM:
            return
        old = self.peek(addr)
        for lane in range(4):
            if be >> lane & 1:
                m = 0xFF << (8 * lane)
                old = old & ~m | data & m
        self.over[addr] = old


# -- a few encoders, for the sequences that have to be exact ---------------

def dp(opcode, s, rn, rd, operand, cond=14):
    return (cond << 28) | (opcode << 21) | (s << 20) | (rn << 16) | (rd << 12) | operand


def imm(value, rot=0):
    return 0x02000000 | (rot << 8) | value


def shifted(rm, kind, amount):
    return (amount << 7) | (kind << 5) | rm


def shifted_by(rm, kind, rs):
    return (rs << 8) | (kind << 5) | 0x10 | rm


AND, EOR, SUB, RSB, ADD, ADC, SBC, RSC, TST, TEQ, CMP, CMN, ORR, MOV, BIC, MVN = range(16)
LSL, LSR, ASR, ROR = range(4)


def constant(rd, value):
    """Four instructions that leave any 32-bit value in rd."""
    out = [dp(MOV, 0, 0, rd, imm(value & 0xFF))]
    for k in (1, 2, 3):
        out.append(dp(ORR, 0, rd, rd, imm((value >> (8 * k)) & 0xFF, 16 - 4 * k)))
    return out


def directed():
    """Sequences aimed at the corners a random stream reaches too rarely:
    each shifter form's carry out, the base register in a block transfer,
    and a return through LDM."""
    seq = []
    seq += constant(0, 0x80000001)
    seq += constant(9, 0x7FFFFFFE)
    # r4 collects the carry after each shift: adc r4, r4, r4.
    collect = dp(ADC, 0, 4, 4, shifted(4, LSL, 0))
    for src in (0, 9):
        for kind in (LSL, LSR, ASR, ROR):
            for amount in (0, 1, 31):
                # LSL #0; LSR #32, ASR #32 and RRX as the zero amounts.
                seq += [dp(MOV, 1, 0, 1, shifted(src, kind, amount)), collect]
        for amount in (0, 1, 31, 32, 33, 64, 255, 256):
            seq += constant(3, amount)
            for kind in (LSL, LSR, ASR, ROR):
                seq += [dp(MOV, 1, 0, 1, shifted_by(src, kind, 3)), collect]
    # Flag-setting arithmetic at the edges.
    for a, b in ((0x7FFFFFFF, 1), (0x80000000, 0x80000000), (0, 0),
                 (0xFFFFFFFF, 1)):
        seq += constant(1, a) + constant(2, b)
        for op in (ADD, ADC, SUB, SBC, RSB, RSC, CMP, CMN):
            seq += [dp(op, 1, 1, 6, shifted(2, LSL, 0)), collect]
    # Block transfers around the base register.
    seq += constant(5, 0x00008100) + constant(6, 0xCAFE0006)
    seq += [
        0xE8A50060,  # stmia r5!, {r5, r6}   base first: its old value
        0xE9150060,  # ldmdb r5, {r5, r6}    base in the list, no writeback
        0xE1A07005,  # mov   r7, r5
    ]
    seq += constant(5, 0x00008200)
    seq += [
        0xE92500C1,  # stmdb r5!, {r0, r6, r7}
        0xE8B500C2,  # ldmia r5!, {r1, r6, r7}
        0xE9A500C1,  # stmib r5!, {r0, r6, r7}
        0xE83500C2,  # ldmda r5!, {r1, r6, r7}
        0xE8C56001,  # stmia r5, {r0, sp, lr}^   the user registers
        0xE8D56002,  # ldmia r5, {r1, sp, lr}^
    ]
    # A return through LDM with the S bit: the CPSR comes back from the
    # SPSR. The stacked PC is the instruction after the LDM.
    seq += [
        0xE10F0000,  # mrs   r0, cpsr
        0xE3C0001F,  # bic   r0, r0, #31
        0xE380001F,  # orr   r0, r0, #31        System mode
        0xE169F000,  # msr   spsr_fc, r0
        0xE28F0008,  # add   r0, pc, #8         -> the word after the LDM
        0xE8A50001,  # stmia r5!, {r0}
        0xE9758000,  # ldmdb r5!, {pc}^
        0xE1A00000,  # nop                      (skipped)
        0xE1A00000,  # nop
    ]
    return seq


def directed_thumb():
    """The Thumb block transfers around the base register."""
    return [
        0x2581,  # mov   r5, #0x81
        0x022D,  # lsl   r5, r5, #8      0x8100
        0xC560,  # stmia r5!, {r5, r6}   base first: its old value
        0x3D08,  # sub   r5, #8
        0xCD60,  # ldmia r5!, {r5, r6}   base in the list: the loaded value
        0x46AD,  # mov   sp, r5
        0xB4C3,  # push  {r0, r1, r6, r7}
        0xBCC6,  # pop   {r1, r2, r6, r7}
    ]


class Stop(Exception):
    pass


class Gen:
    def __init__(self, seed, kind):
        self.seed = seed
        self.kind = kind
        self.rng = random.Random(seed)
        self.mem = A.Memory(SIZE, ROM)
        self.init = {}
        self.mem.default = self.first_touch
        self.cpu = A.Cpu(self.mem)
        # Addresses of instructions written as code, with their state.
        self.code = set()
        # Words whose upper half-word is still to be written.
        self.pending = set()
        self.queue = []
        self.strict = 0
        self.out = []
        self.fresh = 0x0400
        self.stats = {}
        for addr, word in ROM_CODE.items():
            self.place_word(addr, word)
            self.code.add((addr, False))
        self.thumb_share = {"arm": 0.0, "thumb": 0.9, "mixed": 0.5,
                            "faults": 0.4, "directed": 0.3}[kind]
        self.fault_rate = 0.12 if kind == "faults" else 0.03
        self.irq_until = None
        self.fiq_until = None

    def count(self, what):
        self.stats[what] = self.stats.get(what, 0) + 1

    # -- memory ------------------------------------------------------------

    def first_touch(self, addr):
        word = mix(self.seed, addr)
        self.init[addr] = word
        return word

    def place_word(self, addr, word):
        addr &= SIZE - 4
        self.mem.words[addr] = word & M32
        self.init[addr] = word & M32

    def known(self, addr):
        return addr & (SIZE - 4) in self.mem.words

    def in_code(self, addr):
        return CODE_LO <= addr & (SIZE - 1) < CODE_HI

    def new_place(self):
        """An address in the code half that nothing has defined."""
        for _ in range(400):
            self.fresh += 0x40 + 4 * self.rng.randrange(16)
            if self.fresh >= CODE_HI - 0x100:
                self.fresh = CODE_LO + 0x100 + 4 * self.rng.randrange(64)
            if not any(self.known(self.fresh + 4 * k) for k in range(8)):
                return self.fresh
        raise Stop("the code half is full")

    # -- candidates --------------------------------------------------------

    def reg(self, low=False):
        r = self.rng.randrange(16)
        if low or self.rng.random() < 0.6:
            r &= 7
        return r

    def arm_candidate(self, pc):
        rng = self.rng
        cond = 14 if rng.random() < 0.75 else rng.randrange(15)
        c = cond << 28
        pick = rng.random() * 100
        rn, rd, rm, rs = self.reg(), self.reg(), self.reg(), self.reg()
        opcode = rng.randrange(16)
        s = rng.randrange(2) if not 8 <= opcode <= 11 else 1
        base = c | (opcode << 21) | (s << 20) | (rn << 16) | (rd << 12)
        if pick < 14:
            return base | imm(rng.randrange(256), rng.randrange(16))
        if pick < 30:
            amount = 0 if rng.random() < 0.3 else rng.randrange(32)
            return base | shifted(rm, rng.randrange(4), amount)
        if pick < 40:
            return base | shifted_by(rm, rng.randrange(4), rs)
        if pick < 44:
            return c | (rng.randrange(4) << 20) | (rd << 16) | (rn << 12) | (rs << 8) | 0x90 | rm
        if pick < 49:
            return c | 0x00800000 | (rng.randrange(8) << 20) | (rd << 16) | (rn << 12) | (rs << 8) | 0x90 | rm
        if pick < 51:
            return c | 0x010F0000 | (rng.randrange(2) << 22) | (rd << 12)
        if pick < 55:
            which = rng.randrange(2) << 22
            mask = rng.choice([8, 8, 9, 1]) << 16
            if rng.random() < 0.5:
                return c | 0x0120F000 | which | mask | rm
            mode = rng.choice([A.USR, A.FIQ, A.IRQ, A.SVC, A.ABT, A.UND,
                               A.SYS, A.SYS, A.SVC])
            if rng.random() < 0.85 and mode == A.USR:
                mode = A.SYS
            value = mode | (rng.randrange(4) << 6)
            if mask == 8 << 16:
                return c | 0x0320F000 | which | mask | (rng.randrange(16) << 8) | rng.randrange(256)
            return c | 0x0320F000 | which | mask | value
        if pick < 66:
            offset = rng.randrange(4096) if rng.random() < 0.3 else rng.randrange(64)
            return c | 0x04000000 | (rng.randrange(32) << 20) | (rn << 16) | (rd << 12) | offset
        if pick < 72:
            amount = 0 if rng.random() < 0.4 else rng.randrange(32)
            return c | 0x06000000 | (rng.randrange(32) << 20) | (rn << 16) | (rd << 12) | shifted(rm, rng.randrange(4), amount)
        if pick < 80:
            puiwl = rng.randrange(32)
            sh = rng.choice([1, 2, 3]) if puiwl & 1 else 1
            return c | (puiwl << 20) | (rn << 16) | (rd << 12) | (rng.randrange(16) << 8) | 0x90 | (sh << 5) | rng.randrange(16)
        if pick < 89:
            listed = rng.randrange(1 << 16)
            if rng.random() < 0.5:
                listed &= rng.randrange(1 << 16)
            if rng.random() < 0.8:
                listed &= 0x7FFF
            puswl = rng.randrange(32)
            if rng.random() < 0.8:
                puswl &= ~4
            return c | 0x08000000 | (puswl << 20) | (rn << 16) | listed
        if pick < 91:
            return c | 0x01000090 | (rng.randrange(2) << 22) | (rn << 16) | (rd << 12) | rm
        if pick < 95:
            target = pc + 8 + 4 * rng.randrange(1, 12) if rng.random() < 0.6 else \
                (pc & ~(SIZE - 1)) | self.new_place()
            return c | 0x0A000000 | (rng.randrange(2) << 24) | (((target - pc - 8) >> 2) & 0xFFFFFF)
        if pick < 96.5:
            return c | 0x0F000000 | rng.randrange(1 << 24)
        if pick < 97.5:
            return c | 0x06000010 | rng.randrange(1 << 25) & 0x01FFFFEF | 0x10
        if pick < 98.5:
            return c | rng.choice([0x0C000000, 0x0E000000]) | rng.randrange(1 << 24)
        return rng.randrange(1 << 32)

    def thumb_candidate(self, pc):
        rng = self.rng
        pick = rng.random() * 100
        r3 = lambda: rng.randrange(8)  # noqa: E731
        low = rng.randrange(1 << 11)
        if pick < 8:
            return (rng.randrange(3) << 11) | (0 if rng.random() < 0.3 else low & 0x7C0) | low & 0x3F
        if pick < 16:
            return 0x1800 | low
        if pick < 26:
            return 0x2000 | (rng.randrange(4) << 11) | low
        if pick < 42:
            return 0x4000 | low & 0x3FF
        if pick < 50:
            return 0x4400 | low & 0x3FF
        if pick < 54:
            return 0x4800 | low
        if pick < 62:
            return 0x5000 | (rng.randrange(8) << 9) | low & 0x1FF
        if pick < 70:
            return 0x6000 | (rng.randrange(4) << 11) | low
        if pick < 75:
            return 0x8000 | (rng.randrange(2) << 11) | low
        if pick < 79:
            return 0x9000 | (rng.randrange(2) << 11) | low
        if pick < 82:
            return 0xA000 | (rng.randrange(2) << 11) | low
        if pick < 84:
            return 0xB000 | low & 0xFF
        if pick < 89:
            return 0xB400 | (rng.randrange(2) << 11) | low & 0x1FF
        if pick < 93:
            return 0xC000 | (rng.randrange(2) << 11) | low
        if pick < 96:
            cond = rng.randrange(14)
            return 0xD000 | (cond << 8) | rng.randrange(1, 12)
        if pick < 97:
            return 0xE000 | rng.randrange(1, 12)
        if pick < 98:
            return 0xDF00 | low & 0xFF
        if pick < 98.6:
            return rng.choice([0xDE00 | low & 0xFF, 0xE800 | low,
                               0xB100 | low & 0xFF, 0xBE00 | low & 0xFF])
        if pick < 99.3:
            return 0xF000 | low
        return rng.randrange(1 << 16)

    def sequence(self, pc, thumb):
        """Now and then, several instructions that only make sense
        together: a change of state, or a call through BL."""
        rng = self.rng
        roll = rng.random()
        if thumb:
            if roll < 0.08 * (1 - self.thumb_share) + 0.004:
                # bx pc, from a word-aligned address, lands in ARM state
                # on the next word.
                seq = [] if pc & 2 == 0 else [0x46C0]
                return [(True, w) for w in seq + [0x4778]]
            if roll < 0.11:
                # BL forward, in its two halves.
                return [(True, 0xF000), (True, 0xF800 | rng.randrange(1, 10))]
            return None
        if roll < 0.12 * self.thumb_share and self.thumb_share > 0:
            # add r, pc, #1; bx r: Thumb state from the next word on.
            r = rng.randrange(13)
            return [(False, 0xE28F0001 | (r << 12)), (False, 0xE12FFF10 | r)]
        if roll < 0.15 and rng.random() < 0.3:
            # A jump through a register: build the address, then use it.
            r = rng.randrange(13)
            target = (pc & ~(SIZE - 1)) | self.new_place()
            how = rng.randrange(3)
            if how == 0:
                last = [dp(MOV, 0, 0, 15, shifted(r, LSL, 0))]
            elif how == 1:
                last = [0xE12FFF10 | r]
            else:
                # Through memory: store it, and load the PC.
                b = (r + 1) % 13
                last = constant(b, 0x8000 + 4 * rng.randrange(0x1000)) + [
                    0xE5800000 | (b << 16) | (r << 12),   # str r, [b]
                    0xE590F000 | (b << 16),               # ldr pc, [b]
                ]
            return [(False, w) for w in constant(r, target) + last]
        return None

    # -- trying an instruction ---------------------------------------------

    def compose(self, pc, thumb, insn):
        """The word at `pc` with `insn` in it."""
        at = pc & (SIZE - 4)
        if not thumb:
            return insn
        if pc & 2:
            old = self.mem.words[at] if at in self.mem.words else \
                mix(self.seed, at) & 0xFFFF
            return (old & 0xFFFF) | (insn << 16)
        return insn

    def trial(self, pc, thumb, word):
        """Runs the word at `pc` on a copy of the machine."""
        cpu = self.cpu
        saved = (cpu.regs[:], cpu.spsr[:], cpu.cpsr, cpu.pc, cpu.pending,
                 cpu.irq_line, cpu.fiq_line, cpu.bus)
        bus = TrialBus(self, pc & (SIZE - 4), word)
        cpu.bus = bus
        cpu.irq_line = cpu.fiq_line = False
        rec = cpu.event()
        result = (rec, cpu.pc, cpu.thumb, bus)
        (cpu.regs, cpu.spsr, cpu.cpsr, cpu.pc, cpu.pending, cpu.irq_line,
         cpu.fiq_line, cpu.bus) = saved
        return result

    def acceptable(self, pc, thumb, result, existing=False):
        rec, next_pc, next_thumb, bus = result
        if rec.unpredictable:
            return False
        for addr in bus.writes:
            if addr < DATA_LO:
                return False
        for addr in bus.reads:
            if addr < DATA_LO and (addr not in self.mem.words or addr in self.pending):
                return False
        if rec.exc != A.EXC_NONE:
            return True
        if next_pc == (pc + (2 if thumb else 4)) & M32 and next_thumb == thumb:
            return True
        if existing:
            return True
        # A jump: into the code half, onto a word nothing has defined.
        if not self.in_code(next_pc) or not self.in_code(next_pc + 8):
            return False
        if (next_pc ^ pc) & (SIZE - 4) == 0:
            return False
        return not self.known(next_pc)

    def write_code(self, pc, thumb, insn):
        at = pc & (SIZE - 4)
        if not thumb:
            self.place_word(at, insn)
        elif pc & 2:
            if at in self.pending:
                self.pending.discard(at)
                word = (self.mem.words[at] & 0xFFFF) | (insn << 16)
            else:
                word = (mix(self.seed, at) & 0xFFFF) | (insn << 16)
            self.place_word(at, word)
        else:
            self.place_word(at, insn)
            self.pending.add(at)
        self.code.add((pc & (SIZE - 1), thumb))

    def must_leave(self, pc, thumb):
        """Whether the next instruction has to be a jump: the code half is
        ending, or the word after this one is not code."""
        step = 2 if thumb else 4
        after = pc + step
        if not self.in_code(after + 16):
            return True
        if thumb and after & 2:
            return False
        return self.known(after) and (after & (SIZE - 1), thumb) not in self.code

    def leave(self, pc, thumb):
        """An unconditional jump to a new place."""
        if not thumb:
            target = (pc & ~(SIZE - 1)) | self.new_place()
            return 0xEA000000 | (((target - pc - 8) >> 2) & 0xFFFFFF)
        for k in range(2, 1000):
            target = pc + 4 + 2 * k
            if self.in_code(target + 16) and not self.known(target) and \
                    not self.known(target + 4):
                return 0xE000 | k
        raise Stop("no room for a Thumb branch")

    def generate(self, pc, thumb):
        """Defines the instruction at `pc`."""
        at = pc & (SIZE - 4)
        if self.queue:
            want_thumb, insn = self.queue[0]
            if want_thumb == thumb:
                result = self.trial(pc, thumb, self.compose(pc, thumb, insn))
                if self.acceptable(pc, thumb, result):
                    self.queue.pop(0)
                    self.strict = max(0, self.strict - 1)
                    return self.write_code(pc, thumb, insn)
            if self.strict:
                raise RuntimeError("the directed sequence does not run: "
                                   "%08x at %08x" % (insn, pc))
            self.queue = []
        if self.must_leave(pc, thumb):
            return self.write_code(pc, thumb, self.leave(pc, thumb))
        seq = self.sequence(pc, thumb)
        if seq:
            self.queue = seq
            return self.generate(pc, thumb)
        for _ in range(300):
            insn = self.thumb_candidate(pc) if thumb else self.arm_candidate(pc)
            result = self.trial(pc, thumb, self.compose(pc, thumb, insn))
            if self.acceptable(pc, thumb, result):
                return self.write_code(pc, thumb, insn)
        return self.write_code(pc, thumb, 0x46C0 if thumb else 0xE1A00000)

    # -- the run -----------------------------------------------------------

    def event(self):
        cpu = self.cpu
        rng = self.rng
        pc, thumb = cpu.pc, cpu.thumb
        low = pc & (SIZE - 1)
        entry = cpu.pending != A.EXC_NONE
        accesses = 0
        if not entry:
            at = pc & (SIZE - 4)
            if (low, thumb) not in self.code:
                if self.known(pc) and not (thumb and pc & 2 and at in self.pending):
                    raise Stop("ran into data at %08x" % pc)
                if low < CODE_LO or not self.in_code(pc + 8):
                    raise Stop("left the code half at %08x" % pc)
                self.generate(pc, thumb)
                result = self.trial(pc, thumb, self.mem.words[at])
            else:
                result = self.trial(pc, thumb, self.mem.words[at])
                if low >= ROM and not self.acceptable(pc, thumb, result, True):
                    raise Stop("an instruction met again is no longer defined")
            accesses = len(result[0].mem)
        # The lines move when the previous record retires.
        for name, attr, until in (("i", "irq_line", "irq_until"),
                                  ("f", "fiq_line", "fiq_until")):
            line = getattr(cpu, attr)
            if line:
                setattr(self, until, getattr(self, until) - 1)
                if getattr(self, until) <= 0:
                    setattr(cpu, attr, False)
                    self.out.append("%s 0" % name)
            elif rng.random() < self.fault_rate and low >= ROM:
                setattr(cpu, attr, True)
                setattr(self, until, rng.choice([1, 1, 1, 2, 3]))
                self.out.append("%s 1" % name)
        # No abort in Abort mode: the entry would overwrite the banked link
        # register the instruction may be using, and it could not be run
        # again -- which is the architecture's rule, not this core's.
        if not entry and low >= ROM and cpu.mode != A.ABT:
            if accesses and rng.random() < self.fault_rate * 2:
                n = rng.randrange(1, accesses + 1)
                self.mem.abort_data = n
                self.out.append("a %d" % n)
            elif rng.random() < self.fault_rate / 2:
                self.mem.abort_fetch = True
                self.out.append("p")
        rec = cpu.event()
        self.mem.abort_data = 0
        if rec.unpredictable:
            raise Stop("the model ran something UNPREDICTABLE")
        self.out.append(rec.line())
        self.count("thumb" if rec.thumb else "arm")
        if rec.exc:
            self.count(A.EXC_NAMES[rec.exc] + ("_thumb" if rec.thumb else "_arm"))

    def run(self, events, preamble=()):
        self.queue = list(preamble)
        self.strict = len(self.queue)
        why = "ran its %d events" % events
        try:
            for _ in range(events):
                self.event()
        except Stop as stop:
            why = "stopped early: %s" % stop
        return why

    def text(self, why):
        head = ["# armv4t retirement trace: tools/armv4t_gen.py, kind %s, seed %d"
                % (self.kind, self.seed),
                "# %d records, %s" % (sum(1 for l in self.out if len(l) > 20), why),
                "# " + " ".join("%s=%d" % kv for kv in sorted(self.stats.items()))]
        mem = ["m %04x %08x" % (a, w) for a, w in sorted(self.init.items())]
        return "\n".join(head + mem + self.out) + "\n"


def stream(seed, events, kind):
    gen = Gen(seed, kind)
    # Both interrupts enabled from the start: msr cpsr_c, #0x13.
    preamble = [(False, 0xE321F013)]
    if kind == "directed":
        preamble += [(False, w) for w in directed()]
        preamble += [(False, 0xE28F0001), (False, 0xE12FFF10)]
        preamble += [(True, w) for w in directed_thumb()]
    why = gen.run(events, preamble)
    return gen, gen.text(why)


CORPUS = [
    ("directed", 100, 1200, "directed"),
    ("arm", 1, 700, "arm"),
    ("thumb", 2, 700, "thumb"),
    ("mixed", 3, 700, "mixed"),
    ("faults", 4, 600, "faults"),
]


def main(argv):
    if len(argv) == 2 and argv[0] == "corpus":
        for name, seed, events, kind in CORPUS:
            gen, text = stream(seed, events, kind)
            path = os.path.join(argv[1], name + ".trace")
            with open(path, "w", newline="\n") as f:
                f.write(text)
            print("%-10s %s" % (name, text.split("\n")[1][2:]))
            print("           %s" % text.split("\n")[2][2:])
        return 0
    if len(argv) == 5 and argv[0] == "stream":
        gen, text = stream(int(argv[1]), int(argv[2]), argv[3])
        with open(argv[4], "w", newline="\n") as f:
            f.write(text)
        print(text.split("\n")[1][2:])
        return 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
