# The annealing schedule

`docs/fpga.md` says what the placer is. This is the account of its
**annealing schedule**: what it was, why it improved nothing at all, what
the literature says a schedule should be, and what each piece of that was
worth when it was measured.

Everything below was measured on one machine in one sitting, with
`reticle fpga --timing --report`, so the seconds are comparable with each
other and with nothing else. The counted quantities — moves, pips,
wirelength, router nodes visited — are the same on every machine and are
what the tests assert on.

## The finding: it improved nothing

The placer's annealer did not work. Not "worked less well than it might":
it ended at **exactly** the wirelength legalisation handed it.

| design | moves tried | wirelength, before → after |
|---|---|---|
| `clock_blink.v`, effort 10 | 470 591 | 240 → **240** |
| `usb_host_target.v`, effort 1 | 6 864 042 | 28699 → **28699** |
| `usb_host_target.v`, effort 3 | 20 797 269 | 28699 → **28699** |
| `usb_host_target.v`, effort 10 | 70 693 890 | 28699 → 23770 |

Only the last row did anything, and it is the one that costs a hundred
seconds. The placer kept the best placement it ever saw, so a run that
"improves nothing" is a run whose random walk **never once got below
where it started**, in half a million moves on a hundred-cell design.

An earlier round saw the `usb_host_target.v` rows and read them as a
problem with the number of moves — below some budget the walk cannot
recover from its start temperature. The `clock_blink.v` row, measured
here, rules that out: 470 591 moves on a design of 106 cells is some five
thousand moves per cell, and it still never got back.

## What it was

The schedule had three of the four parts of Betz and Rose's, and the
missing one is the one that matters.

- **Start temperature** `20 × σ` of the cost change over a random move
  sequence. Present, but `σ` was taken over at most **100** samples
  whatever the design — a hundred draws from the distribution whose own
  spread is the quantity being estimated.
- **`effort · n^(4/3)` moves per temperature.** Present, with
  `effort = 10` where VPR's default is 1.
- **Cooling.** A fixed `T ← 0.9 T`, a hundred and twenty times, whatever
  happened.
- **A range limit on the move generator.** *Absent.* A move drew its
  destination uniformly from **every site of its kind on the die**.

## What the literature says

Betz and Rose, *VPR: a new packing, placement and routing tool for FPGA
research*, FPL 1997, §3. Quoted rather than paraphrased, because three of
these are numbers and the fourth is a table:

> We first create a random placement of the circuit. Next we perform
> `N_blocks` moves (pairwise swaps) of logic blocks or IO pads, and
> compute the standard deviation of the cost of these `N_blocks`
> different configurations. The initial temperature is set to 20 times
> this standard deviation, ensuring that initially virtually any move is
> accepted at the start of the anneal.

> the default number of moves evaluated at each temperature is
> `10 (N_blocks)^1.33`

> A new temperature is computed as `T_new = α T_old`, where the value of
> `α` depends on the fraction of attempted moves that were accepted
> (`R_accept`) at `T_old`

| `R_accept` | `α` |
|---|---|
| `> 0.96` | 0.5 |
| `0.8 < R ≤ 0.96` | 0.9 |
| `0.15 < R ≤ 0.8` | 0.95 |
| `≤ 0.15` | 0.8 |

> it is desirable to keep `R_accept` near 0.44 for as long as possible.
> We accomplish this by using the value of `R_accept` to control a range
> limiter -- only interchanges of blocks that are less than or equal to
> `D_limit` units apart in the x and y directions are attempted. …
> Initially, `D_limit` is set to the entire chip. Whenever the
> temperature is reduced, the value of `D_limit` is updated according to
> `D_limit_new = D_limit_old (1 − 0.44 + R_accept_old)`, and then clamped
> to the range `1 ≤ D_limit ≤` maximum FPGA dimension.

> the anneal is terminated when `T < 0.005 * Cost / N_nets`.

Two things follow that this placer had got wrong, and a third that the
paper could not have got wrong because its situation is not ours.

## Why a die-wide move set cannot work

The cooling table and the range limiter are **one mechanism in two
halves**, and the half this placer had was the passive one. `α` reacts to
the acceptance rate; only `D_limit` *acts* on it.

Without `D_limit`, a move on an ECP5 `LFE5U-12F` sends a cell to a random
one of 24 288 lookup-table sites on a die whose longest side is 73 tiles
— which is where the 73 in the window column below comes from, the
limiter's upper clamp being the largest die dimension. The wirelength
change such a move makes is tens of tiles. There is therefore **no temperature
at which such a move is useful**:

- warm enough to accept one, and the acceptance rate sits near 1, the
  walk is a random-placement generator, and the analytic solve's answer
  is gone;
- cool enough to be selective, and *every* move is a large uphill one and
  *every* move is refused. The budget is spent being told no.

The schedule passes through the second regime on its way down and never
visits a regime in between, because there is not one. That is the whole
explanation of the table at the top, and it is why raising the move count
looked like it helped: at effort 10 there are simply enough moves in the
brief window where the temperature and the die's scale overlap.

The measurement, `clock_blink.v` under the old schedule, one line per
temperature (`--place-schedule`):

```
  step   window     tried  accepted  rate   cost
     0       73      4570      4525   99%    5946
    10       73      4568      4490   98%    5456
    40       73      4569      3130   68%    4793
    60       73      4570      1138   24%    3018
    69       73      4569       599   13%    2113
```

It starts at a wirelength of 240, is at **5946** after one temperature,
and is still at 2113 when it gives up. The window column never moves,
because there was no window.

## What this placer is not

VPR anneals a **random** placement. This placer anneals the output of an
analytic solve and a legaliser, which have already put every cell roughly
where it belongs. Both of the paper's "start hot and start wide" choices
are chosen *so that* the initial placement is destroyed — "ensuring that
initially virtually any move is accepted" — and that is exactly the wrong
thing to do to a placement that is worth keeping.

So two of the four parts are adapted, and the adaptation is the part of
this that is not in the literature:

- **The start temperature is solved for, not scaled.** A bisection on the
  placer's own acceptance rule over the sampled cost changes finds the
  temperature at which the target fraction — 0.44, the same number the
  range limiter aims at — would be accepted. The walk begins where the
  schedule is trying to hold it instead of far above it.
- **The window starts at one tile**, not at the die. The limiter widens
  it, immediately and on its own, if the acceptance rate asks: that is
  what `D_limit_new = D_limit_old (1 − 0.44 + R_accept)` does when
  `R_accept > 0.44`.
- **The probe that produces the sample undoes every move it makes**, and
  draws from the window the walk will start in. The paper's probe accepts
  everything, which is right when the placement it is walking away from
  is random and so is everything it walks to; here it would measure the
  neighbourhood of a placement that will never be visited. The sample
  size is the paper's `N_blocks` rather than the hundred this placer
  used, which on a four-thousand-cell design was a hundred draws from the
  distribution whose own spread was the thing being estimated.

Both of the paper's rules are still reachable — `--place-hot-start`,
`--place-start-window 0`, `--place-wide-moves`, `--place-fixed-cooling
0.9` — because the difference between a design decision and a preference
is whether it was measured.

One more thing is new. The paper's exit criterion,
`T < 0.005 · Cost / N_nets`, assumes a walk that started hot; solved for
a target acceptance at an already-good placement, the start temperature
can be *below* that threshold on the first step, and a literal reading
would skip the anneal. The criterion is therefore checked after a step,
and only when that step improved nothing: it describes a walk that has
finished, not one that has not begun. A second exit counts temperatures
that improve nothing while the acceptance rate is in the quench band
(`≤ 0.15`), for a walk that has converged while still nominally warm.

## The acceptance rate, measured

This is what the schedule looks like now on `clock_blink.v` at effort 10.
The window column is the mechanism that was missing.

```
  step   window     tried  accepted  rate   cost
     0        1      4494      2477   55%     454
     4        2      4544      1917   42%     510
     9        1      4498      2202   48%     336
    20        1      4513      1619   35%     317
    40        1      4520      1117   24%     234
    60        1      4504       761   16%     181
    72        1      4484       533   11%     149
```

Three things to read off it:

1. **The walk stays in the same country as where it started.** The worst
   it reaches is 510 against a starting 240, not 5946; it is back under
   240 by step 39 and at 144 by the end. The old schedule's *best* step
   was nearly nine times worse than the placement it was handed.
2. **The acceptance rate decays** from 55% through the 0.44 target and
   into the quench band, instead of being pinned at a third by a window
   that cannot shrink. That decay is what lets the cooling table reach
   its `0.8` band and the anneal terminate: 73 temperatures of a 120
   budget, stopped by the temperature criterion.
3. **The window moves, and it is the limiter moving it.** Steps 4 to 11
   widen to 2 tiles because the acceptance rate was above 0.44, and it
   comes back to 1 as soon as the rate does. That is the feedback loop
   working on a design small enough to watch.

The rate cannot fall to zero, and it is worth saying why: an ECP5 logic
tile holds eight lookup tables, so a great many moves change the
tile-granular wirelength by **exactly zero** and are accepted at any
temperature. `R_accept` here has a floor of a few per cent that is a
property of the fabric and not of the walk. It is below the 0.15 band
boundary, so nothing in the schedule is upset by it, but a future cost
function with a sub-tile term would change these numbers.

## What it is worth

### `usb_host_target.v` — 3168 LUT4, 1108 flip-flops, some 4300 movable cells

Three numbers per row that are not seconds: the wirelength the annealer
reached, the pips the router then needed, and the nodes its maze
expansions took off the queue. The last is the router's work and means
the same thing on every machine.

| schedule | effort | `place` | `route` | whole flow | wirelength | pips | router nodes |
|---|---|---|---|---|---|---|---|
| before | 10 | 98.1 s | 93.2 s | 193.0 s | 28699 → 23770 | 63 301 | 532 127 182 |
| **after** | **10** | 100.8 s | 90.6 s | 192.3 s | 28699 → **13188** | **55 458** | **494 301 341** |
| after | 3 | 29.3 s | 104.6 s | 134.7 s | 28699 → 13421 | 55 597 | 573 316 176 |
| after | 1 | 10.5 s | 107.1 s | **118.5 s** | 28699 → 14396 | 56 981 | 595 772 795 |

At the default effort the schedule is **free**: the same flow time to a
wirelength 45% shorter and 7 843 fewer pips. The placer does fewer moves
than it used to — 44.3 million against 70.7, because the schedule stops
at 71 temperatures instead of 103 — and each costs more, so the two
cancel. Counted rather than timed:

| per move | before | after |
|---|---|---|
| legality steps | 15.1 | 21.0 |
| cost pin reads | 15.7 | 25.3 |

**A windowed move is usually a swap, and a die-wide move usually is
not.** Only 13% of this part's lookup-table sites are occupied, so a
destination drawn from the whole die is almost always empty and the move
is one cell going somewhere; a destination drawn from one tile's
neighbourhood of a compact placement is usually taken, and the move is
two cells exchanging. Two cells touch twice the signals. That is the
whole of the extra cost, and it buys a move that is worth making.

One thing got cheaper. The best placement seen is now recorded at a
temperature boundary rather than on every improving move — 62 snapshots
against 681 — because a move is accepted a hundred times more often than
it was and a snapshot copies the whole placement. At the temperatures
where it matters the walk is nearly monotone, so the end of a step is
within a move or two of the best point inside it.

What the schedule bought is the knob. Effort used to be a lever that only
went the wrong way — the previous round measured effort 3 saving 43 s of
placement and spending **296 s** more on routing, because the router pays
for the placement it is given. It is now a genuine trade: **effort 1 is a
39% faster whole flow than the old default**, and its placement is still
39% shorter than what the old default produced with ten times the moves.

Between runs the router's time varies by about 15% on this machine; the
counted columns do not vary at all. Effort 3's route was 91.0 s on one
run and 104.6 s on another, so read the `route` column of the lower two
rows as "about the same as effort 10's" rather than as a regression.


### `clock_blink.v` — 72 LUT4, 26 flip-flops

The small design, where the old annealer's failure is starkest: it
improved nothing at **any** effort, including 10.

| schedule | effort | `place` | `route` | whole flow | wirelength | pips | router nodes |
|---|---|---|---|---|---|---|---|
| before | 10 | 0.51 s | 0.86 s | 2.29 s | 240 → **240** | 1089 | 5 953 689 |
| **after** | **10** | 0.39 s | 1.23 s | 2.59 s | 240 → **144** | **1014** | 7 434 112 |
| after | 3 | 0.23 s | 1.16 s | 2.36 s | 240 → 164 | 1026 | 7 187 394 |
| after | 1 | 0.18 s | 1.20 s | 2.38 s | 240 → 164 | 1060 | 7 444 816 |

The placement is 40% shorter and needs 75 fewer pips; the flow takes
about the same time either way, because 2.3 seconds of it is a second of
fabric expansion and a second of routing a hundred signals.

**The router does more work on the better placement** — 7.4 million
against 6.0 million nodes off the queue — which is worth stating because
it is the opposite of what happened on the large design, where the better
placement cost the router 7% less.

Why, is a **reading and not a measurement**: the A\* estimate charges
`astar_weight` per tile of Manhattan distance still to cover, so a short
connection is guided less strongly than a long one and the search spreads
further before it commits. If that is right, a tight placement is a
weaker search problem per net even while being a better placement, and it
wins overall only once there are enough nets for congestion to dominate —
four thousand on `usb_host_target.v`, a hundred here. Nothing has tested
that, and the obvious test is to vary `astar_weight` and see whether the
two designs move in opposite directions.


## The goldens that moved

Three iCE40 cases in `testdata/fpga/` are placed by this annealer, so
their `.place`, `.route` and `.bits` goldens moved. Every one of them is
accounted for, and one of them is a loss.

| case | wirelength | pips | tiles used | router nodes | set bits |
|---|---|---|---|---|---|
| `blinky_ice40` | 42 → **41** | 198 → **162** | 8 → 10 | 171 700 → **59 674** | 435 → 354 |
| `carry_ice40` | 146 → **115** | 292 → *303* | 32 → **22** | 87 341 → *136 330* | 580 → 607 |
| `ram_ice40` | 186 → 186 | 382 | 19 | 4 539 743 | unchanged |

- `blinky_ice40` is a straight gain: the old annealer improved nothing on
  it either (42 → 42), and the new one finds a placement the router
  serves with 18% fewer pips and a third of the search.
- `carry_ice40` is **a trade and should be read as one.** The placement
  is much better — 146 to 115, into 22 tiles instead of 32 — and the
  router is worse for it: one more rip-up iteration, eleven more pips,
  and 56% more nodes visited. Twenty-two tiles on a synthetic iCE40 with
  eight carry cells is a crowded corner, and this cost function has no
  term that knows that. See "what was not done" below.
- `ram_ice40` does not move at all. Its cells are pinned by the block
  RAM's site and by package pins; there is nothing for a window of one
  tile to do.

`blinky_ice40.asc` moves with its `.bits`, being the same bitstream
written out in full.

Four assertions in `tests/fpga_trellis.rs` moved with the placements, and
three of them should never have been placement-dependent:

| test | was | is |
|---|---|---|
| `a_distributed_ram_and_two_reset_domains_share_a_die` | 57 logic tiles | 65 |
| `a_register_bit_nothing_drives_is_built_from_a_constant` | 199 bits | 180 |
| `the_clocked_design_routes_and_configures_what_its_header_promises` | `> 600` arcs, 693 | 599 |
| `the_bitstream_decodes_back_to_the_arcs_the_router_chose` | `SLICED.B0MUX` by name | any slice input mux |

The first is the one worth reading, because 65 tiles against 57 looks
like a regression and is not. `lutram_reset_64.v` with `fifo_sync`:

| | wirelength | logic tiles | pips | router nodes |
|---|---|---|---|---|
| before | 2668 → **2668** | 57 | 6790 | 46 591 174 |
| after | 2668 → **1289** | 65 | **6396** | **41 997 067** |

The old annealer improved nothing here either, so what it kept was the
legaliser's placement — which packs cells into the fewest tiles it can
and wires them long. The new one spends eight more tiles and halves the
wirelength, and the router needs 394 fewer pips for it. A tile count is
not a quality measure on a part with 24 288 flip-flop sites and 3036
logic tiles for a design using 65 of them.

The two correctness checks are unaffected in kind. `usb_host_target.v`
still decodes every one of its 114 364 set bits back through the database
into exactly the 35 151 arcs the router chose, with none unexplained, and
`every_block_maps_to_the_logic_it_was_mapped_from` does not involve a
placement at all.


## The site a clock buffer may take

The schedule above judges a site by one question — is it free, and does
nothing else in the tile want the same bel pin — and that question is
enough everywhere the fabric is uniform. On a **global** wire it is not,
because a global wire's neighbourhood is not a function of distance. Two
defects came of asking only it, one from each direction, and they are the
same defect:

- **Nothing could drive the buffer.** On an ECP5 the clock buffer's input
  is the global wire `G_CLKI_<name>`, and an `LFE5U-12F` has fifty-six
  buffers. `block_ram_2048.v`, whose clock enters on ball **A2** — a
  top-edge pad, site `X4Y0/PIOA` — put its buffer where the block RAMs
  are and the router said *"no path exists from the driver of `clk` to
  `clk$gbuf.CLKI[0]`: the architecture has no wire joining them"*. It
  reproduces today by confining `*gbuf*` to the one tile the block RAMs
  pull it towards (`region 3 25 3 25`): the placer chooses `X3Y25/LDCC3`
  and the router says exactly that, word for word.
- **The buffer could drive nothing.** On the iCE40-like architecture this
  crate carries, a block RAM's clock pin is fed from its tile's local
  tracks and from nothing else. A round that let a memory's clock earn a
  buffer therefore made `ram_ice40` stop routing, with *"no path exists
  from the driver of `clk$gb` to `mem$ram_w0_d0.RCLK[0]`"*, and the round
  that found it reverted the mapper rather than fixing the placer.

### What a pad can reach, measured

Asked of the graph rather than reasoned about — one breadth-first sweep
forward from `X4Y0/JPADDIA_PIO`, the wire ball A2's pad drives:

| | |
|---|---|
| wires reached | 623 532 of the die's 1 096 425 |
| `gb` sites whose `G_CLKI_*` is among them | **49** |
| `gb` sites whose `G_CLKI_*` is not | **7** |

The seven are `LDCC3`, `LDCC4`, `LDCC8`, `LDCC11` and `LDCC13` at
`X3Y25`, and `RDCC11` and `RDCC13` at `X69Y25`. So the earlier round's
reading — that a buffer "at X3Y25 looks nearest to a block RAM at Y25 and
a top-edge pad has no path to it" — is half right and worth correcting:
**nine of the fourteen buffers in that very tile are reachable from that
very pad.** The tile is not the unit; the buffer is.

That matters because of what it does to the annealer. All fourteen `LDCC`
sites are in one tile, so a move between them changes the tile-granular
wirelength by **exactly zero** — and a zero-cost move is accepted at any
temperature, as "The acceptance rate, measured" above says it must be. A
buffer that legalisation put on a reachable site is therefore shuffled
onto an unreachable one for nothing, by whichever draw of the random
number generator comes next. Nothing about that is flaky: it is the same
site for the same seed every time. It is arbitrary, which is worse,
because it means the build works or does not for reasons no input states.

### The question the placer asks now

`place::confine_to_reachable` runs after the pin constraints and the
regions and before legalisation, and gives a cell a set of sites rather
than letting distance decide alone. Only a pin the architecture puts on a
**global** wire is asked about — on these two families that is a clock
buffer's input and output and nothing else — and only against the other
end of the signal that pin carries. Which end the sweep starts from
depends on which end has one wire:

- **A counterpart a package pin fixes** has exactly one wire, so the
  sweep starts there and runs towards the candidate sites. One sweep
  answers the question for all of them at once, and the answer is exact.
  This is the ECP5 case: a clock enters the die at a pad, and the pad is
  `set_io`'d.
- **A movable counterpart** has one wire per site of its kind — 24 288
  for a flip-flop. Seeding a sweep with all of them costs thirty times as
  much and narrows nothing, because the sites of a kind are
  interchangeable: if one is reachable they all are. So that direction is
  swept from the *candidate pins* outwards instead, and the question it
  answers is the one that has actually been wrong — whether a path to
  that kind of site exists **at all**. This is the iCE40 case: no `SB_GB`
  reaches any block RAM's clock, so the answer is no and the design is
  refused.

A cell left no site is `PlaceError::NoReachableSite`, which names both
pins and both cells and says how many sites of the kind the part has. The
router used to find both of these, one sink at a time, after a whole
placement had been computed.

### What it costs

Counted, not timed, in `PlaceWork::reach_steps` — wires taken off the
sweep's queue:

| design | graph | wires swept |
|---|---|---|
| `block_ram_2048.v` on an `LFE5U-12F` | 1 096 425 wires | 765 754 |
| `blinky_ice40` and `carry_ice40` | 19 872 wires | **1** each |
| `ram_ice40` | 19 872 wires | **0** |

Three things set that cost. A sweep **stops as soon as it has its
answer**: the two iCE40 designs with a buffer cost one wire each, because
a `glb<n>` wire drives a logic tile's clock pin directly and the first
node off the queue settles it, and the ECP5 design's three output-side
sweeps cost 142 222 between them for the same reason, while its one
input-side sweep costs 623 532 because it has to exhaust the die to prove
that seven buffers are not in it. A design with **no globally-wired pin**
pays nothing at all, which is why `ram_ice40` — whose clock is under the
global-buffer threshold and gets no buffer — is a zero. And the cost is
paid **once, before legalisation**: a move pays one binary search in a
list of at most a few dozen sites, so the adaptive schedule's 44 million
moves on `usb_host_target.v` are untouched. For scale, routing
`block_ram_2048.v` takes 4 654 993 nodes off the *router's* queue, so the
whole check is about a sixth of one route of the design it protects.

That last claim is a tripwire and not a comment:
`the_reachability_check_does_not_grow_with_the_move_count` runs one design
twice in one process at ten times the move effort and asserts that the
move count changed and `reach_steps` did not. A check that asked the
routing graph on every proposal would be a number that tracks the moves,
and that is the thing worth asserting — not a number of seconds.

### What it would and would not catch

Seeding with the union over where the other end *may* go makes the answer
a **relaxation**: a site is kept when some placement of the other end
could reach it. So the check never rejects a site that could have worked,
and it does not catch a buffer that reaches some sites of a kind but not
the ones the rest of the placement wants — an ECP5 `TDCC` whose quadrant
does not hold the flip-flops it clocks would still be found by the
router. What it does catch is exactly the two failures above: a
counterpart a package pin fixes, where the answer is exact, and a kind no
site of which is reachable, which no relaxation can hide.

### What it cost the placements

Nothing measurable, which is the answer a narrowing constraint should
give when the sites it rules out were not the ones being chosen.

| | before | after |
|---|---|---|
| `block_ram_2048.v` wirelength | 1373 → 1362 | 1373 → **1362** |
| its pips, router nodes | 603, 4 654 993 | **603**, **4 654 993** |
| its tiles, set bits | 37, 1259 | **37**, **1259** |
| the three iCE40 goldens | — | **byte for byte unchanged** |

`testdata/fpga/ecp5/block_ram_2048.rcf` carried the workaround for the
first failure — a one-tile region that pinned `*gbuf*` to the top edge —
and it is gone. The placement with the region and the placement without
it are the same placement, site for site, which is what says the placer
is now choosing rather than being told.

### "A flaky test", which was not one

The iCE40 half arrived as a report of flakiness: `tests/fpga_pnr.rs`
reddened one full gate with the `RCLK` message above, then passed twelve
runs in isolation and passed again in the same full-suite position. That
reading is wrong, and the wrong reading is the useful part, because a
placer whose output depends on anything but its seed would be a much worse
problem than this one.

What was measured instead:

- `tests/fpga_pnr.rs` run **thirty times** on the base this round started
  from, eight test threads, in the full-suite position: **0 failures**. A
  placement is reproducible, as `the_same_seed_gives_the_same_placement`
  already says.
- The failing message reproduced **deterministically** by restoring the
  one input condition it needs — a global-buffer threshold low enough that
  a memory's two clock pins earn a buffer — and it comes out byte for
  byte: *"no path exists from the driver of `clk$gb` to
  `mem$ram_w0_d0.RCLK[0]`"*. That is now
  `a_clock_buffer_that_cannot_reach_its_loads_is_a_placement_error` in
  `tests/fpga_pnr.rs`.

So the gate that reddened was measured on a base that had since moved:
commit `87dc304` let a memory's clock bypass the threshold, and `21a008e`
took it back out the same day. `CLAUDE.md` says a gate measured on a base
that has since moved does not count, and this is what that costs when it
is read as nondeterminism instead — two rounds, one of which is this one.
Nothing was made rarer here; the condition that produced the message is
now a test, and the placer refuses it before the router ever sees it.

## Reproducible builds

A build is meant to be the same bytes every time it is run: the
ChipWhisperer-Husky's byte-identity checks compare bitstreams across builds,
and a golden file is a claim about every run. On 2026-11-10 one 7-series build
in 1,360 broke that. `regfile_alu` (`testdata/fpga/vivado/qor/`) at
`--place-seed 16`, built by `a5a2811f`'s release binary as
`tools/vivado-parity/achieved.sh` builds it (for the `xc7a100t-ftg256`,
which is what its log names), panicked in `Placement::place` with *"site 47009
already holds an instance"*. Seventeen reruns of the same command did not
(reported by the run that found it, not repeated here).

### What was measured

**CHECKED, 10 November 2026**, with that binary (sha256 `56cc37de…`) and the
constraints that run was given:

- **Site 47009** is `X124Y100/SLICEL_X1_CARRY4` in that build's graph: one of
  a carry chain's sites. The build's exported netlist, written before
  placement, is byte for byte the one every rerun writes, so the run differed
  in the placer or after the netlist was built, not in synthesis.
- **The same build repeated**: 8 at once, then 12 at once over every design of
  the corpus at seeds 3 and 16. Every one wrote the same bitstream, Vivado
  netlist, placement, routes, timing endpoints and report as the others. Seeds
  1, 10, 15, 17 and 18 of the run that panicked rebuild to its bitstreams.
- **Other seeds**: `regfile_alu` at seeds 21 to 400, and every design of the
  corpus at seeds 21 to 100, with the build after the fix below: no clash,
  and every build finished.
- **Every hash order, on purpose.** std's `HashMap` and `HashSet` take random
  keys per process, so a run is one draw of every iteration order, and a
  thousand runs a thousand draws of the ones that happen to come up. A
  scratch build (never committed) made every `HashMap` and `HashSet` in
  `src/` take its keys from `RETICLE_CHAOS`, first one key for the whole
  process and then one per map, stepped as std steps them, so that an order
  can be asked for and asked again. Byte for byte the same outputs, report
  included, across:

  | what | orders | outputs |
  |---|---|---|
  | `regfile_alu`, seed 16 | 480 (one key) + 640 (a key a map) | 1 |
  | the 17 designs of `qor/`, seeds 1, 2 and 16 | 8 each | 1 each |
  | the 204 designs of `memarr/`, seed 1 | 4 each | 1 each |
  | the 412 testbenches of `testdata/sim/lang/`, `reticle sim` | 4 each | 1 each |
  | the Husky and the Husky Plus (`examples/husky/`), bitstream only | 3 each | 1 each, `3fd3e4c8…` and `e57fca47…` |

  and every one of those outputs is the one the binary without the scratch
  change writes, for `qor/` and `memarr/` compared file for file.
- **Every iteration of a std hash map or set in the flow, read**: synthesis,
  the techmap, the 7-series backend, the placer, the router and the bitstream.
  One let the order decide something: `confine_to_roads` started its walk
  from a global buffer's pad in the order of a `HashSet` of the pad's wires,
  and a wire is marked the first time it is reached, so where a pad has two,
  the order could change which buffer sites are kept. Asked on the corpus, the
  pad had one wire every time (21 walks), so it changed nothing measured; the
  walk now starts in the site's own order. Every other one is a lookup, or a
  count, or sorted on a key with no ties before anything reads it.

### What is not known

**What made that run different.** Hash order is not ruled out by the above:
a dependence that shows once in 1,360 runs would go unseen in 1,120 orders
about four times in ten. Nothing else that differs between two processes was
found either: the flow has no threads, reads the clock only to print
`--timing`'s laps and the environment only to find the database, and orders
and hashes nothing by an address. The machine's
memory error counters (EDAC) read zero.

### The panic

`Placement::place` asserted that the site was free. It now records the first
**clash** (`place::Clash`) instead, takes the cell that held the site off it so
that the two tables stay each other's inverse, and `place` stops after each of
its stages, and the anneal after the move that made it, with
`PlaceError::Clash`: *"internal error in the placer, while annealing: `a` was
put on `S`, which `b` held; the design is not at fault, and another
`--place-seed` may place it"*. It is still a fault in the placer and not in the
design; the difference is a report with the cells and the site named, rather
than a backtrace and no report at all. Nothing that places differently from
before reaches it: every output measured above is the same bytes with and
without this.

### The test

`tests/fpga_xray_reproducible.rs` builds `regfile_alu` at seed 16 and
`bram_fifo` twice at once, in two processes, and holds every file and the
report to the first run's bytes. It would catch a hash order, an address or
anything else that differs between processes and reaches the output on most
runs: with legalisation made to seat its cells in an order drawn from a
`RandomState`, both of its tests failed. It would not have caught this: two runs are two draws, about one chance
in 700 at the rate this was seen. What would is the sweep above, which is too
slow for a gate.


## A placement the seed does not choose

*Measured 2026-12-12, the 7-series flow, `--timing --report`, `--route-attempts
1`. The harness is not on this branch; it built each design at each seed and
read the routed timing estimate, the route's lap and the placement's report.
The seconds are wall-clock on a machine shared with other work, two builds at
a time, so they are comparable only roughly; the nanoseconds and the
wirelengths are the same on every run.*

### What was asked, and what was already true

The question was to make routing better, and "deterministic would be nice
rather than random seeds resulting in varying results". Two things were
already true and are worth stating, because the question is easily read as
if they were not:

- **Both stages were reproducible.** The same seed gives the same placement
  and the same route, byte for byte (`fpga_xray_reproducible`); the router
  draws no random number at all.
- **The anneal did not start from a random placement.** There was already an
  analytic solve in front of it, and for a dense design SimPL's rounds
  (`global_place`). What it started from was one quadratic solve, legalised,
  for every design `dense_kinds` did not call dense — every design below.

What varied was the *quality*: the anneal is a random walk, and where it ends
is as much the seed's as the design's.

### The spread, before

Seeds 1 to 5 (the NES 1 to 3), the routed critical path in ns, with the
flow as it was, built from `0631b15b`:

| design | seeds | routed, ns | spread | route, s | placement, s |
|---|---|---|---|---|---|
| `adders` | 5 | 2.29 2.17 2.16 2.16 2.17 | 0.13 | 2 to 2 | 13.6 |
| `barrel` | 5 | 2.40 2.31 2.30 2.25 2.35 | 0.15 | 4 to 6 | 1.4 |
| `bram_fifo` | 5 | 3.90 3.79 3.90 3.71 3.85 | 0.19 | 2 to 5 | 1.6 |
| `counter64` | 5 | 3.28 3.29 3.44 3.42 3.37 | 0.16 | 3 to 4 | 5.9 |
| `crc32` | 5 | 2.00 1.96 1.98 2.01 1.97 | 0.05 | 6 to 9 | 1.9 |
| `fir8` | 5 | 9.17 9.17 9.17 9.17 9.17 | 0.00 | 1 to 1 | 1.2 |
| `fsm` | 5 | 2.08 2.07 2.02 2.15 2.06 | 0.13 | 3 to 4 | 1.2 |
| `gray_cdc` | 5 | 1.57 1.52 1.51 1.52 1.50 | 0.07 | 1 to 2 | 1.5 |
| the Apple II | 5 | 19.82 20.71 21.63 21.19 20.46 | 1.81 | 23 to 27 | 44.7 |
| the NES | 3 | 23.25 23.38 22.89 | 0.49 | 52 to 60 | 93.9 |
| `rv32_mcu` | 5 | 7.97 8.38 8.06 8.24 8.09 | 0.41 | 5 to 7 | 11.5 |
| `lutram32` | 5 | 1.90 1.91 1.90 1.88 1.91 | 0.03 | 2 to 3 | 1.3 |
| `mul18` | 5 | 2.12 1.94 2.02 1.97 1.98 | 0.18 | 2 to 4 | 1.2 |
| `regfile_alu` | 5 | 5.65 5.58 5.86 5.56 5.58 | 0.30 | 15 to 19 | 5.5 |
| `srl_delay` | 5 | 1.71 1.71 1.65 1.67 1.69 | 0.06 | 2 to 3 | 1.2 |
| `widemux` | 5 | 2.53 2.52 2.57 2.53 2.48 | 0.09 | 16 to 19 | 18.6 |

Over the sixteen designs the mean spread between the best and the worst seed
is **0.27 ns** (0.25 over seeds 1 to 3 alone, which is what the rows below are
compared with): small on the corpus, where the paths are a few lookup tables,
and **1.81 ns on the Apple II** — 19.82 to 21.63, a tenth of the period.

### What was built

Three pieces, each behind an option, so that each can be compared with the
others on one design without recompiling:

- **`--place-global always`** (`PlaceOptions::global_always`): SimPL's rounds
  for every design, not only a dense one. Spread over every site of its kind,
  a sparse design was spread over the whole fabric it was given, and on
  `rv32_mcu` that was a wirelength of 42,432 at legalisation against 9,234 from
  one solve; so a kind `dense_kinds` did not name is spread over the box
  around its first solve that holds it at 0.6 (`near_the_solve`).
- **`--place-refine descend`** (`Refine::Descend`, `place/descend.rs`): a
  greedy descent that tries every site of a cell's kind inside a window
  around it and around where its signals' boxes put it (`median_region`),
  with the anneal's own cost, and makes the best downhill move; macros as a
  whole; cells in instance order, until a pass gains less than 0.2 %. No
  random number anywhere. `--place-reach` is the window, 6 tiles by default.
- **`--place-refine wander`** (`Refine::Wander`): before the descent, two
  passes at each of six falling thresholds (4 to 0.5 tiles) that take each
  cell's *first* move under the threshold, its sites in turn from a start a
  fixed mix of the pass and the cell picks — Dueck and Scheuer's threshold
  accepting, without the anneal's random test. No seed either.
  **`both`** is the anneal and then those passes.

### What each was worth

The mean of each design's routed critical path, as a ratio to the anneal's
mean over the same seeds, the geometric mean of that over the designs; and
the mean over the designs of the spread between a design's best and worst
seed. Seeds 1 to 3, except where one seed is all a seedless build needs:

| build | seeds | ratio to the anneal | spread | the NES | the Apple II |
|---|---|---|---|---|---|
| the anneal (before) | 3 | 1 | 0.25 ns | 23.17 | 20.72 |
| global, then the anneal | 3 (no NES) | 0.992 | 0.15 ns | — | 18.76 |
| global, the descent at 3 tiles | 2 (no NES) | 1.008 | 0 | — | 19.91 |
| global, the descent at 6 tiles | 2 | 0.997 | **0** | 24.21 | 18.40 |
| global, wander at 3 tiles | 2 | 1.015 | 0 | 24.96 | 20.26 |
| global, wander at 6 tiles | 1 | 1.004 | 0 (one seed) | 24.48 | 18.79 |
| global, the anneal, wander at 3 tiles | 3 | 0.988 | 0.12 ns | 23.13 | 18.78 |
| **global, the anneal, wander at 6 tiles (the default)** | 3 | **0.988** | **0.17 ns** | 23.07 | 18.64 |

Per design, the default against the anneal, seeds 1 to 3:

| design | the anneal | its spread | the default | its spread | wirelength, anneal → default | placement s, anneal → default |
|---|---|---|---|---|---|---|
| `adders` | 2.29 2.17 2.16 | 0.13 | 2.14 2.15 2.10 | 0.05 | 1755 → 1643 | 11.7 → 16.3 |
| `barrel` | 2.40 2.31 2.30 | 0.10 | 2.28 2.31 2.33 | 0.05 | 471 → 480 | 1.3 → 1.5 |
| `bram_fifo` | 3.90 3.79 3.90 | 0.11 | 3.76 3.87 3.88 | 0.12 | 572 → 555 | 1.6 → 1.8 |
| `counter64` | 3.28 3.29 3.44 | 0.16 | 3.29 3.29 3.40 | 0.11 | 614 → 612 | 6.7 → 7.3 |
| `crc32` | 2.00 1.96 1.98 | 0.04 | 1.94 2.04 1.98 | 0.10 | 1105 → 1051 | 1.8 → 2.3 |
| `fir8` | 9.17 9.17 9.17 | 0.00 | 9.17 9.17 9.17 | 0.00 | 1336 → 1313 | 1.2 → 1.2 |
| `fsm` | 2.08 2.07 2.02 | 0.06 | 2.05 2.02 2.00 | 0.05 | 303 → 248 | 1.2 → 1.2 |
| `gray_cdc` | 1.57 1.52 1.51 | 0.06 | 1.50 1.52 1.47 | 0.05 | 402 → 425 | 1.5 → 1.5 |
| the Apple II | 19.82 20.71 21.63 | 1.81 | 18.95 18.54 18.44 | 0.51 | 22721 → 26251 | 45.5 → 23.4 |
| the NES | 23.25 23.38 22.89 | 0.49 | 23.30 22.69 23.21 | 0.61 | 38840 → 36967 | 93.9 → 126.3 |
| `rv32_mcu` | 7.97 8.38 8.06 | 0.41 | 8.19 7.73 7.78 | 0.46 | 5795 → 4902 | 10.3 → 10.0 |
| `lutram32` | 1.90 1.91 1.90 | 0.01 | 2.02 2.09 1.92 | 0.17 | 302 → 289 | 1.3 → 1.4 |
| `mul18` | 2.12 1.94 2.02 | 0.18 | 1.98 2.02 2.09 | 0.11 | 418 → 397 | 1.2 → 1.2 |
| `regfile_alu` | 5.65 5.58 5.86 | 0.28 | 5.61 5.54 5.52 | 0.09 | 4114 → 3984 | 5.4 → 6.5 |
| `srl_delay` | 1.71 1.71 1.65 | 0.06 | 1.66 1.70 1.65 | 0.05 | 217 → 215 | 1.2 → 1.3 |
| `widemux` | 2.53 2.52 2.57 | 0.05 | 2.54 2.61 2.65 | 0.11 | 4374 → 5335 | 19.0 → 16.7 |

Every one of these builds routed every signal; every bitstream decoded with
nothing unexplained and its arcs exactly the router's. *Checked* for every
build in the tables, by the build's own report.

### What that says

- **The global placement is worth having for every design.** On the Apple
  II every seed placed globally routed earlier than every seed of the anneal
  alone (18.31 to 19.48 against 19.82 to 21.63). On the corpus it is a wash.
- **The descent alone is seedless and, on the small designs, as good as the
  anneal's mean** — 0.997 at 6 tiles, the Apple II the best build of all at
  18.40 — **and on the NES it is not**: 24.21 ns against 23.17, at a
  wirelength of 49,003 against 38,840, and a route of 80 s against 52 to 60.
  A local search ends in the nearest minimum, and a larger design has more
  of them between the legaliser's placement and a good one. The threshold
  passes did not close that (wander at 3 tiles was the worst build here).
  That is why it is not the default: a build that must not depend on a seed
  can ask for it, and pays for it on a large design.
- **The default — global placement, the anneal, then the threshold passes
  and the descent — is 1.2 % earlier on average and spreads a third less**
  (0.17 ns against 0.25 over seeds 1 to 3). The Apple II goes from 20.72 to
  18.64 ns, its spread from 1.81 to 0.51; the NES from 23.17 to 23.07, its
  wirelength 5 % shorter. It does not remove the spread: the seed still
  chooses where the anneal ends, and the passes after it only take that to
  the nearest minimum. It is not better everywhere: `lutram32` (1.90 to
  2.01) and `widemux` (2.54 to 2.60) are later, each by less than its own
  spread under some build above. And it costs placement time where the
  passes have the most cells to visit: the NES's placement took 126 s
  against 94.
- **The anneal then the passes at 3 tiles was as good** (0.988, spread
  0.12) — the 6 tiles of the default were chosen for the descent alone,
  where 6 was clearly better than 3 (0.997 against 1.008), and the two
  defaults are within each other's noise.

### What a seed now does

*Superseded the same day: the default no longer reads a seed. See "A
placement no seed chooses" below.*

With the default, `--place-seed` chooses the placement as before. Under
`--place-refine descend` or `wander` it changes nothing, and
`--route-attempts`' retry, which places again with the next seed, anneals
that retry (`Refine::Both`), since the same cells on the same sites would
route no better. `fpga_xray_routed`'s `a_placement_seed_chooses_the_placement`
pins both halves; `place`'s `the_descent_gives_one_placement_whatever_the_seed`
pins the descent's, and would have caught the one fault this work had: for a
day `Wander` annealed first, because the switch that chose the anneal asked
"is it not the descent?", and a sweep of three seeds found every design placed
three ways.

### What is left

- **A descent as strong as the anneal on a large design.** Its macro moves
  find only free sites; a move that swapped a carry chain with the cells in
  its way, as the single-cell moves do, is the first thing to try, and an
  independent-set matching (assign a set of unconnected cells to their sites
  together, as analytic placers' detailed placement does) the second.
- **The NES and larger at more seeds, and the SoCs at all.** Nothing above
  the NES's ~3,000 cells was measured; the Husky's placement is already
  global and its default changes only by the passes after the anneal.
- **The cost of the passes.** On the NES the default placed in 126 s against 94.

## A placement no seed chooses

*Measured 2026-12-12, after the section above and on the router of
`37bec54f`, which changed routes: every number here was measured again on
it, the baseline included, and is not comparable with the tables above.
Same harness, flags and corpus: `--timing --report --route-attempts 1`, the
13 designs of `qor/`, `rv32_mcu`, the Apple II and the NES for the Basys 3.
The seconds are wall-clock on a shared machine, two builds at a time.*

The section above left the default reading the seed, because the one
refinement that did not — the descent — was 4.5 % late on the NES. The
question here was whether a placement that reads no seed could be made as
good as that default, on average and on the large designs.

### What was built

- **`--place-refine sweep`** (`Refine::Sweep`, `place::Ordered`): the
  anneal itself — its schedule, its window, its move set, its median moves
  — with every choice it drew from the seed made in a fixed order instead.
  The cells are taken in turn, sweep after sweep; sweep `j` offers cell `i`
  the point `frac(j·a + i·b)` of its window, `a` from Roberts' R2 sequence
  (the plastic number's `1/g` and `1/g²`) and `b` an offset per cell;
  one move in eight of each cell is a median move, staggered; and the
  acceptance test is Metropolis's with its number for the `n`th move
  `frac(n·(√3 − 1))`. Integer arithmetic, no libm, no seed. Then the
  threshold passes and the descent, as `both` runs them after the anneal.
- **`--place-walks <n>`** (`PlaceOptions::walks`) runs `n` refinements
  of the same legalised placement, each with a wirelength stage and
  timing rounds. A sweep's walk `k` offsets its sequences by `k` times
  a constant. An anneal takes seed `seed + k`. Untimed, the placement
  with the least wirelength wins.

Timed walks, `--place-rounds best` and the choice between complete routes
use the same rule. Divide each clock's longest path by its period and
keep the placement or route with the smallest worst overrun. A 4.1 ns
path on a 4 ns clock misses by 2.5%, so it ranks behind a 16.2 ns path
on a 16 ns clock that misses by 1.25%. When both meet all periods or
have the same worst overrun, the smaller product of path delays on
clocks timed in both wins. Only timing rounds can win `--place-rounds
best`. The initial wirelength estimate is for comparison.

`--place-rounds focus` runs three extra timing rounds and keeps the best
estimate across all timing rounds. Each extra round adds a weight of
`48 × criticality^28` per connection, plus half its previous extra weight.
This concentrates the extra effort on the few paths still near their
group's limit. At 95% criticality the addition is about 11 times the
weight of a wirelength tile. At 80% it is less than a tenth. The
retained weight keeps a path that just improved from immediately losing
its pull. Use the final routed timing report to judge the result.

On a two-clock N64 console build for the XC7A100T-2, seed 3, the
three-round search kept round 1. The focused search kept round 5.
With identical mapped netlists the first route, before BEL refinement,
went from 12.80 to 11.86 ns on the CPU clock and from 16.19 to 14.99 ns
on the console clock. The CPU's estimate at placement was 10.64 ns
against a 10.67 ns period, so the first route still missed that period.

### What one walk is worth

Ratios are the geometric mean over the sixteen designs of a build's routed
critical path over the default's mean at seeds 1 to 3 (`both`, 5.599 ns mean
of means, spread 0.154 ns):

| build | walks | ratio | the NES | the Apple II | `rv32_mcu` |
|---|---|---|---|---|---|
| the default (`both`), seeds 1 to 3 | — | 1 | 22.82 | 18.64 | 8.07 |
| sweep, the test a threshold | 1 | 1.0075 | 23.39 | 18.17 | 7.67 |
| sweep, Metropolis's test, walk 0 | 1 | 1.0026 | 22.55 | 19.44 | 7.92 |
| the same, walks 0, 1 and 2, each alone | 1 | **1.0000** (mean) | 22.55 22.43 22.68 | 19.44 18.45 18.24 | 7.92 7.82 7.84 |

The threshold test (Dueck and Scheuer's threshold accepting: a move kept
when it climbs by no more than the temperature) is the half a percent worse
and was dropped. Measured on the router before `37bec54f`, the two were
1.013 and 1.005 against that router's default, the same order.

**One walk is a draw, as one seed is.** Three walks whose sequences differ
only by their offsets average the default's three seeds to the fourth
decimal, and spread a design's routed path by 0.144 ns against the seeds'
0.154: the Apple II from 18.24 to 19.44. Making the walk's choices in a fixed
order makes the build reproducible without a seed; it does not make it
better, and which fixed order is chosen matters as much as which seed was.

### Keeping the better of two

What does help is choosing among walks, if the choice can be made before
routing. Read off the three walks above (*checked* offline, from the
builds' own estimates, not by a build that chose):

| keep, of the walks | by | ratio | the NES | the Apple II | `rv32_mcu` |
|---|---|---|---|---|---|
| 0, 1, 2 | the last estimate | 0.9975 | 22.43 | 18.24 | 7.84 |
| 0, 1 | the last estimate | 0.9986 | 22.43 | 18.45 | 7.82 |
| 0, 2 | the last estimate | 0.9967 | 22.55 | 18.24 | 7.84 |
| 1, 2 | the last estimate | 0.9973 | 22.43 | 18.24 | 7.84 |
| 0, 1, 2 | the wirelength stage's estimate | 1.0072 | | | |

Every pair, and the three, came out earlier than the default's mean on
average and on each of the three large designs, where the placement's
estimate follows the routed path well; on the small ones it does not, and
the choice there is close to a coin. The estimate after the wirelength stage,
before the timing rounds, chose worse than any single walk, so a choice must
be made after the timing rounds, and each walk is a whole placement.

A cheaper multi-start, three wirelength-stage walks with the least
wirelength kept and the timing rounds run once from it, was built and
measured (`--place-walks` was not that): **1.0100**, the NES 23.30, the Apple
II 18.88, `rv32_mcu` 8.12. Dropped.

### What is the default

*Superseded the same evening: the default makes one walk, its macros
displacing the cells in their way. See "A macro that displaces" below.*

`xray::PLACE_REFINE` is now `Refine::Sweep` and `xray::PLACE_WALKS` 2, walks
0 and 1 — the pair that is the first two, not the best of the pairs above.
Measured as built, seed 1:

| design | the default before, seeds 1 to 3 | its mean | now | placement s, before → now |
|---|---|---|---|---|
| `adders` | 2.14 2.15 2.10 | 2.130 | 2.17 | 16.8 → 31.7 |
| `barrel` | 2.30 2.29 2.30 | 2.297 | 2.33 | 1.6 → 2.1 |
| `bram_fifo` | 3.86 3.87 3.88 | 3.870 | 3.73 | 1.8 → 2.5 |
| `counter64` | 3.27 3.29 3.36 | 3.307 | 3.31 | 7.2 → 15.7 |
| `crc32` | 1.95 1.97 1.97 | 1.963 | 1.99 | 2.3 → 3.6 |
| `fir8` | 9.17 9.17 9.17 | 9.170 | 9.17 | 1.3 → 1.4 |
| `fsm` | 2.03 2.06 1.98 | 2.023 | 2.13 | 1.2 → 1.6 |
| `gray_cdc` | 1.51 1.52 1.49 | 1.507 | 1.49 | 1.6 → 1.9 |
| the Apple II | 19.02 18.62 18.27 | 18.637 | **18.45** | 26.1 → 39.4 |
| the NES | 23.13 22.38 22.94 | 22.817 | **22.43** | 144.9 → 238.3 |
| `rv32_mcu` | 8.20 7.95 8.06 | 8.070 | **7.82** | 10.7 → 18.3 |
| `lutram32` | 1.98 2.04 1.89 | 1.970 | 1.90 | 1.4 → 1.7 |
| `mul18` | 1.95 1.99 2.06 | 2.000 | 2.07 | 1.2 → 1.4 |
| `regfile_alu` | 5.60 5.57 5.59 | 5.587 | 5.66 | 6.8 → 10.6 |
| `srl_delay` | 1.69 1.70 1.65 | 1.680 | 1.66 | 1.4 → 1.5 |
| `widemux` | 2.52 2.60 2.57 | 2.563 | 2.55 | 19.8 → 31.0 |

**0.9991** of the default's mean over the sixteen (mean of means 5.554 ns
against 5.599), each large design earlier than the default's mean and than
at least two of its three seeds, and no spread: seed 2 built `adders`, `fsm`,
`regfile_alu` and `rv32_mcu` to the same nanoseconds and wirelengths as seed
1, and `fpga_xray_routed` pins the bitstream. It does not win everywhere:
`fsm` (2.02 to 2.13, later than any of its seeds), `adders`, `mul18` and
`regfile_alu` are later than the default's mean. Walk 1 was kept on 7
designs, walk 0 on 9. Every build routed every signal; every bitstream
decoded with 0 bits unexplained and its arcs exactly the router's (*checked*,
each build's own report).

**The cost is the placement's time, about 1.6 to 2 times what it was**: two
whole placements, each about as long as the seeded anneal's. On the NES
placing took 238 s against 145. `--place-walks 1` places once, as long as the
default did and with no seed, at the ratio of one walk above.

### What a seed now does

Under the 7-series default, nothing. `--place-seed` chooses the placement
under `--place-refine anneal` or `both`, as before; `--route-attempts`'
retry, which places again with the next seed, still anneals (`both`, now
with two walks of seeds `s` and `s + 1`), since the same sweep would place
the same cells on the same sites. Tests: `a_placement_seed_chooses_the_placement`
pins the anneal reading the seed and the default not, through the whole
flow; `place`'s `the_descent_gives_one_placement_whatever_the_seed` the
sweep reading none, and `walks_keep_the_best_and_the_sweeps_read_no_seed`
two walks keeping the better and reading none.

### What is left

- **Better than a draw.** A walk is as good as a seed; the gain is only in
  choosing, and the choice reads an estimate that on the small designs
  says little about the route. A walk that was itself better — the chain
  swaps and the independent-set matching above, or a timing-weighted cost in
  the walk's last steps — was not tried here.
- **The time.** Two walks double the placement. Measuring where in each walk
  the time goes, and whether the second walk could stop early when its
  estimate cannot win, would buy some of it back.
- **More of the corpus at more walks.** Sixteen designs and three walks are
  what the numbers above rest on; the SoCs were not measured.


## A macro that displaces

*Measured 2026-12-12, the evening after the section above, on its base
(`b10f63ad`, the router of `37bec54f`) and with the same harness, flags and sixteen designs: `--timing --report
--route-attempts 1`, the 13 of `qor/` on the XC7A100T, `rv32_mcu`, the Apple
II and the NES for the Basys 3. The baseline was measured again on this
branch's base and gave the section above's numbers to the hundredth, every
design. The seconds are wall-clock on a shared machine, two builds at a
time.*

The section above made the default two walks because one walk was a draw and
the gain was in choosing. The question here was the other way round: a
single walk strong enough that the default needs one, and less time.

### Where a walk's time goes

Timed inside one walk of the default (instrumentation since removed), the
NES and the Apple II, in seconds:

| | wirelength stage: anneal, passes and descent | timing round 1 | round 2 | round 3 |
|---|---|---|---|---|
| the NES | 10.7 + 3.0 | 18.0 + 1.8 | 28.4 + 2.0 | 26.7 + 1.3 |
| the Apple II | 2.3 + 1.0 | 3.3 + 0.7 | 4.9 + 0.8 | 2.6 + 0.8 |

**Three quarters of a walk is its timing rounds**, each round's anneal
longer than the wirelength stage's. So a cheaper multi-start that shares the
wirelength stage and branches only for the timing rounds would save a
quarter of the second walk, not most of it; it was not built.

### What was built

**`--place-displace`** (`PlaceOptions::displace`, `place::displaced`). A
macro — a carry chain and its tables, a table and the flip-flop it feeds,
anything `build_macros` or `build_clusters` holds together — moved only to
sites that were all free, while a single cell swaps with the one in its way.
With it, a macro may move onto sites that single cells hold (not fixed, not
in a macro, not confined to a region), and those cells go to the sites the
macro leaves, each to one of its own kind; the whole move is then judged by
`SiteRules::allows`, as a swap is. A free placement is still taken first: a
macro displaces only where no anchor of the tile drawn has its sites all
free. Both the anneal's moves and the descent's are made so. No random
number, no arithmetic beyond what was there.

It was measured in several forms, three walks each (walks 0, 1 and 2, each
alone, `--place-walks 1`; the walk's offset was set for the measurement and
is not an option):

| build | ratio to the default of two walks | the NES | the Apple II | `rv32_mcu` | placement s, all 16 |
|---|---|---|---|---|---|
| the default before: two walks, no displacing (`--place-walks 2`) | 1 | 22.43 | 18.45 | 7.82 | 378 |
| one walk, no displacing | 1.0008 | 22.55 | 18.71 | 7.86 | 178 |
| one walk, the round with the earliest estimate kept (`--place-rounds best`), walk 0 only | 1.0016 | 22.46 | 19.18 | 7.92 | 177 |
| one walk, displacing in every stage | 0.9979 | 23.10 | 18.54 | 7.87 | 242 |
| one walk, displacing in the timing rounds only | 0.9981 | 22.87 | 18.72 | 7.88 | 228 |
| one walk, only carry chains displacing, wirelength stage | 1.0017 | 23.39 | 18.24 | 7.97 | 193 |
| one walk, all but carry chains displacing, wirelength stage (walks 0, 1) | 0.9987 | 22.98 | 18.46 | 7.94 | 182 |
| **one walk, displacing in the wirelength stage (the default)** | **0.9948** | 23.07 | **18.46** | **7.64** | **192** |

Ratios are the geometric mean over the sixteen designs of each design's
routed critical path, averaged over the build's walks, against the default
before. The large designs' columns are those averages.

### What that says

- **Displacing in the wirelength stage is the strongest single walk**: 0.5 %
  earlier on average than the two walks it replaces, and 0.6 % earlier than
  one walk without it, in about half the two walks' placement time (192 s
  against 378 for all sixteen; the NES's walk 0 in 90 s against 225). It
  shortens the wirelength stage's placement — the Apple II's from 23,139 to
  23,381 over the three walks without it to 20,738 to 21,172 with it — and
  costs that stage little time, because a displacing move is still one move.
- **In the timing rounds it is worse and dearer.** A round anneals the
  wirelength stage's placement in a narrow window toward the critical
  connections; a macro that displaces its neighbours there is a larger step
  than a round is for. Displacing in every stage took a quarter longer
  (242 s) and was 0.3 % later; in the rounds alone it was no better (0.9981).
  So `refine_walk` builds the rounds' options with it off.
- **Neither half of the macros alone does as well.** Only the carry chains
  displacing was 1.0017; all but the carry chains, 0.9987. The two gains
  come from different designs — `rv32_mcu`'s from its tables and flip-flops,
  the Apple II's from both — and they add up.
- **The NES is the one large design it routes later**, every form of it:
  over five walks, 23.32 ns against 22.80 without displacing, 2.3 %, where
  the Apple II is 2.4 % earlier (18.56 against 19.02) and `rv32_mcu` 3.4 %
  (7.65 against 7.92). The placement estimate does not see it (31.2 to
  32.5 ns either way). The route's own report counts more connections
  routed a nanosecond or more over their estimate on the late walks (192 to
  260 on the displacing walks past 23 ns, 91 and 117 on the two at 22.58;
  137 to 201 without displacing), which reads as congestion that the cost,
  with no congestion term, cannot see — a reading, not checked further.
- **Choosing between displacing walks no longer helps.** The better of two
  by their last estimates, read offline from the walks above (*checked*
  only that way): 1.0029 for walks 0 and 1, 0.9961 for 0 and 2, 0.9890 for
  1 and 2 — on average no better than one walk, at twice the time. For
  walks 0 and 1 the estimate kept walk 1 on the NES and the Apple II, and
  walk 1 routed later on both. With the estimate as it is, a second walk is
  a second draw and not a better one. So the default is **one walk**
  (`xray::PLACE_WALKS`), not two.
- **Keeping the best timing round within the walk** (`--place-rounds best`)
  is no substitute for a second walk: 1.0016 against one walk's 1.0008,
  the Apple II 19.18 against 19.44 and nothing else much moved.

### Measured as built

`xray::PLACE_WALKS` is 1 and `xray::PLACE_DISPLACE` true, so the default is
walk 0 of the last row above. Built from the committed code, it gave the
experiment's walk 0 to the hundredth on every design:

| design | before: two walks, ns | now: one walk, ns | placement s, before → now |
|---|---|---|---|
| `adders` | 2.17 | 2.07 | 29.6 → 20.1 |
| `barrel` | 2.33 | 2.28 | 2.0 → 1.5 |
| `bram_fifo` | 3.73 | 4.16 | 2.3 → 1.7 |
| `counter64` | 3.31 | 3.33 | 15.0 → 5.6 |
| `crc32` | 1.99 | 1.98 | 3.3 → 2.1 |
| `fir8` | 9.17 | 9.17 | 1.4 → 1.2 |
| `fsm` | 2.13 | 2.03 | 1.5 → 1.2 |
| `gray_cdc` | 1.49 | 1.45 | 1.9 → 1.6 |
| the Apple II | 18.45 | 18.14 | 34.4 → 21.1 |
| the NES | 22.43 | 23.06 | 224.9 → 100.1 |
| `rv32_mcu` | 7.82 | 7.62 | 17.6 → 11.8 |
| `lutram32` | 1.90 | 2.00 | 1.5 → 1.3 |
| `mul18` | 2.07 | 2.07 | 1.4 → 1.2 |
| `regfile_alu` | 5.66 | 5.53 | 10.3 → 6.1 |
| `srl_delay` | 1.66 | 1.66 | 1.4 → 1.3 |
| `widemux` | 2.55 | 2.64 | 29.7 → 15.3 |

**1.0008 of the default before on this one walk** (the three walks' mean is
0.9948), in 193 s of placement for all sixteen against 378. Walk 0 is one
draw: on `bram_fifo` (4.16 against 3.73), `lutram32` and `widemux` it is the
worst of the three walks, and on the NES it is 23.06 against 22.43; `adders`,
`fsm`, `regfile_alu`, `rv32_mcu` and the Apple II are earlier than before. Every build routed every signal; every
bitstream decoded with 0 bits unexplained and its arcs exactly the
router's (*checked*, each build's own report, every build in this section).

### What a seed does

Still nothing under the default. `--route-attempts`' retry anneals with the
next seed (`both`) as before, one walk now, its macros displacing as the
default's do.

### What is left

- **The NES.** Something in how a displacing walk places it routes half a
  nanosecond later, and the estimate does not show it. A congestion term
  in the cost is the first thing to look at, and would be worth having
  anyway (see below).
- **A better estimate to choose with.** On the NES the placement's estimate
  is about 31 ns for a route of 22 to 24, and it ordered the walks no better
  than chance. With an estimate that did, the second walk would be worth its
  time again.
- **The timing rounds' time.** Three quarters of a walk; a round that stops
  when its estimate stops improving, or fewer rounds on a design whose first
  already met the period, would buy time back without touching the
  wirelength stage.
- **Moving groups of cells together** beyond the macros (an
  independent-set matching), and a timing weight in the wirelength stage's
  last steps, were not tried.

## An estimate that bends

*Measured 2026-12-12, after the section above, on its base (`61bddeb4`, the
router of `37bec54f`), same harness, flags and sixteen designs. The default
of the section above was measured again here and gave its table to the
hundredth on every design; its walks 1 to 4 are the section above's own
builds. Each build also wrote `--timing-endpoints`, whose `estimate` lines
give each connection's estimate beside its routed delay. The seconds are
wall-clock on a shared machine, two builds at a time, and for some of the
builds below four. While this was measured the router gained its lookahead
(`b20b3488`); everything up to "On the router with the lookahead" is on the
router before it, both sides of each comparison, and that subsection is the
default and the curve measured again on the new one.*

The section above left three things: the NES routing later with displacing
than without, which might be congestion the cost cannot see; the estimate
the walks are chosen by, about 31 ns on the NES for a route of 22 to 24; and
the timing rounds, three quarters of the placement's time. Each was taken in
turn.

### What the estimate gets wrong

Every connection of the default's build of the Apple II, its estimate by
`PlaceTiming::wire`'s line against what the router made of it (grade 1, the
line `0.594 + 0.0485 t` and `0.0323 t` more on a signal of more than four
sinks; carry and other dedicated connections and the global buffers' left
out), mean ns by tile distance `t`:

| `t` | connections | line | routed | of them, routed > 0.8 critical | line | routed |
|---|---|---|---|---|---|---|
| 0 | 1115 | 0.59 | 0.58 | 441 | 0.59 | 0.63 |
| 1 | 1191 | 0.67 | 0.70 | 537 | 0.67 | 0.73 |
| 2 | 779 | 0.74 | 0.77 | 350 | 0.74 | 0.76 |
| 3 | 643 | 0.81 | 0.84 | 265 | 0.82 | 0.80 |
| 4–5 | 1055 | 0.93 | 0.95 | 330 | 0.92 | 0.84 |
| 6–8 | 1064 | 1.10 | 1.04 | 269 | 1.08 | 0.86 |
| 9–12 | 686 | 1.39 | 1.25 | 90 | 1.32 | 0.96 |
| 13–20 | 762 | 1.86 | 1.48 | 136 | 1.85 | 0.89 |
| 21–30 | 1114 | 2.53 | 1.71 | 153 | 2.20 | 1.00 |
| 31–50 | 724 | 3.55 | 2.56 | 34 | 2.96 | 1.28 |
| 51–80 | 448 | 5.71 | 4.03 | 18 | 4.34 | 1.82 |

The line is right to five tiles and then is the mean connection's, not the
critical one's. **A critical connection is routed on the long wires, and
past three tiles it costs little more than a short one**: 13 to 20 tiles,
0.89 ns, where the line says 1.85. The NES's critical connections are the
same (0.93 ns at 6–8 tiles, 0.96 at 13–20). So the placement's estimate is
the sum of a path's connections as if each were routed as the mean one, and
on a path of long connections that is nanoseconds over: the Apple II's
latest endpoint was 28.1 ns in the estimate and 18.1 routed, and its
cells' figures as the route times them (by their sites) put it at 28.3 by
the line, so the difference is in the connections.

### The curve

`PlaceOptions::wire_curve` (`place::WireCurve`) estimates a connection as
`base + near·min(t, knee) + far·max(t − knee, 0)`, and `wide·t` more on a
wide signal. `xray::PLACE_WIRE_CURVE` gives the 7-series one in terms of the
grade's line, so one fit serves every grade: the line's base, then 1.6 of
its slope a tile for three tiles, 0.11 past them, and 0.23 on a wide signal.
That is a least-squares fit, the knee at 3 (from 2 to 6 the error moved by
less than a hundredth of a nanosecond), over the 8,449 connections of the
sixteen builds that the route left more than 0.8 critical, each design in
its own grade's terms (*checked*: the connections the line's own estimate
called critical, 7,300, fit to 1.49, 0.16 and 0.18, nearly the same
curve). On those connections the line's mean
error was 0.28 ns at grade 1 (0.12 over) and 0.18 at grade 3 (0.05 over);
the curve's, 0.19 and 0.16, with no bias to speak of.

The placement's estimate of the routed critical path, by the line and by
the curve, the same placement:

| design | routed | line | curve | line, over | curve, over |
|---|---|---|---|---|---|
| `adders` | 2.07 | 2.46 | 2.37 | +19 % | +14 % |
| `barrel` | 2.28 | 2.29 | 2.39 | +0 % | +5 % |
| `bram_fifo` | 4.16 | 3.58 | 3.62 | −14 % | −13 % |
| `counter64` | 3.33 | 3.29 | 3.04 | −1 % | −9 % |
| `crc32` | 1.98 | 2.09 | 1.90 | +6 % | −4 % |
| `fir8` | 9.17 | 9.16 | 9.16 | −0 % | −0 % |
| `fsm` | 2.03 | 2.13 | 2.16 | +5 % | +6 % |
| `gray_cdc` | 1.45 | 1.68 | 1.68 | +16 % | +16 % |
| the Apple II | 18.14 | 31.05 | **19.85** | +71 % | +9 % |
| the NES | 23.06 | 32.46 | **27.18** | +41 % | +18 % |
| `rv32_mcu` | 7.62 | 9.58 | 9.74 | +26 % | +28 % |
| `lutram32` | 2.00 | 1.88 | 1.95 | −6 % | −3 % |
| `mul18` | 2.07 | 1.60 | 1.64 | −23 % | −21 % |
| `regfile_alu` | 5.53 | 6.72 | 5.80 | +22 % | +5 % |
| `srl_delay` | 1.66 | 1.62 | 1.69 | −2 % | +2 % |
| `widemux` | 2.64 | 3.24 | 2.33 | +23 % | −12 % |

**17 % from the route on average by the line, 11 % over; 10 % by the curve,
3 % over.** What is left on the NES is the router doing better than the
average critical connection on the path it knows is latest: on the NES's
latest routed path, a connection inside one tile took 0.16 to 0.36 ns where
the critical ones of its class average 0.64 (*read* from the path's own
arrivals in `--timing-endpoints`, not measured further). `rv32_mcu`'s
estimate is its paths' cells and short connections, where the curve and the
line agree, and both are over by the same.

### What the curve was worth to the placement: nothing

Weighing the rounds' connections by the curve's criticalities, as well as
estimating by it, changed the placement; over three walks of each design
(walk `k` of the sweep) the routed critical paths were:

| build | walks 0, 1, 2, each against the default's walk 0 | mean | placement s, all 16, walk 0 |
|---|---|---|---|
| the line (the default) | 1, 0.9936, 0.9878 | 0.9939 | 191 |
| the curve, weights and estimate | 0.9939, 0.9946, 0.9939 | 0.9943 | 225 |

The same, in a sixth more time (a reading of why: more connections near the
longest path in the curve's estimate, so more weighted connections for every
move to price). And choosing between walks by the estimate was still no
better than chance on the corpus: of the 29 pairs of walks of one design
that routed apart and were estimated apart, the line's estimate ordered 16
as the route did, and the curve's, weighing the rounds too, 15. Over the large designs' five walks each, the default's
placements estimated both ways (the same placements, so the same routes):

| design | routed ns, walks 0 to 4 | line's estimate | curve's estimate | pairs ordered as routed, line / curve |
|---|---|---|---|---|
| the NES | 23.06 23.58 22.58 23.71 23.68 | 32.46 32.09 32.32 33.22 34.24 | 27.18 27.37 26.83 27.69 28.03 | 7 / **9** of 10 |
| the Apple II | 18.14 18.92 18.31 18.85 18.56 | 31.05 28.95 30.55 27.03 29.27 | 19.85 18.91 19.39 19.18 19.67 | 1 / 1 of 10 |
| `rv32_mcu` | 7.62 7.70 7.60 7.60 7.71 | 9.58 9.58 9.58 9.78 9.37 | 9.74 9.74 9.74 9.74 9.54 | 0 of 6 / 0 of 4 |

On the NES the curve orders the walks almost as the route does, and the
better of two walks by it would have routed 1.4 % earlier than one walk on
average (23.00 against 23.32, each walk with the next), the best of five by
it the best of the five. **On the Apple II both estimates order the walks
backwards**, the walk estimated earliest routing latest: a walk whose rounds
pulled its paths shortest in the estimate is one the route then made later,
which reads as the rounds crowding the critical cells, and was not looked
into further. `rv32_mcu`'s estimate is one path the walks do not change.
So the better of two walks by the curve would gain the NES 1.4 % and cost
the Apple II as much, at twice the placement's time: not worth it, and the
default stays one walk.

So the curve is the estimate's and not the weights': `refine_walk` weighs
each round by the line, as before, and reports, keeps (`--place-rounds
best`) and chooses walks by the curve. The placement is the default's to
the bit (*checked*: all sixteen designs routed to the hundredth as before),
the estimate it prints is the curve's, and it costs one more path analysis a
round. The router's seed (`route::Timing::seed_from_placement`) still reads
`estimated_wire`, the line: the router was not to be touched here, and how
it would route from the curve's criticalities was not measured.

### A congestion term: dropped

`place/rudy.rs` (not kept) added RUDY to the anneal's and the descent's cost
(Spindler and Johannes, *Fast and accurate routing demand estimation for
efficient routability-driven placement*, DATE 2007; quoted, not checked):
each signal's half-perimeter spread evenly over its box, `(w + h)/(w·h)` a
tile, summed into bins of 4 by 4 tiles in integer fixed point, and each bin
charged the square of its demand past 1.25 times the mean bin's, over that,
as a weight in sixteenths of a tile of wirelength. Taking a box out
subtracted exactly what putting it in added, so the cost kept move by move
was the cost counted afresh (two unit tests pinned that); signals of more
than 32 pins were left out. In the wirelength stage only, as displacing is.

Over five walks of the large designs, against the default's five:

| design | build | routed ns, walks 0 to 4 | mean | first route pass, overused nodes | placement s |
|---|---|---|---|---|---|
| the NES | default | 23.06 23.58 22.58 23.71 23.68 | 23.32 | 7765 | 104 |
| | RUDY, weight 1 | 22.73 23.43 23.91 22.61 23.46 | 23.23 | 7667 | 161 |
| the Apple II | default | 18.14 18.92 18.31 18.85 18.56 | 18.56 | 3910 | 23 |
| | RUDY, weight 1 | 17.86 18.77 18.57 17.62 19.37 | 18.44 | 3985 | 66 |
| `rv32_mcu` | default | 7.62 7.70 7.60 7.60 7.71 | 7.65 | 1002 | 11 |
| | RUDY, weight 1 | 7.62 7.84 7.59 7.86 8.13 | 7.81 | 965 | 17 |

Walk 0 of all sixteen: 0.9958 of the default, in 323 s of placement against
191. **It did not remove the NES's regression** (23.23 against the 22.80 of
not displacing, over five walks each), and it hardly moved what it was
aimed at: the first route pass's overused nodes, the congestion the router
starts from, changed by 1 % to 4 % either way. The anneal's boxes were
already spread; the NES's late routes are not explained by crowding that a
box-based estimate can see, and the regression's cause is still unknown.
Over five walks each its size is 0.52 ns with walk-to-walk deviations of
about 0.45, so it is two standard errors and not more.

### The rounds' time

Two ways to spend less on them, over three walks of the sixteen designs
(placement seconds summed over the sixteen, the mean of the walks):

| build | walks 0, 1, 2 against the default's walk 0 | mean | placement s | the NES, mean ns and s | the Apple II | `rv32_mcu` |
|---|---|---|---|---|---|---|
| the default, effort 3 throughout | 1, 0.9936, 0.9878 | 0.9939 | 196 | 23.07, 105 | 18.46, 22 | 7.64, 10.5 |
| the rounds at effort 2 | 1.0010, 1.0002, 0.9878 | 0.9965 | 164 | 23.15, 83 | 18.52, 21 | 7.88, 8.5 |
| the rounds at effort 1 | 1.0029, 1.0040, 0.9945 | 1.0007 | 121 | 23.10, 58 | 18.33, 15 | 7.95, 6.5 |

And a round that stops the rounds when its estimate is no earlier than the
one before it, measured with the curve weighing the rounds (so against that
build's walk 0): 1.0046 of it, in 214 s against 225. Few rounds stopped (the
NES routed to the same picosecond, so all its rounds ran); dropped.

**The rounds at effort 1 halve the NES's placement at the same routed path
on average, and cost the corpus 0.7 %**: `rv32_mcu` routes 4 % later at
every walk, and the small designs a little later on average. That is a
trade, not a gain, so it is not the default: `--place-round-effort`
(`PlaceOptions::round_effort`) asks for it, a build for iterating on.

### On the router with the lookahead

Rebased onto `09b8e3af`, whose router reads a lookahead off the graph, the
default (the same placements: the estimate changes nothing placed) and the
rounds at a lower effort were built again, walk 0, all sixteen:

| design | routed before the lookahead | routed now | curve's estimate | over | rounds at effort 1, ns | at 2, ns |
|---|---|---|---|---|---|---|
| `adders` | 2.07 | 2.07 | 2.37 | +14 % | 2.19 | 2.12 |
| `barrel` | 2.28 | 2.29 | 2.39 | +4 % | 2.27 | 2.36 |
| `bram_fifo` | 4.16 | 3.99 | 3.62 | −9 % | 3.80 | 3.90 |
| `counter64` | 3.33 | 3.33 | 3.04 | −9 % | 3.39 | 3.31 |
| `crc32` | 1.98 | 1.95 | 1.90 | −3 % | 1.94 | 2.02 |
| `fir8` | 9.17 | 9.17 | 9.16 | −0 % | 9.17 | 9.17 |
| `fsm` | 2.03 | 2.03 | 2.16 | +6 % | 2.12 | 2.05 |
| `gray_cdc` | 1.45 | 1.45 | 1.68 | +16 % | 1.45 | 1.50 |
| the Apple II | 18.14 | 17.99 | 19.85 | +10 % | 18.63 | 19.00 |
| the NES | 23.06 | 23.18 | 27.18 | +17 % | 23.55 | 23.67 |
| `rv32_mcu` | 7.62 | 7.72 | 9.74 | +26 % | 8.04 | 7.97 |
| `lutram32` | 2.00 | 2.01 | 1.95 | −3 % | 1.91 | 1.89 |
| `mul18` | 2.07 | 2.07 | 1.64 | −21 % | 1.98 | 1.95 |
| `regfile_alu` | 5.53 | 5.54 | 5.80 | +5 % | 5.77 | 5.66 |
| `srl_delay` | 1.66 | 1.66 | 1.69 | +2 % | 1.65 | 1.67 |
| `widemux` | 2.64 | 2.65 | 2.33 | −12 % | 2.53 | 2.54 |

The NES routes at 23.18 ns where it routed at 23.06, as the router's own
measurement found. The curve's estimate is 10 % from the route on average,
3 % over, as before; fitted again on this router's connections it is 1.66,
0.10 and 0.24 of the line's slope against 1.6, 0.11 and 0.23, so the
constants stand.

The rounds at effort 1 placed all sixteen in 105 s against 174 (the NES in
45 against 83) and routed 0.24 % later at this walk, the three large
designs each later (the NES 23.55, the Apple II 18.63, `rv32_mcu` 8.04);
at effort 2, 137 s and 0.47 % later. One walk on this router, three on the
one before: the same answer, a trade and not a gain.

### What is the default

The placement is what it was: the same cells on the same sites, the same
routes, the same bitstreams, so the before-and-after table is the estimate's
table above, and the placement seconds the default's own. What changed is
the estimate the build prints, keeps a round by and chooses walks by, which
is the curve's (`xray::PLACE_WIRE_CURVE`, with the fitted delay model only);
and `--timing-endpoints` gives each endpoint's estimate by the curve as the
last field of its `estimate_endpoint` line. Every build in this section
routed every signal, and every bitstream decoded with 0 bits unexplained
and its arcs exactly the router's (*checked*, each build's own report).

### What is left

- **Why the Apple II's walks route in the reverse order of their
  estimates**, by either estimate. If the rounds crowd the critical cells,
  a congestion term in the rounds, or a pull that stops at the curve's knee
  (a connection past three tiles is routed at nearly one figure, and the
  pull still charges every tile), is what would show it.
- **The NES's regression with displacing**, still unexplained, and at two
  standard errors not certainly there.
- **Not measured:** RUDY at a weight above one, or in the timing rounds;
  two timing rounds in place of three.
- **The router's seed from the curve.** `estimated_wire` is the line still,
  and the router orders its first pass by it.
- **The rest of the estimate's error** is the router beating the average
  critical connection on the latest path; an estimate that knew which
  connections the router will favour would need the router's own model.

## The other fabrics

*Measured 2026-12-13 and 14, on the base `8eaadf64` and then this branch,
with `reticle fpga --bitstream --timing --report`, the release build, two
builds at a time on a machine shared with other work: the seconds are
wall-clock and comparable only roughly; the wirelengths, wire counts and
nanoseconds are the same on every run. The harness was a shell script, not
committed. Every build in the tables routed every signal and passed the
flow's own two checks — every set bit decoded with 0 unexplained, and the
arcs were exactly the router's (CHECKED, each build's own report).*

The 7-series flow stopped reading a seed on 2026-12-12 (the sections above).
The ECP5, iCE40 and Gowin flows were still placed by the seeded anneal. The
question was the same: make their placements one placement each, if that
costs nothing.

### The corpus, and what each flow can be judged by

The designs each flow's tests build:

- **ECP5**: the eighteen designs `tests/fpga_trellis.rs` places and routes
  (`testdata/fpga/ecp5/*.v`, the small ones of `testdata/fpga/cynthion/`, and
  the two USB designs, `usb_ulpi_device` and `usb_host_target`, the second
  the largest at about 4,300 cells). `wide_state` is refused after routing at
  every seed and under every refinement ("a clock that did not arrive on a
  global clock network"), so it has no row: seventeen.
- **iCE40**: the thirteen `testdata/fpga/ice40up` designs with their
  constraints (`board_demo` with the two designs it instantiates).
- **Gowin**: `examples/primer20k`'s two, since `tests/fpga_gowin.rs` places
  nothing and the flow routes nothing clocked.

**The ECP5 and Gowin flows have no timing model** (`docs/fpga.md`, "Timing
after routing"), so they are judged by what the router used — the routed
wires, the summary line's `over N wire(s)` — and by the placement's
wirelength. The iCE40 is judged by its routed analysis, the longest
register-to-register path of the slowest clock, as well.

### The 7-series default, as it is: worse here

`--place-refine sweep` alone was the first thing measured, against seeds 1
to 5 of the anneal. Geometric means of each design's figure over the
anneal's mean:

| build | ECP5 wirelength | ECP5 wires | iCE40 path | iCE40 wirelength | iCE40 wires |
|---|---|---|---|---|---|
| `sweep` with its passes, as the 7 series has it but placed locally first | 1.113 | 1.009 | 1.019 | 1.112 | 1.025 |
| `descend` | 1.093 | 0.995 | 1.021 | 1.364 | 1.037 |
| `sweep`, macros displacing | 1.113 | 1.009 | 1.000 | 1.130 | 1.015 |

**Eleven percent longer on both.** On `block_ram_1bit` the sweep ended
*longer than legalisation left it* (603 against 576), which an anneal that
keeps its best placement cannot do. What can is what runs after it:
`wander`'s threshold passes take each cell's *first* move under a threshold,
uphill or not, and nothing keeps the placement they started from.

That reading was checked by building, for the experiment only, a switch that
reverted the passes when they ended worse than they began: over four ECP5
and ten iCE40 designs it reverted them **on every one**, and its placements
were exactly those of no passes at all. So the passes were dropped here, not
made conditional: `PlaceOptions::wander`, `--place-wander off`. On the 7
series they stay; nothing here measured them there. (*Measured since*, "The
threshold passes on the 7 series" below: they end worse there too, and the
descent after them ends shorter than without them, so they stay.)

### What was built, and what each part was worth

- **`PlaceOptions::wander`** (`--place-wander <on|off>`): whether `sweep`
  and `both` make the threshold passes. On by default, so the 7 series and
  every library caller place as they did.
- **`PlaceOptions::seedless()`**: every design placed globally
  (`global_always`), then `Refine::Sweep` without the passes. One walk, no
  displacing.
- **`trellis::place_options()`, `icestorm::place_options()` and
  `apicula::place_options()`**, each that, which `reticle fpga` applies for
  whatever `--place-global`, `--place-refine` and `--place-wander` do not
  say (`family_placement`); and the tests that build as the flow does.

Over the experiment's subset (four ECP5 designs, ten iCE40), against the
anneal's mean:

| build | ECP5 wirelength | iCE40 wirelength | iCE40 path | iCE40 time |
|---|---|---|---|---|
| `sweep`, no passes | 1.046 | 0.983 | 0.972 | 0.85 |
| `sweep`, no passes, global placement (**the default**) | 1.043 | 0.934 | 0.950 | 0.65 |
| `sweep` with the passes, global placement | 1.149 | 1.107 | 0.990 | 0.89 |
| the anneal, global placement, seed 1 | 1.084 | 0.947 | 0.955 | 0.65 |

The global placement is worth having on these fabrics too, and cheaper: a
placement it starts the anneal near is annealed in a narrower window.

### Measured as built: the ECP5

Seeds 1 to 5 of the anneal against the default, which is the same at seed
2 (the bitstream's checksum, CHECKED for every design of all three flows):

| design | wires, anneal mean (min to max) | wires, default | wirelength, anneal mean (min to max) | wirelength, default | placement s, anneal mean → default |
|---|---|---|---|---|---|
| `carry_chain_16` | 510 (505 to 515) | 515 | 436 (434 to 437) | 434 | 0.63 → 0.58 |
| `block_ram_2048` | 692 (690 to 696) | 687 | 1366 (1365 to 1367) | 1365 | 0.45 → 0.45 |
| `block_ram_never_written` | 452 (450 to 454) | 453 | 954 (953 to 955) | 953 | 0.46 → 0.43 |
| `block_ram_1bit` | 282 (282 to 282) | 282 | 576 (576 to 576) | 576 | 0.45 → 0.44 |
| `block_ram_18bit_pair` | 1076 (1065 to 1087) | 1128 | 859 (854 to 865) | 1251 | 0.51 → 0.51 |
| `fifo_sync_16` | 814 (793 to 826) | 805 | 338 (330 to 343) | 323 | 0.64 → 0.60 |
| `fifo_sync_32` | 1215 (1192 to 1235) | 1198 | 410 (404 to 419) | 410 | 0.76 → 0.65 |
| `fifo_sync_64` | 1891 (1872 to 1903) | 1859 | 519 (495 to 546) | 501 | 0.83 → 0.60 |
| `lutram_reset_64` | 6485 (6439 to 6511) | 6270 | 1388 (1370 to 1403) | 1067 | 2.02 → 1.01 |
| `leds` | 0 (0 to 0) | 0 | 0 (0 to 0) | 0 | 0.18 → 0.18 |
| `button_led` | 24 (24 to 25) | 24 | 46 (46 to 46) | 46 | 0.21 → 0.18 |
| `clock_blink` | 1131 (1117 to 1140) | 1122 | 155 (139 to 160) | 158 | 0.63 → 0.65 |
| `bidir_loopback` | 1151 (1118 to 1188) | 1152 | 218 (201 to 248) | 213 | 0.65 → 0.63 |
| `bidir_bus` | 1717 (1689 to 1745) | 1697 | 483 (469 to 490) | 475 | 0.70 → 0.66 |
| `target_ulpi_loopback` | 1289 (1272 to 1305) | 1279 | 295 (284 to 307) | 278 | 0.60 → 0.64 |
| `usb_ulpi_device` | 19897 (19835 to 20089) | 19235 | 3553 (3333 to 3777) | 2997 | 11.81 → 4.03 |
| `usb_host_target` | 61676 (61493 to 61948) | 61425 | 11835 (11625 to 12298) | 12853 | 65.47 → 20.62 |

**0.993 of the anneal's routed wires and 0.991 of its wirelength (geometric
means), in 0.80 of its placement time** — the large designs most: the
placement of `usb_host_target` took 21 s against 65, `usb_ulpi_device`'s 4
against 12. It is not better everywhere:

- **`block_ram_18bit_pair`**: 1,251 against a mean of 859, and 5 % more
  wires. Its cost is two block RAMs and the cells between them. Without the
  global placement the sweep reaches 988; with it the anneal starts in a
  window of 2 tiles (the mean distance legalisation moved a cell was 1.1)
  and stops after six temperatures, where the anneal from one solve starts
  at 4 tiles and runs thirty-five (each build's report, CHECKED). That the
  two blocks are what the narrow window cannot move is a reading, not
  checked further. A start window read from the cells that moved most, or per
  kind, is the first thing to try; it was not, because the window is shared
  with the 7 series and changing it there needs that corpus measured again.
  *Checked 2026-12-14, and the reading was wrong*: a window counted in the
  blocks' own columns and rows let them move and changed nothing; it is the
  logic between them and the pins that a two-tile window cannot carry
  across. A start window as wide as the blocks were moved, on the ECP5
  only, places it at 876: see "A block RAM's window" below.
- **`usb_host_target`**: wirelength 12,853 against 11,835 (8.6 % longer),
  and 0.4 % *fewer* routed wires; and `lutram_reset_64` the other way, 23 %
  shorter. The wirelength the placer reports and the wires the router uses
  do not move together closely on these.

### Measured as built: the iCE40

Without and with `--timing-driven`; the critical path in ns, the slowest
clock's; the time is the flow's whole "pack, place, route and check" lap,
since the placement happens inside `icestorm::implement`:

| design | path, anneal mean (min to max) | path, default | wires, anneal mean → default | wirelength, anneal mean → default | s, anneal mean → default | timing-driven path, anneal mean (min to max) | timing-driven path, default | timing-driven s, anneal mean → default |
|---|---|---|---|---|---|---|---|---|
| `board_demo` | 19.67 (18.30 to 21.04) | 20.85 | 964 → 947 | 289 → 287 | 0.81 → 0.42 | 18.46 (16.31 to 20.03) | 18.39 | 2.44 → 1.19 |
| `dsp_selftest` | 36.59 (34.34 to 38.90) | 36.53 | 8828 → 8440 | 4788 → 4222 | 6.16 → 3.29 | 34.38 (33.48 to 34.72) | 35.37 | 13.46 → 13.83 |
| `dsp_speed` | 23.99 (22.74 to 25.33) | 24.13 | 5238 → 5191 | 1840 → 1740 | 8.16 → 5.78 | 23.20 (22.74 to 23.62) | 22.74 | 22.20 → 26.73 |
| `io_od_blink` | 16.65 (16.65 to 16.65) | 16.65 | 247 → 244 | 82 → 77 | 0.54 → 0.49 | 16.65 (16.65 to 16.65) | 17.30 | 1.18 → 1.45 |
| `ledda_breathe` | 25.57 (24.29 to 27.90) | 22.91 | 2556 → 2529 | 769 → 766 | 3.60 → 2.60 | 23.94 (22.66 to 24.94) | 25.34 | 6.92 → 8.06 |
| `osc_count` | 26.10 (23.90 to 28.84) | 24.19 | 4672 → 4561 | 1527 → 1452 | 6.37 → 4.94 | 23.15 (22.38 to 23.74) | 23.60 | 20.66 → 22.01 |
| `pll2f_uart` | 27.54 (25.83 to 28.76) | 26.53 | 6164 → 6103 | 1921 → 1871 | 8.37 → 6.35 | 26.76 (23.14 to 35.67) | 23.55 | 29.46 → 30.01 |
| `pll_uart` | 23.58 (22.16 to 25.19) | 23.92 | 2906 → 2854 | 956 → 946 | 5.49 → 2.69 | 20.79 (20.49 to 21.31) | 21.15 | 13.83 → 14.22 |
| `ram_selftest` | 43.11 (41.51 to 46.32) | 41.15 | 6947 → 6743 | 3274 → 3293 | 5.28 → 2.47 | 37.28 (35.90 to 37.92) | 36.69 | 13.04 → 13.96 |
| `rgb_blink` | 18.87 (16.76 to 20.80) | 16.54 | 332 → 319 | 141 → 123 | 0.74 → 0.46 | 17.56 (16.18 to 18.19) | 16.05 | 1.04 → 0.89 |
| `sbus_probe` | 77.24 (75.76 to 80.93) | 74.86 | 13877 → 13708 | 4375 → 4121 | 14.10 → 11.47 | 63.76 (61.95 to 65.26) | 63.10 | 78.95 → 57.72 |
| `uart_echo` | 16.97 (15.98 to 18.19) | 15.41 | 631 → 614 | 134 → 107 | 0.31 → 0.16 | 15.30 (14.62 to 16.11) | 14.72 | 0.79 → 0.99 |
| `warmboot_demo` | 18.53 (17.21 to 19.46) | 17.00 | 917 → 885 | 206 → 209 | 0.89 → 0.48 | 17.86 (17.00 to 18.89) | 17.55 | 2.74 → 3.72 |

Untimed, **0.959 of the anneal's path, 0.978 of its wires, 0.944 of its
wirelength, in 0.63 of the time**. Three designs are later than the anneal's
mean — `board_demo` (20.85 against 19.67), `pll_uart` and `dsp_speed`, each
within its seeds' spread. Timing-driven, 0.987 of the timing-driven anneal's
path, 0.981 of its wires, in the same time.

### Measured as built: the Gowin

| design | wires, anneal mean (min to max) | wires, default | wirelength, anneal | wirelength, default | placement s, anneal mean → default |
|---|---|---|---|---|---|
| `key_led` | 13 (13 to 13) | 13 | 54 | 54 | 0.018 → 0.014 |
| `buttons` | 55 (55 to 55) | 55 | 305 | 305 | 0.142 → 0.109 |

The same placement quality exactly; every seed of the anneal gave these
designs the same wires too. It is the default so that every flow's placement
is one placement, **not because it measured better**: two designs of under
thirty cells, on a flow that routes nothing clocked, are no evidence either
way.

### The iCE40 timing-driven by default

`docs/fpga.md` left the iCE40 flow untimed by default because nothing had
measured it. From the same builds, the default placement untimed against
timing-driven:

- **5.1 % earlier** (geometric mean of the path), and 8.9 % earlier than the
  untimed anneal's mean; later on three of thirteen (`io_od_blink`, 16.65
  to 17.30; `ledda_breathe`, 22.91 to 25.34; `warmboot_demo`, 17.00 to
  17.55), earlier on the rest, by up to 16 % (`sbus_probe`, 74.86 to
  63.10).
- **4.2 times the time** to pack, place and route, which on these designs
  is seconds: the most was `pll2f_uart`, 6.3 s to 30.0.

So the iCE40 flow is timing-driven by default when IceStorm's timing file is
beside the database, as every `reticle fetch icestorm` since November has it,
a period or not (an oscillator or a PLL gives one anyway);
`--no-timing-driven` builds as before. `--timing-driven` without the file is
refused, as before.

### What a seed does

Under the three flows' defaults, nothing:
`the_flows_placement_is_one_placement_whatever_the_seed` in
`tests/fpga_trellis.rs` and `tests/fpga_icestorm.rs` builds a design twice
at one seed and once at another, and the anneal at two seeds to show the
test can fail; the iCE40's both untimed and timing-driven. `--place-seed`
still chooses the placement under `--place-refine anneal` or `both`. None of
these flows retries a placement with the next seed, so nothing else reads
it. The old placement is `--place-global auto --place-refine anneal` (and
on the iCE40 `--no-timing-driven`), which gave the pre-change bitstream
(CHECKED on `clock_blink`, `uart_echo` and `key_led`).

### What is left

- **`block_ram_18bit_pair`'s start window**, above. *Done 2026-12-14*: see
  "A block RAM's window" below; the ECP5 places it at 876.
- **The threshold passes on the 7 series.** They were measured there only
  as part of the whole sweep. Whether they end worse than they began there
  too was not looked at; if they do, `--place-wander off` is the experiment.
  *Measured 2026-12-14*, below: on most designs they do end worse than they
  began, and the 7 series keeps them anyway, because the descent after them
  ends shorter and the routes earlier than without them.
- **The Gowin flow's evidence**, once it routes something clocked.
- **More than one walk** (`--place-walks`) on these fabrics was not measured.

## The threshold passes on the 7 series, and a block RAM's window

*Measured 2026-12-14 on the base `da3883af`, with `reticle fpga --timing
--report --route-attempts 1 --bitstream`, the release build, two builds at a
time on a machine shared with other work (load 20 to 50): the seconds are
wall-clock and comparable only roughly; the nanoseconds, wirelengths and
wire counts are the same on every run. The harness was a shell script, not
committed; the variants that are not options were switches read from the
environment in a build made for the experiment and removed after it. The 7
series' corpus is the sixteen designs of the sections above: the 13 of
`testdata/fpga/vivado/qor` at their `.rcf` periods on the `xc7a100t-ftg256`,
`rv32_mcu` (`board/basys3.rcf` and the parameters its README gives), the
Apple II and the NES for the Basys 3. The ECP5's is the seventeen of "The
other fabrics". Every build routed every signal, and every bitstream's set
bits decoded with 0 unexplained and its arcs exactly the router's (CHECKED,
each build's own report).*

The section above left two things: whether the threshold passes, which made
the ECP5's and the iCE40's placements about 11 % longer, hurt the 7 series
too, where they are part of the default; and `block_ram_18bit_pair`, whose
wirelength under the ECP5's seedless default was 1,251 against a seeded
anneal's mean of 859.

### The passes on the 7 series: kept

Three builds of each design, the 7-series default with everything else as
it is:

- **the default**, the sweep, the threshold passes, the descent;
- **`--place-wander off`**, the sweep and the descent;
- **the passes, keeping the better**: the placement the passes started from
  was kept, and put back when they ended worse than it, before the descent
  (a switch in the experiment's build, not an option).

The routed critical path of the slowest domain in ns, the wirelength the
wirelength stage ended at (the placement's own round-0 estimate line) and
after the timing rounds, the routed wires (the kept route's pips), and the
placement's seconds:

| design | path: default, off | wirelength stage | after the rounds | wires | placement s | the passes ended |
|---|---|---|---|---|---|---|
| `adders` | 2.07, 2.10 | 1600, 1671 | 1478, 1694 | 9488, 10435 | 19.6, 19.9 | worse, 1737 → 1891 |
| `barrel` | 2.31, 2.33 | 462, 426 | 492, 502 | 4297, 3958 | 1.9, 1.6 | worse, 427 → 500 |
| `bram_fifo` | 4.16, 4.00 | 577, 601 | 536, 575 | 3481, 3588 | 3.6, 2.0 | better |
| `counter64` | 3.33, 3.38 | 653, 638 | 644, 647 | 3453, 3510 | 5.6, 7.2 | worse, 649 → 729 |
| `crc32` | 2.04, 2.00 | 1368, 1394 | 1058, 1029 | 8184, 8398 | 2.2, 2.1 | worse, 1400 → 1473 |
| `fir8` | 9.17, 9.17 | 1363, 1418 | 1303, 1318 | 4009, 3997 | 1.3, 1.3 | better |
| `fsm` | 2.03, 2.12 | 318, 293 | 260, 301 | 1788, 1822 | 1.3, 1.2 | worse, 296 → 356 |
| `gray_cdc` | 1.45, 1.47 | 380, 372 | 378, 372 | 1048, 1064 | 1.7, 1.3 | worse, 372 → 381 |
| the Apple II | 18.09, 18.05 | 21082, 22075 | 27385, 24139 | 111405, 107278 | 23.6, 25.1 | better |
| the NES | 23.71, 23.26 | 35211, 39133 | 35927, 36949 | 194414, 193691 | 93.0, 91.2 | better |
| `rv32_mcu` | 7.68, 7.92 | 4488, 4498 | 5120, 5747 | 28767, 29140 | 12.3, 13.5 | worse, 4577 → 4637 |
| `lutram32` | 2.00, 2.03 | 300, 295 | 311, 295 | 2228, 2254 | 1.4, 1.4 | worse, 299 → 354 |
| `mul18` | 2.07, 2.09 | 400, 449 | 393, 417 | 2037, 1970 | 1.3, 1.2 | better |
| `regfile_alu` | 5.47, 5.60 | 3103, 2977 | 3664, 3404 | 20325, 20588 | 7.8, 8.3 | worse, 3037 → 3266 |
| `srl_delay` | 1.66, 1.64 | 212, 234 | 214, 212 | 936, 911 | 1.3, 1.3 | worse, 238 → 245 |
| `widemux` | 2.62, 2.58 | 4469, 4607 | 5170, 4863 | 32124, 32036 | 15.5, 14.3 | worse, 4830 → 4941 |

The last column is the third build's: the cost (the wirelength stage's, in
tiles) the passes started from and ended at, where they ended worse.

Geometric means over the sixteen, against the default:

| build | path | wirelength stage | after the rounds | wires | placement s, all 16 |
|---|---|---|---|---|---|
| the default | 1 | 1 | 1 | 1 | 193 |
| `--place-wander off` | 1.0041 | 1.0174 | 1.0142 | 1.0031 | 193 |
| the passes, keeping the better | 1.0073 | 0.9955 | 1.0115 | 1.0061 | 212 |

What that says:

- **The passes end worse than they began on eleven of the sixteen**, as on
  the ECP5 and the iCE40: they take a cell's first move under the
  threshold, uphill or not.
- **But the descent after them ends shorter than the descent without them,
  on average**: 1.7 % shorter at the end of the wirelength stage, ten
  designs of sixteen. On `adders` the passes took the cost from 1,737 to
  1,891 and the descent from there reached 1,600, where the descent from
  1,737 reached 1,671. They work here as a kick before a local search, not
  as an improvement by themselves, so judging them by where they end
  is the wrong test, and keeping the better of their start and their end
  throws away what the descent would have made of it: the third build is
  the default on the five designs where the passes ended better and
  `--place-wander off` on the other eleven, and it routed latest of the
  three.
- **The routed path follows the default by 0.4 %**, and the wires by
  0.3 %. One build each, and the walks of one design have been seen to
  differ by more ("A placement no seed chooses"), so this is not a
  measured gain of the passes; it is no evidence for dropping them. The
  NES routed 0.45 ns earlier without them and `rv32_mcu` 0.24 ns later.
- **Why the 7 series and not the ECP5**: not checked. Two readings: the
  7-series anneal stops when its best stops improving
  (`xray::PLACE_FLAT_STEPS`), so it leaves more for the passes and the
  descent to do, where the ECP5's runs until it is cold; and the 7 series'
  timing rounds re-anneal what the wirelength stage hands them, so its
  wirelength is not the end of the placement.

**The 7-series default is unchanged**: the sweep with the passes
(`xray::PLACE_REFINE`, `PlaceOptions::wander` on).

### A block RAM's window

`block_ram_18bit_pair` is two 1024-by-18 block RAMs and 36 lookup tables
and flip-flops, its 21 pins on balls A2 to E7. Each build's
report, and a build made to print the blocks' tiles (CHECKED):

- The solve puts the two blocks beside the pins. Their sites are in two
  rows only (`y` 25 and 37), so legalisation moves them
  about 25 tiles each, to row 25. The mean over the 75 cells it moved is
  1.1 tiles, so the anneal's window started at 2.
- In that window the anneal stopped after six temperatures, its first at
  30 % acceptance where the schedule solved for 44, at a wirelength of
  1,251 (from 2,135).
- **It is not the blocks that cannot move.** A window counted in the block
  RAMs' own columns and rows, as VPR counts a sparse kind's (a reading of
  VPR 8's compressed grids, not checked against its code), let them move
  as many block columns and rows as the window had tiles, and changed nothing:
  the same 3,988 moves accepted, the same 1,251. Moving one block toward
  the pins costs what its logic is then from it. It is the logic between
  the pins and the blocks, twenty tiles of it, that a two-tile window
  cannot carry across.
- **Nor is it the anneal stopping early.** Not letting it stop before 20,
  40 or 80 temperatures reached 1,249 each time.
- **Nor the global placement.** Spreading the blocks over their own sites
  in each of its rounds, as a kind of 32 cells or more is spread, so that
  the logic is solved around where the blocks will be, made it worse:
  1,502.
- **A wider start window is what fixes it**: `--place-start-window 4`
  reached 860, 8 reached 834, 16 908, the whole die 836. The question is
  what to size it from without widening it on the designs it does not
  need.

Over the seventeen ECP5 designs, each variant's start window, as a
geometric mean against the default:

| start window at least | wires | wirelength | changes |
|---|---|---|---|
| the root mean square of the cells' displacements | 1.0000 | 0.9963 | `block_ram_18bit_pair` 843, `usb_host_target` 12,318; `lutram_reset_64` 1,067 → 1,390, `fifo_sync_64` 501 → 540 |
| their 90th percentile | 1.0022 | 1.0247 | `fifo_sync_64` 595, `lutram_reset_64` 1,390; `block_ram_18bit_pair` unchanged |
| half the largest | 1.0012 | 1.0405 | nine designs longer |
| the largest | 1.0021 | 1.0468 | eight designs longer |
| **the block RAMs' and multipliers' mean** | **0.9940** | **0.9778** | four designs, none worse |
| half of that | 0.9988 | 0.9731 | `block_ram_1bit` 299 wires against 282 |

A window as wide as the farthest cells moved is wider than most designs
want: the logic of `lutram_reset_64` and the FIFOs is legalised a tile or
two away, and an anneal that starts wide for them ends longer. The block
RAMs' own mean touches only the designs whose blocks legalisation moved far:

| design | wires, before → now | wirelength | temperatures | first window | placement s |
|---|---|---|---|---|---|
| `block_ram_2048` | 687 → 664 | 1365 → 1360 | 2 → 82 | 6 → 26 | 0.49 → 0.44 |
| `block_ram_never_written` | 453 → 449 | 953 → 953 | 3 → 75 | 7 → 25 | 0.48 → 0.43 |
| `block_ram_1bit` | 282 → 282 | 576 → 576 | 83 → 107 | 7 → 25 | 0.47 → 0.44 |
| `block_ram_18bit_pair` | 1128 → 1069 | **1251 → 876** | 6 → 111 | 2 → 25 | 0.52 → 0.64 |
| the other thirteen | the same | the same | the same | the same | |

**0.994 of the wires and 0.978 of the wirelength, no design worse.**
`block_ram_18bit_pair` is at 876 against the seeded anneal's mean of 859
(854 to 865), and 1,069 wires against its 1,076. Built again from the
committed code, all seventeen gave the experiment's numbers exactly.

**On the 7 series it is not a gain.** The six designs of the sixteen that
have block RAMs or multipliers, with the default's passes:

| design | path, ns | wirelength stage | after the rounds | wires | placement s |
|---|---|---|---|---|---|
| `bram_fifo` | 4.16 → 3.93 | 577 → 673 | 536 → 674 | 3481 → 3706 | 3.6 → 2.0 |
| `fir8` | 9.17 → 9.17 | 1363 → 1303 | 1303 → 1303 | 4009 → 4063 | 1.3 → 1.3 |
| the Apple II | 18.09 → 18.09 | the same | the same | the same | 23.6 → 25.3 |
| the NES | 23.71 → 23.39 | 35211 → 30273 | 35927 → 36393 | 194414 → 196885 | 93.0 → 118.0 |
| `rv32_mcu` | 7.68 → **8.20** | 4488 → 4587 | 5120 → 5629 | 28767 → 29517 | 12.3 → 12.6 |
| `mul18` | 2.07 → 1.97 | 400 → 441 | 393 → 424 | 2037 → 2132 | 1.3 → 1.3 |

0.991 of the path over the six, but 1.071 of the wirelength after the
rounds and 1.027 of the wires, `rv32_mcu` 7 % later, and the NES's placement
a quarter longer. One build each, and the path is the 7 series' judge, so
this is a trade at best and not the clear gain the ECP5's is. So it is a
switch, **`PlaceOptions::block_window`**, off by default and on in
`trellis::place_options()`; the 7 series, the iCE40 and Gowin place as they
did (the iCE40's and Gowin's were not measured). `reticle fpga` takes it
from the family under its default refinement only, so `--place-refine
anneal` (with `--place-global auto`) is still the ECP5's placement from
before December, and `--place-refine sweep --place-wander off` gives the
seedless default without the block RAMs' window. The window is the
wirelength stage's alone; a timing round starts at its own.

The test is `the_anneal_starts_as_wide_as_the_block_rams_were_moved` in
`tests/fpga_trellis.rs`: `block_ram_18bit_pair` placed with and without the
switch, the first window at least the blocks' mean with it and narrower
without, and the wirelength a fifth shorter with it.

### What is left

- **Where the 7 series' block RAMs go.** On the NES the block RAMs' window
  made the wirelength stage 14 % shorter and the timing rounds then undid
  it; whether the rounds should be given the blocks' window too, or the
  wirelength stage's gain is not one the route wants, was not looked at.
- **The passes measured over more than one walk.** The 0.4 % is inside a
  walk's spread.
- **The iCE40 and Gowin** with `block_window`: not measured, so not on.

## What was not done, and would be next

- **The cost function has no congestion term.** (RUDY was tried on
  2026-12-12 and dropped: "An estimate that bends".) VPR's is
  `Σ q(n) (bb_x/C_av,x + bb_y/C_av,y)`: the `q(n)` factor corrects the
  bounding box for nets with more than three terminals, and the channel
  capacities make a placement pay for crowding a narrow part of the die.
  This placer's cost is plain half-perimeter wirelength in whole tiles.
  `carry_ice40` is what that costs — a placement 31% shorter that the
  router needs an extra iteration and eleven more pips to serve.
- **The move set has no timing term.** Every move is judged by
  wirelength; VPR's timing-driven mode weights a net by its criticality.
  There is a static timing engine in this crate (`timing::sta`) and
  nothing connects it to the placer.
- **A move is still proposed before it is judged legal.** The shared-pin
  check (`SiteRules`) is asked only of moves that passed the cost test, since
  2026-11-04 (`docs/fpga-xray.md`), but it still rejects them after the fact,
  and the window also offers sites the reachability set of a clock buffer
  refuses — five of the fourteen offers a window around `X3Y25` makes for one. A generator
  that knew which sites of the window the cell could take would not have
  to make them.
