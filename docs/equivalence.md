# Combinational equivalence: SAT sweeping

`formal::check_equivalent` proves two modules equal by building their
*miter*: shared inputs, both sets of outputs, and a signal that is true
when any output pair differs. For combinational modules the question
is whether that signal can ever be true. Until this engine, the whole
miter went to the SAT solver as one problem, and for two structurally
different implementations of the same function that is exponentially
hard: the solver sees two unrelated networks and can only case-split
its way to the conclusion that their outputs agree.

The fix is the one every industrial equivalence checker uses: **SAT
sweeping**, after Kuehlmann and Krohm, "Equivalence checking using cuts
and heaps" (DAC 1997), in the functionally reduced AIG form of
Mishchenko, Chatterjee, Jiang and Brayton, "FRAIGs: a unifying
representation for logic synthesis and verification" (2005) and
Mishchenko, Chatterjee, Brayton and Eén, "Improvements to combinational
equivalence checking" (ICCAD 2006). Two implementations of one function
usually share much of their internal structure even when their outputs
are computed differently. Proving those internal equivalences first,
bottom-up, and merging each proved pair shrinks everything above it,
until the final comparison is small or has vanished.

## How it runs

`EquivOptions::engine` is `EquivEngine::Sweep(SweepOptions)` by default.
A combinational miter goes through three stages, and the first one that
answers wins:

1. **A direct attempt.** The whole miter, as before, for
   `quick_conflicts` conflicts (2000). Most miters, equivalent or not,
   are settled here. The solver is deterministic and a conflict limit
   only stops it, so anything settled here gets the same verdict and
   the same counter-example it always had. The golden traces did not
   change.
2. **Exhaustive simulation**, when the cone is small enough that trying
   every input pattern costs at most `exhaustive_budget` node-words (an
   AND node evaluated over 64 patterns): `n · 2^(k-6)` for `k` inputs
   and `n` ANDs. The default of 2^31 covers, say, 26 inputs and 1300
   ANDs, a fraction of a second in an optimised build. This is a
   complete decision too, and for a hard miter with few inputs it is
   much cheaper than any SAT call.
3. **The sweep** (`formal::sweep::sweep_cnf`):
   - the miter's gates are read back out of the CNF (`CnfBuilder` now
     records the gate defining each variable) into one AIG, where
     structural hashing already merges whatever the two sides build
     identically;
   - the AIG is simulated over seeded random patterns, 64 per word, and
     its nodes are partitioned into candidate classes of equal or
     complementary signatures;
   - the nodes are visited in topological order. Each AND is encoded
     into one incremental solver over the *representatives* of its
     fanins, through a hash table, so a node whose fanins were merged
     into another node's is merged too, without a query. Otherwise it is
     checked against the earlier members of its class with two
     assumption-based solves (`n ∧ ¬t`, `¬n ∧ t`) under
     `pair_conflicts` (1000). Both unsatisfiable: merged, and the two
     implications become permanent clauses. Satisfiable: the model's
     inputs become a new simulation pattern, which splits every class
     it separates. Out of conflicts: skipped, so one hard pair cannot
     stall the sweep;
   - the miter's output is resolved through the merges and decided with
     one last solve under `EquivOptions::conflict_limit`, on a solver
     already holding every proved equivalence.

The simulation classes and the sweep loop are the ones the FRAIG
optimisation pass uses (`synth::aig::fraig::{SimClasses, sweep}`); the
optimiser and the checker differ only in the `Prover` that decides a
pair. The sweep needs the `synth` feature for the AIG. Without it,
`EquivEngine::Sweep` falls back to the monolithic path.
`EquivEngine::Monolithic` is the old engine, kept for comparison.

`EquivReport::sweep` carries the statistics when stage 2 or 3 decided:
inputs, ANDs, merges (structural and proved), refuted and skipped
candidates, refinements, the ANDs left in the final query, and whether
simulation decided.

## Soundness

A sweep that merges two nodes it has not proved equal reports
"equivalent" for circuits that are not, and nothing downstream would
notice. So:

- a node is merged only when both of its solves came back
  unsatisfiable, or when after the merges below it it is the AND of the
  same two edges as an earlier node (or folds to a constant or a
  fanin). Simulation only proposes candidates. A debug assertion checks
  that the count of proved merges matches the count of UNSAT-backed
  pairs, and another checks every merge against every simulation vector
  seen so far;
- a "different" answer from the sweep is a concrete input assignment,
  and `check_equivalent` replays it on the miter's own formula before
  reporting it. The trace comes from that replay. A model that does not
  replay trips a debug assertion, and in release the check falls back
  to the monolithic engine rather than report a difference it cannot
  show;
- `tests/synth_arith.rs` puts one wrong gate deep inside a 16-bit Dadda
  multiplier (the mutation the fewest random vectors notice among the
  ones sampled) and requires `Different`, with a counter-example on
  which the two netlists really disagree, from both the default engine
  and the sweep alone, against three references;
- the sweep alone, exhaustive simulation alone and the monolithic
  engine are required to agree on every equivalence question in the
  corpus the monolithic engine can finish: the formal goldens, the
  post-synthesis goldens, and the arithmetic architectures at small
  widths, with and without a wrong gate.

## Where it pays, and where it does not

Measured in an optimised build on one core.

| Miter | Monolithic | Sweep | Default engine |
|---|---|---|---|
| 16-bit Dadda multiplier against its own optimised netlist | 598 s (18 s at 12 bits, 257 s at 14) | 5 ms | 5 ms |
| the same, full 32-bit signed product | not attempted | 11 ms | 11 ms |
| 11-bit Dadda multiplier against the generic `mul` cell | 66 s | 53 s | 14 ms (simulation) |
| full 8-bit signed product, Dadda against the generic cell | 8.2 s | 11 s | 0.6 ms (simulation) |

The first two rows are what post-synthesis verification, the ASIC
flow's mapped-netlist check and `reticle verify` ask: a netlist against
a restructured version of itself. The internal signals mostly survive
restructuring, the sweep proves them, and ten minutes of monolithic
search become milliseconds.

The last two rows are the limit. A carry-save tree (Wallace, Dadda) or
a Booth recoding against a row-at-a-time array shares no internal
signal beyond the partial products and the low output bits, so there
is almost nothing to merge and the final query is the whole miter. The
sweep is then no faster than the monolithic engine, and both grow by
five to eight times per bit. That is a property of the problem, not of
the implementation: these are the standard hard instances for
SAT-based equivalence checking, and the tools that prove them at 32 bits
and beyond use algebraic reasoning over the adder structure instead,
which Reticle does not have. Below about 26 inputs exhaustive simulation
settles them; see `docs/arithmetic.md` for how the multiplier proofs
are arranged.

## Checking design assertions

`reticle verify` checks one-bit nets marked with `formal_assert` in the
flattened top. Use `formal_assume` to constrain traces and `formal_cover`
to ask for a witness. For example, save this as `mutex.v`.

```verilog
module mutex(input a, input b, output grant_a, output grant_b);
  assign grant_a = a;
  assign grant_b = b & ~a;
  (* formal_assert = 1 *) wire exclusive;
  assign exclusive = ~(grant_a & grant_b);
endmodule
```

```sh
reticle verify --expect-asserts 1 mutex.v
reticle synth --output mutex.rtl mutex.v
reticle verify --expect-asserts 1 mutex.rtl
```

Synthesis retains the marked nets and their drivers. Each instance of a
child property counts separately, even when two instances share an input.
Ordinary synthesis drops procedural assertions as simulation statements
with note `S0014`. To check processes directly, use `--lower-assertions`.

By default a design with no assertions reports `NO ASSERTS` and can still
succeed, for example when checking cover properties alone. In CI, use
`--require-asserts` to require at least one assertion or `--expect-asserts N`
for an exact count. A mismatch exits with status 1. Counts exclude
assumptions and covers. A count cannot detect one property replacing another.

### Immediate assertions

Use `verify --lower-assertions` to check source directly. The verifier
inlines the selected top and lowers processes before running the solver.
To save a reusable netlist, use `synth --lower-assertions` to turn an assertion into
a property at the point where it appears. For example, save this as
`invert.sv`.

```systemverilog
module invert(input a, output reg y);
  always_comb begin
    y = ~a;
    assert (y != a);
  end
endmodule
```

```sh
reticle verify --lower-assertions --expect-asserts 1 invert.sv
reticle synth --lower-assertions --output invert.rtl invert.sv
reticle verify --expect-asserts 1 invert.rtl
```

Each property observes the values of preceding blocking assignments.
In an `if` or ordinary `case` arm, it checks the condition only when that
arm runs. Each iteration of a statically unrolled loop gets a separate
property. A branch skipped at elaboration or on a constant condition
contributes none. The count from `--expect-asserts` reflects these rules.

A clocked assertion samples the state **before** the nonblocking updates
of the current edge. For example, save this as `sampled.sv`.

```systemverilog
module sampled(input clk, input en, output reg q);
  initial q = 1'b0;
  always @(posedge clk) begin
    if (en) begin
      q <= ~q;
      assert (!q) else $error("expected zero");
    end
  end
endmodule
```

Running `reticle verify --lower-assertions --expect-asserts 1 sampled.sv`
finds a failure at frame 1. With `en` high on two successive edges, the
first assertion sees zero and the second sees one. Each frame represents
one active edge. The value of the clock input in the trace is immaterial.

In the default `--init reset` mode and in `--init zero`, a flip-flop starts
at its explicit initial value when present. Otherwise its reset value
supplies the starting state if available. A reset asserted at an edge
affects the next frame. Use `--init free` to leave all starting bits free.

Each assertion can depend on **one input clock edge**, including its own
sampling edge. Rising and falling edges both work. Separate properties
may use different clocks. In that case the checker advances every domain
once per frame (`S0057`). The trace gives no information about their
relative timing. A property on `clk_b` that reads a register updated on
`clk_a` is rejected even if the path crosses another register, a memory
or a branch guard. Multi-clock checks also reject formal assumptions that
could couple the traces.

One asynchronous reset input can guard the whole process. Test its
active level in the first branch and assign only known constants there.
Put assertions in the other branch. The checker samples reset only on
active clock edges (`S0056`). It misses pulses between edges and cannot
check assertions triggered by reset itself.

Synthesis inlines instances for clocked assertions and for combinational
procedural assertions that may observe multiple clocked processes or cells.
A black box or `keep_hierarchy` boundary that prevents this check produces
`S0055`. This diagnostic also covers generated clocks, using a clock as
data and sharing a clocked blocking write with another process.

SystemVerilog accepts a plain immediate assertion or a diagnostic
`else $error(...);` with side-effect-free arguments. Deferred assertions,
pass actions and other failure actions produce `V0013`. VHDL accepts
concurrent assertions and assertions in combinational or recognised
clocked processes. Use the default severity or `severity error`. For example,
in a VHDL architecture with a bit input `a`, this checks one property.

```vhdl
process(all) begin
  report "status" severity error;
  assert a = a report "real assertion";
end process;
```

A standalone VHDL `report` is omitted with note `V0715`. Ordinary
simulation still executes it. Unsupported severity, postponed execution
and simulation timing in an assertion produce `V0701`.

Use one-bit conditions and bit-vector expressions without calls, memory
reads or literal X or Z bits. Write whole nets without delays. In
combinational processes use blocking assignments and assign locals before
reading them. An explicit sensitivity list such as `@(a or en)` or
`process(a, en)` must cover all external reads, including branch guards.
A temporary assigned before each read can be omitted. Incomplete lists
and unsupported process forms produce `S0055`. A VHDL process missing its
clock from the sensitivity list is rejected at elaboration with `V0701`.
The check does not model simulator event ordering or transient glitches.

### Fixed-cycle SystemVerilog properties

With `--lower-assertions`, a module-level `assert property` can check
one expression at an input clock edge or start an obligation on each
matching sample. This example checks every request two edges later,
including requests on consecutive edges.

```systemverilog
module response(input clk, rst, request, ready);
  assert property (@(posedge clk) disable iff ($sampled(rst))
                   request |-> ##2 ready) else $error("late response");
endmodule
```

`|->` starts the consequent on the current sample. `|=>` starts it on the
next one, so `request |=> ##1 ready` has the same delay. A leading `##N`
without an implication starts an attempt on every edge. The total delay
must be a constant from 0 through 1024. The pending bits start clear
under the default initialisation. With `--init free` they can start set,
so a failure can precede the first request in the trace.

A disabled sample cancels all pending attempts, skips checks due now
and starts none. Use `disable iff ($sampled(expr))` for a pre-edge value.
For a one-bit input, `disable iff (rst)` or `disable iff (!rst_n)` also
works with warning `V0026` because pulses between edges go unseen.
Unsampled internal disables, delay ranges, chained sequences, `$past`
and unsupported actions produce `V0013`.

For library callers, enable `lower_assertions` on the frontend
(`verilog::ElabOptions` or `vhdl::ElabOptions`) and on
`synth::SynthOptions`. The frontend checks source forms before elaboration
can discard timing, actions or the distinction between VHDL reports and
assertions. When reading existing `.rtl`, only the IR checks are available.
Enable this option only for IR whose assertion statements are intended to
be checked as properties.

## Across the technology-mapping boundary

`reticle synth --verify` compares the optimised netlist with a minimal
lowering of the same source. Both paths use the same process lowering and
the same snapshot of memory files. A proof therefore cannot detect a bug
shared by those paths. Compare source and netlist simulations to check
clock edges, memory ordering and startup behaviour.

Synthesis compares two versions of the same design. For a flip-flop
with the same name and width on both sides, `synth --verify` shares each
initial bit that is explicitly X on both sides. For `2'b1x` it checks
both versions starting at `10` and both starting at `11`. A mismatch on
a known bit still fails. Two other cases qualify for the same treatment.

* A split register qualifies if a single concatenation of flip-flop
  outputs directly reassembles the original net and every part's name
  agrees with its bit offset.
* A retained memory word qualifies if the memory name, dimensions,
  element type and word index agree on both sides.

Sharing applies only at frame zero. Clocked read-port state, Z bits,
later resets and next-state logic keep independent unknown values.

Use `synth --verify --independent-init-x` to include different initial
choices such as `10` against `11`. That stronger check can report
`S0031` for state alone, even if both versions drive the same output.
Library synthesis callers can set `SynthOptions::couple_initial_x` to
`false`. The general `formal::check_equivalent` API keeps independent
choices by default. Enable `EquivOptions::couple_initial_x` only when
matching names identify the same storage in both designs.

With `--lut` or `--gates`, `synth --verify` also checks the mapped logic
against the AIG it came from. `reticle fpga --verify` requests the LUT
mapping check in the device flow. This check covers the combinational
mapping step only. Primitive inference, placement, routing and the final
bitstream remain outside its scope. A mapping mismatch fails synthesis.
An inconclusive mapping check produces a warning.

Check design assertions on the generic netlist before gate mapping.
The mapping check has the library's truth tables. A later `reticle verify`
on the emitted gate netlist can encounter an unmodelled black box such as
`NOR2` and return `F0006`. For example, the following commands check
both the property and the mapping of the `mutex.v` example above.

```sh
reticle synth --output mutex.rtl mutex.v
reticle verify --expect-asserts 1 mutex.rtl
reticle synth --gates --verify --output gates.rtl mutex.v
```

A mapper that covered one cone wrongly therefore emitted wrong logic and
every test still passed. That happened: `ip/usb/usb_cdc_acm`'s CDC descriptor
set, mapped onto LUT4 and loaded on a Cynthion, answered a host with
`bInterfaceNumber` of its data interface as 0 where the sources say 1, and
the kernel refused the device. In simulation of the elaborated design the
same bytes were perfect. `src/synth/techmap/cuts.rs` has the defect.

`src/synth/techmap/verify.rs` closes it. The reason it can be a proof rather
than a sample is where it cuts: mapping's input is an AIG and its output is a
network of LUTs or library cells **over the same inputs**, so the two sides
are combinational circuits with one interface. That is decidable. The same
question asked one level out — the mapped module against the unmapped module —
is a *sequential* miter on any registered design, and on `usb_device_fs` it
is useless in both directions: bounded search to twenty frames finds nothing,
because reaching the descriptor ROM takes a USB enumeration and thousands of
cycles, and the induction does not close, so the answer is `Unknown`.

The check builds one AIG holding the original graph, the mapped network
expanded back into AND nodes (each LUT by Shannon decomposition of its
`init`, which is where a wrong `init` becomes a wrong cone), one output per
AIG output carrying the XOR of the two sides, and a last output that is their
OR. Then two tiers:

1. **Simulation** of `64 * sim_words` random patterns at once. A word in
   which the difference output is set is a counter-example, reported with the
   input assignment and the outputs it breaks. This is the tier that would
   have caught the descriptor ROM: the wrong cover disagreed on about one
   random vector in two thousand.
2. **Proof** by `synth::aig::fraig`, which merges only nodes it has proved
   equal — exhaustively for small cones, by SAT for the rest. Two sides that
   compute the same function collapse into each other and every difference
   output folds to the constant false.

Where to ask for it:

| Caller | How |
|---|---|
| `reticle synth --lut 4 --verify` or `reticle synth --gates --verify` | on by the same flag, after mapping |
| `reticle fpga --verify` | `FpgaOptions::verify_mapping`, reported in `FlowReport::mapping` |
| a library | `techmap::map_module_checked`, or `check_lut_mapping` / `check_gate_mapping` on a network directly |

**What it costs.** `every_block_maps_to_the_logic_it_was_mapped_from` in
`tests/ip_library.rs` maps all 34 library variants at LUT4 and LUT6 and proves
all 68, the largest being `rv32i` at 5552 AIG nodes and 2445 cells. In a
debug build that is **189 s** for mapping and proving together; when there were
62 of them it was 160 s against 84 s for the same mappings with the proofs off,
so a proof costs about as much as the mapping it checks, and the whole test is
half of what `footprints_match_the_documentation` already spends. Every one of
the 68 is proved, not merely unrefuted. The work is bounded by the graphs and by
`MapVerifyOptions`, never by a clock, which is what CI on a slower machine
needs.

Those counts are from when that paragraph was written, and `rv32i` is no
longer the largest. `rv32imac` with every extension and its iterative
multiplier is **14 147 AIG nodes and 5810 cells** at LUT4 (14 485 and 4187
as the 7 series maps), two and a half times `rv32i`, and it is proved in
each of the five mappings the test now makes of a block (measured
2026-12-01). With its single-product multiplier it is not in the test at
all: nothing that test maps puts a product on a DSP block, so it would be
proving a 33 x 33 multiplier in lookup tables, which nobody builds.

## A register split into parts

*11 December 2026.* `reticle synth --verify` closes its induction by
requiring registers of the same name and width to stay equal
(`EquivOptions::match_state_by_name`). `FfOpt` splits a register into
parts when its bits take different enables or resets — and since
`split_by_hold`, whenever a register is written in part — and the parts
are named after the whole and the bit each starts at: `r` becomes `r$8`
and `r$0`, `r$8` split again `r$8$4`. Nothing in the reference had those
names, so the parts went unmatched. That costs nothing when the register
is an output whole, since equal outputs pin it down, but a register some
of whose bits are seen only later — a high byte moved into the low one
by a state an input can put off for ever — left the induction nothing to
close on: `HIDDEN` in `tests/synth_partial_writes.rs` came back
*inconclusive* with the matching taken out (checked). The miter now
matches a part with the bits of the whole it names (`formal::equiv`,
`part_offset`), and it is proved. The matching reads names, so a register
that merely looks like a part adds a state property that does not hold:
that shows as a difference on `state r[15:8]`, which a person can judge,
never as a false proof.

The four shapes of that file were proved with or without the matching,
each register being an output whole. Two of them (`index`, `state`) were
inconclusive for another reason, checked by reading the verdicts: the
loop variable of a clocked `for` (`integer i`) is a register to process
lowering, written and never read, with no reset, so sequential
equivalence from reset had no initial state for it (`F0018`). The
reference now drops registers nothing reads before the check
(`src/synth/verify.rs`), which cannot change an output; every design that
loops in a clocked process was inconclusive before it.

## What neither check sees: a register's reset made synchronous

*11 December 2026.* An array reset asynchronously — `reg [4:0] a [0:15]`
cleared by a loop in the `if (!rst_n)` branch of `always @(posedge clk or
negedge rst_n)` — was built with a **synchronous** reset: `FDRE`/`FDSE`
with `rst_n` on `R` on the 7 series, `SB_DFFESR` on the iCE40,
`SRMODE="LSR_OVER_CE"` on the ECP5, `DFFRE` on Gowin, where the same reset
written on a vector gives `FDCE`/`FDPE` and their kin. No diagnostic said
so. The H.264 parser's context arrays showed it
(`ip/video/h264_parse/README.md`, *Resources*), and a survey of the library
afterwards found two blocks already shipping it: `sdram_burst`'s queues
and timers (111 element resets) and `rv64imac_debug`'s data and program
buffer registers (10). Both reset with the clock running, where the two
kinds of reset agree, so neither misbehaved that anyone saw; a reset that
falls with the clock stopped, or a reset released and re-asserted inside
a cycle, they would not have honoured.

**Where it happened** (checked, by reading the netlists of a four-element
case after each pass): process lowering. A plain register in the reset
branch becomes a flip-flop with an asynchronous reset, but an array
element's write was a clocked memory write port whichever branch it was
in, so the reset's writes became ports enabled by `!rst_n`;
`MemScalarize` made the array registers, and `FfOpt` read `mux(!rst_n, 5,
...)` as the synchronous reset it now was. Every backend then built
faithfully what it was given.

**Why the checks passed it.** Neither looks at that step:

- `every_block_maps_to_the_logic_it_was_mapped_from` (above) proves the
  mapped network against the **synthesised** netlist, which already had
  the synchronous reset, and it cuts the design at its flip-flops, whose
  outputs are its inputs and whose kind it does not compare. It would not
  catch this class by construction; nothing about it is weakened by
  saying so, and strengthening it would not help, because both of its
  sides are downstream of the change.
- `reticle synth --verify` lowers its reference with process lowering
  itself, which `src/synth/verify.rs` says it takes on trust, so both of
  its sides had the synchronous reset too. (Whether its sequential
  engine would tell the two kinds of reset apart at all was not
  looked at.)

What catches it is a comparison with the **source's** behaviour:
`tests/synth_async_reset.rs` simulates the elaborated design and the
synthesised netlist with the reset dropped while the clock is still, and
counts, per family, the flip-flops built with an asynchronous reset. With
the fix reverted it fails both ways (the netlist keeps what was written;
the count is 0 of 16).

**The fix.** Process lowering keeps a write in an asynchronous reset
branch apart (`proc::ASYNC_RESET_ATTR`) when it is a constant written
whole at a constant index, and `MemScalarize` makes it the word's
asynchronous reset; a write at a run-time index of such an array becomes
a write to every word under `addr == k`, and a read one a multiplexer,
since no memory can be reset that way. What cannot be built so is an
error, `S0046`, naming the memory: a reset branch writing a value or
index known only at run time, in part, or under a further condition, and
an array still a memory when synthesis is done (written on two clocks,
say).

## Not yet

The sequential case (bounded search and k-induction over a miter with
state) still solves each unrolling directly. Sweeping the combinational
logic of each frame is the natural extension. Reset-matched frames
unrolled from reset would sweep well, since corresponding registers
compute equal functions of the inputs. The induction step needs more:
its state equalities are assumptions, which an unconditional sweep
cannot use. That is the register-correspondence problem (van Eijk,
"Sequential equivalence checking based on structural similarities",
2000). This is left for later.
