"""Programs for `tools/rv32imac_model.py` and the hardware to disagree about.

A generator of randomised programs with directed pieces in them. Every
program is self-contained: it sets up a trap handler that steps over
whatever trapped, fills the registers, runs a few hundred random items
and writes the halt register. An item is anything from one ALU
instruction to an excursion into user mode; `Gen.item` lists them.

The encoders in `Asm` are a third statement of the instruction formats,
typed from the manual's format tables and shared with neither decoder. A
mistake here costs nothing but coverage: the program then contains some
other instruction, and the model and the hardware still have to agree
about what that one does.

Programs are checked as they are made: the model must run each one to
its halt, so a generated program that hangs or sleeps for ever is a
generator fault and is reported as one.

Imported by `rv32imac_model.py` for its `gen` and `corpus` commands.
"""

import random

import rv32imac_model as model

DATA = 0xC000          # gp: 256 bytes of random data
DATA_S0 = DATA + 0x100  # s0: another 256, for C.LW and C.SW
DATA_SP = DATA + 0x200  # sp: another 256, for C.LWSP and C.SWSP
SAVE = DATA + 0x400    # the handler's two saved registers
DATA_WORDS = 0x300 // 4

SP, GP, TP, S0 = 2, 3, 4, 8
FREE = [1, 5, 6, 7] + list(range(9, 32))

# The committed corpus: name, kind, seed, configuration, items.
CORPUS = [
    ("full_mix_1", "mix", 1, "macu", 150),
    ("full_mix_2", "mix", 2, "macu", 150),
    ("full_mix_3", "mix", 3, "macu", 150),
    ("full_priv", "priv", 4, "macu", 110),
    ("full_flow", "flow", 5, "macu", 130),
    ("full_mem", "mem", 6, "macu", 130),
    ("min_mix", "mix", 7, "", 130),
    ("mc_mix", "mix", 8, "mc", 130),
    ("zau_mix", "mix", 9, "zau", 130),
    ("m_arith", "arith", 12, "m", 120),
    # Interrupted at random by the bench; see `Gen.prologue`.
    ("async_full", "async", 10, "macu", 160),
    ("async_min", "async", 11, "", 120),
]

WEIGHTS = {
    "mix": dict(alu=30, mem=16, branch=8, loop=3, jump=6, csr=8, atomic=6, illegal=4,
                env=2, irq=4, wfi=2, user=3, smc=2, fence=1, md=8, far=2),
    "priv": dict(alu=10, mem=4, branch=2, loop=1, jump=2, csr=20, atomic=2, illegal=8,
                 env=6, irq=12, wfi=6, user=10, smc=1, fence=1, md=1, far=1),
    "flow": dict(alu=14, mem=6, branch=22, loop=8, jump=22, csr=1, atomic=1, illegal=2,
                 env=1, irq=4, wfi=1, user=1, smc=4, fence=2, md=4, far=7),
    "mem": dict(alu=12, mem=40, branch=6, loop=4, jump=3, csr=1, atomic=18, illegal=1,
                env=1, irq=3, wfi=1, user=1, smc=3, fence=1, md=3, far=1),
    "arith": dict(alu=30, mem=6, branch=4, loop=2, jump=2, csr=1, atomic=0, illegal=1,
                  env=0, irq=0, wfi=0, user=0, smc=0, fence=0, md=50, far=1),
    # No LR/SC (a trap gives the reservation up), nothing that traps or
    # reads a CSR: what is left computes the same whenever it is interrupted.
    "async": dict(alu=30, mem=18, branch=10, loop=5, jump=10, csr=0, atomic=6, illegal=0,
                  env=0, irq=0, wfi=0, user=0, smc=2, fence=1, md=10, far=3),
}


# ---------------------------------------------------------------------------
# Encoders, from the format tables.
# ---------------------------------------------------------------------------

def enc_r(opcode, f3, f7, rd, rs1, rs2):
    return f7 << 25 | rs2 << 20 | rs1 << 15 | f3 << 12 | rd << 7 | opcode


def enc_i(opcode, f3, rd, rs1, imm):
    return (imm & 0xFFF) << 20 | rs1 << 15 | f3 << 12 | rd << 7 | opcode


def enc_s(opcode, f3, rs1, rs2, imm):
    imm &= 0xFFF
    return (imm >> 5) << 25 | rs2 << 20 | rs1 << 15 | f3 << 12 | (imm & 31) << 7 | opcode


def enc_b(f3, rs1, rs2, off):
    off &= 0x1FFF
    return ((off >> 12) << 31 | (off >> 5 & 0x3F) << 25 | rs2 << 20 | rs1 << 15 | f3 << 12
            | (off >> 1 & 0xF) << 8 | (off >> 11 & 1) << 7 | 0x63)


def enc_u(opcode, rd, imm20):
    return (imm20 & 0xFFFFF) << 12 | rd << 7 | opcode


def enc_j(rd, off):
    off &= 0x1FFFFF
    return ((off >> 20) << 31 | (off >> 1 & 0x3FF) << 21 | (off >> 11 & 1) << 20
            | (off >> 12 & 0xFF) << 12 | rd << 7 | 0x6F)


def b(value, hi, lo):
    return (value >> lo) & ((1 << (hi - lo + 1)) - 1)


def c_ci(f3, op, rd, imm6):
    return f3 << 13 | b(imm6, 5, 5) << 12 | rd << 7 | b(imm6, 4, 0) << 2 | op


def c_j(f3, off):
    return (f3 << 13 | b(off, 11, 11) << 12 | b(off, 4, 4) << 11 | b(off, 9, 8) << 9
            | b(off, 10, 10) << 8 | b(off, 6, 6) << 7 | b(off, 7, 7) << 6 | b(off, 3, 1) << 3
            | b(off, 5, 5) << 2 | 1)


def c_b(f3, rs1p, off):
    return (f3 << 13 | b(off, 8, 8) << 12 | b(off, 4, 3) << 10 | (rs1p - 8) << 7
            | b(off, 7, 6) << 5 | b(off, 2, 1) << 3 | b(off, 5, 5) << 2 | 1)


F3_BRANCH = {"beq": 0, "bne": 1, "blt": 4, "bge": 5, "bltu": 6, "bgeu": 7}
F3_LOAD = {"lb": 0, "lh": 1, "lw": 2, "lbu": 4, "lhu": 5}
F3_STORE = {"sb": 0, "sh": 1, "sw": 2}
F3_IMM = {"addi": 0, "slti": 2, "sltiu": 3, "xori": 4, "ori": 6, "andi": 7}
REG = {"add": (0, 0), "sub": (0, 0x20), "sll": (1, 0), "slt": (2, 0), "sltu": (3, 0),
       "xor": (4, 0), "srl": (5, 0), "sra": (5, 0x20), "or": (6, 0), "and": (7, 0),
       "mul": (0, 1), "mulh": (1, 1), "mulhsu": (2, 1), "mulhu": (3, 1),
       "div": (4, 1), "divu": (5, 1), "rem": (6, 1), "remu": (7, 1)}
F5_AMO = {"lr": 2, "sc": 3, "swap": 1, "add": 0, "xor": 4, "and": 12, "or": 8,
          "min": 16, "max": 20, "minu": 24, "maxu": 28}
F3_CSR = {"csrrw": 1, "csrrs": 2, "csrrc": 3, "csrrwi": 5, "csrrsi": 6, "csrrci": 7}

MSTATUS, MISA, MIE, MTVEC, MCOUNTEREN = 0x300, 0x301, 0x304, 0x305, 0x306
MSCRATCH, MEPC, MCAUSE, MTVAL, MIP = 0x340, 0x341, 0x342, 0x343, 0x344


class Asm:
    """Instructions with labels: sizes are fixed, so two passes resolve."""

    def __init__(self):
        self.items = []     # (size, function of (pc, labels) giving the bits)
        self.pc = 0
        self.labels = {}
        self.serial = 0

    def new_label(self):
        self.serial += 1
        return "L%d" % self.serial

    def label(self, name):
        self.labels[name] = self.pc

    def emit32(self, word):
        fn = word if callable(word) else (lambda pc, labels, w=word: w)
        self.items.append((4, fn))
        self.pc += 4

    def emit16(self, half):
        fn = half if callable(half) else (lambda pc, labels, h=half: h)
        self.items.append((2, fn))
        self.pc += 2

    def skip(self, size):
        """Leaves `size` bytes out of the image: a gap to jump across."""
        self.items.append((size, None))
        self.pc += size

    def align4(self, compressed):
        if self.pc & 2:
            if compressed:
                self.emit16(0x0001)      # C.NOP
            else:
                raise model.ModelError("misaligned without C")

    def image(self):
        """The program as 16-bit halves by byte address."""
        halves, pc = {}, 0
        for size, fn in self.items:
            if fn is not None:
                value = fn(pc, self.labels)
                halves[pc] = value & 0xFFFF
                if size == 4:
                    halves[pc + 2] = value >> 16 & 0xFFFF
            pc += size
        return halves

    # -- the base instructions --
    def op(self, name, rd, rs1, rs2):
        f3, f7 = REG[name]
        self.emit32(enc_r(0x33, f3, f7, rd, rs1, rs2))

    def opi(self, name, rd, rs1, imm):
        if name in ("slli", "srli", "srai"):
            f3 = 1 if name == "slli" else 5
            self.emit32(enc_r(0x13, f3, 0x20 if name == "srai" else 0, rd, rs1, imm & 31))
        else:
            self.emit32(enc_i(0x13, F3_IMM[name], rd, rs1, imm))

    def lui(self, rd, imm20):
        self.emit32(enc_u(0x37, rd, imm20))

    def auipc(self, rd, imm20):
        self.emit32(enc_u(0x17, rd, imm20))

    def li(self, rd, value):
        value &= model.M32
        low = model.sx(value, 12)
        high = ((value - low) >> 12) & 0xFFFFF
        if high:
            self.lui(rd, high)
            if low:
                self.opi("addi", rd, rd, low)
        else:
            self.opi("addi", rd, 0, low)

    def load(self, name, rd, rs1, imm):
        self.emit32(enc_i(0x03, F3_LOAD[name], rd, rs1, imm))

    def store(self, name, rs2, rs1, imm):
        self.emit32(enc_s(0x23, F3_STORE[name], rs1, rs2, imm))

    def branch(self, name, rs1, rs2, target):
        self.emit32(lambda pc, labels: enc_b(F3_BRANCH[name], rs1, rs2, labels[target] - pc))

    def jal(self, rd, target):
        self.emit32(lambda pc, labels: enc_j(rd, labels[target] - pc))

    def jalr(self, rd, rs1, imm):
        self.emit32(enc_i(0x67, 0, rd, rs1, imm))

    def csr(self, name, rd, addr, src):
        self.emit32(enc_i(0x73, F3_CSR[name], rd, src, addr))

    def amo(self, name, rd, rs1, rs2, order=0):
        self.emit32(enc_r(0x2F, 2, F5_AMO[name] << 2 | order, rd, rs1, rs2))

    def la(self, rd, target, bias=0):
        """auipc + addi: the address of a label, plus `bias`."""
        self.emit32(enc_u(0x17, rd, 0))
        self.emit32(lambda pc, labels: enc_i(0x13, 0, rd, rd, labels[target] - (pc - 4) + bias))


class Gen:
    def __init__(self, kind, seed, letters):
        self.rng = random.Random("%s/%d/%s" % (kind, seed, letters))
        self.cfg = model.Config(letters)
        self.weights = WEIGHTS[kind]
        self.asm = Asm()
        self.free = list(FREE)
        self.user = False
        self.depth = 0
        # An "async" program runs with every interrupt enabled and never
        # raises one itself: the bench does, at cycles of its choosing, and
        # the instructions outside the handler must retire exactly as they
        # do when nothing interrupts them.
        self.quiet = kind == "async"

    # -- choices --
    def reg(self):
        return self.rng.choice(self.free)

    def rd(self):
        return 0 if self.rng.random() < 0.04 else self.reg()

    def src(self):
        r = self.rng.random()
        if r < 0.06:
            return 0
        if r < 0.12:
            return self.rng.choice([SP, GP, S0])
        return self.reg()

    def creg(self):
        return self.rng.choice([r for r in self.free if 9 <= r <= 15] or [9])

    def imm12(self):
        r = self.rng.random()
        if r < 0.3:
            return self.rng.randint(-8, 8)
        if r < 0.4:
            return self.rng.choice([-2048, 2047, -1, 0, 1])
        return self.rng.randint(-2048, 2047)

    def value(self):
        r = self.rng.random()
        if r < 0.25:
            return self.rng.choice([0, 1, 2, model.M32, 0x8000_0000, 0x7FFF_FFFF, 0xFFFF_FFFE])
        if r < 0.4:
            return self.rng.randint(0, 40)
        return self.rng.getrandbits(32)

    # -- the fixed parts --
    def prologue(self):
        a, cfg = self.asm, self.cfg
        a.jal(0, "start")
        while a.pc < 0x40:
            a.emit32(0x0000_0013)
        # The vector table of vectored mode: every cause to the handler.
        a.label("vectors")
        for _ in range(12):
            a.jal(0, "handler")
        a.label("handler")
        a.csr("csrrw", 5, MSCRATCH, 5)
        a.store("sw", 6, 5, 0)
        a.store("sw", 7, 5, 4)
        a.csr("csrrs", 6, MCAUSE, 0)
        a.branch("blt", 6, 0, "handler_irq")
        # An exception: step over the instruction, whose length its low
        # two bits give.
        a.csr("csrrs", 7, MEPC, 0)
        if cfg.c:
            a.load("lhu", 6, 7, 0)
            a.opi("andi", 6, 6, 3)
            a.opi("addi", 6, 6, -3)
            a.opi("addi", 7, 7, 2)
            a.branch("bne", 6, 0, "handler_short")
            a.opi("addi", 7, 7, 2)
            a.label("handler_short")
        else:
            a.opi("addi", 7, 7, 4)
        a.csr("csrrw", 0, MEPC, 7)
        # An environment call from user mode is how a program gets back
        # to machine mode: return with MPP = M.
        a.csr("csrrs", 6, MCAUSE, 0)
        a.opi("addi", 6, 6, -8)
        a.branch("bne", 6, 0, "handler_out")
        a.li(6, 0x1800)
        a.csr("csrrs", 0, MSTATUS, 6)
        a.jal(0, "handler_out")
        a.label("handler_irq")
        a.lui(7, model.DEV_BASE >> 12)
        a.store("sw", 0, 7, 8)
        a.label("handler_out")
        a.load("lw", 6, 5, 0)
        a.load("lw", 7, 5, 4)
        a.csr("csrrw", 5, MSCRATCH, 5)
        a.emit32(0x3020_0073)

        a.label("start")
        a.li(TP, SAVE)
        a.csr("csrrw", 0, MSCRATCH, TP)
        if self.rng.random() < 0.5:
            a.la(TP, "handler")
        else:
            a.la(TP, "vectors", 1)
        a.csr("csrrw", 0, MTVEC, TP)
        a.li(GP, DATA)
        a.li(S0, DATA_S0)
        a.li(SP, DATA_SP)
        for r in FREE:
            a.li(r, self.value())
        if self.quiet:
            a.li(TP, 0x888)
            a.csr("csrrw", 0, MIE, TP)
            a.csr("csrrsi", 0, MSTATUS, 8)

    def epilogue(self):
        a = self.asm
        a.lui(TP, model.DEV_BASE >> 12)
        a.store("sw", 0, TP, 0)
        a.label("spin")
        a.jal(0, "spin")

    # -- items --
    def item(self, simple=False):
        w = dict(self.weights)
        if simple or self.depth > 1:
            for key in ("loop", "user", "smc", "irq", "wfi", "jump", "far"):
                w[key] = 0
        if self.user:
            w["user"] = 0
            w["env"] = 0
            w["smc"] = 0
        if not self.cfg.u:
            w["user"] = 0
        names = sorted(w)
        pick = self.rng.choices(names, [w[n] for n in names])[0]
        getattr(self, "i_" + pick)()

    def i_alu(self):
        a, rng = self.asm, self.rng
        if self.cfg.c and rng.random() < 0.45:
            self.c_alu()
            return
        r = rng.random()
        if r < 0.4:
            a.op(rng.choice(["add", "sub", "sll", "slt", "sltu", "xor", "srl", "sra", "or", "and"]),
                 self.rd(), self.src(), self.src())
        elif r < 0.75:
            a.opi(rng.choice(list(F3_IMM)), self.rd(), self.src(), self.imm12())
        elif r < 0.88:
            a.opi(rng.choice(["slli", "srli", "srai"]), self.rd(), self.src(), rng.randint(0, 31))
        elif r < 0.95:
            a.lui(self.rd(), rng.getrandbits(20))
        else:
            a.auipc(self.rd(), rng.getrandbits(20))

    def c_alu(self):
        a, rng = self.asm, self.rng
        kind = rng.randrange(12)
        imm6 = rng.randint(-32, 31)
        if kind == 0:        # C.ADDI (C.NOP with rd = x0)
            a.emit16(c_ci(0, 1, self.rd(), imm6))
        elif kind == 1:      # C.LI
            a.emit16(c_ci(2, 1, self.rd(), imm6))
        elif kind == 2:      # C.LUI, never x2 and never zero
            rd = self.rd()
            a.emit16(c_ci(3, 1, rd, imm6 or 1))
        elif kind == 3:      # C.SRLI, C.SRAI, C.ANDI
            sub = rng.randrange(3)
            rd = self.creg()
            imm = rng.randint(0, 31) if sub < 2 else imm6
            a.emit16(4 << 13 | b(imm, 5, 5) << 12 | sub << 10 | (rd - 8) << 7
                     | b(imm, 4, 0) << 2 | 1)
        elif kind == 4:      # C.SUB, C.XOR, C.OR, C.AND
            rd, rs2 = self.creg(), rng.choice([8, 9, 10, 11, 12, 13, 14, 15])
            a.emit16(4 << 13 | 3 << 10 | (rd - 8) << 7 | rng.randrange(4) << 5 | (rs2 - 8) << 2 | 1)
        elif kind == 5:      # C.SLLI
            a.emit16(c_ci(0, 2, self.rd(), rng.randint(0, 31)))
        elif kind == 6:      # C.MV
            a.emit16(4 << 13 | self.rd() << 7 | (self.src() or 5) << 2 | 2)
        elif kind == 7:      # C.ADD
            a.emit16(4 << 13 | 1 << 12 | self.rd() << 7 | (self.src() or 5) << 2 | 2)
        elif kind == 8:      # C.ADDI4SPN
            imm = rng.randrange(1, 256) << 2
            a.emit16(b(imm, 5, 4) << 11 | b(imm, 9, 6) << 7 | b(imm, 2, 2) << 6
                     | b(imm, 3, 3) << 5 | (self.creg() - 8) << 2)
        elif kind == 9:      # C.ADDI16SP there and back, so sp stays put
            imm = rng.choice([16, 32, 48, -16, -32, 496, -496])
            for value in (imm, -imm):
                a.emit16(3 << 13 | b(value, 9, 9) << 12 | 2 << 7 | b(value, 4, 4) << 6
                         | b(value, 6, 6) << 5 | b(value, 8, 7) << 3 | b(value, 5, 5) << 2 | 1)
        else:
            a.emit16(0x0001)

    def i_md(self):
        a, rng = self.asm, self.rng
        name = rng.choice(["mul", "mulh", "mulhsu", "mulhu", "div", "divu", "rem", "remu"])
        if rng.random() < 0.4:
            # The corners: division by zero with each sign of dividend,
            # the one signed overflow, and the extremes of a product.
            x, y = self.reg(), self.reg()
            corner = [0, 1, model.M32, 0x8000_0000, 0x7FFF_FFFF, rng.getrandbits(32),
                      0x8000_0000 | rng.getrandbits(31)]
            p, q = rng.choice([(rng.choice(corner), 0), (0x8000_0000, model.M32),
                               (rng.choice(corner), rng.choice(corner)),
                               (rng.choice(corner), rng.choice(corner))])
            a.li(x, p)
            a.li(y, q)
            a.op(name, self.rd(), x, y)
            if rng.random() < 0.5:
                # The other three results of the same operands.
                a.op(rng.choice(["div", "rem", "divu", "remu", "mulh", "mulhsu"]), self.rd(), x, y)
        else:
            a.op(name, self.rd(), self.src(), self.src())

    def i_mem(self):
        a, rng = self.asm, self.rng
        if self.cfg.c and rng.random() < 0.35:
            off = rng.randrange(0, 0x7C, 4)
            kind = rng.randrange(4)
            if kind == 0:    # C.LW
                a.emit16(2 << 13 | b(off, 5, 3) << 10 | 0 << 7 | b(off, 2, 2) << 6
                         | b(off, 6, 6) << 5 | (self.creg() - 8) << 2)
            elif kind == 1:  # C.SW
                a.emit16(6 << 13 | b(off, 5, 3) << 10 | 0 << 7 | b(off, 2, 2) << 6
                         | b(off, 6, 6) << 5 | (rng.randint(8, 15) - 8) << 2)
            elif kind == 2:  # C.LWSP
                off = rng.randrange(0, 0xFC, 4)
                a.emit16(2 << 13 | b(off, 5, 5) << 12 | self.reg() << 7 | b(off, 4, 2) << 4
                         | b(off, 7, 6) << 2 | 2)
            else:            # C.SWSP
                off = rng.randrange(0, 0xFC, 4)
                a.emit16(6 << 13 | b(off, 5, 2) << 9 | b(off, 7, 6) << 7 | self.src() << 2 | 2)
            return
        base = rng.choice([GP, S0, SP])
        off = rng.randrange(0, 0x100)
        odd = rng.random() < 0.08 and not self.quiet
        if rng.random() < 0.5:
            name = rng.choice(list(F3_LOAD))
            size = model.LOADS[name][0]
            off = off & ~(size - 1) if not odd else off
            a.load(name, self.rd(), base, off)
        else:
            name = rng.choice(list(F3_STORE))
            size = model.STORES[name]
            off = off & ~(size - 1) if not odd else off
            a.store(name, self.src(), base, off)

    def body(self, count):
        self.depth += 1
        for _ in range(count):
            self.item(simple=True)
        self.depth -= 1

    def i_branch(self):
        a, rng = self.asm, self.rng
        target = a.new_label()
        if self.cfg.c and rng.random() < 0.3:
            rs1 = rng.randint(8, 15)
            f3 = rng.choice([6, 7])
            a.emit16(lambda pc, labels: c_b(f3, rs1, labels[target] - pc))
        else:
            a.branch(rng.choice(list(F3_BRANCH)), self.src(), self.src(), target)
        self.body(rng.randint(0, 3))
        a.label(target)

    def i_loop(self):
        a, rng = self.asm, self.rng
        counter = self.reg()
        self.free.remove(counter)
        a.li(counter, rng.randint(1, 4))
        top = a.new_label()
        a.label(top)
        self.body(rng.randint(1, 4))
        a.opi("addi", counter, counter, -1)
        a.branch("bne", counter, 0, top)
        self.free.append(counter)

    def i_jump(self):
        a, rng = self.asm, self.rng
        target = a.new_label()
        kind = rng.randrange(6 if self.cfg.c else 3)
        if not self.cfg.c and not self.quiet and rng.random() < 0.15:
            # Without C a target that is not a multiple of four is the
            # instruction-address-misaligned exception, on the jump.
            if rng.random() < 0.5:
                rd = self.rd()
                a.emit32(lambda pc, labels: enc_j(rd, labels[target] - pc + 2))
            else:
                a.la(TP, target, 2)
                a.jalr(self.rd(), TP, 0)
        elif kind == 0:
            a.jal(self.rd(), target)
        elif kind == 1:      # JALR with a displacement, and bit 0 of the sum set
            disp = rng.choice([0, 0, 4, -4, 1, 1000, -1000])
            a.la(TP, target, -disp + rng.choice([0, 1]))
            a.jalr(self.rd(), TP, disp)
        elif kind == 2:      # JALR linking into its own base
            reg = self.reg()
            a.la(reg, target)
            a.jalr(reg, reg, 0)
        elif kind == 3:      # C.J, C.JAL
            f3 = rng.choice([1, 5])
            a.emit16(lambda pc, labels: c_j(f3, labels[target] - pc))
        else:                # C.JR, C.JALR
            a.la(TP, target, rng.choice([0, 1]))
            a.emit16(4 << 13 | (kind - 4) << 12 | TP << 7 | 2)
        # What is jumped over: sometimes nothing, sometimes instructions
        # that must not run.
        for _ in range(rng.randint(0, 2)):
            a.opi("addi", self.reg(), 0, rng.randint(1, 99))
        a.label(target)

    def i_far(self):
        """There and back across a gap, so that the high offset bits of
        each jump format are something other than sign extension."""
        a, rng = self.asm, self.rng
        styles = ["jal", "jal", "branch"] + (["cj", "cj", "cb"] if self.cfg.c else [])
        style = rng.choice(styles)
        gap = {"jal": rng.randrange(2100, 9000, 4), "branch": rng.randrange(300, 3900, 4),
               "cj": rng.randrange(260, 1900, 2), "cb": rng.randrange(60, 230, 2)}[style]
        if not self.cfg.c:
            gap &= ~3
        if a.pc + gap + 0x1000 > DATA:
            self.i_jump()
            return
        there, back, done = a.new_label(), a.new_label(), a.new_label()

        def go(target):
            if style == "jal":
                a.jal(self.rd(), target)
            elif style == "branch":
                reg = self.src()
                a.branch(rng.choice(["beq", "bge", "bgeu"]), reg, reg, target)
            elif style == "cj":
                f3 = rng.choice([1, 5])
                a.emit16(lambda pc, labels: c_j(f3, labels[target] - pc))
            else:
                a.emit16(lambda pc, labels: c_b(7, S0, labels[target] - pc))   # s0 is never zero

        go(there)
        a.label(back)
        self.body(rng.randint(0, 2))
        a.jal(0, done)
        a.skip(gap)
        a.label(there)
        go(back)
        a.label(done)

    CSRS = [MSTATUS, MSTATUS, MSTATUS, MISA, MIE, MIE, MEPC, MCAUSE, MTVAL, MIP,
            0xB02, 0xB82, MCOUNTEREN, 0xF11, 0xF12, 0xF13, 0xF14, 0xF15, 0x310, 0x320,
            0xB03, 0xB9F, 0x323, 0xC02, 0xC82, 0xC03, 0xC01, 0x302, 0x303, 0x180, 0x3A0,
            0x3B0, 0x7A0, 0x100, 0x000, 0xFFF]

    def i_csr(self):
        a, rng = self.asm, self.rng
        r = rng.random()
        if r < 0.12:         # read-only uses of the registers the bench owns
            a.csr("csrrs", self.rd(), rng.choice([MTVEC, MSCRATCH]), 0)
            return
        if r < 0.2:          # mcycle can be written but never looked at
            a.csr("csrrw", 0, rng.choice([0xB00, 0xB80]), self.src())
            return
        addr = rng.choice(self.CSRS) if rng.random() < 0.93 else rng.getrandbits(12)
        if addr in (MTVEC, MSCRATCH, 0xB00, 0xB80, 0xC00, 0xC80):
            addr = MTVAL
        name = rng.choice(list(F3_CSR))
        src = rng.randint(0, 31) if name.endswith("i") else self.src()
        a.csr(name, self.rd(), addr, src)

    def i_atomic(self):
        a, rng = self.asm, self.rng
        off = rng.randrange(0, 0x100, 4) + (rng.choice([1, 2, 3]) if rng.random() < 0.08 else 0)
        if self.quiet:
            off &= ~3
        a.opi("addi", TP, GP, off)
        r = rng.random()
        if r < 0.45 or self.quiet:
            a.amo(rng.choice(["swap", "add", "xor", "and", "or", "min", "max", "minu", "maxu"]),
                  self.rd(), TP, self.src(), rng.randrange(4))
        elif r < 0.9:
            if rng.random() < 0.85:
                a.amo("lr", self.rd(), TP, 0, rng.randrange(4))
            for _ in range(rng.randint(0, 2)):
                self.i_alu()
            if rng.random() < 0.2:
                a.opi("addi", TP, GP, rng.randrange(0, 0x100, 4))
            a.amo("sc", self.rd(), TP, self.src(), rng.randrange(4))
            if rng.random() < 0.3:
                a.amo("sc", self.rd(), TP, self.src())
        else:
            a.amo("lr", self.rd(), TP, rng.randint(1, 31))      # reserved: rs2 is not x0

    ILLEGAL32 = [0xFFFF_FFFF, 0x0000_007F, 0x1020_0073, 0x7B20_0073, 0x0000_2063,
                 0x0000_3003, 0x0000_3023, 0x0000_4073, 0x0400_0033, 0x4000_1033,
                 0x0200_1013, 0x8000_5013, 0x0000_1067, 0x0000_200F, 0x0000_302F,
                 0x0800_302F, 0x3800_202F, 0x0000_000B, 0x0000_0057, 0x0010_0073 | 1 << 7,
                 0x0000_0073 | 1 << 15, 0x0020_0073, 0x3020_0073 | 1 << 20]

    def i_illegal(self):
        a, rng = self.asm, self.rng
        if self.cfg.c and rng.random() < 0.5:
            a.emit16(rng.choice([
                0x0000,                  # the defined illegal instruction
                0x8000,                  # quadrant 0, funct3 100
                0x2000, 0x6000, 0xA000, 0xE000,  # floating-point loads and stores
                0x6101,                  # C.ADDI16SP with a zero immediate
                0x6081,                  # C.LUI with a zero immediate
                0x9C01 | 1 << 5,         # quadrant 1 funct3 100, bits 12:10 = 111
                0x9081 | 0 << 10,        # C.SRLI with shamt[5]
                0x1002 | 9 << 7,         # C.SLLI with shamt[5]
                0x4002,                  # C.LWSP with rd = x0
                0x8002,                  # C.JR with rs1 = x0
                0x2002, 0x6002, 0xA002, 0xE002,
                0x0004,                  # C.ADDI4SPN with a zero immediate, rd' = x9
            ]))
        else:
            r = rng.random()
            if r < 0.7:
                a.emit32(rng.choice(self.ILLEGAL32))
            elif r < 0.85:
                # Legal with the extension and illegal without: both ways
                # are worth having in a corpus.
                a.op(rng.choice(["mul", "div", "remu"]), self.rd(), self.src(), self.src())
            else:
                a.emit32(rng.getrandbits(30) << 2 | 3)

    def i_env(self):
        a, rng = self.asm, self.rng
        r = rng.random()
        if r < 0.4:
            a.emit32(0x0000_0073)
        elif r < 0.75 or not self.cfg.c:
            a.emit32(0x0010_0073)
        else:
            a.emit16(0x9002)

    def i_fence(self):
        self.asm.emit32(self.rng.choice([0x0000_000F, 0x0FF0_000F, 0x0000_100F, 0x0330_000F]))

    def i_smc(self):
        """Writes an instruction just ahead and runs it after FENCE.I."""
        a, rng = self.asm, self.rng
        slot = a.new_label()
        rd, scratch = self.reg(), self.reg()
        new = enc_i(0x13, 0, rd, 0, rng.randint(-2048, 2047))
        a.la(TP, slot)
        a.li(scratch, new)
        a.store("sh", scratch, TP, 0)
        a.opi("srli", scratch, scratch, 16)
        a.store("sh", scratch, TP, 2)
        a.emit32(0x0000_100F)
        a.label(slot)
        a.opi("addi", rd, 0, 0)

    def lines(self):
        return self.rng.randint(1, 7)

    def i_irq(self):
        a, rng = self.asm, self.rng
        if not self.user:
            if rng.random() < 0.7:
                a.li(TP, rng.choice([0x888, 0x888, 0x800, 0x080, 0x008, 0x088, 0x808]))
                a.csr(rng.choice(["csrrs", "csrrw", "csrrc"]), 0, MIE, TP)
            if rng.random() < 0.7:
                a.csr(rng.choice(["csrrsi", "csrrsi", "csrrci"]), 0, MSTATUS, 8)
        reg = self.reg()
        a.lui(TP, model.DEV_BASE >> 12)
        a.opi("addi", reg, 0, self.lines())
        a.store("sw", reg, TP, 8)
        for _ in range(rng.randint(0, 3)):
            self.i_alu()
        if rng.random() < 0.5 and not self.user:
            a.csr("csrrsi", 0, MSTATUS, 8)
            self.i_alu()
        a.lui(TP, model.DEV_BASE >> 12)
        a.store("sw", 0, TP, 8)

    def i_wfi(self):
        a, rng = self.asm, self.rng
        reg = self.reg()
        if not self.user:
            a.li(TP, 0x888)
            a.csr("csrrs", 0, MIE, TP)
            if rng.random() < 0.5:
                a.csr(rng.choice(["csrrsi", "csrrci"]), 0, MSTATUS, 8)
        a.lui(TP, model.DEV_BASE >> 12)
        a.opi("addi", reg, 0, self.lines())
        a.store("sw", reg, TP, 12)
        a.emit32(0x1050_0073)
        self.i_alu()
        a.lui(TP, model.DEV_BASE >> 12)
        a.store("sw", 0, TP, 8)

    def i_user(self):
        """Down to user mode, some items there, and an ECALL back."""
        a, rng = self.asm, self.rng
        a.li(TP, 0x888)
        a.csr("csrrs", 0, MIE, TP)
        a.li(TP, 1 << 21)
        a.csr(rng.choice(["csrrs", "csrrc"]), 0, MSTATUS, TP)       # TW
        a.opi("addi", TP, 0, rng.choice([0, 4]))
        a.csr("csrrw", 0, MCOUNTEREN, TP)
        if rng.random() < 0.3:
            a.li(TP, 1 << 17)
            a.csr("csrrs", 0, MSTATUS, TP)                          # MPRV, which MRET clears
        entry = a.new_label()
        a.la(TP, entry)
        a.csr("csrrw", 0, MEPC, TP)
        a.li(TP, 0x1800)
        a.csr("csrrc", 0, MSTATUS, TP)
        a.emit32(0x3020_0073)
        a.label(entry)
        self.user = True
        for _ in range(rng.randint(2, 9)):
            r = rng.random()
            if r < 0.12:
                a.emit32(0x3020_0073)        # MRET is not for user mode
            elif r < 0.3:
                a.csr("csrrs", self.rd(), rng.choice([0xC02, 0xC82, MSTATUS, MIP, 0xC03, 0xF11]), 0)
            elif r < 0.4:
                self.i_wfi()
            elif r < 0.5:
                self.i_irq()
            else:
                self.item(simple=True)
        self.user = False
        a.emit32(0x0000_0073)


def build(kind, seed, letters, size):
    """A program: its words by word index, as a dictionary."""
    gen = Gen(kind, seed, letters)
    gen.prologue()
    for _ in range(size):
        gen.item()
    gen.epilogue()
    halves = gen.asm.image()
    if gen.asm.pc > DATA:
        raise model.ModelError("the program runs into its data")
    words = {}
    for addr, half in halves.items():
        words[addr >> 2] = words.get(addr >> 2, 0) | half << (8 * (addr & 2))
    data = random.Random("data/%d" % seed)
    for i in range(DATA_WORDS):
        words[DATA // 4 + i] = data.getrandbits(32)
    return words


def program_text(kind, seed, letters, size):
    words = build(kind, seed, letters, size)
    lines = ["// A program for rv32imac, made by tools/rv32imac_model.py; do not edit.",
             "// kind=%s seed=%d config=%s size=%d" % (kind, seed, letters or "-", size)]
    expect = 0
    for index in sorted(words):
        if index != expect:
            lines.append("@%x" % index)
        lines.append("%08x" % words[index])
        expect = index + 1
    text = "\n".join(lines) + "\n"
    return text


def trace_text(text, letters):
    """The model's trace of a program file's text."""
    words, _ = model.parse_hex(text)
    return model.trace_of(words, letters)


def write_corpus(directory):
    import os
    os.makedirs(directory, exist_ok=True)
    for name, kind, seed, letters, size in CORPUS:
        text = program_text(kind, seed, letters, size)
        trace = trace_text(text, letters)
        with open(os.path.join(directory, name + ".hex"), "w", newline="\n") as handle:
            handle.write(text)
        with open(os.path.join(directory, name + ".trace"), "w", newline="\n") as handle:
            handle.write(trace)


# ---------------------------------------------------------------------------
# Programs for `ip/cpu/rv32i_serial`: RV32I in machine mode, the model's
# configuration "" (`tests/ip_rv32i_serial.rs`).
#
# That core is smaller than the model's smallest hart, so these programs
# keep to what both have. Left out, and why:
#
#   - the counters (`cycle`, `instret`, `mcycle`, `minstret`),
#     `mcountinhibit` and the `mhpm*` registers: the model's hart has them
#     and `rv32i_serial` does not, so an access is legal in one and
#     illegal in the other;
#   - vectored `mtvec`: `rv32i_serial` has the direct mode only, so
#     `mtvec` is only ever written with a multiple of four;
#   - FENCE.I, which is not part of RV32I with Zicsr, but for the
#     `i_corner` programs' few: both harts take it as a no-op;
#   - a random write of a value outside the model's WARL mask to `mcause`,
#     whose exception code is WLRL: a hart keeping fewer bits is right too.
#
# WFI is in: the serial core has no `sleep` port, so its bench reads the
# core's own nets to see it waiting (tests/rv32i_serial_bench/mod.rs).
# (An earlier version left WFI out, `mvendorid`..`mconfigptr` and
# `mstatush` too, on a reading of the core's CSR list before the core
# existed; it has all of them.)
#
# Everything here is additive: the rv32imac corpus above does not change
# by a byte, which `tests/ip_rv32imac.rs` checks.
# ---------------------------------------------------------------------------

MHARTID = 0xF14

# name, kind, seed, items. Every one is configuration "" (RV32I, M only).
CORPUS_RV32I = [
    ("i_mix_1", "i_mix", 101, 150),
    ("i_mix_2", "i_mix", 102, 150),
    ("i_mix_3", "i_mix", 103, 150),
    ("i_priv_1", "i_priv", 104, 120),
    ("i_priv_2", "i_priv", 105, 120),
    ("i_flow", "i_flow", 106, 130),
    ("i_mem", "i_mem", 107, 130),
    # Interrupted at random by the bench, as rv32imac's async programs.
    # (150 and 120 items until the bench's interrupt counts were raised.)
    ("i_async_1", "i_async", 108, 400),
    ("i_async_2", "i_async", 109, 360),
    # No CSR, no trap, no handler: for the core built with CSR = 0.
    ("i_nocsr_1", "i_nocsr", 110, 150),
    ("i_nocsr_2", "i_nocsr", 111, 150),
    # Added for the coverage list of `tests/ip_rv32i_serial.rs`
    # (`the_corpus_covers_the_list`): directed corners and every CSR
    # form; and, for the bench to interrupt, a longer async program and
    # programs that trap as well. Size 0: the program is its list of
    # directed items and nothing random (`build_rv32i`).
    ("i_corner_1", "i_corner", 112, 220),
    ("i_corner_2", "i_corner", 113, 220),
    ("i_csr", "i_csr", 114, 0),
    ("i_async_3", "i_async", 115, 300),
    ("i_async_trap_1", "i_async_trap", 116, 240),
    ("i_async_trap_2", "i_async_trap", 117, 240),
    # Every kind of exception once, between loads and stores: the bench
    # raises an interrupt at each clock around each of them in turn.
    ("i_sweep", "i_sweep", 118, 0),
]

WEIGHTS_RV32I = {
    "i_mix": dict(alu=30, mem=16, branch=8, loop=3, jump=6, csr=8, illegal=4, env=2, irq=4,
                  wfi=2, fence=1, far=2),
    "i_priv": dict(alu=10, mem=4, branch=2, loop=1, jump=2, csr=20, illegal=8, env=6, irq=12,
                   wfi=6, fence=1, far=1),
    "i_flow": dict(alu=14, mem=6, branch=22, loop=8, jump=22, csr=1, illegal=2, env=1, irq=4,
                   wfi=1, fence=2, far=7),
    "i_mem": dict(alu=12, mem=40, branch=6, loop=4, jump=3, csr=1, illegal=1, env=1, irq=3,
                  wfi=1, fence=1, far=1),
    "i_async": dict(alu=30, mem=18, branch=10, loop=5, jump=10, fence=1, far=3),
    "i_nocsr": dict(alu=30, mem=18, branch=10, loop=5, jump=10, fence=1, far=3),
    "i_corner": dict(corner=60, alu=10, mem=10, branch=5, jump=4, csr=4, illegal=2, env=1,
                     irq=3, wfi=1),
    # As i_async, with exceptions too: an interrupt may arrive at any clock
    # of an instruction that traps, or of its handler.
    "i_async_trap": dict(alu=26, mem=18, branch=10, loop=4, jump=10, fence=1, far=2, env=4,
                         illegal=4),
    # Directed only: `GenRV32I.csr_tasks` and `GenRV32I.sweep_body`.
    "i_csr": dict(alu=1),
    "i_sweep": dict(alu=1),
}


class GenRV32I(Gen):
    """`Gen` held to RV32I, machine mode, and the CSRs `rv32i_serial` has."""

    # Registers both harts have that a program may write as it likes.
    CSRS_RW = [MSTATUS, MSTATUS, MSTATUS, MISA, MIE, MIE, MEPC, MTVAL, MIP, MCAUSE, MCAUSE,
               MCAUSE, 0x310]
    # Read only, and zero in both: a write is illegal.
    CSRS_RO = [0xF11, 0xF12, 0xF13, MHARTID, 0xF15]
    # Registers neither has: every access is an illegal instruction.
    CSRS_ABSENT = [0x302, 0x303, 0x306, 0x180, 0x3A0, 0x3B0, 0x7A0, 0x7B0, 0x100, 0x105,
                   0x141, 0x000, 0xFFF]

    # Reserved encodings in the major opcodes RV32I has, and opcodes it
    # does not have. Each is an illegal instruction for any RV32I.
    ILLEGAL_I = [0xFFFF_FFFF, 0x0000_007F, 0x0000_2063, 0x0000_3063, 0x0000_3003,
                 0x0000_6003, 0x0000_3023, 0x0000_4023, 0x0400_0033, 0x4000_1033,
                 0x4000_7033, 0x0200_1013, 0x8000_5013, 0x4000_1013, 0x0000_1067,
                 0x0000_302F, 0x3800_202F, 0x0000_000B, 0x0000_0057, 0x0000_0007,
                 0x0000_0027, 0x0000_0053, 0x0000_001B, 0x0000_003B]
    # SYSTEM encodings that are not ECALL, EBREAK, MRET or a CSR access,
    # which only a decoder that looks at every field rejects: SRET, DRET,
    # URET, the funct3 hole, ECALL and EBREAK with a register field set,
    # and MRET with rs2 or rd set. In the `i_priv` programs only.
    ILLEGAL_SYSTEM = [0x1020_0073, 0x7B20_0073, 0x0020_0073, 0x0000_4073,
                      0x0010_0073 | 1 << 7, 0x0000_0073 | 1 << 15, 0x3020_0073 | 1 << 20,
                      0x3020_0073 | 1 << 7]
    # Opcodes a random word is given: the computational ones, whose
    # random fields are mostly legal, and ones RV32I does not have.
    RANDOM_OPCODES = [0x13, 0x13, 0x33, 0x33, 0x37, 0x17, 0x0B, 0x2B, 0x5B, 0x7B, 0x07,
                      0x27, 0x43, 0x47, 0x4B, 0x4F, 0x53, 0x57, 0x2F, 0x77, 0x1B, 0x3B]

    def __init__(self, kind, seed):
        self.rng = random.Random("rv32i/%s/%d" % (kind, seed))
        self.cfg = model.Config("")
        self.kind = kind
        self.weights = WEIGHTS_RV32I[kind]
        self.asm = Asm()
        self.free = list(FREE)
        self.user = False
        self.depth = 0
        # Nothing that traps: the async programs are interrupted at random
        # and must compute the same, and a nocsr core has no handler.
        self.quiet = kind in ("i_async", "i_nocsr")
        # The directed items still to do (`i_corner`, `build_rv32i`).
        self.tasks = None

    def prologue(self):
        a = self.asm
        a.jal(0, "start")
        if self.kind == "i_nocsr":
            a.label("start")
        else:
            while a.pc < 0x40:
                a.emit32(0x0000_0013)
            # The handler, at 0x40: step over an exception, clear the
            # lines on an interrupt. `mtvec` is direct.
            a.label("handler")
            a.csr("csrrw", 5, MSCRATCH, 5)
            a.store("sw", 6, 5, 0)
            a.store("sw", 7, 5, 4)
            a.csr("csrrs", 6, MCAUSE, 0)
            a.branch("blt", 6, 0, "handler_irq")
            a.csr("csrrs", 7, MEPC, 0)
            a.opi("addi", 7, 7, 4)
            a.csr("csrrw", 0, MEPC, 7)
            a.jal(0, "handler_out")
            a.label("handler_irq")
            a.lui(7, model.DEV_BASE >> 12)
            a.store("sw", 0, 7, 8)
            a.label("handler_out")
            a.load("lw", 6, 5, 0)
            a.load("lw", 7, 5, 4)
            a.csr("csrrw", 5, MSCRATCH, 5)
            a.emit32(0x3020_0073)
            a.label("start")
            a.li(TP, SAVE)
            a.csr("csrrw", 0, MSCRATCH, TP)
            a.la(TP, "handler")
            a.csr("csrrw", 0, MTVEC, TP)
        a.li(GP, DATA)
        a.li(S0, DATA_S0)
        a.li(SP, DATA_SP)
        for r in FREE:
            a.li(r, self.value())
        if self.kind in ("i_async", "i_async_trap", "i_sweep"):
            a.li(TP, 0x888)
            a.csr("csrrw", 0, MIE, TP)
            a.csr("csrrsi", 0, MSTATUS, 8)

    def item(self, simple=False):
        w = dict(self.weights)
        if simple or self.depth > 1:
            for key in ("loop", "irq", "wfi", "jump", "far"):
                w[key] = 0
        names = sorted(n for n in w if w[n])
        pick = self.rng.choices(names, [w[n] for n in names])[0]
        getattr(self, "i_" + pick)()

    def i_jump(self):
        a, rng = self.asm, self.rng
        if not self.quiet and rng.random() < 0.1:
            # A branch to a target that is not a multiple of four: the
            # misaligned-fetch exception if it is taken, nothing if not.
            target = a.new_label()
            name, rs1, rs2 = rng.choice(list(F3_BRANCH)), self.src(), self.src()
            a.emit32(lambda pc, labels: enc_b(F3_BRANCH[name], rs1, rs2, labels[target] - pc + 2))
            self.body(rng.randint(0, 2))
            a.label(target)
            return
        Gen.i_jump(self)

    def i_csr(self):
        a, rng = self.asm, self.rng
        r = rng.random()
        if r < 0.12:         # read-only uses of the registers the bench owns
            a.csr("csrrs", self.rd(), rng.choice([MTVEC, MSCRATCH]), 0)
            return
        r = rng.random()
        if r < 0.7:
            addr = rng.choice(self.CSRS_RW)
        elif r < 0.9:
            addr = rng.choice(self.CSRS_ABSENT)
        else:
            addr = rng.choice(self.CSRS_RO)
        name = rng.choice(list(F3_CSR))
        if addr == MCAUSE:
            # Only values the model keeps whole (see the top of this part).
            if name.endswith("i"):
                src = rng.randint(0, 15)
            else:
                src = TP
                a.li(TP, rng.choice([0, 1 << 31]) | rng.randint(0, 15))
        else:
            src = rng.randint(0, 31) if name.endswith("i") else self.src()
        a.csr(name, self.rd(), addr, src)

    def i_illegal(self):
        a, rng = self.asm, self.rng
        r = rng.random()
        if self.kind == "i_priv" and r < 0.3:
            a.emit32(rng.choice(self.ILLEGAL_SYSTEM))
        elif r < 0.7:
            a.emit32(rng.choice(self.ILLEGAL_I))
        elif r < 0.85:
            # Legal with M, illegal here.
            a.op(rng.choice(["mul", "div", "remu", "mulhu"]), self.rd(), self.src(), self.src())
        else:
            word = rng.getrandbits(25) << 7 | rng.choice(self.RANDOM_OPCODES)
            # The destination is one the program may lose.
            a.emit32(word & ~(0x1F << 7) | self.reg() << 7)

    def i_fence(self):
        self.asm.emit32(self.rng.choice([0x0000_000F, 0x0FF0_000F, 0x0330_000F, 0x8330_000F]))

    # -- coverage-directed items -----------------------------------------
    #
    # `tests/ip_rv32i_serial.rs` holds the corpus to a list of what it must
    # exercise (`the_corpus_covers_the_list`), and random choices alone
    # left gaps in it: the operands where signed and unsigned order
    # disagree, shifts by 0 and 31, x0 as the destination of each class,
    # most of the CSR forms. Each list below is made once per program,
    # shuffled, and worked through an item at a time, so a program with
    # enough items does all of it.

    # Comparison operands where signed and unsigned order disagree, and
    # equal operands (None).
    CMP_PAIRS = [(0x8000_0000, 0x7FFF_FFFF), (0x7FFF_FFFF, 0x8000_0000), (model.M32, 0),
                 (0, model.M32), None]
    CMP_EDGES = [0x8000_0000, 0x7FFF_FFFF, model.M32, 0]
    ALU_REG = ["add", "sub", "sll", "slt", "sltu", "xor", "srl", "sra", "or", "and"]
    ALU_IMM = list(F3_IMM) + ["slli", "srli", "srai"]

    def corner_tasks(self):
        tasks = []
        for op in ("slt", "sltu", "blt", "bge", "bltu", "bgeu"):
            for pair in range(len(self.CMP_PAIRS)):
                tasks.append(("cmp", op, pair))
        for op in ("slti", "sltiu"):
            for edge in self.CMP_EDGES:
                tasks.append(("cmpi", op, edge))
        for op in ("slli", "srli", "srai", "sll", "srl", "sra"):
            for amount in (0, 31):
                tasks.append(("shift", op, amount))
        for op in ("sll", "srl", "sra"):
            tasks.append(("shift", op, None))      # an amount with bits above 4 set
        for cls in ("op", "opi", "lui", "auipc", "jal", "jalr", "load", "csr"):
            tasks.append(("rd0", cls))
        for cls in ("op", "opi", "load", "jalr", "csr"):
            tasks.append(("rs1_rd", cls))
        for cls in ("op", "branch", "store"):
            tasks.append(("rs1_rs2", cls))
        for name in list(F3_LOAD) + list(F3_STORE):
            for off in range(4):
                tasks.append(("mem", name, off))
        for name, offsets in (("lb", 4), ("lbu", 4), ("lh", 2), ("lhu", 2)):
            for off in range(offsets):
                for negative in (False, True):
                    tasks.append(("sign", name, off, negative))
        tasks.append(("fence_i",))
        self.rng.shuffle(tasks)
        return tasks

    def i_corner(self):
        if not self.tasks:
            self.tasks = self.corner_tasks()
        task = self.tasks.pop()
        getattr(self, "corner_" + task[0])(*task[1:])

    def other(self, *taken):
        return self.rng.choice([r for r in self.free if r not in taken])

    def corner_cmp(self, op, pair):
        a, rng = self.asm, self.rng
        x = self.reg()
        y = self.other(x)
        if self.CMP_PAIRS[pair] is None:
            a.li(x, self.value())
            if rng.random() < 0.5:
                y = x
            else:
                a.op("add", y, x, 0)
        else:
            a.li(x, self.CMP_PAIRS[pair][0])
            a.li(y, self.CMP_PAIRS[pair][1])
        if op in ("slt", "sltu"):
            a.op(op, rng.choice([self.reg(), x, y]), x, y)
        else:
            target = a.new_label()
            a.branch(op, x, y, target)
            a.opi("addi", self.reg(), 0, rng.randint(1, 99))
            a.label(target)

    def corner_cmpi(self, op, edge):
        a, rng = self.asm, self.rng
        x = self.reg()
        a.li(x, edge)
        a.opi(op, rng.choice([self.reg(), x]), x, rng.choice([-1, 0, 1, -2048, 2047]))

    def corner_shift(self, op, amount):
        a, rng = self.asm, self.rng
        x = self.reg()
        a.li(x, 0x8000_0000 | rng.getrandbits(31))
        if op.endswith("i"):
            a.opi(op, rng.choice([self.reg(), x]), x, amount)
        else:
            y = self.other(x)
            if amount is None:
                amount = rng.getrandbits(27) << 5 | rng.choice([0, 31, rng.randint(1, 30)])
            a.li(y, amount)
            a.op(op, rng.choice([self.reg(), x, y]), x, y)

    def corner_rd0(self, cls):
        a, rng = self.asm, self.rng
        if cls == "op":
            a.op(rng.choice(self.ALU_REG), 0, self.src(), self.src())
        elif cls == "opi":
            name = rng.choice(self.ALU_IMM)
            imm = rng.randint(0, 31) if name in ("slli", "srli", "srai") else self.imm12()
            a.opi(name, 0, self.src(), imm)
        elif cls == "lui":
            a.lui(0, rng.getrandbits(20))
        elif cls == "auipc":
            a.auipc(0, rng.getrandbits(20))
        elif cls in ("jal", "jalr"):
            target = a.new_label()
            if cls == "jal":
                a.jal(0, target)
            else:
                a.la(TP, target)
                a.jalr(0, TP, 0)
            a.opi("addi", self.reg(), 0, 7)
            a.label(target)
        elif cls == "load":
            a.load(rng.choice(list(F3_LOAD)), 0, GP, rng.randrange(0, 0x100, 4))
        else:
            a.csr(rng.choice(["csrrs", "csrrc"]), 0, rng.choice([MSCRATCH, MTVEC, MCAUSE]), 0)

    def corner_rs1_rd(self, cls):
        a, rng = self.asm, self.rng
        x = self.reg()
        if cls == "op":
            a.op(rng.choice(self.ALU_REG), x, x, self.src())
        elif cls == "opi":
            name = rng.choice(self.ALU_IMM)
            imm = rng.randint(0, 31) if name in ("slli", "srli", "srai") else self.imm12()
            a.opi(name, x, x, imm)
        elif cls == "load":
            a.li(x, DATA + rng.randrange(0, 0x100, 4))
            a.load(rng.choice(list(F3_LOAD)), x, x, 0)
        elif cls == "jalr":
            target = a.new_label()
            a.la(x, target)
            a.jalr(x, x, 0)
            a.label(target)
        else:
            # mtval swapped with a register, which must get the old value
            # while the CSR takes the register's.
            a.csr("csrrw", x, MTVAL, x)

    def corner_rs1_rs2(self, cls):
        a, rng = self.asm, self.rng
        if cls == "op":
            x = self.src()
            a.op(rng.choice(self.ALU_REG), self.rd(), x, x)
        elif cls == "branch":
            x = self.src()
            target = a.new_label()
            a.branch(rng.choice(list(F3_BRANCH)), x, x, target)
            a.opi("addi", self.reg(), 0, 5)
            a.label(target)
        else:
            # A base register stored at an address it gives.
            base = rng.choice([GP, S0, SP])
            a.store(rng.choice(list(F3_STORE)), base, base, rng.randrange(0, 0x40, 4))

    def corner_mem(self, name, off):
        a, rng = self.asm, self.rng
        base = rng.choice([GP, S0, SP])
        imm = rng.randrange(0, 0xF0, 4) + off
        if name in F3_LOAD:
            a.load(name, self.rd(), base, imm)
        else:
            a.store(name, self.src(), base, imm)

    def corner_sign(self, name, off, negative):
        """A narrow load whose sign bit is chosen: the byte or half-word is
        stored just before it."""
        a, rng = self.asm, self.rng
        size = model.LOADS[name][0]
        x = self.reg()
        top = 1 << (8 * size - 1)
        value = rng.getrandbits(8 * size - 1) | (top if negative else 0)
        a.li(x, (rng.getrandbits(32) << (8 * size) | value) & model.M32)
        imm = rng.randrange(0, 0xF0, 4) + off * size
        a.store("sb" if size == 1 else "sh", x, GP, imm)
        a.load(name, rng.choice([self.reg(), x]), GP, imm)

    def corner_fence_i(self):
        # FENCE.I: a no-op in both harts (rv32i_serial's README says so),
        # and the funct3 = 001 corner of the MISC-MEM decode.
        self.asm.emit32(0x0000_100F)

    # The CSRs both harts have.
    CSRS_ALL = [MSTATUS, MISA, MIE, MTVEC, 0x310, MSCRATCH, MEPC, MCAUSE, MTVAL, MIP,
                0xF11, 0xF12, 0xF13, MHARTID, 0xF15]
    # Registers neither has, beyond `CSRS_ABSENT`: the ends of the ranges
    # the implemented ones sit in, and some the manual defines for harts
    # with more than these two have. Never a counter: the model's hart
    # has them and rv32i_serial does not (the top of this part).
    CSRS_ABSENT_MORE = [0xF10, 0xF16, 0xF17, 0x30F, 0x311, 0x345, 0x346, 0x30A, 0x34A,
                        0x34B, 0x747, 0x7C0, 0x800, 0x3A1, 0x30C, 0x001, 0x003]

    def csr_tasks(self):
        """Every form of every CSR instruction on every CSR both harts
        have, with rd x0 and not, and with the source x0 (or a zero
        immediate) and not; then a read and a write of each absent one."""
        tasks = []
        for addr in self.CSRS_ALL:
            for name in F3_CSR:
                for rd0 in (False, True):
                    for src0 in (False, True):
                        tasks.append((addr, name, rd0, src0))
        for addr in self.CSRS_ABSENT + self.CSRS_ABSENT_MORE:
            tasks.append((addr, "csrrs", False, True))
            tasks.append((addr, "csrrw", self.rng.random() < 0.5, False))
        self.rng.shuffle(tasks)
        return tasks

    def csr_access(self, addr, name, rd0, src0):
        """One CSR instruction of a chosen form, what it needs before it,
        and the CSRs the handler relies on put back after it (with nothing
        between that can trap)."""
        a, rng = self.asm, self.rng
        rd = 0 if rd0 else self.reg()
        if src0:
            src = 0
        elif name.endswith("i"):
            src = rng.randint(1, 31)
            if addr == MTVEC:
                # Bit 0 stays clear: direct mode (the top of this part).
                src = (src & ~1) or 2
            elif addr == MCAUSE:
                src = rng.randint(1, 15)
        else:
            src = self.other(rd)
            if addr == MCAUSE:
                a.li(src, rng.choice([0, 1 << 31]) | rng.randint(0, 15))
            elif addr == MTVEC:
                a.li(src, (self.value() & ~1) or 2)
            elif rng.random() < 0.5:
                a.li(src, self.value())
        a.csr(name, rd, addr, src)
        if addr == MTVEC:
            # The handler is at 0x40 (`prologue`), out of `la`'s reach.
            a.li(TP, 0x40)
            a.csr("csrrw", 0, MTVEC, TP)
        elif addr == MSCRATCH:
            a.li(TP, SAVE)
            a.csr("csrrw", 0, MSCRATCH, TP)

    def sweep_body(self):
        """Every exception this hart can take, once each, after a load
        and a store; then the four misaligned jumps."""
        a = self.asm
        sites = [
            lambda: a.emit32(0x0000_0073),                  # ECALL
            lambda: a.emit32(0x0010_0073),                  # EBREAK
            lambda: a.emit32(0x0000_0000),                  # an illegal word
            lambda: a.csr("csrrw", 9, MHARTID, 9),          # a read-only CSR written
            lambda: a.csr("csrrs", 9, 0x7C0, 0),            # an absent CSR
            lambda: a.load("lw", 9, GP, 2),
            lambda: a.load("lh", 9, GP, 5),
            lambda: a.load("lhu", 9, GP, 3),
            lambda: a.store("sw", 10, GP, 1),
            lambda: a.store("sh", 10, GP, 7),
        ]
        for site in sites:
            a.load("lw", 11, GP, 0x10)
            a.store("sw", 11, GP, 0x20)
            site()
            a.op("add", 12, 12, 11)
        # Each jump to a target two bytes off a multiple of four, taken;
        # then one branch that is not taken, which must not trap. x14 is 1.
        a.opi("addi", 14, 0, 1)
        branches = [("beq", 0, 0), ("bne", 14, 0), ("blt", 0, 14), ("bge", 14, 0),
                    ("bltu", 0, 14), ("bgeu", 14, 0), ("bltu", 0, 0)]
        for style in [("jal",), ("jalr",)] + branches:
            target = a.new_label()
            a.load("lw", 11, GP, 0x10)
            if style[0] == "jal":
                a.emit32(lambda pc, labels, t=target: enc_j(1, labels[t] - pc + 2))
            elif style[0] == "jalr":
                a.la(TP, target, 2)
                a.jalr(1, TP, 0)
            else:
                a.emit32(lambda pc, labels, t=target, b=style:
                         enc_b(F3_BRANCH[b[0]], b[1], b[2], labels[t] - pc + 2))
            a.opi("addi", 13, 13, 1)
            a.label(target)
        a.op("add", 12, 12, 13)


def build_rv32i(kind, seed, size):
    """`build` for `GenRV32I`."""
    gen = GenRV32I(kind, seed)
    gen.prologue()
    if kind == "i_csr":
        for task in gen.csr_tasks():
            gen.csr_access(*task)
    elif kind == "i_sweep":
        gen.sweep_body()
    for _ in range(size):
        gen.item()
    gen.epilogue()
    halves = gen.asm.image()
    if gen.asm.pc > DATA:
        raise model.ModelError("the program runs into its data")
    words = {}
    for addr, half in halves.items():
        words[addr >> 2] = words.get(addr >> 2, 0) | half << (8 * (addr & 2))
    data = random.Random("rv32i-data/%d" % seed)
    for i in range(DATA_WORDS):
        words[DATA // 4 + i] = data.getrandbits(32)
    return words


def program_text_rv32i(kind, seed, size):
    words = build_rv32i(kind, seed, size)
    lines = ["// A program for rv32i_serial, made by tools/rv32imac_gen.py; do not edit.",
             "// kind=%s seed=%d config=- size=%d" % (kind, seed, size)]
    expect = 0
    for index in sorted(words):
        if index != expect:
            lines.append("@%x" % index)
        lines.append("%08x" % words[index])
        expect = index + 1
    return "\n".join(lines) + "\n"


def write_corpus_rv32i(directory):
    import os
    os.makedirs(directory, exist_ok=True)
    for name, kind, seed, size in CORPUS_RV32I:
        text = program_text_rv32i(kind, seed, size)
        trace = trace_text(text, "")
        with open(os.path.join(directory, name + ".hex"), "w", newline="\n") as handle:
            handle.write(text)
        with open(os.path.join(directory, name + ".trace"), "w", newline="\n") as handle:
            handle.write(trace)


def main(argv):
    """The RV32I programs' own commands; rv32imac's are the model's.

        rv32imac_gen.py rv32i-corpus DIR
        rv32imac_gen.py rv32i-gen --seed N --kind KIND [--size N] -o PROG.hex
    """
    import argparse
    parser = argparse.ArgumentParser(description="programs for rv32i_serial")
    sub = parser.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("rv32i-corpus")
    p.add_argument("dir")
    p = sub.add_parser("rv32i-gen")
    p.add_argument("--seed", type=int, required=True)
    p.add_argument("--kind", default="i_mix", choices=sorted(WEIGHTS_RV32I))
    p.add_argument("--size", type=int, default=400)
    p.add_argument("-o", "--output", required=True)
    args = parser.parse_args(argv)
    if args.cmd == "rv32i-corpus":
        write_corpus_rv32i(args.dir)
    else:
        with open(args.output, "w", newline="\n") as handle:
            handle.write(program_text_rv32i(args.kind, args.seed, args.size))


if __name__ == "__main__":
    import sys
    main(sys.argv[1:])
