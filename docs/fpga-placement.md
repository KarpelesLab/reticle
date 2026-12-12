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
- **`--place-walks <n>`** (`PlaceOptions::walks`): `n` refinements of the
  same legalised placement, wirelength stage and timing rounds each, the
  one whose last estimate is the earliest kept (the product over the
  domains of one's longest path over the other's below one, which is
  `--place-rounds best`'s test without its logarithm). A sweep's walk `k`
  offsets its sequences by `k` times a constant; an anneal's takes seed
  `seed + k`. Untimed, the least wirelength is kept.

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

## What was not done, and would be next

- **The cost function has no congestion term.** VPR's is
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
