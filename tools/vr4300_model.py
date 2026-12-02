#!/usr/bin/env python3
"""A clean-room model of `ip/cpu/vr4300`: the MIPS III integer core, CP0,
and — when `Cpu(fpu=True)` — CP1, which the RTL does not have yet.

Written from the NEC VR4300 user's manual, the MIPS R4000 user's manual and
the observable behaviour that public test ROMs record, and from nothing
else: no emulator's and no other core's source was read. It is the
specification the RTL is held to, state for state, by `tests/ip_vr4300.rs`.

Three kinds of fact are in here and the comments say which is which:

* **manual**   read from the VR4300 / R4000 user's manuals;
* **measured** a value a test ROM asserts and real consoles pass
  (n64-systemtest, whose source states what the hardware returned), or a
  behaviour the n64brew wiki records from hardware;
* **chosen**   a place where neither says, and this model picks. Every one
  of those is listed in `ip/cpu/vr4300/README.md`.

The model is one instruction per `step()`. It has no pipeline, no caches
and no notion of a clock; `Count` and `Random` move once per step, which
is what the RTL does when its `count_tick` is tied to its own `dbg_step`.

Usage:
  vr4300_model.py gen [--out FILE] [--random N] [--seed S] [--trace]
  vr4300_model.py gen --fpu ...      the same programs on a processor with CP1
  vr4300_model.py gen --cache [--out FILE] [--random N] [--tlb N] [--seed S]
  vr4300_model.py gen --cp1 [--cached] [--out FILE] [--random N] [--ops N] [--seed S]
  vr4300_model.py selftest
  vr4300_model.py systemtest <n64-systemtest checkout>
  vr4300_model.py qemu [--cases N] [--seed S] [--qemu PATH]
  vr4300_model.py trace <case name>
"""

import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
CORPUS = os.path.join(HERE, "..", "testdata", "ip", "vr4300_corpus.txt")

M64 = (1 << 64) - 1
M32 = (1 << 32) - 1


def sx32(v):
    """The low 32 bits of `v`, sign-extended to 64."""
    v &= M32
    return v | 0xFFFFFFFF00000000 if v & 0x80000000 else v


def sx(v, bits):
    """`v` as a `bits`-wide two's complement number, as a Python int."""
    v &= (1 << bits) - 1
    return v - (1 << bits) if v >> (bits - 1) else v


def s64(v):
    return sx(v, 64)


# ---------------------------------------------------------------------------
# Encodings (MIPS III, from the manual's opcode tables)
# ---------------------------------------------------------------------------

SPECIAL = {
    "sll": 0, "srl": 2, "sra": 3, "sllv": 4, "srlv": 6, "srav": 7,
    "jr": 8, "jalr": 9, "syscall": 12, "break": 13, "sync": 15,
    "mfhi": 16, "mthi": 17, "mflo": 18, "mtlo": 19,
    "dsllv": 20, "dsrlv": 22, "dsrav": 23,
    "mult": 24, "multu": 25, "div": 26, "divu": 27,
    "dmult": 28, "dmultu": 29, "ddiv": 30, "ddivu": 31,
    "add": 32, "addu": 33, "sub": 34, "subu": 35,
    "and": 36, "or": 37, "xor": 38, "nor": 39, "slt": 42, "sltu": 43,
    "dadd": 44, "daddu": 45, "dsub": 46, "dsubu": 47,
    "tge": 48, "tgeu": 49, "tlt": 50, "tltu": 51, "teq": 52, "tne": 54,
    "dsll": 56, "dsrl": 58, "dsra": 59, "dsll32": 60, "dsrl32": 62,
    "dsra32": 63,
}
REGIMM = {
    "bltz": 0, "bgez": 1, "bltzl": 2, "bgezl": 3,
    "tgei": 8, "tgeiu": 9, "tlti": 10, "tltiu": 11, "teqi": 12, "tnei": 14,
    "bltzal": 16, "bgezal": 17, "bltzall": 18, "bgezall": 19,
}
OPCODE = {
    "j": 2, "jal": 3, "beq": 4, "bne": 5, "blez": 6, "bgtz": 7,
    "addi": 8, "addiu": 9, "slti": 10, "sltiu": 11, "andi": 12, "ori": 13,
    "xori": 14, "lui": 15, "beql": 20, "bnel": 21, "blezl": 22, "bgtzl": 23,
    "daddi": 24, "daddiu": 25, "ldl": 26, "ldr": 27,
    "lb": 32, "lh": 33, "lwl": 34, "lw": 35, "lbu": 36, "lhu": 37,
    "lwr": 38, "lwu": 39, "sb": 40, "sh": 41, "swl": 42, "sw": 43,
    "sdl": 44, "sdr": 45, "swr": 46, "cache": 47, "ll": 48, "lwc1": 49,
    "lwc2": 50, "lld": 52, "ldc1": 53, "ldc2": 54, "ld": 55, "sc": 56,
    "swc1": 57, "swc2": 58, "scd": 60, "sdc1": 61, "sdc2": 62, "sd": 63,
}
SPECIAL_BY = {v: k for k, v in SPECIAL.items()}
REGIMM_BY = {v: k for k, v in REGIMM.items()}
OPCODE_BY = {v: k for k, v in OPCODE.items()}

# The operands each mnemonic takes, in assembly order.
SHAPES = {}
for _m in ("add addu sub subu and or xor nor slt sltu dadd daddu dsub "
           "dsubu").split():
    SHAPES[_m] = "rd,rs,rt"
for _m in "sll srl sra dsll dsrl dsra dsll32 dsrl32 dsra32".split():
    SHAPES[_m] = "rd,rt,sa"
for _m in "sllv srlv srav dsllv dsrlv dsrav".split():
    SHAPES[_m] = "rd,rt,rs"
for _m in "mult multu div divu dmult dmultu ddiv ddivu".split():
    SHAPES[_m] = "rs,rt"
for _m in "tge tgeu tlt tltu teq tne".split():
    SHAPES[_m] = "rs,rt"
for _m in "mfhi mflo".split():
    SHAPES[_m] = "rd"
for _m in "mthi mtlo jr".split():
    SHAPES[_m] = "rs"
SHAPES["jalr"] = "rd,rs"
for _m in "syscall break sync".split():
    SHAPES[_m] = ""
for _m in "addi addiu slti sltiu andi ori xori daddi daddiu".split():
    SHAPES[_m] = "rt,rs,imm"
SHAPES["lui"] = "rt,imm"
for _m in ("lb lh lwl lw lbu lhu lwr lwu sb sh swl sw sdl sdr swr ll lld "
           "ld sc scd sd ldl ldr cache lwc1 lwc2 ldc1 ldc2 swc1 swc2 sdc1 "
           "sdc2").split():
    SHAPES[_m] = "rt,off(rs)"
for _m in "beq bne beql bnel".split():
    SHAPES[_m] = "rs,rt,rel"
for _m in ("blez bgtz blezl bgtzl bltz bgez bltzl bgezl bltzal bgezal "
           "bltzall bgezall").split():
    SHAPES[_m] = "rs,rel"
for _m in "tgei tgeiu tlti tltiu teqi tnei".split():
    SHAPES[_m] = "rs,imm"
for _m in "j jal".split():
    SHAPES[_m] = "abs"

CP0_NAMES = {
    "index": 0, "random": 1, "entrylo0": 2, "entrylo1": 3, "context": 4,
    "pagemask": 5, "wired": 6, "badvaddr": 8, "count": 9, "entryhi": 10,
    "compare": 11, "status": 12, "cause": 13, "epc": 14, "prid": 15,
    "config": 16, "lladdr": 17, "watchlo": 18, "watchhi": 19,
    "xcontext": 20, "perr": 26, "cacheerr": 27, "taglo": 28, "taghi": 29,
    "errorepc": 30,
}


def enc(mn, rs=0, rt=0, rd=0, sa=0, imm=0):
    """One instruction word. `imm` is the 16-bit field, or the 26-bit
    index for J and JAL, already divided by four."""
    if mn in SPECIAL:
        return (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | SPECIAL[mn]
    if mn in REGIMM:
        return (1 << 26) | (rs << 21) | (REGIMM[mn] << 16) | (imm & 0xFFFF)
    if mn in ("j", "jal"):
        return (OPCODE[mn] << 26) | (imm & 0x03FFFFFF)
    return (OPCODE[mn] << 26) | (rs << 21) | (rt << 16) | (imm & 0xFFFF)


def cop(z, sub, rt=0, rd=0):
    """MFCz (sub 0), DMFCz (1), CFCz (2), MTCz (4), DMTCz (5), CTCz (6)."""
    return ((16 + z) << 26) | (sub << 21) | (rt << 16) | (rd << 11)


def cop0_fn(fn):
    """TLBR 1, TLBWI 2, TLBWR 6, TLBP 8, ERET 24."""
    return (16 << 26) | (1 << 25) | fn


TLBR, TLBWI, TLBWR, TLBP, ERET = (cop0_fn(f) for f in (1, 2, 6, 8, 24))
NOP = 0


class Asm:
    """A small assembler: instructions by mnemonic, labels, fix-ups.

    `a.addiu(2, 3, 5)` takes its operands in assembly order (`SHAPES`);
    a branch takes a label name or an absolute address as its target.
    """

    def __init__(self, base):
        self.base = base
        self.words = []
        self.labels = {}
        self.fixups = []

    def here(self):
        return self.base + 4 * len(self.words)

    def label(self, name):
        self.labels[name] = self.here()

    def word(self, *ws):
        for w in ws:
            self.words.append(w & M32)

    def org(self, addr):
        assert addr >= self.here() and addr % 4 == 0, hex(addr)
        while self.here() < addr:
            self.words.append(0)

    def op(self, mn, *args):
        shape = SHAPES[mn]
        f = dict(rs=0, rt=0, rd=0, sa=0, imm=0)
        names = [n for n in re.split(r"[,()]", shape) if n]
        assert len(names) == len(args), (mn, args)
        for n, v in zip(names, args):
            if n in ("rel", "abs"):
                self.fixups.append((len(self.words), n, v))
            elif n == "off":
                f["imm"] = v
            else:
                f[n] = v
        self.word(enc(mn, **f))

    def __getattr__(self, mn):
        mn = mn.rstrip("_")
        if mn not in SHAPES:
            raise AttributeError(mn)
        return lambda *args: self.op(mn, *args)

    # A few things that are not one table entry.
    def nop(self, n=1):
        self.word(*[0] * n)

    def eret(self):
        self.word(ERET)

    def mfc0(self, rt, rd):
        self.word(cop(0, 0, rt, CP0_NAMES.get(rd, rd)))

    def dmfc0(self, rt, rd):
        self.word(cop(0, 1, rt, CP0_NAMES.get(rd, rd)))

    def mtc0(self, rt, rd):
        self.word(cop(0, 4, rt, CP0_NAMES.get(rd, rd)))

    def dmtc0(self, rt, rd):
        self.word(cop(0, 5, rt, CP0_NAMES.get(rd, rd)))

    def li32(self, r, v):
        """`r` = the 32-bit `v`, sign-extended: LUI then ORI."""
        v &= M32
        self.lui(r, v >> 16)
        if v & 0xFFFF:
            self.ori(r, r, v & 0xFFFF)

    def li64(self, r, v):
        """`r` = any 64-bit `v`, in at most six instructions."""
        v &= M64
        if v == sx32(v):
            return self.li32(r, v)
        self.lui(r, (v >> 48) & 0xFFFF)
        self.ori(r, r, (v >> 32) & 0xFFFF)
        self.dsll(r, r, 16)
        self.ori(r, r, (v >> 16) & 0xFFFF)
        self.dsll(r, r, 16)
        self.ori(r, r, v & 0xFFFF)

    def finish(self):
        for at, kind, target in self.fixups:
            dest = self.labels[target] if isinstance(target, str) else target
            pc = self.base + 4 * at
            if kind == "rel":
                off = (dest - (pc + 4)) >> 2
                assert -0x8000 <= off < 0x8000, (target, off)
                self.words[at] |= off & 0xFFFF
            else:
                assert (dest ^ (pc + 4)) & ~0x0FFFFFFF & M32 == 0, target
                self.words[at] |= (dest >> 2) & 0x03FFFFFF
        self.fixups = []
        return self.words


# ---------------------------------------------------------------------------
# The processor
# ---------------------------------------------------------------------------

# Exception codes (manual, Cause.ExcCode).
INT, MOD, TLBL, TLBS, ADEL, ADES = 0, 1, 2, 3, 4, 5
SYS, BP, RI, CPU, OV, TR = 8, 9, 10, 11, 12, 13

ST_IE, ST_EXL, ST_ERL = 1, 2, 4
ST_UX, ST_SX, ST_KX = 0x20, 0x40, 0x80
ST_BEV, ST_SR = 1 << 22, 1 << 20

# Write masks. Index, EntryLo, EntryHi, PageMask, Wired, Context, XContext,
# Config, LLAddr and bit 19 of Status are measured (n64-systemtest); the
# rest of Status, WatchLo, WatchHi and TagLo are from the manual.
INDEX_MASK = 0x8000003F
ENTRYLO_MASK = 0x3FFFFFFF
ENTRYLO_TLB_MASK = 0x03FFFFFE
ENTRYHI_MASK = 0xC00000FFFFFFE0FF
PAGEMASK_MASK = 0x01FFE000
STATUS_MASK = 0xFFF7FFFF
CONFIG_MASK = 0x0F00800F
CONFIG_FIXED = 0x70066460
CONFIG_RESET = 0x7006E463
PRID = 0x00000B22
CONTEXT_PTE = 0xFFFFFFFFFF800000
XCONTEXT_PTE = 0xFFFFFFFE00000000
UNUSED_CP0 = (7, 21, 22, 23, 24, 25, 31)

RESET_PC = 0xFFFFFFFFBFC00000


class Exc(Exception):
    """An exception the instruction in flight raises."""

    def __init__(self, code, badv=None, ce=0, refill=False, xtlb=False):
        super().__init__(code)
        self.code = code
        self.badv = badv
        self.ce = ce
        self.refill = refill
        self.xtlb = xtlb


def norm_mask(mask):
    """PageMask as a TLB entry keeps it: each pair of bits is both set
    when its upper bit was written set, else both clear (measured)."""
    out = 0
    for pair in range(6):
        if mask >> (14 + 2 * pair) & 1:
            out |= 3 << (13 + 2 * pair)
    return out

# ---------------------------------------------------------------------------
# CP1's arithmetic
# ---------------------------------------------------------------------------
#
# Exact: an operand is unpacked to an integer significand and an exponent,
# the operation is done in integers wide enough to lose nothing, and
# `fp_round` rounds and packs in whichever of the four modes FCSR selects.
# No host floating point is used anywhere.
#
# What is the VR4300's and not IEEE 754's is in `Cpu.fp_*` below, and all
# of it is measured: n64-systemtest's `tests/cop1/` states what consoles
# return, and those tests pass on the Rust transcription of this
# (`tests/n64/fpu.rs`), which runs that ROM and is held to this file by
# `testdata/ip/vr4300_cp1_corpus.txt`.

FPE = 15                  # Cause.ExcCode: floating-point exception
FP_I, FP_U, FP_O, FP_Z, FP_V, FP_E = 1, 2, 4, 8, 16, 32
FCSR_MASK = 0x0183FFFF    # measured (`CFC1 / CTC1 FCSR`)
FCR0 = 0xA00              # measured (`CFC1 / CTC1 (index 0)`)


class FpFault(Exception):
    """A floating-point exception; FCSR's cause field says which."""


class Fmt:
    """A binary format: exponent bits and fraction bits."""

    def __init__(self, e, m):
        self.e, self.m = e, m
        self.bias = (1 << (e - 1)) - 1
        self.exp_all = (1 << e) - 1
        self.sign_bit = 1 << (e + m)
        # The NaN the part produces: every fraction bit but the top one.
        self.nan = self.exp_all << m | ((1 << (m - 1)) - 1)

    def inf(self, sign):
        return self.exp_all << self.m | (self.sign_bit if sign else 0)

    def zero(self, sign):
        return self.sign_bit if sign else 0

    def is_nan(self, x):
        return (x >> self.m & self.exp_all == self.exp_all
                and x & ((1 << self.m) - 1) != 0)


SINGLE, DOUBLE = Fmt(8, 23), Fmt(11, 52)


def fp_unpack(f, bits):
    """('zero', sign), ('inf', sign), ('nan',) for a NaN the part accepts,
    ('refused',) for a NaN or a denormal it does not, or ('num', sign,
    exp, sig) meaning sig * 2**exp."""
    sign = bool(bits & f.sign_bit)
    e = bits >> f.m & f.exp_all
    frac = bits & ((1 << f.m) - 1)
    if e == f.exp_all:
        if frac == 0:
            return ("inf", sign)
        return ("nan",) if frac >> (f.m - 1) else ("refused",)
    if e == 0:
        return ("zero", sign) if frac == 0 else ("refused",)
    return ("num", sign, e - f.bias - f.m, frac | 1 << f.m)


def fp_up(rm, sign, odd, half, sticky):
    """Whether to round away from zero."""
    if rm == 0:
        return half and (sticky or odd)
    if rm == 1:
        return False
    return (not sign if rm == 2 else sign) and (half or sticky)


def fp_exact(bits):
    """An outcome: (bits, flags, tiny, sign)."""
    return (bits, 0, False, False)


def fp_round(f, sign, exp, sig, sticky, rm):
    """Rounds sig * 2**exp, plus something below its last bit when
    `sticky`, to the format. `tiny` is "smaller than the smallest normal
    number, before rounding".

    How much of that is measured: a result that rounds *up to* the
    smallest normal number is still an underflow — two of
    n64-systemtest's `COP1: DIV.S` cases fail on the executor if it is
    not. IEEE's own "after rounding", which rounds as if the exponent
    were unbounded and differs only for a result within a quarter of a
    unit below that number, was tried too and the ROM does not tell it
    from this. So between those two this is chosen."""
    emin = 1 - f.bias
    top = exp + sig.bit_length() - 1
    tiny = top < emin
    q = max(top, emin) - f.m
    shift = q - exp
    if shift <= 0:
        mant, half = sig << -shift, False
    else:
        mant = sig >> shift
        half = bool(sig >> (shift - 1) & 1)
        sticky = sticky or sig & ((1 << (shift - 1)) - 1) != 0
    flags = FP_I if half or sticky else 0
    if fp_up(rm, sign, bool(mant & 1), half, sticky):
        mant += 1
        if mant >> (f.m + 1):
            mant >>= 1
            q += 1
    if mant >> f.m == 0:
        bits = f.zero(sign) | mant
    else:
        biased = q + f.m + f.bias
        if biased >= f.exp_all:
            flags |= FP_O | FP_I
            to_inf = (True, False, not sign, sign)[rm]
            bits = f.inf(sign) if to_inf else f.inf(sign) - 1
        else:
            bits = f.zero(sign) | biased << f.m | mant & ((1 << f.m) - 1)
    return (bits, flags, tiny, sign)


def fp_add(f, a, b, negate_b, rm):
    if b[0] in ("zero", "inf"):
        b = (b[0], b[1] ^ negate_b)
    elif b[0] == "num":
        b = ("num", b[1] ^ negate_b, b[2], b[3])
    if a[0] == "inf" and b[0] == "inf":
        if a[1] == b[1]:
            return fp_exact(f.inf(a[1]))
        return (f.nan, FP_V, False, False)
    if a[0] == "inf":
        return fp_exact(f.inf(a[1]))
    if b[0] == "inf":
        return fp_exact(f.inf(b[1]))
    if a[0] == "zero" and b[0] == "zero":
        return fp_exact(f.zero(a[1] if a[1] == b[1] else rm == 3))
    if a[0] == "zero":
        return fp_round(f, b[1], b[2], b[3], False, rm)
    if b[0] == "zero":
        return fp_round(f, a[1], a[2], a[3], False, rm)
    # Exactly, on a common exponent: Python's integers are wide enough.
    exp = min(a[2], b[2])
    total = ((-1 if a[1] else 1) * (a[3] << (a[2] - exp))
             + (-1 if b[1] else 1) * (b[3] << (b[2] - exp)))
    if total == 0:
        return fp_exact(f.zero(rm == 3))
    return fp_round(f, total < 0, exp, abs(total), False, rm)


def fp_mul(f, a, b, rm):
    kinds = (a[0], b[0])
    if kinds in (("inf", "zero"), ("zero", "inf")):
        return (f.nan, FP_V, False, False)
    sign = a[1] ^ b[1]
    if "inf" in kinds:
        return fp_exact(f.inf(sign))
    if "zero" in kinds:
        return fp_exact(f.zero(sign))
    return fp_round(f, sign, a[2] + b[2], a[3] * b[3], False, rm)


def fp_div(f, a, b, rm):
    kinds = (a[0], b[0])
    if kinds in (("inf", "inf"), ("zero", "zero")):
        return (f.nan, FP_V, False, False)
    sign = a[1] ^ b[1]
    if a[0] == "inf":
        return fp_exact(f.inf(sign))
    if b[0] == "inf" or a[0] == "zero":
        return fp_exact(f.zero(sign))
    if b[0] == "zero":
        return (f.inf(sign), FP_Z, False, False)
    n = a[3] << 70
    return fp_round(f, sign, a[2] - b[2] - 70, n // b[3], n % b[3] != 0, rm)


def fp_sqrt(f, a, rm):
    if a[0] == "zero":
        return fp_exact(f.zero(a[1]))
    if a[1]:
        return (f.nan, FP_V, False, False)
    if a[0] == "inf":
        return fp_exact(f.inf(False))
    exp, sig = a[2], a[3]
    if exp & 1:
        exp, sig = exp - 1, sig << 1
    n = sig << 64
    # The integer square root, by Newton's iteration from above.
    root = 1 << ((n.bit_length() + 1) // 2)
    while True:
        nxt = (root + n // root) // 2
        if nxt >= root:
            break
        root = nxt
    return fp_round(f, False, (exp - 64) // 2, root, root * root != n, rm)


def fp_to_int(a, bits, rm):
    """A float to an integer of `bits` bits, as (value, flags), or None
    for the unimplemented operation: a NaN, an infinity, or a value out
    of the range the part converts: 2**31 for a word, 2**53 for a long
    (measured: the ROM's `COP1: CVT.L, ROUND.L, ...` tests)."""
    if a[0] == "zero":
        return (0, 0)
    if a[0] != "num":
        return None
    sign, exp, sig = a[1], a[2], a[3]
    half = sticky = False
    if exp >= 0:
        if exp > 64:
            return None
        mag = sig << exp
    else:
        mag = sig >> -exp
        half = bool(sig >> (-exp - 1) & 1)
        sticky = sig & ((1 << (-exp - 1)) - 1) != 0
    if fp_up(rm, sign, bool(mag & 1), half, sticky):
        mag += 1
    limit = 1 << (31 if bits == 32 else 53)
    if mag > limit or (mag == limit and not (sign and bits == 32)):
        return None
    return ((-mag if sign else mag) & M64, FP_I if half or sticky else 0)



IC_LINES = 512            # 16 KiB of instruction cache, eight words a line
DC_LINES = 512            # 8 KiB of data cache, four words a line
TAG_VALID, TAG_DIRTY, TAG_FRAME = 1 << 31, 1 << 30, 0xFFFFF


class Cpu:
    def __init__(self, fpu=False, cache=False):
        self.fpu = fpu       # whether CP1 exists
        self.cache = cache   # whether the two caches exist
        self.xl = (0, False)  # the last translation: its address, cached?
        self.ic_data = [0] * (IC_LINES * 8)
        self.ic_tag = [0] * IC_LINES    # valid in bit 31, the frame below
        self.dc_data = [0] * (DC_LINES * 4)
        self.dc_tag = [0] * DC_LINES    # valid 31, dirty 30, the frame
        self.fgr = [0] * 32  # CP1's registers, 64 bits each
        self.fcsr = 0
        self.mem = {}        # physical word address -> 32-bit word
        self.written = set()
        self.gpr = [0] * 32
        self.hi = 0
        self.lo = 0
        self.irq = 0         # the five interrupt pins, IP2..IP6
        self.nmi = False
        self.reset()

    def reset(self):
        """Cold reset (manual): ERL and BEV set, Random at its top,
        Wired clear. What the manual leaves undefined is zero here."""
        self.pc = RESET_PC
        self.npc = RESET_PC + 4
        self.bd = False       # the instruction at pc is in a delay slot
        self.bpc = 0          # ... of the branch at this address
        self.llbit = 0
        self.index = 0
        self.random = 31
        self.entrylo = [0, 0]
        self.context = 0
        self.pagemask = 0
        self.wired = 0
        self.wired_late = False
        self.badvaddr = 0
        self.count = 0
        self.entryhi = 0
        self.compare = 0
        self.status = ST_BEV | ST_ERL
        self.cause = 0        # BD, CE, IP7, IP1:0 and ExcCode; pins are live
        self.epc = 0
        self.config = CONFIG_RESET
        self.lladdr = 0
        self.watchlo = 0
        self.watchhi = 0
        self.xcontext = 0
        self.perr = 0
        self.taglo = 0
        self.errorepc = 0
        self.latch = 0        # what an unused CP0 register reads back
        self.cp2 = 0          # the one latch behind every CP2 register
        self.tlb = [dict(mask=0, hi=0, g=0, lo=[0, 0]) for _ in range(32)]

    # -- memory ------------------------------------------------------------

    # The caches (manual: chapter 1 for their sizes and that they are
    # direct mapped, indexed by the virtual address and tagged with the
    # physical; 11.2 and 11.2.3 for the lines, eight words found by
    # VA(13:5) and four found by VA(12:4); 11.3 for write-back and for a
    # store that misses loading its line; figure 5-18 for TagLo; chapter
    # 16, CACHE, for the operations). `tests/n64/cpu.rs` is this
    # transcribed, runs n64-systemtest, and says which of these rules that
    # ROM measures and which three it does not notice.

    def fetch32(self, pa):
        """An instruction, through the instruction cache."""
        va, cached = self.xl
        if not (self.cache and cached):
            return self.bus_rd(pa)
        line = (va >> 5) % IC_LINES
        if self.ic_tag[line] != TAG_VALID | pa >> 12:
            self.ic_fill(line, pa)
        return self.ic_data[line * 8 + (pa >> 2 & 7)]

    def ic_fill(self, line, pa):
        for i in range(8):
            self.ic_data[line * 8 + i] = self.bus_rd((pa & ~31) + 4 * i)
        self.ic_tag[line] = TAG_VALID | pa >> 12

    def dc_write_back(self, line):
        home = (self.dc_tag[line] & TAG_FRAME) << 12 | (line & 0xFF) << 4
        for i in range(4):
            self.bus_wr(home + 4 * i, self.dc_data[line * 4 + i])
        self.dc_tag[line] &= ~TAG_DIRTY

    def dc_line(self, pa):
        """Makes the data line for `pa` the one in the cache: what was
        there, if it was written to, goes to memory first."""
        line = (self.xl[0] >> 4) % DC_LINES
        tag = self.dc_tag[line]
        if not tag & TAG_VALID or tag & TAG_FRAME != pa >> 12:
            if tag & TAG_VALID and tag & TAG_DIRTY:
                self.dc_write_back(line)
            for i in range(4):
                self.dc_data[line * 4 + i] = self.bus_rd((pa & ~15) + 4 * i)
            self.dc_tag[line] = TAG_VALID | pa >> 12
        return line

    def rd32(self, pa):
        if not (self.cache and self.xl[1]):
            return self.bus_rd(pa)
        line = self.dc_line(pa)
        return self.dc_data[line * 4 + (pa >> 2 & 3)]

    def wr32(self, pa, value, be=0xF):
        if not (self.cache and self.xl[1]):
            return self.bus_wr(pa, value, be)
        line = self.dc_line(pa)
        mask = 0
        for lane in range(4):
            if be >> lane & 1:
                mask |= 0xFF << (8 * lane)
        at = line * 4 + (pa >> 2 & 3)
        self.dc_data[at] = (self.dc_data[at] & ~mask | value & mask) & M32
        self.dc_tag[line] |= TAG_DIRTY

    def cache_op(self, what, va):
        """The CACHE instruction: bits 17:16 which cache, 20:18 what."""
        data = what & 3 == 1
        if what & 2:
            return
        line = (va >> 4) % DC_LINES if data else (va >> 5) % IC_LINES
        oper = what >> 2
        # The operations about an address translate it, and can fault as
        # a load would; the ones about a line number do not.
        pa = self.translate(va, False) if oper >= 3 else 0
        if data:
            tag = self.dc_tag[line]
            valid = bool(tag & TAG_VALID)
            hit = valid and tag & TAG_FRAME == pa >> 12
            if oper == 0:               # Index_Write_Back_Invalidate
                # The manual says "if the state is not Invalid"; only a
                # dirty line is written here (chosen: a clean line that
                # memory has moved on from would undo a DMA).
                if valid and tag & TAG_DIRTY:
                    self.dc_write_back(line)
                self.dc_tag[line] &= TAG_FRAME
            elif oper == 1:             # Index_Load_Tag: valid reads 3
                self.taglo = (tag & TAG_FRAME) << 8 | (0xC0 if valid else 0)
            elif oper == 2:             # Index_Store_Tag: 2 clean, 3 dirty
                state = {2: TAG_VALID, 3: TAG_VALID | TAG_DIRTY}
                self.dc_tag[line] = (self.taglo >> 8 & TAG_FRAME
                                     | state.get(self.taglo >> 6 & 3, 0))
            elif oper == 3:             # Create_Dirty_Exclusive
                if not hit:
                    if valid and tag & TAG_DIRTY:
                        self.dc_write_back(line)
                    self.dc_tag[line] = pa >> 12
                self.dc_tag[line] |= TAG_VALID | TAG_DIRTY
            elif oper == 4 and hit:     # Hit_Invalidate: writes are lost
                self.dc_tag[line] &= TAG_FRAME
            elif oper in (5, 6) and hit:
                if tag & TAG_DIRTY:
                    self.dc_write_back(line)
                if oper == 5:
                    self.dc_tag[line] &= TAG_FRAME
        else:
            tag = self.ic_tag[line]
            valid = bool(tag & TAG_VALID)
            hit = valid and tag & TAG_FRAME == pa >> 12
            if oper == 0:
                self.ic_tag[line] &= TAG_FRAME
            elif oper == 1:             # a valid instruction line reads 2
                self.taglo = (tag & TAG_FRAME) << 8 | (0x80 if valid else 0)
            elif oper == 2:
                self.ic_tag[line] = (self.taglo >> 8 & TAG_FRAME
                                     | (TAG_VALID if self.taglo & 0x80 else 0))
            elif oper == 4 and hit:
                self.ic_tag[line] &= TAG_FRAME
            elif oper == 5:             # Fill
                self.ic_fill(line, pa)
            elif oper == 6 and hit:     # Hit_Write_Back, dirty or not
                home = (tag & TAG_FRAME) << 12 | (line & 0x7F) << 5
                for i in range(8):
                    self.bus_wr(home + 4 * i, self.ic_data[line * 8 + i])

    def bus_rd(self, pa):
        return self.mem.get(pa & 0xFFFFFFFC, 0)

    def bus_wr(self, pa, value, be=0xF):
        pa &= 0xFFFFFFFC
        old = self.mem.get(pa, 0)
        mask = 0
        for lane in range(4):
            if be >> lane & 1:
                mask |= 0xFF << (8 * lane)
        self.mem[pa] = (old & ~mask | value & mask) & M32
        self.written.add(pa)

    def rd64(self, pa):
        return self.rd32(pa) << 32 | self.rd32(pa + 4)

    def load(self, base, words):
        for i, w in enumerate(words):
            self.mem[(base + 4 * i) & 0xFFFFFFFC] = w & M32

    # -- addresses ---------------------------------------------------------

    def rev(self, size):
        """Reverse endian: what to XOR the low bits of an access's address
        with. Status.RE in user mode makes memory little-endian, which on
        a big-endian bus is the byte at address A being the one at A ^ 7,
        the halfword the one at A ^ 6, the word — an instruction too — the
        one at A ^ 4, and the doubleword where it was. The unaligned loads
        and stores are then their big-endian selves at A ^ 7. Measured:
        n64-systemtest's `endian_re`, every size, cached and not; and the
        address an exception reports is the one the program used.

        A cache line holds memory as memory has it — the same tests, a
        line filled with RE set and written back with it clear — which
        follows here from only the address being changed."""
        if self.status >> 25 & 1 and self.mode() == 2:
            return 8 - size
        return 0

    def mode(self):
        """0 kernel, 1 supervisor, 2 user."""
        if self.status & (ST_EXL | ST_ERL):
            return 0
        ksu = self.status >> 3 & 3
        return 0 if ksu == 0 else 1 if ksu == 1 else 2

    def wide_ok(self):
        """Whether the 64-bit instructions are available (measured: they
        are reserved outside kernel mode unless that mode's X bit is set)."""
        m = self.mode()
        return m == 0 or bool(self.status & (ST_SX if m == 1 else ST_UX))

    def segment(self, va):
        """What the address is in the current mode: ('bad',), ('direct',
        physical) or ('mapped', use the XTLB vector on a refill).

        The table is the manual's, and n64-systemtest's `Privilege:
        memory accesses` and `LW TLB Miss or Address Exception (64 bit
        addressing mode)` measure 79 points of it. A refill uses the
        XTLB vector when the current mode's own X bit is set, which is
        how the manual puts it (5.2.2 to 5.2.4); the tests only measure
        it with all three set or all three clear.
        """
        st = self.status
        m = self.mode()
        top = va >> 62
        low40 = va & 0x3FFFFF0000000000 == 0
        csseg = 0xFFFFFFFFC0000000 <= va <= 0xFFFFFFFFDFFFFFFF
        ux, sxb, kx = bool(st & ST_UX), bool(st & ST_SX), bool(st & ST_KX)
        x = ux if m == 2 else sxb if m == 1 else kx
        if m == 2:
            ok = (top == 0 and low40) if ux else va >> 31 == 0
            return ("mapped", x) if ok else ("bad",)
        if m == 1:
            if sxb:
                if top in (0, 1) and low40:
                    return ("mapped", x)
            elif va >> 31 == 0:
                return ("mapped", x)
            return ("mapped", x) if csseg else ("bad",)
        if kx:
            if top == 0:
                if not low40:
                    return ("bad",)
                if st & ST_ERL and va >> 31 == 0:
                    return ("direct", va)
                return ("mapped", x)
            if top == 1:
                return ("mapped", x) if low40 else ("bad",)
            if top == 2:
                if va & 0x07FFFFFF00000000:
                    return ("bad",)
                return ("direct", va & M32)
            if va <= 0xC00000FF7FFFFFFF:
                return ("mapped", x)
            if va < 0xFFFFFFFF80000000:
                return ("bad",)
        elif va != sx32(va):
            return ("bad",)
        low = va & M32
        if low < 0x80000000:
            if st & ST_ERL:
                return ("direct", low)
            return ("mapped", x)
        if low < 0xA0000000:
            return ("direct", low - 0x80000000)
        if low < 0xC0000000:
            return ("direct", low - 0xA0000000)
        return ("mapped", x)

    def tlb_match(self, va):
        """The lowest-numbered matching entry, or None. Two entries
        matching is undefined on the part; lowest wins here (chosen)."""
        asid = self.entryhi & 0xFF
        for i, e in enumerate(self.tlb):
            vmask = 0xC00000FFFFFFE000 & ~e["mask"]
            if (va ^ e["hi"]) & vmask:
                continue
            if e["g"] or (e["hi"] & 0xFF) == asid:
                return i
        return None

    def translate(self, va, write):
        seg = self.segment(va)
        code = ADES if write else ADEL
        if seg[0] == "bad":
            raise Exc(code, badv=va)
        if seg[0] == "direct":
            # kseg0 is cached unless Config.K0 says not, a page of the
            # 64-bit unmapped segment by bits 61:59 of its address (that
            # one recalled of the R4000, not found in this manual), kseg1
            # and kuseg under ERL never (manual, table 5-6).
            low = va & M32
            if va != sx32(va):
                cached = va >> 62 == 2 and va >> 59 & 7 != 2
            else:
                cached = (0x80000000 <= low < 0xA0000000
                          and self.config & 7 != 2)
            self.xl = (va, cached)
            return seg[1] & M32
        code = TLBS if write else TLBL
        i = self.tlb_match(va)
        if i is None:
            raise Exc(code, badv=va, refill=True, xtlb=seg[1])
        e = self.tlb[i]
        # The page is as large as the run of mask pairs set from the
        # bottom (all of them, for the seven sizes software uses). A
        # mask with a gap in it still only widens the match; what the
        # part does with one is not known (chosen).
        k = 0
        while k < 6 and e["mask"] >> (13 + 2 * k) & 1:
            k += 1
        lo = e["lo"][va >> (12 + 2 * k) & 1]
        if not lo & 2:
            raise Exc(code, badv=va)
        if write and not lo & 4:
            raise Exc(MOD, badv=va)
        off = (1 << (12 + 2 * k)) - 1
        self.xl = (va, lo >> 3 & 7 != 2)    # the page's own attribute
        return ((lo >> 6 & 0xFFFFF) << 12 & ~off | va & off) & M32

    # -- CP0 ---------------------------------------------------------------

    def cause_value(self):
        return self.cause | (self.irq & 0x1F) << 10

    def cp0_read(self, r, wide):
        """What MFC0 (`wide` false) or DMFC0 puts in the register."""
        if r in (4, 8, 10, 14, 20, 30):
            v = {4: self.context, 8: self.badvaddr, 10: self.entryhi,
                 14: self.epc, 20: self.xcontext, 30: self.errorepc}[r]
            return v if wide else sx32(v)
        if r in (2, 3):
            return self.entrylo[r - 2]
        if r in UNUSED_CP0:
            return self.latch if wide else sx32(self.latch)
        if r == 17:
            # Measured: DMFC0 of LLAddr is zero-extended.
            return self.lladdr if wide else sx32(self.lladdr)
        v = {0: self.index, 1: self.random, 5: self.pagemask, 6: self.wired,
             9: self.count, 11: self.compare, 12: self.status,
             13: self.cause_value(), 15: PRID, 16: self.config,
             18: self.watchlo, 19: self.watchhi, 26: self.perr, 27: 0,
             28: self.taglo, 29: 0}[r]
        return sx32(v)

    def cp0_write(self, r, v64):
        """MTC0 hands this the sign-extended low word, DMTC0 all of it."""
        v = v64 & M32
        self.latch = v64
        if r == 0:
            self.index = v & INDEX_MASK
        elif r in (2, 3):
            self.entrylo[r - 2] = v & ENTRYLO_MASK
        elif r == 4:
            self.context = v64 & CONTEXT_PTE | self.context & ~CONTEXT_PTE
        elif r == 5:
            self.pagemask = v & PAGEMASK_MASK
        elif r == 6:
            self.wired = v & 0x3F
            self.wired_late = True
        elif r == 9:
            self.count = v
            self.count_written = True
        elif r == 10:
            self.entryhi = v64 & ENTRYHI_MASK
        elif r == 11:
            self.compare = v
            self.compare_written = True
        elif r == 12:
            self.status = v & STATUS_MASK
        elif r == 13:
            self.cause = self.cause & ~0x300 | v & 0x300
        elif r == 14:
            self.epc = v64
        elif r == 16:
            self.config = v & CONFIG_MASK | CONFIG_FIXED
        elif r == 17:
            self.lladdr = v
        elif r == 18:
            self.watchlo = v & 0xFFFFFFFB
        elif r == 19:
            self.watchhi = v & 0xF
        elif r == 20:
            self.xcontext = v64 & XCONTEXT_PTE | self.xcontext & ~XCONTEXT_PTE
        elif r == 26:
            self.perr = v & 0xFF
        elif r == 28:
            self.taglo = v & 0x0FFFFFC0
        elif r == 30:
            self.errorepc = v64
        # 1 Random, 8 BadVAddr, 15 PRId, 27 CacheErr, 29 TagHi and the
        # unused numbers take nothing but the latch.

    def tlb_write(self, i):
        e = self.tlb[i & 31]
        e["mask"] = norm_mask(self.pagemask)
        e["hi"] = self.entryhi & ENTRYHI_MASK & ~e["mask"]
        e["g"] = self.entrylo[0] & self.entrylo[1] & 1
        e["lo"] = [self.entrylo[0] & ENTRYLO_TLB_MASK,
                   self.entrylo[1] & ENTRYLO_TLB_MASK]

    def raise_exception(self, e):
        st = self.status
        if e.badv is not None:
            va = e.badv
            self.badvaddr = va
            self.context = (self.context & CONTEXT_PTE
                            | (va >> 13 & 0x7FFFF) << 4)
            self.xcontext = (self.xcontext & XCONTEXT_PTE
                             | (va >> 62) << 31 | (va >> 13 & 0x7FFFFFF) << 4)
            self.entryhi = va & 0xC00000FFFFFFE000 | self.entryhi & 0xFF
        self.cause = (self.cause & ~0x3000007C | e.code << 2 | e.ce << 28)
        if st & ST_EXL:
            off = 0x180
        else:
            self.epc = self.bpc if self.bd else self.pc
            self.cause = self.cause & 0x7FFFFFFF | (self.bd << 31)
            off = (0x080 if e.xtlb else 0x000) if e.refill else 0x180
        self.status = st | ST_EXL
        base = 0xFFFFFFFFBFC00200 if st & ST_BEV else 0xFFFFFFFF80000000
        self.pc = base + off
        self.npc = self.pc + 4
        self.bd = False

    # -- CP1 -----------------------------------------------------------------
    #
    # The moves, loads and stores. Measured (n64-systemtest,
    # cop1/full_vs_half_mode.rs): with Status.FR clear an odd register is
    # the upper half of the even one below it for MTC1, MFC1, LWC1 and
    # SWC1, and is that even register for the 64-bit forms.

    def fp_word(self, i, fr):
        if fr or not i & 1:
            return self.fgr[i] & M32
        return self.fgr[i - 1] >> 32

    def fp_set_word(self, i, v, fr):
        v &= M32
        if fr or not i & 1:
            self.fgr[i] = self.fgr[i] & ~M32 | v
        else:
            self.fgr[i - 1] = self.fgr[i - 1] & M32 | v << 32

    def fp_long(self, i, fr):
        return self.fgr[i if fr else i & ~1]

    def fp_set_long(self, i, v, fr):
        self.fgr[i if fr else i & ~1] = v & M64

    def fp_raise(self, flags):
        """Records what an operation raised. An enabled exception, and
        the unimplemented operation always, is a fault, and then nothing
        is written and the sticky flags are left."""
        self.fcsr |= flags << 12
        if flags & FP_E or flags & self.fcsr >> 7 & 0x1F:
            raise FpFault()
        self.fcsr |= (flags & 0x1F) << 2

    def fp_settle(self, f, outcome):
        """Applies FCSR to an outcome and returns the bits to store.

        Measured: a result that would be denormal is the unimplemented
        operation unless FCSR.FS is set and neither Underflow nor Inexact
        is enabled, and is then flushed — to zero, or to the smallest
        normal number when the rounding mode points away from zero
        (the manual's description of FS; the ROM's underflow tests)."""
        bits, flags, tiny, sign = outcome
        if not tiny:
            self.fp_raise(flags)
            return bits
        if not self.fcsr >> 24 & 1 or self.fcsr >> 7 & (FP_U | FP_I):
            self.fp_raise(FP_E)
        self.fp_raise(FP_U | FP_I)
        rm = self.fcsr & 3
        if (rm == 2 and not sign) or (rm == 3 and sign):
            return 1 << f.m | f.zero(sign)
        return f.zero(sign)

    def fp_operands(self, f, raw):
        """Operands as the part takes them, or None when one was a NaN
        and Invalid was not enabled. Measured: a NaN with its top
        fraction bit clear, or a denormal, is unimplemented; any other
        NaN is Invalid."""
        vals = [fp_unpack(f, x) for x in raw]
        if any(v[0] == "refused" for v in vals):
            self.fp_raise(FP_E)
        if any(v[0] == "nan" for v in vals):
            self.fp_raise(FP_V)
            return None
        return vals

    def fp_arithmetic(self, fmt, w, fr):
        # Measured (full_vs_half_mode.rs): with Status.FR clear an
        # operation ignores the low bit of fs — and not of ft or fd.
        # Whatever the mode a result is written to all 64 bits, a single
        # or a word with zeros above it, and MOV copies all 64.
        ft = w >> 16 & 31
        fs = w >> 11 & (31 if fr else 30)
        fd = w >> 6 & 31
        fn = w & 63
        rm = self.fcsr & 3
        f = SINGLE if fmt == 16 else DOUBLE
        if fmt < 20 and fn == 6:
            # MOV, the one operation that leaves the cause bits.
            self.fgr[fd] = self.fgr[fs]
            return
        self.fcsr &= ~(0x3F << 12)
        if fmt >= 20:
            # From a word or a long: only the two conversions exist.
            v = sx(self.fgr[fs], 32 if fmt == 20 else 64)
            if fn not in (32, 33):
                self.fp_raise(FP_E)
            to = SINGLE if fn == 32 else DOUBLE
            # Measured (`COP1: CVT.D.fmt`): a long outside 55 bits is
            # not converted.
            if fmt == 21 and not -(1 << 55) <= v < 1 << 55:
                self.fp_raise(FP_E)
            if v == 0:
                o = fp_exact(0)
            else:
                o = fp_round(to, v < 0, 0, abs(v), False, rm)
            self.fgr[fd] = self.fp_settle(to, o)
            return
        mask = M32 if fmt == 16 else M64
        a, b = self.fgr[fs] & mask, self.fgr[ft] & mask
        if fn <= 3:
            v = self.fp_operands(f, (a, b))
            if v is None:
                self.fgr[fd] = f.nan
                return
            o = (fp_add(f, v[0], v[1], False, rm) if fn == 0
                 else fp_add(f, v[0], v[1], True, rm) if fn == 1
                 else fp_mul(f, v[0], v[1], rm) if fn == 2
                 else fp_div(f, v[0], v[1], rm))
            self.fgr[fd] = self.fp_settle(f, o)
        elif fn in (4, 5, 7):
            v = self.fp_operands(f, (a,))
            if v is None:
                self.fgr[fd] = f.nan
                return
            o = (fp_sqrt(f, v[0], rm) if fn == 4
                 else fp_exact(a & ~f.sign_bit) if fn == 5
                 else fp_exact(a ^ f.sign_bit))
            self.fgr[fd] = self.fp_settle(f, o)
        elif 8 <= fn <= 15 or fn in (36, 37):
            if fn in (36, 37):
                bits, mode = (32 if fn == 36 else 64), rm
            else:
                bits, mode = (64 if fn < 12 else 32), fn & 3
            v = fp_unpack(f, a)
            r = None if v[0] == "refused" else fp_to_int(v, bits, mode)
            if r is None:
                self.fp_raise(FP_E)
            self.fp_raise(r[1])
            self.fgr[fd] = r[0] & (M32 if bits == 32 else M64)
        elif fn in (32, 33):
            to = SINGLE if fn == 32 else DOUBLE
            if to is f:
                self.fp_raise(FP_E)
            v = self.fp_operands(f, (a,))
            if v is None:
                self.fgr[fd] = to.nan
                return
            v = v[0]
            o = (fp_exact(to.zero(v[1])) if v[0] == "zero"
                 else fp_exact(to.inf(v[1])) if v[0] == "inf"
                 else fp_round(to, v[1], v[2], v[3], False, rm))
            self.fgr[fd] = self.fp_settle(to, o)
        elif fn >= 48:
            # A compare takes denormals as the numbers they are.
            unordered = f.is_nan(a) or f.is_nan(b)
            less = equal = False
            if not unordered:
                def key(x):
                    mag = x & ~f.sign_bit
                    return -mag if x & f.sign_bit else mag
                less, equal = key(a) < key(b), key(a) == key(b)
            # Measured (cop1/compares.rs): a NaN with its top fraction
            # bit set makes every compare Invalid, the eight that are
            # not meant to signal included.
            loud = any(f.is_nan(x) and x >> (f.m - 1) & 1 for x in (a, b))
            if unordered and (fn & 8 or loud):
                self.fp_raise(FP_V)
            c = bool(fn & 1 and unordered or fn & 2 and equal
                     or fn & 4 and less)
            self.fcsr = self.fcsr & ~(1 << 23) | c << 23
        else:
            self.fp_raise(FP_E)

    def cp1(self, w, b, fr):
        """Runs the COP1 instruction `w`; `b` is general register rt.
        Returns None, ('gpr', value) or ('branch', taken, likely), or
        raises FpFault."""
        rs, ft, fs = w >> 21 & 31, w >> 16 & 31, w >> 11 & 31
        if rs == 0:
            return ("gpr", sx32(self.fp_word(fs, fr)))
        if rs == 1:
            return ("gpr", self.fp_long(fs, fr))
        if rs == 2:
            return ("gpr", FCR0 if fs == 0 else self.fcsr if fs == 31 else 0)
        if rs == 4:
            self.fp_set_word(fs, b, fr)
        elif rs == 5:
            self.fp_set_long(fs, b, fr)
        elif rs == 6:
            if fs == 31:
                self.fcsr = b & FCSR_MASK
                # Measured: a cause bit written together with its enable
                # fires at once.
                if self.fcsr >> 12 & 0x3F & (self.fcsr >> 7 & 0x1F | FP_E):
                    raise FpFault()
        elif rs == 8:
            return ("branch", (self.fcsr >> 23 & 1) == (ft & 1), bool(ft & 2))
        elif rs in (16, 17, 20, 21):
            self.fp_arithmetic(rs, w, fr)
        else:
            # DCFC1, DCTC1 and the rest: measured as unimplemented.
            self.fcsr &= ~(0x3F << 12)
            self.fp_raise(FP_E)
        return None

    # -- one instruction -----------------------------------------------------

    def step(self):
        """Runs one step and returns its event: ('T', pc, 0, 0) when an
        exception, interrupt or NMI was taken at `pc`, else ('R', pc,
        register written or 0, value)."""
        self.count_written = False
        self.compare_written = False
        wired_late = self.wired_late
        self.wired_late = False
        wired = self.wired
        pc = self.pc
        st = self.status
        if self.nmi:
            self.nmi = False
            self.errorepc = self.bpc if self.bd else pc
            self.status = st | ST_ERL | ST_SR | ST_BEV
            self.pc, self.npc, self.bd = RESET_PC, RESET_PC + 4, False
            event = ("T", pc, 0, 0)
        elif (st & 7 == ST_IE
              and self.cause_value() & st & 0xFF00):
            self.raise_exception(Exc(INT))
            event = ("T", pc, 0, 0)
        else:
            try:
                event = self.execute()
            except Exc as e:
                self.raise_exception(e)
                event = ("T", pc, 0, 0)
        # The step's end: Count and Random move (chosen: once a step).
        if not self.count_written:
            self.count = (self.count + 1) & M32
            if self.count == self.compare and not self.compare_written:
                self.cause |= 0x8000
        if self.compare_written:
            self.cause &= ~0x8000
        if wired_late:
            # Measured: a write to Wired puts 31 in Random one
            # instruction late, and Random does not move in that step.
            self.random = 31
        elif self.random == wired:
            # Against Wired as the step found it (chosen).
            self.random = 31
        else:
            self.random = (self.random - 1) & 63
        return event

    def execute(self):
        pc, npc = self.pc, self.npc
        if pc & 3:
            raise Exc(ADEL, badv=pc)
        w = self.fetch32(self.translate(pc, False) ^ self.rev(4))
        op, rs, rt, rd = w >> 26, w >> 21 & 31, w >> 16 & 31, w >> 11 & 31
        sa, fn = w >> 6 & 31, w & 63
        imm = w & 0xFFFF
        simm = sx(imm, 16) & M64
        g = self.gpr
        a, b = g[rs], g[rt]
        dest, val = 0, 0
        target = None          # a taken branch's target
        branch = False         # this is a branch or jump
        nullify = False        # a likely branch not taken
        link = (npc + 4) & M64  # measured: relative to the delay slot
        rel = (npc + (sx(imm, 16) << 2)) & M64

        def wide():
            if not self.wide_ok():
                raise Exc(RI)

        def addr():
            return (a + simm) & M64

        def cond(taken, likely=False):
            nonlocal target, branch, nullify
            branch = True
            if taken:
                target = rel
            elif likely:
                nullify = True

        mn = None
        if op == 0:
            mn = SPECIAL_BY.get(fn)
            if mn is None:
                raise Exc(RI)
        elif op == 1:
            mn = REGIMM_BY.get(rt)
            if mn is None:
                raise Exc(RI)
        elif op in (16, 17, 18, 19):
            mn = "cop%d" % (op - 16)
        else:
            mn = OPCODE_BY.get(op)
            if mn is None:
                raise Exc(RI)

        # ---- arithmetic and logic ----
        if mn in ("add", "addi", "sub"):
            # Chosen: the low words are added and overflow is theirs.
            y = sx(b, 32) if mn != "addi" else sx(imm, 16)
            r = sx(a, 32) + (-y if mn == "sub" else y)
            if not -(1 << 31) <= r < 1 << 31:
                raise Exc(OV)
            dest, val = (rt if mn == "addi" else rd), sx32(r)
        elif mn == "addu":
            dest, val = rd, sx32(a + b)
        elif mn == "addiu":
            dest, val = rt, sx32(a + simm)
        elif mn == "subu":
            dest, val = rd, sx32(a - b)
        elif mn in ("dadd", "daddi", "dsub"):
            wide()
            y = s64(b) if mn != "daddi" else sx(imm, 16)
            r = s64(a) + (-y if mn == "dsub" else y)
            if not -(1 << 63) <= r < 1 << 63:
                raise Exc(OV)
            dest, val = (rt if mn == "daddi" else rd), r & M64
        elif mn == "daddu":
            wide()
            dest, val = rd, (a + b) & M64
        elif mn == "daddiu":
            wide()
            dest, val = rt, (a + simm) & M64
        elif mn == "dsubu":
            wide()
            dest, val = rd, (a - b) & M64
        elif mn == "and":
            dest, val = rd, a & b
        elif mn == "or":
            dest, val = rd, a | b
        elif mn == "xor":
            dest, val = rd, a ^ b
        elif mn == "nor":
            dest, val = rd, ~(a | b) & M64
        elif mn == "andi":
            dest, val = rt, a & imm
        elif mn == "ori":
            dest, val = rt, a | imm
        elif mn == "xori":
            dest, val = rt, a ^ imm
        elif mn == "lui":
            dest, val = rt, sx32(imm << 16)
        elif mn == "slt":
            dest, val = rd, int(s64(a) < s64(b))
        elif mn == "sltu":
            dest, val = rd, int(a < b)
        elif mn == "slti":
            dest, val = rt, int(s64(a) < sx(imm, 16))
        elif mn == "sltiu":
            dest, val = rt, int(a < simm)
        elif mn in ("sll", "sllv"):
            n = sa if mn == "sll" else a & 31
            dest, val = rd, sx32(b << n)
        elif mn in ("srl", "srlv"):
            n = sa if mn == "srl" else a & 31
            dest, val = rd, sx32((b & M32) >> n)
        elif mn in ("sra", "srav"):
            # Measured: the shift is of all 64 bits, and the low word of
            # that is then sign-extended.
            n = sa if mn == "sra" else a & 31
            dest, val = rd, sx32(s64(b) >> n)
        elif mn in ("dsll", "dsll32", "dsllv"):
            wide()
            n = sa if mn == "dsll" else sa + 32 if mn == "dsll32" else a & 63
            dest, val = rd, (b << n) & M64
        elif mn in ("dsrl", "dsrl32", "dsrlv"):
            wide()
            n = sa if mn == "dsrl" else sa + 32 if mn == "dsrl32" else a & 63
            dest, val = rd, b >> n
        elif mn in ("dsra", "dsra32", "dsrav"):
            wide()
            n = sa if mn == "dsra" else sa + 32 if mn == "dsra32" else a & 63
            dest, val = rd, (s64(b) >> n) & M64
        # ---- multiply and divide ----
        elif mn == "mult":
            # n64brew, from hardware: a 64-bit by 35-bit signed multiply.
            p = (s64(a) * sx(b, 35)) & M64
            self.lo, self.hi = sx32(p), sx32(p >> 32)
        elif mn == "multu":
            # Chosen: the low words, zero-extended.
            p = (a & M32) * (b & M32)
            self.lo, self.hi = sx32(p), sx32(p >> 32)
        elif mn == "dmult":
            wide()
            p = (s64(a) * s64(b)) & ((1 << 128) - 1)
            self.lo, self.hi = p & M64, p >> 64
        elif mn == "dmultu":
            wide()
            p = a * b
            self.lo, self.hi = p & M64, p >> 64
        elif mn == "div":
            # n64brew, from hardware: a 32-bit dividend and a 35-bit
            # divisor. (It also says the quotient is wrong in a way
            # nobody has characterised when bits 63 and 31 of the divisor
            # differ; that case is this formula here.) By zero and
            # overflow are measured.
            q, r = self.divide(sx(a, 32), sx(b, 35), 32)
            self.lo, self.hi = sx32(q), sx32(r)
        elif mn == "divu":
            x, y = a & M32, b & M32
            if y == 0:
                self.lo, self.hi = M64, sx32(x)
            else:
                self.lo, self.hi = sx32(x // y), sx32(x % y)
        elif mn == "ddiv":
            wide()
            q, r = self.divide(s64(a), s64(b), 64)
            self.lo, self.hi = q & M64, r & M64
        elif mn == "ddivu":
            wide()
            if b == 0:
                self.lo, self.hi = M64, a
            else:
                self.lo, self.hi = a // b, a % b
        elif mn == "mfhi":
            dest, val = rd, self.hi
        elif mn == "mflo":
            dest, val = rd, self.lo
        elif mn == "mthi":
            self.hi = a
        elif mn == "mtlo":
            self.lo = a
        # ---- jumps and branches ----
        elif mn in ("j", "jal"):
            branch = True
            target = npc & ~0x0FFFFFFF & M64 | (w & 0x03FFFFFF) << 2
            if mn == "jal":
                dest, val = 31, link
        elif mn in ("jr", "jalr"):
            branch = True
            target = a
            if mn == "jalr":
                dest, val = rd, link
        elif mn in ("beq", "beql"):
            cond(a == b, mn == "beql")
        elif mn in ("bne", "bnel"):
            cond(a != b, mn == "bnel")
        elif mn in ("blez", "blezl"):
            cond(s64(a) <= 0, mn == "blezl")
        elif mn in ("bgtz", "bgtzl"):
            cond(s64(a) > 0, mn == "bgtzl")
        elif mn in ("bltz", "bltzl", "bltzal", "bltzall"):
            cond(s64(a) < 0, mn.endswith("l") and mn != "bltzal")
            if "al" in mn:
                dest, val = 31, link
        elif mn in ("bgez", "bgezl", "bgezal", "bgezall"):
            cond(s64(a) >= 0, mn.endswith("l") and mn != "bgezal")
            if "al" in mn:
                dest, val = 31, link
        # ---- traps ----
        elif mn in ("syscall", "break"):
            raise Exc(SYS if mn == "syscall" else BP)
        elif mn == "sync":
            pass
        elif mn in ("tge", "tgeu", "tlt", "tltu", "teq", "tne",
                    "tgei", "tgeiu", "tlti", "tltiu", "teqi", "tnei"):
            # The immediate forms compare with the sign-extended
            # immediate, the unsigned ones included.
            immediate = mn in ("tgei", "tgeiu", "tlti", "tltiu", "teqi",
                               "tnei")
            y = simm if immediate else b
            if mn in ("tgeu", "tltu", "tgeiu", "tltiu"):
                x, y = a, y
            else:
                x, y = s64(a), s64(y)
            kind = mn[:3]
            hit = {"tge": x >= y, "tlt": x < y,
                   "teq": x == y, "tne": x != y}[kind]
            if hit:
                raise Exc(TR)
        # ---- loads ----
        elif mn in ("lb", "lbu", "lh", "lhu", "lw", "lwu", "ll"):
            size = {"b": 1, "h": 2}.get(mn[1], 4)
            va = addr()
            if va & (size - 1):
                raise Exc(ADEL, badv=va)
            pa = self.translate(va, False) ^ self.rev(size)
            va ^= self.rev(size)
            v = self.rd32(pa) >> (8 * (4 - size - (va & 3))) \
                & ((1 << 8 * size) - 1)
            if mn in ("lb", "lh", "lw", "ll"):
                v = sx(v, 8 * size) & M64
            if mn == "ll":
                self.llbit = 1
                self.lladdr = pa >> 4
            dest, val = rt, v
        elif mn in ("ld", "lld"):
            wide()
            va = addr()
            if va & 7:
                raise Exc(ADEL, badv=va)
            pa = self.translate(va, False)
            if mn == "lld":
                self.llbit = 1
                self.lladdr = pa >> 4
            dest, val = rt, self.rd64(pa)
        elif mn == "lwl":
            va = addr()
            pa = self.translate(va, False) ^ self.rev(1)
            va ^= self.rev(1)
            n = 8 * (va & 3)
            v = self.rd32(pa)
            dest, val = rt, sx32(v << n | b & ((1 << n) - 1))
        elif mn == "lwr":
            # Measured: only a load that reaches bit 31 sign-extends;
            # the others leave the upper word of the register alone.
            va = addr()
            pa = self.translate(va, False) ^ self.rev(1)
            va ^= self.rev(1)
            n = 8 * (3 - (va & 3))
            v = self.rd32(pa)
            if n == 0:
                val = sx32(v)
            else:
                keep = M64 & ~(M32 >> n)
                val = b & keep | v >> n
            dest = rt
        elif mn == "ldl":
            wide()
            va = addr()
            pa = self.translate(va, False)
            va ^= self.rev(1)
            n = 8 * (va & 7)
            v = self.rd64(pa & ~7)
            dest, val = rt, (v << n | b & ((1 << n) - 1)) & M64
        elif mn == "ldr":
            wide()
            va = addr()
            pa = self.translate(va, False)
            va ^= self.rev(1)
            n = 8 * (7 - (va & 7))
            v = self.rd64(pa & ~7)
            dest, val = rt, b & (M64 & ~(M64 >> n)) | v >> n
        # ---- stores ----
        elif mn in ("sb", "sh", "sw", "sc"):
            size = {"b": 1, "h": 2}.get(mn[1], 4)
            va = addr()
            if va & (size - 1):
                raise Exc(ADES, badv=va)
            pa = self.translate(va, True) ^ self.rev(size)
            va ^= self.rev(size)
            if mn != "sc" or self.llbit:
                shift = 8 * (4 - size - (va & 3))
                be = ((1 << size) - 1) << (shift // 8)
                self.wr32(pa, b << shift, be)
            if mn == "sc":
                dest, val = rt, self.llbit
        elif mn in ("sd", "scd"):
            wide()
            va = addr()
            if va & 7:
                raise Exc(ADES, badv=va)
            pa = self.translate(va, True)
            if mn != "scd" or self.llbit:
                self.wr32(pa, b >> 32)
                self.wr32(pa + 4, b)
            if mn == "scd":
                dest, val = rt, self.llbit
        elif mn == "swl":
            va = addr()
            pa = self.translate(va, True) ^ self.rev(1)
            n = (va ^ self.rev(1)) & 3
            self.wr32(pa, (b & M32) >> (8 * n), 0xF >> n)
        elif mn == "swr":
            va = addr()
            pa = self.translate(va, True) ^ self.rev(1)
            n = 3 - ((va ^ self.rev(1)) & 3)
            self.wr32(pa, b << (8 * n), 0xF << n & 0xF)
        elif mn in ("sdl", "sdr"):
            wide()
            va = addr()
            pa = self.translate(va, True) & ~7
            va ^= self.rev(1)
            if mn == "sdl":
                n = va & 7
                v, be = b >> (8 * n), 0xFF >> n
            else:
                n = 7 - (va & 7)
                v, be = b << (8 * n) & M64, 0xFF << n & 0xFF
            if be >> 4:
                self.wr32(pa, v >> 32, be >> 4)
            if be & 0xF:
                self.wr32(pa + 4, v, be & 0xF)
        # ---- coprocessors ----
        elif mn == "cache":
            # Without the caches the instruction is privileged and
            # otherwise does nothing, not even translate its address.
            self.need_cp0()
            if self.cache:
                self.cache_op(rt, addr())
        elif mn == "cop0":
            self.need_cp0()
            if rs == 0:
                dest, val = rt, self.cp0_read(rd, False)
            elif rs == 1:
                wide()
                dest, val = rt, self.cp0_read(rd, True)
            elif rs == 4:
                self.cp0_write(rd, sx32(b))
            elif rs == 5:
                wide()
                self.cp0_write(rd, b)
            elif rs >= 16 and fn == 1:
                e = self.tlb[self.index & 31]
                self.pagemask = e["mask"]
                self.entryhi = e["hi"]
                self.entrylo = [e["lo"][0] | e["g"], e["lo"][1] | e["g"]]
            elif rs >= 16 and fn == 2:
                self.tlb_write(self.index)
            elif rs >= 16 and fn == 6:
                self.tlb_write(self.random)
            elif rs >= 16 and fn == 8:
                self.index = 0x80000000
                for i, e in enumerate(self.tlb):
                    vmask = 0xC00000FFFFFFE000 & ~e["mask"]
                    if (self.entryhi ^ e["hi"]) & vmask:
                        continue
                    if e["g"] or (e["hi"] ^ self.entryhi) & 0xFF == 0:
                        self.index = i
                        break
            elif rs >= 16 and fn == 24:
                if self.status & ST_ERL:
                    self.status &= ~ST_ERL
                    to = self.errorepc
                else:
                    self.status &= ~ST_EXL
                    to = self.epc
                self.llbit = 0
                self.pc, self.npc, self.bd = to, (to + 4) & M64, False
                return ("R", pc, 0, 0)
            elif rs >= 16:
                # Any other function does nothing, and is not Reserved
                # Instruction. Inferred, not measured by a test: the ROM
                # n64-systemtest executes functions 0x20, 0x25 and 0x2C
                # (`emux.rs`, an emulator's debug channel) before it has
                # installed an exception handler, and from inside its
                # handler, and it runs on consoles.
                pass
            else:
                raise Exc(RI)
        elif mn in ("cop1", "lwc1", "ldc1", "swc1", "sdc1"):
            # Without an FPU every CP1 instruction is unusable, whatever
            # CU1 says.
            if not self.fpu or not self.status >> 29 & 1:
                raise Exc(CPU, ce=1)
            fr = bool(self.status >> 26 & 1)
            if mn == "cop1":
                try:
                    r = self.cp1(w, b, fr)
                except FpFault:
                    # Measured (n64-systemtest, cop1 and cop_unusable):
                    # Cause.CE is the coprocessor number of the *next*
                    # instruction when that is a COPz one, and zero when
                    # it is not — the pipeline showing through.
                    nxt = 0
                    if not npc & 3:
                        try:
                            nxt = self.fetch32(self.translate(npc, False)
                                               ^ self.rev(4))
                        except Exc:
                            pass
                    ce = nxt >> 26 & 3 if nxt >> 28 == 4 else 0
                    raise Exc(FPE, ce=ce) from None
                if r is not None and r[0] == "gpr":
                    dest, val = rt, r[1]
                elif r is not None:
                    cond(r[1], r[2])
            elif mn == "lwc1":
                va = addr()
                if va & 3:
                    raise Exc(ADEL, badv=va)
                pa = self.translate(va, False) ^ self.rev(4)
                self.fp_set_word(rt, self.rd32(pa), fr)
            elif mn == "ldc1":
                va = addr()
                if va & 7:
                    raise Exc(ADEL, badv=va)
                self.fp_set_long(rt, self.rd64(self.translate(va, False)),
                                 fr)
            elif mn == "swc1":
                va = addr()
                if va & 3:
                    raise Exc(ADES, badv=va)
                self.wr32(self.translate(va, True) ^ self.rev(4),
                          self.fp_word(rt, fr))
            else:
                va = addr()
                if va & 7:
                    raise Exc(ADES, badv=va)
                pa = self.translate(va, True)
                v = self.fp_long(rt, fr)
                self.wr32(pa, v >> 32)
                self.wr32(pa + 4, v)
        elif mn == "cop2":
            if not self.status >> 30 & 1:
                raise Exc(CPU, ce=2)
            # Measured: one 64-bit latch behind every register number.
            if rs in (0, 2):
                dest, val = rt, sx32(self.cp2)
            elif rs == 1:
                dest, val = rt, self.cp2
            elif rs in (4, 5, 6):
                self.cp2 = b
            else:
                raise Exc(RI, ce=2)
        elif mn in ("lwc2", "ldc2", "swc2", "sdc2"):
            if not self.status >> 30 & 1:
                raise Exc(CPU, ce=2)
            raise Exc(RI, ce=2)   # what they really do is not modelled
        elif mn == "cop3":
            raise Exc(RI)         # measured: no coprocessor number
        else:
            raise AssertionError(mn)

        # ---- commit ----
        if dest:
            g[dest] = val & M64
        else:
            val = 0
        if nullify:
            self.pc, self.npc = (npc + 4) & M64, (npc + 8) & M64
            self.bd = False
        else:
            self.pc = npc
            self.npc = target if target is not None else (npc + 4) & M64
            self.bd, self.bpc = branch, pc
        return ("R", pc, dest, val & M64)

    def need_cp0(self):
        if self.mode() != 0 and not self.status >> 28 & 1:
            raise Exc(CPU, ce=0)

    @staticmethod
    def divide(x, y, bits):
        """Signed division as a sign-and-magnitude restoring divider
        does it, which is what gives the measured results: by zero the
        quotient is all ones before the sign is applied, and the most
        negative number divided by minus one comes back unchanged."""
        mask = (1 << bits) - 1
        ax, ay = abs(x), abs(y)
        q = mask if ay == 0 else (ax // ay) & mask
        r = ax if ay == 0 else ax % ay
        if (x < 0) != (y < 0):
            q = -q
        if x < 0:
            r = -r
        return q & mask, r & mask


# ---------------------------------------------------------------------------
# Test cases
# ---------------------------------------------------------------------------

K0, K1 = 26, 27
KSEG0, KSEG1 = 0xFFFFFFFF80000000, 0xFFFFFFFFA0000000
ROM = 0x1FC00000          # physical address of the reset vector
CODE = 0x00001000         # physical address of a case's body
DATA = 0x00004000         # ... and of its data


def fnv(h, *values):
    for v in values:
        for i in range(8):
            h = ((h ^ (v >> 8 * i & 0xFF)) * 0x100000001B3) & M64
    return h


# Whether the cases being built are for a processor with caches: set
# around the building of the cache corpus, so that every case of it,
# the random ones included, counts its steps on that processor.
CASES_CACHED = False


class Case:
    """One test: a memory image, pin events, and a number of steps."""

    def __init__(self, name, what):
        self.name = name
        self.what = what
        self.image = {}       # physical word address -> word
        self.pins = {}        # step -> (irq, nmi)
        self.steps = 0
        self.fpu = False      # the processor it runs on has CP1
        self.cache = CASES_CACHED   # ... and the caches

    def put(self, base, words):
        for i, w in enumerate(words):
            self.image[(base + 4 * i) & 0xFFFFFFFC] = w & M32

    def run(self, steps=None, trace=None):
        cpu = Cpu(self.fpu, self.cache)
        cpu.mem = dict(self.image)
        h = 0xCBF29CE484222325
        for i in range(self.steps if steps is None else steps):
            if i in self.pins:
                cpu.irq, nmi = self.pins[i]
                cpu.nmi = cpu.nmi or bool(nmi)
            ev = cpu.step()
            h = fnv(h, ord(ev[0]), ev[1], ev[2], ev[3])
            if trace is not None:
                trace.append(ev)
        return cpu, h


def boot(case, status=0x24000000, handlers=True, resume=None):
    """The reset stub every case starts with: leave ERL and BEV, then
    jump to the body in kseg0. Returns the body's assembler.

    The general handler steps over whatever faulted: it reads Cause, EPC
    and BadVAddr into k0 and k1 (so they are in the trace), rounds EPC
    down to a word, adds four, or eight when the fault was in a delay
    slot, and returns.
    """
    rom = Asm(KSEG1 + ROM)
    rom.li32(K0, status)
    rom.mtc0(K0, "status")
    rom.li32(K0, KSEG0 + CODE)
    rom.jr(K0)
    rom.nop()
    case.put(ROM, rom.finish())
    if handlers:
        for off, mark in ((0x000, 0x7E), (0x080, 0x7F), (0x180, 0x7D)):
            h = Asm(KSEG0 + off)
            h.ori(K1, 0, mark)
            if resume is not None:
                # A fault on a fetch has nothing to step over: the case
                # says where to go on in this register.
                h.beq(resume, 0, "step")
                h.mfc0(K0, "cause")
                h.dmtc0(resume, "epc")
                h.or_(resume, 0, 0)
                h.dmfc0(K0, "badvaddr")
                h.eret()
                h.label("step")
            h.mfc0(K0, "cause")
            h.dmfc0(K1, "epc")
            h.dsrl(K1, K1, 2)      # a misaligned jump target faults too
            h.dsll(K1, K1, 2)
            h.bgez(K0, "one")
            h.daddiu(K1, K1, 4)
            h.daddiu(K1, K1, 4)
            h.label("one")
            h.dmtc0(K1, "epc")
            h.dmfc0(K0, "badvaddr")
            h.eret()
            case.put(off, h.finish())
    return Asm(KSEG0 + CODE)


def finish(case, body, steps=None, tail=4):
    """Places the body, ends it in a tight loop, and sets the step count
    by running the model until the loop is reached."""
    body.label("_end")
    body.beq(0, 0, "_end")
    body.nop()
    end = body.labels["_end"]
    case.put(CODE, body.finish())
    if steps is None:
        cpu = Cpu(case.fpu, case.cache)
        cpu.mem = dict(case.image)
        steps = 0
        while cpu.pc != end or cpu.bd:
            if steps in case.pins:
                cpu.irq, nmi = case.pins[steps]
                cpu.nmi = cpu.nmi or bool(nmi)
            cpu.step()
            steps += 1
            assert steps < 20000, case.name + " does not end"
        steps += tail
    case.steps = steps
    return case


INTERESTING = [
    0, 1, 2, M64, M64 - 1, 0x7FFFFFFF, 0x80000000, 0xFFFFFFFF,
    0xFFFFFFFF80000000, 0xFFFFFFFF7FFFFFFF, 0x7FFFFFFFFFFFFFFF,
    0x8000000000000000, 0x100000000, 0x0123456789ABCDEF,
    0xFEDCBA9876543210, 0x00000000FFFF8000, 0x5555555555555555,
    0xAAAAAAAAAAAAAAAA, 0xFFFFFFFF, 0x80000001, 0x00008000, 0x7FFF,
]


class Rng:
    """xorshift64*, so the corpus is the same on every machine."""

    def __init__(self, seed):
        self.s = (seed * 0x9E3779B97F4A7C15 + 0x1234567) & M64 or 1

    def next(self):
        s = self.s
        s ^= s >> 12
        s ^= s << 25 & M64
        s ^= s >> 27
        self.s = s
        return s * 0x2545F4914F6CDD1D & M64

    def below(self, n):
        return self.next() % n

    def pick(self, seq):
        return seq[self.below(len(seq))]

    def value(self):
        k = self.below(10)
        if k < 4:
            return self.pick(INTERESTING)
        if k < 6:
            return sx32(self.next())
        if k < 7:
            return self.next() & 0xFF
        return self.next()


def reverse_endian_case(name):
    """Status.RE: one program of every size of load and store, the
    unaligned ones at every offset and two faults, run in user mode with
    RE in 32-bit and 64-bit addressing — from a page where its
    instructions lie in pairs exchanged, as a reversed fetch wants them —
    and in supervisor mode, from a page where they lie straight, because
    there RE does nothing. That last is the manual's word alone (figure
    6-5's RE; 12.9.2): n64-systemtest only tries user mode, and does not
    notice the supervisor reversed too."""
    c = Case(name, "Status.RE: user mode reversed at every size, the "
             "address an exception reports, and supervisor mode not")
    b = boot(c, handlers=False)
    # SYSCALL is the lower mode asking to stop; anything else is stepped
    # over with Cause, EPC and BadVAddr in the trace.
    h = Asm(KSEG0 + 0x180)
    h.mfc0(K0, "cause")
    h.dmfc0(K1, "epc")
    h.andi(K0, K0, 0x7C)
    h.xori(K0, K0, SYS << 2)
    h.bne(K0, 0, "skip")
    h.dmfc0(K0, "badvaddr")
    h.mfc0(K0, "status")
    h.jr(23)
    h.nop()
    h.label("skip")
    h.daddiu(K1, K1, 4)
    h.dmtc0(K1, "epc")
    h.eret()
    for off in (0x000, 0x080, 0x180):
        c.put(off, h.finish())

    def entry(index, lo0, lo1, hi):
        for r, v in (("pagemask", 0), ("entrylo0", lo0),
                     ("entrylo1", lo1), ("index", index)):
            b.li32(1, v)
            b.mtc0(1, r)
        b.li64(1, hi)
        b.dmtc0(1, "entryhi")
        b.word(TLBWI)
    for i in range(32):
        entry(i, 0, 0, KSEG0 + (i << 13))
    # 0x00400000: the code reversed, and the data. 0x00402000: the code
    # straight.
    entry(3, (0x300 << 6) | 7, (0x301 << 6) | 7, 0x00400000)
    entry(4, (0x302 << 6) | 7, (0x303 << 6) | 7, 0x00402000)
    c.put(0x00301200, [0x08070605, 0x04030201, 0x100F0E0D, 0x0C0B0A09])
    c.put(0x00301300, [0xAAAAAAAA] * 16)

    def program(base):
        u = Asm(base)
        u.li32(20, 0x00401200)
        u.li32(21, 0x00401300)
        for off in range(4):
            u.lb(3, off, 20)
            u.lbu(3, off + 4, 20)
        for off in (0, 2, 4, 6):
            u.lh(3, off, 20)
            u.lhu(3, off + 8, 20)
        for off in (0, 4, 8):
            u.lw(3, off, 20)
        u.lwu(3, 4, 20)
        u.ld(3, 0, 20)
        for off in range(4):
            u.li32(3, 0x55EF0102)
            u.lwl(3, off, 20)
            u.li32(3, 0x55EF0102)
            u.lwr(3, off, 20)
        for off in range(8):
            u.li32(3, 0x11223344)
            u.ldl(3, off, 20)
            u.li32(3, 0x11223344)
            u.ldr(3, off, 20)
        u.li32(4, 0xB4C5D6E7)
        u.sb(4, 1, 21)
        u.sh(4, 2, 21)
        u.sw(4, 4, 21)
        u.sd(4, 8, 21)
        for off in range(4):
            u.swl(4, 16 + 8 * (off // 2) + off, 21)
            u.swr(4, 32 + 8 * (off // 2) + off, 21)
        for off in (0, 3, 5, 7):
            u.sdl(4, 48 + off, 21)
        u.sdr(4, 57, 21)
        u.sdr(4, 62, 21)
        for off in range(0, 64, 8):
            u.lw(3, off, 21)
            u.lw(3, off + 4, 21)
        u.li32(22, 0x00800004)     # nothing maps it: BadVAddr as written
        u.lb(3, 3, 22)
        u.lw(3, 0, 22)
        u.lh(3, 1, 20)             # misaligned as written
        u.sw(3, 2, 21)
        u.syscall()
        words = u.finish()
        if len(words) & 1:
            words.append(0)
        return words

    straight = program(0x00402000)
    reversed_ = program(0x00400000)
    for i in range(0, len(reversed_), 2):
        reversed_[i], reversed_[i + 1] = reversed_[i + 1], reversed_[i]
    c.put(0x00300000, reversed_)
    c.put(0x00302000, straight)
    # User with RE, 32-bit then 64-bit; supervisor with RE; user without.
    for st, entry_va in ((0x26000012, 0x00400000), (0x260000F2, 0x00400000),
                         (0x260000EA, 0x00402000), (0x240000F2, 0x00402000)):
        lab = "back%x" % st
        b.li32(1, st)
        b.mtc0(1, "status")
        b.li32(1, entry_va)
        b.dmtc0(1, "epc")
        b.jal(lab)                 # the link is where the kernel resumes
        b.nop()
        b.beq(0, 0, lab + "x")
        b.nop()
        b.label(lab)
        b.or_(23, 31, 0)
        b.eret()
        b.label(lab + "x")
        b.mfc0(4, "status")
    b.li32(1, 0x24000000)
    b.mtc0(1, "status")
    return finish(c, b)


# ---- directed cases --------------------------------------------------------

def directed():
    """The cases that pin what is most often got wrong."""
    cases = []

    def case(name, what, **kw):
        c = Case(name, what)
        b = boot(c, **kw)
        return c, b

    def done(c, b, **kw):
        cases.append(finish(c, b, **kw))

    # 32-bit results from operands that are not sign-extended words.
    c, b = case("sext32_noncanonical",
                "every 32-bit-result operation on operands whose upper "
                "words are not the sign of their lower")
    vals = [0x0123456789ABCDEF, 0x00000001FFFFFFFF, 0xFFFFFFFF7FFFFFFF,
            0x0000000080000000, 0x8000000000000001, 0x00000008789ABCDE]
    for i, x in enumerate(vals):
        y = vals[(i + 1) % len(vals)]
        b.li64(1, x)
        b.li64(2, y)
        for mn in ("addu", "subu", "sllv", "srlv", "srav"):
            b.op(mn, 3, 1, 2)
        for mn in ("sll", "srl", "sra"):
            for n in (0, 1, 4, 31):
                b.op(mn, 3, 1, n)
        b.addiu(3, 1, -1)
        b.addiu(3, 1, 0x7FFF)
        b.mult(1, 2)
        b.mfhi(3)
        b.mflo(3)
        b.multu(1, 2)
        b.mfhi(3)
        b.mflo(3)
        b.add(3, 1, 2)
        b.sub(3, 1, 2)
        b.addi(3, 1, 1)
    done(c, b)

    c, b = case("overflow",
                "ADD, ADDI, SUB, DADD, DADDI and DSUB at the edges: the "
                "destination keeps its value and the exception is taken")
    edge = [(0x7FFFFFFF, 1), (0x7FFFFFFF, 0x7FFFFFFF), (sx32(0x80000000), M64),
            (sx32(0x80000000), sx32(0x80000000)), (0x7FFFFFFE, 1), (M64, 1),
            (sx32(0xE8760110), sx32(0x83214321))]
    for x, y in edge:
        b.li64(1, x)
        b.li64(2, y)
        b.li32(3, 0xBADDECAF)
        b.add(3, 1, 2)
        b.sub(3, 1, 2)
        b.sub(3, 2, 1)
        b.addi(3, 1, 1)
        b.addi(3, 1, -1)
        b.add(0, 1, 2)
    for x, y in [(0x7FFFFFFFFFFFFFFF, 1), (0x8000000000000000, M64),
                 (0x8000000000000000, 0x8000000000000000), (M64, 1),
                 (0x7FFFFFFFFFFFFFFE, 1)]:
        b.li64(1, x)
        b.li64(2, y)
        b.li32(3, 0xBADDECAF)
        b.dadd(3, 1, 2)
        b.dsub(3, 1, 2)
        b.dsub(3, 2, 1)
        b.daddi(3, 1, 1)
        b.daddi(3, 1, -1)
    done(c, b)

    c, b = case("muldiv",
                "all eight multiplies and divides: by zero, the overflowing "
                "quotient, signs, and operands that are not words")
    pairs = [(0x01234567, 0), (0, 0), (sx32(0xF1234567), 0),
             (sx32(0x80000000), M64), (7, 3), (M64 - 6, 3), (7, M64 - 2),
             (M64 - 6, M64 - 2), (0x7FFFFFFF, 0x7FFFFFFF),
             (sx32(0x80000000), sx32(0x80000000)), (0xFFFFFFFF, 0xFFFFFFFF),
             (0x0123456789ABCDEF, 0xFEDCBA9876543210),
             (0x8000000000000000, M64), (0x8000000000000000, 0),
             (0xF123456789ABCDEF, 0), (0x00000004FFFFFFF0, 0x0000000300000005),
             (0x0123456789ABCDEF, 0x00000007FFFFFFFD),
             (M64, M64), (0x7FFFFFFFFFFFFFFF, 0x7FFFFFFFFFFFFFFF),
             (0x8000000000000000, 0x8000000000000000), (1, M64)]
    for x, y in pairs:
        b.li64(1, x)
        b.li64(2, y)
        for mn in ("mult", "multu", "div", "divu",
                   "dmult", "dmultu", "ddiv", "ddivu"):
            b.op(mn, 1, 2)
            b.mfhi(3)
            b.mflo(4)
    b.li64(1, 0x1122334455667788)
    b.mthi(1)
    b.mtlo(2)
    b.mfhi(3)
    b.mflo(4)
    done(c, b)

    c, b = case("unaligned",
                "LWL, LWR, LDL, LDR, SWL, SWR, SDL and SDR at every offset, "
                "and the fixed-width loads and stores at every alignment")
    c.put(DATA, [0xBADDECAF, 0x01234567, 0x89ABCDEF, 0x0F1E2D3C,
                 0, 0, 0, 0, 0, 0, 0, 0])
    b.li32(20, KSEG0 + DATA)
    for off in range(8):
        for mn in ("lwl", "lwr", "ldl", "ldr"):
            b.li64(4, 0xBEEF000001020304)
            b.op(mn, 4, off, 20)
    b.li64(5, 0x1020304050607080)
    for i, mn in enumerate(("swl", "swr", "sdl", "sdr")):
        for off in range(8):
            b.sd(0, 16, 20)
            b.op(mn, 5, 16 + off, 20)
            b.ld(6, 16, 20)
    for off in range(8):
        for mn in ("lb", "lbu", "lh", "lhu", "lw", "lwu", "ld"):
            b.op(mn, 6, off, 20)
        for mn in ("sb", "sh", "sw", "sd"):
            b.sd(0, 24, 20)
            b.op(mn, 5, 24 + off, 20)
            b.ld(6, 24, 20)
    b.lw(6, -4, 20)       # a negative offset
    done(c, b)

    c, b = case("delay_slots",
                "exceptions in the delay slots of taken and untaken "
                "branches, likely branches that nullify, links, and a jump "
                "in a delay slot")
    b.li32(1, 0x7FFFFFFF)
    b.li32(2, 1)
    b.li32(20, KSEG0 + DATA + 1)
    for taken in (0, 1):
        for fault in ("ov", "sys", "brk", "ades", "adel", "trap", "ri"):
            lab = "L%d%s" % (taken, fault)
            if taken:
                b.beq(0, 0, lab)
            else:
                b.bne(0, 0, lab)
            if fault == "ov":
                b.add(3, 1, 2)
            elif fault == "sys":
                b.syscall()
            elif fault == "brk":
                b.break_()
            elif fault == "ades":
                b.sw(0, 0, 20)
            elif fault == "adel":
                b.lw(3, 0, 20)
            elif fault == "trap":
                b.teq(0, 0)
            else:
                b.word(0x7C03E83B)
            b.ori(4, 4, 1)
            b.label(lab)
            b.ori(4, 4, 2)
    # Likely branches: taken runs the slot, not taken skips it.
    for mn, r, taken in (("beql", 0, 1), ("bnel", 0, 0), ("blezl", 0, 1),
                         ("bgtzl", 0, 0), ("bltzl", 0, 0), ("bgezl", 0, 1),
                         ("bltzall", 0, 0), ("bgezall", 0, 1)):
        lab = "K" + mn
        if mn in ("beql", "bnel"):
            b.op(mn, r, 0, lab)
        else:
            b.op(mn, r, lab)
        b.ori(5, 5, 0x100)
        b.ori(5, 5, 0x200)
        b.label(lab)
        b.or_(6, 31, 0)
    # Links: JAL, JALR to another register, BLTZAL untaken still links.
    b.jal("after_jal")
    b.or_(7, 31, 0)        # the slot sees the new link
    b.label("after_jal")
    b.li32(8, KSEG0 + CODE)
    b.bltzal(0, "nolink")
    b.nop()
    b.label("nolink")
    b.or_(9, 31, 0)
    # A jump in the delay slot of a jump (measured by n64-systemtest).
    b.j("J1")
    b.jal("J2")
    b.nop(4)
    b.label("J1")
    b.ori(10, 10, 1)
    b.nop(2)
    b.label("J2")
    b.ori(10, 10, 2)
    b.or_(11, 31, 0)
    # JR to an address that is not a multiple of four.
    b.li32(12, 0)
    b.jal("here")
    b.nop()
    b.label("here")
    b.daddiu(13, 31, 14)
    b.jr(13)
    b.ori(12, 12, 1)
    b.ori(12, 12, 2)
    b.ori(12, 12, 4)
    b.ori(12, 12, 8)
    done(c, b)

    c, b = case("traps",
                "the twelve conditional traps, each made to fire and to "
                "pass, signed against unsigned")
    for x, y in [(1, 2), (2, 1), (5, 5), (M64, 1), (1, M64),
                 (0x8000000000000000, 0x7FFFFFFFFFFFFFFF)]:
        b.li64(1, x)
        b.li64(2, y)
        for mn in ("tge", "tgeu", "tlt", "tltu", "teq", "tne"):
            b.op(mn, 1, 2)
            b.ori(3, 3, 1)
    for x in (0, 5, M64, 0x7FFF, M64 - 0x7FFF):
        b.li64(1, x)
        for imm in (0, 5, -1, 0x7FFF, -0x8000):
            for mn in ("tgei", "tgeiu", "tlti", "tltiu", "teqi", "tnei"):
                b.op(mn, 1, imm)
    done(c, b)

    c, b = case("reserved",
                "the opcodes MIPS III leaves out, coprocessors that are "
                "off, CP2's one latch, and CP3")
    for w in (0x7C03E83B, 0x70000000, 0x74000000, 0x78000000, 0xCC000000,
              0xEC000000, 0x0000000A, 0x00000028, 0x00000035, 0x04040000,
              0x041F0000, 0x42000003, 0x4C000000, cop(3, 0, 2, 6)):
        b.word(w)
    for w in (cop(1, 0, 2, 0), cop(1, 4, 2, 0), cop(1, 2, 2, 31),
              0x46000000, enc("lwc1", 0, 2, 0, 0, 0), enc("sdc1", 0, 2),
              cop(2, 0, 2, 6), cop(2, 4, 2, 6), enc("lwc2", 0, 2)):
        b.word(w)
    b.li32(1, 0x74000000)
    b.mtc0(1, "status")
    b.li64(2, 0x0123456789ABCDEF)
    b.word(cop(2, 5, 2, 5))
    b.word(cop(2, 0, 3, 6))
    b.word(cop(2, 1, 4, 31))
    b.word(cop(2, 4, 2, 0))
    b.word(cop(2, 1, 5, 9))
    b.word(cop(2, 2, 6, 0))
    b.word(cop(2, 6, 2, 0))
    b.word(cop(2, 3, 2, 0))
    b.word(cop(2, 7, 2, 0))
    b.word(enc("ldc2", 0, 2))
    b.word(cop(1, 0, 2, 0))
    b.sync()
    b.word(enc("cache", 0, 5))
    done(c, b)

    c, b = case("cp0_registers",
                "every CP0 register written with all ones, zero and a "
                "pattern through MTC0 and DMTC0 and read back both ways, "
                "and the latch behind the unused numbers")
    order = [r for r in range(32) if r not in (12, 9, 11, 6, 1)]
    for v in (M64, 0, 0xF1234567_89ABCDEF, 0x00000000_8B000000):
        b.li64(1, v)
        for r in order:
            b.mtc0(1, r)
            b.mfc0(2, r)
            b.dmfc0(3, r)
            b.dmtc0(1, r)
            b.mfc0(2, r)
            b.dmfc0(3, r)
    b.li32(1, 0x13171A1E)
    b.li32(2, 0x8BADF00D)
    for r in UNUSED_CP0:
        b.mtc0(1, r)
        b.mfc0(3, r)
        b.mtc0(2, "compare")
        b.mfc0(3, r)
    # Status last: bit 19 does not stick, the rest do.
    b.li32(1, 0x34080000)
    b.mtc0(1, "status")
    b.mfc0(2, "status")
    b.dmfc0(3, "status")
    b.li32(1, 0xFFF7FF00 | 0xE0)
    b.mtc0(1, "status")
    b.mfc0(2, "status")
    b.li32(1, 0x24000000)
    b.mtc0(1, "status")
    b.mfc0(2, "prid")
    b.mfc0(2, "config")
    done(c, b)

    c, b = case("count_compare",
                "Count against Compare: IP7 the step they meet, the "
                "interrupt before the next instruction, EPC on it, and "
                "Compare's write clearing it", handlers=False)
    h = Asm(KSEG0 + 0x180)
    h.mfc0(K0, "cause")
    h.dmfc0(K1, "epc")
    h.mfc0(K0, "count")
    h.mtc0(0, "compare")
    h.mfc0(K0, "cause")
    h.ori(21, 21, 1)
    h.eret()
    c.put(0x180, h.finish())
    b.li32(1, 100)
    b.mtc0(1, "count")
    b.mfc0(2, "count")
    b.mfc0(2, "count")
    b.li32(1, 120)
    b.mtc0(1, "compare")
    b.li32(1, 0x24008001)
    b.mtc0(1, "status")
    for i in range(24):
        b.addiu(3, 3, 1)
        if i % 5 == 0:
            b.mfc0(4, "cause")
    # Masked: IP7 rises and nothing is taken until IM7 is set.
    b.li32(1, 0x24000001)
    b.mtc0(1, "status")
    b.mfc0(2, "count")
    b.addiu(2, 2, 6)
    b.mtc0(2, "compare")
    for i in range(10):
        b.mfc0(4, "cause")
    b.li32(1, 0x24008001)
    b.mtc0(1, "status")
    b.nop(3)
    # Count written to the value Compare holds does not raise IP7.
    b.li32(1, 0x24000000)
    b.mtc0(1, "status")
    b.li32(2, 5000)
    b.mtc0(2, "compare")
    b.mtc0(2, "count")
    b.mfc0(4, "cause")
    b.mfc0(4, "count")
    done(c, b)

    c, b = case("interrupts",
                "the five pins and the two software bits against IM, IE, "
                "EXL and ERL; an interrupt arriving on a delay slot; NMI",
                handlers=False)
    h = Asm(KSEG0 + 0x180)
    h.mfc0(K0, "cause")
    h.dmfc0(K1, "epc")
    h.mfc0(K0, "status")
    h.andi(K0, K0, 0x00FF)
    h.lui(K1, 0x2400)
    h.or_(K0, K0, K1)
    h.mtc0(K0, "status")   # drop the mask so the pin can stay up
    h.mtc0(0, "cause")
    h.ori(21, 21, 1)
    h.eret()
    c.put(0x180, h.finish())
    b.li32(1, 0x2400FF01)
    b.label("loop")
    for i in range(6):
        b.mtc0(1, "status")
        b.addiu(3, 3, 1)
        b.beq(0, 0, "n%d" % i)
        b.addiu(3, 3, 1)
        b.label("n%d" % i)
        b.addiu(3, 3, 1)
        b.mfc0(4, "cause")
        b.addiu(3, 3, 1)
    b.li32(5, 0x0300)
    b.mtc0(1, "status")
    b.mtc0(5, "cause")
    b.nop(2)
    b.li32(1, 0x2400FF00)   # IE clear: nothing is taken
    b.mtc0(1, "status")
    b.mtc0(5, "cause")
    b.mfc0(4, "cause")
    b.mtc0(0, "cause")
    b.dmfc0(6, "errorepc")
    b.mfc0(6, "status")
    b.nop(8)
    base = 9
    for i, irq in enumerate((1, 2, 4, 8, 16, 0x1F)):
        at = base + 7 * i + (i % 3)
        c.pins[at] = (irq, 0)
        c.pins[at + 3] = (0, 0)
    # The NMI comes back through the reset stub, which runs the body
    # again with Status.SR set and ErrorEPC holding where it struck.
    cases.append(finish(c, b, steps=260))
    cases[-1].pins[150] = (0, 1)

    c, b = case("tlb_registers",
                "TLBWI, TLBR and TLBP: page masks as an entry keeps them, "
                "the global bit as the AND of two, VPN2 under the mask")
    masks = [0, 3, 0xF, 0x3F, 0xFF, 0x3FF, 0xFFF, 1, 7, 0x1F, 2, 4, 8, 0x20,
             0b110001101001, 0xBFE]
    for i, m in enumerate(masks):
        b.li32(1, m << 13)
        b.mtc0(1, "pagemask")
        b.li32(1, 0x3FFFFFFF if i % 3 else 0x3FFFFFFE)
        b.mtc0(1, "entrylo0")
        b.li32(1, 0x3FFFFFFF if i % 2 else 0x12345670)
        b.mtc0(1, "entrylo1")
        b.li64(1, 0xC00000FFFFFFE0FF if i % 4 == 1 else 0xFFFFE000 | i)
        b.dmtc0(1, "entryhi")
        b.li32(1, i + (32 if i == 5 else 0))
        b.mtc0(1, "index")
        b.word(TLBWI)
    b.li64(2, M64)
    for i in range(len(masks) + 2):
        b.li32(1, i)
        b.mtc0(1, "index")
        for r in ("pagemask", "entrylo0", "entrylo1"):
            b.mtc0(2, r)
        b.dmtc0(2, "entryhi")
        b.word(TLBR)
        for r in ("pagemask", "entrylo0", "entrylo1", "entryhi"):
            b.dmfc0(3, r)
    # TLBP: by ASID, by global, by a wrong region, under a mask.
    def entry(index, mask, lo0, lo1, hi):
        for r, v in (("pagemask", mask), ("entrylo0", lo0),
                     ("entrylo1", lo1), ("index", index)):
            b.li32(1, v)
            b.mtc0(1, r)
        b.li64(1, hi)
        b.dmtc0(1, "entryhi")
        b.word(TLBWI)
    for i in range(32):
        entry(i, 0, 0, 0, KSEG0 + (i << 13))
    entry(4, 0xF << 13, 0x1C0, 0x1C0, 0x7FF0000 << 13 | 2)
    entry(31, 0xF << 13, 0x1C1, 0x1C1, 0x7FF0002 << 13 | 3)
    entry(9, 0, 0x1C1, 0x1C0, 0x123 << 13 | 7)
    for r in ("pagemask", "entrylo0", "entrylo1"):
        b.mtc0(0, r)
    for hi in (0x7FF0000 << 13 | 2, 1 << 62 | 0x7FF0000 << 13 | 2,
               0x7FF0002 << 13 | 1, 0x123 << 13 | 1, 0x123 << 13 | 7,
               0x7FF0003 << 13 | 2, 0x7FF0007 << 13 | 2, 0x7FF0008 << 13 | 2,
               0x555 << 13):
        b.li64(1, hi)
        b.dmtc0(1, "entryhi")
        b.word(TLBP)
        b.mfc0(3, "index")
    done(c, b)

    c, b = case("tlb_translate",
                "loads, stores and fetches through the TLB: every page "
                "size at its last byte and one past it, invalid and "
                "read-only pages, ASID against global, and the refill "
                "vector against the general one", resume=25)
    c.put(0x00200000, [0x11110000 + i for i in range(16)])
    c.put(0x00201000, [0x22220000 + i for i in range(16)])

    def entry2(index, mask, lo0, lo1, hi):
        for r, v in (("pagemask", mask), ("entrylo0", lo0),
                     ("entrylo1", lo1), ("index", index)):
            b.li32(1, v)
            b.mtc0(1, r)
        b.li64(1, hi)
        b.dmtc0(1, "entryhi")
        b.word(TLBWI)
    for i in range(32):
        entry2(i, 0, 0, 0, KSEG0 + (i << 13))
    vbase = 0x12344000
    for k, m in enumerate((0, 3, 0xF, 0x3F, 0xFF, 0x3FF, 0xFFF)):
        size = 0x1000 << (2 * k)
        va = 0x10000000 + (k << 25)
        # Even page valid and writable, odd page valid and read-only.
        entry2(10, m << 13, (0x200 << 6) | 7, (0x201 << 6) | 3,
               va | 2)
        b.li32(1, 1)
        b.mtc0(1, "entryhi")       # another ASID: global still matches
        b.li32(20, va)
        b.lw(3, 0, 20)
        b.li32(21, va + size - 4)
        b.lw(3, 0, 21)
        b.sw(3, 0, 21)
        b.li32(21, va + size)
        b.lw(3, 0, 21)
        b.sw(3, 0, 21)             # Mod
        b.li32(21, va + 2 * size - 4)
        b.lw(3, 0, 21)
        b.li32(21, va + 2 * size)
        b.lw(3, 0, 21)             # refill
        b.sw(3, 0, 21)
        b.dmfc0(4, "context")
        b.dmfc0(4, "xcontext")
        b.dmfc0(4, "entryhi")
    # Not global: it matches only its own ASID.
    entry2(11, 0, (0x200 << 6) | 6, (0x201 << 6) | 2, vbase | 5)
    b.li32(20, vbase)
    b.lw(3, 4, 20)
    b.li32(1, 5)
    b.mtc0(1, "entryhi")
    b.lw(3, 4, 20)
    b.lw(3, 0x1004, 20)
    b.sb(3, 0x1004, 20)            # Mod
    # Invalid: found, but V is clear, so the general vector.
    entry2(12, 0, 0, (0x201 << 6) | 6, 0x0DEA0000 | 5)
    b.li32(20, 0x0DEA0000)
    b.lw(3, 0, 20)
    b.sw(3, 0, 20)
    b.lw(3, 0x1000, 20)
    # A fetch through the TLB, and one that misses.
    code = Asm(0x12344800)
    code.ori(7, 0, 0xFACE)
    code.jr(8)
    code.nop()
    c.put(0x00200800, code.finish())
    b.li32(20, vbase + 0x800)
    b.jalr(8, 20)
    b.nop()
    b.li32(20, 0x40000000)
    b.bgezal(0, "link")
    b.nop()
    b.label("link")
    b.daddiu(25, 31, 16)           # where the handler is to resume
    b.jalr(8, 20)
    b.nop()
    b.nop()
    b.or_(9, 8, 0)                 # the link was written all the same
    # With EXL already set a miss goes to the general vector and leaves
    # EPC, which is pointed at the load beforehand.
    b.bgezal(0, "link2")
    b.nop()
    b.label("link2")
    b.daddiu(1, 31, 24)
    b.dmtc0(1, "epc")
    b.li32(1, 0x24000002)
    b.mtc0(1, "status")
    b.li32(20, 0x50000000)
    b.lw(3, 0, 20)
    b.dmfc0(4, "epc")
    b.mfc0(4, "cause")
    done(c, b, steps=None)

    c, b = case("address_modes",
                "which addresses each mode may touch, 32-bit and 64-bit: "
                "address errors against TLB misses against plain accesses, "
                "and the XTLB vector")
    probes = [0x0000000000001000, 0x0000000080001000, 0x0000010000000000,
              0x000000FFFFFFFFFC, 0x4000000000001000, 0x400000FFFFFFFFFC,
              0x4000010000000000, 0x8000000000004000, 0x8000000100000000,
              0x9800000000004000, 0xB800000000004000, 0xB800000100000000,
              0xC000000000001000, 0xC00000FF7FFFFFFC, 0xC00000FF80000000,
              0xC000010000000000, 0xFFFFFFFF00000000, 0xFFFFFFFF80004000,
              0xFFFFFFFF90004000, 0xFFFFFFFFA0004000, 0xFFFFFFFFC0001000,
              0xFFFFFFFFE0001000, 0x00000000FFFFE000]
    c.put(DATA, [0xCAFE0001, 0xCAFE0002])
    for st in (0x24000000, 0x240000E0, 0x24000080, 0x24000020, 0x24000004):
        b.li32(1, st)
        b.mtc0(1, "status")
        for va in probes:
            b.li64(20, va)
            b.lw(3, 0, 20)
        b.li32(1, 0x24000000)
        b.mtc0(1, "status")
    done(c, b)

    c, b = case("user_supervisor",
                "user and supervisor mode: their segments, CP0 unusable, "
                "the 64-bit instructions reserved without UX or SX, and "
                "the way back to kernel mode", handlers=False)
    # The handler steps over a fault, except that SYSCALL is the lower
    # mode asking to stop: it goes back to the kernel's loop through r23
    # with EXL still set.
    h = Asm(KSEG0 + 0x180)
    h.mfc0(K0, "cause")
    h.dmfc0(K1, "epc")
    h.andi(K0, K0, 0x7C)
    h.xori(K0, K0, SYS << 2)
    h.bne(K0, 0, "skip")
    h.dmfc0(K0, "badvaddr")
    h.mfc0(K0, "status")
    h.jr(23)
    h.nop()
    h.label("skip")
    h.daddiu(K1, K1, 4)
    h.dmtc0(K1, "epc")
    h.eret()
    for off in (0x000, 0x080, 0x180):
        c.put(off, h.finish())
    # A page of code at virtual 0x00400000 for the lower modes to run,
    # and the same two frames again in the supervisor's own segment.
    for i in range(32):
        entry2(i, 0, 0, 0, KSEG0 + (i << 13))
    entry2(3, 0, (0x300 << 6) | 7, (0x301 << 6) | 7, 0x00400000)
    entry2(4, 0, (0x300 << 6) | 7, (0x301 << 6) | 7, 0xFFFFFFFFC0000000)
    u = Asm(0x00400000)
    u.li32(20, 0x00401000)
    u.sw(20, 0, 20)
    u.lw(3, 0, 20)
    u.mfc0(3, "status")            # CP0 unusable unless CU0
    u.word(TLBR)
    u.word(enc("cache", 0, 0))
    u.daddu(3, 20, 20)             # reserved without the mode's X bit
    u.dsll32(3, 20, 4)
    u.ld(3, 0, 20)
    u.sd(3, 8, 20)
    u.word(cop(0, 1, 3, 14))
    u.mult(20, 20)
    u.mflo(3)
    for va in (0x80004000, 0xC0000000, 0xE0000000, 0x7FFFF000, 0xA0004000):
        u.li32(21, va)
        u.lw(3, 0, 21)
    u.li64(21, 0x0000000100000000)
    u.lw(3, 0, 21)
    u.li64(21, 0x4000000000000000)
    u.lw(3, 0, 21)
    u.li64(21, 0x0000010000000000)
    u.lw(3, 0, 21)
    u.syscall()
    c.put(0x00300000, u.finish())
    for st in (0x24000012, 0x2400000A, 0x24000032, 0x2400004A, 0x34000012,
               0x240000F2, 0x240000EA):
        lab = "back%x" % st
        b.li32(1, st)
        b.mtc0(1, "status")
        b.li32(1, 0x00400000)
        b.dmtc0(1, "epc")
        b.jal(lab)                 # the link is where the kernel resumes
        b.nop()
        b.beq(0, 0, lab + "x")
        b.nop()
        b.label(lab)
        b.or_(23, 31, 0)
        b.eret()
        b.label(lab + "x")
        b.mfc0(4, "status")
    b.li32(1, 0x24000000)
    b.mtc0(1, "status")
    done(c, b)

    c, b = case("ll_sc",
                "LL, LLD, SC and SCD: the link bit, LLAddr as a physical "
                "address shifted, and ERET breaking the link")
    c.put(DATA, [0x89ABCDEF, 0x01234567, 0, 0])
    b.li32(20, KSEG0 + DATA)
    b.li32(5, 0x13579BDF)
    b.ll(3, 0, 20)
    b.mfc0(4, "lladdr")
    b.sc(5, 0, 20)
    b.lw(6, 0, 20)
    b.sc(5, 4, 20)                 # the bit is still set: SC does not clear it
    b.lld(3, 0, 20)
    b.dmfc0(4, "lladdr")
    b.li64(5, 0x1020304050607080)
    b.scd(5, 8, 20)
    b.ld(6, 8, 20)
    b.ll(3, 0, 20)
    b.syscall()                    # the handler's ERET breaks the link
    b.li32(5, 0x24681357)
    b.sc(5, 0, 20)
    b.lw(6, 0, 20)
    b.mfc0(4, "lladdr")
    b.li32(21, KSEG0 + DATA + 2)
    b.ll(3, 0, 21)                 # misaligned
    b.sc(5, 0, 21)
    b.scd(5, 4, 20)
    done(c, b)

    c, b = case("random_wired",
                "Random counting down to Wired and back to 31, the write "
                "to Wired landing one instruction late, and TLBWR")
    for wired in (0, 5, 20, 31, 32, 40, 63):
        b.li32(1, wired)
        b.mtc0(1, "wired")
        b.mfc0(2, "random")
        b.mfc0(2, "random")
        b.mfc0(2, "random")
        b.nop(29)
        b.mfc0(2, "random")
        b.mfc0(2, "wired")
        b.li32(3, M32)
        b.mtc0(3, "random")
        b.mfc0(2, "random")
    b.li32(1, 28)
    b.mtc0(1, "wired")
    for i in range(6):
        b.li32(1, 0x00600000 + (i << 13))
        b.mtc0(1, "entryhi")
        b.li32(1, ((0x400 + i) << 6) | 7)
        b.mtc0(1, "entrylo0")
        b.mtc0(1, "entrylo1")
        b.word(TLBWR)
    for i in range(28, 32):
        b.li32(1, i)
        b.mtc0(1, "index")
        b.word(TLBR)
        b.dmfc0(3, "entryhi")
        b.mfc0(3, "entrylo0")
    done(c, b)

    c, b = case("reset_state",
                "what a cold reset leaves: the vector, Status, Config, "
                "PRId, Random and Wired, read before anything is written",
                handlers=False)
    rom = Asm(KSEG1 + ROM)
    for r in ("status", "config", "prid", "random", "wired", "cause",
              "count", "compare"):
        rom.mfc0(2, r)
    rom.li32(K0, 0x24000000)
    rom.mtc0(K0, "status")
    rom.li32(K0, KSEG0 + CODE)
    rom.jr(K0)
    rom.nop()
    c.image.clear()
    c.put(ROM, rom.finish())
    b = Asm(KSEG0 + CODE)
    # With ERL set kuseg is the physical memory itself.
    b.li32(1, 0x24000004)
    b.mtc0(1, "status")
    b.li32(20, DATA)
    b.li32(3, 0x600DF00D)
    b.sw(3, 0, 20)
    b.lw(4, 0, 20)
    b.li32(1, KSEG0 + CODE + 0x100)
    b.dmtc0(1, "errorepc")
    b.eret()
    b.org(KSEG0 + CODE + 0x100)
    b.mfc0(2, "status")
    b.lw(4, 0, 20)                 # now a TLB miss, with BEV clear
    h = Asm(KSEG0)
    h.mfc0(K0, "cause")
    h.dmfc0(K1, "epc")
    h.daddiu(K1, K1, 4)
    h.dmtc0(K1, "epc")
    h.eret()
    c.put(0, h.finish())
    done(c, b)

    c, b = case("bev_vectors",
                "the bootstrap vectors: with BEV set every exception goes "
                "to the ROM, refill at 0x200 and the rest at 0x380",
                handlers=False)
    for off, mark in ((0x200, 1), (0x280, 2), (0x380, 4)):
        h = Asm(KSEG1 + ROM + off)
        h.ori(22, 22, mark)
        h.mfc0(K0, "cause")
        h.dmfc0(K1, "epc")
        h.daddiu(K1, K1, 4)
        h.dmtc0(K1, "epc")
        h.eret()
        c.put(ROM + off, h.finish())
    b.li32(1, 0x24400000)
    b.mtc0(1, "status")
    b.syscall()
    b.li32(20, 0x00500000)
    b.lw(3, 0, 20)
    b.li32(1, 0x244000E0)
    b.mtc0(1, "status")
    b.lw(3, 0, 20)
    b.break_()
    done(c, b)
    cases.append(reverse_endian_case("reverse_endian"))
    return cases


# ---- random cases ----------------------------------------------------------

ALU3 = ("add addu sub subu and or xor nor slt sltu dadd daddu dsub "
        "dsubu").split()
SHIFT_I = "sll srl sra dsll dsrl dsra dsll32 dsrl32 dsra32".split()
SHIFT_V = "sllv srlv srav dsllv dsrlv dsrav".split()
MULDIV = "mult multu div divu dmult dmultu ddiv ddivu".split()
IMM = "addi addiu slti sltiu andi ori xori daddi daddiu".split()
LOADS = "lb lbu lh lhu lw lwu ld lwl lwr ldl ldr ll lld".split()
STORES = "sb sh sw sd swl swr sdl sdr sc scd".split()
BR2 = "beq bne beql bnel".split()
BR1 = ("blez bgtz blezl bgtzl bltz bgez bltzl bgezl bltzal bgezal "
       "bltzall bgezall").split()
TRAP2 = "tge tgeu tlt tltu teq tne".split()
TRAPI = "tgei tgeiu tlti tltiu teqi tnei".split()
SAFE_CP0 = [0, 2, 3, 4, 5, 10, 14, 17, 18, 19, 20, 26, 28, 30, 7, 21, 31, 8,
            13, 15, 16, 27, 29]

# Registers a random body may use: r1..r19 freely, r20/r21 point at data.
REGS = list(range(1, 20))


def random_case(index, seed, portable=False, length=56):
    """A random body over the whole instruction set.

    `portable` keeps to what MIPS III defines, so an independent
    implementation of MIPS III can be asked the same question: 32-bit
    operations only see sign-extended words, divisors are never zero,
    and nothing touches CP0 beyond what the handler reads.
    """
    rng = Rng(seed)
    c = Case("%s_%03d" % ("portable" if portable else "random", index),
             "random instructions, seed %d" % seed)
    b = boot(c)
    words = [rng.value() for _ in range(16)]
    data = []
    for v in words:
        data += [v >> 32, v & M32]
    c.put(DATA, data)
    # Registers come from the data page; r20 points into it for good.
    b.li32(20, KSEG0 + DATA)
    b.li32(21, KSEG0 + DATA + 0x40)
    r64 = REGS[:10] if portable else REGS
    r32 = REGS[10:] if portable else REGS
    for i, r in enumerate(REGS):
        if portable and r in r32:
            b.lw(r, 8 * (i % 16) + 4, 20)
        else:
            b.ld(r, 8 * (i % 16), 20)
    b.mthi(1)
    b.mtlo(2)
    n = 0
    pending = []          # (label, instructions until it is placed)

    def place():
        nonlocal pending
        keep = []
        for lab, left in pending:
            if left <= 0:
                b.label(lab)
            else:
                keep.append((lab, left - 1))
        pending = keep

    def src32():
        return rng.pick(r32)

    def slot():
        """One instruction that is safe in a delay slot."""
        k = rng.below(4)
        if k == 0:
            b.op(rng.pick(("addu", "subu", "and", "or", "xor", "nor")),
                 rng.pick(r32), src32(), src32())
        elif k == 1 and not portable:
            b.op("add", rng.pick(REGS), rng.pick(REGS), rng.pick(REGS))
        elif k == 2:
            b.op("lw", rng.pick(r32), 4 * rng.below(16), 20)
        else:
            b.op("daddiu", rng.pick(r64), rng.pick(REGS),
                 sx(rng.next(), 16))

    while n < length:
        place()
        n += 1
        k = rng.below(100)
        if k < 22:
            mn = rng.pick(ALU3)
            wide = mn.startswith("d") or mn in ("and", "or", "xor", "nor",
                                                "slt", "sltu")
            if portable and not wide:
                b.op(mn, rng.pick(r32), src32(), src32())
            elif portable and mn in ("slt", "sltu"):
                b.op(mn, rng.pick(r32), rng.pick(REGS), rng.pick(REGS))
            elif portable and not mn.startswith("d"):
                same = rng.pick((r32, r64))
                b.op(mn, rng.pick(same if same is r32 else r64),
                     rng.pick(same), rng.pick(same))
            else:
                b.op(mn, rng.pick(r64), rng.pick(REGS), rng.pick(REGS))
        elif k < 34:
            mn = rng.pick(IMM)
            imm = rng.pick((0, 1, -1, 0x7FFF, -0x8000, sx(rng.next(), 16)))
            if mn in ("andi", "ori", "xori"):
                imm &= 0xFFFF
            if portable and mn in ("addi", "addiu"):
                b.op(mn, rng.pick(r32), src32(), imm)
            elif portable and mn in ("ori", "xori", "andi"):
                same = rng.pick((r32, r64))
                b.op(mn, rng.pick(same), rng.pick(same), imm)
            elif portable and mn in ("slti", "sltiu"):
                b.op(mn, rng.pick(r32), rng.pick(REGS), imm)
            else:
                b.op(mn, rng.pick(r64), rng.pick(REGS), imm)
        elif k < 42:
            mn = rng.pick(SHIFT_I)
            if portable and not mn.startswith("d"):
                b.op(mn, rng.pick(r32), src32(), rng.below(32))
            else:
                b.op(mn, rng.pick(r64), rng.pick(REGS), rng.below(32))
        elif k < 48:
            mn = rng.pick(SHIFT_V)
            if portable and not mn.startswith("d"):
                b.op(mn, rng.pick(r32), src32(), rng.pick(REGS))
            else:
                b.op(mn, rng.pick(r64), rng.pick(REGS), rng.pick(REGS))
        elif k < 56:
            mn = rng.pick(MULDIV)
            if portable:
                x = src32() if not mn.startswith("d") else rng.pick(REGS)
                y = src32() if not mn.startswith("d") else rng.pick(REGS)
                if "div" in mn:
                    # A small positive odd divisor: never zero, never -1.
                    b.andi(19, y, 0x7FFE)
                    b.ori(19, 19, 1)
                    y = 19
                    n += 2
                b.op(mn, x, y)
            else:
                b.op(mn, rng.pick(REGS), rng.pick(REGS))
            b.mfhi(rng.pick(r32 if portable and not mn.startswith("d")
                            else r64))
            b.mflo(rng.pick(r32 if portable and not mn.startswith("d")
                            else r64))
            n += 2
        elif k < 68:
            mn = rng.pick(LOADS)
            if portable and mn in ("lwr", "ll", "lld"):
                mn = "lw"
            off = rng.below(0x80)
            if rng.below(3):
                off &= ~7
            base = rng.pick((20, 20, 21))
            narrow = mn in ("lb", "lbu", "lh", "lhu", "lw", "lwl")
            if portable and mn == "lwl":
                b.op(mn, rng.pick(r32), off, base)
            else:
                b.op(mn, rng.pick(r32 if portable and narrow else r64),
                     off, base)
        elif k < 78:
            mn = rng.pick(STORES)
            if portable and mn in ("sc", "scd"):
                mn = "sw"
            off = rng.below(0x80)
            if rng.below(3):
                off &= ~7
            b.op(mn, rng.pick(REGS), off, rng.pick((20, 20, 21)))
        elif k < 88:
            lab = "b%d" % n
            if rng.below(2):
                mn = rng.pick(BR2)
                b.op(mn, rng.pick(REGS), rng.pick(REGS + [0, 0]), lab)
            else:
                mn = rng.pick(BR1)
                b.op(mn, rng.pick(REGS + [0]), lab)
            slot()
            n += 1
            pending.append((lab, rng.below(4)))
        elif k < 91:
            lab = "j%d" % n
            b.op(rng.pick(("j", "jal")), lab)
            slot()
            n += 1
            pending.append((lab, rng.below(3)))
        elif k < 94:
            if rng.below(2):
                b.op(rng.pick(TRAP2), rng.pick(REGS), rng.pick(REGS))
            else:
                b.op(rng.pick(TRAPI), rng.pick(REGS), sx(rng.next(), 16))
        elif k < 96:
            b.op(rng.pick(("syscall", "break", "sync")))
        elif k < 98 and not portable:
            r = rng.pick(SAFE_CP0)
            which = rng.below(4)
            if which == 0:
                b.mtc0(rng.pick(REGS), r)
            elif which == 1:
                b.dmtc0(rng.pick(REGS), r)
            elif which == 2:
                b.mfc0(rng.pick(REGS), r)
            else:
                b.dmfc0(rng.pick(REGS), r)
        elif not portable:
            # Anything at all: a random word, which is usually reserved
            # or a coprocessor that is off — but never a jump, which
            # would leave the body.
            w = rng.next() & M32
            if w >> 26 in (1, 2, 3, 4, 5, 6, 7, 16, 20, 21, 22, 23) \
                    or (w >> 26 == 0 and w & 0x3E == 8):
                w = 0x7C000000 | w & 0x03FFFFFF
            b.word(w)
        else:
            b.nop()
    while pending:
        place()
        b.nop()
    # The epilogue puts HI, LO and the CP0 state a body can move into
    # the trace.
    b.mfhi(1)
    b.mflo(1)
    if not portable:
        for r in (2, 3, 4, 5, 8, 10, 13, 14, 17, 20, 30, 1, 9):
            b.dmfc0(1, r)
    return finish(c, b)


def tlb_random_case(index, seed):
    """Random TLB contents and random accesses through them."""
    rng = Rng(seed ^ 0x7B5)
    c = Case("tlbrand_%03d" % index, "random TLB entries and accesses, "
             "seed %d" % seed)
    b = boot(c)
    for i in range(8):
        c.put(0x00100000 + 0x1000 * i, [rng.next() & M32 for _ in range(4)])
    vas = []
    b.li32(1, 8)
    b.mtc0(1, "wired")
    for i in range(32):
        mask = rng.pick((0, 0, 0, 3, 0xF, 0x3F, 0xFF, 0x5, 0xFFF))
        top = rng.pick((0, 0, 0, 3, 1, 2))
        vpn2 = rng.below(1 << 27) if rng.below(4) == 0 else rng.below(64)
        if top == 3 and rng.below(2):
            vpn2 |= 0x7FE0000   # the compatibility segments
        hi = top << 62 | vpn2 << 13 | rng.below(3)
        lo = [(0x100 + rng.below(8)) << 6 | rng.below(8) for _ in range(2)]
        if rng.below(3) == 0:
            lo = [x | 1 for x in lo]
        for r, v in (("pagemask", mask << 13), ("entrylo0", lo[0]),
                     ("entrylo1", lo[1]), ("index", i)):
            b.li32(1, v)
            b.mtc0(1, r)
        b.li64(1, hi)
        b.dmtc0(1, "entryhi")
        b.word(TLBWR if rng.below(6) == 0 else TLBWI)
        base = (hi & 0xC00000FFFFFFE000) | (M64 & 0x3FFFFF0000000000
                                           if top == 3 and vpn2 >> 26 else 0)
        vas.append(base)
    for st in (0x240000E0, 0x24000000):
        b.li32(1, st)
        b.mtc0(1, "status")
        for _ in range(26):
            va = rng.pick(vas) + rng.pick((0, 0x1000, 0x2000, 0x4000,
                                           0x10000, 0xFFC, 4, 2))
            if rng.below(8) == 0:
                va ^= 1 << rng.below(40)
            b.li32(1, rng.below(4))
            b.mtc0(1, "entryhi")
            b.li64(20, va)
            b.op(rng.pick(("lw", "lw", "sw", "lb", "sd", "ld")), 3, 0, 20)
            if rng.below(4) == 0:
                b.dmtc0(20, "entryhi")
                b.word(TLBP)
                b.mfc0(4, "index")
    b.li32(1, 0x24000000)
    b.mtc0(1, "status")
    for i in range(32):
        b.li32(1, i)
        b.mtc0(1, "index")
        b.word(TLBR)
        for r in ("pagemask", "entrylo0", "entrylo1", "entryhi"):
            b.dmfc0(3, r)
    return finish(c, b)


# ---- CP1 cases ---------------------------------------------------------------

CP1_CORPUS = os.path.join(HERE, "..", "testdata", "ip",
                          "vr4300_cp1_corpus.txt")


def fp_op(fmt, fn, fd=0, fs=0, ft=0):
    """A COP1 operation: fmt 16 S, 17 D, 20 W, 21 L."""
    return 17 << 26 | fmt << 21 | ft << 16 | fs << 11 | fd << 6 | fn


def fp_values(rng, f):
    """An operand: the edges of the format, or random bits, or a number
    with a random fraction near one."""
    k = rng.below(10)
    frac = (1 << f.m) - 1
    if k < 4:
        return rng.pick([
            0, f.sign_bit, f.inf(False), f.inf(True),
            f.bias << f.m, f.bias << f.m | f.sign_bit,     # 1, -1
            1, frac, f.sign_bit | 1,                       # denormals
            1 << f.m, 1 << f.m | 1,                        # smallest normal
            f.inf(False) - 1, f.inf(True) - 1,             # largest
            f.nan, f.inf(False) | 1 << (f.m - 1),          # the two NaNs
            f.inf(True) | frac, f.inf(False) | 1,
            (f.bias + 1) << f.m | 1 << (f.m - 1),          # 3
            (f.bias - 1) << f.m, (f.bias + f.m) << f.m,    # 0.5, 2**m
            (f.bias + 31) << f.m, (f.bias + 53) << f.m,    # the int limits
            (f.bias + 63) << f.m | f.sign_bit,
        ])
    if k < 6:
        return rng.next() & (f.sign_bit << 1) - 1
    # Close to one, so that sums cancel and products round.
    e = f.bias + rng.below(5) - 2
    if k == 9:
        e = rng.pick([1, 2, f.exp_all - 1, f.bias + f.m, f.bias - f.m])
    low = rng.next() & frac
    if rng.below(3) == 0:
        low &= ~((1 << rng.below(f.m)) - 1)
    return rng.below(2) << (f.e + f.m) | e << f.m | low


def fp_tie(rng, f):
    """An operation and operands whose exact result is halfway between
    two neighbours — where the four rounding modes part, and where
    random operands almost never land. Returns (function, a, b)."""
    top = f.e + f.m
    frac = rng.next() & ((1 << f.m) - 1)
    e = f.bias + rng.below(9) - 4
    sign = rng.below(2) << top
    k = rng.below(4)
    if k == 0:
        # A sum or difference with exactly half a unit in the last place,
        # or three quarters of one for comparison.
        vb = (rng.below(2) << top | (e - f.m - 1) << f.m
              | rng.pick([0, 0, 1 << (f.m - 1)]))
        return rng.pick([0, 1]), sign | e << f.m | frac, vb
    if k == 1:
        # An integer and a half, to be made an integer.
        n = rng.below(20)
        frac = frac >> (f.m - n) << (f.m - n) | 1 << (f.m - n - 1)
        fn = rng.pick([8, 9, 10, 11, 12, 13, 14, 15, 36, 37])
        return fn, sign | (f.bias + n) << f.m | frac, 0
    if k == 2 and f is DOUBLE:
        # A double halfway between two singles.
        return 32, sign | e << f.m | frac >> 29 << 29 | 1 << 28, 0

    # A product of two odd integers that is one bit too long.
    def odd(bits):
        sig = 1 << (bits - 1) | rng.next() & ((1 << (bits - 1)) - 1) | 1
        return ((f.bias + bits - 1) << f.m
                | (sig - (1 << (bits - 1))) << (f.m - (bits - 1)))
    la, lb = (13, 12) if f is SINGLE else (27, 27)
    return 2, sign | odd(la), odd(lb)


def cp1_ops_case(index, seed, status, ops=96):
    """Random CP1 operations, each with operands and an FCSR of its own.
    After each, FCSR and the destination are moved to general registers,
    so every result is in the trace; an operation that faults goes
    through the handler, whose reads of Cause are in the trace too."""
    rng = Rng(seed)
    half = not status >> 26 & 1
    c = Case("cp1_%s_%03d" % ("half" if half else "ops", index),
             "random CP1 operations, Status %08x, seed %d" % (status, seed))
    c.fpu = True
    b = boot(c, status=status)
    b.li32(20, KSEG0 + DATA)
    data = []
    for i in range(ops):
        fmt = rng.pick([16, 16, 17, 17, 16, 17, 20, 21])
        if fmt >= 20:
            fn = rng.pick([32, 33, 32, 33, 0, 36])
            va = rng.pick([0, 1, M64, 0x7FFFFFFF, 0x80000000,
                           (1 << 55) - 1, 1 << 55, M64 - (1 << 55) + 1,
                           M64 - (1 << 55), (1 << 53) + 1, 0x01000001,
                           rng.next(), rng.next() >> 20,
                           sx32(rng.next())])
            vb = rng.next()
            if rng.below(3) == 0:
                # An integer one bit too long for a single, or for a
                # double: halfway.
                bits = 25 if fmt == 20 or rng.below(2) else 54
                va = 1 << (bits - 1) | rng.next() & ((1 << bits) - 1) | 1
                va = (va << rng.below(32 - bits) if fmt == 20 and bits == 25
                      else va)
                if rng.below(2):
                    va = -va & (M32 if fmt == 20 else M64)
                fn = 32 if bits == 25 else rng.pick([32, 33])
        else:
            f = SINGLE if fmt == 16 else DOUBLE
            fn = rng.pick([0, 1, 2, 3, 0, 1, 2, 3, 4, 5, 6, 7,
                           8, 9, 10, 11, 12, 13, 14, 15, 32, 33, 36, 37,
                           48 + rng.below(16), 48 + rng.below(16),
                           rng.below(64)])
            va = fp_values(rng, f)
            vb = fp_values(rng, f)
            if rng.below(4) == 0:
                vb = va ^ rng.pick([0, f.sign_bit, 1, f.sign_bit | 1])
            if rng.below(4) == 0:
                fn, va, vb = fp_tie(rng, f)
            # Above a single, what was there before: it must not matter.
            if fmt == 16 and rng.below(2):
                va |= (rng.next() << 32) & M64
        fs, ft, fd = rng.below(32), rng.below(32), rng.below(32)
        fcsr = rng.below(4) | rng.below(2) << 24 | rng.below(2) << 23
        if rng.below(3) == 0:
            fcsr |= rng.below(32) << 7
        if rng.below(3) == 0:
            fcsr |= rng.below(32) << 2
        data += [va >> 32, va & M32, vb >> 32, vb & M32]
        b.ld(1, 16 * i, 20)
        b.ld(2, 16 * i + 8, 20)
        b.word(cop(1, 5, 1, fs))           # DMTC1
        b.word(cop(1, 5, 2, ft))
        b.li32(3, fcsr)
        b.word(cop(1, 6, 3, 31))           # CTC1
        b.word(fp_op(fmt, fn, fd, fs, ft))
        # What follows decides Cause.CE when that faulted.
        if rng.below(2):
            b.word(cop(1, 2, 4, 31))       # CFC1
            b.word(cop(1, 1, 5, fd))       # DMFC1
        else:
            b.nop()
            b.word(cop(1, 1, 5, fd))
            b.word(cop(1, 2, 4, 31))
    c.put(DATA, data)
    return finish(c, b)


def cp1_directed():
    """What the random operations do not reach: the moves and the loads
    and stores in both register modes, the branches, an exception fired
    by writing FCSR, and CP1 switched off."""
    cases = []
    for name, status in (("cp1_moves_full", 0x24000000),
                         ("cp1_moves_half", 0x20000000)):
        c = Case(name, "MTC1, DMTC1, LWC1, LDC1 and their opposites on "
                       "every register, Status %08x" % status)
        c.fpu = True
        b = boot(c, status=status)
        b.li32(20, KSEG0 + DATA)
        data = []
        for r in range(32):
            data += [0x11110000 * (r % 15 + 1) | r, 0x0F0F0000 | r << 8 | r]
        c.put(DATA, data)
        for r in range(32):
            b.ld(1, 8 * r, 20)
            b.word(cop(1, 5, 1, r))        # DMTC1
        for r in range(32):
            b.word(cop(1, 1, 2, r))        # DMFC1
            b.word(cop(1, 0, 3, r))        # MFC1
        for r in range(0, 32, 3):
            b.li32(1, 0xA0B0C000 | r)
            b.word(cop(1, 4, 1, r))        # MTC1
            b.word(cop(1, 1, 2, r))
            b.word(cop(1, 1, 2, r ^ 1))
        for r in range(1, 32, 5):
            b.lwc1(r, 8 * r + 4, 20)
            b.word(cop(1, 1, 2, r))
            b.word(cop(1, 1, 2, r ^ 1))
            b.ldc1(r, 8 * (31 - r), 20)
            b.word(cop(1, 1, 2, r))
            b.word(cop(1, 1, 2, r ^ 1))
            b.swc1(r, 0x200 + 8 * r, 20)
            b.sdc1(r, 0x300 + 8 * r, 20)
        b.lwc1(3, 1, 20)                   # unaligned: address errors
        b.ldc1(3, 4, 20)
        b.swc1(3, 2, 20)
        b.sdc1(3, 4, 20)
        cases.append(finish(c, b))

    c = Case("cp1_branches", "BC1F, BC1T and their likely forms on both "
                             "values of the condition, with delay slots")
    c.fpu = True
    b = boot(c)
    n = 0
    for cond_bit in (0, 1):
        b.li32(3, cond_bit << 23)
        b.word(cop(1, 6, 3, 31))
        for kind in range(4):              # F, T, FL, TL
            n += 1
            lab = "t%d" % n
            b.fixups.append((len(b.words), "rel", lab))
            b.word(17 << 26 | 8 << 21 | kind << 16)
            b.addiu(5, 5, 1)               # the slot: skipped if nullified
            b.addiu(6, 6, 1)               # skipped if taken
            b.label(lab)
            b.addiu(7, 7, 1)
    cases.append(finish(c, b))

    c = Case("cp1_fcsr", "FCSR's write mask, an exception fired by "
                         "writing a cause with its enable, MOV keeping "
                         "the cause bits, and the other control registers")
    c.fpu = True
    b = boot(c)
    for v in (0, 0xFFFFFFFF, 0x0183F07F, 0x01000800):
        if v >> 12 & 0x3F & (v >> 7 & 0x1F | 0x20):
            v &= ~0x3F000                  # not one that fires, yet
        b.li32(3, v)
        b.word(cop(1, 6, 3, 31))
        b.word(cop(1, 2, 4, 31))
    b.word(cop(1, 2, 4, 0))                # FCR0
    b.li32(3, 0x123)
    b.word(cop(1, 6, 3, 0))                # ignored
    b.word(cop(1, 2, 4, 0))
    b.word(cop(1, 2, 4, 7))
    for cause, enable in ((16, 16), (1, 1), (4, 2), (32, 0), (8, 31)):
        b.li32(3, cause << 12 | enable << 7)
        b.word(cop(1, 6, 3, 31))           # fires when they meet
        b.word(cop(1, 2, 4, 31))
        b.word(cop(1, 6, 0, 31))
    b.li32(3, 0x1F << 12)                  # causes with nothing enabled
    b.word(cop(1, 6, 3, 31))
    b.word(fp_op(16, 6, 2, 4))             # MOV.S keeps them
    b.word(cop(1, 2, 4, 31))
    b.word(fp_op(17, 5, 2, 4))             # ABS.D clears them
    b.word(cop(1, 2, 4, 31))
    b.word(cop(1, 3, 4, 31))               # DCFC1: unimplemented
    b.word(cop(1, 7, 4, 31))               # DCTC1
    b.nop()
    b.word(cop(1, 3, 4, 31))               # and Cause.CE by what follows
    b.word(cop(2, 0, 4, 0))
    b.word(cop(1, 3, 4, 31))
    b.word(cop(1, 2, 4, 31))
    cases.append(finish(c, b))

    c = Case("cp1_tiny", "results at the edge of the smallest normal "
                         "number, in every rounding mode, flushed and not: "
                         "tininess is judged before rounding")
    c.fpu = True
    b = boot(c)
    b.li32(20, KSEG0 + DATA)
    data = []
    n = 0
    for f, fmt in ((SINGLE, 16), (DOUBLE, 17)):
        one = f.bias << f.m
        tiny = 1 << f.m                        # the smallest normal number
        below_one = one - 1                    # 1 - half a unit
        # (function, a, b): each exact result is within a unit of `tiny`.
        trials = [(3, tiny, one | 1),          # just below: rounds back up
                  (2, tiny, below_one),        # just below, by a product
                  (2, tiny | 1, below_one),    # a tie at the edge
                  # Below it by less than a quarter of a unit, so that it
                  # rounds up to it at any precision: the one place where
                  # "before rounding" and IEEE's "after rounding" differ.
                  (2, tiny | 1, one - 2),
                  (3, tiny, one),              # exactly it: not tiny
                  (2, tiny, one | 1),          # just above
                  (1, tiny | 1, tiny),         # exact and denormal
                  (2, tiny, (f.bias - 1) << f.m),      # half of it
                  (3, tiny, (f.bias + f.m + 2) << f.m)]  # far below
        for fn, va, vb in trials:
            for sign in (0, f.sign_bit):
                for fcsr in (0x01000000, 0x01000001, 0x01000002, 0x01000003,
                             0x00000000, 0x01000100, 0x01000080):
                    data += [(va | sign) >> 32, (va | sign) & M32,
                             vb >> 32, vb & M32]
                    b.ld(1, 16 * n, 20)
                    b.ld(2, 16 * n + 8, 20)
                    b.word(cop(1, 5, 1, 2))
                    b.word(cop(1, 5, 2, 4))
                    b.li32(3, fcsr)
                    b.word(cop(1, 6, 3, 31))
                    b.word(fp_op(fmt, fn, 6, 2, 4))
                    b.word(cop(1, 2, 4, 31))
                    b.word(cop(1, 1, 5, 6))
                    n += 1
    c.put(DATA, data)
    cases.append(finish(c, b))

    c = Case("cp1_unusable", "every kind of CP1 instruction with "
                             "Status.CU1 clear")
    c.fpu = True
    b = boot(c, status=0x04000000)
    b.li32(20, KSEG0 + DATA)
    for w in (cop(1, 0, 2, 0), cop(1, 5, 2, 0), cop(1, 6, 2, 31),
              fp_op(16, 0, 1, 2, 3), 17 << 26 | 8 << 21,
              enc("lwc1", 20, 2), enc("ldc1", 20, 2), enc("swc1", 20, 2),
              enc("sdc1", 20, 2)):
        b.word(w)
        b.nop()
    cases.append(finish(c, b))
    return cases


def cp1_cases(n_random=8, seed=1, ops=96):
    cases = cp1_directed()
    for i in range(n_random):
        status = 0x24000000 if i % 4 else 0x20000000
        cases.append(cp1_ops_case(i, seed * 5000 + i, status, ops))
    return cases


# ---- cache cases ---------------------------------------------------------------

CACHE_CORPUS = os.path.join(HERE, "..", "testdata", "ip",
                            "vr4300_cache_corpus.txt")
# The CACHE instruction's operations: the data cache's, then the
# instruction cache's.
D_IWBI, D_LOAD, D_STORE, D_CDE, D_HINV, D_HWBI, D_HWB = (
    0x01, 0x05, 0x09, 0x0D, 0x11, 0x15, 0x19)
I_IINV, I_LOAD, I_STORE, I_HINV, I_FILL, I_HWB = (
    0x00, 0x04, 0x08, 0x10, 0x14, 0x18)


def cache_directed():
    """What random programs do not reach, and above all the three rules
    that no test of n64-systemtest notices when they are broken, which
    therefore rest on the manual and on these cases: Create_Dirty_Exclusive
    making its line dirty, Hit_Write_Back making it clean, and Config.K0
    switching kseg0's cache off.

    Two lines of data that share an index, A and B, each reached cached
    through r20 and r22 and uncached through r21 and r23."""
    cases = []
    A = DATA + 0x100
    B = A + 0x2000

    def case(name, what):
        c = Case(name, what)
        b = boot(c)
        b.li32(20, KSEG0 + A)
        b.li32(21, KSEG1 + A)
        b.li32(22, KSEG0 + B)
        b.li32(23, KSEG1 + B)
        c.put(A, [0xA0A00000 + i for i in range(8)])
        c.put(B, [0xB0B00000 + i for i in range(8)])
        return c, b

    def put(b, value, off, base):
        b.li32(1, value)
        b.sw(1, off, base)

    c, b = case("cache_data", "a stale line, a store held in the cache, "
                "write-back by instruction and by eviction, a store that "
                "misses, and the two invalidates")
    put(b, 0x11111111, 0, 21)
    b.lw(2, 0, 20)                 # fills the line
    put(b, 0x22222222, 0, 21)
    b.lw(2, 0, 20)                 # stale
    b.cache(D_HINV, 0, 20)
    b.lw(2, 0, 20)                 # refilled
    put(b, 0x33333333, 0, 20)      # held
    b.lw(2, 0, 21)                 # memory has the old word
    b.cache(D_HWB, 0, 20)
    b.lw(2, 0, 21)                 # and now the new
    put(b, 0x44444444, 4, 20)      # dirty again
    b.lw(3, 0, 22)                 # the other line takes its place
    b.lw(2, 4, 21)                 # and it went to memory on the way out
    put(b, 0x55555555, 12, 21)
    put(b, 0x66666666, 8, 20)      # a store that misses loads the line
    b.lw(2, 12, 20)
    b.cache(D_HINV, 0, 20)         # the store is lost
    b.lw(2, 8, 20)
    b.lw(2, 8, 21)
    put(b, 0x77777777, 0, 20)
    b.cache(D_HWBI, 0, 20)
    b.lw(2, 0, 21)
    b.cache(D_LOAD, 0, 20)
    b.mfc0(2, "taglo")             # invalid, the frame kept
    b.sb(1, 5, 20)                 # the narrow stores and loads
    b.sh(1, 10, 20)
    b.lbu(2, 5, 20)
    b.lh(2, 10, 20)
    b.sd(1, 8, 20)
    b.ld(2, 8, 20)
    b.cache(D_IWBI, 0, 20)
    b.lw(2, 4, 21)
    b.ld(2, 8, 21)
    b.cache(D_HWB, 0, 22)          # a line that is not there: nothing
    b.cache(D_HWBI, 0x40, 20)
    b.cache(0x02, 0, 20)           # neither cache
    b.cache(0x1F, 0, 20)
    cases.append(finish(c, b))

    c, b = case("cache_dirty_exclusive", "Create_Dirty_Exclusive makes the "
                "line its address's and dirty without reading memory: "
                "written back, memory gets what the line held")
    b.lw(2, 0, 20)                 # A's line, clean
    b.cache(D_CDE, 0, 22)          # now B's, and dirty, holding A's words
    b.cache(D_LOAD, 0, 22)
    b.mfc0(2, "taglo")
    b.cache(D_HWB, 0, 22)
    b.lw(2, 0, 23)                 # A's word, at B
    b.lw(2, 12, 23)
    b.lw(2, 0, 20)                 # A's line again, clean
    b.cache(D_CDE, 4, 20)          # a hit: only made dirty
    put(b, 0xCDE0CDE0, 4, 21)
    b.cache(D_HWB, 0, 20)
    b.lw(2, 4, 21)                 # the cache's word is back in memory
    put(b, 0x0D170D17, 0, 22)      # B dirty
    b.cache(D_CDE, 0, 20)          # A takes the line: B is written first
    b.lw(2, 0, 23)
    cases.append(finish(c, b))

    c, b = case("cache_write_back_cleans", "Hit_Write_Back leaves the line "
                "clean: replaced afterwards, it is not written again")
    put(b, 0x0C1EA000, 0, 20)      # dirty
    b.cache(D_HWB, 0, 20)          # written, and clean
    b.lw(2, 0, 21)
    put(b, 0x99999999, 0, 21)      # memory moves on by itself
    b.lw(3, 0, 22)                 # the line is replaced
    b.lw(2, 0, 21)                 # and memory keeps what it had
    put(b, 0x0C1EA001, 0, 22)      # the same through the invalidate
    b.cache(D_HWBI, 0, 22)
    put(b, 0x88888888, 0, 23)
    b.lw(3, 0, 20)
    b.lw(2, 0, 23)
    cases.append(finish(c, b))

    c, b = case("cache_config_k0", "Config.K0 = 2 switches kseg0's cache "
                "off: a store reaches memory at once, and a line that was "
                "there is not looked at")
    b.lw(2, 0, 20)                 # A's line, cached
    put(b, 0x12121212, 0, 21)      # memory moves on
    b.li32(5, 0x7006E462)
    b.mtc0(5, "config")
    b.lw(2, 0, 20)                 # memory's word, not the line's
    put(b, 0xAAAAAAAA, 4, 20)
    b.lw(2, 4, 21)                 # there at once
    b.li32(5, 0x7006E463)
    b.mtc0(5, "config")
    b.lw(2, 0, 20)                 # the old line, stale as it was left
    b.lw(2, 4, 20)
    put(b, 0xBBBBBBBB, 8, 20)
    b.lw(2, 8, 21)                 # held in the cache again
    cases.append(finish(c, b))

    c, b = case("cache_tags", "Index_Store_Tag and Index_Load_Tag on both "
                "caches with every state, and the invalidates as TagLo "
                "shows them")
    b.li32(24, KSEG0 + 0x3000)     # an instruction line nothing runs from
    b.lw(2, 0, 20)                 # A's words in the line, to be seen moved
    for data in (True, False):
        base = 20 if data else 24
        for state in (2, 3, 0, 1, 3):
            b.li32(1, 0x00000900 | state << 6 | 0xF000003F)
            b.mtc0(1, "taglo")
            b.cache(D_STORE if data else I_STORE, 0, base)
            b.mtc0(0, "taglo")
            b.cache(D_LOAD if data else I_LOAD, 0, base)
            b.mfc0(2, "taglo")
        b.cache(D_HINV if data else I_HINV, 0, base)   # another frame: no hit
        b.cache(D_LOAD if data else I_LOAD, 0, base)
        b.mfc0(2, "taglo")
        b.cache(D_IWBI if data else I_IINV, 0, base)
        b.cache(D_LOAD if data else I_LOAD, 0, base)
        b.mfc0(2, "taglo")
    b.lw(2, 0x100, 21)             # where the dirty tag's line went: 0x9100
    b.li32(3, KSEG1 + 0x9100)
    b.lw(2, 0, 3)
    cases.append(finish(c, b))

    c, b = case("cache_instructions", "instructions run out of their cache: "
                "a patch in memory is not seen until the line is "
                "invalidated or filled, and Hit_Write_Back writes it")
    stub = 0x3000
    b.li32(24, KSEG1 + stub)
    b.li32(25, KSEG0 + stub)

    def patch(imm):
        put(b, enc("ori", 0, 2, imm=imm), 0, 24)

    def call():
        b.jalr(31, 25)
        b.nop()

    patch(0x1111)
    put(b, enc("jr", 31), 4, 24)
    put(b, 0, 8, 24)
    call()
    patch(0x2222)
    call()                         # stale
    b.cache(I_HINV, 0, 25)
    call()
    patch(0x3333)
    b.cache(I_FILL, 0, 25)
    call()
    patch(0x4444)
    b.cache(I_HWB, 0, 25)          # memory gets the line back
    b.lw(3, 0, 24)
    call()
    b.cache(I_LOAD, 0, 25)
    b.mfc0(3, "taglo")
    b.cache(I_IINV, 0, 25)
    b.cache(I_LOAD, 0, 25)
    b.mfc0(3, "taglo")
    patch(0x5555)
    call()
    cases.append(finish(c, b))
    # Reversed fetches out of the instruction cache, reversed loads and
    # stores through the data cache.
    cases.append(reverse_endian_case("cache_reverse_endian"))
    return cases


def cache_cases(n_random=10, seed=1, n_tlb=4):
    """The cache corpus: the directed cases, and the random programs of
    the integer corpus again from another seed, running out of the caches
    — where what is left in memory at the end is memory as it is, with
    whatever the data cache still holds not in it."""
    global CASES_CACHED
    CASES_CACHED = True
    try:
        cases = cache_directed()
        for i in range(n_random):
            c = random_case(i, seed * 7000 + i)
            c.name = "cache_" + c.name
            cases.append(c)
        for i in range(n_tlb):
            c = tlb_random_case(i, seed * 7000 + i)
            c.name = "cache_" + c.name
            cases.append(c)
    finally:
        CASES_CACHED = False
    return cases


def corpus_cases(n_random=24, seed=1, n_tlb=4):
    cases = directed()
    for i in range(n_random):
        cases.append(random_case(i, seed * 1000 + i))
    for i in range(n_tlb):
        cases.append(tlb_random_case(i, seed * 1000 + i))
    return cases


# ---- the corpus file ---------------------------------------------------------

def write_corpus(cases, path, trace=False):
    out = ["# The vr4300 corpus: what tools/vr4300_model.py says each of",
           "# these programs does. Generated; `vr4300_model.py gen` rewrites",
           "# it and tests/ip_vr4300.rs holds the RTL to it.",
           "#",
           "#   case NAME           a test, until `end`",
           "#   mem ADDR WORD...    words of physical memory before the run",
           "#   pin STEP IRQ NMI    the pins as they are from that step on",
           "#   steps N             steps to run",
           "#   hash H              FNV-1a over every step's event",
           "#   gpr R VALUE         a register that is not zero at the end",
           "#   hilo HI LO PC       HI, LO and the program counter",
           "#   out ADDR WORD...    every word the run wrote, as it ends",
           ""]
    if cases and cases[0].cache:
        out[0:3] = [
            "# The vr4300 cache corpus: what tools/vr4300_model.py says each",
            "# of these programs does on a processor with its two caches.",
            "# Generated; `vr4300_model.py gen --cache` rewrites it, and the",
            "# executor and the RTL are both held to it."]
        out[-1:] = [
            "#   cache               the case runs on a processor with caches;",
            "#                       `out` is then memory as it is, without",
            "#                       what the data cache still holds",
            ""]
    if cases and cases[0].fpu:
        out[0:3] = [
            "# The vr4300 CP1 corpus: what tools/vr4300_model.py says each",
            "# of these programs does on a processor with an FPU. Generated;",
            "# `vr4300_model.py gen --cp1` rewrites it, and",
            "# tests/n64_executor.rs holds the executor's CP1 to it."]
        out[-1:] = [
            "#   fpu                 the case runs on a processor with CP1",
            "#   fgr R VALUE         a CP1 register that is not zero at the end",
            "#   fcsr VALUE          FCSR at the end",
            ""]
    for c in cases:
        events = [] if trace else None
        cpu, h = c.run(trace=events)
        out.append("case %s" % c.name)
        out.append("# %s" % c.what)
        if c.fpu:
            out.append("fpu")
        if c.cache:
            out.append("cache")
        addrs = sorted(c.image)
        i = 0
        while i < len(addrs):
            j = i
            while (j + 1 < len(addrs) and addrs[j + 1] == addrs[j] + 4
                   and j - i < 7):
                j += 1
            out.append("mem %x %s" % (addrs[i], " ".join(
                "%x" % c.image[a] for a in addrs[i:j + 1])))
            i = j + 1
        for step in sorted(c.pins):
            out.append("pin %d %x %d" % (step, *c.pins[step]))
        out.append("steps %d" % c.steps)
        if events is not None:
            for ev in events:
                out.append("ev %s %x %d %x" % ev)
        out.append("hash %016x" % h)
        for r in range(1, 32):
            if cpu.gpr[r]:
                out.append("gpr %d %x" % (r, cpu.gpr[r]))
        out.append("hilo %x %x %x" % (cpu.hi, cpu.lo, cpu.pc))
        if c.fpu:
            for r in range(32):
                if cpu.fgr[r]:
                    out.append("fgr %d %x" % (r, cpu.fgr[r]))
            out.append("fcsr %x" % cpu.fcsr)
        addrs = sorted(cpu.written)
        i = 0
        while i < len(addrs):
            j = i
            while (j + 1 < len(addrs) and addrs[j + 1] == addrs[j] + 4
                   and j - i < 7):
                j += 1
            out.append("out %x %s" % (addrs[i], " ".join(
                "%x" % cpu.mem[a] for a in addrs[i:j + 1])))
            i = j + 1
        out.append("end")
        out.append("")
    with open(path, "w", newline="\n") as f:
        f.write("\n".join(out))


# ---------------------------------------------------------------------------
# Holding the model to something it did not write
# ---------------------------------------------------------------------------

def selftest():
    """Values real consoles return, as n64-systemtest's source states
    them (the test and the expected value are named in each line). These
    are transcribed by hand; `systemtest` reads far more of them out of a
    checkout mechanically."""
    def run(build, steps=400):
        c = Case("t", "")
        b = boot(c)
        build(b, c)
        finish(c, b)
        cpu, _ = c.run()
        return cpu

    checks = []

    def check(name, got, want):
        checks.append((name, got, want))

    def div(mn, x, y):
        def f(b, c):
            b.li64(1, x)
            b.li64(2, y)
            b.op(mn, 1, 2)
            b.mflo(3)
            b.mfhi(4)
        cpu = run(f)
        return cpu.gpr[3], cpu.gpr[4]

    for mn, x, y, q, r in [
        ("div", 0x01234567, 0, M64, 0x01234567),
        ("div", 0, 0, M64, 0),
        ("div", 0xFFFFFFFFF1234567, 0, 1, 0xFFFFFFFFF1234567),
        ("div", 0xFFFFFFFF80000000, M64, 0xFFFFFFFF80000000, 0),
        ("divu", 0x01234567, 0, M64, 0x01234567),
        ("divu", 0xFFFFFFFFF1234567, 0, M64, 0xFFFFFFFFF1234567),
        ("ddiv", 0x0123456789ABCDEF, 0, M64, 0x0123456789ABCDEF),
        ("ddiv", 0xF123456789ABCDEF, 0, 1, 0xF123456789ABCDEF),
        ("ddiv", 0x8000000000000000, M64, 0x8000000000000000, 0),
        ("ddivu", 0x0123456789ABCDEF, 0, M64, 0x0123456789ABCDEF),
        ("ddivu", 0xF123456789ABCDEF, 0, M64, 0xF123456789ABCDEF),
    ]:
        check("%s %x / %x" % (mn.upper(), x, y), div(mn, x, y), (q, r))

    def shift(mn, x, n):
        def f(b, c):
            b.li64(1, x)
            b.op(mn, 3, 1, n)
        return run(f).gpr[3]

    for mn, x, n, want in [
        ("sra", 0x0000000012345678, 4, 0x0000000001234567),
        ("sra", 0x0000000082345678, 0, 0xFFFFFFFF82345678),
        ("sra", 0x0123456789ABCDEF, 4, 0x00000000789ABCDE),
        ("sra", 0x00000008789ABCDE, 4, 0xFFFFFFFF8789ABCD),
        ("srl", 0x0123456789ABCDEF, 4, 0x00000000089ABCDE),
        ("srl", 0x00000008789ABCDE, 4, 0x000000000789ABCD),
        ("sll", 0x12345678789ABCDE, 4, 0xFFFFFFFF89ABCDE0),
        ("sra", 0x0123456789ABCDEF, 16, 0x00000000456789AB),  # n64brew
    ]:
        check("%s %x by %d" % (mn.upper(), x, n), shift(mn, x, n), want)

    # tlb64: LWL, LWR, LDL and LDR at every offset.
    def partial(mn, off):
        def f(b, c):
            c.put(DATA, [0xBADDECAF, 0x01234567])
            b.li32(20, KSEG0 + DATA)
            b.li64(4, 0xBEEF000001020304)
            b.op(mn, 4, off, 20)
        return run(f).gpr[4]

    want = {
        "lwl": [0xFFFFFFFFBADDECAF, 0xFFFFFFFFDDECAF04, 0xFFFFFFFFECAF0304,
                0xFFFFFFFFAF020304],
        "lwr": [0xBEEF0000010203BA, 0xBEEF00000102BADD, 0xBEEF000001BADDEC,
                0xFFFFFFFFBADDECAF],
        "ldl": [0xBADDECAF01234567, 0xDDECAF0123456704, 0xECAF012345670304,
                0xAF01234567020304, 0x0123456701020304, 0x2345670001020304,
                0x4567000001020304, 0x67EF000001020304],
        "ldr": [0xBEEF0000010203BA, 0xBEEF00000102BADD, 0xBEEF000001BADDEC,
                0xBEEF0000BADDECAF, 0xBEEF00BADDECAF01, 0xBEEFBADDECAF0123,
                0xBEBADDECAF012345, 0xBADDECAF01234567],
    }
    for mn, values in want.items():
        for off, v in enumerate(values):
            check("%s at offset %d" % (mn.upper(), off), partial(mn, off), v)

    # cop0: the write masks.
    def mask(reg, value, wide_write=True):
        def f(b, c):
            b.li64(1, value)
            (b.dmtc0 if wide_write else b.mtc0)(1, reg)
            b.dmfc0(3, reg)
        return run(f).gpr[3]

    check("Index (masking)", mask("index", M32, False) & M32, 0x8000003F)
    check("EntryLo0 (masking 64bit)", mask("entrylo0", M64), 0x3FFFFFFF)
    check("EntryHi (masking)", mask("entryhi", M64), 0xC00000FFFFFFE0FF)
    check("PageMask (masking)", mask("pagemask", M32, False) & M32, 0x1FFE000)
    check("Wired (masking)", mask("wired", M32, False), 63)
    check("Context (masking)", mask("context", M64), 0xFFFFFFFFFF800000)
    check("Context (sign extension)",
          mask("context", 0x8B000000, False), 0xFFFFFFFF8B000000)
    check("XContext (masking)", mask("xcontext", M64), 0xFFFFFFFE00000000)
    check("BadVAddr (readonly)", mask("badvaddr", M64), 0)
    check("ExceptPC (no masking)",
          mask("epc", 0xF765432189ABCDEF), 0xF765432189ABCDEF)
    check("LLAddr (32 bit)", mask("lladdr", 0xF765432189ABCDEF), 0x89ABCDEF)
    check("Config (masking)",
          mask("config", (CONFIG_RESET & 0x7F00800F) | 0x80F91B90, False)
          & M32, (CONFIG_RESET & 0x7F00800F) | 0x00066460)
    check("ProcessorRevisionID (masking)", mask("prid", M32, False), 0xB22)
    check("ParityError (masking)", mask("perr", M32, False), 0xFF)
    check("CacheError (masking)", mask("cacheerr", M32, False), 0)

    # Random (decrement), (masking) and (read early).
    def random_after(wired, nops):
        def f(b, c):
            b.li32(1, wired)
            b.mtc0(1, "wired")
            b.nop(2 + nops)
            b.mfc0(3, "random")
        return run(f).gpr[3]

    def simulate(cycles, wired):
        r = 31
        for _ in range(cycles):
            r = 31 if r == wired else (r - 1) & 63
        return r

    for wired in range(64):
        for cycles in (1, 16, 31, 100):
            check("Random (decrement) wired %d after %d" % (wired, cycles),
                  random_after(wired, cycles - 1), simulate(cycles, wired))

    def read_early(gap):
        def f(b, c):
            b.li32(1, 20)
            b.li32(2, 5)
            b.mtc0(1, "wired")
            b.nop(11)
            b.mfc0(3, "random")
            b.nop(2)
            b.mtc0(2, "wired")
            b.nop(gap)
            b.mfc0(4, "random")
        cpu = run(f)
        return cpu.gpr[3], cpu.gpr[4]

    check("Random (read early), at once", read_early(0), (21, 29))
    check("Random (read early), one later", read_early(1), (21, 31))

    # Exceptions: vector, Cause, Status, EPC.
    def exc(build, status=0x24000000):
        def f(b, c):
            build(b, c)
        c = Case("t", "")
        b = boot(c, status=status)
        f(b, c)
        finish(c, b)
        cpu = Cpu()
        cpu.mem = dict(c.image)
        # What the test ROM's clear_tlb leaves: nothing that can match.
        for i, e in enumerate(cpu.tlb):
            e["hi"] = KSEG0 + (i << 13)
        for _ in range(400):
            ev = cpu.step()
            if ev[0] == "T":
                return cpu, ev[1]
        raise AssertionError("no exception")

    def ov(b, c):
        b.li32(4, 0x7FFFFFFF)
        b.li32(5, 0x7FFFFFFF)
        b.add(2, 4, 5)
    cpu, at = exc(ov)
    check("ADD (overflow, positive) vector", cpu.pc, 0xFFFFFFFF80000180)
    check("ADD (overflow, positive) cause", cpu.cause_value(), 0x30)
    check("ADD (overflow, positive) status", cpu.status, 0x24000002)
    check("ADD (overflow, positive) epc", cpu.epc, at)

    def ov_delay(b, c):
        b.li32(4, 0x7FFFFFFF)
        b.bne(0, 0, "x")
        b.add(2, 4, 4)
        b.label("x")
    cpu, at = exc(ov_delay)
    check("ADD (overflow in delay, not taken) cause", cpu.cause_value(),
          0x80000030)
    check("ADD (overflow in delay, not taken) epc", cpu.epc, at - 4)

    def adel(b, c):
        b.li32(3, KSEG0 + DATA + 2)
        b.dmtc0(0, "context")
        b.dmtc0(0, "xcontext")
        b.lw(0, 0, 3)
    cpu, at = exc(adel)
    va = KSEG0 + DATA + 2
    check("Unaligned LW cause", cpu.cause_value(), 0x10)
    check("Unaligned LW badvaddr", cpu.badvaddr, va)
    check("Unaligned LW context", cpu.context, (va >> 13 & 0x7FFFF) << 4)
    check("Unaligned LW xcontext", cpu.xcontext,
          (va >> 62) << 31 | (va >> 13 & 0x7FFFFFF) << 4)

    def nosext(b, c):
        b.li64(2, 0x0000000080004000)
        b.lw(0, 0, 2)
    cpu, at = exc(nosext)
    check("LW with address not sign extended", cpu.cause_value(), 0x10)
    cpu, at = exc(nosext, status=0x240000E0)
    check("LW with address not sign extended (64 bit) cause",
          cpu.cause_value(), 0x8)
    check("LW with address not sign extended (64 bit) vector", cpu.pc,
          0xFFFFFFFF80000080)
    check("LW with address not sign extended (64 bit) status", cpu.status,
          0x240000E2)

    for miss, va in [
        (1, 0x0000000000000000), (0, 0x0000000000000001),
        (1, 0x000000000020FFF4), (1, 0x000000008020FFF4),
        (1, 0x000000800020FFF4), (1, 0x000000FF0020FFF4),
        (1, 0x000000FF80000004), (1, 0x000000FFFF000004),
        (0, 0x000000FFFFFFFFFB), (1, 0x000000FFFFFFFFFC),
        (0, 0x000001000020FFF4), (0, 0x000001000020FFF5),
        (1, 0x4000000000000000), (0, 0x4000000000000001),
        (1, 0x400000000020FFF4), (1, 0x400000008020FFF4),
        (1, 0x400000800020FFF4), (0, 0x400000FFFFFFFFFB),
        (1, 0x400000FFFFFFFFFC), (0, 0x400001000020FFF4),
        (1, 0xC000000000000000), (0, 0xC000000000000001),
        (1, 0xC00000000020FFF4), (1, 0xC00000008020FFF4),
        (1, 0xC00000800020FFF4), (1, 0xC00000FF00000004),
        (0, 0xC00000FF7FFFFFFB), (1, 0xC00000FF7FFFFFFC),
        (0, 0xC00000FF80000000), (0, 0xC00000FFF0000000),
        (0, 0xC00000FFF0000004), (0, 0xC00000FFF0000005),
        (0, 0xC00000FFFFFFFFF4), (0, 0xC00001000020FFF4),
    ]:
        def probe(b, c, va=va):
            b.dmtc0(0, "entryhi")
            b.li64(2, va)
            b.lw(0, 0, 2)
        cpu, at = exc(probe, status=0x240000E0)
        vpn = va >> 13 & 0x7FFFFFF
        r = va >> 62
        name = "LW TLB Miss or Address Exception (64 bit) %016x" % va
        check(name + " cause", cpu.cause_value(), 0x8 if miss else 0x10)
        check(name + " vector", cpu.pc,
              0xFFFFFFFF80000080 if miss else 0xFFFFFFFF80000180)
        check(name + " badvaddr", cpu.badvaddr, va)
        check(name + " context", cpu.context, (vpn & 0x7FFFF) << 4)
        check(name + " xcontext", cpu.xcontext, vpn << 4 | r << 31)
        check(name + " entryhi", cpu.entryhi, vpn << 13 | r << 62)

    # Privilege: memory accesses (kernel rows; the lower modes are in the
    # corpus's user_supervisor case).
    for name, wide, va, want in [
        ("k32_kuseg_map", 0, 0x0000000000001000, TLBL),
        ("k32_kseg0_c", 0, 0xFFFFFFFF80001000, None),
        ("k32_kseg1_d", 0, 0xFFFFFFFFA0001000, None),
        ("k32_ksseg_map", 0, 0xFFFFFFFFC0001000, TLBL),
        ("k32_kseg3_map", 0, 0xFFFFFFFFE0001000, TLBL),
        ("k64_xkuseg_gap", 1, 0x0000010000000000, ADEL),
        ("k64_xksseg_gap", 1, 0x4000010000000000, ADEL),
        ("k64_xkphys0_c32", 1, 0x8000000000001000, None),
        ("k64_xkphys0_gap", 1, 0x8000000100000000, ADEL),
        ("k64_xkphys3_c32", 1, 0x9800000000001000, None),
        ("k64_xkphys7_c32", 1, 0xB800000000001000, None),
        ("k64_xkphys7_gap", 1, 0xB800000100000000, ADEL),
        ("k64_xkseg_map", 1, 0xC000000000001000, TLBL),
        ("k64_xkseg_gap", 1, 0xC000010000000000, ADEL),
        ("k64_ckseg0_c", 1, 0xFFFFFFFF80001000, None),
        ("k64_ckseg1_d", 1, 0xFFFFFFFFA0001000, None),
        ("k64_ckseg2_map", 1, 0xFFFFFFFFC0001000, TLBL),
        ("k64_ckseg3_map", 1, 0xFFFFFFFFE0001000, TLBL),
    ]:
        def probe(b, c, va=va):
            b.li64(8, va)
            b.lb(9, 0, 8)
            b.syscall()
        cpu, at = exc(probe, status=0x240000E0 if wide else 0x24000000)
        check("Privilege: memory accesses " + name,
              cpu.cause_value() >> 2 & 31, SYS if want is None else want)

    # TLB: PageMask and the entry registers after TLBWI/TLBR.
    def tlbrw(mask, lo0, lo1, hi):
        def f(b, c):
            for r, v in (("pagemask", mask), ("entrylo0", lo0),
                         ("entrylo1", lo1)):
                b.li32(1, v)
                b.mtc0(1, r)
            b.li64(1, hi)
            b.dmtc0(1, "entryhi")
            b.mtc0(0, "index")
            b.word(TLBWI)
            b.li64(1, M64)
            for r in ("pagemask", "entrylo0", "entrylo1"):
                b.mtc0(1, r)
            b.dmtc0(1, "entryhi")
            b.word(TLBR)
            b.mfc0(3, "pagemask")
            b.mfc0(4, "entrylo0")
            b.mfc0(5, "entrylo1")
            b.dmfc0(6, "entryhi")
        cpu = run(f)
        return tuple(cpu.gpr[3:7])

    for m, want in [(0b0000000011, 0b0000000011), (0b0000000001, 0),
                    (0b0000000111, 0b0000000011), (0b0000000010, 0b11),
                    (0b0000000100, 0), (0b0000001000, 0b1100),
                    (0b110001101001, 0b110000111100), (0x017FC000 >> 13, 0xFFF)]:
        check("PageMask after TLBWI/TLBR %x" % m,
              tlbrw(m << 13, 0, 0, 0)[0], want << 13)
    F = 0x3FFFFFFF
    for mask, lo0, lo1, hi, want in [
        (0, F, 0, 0, (0x03FFFFFE, 0, 0)),
        (0, 0, F, 0, (0, 0x03FFFFFE, 0)),
        (0, F, F, 0xFFFFE0FF, (0x03FFFFFF, 0x03FFFFFF, 0xFFFFE0FF)),
        (0, F, F, 0xC00000FFFFFFE0FF,
         (0x03FFFFFF, 0x03FFFFFF, 0xC00000FFFFFFE0FF)),
        (0b11 << 13, F, F, 0xFFFFE0FF, (0x03FFFFFF, 0x03FFFFFF, 0xFFFF80FF)),
        (0b1111111111 << 13, F, F, 0xC00000FFFFFFE0FF,
         (0x03FFFFFF, 0x03FFFFFF, 0xC00000FFFF8000FF)),
        (0b1111111100 << 13, F, F, 0xFFFFE0FF,
         (0x03FFFFFF, 0x03FFFFFF, 0xFF8060FF)),
        (0b1111111001 << 13, F, F, 0xFFFFE0FF,
         (0x03FFFFFF, 0x03FFFFFF, 0xFF8060FF)),
    ]:
        check("EntryLo0/1/Hi after TLBWI/TLBR %x %x" % (mask, hi),
              tlbrw(mask, lo0, lo1, hi)[1:], want)

    # JAL in the delay slot of J links to the first jump's target + 4.
    def jal_in_slot(b, c):
        b.jal("zero")
        b.nop()
        b.label("zero")
        b.daddiu(25, 31, 0)
        b.j("one")
        b.jal("two")
        b.jal("four")
        b.jal("eight")
        b.nop(5)
        b.label("one")
        b.ori(3, 3, 1)
        b.nop(2)
        b.label("two")
        b.ori(3, 3, 2)
        b.nop(2)
        b.label("four")
        b.ori(3, 3, 4)
        b.nop(2)
        b.label("eight")
        b.ori(3, 3, 8)
        b.dsub(4, 31, 25)
    cpu = run(jal_in_slot)
    check("JAL: Within delay slot of J", (cpu.gpr[3], cpu.gpr[4]), (0xF, 44))

    # LL/SC.
    def llsc(b, c):
        c.put(DATA, [0x89ABCDEF])
        b.li32(20, KSEG0 + DATA)
        b.li32(5, 0x13579BDF)
        b.ll(3, 0, 20)
        b.mfc0(6, "lladdr")
        b.sc(5, 0, 20)
        b.lw(7, 0, 20)
    cpu = run(llsc)
    check("LL/SC", (cpu.gpr[3], cpu.gpr[6], cpu.gpr[5], cpu.gpr[7]),
          (0xFFFFFFFF89ABCDEF, DATA >> 4, 1, 0x13579BDF))

    # COP2's latch.
    def cop2(b, c):
        b.li32(1, 0x64000000)
        b.mtc0(1, "status")
        b.li64(2, 0x0123456789ABCDEF)
        b.word(cop(2, 4, 2, 5))
        b.word(cop(2, 0, 3, 5))
        b.word(cop(2, 1, 4, 5))
        b.word(cop(2, 0, 5, 31))
    cpu = run(cop2)
    check("MFC2/MTC2/DMFC2/DMTC2", tuple(cpu.gpr[3:6]),
          (0xFFFFFFFF89ABCDEF, 0x0123456789ABCDEF, 0xFFFFFFFF89ABCDEF))

    # Privilege: a program in a page mapped at 0x10000, entered in each
    # mode, as the test ROM does it. The first exception says how the
    # access or the instruction went.
    def lower(ksu, wide, build):
        prog = Asm(0x00010000)
        build(prog)
        prog.syscall()
        cpu = Cpu()
        cpu.load(0x00300000, prog.finish())
        for i, e in enumerate(cpu.tlb):
            e["hi"] = KSEG0 + (i << 13)
        cpu.tlb[9] = dict(mask=0, hi=0x00010000, g=1,
                          lo=[0x300 << 6 | 6, 0x300 << 6 | 6])
        cpu.status = 0x24000000 | ksu << 3 | (0xE0 if wide else 0)
        cpu.pc, cpu.npc = 0x00010000, 0x00010004
        for _ in range(40):
            if cpu.step()[0] == "T":
                return cpu.cause_value() >> 2 & 31, cpu.status & 0x18
        raise AssertionError("no exception")

    def load_addr(prog, r, v, wide):
        if wide:
            # The test ROM's own six-instruction sequence.
            prog.lui(r, v >> 48 & 0xFFFF)
            prog.ori(r, r, v >> 32 & 0xFFFF)
            prog.dsll32(r, r, 0)
            prog.lui(r + 2, v >> 16 & 0xFFFF)
            prog.ori(r + 2, r + 2, v & 0xFFFF)
            prog.or_(r, r, r + 2)
        else:
            prog.lui(r, v >> 16 & 0xFFFF)
            prog.ori(r, r, v & 0xFFFF)

    for name, ksu, wide, va, want in [
        ("s32_suseg_map", 1, 0, 0x0000000000001000, TLBL),
        ("s32_low_unused", 1, 0, 0xFFFFFFFF90001000, ADEL),
        ("s32_sseg_map", 1, 0, 0xFFFFFFFFC0001000, TLBL),
        ("s32_top_unused", 1, 0, 0xFFFFFFFFE0001000, ADEL),
        ("u32_useg_map", 2, 0, 0x0000000000001000, TLBL),
        ("u32_unused", 2, 0, 0xFFFFFFFF90001000, ADEL),
        ("k64_xkuseg_map", 0, 1, 0x0000000000001000, TLBL),
        ("k64_xksseg_map", 0, 1, 0x4000000000001000, TLBL),
        ("k64_xkphys1_gap", 0, 1, 0x8800000100000000, ADEL),
        ("k64_xkphys2_d32", 0, 1, 0x9000000000001000, SYS),
        ("k64_xkphys4_c32", 0, 1, 0xA000000000001000, SYS),
        ("k64_xkphys5_gap", 0, 1, 0xA800000100000000, ADEL),
        ("k64_xkphys6_c32", 0, 1, 0xB000000000001000, SYS),
        ("s64_xsuseg_map", 1, 1, 0x0000000000001000, TLBL),
        ("s64_xsuseg_gap", 1, 1, 0x0000010000000000, ADEL),
        ("s64_xsseg_map", 1, 1, 0x4000000000001000, TLBL),
        ("s64_xsseg_gap", 1, 1, 0x4000010000000000, ADEL),
        ("s64_csseg_map", 1, 1, 0xFFFFFFFFC0001000, TLBL),
        ("s64_top_unused", 1, 1, 0xFFFFFFFFE0001000, ADEL),
        ("u64_xuseg_map", 2, 1, 0x0000000000001000, TLBL),
        ("u64_xuseg_gap", 2, 1, 0x0000010000000000, ADEL),
    ]:
        def seg(prog, va=va, wide=wide):
            load_addr(prog, 8, va, wide)
            prog.lb(9, 0, 8)
        check("Privilege: memory accesses " + name, lower(ksu, wide, seg),
              (want, ksu << 3))

    check("Privilege: COP0 unusable in user mode",
          lower(2, 0, lambda prog: prog.mfc0(8, "status")), (CPU, 0x10))
    check("Privilege: COP0 unusable in supervisor mode",
          lower(1, 0, lambda prog: prog.mfc0(8, "status")), (CPU, 0x08))

    for mn, reserved, memory in [
        ("dadd", 1, 0), ("daddi", 1, 0), ("daddiu", 1, 0), ("daddu", 1, 0),
        ("ddiv", 1, 0), ("ddivu", 1, 0), ("div", 0, 0), ("divu", 0, 0),
        ("dmult", 1, 0), ("dmultu", 1, 0), ("dsll", 1, 0), ("dsllv", 1, 0),
        ("dsra", 1, 0), ("dsrav", 1, 0), ("dsrl", 1, 0), ("dsrlv", 1, 0),
        ("dsub", 1, 0), ("dsubu", 1, 0), ("ld", 1, 1), ("ldl", 1, 1),
        ("ldr", 1, 1), ("lld", 1, 1), ("scd", 1, 1), ("sd", 1, 1),
        ("sdl", 1, 1), ("sdr", 1, 1), ("mult", 0, 0), ("multu", 0, 0),
    ]:
        for ksu in (0, 1, 2):
            for wide in (0, 1):
                def one(prog, mn=mn, memory=memory, wide=wide):
                    if memory:
                        load_addr(prog, 8, 0x00010800, wide)
                        load_addr(prog, 9, 0x0123456789ABCDEF if wide
                                  else 0x89ABCDEF, wide)
                        prog.op(mn, 9, 0, 8)
                        return
                    load_addr(prog, 8, 0x0123456789ABCDEF if wide
                              else 0x89ABCDEF, wide)
                    load_addr(prog, 9, 0x123, wide)
                    shape = SHAPES[mn]
                    if shape == "rd,rs,rt":
                        prog.op(mn, 10, 8, 9)
                    elif shape == "rd,rt,sa":
                        prog.op(mn, 10, 9, 5)
                    elif shape == "rd,rt,rs":
                        prog.op(mn, 10, 9, 8)
                    elif shape == "rt,rs,imm":
                        prog.op(mn, 10, 8, 0x1234)
                    else:
                        prog.op(mn, 8, 9)
                want = RI if (not wide and ksu and reserved) else SYS
                check("Privilege: 64-bit instructions reserved in "
                      "non-kernel mode %s_%d_%d" % (mn, ksu, 64 if wide else 32),
                      lower(ksu, wide, one), (want, ksu << 3))

    bad = [(n, g, w) for n, g, w in checks if g != w]
    for n, g, w in bad:
        fmt = lambda v: ("(" + ", ".join("%x" % x for x in v) + ")"
                         if isinstance(v, tuple) else "%x" % v)
        print("FAIL %s: model %s, hardware %s" % (n, fmt(g), fmt(w)))
    print("selftest: %d checks against values measured on consoles, "
          "%d failed" % (len(checks), len(bad)))
    return not bad


# ---- n64-systemtest's arithmetic tests, read out of its source -----------------

def assemble_text(b, line):
    """One line of the assembly n64-systemtest's arithmetic tests use."""
    line = line.split("//")[0].strip()
    if not line or line.startswith("."):
        return
    m = re.match(r"(\w+)\s*(.*)", line)
    mn = m.group(1).lower()
    ops = [o.strip() for o in m.group(2).split(",") if o.strip()]
    if mn == "nop":
        return b.nop()

    def reg(t):
        assert t.startswith("$"), t
        return int(t[1:])

    def num(t):
        return int(t, 0)

    shape = SHAPES[mn]
    if shape == "rt,off(rs)":
        mm = re.match(r"(-?\w+)\s*\(\s*(\$\d+)\s*\)", ops[1])
        return b.op(mn, reg(ops[0]), num(mm.group(1)), reg(mm.group(2)))
    if mn in MULDIV and len(ops) == 3:
        ops = ops[1:]
    names = [n for n in shape.split(",") if n]
    args = []
    for n, t in zip(names, ops):
        args.append(num(t) if n in ("imm", "sa") else reg(t))
    b.op(mn, *args)


def systemtest(root):
    """Runs every test of n64-systemtest's `arithmetic/nemu_port.rs`
    through the model: each is a few instructions between loads and
    stores of named 64-bit variables, followed by the values the
    hardware leaves in them."""
    path = os.path.join(root, "src", "tests", "arithmetic", "nemu_port.rs")
    text = open(path).read()
    tests = re.split(r"\npub struct (\w+) \{\}", text)[1:]
    ran = failed = skipped = 0
    for name, body in zip(tests[0::2], tests[1::2]):
        asm = re.search(r'asm!\("(.*?)"\s*,(.*?)\);', body, re.S)
        if not asm:
            skipped += 1
            continue
        variables = dict((m.group(1), int(m.group(2).replace("_", ""), 0))
                         for m in re.finditer(
                             r"let (?:mut )?(\w+): u64 = (\w+);", body))
        binds = re.findall(r'in\("\$(\d+)"\) &(?:mut )?(\w+)', asm.group(2))
        expects = [(m.group(1), int(m.group(2).replace("_", ""), 0))
                   for m in re.finditer(
                       r"soft_assert_eq\((\w+), (\w+),", body)]
        try:
            c = Case(name, "")
            b = boot(c)
            slots = {}
            for i, (r, var) in enumerate(binds):
                slots[var] = DATA + 0x100 + 16 * i
                v = variables[var]
                c.put(slots[var], [v >> 32, v & M32])
                b.li32(int(r), KSEG0 + slots[var])
            for line in asm.group(1).split("\n"):
                assemble_text(b, line)
            finish(c, b)
        except (KeyError, AssertionError, AttributeError, ValueError):
            skipped += 1
            continue
        cpu, _ = c.run()
        ran += 1
        for var, want in expects:
            if var not in slots:
                continue
            got = cpu.rd64(slots[var])
            if got != want:
                failed += 1
                print("FAIL %s: %s is %x in the model, %x on hardware"
                      % (name, var, got, want))
    print("systemtest: %d tests of nemu_port.rs run through the model, "
          "%d could not be read, %d values disagreed"
          % (ran, skipped, failed))
    return failed == 0 and ran > 0


# ---- an implementation of MIPS III nobody here wrote ----------------------------

def qemu_run(case, qemu, wait):
    """Runs `case` on QEMU's R4000, as a black box, and returns its
    program counter, registers, HI, LO and data page — or None when the
    machine could not be run or read."""
    import struct
    import subprocess
    import tempfile
    import time
    # QEMU's board writes a word of its own at offset 0x10 of the ROM,
    # so the reset stub starts by branching past it.
    rom = [enc("beq", 0, 0, imm=5), 0, 0, 0, 0, 0]
    a = ROM
    while a in case.image:
        rom.append(case.image[a])
        a += 4
    top = max(k for k in case.image if k < 0x100000) + 4
    ram = [case.image.get(k, 0) for k in range(0, top, 4)]
    with tempfile.TemporaryDirectory() as d:
        with open(os.path.join(d, "rom.bin"), "wb") as f:
            f.write(struct.pack(">%dI" % len(rom), *rom))
        with open(os.path.join(d, "ram.bin"), "wb") as f:
            f.write(struct.pack(">%dI" % len(ram), *ram))
        try:
            p = subprocess.Popen(
                [qemu, "-M", "malta", "-cpu", "R4000", "-m", "64",
                 "-display", "none", "-serial", "none",
                 "-bios", os.path.join(d, "rom.bin"), "-device",
                 "loader,addr=0,file=%s,force-raw=on"
                 % os.path.join(d, "ram.bin"), "-monitor", "stdio"],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT, text=True)
        except OSError:
            return None
        time.sleep(wait)
        try:
            text, _ = p.communicate(
                "stop\ninfo registers\nxp /64wx 0x%x\nquit\n" % DATA,
                timeout=60)
        except subprocess.TimeoutExpired:
            p.kill()
            return None
    m = re.search(r"pc=0x(\w+) HI=0x(\w+) LO=0x(\w+)", text)
    if not m:
        return None
    gpr = [int(v, 16) for v in re.findall(
        r"(?:r0|at|v\d|a\d|t\d|s\d|k\d|gp|sp|ra) ([0-9a-f]{16})", text)]
    mem = []
    for line in re.findall(r"^[0-9a-f]{8}: (.*)$", text, re.M):
        mem += [int(v, 16) for v in line.split()]
    if len(gpr) != 32 or len(mem) != 64:
        return None
    return int(m.group(1), 16), gpr, int(m.group(2), 16), \
        int(m.group(3), 16), mem


def qemu_check(n, seed, qemu):
    """Random programs of the kind MIPS III fully defines, on the model
    and on QEMU's R4000: the registers, HI, LO and the data page have to
    end the same. QEMU is run, never read."""
    bad = ran = 0
    for i in range(n):
        case = random_case(i, seed * 1000 + i, portable=True)
        cpu, _ = case.run()
        got = None
        for wait in (0.3, 1.0, 3.0, 9.0):
            got = qemu_run(case, qemu, wait)
            if got is None:
                break
            if got[0] in (cpu.pc, cpu.pc ^ 4, cpu.pc - 4, cpu.pc + 4):
                break
        if got is None:
            print("qemu: `%s` did not run, or its monitor could not be "
                  "read" % qemu)
            return False
        ran += 1
        pc, gpr, hi, lo, mem = got
        diffs = []
        if pc not in (cpu.pc - 4, cpu.pc, cpu.pc + 4):
            diffs.append("pc %x, the model's %x" % (pc, cpu.pc))
        for r in range(1, 32):
            if gpr[r] != cpu.gpr[r]:
                diffs.append("r%d %x, the model's %x" % (r, gpr[r], cpu.gpr[r]))
        if hi != cpu.hi:
            diffs.append("HI %x, the model's %x" % (hi, cpu.hi))
        if lo != cpu.lo:
            diffs.append("LO %x, the model's %x" % (lo, cpu.lo))
        for k, v in enumerate(mem):
            if v != cpu.rd32(DATA + 4 * k):
                diffs.append("memory %x is %x, the model's %x"
                             % (DATA + 4 * k, v, cpu.rd32(DATA + 4 * k)))
        if diffs:
            bad += 1
            print("FAIL %s: QEMU has %s" % (case.name, "; ".join(diffs[:6])))
    print("qemu: %d random programs on the model and on QEMU's R4000, "
          "%d ended differently" % (ran, bad))
    return bad == 0 and ran == n


def main(argv):
    if len(argv) < 2:
        print(__doc__)
        return 2
    cmd = argv[1]

    def opt(name, default):
        if name in argv:
            return argv[argv.index(name) + 1]
        return default

    if cmd == "gen" and "--cache" in argv:
        cases = cache_cases(int(opt("--random", "10")),
                            int(opt("--seed", "1")),
                            int(opt("--tlb", "4")))
        path = opt("--out", CACHE_CORPUS)
        write_corpus(cases, path, trace="--trace" in argv)
        steps = sum(c.steps for c in cases)
        print("%d cases, %d steps -> %s" % (len(cases), steps, path))
        return 0
    if cmd == "gen" and "--cp1" in argv:
        # `--cached`: the same programs for a processor that has its
        # caches as well, where the fetch a floating-point exception
        # makes goes through the instruction cache.
        global CASES_CACHED
        CASES_CACHED = "--cached" in argv
        try:
            cases = cp1_cases(int(opt("--random", "8")),
                              int(opt("--seed", "1")),
                              int(opt("--ops", "96")))
        finally:
            CASES_CACHED = False
        path = opt("--out", CP1_CORPUS)
        write_corpus(cases, path, trace="--trace" in argv)
        steps = sum(c.steps for c in cases)
        print("%d cases, %d steps -> %s" % (len(cases), steps, path))
        return 0
    if cmd == "gen":
        cases = corpus_cases(int(opt("--random", "24")),
                             int(opt("--seed", "1")),
                             int(opt("--tlb", "4")))
        path = opt("--out", CORPUS)
        if "--fpu" in argv:
            # The same programs, for as many steps, on a processor that
            # has CP1.
            for c in cases:
                c.fpu = True
        write_corpus(cases, path, trace="--trace" in argv)
        steps = sum(c.steps for c in cases)
        print("%d cases, %d steps -> %s" % (len(cases), steps, path))
        return 0
    if cmd == "selftest":
        return 0 if selftest() else 1
    if cmd == "systemtest":
        return 0 if systemtest(argv[2]) else 1
    if cmd == "trace":
        for c in corpus_cases():
            if c.name == argv[2]:
                events = []
                c.run(trace=events)
                for i, ev in enumerate(events):
                    print("%5d %s %016x r%-2d %016x" % (i, *ev))
                return 0
        print("no case named", argv[2])
        return 1
    if cmd == "qemu":
        ok = qemu_check(int(opt("--cases", "40")), int(opt("--seed", "1")),
                        opt("--qemu", "qemu-system-mips64"))
        return 0 if ok else 1
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
