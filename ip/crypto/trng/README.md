# trng — a ring-oscillator true random number generator

**Simulation proves nothing about entropy.** Every simulation of this
block runs a deterministic stand-in where the ring oscillators would be,
because no simulator can run a ring; what simulation checks is the
machinery around a noise source. How much entropy the rings give is a
property of one part, at one temperature and one supply, on one day, and
it is measured on that part or not known. §8 is that measurement, done
once, and says exactly how far it reaches.

The block is a true random number generator for the RV64 system in
[`examples/rv64_soc`](../../../examples/rv64_soc/README.md), whose target
is a Xilinx Artix-7. It has:

- a **noise source** of ring oscillators, sampled in the system clock
  (§3);
- NIST SP 800-90B's **continuous health tests** on the raw samples — the
  Repetition Count Test and the Adaptive Proportion Test — with a
  start-up test, and a third, developer-defined test for a source that
  alternates (§4);
- a **conditioner**, SHA-256 by default (§5);
- a **register port** on the same 64-bit request/ready bus as
  `riscv_clint`, `riscv_plic` and `uart16550`, with a raw-sample tap and
  an interrupt (§6);
- a **seed port** in the shape of the RISC-V Zkr `seed` CSR, with its
  BIST / WAIT / ES16 / DEAD states (§7), for a core that has the CSR.
  `rv64imac` has it with `EXT_ZKR=1`, and `rv64_soc` wires this port to
  it whenever `EN_TRNG` is set (see `examples/rv64_soc/README.md`). It was
  written when the core had no Zkr; the paragraph said so until then.

It was written from **NIST SP 800-90B** (January 2018, "Recommendation
for the Entropy Sources Used for Random Bit Generation") and from the
**RISC-V scalar cryptography** chapter of the unprivileged ISA manual (the
`seed` CSR, its entropy-source requirements and its non-normative
appendix on entropy sources), read in `riscv-isa-manual`'s
`src/unpriv/zk.adoc`. No other implementation's source was read.

## 1. What each statement here rests on

- **CHECKED** — run, and the result read: a test, a build, a capture.
  Each says what ran.
- **QUOTED** — read in a document and not measured here. A cutoff
  computed from an assumed min-entropy is arithmetic on a reading until a
  part's samples are estimated.
- **ASSUMED** — a design choice whose ground is stated and not
  established.

## 2. Through the flow: what Reticle makes of a ring oscillator

A ring oscillator is a deliberate combinational loop, and a compiler has
many places to object to one. Each was looked at before anything else was
written, on a 3-stage ring and two XORed rings of 5 and 7 stages built
through `reticle fpga` for the XC7A100T-FGG484.

| Stage | What it does with the loop | How it was found |
|---|---|---|
| elaboration | nothing; a loop is legal Verilog | the rings elaborate |
| synthesis (the AIG cover) | keeps it: a net on a cycle whose bits do not settle becomes a boundary of the cover (`src/synth/aig/blast.rs`, `break_cycles` and the fixpoint after it), so every stage stays a net with its own driver | **CHECKED**: the ring builds with and without `(* keep *)` on the stage nets, a lookup table per stage either way |
| technology mapping | a `LUT6` per stage, `INIT` `0x5555…` (an inverter) and a NAND with the enable for stage 0 | **CHECKED** in the mapped and routed netlists |
| placement, routing | the loop's arcs are ordinary signals and are routed | **CHECKED**: "N of N signals with a reader routed" |
| timing analysis | the flow's timer cuts a loop where it meets it (`src/fpga/route.rs`, `analyse`: "a combinational loop is broken where it is met"), with no diagnostic, and times what is left: from somewhere in a ring, round to the cut, into the first synchroniser flip-flop | **CHECKED** on the Basys 3 build of §8: its one late endpoint is `u_noise.meta[7]`'s `d`, 10.38 ns against 10, a path 50 388 pins long that goes round the 23-stage ring; every other endpoint is in time. That path is not a path — the flip-flop samples an asynchronous signal, which is what the synchroniser is for — so the figure is to be read past, not met. This row first said the connection was "not a timed path"; reading the source said the loop is cut, the build said what is timed after the cut |
| the bitstream check | every set bit decodes and the arcs are the router's, rings included | **CHECKED**, below |

So **no change to `src/` was needed**, and none was made. The stage nets
carry `(* keep *)` anyway: that the cover keeps a non-settling loop is how
the synthesiser happens to work, while `keep` is the documented promise
(`src/synth/keep.rs`: a kept net keeps its own driver).

**The design's own build.** `fpga/trng_harness.v` puts the block behind
four pins as `riscv_clint`'s harness does, rings and all. Built on
2026-12-10:

```sh
reticle fpga ip/crypto/trng/fpga/trng_harness.v ip/crypto/trng/rtl/*.v \
    ip/crypto/sha256/rtl/sha256_core.v --top trng_harness \
    --device xc7a100t-fgg484 --speed-grade 2 --timing-driven --report \
    --constraints ip/crypto/trng/fpga/harness_fgg484.rcf \
    --bitstream out.bit --routed-netlist routed.v
python3 ip/crypto/trng/tools/check_rings.py routed.v
```

`check_rings.py` reads the routed netlist and finds, for each of the
eight rings, a `LUT6` per stage reading the previous stage, the stage-0
table reading the last stage and the enable, and each table's truth table
an inverter (a NAND for stage 0, a constant one with the enable low):
**3, 5, 7, 11, 13, 17, 19 and 23 stages, 98 tables, every ring a closed
loop** (CHECKED). The flow's own bitstream check on the same build:
**211 888 set bits decoded over 1 695 tiles, 0 unexplained, and the
interconnect arcs they select exactly the router's**, ring arcs included
(CHECKED). The same holds for the Basys 3 measurement design of §8, whose
rings `check_rings.py` also found closed.

## 3. The noise source

`trng_noise`: `NRO` (default 8) rings of distinct prime lengths — 3, 5,
7, 11, 13, 17, 19, 23, … — each a NAND with the enable and inverters
after it. Each ring's output goes through two flip-flops in the system
clock (the first may go metastable, the second gives it a clock to
resolve; both `ASYNC_REG`), and the `NRO` synchronised bits are XORed and
registered: **one raw sample a clock**, of which the block keeps one in
`DIV` (§6).

SP 800-90B §3.1.6 counts "a source with eight ring oscillators, where the
sampled bits are … XORed together" as **one** noise source (QUOTED), so
the raw sample is the noise source's output, binary, and the health tests
and the conditioner see that. Distinct prime lengths are the usual answer
to rings locking to one another, which the RISC-V spec's entropy-source
appendix names as a hazard ("Huyghens synchronization"); that these rings
do not lock on a part is a measurement (§8), not a property of the
design (ASSUMED).

**Why sample every `DIV` clocks and not every clock.** A ring's jitter
accumulates with time; a sample taken a clock after the last is mostly
the same phase. Decimation spends time to buy jitter. The default (64)
and the measurement behind it are §8.

### The stand-in — NOT ENTROPY

`STANDIN_NOT_ENTROPY = 1` builds no ring. `trng_standin_NOT_ENTROPY`
drives the synchronisers instead: a 64-bit xorshift generator with a
fixed seed, which anyone who reads the file can predict. It exists so that
the health tests, the conditioner and the registers can be simulated, and
`SIM_FAULT` plants faults in it for the tests (stuck, biased, alternating,
dying). The interlocks that keep it out of a part:

1. **It is a parameter defaulting to 0** in this block and in every top
   that builds it; only `rv64_soc_sim` and `rv64_soc_sim_h264` set it, and
   those are simulation tops.
2. **It says so everywhere software looks**: `VERSION[31]`, `PARAMS[31]`,
   `STATUS[31]`, and the seed port's custom bit `seed[23]`.
3. **The Linux driver refuses it** (`examples/rv64_soc/sw/linux/trng`)
   unless told `allow_standin=1`, and then credits it with a quality of 1
   in 1024.
4. **`tests/rv64_soc.rs` checks the board build**: the project at its own
   defaults elaborates with eight `trng_ring` modules and no module named
   for the stand-in or built with it.

What none of that does is stop a person who sets the parameter on a board
build on purpose. Every register would still say so.

## 4. The health tests

On the raw samples, before conditioning (SP 800-90B §4.3 item 6), on every
sample while the source runs, including in RAW mode and during the start-up
test. A failure sets `STATUS.ERROR`, which is **sticky**: the output pool,
both holding registers and the conditioner are emptied, nothing more comes
out, and the seed port reads DEAD, until software writes `CTRL.RESTART`
(or EN falls and rises, or RAW mode ends). The document's item 2 allows
recovery by "the consuming application"; this block makes every failure
persistent and leaves recovery to software.

| Test | Definition | Cutoff | Source |
|---|---|---|---|
| Repetition Count | a run of `RCT_C` identical samples | `C = 1 + ⌈−log₂α / H⌉` | §4.4.1 |
| Adaptive Proportion | either value `APT_C` times in a window of 1024 | `C = 1 + CRITBINOM(1024, 2⁻ᴴ, 1 − α)` | §4.4.2, binary: W = 1024, and the optional `W − B ≥ C` check |
| alternation | `RCT_C` consecutive changes (0101…) | the RCT's | developer-defined, §4.3 item 8 and §4.5 |
| start-up | the continuous tests over one whole APT window, 1024 samples, no failure; those samples are discarded | — | §4.3 item 4 |

**The defaults: H = 0.5 bits per raw sample, α = 2⁻⁴⁰, so RCT 81 and APT
823.** `tools/cutoffs.py` computes them (and §5's table); it reproduces
SP 800-90B's own Table 2 for binary data at α = 2⁻²⁰ (H 0.2, 0.4, 0.6,
0.8, 1: 941, 840, 748, 664, 589) exactly, which is what it was checked
against (CHECKED):

| H per raw sample | 0.3 | 0.4 | 0.5 | 0.6 | 0.7 | 0.8 | 0.9 | 1.0 |
|---|---|---|---|---|---|---|---|---|
| RCT `C`, α = 2⁻²⁰ | 68 | 51 | 41 | 35 | 30 | 26 | 24 | 21 |
| APT `C`, α = 2⁻²⁰ | 890 | 840 | 793 | 748 | 705 | 664 | 625 | 589 |
| RCT `C`, α = 2⁻⁴⁰ | 135 | 101 | **81** | 68 | 59 | 51 | 46 | 41 |
| APT `C`, α = 2⁻⁴⁰ | 915 | 868 | **823** | 780 | 738 | 698 | 660 | 625 |

**Why H = 0.5.** §8 measured 0.818 on one part. The cutoffs must not be
tighter than the source's real min-entropy allows, or a healthy source
fails; 0.5 leaves the margin a second part, another temperature and
another supply will need, none of which was measured.

**Why α = 2⁻⁴⁰, and why the first draft's 2⁻²⁰ was wrong for this
block.** α is a probability *per sample*. The document's examples use
2⁻²⁰ and it recommends "between 2⁻²⁰ and 2⁻⁴⁰", lower being acceptable
(QUOTED). The block was first written with H = 0.5 and α = 2⁻²⁰ (RCT
41, APT 793). At 1.56 million samples a second (DIV 64 at 100 MHz) a
fair coin makes a run of 41 about once in 2⁴⁰ positions, which is once
in eight days — and every failure here is sticky, so a healthy part
would have gone DEAD about weekly. The measurement agreed with the
arithmetic: 1.41 × 10⁹ samples in 15 minutes made a longest run of 30
(§8), as a fair coin does. At α = 2⁻⁴⁰ and H = 0.5 a fair source makes
a run of 81 once in 2⁸⁰ samples; a stuck one is still caught in 81
samples, 52 µs.

**The alternation test's false-positive rate** is bounded without H: for
independent samples with P(1) = p, a given run of n samples alternates
with probability at most 2(p(1−p))^⌊n/2⌋ ≤ 2·4^−⌊n/2⌋; with n = RCT_C + 1
≥ 22 that is at most 2⁻²¹, and at the default 81, 2⁻⁸¹. That bound is this block's arithmetic, not the
document's. It exists because neither approved test sees a 0101 source —
its runs are one long and its windows half ones — and a ring locked to the
sampling clock fails exactly that way. The document asks for tests of
known failure modes and names "periodic outputs like 101…01" (§4.3 item
8, QUOTED). Other periodic patterns (0011…, 001001…) pass all three tests;
the APT would see them only if they also biased the window.

## 5. Conditioning

**`COND = 1` (default): SHA-256**, a *vetted* conditioning component
(SP 800-90B §3.1.5.1.1: "Any approved hash function specified in FIPS
180", QUOTED). Each 256-bit block is SHA-256 of a message of
n_in = 512 × `MSG_BLOCKS` (default 2: 1 024) consecutive raw samples, the first sample the
message's first bit — the hash function itself, padding and all, from the
library's `sha256_core` and the one constant padding block a message of
that length has. Its credited entropy is §3.1.5.1.2's
`Output_Entropy(n_in, 256, 256, h_in)` with h_in = n_in × H:

| `MSG_BLOCKS` | H = 0.3 | H = 0.5 | H = 0.625 | H = 0.8 |
|---|---|---|---|---|
| 1 (512 samples) | 153.6 | 255.0 | 256.0 | 256.0 |
| 2 (1 024 samples) | 256.0 | 256.0 | 256.0 | 256.0 |

(bits of min-entropy per 256-bit block; computed, CHECKED against nothing
but the formula). SP 800-90C asks h_in ≥ n_out + 64 = 320 bits for a
"full entropy" claim (QUOTED, through the Zkr text: "every 256-bit sequence
should have min-entropy of at least 128+64 = 192 bits"), which is H ≥ 0.625
at one block and H ≥ 0.3125 at two.

**`COND = 0`: XOR folding**, non-vetted (§3.1.5.2): output bit k is the
XOR of `FOLD` consecutive raw samples. Non-vetted output is credited at
most `min(Output_Entropy(...), 0.999 n_out, h′ × n_out)`, h′ measured on
the conditioned output itself; it is here for a part that cannot afford
SHA-256, and its output must be measured as §8 measures the raw samples.

**Zkr's requirement** is that "2-to-1 cryptographic post-processing in
256-bit input blocks will yield 128-bit full entropy", i.e. a min-entropy
rate of 0.75 in what the seed port gives (QUOTED). The seed port gives
halves of SHA-256 output words, credited per the table above.

**What is not wiped.** Every output word is zeroed as it leaves the pool
and the holding registers; `sha256_core`'s working variables and its
message schedule are not, and hold the last block's internal state until
the next message overwrites them. Nothing reads them from outside the
block.

## 6. The register port

`riscv_clint`'s bus (its README, "The bus"): request/ready, 64 bits, one
wait state, a 4 KiB window; registers are 32 bits, two to a doubleword.
**A read consumes only the register whose byte lanes `be` selects**: a
32-bit load of DATA (`be` 0xF0 at 0x18) consumes it, a 32-bit load of
DIV beside it (`be` 0x0F) does not.

| Offset | Register | | |
|---|---|---|---|
| 0x00 | ID | RO | `0x474E5254`, "TRNG" in memory order |
| 0x04 | VERSION | RO | [23:16] major, [15:8] minor, [7:0] patch (0.1.0); [31] STANDIN |
| 0x08 | PARAMS | RO | [4:0] NRO, [8] COND, [15:12] MSG_BLOCKS, [23:16] FOLD, [31] STANDIN |
| 0x0C | CUTOFF | RO | [15:0] RCT_C, [31:16] APT_C |
| 0x10 | CTRL | RW | [0] EN, [1] RAW, [2] IE, [3] EIE, [8] RESTART (write 1) |
| 0x14 | STATUS | RO | [0] READY, [1] ERROR, [2] STARTUP, [3] RCT, [4] APT, [5] ALT, [6] RAW_READY, [7] RUNNING, [9:8] the seed port's OPST, [31] STANDIN |
| 0x18 | DIV | RW | [15:0] a raw sample every DIV clocks (0 counts as 1); reset SAMPLE_DIV |
| 0x1C | DATA | RO | 32 conditioned bits, read to consume; 0 when not READY |
| 0x20 | RAW | RO | RAW mode: 32 consecutive raw samples, bit 0 the earliest; read to consume |
| 0x24 | RAW_LOST | RO | RAW words dropped for want of a read |
| 0x28 | FAILS | RO | [15:0] RCT failures, [31:16] APT failures |
| 0x2C | ALT_FAILS | RO | [15:0] alternation failures |
| 0x30 | SAMPLES | RO | raw samples tested, modulo 2³² |
| 0x34 | MAXIMA | RO | [15:0] longest run, [31:16] the most frequent value's count in a completed window |

Counters are since the last RESTART, reset, EN rising or RAW falling.
EN resets to `EN_RESET` (1): the source runs from reset, so a `seed` read
at boot needs no driver. `irq` is `IE & READY | EIE & ERROR`, a level.

**RAW mode** is the scalar crypto spec's `noise_test` (its GetNoise
appendix, QUOTED): while it is on, the conditioner stops, the output is
emptied, the seed port reads BIST, and RAW gives raw samples; leaving it
reruns the start-up test. The raw samples also leave the block on the
`raw`/`raw_valid` ports, in any mode, for a measurement harness (§8).

Conditioned 256-bit blocks go into an 8-word pool. Each word goes to
exactly one consumer — the seed port first, then DATA — and is zeroed as
it leaves. A message starts only when the pool is empty, so a block is
always from consecutive samples.

## 7. The seed port

`seed[31:0]` = `{OPST, 6'b0, custom[7:0], entropy[15:0]}` with OPST BIST
00, WAIT 01, ES16 10, DEAD 11, entropy zero unless ES16 (QUOTED from the
spec's table and its "When OPST is not ES16, entropy must be set to 0"),
and `custom[7]` (`seed[23]`) = STANDIN. `seed_rd` is high in the clock a
core performs the CSR access; in ES16 that read takes the 16 bits and
wipes them ("polling (reading) must also have the side effect of clearing
(wipe-on-read) the entropy contents", QUOTED).

| OPST | When |
|---|---|
| BIST | after reset and during every start-up test; in RAW mode; while EN is low; and **latched** after any return to the start-up test until one read has seen it ("Such a BIST alarm must be latched until polled at least once", QUOTED) |
| WAIT | running, and no word for the seed port yet |
| ES16 | 16 bits ready; each read takes them |
| DEAD | a health test has failed |

DEAD is left by RESTART, which the spec calls unrecoverable from the
CSR's side; here it is the register port's on-demand test (SP 800-90B
§4.3 item 5's "rerunning the startup tests without restarting the
entropy source"). The access control (`mseccfg.SSEED`/`USEED`) and the
read-only-instruction trap are the core's, not this block's.

## 8. Measuring a part

### The procedure

1. **Build the measurement design** for the part. For the Basys 3
   (XC7A35T-1CPG236C), `fpga/trng_measure.v` is the TRNG at its defaults
   with a 2 Mbaud serial port (the protocol is in its header) and nothing
   else; `fpga/trng_measure.rcf` its pins. It holds ball N2 — the relay of
   somebody's device on this bench (`docs/card-bench.md`) — **low** from
   configuration onward, and does not touch J3, L3 or M2.
2. **Load it** into the volatile configuration only (`reticle program`).
3. **Capture at least 1 000 000 consecutive raw samples** at each `DIV`
   of interest: `tools/trng_capture.py div N` then
   `tools/trng_capture.py raw 1000000 file`. At 2 Mbaud the link carries
   1.6 Mbit/s, so `DIV ≥ 63` streams continuously at 100 MHz; the script
   refuses a capture the board says dropped a byte. Below that, `burst`
   captures 262 144 consecutive samples at a time.
4. **Run the SP 800-90B §6.3 estimators** on each capture:
   `tools/sp800_90b.py file`. It implements all ten (Most Common Value,
   Collision, Markov, Compression, t-Tuple, LRS, MultiMCW, Lag, MultiMMC,
   LZ78Y), written from the document; `--self-test` runs each on the
   document's own worked example and checks the printed answer, and Table
   3's P_local values (CHECKED: all agree; Table 3's second column has a
   misprint, its labels from "55" on being one row late — the script's
   comment has the evidence). The minimum over the estimators is the
   non-IID track's estimate of H per raw sample.
5. **Read the registers** (`tools/trng_capture.py status`): the health
   tests' failures, longest run and largest APT count over the same time.
6. **The restart test** (§3.1.4): `tools/trng_capture.py restart 1000
   1000 1024 file` restarts the source 1 000 times (EN low for 4 096
   clocks, EN high, everything after locked to the clock), passes over
   the start-up test's 1 024 samples and keeps the next 1 000; then
   `tools/sp800_90b.py --restart file 1000 1000 H_I` runs the sanity check
   and the estimators on the row and column datasets. With a skip of 0
   and DIV 1, the same capture shows how many clocks after a known start
   the rings take to stop agreeing with themselves.
7. **Check the conditioner** with `tools/trng_condcheck.py ROUNDS`: each
   round restarts the source, captures its first 4 096 raw samples and
   reads the first conditioned block, which must be SHA-256 of 1 024 of
   them. Capture conditioned words too (`cond N file`) and run the
   estimators on them.
8. **Set the cutoffs and the conditioning ratio from H**: the table in §4
   for RCT_C and APT_C, at an H at or below the measurement; §5 for
   MSG_BLOCKS.

What this procedure does **not** do, and what an SP 800-90B validation
would also need: the IID tests of §5 (the data is treated as non-IID,
which is the conservative track); measurement across temperature and
supply; and more than one part.

### What one part said

**One Digilent Basys 3 (XC7A35T-1CPG236C), its 100 MHz oscillator, USB
power, an indoor room, on 10 December 2026 between 20:30 and 21:30 JST.
Nothing below holds for another part, temperature, supply or day until
it is measured there.** Every figure is CHECKED in the sense of §1: run
and read, with the commands above, on `trng_measure.v` built from this
commit's RTL at its defaults (8 rings, DIV 64, SHA-256 over two blocks,
RCT 81, APT 823). The build's bitstream decoded bit for bit (274 470 and
276 998 set bits in its two last builds, 0 unexplained, arcs exactly the
router's) and `check_rings.py` found all eight rings closed in it.

**The estimators' ceiling first.** SP 800-90B's non-IID estimators do
not return 1 for perfect data. On a million bits of this machine's
`/dev/urandom` `sp800_90b.py` gives **0.823** (the Compression estimate
the minimum), and on 262 144 bits **0.794**. A figure near those is "as
random as these estimators can tell", not a weak source.

| Dataset (raw samples, consecutive) | Samples | Ones | Lowest estimator | **H per sample** |
|---|---|---|---|---|
| DIV 64, capture 1 | 1 000 000 | 0.5000 | Compression | **0.858** |
| DIV 64, capture 2 | 1 000 000 | 0.5002 | Compression | **0.831** |
| DIV 8, a burst | 262 144 | 0.5015 | Compression | 0.838 |
| DIV 1, a burst | 262 144 | 0.4983 | Compression | **0.733** |
| `/dev/urandom`, for comparison | 1 000 000 / 262 144 | 0.4995 | Compression | 0.823 / 0.794 |

All ten estimators ran on each; the others were higher (at DIV 64,
Collision 0.89–0.92, t-Tuple 0.94, LRS 0.94–0.98, the rest 0.98–1.0). At
DIV 1 the predictors see something (Lag 0.939, LRS 0.912, MultiMMC
0.966, all under the calibration's 0.99) and the minimum is under the
calibration: **consecutive clocks are not independent**, which is what
decimation is for. At DIV 8 and DIV 64 nothing separates the samples from
`/dev/urandom` (an earlier build, whose rings were placed differently,
gave 0.79–0.85 at DIV 1 to 1024, the same picture).

**The restart test (§3.1.4), and what it says about the rings.** 1 000
restarts, each EN low for 4 096 clocks then EN high with everything after
locked to the clock, so every restart samples the rings at the same
clocks after they start. A ring without jitter would give the same row
every time.

- **At DIV 1, no samples skipped**: samples 0–2 are the same in every
  restart (the synchronisers' pipeline and rings that have not yet
  moved), sample 3 in 81.5 %, sample 10 in 66 %, sample 64 in 64 %, and
  from sample 256 on every position is within 0.52 of even; all 1 000
  rows differ. **The rings decorrelate from a known start within a few
  hundred clocks**, a few microseconds: that is jitter accumulating, and
  it is the best evidence here that the bits are noise and not a
  deterministic beat of eight oscillators, which the estimators above
  could not tell apart from noise.
- **At DIV 64, after the 1 024 samples of the start-up test** (the
  document's "as soon as the entropy source is ready"): the sanity check
  of §3.1.4.3 passes (largest count 566 of 1 000, P = 0.42 against
  0.000005), the row dataset gives **0.818** and the column dataset
  **0.830**, both over half of H_I = 0.831.

**The assessment** is min(H_r, H_c, H_I) = **0.818 bits of min-entropy per
raw sample at DIV 64**, on this part, by the non-IID track of SP 800-90B
without its IID tests and on this one part. The block's default H of 0.5
(§4) is that, derated.

**The health tests on the part**, over fifteen minutes after a
RESTART (21:09 to 21:24): **1 406 383 437 samples, no failure of any
test, a longest run of 30 and a largest APT count of 593 of 1 024.** A
fair coin's longest run in 1.4 × 10⁹ tosses is about log₂ of that, 30;
its largest count over 1.37 million windows of 1 024 is about 512 + 5.1
× 16, 594. The cutoffs, 81 and 823, are far from both, and the first
draft's 41 (§4) would have stood eleven samples above the longest run
seen in a quarter of an hour.

**The conditioner on the part.** `trng_condcheck.py` restarted the source
220 times and each time captured the first 4 096 raw samples and then
read the seven conditioned words of the first block: **all 220 blocks
were SHA-256 of samples 1 024 to 2 047 of their capture**, as Python's
`hashlib` computes it. So the start-up test is 1 024 samples, the first
message the next 1 024, and `sha256_core` computes SHA-256 on this part
(§10 has the one timing caveat). The conditioned output also went through
the estimators: 1 048 576 bits, **0.850**, the calibration's figure — what
a SHA-256 output should give, and evidence of correct operation more than
of entropy, which SHA-256 output would show whatever went in.

**The cutoffs and the ratio, from that.** H = 0.818 measured; the
defaults assume **0.5**, a margin of 0.3 bits for what was not measured.
At H = 0.5 and α = 2⁻⁴⁰ the cutoffs are RCT 81 and APT 823 (§4). A
256-bit block takes 1 024 raw samples (`MSG_BLOCKS` 2), so h_in is 512
bits at the assumed H and 838 at the measured one, both over the 320
that SP 800-90C asks for a full-entropy claim (§5); one block would give
256 at the assumed H, which is not. **DIV stays 64**: DIV 8 looked as
good to the estimators, but DIV 1 did not, and the restart test shows
correlation persisting for a few hundred clocks after a start, so the
default keeps a margin of eight over the smallest DIV that looked clean.
At DIV 64 and 100 MHz the source gives 1.56 million raw samples a second
and the conditioner 390 kbit/s.

**What would change this.** Another part, or this one at another
temperature or supply; a placement that puts the rings elsewhere (their
frequencies are their routing's); a frequency-injection attack (the
RISC-V appendix's warning). The restart and sequential tests above are
the procedure to run again for each.

## 9. How it was checked in simulation

`tests/ip_trng.rs`, thirteen tests, on the compiled simulator with the
stand-in; each is listed in the file's header with what it would not
catch. The models there are written from SP 800-90B and FIPS 180-4, not
from the RTL: the health tests' first failure (which sample, which test)
against §4.4 as written; every conditioned word against SHA-256 of 512
(or 1 024) consecutive recorded raw samples, and the fold against its
model; the telemetry against the same samples; the seed port's states;
the registers and byte lanes; the interrupt. The SHA-256 model is checked
against FIPS 180-4's "abc".

Two deliberate faults were put in to see the tests fail: an RCT that
started a run at 0 rather than 1 (three tests failed) and message bits
packed least significant first (two failed).

`tests/rv64_soc/trng.rs` runs the SoC with the TRNG: the core reads its
ID and VERSION, takes its interrupt through the PLIC as source 13 and
reads four words, on the compiled engine and on both engines side by
side with every net compared every clock.

**What none of this can catch**: anything about entropy; a misreading of
SP 800-90B or the Zkr text shared by the RTL and the tests (both this
author's); and a fault only a part has.

## 10. Resources

Built through `reticle fpga` on 2026-12-10 at the defaults (8 rings,
SHA-256 over two blocks), the command in §2:

| Build | LUTs | Flip-flops | Carry | Distributed RAM | Routed estimate |
|---|---|---|---|---|---|
| `trng_harness`, XC7A100T-FGG484, grade 2 | 3 600 LUT6 | 2 348 (about 2 160 the block's) | 197 CARRY4 | 1 RAM32M, 2 RAM32X1D | **8.36 ns**, no late endpoint |
| `trng_measure`, XC7A35T-CPG236, grade 1 | 4 394 LUT6 | 2 621 | 252 CARRY4 | 1 RAM32M, 2 RAM32X1D, and 16 RAMB36E1 (the capture buffer) | 10.28 ns of 10 |

The harness adds 87 flip-flops of input shift register, 100 of output
register, one for `dout` and the XOR tree. Of the block, `sha256_core` is
most: the library's footprint table gives it 2 013 LUT6 and 1 039
flip-flops alone, against 98 tables for the rings and a few hundred for
the health tests, the pool, the seed port and the registers. A build with
`COND = 0` (XOR folding) drops it. The 100T harness's bitstream: **211 888
set bits decoded over 1 695 tiles, 0 unexplained, the arcs exactly the
router's**, and every ring closed (`check_rings.py`).

**The Basys 3 build's timing.** Its latest endpoint is the ring path of
§2 (10.28 ns, not a path); after it come three of `sha256_core`'s
working-variable flip-flops at 10.18, 10.08 and 10.01 ns against 10, on
grade 1 — the library core's five-addition round, which `sha256`'s own
README discusses. The flow's estimate is a model fitted to Vivado's, not
a measurement; the part computed SHA-256 correctly in all 220 blocks it
was asked for (§8), at room temperature. The SoC's own target is the
XC7A100T at grade 2, where the same core met 10 ns with 1.6 ns to spare.

In `rv64_soc`, the TRNG is about 3 550 LUT6 of the XC7A100T's 63 400
(5.6 %), beside the ~32 800 the core and the GPU are estimated at.

## 11. Other families

The rings are plain RTL with `(* keep *)` on each stage, so nothing in
them is Xilinx's: the same source maps to a `LUT4` a stage on an ECP5 or
an iCE40 and a `LUT4` on a Gowin part, through the same synthesis. Only
the Artix-7 build was made and checked (§2). On another family, check
the rings survive the same way (`check_rings.py` reads the routed netlist
of any family whose tables are `LUT6`; a `LUT4` family needs its table
names changed), and measure again: a ring's frequency and jitter are the
fabric's.

## 12. What is not here

- ~~The core's `seed` CSR (0x015)~~: done since, as `rv64imac`'s
  `EXT_ZKR`, with `rv64_soc` reading the port through it. ~~Not run yet:
  a Linux boot that reads it, and the Spike comparison on the new `zkr`
  programs~~: both run on 2026-12-11. Linux 7.3.8 on `rv64_soc_sim` read
  `seed` 294 times from S (208 ES16, 86 WAIT, none DEAD) and OpenSBI v1.9
  4 times from M, nothing faulted, and user mode was refused
  (`examples/rv64_soc/README.md`, *Linux and Zkr*). Linux credits `seed`
  as entropy unless booted with `random.trust_cpu=off`, so the SoC's
  device tree now says that, for every boot: the stand-in is never
  credited. `tools/rv64imac_spike.py` now runs the `zkr` programs with
  Spike's Zkr on, and both agree with the model (1 464 and 3 760
  records); Spike's entropy source is its own, so what that compares is
  which accesses trap, the mode, and `mseccfg`, not the values (every
  value Spike returned there was ES16).
- SP 800-90B's IID tests, and any measurement but §8's one part on one day.
- A second noise source, an AIS-31 online test, or a temperature or
  frequency-injection sensor (the RISC-V appendix discusses all three).
- Recovery from a failure without software: every failure is sticky.
