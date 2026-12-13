# Simulation

`reticle::sim` is an event-driven, 4-state simulator over the IR's process
and cell forms. It flattens a hierarchical `Design` into an instance tree
and runs it under one scheduler that implements both the Verilog stratified
event queue and the VHDL delta cycle. It is sans-I/O: `$display` text, VCD data and
coverage come back as values, `$readmemh` / `$readmemb` read through a
caller-supplied `FileProvider` (the one synthesis reads through too), and
what `$writememh` / `$writememb` save comes back from
`Simulator::written_files`.

The API reference (`cargo doc --features sim`) has the per-item details; the
module docs of `sim`, `sim::assertion`, `sim::coverage` and
`sim::interactive` explain the designs. This document is the map.

## The model in one paragraph

Time is a `u64` count of the finest `timescale` precision in the design
(1 ps when none is given). One *time slot* runs the active, inactive and NBA
regions to quiescence, then the concurrent assertions, then the monitor
region (`$strobe`, `$monitor`). One pass through active / inactive / NBA is
exactly one VHDL delta cycle, so both languages share one loop; the only
per-language choice is whether the front end lowered an assignment as
blocking or non-blocking. Processes are run by an interpreter with an
explicit frame stack, so a `wait` saves a continuation without OS threads.

## Initial state in a netlist

Before evaluating any drivers or processes, the simulator reads the
`init` attribute on the output net of each flip-flop, latch and clocked
memory read port. This also sets the value visible through a directly
connected parent port. For example, a counter initialised to 3 reads 3
at startup and 4 after its first increment. A clocked memory read port
holds its own initial value until an enabled read loads a memory word.

Four-state storage without an initial value starts at `x`. An undriven
wire starts at `z`. Bits declared as two-state convert `x` and `z` to
zero. See `testdata/sim/state_init.rtl` for a worked example.

## What `x` costs

A cell's output should be `x` when the unknown bits of its inputs can change
it, and for no other reason. `sched::lut_output` states that rule exactly:

> the output is the value every input assignment consistent with the unknown
> inputs produces, and `x` when two such assignments disagree.

A lookup table is **not** one of the gate-level primitives IEEE 1364-2005 §7
tabulates, so there is no table to copy — but that rule, applied to the
primitives the standard does define, reproduces their tables: `0 & x` is `0`
and `1 & x` is `x` (§7.2's `and` table), `1 | x` is `1`, `x ^ 0` is `x`, and
a two-to-one multiplexer is the bit-by-bit merge of its two arms that
§5.1.13 gives the conditional operator. So the rule is not an extension of
the standard; it is what the standard already does everywhere it says
anything, written in a form that does not need a table per cell.

It is computed by restriction rather than by search. The known address bits
select a sub-cube of the truth table, which is a word mask over `init`, and
the surviving entries are known to agree when they are all ones or all zeros:
`k` word operations, no allocation and no enumeration, for any `k`. A fully
known address skips all of it and reads one bit of `init`, exactly as before,
so the hot path is unchanged.

**It used to answer `x` as soon as any address bit was `x`**, whether the
table's function read that bit or not, and that was measurably worse than
the cells a mapped netlist replaces. `CellKind::Mux` hands on the input its
select chose, so an unknown on the other arm is harmless; after covering,
that multiplexer is `lut` cells, and one unwritten byte of a packet buffer
used to silence a whole USB device. `tests/sim_lut_x.rs` holds the mapped
netlists that pin it, and `sched.rs`'s own tests check the restriction
arithmetic against an enumeration of the assignments for every three-input
function and every address over `{0, 1, x, z}`.

**What it costs: nothing measurable.** On one x86-64 box with `--release`,
an 8x8 multiplier mapped onto LUT4 (182 lookup tables), 2000 input vectors
through the event simulator, best of five runs, three samples of each build:

| Unknown bits of one operand | Before | After |
|-----------------------------|--------|-------|
| none (the hot path) | 7150–7270 vectors/s | 7230–7620 vectors/s |
| one | 18100–19310 | 18070–19260 |
| four | 19960–21320 | 20930–21260 |
| eight | 21050–21700 | 21490–21760 |

The two builds' spreads overlap at every row, so the restriction is below
this measurement's noise; the `--release` run of
`usb_descriptors_survive_lookup_table_mapping`, which simulates four mapped
USB devices at two lookup-table widths, took 3.71 s both before and after.
(The rows with unknown inputs are *faster* than the hot path because an `x`
that spreads stops nets toggling, which is scheduling the simulator then does
not do — they measure activity, not the rule.)

### Per-cell optimality is not network optimality

A covered netlist can still be more unknown than the logic it came from, and
no cell-by-cell four-state evaluation can fix that. Technology mapping
duplicates and merges cones, so the multiplexer whose select made the unknown
irrelevant may no longer exist as a cell: in `usb_device_fs` mapped onto
LUT4, two separate lookup tables each take the unwritten buffer's bit 7 and
`own_data` among their inputs and each genuinely depends on that bit, and the
dependence cancels only where they **reconverge** several cells later.
Restricting one table cannot see a correlation between two of them.

This was measured, not guessed: forcing that buffer's read to `0x00` and to
`0xFF` makes all eight of
`usb_descriptors_survive_lookup_table_mapping`'s mapped devices answer the
*same, right* descriptor bytes, so the descriptors do not depend on the
buffer at all and the `x` is pure pessimism — and the same run with the
buffer left unwritten still answers nothing. Deciding it would take ternary
analysis across the network (symbolic simulation, or one satisfiability
question per net), which is not what an event-driven simulator does. A
testbench whose design has a memory nothing wrote should **write it**:
`Simulator::memories`, `mem_len` and `set_mem` do that in four lines, and
`CompiledSim`'s `CompileOptions::zero_init` is the same answer for the
compiled engine.

### Where the simulator is still pessimistic, and where it is optimistic

Pessimism is safe and loses coverage; optimism invents a value and hides a
defect. Both are listed because the second is the one to be unhappy about.

| Cell or operator | What `x` does | Verdict |
|------------------|---------------|---------|
| `Not` `Buf` `And` `Or` `Xor`, the reductions | the IEEE §7.2–§7.3 tables, bit by bit | optimal |
| `Eq` `Ne` | `0` when some bit is known on both sides and differs, else `x` | optimal, and *better* than §5.1.8's letter, which says `x` whenever either operand has an `x` |
| `Mux` `Dlatch` | the chosen input; §5.1.13's merge when the select or enable is `x` | optimal |
| `Lut` | the rule above | optimal |
| `Lt` `Le` `Gt` `Ge` | `x` if either operand has any unknown bit | **pessimistic beyond the standard**: §5.1.7 says `x` when the relation is *ambiguous*, and `4'b1xxx > 4'b0111` is not. `Logic::relation` in `src/logic.rs` |
| `Add` `Sub` `Mul` `Div` `Mod`, `<<` `>>` `>>>` | all `x` if any operand bit is unknown | pessimistic, but §5.1 and §5.1.12 **require** it |
| `Pmux` | all `x` if any select bit is unknown | pessimistic, and the same shape of defect the lookup table had — though mostly unimprovable, since any assignment that sets a second select bit is `x` anyway. The one case it loses is a single unknown select bit over known zeros, which should merge like a `Mux`. Not a Verilog primitive; no mapped netlist in the corpus contains one |
| `MemRdPort` | all `x` for an unknown or out-of-range address | pessimistic; the same restriction would decide it when the reachable elements agree. An out-of-range select reading `x` is §5.2.1 |
| `Tristate` | all `x` when the enable is `x` | optimal without strengths; §7.11's `bufif` tables would give a *weak* `0` or `1`, which `Logic` does not model |
| `Dff` enable | an `x` enable **holds** `q` | **optimistic**: it might have loaded, so the answer is §5.1.13's merge of `d` and `q`, the way `Dlatch` already does it |
| `Dff` reset | an `x` reset counts as **inactive** | **optimistic**, same reason |
| `MemWrPort` enable | an `x` enable writes **nothing** | **optimistic**, same reason |
| `MemRdPort` enable (clocked) | an `x` enable **reads** | the opposite convention from `Dff`'s enable; one of the two is wrong |
| `Dff` clock | `x→1` and `0→x` both count as a positive edge | deliberately pessimistic, and what §9.7.1 asks for |

The three optimistic rows are the ones that could let a broken design pass,
and none of them is this round's: they are reported here so the next round
starts from a list rather than from a surprise.

## What the simulator refuses to run

A black box the design **declares** simulates: its outputs stay undriven and
one warning per instance says so, which is what an encrypted IP package or
an `.rtl` `blackbox module` is for. A module **nothing** declares does not.
Elaboration refuses it and names the instantiation, because running it
anyway would fill the box with `x` and let a testbench report a failure of a
design that is in fact fine — which is exactly what happened once, as
`FAIL: LED 1 is lit and no host has configured anything` from a healthy
design whose IP sources had been left off the command line. Reticle has no
library search path, so the fix is always to name the file that defines the
module. `docs/ir.md` has the rest of the line.

## Vendor cells: `--device`

A design that instantiates a 7-series primitive by name runs with
`--device` and any 7-series part:

```sh
reticle sim --device xc7a35t-cpg236 --top tb tb.v design.v
```

A module the design names and declares nothing of then comes from the
part's cell library: first `src/fpga/devices/xc7_cells.v`, the slice cells
a build also reads (lookup tables, flip-flops, latches, shift registers,
distributed memories), and then `src/fpga/devices/xc7_sim.v`, models of the
hard blocks that only a simulator reads — `IDDR`, `ODDR`, `OSERDESE2`,
`ISERDESE2`, `IDELAYE2`, `IDELAYCTRL`, `RAMB18E1`, `RAMB36E1`, the FIFOs on
one clock, `DSP48E1`, the global and regional clock buffers, `PLLE2_*`,
`MMCME2_*`, `STARTUPE2` and the IO buffers. A design's own
module of the same name always wins. Without `--device` such an instance is
refused, as above.

The lookup tables (`LUT1` to `LUT6`, their `_L` and `_D` forms and
`LUT6_2`) are in both files, and a simulation takes `xc7_sim.v`'s. The cell
library writes a table as `INIT[index]`, which is what a build maps, and an
index with an unknown bit reads `x` by the language's rule. xsim's tables
answer the value every entry such an index could name agrees on, and `x`
only when they differ; `testdata/sim/xc7/lut_unknown_inputs.v` holds the
models to what xsim printed. That was found on a routed netlist
(*The language corpus, synthesised by both*, in `docs/fpga-vivado-parity.md`):
Reticle's own build of the corpus's `v_alu` gave all `x` under Reticle's
simulator and ran correctly under xsim. The netlist has no combinational
loop, but it has a structural one: a `LUT6_2` whose `O5` is a propagate,
`a[7] ^ b[7]`, on `I0` and `I3`, and whose `O6` reads that propagate's sum,
`O[3]` of the `CARRY4` it feeds, on `I1`. `O5`'s truth table does not
depend on `I1`, so the silicon and xsim settle; under the language's rule
`O5` read `x` because `I1` was, `I1` was `x` because `O5` was, and no event
ever came to break it. With the models that resolve an unknown index, the
same netlist prints what the source does.

Each model was written from the user guides and then held to what
`xsim` prints with Vivado's own models for a testbench written here, byte
for byte; `testdata/sim/xc7/` has those testbenches and answers, and
`docs/fpga-vivado-parity.md` (*Simulating the hard blocks*) lists what each
covers, what the comparison found, and what is not checked or not modelled
(a FIFO on two clocks, among others). One behaviour every model
shares, because `xsim` has it: for the first 100 ns, `glbl`'s global
reset holds each block at its initial value and ignores its clocks, so a
testbench that clocks a block from time zero sees nothing happen until
then. The slice cells do not model it.

That difference was once read as two models being wrong. A comparison of
Vivado's netlists of the language corpus under Reticle's simulator found a
`RAMB18E1` reading zeros (`v_ram_b`, a memory with a byte enable per byte)
and a `DSP48E1` giving 0 with its pre-adder on (`vh_pipeline`); the xsim
runs it was held to released the global reset at time zero, and those two
testbenches did their work in the first 100 ns. Both configurations, as
Vivado wrote them, are now testbenches in `testdata/sim/xc7/`
(`ramb18e1_byte_write.v`, `dsp48e1_preadd.v`), each working through the
first 100 ns and after it, and Reticle prints what xsim prints with
Vivado's `glbl`, byte for byte: nothing inside the reset, the right words
and products after it (**measured**). Started after 120 ns, the two corpus
testbenches print what their sources do. Neither model was changed. What
remains is the line above: in the same netlists the flip-flops run from
time zero, where xsim holds them too.

## Driving a simulation from Rust

```rust
let mut sim = Simulator::new(&design, SimOptions::default())?;
let clk = sim.net("top.clk").unwrap();
let q = sim.net("top.q").unwrap();
sim.set(clk, Logic::from_bool(true));
sim.run_for(sim.ticks(Delay::new(5, TimeUnit::Ns)));
assert_eq!(sim.get(q).to_u64(), Some(1));
```

`set` writes a net as a process would; `force` overrides it until `release`.
`run_until`, `run_for`, `step` and `run` advance time and return when the
target is reached, `$finish` runs, `$stop` pauses or a breakpoint fires.

## Waveforms

`enable_vcd` starts a VCD capture that `vcd` returns as text and
`disable_vcd` ends; `enable_fst` starts the binary equivalent, written by
`dump_fst` in GTKWave's FST format. Both record exactly the changes the
propagation path sees.

## Assertions

Immediate assertions (`assert (expr)`, VHDL `assert ... report`) are IR
statements, or an `if` when a Verilog one has a pass action or a fail
action other than `$error` (see below), and need nothing extra. *Concurrent* assertions are added to a
running simulation:

```rust
let id = sim.add_assertion_text(
    "no_push_when_full: assert property (@(posedge clk) full |-> !push);",
    span,
)?;
sim.run();
assert_eq!(sim.assertion_results()[id.index()].failures, 0);
```

A property is compiled to an automaton over boolean predicates: each
sequence becomes an NFA whose transitions consume one clock cycle, and the
property-level operators that an automaton cannot express (`not`, `and`,
`or`, `|->`, `|=>`) sit in a small tree above it. One attempt starts at
every clocking event and all live attempts step in lockstep, so
`a |-> ##2 b` restarted every cycle tracks several attempts at once and each
failure names its own start time and cycle.

Values are *sampled*: a cycle reads the values the nets had at the start of
the time slot the clock edge occurred in (the preponed region of IEEE 1800
§4.4). A boolean that evaluates to `x` or `z` is not a match.

### The supported subset

| Layer      | Supported |
|------------|-----------|
| Booleans   | `!` `~` `&&` `\|\|` `->`, `==` `!=` `===` `!==` `<` `<=` `>` `>=`, bit and part selects, literals, `$rose` `$fell` `$stable` |
| Sequences  | `##n` `##[m:n]` `##[m:$]` `##[*]` `##[+]` (including the `##0` fusion), `[*n]` `[*m:n]` `[*m:$]`, `[->n]` `[->m:n]`, `and`, `or`, `intersect`, `throughout`, `within`, PSL SERE braces `{a; b}` and `{a : b}` |
| Properties | `\|->`, `\|=>`, `not`, `and`, `or`, PSL `always` and `never`, `@(posedge clk)` / `@(negedge clk)` / `@(clk)`, `disable iff (expr)` |
| Directives | `assert`, `assume`, `cover`, with an optional `label:` |

Not supported, and rejected with a diagnostic: `[=n]`, `first_match`,
`s_eventually`, `eventually`, `until` and its variants, `nexttime`,
`accept_on` / `reject_on`, `restrict`; `$past` and the other sampled value
functions; sequence and property *declarations* with formal arguments or
local variables; sequence method calls (`.triggered`, `.matched`);
multi-clocked properties; empty matches (`[*0]`); action blocks
(`else $error(...)`); `expect` and deferred assertions.

A failing `assert` is an error `Diagnostic` and a failing `assume` a
warning; both carry the property's span, the attempt's start time and
cycle, the cycle the failure happened in, and the sampled value of every net
the property reads. A `cover` reports nothing and counts its matches. No
concurrent assertion ends the run.

The Verilog front end keeps property text as `RawTokens` rather than
parsing it. `sim::assertion::property::from_assertion` is the bridge from a
parsed `ast::Assertion` to a directive, so the simulator gained SVA without
the front end changing.

## Coverage

`SimOptions::coverage` turns on collection; with it off nothing is
allocated and nothing is recorded.

- **Line coverage** counts executions per statement, keyed by span. Every
  statement of every instantiated module starts at zero, so the report
  tells "never ran" from "not in the design".
- **Toggle coverage** records, per net bit, whether it was seen going `0`
  to `1` and whether it was seen going `1` to `0`. Transitions through `x`
  or `z` are not toggles.

`Simulator::coverage()` returns a `CoverageReport`, which renders two ways.
Both take the `SourceMap` the design was parsed from, since the simulator
holds spans, not line numbers:

- `render(&map)` — percentages per file and per module, then the uncovered
  lines and the untoggled bits.
- `to_lcov(&map)` — the LCOV `.info` format every coverage viewer reads.
  Statements become `DA` records; toggles become `BRDA` branch records, two
  per net bit (branch `2 * bit` for the rise, `2 * bit + 1` for the fall)
  on the line the net is declared on.

Both outputs are sorted, so a golden file compares byte for byte.

## Interactive mode

`sim::interactive::Session` is a command interpreter over a `Simulator`.
It is sans-I/O like everything else: `Session::execute(&str)` returns a
`Response` (the lines to show) or a `SessionError`, and
`Session::complete(&str)` supplies tab candidates. The CLI is a loop around
it.

| Command                  | What it does                              |
|--------------------------|-------------------------------------------|
| `run [time]`             | run for `time`, or to the end             |
| `step`                   | run one time slot                         |
| `continue`               | run to the end, a breakpoint or `$stop`   |
| `break <net> [value]`    | stop when the net changes (to `value`)    |
| `delete [id]`            | remove one breakpoint, or all of them     |
| `force <net> <value>`    | override a net                            |
| `release <net>`          | drop the override                         |
| `print <net>`            | show a net's value                        |
| `watch <net>`            | report every change of a net              |
| `dump on` / `dump off`   | start or stop VCD capture                 |
| `memory <name>[<index>]` | show memory contents                      |
| `scope [path]`           | show or set the scope names resolve in    |
| `where`                  | scope, module, time and run state         |
| `time`                   | the current time in ticks                 |
| `help`                   | the command list                          |
| `quit`                   | end the session                           |

Times are ticks of the simulation precision or carry a unit (`100ns`);
values are Verilog literals (`1'b1`, `8'hff`, `42`); net names are
hierarchical or relative to the current scope.

Breakpoints belong to the simulator (`Simulator::add_breakpoint`), not to
the session: they are checked where a change is propagated and stop the run
at the *end* of that time slot, so the design has settled when the prompt
comes back.

## Compiled fast mode

`sim::compiled` is the other trade for the same designs. Where the event
simulator is general — 4-state, delays, a queue run to quiescence — the
compiled engine assumes the design is *synchronous* and *two-state safe*,
proves it, and lowers it once to a flat list of operations over a register
file of `u64` words. A cycle is then three straight-line passes and no
queue at all.

```rust
use reticle::sim::compiled::{CompileOptions, CompiledSim};

// The counter has no initial value, so say what uninitialised means.
let options = CompileOptions { zero_init: true, ..CompileOptions::default() };
let mut sim = CompiledSim::new(&design, options)?;
let rst = sim.net("counter.rst").unwrap();
let q = sim.net("counter.q").unwrap();
sim.set(rst, Logic::from_bool(true));
sim.step();                 // one clock edge
sim.set(rst, Logic::from_bool(false));
sim.run_cycles(20);
assert_eq!(sim.get(q).to_u64(), Some(20));
```

`CompiledSim` keeps the event simulator's names and handles — it *is* built
on the same elaboration — so `net`, `memory`, `nets`, `memories`,
`net_name`, `get`, `set`, `get_mem`, `set_mem`, `mem_len`, `output`,
`messages`, `status` and `finished` mean exactly what they do there.
`run_cycles(n)` replaces `run_for(ticks)`, `step()` is one clock edge
rather than one time slot, `time()` counts cycles, and `get` takes
`&mut self` because it settles the combinational region first if an input
changed. A design with several clocks is driven the event simulator's way
instead — `set` each clock, then `advance()` — as
[Several clocks](#several-clocks) says.

### One cycle

1. **Settle** — run the combinational operations in topological order. One
   pass, because the order was computed at compile time.
2. **Edge** — compute the next value of every register, the memory writes
   and the surviving side effects. Nothing is visible yet.
3. **Commit** — make the next state current in one `copy_within` and apply
   the memory writes. Committing all at once is what makes a cycle-based
   run agree with non-blocking semantics without modelling them.
4. **Resets** — after every settle, each asynchronous reset that has
   become active forces its registers; if that changed one, settle again
   (below).

**Not every operation runs in every cycle.** Each of the two lists is
cut into groups of 48 consecutive operations, and a group is left out
when every word it reads from outside itself — and every memory it
reads — is what it was when the group last ran. The program is in
single assignment form, so what the group wrote then is still there and
is what it would write now. A design that mostly waits on a clock
enable is mostly left out. Two kinds of group always run: one that
queues a memory write or a side effect, and one that writes into the
register region or a word something else also writes (neither of which a
lowered program has; the resets, which do write the register region,
are a list of their own that is not cut into groups). A group that has run eight
cycles in a row is run for the next twenty-four without being asked,
so a design that is all activity pays little for the question.
`set` on a net the program drives makes everything run once, so that
the next settle overwrites it as it always did. `set_skipping(false)`
runs every operation every cycle — the reference — and `digest` hashes
everything the engine holds, which is how the two are compared;
`activity()` says how many groups ran and how many did not.

### Several clocks

Every clocked process and cell belongs to a **clock domain**: the set of
clock edges it runs on. That is usually one edge of one net, but may be
both edges of one net (a register on `posedge clk` and another on
`negedge clk` are two domains; a process on `posedge clk or negedge clk`,
or on every change of a one-bit net, is one domain with two edges) or
edges of several nets (`posedge a or posedge b`). Lowering emits each
domain's operations as one stretch of the edge list and allocates its
registers as one run of the state block, so an edge runs and commits
exactly the domains it fires, and the commit is one `copy_within` a
domain.

With one domain, `step()` takes its edge whatever the clock net holds,
as it always has. With several, the testbench drives every clock with
`set` and calls `advance()`, which is one time slot:

1. **Settle.** A clock out of logic on inputs (`assign g = clk & en`) has
   its value here; so an input change alone can make an edge on it.
2. **Edges.** Bit 0 of every clock against its value at the last call
   (the event simulator's edge test is on bit 0 too): `0 -> 1` fires the
   rising-edge domains, `1 -> 0` the falling ones, any change the
   any-change ones. Clocks changed in the same call are **simultaneous**.
3. **Edge and commit** of the fired domains only. All of them compute
   from the state before any commits, and then all commit — which is the
   event simulator's time slot, where every process the edges woke runs
   in the active region before the non-blocking region lands any of their
   assignments. A process on two edges that come together runs once.
4. **Resets**, as below.

Only the value at the call counts: a clock set high and low again between
two calls has no edge. `time()` counts calls to `step` and `advance`.

**A clock the design's own state produces runs in rounds.** A divider
(`div <= ~div` on `clk`, and processes on `posedge div`), a gate on a
registered enable (`assign g = clk & en_q`), a ripple counter whose
stages each run on the falling edge of the one before: such a clock
changes at the commit of another domain, and the event simulator runs
what it clocks in the next delta of the *same* time slot, after that
commit. `advance` does the same. After the commit it settles, looks at
every clock again, and runs the domains whose clocks changed as another
round, which reads the state the commit left and commits in its turn,
until a round changes no clock and fires no reset. A ripple counter of
four stages, with a process on its top stage, is five rounds in one
call. Each round is one delta of the event simulator: an asynchronous
reset a commit raises is found in the settle after it, its value read
from the state the next round's edges read, and its force lands with
that next round's commit. A design whose clocks all come from inputs
never runs a second round: after its commit it settles as it always did
(not measured, since nothing on that path is new but the test for it). A
slot whose rounds do not end (a clock that keeps toggling itself) stops
after twice as many rounds as there are domains and resets, with an
error, as the event simulator stops at its limit of events a slot.

What a later round may read is narrower than what the first may. A
register read directly has the value the earlier rounds committed: the
event simulator lands every non-blocking assignment of a delta before
any process of the next one runs. **A net of logic on such a register
does not have one answer**: in the event simulator its driver is queued
in the same active region as the process the new edge wakes, and which
runs first decides whether the process reads the old value or the new
one. `a_read_through_logic_at_a_generated_edge_is_a_race` shows it on
the event simulator itself: a process on `posedge div` reading `cnt`,
which the same commit counts, gets the new count directly; through one
gate it gets the old count when the writing process assigns `div` before
`cnt` and the new one when it assigns `cnt` first; through two gates it
gets the old count either way. No order a compiled engine could fix
would copy that, so such a read is refused, by the process, the net and
the clock, as `GeneratedClock`: a process or cell on a clock out of the
design's state that reads logic on another domain's registers, or on a
memory. Logic on its own domain's registers, or on inputs only, has not
changed in the slot before its edge and is taken; so is a cell's clock
pin. (`racy` in `generated_clock.rtl` is the shape refused, and stays in
the census as refused.)

**What this said before, and why it changed.** It said a clock out of a
register or a memory, directly or through logic, is refused by name
(`GeneratedClock`), because "this model has one round", and that rounds
"would fall out of the model as a loop — settle, look at the clocks
again, run what changed — but which values the second round's processes
see then depends on how the event simulator orders a commit's fan-out
against the processes it wakes, and that is not something this engine
has been checked against". It has been now, and the answer split in two:
for a register read directly the order does not matter, because the whole
of a delta's non-blocking region lands before the next delta runs
anything; for logic on such a register it does, and that part is still
refused, with the reason narrowed to say which read it is. The probe
that showed it, a divider read directly, through one gate and through
two, was run on the event simulator before the engine changed, and
became the race test. The tests that pin the event simulator's side assert its values
alone, so they say the same whatever the compiled engine does.

The same change moved where a reset raised in the slot of an edge reads
its value. The engine used to note only a reset's *release* in the
settle before an edge and find a rise in the settle after the commit,
which computed the reset's value from the state the edge had just
committed. The event simulator's reset process runs in the slot's first
delta, beside the processes the edge woke, and reads what they read: with
one clock that never showed, because the process a reset belongs to runs
at its own edge and takes its reset branch from the state before either
way; with two it did, and
`a_reset_with_another_clocks_edge_reads_the_state_before_it` (a reset of
a register on `a` whose value is a register on `b`, raised with `b`'s
edge) read 9 where the event simulator reads 5. A reset found in the
settle before an edge now computes its value there and lands with the
edge's commit, which is the same thing a round does.
**Checked**, for clocks the design makes, in `tests/sim_compiled.rs`
against the event simulator. Two tests pin the event simulator's side
alone: `the_event_simulator_takes_a_generated_edge_in_the_slot_that_made_it`
(a ripple counter has counted a whole edge, carries included, by the end
of the slot; a process on a divided clock reads what that slot's earlier
commits left) and the race test above. `generated_clocks_agree_under_random_stimulus`
runs the four eligible modules of `testdata/sim/compiled/generated_clock.rtl`
— a divide-by-2 then divide-by-3 chain with processes on both edges of
both divided clocks, two clocks gated by registered enables (one taken at
the falling edge, glitch-free, and one at the rising edge, whose gated
clock rises and falls a round after the edge that made it), a four-stage
ripple counter with an asynchronous clear, and `resync`, a reset out of a
register raised in the same commit as a divided clock's edge — for
20 000 time slots each, the one input clock flipped in three slots of
four and the other inputs changed in the fourth, every net and memory
element compared after every slot, and asserts that the values each
module is about moved. The corpus sweeps run the same modules too.
`a_reset_with_another_clocks_edge_reads_the_state_before_it` holds the
reset change above.

Six faults were planted to see them caught. Taking no second round
(generated edges a slot late), and committing every domain in a later
round, were each caught by the random test and both corpus sweeps; the
second also by the unit test `a_generated_clock_runs_in_a_second_round`.
Not refusing the race made `racy` eligible, and the sweeps then found
`racy.snap` diverging within ten slots, besides the race test's and the
census's own failures: the compiled engine's settled answer is not the
event simulator's there, which is the refusal's reason measured rather
than argued. Finding a reset raised with an edge only after the commit
was caught by the cross-clock reset test (compiled 9, event 5) and by
`asynchronous_resets_agree_under_random_stimulus`. Forcing a round's
resets before its edges ran was caught only once `resync` was added for
it — no other module raises a reset in a later round. Running the side
effects of combinational processes again in every round was **not**
caught: no module here has one, and the event simulator counts them its
own way anyway ([What it does not do](#what-it-does-not-do)).

What these would not catch: a glitch, a clock that changes and changes
back within one settle — the event simulator may see two edges where
the engine, which looks only at settled values, sees none; none of these
clocks can make one, since none has two paths from one change. Nor a
domain that fires twice in one slot reading its own registers through
logic, a reset forced by a later round that changes a clock in the same
commit as an edge does, or an input changed in the slot of an edge. And
`set` followed by `get` with no `advance` between settles and forces
resets but takes no edge: a reset that changes a generated clock between
two calls has that edge taken at the next `advance`, where the event
simulator takes it in the reset's own slot.

**Checked**, in `tests/sim_compiled.rs` against the event simulator:
`several_clocks_agree_under_random_stimulus` runs every module of
`testdata/sim/compiled/multi_clock.rtl` (two clocks crossing with a
synchroniser and a memory, both edges of one net, a gated clock, three
clocks with a process on two of them, the cell form, and one expression
at two clocks' edges) for 20 000 time slots each, a quarter changing the
inputs and the rest flipping each clock with even odds (at least one),
so that with two clocks both change together in three slots out of
sixteen, and more often with three; every net and memory element is
compared after every slot. `a_dual_clock_fifo_agrees_while_it_carries_data`
does the same for `ip/memory/fifo_async` with its resets released, and
asserts that it went full and empty and carried over a thousand words
each way; `cdc_pulse`, `ram_sdp` and `fifo_async` are among the IP blocks
the library sweep compares too. `advancing_one_clock_by_hand_agrees_with_the_event_simulator`
runs every one-clock corpus design through `advance` instead of `step`.
Four faults were planted to see them caught, and each was, by the first
of those tests and by others: every domain committed at every edge; one
domain at a time, seeing another's commit from the same slot; only one
of several simultaneous edges taken; and a value computed at one domain's
edge reused at another's (caught only after `shared` was added to the
file for it — the other modules had no expression in common between
domains).

What they would not catch: an input changed in the same slot as an
edge, which the testbench never does on purpose, because the event
simulator's answer then depends on the order it runs processes in; two
domains writing one memory element in the same slot, which no module
does; and the order of `$display` output when several domains fire
together, which comes domain by domain here and in process order there.

**Measured**, by the `#[ignore]`d `cycles_per_second`, which times a
design with several clocks in time slots (each flips the first clock,
and clock `i` also one slot in `i + 1`; the inputs change every fourth
slot): `ip:fifo_async`, 24 comb and 35 edge ops, 14 registers, ran
**1.43 M slots/s on the event simulator and 5.39 M on the compiled
engine, 3.8 times** (one run, `--release`, an x86-64 box shared with
other builds at a load near 17; read the ratio). What a one-clock
design pays for domains — one test per group of operations, one per
commit — has not been measured on its own: the same run's one-clock rows
are not a before-and-after, since the table below is from another
machine and some of its designs have changed since.

### Asynchronous resets

A reset is the one thing in a synchronous design that happens between
edges. The compiled engine looks at every asynchronous reset after every
settle, from the settled values, and a reset that has **become active**
since the last look forces its registers, and the memory elements its
reset arm writes, to their reset values; when that changed something,
the combinational region settles again, as many times as forcing keeps
changing something. Each reset reads its condition and value before any
reset of that pass forces anything, as every process an edge wakes runs
before any of their non-blocking assignments lands. The cases:

| | Event simulator | Compiled engine |
|---|---|---|
| asserted between edges | the process runs on `negedge rst_n`, at once | forced at the next settle (a `get` is one), before the next edge |
| released between edges | `posedge rst_n` is not in the list: nothing | nothing until the edge |
| held across an edge | the body takes its reset branch | the same: the edge reads the reset as the body does |
| held, with a second control (`set`) | runs on the edges of each, not their levels: releasing the reset leaves it reset until the next clock | the same, because a reset fires on its rise, not its level |
| changed together with the clock edge | the edge samples the old values; the reset process runs beside it, reads the same, and its assignments land with the edge's | `set` then `step`: found in the settle before the edge, its value read there, forced with the commit: the same (it used to be found after the commit, and read its value there) |
| raised by logic the edge changes (`rst_n & run`, `run` cleared at the edge) | acts right after the edge | the settle after the commit, the same |
| rising and falling between two settles, or a glitch inside one | may act on it | not seen |
| resets re-triggering each other forever | stops at its limit of events a slot | stops after one settle more than there are resets, with an error |

The condition may come out of logic, a synchroniser or the register it
resets, the value may read anything, and a reset arm may clear a memory.
What a settle costs for it: the conditions and their edge detectors on
every settle, and the values and forces only when one fired. On the
RV64 SoC with its H.264 decoder that is 1 590 reset operations, of
which a settle with nothing firing runs the conditions alone.

**What this section said before, and why it changed.** It said a reset
"is applied *before* the settle, since that is where it happens in the
event simulator; its condition and value therefore have to come from an
input or a register, not from combinational logic". That was a
restriction of the engine's design, not of the event simulator, and it
kept `h264_accel` off the compiled engine (its decoder's reset is
`rst_n & dec_run`). Running the resets before the settle also made each
one a level: it forced its registers on every settle while active, which
the event simulator does not do, and on the shapes in
`testdata/sim/compiled/async_reset.rtl` it diverged from the event
simulator three ways — a set behind a reset that took over when the reset
fell, a reset value that followed its input while the reset was held, and
a self-clearing register whose own force hid its pulse from a second
reset (checked: those tests run against the engine before the change).

**Checked**, three ways, all in `tests/sim_compiled.rs` against the event
simulator: the corpus sweep runs every module of `async_reset.rtl` for
2 000 random cycles; `asynchronous_resets_agree_between_edges_and_at_them`
walks each through the cases of the table and asserts the values the
cases are about; `asynchronous_resets_agree_under_random_stimulus` changes
one input, or takes one edge with or without an input in its time slot,
four thousand times a module, comparing every net and memory element
after every step (and was run once at 200 000 steps a module, all
agreeing). Each fault planted to see it caught was: resets as levels
(`setreset` diverges after `rst = 0`), the forces interleaved with the
values (`pulse.hit`), and no note taken of a release in the settle before
an edge (`gated.q`, by the random test only).

Two more shapes the engine used to refuse, both because of how the
Verilog elaborator writes things, are taken now:

- **An indexed part-select's padding.** `v[8 * i +: 8]` with a signed `i`
  is elaborated as `{v, 7'bx}[8 * i + 7 +: 8]`, so that a slice reaching
  below the operand reads `x` there. Those bits are outside the operand,
  which this engine reads as zero everywhere else, so a padding part that
  is all unknown bits is taken as zeros; any other unknown literal is
  still refused.
- **A function's temporaries.** A function called inside an `if` is
  inlined, and its arguments and result become nets the process assigns
  only in that branch: in the event simulator they keep their value
  elsewhere, which looks like a latch. A net only the process itself
  reads, and only where it has assigned it, cannot be seen keeping its
  value by any other logic, so it is not refused; `get` on it outside the
  branch reads its time-zero value where the event simulator reads the
  last one. A net nothing reads at all is still refused, since then `get`
  is its only reader.

### Eligibility

`compiled::check(&design, options)` returns a `Plan` or one `Ineligible`
per obstacle, each naming the object and its span — "it was slow and I do
not know why" is the worst outcome a fast mode can have. A design has to
be:

| Requirement | What breaks it |
|-------------|----------------|
| every process combinational, clocked or a time-zero initialiser | a `free` process, a `wait`, a delayed assignment |
| every clock driven from outside, or from the design's state and read only where that is not a race | a process on a clock out of the design's state that reads logic on another domain's registers or on a memory; a process on every change of a vector; a cell whose clock is an expression rather than a net |
| no level-sensitive storage | a `dlatch`, or a combinational unit that leaves a bit unassigned on some path, of a net another unit or a port reads |
| one driver per bit | two drivers of the same bit, `tristate`, an unresolved black box |
| no combinational loop | a cycle among the combinational units |
| no race between processes | a clocked blocking write another clocked unit reads, or one net a process assigns both blockingly and non-blockingly |
| no `x` or `z` that matters | a literal with unknown bits, a state element still unknown after time zero |

`CompileOptions::zero_init` answers the last one for registers and
memories that nothing initialises: without it `check` refuses rather than
guessing.

**What the clock row said before, and why it changed.** It was "one
clock, driven from outside", refusing "two clock nets, both edges of one
net, a clock the design generates": the engine had one edge list and
committed every register at every `step`. Clock domains took the first
two out ([Several clocks](#several-clocks)). None of the corpus modules
in `compiled_eligibility.txt` was refused for its clocks, so the census
only gained `multi_clock.rtl`'s six; the designs that moved are in `ip/`:
`cdc_pulse`, `ram_sdp` and `fifo_async`, each two clocks, now in the
library sweep of `the_two_engines_agree_on_the_eligible_ip_blocks`,
which asserts that they qualify. (That they did not before is read from
the old `scan`, which refused any second clock net; it was not run.) A
process on `posedge a or posedge b` was refused as well before, and is a
domain now.

After that the row was "every clock driven from outside, directly or
through logic on inputs", refusing "a clock out of a register or a
memory (a divider, a gate on a registered enable)". Rounds of edges in
one `advance` took that out, but for a read through logic on another
domain's state at such a clock's edge, where the event simulator's own
answer depends on its process order ([Several clocks](#several-clocks)).
No corpus module and no top of `ip/` was refused for a generated clock,
so the census only gained `generated_clock.rtl`'s four modules, three
eligible and `racy` refused, and nothing else moved. For `ip/` that was
checked rather than assumed: every module declared under an `rtl`
directory, 242 tops, was run through `check` with the new rule and again
with the old one put back, and the two listings are identical (226
eligible). The library's generated clocks (`i2s_bclk`, `sclk_q`,
`scl_q`, `sd_clk_q` and the like) go to pins; nothing inside clocks on
them.

### What it does not do

No time (`time()` is cycles; `$time` and the other system functions are
refused at check time rather than returning something wrong), no `x` or
`z`, no wire resolution, no concurrent assertions, no coverage, and **no
waveform** — there is no VCD or FST from compiled mode, and a run that
needs one belongs on the event simulator. Three places where the 4-state
simulator yields `x` have no two-state answer and resolve as zero: a
select outside its operand, division or remainder by zero, and a `Pmux`
with several select bits set (which takes the lowest). Immediate
assertions, `$display`, `$write`, `$info`, `$warning`, `$error`, `$fatal`,
`$finish` and `$stop` do survive, a report printing the line the event
simulator prints, and `$display` is formatted by the same code the event
simulator uses — but
they all run once per `step()` or `advance()` (a clocked process's, at
its domain's edges only), where the event simulator runs the ones
in a combinational process once per delta cycle the process is triggered
in, which may be more than once or not at all.

### Measured: leaving idle operations out, on a console

`examples/snes`'s console is 7 408 combinational and 15 785 edge
operations, 544 registers and 26 memories, and most of it moves once in
4, 16 or 84 clocks. `cargo test --release --test snes_oracle
the_console_s_simulation_rate -- --ignored --nocapture` prints, in one
process, the clocks a second with groups left out and with every
operation run: **27 053 against 7 369, 3.7 times**, with 87 % of the
groups left out (one run, an Apple-silicon machine under heavy load from
other work; read the ratio). A sample of the process before the change
was all `exec` and `resize`: an interpreter, running operations whose
inputs had not moved.

`leaving_out_idle_operations_changes_nothing_on_the_console` is the
proof it changes nothing: the console twice, with and without, the
digests equal after each of the first 3 000 clocks, at intervals to
30 000, and over every memory at the end. It would not catch a
difference in a state those clocks do not reach.

What is still on the table, unmeasured: groups cut at the boundaries of
the processes they came from rather than every 48 operations; the cost
of an `exec` itself, which the list below is about.

### Measured speed-up

`cargo test --release --features sim,verilog --test sim_compiled --
--ignored --nocapture` prints this table. Each timed loop runs five times
and the fastest is kept, because a slow repetition measures the machine
and not the engine; the numbers are still from one x86-64 box with
`--release` and `lto = "thin"`, so read the ratios, not the absolutes.
Both loops include the cost of driving the inputs through `Logic`, which
a real testbench also pays.

| Design | Program | Event sim | Compiled | Speed-up |
|--------|---------|-----------|----------|----------|
| `testdata/synth/counter_en.rtl` | 0 comb + 12 edge ops, 2 regs / 9 bits | 2.12 M cycles/s | 12.26 M cycles/s | 5.8x |
| `testdata/synth/fsm.rtl` | 1 comb + 26 edge ops, 1 reg / 2 bits | 2.39 M cycles/s | 7.01 M cycles/s | 2.9x |
| `testdata/synth/adder_tree.rtl` | 12 comb ops, no state | 0.49 M cycles/s | 20.30 M cycles/s | 41.6x |
| `testdata/synth/ram_regread.rtl` | 2 comb + 4 edge ops, 1 reg / 8 bits, 16x8 RAM | 1.77 M cycles/s | 11.28 M cycles/s | 6.4x |
| `testdata/synth/mux_tree.rtl` | 13 comb ops, no state | 2.47 M cycles/s | 9.23 M cycles/s | 3.7x |
| `testdata/synth/counter_en.cells.rtl` | 2 comb + 6 edge ops, 2 regs / 9 bits | 0.72 M cycles/s | 5.31 M cycles/s | 7.4x |
| `ip:uart_tx` | 7 comb + 40 edge ops, 4 regs / 31 bits | 1.22 M cycles/s | 4.07 M cycles/s | 3.3x |
| `ip:uart` | 18 comb + 126 edge ops, 13 regs / 72 bits | 0.42 M cycles/s | 1.65 M cycles/s | 3.9x |
| `ip:fifo_sync` | 18 comb + 21 edge ops, 3 regs / 18 bits, 16x8 RAM | 0.59 M cycles/s | 5.19 M cycles/s | 8.8x |
| `ip:spi_master` | 17 comb + 90 edge ops, 10 regs / 53 bits | 0.56 M cycles/s | 2.09 M cycles/s | 3.8x |
| `ip:i2c_master` | 21 comb + 220 edge ops, 14 regs / 41 bits | 0.40 M cycles/s | 1.07 M cycles/s | 2.7x |
| `ip:axil_gpio` | 26 comb + 97 edge ops, 13 regs / 148 bits | 0.32 M cycles/s | 1.82 M cycles/s | 5.6x |

So: three to ten times on the IP blocks, and forty on a design that is
nothing but combinational logic. Two caveats before the analysis. The two
`counter_en` rows swing between runs — 2.2x to 8x for the process form,
9x to 30x for the cell form — because those programs are six to twelve
operations long and what is really being timed is the stimulus; the rows
with more than about twenty operations repeat to within a few percent.
And "M cycles/s" here is a cycle of *this* harness, one input vector and
one clock edge, not a wall-clock claim about any particular design.

Where the rest of the time goes is worth saying plainly, because 3x is
not the order of magnitude a compiled simulator is supposed to be worth:

- **Driving the inputs is in the loop, and it allocates.** Every `set`
  takes a `Logic` by value, and cloning one out of the stimulus pool
  allocates two `Vec`s. On `counter_en` that is six allocations per cycle
  against twelve engine operations, which is both most of the compiled
  time and the reason that row is not repeatable. Both engines pay it, so
  it understates the ratio rather than inflating it — but it means the
  small rows measure the allocator.
- **These designs are tiny.** The event simulator's per-cycle cost is
  dominated by scheduling, which is roughly constant; the compiled
  engine's is proportional to the program. On a twelve-operation block the
  constant is most of the event simulator's time and the ratio is large
  (`adder_tree`); on a two-hundred-operation block it shrinks
  (`i2c_master`). The advantage should grow again with design size,
  because the event simulator re-evaluates a net every time one of its
  inputs changes while the compiled engine evaluates it exactly once — but
  that needs a design big enough to measure, and the corpus has none yet.
- **The lowering is not an optimiser.** A `case` becomes a chain of
  guarded merges, one `Mux` per arm per assigned signal, which is why
  `i2c_master` needs 220 operations per edge for 41 bits of state.
  Constant folding and common subexpression elimination run, and nothing
  else: no dead-value elimination, no mux-tree flattening, no merging of
  a chain of one-bit operations into one word-wide one. That is the first
  thing to do if the number has to be bigger.
- **It is an interpreter.** Each operation costs a `match` on the opcode
  and a few bounds-checked slice indexings into the register file.
  Generating Rust, or a threaded dispatch table, would remove that, and
  would be the step after the optimiser.

## System tasks and functions, against xsim

What `$display` and its relatives print is mostly left to the tool by IEEE
1364-2005 clause 17 and IEEE 1800-2017 clause 21, and where it is not, a
reading of the text has been wrong here before. So the answer is what
xsim 2026.1 prints. Each testbench below was run under xsim and its output
kept beside it as `.xsim`; `tests/sim_system_tasks.rs` runs Reticle on it
and wants the same bytes. Everything in this section marked **measured** is
from those runs; **quoted** is a reading of the standard nothing has
checked.

| Testbench (`testdata/sim/`) | What it holds |
|-----------------------------|---------------|
| `display_format_tb.v` | Padding, leading zeros, unknown bits, signedness, strings and reals under every conversion |
| `printtimescale_tb.v` | `$printtimescale` with and without an argument |
| `random_tb.v` | `$random` and the seven `$dist_*` functions, values and seeds |
| `monitor_tb.v` | When `$monitor` prints |
| `scope_tb.sv` | `%m` in blocks, tasks and functions; `$test$plusargs` |
| `bitcount_tb.sv` | `$countones`, `$countbits`, `$onehot`, `$onehot0`, `$isunknown` |
| `assert_tb.sv` | Immediate assertions' actions; `$info`, `$warning`, `$error`, `$fatal` |
| `unique_tb.sv` | `unique`, `unique0`, `priority` on `case` and `if` |
| `typename_tb.sv` | `$typename` |
| `pattern_tb.sv` | `%p` |

### Formatting (measured)

- **`%h`, `%o`, `%b`.** Without a width the digits fill the operand's
  width (`%h` of `8'd5` is `05`). Any width, even `%0h`, first drops the
  leading zeros and then **zero-fills** to the width (`%4h` of `8'h0f` is
  `000f`, `%3o` of `8'h0x` is `0Xx`), or space-fills on the right after `-`
  (`%-4h` is `f   `). A width smaller than the digits does not cut them.
  The standard says only that `%0h` suppresses leading zeros (quoted).
- **`%X`, `%H`** print lower case, as `%x` does.
- **Signed `%d`.** The field is as wide as the digits of 2^N - 1, plus
  one for the sign: 4, 7, 8, 10, 32 and 64 bits give 3, 4, 4, 5, 11 and
  21 columns. *The reading this replaced* sized it for the most negative
  value, `-2^(N-1)`, which is how the standard's automatic sizing of a
  decimal field (§17.1.1.3, as this code read it) was taken; it is one
  column narrower at 4, 7 and 10 bits, and xsim does not print that.
- **Unknown bits in `%d`.** All `x` is `x`, all `z` is `z`, some `x` is
  `X`, some `z` only is `Z` (the standard's rule, quoted, and measured), except that
  a negative signed value (a known one in the sign bit) with any unknown
  bit is `x`: `8'sb1000000z` is `x` where `8'b1000000z` is `Z`. An explicit
  width does not pad an unknown decimal: `%5d` of `8'bx` is `x`, while the
  default width does (`  x`).
- **The zero flag**, `%05d`, `%05s`, `%08.2f`, fills with zeros on the left,
  in front of a sign too: `%05d` of -5 is `000-5`.
- **`%s` of a vector** prints a NUL byte as a space, so a string literal
  shorter than its variable is right-justified (`"ab"` in 32 bits is
  `  ab`), and an unknown bit counts as zero (`16'h41xx` is `A `); `%0s`
  drops the leading NULs. `-` does not left-justify a string.
- **Reals.** `%e`, `%f`, `%g` ignore `-`. `%d`, `%h`, `%o`, `%b` of a real
  convert it to a 32-bit signed integer, rounding halves away from zero, so
  `%d` prints it in eleven columns; `1e20` becomes -2147483648. A real
  literal given to a task stays a real (it was rounded to an integer by the
  frontend: `%f` of `1.5` printed `2.000000`).
- **`%l`** prints `work.` and the module name; xsim's library is `work`.
- **`%p`** prints a known vector in decimal, a vector with an unknown bit or
  a single bit sized in binary (`8'b01x0z001`, `1'b1`), a real as `%g`, a
  string in quotes, an enum by name (a value no variant has by number), a
  struct as `'{a:3,b:15}` and under `%0p` as `'{3,15}`, an unpacked array
  as `'{1,2,255}`. The simulator sees bits only, so the Verilog frontend
  spells a struct or an array out in the format literal and hands an enum's
  conversion its variants (`%{RED=0,GRN=1}p`); this is done for the display
  tasks, not yet for `$sformatf`.
- **`$strobeh`, `$strobeb`, `$strobeo`, `$monitorh`...** keep their radix
  for unformatted arguments; the strobes printed decimal.

Two things xsim does are not copied. `%c` of a NUL byte ends xsim's line
there; Reticle prints the NUL. `%5m` prints `5m` under xsim; Reticle pads
the scope name to five columns.

### `$printtimescale` (measured)

`Timescale of (tb) is 1ns/1ps.`: with no argument the calling module, by
its module name (`(sub)` from inside instance `tb.u1`), and with one the
instance it names, by its path (`$printtimescale(u1)` from `tb` prints
`(tb.u1)`). It printed nothing. Not copied: xsim prints an argument written
as a full path, `tb.u1`, as `tb.tb.u1`.

Measuring this found that every module of a file had the file's first
`` `timescale ``; each has the one written before it now.

### `$random` and `$dist_*` (measured)

The standard prints C source for the generator (quoted: IEEE 1364-2005
§17.9), so that a seed takes the same values in every simulator.
`src/sim/random.rs` is that code, and every value its tests and
`random_tb.v` hold is xsim's: `$random(seed)` from seed 1 is -2147414528
and leaves 69070 in the seed. Before, `$random` was a xorshift generator,
the seed was never written back, and `$dist_*` were unknown functions. A
seed variable is written back by the frontend: the call becomes
`t = $random$seed(seed, ...)`, the new seed in `t`'s upper half, then
`seed = t[63:32]`.

`$random` with no seed starts from seed 0, so `--seed` defaults to 0, and
goes on from the seed the last `$random(seed)` or `$dist_uniform` left in
its variable; the other distributions leave it alone. Neither is in the
standard: both were measured. `$urandom` is still a xorshift generator;
its values were not compared with xsim's.

### `$monitor` (measured)

It prints at the end of a time step in which one of its arguments other
than `$time`, `$stime` and `$realtime` changed value (quoted, §17.1.3, and
measured), and at no other: not for activity on other variables, not for a
variable written with the value it had, not for a change undone within the
step, not for an operand change that leaves an expression's value
(`a + b`). It compared the text it would print, which holds `$time`, and so
printed at every step with any activity. `$monitoron` prints at once only
if a value changed while it was off. Not copied: a second `$monitor`
replaces the first, as the standard says; xsim keeps both printing.

### `%m` (measured)

`%m` names the scope the statement is written in: `tb.blk` in a named
block, `tb.where` in task `where` whatever called it, `tb.u1.sblk.inner`
nested, `tb.blk.lp` in a loop's named body. The simulator knows instances
only; the frontend extends `%m` in a display task's or `$sformatf`'s
format literal with the rest (`"%m"` in `blk` becomes `"%m.blk"`). An
unnamed generate block is `genblk` here and `genblk1` in xsim (quoted:
§12.4.3 numbers them; not measured).

`$test$plusargs` and `$value$plusargs` return 0, since no plusargs are ever
given; they returned `x`.

### Bit counts and `$typename` (measured)

`$countones`, `$countbits`, `$onehot`, `$onehot0` and `$isunknown` compute
on run-time values (they were unknown functions; only constants folded);
an `x` or `z` is never a one, and each `$countbits` control is its low bit.

`$typename` is answered by the frontend in xsim's spelling, which IEEE
1800-2017 §20.6.1 leaves to the tool (quoted): `int unsigned`,
`logic signed[3:0]`, `logic[7:0]$[0:3]`, `wire[7:0]`,
`enum logic[1:0] tb.col_t`, `struct tb.ps_t`, `enum bit[2:0] pk::pe_t`,
and a typedef that is neither by its type (`logic[5:0]`). xsim prints
`$typename(a8[3:0])` as `logic[7:0]`; Reticle prints the part's type.

### Assertions and reports (measured)

An immediate assertion runs its pass action when the condition is true and
its fail action when it is false or unknown, never both; with no fail
action it prints `Error: Assertion violation`. The pass action used to run
unconditionally after the check, and a fail action other than one severity
task (`else $display(..)`, `else begin .. end`) was dropped. `$info` prints
`Info:` and `$fatal` `Fatal:`, without its finish number; VHDL's `note` and
`failure` keep `Note:` and `Failure:`. xsim follows each report with a
`Time: ... File: ...` line, which Reticle gives as the diagnostic on
standard error instead.

After an `$error` xsim exits 0; Reticle exits 1, on purpose: a testbench
that reports an error should fail the script that runs it.

### `unique` and `priority` (measured)

`unique if`, `unique0 if` and `priority if` take the branch an `if` would,
and are lowered as `case (1'b1)` with the qualifier, so the simulator
checks them: a warning when no condition is true and there is no `else`,
and for `unique` and `unique0` when more than one is. `unique0` with no
match is silent, on `case` as on `if`. Neither `if` form warned before, and
`unique0 case` warned when nothing matched. xsim's warnings are
`WARNING: 0ns : none of the conditions were true for unique if from
File:<path>:<line>` and `Multiple conditions true` with the two lines in
conflict; Reticle's go to standard error, worded for both forms, and
`unique_tb.sv` holds them to name the same statements in the same order.

In three statements tried, xsim reported no `unique if` whose conditions
were all false when it came directly after a constant assignment deciding
them (`v = 2'd2; unique if (v == 0) ...`); after a delay it did. Reticle
reports it either way, as the standard asks (quoted, §12.4.2).

## Writing part of a memory element

`mem[a][7:0] <= d`, `mem[a][j] = b`, `mem[a][j +: 8]` and `mem[a][j -: 8]`, and
in SystemVerilog `mem[a][k] <= d` on an element that is a packed array of bytes,
write those bits of that element and leave the rest (the IR's `MemPart`,
`docs/ir.md`). A select partly outside the element writes the bits inside it, one
wholly outside nothing, and an `x` in the address, the index or an enable writes
nothing; two non-blocking writes of one word in one time step each keep what the
other does not write, the later winning where they overlap. VHDL's
`mem(a)(15 downto 8) <= d` and `mem(a)(i) <= '1'` are the same, on a signal and
on a variable, their slice bounds static as any slice target's must be here.

**Measured**: `testdata/sim/mem_part_tb.v` and `mem_part_sv_tb.sv` print every
one of those cases, and the event simulator prints what xsim 2026.1 printed for
them, line for line (`.xsim` beside them, `tests/cli.rs`);
`testdata/sim/mem_part_tb.vhd` holds itself to the values xsim printed for its
writes. The compiled engine agrees with the event simulator on
`testdata/synth/mem_part_write.rtl`, in process form and in cell form, whose
write ports then have an enable per bit.

Before, the frontend took `mem[a]` for `mem` (it names a generate block's
iteration that way) and wrote element `j` for `mem[a][j] = ..`, or nothing for
`mem[a][7:0] <= ..`, silently; then refused both. The VHDL frontend refused them
(`V0701`, a nested slice target).

This said "Not done": a continuous assignment to part of an element
(`assign w[0][3:0] = ..`) was refused, as a word built of pieces of wires, and
so was a select of a bit-select of a vector; both are taken now (*The
language, against xsim*). It also said that a **read** of a part-select
partly outside an element reads all `x` here, of an element as of any vector,
where xsim reads the bits inside it and `x` for the rest (`n[j -: 8]` with `j`
4 of a 32-bit `n` is `2X` under xsim when `n` is 5, `xx` here), and that it was
not changed because changing it would change what synthesis builds. It is
changed now, to xsim's reading, which is IEEE 1364-2005 §5.2.1's: the bits
inside are read and only the ones outside are `x`. The Husky's two builds are
byte-identical with it (`e57fca47…` and `3fd3e4c8…`). A VHDL slice whose bounds move with a loop's index
(`mem(a)(8 * i + 7 downto 8 * i)` in a `for` loop) was refused here for any
target, so the byte-write loop written that way was not taken and one `if`
per lane was; the loop is now unrolled (below, *VHDL against xsim*), and
synthesises to the same netlist as the `if` per lane, byte for byte.

## The language, against xsim

`testdata/sim/lang/` is a corpus of small testbenches, one language area
each, written to find where Reticle's simulator and Vivado 2026.1's xsim
disagree: Verilog-2005 (`v/`), synthesizable SystemVerilog and its
testbench constructs (`sv/`) and VHDL-2008 (`vhd/`). The `v_`, `sv_` and
`vh_` files go through an area case by case; the `min_` files are the
smallest testbench that showed one difference. Beside each is what xsim
printed for it (`tools/vivado-parity/xsim_lang.sh` writes them, with the
paths xsim names cut to the file's name). `tests/sim_lang_xsim.rs` runs
each under `reticle sim --top tb` and wants xsim's output byte for byte,
but for xsim's run-time warnings and the tab-indented lines that go on
with them, which go to its log where Reticle's go to standard error.
`known.txt` lists the testbenches that still differ, each with the
reason; the test holds them to differing, so that one that starts to agree
must leave the list.

Everything in this section was **measured** that way.

| Measured at | Verilog | SystemVerilog | VHDL | All |
|-------------|---------|---------------|------|-----|
| 4a5a7b46, before any of this | 21 of 103 | 33 of 166 | 18 of 140 | 72 of 409 |
| after the system-task commits | 44 of 103 | 50 of 166 | 18 of 140 | 112 of 409 |
| now | 102 of 105 | 166 of 167 | 125 of 140 | 393 of 412 |

(Three testbenches were added on the way, each recording something the
corpus had shown: `v/min_intra_repeat.v`, `v/min_force_part.v` and
`sv/min_queue_ops.sv`.) What changed, by area; each item is held by the
corpus testbenches its commit names:

- **Values.** A signed operand widened inside an unsigned expression is
  zero-extended, as the IR's `Resize` says, in the simulator as in
  synthesis; two-state variables hold `0` for every `x` or `z` written to
  them and start at `0`, an unpacked struct bit by bit by its members'
  types; a `real` member of a pattern stays a real; an indexed part-select
  partly outside its vector reads `x` for the bits outside only.
- **Strings.** `string` variables hold any length; every method of IEEE
  1800-2017 §6.16 (`len`, `getc`, `putc`, `substr`, `toupper`, `compare`,
  `atoi`, `itoa`, `hextoa`, `realtoa`, ...), concatenation, replication and
  comparison; a task with a `string` argument.
- **Processes.** `fork` / `join`, `join_any`, `join_none`, `disable fork`,
  `wait fork`, `disable` of a named block or task; named events, `->` and
  `@(e)`; `@(x iff c)`; intra-assignment event
  controls; `final` blocks; `always @(a)` waits for `a` first; an SV
  variable's initialiser sets it without an event.
- **Nets.** `wand`/`wor`/`triand`/`trior` resolve their drivers by AND and
  OR; `pullup`, `pulldown` and `tri0`/`tri1` are weak drivers; MOS switches
  are tri-state drivers that pass `z`; a wire with drivers starts at `x`;
  user-defined primitives, combinational and sequential.
- **Delays.** A continuous assignment's, net's or gate's delay is inertial
  (IEEE 1364-2005 §6.1.3): `assign #3 y = a + b` with `a` changing every
  1 ns takes only the last value. `#(rise, fall, turnoff)` chooses its
  delay by the least significant bit of the new value: xsim took the fall
  delay for `a & b` going from 0 to 2, which choosing by the whole value,
  as a reading of §6.1.3 would, does not. The IR marks such a delay on its
  `Delay`, as VHDL's `after` does.
- **Order.** Processes woken by one change run in the order they are
  written, not the order they began to wait (`wait (flag)` begun at 10 ns
  before `@(posedge flag)` begun at 5 ns and written after it); IEEE
  1364-2005 §11.4.2 leaves this to the simulator. With a named event among
  the waits xsim's order is neither (`v/v_event.v`, still listed).
- **Force.** `force` and `release` of a constant bit- or part-select of a
  net, the other bits following their drivers; of a variable's, refused, as
  §9.3.2 and xsim refuse it.
- **Arrays.** Memories of more than one dimension; assignment patterns of
  packed and unpacked arrays and structs, keyed and `default:`; whole-array
  assignment, comparison and `inside`; slices `a[2:5]` on either side;
  unpacked arrays declared in blocks and subroutines, as arguments (copied
  in and out) and as function results; `foreach`; streaming operators.
- **Dynamic arrays and queues** (`lower::dynamic`): a memory of 4096
  elements and an `int` size. `new[n]`, `new[n](d)`, `size`, `delete`,
  `push_back`, `push_front`, `insert`, `pop_front`, `pop_back`, `q[$]`,
  `foreach`, `%p`, and whole assignments from arrays, patterns and
  concatenations (`q = {q, 7, 8}`). An element the array does not have
  reads the element type's default whatever the memory still holds.
  Growing past 4096 elements stops the simulation with a failure.
- **Hierarchy.** Generate blocks and loops and instance arrays as scopes of
  hierarchical names; `tb.blk.v` from inside `tb`; a function or task of an
  instance below (`m.l0.bump`), inlined with the instance's variables it
  uses aliased; interface arrays, interface ports given the parameters of
  the interface the instance connects (`reg_if #(.W(4)) a ()` into a port
  of `reg_if`), and positional overrides of an interface instance.
- **Parameters.** A pattern given to a struct-typed parameter
  (`.CFG('{a: 4'hC, b: 4'hD})`) takes the parameter's type.
- **Subroutines.** A recursive function or task called with an argument
  known only at run time is inlined again frame within frame (the IR has no
  calls): 64 frames deep for one that calls itself from one place, and for
  one calling itself from `k` places the depth whose `k`-fold tree fits 2048
  frames (11 for `fib`). A call that goes deeper at run time stops the
  simulation with a failure naming the function; `testdata/sim/recursion_tb.v`
  holds where. A `?:` whose branch makes such a call runs only the branch
  chosen. xsim's simulation engine crashed on `wire [31:0] y = sum(n)` with
  a recursive `sum`, which Reticle runs; that case is not measured.
- **Time.** `timeunit` and `timeprecision` inside a module.

What still differs, and why (`known.txt` says it per testbench):

- `v/v_intra.v`, `v/min_intra_repeat.v`: xsim counts every change of `clk`
  for `d <= repeat (2) @(posedge clk) a` (`repeat (3)` lands on a negedge)
  and posedges only for the blocking form; IEEE 1800-2017 §9.4.5 counts
  posedges in both, and so does Reticle. An xsim defect, not copied.
- `v/v_event.v`: the wake order above.
- `sv/sv_timeunit.sv`: `$printtimescale` of a module given `timeunit`
  prints `1ns / 1ps` under xsim, with spaces, and `1ns/1ps` for a
  `` `timescale ``; Reticle prints the second for both.
- The fifteen VHDL testbenches, in [VHDL against xsim](#vhdl-against-xsim):
  nine-valued `std_logic` held in four, one delta per concurrent
  assignment, `time'pos` in femtoseconds, `std.env.stop`'s line, and xsim
  defects not copied.

## VHDL against xsim

`tests/vhdl_xsim.rs` runs each testbench of `testdata/sim/vhdl_xsim/` and
holds what `reticle sim` prints to what Vivado 2026.1's xsim printed for the
same file (the `.xsim` beside it), byte for byte. Everything in this section
was **measured** that way unless it says it was quoted.

**Report messages built at run time** (`report_strings_tb.vhd`). A message
that folds at elaboration is still one string constant; one that does not —
`"n = " & integer'image(n)`, `to_string(v)`, `to_hstring(addr)` — lowers to
calls of the simulator's `$vhdl_` string functions (`src/vhdl/elab/runtime.rs`
for the lowering, `src/sim/vhdl_runtime.rs` for the functions). Their forms
are xsim's, and where xsim and IEEE 1076-2008 disagree xsim's is kept:

- a `time` image is in picoseconds, `3000 ps`, where clause 16.2.2 *reads*
  as the primary unit (`3000000 fs`); xsim's resolution limit is a
  picosecond, and a time finer than that, which xsim cannot hold, is written
  in femtoseconds here;
- a `real` image is C's `%e`, `2.500000e+00`;
- an identifier is in lower case and a character literal as written,
  `character'image('A')` being `'A'`. An earlier reading lowercased every
  literal and printed `'a'`; the clause and xsim both keep the case;
- `to_string` of a character-literal value drops the quotes (`1`, `Q`), and
  `to_hstring` of a `signed` sign-extends to whole digits (`EA` for
  `"101010"`);
- an assertion without `report` prints `Assertion violation`, which the
  clause leaves to the implementation.

A message is handed to the simulator through `%s`, so a `%` in it prints as
itself. `minimum`, `maximum` and `to_string` are declared with every scalar
type (and `to_string` with every array of a character-literal type) as LRM
5.2.6 and 5.3.2.4 have them, an explicit declaration of the same profile
hiding them; before, only `std.standard`'s integer, real and time had
`minimum` and `maximum`, and nothing had `to_string`.

Two differences are kept on purpose. `to_string(5 ns)` of a *literal* is
`5 ns` under xsim, which keeps the unit it was written in, and `5000 ps`
here, where the literal has already folded to a count. And xsim prints `g`
for `color_t'image(maximum(c, red))` when `c` is `green`, one character of
the right answer; the fixture compares the value instead.

**Operators** (`operators_tb.vhd`). Each of these printed a wrong value or
was refused, and each is a change to what synthesis builds for a design that
used it, checked with `reticle synth --verify`:

- a static array of an unconstrained type has its own length: `u = x"A6"`
  for an `unsigned`, `(a & a) = x"CC"`, `v(5 downto 0) & "00"` were "this
  literal cannot be evaluated", the literal taking the other operand's or
  the target's length;
- elaboration's folding of the logical operators read `std_logic` values
  through `bit`'s encoding, where `'0'` is position 0 and not 2, so a
  function of `std_logic_vector` called with constants returned `'U'`s and
  `'X'`s;
- `?? 'X'` was true; `??` of a `std_ulogic` is true for `'1'` and `'H'`;
- `?=` was the IR's case equality, so `'X' ?= 'X'` was `'1'` (IEEE 1164:
  `'X'`), and `'-'` in `?=`, `case?` and `select?` compared as an unknown.
  A static `'-'` now matches anything; a `'-'` held by a signal at run time
  is still an `x` to the four-state simulator, where xsim matches it;
- every shift of a `std_logic_vector` or `bit_vector` gave zeros — the count
  was replicated across the vector like a scalar operand of `and` — and
  `rol`/`ror` were refused. `sla` fills with the rightmost element and
  `sra` with the leftmost (LRM 9.2.4), and a static negative count shifts
  the other way.

**Loops** (`loop_slices_tb.vhd`, `src/vhdl/elab/loops.rs`). A `for` loop
whose parameter bounds a slice, an aggregate choice or an inner loop's range
is unrolled, the parameter a constant in each copy, which is what synthesis
does with every `for` loop and what LRM 10.10 allows; the byte-write loop
`mem(a)(8*i+7 downto 8*i) <= d(8*i+7 downto 8*i)` is the case that matters,
on a signal and on a variable. Before, such a slice was refused as a target
and read as a **silent zero** as an operand, and so did `a(W - 1 downto 0)`
in an entity with a generic `W`: the slice's own subtype had no layout and
nothing said so. An expression that cannot be lowered now always reports
why. `next outer` and `exit outer` set a flag of the loop they name and
break; the loop around tests it (they were refused). A range known only at
run time is evaluated when the loop starts. A loop over an enumeration
keeps its type, so `color_t'image(k)` is a literal and not a number. The
unrolled byte-write loop synthesises to the netlist an `if` per lane does,
and `exit outer` to the one a flag variable written by hand does, byte for
byte (both compared with `reticle synth`; `--verify` is inconclusive on
both forms alike, for the memory and for the 32-bit counters).

**Waits, signal history and initial values** (`waits_events_tb.vhd`,
`src/vhdl/elab/waits.rs`, `src/sim/vhdl_runtime.rs`). The IR's waits are
Verilog's, and three VHDL ones are not: `wait for 0 ns` resumed in the
inactive region of the same delta, before the signal updates it is there to
see; `wait until c` was level-sensitive and resumed at once when `c` already
held, where LRM 10.2 waits for an event first; and `wait until c for t`
never timed out. They are now built of an event wait on the signals of the
condition and a per-process `$wake` signal that a non-blocking assignment
(`after t` for a timeout) changes, so waking on it is waking in the next
delta, or at the deadline. `s'event`, `s'last_value`, `s'last_event`,
`s'active`, `s'stable(t)` and `rising_edge(s)` outside a clock condition
read *shadow* nets the simulator keeps for the signals that need them; an
event lasts until the end of its delta. `s'delayed(t)` is a transport copy
kept by a process. And a VHDL initial value is applied before time zero
with no event (LRM 14.7.5.1): `signal c1 : std_logic := '1'` made a rising
edge at time zero, because it lowers to an `initial` assignment and an
`initial` assignment from `x` is an edge in Verilog; the process is now
marked `vhdl_initial` and the simulator applies it silently. `std.env.finish`
and `std.env.stop` end and pause the run (they were "no body to inline");
xsim also prints `$stop called at time : 0 fs` for the second, which this
simulator's `$stop` does not.

`'active` is `'event` here, since this simulator has no transaction that does
not change a value. A `'stable(t)` read by a concurrent assignment is
re-evaluated when something it reads changes, not when `t` has passed;
xsim's answer for that case (`stable true bad` in the corpus's
`vh_signal_attrs`) agrees.

Not done: the chain of concurrent assignments `s1 <= s + 1; s2 <= s1 + 1;`
settles in one delta here, each being a continuous assignment, where VHDL
takes a delta per statement; a testbench that counts deltas through such a
chain sees the difference.

**Values** (`values_tb.vhd`). The initial value of an array of wide elements
indexed downwards was stored reversed — `(1, 2, 3, 4)` for an array
`(7 downto 4)` put 4 at index 7 — because the memory's contents were laid
out from the range's left bound while every read addresses it from its low
one; this is also the initial contents synthesis gives such a RAM. An
aggregate target (`(p, q) := v`) assigned nothing when the analyser had
recorded no type for it; an alias whose subtype runs the other way from its
target (`alias rev : std_logic_vector(0 to 7) is w(7 downto 0)`) was indexed
as the target; an alias of a constant was refused; and a `case` choice
`integer'low to -1` hung the analyser, which recorded the two billion values
of the range one by one to look for overlaps. Such a `case` now lowers to a
chain of tests.

**Reals** (`reals_tb.vhd`). A `real` variable or signal was "no
representation in the IR"; it is now an IR `real` net. The IR has no real
literal, so a constant is `$vhdl_real` of its bits, and the operators the IR
has no real form of (`**`, `mod`, `abs`) and every `ieee.math_real`
function called with run-time values are the simulator's `$vhdl_math`.
`integer(r)` rounds halves away from zero (LRM 9.3.6), and a time scaled by
a real is computed in real and rounded. Synthesis refuses a `real` object
(`S0010`), as it did a Verilog one.

**The rest of `std.standard`** (`to_string_tb.vhd`). `to_string(t, unit)`,
`to_string(r, digits)` and `to_string(r, format)` are declared and lowered;
`minimum` and `maximum` are declared with every one-dimensional array of a
discrete type too. Where xsim and the standard part, xsim's form is kept and
was measured: LRM 5.7 *reads* as writing `to_string(1500 ps, ns)` as `1.5
ns`, and xsim writes `1 ns`; a unit finer than its picosecond resolution is
written in picoseconds. `time'pos(1 ns)` is 1000 under xsim, a count of its
picoseconds, and 1000000 here, a count of femtoseconds, this simulator's
resolution limit; that difference is kept.

**Unconstrained objects** (`unconstrained_tb.vhd`). An object whose subtype
leaves its bounds open takes them from what it is bound to, as LRM 5.3.2.2
has it: `'length`, `'left` and `'right` of a `string` constant or generic
from its value, an unconstrained parameter's from its actual — lowered
first when it is a literal or an expression, which has no subtype of its
own to read — and a `v'range` or `v'reverse_range` used as a loop range or
a constraint from either. A function whose result subtype is unconstrained
and whose context gives no width (`reverse("1100") = "0011"`) has the width
of the value it first returns. Each of these was refused.

**Arrays used whole** (`whole_arrays_tb.vhd`). An array of wide elements is
a memory in the IR, which is read and written one element at a time. Read
whole or by a static slice, it is now the concatenation of its elements'
reads, leftmost first, as a wide vector is laid out; assigned whole or by a
slice, a concatenation of element targets, which synthesis splits back into
one write per element. Both were refused, so `mem <= (others => (others =>
'0'))` in a reset did not elaborate; it now synthesises. A constrained
`string` object is a vector of character codes; a string value assigned to
one is packed into it, and one read where a string is wanted is unpacked.

**Nested targets** (`nested_targets_tb.vhd`). A target inside a target —
`o.p.x := 7`, `o.flags(i) := '1'`, `r(1).a <= 9`, `v(2).b(7 downto 4) :=
x"C"` — narrows what its prefix writes: a slice of a slice of a net, or part
of a memory element (the IR's `MemPart`). Only a field of a whole net was
taken before; the rest were "a nested record target".

**Inertial delay** (`inertial_tb.vhd`, `src/sim/inertial.rs`). `s <= v
after t` is inertial in VHDL unless it says `transport` (LRM 10.5.2.2): a
new value removes the updates the assignment has pending whose value
differs, so a pulse shorter than the delay never arrives. Every delay was
transport here, so a 2 ns pulse passed a 3 ns inertial delay, and `w <= 20
after 3 ns` did not cancel the `w <= 10 after 2 ns` before it. The IR's
`Delay` has an `inertial` flag (`after 3 ns inertial` in the text format)
that either frontend can set; only the first element of a waveform is
inertial, the rest are appended to it. Two approximations remain: a `reject
t` limit shorter than the delay is lowered as transport, and an assignment
with no `after` does not cancel the updates its driver has pending, as LRM
10.5.2.2 has it.

**Aggregates of vectors** (`aggregates_tb.vhd`). A positional element of a
one-dimensional aggregate may be of the array type itself and contribute
all its elements (VHDL-2008, clause 9.3.3.3): `x := (hi, lo)` was "aggregate
has 2 element(s) but ... has 8". `integer'value("-42")` folds (the sign was
not read), and `'0' or v` has the vector's width (it had the scalar's).

**`ieee.numeric_std_unsigned`** (`numeric_std_unsigned_tb.vhd`) is bundled,
on the same native core as `numeric_std` and unsigned by the package's say,
as `std_logic_unsigned` is; it was `V0107`. One xsim defect was found while
measuring it and is not copied: `boolean'image(a > b)` of two vectors is
`tru` under xsim 2026.1 (and `fal`), as it is for `numeric_std` operands
(`vh_numeric_arith` of the corpus).

**`=` of unknowns** (`unknown_compare_tb.vhd`). VHDL's `=` of `std_logic`
compares enumeration values, so `'X' = 'X'` is true; the IR's logical
equality answers `x`. A comparison of two `std_logic` values neither of
which is a known constant is now the IR's case equality. Against a known
constant (`rst = '1'`) logical equality is kept: its `x` is false in a
condition, as VHDL's answer is, and it is what synthesis infers resets and
state machines from, so nothing synthesis builds changes. That leaves one
known difference: `v /= "1000"` with `v` holding an unknown is true in VHDL
and false here.

**Arrays of more than one dimension** (`two_dimensions_tb.vhd`) are laid out
as one dimension of every element in row-major order, the last index
varying fastest as the aggregate is written, with each dimension's bounds
kept for indexing; `m(i, j)` is the element at `i * columns + j`
(counting each index from its dimension's left bound). They were "cannot be
lowered yet". An array of wide elements whose initial value does not fold
is now assigned it when the run starts; it was dropped without a
diagnostic.

**`std.textio`** (`textio_tb.vhd`, `src/vhdl/elab/textio.rs`). `write` and
its radix forms append to a `line`, and `writeline(output, l)` prints it as
xsim does, a bare line. A `line` is an access type, which the IR does not
have, so it is held as a vector of 1024 character codes; a longer line loses
its first characters. The nine-state `read`/`write` overloads are declared
in `ieee.std_logic_1164`, as VHDL-2008 has them, and `ieee.std_logic_textio`
is empty (it declared the same profiles, a homograph of each for a design
that used both). Reading, and a file other than `output`, are refused.

**What still differs**, measured with a corpus of 140 small testbenches kept
outside the repository, which the fixtures above were distilled from (125 of
them print what xsim prints, from 18 before this work):

- *Nine values in four.* A `std_logic` element is one four-state bit here:
  `'U'`, `'X'`, `'W'` and `'-'` are all `x`, `'L'` is `0` and `'H'` is `1`.
  So `'U'` prints as `X`, `sh = 'H'` is false after `sh <= 'H'`, a `'-'`
  held by a signal is no wildcard to `?=`, and two drivers of `'Z'` and
  `'H'` resolve to `1` where IEEE 1164's table gives `'H'`. Doing this
  right is a representation change, not a lowering one: `Logic` has two
  planes (value, unknown) and would need two more (strength, and `U`
  against `X`/`-`) — four bits per element — in the net storage, every
  evaluation, the non-blocking queue and the VCD writer, with the 1164
  resolution table where drivers meet; or the VHDL frontend would lower
  `std_ulogic` as a four-bit enumeration and every 1164 operator as a
  table, which synthesis could not take. Neither is done.
- *A delta per concurrent assignment.* `s1 <= s + 1; s2 <= s1 + 1;` are
  continuous assignments here and settle in one delta; VHDL takes one per
  statement, so a testbench counting deltas through such a chain differs.
- *`time'pos`* counts femtoseconds here and xsim's picoseconds.
- *xsim defects*, measured and not copied: `boolean'image` of a comparison
  of two arrays is three characters (`tru`, `fal`); `color_t'image(maximum(c,
  red))` is one character; `to_string(15 ns)` of a literal keeps the
  literal's unit where every other time is written in `ps`; and an
  ordinary `case` matches `"1--"` against `"110"`.
- `std.env.stop` prints `$stop called at time : 0 fs` under xsim, which
  this simulator's `$stop` does not print.

## Tests

- `tests/sim_lang_xsim.rs` and `tests/vhdl_xsim.rs`, above.
- Unit tests next to the code: the scheduler, the process interpreter, the
  sequence automaton (every operator, including overlapping attempts),
  coverage accounting and every session command.
- `tests/sim_rtl.rs` drives `testdata/sim/*.rtl` from a `.expect` script;
  its command list is in the file's module docs and covers assertions
  (`assert`, `expect-assert`) and coverage (`coverage`, `expect-coverage`,
  `expect-lcov`) as well as nets, memories, output and VCD.
- `tests/sim_interactive.rs` replays the transcripts in
  `testdata/sim/interactive/`.
- `tests/sim_assert.rs` covers the Verilog `RawTokens` bridge and
  overlapping attempts end to end.
- `tests/sim_cosim.rs` and `tests/sim_fst.rs` cover the Rust API and the
  FST writer and reader.
- `tests/sim_lut_x.rs` drives **mapped** netlists — Verilog synthesised and
  covered onto LUT4 and LUT6 inside the test — at the lookup-table rule
  above, including an unwritten memory behind a mapped multiplexer. Three of
  its four checks fail without that rule; the fourth, the parity of the
  unknown bits, fails if the rule is ever *optimistic*, which is what it is
  there for. Its `#[ignore]`d `lookup_table_evaluation_rate` prints the
  measurement in the table above.
- `tests/sim_compiled.rs` is the compiled engine's real deliverable: it
  runs the *same* design through both engines for thousands of seeded
  random input vectors, comparing every net and every memory element
  before and after every clock edge, over every eligible module of
  `testdata/sim/`, `testdata/synth/` and the `ip/` library; a design with
  several clocks is driven by flipping them at random, simultaneous edges
  included, and a design that makes its own clocks by flipping its
  input clock ([Several clocks](#several-clocks)). An `x` on the
  event side counts as a divergence, not an excuse. It also keeps
  `testdata/sim/compiled_eligibility.txt`, a golden census of which
  corpus module qualifies and, for the rest, exactly why not.
- `tests/sim_xc7_primitives.rs` runs each testbench of `testdata/sim/xc7/`
  with `--device` and holds its output to what `xsim` printed.
- `tests/sim_system_tasks.rs` does the same for the system task testbenches
  of the section above.

## Not yet here

A waveform from compiled fast mode. (This said "inertial delay on
continuous assignments (transport delay is used)", and then that the
Verilog frontend did not mark a continuous assignment's delay inertial; it
does now, as [The language, against xsim](#the-language-against-xsim)
says.)
