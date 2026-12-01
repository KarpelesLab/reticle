#!/usr/bin/env python3
"""An instruction-set model of the hart `ip/cpu/rv32imac` implements.

Written from the ratified manuals and from nothing else:

    The RISC-V Instruction Set Manual, Volume I: Unprivileged Architecture
        RV32I, "M", "A", "C", "Zicsr", "Zifencei", "Zicntr"
    The RISC-V Instruction Set Manual, Volume II: Privileged Architecture
        machine-level ISA, for a hart with M and U modes

It executes one instruction at a time and has no pipeline, no queue, no
forwarding and no stall to get wrong, which is the point: the hardware
is held to it instruction for instruction (`tests/ip_rv32imac.rs`), and
the two are built so differently that the same slip is unlikely in both.
A 32-bit instruction is recognised by a (mask, match) pair typed from the
manual's instruction listings; a compressed one is executed directly from
its own field layout, never by expanding it, which is what the hardware
does.

What the manual leaves to the implementation is decided the way the
hardware decides it, and each of those is a statement about this hart
rather than about RISC-V (the README lists them): WARL fields, what
`mtval` receives, which optional CSRs exist, when the LR reservation is
lost, and that an interrupt is taken at the first instruction boundary
at which it is pending and enabled.

The platform around the hart is the test bench's, `Platform` below.

Usage:
    rv32imac_model.py run    PROG.hex [--config macu] [--trace FILE] [--max N]
    rv32imac_model.py sig    IMAGE.bin --begin ADDR --end ADDR [--config macu]
    rv32imac_model.py image  IMAGE.bin [--config macu]    console, halt, count
    rv32imac_model.py corpus DIR                 write the committed corpus
    rv32imac_model.py gen    --seed N --kind KIND --config macu -o PROG.hex
    rv32imac_model.py trace  PROG.hex            the trace of a program file

A configuration is the letters after "rv32i": m (multiply and divide),
z (multiply only, Zmmul), a, c, u (user mode).
"""

import sys

M32 = 0xFFFFFFFF

RAM_BASE = 0x0000_0000
DEV_BASE = 0xF000_0000
DEV_HALT = DEV_BASE + 0x0   # write: stop
DEV_PUTC = DEV_BASE + 0x4   # write: a byte of console output
DEV_IRQ = DEV_BASE + 0x8    # read / write: the three interrupt lines
DEV_ARM = DEV_BASE + 0xC    # write: lines to raise once the hart sleeps

# Interrupt line bits of the IRQ device, and the mip bit each one is.
LINE_SOFT, LINE_TIMER, LINE_EXT = 1, 2, 4
MIP_MSIP, MIP_MTIP, MIP_MEIP = 1 << 3, 1 << 7, 1 << 11

PRV_U, PRV_M = 0, 3


def sx(value, bits):
    """`value`, a `bits`-wide two's complement number, as a Python int."""
    value &= (1 << bits) - 1
    return value - (1 << bits) if value >> (bits - 1) else value


def bits(word, hi, lo):
    return (word >> lo) & ((1 << (hi - lo + 1)) - 1)


class Config:
    """Which optional parts the hart has."""

    def __init__(self, letters="macu"):
        self.letters = letters
        self.mul = "m" in letters or "z" in letters
        self.div = "m" in letters
        self.a = "a" in letters
        self.c = "c" in letters
        self.u = "u" in letters

    def misa(self):
        value = (1 << 30) | (1 << 8)
        if self.a:
            value |= 1 << 0
        if self.c:
            value |= 1 << 2
        if self.div:
            value |= 1 << 12
        if self.u:
            value |= 1 << 20
        return value


class Halt(Exception):
    pass


class ModelError(Exception):
    pass


class Platform:
    """The memory and the four device registers of the test bench.

    RAM starts at zero. Anything outside it and outside the devices reads
    as zero and ignores writes, which is what the bench's memory does.
    """

    def __init__(self, size=1 << 16):
        self.ram = bytearray(size)
        self.lines = 0
        self.arm = 0
        self.console = bytearray()
        self.halted = None

    def load_words(self, words, base=0):
        for i, word in enumerate(words):
            self.ram[base + 4 * i: base + 4 * i + 4] = word.to_bytes(4, "little")

    def read_word(self, addr):
        """The word at a word-aligned address."""
        if addr + 4 <= len(self.ram):
            return int.from_bytes(self.ram[addr:addr + 4], "little")
        if addr == DEV_IRQ:
            return self.lines
        return 0

    def write_word(self, addr, value, mask):
        """Writes the byte lanes `mask` selects of a word-aligned address."""
        if addr + 4 <= len(self.ram):
            for lane in range(4):
                if mask >> lane & 1:
                    self.ram[addr + lane] = (value >> (8 * lane)) & 0xFF
        elif addr == DEV_HALT:
            self.halted = value
        elif addr == DEV_PUTC:
            if mask & 1:
                self.console.append(value & 0xFF)
        elif addr == DEV_IRQ:
            if mask & 1:
                self.lines = value & 7
        elif addr == DEV_ARM:
            if mask & 1:
                self.arm = value & 7


class Record:
    """One retirement, with the fields of the RVFI trace."""

    __slots__ = ("pc", "insn", "npc", "trap", "intr", "mode", "rs1", "rs1v", "rs2", "rs2v",
                 "rd", "rdv", "maddr", "rmask", "rdata", "wmask", "wdata",
                 "mstatus", "mepc", "mcause", "mtval")

    def __init__(self):
        for name in self.__slots__:
            setattr(self, name, 0)


def lane_mask(mask):
    out = 0
    for lane in range(4):
        if mask >> lane & 1:
            out |= 0xFF << (8 * lane)
    return out


class TraceWriter:
    """The text form of a trace, shared with `tests/ip_rv32imac.rs`.

    One line a record:

        PC INSN NPC FLAGS [aN=V] [bN=V] [dN=V] [rA/M=V] [wA/M=V] [cS,E,C,T]

    FLAGS is `-`, or letters: T trapped, I first of a handler, U user
    mode. `a`, `b` and `d` are rs1, rs2 and rd, left out when x0. `r` and
    `w` are the memory read and write: word address, byte-lane mask, and
    the word with the lanes outside the mask cleared. `c` is mstatus,
    mepc, mcause and mtval after the instruction, left out when none of
    them changed since the line before. Everything is hexadecimal but the
    register numbers.
    """

    def __init__(self):
        self.csrs = (0x1800, 0, 0, 0)
        self.lines = []

    def add(self, r):
        flags = ("T" if r.trap else "") + ("I" if r.intr else "") + ("U" if r.mode == PRV_U else "")
        parts = ["%x %x %x %s" % (r.pc, r.insn, r.npc, flags or "-")]
        if r.rs1:
            parts.append("a%d=%x" % (r.rs1, r.rs1v))
        if r.rs2:
            parts.append("b%d=%x" % (r.rs2, r.rs2v))
        if r.rd:
            parts.append("d%d=%x" % (r.rd, r.rdv))
        if r.rmask:
            parts.append("r%x/%x=%x" % (r.maddr, r.rmask, r.rdata & lane_mask(r.rmask)))
        if r.wmask:
            parts.append("w%x/%x=%x" % (r.maddr, r.wmask, r.wdata & lane_mask(r.wmask)))
        csrs = (r.mstatus, r.mepc, r.mcause, r.mtval)
        if csrs != self.csrs:
            parts.append("c%x,%x,%x,%x" % csrs)
            self.csrs = csrs
        self.lines.append(" ".join(parts))

    def text(self):
        return "\n".join(self.lines) + "\n"


class Trap(Exception):
    """A synchronous exception: the cause and what mtval is given."""

    def __init__(self, cause, tval):
        Exception.__init__(self)
        self.cause = cause
        self.tval = tval


# ---------------------------------------------------------------------------
# The 32-bit instructions, as the manual lists them: a mask of the bits
# that identify the instruction and the value they have.
# ---------------------------------------------------------------------------

def _f3(opcode, funct3):
    return (0x0000707F, opcode | funct3 << 12)


def _f7(opcode, funct3, funct7):
    return (0xFE00707F, opcode | funct3 << 12 | funct7 << 25)


def _amo(funct5):
    return (0xF800707F, 0x2F | 2 << 12 | funct5 << 27)


BASE = [
    ("lui", (0x7F, 0x37)), ("auipc", (0x7F, 0x17)), ("jal", (0x7F, 0x6F)),
    ("jalr", _f3(0x67, 0)),
    ("beq", _f3(0x63, 0)), ("bne", _f3(0x63, 1)), ("blt", _f3(0x63, 4)),
    ("bge", _f3(0x63, 5)), ("bltu", _f3(0x63, 6)), ("bgeu", _f3(0x63, 7)),
    ("lb", _f3(0x03, 0)), ("lh", _f3(0x03, 1)), ("lw", _f3(0x03, 2)),
    ("lbu", _f3(0x03, 4)), ("lhu", _f3(0x03, 5)),
    ("sb", _f3(0x23, 0)), ("sh", _f3(0x23, 1)), ("sw", _f3(0x23, 2)),
    ("addi", _f3(0x13, 0)), ("slti", _f3(0x13, 2)), ("sltiu", _f3(0x13, 3)),
    ("xori", _f3(0x13, 4)), ("ori", _f3(0x13, 6)), ("andi", _f3(0x13, 7)),
    ("slli", _f7(0x13, 1, 0x00)), ("srli", _f7(0x13, 5, 0x00)), ("srai", _f7(0x13, 5, 0x20)),
    ("add", _f7(0x33, 0, 0x00)), ("sub", _f7(0x33, 0, 0x20)), ("sll", _f7(0x33, 1, 0x00)),
    ("slt", _f7(0x33, 2, 0x00)), ("sltu", _f7(0x33, 3, 0x00)), ("xor", _f7(0x33, 4, 0x00)),
    ("srl", _f7(0x33, 5, 0x00)), ("sra", _f7(0x33, 5, 0x20)), ("or", _f7(0x33, 6, 0x00)),
    ("and", _f7(0x33, 7, 0x00)),
    ("fence", _f3(0x0F, 0)), ("fence.i", _f3(0x0F, 1)),
    ("ecall", (M32, 0x0000_0073)), ("ebreak", (M32, 0x0010_0073)),
    ("mret", (M32, 0x3020_0073)), ("wfi", (M32, 0x1050_0073)),
    ("csrrw", _f3(0x73, 1)), ("csrrs", _f3(0x73, 2)), ("csrrc", _f3(0x73, 3)),
    ("csrrwi", _f3(0x73, 5)), ("csrrsi", _f3(0x73, 6)), ("csrrci", _f3(0x73, 7)),
]
MUL = [("mul", _f7(0x33, 0, 1)), ("mulh", _f7(0x33, 1, 1)),
       ("mulhsu", _f7(0x33, 2, 1)), ("mulhu", _f7(0x33, 3, 1))]
DIV = [("div", _f7(0x33, 4, 1)), ("divu", _f7(0x33, 5, 1)),
       ("rem", _f7(0x33, 6, 1)), ("remu", _f7(0x33, 7, 1))]
ATOMIC = [
    ("lr.w", (0xF9F0707F, 0x1000202F)), ("sc.w", _amo(0b00011)),
    ("amoswap.w", _amo(0b00001)), ("amoadd.w", _amo(0b00000)), ("amoxor.w", _amo(0b00100)),
    ("amoand.w", _amo(0b01100)), ("amoor.w", _amo(0b01000)), ("amomin.w", _amo(0b10000)),
    ("amomax.w", _amo(0b10100)), ("amominu.w", _amo(0b11000)), ("amomaxu.w", _amo(0b11100)),
]

BRANCHES = ("beq", "bne", "blt", "bge", "bltu", "bgeu")
LOADS = {"lb": (1, True), "lh": (2, True), "lw": (4, True), "lbu": (1, False), "lhu": (2, False)}
STORES = {"sb": 1, "sh": 2, "sw": 4}
IMM_OPS = ("addi", "slti", "sltiu", "xori", "ori", "andi", "slli", "srli", "srai")
REG_OPS = ("add", "sub", "sll", "slt", "sltu", "xor", "srl", "sra", "or", "and")
CSR_OPS = ("csrrw", "csrrs", "csrrc", "csrrwi", "csrrsi", "csrrci")


def alu(name, a, b):
    """The integer computational operations, on 32-bit patterns."""
    if name in ("add", "addi"):
        return (a + b) & M32
    if name == "sub":
        return (a - b) & M32
    if name in ("sll", "slli"):
        return (a << (b & 31)) & M32
    if name in ("slt", "slti"):
        return int(sx(a, 32) < sx(b, 32))
    if name in ("sltu", "sltiu"):
        return int(a < b)
    if name in ("xor", "xori"):
        return a ^ b
    if name in ("srl", "srli"):
        return a >> (b & 31)
    if name in ("sra", "srai"):
        return (sx(a, 32) >> (b & 31)) & M32
    if name in ("or", "ori"):
        return a | b
    if name in ("and", "andi"):
        return a & b
    raise ModelError(name)


def muldiv(name, a, b):
    """The M extension, with the results it specifies in place of a trap."""
    sa, sb = sx(a, 32), sx(b, 32)
    if name == "mul":
        return (a * b) & M32
    if name == "mulh":
        return ((sa * sb) >> 32) & M32
    if name == "mulhsu":
        return ((sa * b) >> 32) & M32
    if name == "mulhu":
        return ((a * b) >> 32) & M32
    if name == "divu":
        return M32 if b == 0 else a // b
    if name == "remu":
        return a if b == 0 else a % b
    if name == "div":
        if b == 0:
            return M32
        if sa == -(1 << 31) and sb == -1:
            return a
        q = abs(sa) // abs(sb)
        return (-q if (sa < 0) != (sb < 0) else q) & M32
    if name == "rem":
        if b == 0:
            return a
        if sa == -(1 << 31) and sb == -1:
            return 0
        r = abs(sa) % abs(sb)
        return (-r if sa < 0 else r) & M32
    raise ModelError(name)


def amo(name, old, src):
    op = name[3:-2]
    if op == "swap":
        return src
    if op == "add":
        return (old + src) & M32
    if op == "xor":
        return old ^ src
    if op == "and":
        return old & src
    if op == "or":
        return old | src
    if op == "min":
        return old if sx(old, 32) < sx(src, 32) else src
    if op == "max":
        return src if sx(old, 32) < sx(src, 32) else old
    if op == "minu":
        return old if old < src else src
    if op == "maxu":
        return src if old < src else old
    raise ModelError(name)


class Hart:
    def __init__(self, config, platform, reset_vector=0):
        self.cfg = config
        self.plat = platform
        self.x = [0] * 32
        self.pc = reset_vector
        self.prv = PRV_M
        # mstatus fields
        self.mie_bit = 0
        self.mpie = 0
        self.mpp = PRV_M
        self.mprv = 0
        self.tw = 0
        self.mtvec = 0
        self.mcounteren = 0
        self.mscratch = 0
        self.mepc = 0
        self.mcause = 0
        self.mtval = 0
        self.mie = 0
        self.mcycle = 0
        self.minstret = 0
        self.reservation = None
        self.intr_next = False
        self.table = list(BASE)
        if config.mul:
            self.table += MUL
        if config.div:
            self.table += DIV
        if config.a:
            self.table += ATOMIC
        self.retired = 0

    # -- CSRs ---------------------------------------------------------------

    def mstatus(self):
        return (self.mie_bit << 3 | self.mpie << 7 | self.mpp << 11
                | self.mprv << 17 | self.tw << 21)

    def mip(self):
        lines = self.plat.lines
        return ((MIP_MSIP if lines & LINE_SOFT else 0) | (MIP_MTIP if lines & LINE_TIMER else 0)
                | (MIP_MEIP if lines & LINE_EXT else 0))

    def csr_read(self, addr):
        """The value of a CSR, or None if this hart has no such register."""
        cfg = self.cfg
        fixed = {
            0x300: self.mstatus(), 0x301: cfg.misa(), 0x304: self.mie, 0x305: self.mtvec,
            0x310: 0, 0x320: 0, 0x340: self.mscratch, 0x341: self.mepc, 0x342: self.mcause,
            0x343: self.mtval, 0x344: self.mip(),
            0xB00: self.mcycle & M32, 0xB80: self.mcycle >> 32,
            0xB02: self.minstret & M32, 0xB82: self.minstret >> 32,
            0xC00: self.mcycle & M32, 0xC80: self.mcycle >> 32,
            0xC02: self.minstret & M32, 0xC82: self.minstret >> 32,
            0xF11: 0, 0xF12: 0, 0xF13: 0, 0xF14: 0, 0xF15: 0,
        }
        if addr in fixed:
            return fixed[addr]
        if addr == 0x306:
            return self.mcounteren if cfg.u else None
        # mhpmcounter3..31 and their high halves, mhpmevent3..31, and the
        # unprivileged hpmcounter3..31 with theirs: present and zero.
        for base in (0xB00, 0xB80, 0x320, 0xC00, 0xC80):
            if base + 3 <= addr <= base + 31:
                return 0
        return None

    def csr_write(self, addr, value):
        cfg = self.cfg
        if addr == 0x300:
            self.mie_bit = value >> 3 & 1
            self.mpie = value >> 7 & 1
            if cfg.u:
                mpp = value >> 11 & 3
                if mpp in (PRV_U, PRV_M):
                    self.mpp = mpp
                self.mprv = value >> 17 & 1
                self.tw = value >> 21 & 1
        elif addr == 0x304:
            self.mie = value & (MIP_MSIP | MIP_MTIP | MIP_MEIP)
        elif addr == 0x305:
            self.mtvec = value & ~2 & M32
        elif addr == 0x306:
            self.mcounteren = value & 5
        elif addr == 0x340:
            self.mscratch = value
        elif addr == 0x341:
            self.mepc = value & (~1 if cfg.c else ~3) & M32
        elif addr == 0x342:
            self.mcause = value & 0x8000000F
        elif addr == 0x343:
            self.mtval = value
        elif addr == 0xB00:
            self.mcycle = (self.mcycle & ~M32) | value
        elif addr == 0xB80:
            self.mcycle = (self.mcycle & M32) | value << 32
        elif addr == 0xB02:
            self.minstret = (self.minstret & ~M32) | value
        elif addr == 0xB82:
            self.minstret = (self.minstret & M32) | value << 32
        # Everything else that exists and is writable by its address
        # (misa, mip, mstatush, mcountinhibit, the hpm registers) holds
        # nothing a write can change.

    def csr_access(self, insn, addr, writes):
        """Raises the illegal-instruction exception the access calls for."""
        value = self.csr_read(addr)
        illegal = value is None
        # Bits 9:8 of the address are the lowest privilege that may use it.
        if bits(addr, 9, 8) > self.prv:
            illegal = True
        # Bits 11:10 both set means read only.
        if writes and bits(addr, 11, 10) == 3:
            illegal = True
        # In U mode a counter is visible only if mcounteren says so.
        if self.prv == PRV_U and 0xC00 <= addr <= 0xC9F:
            if not self.mcounteren >> (addr & 31) & 1:
                illegal = True
        if illegal:
            raise Trap(2, insn)
        return value

    # -- traps --------------------------------------------------------------

    def enter_trap(self, cause, tval, interrupt):
        self.mepc = self.pc
        self.mcause = (1 << 31 if interrupt else 0) | cause
        self.mtval = tval
        self.mpie = self.mie_bit
        self.mie_bit = 0
        self.mpp = self.prv
        self.prv = PRV_M
        self.reservation = None
        base = self.mtvec & ~3
        if interrupt and self.mtvec & 1:
            base += 4 * cause
        self.pc = base & M32

    def pending_interrupt(self):
        active = self.mip() & self.mie
        if not active:
            return None
        if self.prv == PRV_M and not self.mie_bit:
            return None
        # MEI, then MSI, then MTI.
        if active & MIP_MEIP:
            return 11
        if active & MIP_MSIP:
            return 3
        return 7

    # -- memory -------------------------------------------------------------

    def load(self, rec, addr, size, signed):
        if addr % size:
            raise Trap(4, addr)
        word = self.plat.read_word(addr & ~3)
        rec.maddr, rec.rmask, rec.rdata = addr & ~3, 0xF, word
        value = (word >> (8 * (addr & 3))) & ((1 << (8 * size)) - 1)
        return sx(value, 8 * size) & M32 if signed else value

    def store(self, rec, addr, size, value):
        if addr % size:
            raise Trap(6, addr)
        mask = ((1 << size) - 1) << (addr & 3)
        data = (value & ((1 << (8 * size)) - 1)) << (8 * (addr & 3))
        self.plat.write_word(addr & ~3, data, mask)
        rec.maddr, rec.wmask, rec.wdata = addr & ~3, mask, data

    def fetch16(self, addr):
        word = self.plat.read_word(addr & ~3)
        return (word >> 16) if addr & 2 else (word & 0xFFFF)

    # -- one instruction ----------------------------------------------------

    def step(self):
        """Runs one instruction boundary. Returns a Record, or None when an
        interrupt was taken instead of an instruction."""
        cause = self.pending_interrupt()
        if cause is not None:
            self.enter_trap(cause, 0, True)
            self.intr_next = True
            return None

        rec = Record()
        rec.pc = self.pc
        rec.mode = self.prv
        rec.intr = self.intr_next
        low = self.fetch16(self.pc)
        compressed = self.cfg.c and (low & 3) != 3
        if compressed:
            insn, length = low, 2
        else:
            insn, length = low | self.fetch16(self.pc + 2) << 16, 4
        rec.insn = insn
        self.next_pc = (self.pc + length) & M32
        self.count_this = True
        try:
            if compressed:
                self.exec16(rec, insn)
            else:
                self.exec32(rec, insn)
        except Trap as trap:
            rec.trap = 1
            rec.rd = rec.rdv = 0
            rec.rmask = rec.wmask = 0
            self.enter_trap(trap.cause, trap.tval, False)
            self.intr_next = True
        else:
            if rec.rd:
                self.x[rec.rd] = rec.rdv
            self.pc = self.next_pc
            self.intr_next = False
            if self.count_this:
                self.minstret = (self.minstret + 1) & ((1 << 64) - 1)
            self.retired += 1
        if not rec.rmask and not rec.wmask:
            rec.maddr = 0
        rec.npc = self.pc
        rec.mstatus, rec.mepc = self.mstatus(), self.mepc
        rec.mcause, rec.mtval = self.mcause, self.mtval
        return rec

    def reads(self, rec, rs1, rs2):
        rec.rs1, rec.rs1v = rs1, self.x[rs1]
        rec.rs2, rec.rs2v = rs2, self.x[rs2]
        return rec.rs1v, rec.rs2v

    def writes(self, rec, rd, value):
        if rd:
            rec.rd, rec.rdv = rd, value & M32

    def jump(self, target):
        """A control transfer; without C the target must be a multiple of four."""
        target &= ~1 & M32
        if not self.cfg.c and target & 2:
            raise Trap(0, target)
        self.next_pc = target

    def exec32(self, rec, insn):
        name = None
        for candidate, (mask, match) in self.table:
            if insn & mask == match:
                name = candidate
                break
        if name is None:
            raise Trap(2, insn)
        rd, rs1, rs2 = bits(insn, 11, 7), bits(insn, 19, 15), bits(insn, 24, 20)
        imm_i = sx(insn >> 20, 12)
        imm_s = sx(bits(insn, 31, 25) << 5 | bits(insn, 11, 7), 12)
        imm_b = sx(bits(insn, 31, 31) << 12 | bits(insn, 7, 7) << 11
                   | bits(insn, 30, 25) << 5 | bits(insn, 11, 8) << 1, 13)
        imm_u = insn & 0xFFFFF000
        imm_j = sx(bits(insn, 31, 31) << 20 | bits(insn, 19, 12) << 12
                   | bits(insn, 20, 20) << 11 | bits(insn, 30, 21) << 1, 21)
        pc = self.pc
        link = self.next_pc

        if name == "lui":
            self.writes(rec, rd, imm_u)
        elif name == "auipc":
            self.writes(rec, rd, pc + imm_u)
        elif name == "jal":
            self.jump(pc + imm_j)
            self.writes(rec, rd, link)
        elif name == "jalr":
            a, _ = self.reads(rec, rs1, 0)
            self.jump(a + imm_i)
            self.writes(rec, rd, link)
        elif name in BRANCHES:
            a, b = self.reads(rec, rs1, rs2)
            taken = {
                "beq": a == b, "bne": a != b,
                "blt": sx(a, 32) < sx(b, 32), "bge": sx(a, 32) >= sx(b, 32),
                "bltu": a < b, "bgeu": a >= b,
            }[name]
            if taken:
                self.jump(pc + imm_b)
        elif name in LOADS:
            a, _ = self.reads(rec, rs1, 0)
            size, signed = LOADS[name]
            self.writes(rec, rd, self.load(rec, (a + imm_i) & M32, size, signed))
        elif name in STORES:
            a, b = self.reads(rec, rs1, rs2)
            self.store(rec, (a + imm_s) & M32, STORES[name], b)
        elif name in IMM_OPS:
            a, _ = self.reads(rec, rs1, 0)
            self.writes(rec, rd, alu(name, a, imm_i & M32))
        elif name in REG_OPS:
            a, b = self.reads(rec, rs1, rs2)
            self.writes(rec, rd, alu(name, a, b))
        elif name in ("mul", "mulh", "mulhsu", "mulhu", "div", "divu", "rem", "remu"):
            a, b = self.reads(rec, rs1, rs2)
            self.writes(rec, rd, muldiv(name, a, b))
        elif name == "fence":
            pass
        elif name == "fence.i":
            pass
        elif name == "ecall":
            raise Trap(11 if self.prv == PRV_M else 8, 0)
        elif name == "ebreak":
            raise Trap(3, pc)
        elif name == "mret":
            if self.prv != PRV_M:
                raise Trap(2, insn)
            self.do_mret()
        elif name == "wfi":
            if self.prv == PRV_U and self.tw:
                raise Trap(2, insn)
            self.do_wfi()
        elif name in CSR_OPS:
            self.exec_csr(rec, name, insn, rd, rs1)
        elif name == "lr.w":
            a, _ = self.reads(rec, rs1, 0)
            value = self.load(rec, a, 4, False)
            self.reservation = a
            self.writes(rec, rd, value)
        elif name == "sc.w":
            a, b = self.reads(rec, rs1, rs2)
            if a % 4:
                raise Trap(6, a)
            if self.reservation == a:
                self.store(rec, a, 4, b)
                self.writes(rec, rd, 0)
            else:
                self.writes(rec, rd, 1)
            self.reservation = None
        elif name.startswith("amo"):
            a, b = self.reads(rec, rs1, rs2)
            if a % 4:
                raise Trap(6, a)
            old = self.load(rec, a, 4, False)
            self.store(rec, a, 4, amo(name, old, b))
            self.writes(rec, rd, old)
        else:
            raise ModelError(name)

    def do_mret(self):
        self.next_pc = self.mepc
        self.mie_bit = self.mpie
        self.mpie = 1
        self.prv = self.mpp
        if self.mpp != PRV_M:
            self.mprv = 0
        self.mpp = PRV_U if self.cfg.u else PRV_M
        self.reservation = None

    def do_wfi(self):
        if self.mip() & self.mie:
            return
        # The hart sleeps. The bench raises the armed lines when it sees
        # that, and with nothing armed nothing would ever wake it.
        self.plat.lines |= self.plat.arm
        self.plat.arm = 0
        if not self.mip() & self.mie:
            raise ModelError("wfi at %#x with nothing to wake it" % self.pc)

    def exec_csr(self, rec, name, insn, rd, rs1):
        addr = insn >> 20
        if name.endswith("i"):
            source = rs1
            op = name[:-1]
        else:
            source, _ = self.reads(rec, rs1, 0)
            op = name
        # CSRRW always writes; the set and clear forms write unless the
        # source is register x0 or a zero immediate field.
        writes = op == "csrrw" or rs1 != 0
        old = self.csr_access(insn, addr, writes)
        if writes:
            new = {"csrrw": source, "csrrs": old | source, "csrrc": old & ~source}[op] & M32
            self.csr_write(addr, new)
            if addr in (0xB02, 0xB82):
                self.count_this = False
        self.writes(rec, rd, old)

    # -- the compressed instructions, each from its own format ---------------

    def exec16(self, rec, c):
        quadrant, funct3 = c & 3, c >> 13
        pc, link = self.pc, self.next_pc
        rdp, rs1p = 8 + bits(c, 4, 2), 8 + bits(c, 9, 7)
        rd, rs2 = bits(c, 11, 7), bits(c, 6, 2)
        imm6 = sx(bits(c, 12, 12) << 5 | bits(c, 6, 2), 6)
        illegal = Trap(2, c)

        if quadrant == 0:
            if funct3 == 0:        # C.ADDI4SPN
                imm = (bits(c, 10, 7) << 6 | bits(c, 12, 11) << 4 | bits(c, 5, 5) << 3
                       | bits(c, 6, 6) << 2)
                if imm == 0:
                    raise illegal
                a, _ = self.reads(rec, 2, 0)
                self.writes(rec, rdp, a + imm)
            elif funct3 in (2, 6):  # C.LW, C.SW
                imm = bits(c, 5, 5) << 6 | bits(c, 12, 10) << 3 | bits(c, 6, 6) << 2
                if funct3 == 2:
                    a, _ = self.reads(rec, rs1p, 0)
                    self.writes(rec, rdp, self.load(rec, (a + imm) & M32, 4, True))
                else:
                    a, b = self.reads(rec, rs1p, rdp)
                    self.store(rec, (a + imm) & M32, 4, b)
            else:
                raise illegal
        elif quadrant == 1:
            if funct3 == 0:        # C.NOP, C.ADDI
                a, _ = self.reads(rec, rd, 0)
                self.writes(rec, rd, a + imm6)
            elif funct3 in (1, 5):  # C.JAL, C.J
                imm = sx(bits(c, 12, 12) << 11 | bits(c, 8, 8) << 10 | bits(c, 10, 9) << 8
                         | bits(c, 6, 6) << 7 | bits(c, 7, 7) << 6 | bits(c, 2, 2) << 5
                         | bits(c, 11, 11) << 4 | bits(c, 5, 3) << 1, 12)
                self.jump(pc + imm)
                if funct3 == 1:
                    self.writes(rec, 1, link)
            elif funct3 == 2:      # C.LI
                self.writes(rec, rd, imm6)
            elif funct3 == 3:
                if imm6 == 0:
                    raise illegal
                if rd == 2:        # C.ADDI16SP
                    imm = sx(bits(c, 12, 12) << 9 | bits(c, 4, 3) << 7 | bits(c, 5, 5) << 6
                             | bits(c, 2, 2) << 5 | bits(c, 6, 6) << 4, 10)
                    a, _ = self.reads(rec, 2, 0)
                    self.writes(rec, 2, a + imm)
                else:              # C.LUI
                    self.writes(rec, rd, imm6 << 12)
            elif funct3 == 4:
                kind = bits(c, 11, 10)
                if kind in (0, 1):  # C.SRLI, C.SRAI
                    if bits(c, 12, 12):
                        raise illegal
                    a, _ = self.reads(rec, rs1p, 0)
                    self.writes(rec, rs1p, alu("srli" if kind == 0 else "srai", a, rs2))
                elif kind == 2:    # C.ANDI
                    a, _ = self.reads(rec, rs1p, 0)
                    self.writes(rec, rs1p, a & imm6)
                else:
                    if bits(c, 12, 12):
                        raise illegal
                    a, b = self.reads(rec, rs1p, rdp)
                    op = ("sub", "xor", "or", "and")[bits(c, 6, 5)]
                    self.writes(rec, rs1p, alu(op, a, b))
            else:                  # C.BEQZ, C.BNEZ
                imm = sx(bits(c, 12, 12) << 8 | bits(c, 6, 5) << 6 | bits(c, 2, 2) << 5
                         | bits(c, 11, 10) << 3 | bits(c, 4, 3) << 1, 9)
                a, _ = self.reads(rec, rs1p, 0)
                if (a == 0) == (funct3 == 6):
                    self.jump(pc + imm)
        elif quadrant == 2:
            if funct3 == 0:        # C.SLLI
                if bits(c, 12, 12):
                    raise illegal
                a, _ = self.reads(rec, rd, 0)
                self.writes(rec, rd, alu("slli", a, rs2))
            elif funct3 == 2:      # C.LWSP
                if rd == 0:
                    raise illegal
                imm = bits(c, 3, 2) << 6 | bits(c, 12, 12) << 5 | bits(c, 6, 4) << 2
                a, _ = self.reads(rec, 2, 0)
                self.writes(rec, rd, self.load(rec, (a + imm) & M32, 4, True))
            elif funct3 == 4:
                if not bits(c, 12, 12):
                    if rs2 == 0:   # C.JR
                        if rd == 0:
                            raise illegal
                        a, _ = self.reads(rec, rd, 0)
                        self.jump(a)
                    else:          # C.MV
                        _, b = self.reads(rec, 0, rs2)
                        self.writes(rec, rd, b)
                elif rs2 == 0:
                    if rd == 0:    # C.EBREAK
                        raise Trap(3, pc)
                    a, _ = self.reads(rec, rd, 0)   # C.JALR
                    self.jump(a)
                    self.writes(rec, 1, link)
                else:              # C.ADD
                    a, b = self.reads(rec, rd, rs2)
                    self.writes(rec, rd, a + b)
            elif funct3 == 6:      # C.SWSP
                imm = bits(c, 8, 7) << 6 | bits(c, 12, 9) << 2
                a, b = self.reads(rec, 2, rs2)
                self.store(rec, (a + imm) & M32, 4, b)
            else:
                raise illegal
        else:
            raise ModelError("not a compressed instruction")


# ---------------------------------------------------------------------------
# Running
# ---------------------------------------------------------------------------

def run(hart, limit, writer=None):
    """Runs until the program writes the halt register. Returns the number
    of records."""
    count = 0
    while hart.plat.halted is None:
        if count >= limit:
            raise ModelError("no halt within %d instructions" % limit)
        rec = hart.step()
        if rec is None:
            continue
        count += 1
        if writer is not None:
            writer.add(rec)
    return count


def parse_hex(text):
    """A program file: `// key=value` header lines, then a word a line,
    with `@index` moving to another word index as `$readmemh` has it.
    Returns the words by index and the header."""
    words, header, index = {}, {}, 0
    for line in text.splitlines():
        if line.startswith("//"):
            for item in line[2:].split():
                if "=" in item:
                    key, value = item.split("=", 1)
                    header[key] = value
            continue
        line = line.strip()
        if not line:
            continue
        if line.startswith("@"):
            index = int(line[1:], 16)
            continue
        words[index] = int(line, 16)
        index += 1
    if header.get("config") == "-":
        header["config"] = ""
    return words, header


def read_hex(path):
    with open(path) as handle:
        return parse_hex(handle.read())


def load(words, size=1 << 16):
    plat = Platform(size)
    for index, word in words.items():
        plat.load_words([word], 4 * index)
    return plat


def trace_of(words, letters, limit=200000):
    hart = Hart(Config(letters), load(words))
    writer = TraceWriter()
    run(hart, limit, writer)
    return writer.text()


def main(argv):
    import argparse
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = parser.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("run")
    p.add_argument("prog")
    p.add_argument("--config")
    p.add_argument("--trace")
    p.add_argument("--max", type=int, default=5_000_000)
    p = sub.add_parser("trace")
    p.add_argument("prog")
    p = sub.add_parser("sig")
    p.add_argument("image")
    p.add_argument("--begin", required=True)
    p.add_argument("--end", required=True)
    p.add_argument("--config", default="macu")
    p.add_argument("--size", type=lambda s: int(s, 0), default=1 << 22)
    p.add_argument("--max", type=int, default=20_000_000)
    p = sub.add_parser("image")
    p.add_argument("image")
    p.add_argument("--config", default="macu")
    p.add_argument("--size", type=lambda s: int(s, 0), default=1 << 22)
    p.add_argument("--max", type=int, default=20_000_000)
    p = sub.add_parser("corpus")
    p.add_argument("dir")
    p = sub.add_parser("gen")
    p.add_argument("--seed", type=int, required=True)
    p.add_argument("--kind", default="mix")
    p.add_argument("--config", default="macu")
    p.add_argument("--size", type=int, default=400)
    p.add_argument("-o", "--output", required=True)
    args = parser.parse_args(argv)

    if args.cmd in ("run", "trace"):
        words, header = read_hex(args.prog)
        letters = getattr(args, "config", None)
        if letters is None:
            letters = header.get("config", "macu")
        plat = load(words)
        hart = Hart(Config(letters), plat)
        writer = TraceWriter()
        # A generated program is a few thousand instructions. One that has
        # not halted in two hundred thousand is not going to (a random
        # word that turned out to be a jump backwards, say), and saying so
        # at once matters to a caller that makes hundreds of them.
        count = run(hart, getattr(args, "max", 200_000), writer)
        if args.cmd == "trace":
            sys.stdout.write(writer.text())
        else:
            if args.trace:
                with open(args.trace, "w", newline="\n") as handle:
                    handle.write(writer.text())
            sys.stdout.write(plat.console.decode("latin-1"))
            print("halt=%#x records=%d retired=%d" % (plat.halted, count, hart.retired))
    elif args.cmd in ("sig", "image"):
        with open(args.image, "rb") as handle:
            image = handle.read()
        plat = Platform(args.size)
        plat.ram[:len(image)] = image
        hart = Hart(Config("" if args.config == "-" else args.config), plat)
        run(hart, args.max)
        if args.cmd == "sig":
            for addr in range(int(args.begin, 0), int(args.end, 0), 4):
                print("%08x" % plat.read_word(addr))
        else:
            sys.stdout.write(plat.console.decode("latin-1"))
            print("halt=%#x retired=%d" % (plat.halted, hart.retired))
    else:
        import rv32imac_gen
        if args.cmd == "corpus":
            rv32imac_gen.write_corpus(args.dir)
        else:
            text = rv32imac_gen.program_text(args.kind, args.seed, args.config, args.size)
            with open(args.output, "w", newline="\n") as handle:
                handle.write(text)


if __name__ == "__main__":
    main(sys.argv[1:])
