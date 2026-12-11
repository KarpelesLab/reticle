#!/usr/bin/env python3
"""An instruction-set model of a Linux-capable RV64IMAC hart.

Written from the ratified manuals and from nothing else:

    The RISC-V Instruction Set Manual, Volume I: Unprivileged Architecture
        RV64I, "M", "A", "C", "Zicsr", "Zifencei", "Zicntr"
    The RISC-V Instruction Set Manual, Volume II: Privileged Architecture
        (version 1.12, the `Priv-v1.12` sources): machine and supervisor
        level, for a hart with M, S and U modes and Sv39

No other model's or core's source was read. It is the oracle the RTL
core `ip/cpu/rv64imac` is to be held to retirement by retirement, and it
was written without reading that core, so that the two are separate
readings of the same text. `tools/rv64imac_model.md` says what was
checked against what and what was only read.

One instruction at a time; no pipeline, no TLB, no queue. A 32-bit
instruction is recognised by a (mask, match) pair typed from the
manual's listings; a compressed one is executed from its own field
layout, never by expanding it.

THE HART
========

RV64I, M (or Zmmul, or neither), A, C (each optional, see "Config"),
Zicsr, Zifencei, Zicntr (`cycle`, `time`, `instret`); privilege modes M,
S and U, always; `medeleg` / `mideleg`; Sv39 (and Bare); no PMP, no
debug module, no F or D.

CHOICES THE MANUALS LEAVE OPEN
==============================

Carried over from `ip/cpu/rv32imac/README.md` ("Privileged
architecture"), where they still apply:

  C1. An interrupt is taken at the first instruction boundary at which it
      is pending and enabled; the instruction there has not run and is
      `xepc`. In this model that is the boundary after the instruction
      whose effect made it pending and enabled (a CSR write, an xRET, a
      store to the interrupt device) -- except that it is not taken
      before a multiply or divide the hart implements: that instruction
      runs, and the interrupt is taken at the first boundary after it
      that is not before another. The RTL core cannot take one there
      without throwing away up to sixty-six clocks of division, which
      under interrupts that come faster than that never finishes; the
      manual puts no bound on when a pending interrupt is taken, so the
      two were made to agree on this (tools/rv64imac_model.md, "Compared
      with the RTL core").
  C2. WFI waits until `mip & mie` is non-zero, whether or not interrupts
      are globally enabled or delegated, and then retires.
  C3. Misaligned loads, stores, LR, SC and AMOs trap (4, or 6 for SC and
      the AMOs; 4 for LR); nothing is emulated. Misalignment is checked
      before translation, so a misaligned access never page-faults (the
      "optionally higher" row of the priority table).
  C4. Access faults (1, 5, 7) come from the platform's FAULT register
      (N21); there is no PMP (`pmpcfg*` and `pmpaddr*` do not exist). A
      physical address that is not armed to fault, and is neither RAM nor a
      device, reads zero and ignores writes.
  C5. The LR reservation is lost by SC (whatever its outcome), by any
      trap and by MRET and SRET; a store by the hart itself does not
      lose it.
  C6. `mtval` / `stval` receive: the instruction's bits on an illegal
      instruction (sixteen of them for a compressed one), the pc on
      EBREAK and C.EBREAK, the faulting virtual address on a misaligned
      access or a page fault, and 0 on ECALL and on every interrupt.
  C7. `misa` is read-only. `mvendorid`, `marchid`, `mimpid`, `mhartid`,
      `mconfigptr` read zero. `mcountinhibit`, `mhpmcounter3..31`,
      `mhpmevent3..31` and `hpmcounter3..31` exist, read zero and ignore
      writes. Debug and trigger registers do not exist. A CSR that does
      not exist is an illegal instruction.
  C8. MPP is WARL over {U, S, M}: a write of 2 leaves it as it was.
  C9. `mtvec` / `stvec`: BASE and MODE bit 0 (direct or vectored); MODE
      bit 1 reads zero. `mepc` / `sepc` bit 0 reads zero, and bit 1 too
      without C. `mcause` / `scause` hold the interrupt bit (63) and a
      four-bit code.
  C10. `mcycle` is held and writable, and does not count in this model:
      no program the generator makes reads `cycle` back, because no two
      implementations agree about clocks.

New with RV64, S mode and Sv39:

  N1. `mstatus.UXL` and `SXL` are read-only 2 (64-bit); `UBE`, `SBE`,
      `MBE`, `FS`, `VS`, `XS` and `SD` are read-only zero.
      `mstatush` and every `*h` counter (`cycleh`, ...) do not exist.
  N2. `medeleg`: bits 0-9, 12, 13 and 15 are writable; 10, 11, 14 and
      everything above 15 read zero. (Causes 1, 5, 7 never occur here,
      but their delegation bits hold what is written.)
  N3. `mideleg`: SSIP, STIP, SEIP (1, 5, 9) are writable; everything
      else reads zero.
  N4. `mie`: the six standard bits (1, 3, 5, 7, 9, 11) are writable.
      `mip`: SSIP, STIP and the software-writable half of SEIP are
      writable by M (but STIP is read-only and hardware-driven under Sstc,
      N23); MSIP, MTIP, MEIP are the platform's lines. A read of
      `mip.SEIP` is the software bit OR the platform's supervisor
      external line; CSRRS / CSRRC compute what they write from the
      software bit alone (the manual's `B || E` commentary). `sip`
      shows `mip & mideleg`, and only SSIP is writable through it (when
      delegated); `sie` shows `mie & mideleg`, writable where delegated.
  N5. Interrupt priority: M-targeted before S-targeted; within each, MEI,
      MSI, MTI, SEI, SSI, STI. An interrupt delegated to S is never taken
      in M mode.
  N6. `mcounteren` and `scounteren`: CY, TM, IR (bits 0-2) are writable,
      the hpm bits read zero. In S, `cycle` / `time` / `instret` need the
      `mcounteren` bit; in U they need both. `time` reads the platform's
      time register (see "Platform"); it is never written.
  N7. `menvcfg` and `senvcfg` exist; FIOM (bit 0) is writable and does
      nothing on this single in-order hart. `menvcfg` also has PBMTE (bit
      62, Svpbmt, N19) and — only when Svadu is built — ADUE (bit 61,
      N20); the rest reads zero. `senvcfg` is FIOM alone.
  N8. `satp`: MODE takes 0 (Bare) or 8 (Sv39); a write of any other MODE
      changes nothing (as the manual requires). ASID has `asid_bits`
      writable bits (option, default 0 for a bare comparison; the corpus
      and the RTL core use 16, the Sv39 maximum — `asid_bits=16` in every
      generated header). PPN is all 44 bits. A write of MODE=Bare with
      other fields non-zero stores them as written (the manual makes that
      unspecified; generated programs never do it). The model caches no
      translation, so ASIDs affect only the `satp` value in the trace; the
      RTL core's TLB tagging and ASID-specific SFENCE.VMA are checked by a
      directed program (`tests/rv64imac_bench/sv39/asid.S`).
  N9. WFI: in U mode it is an illegal instruction, always (the manual's
      bounded time limit is zero when S exists). In S mode with TW=1 it
      is illegal at once; in S with TW=0 it behaves as in M (C2).
  N10. A/D bits, the one option of substance (`--ad`):
        `hw`    (default) the hart sets A, and D on a store or AMO, in
                the leaf PTE in memory, as an 8-byte write, after the
                permission and superpage checks pass and before the
                access itself. A fetch sets A on each page it reads.
        `svade` a leaf PTE with A=0, or with D=0 under a store or AMO,
                raises the page fault of the access instead.
        `svadu` (N20) the Svadu path the RTL core's SVADU=1 implements:
                hardware update as `hw`, a fetch setting A too, but
                gated by menvcfg.ADUE, and an SC sets A/D while
                translating, before it knows it will fail (the walker
                runs before the reservation check).
      The RTL author picks one and documents it; the corpus has programs
      for each.
  N11. A non-leaf PTE with D, A or U set, or any PTE with a reserved bit
      of 62:54 set (PBMT when Svpbmt is off, and bits 60:54), raises a
      page fault: the manual's step 3, "any bits ... reserved for future
      standard use". Bit 63 (N) is Svnapot (N18); bits 62:61 (PBMT) are
      Svpbmt (N19). Generated programs make such PTEs only in the Svnapot
      and Svpbmt directed pieces.
  N12. Instruction fetch is translated a 16-bit parcel at a time. A
      32-bit instruction whose second parcel is on another page
      translates that page separately; if that faults, `xepc` is the
      instruction's address and `xtval` the second parcel's (pc + 2), as
      the manual requires. The trace record of any instruction page
      fault has `insn` 0.
  N13. The LR reservation is the naturally aligned 8-byte doubleword
      holding the LR's *physical* address. SC.W or SC.D succeeds when
      its physical address lies in that doubleword. SC is translated and
      checked as a store whether or not it will succeed (so it can page
      fault, after the alignment check); when it fails it writes nothing
      and updates no A or D bit. (`Config(lr_exact=True)` narrows the
      reservation set to the LR's own address, as Spike has it; the
      manual allows either, tools/rv64imac_model.md "Compared with
      Spike".)
  N14. SFENCE.VMA is illegal in U mode, and in S mode when TVM=1;
      otherwise it has no effect in this model, which caches no
      translation. Generated programs fence after every page-table
      write that a later access depends on, so a hart that does cache
      translations sees the same thing.
  N15. Physical addresses are the full 64 bits of an M-mode or Bare
      effective address, and 56 bits (PPN and offset) under Sv39.
      `mtval` / `stval` hold all 64 bits of any address written to them.
  N16. The reset state: pc = reset vector (0), M mode, `mstatus` =
      MPP=M with UXL=SXL=2 (0xa00001800), every other CSR zero.
  N17. Svinval (always present; no misa bit, no `menvcfg` gate). SINVAL.VMA
      has SFENCE.VMA's encoding but funct7 0001011, the same operands, the
      same permissions and exceptions (illegal in U, and in S with TVM=1),
      and the same effect here as SFENCE.VMA — this model caches no
      translation, so neither does anything (N14). SFENCE.W.INVAL and
      SFENCE.INVAL.IR (funct7 0001100, rs2 0 and 1) are legal no-ops with
      the same privilege rules: this single in-order hart reorders nothing
      for them to order. Advertised to software by its presence alone, as
      the base ISA has no discovery mechanism for it.
  N18. Svnapot (always present; no misa bit, no `menvcfg` gate). PTE bit 63
      (N) on a leaf marks a NAPOT range. Only the 64 KiB encoding is
      ratified: a level-0 (4 KiB) leaf whose ppn[3:0] = 1000. Such a PTE
      maps a naturally aligned 64 KiB region; the translated ppn[3:0] come
      from the virtual address (va bits 15:12), ppn[43:4] from the PTE. N
      on a superpage, a non-leaf, or with any other ppn[3:0] is a
      reserved-bit page fault. Advertised by presence.
  N19. Svpbmt (always present; gated by menvcfg.PBMTE, bit 62). PTE bits
      62:61 (PBMT) in a leaf: 00 PMA, 01 NC, 10 IO, 11 reserved. With
      PBMTE clear, any nonzero PBMT is a reserved-bit fault; with it set,
      01 and 10 are accepted and behave as PMA (this hart is cacheless and
      in-order, so NC and IO have no distinct effect), and 11 still faults.
      PBMT on a non-leaf is reserved. `menvcfg.PBMTE` reads 0 and is
      read-only only where S mode or Sv39 is absent — neither here — so it
      is writable.
  N20. Svadu (built with `--ad svadu`, matching the RTL core's SVADU=1).
      A leaf with A clear (or, for a store/SC/AMO, D clear) is updated
      by an atomic PTE read-modify-write — as `hw` (N10), gated by
      menvcfg.ADUE (bit 61) — instead of faulting, and that includes a
      fetch, which sets A: with ADUE set the hart "behaves as though the
      Svade extension were not implemented" (Priv, `menvcfg`), and "updates
      of the A bit may be performed as a result of speculation" (Priv,
      Sv32's A and D), so a fetch walk being speculative is no reason to
      fault. *Until 2026-12-11 a fetch was Svade here, on the reading that
      every A/D update must be non-speculative; only D's must be. Spike
      showed it (`full_vm_svadu`).* An SC updates A/D while translating,
      before the reservation decides, because the walker runs first (so a
      failing SC does set A/D here, unlike `hw`'s N13). With Svadu off,
      menvcfg.ADUE reads 0 and is read-only, and `svadu` behaves as Svade.
  N21. Access faults (a platform bus error). The `Platform` has a FAULT
      register (DEV_BASE + 0x28): a store of a physical doubleword arms a
      bus error on every access to that doubleword, on fetch or data; a
      store of 0 disarms it. An armed fetch is an instruction access fault
      (cause 1), an armed load an LR a load access fault (5), an armed
      store/SC/AMO a store/AMO access fault (7); the faulting virtual
      address is in `xtval`, as for a page fault. A bus error on an
      implicit PTE read or A/D write is the access fault of the original
      access kind (1/5/7), not a page fault — translation reaching a
      physical access that then faults, which the manual's priority table
      puts after the page fault that denies translation. A fetch access
      fault travels with the parcel and is taken only if the instruction is
      reached; a data one is taken in M. The RTL core raises these from its
      `imem_err` / `dmem_err` bus-error inputs.
  N22. PMP (`pmp_regions`, matching the RTL core's PMP_REGIONS; 0 is none,
      every access allowed, and `pmpcfg*` / `pmpaddr*` do not exist). Up to
      16 entries: `pmpcfg0` / `pmpcfg2` pack eight config bytes each,
      `pmpaddr0..15` hold bits 55:2 of a physical address. A byte's A field
      is OFF / TOR / NA4 / NAPOT, with R/W/X and the L (lock) bit. Every
      access — fetch, load, store/AMO and the walker's implicit PTE reads —
      is checked against the lowest-numbered matching entry on its physical
      base address: M bypasses an unlocked match, a locked match applies in
      M too, and an access matching nothing is allowed in M and denied below
      M. A denial is the access fault of the kind (1/5/7); a PTE read PMP
      denies is an access fault, not a page fault. A locked entry ignores
      writes to its cfg and addr, and the entry below a locked TOR entry
      ignores addr writes (WARL). Checked on the base address only — a
      documented granularity, exact for page-granular PMP.
  N25. Zkr (`zkr`, matching the RTL core's EXT_ZKR; off is none, and
      `seed` and `mseccfg` do not exist). `seed` (0x015) reads the
      platform's entropy source zero-extended to 64 bits; it is legal only
      with a CSR instruction that writes (CSRRW, or CSRRS / CSRRC with rs1
      not x0, or the immediate forms with a nonzero field) — a read-only
      access is illegal in every mode — and below M only with
      `mseccfg.SSEED` (bit 9) in S or `mseccfg.USEED` (bit 8) in U. The
      write value is ignored. Each access that completes consumes the value
      (wipe-on-read): the source moves to its next value; one that traps
      does not. `mseccfg` (0x747, M only) has those two bits and nothing
      else. The source is not entropy: the `n`th access (from 0) reads
      `seed_value(n)` below — two BIST, then WAIT, ES16, ES16, WAIT, ES16,
      DEAD, ES16, BIST over and over, the custom byte a function of `n`,
      the entropy a function of `n` in ES16 and 0 otherwise — which the RTL
      bench (`tests/rv64imac_bench`, `seed_value`) drives from the same
      definition, so the two read the same sequence.

THE TRACE
=========

One line per retirement (an instruction that completed or trapped). An
interrupt is not a line: it shows as the next line's `I` flag with the
cause in `mcause` / `scause`.

    PC INSN NPC FLAGS [aN=V] [bN=V] [dN=V] [rVA[@PA]/M=D] [wVA[@PA]/M=D]
        [cMSTATUS,MEPC,MCAUSE,MTVAL] [sSEPC,SCAUSE,STVAL] [vSATP]

  PC     the instruction's virtual address.
  INSN   its bits: 16 for a compressed instruction, 32 otherwise; 0 when
         its fetch page-faulted (N12).
  NPC    the pc of the next record: the handler on a trap.
  FLAGS  `-`, or any of, in this order: T (it trapped), I (first
         instruction of a handler: the one before it trapped or an
         interrupt was taken), and the privilege it ran in, S or U
         (nothing for M).
  a, b   rs1 and rs2 and the values read, left out when x0 or unread.
  d      rd and the value written, left out when x0 or nothing written
         (and always on a trap).
  r, w   the data read and written: VA is the virtual address rounded
         down to 8, `@PA` the physical address rounded down to 8 when it
         differs from VA, M the byte lanes of the access in that
         doubleword (bit i = byte i), D the doubleword with lanes outside
         M cleared. An AMO has both, at the same address. Left out on a
         trap. Implicit accesses (page-table reads and A/D writes) are
         not shown.
  c, s, v  the CSRs after the instruction, each group written only when
         some value in it differs from the last line that had it (the
         first line compares with the reset values, N16).

Every number is lower-case hexadecimal without leading zeros, except the
register numbers, which are decimal. A field is the full 64 bits.

THE PLATFORM
============

`Platform` below: RAM from physical address 0 (`--ram`, 1 MiB by
default), and these 64-bit device registers at 0x1000_0000:

  +0x00 HALT  a store stops the run
  +0x08 PUTC  a store that writes byte 0 prints that byte
  +0x10 IRQ   bits 0-3: lines MSI, MTI, MEI and the supervisor external
              line (SEI). Read and written by the program.
  +0x18 ARM   lines to raise when the hart next waits in WFI
  +0x20 TIME  the value `time` reads; it changes only when written
  +0x28 FAULT a physical doubleword to bus-error on (N21), or 0 for none

A store merges its lanes into the register. Anything else reads zero.

Usage:
    rv64imac_model.py run    PROG.hex [--config mac] [--ad hw|svade|svadu] [--trace FILE]
    rv64imac_model.py trace  PROG.hex
    rv64imac_model.py sig    IMAGE.bin --begin ADDR --end ADDR [--config mac]
    rv64imac_model.py image  IMAGE.bin                 console, halt, count
    rv64imac_model.py corpus DIR                       write the committed corpus
    rv64imac_model.py gen    --seed N --kind KIND -o PROG.hex
    rv64imac_model.py selftest                         the Sv39 worked cases
    rv64imac_model.py soak   --count N [--seed S]      that N fresh programs halt

A configuration is the letters after "rv64i": m (multiply and divide),
z (multiply only, Zmmul), a, c. S and U are always there.
"""

import sys

M64 = (1 << 64) - 1
M32 = 0xFFFF_FFFF

RAM_BASE = 0
DEV_BASE = 0x1000_0000
DEV_HALT = DEV_BASE + 0x00
DEV_PUTC = DEV_BASE + 0x08
DEV_IRQ = DEV_BASE + 0x10
DEV_ARM = DEV_BASE + 0x18
DEV_TIME = DEV_BASE + 0x20
# A store of a physical doubleword address arms a bus error (access fault)
# on every access to that doubleword, on either port; a store of 0 disarms
# it (N21). The bench's platform has the same register.
DEV_FAULT = DEV_BASE + 0x28

# Interrupt line bits of the IRQ device.
LINE_MSI, LINE_MTI, LINE_MEI, LINE_SEI = 1, 2, 4, 8

# Interrupt bits of mip / mie, which are also the interrupt causes.
IRQ_SSI, IRQ_MSI, IRQ_STI, IRQ_MTI, IRQ_SEI, IRQ_MEI = 1, 3, 5, 7, 9, 11
SSIP, MSIP, STIP, MTIP, SEIP, MEIP = (1 << n for n in (1, 3, 5, 7, 9, 11))
S_INTS = SSIP | STIP | SEIP
ALL_INTS = S_INTS | MSIP | MTIP | MEIP
PRIORITY = (IRQ_MEI, IRQ_MSI, IRQ_MTI, IRQ_SEI, IRQ_SSI, IRQ_STI)

PRV_U, PRV_S, PRV_M = 0, 1, 3

# Exception causes.
EXC_IMISALIGN, EXC_ILLEGAL, EXC_BREAK = 0, 2, 3
EXC_LMISALIGN, EXC_SMISALIGN = 4, 6
EXC_ECALL_U, EXC_ECALL_S, EXC_ECALL_M = 8, 9, 11
EXC_IPAGE, EXC_LPAGE, EXC_SPAGE = 12, 13, 15
# Access faults (a platform bus error, or a PMP denial, N21/N22): the
# instruction, load and store/AMO forms.
EXC_IACCESS, EXC_LACCESS, EXC_SACCESS = 1, 5, 7

MEDELEG_MASK = 0x3FF | 1 << 12 | 1 << 13 | 1 << 15     # N2
MIDELEG_MASK = S_INTS                                  # N3

# mstatus fields.
ST_SIE, ST_MIE, ST_SPIE, ST_MPIE, ST_SPP = 1 << 1, 1 << 3, 1 << 5, 1 << 7, 1 << 8
ST_MPP_SHIFT = 11
ST_MPRV, ST_SUM, ST_MXR = 1 << 17, 1 << 18, 1 << 19
ST_TVM, ST_TW, ST_TSR = 1 << 20, 1 << 21, 1 << 22
ST_XL = 2 << 32 | 2 << 34                              # UXL = SXL = 2, read-only
MSTATUS_RESET = ST_XL | PRV_M << ST_MPP_SHIFT          # N16
SSTATUS_VIEW = ST_SIE | ST_SPIE | ST_SPP | ST_SUM | ST_MXR | (3 << 32) | 1 << 63

SATP_BARE, SATP_SV39 = 0, 8

# A disabled type-2 mcontrol tdata1 (type 2 in bits 63:60, every field 0, so
# it never fires): the reset and readback value of each trigger (N24).
TRIG_TYPE2 = 2 << 60

# CSR addresses.
CSR = dict(
    sstatus=0x100, sie=0x104, stvec=0x105, scounteren=0x106, senvcfg=0x10A,
    sscratch=0x140, sepc=0x141, scause=0x142, stval=0x143, sip=0x144,
    stimecmp=0x14D, satp=0x180, seed=0x015, mseccfg=0x747,
    mstatus=0x300, misa=0x301, medeleg=0x302, mideleg=0x303, mie=0x304, mtvec=0x305,
    mcounteren=0x306, menvcfg=0x30A, mcountinhibit=0x320,
    mscratch=0x340, mepc=0x341, mcause=0x342, mtval=0x343, mip=0x344,
    tselect=0x7A0, tdata1=0x7A1, tdata2=0x7A2, tinfo=0x7A4,
    mcycle=0xB00, minstret=0xB02, cycle=0xC00, time=0xC01, instret=0xC02,
    mvendorid=0xF11, marchid=0xF12, mimpid=0xF13, mhartid=0xF14, mconfigptr=0xF15,
)


def seed_value(n):
    """What the stand-in entropy source shows to the `n`th access of
    `seed` (N25). The RTL bench's `seed_value` is the same function."""
    bist, wait, es16, dead = 0, 1, 2, 3
    cycle = (wait, es16, es16, wait, es16, dead, es16, bist)
    opst = bist if n < 2 else cycle[(n - 2) % 8]
    custom = (n * 37) & 0xFF
    entropy = ((n * 0x9E37) ^ (n >> 2) ^ 0x5A5A) & 0xFFFF if opst == es16 else 0
    return opst << 30 | custom << 16 | entropy


def sx(value, nbits):
    """`value`, an `nbits`-wide two's complement number, as a Python int."""
    value &= (1 << nbits) - 1
    return value - (1 << nbits) if value >> (nbits - 1) else value


def sx32(value):
    """The low 32 bits of `value` sign-extended to a 64-bit pattern."""
    return sx(value, 32) & M64


def bits(word, hi, lo):
    return (word >> lo) & ((1 << (hi - lo + 1)) - 1)


class Config:
    """Which optional unprivileged parts the hart has, and its choices."""

    def __init__(self, letters="mac", ad="hw", asid_bits=0, lr_exact=False, svadu=False,
                 pmp_regions=0, sstc=False, triggers=0, zkr=False):
        self.letters = letters
        # Zkr (N25), matching the RTL core's EXT_ZKR: `seed` and `mseccfg`.
        self.zkr = zkr
        # The number of PMP entries (N22), matching the RTL core's
        # PMP_REGIONS: 0 (none, as today, every access allowed) or up to 16.
        self.pmp_regions = pmp_regions
        # Sstc (N23), matching the RTL core's EXT_SSTC: `stimecmp` and
        # menvcfg.STCE exist and hardware drives STIP. Off is as today.
        self.sstc = sstc
        # The number of hardware triggers (Sdtrig, N24), matching the RTL
        # core's TRIGGERS: 0 (none, tselect/tdata* illegal) or more. Each is
        # a type-2 mcontrol: an exact address match (execute, load, store) or
        # a 64-bit store-data match, firing a breakpoint exception (action 0).
        self.triggers = triggers
        # N13's reservation set: the LR's doubleword, or (lr_exact, as
        # Spike has it) only an SC to the LR's own address succeeds.
        self.lr_exact = lr_exact
        self.mul = "m" in letters or "z" in letters
        self.div = "m" in letters
        self.a = "a" in letters
        self.c = "c" in letters
        if ad not in ("hw", "svade", "svadu"):
            raise ValueError("--ad is hw, svade or svadu")
        self.ad = ad
        # `svadu` builds Svadu and matches the RTL core's SVADU=1: the
        # walker updates A/D, A for a fetch too, gated by menvcfg.ADUE.
        self.svadu = svadu or ad == "svadu"
        self.asid_bits = asid_bits

    def misa(self):
        value = 2 << 62 | 1 << 8 | 1 << 18 | 1 << 20      # RV64, I, S, U
        if self.a:
            value |= 1 << 0
        if self.c:
            value |= 1 << 2
        if self.div:
            value |= 1 << 12
        return value


class Halt(Exception):
    pass


class ModelError(Exception):
    pass


class BusError(Exception):
    """A platform bus error on a physical access: the hart turns it into
    the access fault of the access kind (N21)."""


class Platform:
    """The memory and the device registers (see "THE PLATFORM")."""

    def __init__(self, size=1 << 20):
        self.ram = bytearray(size)
        self.lines = 0
        self.arm = 0
        self.time = 0
        self.console = bytearray()
        self.halted = None
        # The doubleword that bus-errors, or 0 for none (N21). Address 0's
        # doubleword holds the reset code, which no program arms.
        self.fault = 0
        # Accesses of `seed` completed so far: the stand-in entropy source
        # shows `seed_value(seed_reads)` next (N25).
        self.seed_reads = 0

    def read(self, pa, size):
        """`size` bytes at a physical address, little-endian. Raises
        BusError when the doubleword is armed to fault (N21)."""
        if self.fault and pa & ~7 == self.fault & ~7:
            raise BusError()
        if pa + size <= len(self.ram):
            return int.from_bytes(self.ram[pa:pa + size], "little")
        dword = pa & ~7
        shift = 8 * (pa & 7)
        if dword == DEV_IRQ:
            value = self.lines
        elif dword == DEV_TIME:
            value = self.time
        else:
            return 0
        return (value >> shift) & ((1 << (8 * size)) - 1)

    def write(self, pa, size, value):
        """Writes `size` bytes; an access never crosses a doubleword.
        Raises BusError when the doubleword is armed to fault (N21), except
        a write to the FAULT register itself, which arms or disarms it."""
        if pa & ~7 == DEV_FAULT:
            self.fault = (self.fault & ~(((1 << (8 * size)) - 1) << (8 * (pa & 7)))
                          | (value & ((1 << (8 * size)) - 1)) << (8 * (pa & 7))) & M64
            return
        if self.fault and pa & ~7 == self.fault & ~7:
            raise BusError()
        value &= (1 << (8 * size)) - 1
        if pa + size <= len(self.ram):
            self.ram[pa:pa + size] = value.to_bytes(size, "little")
            return
        dword = pa & ~7
        shift = 8 * (pa & 7)
        lanes = ((1 << (8 * size)) - 1) << shift

        def merge(old):
            return (old & ~lanes | value << shift) & M64

        if dword == DEV_HALT:
            self.halted = merge(0)
        elif dword == DEV_PUTC:
            if shift == 0:
                self.console.append(value & 0xFF)
        elif dword == DEV_IRQ:
            self.lines = merge(self.lines) & 0xF
        elif dword == DEV_ARM:
            self.arm = merge(self.arm) & 0xF
        elif dword == DEV_TIME:
            self.time = merge(self.time)


class Record:
    """One retirement, with the fields of the trace."""

    __slots__ = ("pc", "insn", "npc", "trap", "intr", "mode", "rs1", "rs1v", "rs2", "rs2v",
                 "rd", "rdv", "maddr", "mpaddr", "rmask", "rdata", "wmask", "wdata",
                 "mstatus", "mepc", "mcause", "mtval", "sepc", "scause", "stval", "satp")

    def __init__(self):
        for name in self.__slots__:
            setattr(self, name, 0)


def lane_mask(mask):
    out = 0
    for lane in range(8):
        if mask >> lane & 1:
            out |= 0xFF << (8 * lane)
    return out


class TraceWriter:
    """The text form of a trace; the module docstring defines it."""

    def __init__(self):
        self.m = (MSTATUS_RESET, 0, 0, 0)
        self.s = (0, 0, 0)
        self.v = 0
        self.lines = []

    def add(self, r):
        flags = ("T" if r.trap else "") + ("I" if r.intr else "") + {PRV_U: "U", PRV_S: "S"}.get(r.mode, "")
        parts = ["%x %x %x %s" % (r.pc, r.insn, r.npc, flags or "-")]
        if r.rs1:
            parts.append("a%d=%x" % (r.rs1, r.rs1v))
        if r.rs2:
            parts.append("b%d=%x" % (r.rs2, r.rs2v))
        if r.rd:
            parts.append("d%d=%x" % (r.rd, r.rdv))
        where = "%x" % r.maddr + ("@%x" % r.mpaddr if r.mpaddr != r.maddr else "")
        if r.rmask:
            parts.append("r%s/%x=%x" % (where, r.rmask, r.rdata & lane_mask(r.rmask)))
        if r.wmask:
            parts.append("w%s/%x=%x" % (where, r.wmask, r.wdata & lane_mask(r.wmask)))
        m = (r.mstatus, r.mepc, r.mcause, r.mtval)
        if m != self.m:
            parts.append("c%x,%x,%x,%x" % m)
            self.m = m
        s = (r.sepc, r.scause, r.stval)
        if s != self.s:
            parts.append("s%x,%x,%x" % s)
            self.s = s
        if r.satp != self.v:
            parts.append("v%x" % r.satp)
            self.v = r.satp
        self.lines.append(" ".join(parts))

    def text(self):
        return "\n".join(self.lines) + "\n"


class Trap(Exception):
    """A synchronous exception: the cause and what xtval is given."""

    def __init__(self, cause, tval):
        Exception.__init__(self)
        self.cause = cause
        self.tval = tval & M64


# ---------------------------------------------------------------------------
# The 32-bit instructions, as the manual lists them: a mask of the bits
# that identify the instruction and the value they have.
# ---------------------------------------------------------------------------

def _f3(opcode, funct3):
    return (0x0000707F, opcode | funct3 << 12)


def _f7(opcode, funct3, funct7):
    return (0xFE00707F, opcode | funct3 << 12 | funct7 << 25)


def _f6(opcode, funct3, funct6):
    """The RV64 immediate shifts: shamt is six bits, funct6 above it."""
    return (0xFC00707F, opcode | funct3 << 12 | funct6 << 26)


def _amo(width, funct5):
    return (0xF800707F, 0x2F | width << 12 | funct5 << 27)


BASE = [
    ("lui", (0x7F, 0x37)), ("auipc", (0x7F, 0x17)), ("jal", (0x7F, 0x6F)),
    ("jalr", _f3(0x67, 0)),
    ("beq", _f3(0x63, 0)), ("bne", _f3(0x63, 1)), ("blt", _f3(0x63, 4)),
    ("bge", _f3(0x63, 5)), ("bltu", _f3(0x63, 6)), ("bgeu", _f3(0x63, 7)),
    ("lb", _f3(0x03, 0)), ("lh", _f3(0x03, 1)), ("lw", _f3(0x03, 2)), ("ld", _f3(0x03, 3)),
    ("lbu", _f3(0x03, 4)), ("lhu", _f3(0x03, 5)), ("lwu", _f3(0x03, 6)),
    ("sb", _f3(0x23, 0)), ("sh", _f3(0x23, 1)), ("sw", _f3(0x23, 2)), ("sd", _f3(0x23, 3)),
    ("addi", _f3(0x13, 0)), ("slti", _f3(0x13, 2)), ("sltiu", _f3(0x13, 3)),
    ("xori", _f3(0x13, 4)), ("ori", _f3(0x13, 6)), ("andi", _f3(0x13, 7)),
    ("slli", _f6(0x13, 1, 0x00)), ("srli", _f6(0x13, 5, 0x00)), ("srai", _f6(0x13, 5, 0x10)),
    ("add", _f7(0x33, 0, 0x00)), ("sub", _f7(0x33, 0, 0x20)), ("sll", _f7(0x33, 1, 0x00)),
    ("slt", _f7(0x33, 2, 0x00)), ("sltu", _f7(0x33, 3, 0x00)), ("xor", _f7(0x33, 4, 0x00)),
    ("srl", _f7(0x33, 5, 0x00)), ("sra", _f7(0x33, 5, 0x20)), ("or", _f7(0x33, 6, 0x00)),
    ("and", _f7(0x33, 7, 0x00)),
    ("addiw", _f3(0x1B, 0)), ("slliw", _f7(0x1B, 1, 0x00)), ("srliw", _f7(0x1B, 5, 0x00)),
    ("sraiw", _f7(0x1B, 5, 0x20)),
    ("addw", _f7(0x3B, 0, 0x00)), ("subw", _f7(0x3B, 0, 0x20)), ("sllw", _f7(0x3B, 1, 0x00)),
    ("srlw", _f7(0x3B, 5, 0x00)), ("sraw", _f7(0x3B, 5, 0x20)),
    ("fence", _f3(0x0F, 0)), ("fence.i", _f3(0x0F, 1)),
    ("ecall", (M32, 0x0000_0073)), ("ebreak", (M32, 0x0010_0073)),
    ("sret", (M32, 0x1020_0073)), ("mret", (M32, 0x3020_0073)), ("wfi", (M32, 0x1050_0073)),
    ("sfence.vma", (0xFE007FFF, 0x1200_0073)),
    # Svinval (no misa bit): SINVAL.VMA is SFENCE.VMA here, and the two
    # ordering fences are legal no-ops (N17).
    ("sinval.vma", (0xFE007FFF, 0x1600_0073)),
    ("sfence.w.inval", (M32, 0x1800_0073)), ("sfence.inval.ir", (M32, 0x1810_0073)),
    ("csrrw", _f3(0x73, 1)), ("csrrs", _f3(0x73, 2)), ("csrrc", _f3(0x73, 3)),
    ("csrrwi", _f3(0x73, 5)), ("csrrsi", _f3(0x73, 6)), ("csrrci", _f3(0x73, 7)),
]
MUL = [("mul", _f7(0x33, 0, 1)), ("mulh", _f7(0x33, 1, 1)),
       ("mulhsu", _f7(0x33, 2, 1)), ("mulhu", _f7(0x33, 3, 1)), ("mulw", _f7(0x3B, 0, 1))]
DIV = [("div", _f7(0x33, 4, 1)), ("divu", _f7(0x33, 5, 1)),
       ("rem", _f7(0x33, 6, 1)), ("remu", _f7(0x33, 7, 1)),
       ("divw", _f7(0x3B, 4, 1)), ("divuw", _f7(0x3B, 5, 1)),
       ("remw", _f7(0x3B, 6, 1)), ("remuw", _f7(0x3B, 7, 1))]
AMO_F5 = [("swap", 0b00001), ("add", 0b00000), ("xor", 0b00100), ("and", 0b01100),
          ("or", 0b01000), ("min", 0b10000), ("max", 0b10100), ("minu", 0b11000),
          ("maxu", 0b11100)]
ATOMIC = []
for _width, _sfx in ((2, ".w"), (3, ".d")):
    ATOMIC.append(("lr" + _sfx, (0xF9F0707F, 0x1000002F | _width << 12)))
    ATOMIC.append(("sc" + _sfx, _amo(_width, 0b00011)))
    for _op, _f5 in AMO_F5:
        ATOMIC.append(("amo" + _op + _sfx, _amo(_width, _f5)))

BRANCHES = ("beq", "bne", "blt", "bge", "bltu", "bgeu")
LOADS = {"lb": (1, True), "lh": (2, True), "lw": (4, True), "ld": (8, True),
         "lbu": (1, False), "lhu": (2, False), "lwu": (4, False)}
STORES = {"sb": 1, "sh": 2, "sw": 4, "sd": 8}
IMM_OPS = ("addi", "slti", "sltiu", "xori", "ori", "andi", "slli", "srli", "srai")
REG_OPS = ("add", "sub", "sll", "slt", "sltu", "xor", "srl", "sra", "or", "and")
IMM_W = ("addiw", "slliw", "srliw", "sraiw")
REG_W = ("addw", "subw", "sllw", "srlw", "sraw")
MULDIV = ("mul", "mulh", "mulhsu", "mulhu", "div", "divu", "rem", "remu")
MULDIV_W = ("mulw", "divw", "divuw", "remw", "remuw")
CSR_OPS = ("csrrw", "csrrs", "csrrc", "csrrwi", "csrrsi", "csrrci")


def alu(name, a, b):
    """The integer computational operations, on 64-bit patterns."""
    if name in ("add", "addi"):
        return (a + b) & M64
    if name == "sub":
        return (a - b) & M64
    if name in ("sll", "slli"):
        return (a << (b & 63)) & M64
    if name in ("slt", "slti"):
        return int(sx(a, 64) < sx(b, 64))
    if name in ("sltu", "sltiu"):
        return int(a < b)
    if name in ("xor", "xori"):
        return a ^ b
    if name in ("srl", "srli"):
        return a >> (b & 63)
    if name in ("sra", "srai"):
        return (sx(a, 64) >> (b & 63)) & M64
    if name in ("or", "ori"):
        return a | b
    if name in ("and", "andi"):
        return a & b
    raise ModelError(name)


def alu_w(name, a, b):
    """The *W operations: 32-bit operands, the result sign-extended."""
    a &= M32
    if name in ("addw", "addiw"):
        return sx32(a + b)
    if name == "subw":
        return sx32(a - b)
    if name in ("sllw", "slliw"):
        return sx32(a << (b & 31))
    if name in ("srlw", "srliw"):
        return sx32(a >> (b & 31))
    if name in ("sraw", "sraiw"):
        return sx32(sx(a, 32) >> (b & 31))
    raise ModelError(name)


def divide(signed, a, b, width):
    """Quotient and remainder as the M extension defines them, including
    division by zero and the one signed overflow, on `width`-bit
    operands; the results are `width`-bit patterns."""
    mask = (1 << width) - 1
    a &= mask
    b &= mask
    if not signed:
        if b == 0:
            return mask, a
        return a // b, a % b
    sa, sb = sx(a, width), sx(b, width)
    if sb == 0:
        return mask, a
    if sa == -(1 << (width - 1)) and sb == -1:
        return a, 0
    q = abs(sa) // abs(sb)
    r = abs(sa) % abs(sb)
    q = -q if (sa < 0) != (sb < 0) else q
    r = -r if sa < 0 else r
    return q & mask, r & mask


def muldiv(name, a, b):
    sa, sb = sx(a, 64), sx(b, 64)
    if name == "mul":
        return (a * b) & M64
    if name == "mulh":
        return ((sa * sb) >> 64) & M64
    if name == "mulhsu":
        return ((sa * b) >> 64) & M64
    if name == "mulhu":
        return ((a * b) >> 64) & M64
    if name == "mulw":
        return sx32(a * b)
    if name in ("div", "divu", "rem", "remu"):
        q, r = divide(name in ("div", "rem"), a, b, 64)
        return q if name.startswith("div") else r
    if name in ("divw", "divuw", "remw", "remuw"):
        q, r = divide(name in ("divw", "remw"), a, b, 32)
        return sx32(q if name.startswith("div") else r)
    raise ModelError(name)


def amo(op, old, src, width):
    """The new memory value of an AMO on `width`-bit values."""
    mask = (1 << width) - 1
    old &= mask
    src &= mask
    if op == "swap":
        return src
    if op == "add":
        return (old + src) & mask
    if op == "xor":
        return old ^ src
    if op == "and":
        return old & src
    if op == "or":
        return old | src
    if op == "min":
        return old if sx(old, width) < sx(src, width) else src
    if op == "max":
        return src if sx(old, width) < sx(src, width) else old
    if op == "minu":
        return old if old < src else src
    if op == "maxu":
        return src if old < src else old
    raise ModelError(op)


# Access kinds for translation.
FETCH, LOAD, STORE = "fetch", "load", "store"
PAGE_FAULT = {FETCH: EXC_IPAGE, LOAD: EXC_LPAGE, STORE: EXC_SPAGE}
ACCESS_FAULT = {FETCH: EXC_IACCESS, LOAD: EXC_LACCESS, STORE: EXC_SACCESS}

PTE_V, PTE_R, PTE_W, PTE_X, PTE_U, PTE_G, PTE_A, PTE_D = (1 << n for n in range(8))
PTE_N = 1 << 63                        # Svnapot (N18)


class Hart:
    def __init__(self, config, platform, reset_vector=0):
        self.cfg = config
        self.plat = platform
        self.x = [0] * 32
        self.pc = reset_vector
        self.prv = PRV_M
        self.mstatus = MSTATUS_RESET
        self.misa = config.misa()
        self.medeleg = 0
        self.mideleg = 0
        self.mie = 0
        self.mip_sw = 0            # SSIP, STIP and the software half of SEIP
        self.mtvec = 0
        self.stvec = 0
        self.mcounteren = 0
        self.scounteren = 0
        self.menvcfg = 0
        # Writable bits of menvcfg: FIOM (0), Svpbmt's PBMTE (62), Svadu's
        # ADUE (61) only when built, and Sstc's STCE (63) only when built.
        self.menvcfg_mask = (1 | (1 << 62) | ((1 << 61) if config.svadu else 0)
                             | ((1 << 63) if config.sstc else 0))
        self.senvcfg = 0
        self.stimecmp = 0         # Sstc (N23); 0 at reset
        self.mseccfg = 0          # Zkr (N25): USEED (8) and SSEED (9)
        # PMP (N22): pmpcfg bytes and pmpaddr (54-bit addr[55:2]) per region.
        self.pmp_n = config.pmp_regions
        self.pmpcfg = [0] * self.pmp_n
        self.pmpaddr = [0] * self.pmp_n
        # Triggers (N24): tselect and, per trigger, tdata1 (canonical type-2
        # mcontrol, disabled at reset) and tdata2. The selectable index is
        # `tsel_bits` wide (clog2 of the count, at least 1), as the RTL core.
        self.trig_n = config.triggers
        self.tsel_bits = max(1, (self.trig_n - 1).bit_length()) if self.trig_n else 1
        self.tselect = 0
        self.tdata1 = [TRIG_TYPE2] * self.trig_n
        self.tdata2 = [0] * self.trig_n
        self.mscratch = 0
        self.sscratch = 0
        self.mepc = 0
        self.sepc = 0
        self.mcause = 0
        self.scause = 0
        self.mtval = 0
        self.stval = 0
        self.satp = 0
        self.mcycle = 0
        self.minstret = 0
        self.reservation = None    # the LR's physical address (N13)
        self.intr_next = False
        self.table = list(BASE)
        if config.mul:
            self.table += [entry for entry in MUL]
        if config.div:
            self.table += DIV
        if config.a:
            self.table += ATOMIC
        self.retired = 0
        self.walks = 0

    # -- CSRs ---------------------------------------------------------------

    def sstc_on(self):
        """Whether Sstc drives STIP now: the feature is built and
        menvcfg.STCE is set (N23)."""
        return self.cfg.sstc and bool(self.menvcfg & (1 << 63))

    def mip(self):
        lines = self.plat.lines
        value = self.mip_sw
        # With Sstc enabled, STIP is read-only and reflects time >= stimecmp,
        # not the software bit (N23).
        if self.sstc_on():
            value &= ~STIP
            if self.plat.time >= self.stimecmp:
                value |= STIP
        if lines & LINE_MSI:
            value |= MSIP
        if lines & LINE_MTI:
            value |= MTIP
        if lines & LINE_MEI:
            value |= MEIP
        if lines & LINE_SEI:
            value |= SEIP
        return value

    def counter_allowed(self, addr):
        bit = 1 << (addr & 31)
        if self.prv == PRV_M:
            return True
        if not self.mcounteren & bit:
            return False
        return self.prv == PRV_S or bool(self.scounteren & bit)

    def pmp_read(self, addr):
        """A PMP CSR's value, or None if PMP is off (then it does not exist).
        pmpcfg0 / pmpcfg2 pack eight region bytes each; pmpaddr0..15 are one
        region each. Odd pmpcfg (RV64) and anything above the built regions
        read 0 but still exist once PMP is built."""
        if self.pmp_n == 0:
            return None
        if addr in (0x3A0, 0x3A2):
            base = 0 if addr == 0x3A0 else 8
            value = 0
            for j in range(8):
                r = base + j
                if r < self.pmp_n:
                    value |= self.pmpcfg[r] << (8 * j)
            return value
        if 0x3B0 <= addr <= 0x3BF:
            r = addr - 0x3B0
            return self.pmpaddr[r] if r < self.pmp_n else 0
        return None

    def pmp_write(self, addr, value):
        """Writes a PMP CSR. A locked region (L=1) ignores writes to its
        pmpcfg and pmpaddr; a region whose successor is a locked TOR entry
        also ignores pmpaddr writes. Reserved cfg bits 6:5 are 0 (WARL)."""
        if addr in (0x3A0, 0x3A2):
            base = 0 if addr == 0x3A0 else 8
            for j in range(8):
                r = base + j
                if r < self.pmp_n and not self.pmpcfg[r] & 0x80:
                    self.pmpcfg[r] = (value >> (8 * j)) & 0x9F
        elif 0x3B0 <= addr <= 0x3BF:
            r = addr - 0x3B0
            if r < self.pmp_n and not self.pmpcfg[r] & 0x80 and not (
                    r + 1 < self.pmp_n and self.pmpcfg[r + 1] & 0x80
                    and (self.pmpcfg[r + 1] >> 3) & 3 == 1):
                self.pmpaddr[r] = value & ((1 << 54) - 1)

    def pmp_ok(self, pa, acc, prv):
        """Whether PMP allows an access of kind `acc` ('x'/'r'/'w') to the
        physical byte address `pa` at privilege `prv` (N22). The
        lowest-numbered matching region decides; M bypasses an unlocked
        match; no match is allowed in M, denied below M (allowed outright
        when no region is built). Checked on the access's base address, a
        documented granularity (tools/rv64imac_model.md)."""
        if self.pmp_n == 0:
            return True
        a4 = (pa >> 2) & ((1 << 54) - 1)
        for k in range(self.pmp_n):
            cfg = self.pmpcfg[k]
            mode = (cfg >> 3) & 3
            if mode == 0:
                continue
            ai = self.pmpaddr[k]
            if mode == 1:                                        # TOR
                lower = self.pmpaddr[k - 1] if k > 0 else 0
                match = lower <= a4 < ai
            elif mode == 2:                                      # NA4
                match = a4 == ai
            else:                                                # NAPOT
                mask = ai ^ (ai + 1)
                match = a4 & ~mask == ai & ~mask
            if match:
                if prv == PRV_M and not cfg & 0x80:
                    return True
                return bool(cfg & (1 << {"r": 0, "w": 1, "x": 2}[acc]))
        return prv == PRV_M

    def csr_read(self, addr):
        """The value of a CSR, or None if this hart has no such register."""
        c = CSR
        if addr == c["sstatus"]:
            value = self.mstatus & SSTATUS_VIEW
            return value
        table = {
            c["mstatus"]: self.mstatus, c["misa"]: self.misa, c["medeleg"]: self.medeleg,
            c["mideleg"]: self.mideleg, c["mie"]: self.mie, c["mtvec"]: self.mtvec,
            c["mcounteren"]: self.mcounteren, c["menvcfg"]: self.menvcfg,
            c["mcountinhibit"]: 0, c["mscratch"]: self.mscratch, c["mepc"]: self.mepc,
            c["mcause"]: self.mcause, c["mtval"]: self.mtval, c["mip"]: self.mip(),
            c["sie"]: self.mie & self.mideleg, c["stvec"]: self.stvec,
            c["scounteren"]: self.scounteren, c["senvcfg"]: self.senvcfg,
            c["sscratch"]: self.sscratch, c["sepc"]: self.sepc, c["scause"]: self.scause,
            c["stval"]: self.stval, c["sip"]: self.mip() & self.mideleg, c["satp"]: self.satp,
            c["mcycle"]: self.mcycle, c["minstret"]: self.minstret,
            c["cycle"]: self.mcycle, c["time"]: self.plat.time, c["instret"]: self.minstret,
            c["mvendorid"]: 0, c["marchid"]: 0, c["mimpid"]: 0, c["mhartid"]: 0,
            c["mconfigptr"]: 0,
        }
        if addr in table:
            return table[addr]
        # mhpmcounter3..31, mhpmevent3..31, hpmcounter3..31: present, zero.
        for base in (0xB00, 0x320, 0xC00):
            if base + 3 <= addr <= base + 31:
                return 0
        pmp = self.pmp_read(addr)
        if pmp is not None:
            return pmp
        if addr == CSR["stimecmp"] and self.cfg.sstc:
            return self.stimecmp
        if self.cfg.zkr:
            if addr == CSR["seed"]:
                return seed_value(self.plat.seed_reads)     # read, not consumed
            if addr == CSR["mseccfg"]:
                return self.mseccfg
        if self.trig_n:
            if addr == CSR["tselect"]:
                return self.tselect
            if addr == CSR["tdata1"]:
                return self.tdata1[self.tselect] if self.tselect < self.trig_n else TRIG_TYPE2
            if addr == CSR["tdata2"]:
                return self.tdata2[self.tselect] if self.tselect < self.trig_n else 0
            if addr == CSR["tinfo"]:
                return 1 << 2                        # type-2 mcontrol supported
        return None

    def csr_rmw_base(self, addr, value):
        """What a CSRRS / CSRRC starts from: for mip and sip the
        software-writable SEIP bit, not what was read (N4)."""
        if addr == CSR["mip"]:
            return value & ~SEIP | self.mip_sw & SEIP
        if addr == CSR["sip"]:
            return value & ~SEIP | self.mip_sw & SEIP & self.mideleg
        return value

    def write_mstatus(self, value, mask):
        """Writes the writable fields of mstatus that `mask` selects."""
        old = self.mstatus
        new = old & ~mask | value & mask
        mpp = new >> ST_MPP_SHIFT & 3
        if mpp == 2:                                     # C8
            new = new & ~(3 << ST_MPP_SHIFT) | (old & (3 << ST_MPP_SHIFT))
        self.mstatus = new & M64

    def csr_write(self, addr, value):
        c = CSR
        value &= M64
        if addr == c["mstatus"]:
            self.write_mstatus(value, ST_SIE | ST_MIE | ST_SPIE | ST_MPIE | ST_SPP
                               | 3 << ST_MPP_SHIFT | ST_MPRV | ST_SUM | ST_MXR
                               | ST_TVM | ST_TW | ST_TSR)
        elif addr == c["sstatus"]:
            self.write_mstatus(value, ST_SIE | ST_SPIE | ST_SPP | ST_SUM | ST_MXR)
        elif addr == c["medeleg"]:
            self.medeleg = value & MEDELEG_MASK
        elif addr == c["mideleg"]:
            self.mideleg = value & MIDELEG_MASK
        elif addr == c["mie"]:
            self.mie = value & ALL_INTS
        elif addr == c["sie"]:
            self.mie = self.mie & ~self.mideleg | value & self.mideleg
        elif addr == c["mip"]:
            # When Sstc drives STIP it is read-only; the write does not reach
            # the software STIP bit (N23).
            mask = S_INTS & ~(STIP if self.sstc_on() else 0)
            self.mip_sw = self.mip_sw & ~mask | value & mask
        elif addr == c["sip"]:
            mask = SSIP & self.mideleg
            self.mip_sw = self.mip_sw & ~mask | value & mask
        elif addr == c["mtvec"]:
            self.mtvec = value & ~2 & M64
        elif addr == c["stvec"]:
            self.stvec = value & ~2 & M64
        elif addr == c["mcounteren"]:
            self.mcounteren = value & 7
        elif addr == c["scounteren"]:
            self.scounteren = value & 7
        elif addr == c["menvcfg"]:
            # FIOM (0) and Svpbmt's PBMTE (62). ADUE (61) is added by Svadu
            # when SVADU is on (N20); it reads 0 and is read-only otherwise.
            self.menvcfg = value & self.menvcfg_mask
        elif addr == c["senvcfg"]:
            self.senvcfg = value & 1
        elif addr == c["mscratch"]:
            self.mscratch = value
        elif addr == c["sscratch"]:
            self.sscratch = value
        elif addr == c["mepc"]:
            self.mepc = value & (~1 if self.cfg.c else ~3) & M64
        elif addr == c["sepc"]:
            self.sepc = value & (~1 if self.cfg.c else ~3) & M64
        elif addr == c["mcause"]:
            self.mcause = value & (1 << 63 | 0xF)
        elif addr == c["scause"]:
            self.scause = value & (1 << 63 | 0xF)
        elif addr == c["mtval"]:
            self.mtval = value
        elif addr == c["stval"]:
            self.stval = value
        elif addr == c["satp"]:
            mode = value >> 60
            if mode in (SATP_BARE, SATP_SV39):           # N8
                asid_mask = ((1 << self.cfg.asid_bits) - 1) << 44
                self.satp = value & (0xF << 60 | asid_mask | (1 << 44) - 1)
        elif addr == c["mcycle"]:
            self.mcycle = value
        elif addr == c["minstret"]:
            self.minstret = value
        elif addr == c["stimecmp"]:
            self.stimecmp = value                        # N23
        elif addr == c["mseccfg"]:
            self.mseccfg = value & (1 << 8 | 1 << 9)     # N25: USEED, SSEED
        # `seed`'s write value is ignored (N25).
        elif 0x3A0 <= addr <= 0x3BF:
            self.pmp_write(addr, value)                  # N22
        elif addr == c["tselect"] and self.trig_n:
            self.tselect = value & ((1 << self.tsel_bits) - 1)
        elif addr == c["tdata1"] and self.trig_n and self.tselect < self.trig_n:
            self.tdata1[self.tselect] = self.trig_canon(value)
        elif addr == c["tdata2"] and self.trig_n and self.tselect < self.trig_n:
            self.tdata2[self.tselect] = value
        # Everything else that exists and is writable by its address
        # (misa, mcountinhibit, the hpm registers) holds nothing a write
        # can change.

    def csr_access(self, insn, addr, writes):
        """The CSR's value, or the illegal-instruction exception the
        access calls for."""
        value = self.csr_read(addr)
        illegal = value is None
        # Bits 9:8 of the address are the lowest privilege that may use it.
        if bits(addr, 9, 8) > self.prv:
            illegal = True
        # Bits 11:10 both set means read only.
        if writes and bits(addr, 11, 10) == 3:
            illegal = True
        if 0xC00 <= addr <= 0xC1F and not self.counter_allowed(addr):
            illegal = True
        if addr == CSR["satp"] and self.prv == PRV_S and self.mstatus & ST_TVM:
            illegal = True
        # stimecmp in S needs menvcfg.STCE and mcounteren.TM (N23).
        if addr == CSR["stimecmp"] and self.prv == PRV_S and not (
                self.menvcfg & (1 << 63) and self.mcounteren & 2):
            illegal = True
        # seed (N25): never read-only; below M only with SSEED / USEED.
        if addr == CSR["seed"] and value is not None:
            if not writes:
                illegal = True
            if self.prv == PRV_S and not self.mseccfg & (1 << 9):
                illegal = True
            if self.prv == PRV_U and not self.mseccfg & (1 << 8):
                illegal = True
        if illegal:
            raise Trap(EXC_ILLEGAL, insn)
        if addr == CSR["seed"] and self.cfg.zkr:
            # The access completes: it consumes what it read (wipe-on-read).
            self.plat.seed_reads += 1
        return value

    # -- triggers (N24) -----------------------------------------------------

    def trig_canon(self, w):
        """The WARL readback of a tdata1 write: type 2; dmode and action
        forced 0 (action 1, enter debug, needs debug mode, which this model
        does not have); timing, chain, hit and maskmax read 0; the match
        fields (select, sizelo, match, m/s/u, execute/store/load) take."""
        return (2 << 60
                | (w & (1 << 19))          # select
                | (w & (3 << 16))          # sizelo
                | (w & (0xF << 7))         # match
                | (w & (1 << 6))           # m
                | (w & (1 << 4))           # s
                | (w & (1 << 3))           # u
                | (w & 0x7))               # execute, store, load

    def trig_match_priv(self, t1, prv):
        if prv == PRV_M:
            return bool(t1 & (1 << 6))
        if prv == PRV_S:
            return bool(t1 & (1 << 4))
        return bool(t1 & (1 << 3))

    def check_triggers_exec(self):
        """An execute-address trigger fires a breakpoint (cause 3) on the
        instruction at `pc`, before it executes; xtval is the pc."""
        for i in range(self.trig_n):
            t1 = self.tdata1[i]
            if ((t1 >> 2) & 1) and (t1 >> 19 & 1) == 0 and (t1 >> 7 & 0xF) == 0 \
                    and self.trig_match_priv(t1, self.prv) and self.tdata2[i] == self.pc:
                raise Trap(EXC_BREAK, self.pc)

    def check_triggers_mem(self, va, is_store, size, value):
        """A load/store-address trigger (select 0) or a 64-bit store-data
        trigger (select 1) fires a breakpoint before the access; xtval is the
        virtual address."""
        va &= M64
        prv = self.data_privilege()
        for i in range(self.trig_n):
            t1 = self.tdata1[i]
            if (t1 >> 7 & 0xF) != 0 or not self.trig_match_priv(t1, prv):
                continue
            want = (t1 >> 1 & 1) if is_store else (t1 & 1)
            if not want:
                continue
            if (t1 >> 19 & 1) == 0:
                if self.tdata2[i] == va:
                    raise Trap(EXC_BREAK, va)
            elif is_store and size == 8 and self.tdata2[i] == (value & M64):
                raise Trap(EXC_BREAK, va)

    # -- traps --------------------------------------------------------------

    def enter_trap(self, cause, tval, interrupt, to_s=None):
        """Takes a trap at the current pc. For an exception the target
        mode follows medeleg; an interrupt's target was decided when it
        was chosen."""
        if to_s is None:
            to_s = self.prv <= PRV_S and bool(self.medeleg >> cause & 1)
        code = (1 << 63 if interrupt else 0) | cause
        st = self.mstatus
        if to_s:
            self.sepc = self.pc
            self.scause = code
            self.stval = tval & M64
            st = st & ~ST_SPP | (ST_SPP if self.prv == PRV_S else 0)
            st = st & ~ST_SPIE | (ST_SPIE if st & ST_SIE else 0)
            st &= ~ST_SIE
            self.prv = PRV_S
            tvec = self.stvec
        else:
            self.mepc = self.pc
            self.mcause = code
            self.mtval = tval & M64
            st = st & ~(3 << ST_MPP_SHIFT) | self.prv << ST_MPP_SHIFT
            st = st & ~ST_MPIE | (ST_MPIE if st & ST_MIE else 0)
            st &= ~ST_MIE
            self.prv = PRV_M
            tvec = self.mtvec
        self.mstatus = st
        self.reservation = None
        base = tvec & ~3
        if interrupt and tvec & 1:
            base += 4 * cause
        self.pc = base & M64

    def pending_interrupt(self):
        """The interrupt to take now and whether it goes to S, or None."""
        active = self.mip() & self.mie
        if not active:
            return None
        m_enabled = self.prv < PRV_M or bool(self.mstatus & ST_MIE)
        s_enabled = self.prv < PRV_S or (self.prv == PRV_S and bool(self.mstatus & ST_SIE))
        m_set = active & ~self.mideleg if m_enabled else 0
        s_set = active & self.mideleg if s_enabled else 0
        for pending, to_s in ((m_set, False), (s_set, True)):
            for cause in PRIORITY:
                if pending >> cause & 1:
                    return cause, to_s
        return None

    # -- address translation ------------------------------------------------

    def data_privilege(self):
        """The privilege loads and stores are checked at (MPRV)."""
        if self.prv == PRV_M and self.mstatus & ST_MPRV:
            return self.mstatus >> ST_MPP_SHIFT & 3
        return self.prv

    def translate(self, va, kind, prv, update=True):
        """The physical address of `va` for an access of `kind` at
        privilege `prv`, by the algorithm of the privileged manual's
        "Virtual Address Translation Process" with LEVELS=3, PTESIZE=8.
        Raises the page fault of the access. With `update` false, A and D
        are checked but never written (N13)."""
        va &= M64
        if prv == PRV_M or self.satp >> 60 != SATP_SV39:
            return va
        fault = Trap(PAGE_FAULT[kind], va)
        # Bits 63:39 must all equal bit 38.
        top = va >> 38
        if top not in (0, (1 << 26) - 1):
            raise fault
        self.walks += 1
        vpn = [bits(va, 20, 12), bits(va, 29, 21), bits(va, 38, 30)]
        a = (self.satp & ((1 << 44) - 1)) << 12            # step 1
        i = 2
        while True:
            pte_addr = a + vpn[i] * 8                       # step 2
            # A PMP denial or a bus error on an implicit PTE read is an
            # access fault of the original access kind, not a page fault
            # (N21/N22).
            if not self.pmp_ok(pte_addr, "r", prv):
                raise Trap(ACCESS_FAULT[kind], va)
            try:
                pte = self.plat.read(pte_addr, 8)
            except BusError:
                raise Trap(ACCESS_FAULT[kind], va)
            # step 3. Bits 62:54 are reserved; Svnapot's N (bit 63) is a
            # reserved-bit fault unless it names the only defined encoding:
            # a 64 KiB leaf (ppn[3:0]=1000) at the 4 KiB level (N18).
            leaf = bool(pte & (PTE_R | PTE_X))
            napot = bool(pte & PTE_N and leaf and i == 0 and bits(pte, 13, 10) == 0b1000)
            # Svpbmt (N19): PBMT (62:61) is honoured in a leaf only with
            # menvcfg.PBMTE; 00 PMA, 01 NC, 10 IO (NC and IO behave as PMA
            # here), 11 reserved. Otherwise a nonzero PBMT is reserved.
            pbmt = bits(pte, 62, 61)
            pbmt_ok = pbmt == 0 or (self.menvcfg & 1 << 62 and leaf and pbmt != 3)
            if (not pte & PTE_V or (not pte & PTE_R and pte & PTE_W)
                    or bits(pte, 60, 54) or not pbmt_ok or (pte & PTE_N and not napot)):
                raise fault
            if leaf:
                break                                       # step 4: a leaf
            if pte & (PTE_D | PTE_A | PTE_U):               # N11
                raise fault
            i -= 1
            if i < 0:
                raise fault
            a = bits(pte, 53, 10) << 12
        # step 5: the permission bits.
        if kind == FETCH:
            ok = bool(pte & PTE_X)
        elif kind == LOAD:
            ok = bool(pte & PTE_R) or bool(self.mstatus & ST_MXR and pte & PTE_X)
        else:
            ok = bool(pte & PTE_W)
        if pte & PTE_U:
            if prv == PRV_S and (kind == FETCH or not self.mstatus & ST_SUM):
                ok = False
        elif prv == PRV_U:
            ok = False
        if not ok:
            raise fault
        ppn = bits(pte, 53, 10)
        if napot:                                          # Svnapot: ppn[3:0] from the VA
            ppn = (ppn & ~0xF) | bits(va, 15, 12)
        # step 6: a misaligned superpage.
        if i > 0 and ppn & ((1 << (9 * i)) - 1):
            raise fault
        # step 7: A and D.
        if not pte & PTE_A or (kind == STORE and not pte & PTE_D):
            # Hardware update happens for `hw`, or for `svadu` with
            # menvcfg.ADUE, every kind (N20). Otherwise (Svade, or Svadu
            # with ADUE clear) it is a page fault.
            hw = (self.cfg.ad == "hw"
                  or (self.cfg.ad == "svadu" and self.menvcfg & 1 << 61))
            if not hw:
                raise fault
            if update:
                new = pte | PTE_A | (PTE_D if kind == STORE else 0)
                if not self.pmp_ok(pte_addr, "w", prv):
                    raise Trap(ACCESS_FAULT[kind], va)
                try:
                    self.plat.write(pte_addr, 8, new)
                except BusError:
                    raise Trap(ACCESS_FAULT[kind], va)
        # step 8.
        low = va & ((1 << (12 + 9 * i)) - 1)
        return (ppn >> (9 * i) << (12 + 9 * i)) | low

    # -- memory -------------------------------------------------------------

    def load(self, rec, addr, size, signed, misalign_cause=EXC_LMISALIGN):
        addr &= M64
        self.check_triggers_mem(addr, False, size, None)   # N24, before the access
        if addr % size:
            raise Trap(misalign_cause, addr)
        prv = self.data_privilege()
        pa = self.translate(addr, LOAD, prv)
        if not self.pmp_ok(pa, "r", prv):
            raise Trap(EXC_LACCESS, addr)
        try:
            value = self.plat.read(pa, size)
        except BusError:
            raise Trap(EXC_LACCESS, addr)
        shift = 8 * (addr & 7)
        rec.maddr, rec.mpaddr = addr & ~7, pa & ~7
        rec.rmask, rec.rdata = ((1 << size) - 1) << (addr & 7), value << shift
        return sx(value, 8 * size) & M64 if signed else value

    def store(self, rec, addr, size, value, pa=None):
        addr &= M64
        self.check_triggers_mem(addr, True, size, value)   # N24, before the access
        if addr % size:
            raise Trap(EXC_SMISALIGN, addr)
        prv = self.data_privilege()
        if pa is None:
            pa = self.translate(addr, STORE, prv)
        if not self.pmp_ok(pa, "w", prv):
            raise Trap(EXC_SACCESS, addr)
        value &= (1 << (8 * size)) - 1
        try:
            self.plat.write(pa, size, value)
        except BusError:
            raise Trap(EXC_SACCESS, addr)
        rec.maddr, rec.mpaddr = addr & ~7, pa & ~7
        rec.wmask, rec.wdata = ((1 << size) - 1) << (addr & 7), value << (8 * (addr & 7))

    def muldiv_next(self):
        """Whether the instruction at pc is a multiply or divide this hart
        implements (C1). Looks without side effects: a fetch that would
        fault, or set an A bit, is not made, nor counted as a walk."""
        walks = self.walks

        def peek(addr):
            pa = self.translate(addr & M64, FETCH, self.prv, update=False)
            if not self.pmp_ok(pa, "x", self.prv):
                raise Trap(EXC_IACCESS, addr)
            return self.plat.read(pa, 2)

        try:
            low = peek(self.pc)
            if low & 3 != 3:
                return False
            high = peek(self.pc + 2)
        except (Trap, BusError):
            return False
        finally:
            self.walks = walks
        insn = low | high << 16
        opcode, f3 = insn & 0x7F, insn >> 12 & 7
        if insn >> 25 != 1 or opcode not in (0x33, 0x3B):
            return False
        if f3 >= 4:
            return self.cfg.div
        return self.cfg.mul and (opcode == 0x33 or f3 == 0)

    def fetch16(self, addr):
        pa = self.translate(addr, FETCH, self.prv)
        if not self.pmp_ok(pa, "x", self.prv):
            raise Trap(EXC_IACCESS, addr)
        try:
            return self.plat.read(pa, 2)
        except BusError:
            raise Trap(EXC_IACCESS, addr)

    # -- one instruction ----------------------------------------------------

    def step(self):
        """Runs one instruction boundary. Returns a Record, or None when an
        interrupt was taken instead of an instruction."""
        chosen = self.pending_interrupt()
        if chosen is not None and self.muldiv_next():
            chosen = None
        if chosen is not None:
            cause, to_s = chosen
            self.enter_trap(cause, 0, True, to_s)
            self.intr_next = True
            return None

        rec = Record()
        rec.pc = self.pc
        rec.mode = self.prv
        rec.intr = self.intr_next
        self.count_this = True
        try:
            low = self.fetch16(self.pc)
            compressed = self.cfg.c and (low & 3) != 3
            if compressed:
                insn, length = low, 2
            else:
                try:
                    insn, length = low | self.fetch16((self.pc + 2) & M64) << 16, 4
                except Trap:
                    rec.insn = 0
                    raise
            rec.insn = insn
            self.next_pc = (self.pc + length) & M64
            # An execute-address trigger fires before the instruction runs,
            # taking precedence over its own effects (N24).
            self.check_triggers_exec()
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
                self.minstret = (self.minstret + 1) & M64
            self.retired += 1
        if not rec.rmask and not rec.wmask:
            rec.maddr = rec.mpaddr = 0
        rec.npc = self.pc
        rec.mstatus, rec.mepc, rec.mcause, rec.mtval = self.mstatus, self.mepc, self.mcause, self.mtval
        rec.sepc, rec.scause, rec.stval = self.sepc, self.scause, self.stval
        rec.satp = self.satp
        return rec

    def reads(self, rec, rs1, rs2):
        rec.rs1, rec.rs1v = rs1, self.x[rs1]
        rec.rs2, rec.rs2v = rs2, self.x[rs2]
        return rec.rs1v, rec.rs2v

    def writes(self, rec, rd, value):
        if rd:
            rec.rd, rec.rdv = rd, value & M64

    def jump(self, target):
        """A control transfer; without C the target must be a multiple of four."""
        target &= ~1 & M64
        if not self.cfg.c and target & 2:
            raise Trap(EXC_IMISALIGN, target)
        self.next_pc = target

    def exec32(self, rec, insn):
        name = None
        for candidate, (mask, match) in self.table:
            if insn & mask == match:
                name = candidate
                break
        if name is None:
            raise Trap(EXC_ILLEGAL, insn)
        rd, rs1, rs2 = bits(insn, 11, 7), bits(insn, 19, 15), bits(insn, 24, 20)
        imm_i = sx(insn >> 20, 12)
        imm_s = sx(bits(insn, 31, 25) << 5 | bits(insn, 11, 7), 12)
        imm_b = sx(bits(insn, 31, 31) << 12 | bits(insn, 7, 7) << 11
                   | bits(insn, 30, 25) << 5 | bits(insn, 11, 8) << 1, 13)
        imm_u = sx(insn & 0xFFFFF000, 32)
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
                "blt": sx(a, 64) < sx(b, 64), "bge": sx(a, 64) >= sx(b, 64),
                "bltu": a < b, "bgeu": a >= b,
            }[name]
            if taken:
                self.jump(pc + imm_b)
        elif name in LOADS:
            a, _ = self.reads(rec, rs1, 0)
            size, signed = LOADS[name]
            self.writes(rec, rd, self.load(rec, a + imm_i, size, signed))
        elif name in STORES:
            a, b = self.reads(rec, rs1, rs2)
            self.store(rec, a + imm_s, STORES[name], b)
        elif name in IMM_OPS:
            a, _ = self.reads(rec, rs1, 0)
            imm = bits(insn, 25, 20) if name in ("slli", "srli", "srai") else imm_i & M64
            self.writes(rec, rd, alu(name, a, imm))
        elif name in REG_OPS:
            a, b = self.reads(rec, rs1, rs2)
            self.writes(rec, rd, alu(name, a, b))
        elif name in IMM_W:
            a, _ = self.reads(rec, rs1, 0)
            imm = bits(insn, 24, 20) if name != "addiw" else imm_i & M64
            self.writes(rec, rd, alu_w(name, a, imm))
        elif name in REG_W:
            a, b = self.reads(rec, rs1, rs2)
            self.writes(rec, rd, alu_w(name, a, b))
        elif name in MULDIV or name in MULDIV_W:
            a, b = self.reads(rec, rs1, rs2)
            self.writes(rec, rd, muldiv(name, a, b))
        elif name in ("fence", "fence.i"):
            pass
        elif name == "ecall":
            raise Trap({PRV_U: EXC_ECALL_U, PRV_S: EXC_ECALL_S, PRV_M: EXC_ECALL_M}[self.prv], 0)
        elif name == "ebreak":
            raise Trap(EXC_BREAK, pc)
        elif name == "mret":
            if self.prv != PRV_M:
                raise Trap(EXC_ILLEGAL, insn)
            self.do_mret()
        elif name == "sret":
            if self.prv == PRV_U or (self.prv == PRV_S and self.mstatus & ST_TSR):
                raise Trap(EXC_ILLEGAL, insn)
            self.do_sret()
        elif name == "wfi":
            if self.prv == PRV_U or (self.prv == PRV_S and self.mstatus & ST_TW):
                raise Trap(EXC_ILLEGAL, insn)
            self.do_wfi()
        elif name in ("sfence.vma", "sinval.vma"):
            # The operands are read, and shown, before the privilege check,
            # as a CSR instruction's source is: an illegal SFENCE.VMA's
            # record names rs1 and rs2 like an illegal CSRRW's names rs1.
            # Nothing architectural depends on it; it is the trace's
            # convention, agreed with the RTL core's RVFI (see
            # tools/rv64imac_model.md, "Compared with the RTL core").
            # SINVAL.VMA (Svinval) is SFENCE.VMA here (N17).
            self.reads(rec, rs1, rs2)
            if self.prv == PRV_U or (self.prv == PRV_S and self.mstatus & ST_TVM):
                raise Trap(EXC_ILLEGAL, insn)
        elif name in ("sfence.w.inval", "sfence.inval.ir"):
            # Svinval's ordering fences: legal no-ops, with SFENCE.VMA's
            # privilege rules (N17). Their rs1 and rs2 are zero.
            if self.prv == PRV_U or (self.prv == PRV_S and self.mstatus & ST_TVM):
                raise Trap(EXC_ILLEGAL, insn)
        elif name in CSR_OPS:
            self.exec_csr(rec, name, insn, rd, rs1)
        elif name.startswith("lr."):
            a, _ = self.reads(rec, rs1, 0)
            size = 4 if name.endswith(".w") else 8
            value = self.load(rec, a, size, True)
            self.reservation = rec.mpaddr | (a & 7)
            self.writes(rec, rd, value)
        elif name.startswith("sc."):
            a, b = self.reads(rec, rs1, rs2)
            size = 4 if name.endswith(".w") else 8
            if a % size:
                raise Trap(EXC_SMISALIGN, a)
            prv = self.data_privilege()
            # The core's walker, under Svadu, sets A/D while translating an
            # SC as a store, before it knows the SC will fail: so the probe
            # updates under `svadu` (N13 keeps no A/D on a failing SC only
            # for `hw`, where the walker is not used).
            pa = self.translate(a, STORE, prv, update=self.cfg.ad == "svadu")
            if self.reservation is not None and (
                    pa == self.reservation if self.cfg.lr_exact
                    else pa & ~7 == self.reservation & ~7):
                pa = self.translate(a, STORE, prv)
                self.store(rec, a, size, b, pa)
                self.writes(rec, rd, 0)
            else:
                self.writes(rec, rd, 1)
            self.reservation = None
        elif name.startswith("amo"):
            a, b = self.reads(rec, rs1, rs2)
            size = 4 if name.endswith(".w") else 8
            if a % size:
                raise Trap(EXC_SMISALIGN, a)
            # An AMO is checked as a store, so it never raises a load
            # page fault; one translation serves the read and the write.
            pa = self.translate(a, STORE, self.data_privilege())
            # An AMO needs store/W permission; a PMP denial or a bus error on
            # either half is a store/AMO access fault (cause 7, N21/N22).
            if not self.pmp_ok(pa, "w", self.data_privilege()):
                raise Trap(EXC_SACCESS, a)
            try:
                old = self.plat.read(pa, size)
            except BusError:
                raise Trap(EXC_SACCESS, a)
            shift = 8 * (a & 7)
            rec.maddr, rec.mpaddr = a & ~7, pa & ~7
            rec.rmask, rec.rdata = ((1 << size) - 1) << (a & 7), old << shift
            self.store(rec, a, size, amo(name[3:-2], old, b, 8 * size), pa)
            self.writes(rec, rd, sx(old, 8 * size) & M64)
        else:
            raise ModelError(name)

    def do_mret(self):
        st = self.mstatus
        mpp = st >> ST_MPP_SHIFT & 3
        self.next_pc = self.mepc
        st = st & ~ST_MIE | (ST_MIE if st & ST_MPIE else 0)
        st |= ST_MPIE
        if mpp != PRV_M:
            st &= ~ST_MPRV
        st &= ~(3 << ST_MPP_SHIFT)                       # MPP = U
        self.mstatus = st
        self.prv = mpp
        self.reservation = None

    def do_sret(self):
        st = self.mstatus
        spp = PRV_S if st & ST_SPP else PRV_U
        self.next_pc = self.sepc
        st = st & ~ST_SIE | (ST_SIE if st & ST_SPIE else 0)
        st |= ST_SPIE
        st &= ~ST_SPP
        st &= ~ST_MPRV                                   # the new mode is not M
        self.mstatus = st
        self.prv = spp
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
            base = self.csr_rmw_base(addr, old)
            new = {"csrrw": source, "csrrs": base | source, "csrrc": base & ~source}[op] & M64
            self.csr_write(addr, new)
            if addr == CSR["minstret"]:
                self.count_this = False
        self.writes(rec, rd, old)

    # -- the compressed instructions, each from its own format ---------------

    def exec16(self, rec, c):
        quadrant, funct3 = c & 3, c >> 13
        pc = self.pc
        rdp, rs1p = 8 + bits(c, 4, 2), 8 + bits(c, 9, 7)
        rd, rs2 = bits(c, 11, 7), bits(c, 6, 2)
        imm6 = sx(bits(c, 12, 12) << 5 | bits(c, 6, 2), 6)
        shamt = bits(c, 12, 12) << 5 | bits(c, 6, 2)
        illegal = Trap(EXC_ILLEGAL, c)
        # Offsets of the doubleword and word forms.
        off_w = bits(c, 5, 5) << 6 | bits(c, 12, 10) << 3 | bits(c, 6, 6) << 2
        off_d = bits(c, 6, 5) << 6 | bits(c, 12, 10) << 3

        if quadrant == 0:
            if funct3 == 0:        # C.ADDI4SPN
                imm = (bits(c, 10, 7) << 6 | bits(c, 12, 11) << 4 | bits(c, 5, 5) << 3
                       | bits(c, 6, 6) << 2)
                if imm == 0:
                    raise illegal
                a, _ = self.reads(rec, 2, 0)
                self.writes(rec, rdp, a + imm)
            elif funct3 == 2:      # C.LW
                a, _ = self.reads(rec, rs1p, 0)
                self.writes(rec, rdp, self.load(rec, a + off_w, 4, True))
            elif funct3 == 3:      # C.LD
                a, _ = self.reads(rec, rs1p, 0)
                self.writes(rec, rdp, self.load(rec, a + off_d, 8, True))
            elif funct3 == 6:      # C.SW
                a, b = self.reads(rec, rs1p, rdp)
                self.store(rec, a + off_w, 4, b)
            elif funct3 == 7:      # C.SD
                a, b = self.reads(rec, rs1p, rdp)
                self.store(rec, a + off_d, 8, b)
            else:                  # C.FLD, reserved, C.FSD
                raise illegal
        elif quadrant == 1:
            if funct3 == 0:        # C.NOP, C.ADDI
                a, _ = self.reads(rec, rd, 0)
                self.writes(rec, rd, a + imm6)
            elif funct3 == 1:      # C.ADDIW
                if rd == 0:
                    raise illegal
                a, _ = self.reads(rec, rd, 0)
                self.writes(rec, rd, alu_w("addiw", a, imm6 & M64))
            elif funct3 == 5:      # C.J
                imm = sx(bits(c, 12, 12) << 11 | bits(c, 8, 8) << 10 | bits(c, 10, 9) << 8
                         | bits(c, 6, 6) << 7 | bits(c, 7, 7) << 6 | bits(c, 2, 2) << 5
                         | bits(c, 11, 11) << 4 | bits(c, 5, 3) << 1, 12)
                self.jump(pc + imm)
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
                if kind in (0, 1):  # C.SRLI, C.SRAI: six-bit shift amounts
                    a, _ = self.reads(rec, rs1p, 0)
                    self.writes(rec, rs1p, alu("srli" if kind == 0 else "srai", a, shamt))
                elif kind == 2:    # C.ANDI
                    a, _ = self.reads(rec, rs1p, 0)
                    self.writes(rec, rs1p, a & (imm6 & M64))
                elif not bits(c, 12, 12):
                    a, b = self.reads(rec, rs1p, rdp)
                    op = ("sub", "xor", "or", "and")[bits(c, 6, 5)]
                    self.writes(rec, rs1p, alu(op, a, b))
                else:              # C.SUBW, C.ADDW, two reserved
                    if bits(c, 6, 5) > 1:
                        raise illegal
                    a, b = self.reads(rec, rs1p, rdp)
                    self.writes(rec, rs1p, alu_w(("subw", "addw")[bits(c, 6, 5)], a, b))
            else:                  # C.BEQZ, C.BNEZ
                imm = sx(bits(c, 12, 12) << 8 | bits(c, 6, 5) << 6 | bits(c, 2, 2) << 5
                         | bits(c, 11, 10) << 3 | bits(c, 4, 3) << 1, 9)
                a, _ = self.reads(rec, rs1p, 0)
                if (a == 0) == (funct3 == 6):
                    self.jump(pc + imm)
        elif quadrant == 2:
            if funct3 == 0:        # C.SLLI
                a, _ = self.reads(rec, rd, 0)
                self.writes(rec, rd, alu("slli", a, shamt))
            elif funct3 == 2:      # C.LWSP
                if rd == 0:
                    raise illegal
                imm = bits(c, 3, 2) << 6 | bits(c, 12, 12) << 5 | bits(c, 6, 4) << 2
                a, _ = self.reads(rec, 2, 0)
                self.writes(rec, rd, self.load(rec, a + imm, 4, True))
            elif funct3 == 3:      # C.LDSP
                if rd == 0:
                    raise illegal
                imm = bits(c, 4, 2) << 6 | bits(c, 12, 12) << 5 | bits(c, 6, 5) << 3
                a, _ = self.reads(rec, 2, 0)
                self.writes(rec, rd, self.load(rec, a + imm, 8, True))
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
                        raise Trap(EXC_BREAK, pc)
                    a, _ = self.reads(rec, rd, 0)   # C.JALR
                    self.jump(a)
                    self.writes(rec, 1, self.next_pc_link())
                else:              # C.ADD
                    a, b = self.reads(rec, rd, rs2)
                    self.writes(rec, rd, a + b)
            elif funct3 == 6:      # C.SWSP
                imm = bits(c, 8, 7) << 6 | bits(c, 12, 9) << 2
                a, b = self.reads(rec, 2, rs2)
                self.store(rec, a + imm, 4, b)
            elif funct3 == 7:      # C.SDSP
                imm = bits(c, 9, 7) << 6 | bits(c, 12, 10) << 3
                a, b = self.reads(rec, 2, rs2)
                self.store(rec, a + imm, 8, b)
            else:                  # C.FLDSP, C.FSDSP
                raise illegal
        else:
            raise ModelError("not a compressed instruction")

    def next_pc_link(self):
        return (self.pc + 2) & M64


# ---------------------------------------------------------------------------
# The worked Sv39 cases
# ---------------------------------------------------------------------------

def selftest():
    """Page-table cases worked by hand from the privileged manual's text,
    each with the answer typed here before the model computed anything.
    Prints one line a case and returns the number that failed."""
    failures = 0

    def pte(ppn, flags):
        return ppn << 10 | flags

    def fresh(ad="hw"):
        plat = Platform(1 << 22)
        hart = Hart(Config("mac", ad=ad), plat)
        hart.satp = SATP_SV39 << 60 | 0x100          # root table at 0x10_0000
        return hart, plat

    leaf = PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D

    def case(name, run, expect):
        nonlocal failures
        try:
            got = run()
        except Trap as trap:
            got = ("fault", trap.cause, trap.tval)
        ok = got == expect
        failures += not ok
        print("%-4s %s: expected %s, got %s" % ("ok" if ok else "FAIL", name,
                                                _show(expect), _show(got)))

    # 1. A 4 KiB page. va 0x4000_1234: vpn2=1, vpn1=0, vpn0=1, offset 0x234.
    # Root at 0x10_0000 entry 1 at 0x10_0008 -> table 0x10_1000; entry 0
    # there -> table 0x10_2000; entry 1 at 0x10_2008 is a leaf for ppn 0x333,
    # so pa = 0x33_3234.
    hart, plat = fresh()
    plat.write(0x10_0008, 8, pte(0x101, PTE_V))
    plat.write(0x10_1000, 8, pte(0x102, PTE_V))
    plat.write(0x10_2008, 8, pte(0x333, leaf))
    case("4 KiB page", lambda: hart.translate(0x4000_1234, LOAD, PRV_S), 0x33_3234)

    # 2. A 2 MiB megapage: entry 0 of the level-1 table at 0x10_1000 is a
    # leaf with ppn 0x200 (aligned: ppn[0] = 0). va 0x4001_2345 has vpn1=0,
    # vpn0=0x12, so pa = 0x200 << 12 | 0x1_2345 = 0x21_2345.
    hart, plat = fresh()
    plat.write(0x10_0008, 8, pte(0x101, PTE_V))
    plat.write(0x10_1000, 8, pte(0x200, leaf))
    case("megapage", lambda: hart.translate(0x4001_2345, LOAD, PRV_S), 0x21_2345)

    # 3. The same megapage with ppn 0x201: ppn[0] != 0 is a misaligned
    # superpage, step 6: a load page fault with the va in tval.
    hart, plat = fresh()
    plat.write(0x10_0008, 8, pte(0x101, PTE_V))
    plat.write(0x10_1000, 8, pte(0x201, leaf))
    case("misaligned megapage", lambda: hart.translate(0x4001_2345, LOAD, PRV_S),
         ("fault", 13, 0x4001_2345))

    # 4. A 1 GiB gigapage at the root: entry 2 (va 0x8000_0000..) with ppn
    # 0x4_0000 (ppn[1] = ppn[0] = 0). va 0x8765_4321 -> pa 0x4000_0000 +
    # 0x0765_4321 = 0x4765_4321.
    hart, plat = fresh()
    plat.write(0x10_0010, 8, pte(0x4_0000, leaf))
    case("gigapage", lambda: hart.translate(0x8765_4321, FETCH, PRV_S), 0x4765_4321)

    # 5. The gigapage with ppn 0x4_0200: ppn[1] = 1, misaligned; a store
    # page fault.
    hart, plat = fresh()
    plat.write(0x10_0010, 8, pte(0x4_0200, leaf))
    case("misaligned gigapage", lambda: hart.translate(0x8765_4321, STORE, PRV_S),
         ("fault", 15, 0x8765_4321))

    # 6. The upper half: va 0xFFFF_FFC0_0000_0000 is vpn2 = 0x100 (bit 38
    # set, 63:39 all ones), so root entry 0x100 at 0x10_0800.
    hart, plat = fresh()
    plat.write(0x10_0800, 8, pte(0x8_0000, leaf))
    case("upper half gigapage", lambda: hart.translate(0xFFFF_FFC0_0000_0010, LOAD, PRV_S),
         0x8000_0010)

    # 7. Not canonical: bit 39 differs from bit 38. A fault before any walk.
    hart, plat = fresh()
    case("non-canonical", lambda: hart.translate(0x0000_0080_0000_0000, LOAD, PRV_S),
         ("fault", 13, 0x80_0000_0000))

    # 8. V=0 at the root: a fetch page fault.
    hart, plat = fresh()
    case("invalid root entry", lambda: hart.translate(0x1000, FETCH, PRV_U), ("fault", 12, 0x1000))

    # 9. R=0 W=1 is reserved: a fault even for a fetch from an X page.
    hart, plat = fresh()
    plat.write(0x10_0000, 8, pte(0, PTE_V | PTE_W | PTE_X | PTE_A | PTE_D))
    case("W without R", lambda: hart.translate(0x1000, FETCH, PRV_S), ("fault", 12, 0x1000))

    # 10. A pointer at level 0 (no R, W, X there): i becomes -1, a fault.
    hart, plat = fresh()
    plat.write(0x10_0000, 8, pte(0x101, PTE_V))
    plat.write(0x10_1000, 8, pte(0x102, PTE_V))
    plat.write(0x10_2000, 8, pte(0x103, PTE_V))
    case("pointer at level 0", lambda: hart.translate(0x0, LOAD, PRV_S), ("fault", 13, 0))

    # 11-14. U and SUM. A U=1 page read from S faults with SUM=0 and not
    # with SUM=1; it is never executable from S; a U=0 page faults from U.
    def user_page(flags):
        hart, plat = fresh()
        plat.write(0x10_0000, 8, pte(0x101, PTE_V))
        plat.write(0x10_1000, 8, pte(0x102, PTE_V))
        plat.write(0x10_2000, 8, pte(0x55, flags))
        return hart

    hart = user_page(leaf | PTE_U)
    case("S reads a U page, SUM=0", lambda: hart.translate(0x10, LOAD, PRV_S), ("fault", 13, 0x10))
    hart = user_page(leaf | PTE_U)
    hart.mstatus |= ST_SUM
    case("S reads a U page, SUM=1", lambda: hart.translate(0x10, LOAD, PRV_S), 0x55010)
    hart = user_page(leaf | PTE_U)
    hart.mstatus |= ST_SUM
    case("S executes a U page, SUM=1", lambda: hart.translate(0x10, FETCH, PRV_S), ("fault", 12, 0x10))
    hart = user_page(leaf)
    case("U reads an S page", lambda: hart.translate(0x10, LOAD, PRV_U), ("fault", 13, 0x10))

    # 15-16. MXR: an execute-only page is readable only with MXR=1.
    hart = user_page(PTE_V | PTE_X | PTE_A)
    case("load from X-only, MXR=0", lambda: hart.translate(0x18, LOAD, PRV_S), ("fault", 13, 0x18))
    hart = user_page(PTE_V | PTE_X | PTE_A)
    hart.mstatus |= ST_MXR
    case("load from X-only, MXR=1", lambda: hart.translate(0x18, LOAD, PRV_S), 0x55018)

    # 17. A store to a read-only page: a store page fault.
    hart = user_page(PTE_V | PTE_R | PTE_A | PTE_D)
    case("store to read-only", lambda: hart.translate(0x20, STORE, PRV_S), ("fault", 15, 0x20))

    # 18-19. A and D, hardware-managed: a store to a page with A=D=0 sets
    # both in the PTE in memory; a load sets only A.
    hart = user_page(PTE_V | PTE_R | PTE_W)
    hart.translate(0x20, STORE, PRV_S)
    case("store sets A and D", lambda: hart.plat.read(0x10_2000, 8) & 0xFF,
         PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    hart = user_page(PTE_V | PTE_R | PTE_W)
    hart.translate(0x20, LOAD, PRV_S)
    case("load sets A only", lambda: hart.plat.read(0x10_2000, 8) & 0xFF,
         PTE_V | PTE_R | PTE_W | PTE_A)

    # 20-21. Svade: the same accesses fault and the PTE is unchanged.
    def svade_page(flags):
        hart, plat = fresh("svade")
        plat.write(0x10_0000, 8, pte(0x101, PTE_V))
        plat.write(0x10_1000, 8, pte(0x102, PTE_V))
        plat.write(0x10_2000, 8, pte(0x55, flags))
        return hart

    hart = svade_page(PTE_V | PTE_R | PTE_W | PTE_A)
    case("svade: store with D=0", lambda: hart.translate(0x28, STORE, PRV_S), ("fault", 15, 0x28))
    hart = svade_page(PTE_V | PTE_R | PTE_W | PTE_A)
    case("svade: load with A=1, D=0", lambda: hart.translate(0x28, LOAD, PRV_S), 0x55028)

    # 22. A failed permission check sets no A bit (step 5 comes before 7).
    hart = user_page(PTE_V | PTE_R)
    case("faulting store leaves A clear",
         lambda: (_swallow(lambda: hart.translate(0x20, STORE, PRV_S)),
                  hart.plat.read(0x10_2000, 8) & 0xFF)[1],
         PTE_V | PTE_R)

    # 23. Bits 63:54 set in a leaf (Svpbmt's field, not implemented): a fault.
    hart = user_page(leaf | 1 << 61)
    case("PBMT bits set", lambda: hart.translate(0x0, LOAD, PRV_S), ("fault", 13, 0))

    # 24. M mode is never translated, whatever satp says; MPRV with MPP=S is.
    hart = user_page(leaf)
    case("M mode is physical", lambda: hart.translate(0x10, LOAD, PRV_M), 0x10)
    hart.mstatus = hart.mstatus & ~(3 << ST_MPP_SHIFT) | ST_MPRV | PRV_S << ST_MPP_SHIFT
    case("MPRV with MPP=S", lambda: hart.translate(0x10, LOAD, hart.data_privilege()), 0x55010)

    # 25-27. Svnapot: a 64 KiB NAPOT leaf (N set, ppn[3:0]=1000) at level 0.
    # ppn base 0x330 (64 KiB aligned). va vpn0 = 5 -> translated ppn[3:0] =
    # 5, so pa = 0x335234. A wrong encoding, or N on a superpage, faults.
    def napot(level_entry, ppn):
        hart, plat = fresh()
        plat.write(0x10_0008, 8, pte(0x101, PTE_V))
        plat.write(0x10_1000, 8, pte(0x102, PTE_V))
        plat.write(0x10_2000 + 8 * 5, 8, pte(ppn, level_entry))
        return hart
    # va 0x4000_5234: vpn2=1, vpn1=0, vpn0=5, offset 0x234.
    hart = napot(leaf | PTE_N, 0x338)
    case("napot 64 KiB leaf", lambda: hart.translate(0x4000_5234, LOAD, PRV_S), 0x33_5234)
    hart = napot(leaf | PTE_N, 0x330)                   # ppn[3:0]=0, not 1000
    case("napot wrong encoding", lambda: hart.translate(0x4000_5234, LOAD, PRV_S),
         ("fault", 13, 0x4000_5234))
    # N on a gigapage leaf at the root: reserved, a fault.
    hart, plat = fresh()
    plat.write(0x10_0010, 8, pte(0x4_0008, leaf | PTE_N))
    case("napot on a gigapage", lambda: hart.translate(0x8765_4321, LOAD, PRV_S),
         ("fault", 13, 0x8765_4321))

    # 28-30. Svpbmt: PBMT (62:61) in a leaf is honoured only with
    # menvcfg.PBMTE; 11 is always reserved; NC/IO behave as PMA.
    def pbmt(value, pbmte):
        hart, plat = fresh()
        plat.write(0x10_0008, 8, pte(0x101, PTE_V))
        plat.write(0x10_1000, 8, pte(0x102, PTE_V))
        plat.write(0x10_2008, 8, pte(0x333, leaf | value << 61))
        if pbmte:
            hart.menvcfg |= 1 << 62
        return hart
    hart = pbmt(1, True)                       # NC, PBMTE set
    case("pbmt NC with PBMTE", lambda: hart.translate(0x4000_1234, LOAD, PRV_S), 0x33_3234)
    hart = pbmt(2, False)                       # IO, PBMTE clear
    case("pbmt IO without PBMTE", lambda: hart.translate(0x4000_1234, LOAD, PRV_S),
         ("fault", 13, 0x4000_1234))
    hart = pbmt(3, True)                        # reserved
    case("pbmt reserved", lambda: hart.translate(0x4000_1234, LOAD, PRV_S),
         ("fault", 13, 0x4000_1234))

    # 31-35. Svadu: leaves updated under menvcfg.ADUE, a fetch's A too;
    # ADUE clear faults like Svade, a fetch as well.
    def svadu_page(flags, adue=True):
        plat = Platform(1 << 22)
        hart = Hart(Config("mac", ad="svadu"), plat)
        hart.satp = SATP_SV39 << 60 | 0x100
        plat.write(0x10_0000, 8, pte(0x101, PTE_V))
        plat.write(0x10_1000, 8, pte(0x102, PTE_V))
        plat.write(0x10_2000, 8, pte(0x55, flags))
        if adue:
            hart.menvcfg |= 1 << 61
        return hart
    hart = svadu_page(PTE_V | PTE_R | PTE_W)        # A=0, D=0
    hart.translate(0x20, LOAD, PRV_S)
    case("svadu load sets A", lambda: hart.plat.read(0x10_2000, 8) & 0xFF,
         PTE_V | PTE_R | PTE_W | PTE_A)
    hart = svadu_page(PTE_V | PTE_R | PTE_W)
    hart.translate(0x20, STORE, PRV_S)
    case("svadu store sets A and D", lambda: hart.plat.read(0x10_2000, 8) & 0xFF,
         PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
    hart = svadu_page(PTE_V | PTE_X)                # A=0, executable
    hart.translate(0x20, FETCH, PRV_S)
    case("svadu fetch sets A", lambda: hart.plat.read(0x10_2000, 8) & 0xFF,
         PTE_V | PTE_X | PTE_A)
    hart = svadu_page(PTE_V | PTE_X, adue=False)
    case("svadu fetch with ADUE clear faults", lambda: hart.translate(0x20, FETCH, PRV_S),
         ("fault", 12, 0x20))
    hart = svadu_page(PTE_V | PTE_R | PTE_W, adue=False)
    case("svadu with ADUE clear faults", lambda: hart.translate(0x20, LOAD, PRV_S),
         ("fault", 13, 0x20))

    return failures


def _swallow(fn):
    try:
        fn()
    except Trap:
        pass


def _show(value):
    if isinstance(value, tuple):
        return "%s cause %d tval %#x" % value
    return "%#x" % value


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
    """A program file: `// key=value` header lines, then a 32-bit word a
    line, with `@index` moving to another word index as `$readmemh` has
    it. Returns the words by index and the header."""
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


def load(words, size=1 << 20):
    plat = Platform(size)
    for index, word in words.items():
        plat.write(4 * index, 4, word)
    return plat


def hart_for(words, header, letters=None, ad=None):
    """A hart and platform for a program file, as its header asks."""
    if letters is None:
        letters = header.get("config", "mac")
    cfg = Config(letters, ad=ad or header.get("ad", "hw"),
                 asid_bits=int(header.get("asid_bits", "0")),
                 pmp_regions=int(header.get("pmp", "0")),
                 sstc=header.get("sstc", "0") == "1",
                 triggers=int(header.get("triggers", "0")),
                 zkr=header.get("zkr", "0") == "1")
    size = int(header.get("ram", "0"), 16) or 1 << 20
    return Hart(cfg, load(words, size))


def trace_of(words, header, limit=400000):
    hart = hart_for(words, header)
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
    p.add_argument("--ad")
    p.add_argument("--trace")
    p.add_argument("--max", type=int, default=5_000_000)
    p = sub.add_parser("trace")
    p.add_argument("prog")
    for name in ("sig", "image"):
        p = sub.add_parser(name)
        p.add_argument("image")
        if name == "sig":
            p.add_argument("--begin", required=True)
            p.add_argument("--end", required=True)
        p.add_argument("--config", default="mac")
        p.add_argument("--ad", default="hw")
        p.add_argument("--size", type=lambda s: int(s, 0), default=1 << 22)
        p.add_argument("--max", type=int, default=20_000_000)
    p = sub.add_parser("corpus")
    p.add_argument("dir")
    p = sub.add_parser("gen")
    p.add_argument("--seed", type=int, required=True)
    p.add_argument("--kind", default="mix")
    p.add_argument("--config", default="mac")
    p.add_argument("--ad", default="hw")
    p.add_argument("--size", type=int, default=300)
    p.add_argument("-o", "--output", required=True)
    sub.add_parser("selftest")
    p = sub.add_parser("soak")
    p.add_argument("--count", type=int, default=48)
    p.add_argument("--seed", type=int, default=1000)
    args = parser.parse_args(argv)

    if args.cmd in ("run", "trace"):
        words, header = read_hex(args.prog)
        hart = hart_for(words, header, getattr(args, "config", None), getattr(args, "ad", None))
        writer = TraceWriter()
        count = run(hart, getattr(args, "max", 400_000), writer)
        if args.cmd == "trace":
            sys.stdout.write(writer.text())
        else:
            if args.trace:
                with open(args.trace, "w", newline="\n") as handle:
                    handle.write(writer.text())
            sys.stdout.write(hart.plat.console.decode("latin-1"))
            print("halt=%#x records=%d retired=%d walks=%d"
                  % (hart.plat.halted, count, hart.retired, hart.walks))
    elif args.cmd in ("sig", "image"):
        with open(args.image, "rb") as handle:
            image = handle.read()
        plat = Platform(args.size)
        plat.ram[:len(image)] = image
        hart = Hart(Config("" if args.config == "-" else args.config, ad=args.ad), plat)
        run(hart, args.max)
        if args.cmd == "sig":
            for addr in range(int(args.begin, 0), int(args.end, 0), 4):
                print("%08x" % plat.read(addr, 4))
        else:
            sys.stdout.write(plat.console.decode("latin-1"))
            print("halt=%#x retired=%d" % (plat.halted, hart.retired))
    elif args.cmd == "soak":
        import rv64imac_gen
        failed = rv64imac_gen.soak(args.seed, args.count)
        sys.exit(1 if failed else 0)
    elif args.cmd == "selftest":
        failed = selftest()
        print("%d failed" % failed)
        sys.exit(1 if failed else 0)
    else:
        import rv64imac_gen
        if args.cmd == "corpus":
            rv64imac_gen.write_corpus(args.dir)
        else:
            text = rv64imac_gen.program_text(args.kind, args.seed, args.config, args.size, args.ad)
            with open(args.output, "w", newline="\n") as handle:
                handle.write(text)


if __name__ == "__main__":
    main(sys.argv[1:])
