#!/usr/bin/env python3
"""Runs `armv4t_model.py` against the SingleStepTests ARM7TDMI vectors.

The vectors (https://github.com/SingleStepTests/ARM7TDMI, MIT licence) are
used as black-box data: an initial state, one opcode, the data the
instruction read, and the state and the writes afterwards. They are never
committed; `tests/ip_armv4t.rs` says where they are looked for, and this
script takes the directory holding the `.json.bin` files as its argument.

Only the *architectural* result is compared -- the registers of every
mode, the CPSR, the SPSRs, the address of the next instruction, and the
data accesses in order. The vectors' cycle numbers and access kinds are
not read: the core this model stands for makes no cycle claim.

Each test falls in one of five bins:

  agree      the model's result is the vector's
  flag       it differs only in a flag the manual leaves UNPREDICTABLE
             after a defined instruction: C after MUL, MLA and the long
             multiplies, V after the long ones. The model leaves them
             alone
  choice     it differs, and the model had flagged the instruction
             UNPREDICTABLE in that state -- the manual does not decide it
  manual     it differs because the model follows the manual and the
             vector does not: the Thumb conditional branch with condition
             1110, which the manual defines as an undefined instruction
             and the vectors execute as a branch
  DISAGREE   anything else. There are none

Reserved bits of the status registers are not compared: the model does not
store them, and bit 4 of the mode field reads as one.

`--expect OUT` writes, for every class, the model's own result for each
test that is not in the first bin, which is what `tests/ip_armv4t.rs`
holds the core to on those tests.

Usage:
  armv4t_sst.py DIR [--limit N] [--only PART] [--class NAME] [--show K]
                [--expect OUT] [-v]

`--only` takes every class whose name contains PART, `--class` the one
class of exactly that name.
"""

import glob
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import armv4t_model as A  # noqa: E402

MAGIC = 0xD33DBAE0


def tests_of(path, limit=None):
    """The tests of one `.json.bin` file, as dictionaries."""
    with open(path, "rb") as f:
        b = f.read()
    magic, count = struct.unpack_from("<II", b, 0)
    if magic != MAGIC:
        raise ValueError("%s: not a SingleStepTests file" % path)
    p = 8
    for _ in range(count if limit is None else min(count, limit)):
        full = struct.unpack_from("<i", b, p)[0]
        q = p + 4
        t = {}
        for key in ("initial", "final"):
            size = struct.unpack_from("<i", b, q)[0]
            t[key] = struct.unpack_from("<40I", b, q + 8)
            q += size
        size, _, n = struct.unpack_from("<iii", b, q)
        t["transactions"] = [struct.unpack_from("<6I", b, q + 12 + 24 * j)
                             for j in range(n)]
        q += size
        t["opcode"], t["base"] = struct.unpack_from("<II", b, q + 8)
        yield t
        p += full


# Where each field of a vector's state lives in the model's register file.
def load_state(cpu, s):
    for r in range(15):
        cpu.regs[A.phys(A.USR, r)] = s[r]
    for i in range(7):
        cpu.regs[A.phys(A.FIQ, 8 + i)] = s[16 + i]
    for k, mode in enumerate((A.SVC, A.ABT, A.IRQ, A.UND)):
        cpu.regs[A.phys(mode, 13)] = s[23 + 2 * k]
        cpu.regs[A.phys(mode, 14)] = s[24 + 2 * k]
    cpu.cpsr = A.psr(s[31])
    # The vectors' order is fiq, svc, abt, irq, und.
    for k, mode in enumerate((A.FIQ, A.SVC, A.ABT, A.IRQ, A.UND)):
        cpu.spsr[A.SPSR_SLOT[mode]] = A.psr(s[32 + k])


def state_of(cpu):
    out = [cpu.regs[A.phys(A.USR, r)] for r in range(15)]
    out.append(cpu.pc)
    out += [cpu.regs[A.phys(A.FIQ, 8 + i)] for i in range(7)]
    for mode in (A.SVC, A.ABT, A.IRQ, A.UND):
        out += [cpu.regs[A.phys(mode, 13)], cpu.regs[A.phys(mode, 14)]]
    out.append(cpu.cpsr)
    out += [cpu.spsr[A.SPSR_SLOT[m]] for m in (A.FIQ, A.SVC, A.ABT, A.IRQ, A.UND)]
    return out


FIELDS = (["r%d" % i for i in range(15)] + ["next"] +
          ["r%d_fiq" % i for i in range(8, 15)] +
          ["r13_svc", "r14_svc", "r13_abt", "r14_abt", "r13_irq", "r14_irq",
           "r13_und", "r14_und", "cpsr", "spsr_fiq", "spsr_svc", "spsr_abt",
           "spsr_irq", "spsr_und"])


class VectorBus:
    """The memory one test implies: its opcode, and its transactions."""

    def __init__(self, t, thumb):
        self.t = t
        self.thumb = thumb
        self.reads = [x for x in t["transactions"] if x[0] == 1]
        self.writes = [x for x in t["transactions"] if x[0] == 2]
        self.made = []
        self.problem = None

    def fetch(self, addr):
        base = self.t["base"]
        if addr == base & ~3:
            if self.thumb:
                return (self.t["opcode"] & 0xFFFF) << (8 * (base & 2)), False
            return self.t["opcode"], False
        return addr, False

    def read(self, addr):
        if not self.reads:
            self.problem = "a read the vector does not have"
            return 0
        _, size, a, data, _, _ = self.reads.pop(0)
        if a & ~3 != addr:
            self.problem = "read of %08x, the vector reads %08x" % (addr, a)
        if size == 4:
            return data
        if size == 2:
            return (data & 0xFFFF) << (8 * (a & 2))
        return (data & 0xFF) << (8 * (a & 3))

    def write(self, addr, be, data):
        self.made.append((addr, be, data))

    def check_writes(self):
        if len(self.made) != len(self.writes):
            return "%d writes, the vector has %d" % (len(self.made),
                                                    len(self.writes))
        for (addr, be, data), (_, size, a, d, _, _) in zip(self.made,
                                                           self.writes):
            if a & ~3 != addr:
                return "write to %08x, the vector writes %08x" % (addr, a)
            if size == 4:
                want_be, mask, shift = 0xF, A.M32, 0
            elif size == 2:
                want_be, mask, shift = 3 << (a & 2), 0xFFFF, 8 * (a & 2)
            else:
                want_be, mask, shift = 1 << (a & 3), 0xFF, 8 * (a & 3)
            if be != want_be or (data >> shift) & mask != d & mask:
                return "write %08x be %x data %08x, the vector writes " \
                       "%d bytes of %08x at %08x" % (addr, be, data, size, d, a)
        return None


def manual_wins(t):
    """The vectors the manual overrules."""
    thumb = bool(t["initial"][31] & A.T_BIT)
    return thumb and t["opcode"] & 0xFF00 == 0xDE00


def run(t):
    """One test: (bin, what differed, the model's state, its writes)."""
    s = t["initial"]
    thumb = bool(s[31] & A.T_BIT)
    bus = VectorBus(t, thumb)
    cpu = A.Cpu(bus)
    load_state(cpu, s)
    cpu.pc = (s[15] - (4 if thumb else 8)) & A.M32
    cpu.pc = t["base"] & (~1 if thumb else ~3)
    rec = cpu.event()
    got = state_of(cpu)
    want = list(t["final"][:37])
    final_thumb = bool(want[31] & A.T_BIT)
    want[15] = (want[15] - (4 if final_thumb else 8)) & (~1 if final_thumb else ~3) & A.M32
    got[15] &= ~1 if final_thumb else ~3
    for k in range(31, 37):
        want[k] = A.psr(want[k])
    diffs = ["%s %08x, vector %08x" % (FIELDS[k], got[k], want[k])
             for k in range(37) if got[k] != want[k]]
    problem = bus.problem or bus.check_writes()
    if problem:
        diffs.append(problem)
    if bus.reads:
        diffs.append("%d reads of the vector not made" % len(bus.reads))
    what = "; ".join(diffs)
    if not diffs:
        kind = "agree"
    elif rec.unpredictable:
        kind = "choice"
    elif manual_wins(t):
        kind = "manual"
    elif not problem and not bus.reads and \
            [k for k in range(37) if got[k] != want[k]] == [31] and \
            (got[31] ^ want[31]) & ~cpu.open_flags == 0:
        kind = "flag"
    else:
        kind = "DISAGREE"
    return kind, what, got, bus.made


def main(argv):
    if not argv:
        print(__doc__)
        return 2
    where = argv[0]
    limit = None
    only = None
    exactly = None
    show = 3
    expect = None
    verbose = False
    i = 1
    while i < len(argv):
        if argv[i] == "--limit":
            limit = int(argv[i + 1])
        elif argv[i] == "--only":
            only = argv[i + 1]
        elif argv[i] == "--class":
            exactly = argv[i + 1]
        elif argv[i] == "--show":
            show = int(argv[i + 1])
        elif argv[i] == "--expect":
            expect = argv[i + 1]
        elif argv[i] == "-v":
            verbose = True
            i -= 1
        i += 2
    files = sorted(glob.glob(os.path.join(where, "*.json.bin")))
    if not files:
        print("no .json.bin files in %s" % where)
        return 2
    bad = 0
    bins = ("agree", "flag", "choice", "manual", "DISAGREE")
    print("%-30s %7s %7s %7s %7s %7s %8s" % (("class", "tests") + bins))
    totals = dict.fromkeys(bins, 0)
    for path in files:
        name = os.path.basename(path)[:-9]
        if only and only not in name:
            continue
        if exactly and exactly != name:
            continue
        counts = dict.fromkeys(bins, 0)
        shown = []
        lines = []
        for index, t in enumerate(tests_of(path, limit)):
            kind, what, got, made = run(t)
            counts[kind] += 1
            if kind == "agree":
                continue
            if expect:
                lines.append("%d %s %s |%s" % (
                    index, kind, " ".join("%08x" % v for v in got),
                    "".join(" %08x:%x:%08x" % w for w in made)))
            if len(shown) < show and (kind == "DISAGREE" or verbose):
                shown.append("  %-8s %08x cpsr %08x: %s" % (
                    kind, t["opcode"], t["initial"][31], what))
        if expect:
            with open(os.path.join(expect, name + ".expect"), "w") as f:
                f.write("".join(line + "\n" for line in lines))
        bad += counts["DISAGREE"]
        for b in bins:
            totals[b] += counts[b]
        print("%-30s %7d %7d %7d %7d %7d %8d" % (
            (name, sum(counts.values())) + tuple(counts[b] for b in bins)))
        for line in shown:
            print(line)
    print("%-30s %7d %7d %7d %7d %7d %8d" % (
        ("total", sum(totals.values())) + tuple(totals[b] for b in bins)))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
