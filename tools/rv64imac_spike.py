#!/usr/bin/env python3
"""tools/rv64imac_model.py compared with Spike, retirement by retirement.

Spike (riscv-isa-sim, the RISC-V reference ISA simulator, BSD licence) is
fetched and built by `tools/spike_fetch.sh` into the per-user cache and
used here ONLY as a program: its command line, its --help and the text
its --log-commits writes. Its source was not read, for this tool or for
the model; the model is one reading of the manual, the RTL core another,
and Spike is the third. `tools/rv64imac_model.md` ("Compared with Spike")
has the findings.

WHAT IS RUN

The programs of the committed corpus (tools/rv64imac_gen.py, `CORPUS`),
each built again for Spike's platform (`Gen(..., platform="spike")`): the
same kinds, seeds, configurations and A/D policies, with the device page
replaced. Spike has no halt register, no interrupt register a program
writes, no ARM register and no settable `time`, so:

  memory      RAM at physical 0, 1 MiB, as for the model, less Spike's
              boot ROM at [0x1000, 0x2000), which the code jumps over
  halt        a store of 1 to `tohost` (SPIKE_TOHOST in the generator)
  lines       MSI is the CLINT's `msip`; MTI is `mtimecmp` set to 0
              (raised) or all ones (lowered); MEI and SEI are the PLIC's
              M and S contexts with the UART's source enabled or not
              (the UART, told to interrupt while its transmitter is
              empty, keeps that source pending). From U under Sv39 the
              PLIC is not mapped, and there MEI folds onto MSI and SEI is
              dropped. *Until 2026-12-10 MEI always folded onto MSI and
              SEI was always dropped, because Spike was thought to have
              no line a program could raise for them; `--dump-dts` shows
              the PLIC and the UART behind it, and a program reading
              `mip` showed the line following the enable bit at once.*
  WFI         `Gen.i_wfi`: in M only with a line already up (it retires
              at once), none in S. `Gen.i_prio`: WFI that sleeps, in M
              and S, woken by the timer, armed by setting `mtimecmp` far
              ahead (gen.SPIKE_ARM): Spike runs `mtime` forward to it
              while the hart sleeps, and the model raises MTI when it
              sleeps (`SpikeChoices.do_wfi`) as its ARM register would
  time        never read where the read succeeds
  seed        the `zkr` kind runs with `_zkr` in Spike's --isa and the
              model's Zkr on (N25). Spike's entropy source is its own,
              the model's the RTL bench's script, so each access that
              retires in Spike reads, in the model, the value Spike's
              log gives its destination (`SpikeChoices.csr_read`); what
              is compared is whether each access traps, the mode, and
              `mseccfg`. What Spike logs as `seed` written is not
              compared: its writes are ignored. Added 2026-12-10; before
              that the `zkr` programs ran with Zkr off on both sides,
              every `seed` access an illegal instruction on both, and a
              poll for ES16 never ended (`the model did not halt`)
  triggers    the `trig` kind runs with two triggers on both sides
              (`--triggers=2`, `Config(triggers=2)`), as the RTL core's
              TRIGGERS=2; every other kind with none. Its triggers are
              armed in M with MIE clear, where Spike's never fire
              (`SpikeChoices.trig_quiet`), so `trig_fires`, a directed
              program built here, makes each kind of match fire with MIE
              set. Until 2026-12-11 the `trig` programs ran with none on
              either side and disagreed at their first `tselect` write

The model runs each variant on `SpikePlatform` below, which gives it the
same CLINT registers and `tohost`, and as `SpikeChoices`, the model with
Spike's answer to every point where the two were found to differ and the
manual allows both (tools/rv64imac_model.md lists them, with verdicts).

WHAT IS COMPARED, PER EVENT

  pc, the instruction bits, the privilege mode;
  a trap: its cause and `xtval` (where it went shows in the next event);
  an interrupt: its cause and `xepc`;
  the register written and its value;
  a store: address, size and data (Spike logs a store's virtual address
    and its value at its width);
  a load's address;
  every CSR Spike logs as written by the instruction, against the model's
    value of that CSR afterwards, for the CSRs the model has.

Spike's boot ROM runs a few instructions at 0x1000 before jumping to the
program; the comparison starts at the first record at the program's
entry, 0, and starts the model's `minstret` at the boot ROM's count.

Spike's log is streamed, never held: one event at a time, and Spike is
killed at the model's halt. A run's peak resident memory is printed.

Usage:
    rv64imac_spike.py corpus [--keep DIR]      every corpus program
    rv64imac_spike.py one NAME [--keep DIR]    one corpus program, by name
    rv64imac_spike.py fresh [--count N] [--seed S] [--keep DIR]
    rv64imac_spike.py spike-licence            the head of Spike's LICENSE

`--keep` leaves the ELF files and (the first lines of) Spike's logs in DIR.

Exit status: 0 all agree, 1 a disagreement, 2 skipped (no Spike build),
with the reason printed.
"""

import os
import re
import struct
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import rv64imac_model as model  # noqa: E402
import rv64imac_gen as gen      # noqa: E402

SPIKE_COMMIT = "8d3aef65b44e34d5c34c44ad01ab8cab033cbcbe"
RAM_SIZE = 0x10_0000
# Spike's --instructions: runs stopped far short of a limit of 1.6 million
# (one at 18 000 records), for a reason not looked into; every program
# halts long before this one, and Spike exits at the halt.
SPIKE_LIMIT = 100_000_000
# With --keep, the most lines of Spike's log written for one program.
KEEP_LINES = 400_000
M64 = model.M64


def spike_dir():
    cache = os.environ.get("XDG_CACHE_HOME") or os.path.join(os.path.expanduser("~"), ".cache")
    return os.path.join(cache, "reticle", "spike", SPIKE_COMMIT)


def find_spike():
    """The spike binary, or None."""
    path = os.environ.get("RETICLE_SPIKE") or os.path.join(spike_dir(), "build", "spike")
    return path if os.path.isfile(path) and os.access(path, os.X_OK) else None


# ---------------------------------------------------------------------------
# The program, as an ELF file Spike can load: one segment at 0, and the
# `tohost` / `fromhost` symbols its host interface looks for.
# ---------------------------------------------------------------------------

def elf(segments, entry, symbols):
    """An ELF64 RISC-V executable: a PT_LOAD for each (address, bytes) of
    `segments`, and a symbol table holding `symbols` (name -> address)."""
    shstr = b"\0.text\0.symtab\0.strtab\0.shstrtab\0"
    strtab = b"\0"
    syms = [b"\0" * 24]
    for name, addr in symbols.items():
        offset = len(strtab)
        strtab += name.encode() + b"\0"
        syms.append(struct.pack("<IBBHQQ", offset, 0x10, 0, 1, addr, 8))
    symtab = b"".join(syms)
    nph = len(segments)
    pos = 0x1000
    placed = []
    for addr, data in segments:
        placed.append((addr, pos, data))
        pos += len(data)
        pos += -pos % 0x1000
    sym_off = pos
    str_off = sym_off + len(symtab)
    shs_off = str_off + len(strtab)
    sh_off = shs_off + len(shstr)
    sh_off += -sh_off % 8
    out = bytearray(sh_off + 5 * 64)
    out[0:64] = struct.pack("<4sBBBBB7sHHIQQQIHHHHHH", b"\x7fELF", 2, 1, 1, 0, 0, b"\0" * 7,
                            2, 243, 1, entry, 64, sh_off, 0, 64, 56, nph, 64, 5, 4)
    for i, (addr, off, data) in enumerate(placed):
        out[64 + 56 * i:120 + 56 * i] = struct.pack("<IIQQQQQQ", 1, 7, off, addr, addr,
                                                    len(data), len(data), 0x1000)
        out[off:off + len(data)] = data
    out[sym_off:sym_off + len(symtab)] = symtab
    out[str_off:str_off + len(strtab)] = strtab
    out[shs_off:shs_off + len(shstr)] = shstr
    first_addr, first_off, first = placed[0]
    sections = [
        (0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
        (1, 1, 7, first_addr, first_off, len(first), 0, 0, 4, 0),
        (7, 2, 0, 0, sym_off, len(symtab), 3, 1, 8, 24),
        (15, 3, 0, 0, str_off, len(strtab), 0, 0, 1, 0),
        (23, 3, 0, 0, shs_off, len(shstr), 0, 0, 1, 0),
    ]
    for i, fields in enumerate(sections):
        out[sh_off + 64 * i:sh_off + 64 * (i + 1)] = struct.pack("<IIQQQQIIQQ", *fields)
    return bytes(out)


def segments_of(words):
    """The program's bytes as ELF segments, leaving out Spike's boot ROM
    (the generator keeps it empty)."""
    top = 4 * (max(words) + 1)
    image = bytearray(top)
    for index, word in words.items():
        image[4 * index:4 * index + 4] = struct.pack("<I", word)
    if any(image[gen.SPIKE_ROM:gen.SPIKE_ROM_END]):
        raise model.ModelError("the program has bytes in Spike's boot ROM")
    return [(0, bytes(image[:gen.SPIKE_ROM])),
            (gen.SPIKE_ROM_END, bytes(image[gen.SPIKE_ROM_END:]))]


def program_elf(words):
    return elf(segments_of(words), 0, {"tohost": gen.SPIKE_TOHOST,
                                       "fromhost": gen.SPIKE_TOHOST + 0x40})


# ---------------------------------------------------------------------------
# The model, on Spike's platform.
# ---------------------------------------------------------------------------

class SpikePlatform(model.Platform):
    """RAM at 0; the CLINT's `msip` and `mtimecmp`; the PLIC's source 1
    (the UART) in its two contexts; `tohost`."""

    MSIP = gen.SPIKE_CLINT
    MTIMECMP = gen.SPIKE_CLINT + gen.SPIKE_MTIMECMP
    PLIC = gen.SPIKE_PLIC
    ENABLE0 = gen.SPIKE_PLIC + gen.SPIKE_PLIC_ENABLE
    ENABLE1 = ENABLE0 + 0x80
    PRIORITY1 = gen.SPIKE_PLIC + 4
    THRESHOLD0, THRESHOLD1 = gen.SPIKE_PLIC + 0x20_0000, gen.SPIKE_PLIC + 0x20_1000

    def __init__(self, size=RAM_SIZE):
        model.Platform.__init__(self, size)
        self.msip = 0
        self.mtimecmp = 0
        self.fired = False
        self.plic = {self.ENABLE0: 0, self.ENABLE1: 0, self.PRIORITY1: 0,
                     self.THRESHOLD0: 0, self.THRESHOLD1: 0}
        self.ier = 0

    def armed(self):
        """`mtimecmp` set ahead (gen.SPIKE_ARM): MTI comes up when the
        hart sleeps, which is when Spike runs `mtime` forward to it."""
        return self.mtimecmp not in (0, M64)

    def update(self):
        # mtime is never compared. A program sets mtimecmp to 0 (MTI up),
        # all ones (down), or a multiple of SPIKE_ARM no program reaches
        # but by sleeping in WFI (`fired`).
        uart = bool(self.ier & 2)
        p = self.plic
        mei = uart and p[self.ENABLE0] & 2 and p[self.PRIORITY1] > p[self.THRESHOLD0]
        sei = uart and p[self.ENABLE1] & 2 and p[self.PRIORITY1] > p[self.THRESHOLD1]
        self.lines = (model.LINE_MSI if self.msip & 1 else 0) | (
            model.LINE_MTI if self.mtimecmp == 0 or self.fired else 0) | (
            model.LINE_MEI if mei else 0) | (model.LINE_SEI if sei else 0)

    def read(self, pa, size):
        if pa + size <= len(self.ram):
            return model.Platform.read(self, pa, size)
        return 0

    def write(self, pa, size, value):
        value &= (1 << (8 * size)) - 1
        if pa + size <= len(self.ram):
            self.ram[pa:pa + size] = value.to_bytes(size, "little")
            if pa & ~7 == gen.SPIKE_TOHOST and value:
                self.halted = value
            return
        shift = 8 * (pa & 7)
        lanes = ((1 << (8 * size)) - 1) << shift
        if pa & ~7 == self.MSIP:
            self.msip = (self.msip & ~lanes | value << shift) & M64
        elif pa & ~7 == self.MTIMECMP:
            self.mtimecmp = (self.mtimecmp & ~lanes | value << shift) & M64
            self.fired = False
        elif pa in self.plic and size == 4:
            self.plic[pa] = value
        elif pa == gen.SPIKE_UART_IER and size == 1:
            self.ier = value
        self.update()


class SpikeChoices(model.Hart):
    """The model with Spike's answer wherever the two differ and the
    manual allows both; tools/rv64imac_model.md ("Compared with Spike")
    has the table, with verdicts. Each method below says which.

    Interrupt latency: the manual requires the interrupt conditions to be
    evaluated "in a bounded amount of time" after a line changes, and
    *immediately* after an xRET or an explicit write to a CSR they depend
    on. Spike takes an interrupt raised by a store to its CLINT some
    instructions later (measured, not read), so the comparison may `hold`
    an interrupt the model would take -- but never straight after an
    instruction that obliges the evaluation (`note`)."""

    # mstatus, sstatus, mie, sie, mip, sip, mideleg.
    INTERRUPT_CSRS = (0x300, 0x100, 0x304, 0x104, 0x344, 0x144, 0x303)

    def __init__(self, *args):
        model.Hart.__init__(self, *args)
        self.hold = False
        self.must_evaluate = False    # the last instruction obliges it
        self.fs = 0
        self.spike_seed = None
        self.trig_off = set()         # triggers last written with tdata1 = 0
        self.__init_svadu()

    ADUE = 1 << 61

    def __init_svadu(self):
        self.svadu = self.cfg.ad == "hw"
        self.adue = 0
        if self.svadu:
            self.cfg.ad = "svade"

    def muldiv_next(self):
        return False

    def translate(self, va, kind, prv, update=True):
        # A failing SC under Svadu: Spike sets A and D in the leaf as for
        # one that succeeds; the model sets neither (N13). With
        # `muldiv_next` above never translating, the SC is the model's
        # only caller asking for a store's translation without update.
        if kind == model.STORE:
            update = True
        return model.Hart.translate(self, va, kind, prv, update)

    FS = 3 << 13

    def csr_read(self, addr):
        value = model.Hart.csr_read(self, addr)
        if addr == model.CSR["seed"] and value is not None and self.spike_seed is not None:
            # Zkr's entropy source is the platform's: the model's is the
            # RTL bench's script (N25), Spike's its own. The access reads
            # what Spike read; whether it may, and what it consumes, stay
            # the model's.
            value = self.spike_seed
        elif addr == model.CSR["menvcfg"] and value is not None:
            value |= self.adue
        elif (addr == model.CSR["tdata1"] and value is not None
              and self.tselect in self.trig_off):
            # A trigger written with 0 reads back as type 15, "disabled":
            # Sdtrig's tdata1 says writing 0 "must result in a trigger that
            # is disabled. If this trigger supports multiple types, then the
            # hardware should disable it by changing type to 15." Spike's
            # support types 2-6 and 15 (its tinfo, 0x100807c); the model's
            # only type 2, so its disabled trigger is a type 2 with no
            # match bits. Measured: a write of 0 reads 0xf000000000000000.
            value = 0xF << 60
        elif addr == model.CSR["marchid"]:
            # Spike's marchid; the model's is 0, 'not implemented' (C7).
            value = 5
        elif addr in (model.CSR["mstatus"], model.CSR["sstatus"]):
            # With S mode and no F, mstatus.FS may be writable (it is in
            # Spike) or read-only zero (N1); SD summarises it.
            value |= self.fs | (1 << 63 if self.fs == self.FS else 0)
        return value

    def csr_write(self, addr, value):
        if addr == model.CSR["medeleg"] and self.cfg.c:
            # WARL: with C no fetch can be misaligned, and Spike's bit 0
            # reads zero. The model keeps it writable (N2); both may.
            value &= ~1
        model.Hart.csr_write(self, addr, value)
        if addr in (model.CSR["mstatus"], model.CSR["sstatus"]):
            self.fs = value & self.FS
        if addr in (model.CSR["mcause"], model.CSR["scause"]):
            # WLRL: after a write of a code the hart does not have, a read
            # may return anything. The model keeps bit 63 and a four-bit
            # code (C9); Spike keeps what was written.
            setattr(self, "mcause" if addr == model.CSR["mcause"] else "scause", value & M64)
        if addr == model.CSR["tdata1"] and self.trig_n and self.tselect < self.trig_n:
            if value & M64:
                self.trig_off.discard(self.tselect)
            else:
                self.trig_off.add(self.tselect)
        if addr == model.CSR["menvcfg"] and self.svadu:
            # Svadu: the hart updates A and D only while ADUE is set, and
            # behaves as Svade otherwise.
            self.adue = value & self.ADUE
            self.cfg.ad = "hw" if self.adue else "svade"

    # -- triggers (Sdtrig, N24) ---------------------------------------------

    def trig_quiet(self):
        """Spike's answer to Sdtrig's reentrancy question ("Native
        Triggers": a hart "should implement one of the following two
        solutions"): the first, measured by running -- an action-0 trigger
        does not match in M while mstatus.MIE is 0, nor, with medeleg[3]
        set, in S while SIE is 0. Spike has no `tcontrol` (the second
        solution; reading it is an illegal instruction) and lets medeleg[3]
        be set. The model and the RTL core implement neither (N24), which
        the "should" permits. Every trigger here has action 0 (the model
        forces it, and so does Spike without a debug module)."""
        if self.prv == model.PRV_M:
            return not self.mstatus & model.ST_MIE
        if self.prv == model.PRV_S and self.medeleg & 1 << model.EXC_BREAK:
            return not self.mstatus & model.ST_SIE
        return False

    def check_triggers_exec(self):
        if not self.trig_quiet():
            model.Hart.check_triggers_exec(self)

    def check_triggers_mem(self, va, is_store, size, value):
        if not self.trig_quiet():
            model.Hart.check_triggers_mem(self, va, is_store, size, value)

    def pending_interrupt(self):
        if self.hold:
            return None
        return model.Hart.pending_interrupt(self)

    def do_wfi(self):
        # The timer armed ahead fires when the hart sleeps: Spike runs
        # `mtime` forward to `mtimecmp` (measured, gen.SPIKE_ARM). This
        # stands for the model platform's ARM register.
        if not self.mip() & self.mie and self.plat.armed():
            self.plat.fired = True
            self.plat.update()
        model.Hart.do_wfi(self)

    def note(self, rec):
        """Whether `rec` obliges an immediate evaluation: an xRET, or a
        CSR instruction that writes one of INTERRUPT_CSRS."""
        insn = rec.insn if rec is not None and not rec.trap else 0
        self.must_evaluate = False
        if insn in (0x3020_0073, 0x1020_0073):
            self.must_evaluate = True
        elif insn & 0x7F == 0x73 and insn >> 12 & 3 and insn >> 20 in self.INTERRUPT_CSRS:
            f3, rs1 = insn >> 12 & 7, insn >> 15 & 31
            self.must_evaluate = f3 & 3 == 1 or rs1 != 0


# ---------------------------------------------------------------------------
# Spike's log: `-l` writes a line for every instruction it starts, and
# `--log-commits` one for every one that retires, then any exception.
# ---------------------------------------------------------------------------

EXCEPTIONS = {
    "trap_instruction_address_misaligned": 0, "trap_instruction_access_fault": 1,
    "trap_illegal_instruction": 2, "trap_breakpoint": 3,
    "trap_load_address_misaligned": 4, "trap_load_access_fault": 5,
    "trap_store_address_misaligned": 6, "trap_store_access_fault": 7,
    "trap_user_ecall": 8, "trap_supervisor_ecall": 9, "trap_machine_ecall": 11,
    "trap_instruction_page_fault": 12, "trap_load_page_fault": 13,
    "trap_store_page_fault": 15,
}

RE_START = re.compile(r"core +\d+: 0x([0-9a-f]+) \(0x([0-9a-f]+)\)")
RE_COMMIT = re.compile(r"core +\d+: (\d) 0x([0-9a-f]+) \(0x([0-9a-f]+)\)(.*)$")
RE_EXC = re.compile(r"core +\d+: exception (\S+?)(?: #(\d+))?, epc 0x([0-9a-f]+)$")
RE_TVAL = re.compile(r"core +\d+: +tval 0x([0-9a-f]+)$")
RE_WRITE = re.compile(r"(x\d+|c\d+_\w+|mem) +(0x[0-9a-f]+)(?: (0x[0-9a-f]+))?")


class Event:
    """One retirement, trap or interrupt, as either side saw it."""

    __slots__ = ("kind", "pc", "insn", "mode", "regs", "loads", "stores", "csrs", "cause",
                 "tval", "line")

    def __init__(self, kind, pc):
        self.kind, self.pc = kind, pc       # kind: "rec", "trap" or "irq"
        self.insn = self.mode = self.cause = self.tval = None
        self.regs, self.loads, self.stores, self.csrs = {}, [], [], {}
        self.line = 0

    def __repr__(self):
        parts = ["%s pc=%x" % (self.kind, self.pc)]
        for name in ("insn", "mode", "cause", "tval"):
            value = getattr(self, name)
            if value is not None:
                parts.append("%s=%x" % (name, value))
        if self.regs:
            parts.append("regs=" + ",".join("x%d=%x" % kv for kv in sorted(self.regs.items())))
        if self.loads:
            parts.append("loads=" + ",".join("%x" % a for a in self.loads))
        if self.stores:
            parts.append("stores=" + ",".join("%x/%d=%x" % kv for kv in self.stores))
        if self.csrs:
            parts.append("csrs=" + ",".join("%x=%x" % kv for kv in sorted(self.csrs.items())))
        return " ".join(parts)


def parse_spike(lines, state):
    """Spike's events, one at a time, from an iterable of log lines: a
    generator, so that nothing of the log is held but the event being
    built. `state["boot"]` counts the instructions retired before the
    program's entry (the boot ROM's), known once the first event is out."""
    started, last_start, held = False, None, None
    state["boot"] = 0
    for number, line in enumerate(lines, 1):
        m = RE_TVAL.match(line)
        if m:
            if held is not None:
                held.tval = int(m.group(1), 16)
                yield held
                held = None
            continue
        if held is not None:
            yield held
            held = None
        m = RE_COMMIT.match(line)
        if m:
            pc = int(m.group(2), 16)
            if not started and pc != 0:
                state["boot"] += 1
                continue
            started = True
            ev = Event("rec", pc)
            ev.mode, ev.insn, ev.line = int(m.group(1)), int(m.group(3), 16), number
            for kind, a, b in RE_WRITE.findall(m.group(4)):
                if kind == "mem":
                    if b:
                        ev.stores.append((int(a, 16), (len(b) - 2) // 2, int(b, 16)))
                    else:
                        ev.loads.append(int(a, 16))
                elif kind[0] == "x":
                    ev.regs[int(kind[1:])] = int(a, 16)
                else:
                    ev.csrs[int(kind[1:].split("_")[0])] = int(a, 16)
            last_start = None
            yield ev
            continue
        m = RE_START.match(line)
        if m:
            last_start = (int(m.group(1), 16), int(m.group(2), 16))
            continue
        m = RE_EXC.match(line)
        if m:
            if not started:
                raise model.ModelError("a trap in Spike's boot ROM, line %d" % number)
            epc = int(m.group(3), 16)
            if m.group(1) == "interrupt":
                ev = Event("irq", epc)
                ev.cause = int(m.group(2))
            else:
                if m.group(1) not in EXCEPTIONS:
                    raise model.ModelError("Spike's exception %r is not known here" % m.group(1))
                ev = Event("trap", epc)
                ev.cause, ev.tval = EXCEPTIONS[m.group(1)], 0
                if last_start is not None and last_start[0] == epc:
                    ev.insn = last_start[1]
            ev.line = number
            last_start = None
            held = ev            # its tval, if any, is on the next line
    if held is not None:
        yield held


def kept(lines, path, cap=KEEP_LINES):
    """`lines`, written to `path` as they pass, up to `cap` of them."""
    with open(path, "w") as handle:
        for n, line in enumerate(lines):
            if n < cap:
                handle.write(line)
            yield line


def spike_command(spike, elf_path, isa, limit, triggers=0):
    return [spike, "--isa=" + isa, "--pmpregions=0", "--no-dm", "--triggers=%d" % triggers,
            "-m0:%#x,%#x:%#x" % (gen.SPIKE_ROM, gen.SPIKE_ROM_END, RAM_SIZE - gen.SPIKE_ROM_END),
            "-l", "--log-commits", "--instructions=%d" % limit, elf_path]


def isa_for(letters, ad, zkr=False):
    """Spike's --isa for a configuration and an A/D policy. Svade: a leaf
    with A clear, or D clear under a store, faults. Svadu: the hart sets
    them, once `menvcfg.ADUE` is set (see `Gen.prologue`). Zkr for the
    `zkr` kind, as the RTL core's EXT_ZKR."""
    isa = "rv64i" + "".join(x for x in "mac" if x in letters)
    isa += "_zicsr_zifencei_zicntr_zihpm"
    # Svinval, Svnapot and Svpbmt: the model has all three, always (N17,
    # N18, N19), and so does the RTL core. Without them Spike's
    # menvcfg.PBMTE is read-only zero where the model's is writable, which
    # `mc_mix` showed (a write of PBMTE read back 0 in Spike); the manual's
    # `menvcfg` section makes PBMTE read-only zero only "if Svpbmt is not
    # implemented". Added 2026-12-11.
    isa += "_svinval_svnapot_svpbmt"
    if "z" in letters:
        isa += "_zmmul"
    if zkr:
        isa += "_zkr"
    return isa + ("_svade" if ad == "svade" else "_svadu")


def seed_access(insn):
    """Whether `insn` is a CSR instruction naming `seed` (0x015)."""
    return (insn is not None and insn & 0x7F == 0x73 and (insn >> 12) & 3 != 0
            and insn >> 20 == model.CSR["seed"])


# ---------------------------------------------------------------------------
# The model's events, in step with Spike's.
# ---------------------------------------------------------------------------

def model_event(hart, pc, rec):
    """The model's step as an Event; `rec` None for an interrupt."""
    to_s = hart.prv == model.PRV_S
    if rec is None:
        ev = Event("irq", pc)
        ev.cause = (hart.scause if to_s else hart.mcause) & 0xF
        return ev
    if rec.trap:
        ev = Event("trap", rec.pc)
        ev.cause = (hart.scause if to_s else hart.mcause) & 0xF
        ev.tval = hart.stval if to_s else hart.mtval
        ev.insn = rec.insn or None
        ev.mode = rec.mode
        return ev
    ev = Event("rec", rec.pc)
    ev.insn, ev.mode = rec.insn, rec.mode
    if rec.rd:
        ev.regs[rec.rd] = rec.rdv
    if rec.rmask:
        low = (rec.rmask & -rec.rmask).bit_length() - 1
        ev.loads.append(rec.maddr + low)
    if rec.wmask:
        low = (rec.wmask & -rec.wmask).bit_length() - 1
        size = bin(rec.wmask).count("1")
        ev.stores.append((rec.maddr + low, size, rec.wdata >> (8 * low) & ((1 << 8 * size) - 1)))
    return ev


class Result:
    def __init__(self, name):
        self.name = name
        self.records = self.traps = self.irqs = self.csrs = self.late = 0
        self.taken_late = self.never = self.longest = 0
        self.csrs_unknown = {}
        self.diffs = []          # (spike event, model event, what)


def compare(name, words, header, spike, workdir, limit=400_000, keep=False):
    """Runs one Spike variant on both and compares them event by event."""
    res = Result(name)
    letters = header.get("config", "mac")
    ad = header.get("ad", "svade")
    zkr = header.get("zkr", False)
    triggers = header.get("triggers", 0)
    elf_path = os.path.join(workdir, name + ".elf")
    with open(elf_path, "wb") as handle:
        handle.write(program_elf(words))
    cmd = spike_command(spike, elf_path, isa_for(letters, ad, zkr), SPIKE_LIMIT, triggers)
    # Spike's log is read as it is written and never held: the comparison
    # stops reading at the model's halt (or the first mismatches) and
    # kills Spike, which would otherwise spin in the program's halt loop.
    proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.PIPE, text=True, bufsize=1 << 16)
    try:
        lines = proc.stderr
        if keep:
            lines = kept(lines, os.path.join(workdir, name + ".spike.log"))
        state = {}
        run_model(res, words, letters, ad, parse_spike(lines, state), state, limit, zkr,
                  triggers)
    finally:
        proc.kill()
        proc.wait()
        proc.stderr.close()
    return res


def run_model(res, words, letters, ad, events, state, limit, zkr=False, triggers=0):
    """Steps the model in step with Spike's `events`, into `res`."""
    cfg = model.Config(letters, ad=ad, asid_bits=16, lr_exact=True, zkr=zkr, triggers=triggers)
    plat = SpikePlatform()
    for index, word in words.items():
        plat.write(4 * index, 4, word)
    hart = SpikeChoices(cfg, plat)
    first = next(events, None)
    if first is None:
        res.diffs.append((None, None, "Spike wrote no record of the program"))
        return
    # Spike's boot ROM retired `boot` instructions before the entry.
    hart.minstret = state["boot"]
    # mstatus.MPP at reset is the implementation's (the manual resets
    # only MIE and MPRV): Spike's is U, the model's M (N16).
    hart.mstatus &= ~(3 << model.ST_MPP_SHIFT)
    i = waited = 0
    theirs = first
    while plat.halted is None:
        if i >= limit:
            res.diffs.append((None, None, "the model did not halt"))
            break
        if theirs is None:
            res.diffs.append((None, None, "Spike's log ends first"))
            break
        # An interrupt the model would take here and Spike does not yet:
        # allowed while the manual lets the hart wait (`SpikeChoices`).
        hart.hold = False
        pending = model.Hart.pending_interrupt(hart) is not None
        if theirs.kind != "irq" and not hart.must_evaluate and pending:
            hart.hold = True
            res.late += 1
            waited += 1
        elif waited:
            # The end of a wait: Spike took it, or it went away first.
            if theirs.kind == "irq":
                res.taken_late += 1
                res.longest = max(res.longest, waited)
            else:
                res.never += 1
            waited = 0
        pc = hart.pc
        # Zkr: the access reads what Spike's entropy source gave it.
        hart.spike_seed = None
        if zkr and theirs.kind == "rec" and seed_access(theirs.insn):
            hart.spike_seed = theirs.regs.get((theirs.insn >> 7) & 31)
        try:
            rec = hart.step()
        except model.ModelError as why:
            res.diffs.append((theirs, None, "the model stopped: %s" % why))
            break
        hart.note(rec)
        mine = model_event(hart, pc, rec)
        i += 1
        what = differences(theirs, mine, hart, res)
        if what:
            res.diffs.append((theirs, mine, what))
            if len(res.diffs) >= 5:
                break
        if mine.kind == "rec":
            res.records += 1
        elif mine.kind == "trap":
            res.traps += 1
        else:
            res.irqs += 1
        theirs = next(events, None)


def differences(theirs, mine, hart, res):
    """What differs between two events, as text, or ""."""
    if theirs.kind != mine.kind:
        return "Spike %s, the model %s" % (theirs.kind, mine.kind)
    out = []
    if theirs.pc != mine.pc:
        out.append("pc")
    if theirs.cause != mine.cause:
        out.append("cause")
    if theirs.kind == "trap" and theirs.tval != mine.tval:
        out.append("tval")
    if theirs.insn is not None and mine.insn is not None and theirs.insn != mine.insn:
        out.append("insn")
    if theirs.kind == "rec":
        if theirs.mode != mine.mode:
            out.append("mode")
        if theirs.regs != mine.regs:
            out.append("rd")
        if theirs.stores != mine.stores:
            out.append("store")
        if theirs.loads != mine.loads:
            out.append("load")
        for addr, value in sorted(theirs.csrs.items()):
            if addr == model.CSR["seed"]:
                # What Spike logs as `seed` written is not a value of the
                # CSR: its writes are ignored (N25), and a read is the
                # source's next value, which is Spike's own.
                res.csrs_unknown[addr] = res.csrs_unknown.get(addr, 0) + 1
                continue
            ours = hart.csr_read(addr)
            if ours is None:
                res.csrs_unknown[addr] = res.csrs_unknown.get(addr, 0) + 1
                continue
            res.csrs += 1
            if ours != value:
                out.append("csr %#x: Spike %x, the model %x" % (addr, value, ours))
    return ", ".join(out)


def trig_fires():
    """A directed program for Sdtrig (N24), Spike's platform only: the
    `trig` kind arms its triggers in M with mstatus.MIE clear, where
    Spike's triggers stay quiet (`SpikeChoices.trig_quiet`), so in the
    corpus no trigger fires on either side. Here each kind of match is
    armed in M with MIE set (and `mie` 0, so no interrupt is taken) and
    made to fire: an execute address, a load address, a store address,
    a 64-bit store-data value; then the same load with MIE clear, which
    must not fire in Spike's reading, and a load of another address,
    which fires in nobody's. The handler (MIE clear, so quiet) steps over
    the instruction and returns with MRET, which sets MIE again. `tdata1`
    is read back after each arm. Added 2026-12-11."""
    a = gen.Asm()
    handler, start, data = a.new_label(), a.new_label(), 0x8000
    a.jal(0, start)
    a.label(handler)
    a.csr("csrrs", 28, 0x341, 0)                    # mepc
    a.opi("addi", 28, 28, 4)
    a.csrw(0x341, 28)
    a.csr("csrrs", 29, 0x342, 0)                    # mcause
    a.csr("csrrs", 30, 0x343, 0)                    # mtval
    a.emit32(gen.MRET)
    a.label(start)
    a.la(5, handler)
    a.csrw(0x305, 5)                                # mtvec
    a.li(7, data)
    a.li(8, 0x1234_5678_9ABC_DEF0)
    a.csr("csrrsi", 0, 0x300, 8)                    # MIE
    m2 = gen.TRIG_TYPE2 | gen.TRIG_M

    def arm(index, tdata2_reg, tdata1):
        a.opi("addi", 4, 0, index)
        a.csrw(0x7A0, 4)
        a.csrw(0x7A2, tdata2_reg)
        a.li(9, tdata1)
        a.csrw(0x7A1, 9)
        a.csr("csrrs", 10, 0x7A1, 0)                # read back

    target = a.new_label()
    a.la(6, target)
    arm(0, 6, m2 | gen.TRIG_EXEC)
    a.label(target)
    a.opi("addi", 11, 0, 1)                         # fires; skipped
    a.csrw(0x7A1, 0)
    arm(1, 7, m2 | gen.TRIG_LOAD)
    a.load("ld", 12, 7, 0)                          # fires
    a.csr("csrrci", 0, 0x300, 8)
    a.load("ld", 13, 7, 0)                          # MIE clear: quiet in Spike
    a.csr("csrrsi", 0, 0x300, 8)
    a.load("ld", 14, 7, 8)                          # another address: no match
    a.csrw(0x7A1, 0)
    arm(0, 7, m2 | gen.TRIG_STORE)
    a.store("sd", 8, 7, 0)                          # fires; the store not made
    a.csrw(0x7A1, 0)
    arm(1, 8, m2 | gen.TRIG_STORE | gen.TRIG_SELECT)
    a.store("sd", 0, 7, 16)                         # data 0: no match
    a.store("sd", 8, 7, 24)                         # data matches: fires
    a.csrw(0x7A1, 0)
    a.load("ld", 15, 7, 0)
    a.load("ld", 16, 7, 24)
    a.li(17, gen.SPIKE_TOHOST)
    a.opi("addi", 18, 0, 1)
    a.store("sd", 18, 17, 0)
    spin = a.new_label()
    a.label(spin)
    a.jal(0, spin)
    words = {}
    for pc, half in a.image().items():
        words[pc // 4] = words.get(pc // 4, 0) | half << (16 * (pc // 2 & 1))
    return words


def corpus_variants():
    for name, kind, seed, letters, ad, size in gen.CORPUS:
        words = gen.build(kind, seed, letters, size, ad, "spike")
        yield name, words, {"config": letters, "ad": ad, "zkr": kind == "zkr",
                            "triggers": 2 if kind == "trig" else 0}
    yield "trig_fires", trig_fires(), {"config": "mac", "ad": "svade", "triggers": 2}


def fresh_variants(first, count):
    """Fresh programs, chosen as `rv64imac_gen.soak` chooses them: every
    kind, configuration and A/D policy in turn."""
    kinds = sorted(gen.WEIGHTS)
    configs = ["mac", "", "mc", "za", "m", "ac", "zc", "mc"]
    for i in range(count):
        seed = first + i
        kind, letters = kinds[i % len(kinds)], configs[(i // len(kinds)) % len(configs)]
        ad = ("hw", "svade")[(i // 3) % 2]
        name = "%s/%d/%s/%s" % (kind, seed, letters or "-", ad)
        try:
            words = gen.build(kind, seed, letters, 120, ad, "spike")
        except model.ModelError as why:
            # The generator refuses some programs (a compressed branch
            # that does not reach): a generator limit, not a comparison.
            yield name, None, str(why)
            continue
        yield name, words, {"config": letters, "ad": ad, "zkr": kind == "zkr",
                            "triggers": 2 if kind == "trig" else 0}


def report(res):
    status = "agree" if not res.diffs else "DIFFER"
    line = "%-11s %s: %d records, %d traps, %d interrupts, %d CSR writes compared; " \
        "held: %d taken late (at most %d boundaries), %d never taken" % (
            res.name, status, res.records, res.traps, res.irqs, res.csrs, res.taken_late,
            res.longest, res.never)
    if res.csrs_unknown:
        line += "; CSRs the model has not: " + ",".join(
            "%#x" % a for a in sorted(res.csrs_unknown))
    print(line)
    for theirs, mine, what in res.diffs:
        print("   %s" % what)
        if theirs is not None:
            print("     Spike (log line %d): %r" % (theirs.line, theirs))
        if mine is not None:
            print("     model: %r" % mine)


def main(argv):
    import argparse
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = parser.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("corpus")
    p.add_argument("--keep", help="a directory to keep the ELF files and logs in")
    p = sub.add_parser("one")
    p.add_argument("name")
    p.add_argument("--keep")
    p = sub.add_parser("fresh")
    p.add_argument("--count", type=int, default=40)
    p.add_argument("--seed", type=int, default=5000)
    p.add_argument("--keep")
    sub.add_parser("spike-licence")
    args = parser.parse_args(argv)
    spike = find_spike()
    if spike is None:
        print("skipping: no Spike build (run tools/spike_fetch.sh, or set RETICLE_SPIKE)")
        return 2
    if args.cmd == "spike-licence":
        with open(os.path.join(os.path.dirname(os.path.dirname(spike)), "LICENSE")) as handle:
            print("".join(handle.readlines()[:4]), end="")
        return 0
    workdir = args.keep or tempfile.mkdtemp(prefix="rv64spike-")
    os.makedirs(workdir, exist_ok=True)
    total = Result("total")
    failed = not_built = 0
    programs = (fresh_variants(args.seed, args.count) if args.cmd == "fresh"
                else corpus_variants())
    for name, words, header in programs:
        if args.cmd == "one" and name != args.name:
            continue
        if words is None:
            print("%-11s not built: %s" % (name, header))
            not_built += 1
            continue
        res = compare(name.replace("/", "_"), words, header, spike, workdir,
                      keep=bool(args.keep))
        res.name = name
        report(res)
        total.records += res.records
        total.traps += res.traps
        total.irqs += res.irqs
        total.csrs += res.csrs
        total.taken_late += res.taken_late
        total.never += res.never
        failed += bool(res.diffs)
    print("%d records, %d traps, %d interrupts, %d CSR writes compared; %d interrupts taken "
          "late, %d never taken; %d programs differ, %d not built"
          % (total.records, total.traps, total.irqs, total.csrs, total.taken_late, total.never,
             failed, not_built))
    try:
        import resource
        print("peak resident memory: this process %d MiB, the largest Spike %d MiB" % (
            resource.getrusage(resource.RUSAGE_SELF).ru_maxrss // 1024,
            resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss // 1024))
    except ImportError:
        pass
    if not args.keep:
        import shutil
        shutil.rmtree(workdir, ignore_errors=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
