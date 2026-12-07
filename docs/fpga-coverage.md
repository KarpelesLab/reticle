# Coverage toward "nothing the vendor can do, Reticle can't"

The goal this page tracks: Reticle should be able to produce, for any design, a
result functionally equivalent to what the vendor's own tool produces — so that
Reticle can be a **fully open-source, BSD-clean** base. The discipline that keeps
it BSD-clean is in [CONTRIBUTING.md](../CONTRIBUTING.md) and is absolute here:

> The vendor tool is an **oracle, never a source.** We write a design, ask the
> vendor what it did with *our* design, and hold Reticle to that answer. Nothing
> of the vendor's models, databases, IP, or bitstream internals is copied into
> the tree. The only vendor-derived things committed are answers about designs
> we wrote, under `testdata/`.

This page is an **index and a triage**, not a second source of truth. The
measured record lives in the per-backend write-ups; every "not done" item below
links to the section that owns it. When an item closes, it closes *there*, and
its line here is updated to match.

## The three axes

A gap is one of three kinds, and only the first is a gap in *capability*:

- **CAN'T-DO** — the vendor produces a valid result for a design and Reticle
  produces none, or a wrong one. This is the only axis that blocks the literal
  "nothing the vendor can do, Reticle can't." It is a short, enumerable list.
- **QUALITY (QoR)** — Reticle produces a valid, equivalent result, but larger or
  slower than the vendor's. Parity-polish, not a capability gap. The 7-series
  suite is at ~0.99–1.0× of Vivado's own flow; the residue is tracked across the
  `### Not done` blocks of [fpga-vivado-parity.md](fpga-vivado-parity.md).
- **HARDWARE** — the result has not been confirmed on a real part. Most parity
  sections end "none of it has been on a part." This is gated by board
  availability, not by Reticle. (The Husky board is currently in another
  project's use; iCE40 UP5K has been board-run — see
  [fpga-icestorm.md](fpga-icestorm.md).)

## Xilinx 7-series (Vivado as oracle)

**Capability parity is effectively reached.** Reticle builds all 141 of the 141
primitives Vivado 2026.1 builds (5 more Vivado itself refuses, refused here by the
same rule name), each held to Vivado's own decoded bitstream on three parts
(XC7A100T-FTG256, XC7A35T in both packages): 141/141 produce a bitstream, 140/141
bit-identical, and every set bit decodes with nothing unexplained on both tools.
The one non-identical probe (`RAMB36E1`) differs only by which interconnect pips
Vivado's router chose for a ground to two idle pins — not by anything Reticle
cannot express. See [fpga-vivado-parity.md § The last classes of the
ledger](fpga-vivado-parity.md#the-last-classes-of-the-ledger).

### CAN'T-DO (the capability backlog)

| item | state | owner / next step |
|---|---|---|
| `ODELAYE2` output delay | **open** | No `ODELAYE2` primitive exists in the backend. Artix-7 banks are all High-Range and `ODELAYE2` needs an HP bank, so Vivado refuses it on every test part here; confirming it needs backend support **and** an HP-bank oracle part (Kintex/Zynq-class). Not started. |
| Read-only memory realised as lookup tables | **won't-do (by choice)** | Vivado turns a ROM up to 4096×8 into LUTs; Reticle keeps it in block RAM. Measured as not worth the area ([fpga-vivado-parity.md § Memories as Vivado arranges them](fpga-vivado-parity.md#memories-as-vivado-arranges-them)). Revisit only if a design needs it. |

### Recently closed (was CAN'T-DO or unmeasured, now Vivado-confirmed)

- **Clock I/O (IDDR/IDDR_2CLK/ODDR) on `_SING` single-pad tiles** — `e3458936`.
  A cleanup had refused every `_SING` IO register for lack of a confirming
  bitstream; now built and held to Vivado on both bank-35 single pads.
- **Tristate `OLOGIC.ZINV_T1` / `DATA_RATE_TQ.BUF`** — `bd0fe139`. Was "quoted,
  not measured" (no harness design had a routed `T`); now measured — `ZINV_T1`
  set iff `T1` routed and not inverted. Silicon meaning still awaits a board.
- **Input delays (IDELAYE2) on `_SING` tiles** — `77660479`. Both halves swept;
  backend already matched Vivado.
- **Serialisers (ISERDESE2/OSERDESE2) on `_SING` tiles** — `31a4c891`. Vivado
  places a single-site (width ≤ 8) serialiser on both single pads; the backend
  now matches it feature-for-feature (`sites::single_clock_bridges` carries the
  `_SING` CLKDIV/OCLK). A *wide* (width 10/14) serialiser needs a master+slave in
  a tile's two sites, which a `_SING` tile does not have — **Vivado itself refuses
  it**, so the backend's refusal (`check_single_pad_registers`, narrowed to the
  too-wide case) is a fabric limitation, not a Reticle gap.

### QUALITY and HARDWARE

Tracked in place, not duplicated here: the 35 `### Not done` blocks of
[fpga-vivado-parity.md](fpga-vivado-parity.md) are the QoR + "not been on a part"
backlog (FSM re-encoding, a few carry-packing cases, router pip choices, cross-
region clock skew, and the on-part confirmations). None is a capability gap.

## Other families

- **Lattice iCE40 (IceStorm/icepack as oracle)** — nine dies build on real
  fabric, bit-identical to `icepack`; UP5K board-run. Open items (PLL pad/phase
  modes run on a board, `SB_IO_I3C`, the hard current LED/IR drivers, a few
  timing-path classes) are in [fpga-icestorm.md](fpga-icestorm.md).
- **Lattice ECP5 (Trellis as oracle)** — the account, and the faults found, are
  in [fpga-trellis.md](fpga-trellis.md).
- **Gowin (Apicula as oracle)** — see the backend under `src/fpga/apicula`.

## How to update this page

When you close an item, update its write-up's `### Not done` block (the source of
truth) and then move the line here between tables / families. Keep this page a
thin index: a reader should get "how far from 100%, and what kind of gap"
at a glance, and follow the link for the measured detail.
