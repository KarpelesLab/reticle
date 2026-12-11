"""Programs for `tools/rv64imac_model.py` and the hardware to disagree about.

A generator of randomised programs with directed pieces in them, after
`tools/rv32imac_gen.py`. Every program is self-contained: it sets up an
M-mode and an S-mode trap handler, builds its page tables in memory with
stores, fills the registers, runs a few hundred random items and writes
the halt register. An item is anything from one ALU instruction to an
excursion into S or U mode under Sv39; `Gen.item` lists them.

The encoders in `Asm` are typed from the manual's format tables and
shared with neither decoder. A mistake here costs coverage, not
correctness: the program then contains some other instruction, and the
model and the hardware still have to agree about what that one does.

Programs are checked as they are made: the model must run each one to
its halt, so a program that hangs is a generator fault and is reported
as one.

THE MEMORY OF A PROGRAM (physical)

    0x0_0000  code: a jump to `start`, the M vector table at 0x40, the
              handlers, then the items. At most DATA.
    0x7_0000  DATA: 0x400 bytes of random data, `gp` at +0, `s0` at
              +0x100, `sp` at +0x200; the handlers' save areas above
    0x8_0000  the page tables: root, one level-1 table, one level-0
    0x9_0000  four test frames of 4 KiB (see `frame_words`)

THE ADDRESS SPACE UNDER Sv39 (built by `Gen.page_tables`)

    0x0000_0000 + PA          gigapage, S only: everything, identity
    0xffff_ffc0_0000_0000 + PA  gigapage, S only, global: a high alias
    0x4000_0000 + i * 0x1000  the eight test slots, i = 0..7, 4 KiB pages
                              whose PTEs each excursion rewrites
    0x4020_0000 + PA          megapage, U: what U mode runs and reads
    0x4040_0000               a misaligned megapage (ppn[0] = 1): faults
    0x4060_0000               megapage, U: the devices (PA 0x1000_0000)
    0x8000_0000               a misaligned gigapage: faults
    0xc000_0000               nothing: faults

THE HANDLERS (`Gen.prologue`). Both step over a trapped instruction,
reading its first half-word at `epc & 0xfffff` (every alias above is a
multiple of 1 MiB, so that is the physical address, which M reads
directly and S reads through the identity mapping) — except an illegal
instruction, whose length comes from `xtval`, and an instruction page
fault, which resumes at `ra`: the only fetches that fault are the
directed probes, which jump with `jalr ra`. An interrupt clears the
device's lines (and, in M, `mip`; in S, `sip.SSIP` and the interrupt's
own `sie` bit, since S cannot clear STIP or the software SEIP).

ECALL from S or U ends an excursion: M returns to the physical address
after it, in M mode. ECALL from U, when delegated, reaches the S handler,
which passes it on with an ECALL of its own (cause 9 is never
delegated) and finishes in M. ECALL is therefore never a random item in
S or U, and neither is a return instruction that would succeed.

Every write to a page-table entry is followed by SFENCE.VMA before any
access that could use it, so a hart that caches translations sees what
the model sees (the model caches none), and the test slots' PTEs are
read back in M after each excursion so that what the hart did to A and D
is in the trace.

A second platform, "spike" (`build(..., platform="spike")`), makes the
same programs for Spike's memory map, for `tools/rv64imac_spike.py`:
SPIKE_CLINT below says what changes. It never changes a "reticle"
program, so the committed corpus is the same with or without it.

Imported by `rv64imac_model.py` for its `gen` and `corpus` commands.
"""

import random

import rv64imac_model as model

M64 = model.M64
RAM = 0x10_0000
DATA = 0x7_0000
DATA_S0 = DATA + 0x100
DATA_SP = DATA + 0x200
SAVE_M = DATA + 0x400
SAVE_S = DATA + 0x440
DATA_WORDS = 0x400 // 4
PT_ROOT, PT_L1, PT_L0 = 0x8_0000, 0x8_1000, 0x8_2000
FRAMES = 0x9_0000
NFRAMES = 4
NSLOTS = 8
SLOT_VA = 0x4000_0000
U_ALIAS = 0x4020_0000
BAD_MEGA = 0x4040_0000
U_DEV = 0x4060_0000
BAD_GIGA = 0x8000_0000
NO_MAP = 0xC000_0000
HIGH = 0xFFFF_FFC0_0000_0000
DEV = model.DEV_BASE

# The Spike platform (`Gen(..., platform="spike")`, for
# tools/rv64imac_spike.py): the same memory at 0, but no device page.
# Interrupt lines are Spike's CLINT and PLIC. MSI is `msip`; MTI is
# `mtimecmp` set to 0 (raised: `mtime` is never below it) or to all ones
# (lowered: `mtime` never reaches it). MEI and SEI are the PLIC's two
# contexts for the hart, M (0) and S (1), with source 1 enabled in one
# or not: source 1 is the UART's interrupt, which the prologue makes
# permanently pending by asking for it whenever the transmitter is empty,
# as it always is. (Found by running Spike, `--dump-dts` and a program
# reading `mip`: the line follows the enable bit at once.) The halt is a
# store of 1 to `tohost`. The CLINT is megapage-aligned, so U_DEV maps it
# as it maps DEV; the PLIC is not reachable from U under Sv39.
SPIKE_CLINT = 0x0200_0000
SPIKE_MTIMECMP = 0x4000                 # its offset from the CLINT
SPIKE_PLIC = 0x0C00_0000
SPIKE_PLIC_ENABLE = 0x2000              # context 0's enables; context 1's at +0x80
SPIKE_UART_IER = 0x1000_0001
# `mtimecmp` set to SPIKE_ARM * n is a line armed for the next WFI that
# sleeps: Spike then runs `mtime` forward to it (measured: WFI with
# `mtimecmp` 3000 ahead retired with `mtime` exactly 3000), and no
# program runs long enough for `mtime` to get there otherwise.
SPIKE_ARM = 0x1_0000
SPIKE_TOHOST = 0xF_F000
SPIKE_ROM, SPIKE_ROM_END = 0x1000, 0x2000  # its boot ROM, not RAM

ZERO, RA, SP, GP, TP, S0, T6 = 0, 1, 2, 3, 4, 8, 31
FREE = [1, 5, 6, 7] + list(range(9, 31))
STRADDLE_RD = 30

# Trigger (type-2 mcontrol) tdata1 fields, for `Gen.i_trig` (N24).
TRIG_TYPE2 = 2 << 60
TRIG_LOAD, TRIG_STORE, TRIG_EXEC = 1, 1 << 1, 1 << 2
TRIG_U, TRIG_S, TRIG_M = 1 << 3, 1 << 4, 1 << 6
TRIG_SELECT = 1 << 19

# The committed corpus: name, kind, seed, configuration, A/D policy, items.
CORPUS = [
    ("full_mix_1", "mix", 1, "mac", "svade", 110),
    ("full_mix_2", "mix", 2, "mac", "svade", 110),
    ("full_wide", "wide", 3, "mac", "svade", 140),
    ("full_priv", "priv", 4, "mac", "svade", 90),
    ("full_flow", "flow", 5, "mac", "svade", 130),
    ("full_mem", "mem", 6, "mac", "svade", 130),
    ("full_vm_1", "vm", 113, "mac", "svade", 35),
    ("full_vm_2", "vm", 138, "mac", "svade", 35),
    ("full_vm_3", "vm", 149, "mac", "svade", 35),
    # The one program for unrestricted hardware A/D update (`hw`, A updated
    # on fetches too), which the core does not do: it keeps that path in
    # the corpus and the comparison skips it.
    ("full_vm_hw", "vm", 113, "mac", "hw", 35),
    # Svadu, the hardware-update path the core does implement (SVADU=1):
    # A/D updated under menvcfg.ADUE, a fetch's A too (N20).
    ("full_vm_svadu", "vm", 113, "mac", "svadu", 35),
    ("min_mix", "mix", 10, "", "svade", 100),
    ("mc_mix", "mix", 11, "mc", "svade", 130),
    ("za_vm", "vm", 12, "za", "svade", 30),
    # Page-table edits in S, with and without SFENCE.VMA: `Gen.i_tlb`.
    ("full_tlb_1", "tlb", 16, "mac", "svade", 30),
    ("full_tlb_2", "tlb", 17, "ma", "svade", 30),
    ("m_arith", "arith", 13, "m", "svade", 130),
    # Interrupts pending together, WFI that sleeps, the signed division
    # overflow: added 2026-12-10 (`Gen.i_prio`, `Gen.i_divov`).
    ("full_irq_1", "irq", 18, "mac", "svade", 90),
    ("full_irq_2", "irq", 19, "ma", "svade", 90),
    ("min_irq", "irq", 22, "", "svade", 90),
    # Platform bus errors / access faults (`Gen.i_accessfault`): compared
    # against the model record-for-record on the uncached builds only.
    ("full_af_1", "af", 23, "mac", "svade", 90),
    ("full_af_2", "af", 24, "mc", "svade", 90),
    # PMP (`Gen.i_pmp`, `pmp_setup`): built with PMP_REGIONS=16, locked
    # regions checked in M.
    ("full_pmp_1", "pmp", 25, "mac", "svade", 90),
    ("full_pmp_2", "pmp", 26, "mc", "svade", 90),
    # Sstc (`Gen.i_sstc`): built with EXT_SSTC=1, hardware STIP from
    # stimecmp vs time.
    ("full_sstc_1", "sstc", 27, "mac", "svade", 90),
    ("full_sstc_2", "sstc", 28, "mc", "svade", 90),
    # Triggers (`Gen.i_trig`): built with TRIGGERS=2, a type-2 mcontrol
    # breakpoint on an execute / load / store address or 64-bit store data.
    ("full_trig_1", "trig", 29, "mac", "svade", 90),
    ("full_trig_2", "trig", 30, "mc", "svade", 90),
    # Zkr (`Gen.i_zkr`): built with EXT_ZKR=1, `seed` and `mseccfg`, read
    # from the platform's deterministic stand-in source (N25).
    ("full_zkr_1", "zkr", 31, "mac", "svade", 90),
    ("full_zkr_2", "zkr", 32, "mc", "svade", 90),
    # Interrupted at random by the bench; see `Gen.prologue`.
    ("async_full", "async", 14, "mac", "svade", 160),
    ("async_min", "async", 15, "", "svade", 120),
]

ITEMS = ("alu", "mem", "branch", "loop", "jump", "csr", "atomic", "illegal", "env", "irq",
         "wfi", "smc", "fence", "md", "far", "wide", "excursion", "mprv", "counter", "status",
         "prio", "divov", "accessfault", "pmp", "sstc", "trig", "zkr")
WEIGHTS = {
    "mix": dict(alu=26, mem=14, branch=8, loop=3, jump=6, csr=6, atomic=6, illegal=4, env=2,
                irq=3, wfi=2, smc=2, fence=1, md=8, far=2, wide=10, excursion=4, mprv=2,
                counter=2, status=2),
    "wide": dict(alu=10, mem=8, branch=2, loop=2, jump=2, csr=1, atomic=6, illegal=3, env=0,
                 irq=0, wfi=0, smc=1, fence=0, md=14, far=1, wide=40, excursion=1, mprv=0,
                 counter=1, status=0),
    "priv": dict(alu=8, mem=4, branch=2, loop=1, jump=2, csr=18, atomic=2, illegal=8, env=6,
                 irq=10, wfi=6, smc=1, fence=1, md=1, far=1, wide=2, excursion=10, mprv=3,
                 counter=5, status=8),
    "flow": dict(alu=14, mem=6, branch=22, loop=8, jump=22, csr=1, atomic=1, illegal=2, env=1,
                 irq=3, wfi=1, smc=4, fence=2, md=4, far=7, wide=3, excursion=2, mprv=0,
                 counter=0, status=0),
    "mem": dict(alu=12, mem=40, branch=6, loop=4, jump=3, csr=1, atomic=18, illegal=1, env=1,
                irq=2, wfi=1, smc=3, fence=1, md=3, far=1, wide=8, excursion=3, mprv=3,
                counter=0, status=0),
    "vm": dict(alu=10, mem=8, branch=3, loop=2, jump=3, csr=3, atomic=4, illegal=2, env=1,
               irq=2, wfi=1, smc=1, fence=1, md=2, far=1, wide=3, excursion=30, mprv=8,
               counter=2, status=2),
    # Excursions into S under Sv39, mostly to edit the page tables: `Gen.i_tlb`.
    "tlb": dict(alu=6, mem=4, branch=2, loop=1, jump=2, csr=1, atomic=2, illegal=1, env=0,
                irq=1, wfi=0, smc=0, fence=1, md=1, far=0, wide=1, excursion=40, mprv=2,
                counter=0, status=0),
    "arith": dict(alu=30, mem=6, branch=4, loop=2, jump=2, csr=1, atomic=0, illegal=1, env=0,
                  irq=0, wfi=0, smc=0, fence=0, md=50, far=1, wide=20, excursion=0, mprv=0,
                  counter=0, status=0),
    # No LR/SC (a trap gives the reservation up), nothing that traps or
    # reads a CSR: what is left computes the same whenever it is
    # interrupted. M mode only.
    "async": dict(alu=30, mem=18, branch=10, loop=5, jump=10, csr=0, atomic=6, illegal=0,
                  env=0, irq=0, wfi=0, smc=2, fence=1, md=10, far=3, wide=10, excursion=0,
                  mprv=0, counter=0, status=0),
    # Interrupts pending together, WFI that sleeps, `time`, and the signed
    # division overflow: `Gen.i_prio`, `Gen.i_divov`. Added 2026-12-10 for
    # what the comparisons had not reached (tools/rv64imac_model.md).
    "irq": dict(alu=12, mem=4, branch=2, loop=1, jump=2, csr=2, atomic=1, illegal=2, env=1,
                irq=4, wfi=4, smc=0, fence=0, md=2, far=0, wide=2, excursion=4, mprv=0,
                counter=4, status=2, prio=24, divov=4),
    # Platform bus errors (access faults, N21): a fetch, a load, a store,
    # an AMO and LR/SC bus-erroring, plus the usual work around them. Its
    # own kind because an access fault is invisible through the optional
    # caches (they have no bus-error path), so these programs are compared
    # on the uncached builds only (ip_rv64imac.rs).
    "af": dict(alu=14, mem=12, branch=4, loop=2, jump=3, csr=2, atomic=6, illegal=1, env=1,
               irq=2, wfi=1, smc=1, fence=1, md=3, far=1, wide=4, excursion=3, mprv=2,
               counter=1, status=1, accessfault=36),
    # PMP (N22): locked regions checked in M mode. Built with PMP_REGIONS=16;
    # the prologue locks three NAPOT regions (a read/execute page, a
    # no-permission page, and a read/write/execute cover for the rest) and
    # `Gen.i_pmp` accesses the first two expecting the configured faults.
    # M mode only — the directed `pmp.S` covers S/U below-M-deny, TOR, NA4
    # and PTE-read denial, which the generator does not reach.
    "pmp": dict(alu=16, mem=12, branch=4, loop=2, jump=3, csr=3, atomic=6, illegal=2, env=2,
                irq=2, wfi=1, smc=1, fence=1, md=3, far=1, wide=4, counter=1, status=1, pmp=28),
    # Sstc (N23): built with EXT_SSTC=1. M mode, menvcfg.STCE set; `Gen.i_sstc`
    # drives `stimecmp` and TIME and reads the hardware STIP. No interrupt is
    # enabled (STIE off), so the hardware STIP is observed through mip but
    # never taken — the directed `sstc.S` covers the S timer interrupt.
    "sstc": dict(alu=16, mem=10, branch=4, loop=2, jump=3, csr=4, atomic=4, illegal=2, env=2,
                 smc=1, fence=1, md=3, far=1, wide=4, counter=4, status=2, sstc=24),
    # Triggers (N24): built with TRIGGERS=2. M mode; `Gen.i_trig` arms a
    # type-2 mcontrol trigger (execute, load or store address, or 64-bit
    # store data) and makes the matching access, which fires a breakpoint
    # (cause 3) the handler steps over, then disarms it. The directed
    # `trig.S` covers tselect/tinfo WARL and the action-1 gating.
    "trig": dict(alu=16, mem=12, branch=4, loop=2, jump=3, csr=3, atomic=4, illegal=2, env=2,
                 smc=1, fence=1, md=3, far=1, wide=4, counter=1, status=1, trig=28),
    # Zkr (N25): built with EXT_ZKR=1. `Gen.i_zkr` reads `seed` in every
    # legal form, back to back, and in the read-only forms that are illegal;
    # writes `mseccfg`; polls until ES16; puts an access where an interrupt
    # is taken on it, behind a taken branch and behind a trapping
    # instruction, none of which may consume; and, in the excursions into S
    # and U, reads `seed` with or without SSEED / USEED.
    "zkr": dict(alu=12, mem=6, branch=3, loop=2, jump=3, csr=3, atomic=2, illegal=2, env=1,
                smc=1, fence=1, md=2, far=1, wide=2, excursion=8, counter=1, status=1, zkr=30),
}
# Items an excursion's body may hold, in either mode.
IN_EXCURSION = ("alu", "mem", "branch", "loop", "jump", "csr", "atomic", "illegal", "env",
                "irq", "wfi", "smc", "fence", "md", "wide", "counter", "status", "divov",
                "zkr")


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


def reach(off, nbits):
    """`off` itself, or a generator fault if a `nbits`-bit signed field
    of a jump cannot hold it: the encoders would otherwise wrap it
    silently and the program would jump somewhere else."""
    if not -(1 << (nbits - 1)) <= off < (1 << (nbits - 1)):
        raise model.ModelError("a jump of %d does not fit %d bits" % (off, nbits))
    return off


def enc_b(f3, rs1, rs2, off):
    off = reach(off, 13) & 0x1FFF
    return ((off >> 12) << 31 | (off >> 5 & 0x3F) << 25 | rs2 << 20 | rs1 << 15 | f3 << 12
            | (off >> 1 & 0xF) << 8 | (off >> 11 & 1) << 7 | 0x63)


def enc_u(opcode, rd, imm20):
    return (imm20 & 0xFFFFF) << 12 | rd << 7 | opcode


def enc_j(rd, off):
    off = reach(off, 21) & 0x1FFFFF
    return ((off >> 20) << 31 | (off >> 1 & 0x3FF) << 21 | (off >> 11 & 1) << 20
            | (off >> 12 & 0xFF) << 12 | rd << 7 | 0x6F)


def b(value, hi, lo):
    return (value >> lo) & ((1 << (hi - lo + 1)) - 1)


def c_ci(f3, op, rd, imm6):
    return f3 << 13 | b(imm6, 5, 5) << 12 | rd << 7 | b(imm6, 4, 0) << 2 | op


def c_j(off):
    reach(off, 12)
    return (5 << 13 | b(off, 11, 11) << 12 | b(off, 4, 4) << 11 | b(off, 9, 8) << 9
            | b(off, 10, 10) << 8 | b(off, 6, 6) << 7 | b(off, 7, 7) << 6 | b(off, 3, 1) << 3
            | b(off, 5, 5) << 2 | 1)


def c_b(f3, rs1p, off):
    reach(off, 9)
    return (f3 << 13 | b(off, 8, 8) << 12 | b(off, 4, 3) << 10 | (rs1p - 8) << 7
            | b(off, 7, 6) << 5 | b(off, 2, 1) << 3 | b(off, 5, 5) << 2 | 1)


def c_lw(f3, rp, basep, off):
    """C.LW / C.SW: offset[5:3] in 12:10, [2] in 6, [6] in 5."""
    return (f3 << 13 | b(off, 5, 3) << 10 | (basep - 8) << 7 | b(off, 2, 2) << 6
            | b(off, 6, 6) << 5 | (rp - 8) << 2)


def c_ld(f3, rp, basep, off):
    """C.LD / C.SD: offset[5:3] in 12:10, [7:6] in 6:5."""
    return f3 << 13 | b(off, 5, 3) << 10 | (basep - 8) << 7 | b(off, 7, 6) << 5 | (rp - 8) << 2


F3_BRANCH = {"beq": 0, "bne": 1, "blt": 4, "bge": 5, "bltu": 6, "bgeu": 7}
F3_LOAD = {"lb": 0, "lh": 1, "lw": 2, "ld": 3, "lbu": 4, "lhu": 5, "lwu": 6}
F3_STORE = {"sb": 0, "sh": 1, "sw": 2, "sd": 3}
F3_IMM = {"addi": 0, "slti": 2, "sltiu": 3, "xori": 4, "ori": 6, "andi": 7}
REG = {"add": (0, 0), "sub": (0, 0x20), "sll": (1, 0), "slt": (2, 0), "sltu": (3, 0),
       "xor": (4, 0), "srl": (5, 0), "sra": (5, 0x20), "or": (6, 0), "and": (7, 0),
       "mul": (0, 1), "mulh": (1, 1), "mulhsu": (2, 1), "mulhu": (3, 1),
       "div": (4, 1), "divu": (5, 1), "rem": (6, 1), "remu": (7, 1)}
REG_W = {"addw": (0, 0), "subw": (0, 0x20), "sllw": (1, 0), "srlw": (5, 0), "sraw": (5, 0x20),
         "mulw": (0, 1), "divw": (4, 1), "divuw": (5, 1), "remw": (6, 1), "remuw": (7, 1)}
F5_AMO = {"lr": 2, "sc": 3, "swap": 1, "add": 0, "xor": 4, "and": 12, "or": 8,
          "min": 16, "max": 20, "minu": 24, "maxu": 28}
F3_CSR = {"csrrw": 1, "csrrs": 2, "csrrc": 3, "csrrwi": 5, "csrrsi": 6, "csrrci": 7}
C = model.CSR

PTE_V, PTE_R, PTE_W, PTE_X, PTE_U, PTE_G, PTE_A, PTE_D = (1 << n for n in range(8))
RWXAD = PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D

MRET, SRET, WFI, ECALL, EBREAK = 0x3020_0073, 0x1020_0073, 0x1050_0073, 0x73, 0x0010_0073


def pte(ppn, flags):
    return ppn << 10 | flags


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
        if name in REG_W:
            f3, f7 = REG_W[name]
            self.emit32(enc_r(0x3B, f3, f7, rd, rs1, rs2))
        else:
            f3, f7 = REG[name]
            self.emit32(enc_r(0x33, f3, f7, rd, rs1, rs2))

    def opi(self, name, rd, rs1, imm):
        if name in ("slli", "srli", "srai"):
            f3 = 1 if name == "slli" else 5
            self.emit32(enc_i(0x13, f3, rd, rs1, (0x400 if name == "srai" else 0) | (imm & 63)))
        elif name in ("slliw", "srliw", "sraiw"):
            f3 = 1 if name == "slliw" else 5
            self.emit32(enc_r(0x1B, f3, 0x20 if name == "sraiw" else 0, rd, rs1, imm & 31))
        elif name == "addiw":
            self.emit32(enc_i(0x1B, 0, rd, rs1, imm))
        else:
            self.emit32(enc_i(0x13, F3_IMM[name], rd, rs1, imm))

    def lui(self, rd, imm20):
        self.emit32(enc_u(0x37, rd, imm20))

    def auipc(self, rd, imm20):
        self.emit32(enc_u(0x17, rd, imm20))

    def li(self, rd, value):
        """Any 64-bit value, in at most eight instructions."""
        value = model.sx(value, 64)
        if -2048 <= value < 2048:
            self.opi("addi", rd, 0, value)
        elif -(1 << 31) <= value < (1 << 31):
            low = model.sx(value, 12)
            high = ((value - low) >> 12) & 0xFFFFF
            self.lui(rd, high)
            if low:
                self.opi("addiw", rd, rd, low)
        else:
            low = model.sx(value, 12)
            rest = (value - low) >> 12
            shift = 12
            while rest & 1 == 0 and shift < 40:
                rest >>= 1
                shift += 1
            self.li(rd, rest)
            self.opi("slli", rd, rd, shift)
            if low:
                self.opi("addi", rd, rd, low)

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

    def csrw(self, addr, rs):
        self.csr("csrrw", 0, addr, rs)

    def amo(self, name, rd, rs1, rs2, order=0, width="w"):
        f3 = 2 if width == "w" else 3
        self.emit32(enc_r(0x2F, f3, F5_AMO[name] << 2 | order, rd, rs1, rs2))

    def sfence(self, rs1=0, rs2=0):
        self.emit32(enc_r(0x73, 0, 0x09, 0, rs1, rs2))

    def la(self, rd, target, bias=0):
        """auipc + addi: the address of a label, plus `bias`."""
        def parts(pc, labels):
            off = labels[target] - pc + bias
            low = model.sx(off, 12)
            return (off - low) >> 12, low
        self.emit32(lambda pc, labels: enc_u(0x17, rd, parts(pc, labels)[0]))
        self.emit32(lambda pc, labels: enc_i(0x13, 0, rd, rd, parts(pc - 4, labels)[1]))

    def low20(self, rd):
        """rd & 0xfffff, the physical address of any code alias."""
        self.opi("slli", rd, rd, 44)
        self.opi("srli", rd, rd, 44)


def frame_words(rng, letters):
    """The initial contents of the test frames, by word index.

    With C: a half-word 0 at offset 0 (the defined illegal instruction
    alone, and the upper half of `addi x30, x0, 0` after a straddle), then
    C.JR ra; at 0xffe the lower half of that `addi`. Without C: `jalr x0,
    0(ra)` at offset 0. Random data in the rest of the first 0x100 bytes,
    which is where the probes reach, and zeros beyond, but for
    `jalr x0, 0(ra)` at 0xff8, which `Gen.i_tlb` returns through while
    the fetch runs ahead into the next page."""
    words = {}
    for f in range(NFRAMES):
        base = FRAMES + f * 0x1000
        for off in range(0, 0x100, 4):
            words[(base + off) // 4] = rng.getrandbits(32)
        words[(base + 0xFFC) // 4] = rng.getrandbits(32)
        words[(base + 0xFF8) // 4] = 0x0000_8067
        if "c" in letters:
            words[base // 4] = 0x8082 << 16 | 0x0000
            last = (base + 0xFFC) // 4
            words[last] = (STRADDLE_RD << 7 | 0x13) << 16 | words[last] & 0xFFFF
        else:
            words[base // 4] = 0x0000_8067
    return words


class Gen:
    def __init__(self, kind, seed, letters, ad, platform="reticle"):
        # "reticle" is the model's own platform; "spike" is the one
        # above. A Spike variant draws its choices as the program for the
        # model does until its first WFI item, which it must build
        # differently (`i_wfi`); from there on it is a program of its own.
        # "reticle" programs are unchanged by the option's existence.
        self.spike = platform == "spike"
        self.devbase = SPIKE_CLINT if self.spike else DEV
        self.rng = random.Random("rv64/%s/%d/%s/%s" % (kind, seed, letters, ad))
        # The `pmp` kind is built with sixteen PMP entries (the RTL core's
        # PMP_REGIONS=16); the `sstc` kind with Sstc (EXT_SSTC=1). Every other
        # kind has neither, so they are invisible.
        self.pmp_regions = 16 if kind == "pmp" else 0
        self.sstc = kind == "sstc"
        # The `trig` kind is built with two triggers (the RTL core's
        # TRIGGERS=2); every other kind has none, so they are invisible.
        self.triggers = 2 if kind == "trig" else 0
        # The `zkr` kind is built with Zkr (the RTL core's EXT_ZKR=1).
        self.zkr = kind == "zkr"
        self.cfg = model.Config(letters, ad=ad, pmp_regions=self.pmp_regions, sstc=self.sstc,
                                triggers=self.triggers, zkr=self.zkr)
        self.kind = kind
        self.weights = WEIGHTS[kind]
        self.asm = Asm()
        self.free = list(FREE)
        self.depth = 0
        # The mode items are emitted for, and what they may assume.
        self.mode = "M"
        self.sv39 = False
        self.alias = 0              # what code and data addresses are offset by
        self.dev = self.devbase     # the devices' address in this mode
        self.tw = self.tsr = self.tvm = False
        self.counteren = (0, 0)     # mcounteren, scounteren
        # An "async" program runs with interrupts enabled and never raises
        # one itself: the bench does, at cycles of its choosing, and the
        # instructions outside the handler must retire exactly as they do
        # when nothing interrupts them.
        self.quiet = kind == "async"
        # Spike: how many times `i_prio` has armed the timer (SPIKE_ARM).
        self.arms = 0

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

    CORNERS = [0, 1, 2, M64, 1 << 63, (1 << 63) - 1, 0x7FFF_FFFF, 0x8000_0000,
               0xFFFF_FFFF, 0xFFFF_FFFF_8000_0000, 0xFFFF_FFFF_7FFF_FFFF, 0x1_0000_0000,
               0x1_FFFF_FFFF, M64 - 1]

    def value(self):
        r = self.rng.random()
        if r < 0.25:
            return self.rng.choice(self.CORNERS)
        if r < 0.35:
            return self.rng.randint(0, 40)
        if r < 0.5:
            return model.sx32(self.rng.getrandbits(32))
        return self.rng.getrandbits(64)

    # -- the fixed parts --
    def page_tables(self):
        a = self.asm
        entries = [
            (PT_ROOT + 8 * 0, pte(0, RWXAD)),
            (PT_ROOT + 8 * 256, pte(0, RWXAD | PTE_G)),
            (PT_ROOT + 8 * 1, pte(PT_L1 >> 12, PTE_V)),
            (PT_ROOT + 8 * 2, pte(0x4_0200, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)),
            (PT_L1 + 8 * 0, pte(PT_L0 >> 12, PTE_V)),
            (PT_L1 + 8 * 1, pte(0, RWXAD | PTE_U)),
            (PT_L1 + 8 * 2, pte(1, PTE_V | PTE_R | PTE_W | PTE_U | PTE_A | PTE_D)),
            (PT_L1 + 8 * 3, pte(self.devbase >> 12, PTE_V | PTE_R | PTE_W | PTE_U | PTE_A | PTE_D)),
        ]
        for addr, value in entries:
            a.li(TP, addr)
            a.li(T6, value)
            a.store("sd", T6, TP, 0)

    def handler(self, level):
        """The trap handler of M (`level` "m") or S ("s"); see the module
        docstring."""
        a, cfg = self.asm, self.cfg
        x = {"m": dict(scratch=C["mscratch"], cause=C["mcause"], epc=C["mepc"], tval=C["mtval"]),
             "s": dict(scratch=C["sscratch"], cause=C["scause"], epc=C["sepc"],
                       tval=C["stval"])}[level]
        p = level + "_"
        a.label(p + "handler")
        a.csr("csrrw", 5, x["scratch"], 5)
        a.store("sd", 6, 5, 0)
        a.store("sd", 7, 5, 8)
        a.csr("csrrs", 6, x["cause"], 0)
        a.branch("blt", 6, 0, p + "irq")
        a.opi("addi", 7, 6, -12)
        a.branch("beq", 7, 0, p + "fetch")
        # An instruction access fault (cause 1) resumes at `ra` like an
        # instruction page fault: the directed fetch probes jump with
        # `jalr ra`, and the faulting instruction cannot be read.
        a.opi("addi", 7, 6, -1)
        a.branch("beq", 7, 0, p + "fetch")
        a.opi("addi", 7, 6, -8)
        a.branch("beq", 7, 0, p + "ecall")
        if level == "m":
            a.opi("addi", 7, 6, -9)
            a.branch("beq", 7, 0, p + "ecall")
        a.opi("addi", 7, 6, -2)
        a.branch("bne", 7, 0, p + "fetch_half")
        a.csr("csrrs", 7, x["tval"], 0)
        a.jal(0, p + "length")
        a.label(p + "fetch_half")
        a.csr("csrrs", 7, x["epc"], 0)
        a.low20(7)
        a.load("lhu", 7, 7, 0)
        a.label(p + "length")
        a.csr("csrrs", 6, x["epc"], 0)
        a.opi("andi", 7, 7, 3)
        a.opi("addi", 7, 7, -3)
        a.opi("addi", 6, 6, 2)
        a.branch("bne", 7, 0, p + "short")
        a.opi("addi", 6, 6, 2)
        a.label(p + "short")
        a.csrw(x["epc"], 6)
        a.jal(0, p + "out")
        a.label(p + "fetch")
        a.csrw(x["epc"], RA)
        a.jal(0, p + "out")
        a.label(p + "ecall")
        if level == "m":
            # The end of an excursion: on, in M, after the ECALL.
            a.csr("csrrs", 6, C["mepc"], 0)
        else:
            # ECALL from U, delegated: pass it to M, then go on in M.
            a.emit32(ECALL)
            a.csr("csrrs", 6, C["sepc"], 0)
        a.low20(6)
        a.opi("addi", 6, 6, 4)
        a.csrw(C["mepc"], 6)
        a.li(6, 0x1800)
        a.csr("csrrs", 0, C["mstatus"], 6)
        if level == "s":
            a.load("ld", 6, 5, 0)
            a.load("ld", 7, 5, 8)
            a.csr("csrrw", 5, C["sscratch"], 5)
            a.emit32(MRET)
        a.jal(0, p + "out")
        a.label(p + "irq")
        if not self.spike:
            a.lui(7, DEV >> 12)
            a.store("sd", 0, 7, 0x10)
        if level == "m":
            a.csrw(C["mip"], 0)
        else:
            a.opi("slli", 6, 6, 1)
            a.opi("srli", 6, 6, 1)
            a.opi("addi", 7, 0, 1)
            a.op("sll", 7, 7, 6)
            a.csr("csrrc", 0, C["sie"], 7)
            a.csr("csrrci", 0, C["sip"], 2)
        if self.spike:
            # The CLINT's and the PLIC's lines down, with the two
            # registers the handler has saved.
            a.lui(7, (SPIKE_PLIC + SPIKE_PLIC_ENABLE) >> 12)
            a.store("sw", 0, 7, 0)
            a.store("sw", 0, 7, 0x80)
            a.lui(7, SPIKE_CLINT >> 12)
            a.store("sw", 0, 7, 0)
            a.lui(7, (SPIKE_CLINT + SPIKE_MTIMECMP) >> 12)
            a.opi("addi", 6, 0, -1)
            a.store("sd", 6, 7, 0)
        a.label(p + "out")
        a.load("ld", 6, 5, 0)
        a.load("ld", 7, 5, 8)
        a.csr("csrrw", 5, x["scratch"], 5)
        a.emit32(MRET if level == "m" else SRET)
        del cfg

    def prologue(self):
        a = self.asm
        a.jal(0, "start")
        while a.pc < 0x40:
            a.emit32(0x0000_0013)
        # The vector tables of vectored mode: every cause to the handler.
        for level in ("m", "s"):
            a.label(level + "_vectors")
            for _ in range(16):
                a.jal(0, level + "_handler")
        self.handler("m")
        self.handler("s")
        if self.spike:
            # Spike's boot ROM is at [0x1000, 0x2000): nothing of the
            # program may be there.
            if a.pc > SPIKE_ROM:
                raise model.ModelError("the handlers run into Spike's boot ROM")
            a.skip(SPIKE_ROM_END - a.pc)

        a.label("start")
        if self.spike:
            # Spike's mtimecmp does not start at all ones.
            self.set_lines(0, SPIKE_CLINT)
            # The PLIC's source 1, the UART, at priority 1 over a
            # threshold of 0 in both contexts, and the UART asking for
            # its interrupt while its transmitter is empty: from here a
            # context's line is its enable bit (`set_lines`).
            a.li(TP, SPIKE_PLIC + 4)
            a.opi("addi", T6, 0, 1)
            a.store("sw", T6, TP, 0)
            for context in (0x20_0000, 0x20_1000):
                a.li(TP, SPIKE_PLIC + context)
                a.store("sw", 0, TP, 0)
            a.li(TP, SPIKE_UART_IER)
            a.opi("addi", T6, 0, 2)
            a.store("sb", T6, TP, 0)
            if self.cfg.ad == "hw":
                # Svadu: the hart updates A and D once menvcfg.ADUE is set.
                a.li(TP, 1 << 61)
                a.csr("csrrs", 0, C["menvcfg"], TP)
        if self.cfg.ad == "svadu":
            # Svadu on the model's own platform: enable hardware A/D update
            # for committed data accesses by setting menvcfg.ADUE.
            a.li(TP, 1 << 61)
            a.csr("csrrs", 0, C["menvcfg"], TP)
        a.li(TP, SAVE_M)
        a.csrw(C["mscratch"], TP)
        a.li(TP, SAVE_S)
        a.csrw(C["sscratch"], TP)
        for level, tvec in (("m", "mtvec"), ("s", "stvec")):
            if self.rng.random() < 0.5:
                a.la(TP, level + "_handler")
            else:
                a.la(TP, level + "_vectors", 1)
            a.csrw(C[tvec], TP)
        self.page_tables()
        if self.pmp_regions:
            self.pmp_setup()
        if self.sstc:
            # Enable Sstc for S (menvcfg.STCE) and allow stimecmp below M
            # (mcounteren.TM); `time` stays 0 until i_sstc sets it.
            a.li(TP, 1 << 63)
            a.csr("csrrs", 0, C["menvcfg"], TP)
            a.opi("addi", TP, 0, 2)
            a.csr("csrrs", 0, C["mcounteren"], TP)
        a.li(GP, DATA)
        a.li(S0, DATA_S0)
        a.li(SP, DATA_SP)
        for r in FREE:
            a.li(r, self.value())
        if self.quiet:
            a.li(TP, 0xA88)
            a.csrw(C["mie"], TP)
            a.csr("csrrsi", 0, C["mstatus"], 8)

    def epilogue(self):
        a = self.asm
        a.li(TP, model.ST_MPRV)
        a.csr("csrrc", 0, C["mstatus"], TP)
        if self.spike:
            a.li(TP, SPIKE_TOHOST)
            a.opi("addi", T6, 0, 1)
            a.store("sd", T6, TP, 0)
        else:
            a.lui(TP, DEV >> 12)
            a.store("sw", 0, TP, 0)
        a.label("spin")
        a.jal(0, "spin")

    # -- items --
    def item(self, simple=False):
        w = dict.fromkeys(ITEMS, 0)
        w.update(self.weights)
        if simple or self.depth > 1:
            for key in ("loop", "smc", "irq", "wfi", "jump", "far", "excursion", "mprv", "prio",
                        "accessfault", "pmp", "sstc", "trig"):
                w[key] = 0
        if self.mode != "M":
            for key in ITEMS:
                if key not in IN_EXCURSION:
                    w[key] = 0
            w["probe"] = (30 if self.kind == "vm" else 12) if self.sv39 else 0
            w["tlb"] = {"vm": 6, "tlb": 40}.get(self.kind, 0) if (
                self.sv39 and self.mode == "S" and not self.tvm and not simple
                and self.depth <= 1) else 0
            w["sfence"] = 3
            w["xret"] = 2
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
            a.opi(rng.choice(["slli", "srli", "srai"]), self.rd(), self.src(), rng.randint(0, 63))
        elif r < 0.95:
            a.lui(self.rd(), rng.getrandbits(20))
        else:
            a.auipc(self.rd(), rng.getrandbits(20))

    def c_alu(self):
        a, rng = self.asm, self.rng
        kind = rng.randrange(13)
        imm6 = rng.randint(-32, 31)
        if kind == 0:        # C.ADDI (C.NOP with rd = x0)
            a.emit16(c_ci(0, 1, self.rd(), imm6))
        elif kind == 1:      # C.LI
            a.emit16(c_ci(2, 1, self.rd(), imm6))
        elif kind == 2:      # C.LUI, never x2 and never zero
            a.emit16(c_ci(3, 1, self.rd(), imm6 or 1))
        elif kind == 3:      # C.SRLI, C.SRAI (six-bit amounts), C.ANDI
            sub = rng.randrange(3)
            rd = self.creg()
            imm = rng.randint(0, 63) if sub < 2 else imm6
            a.emit16(4 << 13 | b(imm, 5, 5) << 12 | sub << 10 | (rd - 8) << 7
                     | b(imm, 4, 0) << 2 | 1)
        elif kind == 4:      # C.SUB, C.XOR, C.OR, C.AND, C.SUBW, C.ADDW
            rd, rs2 = self.creg(), rng.randint(8, 15)
            if rng.random() < 0.6:
                a.emit16(4 << 13 | 3 << 10 | (rd - 8) << 7 | rng.randrange(4) << 5 | (rs2 - 8) << 2 | 1)
            else:
                a.emit16(4 << 13 | 1 << 12 | 3 << 10 | (rd - 8) << 7 | rng.randrange(2) << 5
                         | (rs2 - 8) << 2 | 1)
        elif kind == 5:      # C.SLLI, six-bit amounts
            a.emit16(c_ci(0, 2, self.rd(), rng.randint(0, 63)))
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
        elif kind in (10, 11):  # C.ADDIW, zero included (sext.w)
            rd = self.reg()
            a.emit16(c_ci(1, 1, rd, 0 if rng.random() < 0.25 else imm6))
        else:
            a.emit16(0x0001)

    def i_md(self):
        a, rng = self.asm, self.rng
        wide = rng.random() < 0.4
        names = ["mulw", "divw", "divuw", "remw", "remuw"] if wide else list(REG)[10:]
        if not self.cfg.mul:
            a.op(rng.choice(names), self.rd(), self.src(), self.src())    # illegal here
            return
        name = rng.choice(names)
        if rng.random() < 0.45:
            # The corners: division by zero with each sign of dividend,
            # the one signed overflow, the extremes of a product. For the
            # W forms the upper halves are garbage that must be ignored,
            # and a divisor whose low half is zero divides by zero.
            x, y = self.reg(), self.reg()
            if wide:
                up = lambda: rng.getrandbits(32) << 32          # noqa: E731
                corner = [0, 1, 0xFFFF_FFFF, 0x8000_0000, 0x7FFF_FFFF, rng.getrandbits(32)]
                pairs = [(up() | rng.choice(corner), up()), (up() | 0x8000_0000, up() | 0xFFFF_FFFF),
                         (up() | rng.choice(corner), up() | rng.choice(corner))]
            else:
                corner = [0, 1, M64, 1 << 63, (1 << 63) - 1, rng.getrandbits(64),
                          1 << 63 | rng.getrandbits(63), 0xFFFF_FFFF, 0x8000_0000]
                pairs = [(rng.choice(corner), 0), (1 << 63, M64),
                         (rng.choice(corner), rng.choice(corner))]
            p, q = rng.choice(pairs)
            a.li(x, p)
            a.li(y, q)
            a.op(name, self.rd(), x, y)
            if rng.random() < 0.5:
                a.op(rng.choice(names), self.rd(), x, y)
        else:
            a.op(name, self.rd(), self.src(), self.src())

    def i_wide(self):
        """The RV64-only forms, directed."""
        a, rng = self.asm, self.rng
        r = rng.random()
        if r < 0.25:         # *W register ops; shift amounts with bit 5 set
            name = rng.choice(["addw", "subw", "sllw", "srlw", "sraw"])
            x, y = self.reg(), self.reg()
            if rng.random() < 0.5:
                a.li(x, rng.choice(self.CORNERS) ^ (rng.getrandbits(32) << 32 if rng.random() < 0.5 else 0))
                a.li(y, rng.choice([31, 32, 33, 63, 0x7FFF_FFFF, 0x8000_0000, rng.getrandbits(64)]))
            a.op(name, self.rd(), x, y)
        elif r < 0.45:       # *W immediates
            name = rng.choice(["addiw", "slliw", "srliw", "sraiw"])
            imm = self.imm12() if name == "addiw" else rng.choice([0, 1, 31, rng.randint(0, 31)])
            a.opi(name, self.rd(), self.src(), imm)
        elif r < 0.6:        # 64-bit shifts by 32..63
            name = rng.choice(["slli", "srli", "srai", "sll", "srl", "sra"])
            if name.endswith("i"):
                a.opi(name, self.rd(), self.src(), rng.randint(32, 63))
            else:
                y = self.reg()
                a.li(y, rng.choice([32, 63, 64, 127, rng.getrandbits(64)]))
                a.op(name, self.rd(), self.src(), y)
        elif r < 0.7:        # a 64-bit constant, and LUI with bit 31 set
            if rng.random() < 0.5:
                a.li(self.reg(), rng.getrandbits(64))
            else:
                a.lui(self.rd(), 0x80000 | rng.getrandbits(19))
        elif r < 0.85:       # LD, SD, LWU, with odd offsets now and then
            base = rng.choice([GP, S0, SP])
            odd = rng.random() < 0.1 and not self.quiet
            name = rng.choice(["ld", "sd", "lwu", "lwu", "ld"])
            size = 4 if name == "lwu" else 8
            off = rng.randrange(0, 0x100)
            off = off if odd else off & ~(size - 1)
            if name == "sd":
                a.store("sd", self.src(), base, off)
            else:
                a.load(name, self.rd(), base, off)
        elif self.cfg.c:     # C.LD, C.SD, C.LDSP, C.SDSP
            kind = rng.randrange(4)
            if kind == 0:
                a.emit16(c_ld(3, self.creg(), S0, rng.randrange(0, 0x100, 8)))
            elif kind == 1:
                a.emit16(c_ld(7, rng.randint(8, 15), S0, rng.randrange(0, 0x100, 8)))
            elif kind == 2:
                off = rng.randrange(0, 0x200, 8)
                a.emit16(3 << 13 | b(off, 5, 5) << 12 | self.reg() << 7 | b(off, 4, 3) << 5
                         | b(off, 8, 6) << 2 | 2)
            else:
                off = rng.randrange(0, 0x200, 8)
                a.emit16(7 << 13 | b(off, 5, 3) << 10 | b(off, 8, 6) << 7 | self.src() << 2 | 2)
        else:
            a.opi("addiw", self.rd(), self.src(), 0)                  # sext.w

    def i_mem(self):
        a, rng = self.asm, self.rng
        if self.cfg.c and rng.random() < 0.35:
            kind = rng.randrange(4)
            if kind == 0:    # C.LW
                a.emit16(c_lw(2, self.creg(), S0, rng.randrange(0, 0x80, 4)))
            elif kind == 1:  # C.SW
                a.emit16(c_lw(6, rng.randint(8, 15), S0, rng.randrange(0, 0x80, 4)))
            elif kind == 2:  # C.LWSP
                off = rng.randrange(0, 0x100, 4)
                a.emit16(2 << 13 | b(off, 5, 5) << 12 | self.reg() << 7 | b(off, 4, 2) << 4
                         | b(off, 7, 6) << 2 | 2)
            else:            # C.SWSP
                off = rng.randrange(0, 0x100, 4)
                a.emit16(6 << 13 | b(off, 5, 2) << 9 | b(off, 7, 6) << 7 | self.src() << 2 | 2)
            return
        base = rng.choice([GP, S0, SP])
        off = rng.randrange(0, 0x100)
        odd = rng.random() < 0.08 and not self.quiet
        if rng.random() < 0.5:
            name = rng.choice(list(F3_LOAD))
            size = model.LOADS[name][0]
            a.load(name, self.rd(), base, off if odd else off & ~(size - 1))
        else:
            name = rng.choice(list(F3_STORE))
            size = model.STORES[name]
            a.store(name, self.src(), base, off if odd else off & ~(size - 1))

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
        # Not ra, which a fetch probe links into, nor the register the
        # test frames' straddling instruction writes.
        counter = self.rng.choice([r for r in self.free if r not in (RA, STRADDLE_RD)])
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
        elif kind == 3:      # C.J
            a.emit16(lambda pc, labels: c_j(labels[target] - pc))
        else:                # C.JR, C.JALR
            a.la(TP, target, rng.choice([0, 1]))
            a.emit16(4 << 13 | (kind - 4) << 12 | TP << 7 | 2)
        for _ in range(rng.randint(0, 2)):
            a.opi("addi", self.reg(), 0, rng.randint(1, 99))
        a.label(target)

    def i_far(self):
        """There and back across a gap, so that the high offset bits of
        each jump format are something other than sign extension."""
        a, rng = self.asm, self.rng
        styles = ["jal", "jal", "branch"] + (["cj", "cj", "cb"] if self.cfg.c else [])
        style = rng.choice(styles)
        # The gap, short of each format's reach by room for the body
        # between the two jumps (none in the compressed styles).
        gap = {"jal": rng.randrange(2100, 9000, 4), "branch": rng.randrange(300, 3400, 4),
               "cj": rng.randrange(260, 1900, 2), "cb": rng.randrange(60, 230, 2)}[style]
        if not self.cfg.c:
            gap &= ~3
        if a.pc + gap + 0x4000 > DATA:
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
                a.emit16(lambda pc, labels: c_j(labels[target] - pc))
            else:
                a.emit16(lambda pc, labels: c_b(7, S0, labels[target] - pc))   # s0 is never zero

        go(there)
        a.label(back)
        self.body(rng.randint(0, 2) if style in ("jal", "branch") else 0)
        a.jal(0, done)
        a.skip(gap)
        a.label(there)
        go(back)
        a.label(done)

    # CSRs by what a random item may do with them. Owned registers (the
    # handlers', the page tables', the excursions') are only ever read.
    CSR_RW = [C[n] for n in ("mie", "mepc", "mcause", "mtval", "mip", "minstret", "sstatus",
                             "sie", "sip", "sepc", "scause", "stval", "senvcfg", "menvcfg")]
    CSR_READ = [C[n] for n in ("mstatus", "misa", "medeleg", "mideleg", "mtvec", "mscratch",
                               "mcounteren", "stvec", "sscratch", "scounteren", "satp",
                               "mvendorid", "marchid", "mimpid", "mhartid", "mconfigptr",
                               "mcountinhibit", "instret")] + [0xB03, 0xB1F, 0x323, 0x33F, 0xC03]
    CSR_ABSENT = [0x310, 0xB80, 0xC80, 0xC82, 0x3A0, 0x3B0, 0x7A0, 0x7B0, 0x000, 0x001, 0x003,
                  0x015, 0x200, 0x600, 0x5A8, 0xFFF, 0x10C, 0x30C]

    def i_csr(self):
        a, rng = self.asm, self.rng
        r = rng.random()
        if r < 0.35:
            addr = rng.choice(self.CSR_READ)
            a.csr(rng.choice(["csrrs", "csrrc", "csrrsi", "csrrci"]), self.rd(), addr, 0)
            return
        if r < 0.45:
            addr = rng.choice(self.CSR_ABSENT)
        elif r < 0.5:
            addr = rng.getrandbits(12)
            if addr in self.CSR_READ or addr in (C["mstatus"], C["mcycle"], C["cycle"],
                                                 C["satp"]) or addr not in self.CSR_RW:
                addr = rng.choice(self.CSR_ABSENT)
        else:
            addr = rng.choice(self.CSR_RW)
        name = rng.choice(list(F3_CSR))
        src = rng.randint(0, 31) if name.endswith("i") else self.src()
        if self.spike and addr in (0x5A8, 0x7A0):
            # Spike has `scontext` and `tselect` (Sdtrig) even with no
            # triggers; the model has neither (C7).
            addr = 0xFFF
        a.csr(name, self.rd(), addr, src)

    def i_status(self):
        """Fields of mstatus / sstatus set and cleared by known masks:
        MPP's reserved value, SPP, the interrupt enables, SUM, MXR, and in
        M the trap-virtualisation bits (which only matter in S)."""
        a, rng = self.asm, self.rng
        if self.mode == "M":
            mask = rng.choice([0x1000, 0x800, 0x1800, 0x100, 0x2, 0x22, 0x80, 1 << 18, 1 << 19,
                               1 << 20 | 1 << 21 | 1 << 22, 3 << 32, 1 << 63, 0x6000])
            a.li(TP, mask)
            a.csr(rng.choice(["csrrs", "csrrc", "csrrc"]), self.rd(), C["mstatus"], TP)
        else:
            a.li(TP, rng.choice([0x2, 0x20, 0x100, 1 << 18, 1 << 19, 3 << 32]))
            a.csr(rng.choice(["csrrs", "csrrc"]), self.rd(), C["sstatus"], TP)

    def i_counter(self):
        """`time` after the program sets it, and `instret`, in modes where
        they may or may not be visible. `cycle` only where it traps."""
        a, rng = self.asm, self.rng
        value = rng.getrandbits(64 if self.mode == "M" else 40)
        if self.spike:
            pass                # Spike's time runs on its own: see below
        elif self.mode == "M":
            a.lui(TP, DEV >> 12)
            a.li(T6, value)
            a.store("sd", T6, TP, 0x20)
        else:
            a.li(TP, self.dev)
            a.li(T6, value)
            a.store("sd", T6, TP, 0x20)
        choices = [C["time"], C["instret"]]
        m, s = self.counteren
        if self.mode == "S" and not m & 1 or self.mode == "U" and not m & s & 1:
            choices.append(C["cycle"])
        time_traps = self.mode == "S" and not m & 2 or self.mode == "U" and not m & s & 2
        if self.spike and not time_traps:
            # `time` only where reading it traps: Spike's runs on its own.
            choices[0] = C["instret"]
        a.csr("csrrs", self.rd(), rng.choice(choices), 0)

    def i_atomic(self):
        a, rng = self.asm, self.rng
        width = "d" if rng.random() < 0.5 else "w"
        size = 8 if width == "d" else 4
        off = rng.randrange(0, 0x100, size)
        if rng.random() < 0.08 and not self.quiet:
            off += rng.randrange(1, size)
        a.opi("addi", TP, GP, off)
        r = rng.random()
        if not self.cfg.a:
            a.amo("add", self.rd(), TP, self.src(), 0, width)          # illegal here
        elif r < 0.45 or self.quiet:
            a.amo(rng.choice(["swap", "add", "xor", "and", "or", "min", "max", "minu", "maxu"]),
                  self.rd(), TP, self.src(), rng.randrange(4), width)
        elif r < 0.9:
            if rng.random() < 0.85:
                a.amo("lr", self.rd(), TP, 0, rng.randrange(4), width)
            for _ in range(rng.randint(0, 2)):
                self.i_alu()
            r2 = rng.random()
            if r2 < 0.15:
                a.opi("addi", TP, GP, rng.randrange(0, 0x100, 8))     # elsewhere: fails
            elif r2 < 0.25:
                a.opi("xori", TP, TP, 4)                              # the other word (N13)
                off ^= 4
            sc = rng.choice(["w", "d"]) if r2 < 0.35 else width
            if sc == "d" and off % 8:
                sc = "w"
            a.amo("sc", self.rd(), TP, self.src(), rng.randrange(4), sc)
            if rng.random() < 0.3:
                a.amo("sc", self.rd(), TP, self.src(), 0, sc)
        else:
            a.amo("lr", self.rd(), TP, rng.randint(1, 31), 0, width)  # reserved: rs2 is not x0

    ILLEGAL32 = [0xFFFF_FFFF, 0x0000_007F, 0x1020_0073 | 1 << 7, 0x7B20_0073, 0x0000_2063,
                 0x0000_7003, 0x0000_4023, 0x0000_4073, 0x0400_0033, 0x4000_1033,
                 0x8000_5013, 0x0000_1067, 0x0000_200F, 0x0000_402F, 0x0800_302F,
                 0x3800_202F, 0x0000_000B, 0x0000_0057, 0x0010_0073 | 1 << 7,
                 0x0000_0073 | 1 << 15, 0x0020_0073, 0x3020_0073 | 1 << 20,
                 0x0200_101B, 0x4200_501B, 0x0000_201B, 0x0000_103B | 0x20 << 25,
                 0x0000_403B, 0x0000_603B, 0x0400_003B, 0x1200_00F3, 0x1050_0073 | 1 << 15,
                 0x0000_0007, 0x0000_0027]

    def i_illegal(self):
        a, rng = self.asm, self.rng
        if self.cfg.c and rng.random() < 0.5:
            a.emit16(rng.choice([
                0x0000,                  # the defined illegal instruction
                0x8000,                  # quadrant 0, funct3 100
                0x2000, 0xA000,          # C.FLD, C.FSD
                0x6101,                  # C.ADDI16SP with a zero immediate
                0x6081,                  # C.LUI with a zero immediate
                0x2001, 0x3001,          # C.ADDIW with rd = x0 (RV32's C.JAL)
                0x9C41 | 2 << 5, 0x9C41 | 3 << 5,  # the reserved C.SUBW/C.ADDW neighbours
                0x4002, 0x6002,          # C.LWSP, C.LDSP with rd = x0
                0x8002,                  # C.JR with rs1 = x0
                0x2002, 0xA002,          # C.FLDSP, C.FSDSP
                0x0004,                  # C.ADDI4SPN with a zero immediate
            ]))
        else:
            r = rng.random()
            if r < 0.75:
                a.emit32(rng.choice(self.ILLEGAL32))
            else:
                # A random word that is not a control transfer, a store, an
                # AMO or a system instruction: legal or not, it must be
                # harmless to the program around it.
                while True:
                    word = rng.getrandbits(30) << 2 | 3
                    # Its destination, whatever the word turns out to be,
                    # is not a register the generator holds: the pointers,
                    # and a loop's counter, which `i_loop` takes out of
                    # `free` while the loop runs. A counter overwritten
                    # with a large value made a Spike variant loop for
                    # ever. The same could happen to a program for the
                    # model; until 2026-12-10 only the Spike variants were
                    # guarded, and the corpus was regenerated with this.
                    rd = word >> 7 & 31
                    held = rd in (SP, GP, TP, S0) or rd in FREE and rd not in self.free
                    if word & 0x7F not in (0x63, 0x67, 0x6F, 0x23, 0x2F, 0x73, 0x0F) \
                            and not held \
                            and not (self.spike and (word & 0x7F == 0x03
                                                     or rd not in self.free)):
                        # (Spike: no load either. Its address is random,
                        # and outside RAM Spike raises an access fault
                        # where the model's platform reads zero, C4. And,
                        # as before, nothing outside `free` at all.)
                        break
                a.emit32(word)

    def i_env(self):
        a, rng = self.asm, self.rng
        if self.mode == "M" and rng.random() < 0.4:
            a.emit32(ECALL)
        elif rng.random() < 0.6 or not self.cfg.c:
            a.emit32(EBREAK)
        else:
            a.emit16(0x9002)

    def i_fence(self):
        self.asm.emit32(self.rng.choice([0x0000_000F, 0x0FF0_000F, 0x0000_100F, 0x0330_000F,
                                         0x8330_000F]))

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
        """Interrupt lines to raise. One line alone a third of the time: the
        priority order hides the timer behind the other two machine lines
        when several are up, and MTI taken in M and in S was a gap."""
        if self.rng.random() < 0.35:
            return self.rng.choice([1, 2, 4, 8])
        return self.rng.randint(1, 15)

    def set_lines(self, lines, base, reg=T6):
        """Spike: the CLINT and PLIC lines that model lines `lines`
        stand for, through the CLINT at `base` as this mode sees it, and
        the PLIC beside it. Where the PLIC is out of reach (U under
        Sv39) MEI folds onto MSI and SEI is dropped. Leaves TP pointing
        at mtimecmp."""
        a = self.asm
        plic = None if base == U_DEV else base - SPIKE_CLINT + SPIKE_PLIC
        mei = plic is not None and lines & model.LINE_MEI
        sei = plic is not None and lines & model.LINE_SEI
        msi = 1 if lines & model.LINE_MSI or lines & model.LINE_MEI and not mei else 0
        mti = lines & model.LINE_MTI
        if plic is not None:
            a.li(TP, plic + SPIKE_PLIC_ENABLE)
            a.opi("addi", reg, 0, 2 if mei else 0)
            a.store("sw", reg, TP, 0)
            a.opi("addi", reg, 0, 2 if sei else 0)
            a.store("sw", reg, TP, 0x80)
        a.li(TP, base)
        a.opi("addi", reg, 0, msi)
        a.store("sw", reg, TP, 0)
        a.li(TP, base + SPIKE_MTIMECMP)
        a.opi("addi", reg, 0, 0 if mti else -1)
        a.store("sd", reg, TP, 0)
        if lines and self.mode != "U":
            # Spike takes an interrupt raised by a store some time later,
            # as the manual allows, but must evaluate at once after an
            # explicit write to mstatus: a write of no bits is one.
            a.opi("addi", reg, 0, 0)
            a.csr("csrrs", 0, C["mstatus" if self.mode == "M" else "sstatus"], reg)

    @staticmethod
    def spike_lines(lines):
        """`lines` as Spike can raise them in M, never none. (Before the
        PLIC was used, an SEI alone was raised as MSI.)"""
        return lines or model.LINE_MSI

    def i_irq(self):
        """Lines raised through the device, and in M the software bits of
        mip, then all cleared."""
        a, rng = self.asm, self.rng
        if self.mode == "M":
            if rng.random() < 0.7:
                a.li(TP, rng.choice([0xAAA, 0x888, 0x800, 0x080, 0x008, 0x222, 0x200, 0x020]))
                a.csr(rng.choice(["csrrs", "csrrw", "csrrc"]), 0, C["mie"], TP)
            if rng.random() < 0.7:
                a.csr(rng.choice(["csrrsi", "csrrsi", "csrrci"]), 0, C["mstatus"], 8)
            if rng.random() < 0.3:
                a.li(TP, rng.choice([0x2, 0x20, 0x200, 0x222]))
                a.csr("csrrs", 0, C["mip"], TP)
        elif self.mode == "S" and rng.random() < 0.4:
            a.csr("csrrsi", 0, C["sip"], 2)
            if rng.random() < 0.5:
                a.csr("csrrsi", 0, C["sstatus"], 2)
        reg = self.reg()
        if self.spike:
            self.set_lines(self.lines(), self.dev, reg)
        else:
            a.li(TP, self.dev)
            a.opi("addi", reg, 0, self.lines())
            a.store("sd", reg, TP, 0x10)
        for _ in range(rng.randint(0, 3)):
            self.i_alu()
        if rng.random() < 0.5 and self.mode == "M":
            a.csr("csrrsi", 0, C["mstatus"], 8)
            self.i_alu()
        if self.spike:
            self.set_lines(0, self.dev)
        else:
            a.li(TP, self.dev)
            a.store("sd", 0, TP, 0x10)
        if self.mode == "M":
            a.csrw(C["mip"], 0)

    def i_wfi(self):
        a, rng = self.asm, self.rng
        if self.mode == "U" or (self.mode == "S" and self.tw):
            a.emit32(WFI)                     # illegal (N9)
            return
        reg = self.reg()
        if self.mode == "M":
            a.li(TP, 0xAAA)
            a.csr("csrrs", 0, C["mie"], TP)
            if rng.random() < 0.5:
                op = rng.choice(["csrrsi", "csrrci"])
                if not self.spike:
                    a.csr(op, 0, C["mstatus"], 8)
            lines = self.lines()
        else:
            lines = rng.choice([1, 2, 4, 3, 7])    # M lines: mie has them (see excursion)
        if self.spike:
            # Nothing in Spike raises a line while the hart sleeps, so the
            # lines go up first, with MIE clear: WFI then finds an
            # interrupt pending and enabled in mie, and retires at once
            # (C2), and the interrupt is taken when MIE is set after it.
            # In S, where an M interrupt cannot be masked, WFI would have
            # nothing to wait for once it is taken: none there.
            if self.mode != "M":
                self.i_alu()
                return
            a.csr("csrrci", 0, C["mstatus"], 8)
            self.set_lines(self.spike_lines(lines), self.dev, reg)
            a.emit32(WFI)
            self.i_alu()
            if rng.random() < 0.5:
                a.csr("csrrsi", 0, C["mstatus"], 8)
                self.i_alu()
            self.set_lines(0, self.dev)
            return
        a.li(TP, self.dev)
        a.opi("addi", reg, 0, lines)
        a.store("sd", reg, TP, 0x18)
        a.emit32(WFI)
        self.i_alu()
        a.li(TP, self.dev)
        a.store("sd", 0, TP, 0x10)

    def i_divov(self):
        """The one signed overflow of the M extension: the most negative
        value divided by -1, which the architecture tests never reach
        (tools/rv64imac_model.md). DIV and REM, or DIVW and REMW with
        garbage in the upper halves, which must be ignored. Illegal in a
        configuration without the divider, which is checked too."""
        a, rng = self.asm, self.rng
        x = self.reg()
        y = rng.choice([r for r in self.free if r != x])
        if rng.random() < 0.5:
            a.li(x, rng.getrandbits(32) << 32 | 0x8000_0000)
            a.li(y, rng.getrandbits(32) << 32 | 0xFFFF_FFFF)
            names = ["divw", "remw"]
        else:
            a.li(x, 1 << 63)
            a.li(y, M64)
            names = ["div", "rem"]
        rng.shuffle(names)
        for name in names:
            a.op(name, self.rd(), x, y)

    def i_accessfault(self):
        """A platform bus error (access fault): the FAULT device register is
        armed with a physical doubleword, the access is made, and it is
        disarmed again. A load (5), a store/AMO (7), or a fetch (1, resumed
        at `ra` like a fetch page fault). M mode (Bare) only, so the physical
        address is the effective one; Spike has no such register, so there
        the item is a plain ALU instruction (N21)."""
        a, rng = self.asm, self.rng
        if self.spike or self.mode != "M":
            self.i_alu()
            return
        reg = self.reg()
        if rng.random() < 0.3:
            # A fetch: arm a doubleword of a test frame (well away from the
            # disarm code, so fetching that does not fault) and jump to it.
            # The fetch bus-errors, cause 1, and the handler resumes at `ra`.
            target = FRAMES + rng.randrange(NFRAMES) * 0x1000 + rng.randrange(0, 0x100, 8)
            a.li(TP, model.DEV_FAULT)
            a.li(reg, target)
            a.store("sd", reg, TP, 0)
            a.li(reg, target)
            a.jalr(RA, reg, 0)
            a.li(TP, model.DEV_FAULT)
            a.store("sd", 0, TP, 0)
        else:
            off = rng.randrange(0, 0x100, 8)
            a.li(TP, model.DEV_FAULT)
            a.opi("addi", reg, GP, off)     # a physical doubleword in DATA
            a.store("sd", reg, TP, 0)
            a.opi("addi", TP, GP, off)
            r = rng.random()
            if r < 0.5:
                a.load(rng.choice(list(F3_LOAD)), self.rd(), TP, 0)
            elif r < 0.75 or not self.cfg.a:
                a.store(rng.choice(list(F3_STORE)), self.src(), TP, 0)
            else:
                a.amo(rng.choice(["add", "swap", "or", "maxu"]), self.rd(), TP,
                      self.src(), 0, rng.choice(["w", "d"]))
            a.li(TP, model.DEV_FAULT)
            a.store("sd", 0, TP, 0)

    def pmp_setup(self):
        """Lock three NAPOT PMP regions in M (N22): frame 0 read/execute,
        frame 1 no permission, and a read/write/execute cover of everything
        else — all locked, so they apply in M and no later write disturbs
        them. `Gen.i_pmp` then faults on frame 0 stores and frame 1
        accesses."""
        a = self.asm
        napot = lambda base, size: (base >> 2) | ((size >> 3) - 1)   # noqa: E731
        a.li(T6, napot(FRAMES, 0x1000))
        a.csrw(0x3B0, T6)                                  # pmpaddr0
        a.li(T6, napot(FRAMES + 0x1000, 0x1000))
        a.csrw(0x3B1, T6)                                  # pmpaddr1
        a.li(T6, (1 << 54) - 1)
        a.csrw(0x3B2, T6)                                  # pmpaddr2: all
        # cfg2 L|NAPOT|RWX, cfg1 L|NAPOT, cfg0 L|NAPOT|R|X.
        a.li(T6, 0x9F << 16 | 0x98 << 8 | 0x9D)
        a.csrw(0x3A0, T6)                                  # pmpcfg0

    def i_pmp(self):
        """A data access to a locked PMP region, in M: frame 0 (read/execute)
        gives a store/AMO a store access fault (7); frame 1 (no permission)
        gives a load a load access fault (5) and a store/AMO a 7. The
        handler steps over it (N22)."""
        a, rng = self.asm, self.rng
        if self.mode != "M":
            self.i_alu()
            return
        frame = rng.choice([FRAMES, FRAMES + 0x1000])
        a.li(TP, frame + rng.randrange(0, 0x100, 8))
        r = rng.random()
        if r < 0.5:
            a.load(rng.choice(list(F3_LOAD)), self.rd(), TP, 0)
        elif r < 0.75 or not self.cfg.a:
            a.store(rng.choice(list(F3_STORE)), self.src(), TP, 0)
        else:
            a.amo(rng.choice(["add", "swap", "or", "maxu"]), self.rd(), TP,
                  self.src(), 0, rng.choice(["w", "d"]))

    def i_sstc(self):
        """Sstc (N23): set `stimecmp` and the platform TIME, read the
        hardware STIP in mip, and confirm a software write cannot set it. No
        STI interrupt is enabled, so STIP is observed but never taken."""
        a, rng = self.asm, self.rng
        if self.mode != "M":
            self.i_alu()
            return
        cmp = rng.choice([0, 1, 100, 1000, rng.getrandbits(40)])
        tm = rng.choice([0, cmp, max(cmp - 1, 0), cmp + 1, cmp + 1000, rng.getrandbits(40)])
        # Set stimecmp from a register, then TIME from the device.
        reg = self.reg()
        a.li(reg, cmp)
        a.csrw(0x14D, reg)
        a.li(TP, self.dev)
        a.li(reg, tm)
        a.store("sd", reg, TP, 0x20)
        # Read mip: STIP reflects time >= stimecmp.
        a.csr("csrrs", self.rd(), C["mip"], 0)
        # A software write of STIP is ignored while Sstc drives it.
        if rng.random() < 0.6:
            a.li(TP, 0x20)
            a.csr("csrrs", self.rd(), C["mip"], TP)
            a.csr("csrrs", self.rd(), C["mip"], 0)
        # Sometimes read stimecmp back, or move the compare.
        if rng.random() < 0.4:
            a.csr("csrrs", self.rd(), 0x14D, 0)

    def i_trig(self):
        """A hardware trigger (N24): arm a type-2 mcontrol trigger and make
        the matching access, which fires a breakpoint (cause 3) the handler
        steps over, then disarm it. Covers an execute-address, load-address,
        store-address and 64-bit store-data match, and a load whose address
        does not match (no fire). M mode only, so no translation; LR/SC/AMO
        are left out (the model only sees a store's trigger when the store
        is actually made, which a failing SC is not). The directed `trig.S`
        carries tselect/tinfo/action-1 and the stronger guard."""
        a, rng = self.asm, self.rng
        if self.mode != "M":
            self.i_alu()
            return
        a.opi("addi", TP, 0, rng.randrange(self.triggers))
        a.csrw(0x7A0, TP)                                 # tselect
        # Execute and address triggers only: the trigger stays armed while
        # the trap handler runs (it is disarmed on return), and the handler
        # saves registers to the scratch area, never to the GP+off slots the
        # address triggers watch nor the GP label the execute trigger
        # watches, so it does not re-fire. A store-DATA trigger (select 1)
        # would match the handler's own register saves by value and loop, so
        # it is left to the directed `trig.S`.
        choice = rng.choice(["exec", "load", "store", "none"])
        cr = self.reg()
        if choice == "exec":
            lbl = a.new_label()
            a.la(TP, lbl)
            a.csrw(0x7A2, TP)                             # tdata2 = &lbl
            a.li(cr, TRIG_TYPE2 | TRIG_EXEC | TRIG_M)
            a.csrw(0x7A1, cr)
            a.label(lbl)
            a.opi("addi", 0, 0, 0)                        # nop: fires, skipped
            a.csrw(0x7A1, 0)                              # disarm
            return
        off = rng.randrange(0, 0x100, 8)
        a.opi("addi", TP, GP, off)
        a.csrw(0x7A2, TP)                                 # tdata2 = the address
        if choice == "load":
            a.li(cr, TRIG_TYPE2 | TRIG_LOAD | TRIG_M)
            a.csrw(0x7A1, cr)
            a.load("ld", self.rd(), TP, 0)                # fires before the load
        elif choice == "store":
            a.li(cr, TRIG_TYPE2 | TRIG_STORE | TRIG_M)
            a.csrw(0x7A1, cr)
            a.store("sd", self.src(), TP, 0)             # fires before the store
        else:  # none: a load of a different address does not fire
            a.li(cr, TRIG_TYPE2 | TRIG_LOAD | TRIG_M)
            a.csrw(0x7A1, cr)
            off2 = (off + 8) & 0xF8
            a.opi("addi", TP, GP, off2)
            a.load("ld", self.rd(), TP, 0)               # no match: the load happens
        a.csrw(0x7A1, 0)

    def seed_access(self, legal=True):
        """One access of `seed` (N25): in a form that writes (legal in M,
        and below M with SSEED / USEED), or with `legal` False in a
        read-only form, which is illegal in every mode."""
        a, rng = self.asm, self.rng
        seed = C["seed"]
        if legal:
            form = rng.choice(["csrrw0", "csrrw0", "csrrw", "csrrs", "csrrc", "csrrwi",
                               "csrrsi", "csrrci"])
            if form == "csrrw0":
                a.csr("csrrw", self.rd(), seed, 0)        # the usual form
            elif form == "csrrw":
                a.csr("csrrw", self.rd(), seed, self.src())
            elif form in ("csrrs", "csrrc"):
                a.csr(form, self.rd(), seed, self.reg())
            elif form == "csrrwi":
                a.csr(form, self.rd(), seed, rng.randint(0, 31))
            else:
                a.csr(form, self.rd(), seed, rng.randint(1, 31))
        else:
            a.csr(rng.choice(["csrrs", "csrrc", "csrrsi", "csrrci"]), self.rd(), seed, 0)

    def i_zkr(self):
        """Zkr's `seed` and `mseccfg` (N25). Below M: one access, legal
        or not as SSEED / USEED say, or a read-only one, or `mseccfg`, which
        is M's. In M, one of: accesses back to back (each refetches, so a
        core that does not would return a consumed value twice); the
        read-only forms; `mseccfg` written and read back; a poll until
        ES16; an access an interrupt is taken on, which must not consume and
        is made again after the handler; an access behind an always-taken
        branch, which is never executed; and an access right behind one that
        traps, flushed with it and made again after the handler."""
        a, rng = self.asm, self.rng
        if self.mode != "M":
            r = rng.random()
            if r < 0.7:
                self.seed_access()
            elif r < 0.85:
                self.seed_access(legal=False)
            else:
                a.csr("csrrs", self.rd(), C["mseccfg"], 0)  # M only: illegal
            return
        r = rng.random()
        if r < 0.25:
            for _ in range(rng.randint(1, 4)):
                self.seed_access()
        elif r < 0.35:
            self.seed_access(legal=False)
        elif r < 0.5:
            value = rng.choice([0, 0x100, 0x200, 0x300, M64, rng.getrandbits(64)])
            reg = self.reg()
            a.li(reg, value)
            a.csr(rng.choice(["csrrw", "csrrs", "csrrc"]), self.rd(), C["mseccfg"], reg)
            a.csr("csrrs", self.rd(), C["mseccfg"], 0)
        elif r < 0.6:
            # Poll until ES16, as software reads it: OPST is bits 31:30.
            reg, top = self.reg(), a.new_label()
            a.label(top)
            a.csr("csrrw", reg, C["seed"], 0)
            a.opi("srli", reg, reg, 30)
            a.opi("addi", reg, reg, -2)
            a.branch("bne", reg, 0, top)
        elif r < 0.75:
            # An interrupt taken on the access: MSI enabled and raised with
            # MIE clear, then MIE set, which refetches, so the next
            # instruction to reach M — the access — is the one interrupted.
            a.csr("csrrci", 0, C["mstatus"], 8)
            a.opi("addi", TP, 0, 8)
            a.csr("csrrs", 0, C["mie"], TP)
            reg = self.reg()
            a.li(TP, self.dev)
            a.opi("addi", reg, 0, model.LINE_MSI)
            a.store("sd", reg, TP, 0x10)
            a.csr("csrrsi", 0, C["mstatus"], 8)
            self.seed_access()
            a.csr("csrrci", 0, C["mstatus"], 8)
        elif r < 0.88:
            # Behind a branch that is always taken: fetched, perhaps, and
            # flushed when the branch resolves; never executed.
            over = a.new_label()
            if rng.random() < 0.5:
                a.branch("beq", 0, 0, over)
            else:
                a.jal(0, over)
            self.seed_access()
            a.label(over)
        else:
            # Right behind an instruction that traps: in X when the trap is
            # taken in M, flushed, and made again after the handler.
            if rng.random() < 0.5:
                self.seed_access(legal=False)
            else:
                a.csr("csrrw", 0, 0x7B0, 0)               # dcsr: absent, illegal
            self.seed_access()

    def raise_lines(self, lines, base, reg=T6):
        """Lines up (or down, with 0) through the device page at `base`,
        or Spike's CLINT and PLIC there."""
        if self.spike:
            self.set_lines(lines, base, reg)
        else:
            a = self.asm
            a.li(TP, base)
            a.opi("addi", reg, 0, lines)
            a.store("sd", reg, TP, 0x10)

    def arm(self, lines, base, reg=T6):
        """Lines to come up when the hart next sleeps in WFI. Spike can
        arm only the timer (SPIKE_ARM), so there MTI is armed whatever
        `lines` asks, and `mie.MTIE` must be set for it to wake anything."""
        a = self.asm
        if self.spike:
            self.arms += 1
            a.li(TP, base + SPIKE_MTIMECMP)
            a.li(reg, SPIKE_ARM * self.arms)
            a.store("sd", reg, TP, 0)
        else:
            a.li(TP, base)
            a.opi("addi", reg, 0, lines)
            a.store("sd", reg, TP, 0x18)

    def i_prio(self):
        """Several interrupts pending at once, and WFI that sleeps.

        Four cases, from M at the top level:
          m      nothing delegated: some of SSIP, STIP and SEIP's software
                 bit set in `mip`, some of the SEI, MEI and MSI lines
                 raised, all with MIE clear; `mip` read; then MIE set, and
                 the one taken shows the priority among them. The handler
                 clears everything, so one interrupt is taken.
          s, u   SSI, STI and SEI delegated: some of them pending (SEI
                 from the line, the software bit, or both), then MRET into
                 S (bare) with SIE set or clear, or into U, where they are
                 taken at once or when S sets SIE. The S handler clears
                 the lines, SSIP and the cause's own `sie` bit, so each
                 cause is taken at most once, highest first.
          wfi_s  in S (TW clear) a delegated SEI armed and WFI: the hart
                 sleeps, the line wakes it, and the interrupt is taken
                 after the WFI if SIE is set, or later when S sets it.
                 Sometimes MEI armed with it, which must go to M first.
          wfi_m  in M with SEI delegated, enabled in `mie` and armed: WFI
                 sleeps and wakes, though the interrupt is never taken in
                 M; the manual says WFI is "unaffected by ... mideleg".
        Spike arms only the timer, MTI, which is never delegated: there
        the WFI cases sleep and wake on MTI (to M), with MIE or SIE clear
        or set."""
        a, rng = self.asm, self.rng
        case = rng.choice(["m", "m", "s", "s", "u", "wfi_s", "wfi_m"])
        a.csr("csrrci", 0, C["mstatus"], 8)
        a.csrw(C["medeleg"], 0)
        sei, mei, msi = model.LINE_SEI, model.LINE_MEI, model.LINE_MSI
        if case == "m":
            a.csrw(C["mideleg"], 0)
            a.li(TP, 0xAAA)
            a.csrw(C["mie"], TP)
            while True:
                lines = rng.choice([0, sei, sei, sei | mei, sei | msi, mei | msi, mei])
                sw = rng.choice([0, 0x2, 0x20, 0x22, 0x200, 0x202, 0x222])
                if bin(lines).count("1") + bin(sw).count("1") >= 2:
                    break
            if lines:
                self.raise_lines(lines, self.devbase)
            if sw:
                a.li(TP, sw)
                a.csr("csrrs", self.rd(), C["mip"], TP)
                if lines & sei:
                    # The line down and `mip` read: a CSRRS above that
                    # took SEIP from the line, not from the software
                    # bit, would show here (N4). Then up again.
                    self.raise_lines(lines & ~sei, self.devbase)
                    a.csr("csrrs", self.rd(), C["mip"], 0)
                    self.raise_lines(lines, self.devbase)
            a.csr("csrrs", self.rd(), C["mip"], 0)
            self.i_alu()
            a.csr("csrrsi", 0, C["mstatus"], 8)
            self.i_alu()
            a.csr("csrrci", 0, C["mstatus"], 8)
        elif case == "wfi_m":
            a.li(TP, 0x222)
            a.csrw(C["mideleg"], TP)
            a.li(TP, rng.choice([0x200, 0x222, 0x2AA]) | (0x80 if self.spike else 0))
            a.csrw(C["mie"], TP)
            if rng.random() < 0.5:
                a.csr("csrrsi", 0, C["mstatus"], 8)
            self.arm(sei, self.devbase)
            a.emit32(WFI)
            a.csr("csrrs", self.rd(), C["mip"], 0)
            self.i_alu()
            a.csr("csrrsi", 0, C["mstatus"], 8)
            self.i_alu()
            a.csr("csrrci", 0, C["mstatus"], 8)
        else:
            a.li(TP, 0x222)
            a.csrw(C["mideleg"], TP)
            a.csrw(C["satp"], 0)
            # MTI enabled for Spike's armed timer; MEI for an armed MEI.
            a.li(TP, 0x222 | 0x880)
            a.csrw(C["mie"], TP)
            mode = model.PRV_U if case == "u" else model.PRV_S
            sie = case != "u" and rng.random() < 0.5
            if case in ("s", "u"):
                while True:
                    lines = rng.choice([0, sei, sei])
                    sw = rng.choice([0, 0x2, 0x20, 0x22, 0x200, 0x202, 0x222])
                    if bin(lines).count("1") + bin(sw & 0x22).count("1") >= 2 \
                            or lines and sw & 0x200 and sw & 0x22:
                        break
                if lines:
                    self.raise_lines(lines, self.devbase)
                if sw:
                    a.li(TP, sw)
                    a.csr("csrrs", 0, C["mip"], TP)
            entry = a.new_label()
            a.la(TP, entry)
            a.csrw(C["mepc"], TP)
            clear = (0x1800 | model.ST_SUM | model.ST_MXR | model.ST_SIE | model.ST_SPIE
                     | model.ST_TW | model.ST_TSR | model.ST_TVM | model.ST_MPRV | model.ST_MPIE)
            a.li(TP, clear)
            a.csr("csrrc", 0, C["mstatus"], TP)
            a.li(TP, mode << 11 | (model.ST_SIE if sie else 0))
            a.csr("csrrs", 0, C["mstatus"], TP)
            a.emit32(MRET)
            a.label(entry)
            self.mode = "S" if mode == model.PRV_S else "U"
            self.i_alu()
            if case == "wfi_s":
                self.arm(sei | (mei if rng.random() < 0.3 else 0), self.devbase)
                a.emit32(WFI)
                self.i_alu()
            if self.mode == "S":
                a.csr("csrrs", self.rd(), C["sip"], 0)
                if not sie:
                    a.csr("csrrsi", 0, C["sstatus"], 2)
            for _ in range(rng.randint(1, 3)):
                self.i_alu()
            self.mode = "M"
            a.emit32(ECALL)
        # Everything down again, nothing delegated.
        if self.spike:
            self.set_lines(0, self.devbase)
        else:
            self.raise_lines(0, self.devbase)
            a.li(TP, self.devbase)
            a.store("sd", 0, TP, 0x18)
        a.csrw(C["mip"], 0)
        a.csrw(C["mideleg"], 0)

    # -- privilege, translation --
    def i_sfence(self):
        a, rng = self.asm, self.rng
        a.sfence(rng.choice([0, self.src()]), rng.choice([0, self.src()]))

    def i_xret(self):
        """MRET in S or U, SRET in U or under TSR: each illegal."""
        a, rng = self.asm, self.rng
        if self.mode == "S" and self.tsr and rng.random() < 0.5:
            a.emit32(SRET)
        elif self.mode == "U":
            a.emit32(rng.choice([SRET, MRET]))
        else:
            a.emit32(MRET)

    def slot_pte(self, mode=None):
        """A test slot's PTE: a frame and flags, valid or not; when the
        mode that will use it is known, its U bit usually suits it."""
        rng = self.rng
        frame = FRAMES // 0x1000 + rng.randrange(NFRAMES)
        r = rng.random()
        if r < 0.06:
            return 0                                             # V = 0
        if r < 0.1:
            return pte(frame, PTE_V | PTE_W | PTE_A | PTE_D)     # W without R
        if r < 0.12:
            return pte(frame, PTE_V)                             # a pointer at level 0
        perms = rng.choice([PTE_R, PTE_R | PTE_W, PTE_X, PTE_R | PTE_X,
                            PTE_R | PTE_W | PTE_X, PTE_R | PTE_W | PTE_X])
        flags = PTE_V | perms
        if mode is None:
            user = rng.random() < 0.5
        else:
            user = (mode == "U") != (rng.random() < 0.25)
        if user:
            flags |= PTE_U
        if rng.random() < 0.5:
            flags |= PTE_A
            if rng.random() < 0.5:
                flags |= PTE_D
        elif rng.random() < 0.3:
            flags |= PTE_D
        if rng.random() < 0.2:
            flags |= PTE_G
        if rng.random() < 0.1:
            flags |= rng.getrandbits(2) << 8                     # RSW, ignored
        return pte(frame, flags)

    def write_slots(self, count, mode=None):
        a, rng = self.asm, self.rng
        for slot in rng.sample(range(NSLOTS), count):
            a.li(TP, PT_L0 + 8 * slot)
            a.li(T6, self.slot_pte(mode))
            a.store("sd", T6, TP, 0)
        a.sfence(0, 0)

    def read_slots(self):
        a = self.asm
        a.li(TP, PT_L0)
        for slot in self.rng.sample(range(NSLOTS), 3):
            a.load("ld", self.reg(), TP, 8 * slot)

    def probe_address(self):
        """A virtual address for a directed access, and whether it is in a
        test slot."""
        rng = self.rng
        r = rng.random()
        if r < 0.72:
            return SLOT_VA + rng.randrange(NSLOTS) * 0x1000, True
        if r < 0.8 and self.mode == "S":
            return U_ALIAS + DATA, False                          # SUM decides
        return rng.choice([BAD_MEGA, BAD_GIGA, NO_MAP, 1 << 38, 1 << 39, 1 << 63,
                           HIGH - 0x1000, 0x0000_7FFF_FFFF_F000]), False

    def probe(self, prefix_mprv=None):
        """One directed access through the page tables: a load, a store,
        an AMO, LR/SC, or a fetch."""
        a, rng = self.asm, self.rng
        base, slot = self.probe_address()
        r = rng.random()
        # A fetch from a test slot, whose PTE decides, or from an address
        # whose walk always faults (non-canonical, unmapped, a misaligned
        # superpage, a U page from S): an instruction page fault found by
        # the walker rather than by a permission check.
        fetch_ok = prefix_mprv is None and (slot or rng.random() < 0.5)
        if fetch_ok and r < 0.2:
            off = 0xFFE if self.cfg.c and rng.random() < 0.5 and base < SLOT_VA + 0x7000 else 0
            a.li(TP, base + off)
            a.jalr(RA, TP, 0)
            return
        off = rng.randrange(8, 0xF8, 8)
        a.li(TP, base + off)
        if prefix_mprv is not None:
            prefix_mprv()
        if r < 0.5:
            name = rng.choice(list(F3_LOAD))
            size = model.LOADS[name][0]
            a.load(name, self.rd(), TP, rng.randrange(0, 8, size) if rng.random() < 0.9 else 1)
        elif r < 0.75:
            name = rng.choice(list(F3_STORE))
            size = model.STORES[name]
            a.store(name, self.src(), TP, rng.randrange(0, 8, size))
        elif r < 0.88 or not self.cfg.a:
            if self.cfg.a:
                width = rng.choice(["w", "d"])
                a.amo(rng.choice(["swap", "add", "and", "or", "max", "minu"]), self.rd(), TP,
                      self.src(), 0, width)
            else:
                a.load("ld", self.rd(), TP, 0)
        else:
            width = rng.choice(["w", "d"])
            a.amo("lr", self.rd(), TP, 0, 0, width)
            if rng.random() < 0.3:
                # The same frame through another slot, maybe (N13).
                a.li(TP, SLOT_VA + rng.randrange(NSLOTS) * 0x1000 + off)
            a.amo("sc", self.rd(), TP, self.src(), 0, width)

    def i_probe(self):
        a, rng = self.asm, self.rng
        if self.mode == "S" and not self.tvm and rng.random() < 0.25:
            # Supervisor software editing its own page table, then
            # fencing that page alone (or everything).
            slot = rng.randrange(NSLOTS)
            a.li(TP, PT_L0 + 8 * slot)
            a.li(T6, self.slot_pte(self.mode))
            a.store("sd", T6, TP, 0)
            if rng.random() < 0.6:
                a.li(TP, SLOT_VA + slot * 0x1000)
                a.sfence(TP, rng.choice([0, self.reg()]))
            else:
                a.sfence(0, 0)
        self.probe()

    def i_tlb(self):
        """Page-table changes a translation cache must not get wrong, made
        in S with Sv39 on. Each starts from SFENCE.VMA, so that what a TLB
        holds is known, and leaves the tables as it found them.

        Three of them change a PTE *without* SFENCE.VMA, which the manual
        does not require a hart to notice. They are written so that a
        hart whose TLB keeps only leaves that permitted an access, walks
        again when a cached leaf forbids one, never caches a fault, and
        lets a new leaf displace every entry it overlaps, sees exactly
        what the model (which has no TLB) sees; the RTL core is such a
        hart. A conforming hart with another TLB could disagree with them
        and still be right, which is why they are in the "vm" kind only.

          dup      a 4 KiB leaf cached, then its level-1 pointer turned
                   into a megapage leaf over it without a fence, and a
                   miss elsewhere in the megapage: the old leaf must not
                   survive beside the new one.
          invalid  a leaf that faulted, made valid without a fence.
          upgrade  a read-only leaf cached, made writable without a fence.
          dirty    Svade: a store faults on D clear, software sets D
                   without a fence, and the store is tried again.

        And two that need no such assumption:

          mxr      a load from an execute-only page faults, and succeeds
                   once S sets MXR through `sstatus`.
          straddle (with C) an instruction whose first half is on an
                   executable page and whose second is on one not mapped:
                   `xepc` the instruction, `xtval` the second half.
          stale    a return from the last doubleword of an executable
                   page whose next page is not mapped: the fetch runs
                   ahead into it, and the walk that finds nothing there
                   was for a path the return leaves. Its fault must not
                   reach the instructions after the return.
        """
        a, rng = self.asm, self.rng
        i, j = rng.sample(range(NSLOTS), 2)
        frame = FRAMES // 0x1000 + rng.randrange(NFRAMES)
        # Away from the code at the start and end of a frame.
        off = rng.randrange(0x100, 0xF00, 8)
        va_i = SLOT_VA + i * 0x1000 + off
        va_j = SLOT_VA + j * 0x1000 + rng.randrange(0x100, 0xF00, 8)
        case = rng.choice(["dup", "invalid", "upgrade", "dirty", "mxr", "stale", "straddle"])
        if case == "dup" and self.spike and 1 in (i, j):
            # The megapage maps slot 1 onto physical 0x1000, Spike's boot
            # ROM, which the model does not have.
            i, j = (2 if i == 1 else i), (3 if j == 1 else j)
            if i == j:
                j = 4
            va_i = SLOT_VA + i * 0x1000 + (va_i & 0xFFF)
            va_j = SLOT_VA + j * 0x1000 + (va_j & 0xFFF)
        if case == "straddle" and not self.cfg.c:
            case = "stale"

        def set_pte(addr, value):
            a.li(TP, addr)
            a.li(T6, value)
            a.store("sd", T6, TP, 0)

        def access(name, va):
            a.li(TP, va)
            if name.startswith("s"):
                a.store(name, self.src(), TP, 0)
            else:
                a.load(name, self.reg(), TP, 0)

        a.sfence(0, 0)
        rw = PTE_V | PTE_R | PTE_W | PTE_A | PTE_D
        if case == "dup":
            set_pte(PT_L0 + 8 * i, pte(frame, rw))
            a.sfence(0, 0)
            access("ld", va_i)
            # A megapage at physical 0 over all eight slots: loads only,
            # since it maps the code.
            set_pte(PT_L1, pte(0, PTE_V | PTE_R | PTE_A))
            access("ld", va_j)
            access("ld", va_i)
            set_pte(PT_L1, pte(PT_L0 >> 12, PTE_V))
        elif case == "invalid":
            set_pte(PT_L0 + 8 * i, 0)
            a.sfence(0, 0)
            access("ld", va_i)
            set_pte(PT_L0 + 8 * i, pte(frame, rw))
            access(rng.choice(["ld", "sd"]), va_i)
        elif case == "upgrade":
            set_pte(PT_L0 + 8 * i, pte(frame, PTE_V | PTE_R | PTE_A))
            a.sfence(0, 0)
            access("ld", va_i)
            access("sd", va_i)
            set_pte(PT_L0 + 8 * i, pte(frame, rw))
            access("sd", va_i)
        elif case == "dirty":
            set_pte(PT_L0 + 8 * i, pte(frame, PTE_V | PTE_R | PTE_W | PTE_A))
            a.sfence(0, 0)
            access("ld", va_i)
            access("sd", va_i)
            set_pte(PT_L0 + 8 * i, pte(frame, rw))
            access("sd", va_i)
        elif case == "mxr":
            set_pte(PT_L0 + 8 * i, pte(frame, PTE_V | PTE_X | PTE_A))
            a.sfence(0, 0)
            a.li(T6, model.ST_MXR)
            a.csr("csrrc", 0, C["sstatus"], T6)
            access("ld", va_i)
            a.csr("csrrs", 0, C["sstatus"], T6)
            access("ld", va_i)
            a.csr("csrrc", 0, C["sstatus"], T6)
        else:
            # "stale" returns from 0xff8; "straddle" runs the instruction
            # at 0xffe, whose second half is on the page that faults.
            i = min(i, NSLOTS - 2)
            set_pte(PT_L0 + 8 * i, pte(frame, PTE_V | PTE_R | PTE_X | PTE_A))
            set_pte(PT_L0 + 8 * (i + 1), 0)
            a.sfence(0, 0)
            a.li(TP, SLOT_VA + i * 0x1000 + (0xFF8 if case == "stale" else 0xFFE))
            a.jalr(RA, TP, 0)
            # Work after the return, before the fence below refetches: a
            # fault wrongly queued behind the returned-to code shows here.
            for _ in range(4):
                self.i_alu()
        a.sfence(0, 0)

    def i_mprv(self):
        """M-mode loads and stores at the privilege of MPP, through Sv39."""
        a, rng = self.asm, self.rng
        a.li(TP, model.SATP_SV39 << 60 | rng.getrandbits(16) << 44 | PT_ROOT >> 12)
        a.csrw(C["satp"], TP)
        mpp = rng.choice([model.PRV_S, model.PRV_U])
        self.write_slots(rng.randint(1, 3), "S" if mpp == model.PRV_S else "U")
        set_bits = model.ST_MPRV | mpp << 11 | rng.choice([0, model.ST_SUM, model.ST_MXR])

        def prefix():
            a.li(T6, 0x1800 | model.ST_SUM | model.ST_MXR)
            a.csr("csrrc", 0, C["mstatus"], T6)
            a.li(T6, set_bits)
            a.csr("csrrs", 0, C["mstatus"], T6)

        self.mode, saved = "M", self.mode
        self.probe(prefix)
        # Straight after the access: a trap there leaves MPRV set and MPP
        # at U, and nothing in M may touch memory like that.
        a.li(T6, model.ST_MPRV)
        a.csr("csrrc", 0, C["mstatus"], T6)
        self.mode = saved
        self.read_slots()

    def i_excursion(self):
        """Down to S or U, with or without Sv39, some items there, and an
        ECALL back to M."""
        a, rng = self.asm, self.rng
        variant = rng.choice(["s_ident", "s_high"]) if self.kind == "tlb" else rng.choice([
            "s_bare", "s_ident", "s_high", "s_high", "u_bare", "u_sv39",
            "u_sv39"])
        # No interrupt in M from here to the MRET: one would leave MPP at U.
        a.csr("csrrci", 0, C["mstatus"], 8)
        mode = "S" if variant[0] == "s" else "U"
        sv39 = variant not in ("s_bare", "u_bare")
        if sv39:
            asid = rng.getrandbits(16)
            a.li(TP, model.SATP_SV39 << 60 | asid << 44 | PT_ROOT >> 12)
            a.csrw(C["satp"], TP)
            self.write_slots(rng.randint(2, 6), mode)
        else:
            a.csrw(C["satp"], 0)
        # mstatus: the trap-virtualisation bits.
        self.tw = rng.random() < 0.2
        self.tsr = rng.random() < 0.3
        self.tvm = rng.random() < 0.2
        # Delegation: never ECALL from S (9), which ends an excursion; and
        # nothing under TSR, where the S handler's own SRET would trap.
        medeleg = 0
        for cause in (0, 2, 3, 4, 6, 8, 12, 13, 15):
            if rng.random() < 0.45 and not self.tsr:
                medeleg |= 1 << cause
        mideleg = 0 if self.tsr else rng.choice([0, 0x222, 0x002, 0x020, 0x200, 0x022])
        a.li(TP, medeleg)
        a.csrw(C["medeleg"], TP)
        a.li(TP, mideleg)
        a.csrw(C["mideleg"], TP)
        mcounteren, scounteren = rng.randrange(8), rng.randrange(8)
        self.counteren = (mcounteren, scounteren)
        a.opi("addi", TP, 0, mcounteren)
        a.csrw(C["mcounteren"], TP)
        a.opi("addi", TP, 0, scounteren)
        a.csrw(C["scounteren"], TP)
        if self.zkr:
            # Which of S and U may reach `seed` (N25) for this excursion.
            a.opi("addi", TP, 0, rng.choice([0, 0x100, 0x200, 0x300]))
            a.csrw(C["mseccfg"], TP)
        # mstatus: MPP, the S fields, and those bits.
        st = (model.PRV_S if mode == "S" else model.PRV_U) << 11
        st |= rng.choice([0, 0, model.ST_SUM, model.ST_MXR, model.ST_SUM | model.ST_MXR])
        st |= rng.choice([0, model.ST_SIE]) | rng.choice([0, model.ST_SPIE])
        st |= model.ST_TW * self.tw | model.ST_TSR * self.tsr | model.ST_TVM * self.tvm
        st |= rng.choice([0, model.ST_MPIE])
        # MPRV set across the MRET, which leaves M and so must clear it.
        st |= rng.choice([0, 0, 0, model.ST_MPRV])
        clear = (0x1800 | model.ST_SUM | model.ST_MXR | model.ST_SIE | model.ST_SPIE
                 | model.ST_TW | model.ST_TSR | model.ST_TVM | model.ST_MPRV | model.ST_MPIE)
        # Interrupts: every M line enabled, so that WFI in S can be woken
        # by one; some S ones; perhaps an STI or SSI pending from the start.
        a.li(TP, 0x888 | rng.choice([0, 0x222, 0x200, 0x020, 0x002]))
        a.csrw(C["mie"], TP)
        both = not self.tsr and rng.random() < 0.2
        if both:
            # An S interrupt delegated, enabled and pending, waiting for
            # the MRET like the machine line raised below.
            a.li(TP, rng.choice([0x20, 0x2, 0x200]))
            for csr in ("mideleg", "mie", "mip"):
                a.csr("csrrs", 0, C[csr], TP)
            st |= model.ST_SIE
        elif rng.random() < 0.25:
            a.li(TP, rng.choice([0x20, 0x2, 0x200]))
            a.csr("csrrs", 0, C["mip"], TP)
        if both:
            # A machine line up as well: MIE is clear here, so both wait
            # for the MRET, and the machine interrupt must be taken first.
            lines = rng.choice([1, 2, 4])
            if self.spike:
                self.set_lines(lines, SPIKE_CLINT)
            else:
                a.li(TP, DEV)
                a.opi("addi", T6, 0, lines)
                a.store("sd", T6, TP, 0x10)
        # Where code, data and devices are.
        alias = {"s_bare": 0, "s_ident": 0, "s_high": HIGH, "u_bare": 0, "u_sv39": U_ALIAS}[variant]
        dev = {"s_high": HIGH + self.devbase, "u_sv39": U_DEV}.get(variant, self.devbase)
        entry = a.new_label()
        a.li(GP, alias + DATA)
        a.li(S0, alias + DATA_S0)
        a.li(SP, alias + DATA_SP)
        a.la(TP, entry)
        if alias:
            a.li(T6, alias)
            a.op("add", TP, TP, T6)
        a.csrw(C["mepc"], TP)
        a.li(TP, clear)
        a.csr("csrrc", 0, C["mstatus"], TP)
        a.li(TP, st)
        a.csr("csrrs", 0, C["mstatus"], TP)
        a.emit32(MRET)
        a.label(entry)
        self.mode, self.sv39, self.alias, self.dev = mode, sv39, alias, dev
        for _ in range(rng.randint(3, 10)):
            self.item(simple=False)
        self.mode, self.sv39, self.alias, self.dev = "M", False, 0, self.devbase
        a.emit32(ECALL)
        # Back in M, at the physical address after the ECALL.
        a.li(GP, DATA)
        a.li(S0, DATA_S0)
        a.li(SP, DATA_SP)
        a.csrw(C["mip"], 0)
        if self.spike:
            self.set_lines(0, SPIKE_CLINT)
        else:
            a.lui(TP, DEV >> 12)
            a.store("sd", 0, TP, 0x10)
        if sv39:
            self.read_slots()
        self.tw = self.tsr = self.tvm = False


def build(kind, seed, letters, size, ad="hw", platform="reticle"):
    """A program: its words by word index, as a dictionary."""
    gen = Gen(kind, seed, letters, ad, platform)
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
    data = random.Random("rv64data/%d" % seed)
    for i in range(DATA_WORDS):
        words[DATA // 4 + i] = data.getrandbits(32)
    words.update(frame_words(data, letters))
    return words


def program_text(kind, seed, letters, size, ad="hw"):
    words = build(kind, seed, letters, size, ad)
    # The `pmp` kind is built with 16 PMP entries, the `sstc` kind with
    # Sstc; every other kind has neither (the header's absence means off, so
    # other programs are unchanged).
    extra = (" pmp=16" if kind == "pmp" else " sstc=1" if kind == "sstc"
             else " triggers=2" if kind == "trig" else " zkr=1" if kind == "zkr" else "")
    lines = ["// A program for rv64imac, made by tools/rv64imac_model.py; do not edit.",
             "// kind=%s seed=%d config=%s size=%d ad=%s asid_bits=16 ram=%x%s"
             % (kind, seed, letters or "-", size, ad, RAM, extra)]
    expect = 0
    for index in sorted(words):
        if index != expect:
            lines.append("@%x" % index)
        lines.append("%08x" % words[index])
        expect = index + 1
    text = "\n".join(lines) + "\n"
    # Checked as made: the model must run it to its halt.
    trace_text(text)
    return text


def trace_text(text):
    """The model's trace of a program file's text."""
    words, header = model.parse_hex(text)
    return model.trace_of(words, header)


def write_corpus(directory):
    import os
    os.makedirs(directory, exist_ok=True)
    for name, kind, seed, letters, ad, size in CORPUS:
        text = program_text(kind, seed, letters, size, ad)
        trace = trace_text(text)
        with open(os.path.join(directory, name + ".hex"), "w", newline="\n") as handle:
            handle.write(text)
        with open(os.path.join(directory, name + ".trace"), "w", newline="\n") as handle:
            handle.write(trace)


def soak(first, count):
    """Generates `count` programs from seed `first` on, across every kind,
    configuration and A/D policy, and runs each on the model. Prints a
    line a failure and a summary; returns the number that did not halt."""
    kinds = sorted(WEIGHTS)
    letters = ["mac", "", "mc", "za", "m", "ac", "zc", "mc"]
    failed, records = 0, 0
    for i in range(count):
        seed = first + i
        kind, config = kinds[i % len(kinds)], letters[(i // len(kinds)) % len(letters)]
        ad = ("hw", "svade")[(i // 3) % 2]
        try:
            text = program_text(kind, seed, config, 120, ad)
            records += trace_text(text).count("\n")
        except model.ModelError as why:
            failed += 1
            print("kind=%s seed=%d config=%s ad=%s: %s" % (kind, seed, config or "-", ad, why))
    print("%d programs, %d records, %d did not halt" % (count, records, failed))
    return failed
