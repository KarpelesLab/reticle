# rv64imac

A pipelined RV64IMAC_Zicsr_Zifencei_Zicntr processor core with machine,
supervisor and user modes and Sv39 virtual memory: the first step of the
Linux-capable successor that
[`rv32imac`'s README](../rv32imac/README.md#towards-a-linux-capable-successor)
lays out. Floating point is not in it; a kernel built with
`CONFIG_FPU=n` does not need it.

It was written from the ratified manuals and from nothing else — *The
RISC-V Instruction Set Manual*, Volume I (Unprivileged Architecture) and
Volume II (Privileged Architecture), both CC-BY-4.0. No other core's
source was read. It started as a copy of `rv32imac`'s three files, and
keeps that core's pipeline, hazard logic, fetch queue, commit-in-M
discipline and bus handshake.

This page says what the core is, what was checked against what, what
each check would and would not have caught, what was measured, and what
is not done. **Nothing has booted on it** in this package's own tests:
no kernel and no SBI run here (see "What is not done"). Compiled C does,
since 2026-12-10 (layer 4).

## What it is

| | `rv32imac` | `rv64imac` |
|---|---|---|
| instruction set | RV32I, M, A, C, Zicsr, Zifencei, `cycle` and `instret` | RV64I, M, A (`.W` and `.D`), C (RV64C), Zicsr, Zifencei, Zicntr (`cycle`, `time`, `instret`) |
| privilege | M and U | M, S and U, delegation by `medeleg` / `mideleg` |
| memory | physical | Sv39, with a TLB in front of fetch and one in front of data, and a page-table walker |
| datapath | five-stage pipeline, forwarding, branch prediction | the same pipeline, 64 bits wide |
| bus | request/ready, 32-bit address and data | the same handshake and port names, 64-bit address and data |
| trace | RVFI, 32-bit, `mstatus` / `mepc` / `mcause` / `mtval` | RVFI, 64-bit, those four plus `sepc` / `scause` / `stval` / `satp`, the privilege mode, and the physical address beside the virtual one |

Four files: `rtl/rv64imac.v` (the pipeline, the CSRs, the trap unit and
the walker), `rtl/rv64imac_expand.v` (RV64C as the base instruction it
abbreviates), `rtl/rv64imac_muldiv.v` (the M extension) and
`rtl/rv64imac_tlb.v` (one translation buffer; the core has two). Each
header says what the module does and does not do. `fpga/` holds the
measurement harness and its pin file, which are not sources of the
package.

### Parameters

| Parameter | Default | What it builds |
|---|---|---|
| `RESET_VECTOR` | `0` | where the core fetches from after reset, in M mode, untranslated |
| `EXT_M` | 1 | MUL, MULH, MULHSU, MULHU, MULW |
| `DIVIDER` | 1 | with `EXT_M`: the eight divisions. `EXT_M=1, DIVIDER=0` is Zmmul, and `misa` then does not claim M |
| `MUL_FAST` | 1 | 1: a 65 x 65 product as sixteen registered 18 x 18 partial products (one DSP48E1 each), summed by rows a clock later and the rows a clock after that, five clocks in execute (three, then four, before the timing work below). 0: shift and add, sixty-six |
| `EXT_A` | 1 | LR, SC and the AMOs, `.W` and `.D` |
| `EXT_C` | 1 | the compressed instructions |
| `BRANCH_PRED` | 2 | as `rv32imac`: 0 none, 1 static, 2 a table of two-bit counters. A misprediction, and every JALR, is redirected from M, a clock after X finds it ("Resources and timing") |
| `BHT_BITS` | 6 | log2 of the number of counters |
| `TLB_BITS` | 2 | log2 of the number of entries in each TLB: four each by default, one at 0 |
| `SVADU` | 0 | 1 builds hardware A/D update (Svadu): the walker updates A, and D on a store/SC/AMO, in a leaf by an atomic PTE read-modify-write when `menvcfg.ADUE` is set, a fetch's walk setting A too. 0 keeps the read-only Svade walker and `menvcfg.ADUE` reads 0 |
| `PMP_REGIONS` | 0 | the number of PMP entries. 0 builds none (`pmpcfg*` / `pmpaddr*` illegal, every access allowed, bit-identical to before); 1..16 builds that many, checked on every fetch, load, store/AMO and PTE read |
| `EXT_SSTC` | 0 | 1 builds Sstc: `stimecmp` and `menvcfg.STCE`, and STIP driven by hardware from (`time` >= `stimecmp`) when STCE is set. 0 builds neither (`stimecmp` illegal, `menvcfg.STCE` reads 0, STIP software), bit-identical to before |
| `TRIGGERS` | 0 | the number of hardware triggers (Sdtrig). 0 builds none (`tselect` / `tdata1` / `tdata2` / `tinfo` illegal, no state, bit-identical to before); 1..N builds that many type-2 `mcontrol` triggers — an exact execute / load / store address match, or a 64-bit store-data match, firing a breakpoint exception or (with `DEBUG` and the trigger's `dmode`) debug entry |
| `DEBUG` | 0 | 1 wires in the standalone Debug Module (`rtl/rv64imac_debug.v`): debug mode, `dcsr` / `dpc`, the abstract register access and the program buffer the DM asks for, with the DMI exposed as top-level ports. 0 builds none of it — the DMI ports default inert, the hart side folds away, and the core is behaviour-identical to before |
| `EXT_ZKR` | 0 | 1 builds Zkr: the `seed` CSR (0x015), read from the `seed` input port, with `seed_rd` pulsed by each access that retires, and `mseccfg` (0x747) with USEED and SSEED ("Zkr" below). 0 builds neither CSR (both illegal), ignores the port and holds `seed_rd` at 0 |
| `ICACHE`, `DCACHE` | 0 | 1 splices a write-through cache (`rtl/rv64imac_cache.v` through `rv64imac_icache.v` / `rv64imac_dcache.v`) between the pipeline's port and the module's `imem_*` / `dmem_*`. **0 is today's direct bus**: no cache is instantiated and the core is functionally the one it always was (the splice shifts synthesis tie-breaking by a few cells, below — not byte-identical, but no cache logic and the same behaviour). The caches are transparent to the RVFI trace: a cached build retires the same records as an uncached one |
| `ICACHE_SETS`/`_WAYS`/`_LINE`, `DCACHE_*` | 64 / 2 / 4 | each cache's geometry — sets, ways and doublewords per line, powers of two. The default is 4 KiB of data per cache, two-way |
| `DEV_BASE`, `DEV_MASK` | `0x1000_0000`, `…F000` | the uncacheable (device / MMIO) window, used only when `DCACHE=1`: a data access whose physical address is `DEV_BASE` under `DEV_MASK` bypasses the D-cache, forwarding its byte lanes so a device's reads decode. The default is a 4 KiB page at the platform's MMIO base |
| `RVFI` | 0 | 1 drives the `rvfi_*` ports |

There is no `EXT_U`: S mode needs U, and a Linux-capable hart has both.

### The bus

`rv32imac`'s handshake on ports of the same names: the core holds a
request and its address until a rising edge sees `*_ready`, and that edge
is the transfer. What changed is the width, and the choice was made for
both ports alike:

- **Addresses are 64 bits and doubleword aligned**; **both data buses
  are 64 bits**; `dmem_be` has eight lanes. One memory width serves both
  ports.
- **`dmem_be` is meaningful on reads.** `rv32imac` reads a whole word
  and says so; here a load, LR or AMO puts its own byte lanes on
  `dmem_be` — LW at offset 4 is `0xF0`, LB at offset 3 is `0x08` — and
  only a page-table read asks for all eight. A device whose reads have
  side effects (an interrupt controller's claim register, a UART's
  receive buffer) can decode them. The memory still returns the whole
  doubleword on `dmem_rdata`, and the core takes its lanes from it.
  `rvfi_mem_rmask` reports the same lanes.
- **The fetch takes a doubleword.** The queue grew from four half-words
  to eight. The reason is the clocked memory `rv32imac`'s README worries
  about: under this handshake an answer is in the clock of the request
  or it is a wait state, so against a memory with a clocked read the
  fetch is one answer every two clocks. A 32-bit fetch then delivers one
  32-bit instruction every two clocks; a 64-bit fetch delivers two. That
  is an argument from the handshake and was **not measured** here.
- A translated address is a Sv39 physical address and has bits 63:56
  zero. An untranslated one (M mode, or Bare) is the effective address,
  all 64 bits of it: nothing truncates it. An address that names nothing
  gets whatever the platform answers with; a platform that cannot serve a
  transfer asserts the bus-error input with it, and the core raises the
  access fault (below).
- As on `rv32imac`, both ports are used in the same clock, and a fetch
  may be for nothing and must have no side effects. Now so may a
  page-table read made for a fetch: a walk started down a path that a
  branch then leaves runs to its end (a request cannot be withdrawn) and
  its result is dropped if it was a fault.
- The data port is shared between M and the walker. Neither withdraws a
  request the other's arrival would interrupt: a walk for the fetch
  starts only when M is not asking for the port, and M asks only when
  no walk is under way.

### Caches (optional, off by default)

`ICACHE` and `DCACHE` each splice a write-through cache — the shared
`rtl/rv64imac_cache.v` engine behind `rv64imac_icache.v` /
`rv64imac_dcache.v`, whose own headers are the contract — between the
pipeline's memory port and the module's `imem_*` / `dmem_*`. The pipeline
drives and reads internal `ci_*` / `cd_*` nets; a generate block at the end of
`rv64imac.v` either aliases those straight to the ports (cache off) or routes
them through the cache, whose memory side becomes the port (cache on). The
far side of the handshake is unchanged either way, so **a memory or SoC built
for the uncached core is untouched** — `examples/rv64_soc` instantiates the
core with no cache parameter and is unaffected.

**Both are off by default.** With both off no cache is instantiated and the
behaviour is exactly the uncached core's — but the netlist is not quite
byte-identical: the splice routes the memory interface through internal nets,
which shifts the synthesizer's tie-breaking by about ninety LUTs and eight
flip-flops (down, with block RAM, DSP and carry unchanged; see "Resources and
timing"). Every existing consumer still sees the same ports and the same
behaviour; `examples/rv64_soc` instantiates the core with no cache parameter
and is unaffected.

The caches sit on the core's **post-translation (physical)** ports, so they
are physically indexed and physically tagged. Write-through, no
write-allocate: every store reaches memory in order and a cached doubleword
always equals memory, so the core's bus-level LR/SC reservation and its AMO
logic are untouched (`rv64imac_cache.v` argues this in full). The D-cache
carries both M's data accesses and the walker's PTE reads and Svadu
writebacks, all already muxed onto `dmem_*`; its `cacheable` is deasserted in
the `DEV_BASE`/`DEV_MASK` window so MMIO bypasses, forwarding the access's own
byte lanes, and is always asserted for a walker PTE read (it addresses RAM).

**Invalidation, and why these events and no others.** For physically tagged
caches the spec makes the choice precise:

- **FENCE.I invalidates the I-cache, and nothing else does.** FENCE.I orders
  instruction fetch after stores; self-modified code is the only thing that
  changes the bytes at a physical fetch address while leaving the address
  alone (the store is write-through, so memory already holds the new bytes,
  but the I-cache may hold the old ones).
- **SFENCE.VMA / SINVAL.VMA and `satp` writes invalidate the D-cache.**
  SFENCE.VMA orders *translation* — which physical address a virtual one maps
  to — which the TLBs are flushed for; a physically tagged I-cache still holds
  correct bytes per physical address across a remap, so SFENCE.VMA does **not**
  touch the I-cache. The D-cache is invalidated per the integration contract.
  *Reading, worth a second opinion:* with write-through keeping cache ==
  memory, a single-hart D-cache does not strictly need this (a store to a PTE
  already updates or bypasses its cached line, and the walker reads PTEs
  through the same write-through port), so the flush is conservative and
  harmless rather than load-bearing; an ASID-only `satp` write would not need
  it at all (the data is physical), but every `satp` write triggers it, which
  is simplest. The directed `sv39.S` on a cached build (below) exercises the
  walker-through-the-D-cache and these flushes and holds every check.

A fence drains the pipeline, so the cache is usually idle when `inval` is
pulsed; but the I-cache fetches ahead and can be mid-fill when FENCE.I lands,
so the engine latches a pulse raised while it is busy and applies it the
moment it is next idle, taking no request until it has — dropping even a line
the in-flight fill just allocated. A speculative or abandoned fetch through
the I-cache stays side-effect-free: a read miss fills read-only.

### Privileged architecture

M, S and U. The CSRs that exist:

| CSR | Notes |
|---|---|
| `mstatus` | SIE, MIE, SPIE, MPIE, SPP, MPP, MPRV, SUM, MXR, TVM, TW, TSR; UXL and SXL read 2; MPP holds M, S or U and a write of 10 leaves it; FS, VS, XS, SD, the endianness bits read 0 |
| `sstatus` | the view: SIE, SPIE, SPP, SUM, MXR, and UXL; writes reach only those |
| `misa` | read-only: MXL = 2, I, S, U and the letters built |
| `medeleg` | bits 0..9, 12, 13, 15 writable (`0xB3FF`); ECALL from M (11) and the reserved 10 and 14 read 0 |
| `mideleg` | SSI, STI, SEI (`0x222`) writable |
| `mie`, `mip` | SSI, MSI, STI, MTI, SEI, MEI. MSIP, MTIP, MEIP are the inputs. SSIP, STIP and SEIP have a software bit M writes; SEIP reads as that bit ORed with `irq_s_external`, and CSRRS / CSRRC modify the software bit alone, as the manual has it. With Sstc built and `menvcfg.STCE` set, STIP is instead read-only and driven by (`time` >= `stimecmp`); a software write of STIP is then ignored |
| `stimecmp` | exists when `EXT_SSTC`; a 64-bit compare, read/write in M, and in S with `menvcfg.STCE` and `mcounteren.TM` (else illegal). Illegal, and `menvcfg.STCE` read-only 0, when `EXT_SSTC = 0` |
| `sie`, `sip` | `mie` / `mip` seen through `mideleg`; through `sip` S writes SSIP and nothing else |
| `mtvec`, `stvec` | BASE and MODE bit 0, direct or vectored |
| `mcounteren`, `scounteren` | CY, TM, IR. Below M a counter needs its `mcounteren` bit, and in U its `scounteren` bit too |
| `mscratch`, `sscratch`, `mepc`, `sepc`, `mcause`, `scause`, `mtval`, `stval` | `xepc` bit 0 is zero; `xcause` keeps the interrupt bit and a four-bit code |
| `satp` | MODE Bare (0) or Sv39 (8), PPN of 44 bits; ASID is 16 bits (ASIDLEN = 16, the Sv39 maximum), kept across Bare and Sv39. A write with any other MODE has no effect at all, which the manual allows. A write that changes only the ASID does not flush the TLBs |
| `mcycle`, `minstret` | 64 bits, writable |
| `cycle`, `time`, `instret` | `time` is the `mtime` input |
| `menvcfg`, `senvcfg` | FIOM (bit 0) holds what is written and does nothing: every access of this in-order hart is already ordered. `menvcfg` also has PBMTE (bit 62, Svpbmt) and, when `SVADU`, ADUE (bit 61, Svadu); `senvcfg` is FIOM alone. The rest reads zero. *First reading, wrong:* both read zero. The manual lets FIOM be read-only zero only "if S-mode is not supported, or if `satp`.MODE is read-only zero"; neither is so here. Found by the model, which had it writable (its N7) |
| `mcountinhibit`, `mvendorid`, `marchid`, `mimpid`, `mhartid`, `mconfigptr`, `mhpmcounter3..31`, `mhpmevent3..31`, `hpmcounter3..31` | read zero, ignore writes |
| `pmpcfg0`, `pmpcfg2`, `pmpaddr0..15` | exist when `PMP_REGIONS > 0`; a region beyond the built count reads 0 and ignores writes, and the odd `pmpcfg` (RV64) are illegal. With `PMP_REGIONS = 0` (the default) they do not exist and touching them is illegal, as before |
| `tselect`, `tdata1`, `tdata2`, `tinfo` | exist when `TRIGGERS > 0`; `tdata1` is a type-2 `mcontrol`, `tinfo` reads 4 (type 2 supported). With `TRIGGERS = 0` they are illegal, as before |
| `seed` | exists when `EXT_ZKR`; legal only with an instruction that writes, in M always, in S with `mseccfg.SSEED`, in U with `mseccfg.USEED`; each access that retires consumes what it read. Illegal when `EXT_ZKR = 0` ("Zkr" below) |
| `mseccfg` | exists when `EXT_ZKR`: USEED (bit 8) and SSEED (bit 9), reset 0; every other field (Smepmp's MML / MMWP / RLB, Zicfilp's MLPE, PMM) reads 0. M only. Illegal when `EXT_ZKR = 0`, since no extension that adds a field to it is built then |
| `dcsr`, `dpc` | exist when `DEBUG = 1`, and are legal only **in debug mode** (illegal from any mode otherwise); `dcsr.version` reads 4. `dscratch0` / `dscratch1` likewise. With `DEBUG = 0` they are illegal |

Everything else — `mstatush` and the other RV32-only halves, the
hypervisor registers — does not exist, and touching
it is an illegal instruction. A CSR whose address says it belongs to a
higher privilege than the hart's is illegal, and so is `satp` from S under
TVM.

**PMP.** When `PMP_REGIONS > 0`, each entry's `pmpcfg` byte selects a
matching mode (OFF, TOR, NA4, NAPOT), its R/W/X permission and the L (lock)
bit; `pmpaddr` holds bits 55:2 of a physical address. Every fetch, load,
store/AMO and page-table-walker PTE read is checked on its physical base
address against the lowest-numbered matching entry: M bypasses an unlocked
match, a locked match applies in M too, and an access matching nothing is
allowed in M and denied below M. A denial is the access fault of the kind
(1/5/7); a PTE read PMP denies is an access fault, not a page fault.
Writes to a locked entry's `pmpcfg` and `pmpaddr` are ignored (WARL), as is
a `pmpaddr` write below a locked TOR entry. *Reading, and a documented
granularity:* PMP is checked on the access's base address only, so a PMP
region must be at least as large as, and aligned to, the access — which
page-granular PMP (the realistic use, OpenSBI and Linux) is; a sub-access
region (an NA4 entry under an 8-byte access) is not fully enforced. A
write to a `pmpcfg` or `pmpaddr` refetches, as a `satp` write does, so the
instruction after it is the first fetched under the new setting (the
Privileged spec would let a hart with paging ask for an SFENCE.VMA first;
this one does not need it). The fetch's and the walker's checks are made
a clock ahead and registered ("The feature builds again", below), and
fault on exactly the access the combinational check faulted on. The
checks share one matcher whose inputs are registered ("The feature builds,
a second pass", below): an access untranslated is checked in its first
clock in M, as the matcher takes its address in X, and one translated in
its second, or in its first when its data TLB entry keeps a decision:
each entry keeps PMP's decision for the whole physical range it maps,
found by a scan of the regions after a walk fills it, when one region
decides for all of the range ("The feature builds, a third pass",
below). A PMP CSR write forgets every kept decision, with or without the
SFENCE.VMA the spec asks software for after one. The default
`PMP_REGIONS = 0` builds no PMP and is bit-identical to before.

**Sstc.** When `EXT_SSTC = 1`, `stimecmp` (one 64-bit CSR on RV64) and
`menvcfg.STCE` (bit 63) exist. With STCE set, STIP in `mip` is read-only and
driven by hardware from (`time` >= `stimecmp`); a software write of STIP is
ignored, and `sip` shows the same through `mideleg`. `stimecmp` is reachable
from M always, and from S only with STCE and `mcounteren.TM` — otherwise an
illegal instruction. With `EXT_SSTC = 0` (the default), neither exists,
`menvcfg.STCE` reads 0, STIP is the software bit, and the core is as before.

**Triggers (Sdtrig).** When `TRIGGERS = N > 0`, `N` type-2 `mcontrol`
triggers exist, selected by `tselect`; `tdata1` / `tdata2` describe the
selected one and `tinfo` reads 4 (type 2). Each is an exact match
(`match` = 0, so `tdata1.maskmax` reads 0) on the execute address (compared
with the pc), the load/store virtual address, or — with `select` set — a
64-bit store value, per the `m` / `s` / `u` privilege bits. A match fires
**before** the instruction's own effects: a breakpoint exception (cause 3,
`action` 0) with `xtval` the pc for an execute trigger and the virtual
address for a load/store one, or — only with `DEBUG` built and the trigger's
`dmode` set (`dmode` and `action` 1 are writable only from debug mode) —
entry to debug mode. The data-match form is a 64-bit store value only
(`select` = 1, eight lanes); sub-word and load data match are not built. With
`TRIGGERS = 0` the CSRs are illegal, no trigger state exists, and the core is
bit-identical to before. *Reading, worth a second opinion:* the execute
trigger fires at the pc regardless of what the instruction is or whether it
fetched, taking precedence over the instruction's own trap; a load/store
trigger's `xtval` is the virtual address.

**Zkr (the entropy source's `seed` CSR).** When `EXT_ZKR = 1`, `seed`
(0x015) reads the 32-bit `seed` input port, zero-extended:
`{OPST, reserved, custom, entropy}`, whatever the source puts there.
What the core does with it, against the ratified scalar cryptography
chapter's rules (QUOTED from it, and each one CHECKED by the model
comparison below unless it says otherwise):

- "Attempts to access the seed CSR using a read-only CSR-access
  instruction (CSRRS/CSRRC with rs1=x0 or CSRRSI/CSRRCI with uimm=0) raise
  an illegal-instruction exception" — in every mode, M included. Decoded
  in X from the bits alone, into the flag that already marks a write to a
  read-only CSR (`x_csr_rowr`).
- "The write value (in rs1 or uimm) must be ignored": CSRRW with any
  source, and CSRRS / CSRRC / their immediates with a nonzero field, all
  read the same and write nothing.
- The access control table (Volume II, `mseccfg`): M always; S only with
  SSEED; U only with USEED; otherwise illegal. `mseccfg` has those two
  bits and nothing else (the spec allows them read-only zero; here they
  are writable). Debug mode runs at M's privilege, so a program-buffer
  access is legal there as in M.
- "polling (reading) must also have the side effect of clearing
  (wipe-on-read) the entropy contents": the core does not wipe anything
  itself — the source does, on `seed_rd`, which is high for exactly the
  one clock the access **retires** in.

**How an access is kept from consuming unless it retires.** The core's
CSR accesses commit in M and nowhere else: a CSR is read in M
(`csr_rdata`) and written in M by `csr_we = m_done & m_csr & csr_wr &
~dbg_defer`, where `m_done` is M finishing without a trap. `seed_rd` is
`csr_we & m_csr_seed` — that commit and nothing earlier. So an access
that traps (illegal, or a trigger), an access an **interrupt** is taken
on (an interrupt is `m_trap`, and re-runs the instruction after the
handler), an access deferred by **debug entry** (`dbg_defer`) and an
access **flushed** in D or X behind a redirect (a mispredicted branch,
a trap of the instruction before it, an xRET) never pulse it: the last
never reaches M, since `x_go` has `~m_flush`. The model comparison
plants three faults on exactly this and each is caught (below).

**The registered port, and why every access refetches.** The port feeds
a flip-flop (`seed_r`) and nothing else, so the source's output is not a
path into M; an access returns `seed_r`, the source's value of the clock
before. The source updates at the end of the clock `seed_rd` is high, so
`seed_r` holds its new state a clock after that. A `seed` access is
therefore serialising, like a write to an interrupt mask (it is in
`x_csr_irq`, `m_serial`): it refetches, and the next instruction cannot
reach M in the clock after, so no access ever returns a value an
earlier one consumed. A core that does not refetch returns the same
16 bits twice to two accesses in a row: planted, caught (below). The
contract a source must keep follows: act on `seed_rd` as on the value of
the clock before. `examples/rv64_soc` shows the one case that needs care
(a WAIT that became ES16 in between).

**The debug module's abstract access** does not reach `seed`: it is not in
the DM's list of CSRs an abstract command reads (`csr_read` in the DEBUG
block), so an abstract read of 0x015 is refused (`cmderr` exception) and
pulses nothing — which is right, since an abstract read is a read without
a write, the one form Zkr forbids, and since it would otherwise be a
read with no wipe. The program buffer's `csrrw` is an ordinary M access
and consumes like one. CHECKED by `ip_rv64imac_sv39.rs`'s
`debug_hart_scenarios` (scenario E, `DEBUG=1 EXT_ZKR=1`): an abstract read
and an abstract write of 0x015 each end in `cmderr` 3 and consume
nothing; two program-buffer runs of `csrrw x5, seed, x0` return the
bench source's first two values and consume one each; and a planted
fault that adds `seed` to the DM's abstract-read list is caught by
`debug_planted_faults_are_caught`. *Reading:* nothing in the Debug
specification mentions `seed`; refusing the abstract read is this core's
choice, made from Zkr's rule against reads without writes.

**Debug (the External Debug Module).** When `DEBUG = 1` the standalone DM
(`rtl/rv64imac_debug.v`, whose header is the contract) is instantiated and
its DMI exposed as top-level ports; the hart enters **debug mode** at a clean
commit boundary on a level halt request (or `dmcontrol.resethaltreq`), on an
`EBREAK` that `dcsr.ebreakm` / `ebreaks` / `ebreaku` selects for the current
privilege, and on a trigger whose `action` is 1. Entry defers the
instruction (it re-runs from `dpc` after resume, as an interrupt's does),
saving `dpc`, `dcsr.cause` (1 EBREAK, 2 trigger, 3 halt) and `dcsr.prv`;
interrupts and the normal trap path are suppressed and the pipeline parks
(`hart_halted`). A resume — the DM's `resumereq`, which models the park
loop's `dret` — restores the pc from `dpc` and the privilege from `dcsr.prv`.
While halted the DM's abstract **Access Register** reads and writes the
selected GPR (through a register-file port) and CSR (the debug CSRs and the
shared scratch / `xepc` / `xcause` / `xtval` / `xtvec` set directly; other
CSRs are read-only through abstract access, written with the program buffer,
a debugger's normal fallback), raising an exception on an illegal access; the
**program buffer** is fetched (untranslated, as M mode) and run until an
`EBREAK` (success) or any exception (failure) returns to the park, exchanging
values through GPRs. `dcsr` / `dpc` are legal only in debug mode. With
`DEBUG = 0` the DMI ports default inert, the hart side folds away, and the
core is behaviour-identical to before. *Not done here:* the DM's
memory-mapped data registers (the program buffer uses GPRs instead), and a
reset controller for the DM's `ndmreset` / `hartreset` (a SoC would wire
them); `haltonreset` behaves as a level halt request.

Exceptions, with the cause and what `xtval` receives:

| Cause | | `xtval` |
|---|---|---|
| 0 | instruction address misaligned — only without `EXT_C` | the target |
| 1 | instruction access fault | the virtual address of the half-word whose fetch bus-errored; like a page fault, it travels with the half-word and is taken only if the instruction is reached |
| 2 | illegal instruction | the instruction's bits (sixteen of them for a compressed one) |
| 3 | breakpoint | the instruction's address |
| 4, 6 | load, store/AMO address misaligned | the address |
| 5, 7 | load, store/AMO access fault | the virtual address, as for a page fault; taken in M |
| 8, 9, 11 | ECALL from U, S, M | 0 |
| 12 | instruction page fault | the virtual address of the half-word that could not be fetched: for an instruction straddling two pages that faults on its second half, `xepc` is the instruction and `xtval` the second half's address |
| 13, 15 | load, store/AMO page fault | the virtual address. SC and the AMOs are stores; LR is a load |

**Access faults** (causes 1, 5, 7) come from a bus error the platform
asserts with a transfer on the new `imem_err` / `dmem_err` inputs; tie them
low and the core is exactly as before. A bus error on the page-table
walker's own PTE read (or its Svadu A/D writeback) is an access fault of
the original access's kind, **not a page fault** — translation reaching a
physical access that then fails, which the priority table orders after the
page fault that would deny translation itself. The faulting virtual address
is in `xtval`, as for a page fault. A fetch access fault is not reported
through the optional I-cache, nor a data one through the D-cache (the caches
have no bus-error path); a cached build ties the inputs off.

A trap from S or U whose cause has its `medeleg` (or, for an interrupt,
`mideleg`) bit set is taken in S, which writes `sepc`, `scause`,
`stval` and SPP / SPIE / SIE; every other trap, and every trap from M, is
taken in M. SRET is legal in M, and in S unless TSR; MRET in M only.
SFENCE.VMA is illegal in U, and in S under TVM. WFI is illegal in U
whatever TW says (the manual lets an implementation with S do that), and
in S under TW.

**Svinval.** The core decodes the three Svinval instructions. SINVAL.VMA
(the SFENCE.VMA encoding with funct7 0001011) has SFENCE.VMA's operands,
permissions and exceptions, and the same effect here: it flushes both
TLBs. There is no store buffer for it to be finer than, so it is
SFENCE.VMA. SFENCE.W.INVAL and SFENCE.INVAL.IR (funct7 0001100, rs2 0 and
1) are legal no-ops with the same privilege rule (illegal in U, and in S
under TVM) — this in-order hart reorders nothing for them to order.
Svinval has no `misa` bit and no `menvcfg` gate in the base architecture;
it is advertised to software by its presence alone, as a `mvendorid` =
0 part without a discovery device offers no other channel. *Reading:* the
manual plainly gives SINVAL.VMA SFENCE.VMA's TVM rule; the two ordering
fences are given it here too (the point is worth a second opinion — a
hart that exempted them from TVM would also conform).

Interrupts: one for M is taken when the hart is below M or MIE is set;
one delegated to S when the hart is in U, or in S with SIE set, never in
M. All interrupts for M come before any for S, and within each the order
is MEI, MSI, MTI, SEI, SSI, STI.

### Sv39

- **Which accesses are translated.** A fetch when the hart is in S or U;
  a load or store when the effective privilege — MPP if MPRV is set, the
  current mode otherwise — is S or U; both only with `satp.MODE` Sv39.
- **The walk** reads one PTE a step through the data port: three levels,
  the manual's algorithm. A PTE that is not valid, has W without R, has
  any of bits 62:54 set (PBMT — Svpbmt is not implemented — and the
  reserved bits), has bit 63 (N) set other than as a valid Svnapot leaf
  (below), or is a pointer at level 0, is a page fault. So is a superpage
  whose low PPN fields are not zero, and a virtual address whose bits
  63:39 are not all equal to bit 38 (checked before any read).
- **Svnapot** (PTE bit 63, N; no `menvcfg` gate, always on, advertised by
  presence). A leaf with N set names a NAPOT range. The only ratified
  encoding is 64 KiB — a level-0 (4 KiB) leaf whose ppn[3:0] = 1000. Such
  a leaf maps a naturally aligned 64 KiB region: the translated ppn[3:0]
  come from the virtual address, ppn[43:4] from the PTE. One TLB entry
  covers all sixteen 4 KiB pages (the entry carries a NAPOT bit and takes
  the low four index bits as don't-cares). N on a superpage, a non-leaf,
  or with any other ppn[3:0] is a reserved-bit fault.
- **Svpbmt** (PTE bits 62:61, PBMT; gated by `menvcfg.PBMTE`, bit 62). In
  a leaf: 00 PMA, 01 NC, 10 IO, 11 reserved. With PBMTE clear a nonzero
  PBMT is a reserved-bit fault; with it set, NC and IO are **accepted and
  behave as PMA** — this core is cacheless and in-order, so there is no
  memory type for them to select — and 11 still faults. PBMT on a non-leaf
  is reserved. When PBMTE is clear (reset), every PTE behaves exactly as
  before. `menvcfg.PBMTE` is writable (the manual makes it read-only zero
  only without S mode or Sv39).
- **Permissions.** R, W and X as the manual has them, MXR making an
  execute-only page readable; a U page is reachable from U, from S for
  loads and stores only with SUM, and **never executed from S**; an S page
  is never reachable from U.
- **A and D: Svade, or Svadu (`SVADU`).** With `SVADU=0` (the default) a
  leaf with A clear, or a store (SC, AMO) to a leaf with D clear, is a page
  fault, and **the walker never writes a PTE**; software sets the bits.
  With `SVADU=1` and `menvcfg.ADUE` set, a walk whose leaf is otherwise
  permitted but has A clear (or, for a store/SC/AMO, D clear) sets those
  bits by an atomic PTE read-modify-write — a second data-port
  transaction, all eight lanes — and proceeds, filling the TLB with the
  updated leaf. **A fetch's walk sets A too**, though it happens in F and
  may be for an instruction never executed: with ADUE set the hart
  "behaves as though the Svade extension were not implemented" (Priv,
  `menvcfg`), and "updates of the A bit may be performed as a result of
  speculation" (Priv, Sv32's A and D bits); only D must be exact, and a
  fetch never sets D. *Until 2026-12-11 a fetch with A clear faulted
  (Svade) even under Svadu, on the reading that every A/D update must be
  non-speculative. Spike faulted on the second page of a straddling
  instruction where this core faulted on the first, and the manual's text
  is Spike's (`tools/rv64imac_model.md`, "Compared with Spike").* An SC's
  walk runs before the reservation is checked,
  so a failing SC does set A/D under Svadu. `menvcfg.ADUE` reads 0 and is
  read-only when `SVADU=0`.
- **A and D (the Svade rationale), kept for the record.** Svade was chosen
  as the default because it keeps the walker read-only: no atomic
  read-modify-write of a PTE, nothing a speculative fetch walk could
  change.
- **The TLBs.** Two, fully associative, `2^TLB_BITS` entries each, filled
  in round robin with leaves the walk accepted (valid, A set, aligned);
  each holds the page's level, so a superpage is one entry, plus the ASID
  it was filled under and its leaf's global bit. A lookup hits only a
  global entry or one whose ASID is the current `satp.ASID`. An entry
  whose permissions do not allow an access is not trusted to say so: the
  access walks again, and the walk decides. A fill invalidates every entry
  it overlaps that a lookup could confuse it with (the same ASID, or either
  global), so no `(ASID, address)` ever has two.
- **ASIDs and SFENCE.VMA.** `SFENCE.VMA x0, x0` flushes both TLBs entirely;
  `SFENCE.VMA rs1, x0` (an address, any ASID) does too, over-invalidating
  the address-specificity the manual allows an implementation to keep;
  `SFENCE.VMA with rs2 ≠ x0` flushes only entries whose ASID equals the
  value in rs2, **plus every global entry** (a global mapping belongs to
  all address spaces, so it is never kept by an ASID-specific fence). A
  write to `satp` that changes MODE or PPN flushes both; one that changes
  only the ASID does **not** — every entry is tagged, so the other address
  spaces' translations survive a context switch. SINVAL.VMA behaves as
  SFENCE.VMA here. Each flush and `satp` write first waits for a walk under
  way to end, and then the pipeline is refetched, as after FENCE.I.
  The data TLB's tags are compared in X, on the address X computes, and
  the permissions of every entry checked there too; which entry matched,
  and what its check said, travel into M with the instruction, where the
  physical page is selected out of that entry. The fetch TLB is looked up
  on the fetch address a clock before the fetch uses it, and the answer
  kept while the fetch stays in its page (see "Resources and timing").
  (Until the timing work below the data lookup was in M; until
  2026-12-10's, the whole lookup was in X and the fetch's in F.)
- **A clock late, never wrong.** Each TLB entry's ASID match is
  registered; on the edge `satp` is written every entry is foreign for a
  clock, so a lookup then can miss and walk but never hit an entry of the
  old address space. Writes to `mstatus`, `sstatus`, `mie`, `sie`,
  `mideleg`, `mip` and `sip` refetch the pipeline, as a `satp` write
  does, because the interrupt masks and the data permission check made
  in X are registered from them.
- **The fetch.** Each half-word in the fetch queue carries a fault bit. A
  fetch walk that ends in a fault queues the half-words it was for, marked,
  and the fetch stops until a redirect. Decode turns an instruction any
  of whose half-words is marked into an instruction page fault, which
  then travels to M like any other exception: it is taken only if the
  instruction is reached.

Choices the manuals leave to the implementation, made here and not
already said: an interrupt is taken on an instruction that has only just
arrived in M (as on `rv32imac`), so a load waiting for a walk is not
interrupted, and **never on a multiply or divide**, which retires and
the interrupt is taken on the next instruction; the LR reservation is
one physical doubleword; misaligned loads and stores trap.

The multiply-and-divide rule was added when the comparison with the
model (below) found the core livelocked: an interrupt taken on a
division that had waited sixty-six clocks in X threw the work away, and
with interrupts arriving faster than that, as the bench's random ones
do, the division was restarted for ever. The manual puts no bound on
when a pending interrupt is taken, so the model was changed to the same
rule (its C1).

## How it was checked

Three layers, plus the fabric flow's own report. All run the core
on the bench in `tests/rv64imac_bench/`, which reads the RVFI port and
can check the bus contract a cycle at a time.

### Toolchain

The arch tests and the directed programs are assembled at test time by
whatever RISC-V toolchain `tests/rv64imac_bench/mod.rs` finds:
`RETICLE_RISCV_GCC`, then `riscv64-elf-gcc` or `riscv64-unknown-elf-gcc`,
then `clang` with its RISC-V back end and `ld.lld`. Each candidate must
link a two-instruction RV64 program first; with none, every test skips
and says why. **The figures on this page were measured with clang
22.1.8 and LLD 20.1.8**, because no RISC-V GCC was installed on the
machine when the work was done, except where a GCC run is named: GCC
16.2.1 (`riscv64-unknown-elf-gcc`) was installed late on 2026-12-09, and
the architecture tests were run with it once (below). With it installed
the bench picks it first; clang stays the fallback.

### 1. The official architecture tests

[`riscv-arch-test`](https://github.com/riscv-non-isa/riscv-arch-test)
release 2.7.4 (commit `96e3589a`), fetched by `tools/riscv_arch_fetch.sh`
(unchanged: the `rv64i_m` suites are in the same release it already
fetches for `rv32imac`) and never committed. Each test is assembled for
the ISA its own `RVTEST_ISA` line names with the suite's `arch_test.h`
and a target header written here (`tests/rv64imac_bench/arch/`), run on
the full build in Bare M mode, and the memory between `begin_signature`
and `end_signature` compared with the signature **the release ships**,
which its README says was made with the Sail model or Spike. Nothing
written here had a hand in those signatures. `tests/ip_rv64imac_arch.rs`.

| Suite | Tests | Word for word | Code offsets checked against the binary (below) | Fail | Signature words | Instructions retired |
|---|---|---|---|---|---|---|
| `rv64i_m/I` | 50 | 50 | 0 | 0 | 35 716 | 183 256 |
| `rv64i_m/M` | 13 | 13 | 0 | 0 | 19 132 | 102 419 |
| `rv64i_m/C` | 33 | 32 | 1 (`cebreak-01`) | 0 | 15 716 | 75 473 |
| `rv64i_m/Zifencei` | 1 | 1 | 0 | 0 | 4 | 240 |
| `rv64i_m/privilege` | 19 | 9 | 10 | 0 | 2 296 | 2 392 |

Measured 2026-12-09.

**What "shifted" is.** Eleven tests — every one in which the suite's
trap handler runs — match the shipped signature in every word except
the *relative `mepc`* words, and each of those is exactly 0x28 lower than
shipped: 29 words in all. The handler stores `mepc` minus the address of
`rvtest_prolog_done`, and between that label and the test body is a
prologue loading all 31 registers with 64-bit constants, which clang
encodes in 40 bytes fewer than the toolchain the references were made
with. Every cause, every `mtval` and every result word of those tests
matches. The 40 bytes are inferred from the signatures and this
toolchain's own layout — they were **not measured** on the reference
toolchain, which was not available. With a RISC-V GCC installed, the
expectation is that these become word-for-word passes. *That was
the expectation; it was then checked:* assembled by GCC 16.2.1 and GNU
as on 2026-12-09, every test of all five suites that assembles matches
the shipped signature **word for word**, the eleven trapping tests
included — 0 code-offset words, against 29 under clang — so the
explanation (clang's shorter register prologue) holds. One test does
not assemble with GNU as: `jalr-01` uses `la x0`, which GNU as
refuses and LLVM's assembler takes; the harness lists it as known
(`NOT_BUILT`) and fails on any other refusal. GCC run, `rv64i_m`: I 49
of 50 (one not assembled), M 13, C 33, Zifencei 1, privilege 19; the
model's harness gives the same counts with GCC.

How a shifted word is accepted changed. *First reading, kept for the
record:* the harness accepted a test when every word that differed was
exactly 0x28 below the shipped one. That rests on the inference above
about a toolchain never run here, and says nothing about whether the
trap was taken at an instruction that could raise it in the binary that
did run. *Now* it uses the rule the model's harness
(`tests/rv64imac_model/arch.py`) applied from the start: a differing
word must be one of a trap record's code offsets (`mepc`, or `mtval`
for causes 0, 1, 3 and 12, each relative to `rvtest_prolog_done`), and
then the instruction at that offset **in this binary** must be one that
raises the recorded `mcause` (a load for 4, a store or AMO for 6, EBREAK
or C.EBREAK for 3, a jump or branch for 0, ECALL for 8, 9, 11), and a
breakpoint's `mtval` must equal its `mepc`. Any other differing word
fails the test. Measured 2026-12-09: the same 29 words in the same 11
tests are accepted this way. Planting `mepc` = the *next* instruction
for exceptions fails `ebreak`, `ecall` and every misaligned-access test
("mepc 0x388 is not an instruction raising cause 4").

**What this layer would catch**: a wrong result of any instruction the
suite exercises, with the operand values its generator chose for
coverage — the whole RV64I set with the `*W` forms, LD, SD, LWU and the
six-bit shifts, all thirteen M instructions, RV64C — and the cause and
`mtval` of ECALL, EBREAK and misaligned accesses. **What it would not**:
anything that never reaches the signature, and the whole of S mode, Sv39,
interrupts and the A extension, which this release has no `rv64i_m` test
for.

**On a cached core.** `arch_i_cached` runs the whole base-integer suite and
`arch_zifencei_cached` runs Zifencei on a build with both caches on
(`ICACHE=1, DCACHE=1`, the device window at the bench's `0xF000_0000`): every
signature still matches the shipped reference word for word, so the caches are
transparent. Zifencei is the I-cache's integration check — `fence_i` modifies
instructions in memory and FENCE.I must drop the stale lines so the new code
runs. That this means something is a planted fault:
`a_cache_that_never_invalidates_fails_zifencei` ties the I-cache's `inval`
off and confirms the self-modifying test then **fails** the shipped
signature.

### 2. Directed S-mode and Sv39 programs

Three self-checking assembly programs written for this repository
(`tests/rv64imac_bench/sv39/`): each halts with the number of the first
check that failed, or 0. `tests/ip_rv64imac_sv39.rs`.

| Program | Checks | What |
|---|---|---|
| `deleg.S` | 37 + 3 (and 38–43) | `misa`; the writable bits of `medeleg` and `mideleg`; `sstatus` as a view; MPP's WARL; where each trap lands with and without delegation, a delegated cause raised in M staying in M; `sepc`, `stval`, SPP; SRET into U; in U, SRET, `sstatus`, WFI, SFENCE.VMA and counters illegal; TSR, TW and TVM in S; `mcounteren` and `scounteren` for `cycle`, `time` and `instret`; the three Svinval instructions illegal in U (38–40) and in S under TVM (41–43) |
| `irq.S` | 28 + 3 | `sie` / `sip` through `mideleg`; a delegated interrupt not taken in M, nor in S with SIE clear; SSIP and STIP from software, STIP not clearable through `sip`; SEIP from `irq_s_external`; a machine interrupt in S taken in M with MIE clear; M-level before S-level, shown by where M's interrupt was taken; vectored `stvec` for interrupts and not exceptions; WFI in S waking with SIE clear; a vectored `stvec` (27) and `mtvec` (28) based 4 bytes below a 64-byte boundary, so that every vector carries out of the base's low four bits |
| `sv39.S` | 64 + 3 | a page table built in memory: a 4 KiB page through three levels; a 1 GiB identity page the S code runs from; a 2 MiB page with data and code through it; a misaligned 2 MiB and 1 GiB page; an invalid PTE, a read-only page, A clear, D clear for a store, an AMO and (not) for LR; W without R, a level-0 pointer, a reserved bit; SFENCE.VMA after software sets D and after a page is moved; SUM for loads and stores, and S never executing a U page under SUM; MXR; a fetch from a page without X; an instruction straddling into an unmapped page (`xepc` the instruction, `xtval` the second half); non-canonical load, store and fetch; page faults delegated to S; U running code through a U mapping and faulting on its return to an S page; MPRV with MPP = S and with MPP = U; back to Bare; SINVAL.VMA flushing a stale entry and the two ordering fences as no-ops (65, 66); a 64 KiB Svnapot leaf mapping sixteen pages, the TLB entry covering the block, and a wrong NAPOT encoding faulting (67–69); Svpbmt PBMT faulting without PBMTE, NC accepted as PMA once PBMTE is set, and a reserved PBMT (11) faulting (70–73) |
| `asid.S` | 6 + 3 | **full (four-entry) build** (`asid_program_passes`): `satp.ASID` keeping all sixteen bits; an ASID-specific SFENCE.VMA not dropping another ASID's entry (3) and dropping the named one (4); a satp write that changes only the ASID keeping the TLB (5); and `SFENCE.VMA x0, x0` flushing all (6). It relies on stale entries surviving, so it is the full build only |
| `svadu.S` | 12 + 3 | **built with `SVADU=1`** (`svadu_program_passes`): `menvcfg.ADUE` writable; a load setting A only, a store setting A and D, a store to an A=1 leaf setting D, LR setting A only (a load), an AMO setting A and D; a fetch from an A=0 executable page running and setting A, not D (until 2026-12-11 it checked the opposite, a fault); and, with ADUE cleared, an A=0 leaf faulting again (Svade), for a load and for a fetch |
| `accessfault.S` | 12 + 3 | **uncached builds** (`accessfault_program_passes`): the bench's FAULT register armed on a physical doubleword; a load (5), store (7), AMO (7), LR (5) and SC (7) bus-erroring with the address in `mtval`; a fetch bus-erroring (1, `mepc` and `mtval` the address); the same doubleword reading normally once disarmed; a walker PTE read bus-erroring as a load (5) and a store (7) access fault under MPRV MPP = S; a fetch walk's PTE read bus-erroring in S (1); a page fault winning over an armed physical page (a store to a read-only page is cause 15, not the armed 7). Runs uncached only, because the caches have no bus-error path |
| `pmp.S` | 33 + 3 | **built with `PMP_REGIONS=16`** (`pmp_program_passes`, all three builds including caches): locked NAPOT regions checked in M (RWX, R-only store faulting 7, no-permission load 5 / store 7, no-execute fetch 1 with `mepc` / `mtval`); a TOR region's bound, an NA4 region with a word; the lowest-numbered of two overlapping regions winning; M bypassing an unlocked region; an unmatched access allowed in M and a load access fault (5) in S; a walker PTE read whose page a region denies (5); and a locked region's `pmpaddr` / `pmpcfg` ignoring writes. Then the registered fetch checks (17–22), a translated load checked on its physical address (23), and the decisions the data TLB's entries keep (24–33): through 4 KiB pages a region decides for (R only, none, TOR) and one a region boundary crosses, through a megapage and the identity gigapage several regions cross, and through a megapage and a gigapage no region touches, each access twice; an entry refilled with another page, for a store walking into it and a store right behind the load that walked; a PMP CSR write with no SFENCE.VMA, both ways; an access in M on an address a kept decision denies; and a scan that must not compare the region it read ahead for the range before (33) |
| `sstc.S` | 12 + 3 | **built with `EXT_SSTC=1`** (`sstc_program_passes`, all three builds): `menvcfg.STCE` and `stimecmp` writable; STIP in `mip` hardware-driven from (`time` >= `stimecmp`), clear when `stimecmp` is far ahead and set at 0; a software STIP write ignored under Sstc; STIP software again with STCE clear; `stimecmp` in S illegal without STCE or `mcounteren.TM` and legal with both; a delegated supervisor timer interrupt taken in S; and `stimecmp` illegal in U |
| `trig.S` | 17 + 3 | **built with `TRIGGERS=2`** (`trigger_program_passes`, all three builds including caches): `tinfo` reads type 2; `tselect` WARL; an untouched `tdata1` reads a disabled type-2; `action` cannot become 1 without debug mode; a type-2 `mcontrol` fires a breakpoint (cause 3) on an execute-address, load-address, store-address and 64-bit store-data match, each with the right `xtval`; a non-matching load and a non-matching store value do not fire; an unselected trigger is independent. `trigger_planted_faults_are_caught` plants six RTL faults, each caught |

`trig.S` runs entirely in M mode through the normal trap path, so the model
and the architecture tests cover nothing it needs. The **debug** scenarios
are a separate test, `debug_hart_scenarios` (`TRIGGERS` off except case D),
which is **not** a self-checking HDL program but the bench driving the DMI as
a DTM would, on `dbgtest.S`: halt via `haltreq` and `dmstatus`; an abstract
GPR and CSR (`dscratch0`) read/write while halted; `dpc` redirect and resume;
entry on a `dcsr`-selected `EBREAK` (cause 1); program-buffer execution
incrementing a GPR; and a trigger with `action` 1 entering debug (cause 2),
its `tdata*` written from the program buffer where `dmode` is writable; and
(case E, `EXT_ZKR=1`) Zkr's `seed` refused to abstract access and read by
the program buffer ("Zkr" above).
`debug_planted_faults_are_caught` plants seven RTL faults, each caught. **What
this layer would catch**: a debug-mode entry, dcsr/dpc, abstract-access or
program-buffer defect that changes what a debugger observes. **What it would
not**: anything the scenarios do not drive — the DM's own DMI logic (the
standalone `ip_rv64imac_debug.rs` covers that), the memory-mapped data
registers (not implemented), halting a sleeping WFI, and a reset controller
for `ndmreset` / `hartreset`.

The "+ 3" is the same three narrow loads at the start of each (checks
90 to 92: a word, a half-word and a byte at known offsets), which give
the bench reads whose byte lanes it checks: every data transfer's
`dmem_be` must be one naturally aligned access, and a run with no read
narrower than eight lanes fails.

Each runs on the full build, on one with one-entry TLBs, no branch
prediction and the iterative multiplier, and on one with both caches on
(`ICACHE=1, DCACHE=1`, device window at `0xF000_0000`), each with no wait
states and with up to three random ones on both ports, with the bus contract
checked every cycle. All eighteen runs halt with 0. The cached build is the
D-cache's integration check: `sv39.S` drives the page-table walker — whose
PTE reads go through the D-cache — and SFENCE.VMA / `satp` writes, which
invalidate it, and still passes every one of its 73 checks. (With a D-cache a
narrow load to RAM becomes a whole-line fill, so the memory-side "no read
narrower than eight lanes" guard, which stands for the uncached builds, is not
applied to the cached one — the narrowness is on the hart side, which this
bench cannot see.)

**Is it alive?** `planted_faults_are_caught` plants twenty-one one-line
faults in the RTL, one at a time, and requires some program to notice
each — after requiring the unmodified core to pass the same procedure:

| Planted fault | Caught by |
|---|---|
| `medeleg` is ignored | `deleg.S` check 16 |
| SRET leaves SIE alone | `irq.S` check 23 |
| TSR is ignored | `deleg.S` check 28 |
| U reads counters `scounteren` forbids | `deleg.S` check 34 |
| a delegated interrupt ignores SIE and the mode | `irq.S` never halts |
| S-level interrupts before M-level | `irq.S` check 18 |
| the supervisor external line is not SEIP | `irq.S` check 12 |
| SUM is ignored | `sv39.S` check 28 |
| S executes U pages under SUM | `sv39.S` never halts |
| MXR is ignored | `sv39.S` never halts |
| A is not checked | `sv39.S` check 18 |
| D is not checked for a store | `sv39.S` check 21 |
| a misaligned superpage is accepted | `sv39.S` check 9 |
| SFENCE.VMA flushes nothing | `sv39.S` check 27 |
| a straddling fetch fault names the first half | `sv39.S` check 43 |
| a non-canonical data address is translated | `sv39.S` check 50 |
| MPRV is ignored | `sv39.S` check 61 |
| `satp` takes any mode with bit 63 set | `sv39.S` check 2 |
| a reserved PTE bit is ignored | `sv39.S` check 49 |
| a load asks for every byte lane | `deleg.S`: the bench sees no narrow read |
| the walker reads level 1 with the level-0 index | `sv39.S` never halts |
| SINVAL.VMA does not flush (dropped from the SFENCE path) | `deleg.S` check 38 (its privilege goes with the flush; `sv39.S` check 65 checks the flush itself) |
| a Svinval ordering fence is not a legal instruction | `sv39.S` check 66 |
| a Svinval ordering fence ignores U and TVM | `deleg.S` check 39 |
| a NAPOT leaf is not recognized | `sv39.S` check 66 (the faulting store resumes there) |
| a NAPOT TLB entry maps every sub-page to the first | `sv39.S` check 68 |
| a wrong NAPOT encoding is accepted | `sv39.S` check 69 |
| PBMT is honoured without `menvcfg.PBMTE` | `sv39.S` check 70 |
| a reserved PBMT (11) is accepted | `sv39.S` check 73 |
| Svpbmt honours no PBMT at all | `sv39.S` check 71 |
| Svadu never updates A/D (`SVADU=1`) | `svadu.S` check 2 |
| Svadu leaves a fetch's A to software, a fetch Svade (`SVADU=1`; the core until 2026-12-11) | `svadu.S` check 9 |
| Svadu does not set D on a store (`SVADU=1`) | `svadu.S` check 5 |
| `menvcfg.ADUE` is ignored (`SVADU=1`) | `svadu.S` check 11 |
| `satp.ASID` reads zero | `asid.S` check 1 |
| an ASID-specific flush flushes everything | `asid.S` check 3 |
| an ASID-specific flush flushes nothing of the named ASID | `asid.S` check 4 |
| a satp ASID-only change triggers a full flush | `asid.S` check 5 |

`accessfault_planted_faults_are_caught` does the same for its own six
faults against `accessfault.S` (`SVADU=0`, uncached): a data access fault
never raised (hang at check 1), a fetch bus error ignored (hang at check
6), a load access fault reported as a store (check 1), an instruction
access fault using the page-fault cause (check 6), a bus-errored PTE read
that is not an access fault (hang at check 8), and a bus-errored data
access that still completes (check 1).

`pmp_planted_faults_are_caught` does the same against `pmp.S`
(`PMP_REGIONS=16`; thirty-six faults now, the later ones described with
the timing work below that added them), first these seven: PMP never denying (check 2), M not bypassing an
unlocked match (check 12), a locked region bypassed in M (check 2), the
highest match winning instead of the lowest (check 2), an unmatched access
denied in M (hang before the first instruction), a PTE read not checked
(check 16), and a fetch not checked for execute (hang).

`sstc_planted_faults_are_caught` does the same for five faults against
`sstc.S` (`EXT_SSTC=1`): STIP not hardware-driven (check 4), the time vs
`stimecmp` comparison inverted (check 3), `menvcfg.STCE` not writable (check
1), `stimecmp` ignoring writes (check 2), and the S-mode gating ignored
(check 9).

One of them was **not** caught by the first version of `irq.S`, and
that is the useful result: with the priority reversed, S's handler is
entered first and M's interrupt is then taken on its first instruction,
so the order the handlers *finish* in, and every register the program
looked at, came out the same. The check that catches it now looks at
*where* M's interrupt was taken.

**What this layer would catch**: a misreading of the privileged manual
on any of the points above *that the programs' author did not share*,
and any pipeline, walker or TLB defect that changes the outcome of a
check. **What it would not**: a misreading made the same way in the RTL
and in the program, because one person wrote both from the same manual —
these programs state what was intended and check that the RTL does it;
they are not an independent reference. Nor anything no check looks at:
two TLB entries for one page (the fill invalidates overlaps, and nothing
here makes the same page fill twice, so a planted fault there would not
be caught and none was planted), a stale fetch walk whose fault should
have been dropped, interrupts at arbitrary cycles, the timing of a walk.

### 3. The core against a separately written model

`tools/rv64imac_model.py` is an instruction-set model of the same hart
written at the same time by someone else, from the same manuals,
without reading this core (and this core was written without reading
it); `tools/rv64imac_model.md` is its account. Its generator
(`tools/rv64imac_gen.py`) writes random programs with
directed pieces — excursions into S and U with and without Sv39, page
faults from every mode, delegation, interrupts through a device, MPRV,
LR/SC and the AMOs, page-table edits in S, bus errors (access faults) on
fetches, loads, stores and AMOs through a platform FAULT register (the `af`
kind, `full_af_1` / `full_af_2`), PMP denials on locked regions in M (the
`pmp` kind, `full_pmp_1` / `full_pmp_2`, built with `PMP_REGIONS=16`), and
Sstc's hardware STIP from `stimecmp` versus `time` (the `sstc` kind,
`full_sstc_1` / `full_sstc_2`, built with `EXT_SSTC=1`), and Zkr's `seed`
and `mseccfg` (the `zkr` kind, `full_zkr_1` / `full_zkr_2`, built with
`EXT_ZKR=1`, the bench's `seed` port driven by the stand-in source both
sides compute, the model's N25) — and the model
writes the trace of each: one record per retirement with every field RVFI
has.
`tests/ip_rv64imac.rs` runs the committed programs
(`testdata/ip/rv64imac_model/`) on the core and compares the RVFI
stream with the model's trace **record for record**: pc, instruction
bits, next pc, trap and handler flags, privilege mode, source registers
and the values read, destination and the value written, virtual and
physical address, byte lanes and data of every access, and `mstatus`,
`mepc`, `mcause`, `mtval`, `sepc`, `scause`, `stval` and `satp` after
each instruction. The bench provides the model's platform (devices at
`0x1000_0000`, a `TIME` register that `mtime` follows).

| Run | Programs | Records | Result |
|---|---|---|---|
| the corpus, each program under the default build with no wait states and with up to three, with one-entry TLBs, no branch prediction and the iterative multiplier, and with static prediction | 15 | 38 788, four times | all agree |
| the same, with the three `irq` programs added on 2026-12-10 (below) | 18 | 48 400, four times | all agree |
| the corpus again with both caches on (`ICACHE=1, DCACHE=1`), under up to three random wait states, added 2026-12-10 | 18 | 48 400, a fifth build | all agree — the write-through caches are transparent to the RVFI trace, so a cached core retires record for record what an uncached one does, and what the cacheless model does |
| the corpus as it is on 2026-12-10 with the `zkr` programs (and the `pmp`, `sstc` and `trig` ones added before them), each under its own build | 29 | 69 785, five times | all agree |
| the two `async` programs under random interrupts on all four lines, four seeds each, outside the handler against the model's uninterrupted trace | 2 | 1 641 | all agree |
| `a_long_random_run_agrees_with_the_model` (`#[ignore]`d): fresh programs, every kind and configuration, a third of them with one-entry TLBs | 300 | 2 791 783 | all agree (on the last timing commit, `517a79dc`) |

Measured 2026-12-09. The corpus is all Svade but for two programs:
`full_vm_hw`, which keeps the model's *unrestricted* hardware-update path
(no `menvcfg.ADUE` gate, and a failing SC setting no A/D) and which this
test skips and says so; and `full_vm_svadu` (added with Svadu), which the
test runs **on a `SVADU=1` core** and which the model traces under its
`svadu` A/D policy — hardware A/D gated by `menvcfg.ADUE`, a fetch setting
A. It agrees record for record. *Until 2026-12-11 both left a fetch's A
to software, and agreed with each other on that; Spike did not, and the
manual is with Spike. The planted fault that restores the old behaviour
is caught by `full_vm_svadu`, below.*

**What it found.** The two agreed from the first run on every
unprivileged instruction, on Sv39 and its page faults, on delegation and
on the CSRs the generator then exercised: two people reading the same
manual did not, there, read it differently. What they disagreed on,
each settled from the manual or, where it leaves the choice open, by
agreeing and saying so:

| Disagreement | Which side was wrong, and why |
|---|---|
| `menvcfg` / `senvcfg`: the core read both as zero; the model held FIOM | **the core**. Volume II lets FIOM be read-only zero only "if S-mode is not supported, or if `satp`.MODE is read-only zero"; this hart has Sv39. Fixed (the CSR table above keeps the wrong reading) |
| Interrupts at random cycles: the core livelocked in `async_full`, retiring nothing outside the handler | **neither, but the core's choice was bad**. An interrupt arriving while a division waited sixty-six clocks in X was taken on the division in M, discarding it; interrupts faster than that restarted it for ever. The manual puts no bound on when a pending interrupt is taken. Now a multiply or divide is never interrupted, and the model was changed to the same rule (its C1) |
| An illegal SFENCE.VMA: the core's record named rs1 and rs2, the model's none | **a trace convention**, nothing architectural. The model now reads the operands before the privilege check, as it already did for an illegal CSR instruction |
| An instruction page fault on the second half of a straddling instruction: the core's record showed the first half's sixteen bits, the model's 0 | **a trace convention**. The core's RVFI now shows 0 for every instruction page fault, the model's N12 |
| The architecture tests' code-offset words | not a disagreement between the two, but between their harnesses: this core's accepted a word 0x28 below the shipped one, the model's checked it against the binary. Both use the stronger rule now (layer 1) |

**What the corpus did not have, and now has.** Programs added for what
neither the model's corpus nor the directed programs covered: a 4 KiB
leaf cached and then overtaken by a megapage over it, which must
displace it (12 times); a fetch that runs ahead into an unmapped page
behind a return, whose fault must be dropped (25); an instruction
straddling into an unmapped page (25); a leaf made valid, made writable
and given D, each without SFENCE.VMA; MXR through `sstatus`; fetches
whose walk always faults (non-canonical, unmapped, a misaligned
superpage); MTI taken in M from M (5) and from S (12); MPRV left set
across an MRET into S or U; and a delegated S interrupt pending beside a
machine line at an MRET, where the machine one must be taken first.

Three of those change a PTE *without* SFENCE.VMA. The manual does not
require a hart to notice such a change, so a conforming hart with
another TLB could disagree with them and be right; they are written for
what this core's TLB documents (only permitting leaves are cached, a
cached leaf that forbids an access is walked again, no fault is cached,
a fill displaces every entry it overlaps), and they say so. A change
from one valid translation to another without a fence is not in the
corpus at all: this core would keep the stale one, the model has none to
keep, and both are right.

**Is it alive?** `planted_faults_are_caught` plants fifty-one one-line
faults (twenty until 2026-12-10; the last eight are Zkr's), one at a time, after requiring the unmodified core to pass the
same procedure, and each makes some corpus program differ from the
model:

| Planted fault | Caught by |
|---|---|
| forwarding prefers W over M | `full_flow` |
| no load-use stall | `full_flow` |
| SC succeeds without a reservation | `full_mem` |
| a fetch outstanding at a redirect is kept | `full_flow` |
| `medeleg` is ignored | `full_flow` |
| S-level interrupts before M-level | `full_mem` |
| MTI before MSI | `full_mem` |
| the supervisor external line is not SEIP | `full_priv` |
| a trap to S writes the next pc to `sepc` | `full_flow` |
| a trap to S leaves SPP alone | `full_mem` |
| MRET to S or U leaves MPRV set | `full_mem` |
| MPRV is ignored | `full_mem` |
| SUM is ignored | `full_priv` |
| MXR is ignored | `full_tlb_1` |
| a store to a page with D clear is allowed | `full_mem` |
| SFENCE.VMA and `satp` writes flush nothing | `full_tlb_1` |
| a TLB fill leaves the entries it overlaps | `full_tlb_1` |
| a straddling fetch fault names the first half | `full_tlb_1` |
| a stale fetch walk's fault is kept | `full_tlb_1` |
| a division waiting in X is interrupted | `full_mix_1` (the interrupt is taken a record early) |
| the instruction behind a mispredicted transfer is kept (added with the later branch resolution, below) | `full_flow` |
| SSI before SEI | `full_irq_1` — **and by no program before 2026-12-10** |
| CSRRS / CSRRC on `mip` start from the line, not SEIP's own bit | `full_irq_1` — **and by no program before 2026-12-10** |
| MSI before MEI | `full_irq_1` (before: `full_mix_2`) |
| SEIP follows the machine external line | `full_irq_1` (before: `full_priv`) |
| the machine external line is ignored | `full_irq_1` (before: `full_mem`) |
| WFI never sleeps | `full_flow` |
| WFI wakes only for an interrupt it could take | `full_irq_1` never finishes (before: `full_mix_1`) |
| WFI is legal in U | `full_irq_2` never finishes (before: `full_priv`) |
| `time` reads the cycle count | `full_irq_1` (before: `full_mix_1`) |
| DIV of the most negative number by -1 gives 0 | `full_flow` |
| DIVW of the most negative word by -1 gives 0 | `full_flow` |
| Svadu never updates A/D (`SVADU=1`) | `full_vm_svadu` |
| Svadu leaves a fetch's A to software, a fetch Svade (`SVADU=1`; the core until 2026-12-11) | `full_vm_svadu` |
| Svadu does not set D on a store (`SVADU=1`) | `full_vm_svadu` |
| a data access fault is never raised | `full_af_1` |
| an instruction access fault uses the page-fault cause | `full_af_1` |
| PMP never denies an access (`PMP_REGIONS=16`) | `full_pmp_1` |
| a locked PMP region is bypassed in M (`PMP_REGIONS=16`) | `full_pmp_1` |
| STIP is not hardware-driven (`EXT_SSTC=1`) | `full_sstc_1` |
| the Sstc time vs stimecmp comparison is inverted (`EXT_SSTC=1`) | `full_sstc_1` |
| a `seed` access that traps or is interrupted consumes (`EXT_ZKR=1`) | `full_zkr_1` |
| a `seed` access an interrupt is taken on consumes (`EXT_ZKR=1`) | `full_zkr_1` |
| a `seed` access consumes from X, flushed or not (`EXT_ZKR=1`) | `full_zkr_1` |
| a `seed` access does not refetch, so two in a row return one value (`EXT_ZKR=1`) | `full_zkr_1` |
| the read-only form of `seed` is legal (`EXT_ZKR=1`) | `full_zkr_1` |
| `mseccfg.SSEED` is ignored (`EXT_ZKR=1`) | `full_zkr_1` |
| `mseccfg.USEED` is ignored (`EXT_ZKR=1`) | `full_zkr_2` |
| `mseccfg`'s USEED and SSEED read swapped (`EXT_ZKR=1`) | `full_zkr_1` |

Four of them were **not** caught by the corpus as the model's author
left it (regenerated for Svade): M-level before S-level, MPRV across
MRET, MXR, and the stale fetch fault. That is what the added programs
are for. The duplicate-entry fault was planted together with the
programs that catch it and was not tried against the earlier corpus.
The eleven added with the `irq` programs were also run against the corpus as it
was before the `irq` programs (`RV64IMAC_CORPUS` names another
directory of programs and traces): two were caught by nothing — the
SSI/SEI order and N4's rule that CSRRS on `mip` starts from SEIP's own
bit — and the other nine were caught already, in the programs named in
brackets. Signed division overflow, which no architecture test reaches,
was in the corpus all along through the generator's corner operands.
Faults planted in a copy of the *model* are in
`tools/rv64imac_model.md` (5.); the SSI/SEI swap there was also run
literally, its traces given to this test through `RV64IMAC_CORPUS`, and
the three `irq` programs differ from the core under all four builds. The stale fetch fault was still not caught by the first
version of the new program, because the instruction after the return
was SFENCE.VMA, whose refetch flushed the wrongly queued fault before
anything reached it; the program now runs four instructions first.

**What this layer would catch**: any difference between the pipeline
and a machine with none, between the TLBs and walker and a model with
neither, and any reading of the manual on which the two authors
differed, on everything the generator emits — which is most of the
privileged architecture this hart has. **What it would not**: a reading
both authors shared (the model's notes list the ones most worth a
third opinion); anything the generator does not emit; `cycle`, which
the model does not count; the model's *unrestricted* `hw` A/D path
(fetches updated), which the core does not do (its Svadu leaves fetch A
to software); and the order of events no program can see, such as a
walk's timing. It is still not Sail or Spike.

### 4. Compiled C, against the host

`tests/ip_rv64imac_c.rs`, added 2026-12-10. The four C programs of
`tests/rv32imac_bench/c/` (read, not changed), compiled at -O2 for
RV64IMAC and for RV64IM with the start-up file, linker script and
console header the model's own C check uses
(`tests/rv64imac_model/c/`), run on the core on the model's platform
and print exactly what the same sources print compiled for the host,
and halt with 0: 8 of 8, with no wait states and again with up to two
on both ports. Measured with GCC 16.2.1 (`riscv64-unknown-elf-gcc`).
The expected text comes from no one working on this core, the model or
the suite. `clocks_per_program` (`#[ignore]`d) prints the clock counts
the table under "Resources and timing" was made with.

**What this would catch**: a wrong result of anything a compiler emits
— the `*W` arithmetic, LD/SD, RV64C, calls, a stack — that reaches the
printed checksums, and a core that hangs or traps on real code. **What
it would not**: anything privileged (M mode, Bare, no interrupt), and a
fault whose effect never reaches what is printed.

**What the caches buy, in clocks.** `cache_clocks_per_program` in
`tests/ip_rv64imac.rs` (`#[ignore]`d; it asserts no number, only that each run
prints the host's answer and halts with 0, and that the two builds retire the
same instruction count) runs the same four programs uncached and with both
caches on, under a sweep of random memory wait states. Clocks, never seconds,
and two builds in one process. The cache hides memory latency, so the payoff
grows with it — and against a memory that answers in the clock it is asked the
cache *costs*, because a hit still takes a clock and a cold miss fills a whole
line. The figure below is cached clocks ÷ uncached clocks, so below 1 the
cache is faster; measured 2026-12-10 with clang 22.1.8:

| Program (RV64IMAC) | 0 wait states | up to 1 | up to 2 | up to 4 |
|---|---|---|---|---|
| crc | 1.25× | 1.16× | 1.03× | **0.82×** |
| sort | 1.53× | 1.32× | 1.14× | **0.89×** |
| divide | 1.16× | 1.09× | 0.98× | **0.79×** |
| kernels | 1.46× | 1.27× | 1.10× | **0.87×** |

(For scale, `crc` at 0 is 34 470 cached clocks against 27 610 uncached, and at
up to 4 it is 36 436 against 44 680.) So with a memory that answers at once the
caches lose — 16–53 % more clocks, the cost of a per-hit clock and whole-line
cold misses; the crossover is around two wait states; and against a memory with
up to four they save 11–21 % (the bold column). A cache is worth building here
only in front of a slow memory — which is the memory this handshake was
widened for (see "The bus").

### What rests on what

| Claim | Arch tests (1) | Directed programs (2) | The model (3) |
|---|---|---|---|
| RV64I, the W forms, loads and stores of every width | yes, shipped signatures | incidentally | yes |
| M, all thirteen | yes, shipped signatures | no | yes |
| RV64C | yes, shipped signatures | incidentally | yes |
| A, `.W` and `.D` | **no test exists in 2.7.4** | one AMOADD.D and one LR.D, for their page faults | yes, a second author |
| ECALL, EBREAK, misaligned accesses in M | yes, shipped signatures (code offsets checked against the binary, above) | ECALL in S and U | yes |
| S mode, delegation, SRET, the views, TSR / TW / TVM, counter enables | no | yes, one author | yes, a second author |
| Interrupts, S and M, WFI | no | yes, one author, at points the program chooses | yes, a second author; and at random cycles |
| Sv39, page faults, SUM / MXR / MPRV, A / D, SFENCE.VMA | no | yes, one author | yes, a second author |
| Wait states on both ports change nothing | no (none) | yes | yes |

The lower half no longer rests on one person's reading of the
privileged manual, but on two people's readings that agree — which is
not the same as an independent reference such as Sail or Spike: a
misreading both made is invisible to all three layers. The model's
notes list the readings most worth that third opinion.

## Resources and timing

Built through `reticle fpga` behind a four-pin harness like
`rv32imac`'s (`fpga/rv64imac_harness.v`: inputs out of a shift
register, outputs into a register XORed down to one pin), so that the
figures are the core's own logic and its own register-to-register
paths. The harness is in the counts: 198 flip-flops of input shift
register, 270 of output register, one for `dout`, and an XOR tree.

```sh
reticle fpga ip/cpu/rv64imac/fpga/rv64imac_harness.v \
    ip/cpu/rv64imac/rtl/rv64imac_expand.v ip/cpu/rv64imac/rtl/rv64imac_muldiv.v \
    ip/cpu/rv64imac/rtl/rv64imac_tlb.v ip/cpu/rv64imac/rtl/rv64imac.v \
    --top rv64imac_harness --device xc7a100t-fgg484 --speed-grade 2 --timing-driven \
    --constraints ip/cpu/rv64imac/fpga/harness_fgg484.rcf --bitstream out.bit \
    --timing-endpoints endpoints.txt
```

The full build (every default — so `SVADU=0`, Svadu's logic present but
idle — `MUL_FAST=1`, `TLB_BITS=2`), as the package is now with Svinval,
Svnapot, Svpbmt, Svadu and ASIDs, measured 2026-12-10:

| Device | LUTs | Flip-flops | Block RAM | DSP | Carry | Wide muxes | Routed estimate |
|---|---|---|---|---|---|---|---|
| XC7A100T-FGG484, grade 2 | 9942 LUT6 in the written netlist; 10 539 tables placed, the difference being the 497 buffer and 101 constant tables the carry mapping adds | 4122 (4118 FDCE, 4 FDPE), 469 of them the harness | 2 RAMB36E1 | 16 DSP48E1 | 522 CARRY4 | 264 MUXF7, 84 MUXF8 | **12.02 ns** against the 10 ns asked |

Before these five features it was 9206 LUT6 (9786 tables), 3936
flip-flops and **11.93 ns**, the rest but for the carry and the muxes the
same. They cost 736 LUT6 and 186 flip-flops — the ASID tag and global bit
on each of the eight TLB entries (16 + 1 bits ×8), the Svadu writeback
state in the walker, Svnapot's NAPOT bit per entry, and the Svpbmt and
Svinval decode — and 0.09 ns: the latest path moved off the data TLB and
onto the walker's PTE-address register (`wk_a`), which the Svadu writeback
and the ASID walk feed. Block RAM and DSP are unchanged: the register file
and the counter RAM stay inferred as RAMB36E1, the TLBs stay flip-flop
associative, and the 65 x 65 product stays four DSP48E1 pairs.

The cell counts were read from the structural netlist the flow wrote
(`rv64imac_harness.v` in the output directory); the table count, the
estimate and the rest from its log. The bitstream's 732 886 bits (649 592
before these features) all
decode back through the database, 0 unexplained, 0 tiles with no segbits,
and the arcs they select are exactly the ones the router chose and the
block RAM ties added. **It was not loaded into a part.** `rv32imac`'s full build is 3841 LUT6, 1448 flip-flops and 4
DSP48E1 by the same flow, so this core is about two and a half times its
size: the datapath doubled, the 65 x 65 product (four times the DSP
blocks of the 33 x 33 one), two TLBs of four entries, the walker, and the
S-mode CSRs.

**The cache parameter, and its fabric cost.** Adding the optional caches
(`ICACHE` / `DCACHE`) perturbs even the caches-*off* build a little: the
pipeline's memory interface now runs through internal `ci_*` / `cd_*` nets that
a generate aliases to the ports, and the synthesizer's wide-mux and LUT-packing
tie-breaking shifts. It is **not** byte-identical — a net splice cannot be — but
the shift is small, downward, and leaves the block RAM, DSP and carry
unchanged; the core is functionally identical, which the model comparison (51
555 records × 5 builds, record for record), the architecture tests (shipped
signatures, cached) and the directed Sv39 programs (cached) all confirm. The
same harness and command, measured 2026-12-10 on XC7A100T-FGG484 grade 2:

| Build | LUT6 | Flip-flops | RAMB36E1 | DSP48E1 | CARRY4 | MUXF7 / F8 | Routed estimate | Bits set (all decode) |
|---|---|---|---|---|---|---|---|---|
| pre-splice full build (above) | 9942 | 4122 | 2 | 16 | 522 | 264 / 84 | 12.02 ns | 732 886 |
| caches off (`ICACHE=DCACHE=0`) | 9851 | 4114 | 2 | 16 | 522 | 387 / 51 | 11.44 ns | 704 148 |
| **both caches on (`ICACHE=DCACHE=1`)** | 11 537 | 4789 | **10** | 16 | 542 | 453 / 67 | 14.16 ns | 821 436 |

Both the caches-off and the caches-on build pass the two sacred checks: every
configuration bit decodes back through the database (704 148 and 821 436 bits,
**0 unexplained, 0 tiles with no segbits** in each) and the interconnect arcs
those bits select are exactly the ones the router chose and the block RAM ties
added. The caches add **8 RAMB36E1** (2 → 10): the four data arrays and four
tag arrays — two ways each, two caches — **infer as block RAM, not walls of
flip-flops** (the netlist names them `data_mem` and `tag_mem`); the only
flip-flops they add are the 256 valid bits and the small per-cache FSM state
(≈ 675 in all). DSP is unchanged — the caches have no multiplier — and the LUTs
(≈ 1.7 k) are the tag compares, the hit/fill muxing and the round-robin victim.
The critical path stays the walker's `wk_a` register, now 14.16 ns because the
D-cache's state sits between the data port and it; a real cached part would pipe
that, which this measurement harness does not. **Neither cached build was loaded
into a part.** *Since 2026-12-12 the tag arrays are distributed RAM
(72 RAM64M) and only the data arrays block RAM, 10 → 6 RAMB36E1: the
tags are read asynchronously so that the compare is made in the clock a
request is taken ("The feature builds, a second pass", below).*

**How the clock came down.** Each row is one build of the same harness,
the same command, on the commit named; every one of them decoded with 0
bits unexplained and the arcs exactly the router's.

| Commit | Routed estimate | Latest path |
|---|---|---|
| first measurement (2026-12-09, before `dmem_be` carried a load's own lanes; not repeated) | 17.32 ns | as the next row |
| `b446af61`, before any timing change | 17.49 ns | out of `m_result` (the virtual address), through the **data TLB's comparators**, the physical address, SC's reservation comparison (`sc_ok`), the decision that M is done, and the redirect into the 63-bit adder that advances the fetch queue's head |
| `2182b197` + `39237751`: the data TLB looked up in X and registered into M; SC's comparison registered (SC spends one more clock in M); the queue head's next addresses added early | 15.93 ns | the **single-clock 65 x 65 product**, through four cascaded DSP48E1 and a three-term sum. The pipeline's own latest path was 14.66 ns: register file, forwarding, the branch comparison, the redirect, and the queue head's adder, which synthesis had put back by sharing the two early adders behind a multiplexer |
| `517a79dc`: the product as four 33 x 33 partial products, registered, summed a clock later (a multiply takes one clock more); the two adders written so they are not shared | 13.74 ns | out of the register file's block RAM, through forwarding, the 64-bit adder / branch comparison in X, the redirect, and into the fetch queue's half-word shift. The multiplier's latest path is now 11.52 ns |
| branches resolved a stage later: X registers whether the fetch went the wrong way (`x_misp`) into M with the instruction, and M redirects to its next pc a clock later, flushing what D sent into X meanwhile (`m_do_br`) | 11.93 ns | out of the register file's block RAM, through forwarding, the 64-bit adder (the data address), the **data TLB's comparators** in X, and into the registered TLB answer (`dt_ppn`). The redirect is off the path |
| Svinval, Svnapot, Svpbmt, Svadu and ASIDs added | 12.02 ns | into the walker's **PTE-address register** (`wk_a`), which both the Svadu A/D writeback (which reuses `wk_a` for the write-back address) and the ASID walk now feed. The data TLB comparators (the prior path) gained the ASID and global comparison but stayed below it |
| `9f47fcfb`: the cache splice (both caches off), measured again 2026-12-10 | 11.44 ns | out of `m_ir`, through the **CSR address decode** into `m_trap`, then whether M is free, whether X and D move, and D's prediction into the redirect, which a fetch walk's start waited for: into `wk_a`'s enable, `f_pc` and the fetch queue. The data TLB was at 11.34, the satp remap comparison into the TLB entries' enables at 11.13 |
| the timing work below ("To 100 MHz"), on `9f47fcfb` | 9.93 ns | into `q_pc` and `f_pc`: the redirect's target. 9.83 ns at the second seed (`--place-seed 3`), into `q_pc` and the data TLB's `dt_sel` |
| the same, again over access faults, PMP, Sstc, triggers and debug ("To 100 MHz again") | **9.68 ns** | into the fetch queue (`q_cnt`, `q_data`). 9.69 ns at the second seed, into `f_pc`'s enable |

What the TLB move rests on is said where it is made (`rv64imac.v`, at
`xt_hit`): nothing can change the data TLB between X's lookup and M's
use, because a data fill happens only while M waits (M then takes the
leaf the walk filled) and a flush is M's own SFENCE.VMA or `satp` write,
after which X is refetched. The comparison with the model (layer 3), the
directed programs and the architecture tests were run on each of these
commits and agree; `a_long_random_run_agrees_with_the_model` was run on
the last.

**What the later branch costs, in clocks.** A mispredicted branch, a
jump the predictor did not take and every JALR (every return) now cost
one clock more: the instruction D sent into X behind it is thrown away
in M instead of never being sent. Counted on the compiled C of layer 4,
memories answering in the clock they are asked, clocks before and after
the change (the instruction counts do not change):

| Program | RV64IMAC, `BRANCH_PRED=2` | `BRANCH_PRED=1` | `BRANCH_PRED=0` |
|---|---|---|---|
| crc (37 796 instructions) | 44 801 → 45 351 (+1.2 %) | 44 785 → 45 321 (+1.2 %) | 48 336 → 53 204 (+10.1 %) |
| sort (42 117) | 50 436 → 51 719 (+2.5 %) | 51 100 → 52 704 (+3.1 %) | 54 651 → 60 568 (+10.8 %) |
| divide (75 542) | 158 213 → 159 620 (+0.9 %) | 165 153 → 173 414 (+5.0 %) | 171 120 → 186 348 (+8.9 %) |
| kernels (40 650) | 54 014 → 55 270 (+2.3 %) | 58 772 → 62 378 (+6.1 %) | 64 027 → 72 254 (+12.8 %) |

RV64IM (no C) moves the same way, +1.2 % to +2.6 % with the default
predictor. The routed estimate fell by 13 % (13.74 to 11.93 ns, a clock
15 % faster), so the default build takes 11 to 12 % less time per
program, `BRANCH_PRED=1` 8 to 12 % less, and a build with no predictor,
which pays the clock on every taken branch, 2 to 5 % less. It was kept. The comparison with the model (layer 3,
all 32 planted faults, one of them for the new flush), the directed
programs, the architecture tests, compiled C and
`a_long_random_run_agrees_with_the_model` (300 programs, 2 660 514
records, the `irq` kind among them) agree on it.

**12.02 ns is not a clock rate to plan with either.** The latest path is
now the walker's PTE-address register, which the Svadu writeback and the
ASID walk feed; the data TLB's lookup in X (the prior path, now carrying
the ASID and global comparison) and the address adder feeding the queue's
redirect are the next candidates. What the routed estimate is, and is
not, is as `rv32imac`'s README says: a delay model fitted to Vivado's
timer, not a measurement. *Before this change this paragraph
said "13.74 ns ... Breaking it means resolving branches a stage later";
that is what was done.* *And this paragraph's candidates were a reading,
not a measurement: routed again at `9f47fcfb` (11.44 ns, the caches-off
build) the latest path was neither the walker nor the TLB but M's stall
logic, below.*

**To 100 MHz (2026-12-10).** Asked for 10 ns, the routed estimate was
measured first, at `9f47fcfb`, with `--timing-endpoints`: 908 endpoints
were late, and they were not one path but four families within half a
nanosecond of each other — M's decision that it traps (the CSR address
decode of `m_ir`, the interrupt masks) feeding whether anything moves,
and from there the fetch queue, the redirect and the walker's start; the
data TLB in X; the fetch TLB in front of the request; and the trap
vector's adder. Each step below was routed and the next latest path read
from the endpoint report before the next was chosen; the estimate moved
by up to 2.4 ns either way between steps with placement alone (13.82 ns
once, when synthesis re-shared the two trap-vector adders), so a single
figure was never taken as the verdict on one change.

What changed, all in `rtl/` and none of it visible in the RVFI trace:

- **The data TLB**: only the tag comparison is made in X, and only which
  entry matched is registered (`dt_sel`). The permissions of every entry
  are checked in X too and registered (`dt_okv`), as is whether the access
  is translated and canonical; M selects the physical page out of the
  entry through a read port of `rv64imac_tlb`. The address comes from an
  adder of its own (`x_addr`), without the rs2/immediate choice.
- **The fetch TLB** is looked up on `f_pc` a clock before the fetch uses
  it (`ft_ok`, `ft_ppn`), and the answer kept while the fetch stays in its
  page, across a redirect into that page too (`ft_same`).
- **M's trap**: the system-instruction and CSR-address decode is made in
  X and registered; delegation is looked up per cause before the cause is
  known; the two trap vectors are added apart; the interrupt masks are
  registered, and only the four interrupt lines are live in the decision;
  the trap is the last term of whether X moves.
- **What refetches**: a write to `mstatus`, `sstatus`, `mie`, `sie`,
  `mideleg`, `mip` or `sip` now refetches the pipeline, as a `satp` write
  always has, because the masks and the permission check registered in X
  read them. On a `satp` write every TLB entry's registered ASID match is
  cleared for a clock, so a stale lookup can only miss.
- **The fetch queue**: its next contents for each of D's three takes
  (none, one half-word, two) are made before D's decision and selected by
  it. D's predicted offset comes straight from the queue's bits.
- **X's result**: the sum, SLT, and the other ALU results are each chosen
  by one register-selected multiplexer, not at the end of a chain.
- **The multiplier**: sixteen 18 x 18 products, one DSP48E1 each,
  registered, summed by rows and then rows: one clock more per multiply.
- **The branch counters** are updated a clock after the branch leaves X.

The same harness and command, XC7A100T-FGG484 grade 2, both caches off,
at the default seed (2) and at `--place-seed 3`:

| Build | LUT6 | Flip-flops | RAMB36E1 | DSP48E1 | CARRY4 | MUXF7 / F8 | Routed, seed 2 | Routed, seed 3 | Bits set (all decode) |
|---|---|---|---|---|---|---|---|---|---|
| `9f47fcfb` (before) | 9851 | 4114 | 2 | 16 | 522 | 387 / 51 | 11.44 ns | 12.02 ns | 704 148 / 701 206 |
| after | 10 961 | 4880 | 2 | 16 | 699 | 353 / 83 | **9.93 ns** | **9.83 ns** | 804 920 / 778 910 |

Every bitstream above decodes back through the database with **0 bits
unexplained and 0 tiles with no segbits**, and the arcs its bits select
are exactly the ones the router chose and the block RAM ties added (the
flow's own check, on each of the four). The cost is 1110 LUT6 and 766
flip-flops: sixteen 36-bit products and four 92-bit rows in the
multiplier, the queue's three next states, the registered decode, masks
and translations. The latest endpoints are now the redirect's target into
`q_pc` and `f_pc`. **Nothing was loaded into a part**, and Vivado's own
timer was not run on it: the estimate is the flow's model, as above.
The cached build (`ICACHE=DCACHE=1`, 14.16 ns before) was not routed
again.

**What it costs, in clocks.** The compiled C of layer 4, memories
answering in the clock they are asked, the default build, before and
after; in M mode, Bare, and in S mode through one Sv39 gigapage
(`clocks_per_program_under_sv39`, `tests/ip_rv64imac_c.rs`, whose
start-up file maps the gigapage and MRETs into S; every fetch, load and
store is translated, nearly all TLB hits):

| Program | M, Bare | S, Sv39 |
|---|---|---|
| crc | 45 351 → 45 351 (0) | 47 184 → 47 192 (+0.02 %) |
| sort | 51 719 → 51 819 (+0.19 %) | 52 312 → 52 420 (+0.21 %) |
| divide | 159 620 → 160 216 (+0.37 %) | 159 800 → 160 404 (+0.38 %) |
| kernels | 55 270 → 55 576 (+0.55 %) | 55 299 → 55 613 (+0.57 %) |

Nearly all of it is the multiplier's extra clock; `BRANCH_PRED=0` and `1`
move by the same counts. No load latency was added: the data TLB's
selection moved into M without a clock. The first version of the
registered fetch translation dropped it on every redirect, and cost 10 to
16 % under Sv39 (crc 52 423, sort 58 609, divide 176 441, kernels 64 167
clocks); keeping it across a redirect into the same page brought that
back to the figures above. What these programs do **not** exercise, and
so what this table does not price: the refetch after an interrupt-mask
or `mip` CSR write (a few clocks each; a kernel enabling and disabling
interrupts pays it every time), a fetch crossing into a new page or a
jump to another page (a clock each), and TLB misses (the walk is
unchanged). With the clock 11.44 → 9.93 ns, the C programs take about
13 % less time.

Checked on the result: the model comparison (layer 3, every planted
fault, and `a_long_random_run_agrees_with_the_model`: 300 programs,
2 660 514 records, 0 disagree), the directed programs, the architecture
tests (shipped signatures, cached builds too), compiled C in M mode and
now in S mode through Sv39, `rv64imac_model.rs`, `examples/rv64_soc`'s
tests and its OpenSBI boot to the S-mode payload, and
`every_block_maps_to_the_logic_it_was_mapped_from` on this block (all
five mappings equivalent). New checks with it: a directed program in
`tests/ip_rv64imac_sv39.rs` for a predicted jump into another page,
which neither `sv39.S` nor the model's corpus noticed when the same-page
check was planted always true; planted faults for a mispredicted jump
across pages, a page crossing, and the refetch after an interrupt CSR
write (caught by the corpus's `full_irq_1`). Not caught by anything, and
so resting on the argument in `rv64imac_tlb.v` alone: the clearing of
the registered ASID matches on a `satp` write — `asid.S` passes with it
removed.

**Access faults, PMP and Sstc, in the fabric.** Measured 2026-12-10 on the
same harness and command (`--device xc7a100t-fgg484 --speed-grade 2
--timing-driven`), the default build (every feature off — access faults'
bus-error inputs present but the platform never asserts them, `PMP_REGIONS =
0`, `EXT_SSTC = 0`, caches off) against a build with the three on
(`--param PMP_REGIONS=16 --param EXT_SSTC=1`):

| Build | LUT6 | Flip-flops | RAMB36E1 | DSP48E1 | CARRY4 | MUXF7 / F8 | Routed estimate | Bits set (all decode) |
|---|---|---|---|---|---|---|---|---|
| features off (default) | 9811 | 4125 (4121 FDCE, 4 FDPE) | 2 | 16 | 522 | 388 / 51 | 14.06 ns | 698 836 |
| **PMP_REGIONS=16, EXT_SSTC=1** | 20 004 | 5178 (4198 FDCE, 4 FDPE, 976 FDRE) | 2 | 16 | 1885 | 437 / 106 | 22.52 ns | 1 597 212 |

Both pass the two sacred checks: every configuration bit decodes back
through the database (698 836 and 1 597 212 bits, **0 unexplained, 0 tiles
with no segbits** in each), and the interconnect arcs those bits select are
exactly the ones the router chose and the block RAM ties added. **Neither
was loaded into a part.**

The **features-off** build is near-bit-identical to the pre-feature core
(the "caches off" row above, 9851 LUT6 / 4114 flip-flops): +11 flip-flops —
the half-word access-fault bits (`q_af`, 8), `x_iaf` and `m_af`, and the two
harness bus-error inputs — and −40 LUT6 of synthesis tie-breaking, with
block RAM, DSP, carry and the wide muxes unchanged. The access-fault logic
reuses the fetch queue's fault path and the trap unit, so it adds almost no
combinational area with the inputs idle; PMP (`pmp_ok` folds to the constant
one) and Sstc (STIP folds to the software bit, `stimecmp` optimizes away)
add nothing when off.

**Features on** cost about 10 000 LUT6 and 1363 CARRY4 and 976 flip-flops.
The flip-flops are the sixteen PMP entries' `pmpcfg` / `pmpaddr` (62 bits
each, some folded) and Sstc's 64-bit `stimecmp`. The LUTs and carry are
PMP's matchers: `pmp_ok` is checked combinationally at **three sites** — the
fetch, the data access and the walker's PTE read — and each loops over
sixteen regions doing a 54-bit address comparison (TOR is two compares,
NAPOT a masked equality), so forty-eight wide magnitude comparators dominate
the growth. A design that cared about area or timing here would register the
PMP decision or share one matcher across the sites; this measurement harness
takes the core's combinational logic as written. DSP and block RAM are
unchanged — PMP and Sstc have no multiplier and infer no memory.

The routed estimate is placement-sensitive and, as `rv32imac`'s README
says, a fitted delay model rather than a measurement: the identical
features-off netlist came out 12.09 ns on one placer run and 14.06 ns on
another, so the gap over the pre-feature 11.44 ns is mostly that variance.
The features-off latest path ends at the fetch pc register's enable
(`u_cpu.f_pc...en`), in the queue/redirect region that was already the
core's second path — the access-fault logic is off it — with the reset
net's fanout the tail. The features-on 22.52 ns is the PMP matchers on the
fetch and data paths; a real part would pipeline them.

**Triggers and the debug module, in the fabric.** Measured the same way
(XC7A100T-FGG484, grade 2, timing-driven), a features-off build (`TRIGGERS =
0`, `DEBUG = 0`, every other default, caches off) against a build with both
on (`--param TRIGGERS=2 --param DEBUG=1`). The harness now carries the DMI
too (a DEBUG=1 build would fold the DM away without it), so the features-off
row is the pre-feature core plus that plumbing — the DMI shift-register and
output-register flip-flops — not the bare core. Counts are from the routed
structural netlist; the estimate and bits from the log:

| Build | LUT6 | Flip-flops | RAMB36E1 | DSP48E1 | CARRY4 | MUXF7 / F8 | Routed estimate | Bits set (all decode) |
|---|---|---|---|---|---|---|---|---|
| features off (default, harness DMI present) | 10 286 | 4203 (4199 FDCE, 4 FDPE) | 2 | 16 | 522 | 388 / 51 | 14.94 ns | 699 652 |
| **TRIGGERS=2, DEBUG=1** | 14 296 | 5133 (4519 FDCE, 608 FDRE, 6 FDPE) | **0** | 16 | 594 | 512 / 114 | 15.06 ns | 981 570 |

Both pass the two sacred checks: every configuration bit decodes back
through the database (699 652 and 981 570 bits, **0 unexplained, 0 tiles with
no segbits** in each), and the interconnect arcs those bits select are
exactly the ones the router chose and the block RAM ties added; `--verify`
proves every lookup table and carry cell equivalent to the logic it was
mapped from (10 157 and 14 137 table cells, every idle table included).
**Neither was loaded into a part.**

The **features-off** core is behaviour-identical to before — the whole model
corpus retires record for record and every directed program passes — so the
only fabric difference from the pre-feature "caches off" row (9851 LUT6, 4114
flip-flops) is the harness DMI plumbing: ~79 flip-flops of shift and output
register (in 243 and 306 bits now) and the LUTs that XOR them into `dout`.
With `TRIGGERS = 0` and `DEBUG = 0` the core's own trigger and debug logic
all folds away: the register file still infers as block RAM (2 RAMB36E1), and
carry, DSP and the wide muxes are the core's. The routed estimate is
placement-sensitive (as the rows above note, the identical netlist has come
out 12 to 15 ns on different runs).

**Features on** cost about 4000 LUT6, 930 flip-flops and 72 CARRY4. The
flip-flops are the two triggers' `tdata1` / `tdata2`, the debug-mode state
(`dmode` / `dpc` / `dcsr` / `dscratch0` / `dscratch1`), and the DM's own
`dmcontrol`, data and program-buffer registers; the CARRY4 and most LUTs are
the two triggers' 64-bit address comparators and the debug servicing and
program-buffer-fetch logic. **The register file leaves block RAM (2 → 0
RAMB36E1), which is the abstract Access Register read's doing**: it is an
asynchronous read of `regs`, which a block RAM (synchronous read only) cannot
serve, so the file falls to distributed RAM and flip-flops. Muxing that read
onto one of the pipeline's two registered read ports while halted would keep
it in block RAM; this straightforward integration does not, and the cost is
paid only by a `DEBUG = 1` build. DSP is unchanged — neither feature has a
multiplier.

**To 100 MHz again, over access faults, PMP, Sstc, triggers and debug.**
The work above was done on `9f47fcfb`; access faults, PMP, Sstc, triggers
and the debug module landed beside it, and it was applied again on top of
them, the features following the same structure rather than undoing it:

- **Access faults**: the fetch's bus error and a fetch walk's access fault
  join the queue's push without the redirect (`f_faf`, `wk_iafault_nr`),
  and the access-fault bits (`q_af`) get the same three next states as the
  rest of the queue. M's readiness keeps the transfer's `~cd_err`.
- **PMP**: the data check is registered beside the translation's — made
  on M's physical address in an access's first clock in M (`m_pmp_r`,
  valid with `m_pmp_v`) and used from the next, so with PMP built every
  load, store and AMO spends one clock more in M; with `PMP_REGIONS = 0`
  none of it exists. The fetch's and the walker's checks are as they were:
  combinational, in front of the fetch request and the PTE read. *They
  were registered on 2026-12-12 ("The feature builds again", below).*
- **Sstc**: STIP from `time` >= `stimecmp` is registered for the interrupt
  logic (`stip_r`), so the timer is taken a clock after `time` passes it,
  as a line raised a clock later would be; a write to `stimecmp` or
  `menvcfg` now refetches, so neither the comparison nor STCE is ever stale
  when an instruction reaches M. A CSR read of `mip` shows the comparison
  as it is.
- **Triggers**: matched in X, on the pc, `x_addr`, the store data and its
  lanes — what M will hold — and registered into M (`bp_q`, `dbg_q`,
  `tv_q`), where the trap decision takes them. Writes to `tselect`,
  `tdata1` and `tdata2` refetch, as do the `mstatus` / `sstatus` writes the
  matcher's mode bits read.
- **Debug**: entry and program-buffer end stay in M's decision
  (`dbg_defer` in `m_leave`, `m_redirect` and the bus request); `dcsr` /
  `dpc` legality and `stimecmp`'s S-mode gating use decodes registered
  from X (`m_csr_dbg`, `m_csr_stc`), and the CSRs that exist only when
  built are in `x_csr_known`.

What the timing harness builds: its defaults, so **only the access faults
are live** (the two bus-error lines come from its input register); PMP,
Sstc, triggers and DEBUG are 0 there and fold away. The same harness and
command, XC7A100T-FGG484 grade 2, caches off, master's RTL (`d6c4b25e`)
against this branch, at the default seed and `--place-seed 3`:

| Build | LUT6 | Flip-flops | RAMB36E1 | DSP48E1 | CARRY4 | MUXF7 / F8 | Routed, seed 2 | Routed, seed 3 | Bits set (all decode) |
|---|---|---|---|---|---|---|---|---|---|
| `d6c4b25e` (before) | 9813 | 4203 | 2 | 16 | 522 | 388 / 51 | 14.94 ns | 15.23 ns | 699 652 / 696 910 |
| after | 11 250 | 4970 | 2 | 16 | 699 | 269 / 99 | **9.68 ns** | **9.69 ns** | 810 730 / 799 410 |

Every bitstream in the table decodes back through the database with **0
bits unexplained and 0 tiles with no segbits**, and the arcs its bits
select are exactly the ones the router chose and the block RAM ties added.
**10 ns holds at both seeds**, with 0.32 and 0.31 ns to spare. The latest endpoints at the default seed are the fetch queue's
(`q_cnt`, `q_data`), 9.68 ns. **Nothing was loaded into a part**; Vivado's
timer was not run. Not routed again here: the builds with the features on
(`PMP_REGIONS=16 EXT_SSTC=1`, 22.52 ns before, whose latest paths are the
fetch's and the walker's combinational PMP matchers, which this work does
not register; `TRIGGERS=2 DEBUG=1`, 15.06 ns before) and the cached build.
*Routed again on 2026-12-12, after the next change: "The feature builds
again", below.*

The clocks of the compiled C are the same as in the first version, to the
clock (the table above): the features add none with their inputs idle, and
with PMP built an access spends one clock more in M, which those programs,
built without PMP, do not show.

No ECP5 or iCE40 build was made.

**With Zkr (`--param EXT_ZKR=1`).** The same harness, command and part,
with the `seed` port carried in at the end of the input shift register
(32 more flip-flops of harness) and `seed_rd` out at the head of the
output register, on the Zkr commit (`cbd27e89`), measured 2026-12-10:

| Build | LUT6 | Flip-flops | RAMB36E1 | DSP48E1 | CARRY4 | MUXF7 / F8 | Routed, seed 2 | Routed, seed 3 | Bits set (all decode) |
|---|---|---|---|---|---|---|---|---|---|
| `EXT_ZKR=1` | 11 192 | 5046 (5042 FDCE, 4 FDPE) | 2 | 16 | 699 | 216 / 51 | **9.44 ns** | **9.51 ns** | 799 754 / 799 724 |

Both bitstreams decode back through the database with **0 bits
unexplained and 0 tiles with no segbits**, and the arcs their bits
select are exactly the ones the router chose and the block RAM ties
added. **10 ns holds at both seeds.** The latest endpoints are the ones
the build without Zkr has (`q_cnt`, then `m_canon_r`, the operand
bypasses, `wk_stale`); the latest Zkr endpoint is `m_csr_seed`'s enable
at 7.52 ns, and `mseccfg`'s at 6.04. That these are faster than the 9.68
and 9.69 above is placement noise between two different netlists, not
something Zkr bought; the `EXT_ZKR=0` build was not routed again (its
logic differs from `d8ff0f92`'s only by the extra ports, which fold
away, and the netlist was not compared). The cell counts are from the
structural netlist the flow wrote, the rest from its log. **Nothing was
loaded into a part**; Vivado's timer was not run.

**The feature builds again (2026-12-12).** The default build meets 10 ns;
the builds with features on had not been routed since. Each was routed on
the flow as it is at `775b0d37` (timing-driven, the default for a design
with a clock's period; the new placer, at its default), on master's RTL
(`ba5f0d2c`, before) and on this branch (after), XC7A100T-FGG484 grade 2,
the same harness. The PMP builds were given the fabric region the flow
itself loads for the larger of them (`--region 43,26,147,187`), before and
after alike: left to choose, it loads a smaller region for the smaller
build, and there the route congested (a pass growing to four and then
seven minutes, on two versions of the RTL) and was stopped each time.
Counts are from the structural
netlist the flow wrote, the estimate and bits from its log.

| Build | | LUT6 | Flip-flops | RAMB36E1 | RAM32M | CARRY4 | Routed estimate | Latest endpoint | Bits set (all decode) |
|---|---|---|---|---|---|---|---|---|---|
| `PMP_REGIONS=16 EXT_SSTC=1` | before | — (24 209 tables placed) | | | | | not routed: see below | | |
| | **after** | 16 669 | 7085 | 2 | 0 | 1153 | **11.56 ns** | `m_pmp_r` (M's PMP check) | 1 208 608 |
| `TRIGGERS=2 DEBUG=1` | before | 15 190 | 6098 | 0 | 33 | 771 | 11.12 ns | the trigger match (`bp_q`) | 1 058 448 |
| | **after** | 15 134 | 5969 | 2 | 0 | 771 | **10.77 ns** | the fetch queue (`q_data`) | 1 044 558 |
| `ICACHE=1 DCACHE=1` | before | 12 899 | 5680 | 10 | 0 | 719 | 12.59 ns | the fetch queue (`q_cnt`) | 897 880 |
| | after | 12 931 | 5680 | 10 | 0 | 719 | 12.54 ns | the fetch queue (`q_data`) | 900 452 |
| default (every feature off) | before | 11 113 | 5004 | 2 | 0 | 699 | 10.14 ns | the data TLB's selection (`dt_sel`) | 784 378 |
| | after | 11 132 | 5005 | 2 | 0 | 699 | **9.94 ns** | — | 781 466 |

Every bitstream in the table decodes back through the database with **0
bits unexplained and 0 tiles with no segbits**, and the arcs its bits
select are exactly the ones the router chose and the block RAM ties added.
**The PMP build on master's RTL was not routed to the end**: on this
flow, in the same region, its route still had 1384 wires overused at its
sixteenth pass, each pass taking longer than the last (four minutes),
and it was stopped at half an hour; on the flow before (`ba5f0d2c`, left
to choose its region, which was this one) it ran three hours without
finishing and was stopped too. Its figure from before is therefore the
22.52 ns above, measured on an earlier RTL and flow, *quoted, not
measured again*; and the first registered version here, on the earlier
flow, routed at 12.34 ns, the matchers then its own latest paths.
**None of the three feature builds meets 10 ns. Nothing was loaded into a
part**; Vivado's timer was not run. The default build is in the table to
show that nothing here costs it: it behaves identically (every suite
agrees record for record) and its netlist moved by a few tables of
synthesis tie-breaking (`docs/ip-library.md`'s rows, 11 381 → 11 347
generic LUT6). On this flow master's default build is 10.14 ns where the
earlier flow made it 9.68 (above): the placer changed beneath it, and the
same RTL comes out either side of 10 ns.

What changed, for PMP (with `PMP_REGIONS = 0` none of it is built):

- **The fetch's check** is made a clock ahead for the whole 4 KiB page the
  fetch is in (`pmp_page`: whether the lowest region touching the page
  covers all of it, and what it decides), from a registered copy of the
  page (`pg_r`), and kept while the fetch stays in the page under the
  conditions the registered translation is kept under (`fp_v`), a
  redirect within the page included. A page a region boundary crosses is
  checked a doubleword at a time instead, each check registered (`fd_ok`,
  `fd_v`) and costing a clock. Until a check is valid the fetch waits; it
  neither asks nor faults, so the fault is raised on exactly the doubleword
  the combinational check raised it on.
- **The walker's check** is made on `wk_a` in its own state and registered
  (`wk_pr`, `wk_pv`): each PTE read and each A/D write waits a clock. A
  transfer once asked for is held (`wk_asked`).
- **One matcher** serves the walker, M and the fetch's per-doubleword
  check, in that order (`s_ok`); M's check stays as it was, made in its
  first clock in M and used from the next. The lowest match is picked by a
  mask per region, not a chain through the sixteen, each `pmpaddr` is
  compared with the address once, and each region's NAPOT mask is a
  register (`pmpmask_r`) rather than an adder in front of every match.
- **A PMP CSR write refetches** (it joins `x_csr_irq`), so the instruction
  after it is the first fetched under it, and it lands on the PMP registers
  a clock after it commits (`pw_v`), which the refetch hides. Before, the
  instructions already fetched behind a write ran under the old setting;
  the Privileged spec allows that to a hart with paging until an
  SFENCE.VMA, and now the hart does not need one.
- Under Sstc, **WFI wakes from the registered STIP** (`mip_i`), as the
  interrupt logic already took it, and not from the 64-bit comparison.

For triggers and debug: **the debugger's GPR read takes the register
file's second read port** in the clock it is asked, while the hart is
parked, instead of an asynchronous read of its own, so a `DEBUG = 1` build
keeps the file in block RAM (0 → 2 RAMB36E1, 33 RAM32M gone). For the
caches nothing was changed.

**What is left**, read from the endpoint reports. PMP: 986 endpoints late,
and they are not the matchers alone: M's check (11.56 ns, out of `m_valid`
through the matcher's selection), the fetch's doubleword check (11.37),
and then the core's own paths — the redirect into `q_pc` and `f_pc`
(11.40, 11.30), `stval` / `mtval`, the multiplier's rows (10.9) — which
the default build routes under 10 ns, here stretched across a die
holding sixteen regions' comparators. *An attempt that gave M a matcher
of its own made the build three matchers, and its route congested for
hours and was stopped, unmeasured.* Triggers and debug: 0.77 ns, the
fetch queue and X's result, the trigger match on `x_addr` next (10.33).
The caches: 2.5 ns, every late path out of a cache's tag RAM through the
hit, `cd_ready` and M's decision into the fetch queue; a cache whose hit
is registered (a clock more on each access) is what that asks for, and it
was not done. *It was not needed: the tags are compared in the clock the
request is taken instead, at no clock's cost ("The feature builds, a
second pass", below). Measured again there on the later flow, these
figures moved (PMP 11.77, triggers 10.93, caches 12.60 on this RTL), and
the matcher's selection, the trigger match and the tag compare came off
the lists.*

**What it costs, in clocks.** `clocks_per_program_with_pmp`
(`tests/ip_rv64imac_c.rs`, ignored, prints) runs the compiled C on a
`PMP_REGIONS=16` build, memories answering in the clock they are asked: in
M mode, Bare, with no region set, and in S mode through one Sv39 gigapage
with one NAPOT region over everything (S may touch nothing no region
allows). Master's RTL against this branch:

| Program | M, Bare | S, Sv39 + PMP |
|---|---|---|
| crc | 46 856 → 46 858 | 46 378 → 46 403 |
| sort | 62 044 → 62 046 | 63 221 → 63 246 |
| divide | 163 363 → 163 365 | 159 470 → 159 495 |
| kernels | 66 621 → 66 623 | 66 913 → 66 938 |

Two clocks in M (the first page's check after reset) and 25 in S (the
first walks and page changes); the programs stay in a few pages, so a
program that jumps between pages more pays a clock at each.

Checked on the result: every suite of the core (`tests/ip_rv64imac*.rs`,
`rv64imac_model.rs`, `rv64imac_spike.rs`), `rv64_soc`, and
`a_long_random_run_agrees_with_the_model` (300 programs, 2 753 828
records, 0 disagree). `pmp.S` gained checks 17 to 22: a translated jump to
another page checked against that page; a run into a region boundary
inside a page, through no-ops from each of the six doublewords before it
and through loads from each of the thirty-two, faulting on the first
denied doubleword and not before; a jump within that page across the
boundary; the same run in S through Sv39 with the TLBs flushed, so that
the walker holds the shared matcher meanwhile; and the instruction after
a PMP write faulting on its own fetch. The planted PMP faults are now run
with no wait states as well as up to two, since a registered check can
make a fault a matter of one clock, and each new register path has one:
the page check kept across a stale translation (check 17), a page taken
as uniform or a sub-page NAPOT region as covering it (18), the doubleword
check kept across a push (18) or a redirect (19), taken from a clock the
matcher served M (21), the page check used a clock early (6), the
walker's check kept across a step (16), and the write not refetching
(20). Not caught, and so resting on the argument in `rv64imac.v` alone:
the walker's check kept across a PMP write (`pmp_we`, `pw_v` in `wk_pv`),
and the fetch taking the matcher while the walker has it; each needs a
walk in flight across the event, which no program arranges.

**The feature builds, a second pass (2026-12-12).** Each build was routed
first on master as it then was (`b10f63ad`, the RTL of the section above;
the 7-series placer now seedless, `--place-refine sweep`, and the router
changed beneath it), then on this branch, the same harness, XC7A100T-FGG484
grade 2, timing-driven, and the PMP build in `--region 43,26,147,187` as
before. (The default and PMP builds were routed on `a70b0ff4`, whose RTL
is the branch's end byte for byte; the triggers build on `b19a3010`,
which differs from it only inside the D-cache's generate, which that
build does not elaborate.) Counts are from the structural netlist the
flow wrote, the estimate, endpoints and bits from its log.

| Build | | LUT6 | Flip-flops | RAMB36E1 | RAM64M | CARRY4 | Routed estimate | Late endpoints | Latest endpoint | Bits set (all decode) |
|---|---|---|---|---|---|---|---|---|---|---|
| `PMP_REGIONS=16 EXT_SSTC=1` | before | 16 669 | 7085 | 2 | 0 | 1153 | 11.77 ns | 1727 | `m_pmp_r` (M's PMP check) | 1 184 260 |
| | **after** | 16 508 | 7147 | 2 | 0 | 1140 | **10.22 ns** | 11 | `q_pc` (the trap vector) | 1 134 808 |
| `TRIGGERS=2 DEBUG=1` | before | 15 134 | 5969 | 2 | 0 | 771 | 10.93 ns | 108 | `m_result` (X's result) | 1 054 076 |
| | **after** | 16 257 | 5991 | 2 | 0 | 758 | **10.17 ns** | 3 | `m_result` | 1 117 498 |
| `ICACHE=1 DCACHE=1` | before | 12 931 | 5680 | 10 | 0 | 719 | 12.60 ns | 3315 | `q_data` (the fetch queue) | 904 042 |
| | **after** | 13 653 | 5704 | 6 | 72 | 706 | **10.85 ns** | 2 | `m_result` (X's result) | 939 072 |
| default (every feature off) | before | 11 132 | 5005 | 2 | 0 | 699 | 9.93 ns | 0 | (`dt_sel`, 9.93) | 775 982 |
| | **after** | 11 824 | 5020 | 2 | 0 | 686 | **9.50 ns** | 0 | (`m_canon_r`, 9.50) | 803 074 |

Every bitstream in the table decodes back through the database with **0
bits unexplained and 0 tiles with no segbits**, and the arcs its bits
select are exactly the ones the router chose and the block RAM ties added.
**The default build meets 10 ns with 0.50 ns to spare; none of the three
feature builds does**, though each is now within 0.17 to 0.85 ns of it,
from 0.93 to 2.60 before. **Nothing was loaded into a part**; Vivado's timer was not run.

What changed, each routed and the next latest path read from the endpoint
report before the next was chosen:

- **The caches compare their tags in the clock a request is taken.** The
  tag arrays were block RAM read on the request's address, so the compare
  came after the RAM's clock-to-out in LOOK and went on through `c_ready`
  into the pipeline: every late path of the cached build. The tags are now
  distributed RAM read asynchronously on the live address, compared in
  IDLE, and the hit registered (`r_hit`); the answer comes in the same
  clock, because nothing the old compare read can change between the two
  (`rv64imac_cache.v`'s header says why). 12.60 → 10.27 ns in one step.
  Block RAM 10 → 6, 72 RAM64M. And with the tags read on M's address, M's
  `m_result[11:3]` fed those RAMs as well as X's forwarding, and the
  placer put those bits near the RAMs (11.55 ns at worst, X's result
  crossing the die into its register). *A kept copy of the index for the
  cache alone (`cd_idx`) was tried and reverted: the copy was pulled to
  the RAMs the same way and became the latest endpoint itself, 11.72 ns.*
- **PMP's shared matcher takes its inputs from registers.** Out of
  `m_valid`, the selection took 5.3 ns (M's physical address out of the
  data TLB among it) and the matcher 6. The selected address, access and
  privilege are registered and the matcher answers a clock later; an
  access that is not translated has its physical address in X already
  (`x_addr`), and the matcher takes it there, so that access is checked in
  its first clock in M as before. 11.77 → 10.34 ns, the matcher off the
  list and two endpoints late, both X's.
- **The trigger's address match** is made on rs1 and the immediate
  (`sum_eq`: a + b == c without the carry chain), not on `x_addr`.
- **X's operand choices are registers** (`x_z1_r`, `x_fm1_r`, `x_fw1_r`
  and rs2's), loaded on the edge that loads X, M and W from what they are
  loaded with; M's is ANDed with `m_valid` where it is used, so that
  whether X moves, which comes late, is not in front of it. *Loaded with
  `x_go` in its first version, the registers were on the triggers build's
  list themselves (10.40 ns) and cost 681 generic LUT6 rather than 203.*
- **A fetch walk's fault** reaches the queue a clock after the walk ends
  in it (`wk_fq`, `wk_afq`): with the D-cache built, the PTE out of its
  data RAM went through the walker's checks into the queue.
- **The data TLB is looked up on rs1 and the offset**, not on their sum:
  an access's page number is rs1's plus all ones or all zeros plus the
  carry out of the low twelve bits, and `rv64imac_tlb`'s `SUMVPN` lookup
  finds whether a tag equals that sum bit by bit, the carry into each
  field's first bit an AND or OR of rs1's bits below.

Tried and not kept: **the register file in distributed RAM**
(`ram_style = "distributed"`), so that X's operands start from a
flip-flop rather than block RAM's 2.26 ns clock-to-out. The default build
came out at 10.16 ns against 9.93, its latest path then starting at the
forwarding comparison and the file's own read landing at 9.5 ns; the PMP
build's route did not converge (three nodes oversubscribed after 100
passes) and was stopped. **Registering the four interrupt lines**, so
that a line is not in front of whether M traps (the triggers build's
11.00 ns path into `q_data` began at `irq_external`): the compiled corpus
pins the instruction an interrupt raised by a store to the bench's device
is taken on, and with the lines a clock late it was taken on the next
(`full_af_1`, record 1863). That is a change of behaviour, not of
timing, and was backed out.

**What it costs, in clocks.** Nothing but a translated access, a
walker's PTE read or A/D write, a doubleword in a page a PMP region
boundary crosses, and a fetch page fault. `clocks_per_program`,
`clocks_per_program_under_sv39` and `cache_clocks_per_program` print the
same tables as master's RTL to the clock, and so does
`clocks_per_program_with_pmp` in M, Bare; in S through Sv39 with one NAPOT
region:

| Program | S, Sv39 + PMP |
|---|---|
| crc | 46 403 → 47 765 (+2.9 %) |
| sort | 63 246 → 73 881 (+16.8 %) |
| divide | 159 495 → 162 761 (+2.0 %) |
| kernels | 66 938 → 79 843 (+19.3 %) |

so a PMP build running translated code pays about a clock per load or
store, which the clock it buys does not repay at the loads-heavy end.
**What would**: the physical page's PMP decision kept beside the data TLB
entry, made when the entry is filled (as `pmp_page` makes it for the
fetch), so that only a page a region boundary crosses waits for the
matcher. It was not done. *Done in the third pass, below, where a
translated access through an entry that keeps its decision waits for no
check at all.*

Checked on the result: every suite of the core (`tests/ip_rv64imac*.rs`,
`rv64imac_model.rs`, `rv64imac_spike.rs`) and `rv64_soc`. New checks:
`pmp.S` 23, a translated load through a mapping whose virtual address no
region matches and whose physical address one allows; `sv39.S` 74 to 76,
a load whose offset carries into the next page, borrows from the page
before, and carries across a megapage boundary, each with the page rs1 is
in already in the TLB and mapped elsewhere (before them no program made a
lookup whose sum carried into the page number, where a wrong lookup is
only a walk); `trig.S` 18 to 20, an address trigger reached through
offsets that carry, and missed by a doubleword. Each new register path
has a planted fault that its program catches: the cache's registered hit
never taken (seen only as more memory reads), compared on the address
before, or without the valid bit; each PMP client's check taken before
the matcher has its address, the fetch taking the matcher while X has it,
a translated access's address taken in X; forwarding from M or W missing
the instruction D moves into X, an instruction waiting in X losing M's
forward, M's forward taken once M has emptied, x0 decided on the
instruction before; a fetch walk's page fault dropped and its access
fault pushed as a page fault; the data TLB dropping the low carry, taking
a negative offset as positive, carrying into a megapage's index from the
tag's bits; the D-cache's index copy never loaded; and the trigger's
`sum_eq` without carries or with them from the wrong bit. Not caught, and
resting on the argument in `rv64imac.v` alone: X's address taken on an
edge M held the matcher (M leaves unchecked only by trapping, which
flushes X), a fetch walk's fault kept across a redirect in the clock the
walk ends (no program puts a redirect there), and the fetch going on in
the clock that fault is pushed (it walks the same page again behind the
fault D traps on, and nothing it does retires).

**What is left**, read from the endpoint reports: the latest paths are
no longer the features' own but the core's, which the default build
routes at 9.3 to 9.5 ns, stretched across a die that holds more. PMP, 0.22
ns, 11 endpoints: the trap vector's adder (`trap_base_m`) into `q_pc`
through a 2.65 ns net, then whether D moves (out of `mie_ss` through
WFI's wake, M's decision and `d_go`) into the operand-choice registers,
10.0 to 10.12. Triggers and debug, 0.17 ns, 3 endpoints: X's result out
of the register file's block RAM (2.25 ns of clock-to-out before the
first table) into `m_result`, `m_misp` and `m_npc`. The caches, 0.85 ns, 2
endpoints: `m_result[5]`, the D-cache's set index, which the placer puts
beside the 72 tag RAMs it addresses, so that X's result reaches it through
a 2.16 ns net. *How much of each is placement: the cached build routed at
10.27, 10.88, 11.55 and 10.85 ns on four versions whose differences lay
elsewhere, and the same path led each.* What would take them, none of it
tried: the D-cache's tags read on an index known a clock earlier (the
page offset is `x_addr`'s, in X), so that no register X writes drives
them; X's operands read out of the register file a clock earlier, into
the block RAM's own output register; the trap vector chosen a clock
ahead, as the masks are.

**The feature builds, a third pass (2026-12-12).** First the clocks the
second pass cost a PMP build's translated accesses, then the clock.

**Each data TLB entry keeps its PMP decision.** A translated access
waited two clocks in M for the shared matcher (its physical page is known
only there). Now each entry of the data TLB keeps PMP's decision for the
whole physical range it maps (`dp_v`, `dp_r`, `dp_w` in `rv64imac.v`):
whether one decision holds for every byte of the range, and whether it
allows a load and a store. A translated access is below M, where PMP's
decision does not depend on whether it is S or U, so the entry's decision
is the access's. The decisions are taken in X for every entry and
registered, as the permissions are (`dt_pmv`, `dt_pmd`), and M selects
the entry's with `dt_sel`: such an access is checked in its first clock
in M. An entry with no decision, or one a region boundary crosses, goes to
the matcher as before.

The decision is found after a walk fills the entry, by a scanner that
reads one region a clock, lowest first, until the first that touches the
range: `pmp_page`'s rule, for a range of 1, 16, 512 or 262 144 pages (a
page, a Svnapot leaf, a megapage, a gigapage), where "touches" may say
yes for a region that does not, which only leaves the entry without a
decision. A region a clock rather than all sixteen at once, because a
walk is rare and a third set of sixteen comparators is not (*a third
matcher, the second pass found, congested the route for hours*); until the
scan ends, at most seventeen clocks (each region is read into registers a
clock before it is compared, below), the entry has no decision. A new fill
restarts the scan on its own entry and clears that entry's decision; M,
whose walk filled an entry, takes no decision for it; and **a PMP CSR
write forgets every decision**, on the edge it lands on the registers, and
abandons a scan. The Privileged spec ("Physical Memory Protection
and Paging") lets a hart cache PMP decisions with its translations and
asks software for an SFENCE.VMA after a PMP write; this one needs none,
so a program that leaves it out sees the write at once, as the
combinational check made it. What it does not do: find decisions again
after a PMP write (the entries stay without one until they are filled
again, as the SFENCE.VMA software sends flushes them anyway), and the
same for the fetch's TLB, whose page check (`pmp_page`, registered a clock
ahead) already costs a clock only when the fetch changes page.

`clocks_per_program_with_pmp`, in S through Sv39 with one NAPOT region,
master's RTL before the second pass, after it, and now:

| Program | before the second pass | after it | **now** |
|---|---|---|---|
| crc | 46 403 | 47 765 | **45 060** (−2.9 % on the first) |
| sort | 63 246 | 73 881 | **53 188** (−15.9 %) |
| divide | 159 495 | 162 761 | **156 353** (−2.0 %) |
| kernels | 66 938 | 79 843 | **54 315** (−18.9 %) |

Below even the first column, which paid a clock per access: a
translated access through an entry with a decision now pays none, where
an untranslated one still pays the one the matcher takes (so in this
build the translated programs run in fewer clocks than the same programs
in M, Bare: 46 858, 62 046, 163 365 and 66 623, unchanged).
`clocks_per_program`, `clocks_per_program_under_sv39` and
`cache_clocks_per_program` print what they printed before, to the clock:
nothing here is built with `PMP_REGIONS = 0`.

`pmp.S` gained checks 24 to 33 (above, in its table), and each new
register path a planted fault, all caught: a kept decision that never
denies (check 24), a store taking the load's answer (24), an access in M
using one (32, a load at 2 GiB in M after S's loads left an entry there
denying everything; a hang), a PMP write leaving the decisions (31; a
hang), an entry a
fill writes keeping the page before's (30), M taking the entry its walk
filled as keeping a decision that allows (27) or one that denies (29), and
the scan taking a NAPOT region as covering a range it is inside (28) or a
page it is smaller than (a hang), a superpage as its first page (28), a
TOR region whose top is the range's start as covering it (a hang), or a
range no region touches as allowed (29). A hang is an access that should
pass faulting and its handler returning into a loop, which the bench
reports by where it stopped. Not planted, because no program
arranges them: a scan carried across a PMP write, which needs a walk to
fill the data TLB within seventeen clocks before the write commits, and the
`~pw_v` in `dt_pmv_x`, which only matters to an access in X on the edge a
write lands, and the write's refetch has emptied X by then. Writing check
32 found a fault in the first version of this: the denial vector was not
gated by whether the access is translated, and M's load at 2 GiB faulted.

**Then the clock.** Each build was routed on the flow as it is at this
branch's base (`627906f4`'s sources, which since the second pass place
with one walk whose macros displace, and route with a lookahead), first
on that commit's RTL (before) and then on this branch's (after), the same
harness, XC7A100T-FGG484 grade 2, timing-driven, the seedless default
placer, and the PMP build in `--region 43,26,147,187`. Counts are from
the structural netlist the flow wrote, the estimate, endpoints and bits
from its log and endpoint report.

| Build | | LUT6 | Flip-flops | RAMB36E1 | RAM64M | CARRY4 | Routed estimate | Late endpoints | Latest endpoint | Bits set (all decode) |
|---|---|---|---|---|---|---|---|---|---|---|
| `PMP_REGIONS=16 EXT_SSTC=1` | before | 16 508 | 7147 | 2 | 0 | 1140 | 11.35 ns | 425 | `q_cnt` (the fetch queue) | 1 117 604 |
| | **after** | 17 847 | 7370 | 2 | 0 | 1153 | **9.98 ns** | 0 | (`m_result`, 9.98) | 1 210 334 |
| `TRIGGERS=2 DEBUG=1` | before | 16 257 | 5991 | 2 | 0 | 758 | 10.65 ns | 26 | `m_result` (X's result) | 1 115 758 |
| | after | 16 023 | 5991 | 2 | 0 | 758 | 10.62 ns | 27 | `x_z1_r` (an operand choice) | 1 109 836 |
| `ICACHE=1 DCACHE=1` | before | 13 653 | 5704 | 6 | 72 | 706 | 9.88 ns | 0 | (`m_result`, 9.88) | 941 646 |
| | after | 13 672 | 5705 | 6 | 72 | 706 | 10.12 ns | 1 | 1ST | 943 808 |
| default (every feature off) | before | 11 824 | 5020 | 2 | 0 | 686 | 10.00 ns | 1 | `x_fm2_r` | 803 094 |
| | **after** | 11 825 | 5021 | 2 | 0 | 686 | **9.75 ns** | 0 | (`f_pc`'s enable, 9.75) | 804 374 |

Every bitstream in the table decodes back through the database with **0
bits unexplained and 0 tiles with no segbits**, and the arcs its bits
select are exactly the ones the router chose and the block RAM ties added.
**Nothing was loaded into a part**; Vivado's timer was not run. The
"before" rows are the second pass's "after" RTL measured again, because
the flow moved beneath it: the default build, the same netlist to the
table (11 824 LUT6), routed at 10.00 ns here and at 9.50 there, the PMP
build at 11.35 against 10.22, the triggers build at 10.65 against 10.17,
and the cached build at 9.88 against 10.85. *So a figure here moves by
half a nanosecond and more with placement alone, in both directions, and
the table is two samples, not a measurement of each change.*

**The PMP build meets 10 ns (11.35 → 9.98) and the default still does
(10.00 → 9.75); the triggers build does not (10.62), and the cached build
misses it by 0.12 ns, where the starting RTL made it with 0.12 to
spare.** What changed, each routed and the next latest path read from the
endpoint report:

- **The PMP scanner reads each region a clock before comparing it.** Its
  first version, one region read and compared in the same clock, was
  itself the PMP build's latest path (10.50 ns into `dp_v`: the selection
  of one of sixteen `pmpaddr` in front of the comparison with the range).
  The region is now read into registers (`ps_ai`, `ps_mk`, `ps_cfg`) a
  clock ahead; a scan takes a clock more, which no clock table shows.
  `pmp.S` check 33 and a planted fault (a region compared before it is
  read) cover it.
- **WFI wakes from a registered pending-and-enabled bit** (`wfi_wake`).
  The pending lines and the selection through `mie` stood in front of
  whether M is done (the cached build's path from `mip_st` into `f_pc`'s
  enable, the PMP build's from `mie_ss` through D's decision). WFI now
  completes a clock after an interrupt becomes pending rather than in that
  clock, which the spec allows; which instruction an interrupt is taken
  on is `m_irq`'s, which does not read it, and every suite agrees record
  for record. A planted fault (the registered wake kept once set) is
  caught, and the old one moved onto the comparison it registers.
- **The shift amount is chosen apart from `x_b`**, rs2's for OP and OP-32
  and the immediate's otherwise: the shifter reads the amount at every
  level of the barrel, and the placer pulled `x_b`'s low bits towards it
  and away from the adder, on the cached and triggers builds' latest
  paths (x_b[1] and x_b[3], 1.3 to 1.8 ns each way).

Tried and not kept, each measured: **the trap vector added before M
decides** (the cause into the base's low four bits, the carry choosing
the upper bits or those plus one, `m_irq` choosing after the sums), the
second pass's PMP path. The PMP build routed at 9.49 ns with it, its
latest path elsewhere; but it cost the default build 241 LUT6 and took it
to 10.40 ns (9.75 without), through paths that do not pass the vector,
and the default build must stay under 10 ns. It was reverted; `irq.S`
keeps the checks it was given (27, 28: a vectored `stvec` and `mtvec`
whose every vector carries out of the base's low four bits, which no
program reached before), their planted faults moved into the adder.
**The D-cache's tags in block RAM, read a clock ahead** on X's address
and on the live one (so that `m_result`'s index bits no longer drive the
read address of 72 RAM64M, the second pass's cached path): in two pairs
of cached builds differing only in it, 9.88 without and 10.30 with on the
starting RTL, 10.12 without and 10.68 with on the later RTL, the latest
path the core's own each time and four block RAMs more. It was reverted
whole. *What the cached build shows instead is that its index path was
one placement's: on this flow the starting RTL routed it at 9.88 ns.*

**What it costs, in clocks.** Nothing beyond the first part's: every
clock table (`clocks_per_program`, `clocks_per_program_under_sv39`,
`clocks_per_program_with_pmp`, `cache_clocks_per_program`) prints what it
did after the kept PMP decisions, to the clock; a WFI waits a clock more
for its interrupt, which none of them runs.

Checked on the result: every suite of the core (`tests/ip_rv64imac*.rs`,
`rv64imac_model.rs`, `rv64imac_spike.rs`), `rv64_soc`,
`a_long_random_run_agrees_with_the_model` (300 programs, 2 753 828
records, 0 disagree), and `ip_library` with the footprint table
refreshed (`rv64imac`'s rows only: 312 flip-flops, the registered wake).

**What is left**, read from the endpoint reports. Triggers and debug,
0.62 ns, 27 endpoints: X's result and the operand choices, out of the
register file's block RAM (2.2 ns of clock-to-out) through the
forwarding choice and then nets of 1.2 to 1.8 ns between single tables,
the X datapath spread across the die; the cached build, 0.12 ns, one
endpoint: `f_pc`'s enable, out of `priv` through seven tables joined by
nets of 0.6 to 1.6 ns. The default and PMP builds' latest paths are the
same core paths with less spread. What would take them, not tried: X's operands read out of the register file a clock
earlier, into the block RAM's own output register, which needs D's
source registers a clock before D has its instruction (D decodes the
queue head combinationally, so they would come from the queue's next
contents); and the operand and result multiplexers replicated per reader,
so that no one copy is pulled between the shifter, the adder and the
multiplier. *The second was done in the fourth pass, below, as the
register file's read chosen last and an amount of its own for each
shifter, and X's result came off the triggers build's list; what was
then left there is M's decision, not the datapath.*

**The feature builds, a fourth pass (2026-12-12 and 13).** The placer and
router had changed again, so master's RTL (`fdddfee3`) was routed first,
on the flow as it is at that commit, and each figure below is several
placements of one netlist rather than one: the seedless default, and
`--place-refine both --place-seed 1`, `2` and `3`. The same harness,
XC7A100T-FGG484 grade 2, timing-driven, the PMP build in `--region
43,26,147,187`. Counts are from the structural netlist the flow wrote,
the estimates, endpoints and bits from its log and endpoint report.

| Build | | LUT6 | Flip-flops | seedless | seed 1 | seed 2 | seed 3 | mean |
|---|---|---|---|---|---|---|---|---|
| `TRIGGERS=2 DEBUG=1` | before | 16 023 | 5991 | 10.52 | 10.60 | 10.51 | 10.35 | 10.50 |
| | after | 15 129 | 5973 | 10.12 | 10.12 | 10.67 | 10.58 | 10.37 |
| `ICACHE=1 DCACHE=1` | before | 13 672 | 5705 | 10.15 | 11.03 | 11.41 | 9.66 | 10.56 |
| | **after** | 12 086 | 5694 | **9.23** | **9.58** | **9.84** | **9.53** | **9.55** |
| `PMP_REGIONS=16 EXT_SSTC=1` | before | 17 847 | 7370 | 10.20 | 9.77 | 10.38 | — | 10.12 |
| | after | 16 425 | 7352 | 10.30 | 10.35 | 10.16 | — | 10.27 |
| default (every feature off) | before | 11 825 | 5021 | 9.52 | — | — | — | — |
| | **after** | 10 468 | 5001 | **8.94** | **9.18** | **9.13** | — | **9.08** |

(ns, the routed estimate against the 10 ns asked.) Every bitstream
decodes back through the database with **0 bits unexplained and 0 tiles
with no segbits**, and the arcs its bits select are exactly the ones the
router chose and the block RAM ties added, but one: the PMP build's
seed 1 "after" stopped before its bitstream with the flow's own error (a
flip-flop's data tie to zero that no free ground wire reached within two
pips, `X133Y101/CLBLM_M_CX`), so its 10.35 is the routed estimate alone;
the same error stopped one placement of an intermediate triggers build.
The "after" rows of the triggers, cached and default builds are the RTL
before the last commit here (the walker reading the fetch's copy of D's
redirect, below), which touches one register's enable; that commit was
made for the PMP build and only that build was routed again on it (it
was 10.63, 10.45 and 10.33 before it). **Nothing was loaded into a
part**; Vivado's timer was not run.

**The cached build now meets 10 ns on every placement routed (9.23 to
9.84 ns, from 9.66 to 11.41), and the default build gained about half a
nanosecond. The triggers build does not (10.12 to 10.67, from 10.35 to
10.60), nor does the PMP build, which on this flow did not before either
(9.77 to 10.38 on master's RTL; the 9.98 of the third pass was one
placement on the flow before) and is 0.15 ns worse on the mean here.**

What changed, each routed and the next latest path read from the
endpoint report:

- **A CSR access's legality is decided in X** and registered into M as
  one flag (`m_csr_bad`), replacing the six decode registers it was made
  from. Decided in M, the privilege and the enables stood in front of the
  decision that M traps: the cached build's path out of `priv` into
  `f_pc`'s enable. Nothing it reads changes between X and M without
  flushing X: `priv` and debug mode change only with a redirect, and each
  enable is written only from a privilege above every one it gates, so an
  xRET separates a write from any access it affects.
- **The D-cache's set index comes from a copy loaded off rs1 plus the
  offset** (`cd_idx`, from `x_lo12`, the data TLB's low adder): `m_result`'s
  index bits, which drive the read addresses of the 72 tag RAMs, were
  pulled beside them (the cached build's 11.03 and 11.41 ns, into
  `m_result[5]`). The second pass's copy loaded from `x_result` was as
  late as X's result; this one has a short adder in front of it.
- **X's operands choose the register file's read last.** Every other
  source is a flip-flop, so the choice among them (`x_o1`, `x_o2`) and
  whether the file's read is taken (`x_rf1`, `x_rf2`) are made during the
  block RAM's 2.2 ns of clock-to-out, and one table of three inputs
  stands between the RAM and each reader, where the chain had been mapped
  as two with the RAM's bit entering the first. `keep`, so the cover does
  not fold them back.
- **The shifters are three levels of four-way choices**, two bits of the
  amount each, and each shifter has an amount of its own chosen the same
  way (`x_shl_rf`, `x_shl_o` and the right shifter's). Written as `>>>` and
  `<<` they were six levels of two-way choices of three inputs each, and
  one amount drove all 128 selects: the triggers build's latest path, out
  of rs2's RAM through the amount into `m_result`. With these two, X's
  result came off the triggers build's late list on every placement but
  one.
- **The fast multiplier's stages load on the state alone.** `r_pp`,
  `r_row` and `product` were loaded behind `clear` (X moving or the
  pipeline flushing), whose 1072 enables by the DSP columns were then the
  triggers build's latest endpoints. Each is read only in the state after
  the one that loads it, and a multiplication passes through all three
  before `done`.
- **The fetch takes a copy of whether D moves** (`d_go_f`, kept apart
  from `d_go`), and the walker's `wk_stale` reads its redirect. `d_go` fed
  X's registers and the register file's read as well as the queue and D's
  redirect, the two sides far apart, and once the datapath was off the
  list the placer put it by X and the fetch's enables paid two crossings:
  the triggers build at 11.47, 10.54 and 11.21 ns (seedless, seeds 1 and
  2) before it, 10.12 to 10.67 on four placements after. The copy leaves out M's flush: in a clock M or the
  debugger flushes, `redirect` is theirs and the queue is emptied, so the
  fetch does not read it; and a fetch walk never starts in a clock M
  redirects, so `wk_stale` reads exactly what it did.

Tried and not kept, each measured: **X's operand choices comparing both
candidates before `d_go`** (the third pass's `x_z1_r` path): with `d_go`
choosing last at registers by X's datapath, it pulled X's move decision
down to them, and the triggers build went to 11.27, 11.16, 11.56 and
11.02 ns (12.11 on the CSR change alone plus it; 10.67 seedless with only
it reverted). **The fetch's own copy of whether X moves too** (`x_go_f`):
M's decision was then pulled up to the fetch and X's side paid the
crossing instead (`m_ir`, `byp1`, `byp2`, the operand choices): 11.08,
10.97, 10.01 and 11.23 against 10.12, 10.12, 10.67 and 10.58 without. Both
were reverted.

**What it costs, in clocks.** Nothing. `clocks_per_program`,
`clocks_per_program_under_sv39`, `clocks_per_program_with_pmp` and
`cache_clocks_per_program` print the tables above to the clock, and the
300-program random run retires the same 2 753 828 records.

Checked on the result: every suite of the core (`tests/ip_rv64imac*.rs`,
`rv64imac_model.rs`, `rv64imac_spike.rs`), `rv64_soc`,
`a_long_random_run_agrees_with_the_model` (300 programs, 2 753 828
records, 0 disagree), and `ip_library` with the footprint table refreshed
(`rv64imac`'s rows only: 308 flip-flops, generic LUT6 11 633 → 12 220).
Planted faults, each caught: a CSR access's illegality kept for the
accesses after it (sv39 suite; the Sstc gating fault moved onto the X
side's term); the cache index copy never loaded (the cached I suite fails,
`a_dcache_index_copy_that_never_loads_fails_i`); the file's read taken
over the bypass; each shifter's immediate amount taken from rs2, and a
register shift taking the forward when the amount is the file's; each
multiplier stage loaded a state late or early; and the fetch's copy of
whether D moves missing X moving on. Not caught, and so resting on the
argument in `rv64imac.v` alone: a fetch walk begun beside D's redirect
left not stale (it matters only to a walk that faults after D predicted
away from it, which no program arranges; tried in the main corpus and the
sv39 suite).

**What is left**, read from the endpoint reports. The triggers and PMP
builds' latest paths are no longer X's datapath but M's decision, read
on both sides of the die: out of `m_valid` through the interrupt gating
and the trap to `x_go` and `d_go`, then to the fetch's enables (`f_pc`,
`q_data`), the walker, or X's own registers (`x_z1_r`, `x_fm2_r`,
`byp2`), whichever side the placer leaves it away from, through nets of
1.2 to 2.5 ns. Splitting its readers moved the crossing rather than
removing it (above). What would take it, not tried: fewer tables between
`m_valid` and `x_go` (five, one of them a two-input OR of the trap's
halves), for instance the interrupt's gating by `m_busy`, `m_md` and
debug mode registered a clock ahead. On the triggers build one placement
in four still ends at X's shifter (10.12, three endpoints). *Done in the
fifth pass, below, as the whole decision read from flip-flops but the
four lines; the triggers build then met 10 ns on every placement routed
on that pass's flow, and missed by 0.04 ns on the next one's seedless
placement.*

**The feature builds, a fifth pass (2026-12-14 to 19).** The flow had
moved again under the fourth pass's figures, so master's RTL
(`b5ed6668`) was routed again first, on the flow as it is at that commit,
and then this branch's, on the same flow: the same harness,
XC7A100T-FGG484 grade 2, timing-driven, the PMP build in `--region
43,26,147,187`, at the seedless default and `--place-refine both
--place-seed 1`, `2` and `3` (the fourth pass's placements; master's RTL
was not routed at seed 3, nor the default build past the seedless
placement). Counts are from the structural netlist the flow wrote, the
estimates and bits from its log and endpoint report.

| Build | | LUT6 | Flip-flops | seedless | seed 1 | seed 2 | seed 3 | mean |
|---|---|---|---|---|---|---|---|---|
| `TRIGGERS=2 DEBUG=1` | before | 15 263 | 5973 | 10.78 | 10.65 | 10.79 | — | 10.74 |
| | **after** | 14 856 | 5975 | **10.00** | **9.75** | **9.60** | **9.91** | **9.82** |
| `PMP_REGIONS=16 EXT_SSTC=1` | before | 16 526 | 7352 | 9.90 | 9.88 | 9.98 | — | 9.92 |
| | after | 16 497 | 7353 | **9.90** | 10.00 | **9.88** | **9.49** | **9.82** |
| `ICACHE=1 DCACHE=1` | before | 12 225 | 5694 | 10.26 | 9.78 | 10.02 | — | 10.02 |
| | **after** | 12 205 | 5694 | **9.65** | **9.94** | **9.91** | 10.12 | **9.91** |
| default (every feature off) | before | 10 536 | 5001 | 9.19 | — | — | — | — |
| | **after** | 10 408 | 5002 | **8.80** | **8.92** | **8.93** | — | **8.88** |

(ns, the routed estimate against the 10 ns asked; to two places, so two
of the 10.00 are not the same: the triggers build's seedless placement is
9.998, with no endpoint late and no warning, and the PMP build's seed 1 is
10.002, one endpoint late, `m_npc`.) Every one of the 48 bitstreams this
pass routed, the table's and the intermediate ones below, decodes back
through the database with **0 bits unexplained and 0 tiles with no
segbits**, and the arcs its bits select are exactly the ones the router
chose and the block RAM ties added. None stopped on the flow's own error
the fourth pass met (a flip-flop's data tie to zero that no free ground
wire reached): each log reports 0 flip-flop data inputs tied to zero,
and no build stopped before its bitstream, so 27f830b8 (every constant
pin's wires decided before routing) holds here. **Nothing was loaded
into a part**; Vivado's timer was not run.

**The triggers build meets 10 ns on every placement routed (9.60 to
10.00, from 10.65 to 10.79). So does the PMP build but for one placement
by 2 ps (9.49 to 10.00); on this flow master's RTL nearly met it too
(9.88 to 9.98, where the fourth pass's flow gave 10.16 to 10.35). The
cached build meets it on three placements of four (9.65 to 10.12, from
9.78 to 10.26), and the default build gained about 0.3 ns.** The
fourth pass's own figures (9.08 ns default, 9.55 cached, means) were
measured on an older flow: on this one master's RTL routes the default
build at 9.19 and the cached one at 9.78 to 10.26, so the comparison
that holds is the table's, before and after on one flow.

**Then the flow moved again** (master at `85877e4b`, 138 commits on,
placement and routing among them), and the branch was rebased onto it
and routed once more at the seedless default only, on the flow as it is
there: the triggers build at 10.04 ns (master's RTL: 10.95), the PMP
build at 9.91 (9.79), the cached build at 9.70, and the default build at
8.93; each decodes as above, and none met the ground-tie error. So on
that flow the triggers build misses by 0.04 ns on its seedless placement,
one endpoint (`byp1`'s enable, out of `q_data` through D's decode and
`d_rs1`, which `d_legal` gates, to the bypass register by X), where the
table's flow gave 9.998; the several placements above were not routed
again there. *Both taken in the sixth pass, below: that endpoint
at 8.37 ns, and every build under 10 on four placements.*

What changed, each routed and the next latest path read from the
endpoint report:

- **M's decision reads flip-flops.** Every exception but the access's
  own faults (`x_exc`, an illegal CSR access, xRET, WFI and SFENCE.VMA
  below their privilege, ECALL, EBREAK) is decided in X and registered
  into M as one flag (`m_xbad`), as `m_csr_bad` was in the fourth pass
  and for the same reason: what it reads (the decode, `priv`, debug mode,
  dcsr's ebreak bits, TSR, TW and TVM) changes between X and M only with
  a redirect or a serialising write, both of which flush X. A trigger's
  breakpoint is the matcher's register `bp_q` there, without `~m_irq`
  (an interrupt traps in that clock anyway). The software-pending bits
  and Sstc's STIP are taken against the masks a clock ahead as one bit
  (`irq_ss_r`), from the inputs of the registers they were read from
  (`irq_soft_d`, `stip_d`, `irq_mask_a_d`), so that only the four lines
  are live; it equals the old term in every clock but the one after a
  `menvcfg` write, which refetches, so no instruction is in M then. With
  DEBUG, debug entry's trigger term reads `dbg_q` and `irq_any` (where
  entry can happen, that is `m_irq`), the program buffer's fault reads
  the exception without `~m_irq` (`dexec_r` is set only in debug mode,
  where no interrupt is taken), and `m_flush` leaves out `m_redirect`'s
  `~dbg_defer`, which the debug redirect covers. The triggers build's
  latest path had been six tables from `m_valid` to `x_go` (the
  interrupt's gating, two; `trig_bp`'s `~m_irq`; the exceptions' OR; the
  redirect; `x_go`), 10.78 ns seedless; with this alone it routed at 9.49
  to 9.83 on three placements, X's result and `f_pc`'s enable latest.
- **X's forward-from-M flags leave out X's exception.** `x_fm1_r` and
  `x_fm2_r` were gated by `~x_exc`, which put the misaligned-address
  check, out of X's adder, in front of them: the PMP build's one late
  endpoint once M's decision was off its list (10.07 ns seedless). An
  instruction carrying an exception into M traps in its first clock there
  and flushes X in that clock, and the flags are read only with
  `m_valid`, so nothing forwarded from it is used. The PMP build then
  routed at 9.84, 9.60, 9.82 and 9.89.
- **D's prediction takes its own legality term.** `d_pred` read
  `d_legal`, which has about 180 readers in X's registers and the
  register file's read addresses, and the placer put it by them: the
  cached build's latest path went from `q_data` through D's decode,
  across to X for that one table and back to `f_pc`'s enable (10.26 ns on
  master's RTL seedless, and 10.89, 10.11 and 11.00 with the first two
  changes, every late endpoint on that path). `d_legal`'s JAL and branch
  terms are now the prediction's own (`d_pred_ok`), the same function
  since the opcodes are exclusive: 9.16 and 9.86 on the first two
  placements.
- **JALR's target comes from X's address adder.** It was taken from
  `x_sum`, the adder with rs2-or-immediate and the subtraction in front of
  it; it is rs1 plus the immediate, which `x_addr` makes without either,
  and for JALR the two are the same value. With the prediction's change
  the PMP build had routed at 10.28 seedless, 37 of its 40 late endpoints
  `m_npc` out of the register file through `x_sum`; with this, 9.90.

Tried and not kept: **the four interrupt lines registered on the way
in**, which would have made the whole interrupt decision a flip-flop
(`irq_any` made a clock ahead from the lines themselves). The Privileged
spec allows it (a line seen a clock later is a line raised a clock
later), but the model's contract and the corpus take a line a program
raises with a store on the instruction after the store, and
`full_irq_1` then disagreed at record 269. It was not routed; the lines
stay live, and only what is not a line is made ahead.

*So a figure here still moves by 0.3 to 0.6 ns with placement alone:
the prediction's change, which touches nothing the PMP build's paths
pass through, took that build from 9.84 to 10.28 on the seedless
placement before the JALR change brought it back, and the cached build
from 9.16 to 9.65 after it.*

**What it costs, in clocks.** Nothing, and no behaviour changes: each
rewrite is the same function in every clock an instruction is in M or
X (the one exception, `irq_ss_r` after a `menvcfg` write, is a clock in
which M is empty), so every interrupt is taken on the same instruction
and trap priority is untouched (the cause is still made from the
separate terms, in the old order; only whether M traps reads the new
flag). `clocks_per_program`, `clocks_per_program_under_sv39`,
`clocks_per_program_with_pmp` and `cache_clocks_per_program` print what
master's RTL prints, line for line (both run, the output compared), and
the 300-program random run retires the same 2 753 828 records, 0
disagreeing.

Checked on the result, after rebasing onto master: every suite of the
core (`tests/ip_rv64imac*.rs`, `rv64imac_model.rs`, `rv64imac_spike.rs`),
`rv64_soc`, `a_long_random_run_agrees_with_the_model`, and `ip_library`
with the footprint table refreshed (`rv64imac`'s rows only: 309
flip-flops, `m_xbad`; generic LUT6 12 220 → 12 455). Planted faults
whose text moved were moved onto the decision, each caught: TSR ignored,
WFI legal in U, a CSR access's illegality kept for the accesses after it
(now on `m_xbad`: kept on `m_csr_bad`, which makes only the cause, no
program noticed it), a dcsr-selected EBREAK not entering debug (on
`x_ebk_dbg`), a trigger never firing a breakpoint (on `trig_bp_q`), and
the instruction behind a mispredicted transfer kept (on the new
`m_flush`). New ones, each caught: MRET below M legal, TVM ignored by
SFENCE.VMA, ECALL and EBREAK not exceptions, a software-pending
interrupt never taken and the Sstc timer never taken (both on
`irq_ss_r`), a trigger with action 1 never entering debug mode (on debug
entry's own term), and JALR's target taken without rs1. Not planted,
because no suite could see it: the prediction's legality (a prediction
is a fetch hint; a wrong one costs clocks and changes nothing compared),
`irq_ss_r` reading the masks a clock late (every write that changes them
refetches, and the refetch is longer than a clock), and the
forward-from-M flags without `~x_exc` (the argument above).

**What is left**, read from the endpoint reports. No single path: the
latest endpoints are now X's result out of the register file's block RAM
(`m_result`, `byp1`), `m_npc`, the shared PMP matcher (`s_a_r` into
`m_pmp_r`, through 2 to 2.5 ns nets in the PMP build's region), and on
the cached build's worst placement X's result again, each within
0.15 ns of 10 and none on M's decision. What would take the next margin
is the fourth pass's untried idea, X's operands read out of the register
file a clock earlier into the block RAM's own output register.

**The feature builds, a sixth pass (2026-12-19 to 20).** The fifth
pass's last paragraph left the triggers build 0.04 ns late on master's
flow, at one endpoint, and the several placements unrouted there. Both
are taken here: master's RTL (`6e663fce`) and this branch's, each routed
on the flow at that commit, the same harness, XC7A100T-FGG484 grade 2,
timing-driven, the PMP build in `--region 43,26,147,187`, at the
seedless default and `--place-refine both --place-seed 1`, `2` and `3`,
every build at every placement. Counts are from the structural netlist
the flow wrote, the estimates and bits from its log and endpoint report.

| Build | | LUT6 | Flip-flops | seedless | seed 1 | seed 2 | seed 3 | mean |
|---|---|---|---|---|---|---|---|---|
| `TRIGGERS=2 DEBUG=1` | before | 14 856 | 5975 | 10.04 | 9.76 | 9.64 | 9.89 | 9.84 |
| | **after** | 14 858 | 5975 | **9.94** | **9.61** | **9.50** | **9.56** | **9.65** |
| `PMP_REGIONS=16 EXT_SSTC=1` | before | 16 497 | 7353 | 9.91 | 10.01 | 9.94 | 9.61 | 9.87 |
| | after | 16 507 | 7353 | **9.88** | **9.99** | **9.70** | 9.77 | **9.84** |
| `ICACHE=1 DCACHE=1` | before | 12 205 | 5694 | 9.70 | 9.92 | 9.93 | 10.11 | 9.91 |
| | **after** | 12 207 | 5694 | **9.64** | 9.96 | **9.44** | **9.63** | **9.67** |
| default (every feature off) | before | 10 408 | 5002 | 8.93 | 9.16 | 8.91 | 8.99 | 9.00 |
| | **after** | 10 413 | 5002 | **8.65** | **8.72** | 9.15 | **8.74** | **8.82** |

(ns, the routed estimate against the 10 ns asked.) Every one of the 32
bitstreams decodes back through the database with **0 bits unexplained
and 0 tiles with no segbits**, and the arcs its bits select are exactly
the ones the router chose and the block RAM ties added; every build
wrote its bitstream, none stopping on the ground-tie error. **Nothing
was loaded into a part**; Vivado's timer was not run.

**Every build meets 10 ns on every placement routed** (the triggers
build 9.50 to 9.94, from 9.64 to 10.04; PMP 9.70 to 9.99, from 9.61 to
10.01; cached 9.44 to 9.96, from 9.70 to 10.11; default 8.65 to 9.15),
where master's RTL missed on three placements of sixteen, one in each
of three builds. The seedless figures before reproduce the fifth pass's last
paragraph exactly (10.04, 9.91, 9.70, 8.93), so the flow is the one it
measured.

What changed, one thing:

- **D's bypass compares the register fields as they stand.** `byp_d1`
  and `byp_d2`, the bypass's load condition when D moves, compared W's
  rd with `d_rs1` and `d_rs2`, which `d_legal` gates; `d_legal` has
  about 180 readers in X and the register file's read addresses, and the
  placer put it by them, so the bypass's enable went from `q_data`
  through D's decode, across to X for the legality and back. The
  comparison now takes `d_ir[19:15]` and `d_ir[24:20]` ungated. The
  latest endpoint on the two bypass registers, over the 16 builds, went
  from 8.61 to 10.04 ns to 7.68 to 8.93 (the triggers build's seedless
  10.04 to 8.37). Rather than the fifth pass's remedy for the
  prediction (a local copy of the legality, which would have copied the
  whole decode here, since every opcode's legality matters to a
  register read), the legality is left out, because nothing reads the
  bypass when it would have mattered: where the gated field is 0 and
  the raw one is not, the bypass may load, but X takes x0 for that
  operand. `x_z1_r` is `x_rs1 == 0` on every edge and comes first in
  `x_o1` and `x_rf1`; `x_rs1` stays 0 until D moves again, when the flag
  and the bypass are both loaded afresh; and `byp1` is read only with
  `byp1_v`, which is loaded with it. The register file's read addresses
  and X's own register numbers stay gated.

*How much of the other builds' movement is this change is a reading of
the endpoint reports, not a controlled experiment. In the PMP build the
bypass was 0.7 ns or more behind the latest endpoint before (`m_npc`
and the shared PMP matcher, `s_a_r` and `m_pmp_r`, before and after),
so its movement is placement. In the cached build the bypass was close
behind X's result (9.46 to 9.99 against 9.70 to 10.11), so some of its
gain may be this change. The default build's seed 2 went 0.24 ns the
other way, from `byp1` at 8.91 to `x_z2_r` at 9.15: a figure here still
moves by a few tenths with placement alone.*

**What it costs, in clocks.** Nothing. `clocks_per_program`,
`clocks_per_program_under_sv39`, `clocks_per_program_with_pmp` and
`cache_clocks_per_program` print what master's RTL prints, line for line
(both run, the output compared with `diff`), and the 300-program random
run retires the same 2 753 828 records, 0 disagreeing.

Checked on the result: every suite of the core (`tests/ip_rv64imac*.rs`,
`rv64imac_model.rs`, `rv64imac_spike.rs`), `rv64_soc`,
`a_long_random_run_agrees_with_the_model`, and `ip_library` with the
footprint table refreshed (`rv64imac`'s rows only, the only ones that
moved: the same flip-flops, generic LUT6 12 455 → 12 464). New planted faults, each caught: D's bypass
for rs1 never loading (`full_af_1`, record 15), the same for rs2
(`full_af_1`, record 325), and an x0 operand taken from the bypass
(`x_o1` without `x_z1_r`, `full_af_1`, record 14), which is the guard
the change rests on. No earlier fault's text moved. Not plantable, and
so resting on the argument above: the bypass loading for an instruction
that reads no rs1 is invisible by construction, which is the point.

**What is left**, read from the endpoint reports. The latest endpoints
are X's result (`m_result`), X's operand choices (`x_z1_r`, `x_z2_r`,
replicated by the flow), `m_npc`, and in the PMP build the shared
matcher (`s_a_r`), none of them on D's decode; the worst of the 16 is
the PMP build's seed 1 at 9.99. The fourth pass's idea stands as the next step: X's
operands read out of the register file a clock earlier.

## What is not done

- **Nothing boots** in this package's tests: no OpenSBI, no kernel. The
  bar was the architecture tests, the directed programs, the model, and
  since 2026-12-10 four compiled C programs (layer 4).
- **No reference model for S mode and Sv39 beyond the second author's**
  (layer 3): nothing here has been compared with Sail or Spike.
- **The A extension is unchecked against anything but itself**: release
  2.7.4 has no `rv64i_m/A`, and the later releases ship no signatures.
- **PMP** is built with `PMP_REGIONS > 0` (up to 16 entries; the matching
  modes, R/W/X, L, lowest-match-wins, M bypass, below-M deny, PTE-read
  deny). The default is `PMP_REGIONS = 0` — no PMP, `pmpcfg*` / `pmpaddr*`
  illegal, bit-identical to before — so this package's tests and the
  model's corpus run with no PMP except the directed `pmp.S` and the model's
  `pmp` kind, which build 16. PMP is checked on the access's base address
  only (a documented granularity; page-granular PMP is exact).
- **Sstc** is built with `EXT_SSTC = 1` (`stimecmp`, `menvcfg.STCE`, STIP
  hardware-driven from `time` versus `stimecmp`, the S-mode gating, and a
  supervisor timer interrupt). The default is `EXT_SSTC = 0` — neither CSR,
  STIP software, bit-identical to before — so this package's tests and the
  model's corpus run with it off except the directed `sstc.S` and the
  model's `sstc` kind, which build it.
- **Zkr** is built with `EXT_ZKR = 1` (`seed`, and of `mseccfg` only
  USEED and SSEED). The core is only the CSR side: whether anything
  behind the `seed` port is entropy is the source's business
  (`ip/crypto/trng`, wired in `examples/rv64_soc`). Smepmp's `mseccfg`
  fields are not built. The default is `EXT_ZKR = 0`, both CSRs illegal.
- **No Sv48, no hypervisor.** Access faults (causes 1, 5, 7) are
  raised from the `imem_err` / `dmem_err` bus-error inputs, including on a
  walker PTE read; they are not reported through the optional caches.
  Svinval, Svnapot, Svpbmt, Svadu (as the `SVADU` parameter, default off)
  and ASIDs (ASIDLEN 16) are implemented (above); hardware A/D update is
  Svadu's, for committed data accesses only.
- **No F or D.**
- **Hardware triggers** are built with `TRIGGERS > 0` (type-2 `mcontrol`:
  exact execute / load / store address match, 64-bit store-data match, firing
  a breakpoint or — with `DEBUG` — debug entry). The default `TRIGGERS = 0`
  builds none, bit-identical to before.
- **The External Debug Module** is wired in with `DEBUG = 1` (debug mode,
  `dcsr` / `dpc`, abstract register access, program-buffer execution, the DMI
  on top-level ports). The default `DEBUG = 0` builds none of it, and the
  core is behaviour-identical. Not done within it: the memory-mapped data
  registers (the program buffer uses GPRs), a reset controller for
  `ndmreset` / `hartreset`, halting a sleeping WFI, and System Bus / Access
  Memory abstract commands (the DM reports these unsupported). Abstract CSR
  writes reach the debug and the common plain-register CSRs; others are
  written through the program buffer.
- **Optional write-through I- and D-caches** (`ICACHE` / `DCACHE`, default
  off, so the default build is cacheless and behaves exactly as before — the
  splice shifts synthesis by a few cells but adds no cache logic). They are
  transparent to the model and the architecture tests (below); there is still
  no instruction buffer, and no write-back cache.
- **Nothing was run on a part.** Every figure here is simulation or the
  flow's own estimate.
- **RVFI is a trace, not a proof.** No formal property was run on it.
