# Timing and clock domain crossings

`reticle::timing` (Cargo feature `timing`) holds two analyses over a
module in cell form: **static timing analysis**, which says how much
slack each end point has, and **clock domain crossing analysis**, which
says where data moves between clocks and whether anything makes that
safe. Both work on the same view of the netlist and are meant to be read
together: a crossing the CDC report calls a synchroniser is exactly the
path the timing report should have been told to ignore.

The feature is empty (`timing = []`): the graph, the analyses and the
unit and FPGA delay models need nothing but the IR. With `asic` also on
there is a Liberty delay model; with `fpga` also on, clocks and path
exceptions can be read straight out of a `Constraints` value.

## The timing graph

`timing::graph::TimingGraph::build` turns a module into a graph whose
nodes are **pins** — a cell's input pins, a cell's output pins, the
module's ports, and the two sides of a continuous assignment — and whose
edges are of exactly two kinds:

| Edge     | From              | To                | Cost                 |
|----------|-------------------|-------------------|----------------------|
| cell arc | a cell input pin  | a cell output pin | delay through the cell |
| net arc  | the pin driving a net | each pin loading it | interconnect delay |

Sequential cells break the graph. A `dff` has a `clk` to `q` arc and no
`d` to `q` arc, so no path crosses it:

- **start points** are input ports and the outputs of sequential cells;
- **end points** are output ports and the data pins of sequential cells
  (`d`, `en`, and a synchronous `rst`), each checked against that cell's
  own clock pin;
- **clock pins** are where the clock network stops and data begins.

A black box gets the same treatment by default — its outputs start paths
and its inputs end them — but a delay model may describe it instead
(`DelayModel::cell_topology`), which is what lets a standard-cell netlist
of black boxes named after library cells time end to end.

Arrival times are propagated in topological order, so a combinational
loop has no answer. `TimingGraph::loops` lists every cycle the sort could
not place, and those pins simply get no arrival time; nothing spins.

A hierarchical design is flattened first with
`timing::graph::flatten_for_timing`, which works on a copy. A module that
still holds instances is analysed anyway, with the instances as black-box
boundaries, and the report says so.

## Delay models

`DelayModel` answers four questions and knows nothing about the graph
that asks them: the delay of a cell arc, the delay of a net arc, the
capacitance an input pin presents, and the setup and hold of a sequential
data pin. Everything is a `Transition`, a pair of numbers for the rising
and the falling output edge, and every arc carries a `Sense` saying which
input edge produces which output edge.

| Model          | Feature | What it does                                                |
|----------------|---------|-------------------------------------------------------------|
| `UnitModel`    | —       | one unit per cell arc, nothing per net; the arithmetic is checkable by hand |
| `LibertyModel` | `asic`  | `cell_rise` / `cell_fall` / `rise_transition` / `fall_transition` through `LutTable::lookup`, with input transition on one axis and output capacitance on the other |
| `FpgaModel`    | —       | a table of per-primitive numbers keyed by primitive name, falling back to `UnitModel` |

The Liberty model works out which table axis is the transition and which
is the capacitance from the table's template, clamps both to the
characterised range rather than extrapolating out of it, and accumulates
each net's load from the `capacitance` of every pin it drives. A cell,
pin or arc the library does not describe falls through to the wrapped
unit model, so a partly mapped netlist still gets a report.

**The numbers in `FpgaModel::placeholders` are placeholders.** They are
not from a vendor datasheet or from the open timing databases; they are
ordered sensibly relative to each other, so a report built on them ranks
paths the way a real one would, but the absolute slack means nothing.
Install real ones with `FpgaModel::with_primitive`.

## The analysis

```rust
use reticle::timing::delay::UnitModel;
use reticle::timing::sta::{ClockSpec, TimingOptions, TimingSpec, analyze_with};

let spec = TimingSpec::new().with_clock(ClockSpec::new("sys", "clk", 10.0));
let report = analyze_with(&module, &TimingOptions::default(), &UnitModel::new(), &spec);
println!("{}", report.render());
```

With the `fpga` feature, `analyze(&module, &options, &model, &constraints)`
is the same thing with the spec read out of a `Constraints` value:
`create_clock` becomes a `ClockSpec`, `set_false_path` and
`set_multicycle_path` become `PathException`s.

What happens, in order:

1. Every arc is annotated by the delay model, in topological order, so
   each arc is asked with the transition time the previous stage
   produced.
2. The **clock network** is propagated from each clock source through
   combinational arcs until it reaches a sequential cell's clock pin. In
   `ClockMode::Ideal` the resulting latency is discarded; in
   `ClockMode::Propagated` it is kept, and the difference between the
   launch and the capture flop's latency is the clock skew.
3. **Arrival times** are propagated forwards from the start points: input
   ports at their input delay, and clock pins at their clock latency,
   from where the clock-to-output arc carries them to `q`.
4. **Required times** are propagated backwards from the end points. Both
   are kept *relative to the launching clock edge*, so a required time is
   an amount of budget rather than an instant, and the slack at any pin
   is `required - arrival`.
5. **Paths** are enumerated backwards from each end point with a
   best-first search whose priority is `arrival + suffix`, an exact bound
   on a directed acyclic graph, so the N worst paths come out in order.

Rise and fall are kept apart throughout. An arrival, a required time and
an arc delay are all `Transition`s, and an inverter's negative sense
means a rising output takes the *falling* arrival of its input.

### Clocks, setup and hold

A clock is a period and a waveform. For a check between two clocks the
launch and capture edges are the closest pair of active edges with the
capture edge after the launch edge, searched over enough periods to cover
their relationship; for one clock that is `launch = 0`,
`capture = period`. The hold check uses the same launch edge against the
capture edge one capture period earlier.

- `set_false_path -from A -to B` removes those paths. The analysis
  applies exceptions as paths are *completed*, so a false path skips to
  the next worst path at that end point rather than making the end point
  disappear — unless every path into it is cut, in which case it really
  does disappear.
- `set_multicycle_path N -from A -to B` moves the setup capture edge
  `N - 1` periods later and leaves the hold check alone.
  `set_multicycle_path N -hold` moves the hold capture edge `N` periods
  earlier.

A clock pin no `create_clock` reaches gets a clock of its own, named
after its net and with `TimingOptions::default_period`, so its flops are
still checked; the report says it was inferred.

### The report

`TimingReport::render_summary` is the clocks and the worst slack per
clock group; `render` is that plus each reported path in detail, in the
shape a real timing report has — an ordered list of pins with the
incremental and the cumulative delay, then the arrival, the capture edge,
the setup or hold time and the slack, each contributing to the column so
the arithmetic can be followed down the page. `render_sources` adds
`file:line:col` from the IR's spans. `TimingReport::pins` has the raw
arrival and required times per pin for callers that want the propagation
rather than the paths.

Output is deterministic: paths are sorted by slack then by check, end
point, start point and length, groups by clock pair, and nothing is
iterated out of a hash map.

## Clock domain crossings

`analyze_cdc_with(&module, &spec)` (or `analyze_cdc(&module, &constraints)`
with `fpga`) assigns every sequential cell to a domain by tracing its
clock pin back through buffers and assignments to a root net, names the
domain after the `create_clock` on that net, and then looks for every
flip-flop that captures data launched in another domain.

The important part of the report is which findings are **proved** and
which are **guesses it is honest about**.

| Finding | Severity | Proved? |
|---------|----------|---------|
| `Unsynchronised` — a crossing with no synchroniser | error | yes, structural |
| `Synchroniser { depth }` — a chain of two or more flops with no logic between them and no other fanout on the intermediate flop | note | yes, structural |
| `AsyncFifo` — a memory written in one domain and read in another | error, or warning with synchronised buses both ways | the shape, yes; the gray pointers, no |
| `GrayBus { bits, generator_found }` — several bits crossing together | warning | **no** |
| `Handshake` — synchronised crossings both ways between one pair of domains | note | **no** |
| `Reconvergence` — two synchronisers from one domain recombined by one cone of logic | warning | yes, structural |

Whether a bus is gray coded is a property of the *values* it takes, not
of its structure, and nothing in a netlist says so. The analysis does
look for the usual generator — an XOR of a value with a shifted copy of
itself, seen through wiring and shifts — and reports whether it found
one, but the finding stays unverified either way. Proving that at most
one bit changes per source clock is a job for `reticle::formal`.

Reconvergence is reported at the cell where the synchronised bits *first*
meet, not at every cell downstream: a cell counts only if no single one of
its input pins already carries two of them.

## What is not modelled

A timing report that hides its assumptions is worse than none.

- **Wire RC.** A net is a lumped capacitance and one flat interconnect
  delay. No resistance, no distributed tree, no Elmore delay, and no
  difference between a near and a far load on the same net.
- **On-chip variation** beyond two flat derating factors
  (`early_derate`, `late_derate`). No distance-dependent derating, no
  common-path pessimism removal, no statistical timing.
- **Crosstalk.** No coupling capacitance, no aggressor / victim
  analysis, no delta delay.
- **Design rules.** Maximum transition, capacitance, fanout and minimum
  pulse width are not checked.
- **Recovery and removal** on asynchronous resets, **clock gating
  checks**, and **latch time borrowing**: a latch is transparent with a
  setup check on its data pin.
- **Generated clocks.** A clock divided by a flip-flop is not recognised
  as derived; give it its own `create_clock` or it becomes a domain named
  after its net.
- **`when`-conditional Liberty arcs**, which are merged pessimistically
  rather than evaluated: safe for setup, possibly optimistic for hold.
- On the CDC side: **asynchronous resets crossing domains**, clock
  gating, latch-based synchronisers, and protocols where the destination
  is qualified by an enable the analysis cannot see is safe. Storage also
  has to be in the IR's own primitives: a netlist already mapped to
  library cells keeps its flip-flops in black boxes, so run the crossing
  analysis before technology mapping. The report says so when it meets a
  module in that state.

## Paths between clocks in the FPGA flow's own estimate

What `reticle fpga --timing-driven` prints as its placement and routed
timing estimates is not this module's analysis: it is the placement's
own block-based estimate (`fpga::place::PlaceTiming`, filled for the
7-series by `fpga::xray::place_timing`), which times each clock's domain
against its period. Until 2026-12-10 it timed **no path between two
clocks at all**. Since then (issue #20) it times one kind:

- **Two outputs of one clock manager are related.** A domain whose clock
  pin traces back, through global (`BUFG`, `BUFGCE`) or horizontal
  (`BUFHCE`) buffers with one input, to `CLKOUTn` or `CLKOUTnB` of an
  `MMCME2` or `PLLE2` instance is that output of that instance, with
  `CLKOUTn_PHASE` (and half a period more for `CLKOUTnB`) as its phase.
  Two domains of one instance are related, each way, with a **setup
  relation**: the least time from a launching edge to the next capturing
  edge strictly after it, over every launching edge of their common
  period (`fpga::place::setup_relation`). 12 ns and 6 ns, edge aligned,
  is 6 ns both ways; 10 ns and 4 ns is 2 ns both ways; a clock against
  its own inversion is half its period. Two periods with no common period
  within a thousand edges of either are not related.
- **A related crossing is timed in its capturing domain**, register to
  register, as a path group of its own: launched from the other domain's
  registers, required by the relation (plus any further periods a
  `set_multicycle_path -to` gives its end), and its arrival scaled into
  the capturing domain's period as a multicycle path's is. So the
  domain's figure in the estimate, the placement's criticalities and the
  route's refinement all see it, and a crossing that cannot make its
  relation makes its capturing domain late.
- **Nothing else is related, by decision.** Not two managers on one pad
  clock, whose phases against each other the flow does not know; not a
  manager's own input against its outputs, which its feedback
  compensation relates in a way not modelled here; not a clock through a
  buffer that chooses between two (`BUFGMUX`), whose output is either; not
  a regional buffer (`BUFR`, which may divide); and not `CLKFBOUT`, whose
  `CLKFBOUT_PHASE` moves every other output. Their paths stay untimed,
  as every crossing was before.

After the route the flow reports every pair of clocks with paths
between them: a related pair with its endpoint count, its latest
arrival, its relation and its slack; any other pair as "not timed",
with its endpoint count and latest arrival (`fpga::place::clock_crossings`).

**A constraint between two such clocks says otherwise** (since the same
day, later: the first version timed every such pair and a file had no way to
take one out). An exception naming clocks at both ends is applied to the
pair's relation (`fpga::xray::timing`, `except_clocks`), so the placement's
criticalities, the route's refinement, the estimate and the reports all see
it, and nothing else of the design is touched:

| The constraint | What it does to the pair |
|---|---|
| `set_false_path -from [get_clocks a] -to [get_clocks b]` | the paths from `a` to `b` are not timed; `b` to `a` still is |
| `set_clock_groups -asynchronous`, `-logically_exclusive` or `-physically_exclusive` | no path between a clock of one group and a clock of another is timed, either way; inside a group nothing changes; one group alone is against every other clock |
| `set_multicycle_path N [-setup] [-end] -from [get_clocks a] -to [get_clocks b]` | the relation and `N − 1` periods of `b` more; with `-start`, of `a` |
| `set_max_delay ns [-datapath_only] -from [get_clocks a] -to [get_clocks b]` | `ns` in place of the relation |

A pair taken out is what every crossing was before 2026-12-10: in no path
group, weighed by nothing, counted in no clock's longest path, and listed
after the route with its endpoints and latest arrival under "not timed by a
constraint" rather than among the pairs "not known to be related". By kind, a
false path or a clock group wins over a maximum delay, which wins over a
multicycle path, whatever the order written, as in Vivado; of two of one kind
the later stands. `-hold` alone is a note, there being no hold analysis. An
exception naming a clock at one end only (`set_false_path -from [get_clocks
a]`) is still not applied, and warned of: it would take `a`'s own paths out
too, which are not told apart by clock here. Between two clocks that are not
related an exception changes nothing, as nothing between them is timed.

**How the clocks are named.** A manager's output clocks are seldom written in
an XDC, because Vivado derives them, so the reading derives them too: one on
each connected `CLKOUTn`, `CLKOUTnB`, `CLKFBOUT` and `CLKFBOUTB` of a manager
whose `CLKIN1` a clock of the file reaches (directly or through `BUFG`,
`BUFGCE`, `BUFH`, `BUFHCE`, `IBUF`, `IBUFG`, `BUFIO`, or another manager),
named after the net on the output, with the period, phase and duty cycle the
manager's parameters give. They are found by each of:

- `get_clocks -of_objects [get_pins u_mmcm/CLKOUT3]`, the form that does not
  depend on a name;
- `get_clocks sys_u`, by the net's name, and `all_clocks`, and a glob;
- `get_clocks -include_generated_clocks clk50`, which is the pad's clock and
  every clock made from it, so that `set_clock_groups -asynchronous -group
  [get_clocks -include_generated_clocks clk50] -group [get_clocks other]`
  keeps one manager's outputs in one group and cuts nothing between them;
- the name a `create_generated_clock ... [get_pins u_mmcm/CLKOUT3]` gives
  one, which takes the derived clock's place on that pin.

The derived clocks' names, periods and waveforms at the top of a design are
**measured**: they are the ones Vivado 2026.1 listed for the fixtures of
`testdata/fpga/vivado/xdc/` (`clk_mmcm` on `u_mmcm/CLKOUT0`, `feedback` on
`CLKFBOUT`), which `tests/fpga_xdc.rs` now holds the reading to. For a manager
inside the hierarchy the name is taken to be the net's own without its path,
and `_1` is added to a name already taken; both are **quoted** from UG903 and
not measured, so there name the clock by its pin. A manager whose `CLKIN1` no
clock of the file reaches has no derived clocks in the file's terms, though
the flow times its outputs from `CLKIN1_PERIOD`: give the pad a
`create_clock`.

In a `.rcf` the same three exceptions take `-from_clock` and `-to_clock`,
each a glob over the names the flow's own reports give the clocks:
`set_false_path -from_clock u_pll.u_pll.out -to_clock u_pll.u_pll.out1`,
`set_multicycle_path 2 [-start] -from_clock *.out3 -to_clock *.out4`,
`set_max_delay 4.5 -from_clock ... -to_clock ...`. An end that names no
clock anything is timed by draws a warning before placement, with the names
there are, since such an exception changes nothing.

**A late crossing does not stop the route being refined.** A first route
whose longest path is more than one and a half periods is not given other
bels and routed again (`xray::SECOND_ROUTE_WITHIN`). That ratio is read from
each domain's own paths, not from the crossings into it, which are counted in
the capturing clock's figure scaled by its period over the relation: a
crossing 2.57 ns late of 2 ns reads as 2.28 periods of a 16 ns clock. Read
from those, one such crossing stopped the pass for every domain of a design.

What that rests on, and how sure it is: that a manager's outputs share
their counters' common edge when every phase is zero is **quoted** from
UG472's description of the outputs as divisions of one VCO, and is what
Vivado assumes of the clocks it derives on them; nothing here measured it
on a part. The relation uses the phase the parameter says, not the
eighth of a VCO cycle the bitstream rounds it to. There is **no hold
analysis**, so a related crossing is checked for setup only.

## The two edges of one clock in the FPGA flow's estimate

Until 2026-12-12 the same estimate knew one edge of a clock. A register
on the falling edge was in its clock's one domain, so a path from the
rising edge to the falling one, or back, was held to the whole period in
the placement, the route, the routed estimate and the endpoints file: on a
full design on a board with an XC7A100T, logic on both edges of one clock
was passed with half a period it did not have. Since then:

- **A clock's falling edge is a domain of its own**, named after the clock
  (`clk (falling edge)`), with the clock's period. In it are the cells
  clocked on that edge: an `always @(negedge clk)` register (an `FD*_1`),
  a distributed RAM written on it (`RAM*_1`), a cell whose own clock
  inverter is set (`IS_C_INVERTED`, `IS_CLK_INVERTED`, `IS_WCLK_INVERTED`:
  a shift register, a `DSP48E1`), a block RAM's or FIFO's port whose
  inverter is (`IS_CLKARDCLK_INVERTED`, `IS_CLKBWRCLK_INVERTED`,
  `IS_RDCLK_INVERTED`, `IS_WRCLK_INVERTED`), and the `Q2` of an `IDDR` and
  the `D2` of an `ODDR` in `OPPOSITE_EDGE`, which is those primitives'
  default.
- **The two domains are related** (`fpga::xray::timing`, `edge_relations`):
  from the rising edge to the falling one a path has the time the clock is
  high, and from the falling edge to the next rising one the rest of the
  period. That is half each for an even clock; a `create_clock -waveform
  {rise fall}` says otherwise for a clock of the file (in a `.rcf`,
  `-waveform <rise>,<fall>`), and `CLKOUTn_DUTY_CYCLE` for a clock
  manager's output. A manager's output's falling edge is that output so
  much later, so it is related to the manager's other outputs and their
  falling edges as well, by the same `setup_relation`.
- **They are timed as any related crossing is**, in the capturing domain,
  as a path group of its own, with one difference: a pad timed against one
  edge of a clock (a `set_input_delay`, which is after a rising edge) starts
  paths to the registers on the other edge, where between two clocks of one
  manager only registers do. A path between two registers on one edge has
  the whole period, as before.
- **A register on an inverted clock net is one on the falling edge.**
  `wire nclk = ~clk; always @(posedge nclk)`, or a module given
  `.clk(~clk)`, is turned round before mapping
  (`fpga::techcells::fold_clock_inverters`) into the same `FD*_1` on `clk`,
  as Vivado takes the inverter into the flip-flop. Before, the complement
  was a lookup table driving a global buffer of its own, a second clock tree
  no constraint named: those registers were in no domain and **neither
  started nor ended a timed path**, so their paths were missing from every
  estimate rather than held to the wrong time.

What the flow prints: before placing, `the two edges of one clock, timed
across from one edge to the other: clk to clk (falling edge) 4.000 ns, ...`;
after the route, `routed paths between the two edges of one clock, timed:`
with each direction's endpoints, latest arrival, relation and slack. A late
crossing makes its capturing domain late, counted in that clock's periods
as every crossing is (4.15 ns of 4 reads `8.29 ns of 8 ns`), and the
warning (`F0410`) names the endpoint and what it was allowed; the latest
path printed for a late domain is the one furthest past what it is
allowed, with that figure. In the endpoints file (`--timing-endpoints`)
each `endpoint` line carries what the endpoint is required by, the
relation for a crossing; an endpoint reached from both edges has a line
for each.

An exception between clocks (`set_false_path -from [get_clocks a] -to
[get_clocks b]` and the others above) names both edges of each clock, and
is not about the two edges of one: nothing here takes the half-cycle paths
of a clock out as a group. A `set_max_delay` or `set_false_path` on the
cells does.

**What is left out.** A latch is timed as it was, as a flip-flop on its
gate's clock in that clock's rising domain whichever way it is open:
with time borrowing a transparent latch has more than half a period from
a register on the same clock, and a path through an open latch is not
followed. An `ISERDESE2` and an `OSERDESE2` are timed on one edge. That an
`IDDR`'s `Q2` leaves on the falling edge in `OPPOSITE_EDGE` is UG471's
account, **quoted**, not measured against Vivado's timer here. There is no
hold analysis, and a half-cycle path is where hold is easiest and setup
hardest.

## Maximum delays, and what else a path constraint may say

A `set_max_delay` naming cells or pins at one end is the time a path from
them (`-from`), or to them (`-to`), may take from its launching edge to
when it must be settled at its end, in place of what the clocks give it:
the period, the relation between two edges or two clocks, or a multicycle
path's periods. With `-datapath_only` or without: this timing does not tell
them apart, and counts the clock's arrival at both ends either way. From a
path's start it stands over one to its end. The paths from the cells given
one figure are a path group of their own (`PlaceTiming::max_from`), so the
placement's criticalities, the route, the estimate, the latest path and the
endpoints file all hold them to it.

Until 2026-12-12 a maximum delay was applied by moving the cell's launch or
capture by its difference from the period. The placement's first round read
that; then each register's launch and setup were rewritten for the site it
was placed on, and the route, its report and the verdict held those paths
to the period again, with no message. On the same full design a
`set_max_delay -datapath_only -from` its falling-edge registers changed
nothing that could be seen.

What the 7-series timing honours of each form, and what it says of the
rest:

| The constraint | What happens |
|---|---|
| `set_max_delay [-datapath_only] -from <cells, pins>` or `-to <cells, pins>` | honoured, as above; a pin stands for its cell when it is `C`, `D`, `CLK`, `I`, `I0` or `O`, and any other is a warning |
| `set_false_path`, `set_multicycle_path N [-setup]`, `set_max_delay` with both `-from` and `-to`, each cells, pins or ports | honoured since 2026-12-13, by the 7-series flow: applied to the paths from the cells its `-from` names to those its `-to` names, and to no others ("Exceptions naming both ends", below). Until then **not applied**, and said. On any other family a warning (`F0113`) |
| `set_max_delay` on a pad no constraint puts in a clock's domain, or on a cell no clock reaches | **not applied**, and said by the flow, with how many of the cells it names are so |
| any of the three whose end no cell or pad of the placed design answers to | changes nothing, and said by the flow: the cells were optimised away, or the glob is mistyped |
| `set_false_path -from <cells>` or `-to <cells>` | honoured: those paths are in no path group |
| `set_multicycle_path N [-setup] -to <cells>` | honoured: `N` periods of the capturing clock, or the relation and `N − 1` more across a crossing |
| `set_multicycle_path N -from <cells>` alone | honoured since 2026-12-13: every path from those cells has `N` periods (the relation and `N − 1` more across a crossing) |
| `set_multicycle_path -hold`, `set_false_path -hold` | a note: there is no hold analysis |
| `set_min_delay` | **not applied**, a warning (`F0113`): there is no hold analysis |
| any of them `-through` | **not applied**, a warning (`F0113`) |
| between clocks (`get_clocks` at both ends, `-from_clock`/`-to_clock`) | the table above |
| `set_input_delay -clock c [-max] ns <ports>` | honoured: the pad is in `c`'s rising domain, launched that long after the edge less the clock's own insertion. `-clock_fall`, `-rise`, `-fall`, `-reference_pin`, the latency flags, a virtual clock and `-add_delay` against a second clock are each a warning and dropped; `-min` is a note |
| `set_output_delay -clock c [-max] [-clock_fall] ns <ports>` | honoured since 2026-12-12: what ends at the pad is in `c`'s domain, on the edge named, and must be settled that long before the edge, counted from the clock's edge at the clock's own pad ("Output delays", below). `-add_delay` against the same clock and edge keeps the longer delay; a later line without it takes an earlier one's place. `-rise`, `-fall`, `-reference_pin`, the latency flags, a virtual clock, no `-clock`, and `-add_delay` against a second clock or the other edge are each a warning (`F0113`) and dropped. `-min` alone is read and **not checked**, a warning once a file |

## Exceptions naming both ends

`set_false_path -from A -to B`, `set_multicycle_path N [-setup] -from A -to
B` and `set_max_delay d -from A -to B` say something of the paths that
start at `A` *and* end at `B`, and of no others. The case that asked for
it: a link to a device that supplies the clock drives a strobe gated by a
direction signal sampled on the clock's falling edge, `stp = stp_q &
~dir_f`, and the strobe's pad has an output delay. The path from `dir_f`
through the gate to the pad is timed against the next rising edge less
the delay, half a period away; what it gates is a period later. Until
2026-12-13 such a line was read and not applied, so that one path put the
clock's estimate near two periods, listed the pad late, and hid every
real result. One-ended forms do not say it: `-from dir_f` alone would
also take out anything else that register drives, and `-to stp` alone
would take the pad's real path from `stp_q` out with it.

**How it is applied** (`fpga::place::Betweens`). The analysis is by
blocks: a forward pass gives each pin its latest arrival over every path
of a group, and cannot say of an arrival which start it came from. So the
cells are classed by which such lines' `-from` they are among, and the
paths from each class are a path group of their own, as the paths from
the cells of one `set_max_delay -from` already were. Within a group every
path to a given endpoint is under the same lines, so the exception is
then the endpoint's: not an endpoint of the group (a false path), or held
to `N` periods (the relation between two edges or two related clocks and
`N − 1` periods more: the following capturing edge for 2), or to the
delay. The paths from every other cell are the groups they always were,
and still reach that endpoint. Every analysis reads the same groups: the
placement's criticalities, the router's, the routed estimate and its
warning, the latest path, the per-pad report and the endpoints file; and
the registers a held pad's budget would confine near it
("Output delays") are not confined by a path that is false.

**What each end may be.** A cell, a pin of a cell (it stands for its
cell: `C`, `D`, `CLK`, `I`, `I0`, `O`), or a port, which is its pad; in a
`.rcf` a glob over instance and port names. So cell to port, cell to
cell, port to cell and port to port are all one form. One line of an XDC
naming several cells at each end is the paths from any of its starts to
any of its ends.

**Ranking.** Of several on one path a false path stands over a maximum
delay and a maximum delay over a multicycle path, as Vivado ranks them;
`set_max_delay -from` alone stands over one with both ends, and one with
both ends over `set_max_delay -to` and over a `-to` multicycle path. A
one-ended `set_false_path` takes its cells out whatever else is written.

**What is not covered.**

- **A pin does not narrow its cell.** Every output of a cell is one
  start, and every data input one end: `-from [get_pins u/Q1]` of a cell
  with two outputs is both.
- **`-through`** is a warning and dropped, as before.
- **A clock at one end and cells at the other** (`-from [get_clocks c]
  -to [get_ports p]`) is not this form. Between clocks at both ends the
  table above stands: applied between two outputs of one clock manager;
  nothing takes the paths between the two edges of one clock out by the
  clocks' names, which is what naming the cells is for.
- **Hold**: `-hold` forms are a note; there is no hold analysis.
- **Cost.** Each distinct set of lines a cell starts is a forward and a
  backward pass more in every domain, in every round. A handful is
  nothing; a file with hundreds of such lines of different starts has
  not been measured.
- Checked against this flow's own reports (`fpga::xray::timing`'s test,
  `tests/fpga_xray_between.rs`, `tests/fpga_xray_edges.rs`), not against
  Vivado's timer for the same lines.

A line whose `-from` or `-to` names nothing in the placed design, or
whose starts are all untimed, is said to change nothing.

## Output delays

A register that drives a pad is read by a device outside the part, which
counts from an edge of the clock *at the clock's pad* and asks for the
data some time before the next edge. `set_output_delay -clock c -max d
<ports>` says how long: the device's setup and the board's delay to it. A
board with an XC7A100T and a ULPI PHY that supplies a 60 MHz clock (16.667
ns) and asks 5 ns of setup on what the part drives is `set_output_delay
-clock ulpi_clk -max 5.0 [get_ports {ulpi_stp ulpi_data[*]}]`, and leaves
11.667 ns from the clock's edge at its pad to the data settled at its own.

Until 2026-12-12 this was a warning and nothing more, and under the fitted
delay model no path to a pad was timed at all: such a path could take any
time and every report passed.

**What the pad is held to.** The pad's inputs (its data, and its
tristate's enable) end paths in the clock's domain, with a capture of the
output buffer, the delay, and the clock's way in from its pad to a
register (`fpga::xray::timing`, `place_timing`). A path to the pad is then
an endpoint like any other: in the placement's criticalities, the
router's, the routed estimate and its warning (`F0410`), the latest path,
and the endpoints file. The registers that drive a held pad, directly or
through one lookup table, are also kept to the sites its budget reaches,
as the registers an input delay's pad feeds are
(`place::confine_to_input_budget`); one a region holds elsewhere stays the
region's, and is late if the region is far. With `-clock_fall` the pad is
in the clock's falling-edge domain, and registers on the rising edge reach
it in the time the clock is high. What the pad carries *into* the fabric
is not put in a domain by its output delay: that takes an input delay.

**What the flow prints.** Before placing, how many pads are held. After
the route:

```text
note: routed output delays: 6 path group(s) to 4 pad(s), 1 late; each arrival is the clock from its pad to a register, the register's clock to the pad's buffer, and the buffer:
    far$io0.dout (clk): 12.932 ns = 4.691 + 4.967 + 3.274, required by 12.000 ns (the edge less the delay of 8.000 ns), slack -0.932 ns, LATE
    and 5 more with more slack (`--timing-endpoints` lists every one)
```

every late one, or the one with least slack when none is. A late pad makes
its clock late: the estimate counts the pad with the delay in its capture
(20.93 ns of 20 above), and the warning names the pad as one an output
delay holds. The endpoints file has a line for each: `output_delay <clock>
<arrival> <required> <slack> <the clock's way in> <register to buffer>
<buffer> <delay> <pad>.<pin>`, beside the same paths' `endpoint` lines.

**What is in the arrival, and what is not.** This is the part to read
before trusting a slack.

| Part of the arrival | Where the figure is from |
|---|---|
| the clock from its pad to a register | **one figure a speed grade**, `CLOCK_INSERTION`: 4.2, 4.62 and 5.27 ns at grades 3, 2 and 1 under the fitted model, with the 0.07 ns or so every capture carries for the clock's uncertainty. Grade 3's is Vivado 2026.1's clock delay to the registers of one design of the corpus (`qor/gray_cdc.v`, 4.01 to 4.30 ns: a clock that comes in at a clock-capable pad and through a global buffer on the XC7A100T), and the others that figure scaled as the same registers' clock moved. **It is not this design's clock route**: the pad's road to its buffer is not timed, so a clock that enters far from its buffer is charged the same |
| where this register's clock is later than the earliest | the die's table of the global clock's arrival by column and clock region (`PlaceTiming::clock`), measured for the XC7A100T and the XC7A35T, up to a quarter of a nanosecond; nothing for another die |
| the register's clock to output, the cells, the routed connections | as every path's: Vivado's arcs and the routed delays fitted to its timer |
| the output buffer | **one figure a speed grade**, `OUTPUT_BUFFER`: 3.151, 3.274 and 3.529 ns, Vivado's arc for the corpus's `OBUF`s at `LVCMOS33` with its default drive and slew. **Not the pad's own** standard, drive or slew: a fast slew or a stronger drive is earlier than this, a weaker drive or a slower standard later |

Not in it at all: the board's trace (put it in the delay), and the load on
the pad.

Three cases where the figure for the clock does not fit, each said by the
flow as a warning when a held pad is behind such a clock:

- **A clock no global buffer drives.** A clock of fewer than eight clock
  pins is not given a global buffer, and reaches its registers through
  general interconnect by a route this timing does not count. The pad may
  be later than reported by more than the figure. The check does not hold
  there; `--timing-endpoints` writes each clock's routed arrival at its
  registers, which is what to add by hand.
- **A clock manager's output.** The arrival is counted as if the clock
  came straight from its pad through a global buffer. A manager whose
  feedback takes the insertion out puts the pad earlier than reported, by
  up to the figure: the check errs late there, and how much is not known
  to this flow.
- **A delay against the pad's clock when the registers are on a manager's
  output of it** is not applied, and said: the delay is against the clock
  the registers that drive the pad are on, or that clock's other edge. A
  path from a register on one output of a manager to a pad held against
  another is not timed either, as no pad's path across two clocks is.

**A register in the IO tile.** This flow puts a plain register in a slice
and never in the `OLOGIC` beside its pad, so every held path has a route
from a slice to the pad. An `ODDR` written by name is in the `OLOGIC`, and
its pad's delay is checked as any other's, with the `ODDR` timed as a
slice flip-flop is (its clock to output, and no figure for when the clock
reaches an IO tile): **the `OLOGIC`'s own clock to output is not in this
flow's data**, since Project X-Ray's timing files have none for it and
nothing here measured Vivado's. An `OSERDESE2` is the same.

**Hold is not checked.** A `-min` delay (what the device outside needs
the data held for, negated) is read and nothing holds a pad to it: this
flow has no minimum-delay analysis anywhere. It is a warning, once a file.
What can be said without one: where the clock comes straight from a pad
through a global buffer, the data leaves the pad after the edge by the
clock's way in, a clock to output, a route and the buffer, each of them
positive, so a device that needs its data held for no longer than zero
after the edge is safe by construction, and one that needs it held for
several nanoseconds is very likely so. Behind a clock manager that takes
the insertion out that argument is gone, and nothing here checks it.

**Checked, and not.** That a held pad is an endpoint with the delay, the
buffer and the clock's way in in its capture, that the two edges are
told apart, that a pad's input side and a pad with no delay are left as
they were, that a far register is reported late and a free one is placed
in time: `fpga::xray::timing`'s and `fpga::place`'s own tests and
`tests/fpga_xray_output_delay.rs`, against what the flow itself reports.
**Not measured:** any of it against Vivado's `report_timing` for the same
pad, or on a part. The two figures are Vivado's for other designs, quoted
here for this one.

So **delays at pads are supported for setup, against a clock that comes
in at a pad**: an input delay against a rising edge, an output delay
against either. A pad with neither is untimed unless the legacy delay
model is asked for, which times every pad in every domain against the
period.

## Test data

`testdata/timing/<name>.rtl` (plus an optional `<name>.rcf` and
`<name>.lib`) with `<name>.timing` and `<name>.cdc` expectations, driven
by `tests/timing_report.rs`; `UPDATE_EXPECT=1` rewrites them. The cases
cover a register-to-register path whose slack is worked out by hand in
the test, two clocks, a false path, a multicycle path, a combinational
loop, a standard-cell netlist against a Liberty library, an
unsynchronised crossing, a correct two-flop synchroniser, a reconvergence
bug and an asynchronous FIFO. Where a number is checkable by hand the
test asserts it as well as snapshotting the report, so a golden file
cannot drift into being wrong but stable.
