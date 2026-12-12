# A real Xilinx 7-series fabric, and a real `.bit`

> **Every build recorded here before 11 December 2026 was placed and
> routed without regard to time unless it says `--timing-driven`.** Since
> that day a 7-series `reticle fpga --bitstream` build whose design has a
> clock's period is timing-driven by default, and `--no-timing-driven` is
> how to get the build these sections measured (`docs/fpga.md`,
> "Timing-driven by default on the 7 series"). The command lines below that
> reproduce a recorded bitstream or figure of a clocked design now say
> `--no-timing-driven`; the ones that say `--timing-driven` were
> timing-driven when measured and are unchanged; a design with no period
> (`sw_led`, `pmod_bidir`) builds as it did either way.
> `examples/husky/build.sh` passes `--no-timing-driven` for the same
> reason, and `build_plus.sh` `--timing-driven`, as it always has. What
> was CHECKED that the flag gives the old build: one design, the card
> bench, byte for byte against the flow before the change
> (`docs/fpga.md`). Nothing recorded below was re-measured for this note.

## A status word whose fields came back moved, and what it is not

**EXPLAINED AND FIXED, 9 October 2026: it was the clock.** A global clock
was reaching some flip-flops through general interconnect — chains of 80 to
103 `FAN_BOUNCE`/`BYP_BOUNCE` hops — while their neighbours were on the
global network, and the skew between the two was a hold violation: a
shift-register stage captured its upstream neighbour's *new* value, so
those bits were one shift step ahead. That is the "dynamic" defect the
measurement below said it had to be, and it is placement-dependent, which
is why which bits moved changed between builds. With the clock kept on the
network, the same `iso7816_terminal.v` on the same part reads
`etu_div = 0x1458` (5208) and `CARD_DIV16 = 0x000E` (14) — exactly the
source — over 30 consecutive reads, and `k` is still exact. The account is
in [A clock off the network](#a-clock-off-the-network-and-the-hold-violation-it-made)
below. The original reading follows unchanged, because it is what
narrowed the search.

**MEASURED on a Basys 3, 8 October 2026, and NOT YET EXPLAINED.** This
section is here because the path to the answer is the useful part and
because four plausible causes have been ruled out with a measurement each.

`examples/basys3/iso7816_terminal.v` builds a 128-bit status word as a
concatenation of registers and constants, loads it into a 128-bit shift
register and emits it as 32 hex nibbles. Three readings, taken with the
design loaded and answering:

| field | holds | read |
|---|---|---|
| `CARD_DIV16`, a `localparam [15:0]` | 14 | `0x00A4` |
| `etu_div`, a `reg [15:0]` | 5208 | `0x14D0` |
| `etu_div` after a PPS | 56 | `0x0290` |

and the **pure constant** `128'h0123456789ABCDEFFEDCBA9876543210`, pushed
through the same shift register and the same emitter, came back byte for
byte exact.

### The arithmetic the reading fits

One rule reproduces all three fields exactly — 48 measured bits, with no
free parameter beyond the rule itself:

```text
R[i] = T[i]      for even i
R[i] = T[i - 4]  for odd  i
```

`T` is the word the source says, `R` the word that came back. It is
`R = (T & 0x5555…) | ((T << 4) & 0xAAAA…)`, and it is **forced** to be
something of this shape: no single offset fits, because bit 34 must have
offset 0 and bit 57 must have offset 4. Said physically, the odd bits are
**one shift step ahead** of the even ones. Applied to the known constant
the same rule gives `0321476D8BA9CFEF…`, which is not what came back — so
whatever it is, it acts on the status leg and not on the constant leg.

### What it is not

Everything here was measured in-tree, on the mapped netlist of the design
that was on the board (`examples/basys3/iso7816_terminal_pad.v` plus the
core and `ip/bus/{uart,iso7816_uart}`), not on a reduction of it.

- **Not the front end.** `reticle sim` on the construct emits the right
  32 nibbles.
- **Not generic synthesis or LUT covering.** Each of the 128 `LUT6`s that
  drive the shift register's `D` was evaluated through its own `INIT`: the
  status load, the known-constant load and the four-bit shift are all
  exactly right, for every bit. `reticle fpga --verify` agrees on the
  mapping, and `tests/fpga_xray_wide.rs` now pins the whole construct.
- **Not placement legality.** 351 slices hold flip-flops in that design
  and **not one** of them mixes clock, clock enable, set/reset or
  synchronous-versus-asynchronous. The placer's own
  `SiteRules` enforces the first three because they are *wires* a slice
  shares; the fourth comes along for the ride.
- **Not the routing.** The 7-series bitstream path never checked this —
  see the next section — and with the check in place the design routes
  2867 of 2867 signals and every sink is reached **from its own signal's
  driver**, with no node carrying two signals.

### The measurement that no static defect can produce

Bit 37 of the word is `CARD_DIV16`'s bit 5. Both the status word and the
known constant have **zero** there, so the mapper gave that bit a
two-input lookup table, `f(host_valid, status_sh[33])`, with no
`want_known` input at all: **the same logic, the same truth table, the
same inputs under both commands.** Yet bit 37 read one under `s` and zero
under `k`.

No mis-wiring, no permuted truth table and no wrong tap can do that: all
three are the same for both commands. So either the defect is **dynamic**
— timing, or a slice field whose value depends on what the design is doing
— or **the two readings were not taken from one bitstream**, which would
make a placement-dependent static defect fit again and is the cheapest
thing to check next. That the Basys 3's other open symptom changes which
LED is stuck between builds is a reason to suspect the second.

### What to measure next

- Take the `s` and the `k` readings **from one load of one bitstream**,
  in one session, and say so. If they disagree across builds the search
  narrows to placement.
- Emit the word twice in a row without reloading, and emit 64 nibbles
  instead of 32. A register one step ahead shows up as a repeat.
- Read `status_left` and `pos` out alongside the word: the model says the
  odd bits took one extra step, and a counter that disagrees with the
  nibble count would say where.

## Two signals on one long line

**CHECKED on a Basys 3, 10 October 2026.** After the clock fix below, builds
of `examples/basys3/iso_display.v` still misbehaved on the part, and which
logic failed moved with the placement. On one build, bit 3 of the card
half's output byte was stuck at zero.

Nothing the flow checks found it. Every join (109 921) and fixed hop
(28 203) on that build matches Project X-Ray; the slice features are
self-consistent; halving the clock with **identical** placement and routing
changed nothing. Two instruments did:

- **Configuration readback** (`reticle program --readback FAR,FRAMES`):
  the part held the bitstream word for word, in the top half and the
  bottom. So the configuration was exactly what was written.
- **Capture** (`--capture`, a `GCAPTURE` before the readback): the stuck
  bit's flip-flop held **1**, the value it should, while its readers saw 0.
  So the value was lost on the wire out of it.

The wire was shared. The loader turns each `tileconn` pair into a free pip
each way (mismatch 1 in `src/fpga/xray/mod.rs`), and the router counted one
signal per graph node -- per wire **name**. A long line (`LV`, `LVB`, `LH`)
is one piece of metal named `LV0` at one end and `LV18` at the other, and it
can be driven from **either** end, so the router put one signal on each
end. An independent check of that build against `tileconn.json` found 38
physical wires carrying two signals, every one a long line, one of them the
enable that loads the terminal's output byte.

`route::physical_nodes` now merges every pair of nodes joined by a free pip
each way, and the router keeps occupancy, history and overuse per physical
node. `reticle fpga --bitstream` also refuses a routing in which any
physical wire carries two signals (`Routing::shorts`). The same placement,
rebuilt, printed `k` exactly, passed 500 request bursts, and ran the secure
element from the FPGA to its PIN screen.

What is **not** established: that no other kind of graph node is one wire
under two names in a way this does not merge -- a join written as one pip
rather than two would not be. The independent check found long lines only.

## A clock off the network, and the hold violation it made

**CHECKED on a Basys 3, 9 October 2026.**

`examples/basys3/ssd1306_console.v` reproduced the status-word fault
above in a design that does nothing else: its 128-bit status line came
back with some bits of every hex character taken from the next nibble.
The flags byte, whose bit 0 is a constant one, read `10`; the sequence
number counted `00, 10, 02, 12, …`. The testbench parses the same line and
passes, and the mapped netlist reads `shifter[127:124]` as it should.

**It moved with the placement.** At the default placement bits 3, 1 and 0
of each character were one shift step early and bit 2 was right; at
`--place-effort 3` bits 3 and 0 were early and bits 2 and 1 right. In both
cases an early bit read *exactly* the value the shift register was about
to load, which no mis-wiring of a reader does cleanly and a hold violation
does exactly.

**The route said why.** Two flip-flops of the shift register in one slice
with one clock enable, one right and one early, ruled out a shared slice
control. Their clock paths did not: `ff127` was clocked through 80 hops of
`FAN_BOUNCE`, `FAN_ALT` and `BYP_BOUNCE`, daisy-chained from tile to tile,
and `ff123`, which feeds it, through 103; a flip-flop that read correctly
took `GCLK_B0 -> CLK1` and nothing else. The 7-series writer called the
router with no clock preference at all, and an interconnect tile's `CLK`
pins take `FAN_BOUNCE`, `ER1END`, `WR1END` and `SR1END` as well as the
twelve `GCLK_B`, so once part of a clock's tree existed a neighbouring
tile's data wires were cheaper than the network.

**Three changes, each found by the one before it failing:**

1. **Steer the clock onto the network** — `XrayFabric::clock_node_costs`,
   the 7-series counterpart of the ECP5 flow's, makes network wires cost a
   twentieth of an ordinary one.
2. **Keep everything else off it** — `RouteOptions::network`. Unlike the
   ECP5's, this network is **not** a one-way funnel: the clock row takes
   interconnect inputs and a break tile joins general routing onto the
   vertical tracks. With the steering alone a flip-flop's output rode 1322
   pips of clock wire and took the ground fans a block RAM's write enable
   needed, so the build failed. Only a signal a global buffer drives may
   enter now. Which wires are the network is `is_clock_wire`, and its
   first version — "starts with `HCLK_`" — barred general routing that
   crosses a clock tile (`HCLK_NN6A`, `HCLK_LV`, `CLK_FEED_EE2A`, a carry
   chain's `HCLK_CLB_COUT0_L`), so that nothing routed at all.
3. **Load the `HCLK` row of every clock region the design covers** —
   `XrayDatabase::region_with_clock_rows`. `iso7816_terminal.v` then still
   had one flip-flop clocked off the network, at `X14Y51`: the region
   loaded around its pins reached rows of the clock region 0-51 but not
   that region's `HCLK` row at 26, so nothing there could reach the network
   and the clock came down from the region above through `GFAN`.

And a refusal, as on the ECP5: `clock_network_use` walks every clock pin's
own path back to its first programmable pip, and `reticle fpga
--bitstream` writes nothing if a clock a global buffer drives arrived any
other way. With the steering removed it refuses `ssd1306_console.v` at
`--place-effort 3`, naming 15 pins; `blink.v` is clean either way, which
is why `blink` alone never showed this.

**What was measured after:** every clock pin on the network in
`ssd1306_console.v` (635 of 635, at the default placement and at effort
3), `iso7816_terminal.v` (948 of 948) and `blink.v` (26 of 26), all
signals routed and 0 bits unexplained. On the part, `ssd1306_console.v`
gave 300 consecutive status lines with the sequence number counting by one
through a wrap, and `iso7816_terminal.v` read its fields as the source
says.

**What is not established:** skew *on* the network is still nobody's
model here — nothing in this flow computes clock arrival times — and the
network's wire names are the ones these designs used, read off their
routes; a clock region or an IO clock they never reached may name wires
`is_clock_wire` does not know.

*Since then*, under the fitted delay model (`--delay-model vivado`, the default),
the placement and its estimate do compute when the global clock reaches each
register, from a table measured with Vivado's timer for the `xc7a100t` and the
`xc7a35t` (`docs/fpga-vivado-parity.md`, "Filling slices" and "The clock's arrival
on the XC7A35T"). That is Vivado's figure for a global buffer's clock and not a
measurement on a part, and `--delay-model legacy` still computes none.

## The 7-series bitstream path never checked its own routing

**CHECKED and FIXED, 8 October 2026.** `reticle fpga --bitstream` went
place → route → generate, and the only thing it said about the result was
a count: `N of N signal(s) with a reader routed`. The ECP5 path has walked
every sink backwards through the pips it was given since it was written —
`routing.verify`, a dozen lines above where it writes the file — and the
7-series path did not. A route that occupies the right wires without
joining them is exactly the defect the section above this one is about, and
on this family it was the one that could not be caught.

It is called now. Both designs it was tried on pass it, so **it did not
find anything**: `examples/basys3/iso7816_terminal_pad.v` (2867 signals)
and the 128-bit shift register of `tests/fpga_xray_wide.rs`. What it costs
is a walk per sink and it runs only when the router succeeded.

What `verify` cannot see is a pin the right signal reaches **and another
signal also drives**, because it only ever looks at one signal's pips.
`tests/fpga_xray_wide.rs` builds the reverse map over every route at once
and asks the question the other way round; that is also green on both
designs, and the router's own capacity model is why.

## A register's declared initial value never reaches `INIT`

**CHECKED, 8 October 2026. Real, reproducible without a board, and NOT
FIXED.** `tests/fpga_xray_wide.rs`'s
`a_registers_declared_initial_value_reaches_the_flip_flops_init` is the
reproducer; it is `#[ignore]`d so the gate stays green, and
`cargo test --all-features --test fpga_xray_wide -- --ignored` shows it.

`reg [15:0] r = 16'h1234;` maps to sixteen `FDRE #(INIT=1'd0)`. The cause
is one level below the FPGA flow: [`ir::CellKind::Dff`] has **no field for
a power-up value**, so `techcells::set_params` copies the device file's
declared default for whichever variant the bit chose and nothing else —
`FDRE` is `INIT=1'b0` and `FDSE` is `INIT=1'b1` in `src/fpga/devices/xc7.dev`,
whose `ff` line does not carry the `init` flag that `ice40.dev`'s does.

On this fabric that is not cosmetic. `<letter>FF.ZINI` is an **inverted**
field — the bit has to be *set* for a flip-flop to come out of
configuration holding zero — so `INIT` decides the state the part starts
in. Two consequences, both read off the netlist and neither on a part:

- a register with a declared value starts at **zero**, except in the bits
  its set/reset drives to one, which start at **one**: `reg [15:0] etu_div
  = 16'd5208` with `if (fast) etu_div <= 16'd56` maps to flip-flops whose
  `INIT`s spell **56**, the reset value;
- a register declared zero that is *set* somewhere starts holding **one**,
  because that bit took `FDSE`'s default.

**It does not explain either Basys 3 symptom, and this is worth saying.**
`iso7816_terminal.v` resets `etu_div` to `SLOW_DIV16` as well as declaring
it, and `ip/bus/iso7816_uart` declares no initial value at all and resets
everything through `rst_n` — so both designs are indifferent to it. A
design that relies on a power-up value and has no reset is the one this
bites, and `examples/basys3/` has several registers declared `= 1'b1`.

Fixing it is a change to the IR: an initial value on `CellKind::Dff`,
carried through elaboration, generic synthesis, the equivalence checker and
every backend. Until then the habit is the workaround: **reset what you
rely on.**

[`ir::CellKind::Dff`]: ../src/ir/cell.rs

## A join on the wrong tile, which welded two rows of interconnect together

**CHECKED and FIXED, 8 October 2026.** This is the defect behind the
designs on this board that place, route, report every signal routed and
every bit decoded — and compute nothing. It is not about pads, and it is
not about how many of them a design has.

A 7-series node is **wires joined across tile boundaries**, and
`tileconn.json` is the only statement of which wire of which tile is the
same metal as which wire of its neighbour. Each of its entries names
**two tile types** and a grid delta, and lists the wire pairs that are
one node at that delta. The loader turned each pair into two zero-bit
pips, and a pip belongs to a tile *type*, so all it could say was *"the
wire called N, `(dx, dy)` tiles from here"*. **The partner type was
dropped.**

That is fine while two tile types that both have a wire called N can
never sit at the same delta. On this fabric they can, and the clearest
case is the clock-management column. A tall `CMT_TOP` is cut into
`_UPPER_B`, `_UPPER_T`, `_LOWER_B` and `_LOWER_T`; all four name their
wires `CMT_TOP_*`, and the file pairs, **both at delta `(1, 2)`**:

| | |
|---|---|
| `CMT_FIFO_EE4A0_0` | with `CMT_TOP_R_UPPER_B`'s `CMT_TOP_EE4A0_0` |
| `CMT_FIFO_EE4A0_3` | with `CMT_TOP_R_LOWER_T`'s `CMT_TOP_EE4A0_0` |

`CMT_FIFO_R_X7Y20` is at grid `(7, 136)` and the tile at `(8, 138)` is
`_LOWER_T`. Both pips were declared on `CMT_FIFO_R`, both resolved, and
lanes 0 and 3 of that column became **one node** — two different pieces
of metal, three interconnect rows apart.

What that does to a route is visible in one line of `io_exercise`'s:

```text
X4Y142/EE4BEG0 -> X5Y142/EE4A0 -> X6Y142/INT_INTERFACE_EE4A0
   -> X7Y136/CMT_FIFO_EE4A0_0 -> X8Y138/CMT_TOP_EE4A0_0
   -> X9Y139/VBRK_EE4A0 -> X10Y139/CLBLL_EE4A0 -> X11Y139/EE4B0
```

An east-going wire cannot change row, and that one enters the column on
interconnect row 13 and leaves it on row 16. The signal — `btn_c`, a
pushbutton — was routed, its arcs were in the bitstream, every bit of it
decoded, and on silicon it arrived nowhere. **68 of `io_exercise`'s hops
were of this kind.**

Counted over the whole die from `tilegrid.json` and `tileconn.json`
alone, the old rule made **21 956 joins the file does not state**,
against 4 717 252 it does:

| | |
|---|---|
| `CMT_FIFO_R` → `CMT_TOP_R_LOWER_T` / `_UPPER_B` | 5874 each |
| `CMT_FIFO_L` → `CMT_TOP_L_LOWER_T` / `_UPPER_B` | 3916 each |
| `PCIE_INT_INTERFACE_L` / `_R` → `PCIE_BOT` | 1084 each |
| `BRKH_CLB` → `CLBLM_R`, `CLBLM_L`, `CLBLL_L`, `CLBLL_R` | 72, 48, 44, 24 |
| `LIOI3` → `LIOI3_TBYTESRC`, `RIOI3` → `RIOI3_TBYTESRC` | 12, 8 |

Two of those matter beyond the count. The **clock-management column** is
what a signal must cross to get from one side of the die to the other,
and almost every bogus join is in it. `BRKH_CLB` is the tile that
**breaks a CLB column at a clock-region boundary**, so a route leaving
its clock region could be welded to the wrong row on the way. `sw_led`
and `blink` — the two designs that were ever watched working — take no
bogus hop at all, measured on the code before the fix; `carry_probe`
takes six and `io_exercise` sixty-eight. The table below has all four.

The fix is in the model, not in the loader: [`arch::WireRef`] gained a
`tile_type`, and a reference that names one resolves **only** against a
tile of that type. `xray` uses it for every join. Nothing else does, and
the text format grew `name@dx,dy:TYPE` so that `parse(to_text(a)) == a`
still holds.

### What was measured, and what is still unknown

- `tests/fpga_xray_joins.rs` reads `tileconn.json` a second time,
  independently of the loader, and checks that **every cross-tile pip of
  a loaded region is a pair that file states, for the tile types at both
  ends**. 421 680 cross-tile pips of a 25-by-41 corner of the grid: the
  left-hand IO column, the clock-management column beside it and the
  first logic columns. It fails before the fix and passes after, and a
  second test names the `CMT_FIFO` / `CMT_TOP` pair directly.
- Four designs, counted the same way before the fix and after. The two
  that a person ever watched working had **no** bogus hop; the two that
  did not work had all of them:

  | design | bogus hops before | after | watched |
  |---|---|---|---|
  | `sw_led` | 0 | 0 | works |
  | `blink` | 0 | 0 | works |
  | `carry_probe` (`carry_probe_trusted.rcf`) | **6** | 0 | wrong |
  | `io_exercise` | **68** | 0 | wrong |

- And in `io_exercise` the hops land on the nets that read wrong, with
  no exception either way. All sixteen switch nets carry two to four of
  them (each switch feeds its LED *and* the display multiplexer, and a
  hop on one branch leaves the others alone). Of the fifteen LED nets,
  exactly four carry one — `led[1]`, `led[11]`, `led[12]`, `led[14]`,
  which are LD1, LD12, LD13 and LD15 — and **all four are in the set of
  eight that read stuck**, while none of the seven that read correctly
  carries any. `dp` carries three, which is why the decimal point never
  blinked; `an[0]` carries one, which is why three digits could be lit
  at once; `seg[0]`, `seg[4]`, `seg[5]` and `seg[6]` carry one or two,
  so the glass could not be read at all. `btn_c`, `btn_u` and `btn_l`
  carry one each. `btn_r` carries none and still read wrong — but it was
  read *through* the display, which `dp`, `an[0]` and four segments had
  already corrupted.
- It does **not** follow that anything now works on the part. Nothing
  in this section has been on silicon; it says the routing graph no
  longer contains connections the vendor's own database denies. The
  board is still the only oracle, and the readings taken on 8 October
  were taken through this defect and cannot be trusted — see the
  retractions below.
- The sweep would not catch a join `tileconn.json` **states** and the
  loader omits: nothing counts the file's pairs back. A missing join
  makes a design fail to route, which is loud; a false one was silent,
  which is why this is the shape of defect worth a test.

### It accounts for every LED of the `carry_probe_trusted` reading

Those six hops of `carry_probe` are not spread at random. Five of the
seven LEDs read wrong, and the nets carrying the bogus hops are:

| net | bogus hops |
|---|---|
| `plain[2]` | **2** |
| `led_alive` (`plain[22]`) | 1 |
| `led_plain` (`plain[25]`) | 1 |
| `led_carry` (`chain[25]`) | 1 |
| `led_moved` (`moved`) | 1 |

Downstream of a bogus hop a route is connected, by muxes the bitstream
really does program, to metal that **nothing in the design drives**.
What such a wire reads is not something the database states — the only
`default` lines `ppips_int_l.db` has are on the slice's own input muxes
(`IMUX_L*`, `BYP_ALT*`, `FAN_ALT*`), all `VCC_WIRE` — but this
repository's experience on both families is that an input nothing drives
reads as a one, and that is what the readings look like.

Taking that as the level, the whole glance follows:

| LED | net | read | why |
|---|---|---|---|
| LD10 `led_alive` | `plain[22]` | solid on | `plain[2]`'s two bogus hops land on the lookup tables of the toggle tree, where `toggle[i] = &plain[i-1:0]`. A constant one there makes every toggle above lane 2 fire on every cycle, so the counter's upper bits run at the oscillator rather than at 12 Hz and 1.5 Hz — which is a solid LED at half brightness, not a blink |
| LD8 `led_plain` | `plain[25]` | solid on | the same, and a bogus hop of its own |
| LD9 `led_carry` | `chain[25]` | solid on | a bogus hop of its own |
| LD7 `led_moved` | `moved` | solid on | a bogus hop of its own; and the latch would close honestly anyway |
| LD5 `led_differed` | `differed` | solid on | **honestly**: with `plain` corrupted the two counters really do differ, so the latch really does close. This is the LED the retracted carry finding rested on |
| LD11 `led_zero` | `1'b0` | dark | correct |
| LD14 `led_one` | `1'b1` | dark | the separate `drive_constant_data` gap, below. Still unfixed |

Nothing is left over, and **none of it needs the clock to be at fault.**
That matters because it is the opposite of the reading the section below
drew. It also means the carry chain is **not** implicated: `led_differed`
closing is fully explained by `plain` being wrong, and says nothing
about `chain`.

### What this does to "It is the clock"

**The clock-distribution diagnosis below is withdrawn as a conclusion,
and kept as a reading.** It was inferred from "a 4-bit counter ticks and
a 26-bit one on the same net does not" and from the five solid LEDs; the
five solid LEDs are now explained without it, and the `diag` observation
is explained the same way if the 26-bit counter's path to its pad went
through a welded join — which is what `diag`'s own placement would have
to be re-measured to say. The rebuffer-enable counts in the table below
(4, 4, 6, 8) are real numbers from `--report` and are **not** evidence of
a fault: nothing has shown that the columns a design needs are not among
the ones it enables.

What is true of the clock either way: `carry_probe`'s clock net, with the
fix in, is a single clock region — along `CLK_HROW_R` at grid row 130
and down one leaf network — and all 54 of its sinks are reached, with
every cross-tile hop one `tileconn.json` states. A design whose
flip-flops span *several* clock regions still has nothing measured about
it, and the oracle for that is still unread: no Vivado bitstream in
`artix7/harness/` has registers in more than one region.


## Two designs produced by this have run on a real part

On 2026-09-24 the milestone design — two slide switches through one
lookup table to one LED — was built by this flow from Verilog, loaded
onto a Digilent Basys 3 (XC7A35T-1CPG236C) by `reticle program`, and
**confirmed working by a person flipping the switches**: LED 0 followed
the exclusive-or of SW0 and SW1 through all four combinations. No vendor
tool took part at any step.

That is one design, of one lookup table and three pins, on one board. It
establishes that the chain from Verilog to configured silicon closes.
**It does not establish that anything larger works**, and the list at the
end of this document of what is untried on a part — a memory, a carry
chain, or an IO standard other than LVCMOS33 — is unchanged by it.

Before the cable, the strongest statement available was a comparison, and
it is still worth having because it is what predicted the result:
decoded back into the database's own feature names, the configuration
this flow puts on the three IO blocks and the two IO-logic tiles is
**identical, feature for feature, to what Vivado put there** in the
working bitstream `prjxray-db` ships for this same board. The routing
between them differs, because two routers chose two different legal
paths; the ends of those paths are the same wires. That comparison is
`tests/fpga_xray.rs::the_io_path_is_the_one_vivado_built`.

One thing the LED settled that no test could: Vivado's bitstream sets
1315 bits that nothing in the database names, and it was an open question
whether some of them were configuration a part needs. For a design of
this shape, they are not.

What is established structurally, checked against a bitstream Vivado
made for the very part in question:

- the container is the one Xilinx UG470 describes: the sync word
  `0xAA995566`, the type 1 and type 2 packets, the register and command
  numbers, the frame address register's fields, 101 words per frame;
- the IDCODE it writes is `0x0362D093`, which `part.json` and the
  reference bitstream agree is the XC7A35T's, and the flow refuses to
  emit if the database's IDCODE and the device file's disagree;
- every frame address it writes is one `part.json` describes, and the
  frame count is 5420 — the 5408 `part.json` states plus two zero pad
  frames after each of the six (bus, half, row) groups, which is what
  Vivado's bitstream carries;
- both CRC check words are right, computed bit by bit in the library and
  again by an independent table-driven implementation in the test;
- Reticle's own reader parses Vivado's file, and parses Reticle's own
  output back to identical frames;
- the packet sequence matches Vivado's register for register, and the
  48 bytes before the sync word are byte-identical.

What is **not** established is that any of it configures anything *on
silicon*. The gaps are named below under *What remains before an LED
could light*.

## And a second, clocked one, which blinks

The same day, `examples/basys3/blink.v` — the board's 100 MHz oscillator
through a `BUFG`, down the global clock column, out along a leaf network
into twenty-six flip-flops, and one LED off the top bit — was built by
this flow, **routed completely** (92 of 92 signals), loaded onto the same
board, and the part answered `DONE` high with no CRC error.

**A person watched that LED blink**, the same day, loaded again from a
fresh build. The design should blink LED 0 at 1.49 Hz, a period of
0.671 s; one period timed by hand with a stopwatch, from one turn-on to
the next, came to about 0.60 s. That is a single press of a stopwatch
button, so it establishes that the clock arrives and the counter counts,
and that the rate is the right one to within what a hand can time: a
wrong counter bit would be off by a factor of two, and nothing else
available here could make a 100 MHz oscillator run 11 % fast. It is not
a measurement of the clock's frequency.

So a clock does travel on silicon the way this flow routes it: from the
pad, through the `BUFG`, down the global clock column and along a leaf
network into flip-flops that toggle.

What *is* checked, and is the reason to expect it to work, is the same
comparison that predicted the first milestone, now over the clock:
decoded back into feature names, the configuration this flow puts on the
clock pin, on its hop into the clock backbone, and on the `BUFGCTRL` is
**identical, feature for feature, to what Vivado put there** for the very
same pin of the very same board. The one clock row and the rebuffers
differ because the two designs drive different halves of the die, and the
differences are enumerated below. That comparison is
`tests/fpga_xray.rs::the_clock_path_is_the_one_vivado_built`.

## A `*_SING` IO tile drives a pin on silicon

**CHECKED, 8 October 2026.** `examples/basys3/io_exercise.v`, extended to all
sixteen LEDs, was loaded and a person held BTND: **all sixteen lit, with no
gap where LD6 used to be.** Ball U14 sits in `LIOB33_SING_X0Y0`, which this
flow could not drive until today, and `*_SING` tiles are the single-IOB tiles
at both ends of every IO bank — so this is a class of pins on every 7-series
part, not one LED.

The structural work behind it is in the commit; what the board adds is the
one thing simulation cannot give, since a bitstream whose bits are placed
from a misread offset decodes perfectly against the same misreading.

### The oracle was in the repository the whole time

Three of the four Vivado reference designs under `artix7/harness/` drive a
ball in a `*_SING` tile, and **`basys3/swbut` drives U14 itself** — Vivado's
own bitstream for this very board has been lighting LD6 all along. Between
the three they cover both die edges, both halves and both directions. Nothing
here had read them for this, and two documents had instead recorded LD6 as
"skipped", which read as if the ball were dead. The board's owner corrected
that; the oracle confirmed them.

### What the database says, and what it does not

The tempting hypothesis — that a `_SING` tile is its non-SING neighbour with
one IOB unpopulated at the same offsets — is **wrong**, and `tilegrid.json`
kills it: `LIOB33` has `words: 4` and `LIOB33_SING` has `words: 2`. Coded
that way, every feature lands two words out.

What the database does supply is an **`alias`** on those windows, naming the
type whose `segbits` describe them, with a `start_offset`. A feature at bit
`c` of the aliased type is at `c − 32·start_offset` here, and one whose bits
then fall outside this tile's own extent is simply not a feature of this
tile — **and that filter picks which half the tile holds, with nothing else
needed.** CHECKED across every half-named feature of
`segbits_{l,r}iob33.db` and `segbits_{l,r}ioi3.db`: of 382, every `_Y0`
feature's bits lie in words 2–3 and every `_Y1` feature's in words 0–1,
without exception.

A correction this forced: an earlier section here said `_Y0` is "the only
half a `_SING` tile has". `arty-a7/pmod` uses `_Y1`, as an **input**.

### It also closed the blind spot

Decoding the Basys 3 harness went from **11 tiles with no segbits file to
zero**. That count is the one this document flagged as a blind spot, because
bits in such tiles are excluded from `unexplained` rather than counted — so a
clean "0 bits unexplained" could coexist with eleven tiles nobody had
checked. Most of that gap was this.

## An ISO 7816 card, brought up and answering

**CHECKED, 8 October 2026.** `examples/basys3/iso7816_probe.v` activated the
board owner's own device and read its answer-to-reset:

```
+VCC
+CLK
+RST
3B 1B 87 05 32 2E 35 2E 31 04 33 00 00 04
```

Fourteen characters, **zero parity errors and zero framing errors**, with
the status line confirming `ETU_DIV = 5208`, `CARD_DIV = 14` and
`RST_HOLD = 400`, and `-OFF` confirming the supply switched back off. A
well-formed T=0 ATR: `TS = 3B` for the direct convention, `T0 = 1B` so TA1
follows with eleven historical bytes, `TA1 = 87`, and "2.5.1" in ASCII among
the historical bytes.

One run established all of this at once, which is worth listing because
each item had been a separate open question an hour earlier:

| | |
|---|---|
| an AQV210 PhotoMOS relay switching the device's 3.3 V supply from a pad | works |
| a `PLLE2_BASE` output at 112 MHz, divided by 14 to **8.000 MHz** | works |
| the reset hold counted in **card clock cycles**, 400 of them | works |
| an etu of 372 card cycles = 5208 system cycles = 21505 baud | works |
| the direct convention, 8E2, over fourteen consecutive characters | works |
| an open-drain line read against an external 1 k pull-up | works |
| the activation and deactivation orders, power/clock/reset and reverse | works |

### The negative run, and why it was worth recording

The attempt before it — with the supply not yet wired — read **zero bytes,
zero parity errors, zero framing errors**. That combination is diagnostic
rather than merely disappointing. A wrong etu, a wrong convention or a wrong
clock frequency would each have produced characters *with* errors, because
the receiver would have found start bits and decoded nonsense. No characters
at all means the line never went low, which puts the fault upstream of
framing entirely. The probe prints raw hex and flags parity instead of
hiding errors precisely so that the two cases cannot be confused.

### One thing the card taught us about the probe

At a 24-etu idle timeout the ATR arrived as two lines: `3B`, then the other
thirteen bytes. The device pauses between TS and T0, as ISO 7816-3 permits —
up to 9600 etu between characters of an answer-to-reset. So the timeout was
too tight and is now 256 etu, which is 12 ms at the default rate: long
enough to hold an ATR together, short enough to end a finished exchange
promptly. The timeout is in etu and not in clocks, so it tracks the card
frequency; a timeout in clocks would behave at 8 MHz and split every answer
at 1 MHz.

## The serial port works, and with it four subsystems at once

**CHECKED, 8 October 2026.** The board's USB-UART bridge carries traffic
both ways: `uart_loop.v` — receive on B18, retransmit on A18 — echoed
`RETICLE-7SERIES` back to the host **byte-identical**, 15 bytes for 15.

Every earlier serial attempt failed, including a bare counter bit driven
onto A18 with no UART in it, and the pin assignment was suspected for it.
**The pins were right all along**; the welded `tileconn` joins were
corrupting the path. The fix in `ad7897e` is what made the port work.

This matters out of proportion to itself: it is the first channel on this
board that a *machine* can read. Every reading before it cost a person's
attention and several were ambiguous because of it.

### What the part then reported about itself

`examples/basys3/selftest.v` exercises four subsystems and prints 32 hex
characters about three times a second. Decoded:

```
EADBEEF0 0003FFC2 0000 0000 A5C3 17 02
   carry      PLL  BRAM  LUT magic  st seq
```

| field | read | means |
|---|---|---|
| carry accumulator | `EADBEEF0` | exactly `0xDEADBEEF * 16` truncated — **CHECKED** |
| block RAM mismatches | `0000` | all 256 words of a `RAMB18E1`: contents, address order, data order — **CHECKED** |
| distributed RAM mismatches | `0000` | all 16 words of four `RAM64X1D` on a `SLICEM` — **CHECKED**, and this is the address permutation `src/fpga/xray/lutram.rs` says it took from nextpnr-xilinx and X-Ray's fuzzer rather than measuring |
| `A5C3` | correct | baud rate, bit order and framing |
| status `17` | bits 0,1,2,4 | carry, block RAM, distributed RAM and **PLL locked** all pass |
| PLL cycles | `0003FFC2` | 262 082 against 262 144 expected: **99.976 %** |
| sequence | increments | the part is running, not repeating one line |

The PLL deficit is 0.024 %, and a PLL built from integer dividers cannot
be off by that — a divisor of four either holds or is out by 25 %. It is a
few cycles lost where the window's level crosses into the PLL's domain at
each end. **The test was wrong, not the PLL**: it demanded exact equality
across a clock-domain crossing. It now allows a tenth of a per cent, which
still refuses every wrong answer it exists to catch, and the reported
field stays the raw count so the margin is always visible.

### A third variant of the constant-driver defect, found by accident

Giving that tolerance its own expression shifted the placement, and the
same design that had just built then refused:

```
error: block RAM `rom$ram_w0_d0`: tying `p0_addr2` to Zero: no free
GND_WIDE path reaches X19Y119/BRAM_FIFO18_ADDRARDADDR2 within two pips
```

So a block RAM address input tied to a constant is reached by a search of
**two pips** for a ground path, and whether one exists depends on where
the block RAM landed. That is placement roulette in a flow that is
supposed to be deterministic, and it is the third variant of one defect:

| a constant reaching | gets |
|---|---|
| a flip-flop's `D` | a real driver (`drive_constant_data`) |
| a distributed RAM's inputs | a real driver |
| a carry cell's operands | a real driver, since the ECP5 round |
| **an output buffer's input** | **nothing**, when this was written — `data_ports` was built from the `Ff`, `LutRam` and `Carry` roles only. A real driver now |
| **a block RAM's address** | **a two-pip search that can fail**, when this was written. A real driver now |

The first three were each added after something broke. The remedy for the
other two is the same one: build the constant rather than hunt for it.

*Changed for the second row, 9 December 2026*: a distributed RAM's
address and data in are **tied** again on this family, from a ground fan
in the tile beside the slice, and its write enable and clock keep their
driver. The driver was one lookup table for the whole design, routed to
every such pin like a signal, and on a full tile of the N64 RDP it took a
flip-flop's only way in and the route never converged. A tie needs no
wire of the tile but its own fan, which the router is kept off; the hunt
this section rejects was a search *after* routing for a fan the router may
have spent. See "A constant routed like a signal".

### Both of them are closed now, and they needed different remedies

**CHECKED, 8 October 2026.** The table above predicts one remedy for both.
It is wrong about that, and finding out why took reading two databases
rather than arguing about cost.

#### The address: the search was never too narrow, and the bits are not read

`GND_WIRE` reaches exactly two wires in an `INT_L` tile.
`segbits_int_l.db` contains two lines with `GND_WIRE` in them —
`INT_L.GFAN0.GND_WIRE` and `INT_L.GFAN1.GND_WIRE` — and every one of the
48 `IMUX_L<n>` has a pip from one of those two fans and from exactly one
of them (`GFAN0` serves `IMUX_L0..3`, `8..11`, `16..19` and so on,
`GFAN1` the rest). So the two-pip path exists for **every** interconnect
input, and a tile offers **two** ground sources for 48 of them while
`GFAN0` and `GFAN1` are ordinary routing wires the router may spend on a
signal. Widening the search would have been fixing the wrong thing: what
fails is contention, not reach.

And the bits in question are bits the block **does not read**. A
`RAMB18E1` addresses its words through the top of `ADDRARDADDR` and
ignores the rest, by the width mode: 18 bits uses `[13:4]`, 9 bits
`[13:3]`, 4 bits `[13:2]`, 2 bits `[13:1]`, 1 bit all fourteen. The
mapper pads the bits below with zeros because
`src/fpga/devices/xc7.dev`'s `addr N` clause says where the word address
starts, and those zeros then arrived at the tie pass as netlist constants
with `TiePolicy::Zero` — which hunts a ground path and **fails a build**
when it cannot find one.

A bit nothing reads has no business failing anything. `unused_address_bit`
in `src/fpga/xray/bram.rs` now recognises them from the cell's own
`READ_WIDTH_*`/`WRITE_WIDTH_*` parameters and gives them
`TiePolicy::Idle`: tied to zero when a fan is free, left at the
interconnect's default when none is. No extra lookup table, no extra
route, and the lottery is gone.

`examples/basys3/ssd1306_console.v` builds. It is a 128x64 SSD1306
emulator with a UART, an SPI receiver and a block RAM — 2001 of 2001
signals routed, 61822 configuration bits, 0 unexplained — and it builds at
**nine placement settings**: `--place-effort` 1, 3, 10 and 20, and effort 3
again with each of `--place-wide-moves`, `--place-hot-start`,
`--place-fixed-cooling 0.9`, `--place-start-window 0` and
`--place-start-acceptance 0.2`. On `097a1d4` the same nine **all fail**,
every one of them on `p0_addr3`, which is the measurement that says this
was a lottery and not one unlucky build.

It needed a second fix to get there, and it is in the same family: with the
address closed, every one of the nine then failed on `tie_p1_we4` instead
— `WEBWE[7:4]`, which a `RAMB18E1` does not use in `TDP` mode, and whose
`FAN_ALT1` the router had taken as a hop so the pin could not be tied at
all. See `tie_policy`.

**Corrected, 9 October 2026: those nine were one placement.** Until
`3c91260`, `reticle fpga --bitstream` for a 7-series part called the placer
with `PlaceOptions::default()` whatever the command line said; only the ECP5
writer read `--place-*`. So the nine builds above were the same placement
nine times, "all nine fail on `097a1d4`" was one failure seen nine times,
and neither says anything about a lottery. The reading is left above
because it is how the gap was found: asking this design for a second
placement gave a byte-identical bitstream.

Measured again with the flags reaching the placer, on `c33b2e7`, the same
nine settings all build — 1997 of 1997 signals routed, 0 bits unexplained —
into **five** distinct bitstreams, not nine:

| settings | bitstream |
|---|---|
| `--place-effort 10` (the default) | `322aa42f` |
| `--place-effort 1` | `83fff04b` |
| `--place-effort 20` | `eb7d5510` |
| effort 3; effort 3 with `--place-fixed-cooling 0.9`; with `--place-start-acceptance 0.2` | `fdc89175` |
| effort 3 with `--place-wide-moves`; with `--place-hot-start`; with `--place-start-window 0` | `9697de6e` |

(The first eight hex digits of each file's MD5.) That three-way and two-way
sameness is NOT EXPLAINED here; it may mean those flags change nothing on
this design at effort 3.

Before `c33b2e7`, effort 3 **did not build**: `p1_din13` could not be tied.
The mapper puts the 1024x8 frame buffer in the 16-bit mode with
`DIBDI = {8'b0, data}`, so bits 8 to 15 are netlist zeros that are written
and never read, and a netlist zero was `TiePolicy::Zero`. It is the address
defect again on the data side, and `unused_data_bit` closes it the same way.
So the lottery was real — the default placement had simply always drawn the
lucky ticket for this design.

#### The pad: nothing absorbs it here, so the constant is built

The other half of the table needs the opposite answer, and an ECP5
settled it by having a mechanism this family has not got.

A `TRELLIS_IO`'s data wire can be tied in the `CIB` tile beside the pad
(`CIB.J<x>MUX = 0` or `= 1`), `TrellisFabric::configure_io` writes it, and
that tie is in every bitstream this flow has put in a Cynthion — six LEDs
lit through it, and the USB device's `R4` held low through it. A 7-series
`OBUF` has no such field: the pin is an ordinary `IMUX` and an unrouted
`IMUX` is whatever the fabric gives it. So here the constant has to be
built, and `techcells::drive_constant_data` now builds it, which is also
what nextpnr's `pack_constants` does and what `ecppack`'s own output for a
Cynthion contains in all 318 of its output pads (see
`docs/fpga-trellis.md`).

That the two families need different answers is now written in the device
files rather than in code: a `bel` line may carry an `absorbs` clause
naming the pin roles whose constant that family's backend applies itself,
and `ecp5.dev`'s `TRELLIS_IO` is the one line in the tree that has one.

#### And a fourth variant, in the ECP5 block RAM, that nobody had looked for

Asking the general question found one more, and it is the worst of the
four because it was wrong on silicon rather than merely fragile:
`src/fpga/devices/ecp5.dev` says `addr 4 pad 4'b0011`, so a `DP16KD` in
18-bit mode **does** read the four bits below its word address — and two
of them were a constant zero that nothing routed, which on that family
reads as a one. `docs/fpga-trellis.md` has it. The same change fixes it,
and `tests/fpga_constants.rs` is what would have caught it.

## A carry chain on the part, and it is right

**CHECKED, 8 October 2026, and this is the first measurement from this
board that rests on an instrument checked before the subject.**
`examples/basys3/carry_where.v` runs a 26-bit `chain + 1` counter against
a 26-bit carry-free counter, holds both at zero until one shared edge
releases them, and latches — in four groups covering every bit — whether
they ever differ. A person at the board read:

| LED | | read |
|---|---|---|
| LD10 | carry-free counter, bit 25 | **blinking ~1.5 Hz** |
| LD14 | carry-chain counter, bit 25 | **blinking, in step with LD10** |
| LD5 LD7 LD8 LD9 | ever differed in bits 0–5, 6–12, 13–18, 19–25 | **all dark** |
| LD11 | a register only ever assigned zero | **dark** — the control |

So the `CARRY4` chain computes plus one across all 26 bits. Bit 25 cannot
move unless every carry below it propagates, and the four latches say the
two counters were never once unequal over the whole 2^26 count. **This is
also the first design containing a carry chain seen working on a part
here**, and so the first silicon confirmation of the `tileconn` join fix.

### Why this design and not `carry_probe.v`

`carry_probe.v` asks "do they differ" with one latch, and over one
afternoon that latch closed for **three** different reasons, each
producing an identical lit LED: a pad that did not follow its net, a
welded routing join corrupting `plain[2]`, and finally the two counters
being released from configuration one clock edge apart. A single bit
cannot distinguish a fault from a bad instrument from a startup artefact.

Three rules came out of that, and they are why this reading is worth
something:

- **Nothing an eye must judge.** An earlier design put 12 Hz on an LED and
  asked whether it was blinking; the honest answer was "lit", and that
  answer was then used as data. The only moving lights here are 1.5 Hz,
  countable by eye; every other claim is a latch that is on or off.
- **A control that fails loudly.** LD11 is a *register* holding zero, not
  a constant — because a pad tied to a constant is itself a defect on
  this family, so a constant control could not tell the instrument apart
  from the fault it exists to exclude.
- **An arm that cannot disarm.** Both counters are released on one edge
  so a ragged release cannot leave them permanently one apart. The first
  attempt walked a single one up a shift register under an enable; it
  walked off the end, `armed` went low for good, both counters froze and
  the latches stayed lit from the brief armed window. On the board that
  read as "nothing blinking, two LEDs on". `arm` now shifts **ones** in
  and saturates.

### What this does and does not establish

It establishes the carry chain, the join fix, flip-flops, the clock and
seven output pads, in one clock region. It does **not** establish
multi-region clocking: all of this design's clock sinks are in one
region, nothing in `artix7/harness/` has registers in more than one, and
so there is no oracle for that case yet. It says nothing about the block
RAM, the distributed RAM or the PLL.

## A carry chain on the part: RETRACTED, and what the retraction found

> **This section's conclusion was wrong, and the way it was wrong is the
> useful part.** It rested on LD4 being lit. LD4 is ball W18, and W18 was
> later found to be one of several LED balls that do not follow their
> net in a larger design — so "the latch closed" and "the pad is stuck
> high" predict the same lit LED, and the reading cannot distinguish
> them. The carry chain may well be fine. See "It is the clock" below,
> which is where the evidence actually leads.
>
> The original text is kept because the mistake is instructive: the
> instrument was never checked. `CLAUDE.md` already records one round of
> this exact error, on a report whose label table was indexed backwards,
> and the lesson did not transfer.

### What was measured, and why it does not support the conclusion

**CHECKED, 8 October 2026.** `examples/basys3/carry_probe.v` runs two
26-bit counters off the board's oscillator. One is written `chain + 1`
and maps onto seven `CARRY4`; the other is written as
`plain <= plain ^ toggle` with `toggle[i] = &plain[i-1:0]` and maps onto
no carry cell at all — `blink.v`'s idiom, kept for exactly this purpose.
Both start at zero and both add one per cycle, so they are equal on every
cycle, and LD4 latches the first cycle they are not.

A person at the board read **LD4 lit**. LD5, which latches "the carry
counter left zero", was **also lit**, so the chain is not frozen: it
moves and it computes something other than plus one.

What the build said about the same bitstream, which is the part worth
sitting with:

- `7 CARRY4`, `200 of 200 signal(s) with a reader routed`
- `5969 configuration bit(s) set`, and on decode **`0 bit(s)
  unexplained, 0 tile(s) with no segbits file`**
- `carry_probe_tb.v` passes: 5000 cycles with the two counters agreeing
  exactly, so the RTL is not at fault

So this is the ECP5 lesson again, on a different family and found the
same way. A design can place, route, produce a bitstream in which every
set bit decodes back through the vendor's own database into the arcs the
router chose, pass its own simulation — and compute the wrong number.
Only the part says so.

**What is not yet established is which carry is wrong.** A chain whose
`COUT` never reaches the next cell's `CIN`, and a chain whose first
`CYINIT` is not the one that `+ 1` needs, both show as one lit LED. The
two are distinguishable: the first makes every fifth bit wrong and the
second makes the whole count wrong by one, and a design that reports the
counter's low byte rather than one bit of it would separate them. That is
the next measurement, not a conclusion to draw from this one.

Note that `97fd6bc` is called *"give a slice's `CARRY4` its pins, its
muxes and its constants"* and `68bc282` adds a config entry for a pin
tied to a constant, including `PRECYINIT.C1` for a carry-in of one. Those
are where to look first, and the fact that they exist is why this needs
measuring rather than assuming.

### And a constant on a pad: the code gap is real, the measurement is not

> **Also retracted as a measurement.** LD0 is ball U16, which read dark
> with a constant here, worked correctly in `sw_led`, and read stuck
> *lit* in `io_exercise` — three behaviours on three designs, so it
> cannot carry a claim. A later re-run put the constant on ball P1 and
> read it dark, which is suggestive and still not proof, because in that
> same run a counter bit that should have flickered was solid.
>
> What survives is the **source** observation, which needs no board:
> `techcells::drive_constant_data` genuinely does not cover an output
> buffer's input, so a pad driven by a constant has its input left
> unrouted. That is a real gap in the code and worth fixing. Whether it
> is what the board showed is unproven.
>
> **Closed on 8 October 2026**: the pass covers an `io` primitive's data
> pin now, and `assign led = 1'b1` reaches the pad from a lookup table.
> The gap was real; what the board showed about it is still unproven, and
> nothing here has been back on a part since.

On the same glance, LD0 — driven by the constant `1'b1` — read **dark**,
beside LD1 driven by `1'b0`, also dark. Both constant-driven pads are
dark whatever the constant is, while every pad driven by a register or a
lookup table behaves: `sw_led`'s exclusive-or followed the switches
through all four combinations on the same afternoon, and
`(por == 4'hF)` lit after fifteen clock edges.

The cause is in the flow and not in the fabric.
`techcells::drive_constant_data` gives a real driver to a constant that
reaches a flip-flop's data pin, a distributed RAM's inputs, or — since
the ECP5 carry round — a carry cell's operands. It does **not** cover an
output buffer's input, so `assign led = 1'b1` leaves the pad's input
unrouted, and an unrouted input reads low on this family and **high** on
an ECP5. The same source defect therefore has opposite symptoms on the
two families, and neither produces a diagnostic.

Rebuilding the identical design on `1f99eb9`, which is where the ECP5
round's carry-operand fix landed, produced a **byte-identical**
bitstream — the pass reports `0 constant lookup table(s) added` — so
neither fault is addressed by it and both stand on current `master`.

### Most IO pads do not follow their logic in a design with many of them

> **RETRACTED as a diagnosis, and the title is wrong.** It is not about
> pads and it is not about how many. All 49 of `io_exercise`'s pads are
> configured correctly, which was measured on 8 October 2026 and is
> below; the fault was 68 welded joins in the routing, which the section
> at the top of this document records and fixes. The readings are kept
> because they are real readings of a real part; the heading and the
> conclusion are not.
>
> **The measurement that killed this theory.** `io_exercise`'s bitstream
> was decoded and every one of the 49 pads was resolved through
> `package_pins.csv` to its `IOB` site, its `LIOB33`/`RIOB33` tile and
> its `_Y0`/`_Y1` half, and the features compared. Every input pad —
> **including every stuck one** — carries exactly
> `IN_ONLY`, `LVCMOS25_LVCMOS33_LVTTL.IN`, `PULLTYPE.NONE` with
> `ILOGIC_Y<n>.ZINV_D` behind it, and every output pad exactly
> `SLEW.SLOW`, `DRIVE.I12_I16`, `PULLTYPE.NONE` with
> `OLOGIC_Y<n>.OMUX.D1`, `OQUSED`, `OSERDES.DATA_RATE_TQ.BUF`. For the
> 32 balls `artix7/harness/basys3/swbut` also drives, that is **feature
> for feature what Vivado put there** — the same comparison
> `the_io_path_is_the_one_vivado_built` makes for three pins, now made
> for thirty-two. Each buffer is also bound to the site its `set_io`
> names, checked instance by instance against `package_pins.csv`.
>
> So the pads were never the problem, and the stuck/working split
> separates on nothing about the IO: it separates on whether that
> signal's route took a welded join.

**CHECKED, 8 October 2026**, with `examples/basys3/io_exercise.v`: fifteen
LEDs each mirroring one switch, five buttons, and the four digits. The
design was simulated first and passes
(`io_exercise_tb.v`: every switch to its own LED with the LD6 gap, all
five buttons, all four digit enables), so what follows is the part's
answer and not the RTL's.

> **The design has since grown a sixteenth LED**, which is why the
> readings below mention fifteen and `sw[6]` with no LED of its own. LD6
> (ball U14) was unreachable then and is not now — see "LD6 was a
> missing feature, not a dead ball" — and `io_exercise.v` now drives
> `led[n]` from `sw[n]` for all sixteen. The readings are left as they
> were taken.

Two readings, all switches down and then all switches up:

| | reads | balls |
|---|---|---|
| `sw[5] sw[7] sw[8] sw[9] sw[10] sw[11] sw[14]` | **correctly** | V15 W13 V2 T3 T2 R3 T1 |
| `sw[0] sw[1] sw[2] sw[3] sw[4] sw[12] sw[13] sw[15]` | **stuck high** | V17 V16 W16 W17 W15 W2 U1 R2 |
| `sw[6]` | not observable — no LED | W14 |
| `btn_d` | **correctly** | U17 |
| `btn_c btn_u btn_l btn_r` | **stuck low** | U18 T18 W19 T17 |
| all fifteen LEDs | **correctly** (all lit under BTND) | — |

The outputs are affected too, and `an` proves it arithmetically rather
than by eye: `an = ~(4'd1 << digit)` can only ever have **one** bit low,
so at most one digit can be enabled at a time — and three digits were lit
with the fourth dark. The decimal point, which is `~count[25]`, did not
blink at all, while BTND worked, so the clock and the flip-flops are
fine and it is that pad that is not following its net.

**The part that makes this a flow defect and not a board fact: V17 and
V16 are in the stuck set, and those same two balls worked correctly in
`sw_led`** — a person flipped them and watched the exclusive-or follow
through all four combinations on the same afternoon. Same balls, same
board, two designs, opposite results. So the pads are reachable and
something about configuring many of them at once is wrong.

What the build claims about the same bitstream, which is again the
uncomfortable part: `22 x IBUF`, `27 x OBUF`, `179 of 179 signal(s) with
a reader routed`, `0 feature(s) missing`, and on decode `0 bit(s)
unexplained, 0 tile(s) with no segbits file`.

One figure that looks like evidence and is not: the report's
`16 io buffer(s)` is the same in a three-pad design as in this
forty-nine-pad one, so it counts something in the database rather than
what was configured. Noted because it cost a wrong conclusion.

Not yet established: whether the split is by IO tile type, by bank, by
which pads share a tile, or by placement order. The cheap next experiment
is the same design cut down to only the eight stuck switches — if they
work in a small design, the fault depends on how many pads are in play.

**Answered, and by none of those.** The split is by whether the net took
a welded join — all four LED nets with a bogus hop are in the stuck set
of eight and none of the seven that worked has one; the top section has
the breakdown. A later board reading also
withdrew the "stuck high inputs" reading itself: the eight LEDs in
question were already lit, so flipping their switches proved nothing
about the *inputs*, and a switch-at-a-time reading found no permutation
— every responding switch lit the LED directly above it.

### LD6 was a missing feature, not a dead ball — and it is done

**DONE, 8 October 2026.** `examples/basys3/io_exercise.v` has sixteen
LEDs and no gap, `led[6]` is ball U14, and what this flow writes in that
ball's tile is feature for feature what Vivado writes there. The rest of
this section is how, and what it cost; the full account of the mechanism
is in `fpga::xray::TileAlias`.

**The wrong reading it replaces.** `blink_carry.rcf`, `blink_carry.v` and
`bram_rom.v` all described LD6 (ball U14) as skipped because it sits in a
`LIOB33_SING` tile this flow's IO tables did not describe. That was
accurate about the flow and read as if the ball were unusable, which it
is not: the board's owner confirms LD6 works and that this was a
programming gap. Those comments now say which it was.

**It was never one LED.** `*_SING` tiles are the single-IOB tiles at
*both* ends of *every* IO bank — twenty of them on an `xc7a50t` die,
four tile types — so this was the top and bottom ball of every bank on
every 7-series part this backend reaches, and U14 was just the one a
person could see.

#### The oracle, read in full

`artix7/harness/basys3/swbut/design.txt` gives U14 as `dout[6]`,
`package_pins.csv` gives it as `IOB_X0Y0` of `LIOB33_SING_X0Y0`, and
`design.json`'s `required_features` show Vivado configuring it with
**exactly the ordinary output recipe** on the `_Y0` half. Two more of
the harness designs drive such a ball, which between them cover the
other edge of the die, the other half and the other direction:

| design | tile | what Vivado sets |
|---|---|---|
| `basys3/swbut` | `LIOB33_SING_X0Y0` | `IOB_Y0.IN_TERM.NONE`, `IOB_Y0.…SLEW.SLOW`, `IOB_Y0.LVCMOS33_LVTTL.DRIVE.I12_I16`, `IOB_Y0.PULLTYPE.NONE` |
| `basys3/swbut` | `LIOI3_SING_X0Y0` | `IDELAY_Y0.IDELAY_TYPE_FIXED`, `ILOGIC_Y0.IDELMUXE3.P1`, `ILOGIC_Y0.IFF.SRTYPE.ASYNC`, `ILOGIC_Y0.ISERDES.MODE.MASTER`, `ILOGIC_Y0.ISERDES.NUM_CE.N1`, `OLOGIC_Y0.OMUX.D1`, `OLOGIC_Y0.OQUSED`, `OLOGIC_Y0.OSERDES.DATA_RATE_TQ.BUF` |
| `arty-a7/swbut` | `RIOB33_SING_X43Y50` | the same four, on `IOB_Y0` |
| `arty-a7/swbut` | `RIOI3_SING_X43Y50` | the same eight, on `_Y0` |
| `arty-a7/pmod` | `LIOB33_SING_X0Y99` | `IOB_Y1.IN_TERM.NONE`, `IOB_Y1.…IN_ONLY`, `IOB_Y1.…SLEW.FAST`, `IOB_Y1.LVCMOS25_LVCMOS33_LVTTL.IN`, `IOB_Y1.PULLTYPE.NONE` — an **input**, on the `_Y1` half |
| `arty-a7/pmod` | `LIOI3_SING_X0Y99` | `IDELAY_Y1.IDELAY_TYPE_FIXED`, `ILOGIC_Y1.IDELMUXE3.P1`, `ILOGIC_Y1.IFF.SRTYPE.ASYNC`, `ILOGIC_Y1.ISERDES.MODE.MASTER`, `ILOGIC_Y1.ISERDES.NUM_CE.N1`, `ILOGIC_Y1.ZINV_D` |

So the feature *names* are the ordinary ones and the half is `_Y0` at the
bottom of a bank and `_Y1` at the top. That much was already quoted here
before any of it was built; the first version of this section said
`_Y0` was "the only half a `_SING` tile has", which the `arty-a7/pmod`
row above disproves.

#### The hypothesis that was half wrong, and what replaced it

The obvious guess was that a `_SING` tile is its non-`SING` neighbour
with one IOB unpopulated, so the neighbour's `segbits` would apply at
the `_SING` tile's own frame address. **Wrong about the shape**, and
`tilegrid.json` says so: a `LIOB33` window is `words: 4` and a
`LIOB33_SING` window is `words: 2`. Had that guess been coded, every
feature would have landed two words out.

What `tilegrid.json` has instead is an `alias` member on those tiles'
bit windows, which nothing here read:

```json
"LIOB33_SING_X0Y0": { "bits": { "CLB_IO_CLK": {
  "baseaddr": "0x00400000", "frames": 42, "offset": 0, "words": 2,
  "alias": { "type": "LIOB33", "start_offset": 2,
             "sites": { "IOB33_Y0": "IOB33_Y0" } } } } }
```

`type` names the tile type whose `segbits` describe these bits and
`start_offset` the word of *that* type's bitmap where this tile's own
words begin. So a feature of the aliased type at bit offset `c` is at
`c - 32 * start_offset` here, and a feature whose bits then fall outside
this tile's own `32 * words` is not a feature of this tile at all.

**That filter is what picks the half, and it needs nothing else.
CHECKED** over the whole of `segbits_liob33.db`, `segbits_riob33.db`,
`segbits_lioi3.db` and `segbits_rioi3.db`: of 382 half-named features,
every `_Y0` one's bits lie in words 2..3 and every `_Y1` one's in words
0..1, with no exceptions. A tile with `start_offset` 2 therefore keeps
exactly the `_Y0` half and one with `start_offset` 0 exactly the `_Y1`
half — which is the table above, derived rather than transcribed.

The `alias`'s `sites` member says the same thing a second way for the
`IOB` tiles (the top tile's lone site is aliased `IOB33_Y0` →
`IOB33_Y1`) and is **empty for `LIOI3_SING` and `RIOI3_SING`**, although
Vivado still names the top tile's features `ILOGIC_Y1`. So it is not
read: the bit window is the rule, and `sites` agrees with it wherever it
says anything.

#### Two things that had to come apart

- **Two `_SING` tiles of one type are two tile types here.** The two
  halves' bits are not at the same offsets within the tile — after the
  shift `IOB_Y0.…SLEW.SLOW` lands at bits 41..47 and `IOB_Y1`'s at
  16..22 — so one `arch::TileType` cannot describe both. Each alias
  offset gets its own (`LIOB33_SING_W2`, `LIOB33_SING_W0`), and a
  `tileconn.json` join that names the far end's *database* type is
  declared once per variant, of which at most one resolves because a
  tile is of exactly one type.
- **The wires are numbered 0 in both.** `ppips_lioi3_sing.db` and
  `tileconn.json`'s `LIOB33_SING`/`LIOI3_SING` pairs name `IOB_IBUF0`,
  `IOB_O0`, `IOI_OLOGIC0_D1` and nothing with a 1 in it. So a tile whose
  features are `IOB_Y1.…` still has its buffer on `IOB_IBUF0`, and
  `sites::bel_pins` must not take the wire index from the feature
  prefix the way the two-IOB tiles do. `sites::pass_throughs` offers
  *both* halves' features on the one wire pair and lets the tile's own
  (already filtered) feature set keep the one it has.

#### An `ODDR` into a buffer's enable (2026-11-27): refused, not built

The SDRAM controller wanted its data bus's enable from an `ODDR`, as its
data comes, and got "no path exists from the driver of `g[0].t` to
`dq$io0.T[0]`: the architecture has no wire joining them" after placing.
**What the fabric offers**, read from the database: every `OLOGIC` has a
three-state path beside its data path, `IOI_OLOGIC<n>_T1 → <side>_OLOGIC<n>_TQ`
(a pseudo pip through the site, `tile_type_RIOI3.json`) and
`<side>_OLOGIC<n>_TQ → <side>_T<n>` to the pad's `T`, in a `_SING` tile too;
`OSERDES.DATA_RATE_TQ.DDR` among the `OLOGIC`'s features is that path's
register in DDR mode. So the part can do it. **What this flow builds**: an
`ODDR` is a bel on the data path alone (`xray::iologic`, pin `q` on `OQ`),
whose output reaches the pad's data and nothing else, so an `ODDR` on the
enable has no site that joins it to the pad. Building it means a second
register on the same `OLOGIC` site, sharing its clock and reset with the
data path's `ODDR`, and features for the three-state register that no
Vivado bitstream here has measured (`oserdes_tristate` measured an
`OSERDESE2`'s, not an `ODDR`'s). Not done; the flow now says so while
mapping, before placing, naming the port, the ball and the `ODDR`
(`an_oddr_on_a_three_state_enable_is_refused_with_its_ball`).

#### An `ODDR` on a `_SING` pad (2026-11-27)

The SDRAM controller found that an `ODDR` on `F4` or `L6` (bank 35's
`IO_0` and `IO_25` on the FGG484, `E6` on the FTG256) did not route, as a
plain output as much as a three-state one. Two causes, one after the other;
the first is fixed and the second, once refused, is now measured (below):

- **The register was placed in another tile.** `xray::iologic` declares a
  tile type's two `OLOGIC` halves, and a `_SING` tile's both on its one set
  of wires. With two sites whose `OQ` reached the pad, the pad did not
  decide the `ODDR`'s site (`place::follow_fixed_ends` takes only a single
  answer), and it went to `RIOI3_X57Y145`, where no wire joins it to the
  pad: "no path exists from the driver of `q` to `q$io0.I[0]`". The half
  whose features the tile does not have is now left out, as the delay's
  already was (`parse::bels_of`), and the pad places the register.
- **Then its clock had no way in.** A `_SING` tile's clock wires are
  `IOI_SING_LEAF_GCLK<n>`, `IOI_SING_RCLK_FORIO<n>` and `IOI_SING_IOCLK<n>`
  (`tile_type_RIOI3_SING.json`), and its alias's `segbits` name the pips
  into `IOI_OCLK_<h>` from `IOI_LEAF_GCLK<n>` and so on, so the pips the
  tile has have no bits under its own names and are no pips here.

*Tried, routed, and not kept:* renaming the alias's clock pips into the
`_SING` tile's wires (`single_io_clock_pip`, in the commit that placed the
register): the half the window keeps is `h` (`start_offset` 2 keeps
`IOI_OCLK_0.*`, bits `28_83` and up; 0 keeps `IOI_OCLK_1.*`, `28_39` and up),
its wires become the tile's `_0`, the clock row's names gain their `SING_`,
and the interconnect's `IOI_IMUX31_<1-h>` is the tile's `IOI_IMUX31_0`. Both
balls then built with a global and a fabric clock, and every bit decoded.
Two reasons it went: **it is a reading of the names, not a measurement** —
the window rule is checked (above), but that `IOI_SING_LEAF_GCLK<n>` is
`IOI_LEAF_GCLK<n>` under another name with the same mux bits is not; no
Vivado bitstream with a clock into a `_SING` tile's `OLOGIC` has been read
here, there is no Vivado on this machine to make one, and the decode read
the pips back through the same renaming, so it said only that the bits were
the ones chosen. And **the extra pips moved five of the probes**
`tests/fpga_xray_placed.rs` holds to Vivado's own bitstreams of the same
placement (`fifo18e1`, `fifo36e1`, `mmcme2_adv`, `ram128x1d`, `ramb18e1`, on
the FTG256), none of which touches a `_SING` tile: a graph with more pips
places and routes differently, and that fixture can only be made again with
Vivado. So an IO register on such a ball was refused instead, before placing
— until there was a Vivado to make the bitstream.

*Now measured (2026-12-01, 2026-12-07).* A Vivado 2026.1 install on this
machine built an `IDDR`, `IDDR_2CLK`, `ODDR` and a single-site
`ISERDESE2`/`OSERDESE2` on each of bank 35's two `_SING` pads
(`testdata/fpga/vivado/iologic/sing_*`), clocked from a `BUFG`. **The renaming
above was not resurrected.** Instead `xray::sites::single_clock_bridges` adds
the metal as *zero-bit* hops, so nothing new decodes and the `placed` fixture
does not move: the bit-bearing pip the alias carries stays on its two-pad name
(`IOI_LEAF_GCLK<m>`, `IOI_ILOGIC1_CLK`, …) and a free hop joins it to the wire
the `_SING` site is reached on (`IOI_SING_LEAF_GCLK<m>`, the index-`0` site
pin). Every bit of each design decodes with nothing unexplained and matches
Vivado's bitstream feature for feature (`tests/fpga_xray_ioreg.rs`); the clock
is compared as a leaf clock, not by track. A serialiser adds three such hops
over an `IDDR`/`ODDR` — its `CLKDIV` and `OCLK` (`single_clock_bridges`,
measured on `sing_{iserdes,oserdes}_*`). The refusal
`xray::check_single_pad_registers` kept is now narrowed to a serialiser **too
wide for one site**: a width-10/14 `ISERDESE2`/`OSERDESE2` needs a master and a
slave in a tile's two sites, and a `_SING` tile has one. Vivado will not keep
the pad there for such a pair either — asked to place a width-10 master on
`E6`, it moved the master to a two-pad tile and left the pad unconstrained
(`NSTD-1`, `UCIO-1`) — so no bitstream of one exists to measure, and this flow
refuses it before placing (`tests/fpga_xray_io_gaps.rs`). A plain input or
output builds as before. **A register clocked straight off the fabric rather
than a global buffer** (the `IOI_IMUX31` path a two-pad tile uses) is still not
built on a `_SING` pad: no Vivado bitstream here has measured it.

#### What was measured, and what was not

- **CHECKED.** `every_single_io_tile_vivado_drove_decodes_to_exactly_what_it_needed`
  decodes all three harness bitstreams and asserts the features in every
  `_SING` tile are exactly the ones that design's `required_features`
  names — six in `basys3/swbut`, six in `arty-a7/swbut`, four in
  `arty-a7/pmod`, with the rest dropped because their `segbits` line has
  no bit that must be one and so can never be decoded.
- **CHECKED.** `the_single_io_tile_this_flow_now_drives_is_configured_as_vivado_configures_it`
  builds a one-pin design driving U14 and compares it with the Basys 3
  harness, feature for feature, on both `LIOB33_SING_X0Y0` and
  `LIOI3_SING_X0Y0` — and does it **three times**, with two different
  companion switches and two region sizes, because a result from one
  build is a property of that build (see "retracted" above). The three
  routes differ (32, 34 and 32 bits over 15, 13 and 15 tiles) and the
  tile's features do not.
- **CHECKED.** Decoding the Basys 3 harness used to report `11 tile(s)
  with no segbits file`; it now reports **0**. Those bits were excluded
  from the `unexplained` count rather than added to it, which this
  document already called a blind spot in the strongest check here. It
  is one tile type's worth smaller.
- **NOT established.** A `_SING` tile used as a bottom-half **input** or
  a top-half **output**. No harness drives either, so both rest on the
  shift alone — which is measured four ways and is the same arithmetic —
  and neither has been seen.
- **NOT established.** Anything on silicon. The 20 `_SING` tiles of an
  `xc7a50t` include 14 whose ball this package does not bond at all; of
  the two `cpg236` bonds, only U14 has been built for.
- **Nothing here is a transceiver or an `XADC` ball.** `GTP_COMMON`,
  `GTP_CHANNEL_*` and `MONITOR_BOT` have no `segbits` and no alias, and
  a design constraining a port to one of their balls now gets a
  diagnostic naming the ball, the site, the tile and the tile type
  instead of a bare "maps to no usable site". (`MONITOR_BOT` has features
  of this flow's own since, the XADC's — *The XADC* below — and its two
  analogue balls are still refused, now because no feature names their
  pad sites.)

### It is the clock: flip-flops outside some set of columns never tick

> **WITHDRAWN as a conclusion, 8 October 2026, by the section at the top
> of this document.** Every reading quoted below is explained by a
> routing-graph defect that welded two rows of interconnect together, and
> that defect has been measured and fixed. The text is kept because the
> reasoning is sound given what was known: it is what you conclude when
> five LEDs on five different nets all read one, and it was wrong only
> because an undriven wire reads one too.

**This is where the evidence points, and it explains every reading above
including the two retracted ones.**

The decisive observation was already in `diag` and was misread as a
success: its **4-bit** `por` counter reached 15 and held, while its
**26-bit** counter sat frozen. Both are clocked by the same net off the
same `BUFG`. So the clock reaches some flip-flops and not others, and
whether a given register ticks depends on where it was placed.

Then `carry_probe.v` was re-run with every output moved onto balls that
had been *watched changing state*. Expected: LD5 dark, LD7 lit, LD8 and
LD9 blinking, LD10 flickering, LD11 dark, LD14 lit. Read: **LD5, LD7,
LD8, LD9, LD10 all solid on; LD11 and LD14 dark.** That is not a pattern
of random pads — it is exactly a frozen counter, with `plain[22]`,
`plain[25]`, `chain[25]`, `differed` and `moved` all stuck at one and
`1'b0` correctly dark. The same signal `plain[22]` flickered correctly
when an earlier constraint file put it on ball V14, and is solid on W3
here: identical RTL, different placement.

What `--report` says about the same designs, on the same part:

| design | clock pins | `global clock rebuffer enable bit(s) over the column` | behaves? |
|---|---|---|---|
| `blink` | 26 | 4 | **yes**, watched 2026-09-24 |
| `carry_probe` with `carry_probe.rcf` | 54 | 4 | no |
| `carry_probe` with `carry_probe_trusted.rcf` | 54 | 6 | no |
| `io_exercise` | 36 | 8 | partly |

Two constraint files over one unchanged design give **4 enable bits and
6**, so the count tracks placement; and `carry_probe` asks 54 flip-flops
to run off the same number of enabled columns that sufficed for `blink`'s
26. A design that happens to fit inside the enabled columns works, which
is why the two designs that were ever watched working are the two
smallest, and why every larger one has looked like scattered dead pads.

The question to answer is whether this flow enables the global clock in
every clock column and clock region holding a clocked flip-flop, and the
method is the one that has found everything else here: read what Vivado
writes, in full, for a design whose registers span several clock regions,
and check ours feature by feature.

**Everything on this board is unmeasurable until that is settled.** A
counter that cannot be trusted to count cannot report on a carry chain, a
block RAM, a PLL or a pad.

### A PLL works on the part, and its own two tiles do not decode

**CHECKED, 8 October 2026, both halves.**

The working half: `examples/basys3/selftest.v` asks for 25 MHz by frequency
and reports, from the part, `locked` high and **262 081 PLL cycles against
262 144 expected** over a window of 2^20 oscillator cycles — 99.976 %, a
deficit of a few cycles lost where the window's level crosses into the
PLL's domain, not a frequency error. A `PLLE2_BASE` from this flow locks
and runs at the ratio it was asked for. The flow's own note said *"no PLL
from this flow has run on a part"*; that is no longer true and the note
now says what was measured instead.

The exactness is better than it needs to be. Asked for 8 MHz from the
board's 100 MHz, the solver answers **+0.0 ppm** — vco 800 MHz,
`DIVCLK_DIVIDE=1 CLKFBOUT_MULT=8 CLKOUT0_DIVIDE=100` — and a PLL output
routes straight to a pad (`OBUF`), so a generated clock can leave the part.

The other half: **a design with a PLL has two tiles with no segbits file**,
and the same design with the PLL removed has none. So the PLL's own CMT
tiles cannot be decoded back through the database, and "every bit decodes"
goes quiet exactly there — 166 PLL register bits are written and not
checkable. They are evidently *right*, since the part locks and counts
correctly, but they are not *verified*, and on this project that is a
different claim.

So a design needing an exact frequency pays two undecodable tiles for it.
Where a ratio will do, a fabric divider costs nothing and stays fully
decodable: 100/12 is 8.333 MHz, and anything deriving its own timing by
counting the clock — a smart card's etu is `F/D` cycles of the terminal's
clock — tracks it with no error at all.

### RETRACTED: there are no "bad balls" — and what the count really means

> **This section claimed six Pmod balls could not be used bidirectionally,
> and it was wrong.** The board's owner pushed back, correctly: a
> factory-tested Basys 3 has no bad balls, and Digilent's documentation says
> all eight JA signals are bidirectional by design. The error was mine, the
> phrase "bad balls" was indefensible, and worse, I used the table to tell
> the owner which pins to avoid. That advice had no basis.

**What the measurement actually was.** Building `pmod_bidir.v` once per
ball and reading the decode line, six balls reported `1 tile with no
segbits file`. I recorded that as a property of the ball. It is not:

| ball | LEDs U16/E19 | LEDs V19/W18 | LEDs U15/V14 |
|---|---|---|---|
| J1 | 0 | 0 | 0 |
| **L2** | **1** | **0** | **1** |
| **K2** | **1** | **0** | **1** |
| H2 | 0 | 0 | 0 |

**Same ball, same design, different LED pins, different answer.** Moving
two unrelated pins moves the result, so what varies is the *route*, not the
ball. One build each was never enough to claim a property, and the tile
types say the same: all eight JA balls are `RIOB33`, and `RIOI3_X43Y89`
(reported) and `RIOI3_X43Y95` (clean) are the same type.

**What the count does mean**, which is worth knowing and is not nothing.
`Decoded::tiles_without_a_segbits_file` is, in its own words, "of those
[tiles holding at least one set bit], how many have no `segbits` file at
all, so nothing their bits say could have been named". So the flow sets
bits in a tile whose contents cannot be checked — **and `unexplained` reads
zero alongside it**, so those bits are excluded from the unexplained count
rather than counted in it. That is a blind spot in this project's strongest
check, and it is not reported as one. Making those bits count as
unexplained, or refusing them, is the fix; the number is a symptom.

**Why most types have no segbits, and why that is normal.** Of 112 tile
types on this die only **56** have a segbits file. The 70 without are
mostly tiles with nothing to configure — `NULL` (2491), `VBRK` (1400),
`INT_FEEDTHRU_1/2` (1125), `INT_INTERFACE_L/R` (850), the `TERM` tiles,
`VFRAME`. `IO_INT_INTERFACE_L/R` (250 tiles) is exactly what an IO route
crosses. So "no segbits file" is the ordinary state for an interface tile
and says nothing by itself; it only matters when bits are *set* there.

### LD6 was a flow gap too, and it is closed

**The reading this replaces, kept because the path to the answer is the
useful part.** Ball `U14` sits in a `LIOB33_SING` (this once said
`RIOB33_SING`, which was wrong about the edge), and the database ships
segbits for `liob33`, `riob33`, `lioi3`, `rioi3` and the `tbyte`
variants but for **no `_SING` variant at all**. The conclusion drawn
from that was that the single-IOB tiles at the ends of each bank are
simply unsupported, and the to-do was to reverse-engineer them.

**That was the wrong conclusion from a true observation.** There is no
`segbits_liob33_sing.db`, but `tilegrid.json` carries an `alias` on
those tiles' bit windows that says which type's `segbits` do describe
them and at what word offset — so nothing needed reverse-engineering,
only reading. See "LD6 was a missing feature, not a dead ball" above for
the mechanism and for what Vivado's own bitstreams say about it.

### A PLL works on the part, and its own two tiles do not decode

**CHECKED, 8 October 2026, both halves.**

The working half: `examples/basys3/selftest.v` asks for 25 MHz by frequency
and reports, from the part, `locked` high and **262 081 PLL cycles against
262 144 expected** over a window of 2^20 oscillator cycles — 99.976 %, a
deficit of a few cycles lost where the window's level crosses into the
PLL's domain, not a frequency error. A `PLLE2_BASE` from this flow locks
and runs at the ratio it was asked for. The flow's own note said *"no PLL
from this flow has run on a part"*; that is no longer true and the note
now says what was measured instead.

The exactness is better than it needs to be. Asked for 8 MHz from the
board's 100 MHz, the solver answers **+0.0 ppm** — vco 800 MHz,
`DIVCLK_DIVIDE=1 CLKFBOUT_MULT=8 CLKOUT0_DIVIDE=100` — and a PLL output
routes straight to a pad (`OBUF`), so a generated clock can leave the part.

The other half: **a design with a PLL has two tiles with no segbits file**,
and the same design with the PLL removed has none. So the PLL's own CMT
tiles cannot be decoded back through the database, and "every bit decodes"
goes quiet exactly there — 166 PLL register bits are written and not
checkable. They are evidently *right*, since the part locks and counts
correctly, but they are not *verified*, and on this project that is a
different claim.

So a design needing an exact frequency pays two undecodable tiles for it.
Where a ratio will do, a fabric divider costs nothing and stays fully
decodable: 100/12 is 8.333 MHz, and anything deriving its own timing by
counting the clock — a smart card's etu is `F/D` cycles of the terminal's
clock — tracks it with no error at all.

### A global clock with no buffer driving it, found by an A/B pair on the card

**CHECKED, 9 October 2026, and this is the cleanest A/B this project has
had.** Two bitstreams of `examples/basys3/iso7816_terminal.v` built
twenty-six lines of logic apart — a gate on when a monitor instance
reports, a 20-bit counter and a comparison; no new IO, no new pins, the
same constraints file — behave differently on the part, back to back, same
card, same wiring, in the order broken/works/works:

```
works.bit    ATR reads 3B1B8705322E352E310433000004, twice, clean
broken.bit   ATR reads !FC>30!FC00!FC00!FC>FF3C!C080>E03C>BC!FC>603C!7C!C00000!FC>3000000000
```

So the card is fine and the bitstream is wrong. Both decode with **0 bits
unexplained** and both have the same single tile with no segbits file
(`MONITOR_BOT_X46Y79`), so "every bit decodes" says nothing about this —
which is the point.

**The pad was not it.** `RIOB33_X43Y85` and `RIOI3_X43Y85` — ball `J3`,
the card contact — decode to **identical** feature sets in the two
images, as does `INT_R_X43Y85` beside them. A parallel round had wondered
whether the `IOB_Y0`/`IOB_Y1` half rule is inverted on a right-edge
`RIOB33`, so that `J3`'s bits land on the neighbouring ball; it is not,
and it cannot be: `tilegrid.json` gives `RIOB33_X43Y85` the sites
`IOB_X1Y85` (`IOB33S`) and `IOB_X1Y86` (`IOB33M`), `J3` is the higher one,
and **all 120** two-site `IOB33` tiles on this die have an even higher
site `Y`, so "the higher site is `IOB_Y0`" and "`site_y % 2 == 0` is
`IOB_Y0`" are the same rule here. There is no tile where the two could
disagree. (The `_SING` tiles are a different question and are already
written down above.)

**It is the clock, and the whole of it.** Restricted to tiles outside
`CLB*`, `INT_*` and `VBRK` — a different placement rewrites those
wholesale, 44 170 features against 47 157 over 1165 tiles — the entire
difference is the clock network, 87 lines of it. The working image:

```
CLK_BUFG_BOT_R_X60Y48  BUFGCTRL.BUFGCTRL_X0Y12.IN_USE
                       BUFGCTRL.BUFGCTRL_X0Y12.IS_IGNORE1_INVERTED
                       BUFGCTRL.BUFGCTRL_X0Y12.ZINV_CE0
                       BUFGCTRL.BUFGCTRL_X0Y12.ZINV_S0
                       CLK_BUFG_BUFGCTRL12_I0.CLK_BUFG_BOT_R_CK_MUXED24
                       CLK_BUFG_CK_GCLK12.CLK_BUFG_BUFGCTRL12_O
```

one clock, one buffer, configured, its input routed and its output on
`GCLK12`. The garbling one has the same six for `BUFGCTRL_X0Y8` and
`GCLK8` — **and a second global clock**, whose only configuration
anywhere is one feature, the only feature in its tile:

```
CLK_BUFG_TOP_R_X60Y53  CLK_BUFG_CK_GCLK28.CLK_BUFG_BUFGCTRL12_O
```

`GCLK28` taken from the output of a `BUFGCTRL` with no `IN_USE`, no
polarity bits and nothing routed to its input — and then enabled the
length of the buffer column (`GCLK28_ENABLE_ABOVE`/`_BELOW` at Y13, Y65,
Y90, Y117), rebuffered across the middle, made `CK_GCLK28_ACTIVE` in the
top clock row, muxed onto `CLK_HROW_CK_MUX_OUT_R10` and given two more
`BUFHCE`s and a set of `HCLK` leaf enables. A `BUFGCTRL` that is not in
use passes nothing, so that clock carries nothing and every flip-flop on
it never ticks. Nothing in the image is unexplained; the bits that would
say the buffer is on are **absent**.

The same image also has `CLK_HROW_CK_MUX_OUT_R1.CLK_HROW_CK_INT_0_0` —
a clock steered into the horizontal network straight off interconnect —
which is the same story from the other end.

#### Why: `ppips` calls a `BUFGCTRL` a wire, and it is not

`ppips_clk_bufg_top_r.db` and its `_bot_` twin each contain sixteen lines
of the form

```
CLK_BUFG_TOP_R.CLK_BUFG_BUFGCTRL0_O.CLK_BUFG_BUFGCTRL0_I0 always
```

thirty-two over the die: a free, unconditional, bit-less hop from each
buffer's input straight to its output. Everything *else* on that path
costs bits — `segbits_clk_bufg_*.db` has 160 pips into
`BUFGCTRL<n>_I0`/`_I1` and 16 from `BUFGCTRL<n>_O` onto `CK_GCLK<n>` in
each tile — so the router paid for getting to the buffer and for leaving
it, and nothing at all for the buffer.

**This is the `CEUSEDMUX`/`SRUSEDMUX` mistake again, one tile type over,
and the fix was already written for the tile next door.**
`src/fpga/xray/sites.rs`'s `horizontal_clock_buffers` says it in as many
words about `BUFHCE`: "`ppips_clk_hrow_bot_r.db` records
`CLK_HROW_CK_HCLK_OUT_L0.CLK_HROW_CK_MUX_OUT_L0 always`, which is the
buffer seen as metal; it is not free, and `IN_USE` is what turns it on."
The `BUFHCE`s were charged and the `BUFGCTRL`s were not, and `pass_throughs`
simply had no branch for `CLK_BUFG_BOT_R`/`CLK_BUFG_TOP_R`.
`global_clock_buffers` is that branch: the hop now costs the four features
`extra_bels` already puts on a placed `BUFG`.

It also explains why one of the pair worked. The working image's placer
had put its single `BUFG` on `BUFGCTRL_X0Y12`, which is **the very bel the
router walked through**, so the four features were written by the placed
cell and the free hop was harmless. The garbling image's buffer was on
`X0Y8` and its second clock walked through `X0Y28`, which nothing had
placed. One of the two was correct by coincidence of placement and
routing agreeing, which is exactly what makes a defect look like a
lottery.

#### What is checked, and what is not

`Decoded::clocks_without_a_driver` reads this off a finished bitstream:
for every `GCLK<n>` an image distributes, some `CLK_BUFG_*` tile must both
drive it from a `BUFGCTRL<m>` output and say that buffer is `IN_USE`. It
reports **one line for `broken.bit` and none for `works.bit`**, naming the
tile, the clock and the missing feature. `blink.v` as this flow builds it
and Vivado's own `basys3/swbut` harness are both clean, and the vendor's
being clean is what says the check describes the fabric rather than this
flow's habits
(`every_global_clock_a_bitstream_distributes_has_a_buffer_driving_it`).

What is **not** established: that the fix makes the garbling design read
the ATR. Those two files are build output from a worktree this round
cannot rebuild — the design is being changed by another round — so what is
measured here is the cause, not the cure. The cure needs that source
rebuilt on this branch and the ATR read again. Also unchecked: a
`BUFGCTRL` in use whose input mux selects nothing, a `BUFHCE` in use with
no clock reaching it, and a clock distributed correctly to the wrong
flip-flops. And nothing here has measured what a switched-off `BUFGCTRL`
puts on its output; that it passes nothing is the data sheet's statement
and the reason the four bits exist.

### What is now known about this part, in order of confidence

| | |
|---|---|
| lookup tables and LVCMOS33 pads | CHECKED twice, by two designs and two people's glances |
| the 100 MHz oscillator, `BUFG` and the clock tree | CHECKED: a 4-bit counter reaches 15 and stays there, and a 26-bit carry-free counter blinks |
| flip-flops | CHECKED, by the same two counters |
| a `CARRY4` chain | **CHECKED CORRECT** — `carry_where.v`, all 26 bits, with a control |
| a pad tied to a constant | **UNKNOWN** on the board. The gap in `drive_constant_data` is real in the source and needs no board to see |
| the global clock reaching every flip-flop | **UNKNOWN.** Called "CHECKED WRONG" on the strength of five solid LEDs and one frozen counter; the five LEDs turned out to be welded joins (top section) and the frozen counter is explained the same way. Nothing has been shown wrong about the clock itself |
| `RAMB18E1`, `RAM64X1D`, `PLLE2_BASE` | the part accepts the bitstreams with `DONE` high, which means CRC passed and nothing more. Not run. |
| the board's serial port | UNRESOLVED. Nothing this flow drives onto A18 has reached the host, including a bare counter bit with no UART in it, so the pin assignment in `examples/soc/board/basys3.rcf` is in doubt and `examples/basys3/selftest.v` cannot yet report. |

All seven designs in `examples/basys3/` were loaded on 8 October 2026 and
every one brought `DONE` high with no CRC error. That is worth exactly
what it says and no more: the part accepted the image. Two of them have
since been shown to compute the wrong thing.

## Getting the database

It is [`f4pga/prjxray-db`](https://github.com/f4pga/prjxray-db), Project
X-Ray's chip database, **CC0-1.0 — public domain**. It is not in this
repository and must not be. The whole repository is large; the part of it
the manifest names is what is needed for the Artix-7: the XC7A35T's fabric
and two of its packages, the Basys 3's CPG236 and the ChipWhisperer-Husky's
FTG256, and the XC7A100T's fabric with its FTG256 (the Husky Plus's) and
FGG484 packages.

**The command line fetches it by itself.** The first `reticle fpga
--bitstream` that needs it downloads that part into the per-user cache,
`$XDG_CACHE_HOME/reticle/prjxray-db/<commit>` (`~/.cache/reticle/...`
without `XDG_CACHE_HOME`), and every later run finds it there. To fetch
ahead of time, before going offline, or for the tests:

```sh
reticle fetch prjxray-db
```

The copy is pinned to one commit, `0a0adde`, and each file is checked
against a SHA-256 digest recorded from a checkout of that commit and
built into the binary (`src/bin/reticle/prjxray-db.manifest`). Upstream
moving on changes nothing here, and a file that does not match is refused
with nothing installed. The download is done by the system's `curl`,
over HTTPS only. When the manifest gains a file — the FTG256 package was
added after the first caches were filled — a cached copy lacking it is
completed by the next run that looks for the database, with only the
missing files fetched; a copy named by `RETICLE_CHIPDB` or `--chipdb` is
left alone.

**The library still never fetches anything.** It is sans-I/O: the
database reaches it through a `FileProvider` the caller supplies, rooted
wherever the caller says. Fetching is the command line's job, in
`src/bin/reticle/datadir.rs`.

A copy made by hand works just as well, and is what `RETICLE_CHIPDB` or
`--chipdb <dir>` is for:

```sh
git clone --filter=blob:none --no-checkout --depth 1 \
    https://github.com/f4pga/prjxray-db.git
cd prjxray-db
git sparse-checkout set --no-cone \
    '/artix7/*.db' '/artix7/*.csv' '/artix7/tile_type_*.json' \
    '/artix7/xc7a35tcpg236-1/' '/artix7/xc7a35tftg256-1/' \
    '/artix7/xc7a100tftg256-1/' '/artix7/xc7a100tfgg484-1/' \
    '/artix7/xc7a100t/' '/artix7/xc7a200tfbg484-1/' '/artix7/xc7a200t/' \
    '/artix7/xc7a50t/' '/artix7/mapping/' '/artix7/harness/'
export RETICLE_CHIPDB=$PWD
```

Then:

```sh
reticle fpga --device xc7a35t-cpg236 \
    --constraints examples/basys3/sw_led.rcf \
    --bitstream sw_led.bit \
    examples/basys3/sw_led.v

# and the clocked one, which loads the clock column as well and takes a
# few seconds longer:
reticle fpga --device xc7a35t-cpg236 \
    --constraints examples/basys3/blink.rcf \
    --bitstream blink.bit --report --no-timing-driven \
    examples/basys3/blink.v

# and the PLL, which nothing has run on a part yet (see "The PLL"):
reticle fpga --device xc7a35t-cpg236 \
    --constraints examples/basys3/pll_blink.rcf \
    --bitstream pll_blink.bit --report --no-timing-driven \
    examples/basys3/pll_blink.v
```

`--no-timing-driven` on the two clocked ones (since 11 December 2026):
both have a clock's period (`blink.rcf`'s `create_clock`, `pll_blink.v`'s
`clock_mhz`), so without it they would now be placed and routed for
time, which is not the build `blink.v` was watched on the part with.
`sw_led.v` has no clock and builds the same either way.

`--chipdb <dir>` names the database explicitly; `RETICLE_CHIPDB` is the
fallback; the cache comes after both, and a download after that unless
`--offline` or `RETICLE_OFFLINE=1` forbids it. A path that is named and
does not hold the database is an error, never a reason to download.

The tests find the database the same way, minus the download:
`RETICLE_CHIPDB`, then the cache. **CI has neither**, and every test
that needs the database skips with a line saying what is missing. A
missing database never fails the build, and a test never fetches one.

## The FGG484 package

`--device xc7a100t-fgg484` is the XC7A100T in the 484-ball FGG484 package.
It was added for a board carrying an **XC7A100T-2FGG484I**: speed grade
-2, industrial temperature range.

**Where its pins come from.** Project X-Ray has the package: its
`artix7/xc7a100tfgg484-1/` at the pinned commit holds a `package_pins.csv`
and a `part.json`, which the manifest did not list until this device was
added, so the cache did not have them. They are fetched like every other
database file (three files, 70 KB; a cache filled before is topped up by
the next run), and nothing of them is committed. The device file's 285
`pin` lines are generated from that `package_pins.csv`: its `IO_` rows,
with the bank and the same `clock` (`MRCC`/`SRCC`) and `vref` rules as the
FTG256 entries. The 20 transceiver balls of quad 216 and bank 0's
`VP_0`/`VN_0` are not IO and are not listed. The FGG484's `part.json` is
not the FTG256's: it differs only in its `iobanks` map, which also names
banks 13 and 16, which the FTG256 does not bond.

The first plan was to derive the sites from Xilinx's pinout file and the
die's tile grid, because the cached copy had no FGG484 files and it looked
as if the database had none. It has; it had only never been fetched. That
leaves Xilinx's file as the thing to check the database against, and not
as a source.

**What was checked, and against what:**

| Rows | Checked against | How |
|---|---|---|
| all 285 user-I/O balls: ball, bank, pad name | Xilinx's ASCII pinout `xc7a100tfgg484pkg.txt` (first line `Device/Package xc7a100tfgg484 6/6/2012 10:06:42`, SHA-256 `b7036db5…760f86`), from `xilinx.com/support/packagefiles/a7packages/` | by a script, on 27 November 2026: every row of the database's file is in Xilinx's with the same pin name and bank, and every one of Xilinx's 285 `HR` rows is in the database's. The other 22 rows of the database's file are Xilinx's 20 `GTP` and 2 `CONFIG` (`VP_0`/`VN_0`). Xilinx's file is not in the repository and no test reads it |
| the same check on `xc7a100tftg256` | Xilinx's `xc7a100tftg256pkg.txt` | the same script: 170 `HR` rows, all agree. This is what says the method reads Xilinx's file correctly |
| the 170 pads the FTG256 also bonds: site and tile | the FTG256's `package_pins.csv` | a pad is a die property: all 170 are on the same site and tile in both. `the_pads_fgg484_shares_with_ftg256_are_on_the_same_sites` |
| all 285: site against pad name | a naming rule fitted on the 446 user-I/O rows of the three other packages in the cache | counted down from the top of a bank's block of fifty rows, `IO_0` is row 0, `IO_25` row 49, pair *n*'s `N` pad row 2*n* and its `P` pad row 2*n*−1; no row of the four files breaks it. `every_fgg484_pad_sits_where_its_name_puts_it` and `the_pad_naming_rule_holds_on_the_other_packages` |
| all 285: tile and site exist | the die's `tilegrid.json` | each row's tile is an `LIOB33`/`RIOB33` tile holding that site, each bank one column and one block of rows of its own |
| the device file's 285 `pin` lines | the database's `package_pins.csv` | `the_fgg484_pin_list_is_the_package_files_user_io` |

**What only rests on Project X-Ray.** The 115 pads the FTG256 does not
bond (banks 13 and 16, and 30 of bank 34's 50) have their sites from
Project X-Ray's extraction and nothing independent of it: the naming rule
is consistent with them, but a row wrong in a way that still fits the rule
would pass. No part in this package has been programmed by this flow.

**Built end to end** (27 November 2026, a 32-bit counter's top eight bits
on eight pads with its clock on a clock-capable ball): with the pins in
banks 13, 14, 15 and 16, in banks 34 and 35, and spread over all six, each
build placed, routed and wrote a bitstream for `7a100tfgg484` in which
every set bit decoded (`0 bit(s) unexplained, 0 tile(s) with no segbits
file`) and the arcs selected were exactly the router's. The six-bank one
needs `--max-pips 70000000`: pins on both sides of the die make the loaded
region the whole die, 61.6 million pips, past the default limit, which is
the die's property and not the package's.

*Corrected 2 December 2026.* That was so while the default limit was
48 million; it is 200 million now and the option is not needed. See "The
whole die, when the design needs it". The six-bank build has not been made
again without the option: what was run is the whole die loaded under the
new default by another design.

**Speed grade.** The device declares grade 2, the grade on the board, as
the FTG256 XC7A100T declares the Husky Plus's 3. `--speed-grade 1`, `2`,
`2L` and `3` were each given to the same build, and each was taken: the
Vivado script names `xc7a100tfgg484-1`, `-2`, `-2L` and `-3`, and the
fitted model's longest path changes with the grade (2.652, 2.184, 2.184
and 1.953 ns). The fitted model's clock tables are the die's, so they
apply to this package as they stand. That the industrial part times as the
commercial one is **quoted**, from DS181 (v1.27.1, the AC and DC switching
characteristics): "Except the operating temperature range or unless
otherwise noted, all the DC and AC electrical parameters are the same for
a particular speed grade (that is, the timing characteristics of a -1M
speed grade military device are the same as for a -1C speed grade
commercial device)". The industrial range is a junction temperature of
−40 to 100 °C (DS181's Table 2), against the commercial range's 0 to 85.
Vivado has no separate part name for it: `xc7a100tfgg484-2` is the part
for both.

## The XC7A200T

`--device xc7a200t-fbg484` is the XC7A200T in the 484-ball FBG484
package: the larger die for the board the FGG484 XC7A100T was added for,
should a design outgrow it (the N64 console; `docs/n64.md`, "5. Will it
fit"). Added on 9 December 2026.

**The database had it all along.** Until then this document and the
handoff said that the XC7A200T "is not in the fabric database". It is:
prjxray-db at the pinned commit `0a0adde` — which is also that
repository's latest commit, 14 December 2021 — has `artix7/xc7a200t/`
(tile grid, tile connections, node wires) and a part directory for every
package of it (`fbg484`, `fbv484`, `sbg484`, `sbv484`, `fbg676`,
`fbv676`, `ffg1156`, `ffv1156`, each at grades `-1` to `-3` and `-2L`), and
`mapping/devices.yaml` already maps the die to its own fabric. The
manifest had simply never listed those files, exactly as with the FGG484
before it. Six files were added to it (40 MB: `xc7a200t/` and
`xc7a200tfbg484-1/`); a cache filled before is topped up by the next
run, which is how this machine's was. Nothing was re-pinned: the files
the other parts use are the same bytes, and every `segbits_*.db`,
`mask_*.db`, `ppips_*.db` and `tile_type_*.json` is family-wide, one copy
for every Artix-7 die. Of the die's 117 tile types, 16 are on no other
die the flow loads (the `GTP_*_MID_*` transceiver tiles and their
interfaces), every one with a `tile_type_*.json` in the manifest, and the
tile types with frames but no segbits file are the same seven as on the
XC7A100T.

**Which package.** The XC7A200T is not made in the FGG484. UG475
(v1.15, Table 2-2) offers it in the SBG484, FBG484, FBG676 and FFG1156,
and the XC7A100T in the CSG324, FTG256, FGG484 and FGG676. The SBG484 is
0.8 mm pitch on 19 × 19 mm (Table 1-1) and fits nothing an FGG484 does;
the FBG484 is 1.0 mm on 23 × 23 mm, as the FGG484 is, and UG475's Table
3-2, note 1, says "FGG676, FBG676 and FGG484, FBG484 packages are pin
compatible." So the handoff's "pin-compatible" holds for the
**XC7A200T-FBG484** only.

**What was checked, and against what:**

| Claim | Checked against | How |
|---|---|---|
| the FBG484 XC7A200T and the FGG484 XC7A100T bond the same balls to the same functions | Xilinx's ASCII pinout files `xc7a200tfbg484pkg.txt` (first line dated 4/30/2012, SHA-256 `3b6f5c5f…cbe84c7e`) and `xc7a100tfgg484pkg.txt` (`b7036db5…db4760f86`, the file the FGG484 entry was checked against), from `xilinx.com/support/packagefiles/a7packages/` | by a script, 9 December 2026: all 484 balls of each agree in every column — pin name, memory byte group, bank, VCCAUX group, super logic region, I/O type and no-connect. 285 `HR` user-I/O balls in each. Neither file is in the repository |
| the database's FBG484 file is Xilinx's | the same `xc7a200tfbg484pkg.txt` | the same script: all 307 rows of `package_pins.csv` (285 `IO_`, 20 `GTP`, `VP_0`/`VN_0`) have Xilinx's pin name and bank, and no `HR` ball is missing |
| the two database files agree | each other | all 307 rows the same ball, bank and pin function; only the sites and tiles differ, the die being another. `the_fbg484_pin_list_is_the_package_files_user_io` |
| the device file's 285 `pin` lines | the database's file | generated by the FGG484's rule and identical, line for line, to the FGG484 entry's; `the_fbg484_device_is_an_xc7a200t_with_the_fgg484s_pins` and `the_fbg484_pin_list_is_the_package_files_user_io` |
| the IDCODE, `0x03636093` | the package's `part.json`; UG470 (v1.10) Table 1-1 (`X3636093`); openFPGALoader's part table | read |
| 134 600 LUT6, 269 200 flip-flops, 740 DSP48E1, 365 block RAM, 10 MMCM and 10 PLL | the die's `tilegrid.json` | counted (33 650 slices); they are DS180's figures, which are quoted |
| the bitstream's length | UG470 (v1.10) Table 1-1, 77 845 216 bits for the XC7A200T | the payload of a bitstream this flow wrote is exactly that; asserted by the build test |

**Built end to end** (9 December 2026): `testdata/fpga/xc7a200t/counter.v`,
a 28-bit counter's top four bits on four pads with its clock on B17
(an SRCC ball), every pin in bank 16, which on this die is in the fifth
clock-region row (IOB rows 200 to 249) — a row the XC7A100T does not
have, so the frames and tiles written are ones no build for the smaller
die ever touched. It loaded a region of 13 860 of the 69 165 tiles (30.7
million pips), placed, routed 92 of 92 signals, and wrote a bitstream
for `7a200tfbg484`, 24 080 frames, 1 888 bits set: `0 bit(s)
unexplained, 0 tile(s) with no segbits file`, no frame's ECC wrong, and
`the interconnect arcs those bits select are exactly the ones the router
chose`. In 6 s. `a_counter_in_the_rows_only_the_xc7a200t_has_builds_and_decodes`
builds it again and reads the stream back through the library. The same
build with `--region 0,0,400,400` loads the whole die under the default
pip limit — 171.4 million pips, 9.83 GiB at peak, 23 s — and decodes the
same way; a design that fills most of the part, as the N64 console
would, needs no `--max-pips` (see "The whole die, when the design needs
it").

**What only rests on Project X-Ray.** The die's tile grid, wiring and
sites are its extraction, checked here only for consistency (the
decoder knows every tile; the bitstream is the part's length). **No
XC7A200T has been programmed by this flow**, and none is on the bench.

**Timing.** The device declares grade 2, as the FGG484 XC7A100T does.
The fitted model's pip and cell delays are the family's, but its
clock-arrival tables (`xray::timing::clock_table`) were measured on the
XC7A35T and XC7A100T dies only, so a build for this die times without
clock skew. A timing figure for the XC7A200T is therefore less than one
for the XC7A100T, until Vivado's clock arrival on this die is measured
the way the other two were.

## What each file gives

| File | What is taken from it |
|---|---|
| `artix7/mapping/devices.yaml` | which fabric a die uses. This is the one fact that makes a Basys 3 possible at all: `xc7a35t` **is** an `xc7a50t` die, so the fabric lives in `artix7/xc7a50t/` |
| `artix7/xc7a35tcpg236-1/part.json` | the IDCODE and the frame layout, column by column. `part.yaml` says the same and is ignored, so that no YAML parser is needed |
| `artix7/xc7a35tcpg236-1/package_pins.csv` | package pin to site |
| `artix7/xc7a50t/tilegrid.json` | every tile: name, type, grid position, its sites, and where its bits live in the frames |
| `artix7/xc7a50t/tileconn.json` | which wire of a tile is the same metal as which wire of its neighbour |
| `artix7/segbits_<type>.db` | which bits switch on which pip and which bel feature |
| `artix7/ppips_<type>.db` | the fixed, unprogrammable wiring *inside* a tile — which is how a site pin reaches the interconnect, and the file phase one did not know it needed |

The JSON is read by `crate::json`, the hand-written parser the language
server already had; it moved to the crate root rather than being written
a second time. No dependency was added, here or anywhere.

`devices.yaml` is read by a deliberately narrow reader that accepts the
two-line shape that file has and refuses anything else. Pretending a
loose reader is a YAML parser would be worse than admitting it is not
one.

### What `artix7/harness/` contained

It is the best thing in the repository for this purpose, and it was not
what its README suggests. The README describes harness bitstreams for
placing designs in a region of interest with open tools. What is
actually there is four complete, Vivado-produced `.bit` files with their
checkpoints and a port map — and one of them,
`artix7/harness/basys3/swbut/design.bit`, is **for this exact part**:
2 192 111 bytes, `7a35tcpg236`, Vivado 2017.2, 11 September 2019.

That file is the oracle this whole module was built against. Everything
in the list at the top of this document is a comparison with it. Without
it, the pad-frame rule and the command sequence would have been guesses;
with it they are measurements.

Beside it is `design.json`, whose `required_features` array names all 863
features Vivado's placement and routing occupy. That is what the IO
buffer configuration was read off: filtered to the two `LIOB33` tiles
holding a switch and an LED it gives four feature names for an input and
four for an output, out of the eighty-three that tile type has. The
`LIOI3` tiles beside them give one feature for the input path and three
for the output path. Nothing else in those tiles is set, which is how
the tables in `src/fpga/xray/sites.rs` know when to stop.

`design.txt` names each port's package pin and the interconnect node it
reaches, which is what fixed the two orientations nothing else in the
database states — see *Which half is `_Y0`* below.

## The measured size of the fabric

The numbers the loader reports for `xc7a50t`, produced by the loader
itself rather than written down here by hand:

| | |
|---|---|
| tiles | 18 055 |
| tile types | 112 |
| nodes (the database's own `element_counts.csv`) | 7 857 396 |
| segbit features over the die | 23 536 635 |
| of those, pips | 20 648 208 |
| frames | 5420 (5408 data + 12 pad) |
| tiles with a frame window | 10 373 |

20.6 million pips was the scale problem, and it was real. Most of it is
interconnect: an `INT_L` or `INT_R` tile has 3636 features, all of them
pips, and the die has 5650 of those tiles. Phase one's `RoutingGraph`
gave every pip a `Vec<ConfigBit>` of its own, which meant 5650 identical
copies of the same 3636 patterns and several gigabytes before anything
was routed.

**The patterns are interned now.** Every distinct list of bits is stored
once in the graph and a pip keeps a four-byte index into it, so a pip is
twenty bytes with no allocation of its own. That is a change to how the
bits are stored and nothing else: the router's algorithm is untouched.

The whole die now fits, and these are measurements, not estimates —
`RoutingGraph::heap_bytes` counts the vectors themselves and
`tests/fpga_xray.rs::the_whole_die_is_a_graph_this_crate_can_hold`
prints them:

| | |
|---|---|
| graph edges declared | 44 304 488 |
| of those, kept (the rest reference a tile the grid has not got there) | 30 918 986 |
| nodes | 6 081 818 |
| distinct bit patterns, shared by all of them | 9 774 |
| `RoutingGraph::heap_bytes` | 1386 MiB |
| peak resident while building | 2.0 GiB |
| time to build | about 8 s in a release build |

Two gigabytes is still more than a three-cell design should pay, so
`XrayOptions::region` still says which rectangle of tiles gets wires,
pips and bels, and `XrayOptions::max_pips` still makes the loader *count
first and allocate after*: a region that will not fit is refused with the
numbers rather than with a dead machine. The default limit is now set
from the measurement above instead of from a guess. `reticle fpga` picks
the region from the pins the constraints name, expanded by twelve tiles,
because that is where the design has to be.

A 325-tile region around the Basys 3's switch and LED pins is 101 153
wires, 527 822 pips and 793 bels, and the whole load — including parsing
the 6.6 MB `tilegrid.json` and the 11.9 MB `tileconn.json` — takes well
under a second in a release build. A 4462-tile region covering a quarter
of the die is 7.2 million pips and still loads in a couple of seconds.

The frame map always covers the whole part, so the bitstream is a
whole-part bitstream however small the region.

**What is left is the nodes.** A `Wire` owns its name as a `String`, and
six million of those are most of the 1386 MiB that remains. Interning
those the same way is the obvious next step and was not needed to route
the milestone.

### The whole die, when the design needs it (2026-12-02)

Two statements above stopped being true of this flow, and are left as they
were written. "The default limit is now set from the measurement above"
set it at 48 million edges, just past the whole `xc7a50t`. And "`reticle
fpga` picks the region from the pins the constraints name ... because
that is where the design has to be" was right about the pins and wrong
about the design, which may be far larger than its pins' neighbourhood.

**What that cost.** A core of 12 560 table sites met a region of 11 200
and stopped in placement. The H.264 decoder behind four pins stopped at
"the design needs 3462 `carry` site(s) and the part has 3000", on a part
with 15 850. Another design was told "needs 72 `bram36` site(s) and the
part has 45" of a part with 135: the sentence said *part* and meant
*region*. Each was then built with a hand-chosen `--region` and a
`--max-pips` to go with it.

**What the limit was.** Not an index's width: `PipId` and `NodeId` are 32
bits. `XrayOptions::max_pips` is a guard on memory, checked by counting
before anything is allocated, and its default was sized to one die.
Measured on the XC7A100T (FGG484) with a 24-bit counter on four pins, on
a machine whose load average was near 100, so the seconds are processor
time and the instruction counts are the steadier figure:

| | the region around the pins | the whole die (`--region 0,0,400,400`) |
|---|---|---|
| tiles loaded, of 30 932 | 4 824 | 30 932 |
| edges declared (what the limit counts) | | 77 017 453, refused at 48 000 000 |
| wires / pips / bels | 1.93 M / 10.6 M / 61 514 | 11.48 M / 78.4 M / 391 726 |
| peak resident | 1.01 GB | 5.17 GB |
| processor time, whole build | 3.1 s | 11.1 s |
| instructions retired | 40.8 G | 149.5 G |

So the whole XC7A100T costs about 4 GB and 8 s over a small region,
before a design is placed in it. That is nothing to a design that fills
the part and too much for a blinker, which is what the region is for.
The limit is now 200 million (`xray::DEFAULT_MAX_PIPS`), which is the
100T with room for a die twice its size. **No XC7A200T has been loaded**:
this copy of the database has none and `xc7.dev` declares none, so that
the limit admits one is arithmetic and not a measurement.

*Corrected 9 December 2026.* The database had the XC7A200T all along
(see "The XC7A200T"); the copy fetched had not. It is fetched and
declared now, and the whole die loads under the default limit: the
counter of `testdata/fpga/xc7a200t/` with `--region 0,0,400,400`, all
69 165 tiles, 24.6 M wires, 171.4 M pips and 849 395 bels, 9.83 GiB at
peak, 20.6 s of processor time, and its bitstream decoded as the small
region's did. The XC7A200T is the largest Artix-7, so every Artix-7
die now loads whole with no option.

**The region grows to fit the design** (`XrayDatabase::region_to_fit`).
The flow loads the fabric around the pins as before, builds the netlist,
and counts the design against the sites that came with it, kind by kind:
lookup tables, flip-flops, carry chains, block RAM, DSP blocks,
distributed RAM, buffers. Where it is short, the region is grown evenly
on every side until it is not, and loaded again. The kinds of a slice
(`lut`, `ff`, `carry`) are wanted at four thirds of the design's count,
so that the design fills at most three quarters of what is loaded; every
other kind is wanted as counted. A design that wants more than three
quarters of the die gets the die. `--region` is taken as given and never
grown.

- *Three quarters is a policy.* Nothing measured chose it over two
  thirds; it is the figure `pack_lut_pairs` already treats as "filling
  up".
- *Tables are counted before pairing.* How many pair depends on how full
  the region is, so the count after pairing moved with each load: the
  decoder's 49 426 tables were 44 848 sites in the second region loaded
  for it and 47 550 in the whole die, and it took three loads to get
  there. Counted unpaired, it is one.
- *How much to grow is an estimate; whether it was enough is counted.*
  What a tile outside the region holds is taken from a loaded tile with
  the same site types. A sort of tile the region has none of counts for
  nothing, so a small region can be grown too far: twelve tiles around
  four pins of bank 34 hold one kind of CLB, and were grown to 2 048
  tables for 1 024 wanted. After the second load the sites are counted
  again, and a region still short is grown again.
- *A kind is grown for only if more of it lies outside.* A design with
  two `STARTUPE2`s is short in the region that holds the die's only one,
  and loading the die to say so would cost 5 GB. And a kind the region
  has **none** of is not looked for further out; the placer refuses, as
  before. That is a gap: a region with no `SLICEM` in it would still
  refuse a distributed RAM.

  *Closed 3 December 2026.* Such a kind is now looked for where the
  region has not looked: the region grows to the nearest sort of tile, by
  the site types it holds, that it has no example of (sixteen rings at
  the least), and is asked again. It ends when the kind is found, when
  the region has an example of every sort of tile the die has, or at the
  die. A strip of `SLICEL`s asked for a distributed RAM is given a region
  with 420 `lutram` sites; a kind nothing holds is given up on after four
  regions, short of the die. Both are in the gate's test.
- *The refusal says which.* When the sites loaded are fewer than the
  part's, it reads "the loaded region (x,y to x,y) has 45 of the part's
  135". The part's figure is the same estimate, exact when the region
  has one of every sort of tile that holds the kind.

**A region's edge can cut a site from its wires, and did (2026-12-03).**
The N64 console's harness (28 000 lookup tables) was given a region grown
to 33,26 to 147,197. It placed for twenty minutes and then routed 0 of
41 760 signals: "no path exists from the driver of ... to
`$lut45432.I1[0]`". Grid column 33 is a logic column whose interconnect
is column 32. The region loaded the column's 1 320 lookup-table sites,
2 640 flip-flops and 330 carry chains with not one wire to any of them,
and the placer used them. A region is a rectangle and the fabric is not
made of rectangles: a logic column's interconnect is beside it on one
side, and a block RAM or DSP tile is five rows tall with an interface
column between it and its interconnect. The box drawn round a design's
pins could always fall the same way, and by luck had not been caught at
it; growing the box evenly found the luck's end.

A tile whose interconnect is not all inside the region now has its logic
sites taken out of use before anything is counted or placed
(`XrayDatabase::cut_tiles`, `xray::close_cut_sites`). What a tile's
interconnect is comes from `tileconn.json`: the `INT_L` and `INT_R` tiles
its wires join, directly or through an `*INT_INTERFACE*` tile. The sites
stay in the graph under a kind no cell has, so nothing numbered by them
moves, and the count the region is grown by is of sites that can be
used. It applies to a `--region` on the command line as well. Pads, clock
buffers and PLLs are left alone: the region reaches their columns on
purpose and in part.

*Checked:* on a region cut three ways (a logic column, two rows into a
block RAM and a DSP tile, and a DSP column short of its interconnect) a
walk of the graph from every pin, which knows nothing of tile types,
finds lookup tables with all eight pins wired to nothing as loaded, and
after the closing every lookup table and flip-flop left with every pin
wired and every block RAM and DSP block with as few unwired pins as the
best of its kind; the whole die has no cut tile. That is in the gate.

*Run:* the N64 harness of `feat/n64-board` (`004eaef8`, built from a copy
of that branch, `--place-effort 1`, one seed), with no `--region`. The
same region is chosen, 33,26 to 147,197, and now 41 760 of 41 760 signals
route, at 15.53 ns of 16; 1 840 355 set bits decode with none unexplained
and no tile without a segbits file, and the arcs are exactly the
router's. 7 743 G instructions, 4.46 GB peak footprint. That build was
made before the clock-row change below and before `tileconn.json` was
cached. Made again with the code as committed (`86bfd9ef`), it wrote the
same bitstream, byte for byte (`ccec60d2…`), in 7 739 G instructions,
with the same counts and both checks holding.

The three small designs' bitstreams are unchanged (blink, the
counter, `h264_dpb`): none of them had a cell on a cut site.

*And an explicit `--region` that covers part of a clock region without
its clock row* placed everything and routed nothing, the same class. For
a clocked design the rows are now added to it, and the build says so.
When that was written nothing had been run that showed it. *Run since
(3 December):* blink with its counter held to rows 88 to 100 and
`--region 0,86,114,156`, which leaves out the clock row at 78. The binary
before the change routed 0 of 86 signals ("no path exists from the driver
of `clk$gb` to `count$ff$ff0.C[0]`"); with it the build loads 0,78 to
114,156, routes 86 of 86 with all 26 clock pins on the network, and
decodes whole. `tests/fpga_xray_timing.rs::a_region_without_its_clock_row_is_given_it`
is that build. A region cut from the clock *column* is still not mended.

**The whole 100T as a graph**, printed by
`tests/fpga_xray_fgg484.rs::the_whole_xc7a100t_loads_under_the_default_limit`
(`#[ignore]`d): 11 356 049 nodes, 54 568 878 pips kept of the 77.0 million
declared (23 341 212 fall off the grid's edge), 391 726 sites, 10 183
distinct bit patterns, and `RoutingGraph::heap_bytes` of 2 890 MiB. Its
sites: 63 400 `lut`, 126 800 `ff`, 15 850 `carry`, 135 `bram36`, 270
`bram`, 240 `dsp`, 4 750 of each distributed RAM shape, 300 `io`, 32 `gb`,
6 `pll`, 6 `mmcm`.

**Two designs built with no `--region` and no `--max-pips`** (both *run*,
2 and 3 December 2026, one seed, on a machine shared with a dozen other
builds: the wall clock is three times the processor time and neither is a
benchmark). In each, every set bit decoded with none unexplained and no
tile without a segbits file, and the arcs the bits select were exactly
the router's.

| | `h264_dec` behind four pins | the SNES console, all its RAM |
|---|---|---|
| mapped | 49 426 lookup tables, 67 719 cells placed | 8 810 tables, 72 `RAMB36E1`, 11 231 cells |
| region loaded | the whole die, 30 932 tiles | 43,26 to 147,187: 17 010 tiles, 77 `bram36` |
| loads | 3 (2 since: see below) | 2 |
| place | 2 152 s | 997 s |
| route, then again after the bels were refined | 1 594 s and 985 s, 29 passes each | 164 s and 164 s |
| whole build | 4 975 s elapsed, 1 768 s of processor | 1 352 s elapsed, 641 s of processor |
| instructions retired | 8 142 G | 2 861 G |
| peak resident | 6.98 GB | 3.14 GB |
| signals routed | 80 693 of 80 693 | 12 389 of 12 389 |
| bits set, all decoded | 3 305 936 over 18 324 tiles | 589 694 over 6 163 tiles |
| routed estimate | 18.36 ns of 10 ns | 13.50 ns of 12 ns |

Neither meets its clock, and nothing here tried to make it. The
decoder's build was made before tables were counted unpaired, and loaded
three regions; the code as committed was run as far as its netlist and
loaded two, the pins' and the die. The console is
`testdata/snes/timing_harness.v` of the branch `feat/snes-console` with
`WRAM_BYTES` 131 072 and `SRAM_BYTES` 32 768, which is the design that
was refused with "the part has 45"; that harness is not on this branch,
so the build is not reproducible from it.

**Where the time goes on the large one** (sampled for ten seconds in each
stage, so a reading and not a profile): placement is the anneal's own
moves, `draw_move` 27 %, `SiteRules::allows_lifted` 21 %, `apply` 10 %,
`macro_sites` 9 %, and about 10 % in the allocator; routing is the maze
expansion, 70 %, and its queue's pops, 21 %. Loading the die three times
was 49 s of 4 818. The wall for a design of this size is therefore the
placer and the router themselves, single-threaded, and not the fabric's
size: 37 minutes to place and 43 to route twice, in about 30 minutes of
processor time.

**What was not done.** The graph is no leaner than it was: a `Wire` still
owns its name as a `String`, eleven million of them now, and the graph is
2.9 GB of a 5.2 GB peak. What interning the names would save was not
measured. Nothing here needed it on a machine with 128 GB, and the cost is
paid only by a design large enough to ask for the die.

## Where Reticle's model fitted, and where it did not

It fitted better than expected. The tile-bitmap model that
`arch::synthetic` invented for an iCE40 turned out to be almost exactly
7-series frame addressing: a tile's `ConfigBit { row, col }` *is* frame
`baseaddr + row`, word `offset + col / 32`, bit `col % 32`. The
`ConfigEntry::Param` mechanism that carries `LUT_INIT` into an iCE40
bitstream carries a 7-series `INIT[63:0]` unchanged, and
`src/fpga/bitstream.rs` needed no edit at all — which is what its header
has been claiming since it was written.

Three mismatches are real, and none of them is papered over.

### 1. A 7-series wire is tile-local; a node is wires joined

`Arch` describes a wire by a *span*: `sp4e` starts here and reaches four
tiles east, and every tile it crosses sees the same node. A 7-series long
line has a **different name in each tile** it passes through, and
`tileconn.json` says which name equals which. That cannot be written as
a span.

The loader gives every wire span `0 0` and emits each `tileconn` pair as
two pips with no configuration bits — which the model already means as "a
connection that is always there". It is faithful, and it costs one graph
edge per join per direction: 176 477 of the 527 822 pips in the 325-tile
region the milestone loads are joins, and over the whole die a third of
the 30.9 million edges are.

### 2. A tile's bits live at a frame address, not in a per-tile bitmap

`Arch` has nowhere to put a frame address. The mapping comes out beside
the architecture as an `xc7::FrameMap`, and `XrayFabric` carries the two
together. Nothing is lost, but an `.arch` file written with
`Arch::to_text` cannot carry it, so **a real 7-series architecture does
not round-trip through the text format** the way the synthetic one does.
Adding a `tilebits` directive would fix that; it was not done, because
18 055 such lines is not a file anyone would read.

### 3. The database ships bits, not a wire list

`prjxray-db` ships `segbits_<type>.db`, whose lines are
`<TILE_TYPE>.<A>.<B> <bits>`. It does **not** ship the per-tile-type wire
and pip lists; prjxray generates those from Vivado into
`tile_type_*.json`, which is not in the repository.

Phase one read that as "which wire a bel pin reaches is not in the
database", and declared bels with no pins. That was too pessimistic. The
wiring *is* there, in a file phase one did not read: `ppips_<type>.db`.
Its lines are `<TILE_TYPE>.<dest>.<source> <kind>`, and the kind is one
of three words that mean three quite different things.

| Word | What it is | What the loader does |
|---|---|---|
| `always` | the connection is simply there. `CLBLL_L.CLBLL_L_A1.CLBLL_IMUX6 always` is a slice's `A1` pin reaching interconnect index 6 | a pip with no bits — **this is the site-pin wiring that was missing** |
| `default` | on unless something else drives the same wire. `INT_L.BYP_ALT0.VCC_WIRE default` is a tie-off | ignored; taking it would offer the router a constant one everywhere |
| `hint` | Vivado reports it, but it goes *through* a site. `CLBLL_L.CLBLL_L_A.CLBLL_L_A1 hint` is a lookup table used as a wire | ignored; taking it would route through logic a cell is sitting on |

So what the database really does not name is only the *pin*: the strings
`A1`, `O6`, `I`, `O` and which of those wires carries each. That is what
`src/fpga/xray/sites.rs` supplies, and every line of it is labelled with
where it came from — UG474 *7 Series FPGAs Configurable Logic Block* for
the CLB, UG471 *7 Series FPGAs SelectIO Resources* for the IO, and the
three derivations in the next section.

**Whether `TYPE.A.B` is a pip or a bel feature has to be inferred.** The
rule: it is a pip unless `A` also heads a *longer* feature of the same
tile type, because that is what a site prefix does.
`CLBLL_L.SLICEL_X0.AFF.ZINI` makes `SLICEL_X0` a site, so
`CLBLL_L.SLICEL_X0.CLKINV` is a bel feature and not a pip; `INT_L` has no
feature longer than two components at all, so all 3636 of its features
are pips, which is right. The known place it is wrong is
`LIOB33.DIFF.*`, three features of eighty-three, which describe the
differential pair; the bogus pips they produce name wires that exist
nowhere else and the graph drops them as dangling. `DIFF` carries no
`_X<n>` or `_Y<n>` suffix, so at least it never claims to be a site —
which it did in phase one, where it displaced every `LIOB33` pin of the
package map by one.

## Three things the database implies but does not state

Each of these had to be worked out, each is now a test that re-derives it
from the database so it cannot drift, and each is a place this could
still be wrong.

### Which half is `_Y0`

`segbits_liob33.db` names the two halves of an IO tile `IOB_Y0` and
`IOB_Y1`, and `tilegrid.json` names the tile's two sites `IOB_X0Y11` and
`IOB_X0Y12`. Nothing says which is which, and the obvious guess —
ascending, `_Y0` is the lower — is **wrong**.

`LIOB33_X0Y111` settles it. `design.txt` says A18 is `IOB_X0Y111` and an
output, and B18 is `IOB_X0Y112` and an input; the bitstream sets
`IOB_Y0.…IN_ONLY` and `IOB_Y1.…DRIVE.I12_I16`. So `_Y0` is
`IOB_X0Y112`, the **higher** site `Y`. Nine more witnesses across the
four harness designs agree and none disagrees: prjxray numbers a bel by
its position down the tile as the grid draws it, and the grid's rows run
opposite to a site's `Y`. The same holds for `ILOGIC_Y*` and `OLOGIC_Y*`.

Getting this backwards would put the LED's configuration on a switch's
pad, which is exactly the sort of error that survives every structural
check and lights nothing.

### Which slice owns which wires

`ppips_clbll_l.db` names its two slices' wires `CLBLL_L_*` and
`CLBLL_LL_*`, and `segbits_clbll_l.db` names its two slices `SLICEL_X0`
and `SLICEL_X1`. Two `SLICEL`s, so the site type cannot tell them apart.

A `CLBLM` can: it holds one `SLICEM` and one `SLICEL`, its prefixes are
`SLICEM_X0` and `SLICEL_X1`, and its wires are `CLBLM_M_*` and
`CLBLM_L_*` — the letters match the types, and the `SLICEM` is the
lower-`X` site. The bridge is the interconnect, which is the same silicon
in both tile types: `CLBLM_M_A1` and `CLBLL_LL_A1` are both fed from
index 7 and both drive `LOGIC_OUTS12`, while `CLBLM_L_A1` and
`CLBLL_L_A1` are both index 6 and `LOGIC_OUTS8`. So `CLBLL_LL` is the
`X`-index-0 slice, which is not what the names suggest.

### What a path through the IO logic costs

A pad does not reach the interconnect directly. It goes through the
`ILOGICE3` or `OLOGICE3` beside it, and those are sites, not wires.
`ppips_lioi3.db` records the output hop (`LIOI_OLOGIC0_OQ` from
`IOI_OLOGIC0_D1`) as unconditional and does not record the input hop at
all — but neither is free: using either turns bits on inside the site.

So both hops are declared in `sites.rs` as pips that carry those bits,
and the `ppips` copy of the output hop is suppressed, or the router would
find a free version of the same hop and turn nothing on. The bits are
the ones Vivado's own bitstream sets and no others:
`ILOGIC_Y<n>.ZINV_D` for the input, and `OLOGIC_Y<n>.OMUX.D1`,
`OLOGIC_Y<n>.OQUSED`, `OLOGIC_Y<n>.OSERDES.DATA_RATE_TQ.BUF` for the
output.

### And one thing that is a policy, not a derivation

The IO standard is a **whole-load setting**, not a per-pin one, and only
`LVCMOS33` is transcribed. A design whose constraints ask for two
different standards is refused; one that asks for a standard this flow
has no bits for is refused by name. An IO standard is a voltage, and
quietly substituting a different one is how a board gets damaged.

## The milestone design

`examples/basys3/sw_led.v`: two slide switches through one LUT to LED 0.
Combinational, three IO buffers, one LUT, no clock, no global buffer.
Verified — when it can be verified — by a human flipping a switch.
`examples/basys3/blink.v` is the clocked one; it has its own section
below.

A plain `assign led = sw` would not serve. Synthesis turns that into a
wire, no LUT survives, and nothing carries a truth table into the
bitstream; the exclusive-or needs a lookup table and is still a
one-glance test.

What the flow does with it:

```
loaded: 325 tile(s) of 20 type(s), 101153 wire(s), 527822 pip(s), 793 bel(s)
site pins: 60 resolved, 0 not; 12 fixed path(s) through a site, 0 not; 4 io buffer(s)
wrote sw_led.bit, 2192115 byte(s), 5420 frame(s), 85 configuration bit(s) set
4 instance(s) placed on real sites, 3 held at a package pin, 3 pin(s) the fabric gives no wire
3 of 3 signal(s) routed
```

The three pins the fabric gives no wire are the three *pads*. That is
deliberate and it is not a gap: an IO buffer's package side is a ball,
not a wire a router can reach, and a design's port net ends there. The
`io` bel therefore declares `din` and `dout` and no `pad`.

Decoded back into the database's own vocabulary, the 85 bits are:

```
CLBLL_L_X2Y11.SLICEL_X1.BLUT.INIT[..]            x32   the truth table
INT_L_X0Y11.NL1BEG_N3.LOGIC_OUTS_L18                   sw0 into the fabric
INT_L_X0Y11.EE2BEG3.NL1BEG_N3
INT_L_X0Y12.SE2BEG0.LOGIC_OUTS_L18                     sw1 into the fabric
INT_R_X1Y11.ER1BEG1.SE2END0
INT_L_X2Y11.IMUX_L14.EE2END3                           sw0 to the LUT's B1
INT_L_X2Y11.IMUX_L19.ER1END1                           sw1 to the LUT's B2
INT_L_X2Y11.SW6BEG1.LOGIC_OUTS_L9                      the LUT's B out
INT_L_X0Y7.SS2BEG1.SW6END1
INT_L_X0Y5.SS2BEG1.SS2END1
INT_L_X0Y3.IMUX_L34.SS2END1                            into the output logic
LIOB33_X0Y11.IOB_Y1.{IN_ONLY, IN, PULLTYPE.NONE}       sw0's pad  (V17)
LIOB33_X0Y11.IOB_Y0.{IN_ONLY, IN, PULLTYPE.NONE}       sw1's pad  (V16)
LIOI3_X0Y11.ILOGIC_Y1.ZINV_D                           sw0's input logic
LIOI3_X0Y11.ILOGIC_Y0.ZINV_D                           sw1's input logic
LIOI3_X0Y3.OLOGIC_Y1.{OMUX.D1, OQUSED, DATA_RATE_TQ.BUF}   the LED's output logic
LIOB33_X0Y3.IOB_Y1.{SLEW.SLOW, DRIVE.I12_I16, PULLTYPE.NONE}  the LED's pad (U16)
```

The `INIT` bits are the ones where the two lowest inputs differ, which is
`a ^ b` — and the router independently chose `IMUX_L14` and `IMUX_L19`,
which `ppips_clbll_l.db` says are the `B1` and `B2` pins of the very
slice the placer put the LUT on. Nothing coordinates those two facts;
they agree because both came from the database.

## The oracle: what Vivado put in the same tiles

The harness bitstream drives the Basys 3's sixteen switches to its
sixteen LEDs, and three of those pins are the milestone's three pins.
Decoding it with the same `XrayDatabase::decode` and looking at the same
tiles:

| Tile | Vivado | Reticle |
|---|---|---|
| `LIOB33_X0Y11` (V17, V16) | `IOB_Y0` and `IOB_Y1`: `IN_ONLY`, `IN`, `PULLTYPE.NONE` | **identical** |
| `LIOI3_X0Y11` | `ILOGIC_Y0.ZINV_D`, `ILOGIC_Y1.ZINV_D` | **identical** |
| `LIOB33_X0Y3` (U16, U15) | `IOB_Y0` *and* `IOB_Y1`: `SLEW.SLOW`, `DRIVE.I12_I16`, `PULLTYPE.NONE` | **identical on `IOB_Y1`**; Reticle does not drive U15, so it leaves `IOB_Y0` alone |
| `LIOI3_X0Y3` | `OLOGIC_Y0` *and* `OLOGIC_Y1`: `OMUX.D1`, `OQUSED`, `DATA_RATE_TQ.BUF` | **identical on `OLOGIC_Y1`**, same reason |
| `INT_L_X0Y11` | `NR1BEG0.LOGIC_OUTS_L18`, `LV_L0.NR1END0` | `NL1BEG_N3.LOGIC_OUTS_L18`, `EE2BEG3.NL1BEG_N3` — *same source wire*, different line out of it |
| `INT_L_X0Y3` | `IMUX_L34.WW2END0`, `SR1BEG1.SS6END0` | `IMUX_L34.SS2END1` — *same destination wire*, different line into it |

The two differences are the router's, not an error: a pad leaves the
input logic on `LOGIC_OUTS_L18` and enters the output logic on
`IMUX_L34` in both, and which of the interconnect's long lines carries
the signal between them is a free choice. That is asserted rather than
described: `the_io_path_is_the_one_vivado_built` checks the site
configuration for equality and the interconnect for *the ends* being
equal, and prints both routes so a reader can see the difference.

This is the best evidence available on a machine with no cable. It says
the site configuration is, feature for feature, what a working bitstream
has. It does **not** say the routing is electrically sound, that the
frames are written in an order the configuration engine accepts for a
full reconfiguration, or that anything else in the 2 192 115 bytes is
right.

## The clocked design, and how its clock crosses the die

`examples/basys3/blink.v`: the board's 100 MHz oscillator on pin W5,
through a `BUFG`, into a 26-bit counter, with bit 25 on LED 0 — 1.49 Hz,
evenly on and off. It maps to one `BUFG`, twenty-six `FDRE` and
sixty-four `LUT6` three deep, places on real sites, and **routes
completely**: 92 of 92 signals, 2731 pips, congestion resolved in five
iterations. The only pins the fabric gives no wire are the two package
pads, which are balls rather than wires.

The clock's path, and the resources it needs, each of which had to be
described before any of it moved:

| Stage | What carries it |
|---|---|
| the pad | `RIOB33_X43Y25`, `IOB_Y0`: the ordinary LVCMOS33 input recipe |
| the input logic | `RIOI3_X43Y25`, `ILOGIC_Y0.ZINV_D`, then the `I2GCLK` hop `ppips_rioi3.db` records as free |
| into the backbone | across the `HCLK` row on `CCIO0` to `HCLK_CMT_L_X106Y26`, where `HCLK_CMT_CK_IN0` costs `HCLK_CMT_CCIO0_ACTIVE` and `_USED` |
| to the buffer | westwards to `CLK_HROW_BOT_R_X60Y26`, out on `CK_BUFG_CASCO0` (which costs `CLK_HROW_CK_IN_R0_ACTIVE`), up the column to `CLK_BUFG_BOT_R_X60Y48` |
| the buffer | `BUFGCTRL_X0Y0`: `IN_USE`, `IS_IGNORE1_INVERTED`, `ZINV_CE0`, `ZINV_S0` |
| down the column | `GCLK0` through `CLK_BUFG_REBUF_X60Y38`, which cuts the track: the `BOT` ← `TOP` pip plus both `GCLK0_ENABLE_*` bits |
| the clock row | back at `CLK_HROW_BOT_R_X60Y26`: `CK_MUX_OUT_L0` from `R_CK_GCLK0`, `CLK_HROW_R_CK_GCLK0_ACTIVE`, and `BUFHCE_X0Y0`'s `IN_USE` and `ZINV_CE`, out on `CK_BUFHCLK_L0` |
| the leaves | westwards along the row's `L` half on `HCLK_CK_BUFHCLK0`, tapped in four `HCLK_R` tiles (`ENABLE_BUFFER.HCLK_CK_BUFHCLK0` each) and down `GCLK_B0` into the interconnect |
| the slices | `CLK_L0` / `CLK_L1` / `CLK0` from `GCLK_*_B0`, then `CLBLM_CLK0` to the slice's `CLK` pin, which `ppips` gives free |

Two of those stages are not pips and are what a clock needs beyond
routing. The first is the **wire that costs bits to be touched** —
`_ACTIVE`, `_USED`, `ENABLE_BUFFER.*` — which `xray::sites`'s
`wire_enable_features` finds by rule rather than by table. The second is
the **rebuffer enable**, which is the one bit in this whole module that
belongs to no pip at all: a global clock track is cut at every
`CLK_BUFG_REBUF` of its column, a route crosses exactly one of them, and
the others are tiles the route never enters. `XrayFabric::enable_global_clocks`
switches those on over the whole column once the routing is known, which
is nextpnr-xilinx's rule; which of the two enables belongs to which side
of a cut is measured from all four Vivado harness designs and asserted by
`the_rebuffer_enables_pair_with_the_ends_vivado_marks`. **Since 2026-11-18
it is Vivado's rule instead** (`xray::clock_rules`): the two ends of each
live segment of the track and no more, a far end outside the region
included, as `docs/fpga-vivado-parity.md` ("Vivado's bits beside a clock,
answered") measured it on 863 of Vivado's bitstreams; the paragraph above is
how it was until then.

### The oracle again, on the clock

The Basys 3 harness drives *its* clock from the same pin, W5, so the
comparison is exact where the two designs want the same thing.

| Tile | Vivado | Reticle |
|---|---|---|
| `RIOB33_X43Y25` (W5) | `IOB_Y0`: `IN_ONLY`, `IN`, `PULLTYPE.NONE` | **identical** |
| `RIOI3_X43Y25` | `ILOGIC_Y0.ZINV_D` | **identical** |
| `HCLK_CMT_L_X106Y26` | `HCLK_CMT_CCIO0_ACTIVE`, `_USED`, `CK_IN0.CCIO0` | **identical** |
| `CLK_BUFG_BOT_R_X60Y48` | four `BUFGCTRL_X0Y0` bits, `BUFGCTRL0_I0.CK_MUXED0`, `CK_GCLK0.BUFGCTRL0_O` | **identical, all six** |
| `CLK_HROW_BOT_R_X60Y26` | the two features of the row the pad arrives at | those two **and** the four Vivado puts in `CLK_HROW_TOP_R_X60Y130` |
| `CLK_HROW_TOP_R_X60Y130` | `BUFHCE_X0Y0.IN_USE`, `ZINV_CE`, `CK_MUX_OUT_L0.R_CK_GCLK0`, `R_CK_GCLK0_ACTIVE` | nothing |
| `CLK_BUFG_REBUF_X60Y38` | `GCLK0_ENABLE_BELOW` | that, plus `GCLK0_ENABLE_ABOVE` and the `BOT` ← `TOP` pip |
| `CLK_BUFG_REBUF_X60Y13` | nothing | both enables |
| `CLK_BUFG_REBUF_X60Y65` | the `TOP` ← `BOT` pip and both enables | nothing |
| `HCLK_R_*`, `INT_*` | `HCLK_LEAF_CLK_B_BOT5`, `CLK_L1.GCLK_L_B5` | the same shapes on other tiles and `GCLK0` |

Six rows of that table differ, and they differ for four reasons. None of
the four is an error:

- **The clock region.** The harness's loads are in the die's top clock
  region and blink's are in the bottom one. Each design drives the row
  its flip-flops hang off, so the same four features land in
  `CLK_HROW_BOT_R_X60Y26` here and in `CLK_HROW_TOP_R_X60Y130` there.
  Both use `BUFHCE_X0Y0` and `CK_MUX_OUT_L0`, which is the one place the
  buffer-index mapping in `sites.rs` is corroborated at all.
- **The direction down the column.** For the same reason the clock leaves
  the buffer downwards here and upwards there, so blink takes the `BOT` ←
  `TOP` rebuffer pip that no harness design takes, and the enable pattern
  is the mirror image of theirs.
- **`CLK_BUFG_REBUF_X60Y65`, which Reticle leaves alone.** Vivado marks
  *both* ends of every live segment of the track, and the segment holding
  the buffer runs from `Y38` up to `Y65`. `Y65` is outside the rectangle
  of tiles this load covers — the region is the pins grown to reach the
  nearest `BUFGCTRL`, not the whole column — so there is no tile there to
  set a bit in. **This is the one difference on the clock path that is
  not clearly a free choice.** The segment is driven from the buffer in
  the middle and consumed at `Y38`, whose own enable is set, so nothing
  in the model says the far end matters; that it does not is an
  assumption, and the way to remove it is to make the loaded region
  include the whole rebuffer column rather than a rectangle.
- **The leaf tiles.** A leaf network taps the horizontal clock beside the
  interconnect column it feeds, so which `HCLK_R` and which `GCLK_*_B<n>`
  differ by construction. The test asserts the shape — every `HCLK_*`
  feature is either the buffer enable or a `HCLK_LEAF_CLK_B_*` pip — and
  not the tile.

## A tristate, and a pad that reads itself

**Nothing in this section has been on a part.** It builds, routes, and
decodes; whether the pad lets go when it is told to is what
`examples/basys3/pmod_bidir.v` exists to find out.

### First, the oracle that is not there

The question this project asks first — what does Vivado write, in full,
for this cell? — has no answer here. All four designs in
`artix7/harness/` were searched, every `IOB`, `ILOGIC` and `OLOGIC`
feature of their `design.json` tallied: there is **no** `ZINV_T1`, no
`TQ` path other than the plain-output `DATA_RATE_TQ.BUF`, and no pad
with both a drive strength and an input receiver. Every pad Vivado built
for those boards is an input or an output. So everything below about the
tristate is a reading of the database and of two other programs, and it
says which.

What the harnesses *do* have is `PULLTYPE.PULLUP` and
`PULLTYPE.PULLDOWN` on pads — the names, though not the effect.

### Where the tristate goes

| Stage | Wire or feature | Source |
|---|---|---|
| fabric to the IO logic | `INT_L`'s `IMUX_L15` → `IOI_IMUX15_<1-n>` → `IOI_OLOGIC<n>_T1` | `ppips_lioi3.db`, `always`; the router found it unaided |
| through the `OLOGIC` | `LIOI_OLOGIC<n>_TQ` ← `IOI_OLOGIC<n>_T1` | `ppips_lioi3.db` calls it `always`; it is not — see below |
| to the pad | `LIOI_T<n>` ← `LIOI_OLOGIC<n>_TQ`, joined to `IOB_T<n>` | `ppips_lioi3.db` and `tileconn.json` |
| the pad's pin | `IOB_T<n>`, the IO bel's `oe` | the bel's third pin, beside `din` and `dout` |

The hop through the `OLOGIC` costs two features, declared in
`sites.rs`'s `tristate_through` the way the data hop beside it is:

- **`OLOGIC_Y<n>.OSERDES.DATA_RATE_TQ.BUF`** — what `TQ` is: `T1` passed
  straight through, not the `SDR` or `DDR` register. **Checked**, in the
  sense that matters here: the field is one-hot in `segbits_lioi3.db`, so
  a blank tile is none of the three, and every plain output Vivado built
  sets `BUF`. The data hop already set it; the tristate hop sets it too,
  so a tristate whose data is not routed through the same site still has
  it.
- **`OLOGIC_Y<n>.ZINV_T1`** — the polarity. **Quoted.** prjxray's
  `fuzzers/036-iob-ologic/generate.py` tags it as
  `ZINV_T1 = 1 ^ IS_T1_INVERTED`, so set means `T1` is not inverted and a
  blank tile inverts it; nextpnr-xilinx's `xilinx/fasm.cc` puts this one
  feature, and only it, on this very pseudo-pip. Both were read on
  2026-10-08. With it set, a one from the fabric is a one at the pad's
  `T`, and UG471's `OBUFT` releases the pad on a one.

**The one board result that touches this cannot tell the readings
apart.** `sw_led`'s LED lit with `ZINV_T1` clear and `T1` unrouted. Under
prjxray's reading that is "inverted, and an unrouted `T1` reads one";
under the opposite reading it is "not inverted, and it reads zero". Both
drive the pad. It would be easy to cite that LED as evidence for the
polarity, and it is not.

### What the pad costs

`segbits_liob33.db` has eighty-three features and **none mentions a
tristate**. So an `OBUFT` costs at the pad exactly what an `OBUF` does,
and the tristate is entirely the `OLOGIC`'s business — the same finding
the ECP5 made in its own vocabulary ("the tristate is a routed wire
rather than a setting", `docs/fpga-trellis.md`).

An `IOBUF` is the output recipe plus `LVCMOS25_LVCMOS33_LVTTL.IN`, the
input receiver — and **not** `IN_ONLY`, which an `IBUF` also takes. The
bits say why the two differ: `.IN` is `38_86 39_85 39_87` and touches no
drive bit, while `IN_ONLY` is a value of the eighteen-bit drive field
every `DRIVE.*` is written over, so an `IOBUF` given both would be
configured as two drive strengths at once. That split is **quoted** from
nextpnr-xilinx's `write_io_config` (`.IN` for a pad with an input buffer,
`IN_ONLY` only `if (!is_output)`) and consistent with the bit patterns;
no Vivado design here has a bidirectional pad to measure it.

### Pull-ups

`PULLTYPE` is a three-bit field. For `IOB_Y0`: `NONE` is
`!38_92 38_94 !39_93`, `PULLUP` is `!38_92 38_94 39_93`, `KEEPER` is
`38_92 38_94 !39_93`, and **`PULLDOWN` is all three clear** — which is
also what a pad nothing configures gets. Every recipe here sets `NONE`;
`set_io -pullup yes` adds `PULLUP`'s ones on top, which turns the field
into `PULLUP` and makes `NONE` stop decoding.

A pull-up is a constraint on this family, not an `IBUF` parameter (Vivado
takes it from an XDC), so it cannot ride a bel's configuration entry
without handing Vivado an instance parameter its library lacks.
`XrayFabric::apply_pullups` read the cell's `pullup` attribute after
placement instead, and `reticle fpga --bitstream` ran it. Every pad is now
configured that way, standard and drive included, by
`XrayFabric::configure_io` (`src/fpga/xray/io.rs`), which gives a pad
`PULLTYPE.PULLUP` in place of `NONE` — whether a `set_io -pullup yes`
or a `PULLUP` cell on the port asked for it — and `-pulldown yes` asks for
`PULLDOWN` — the field with all three bits clear, as NewAE's Husky image
has it on its one pulled-down pad. `-pullup no` leaves `NONE`; there is
still no way to ask for a keeper.

### What was checked instead

`tests/fpga_xray_tristate.rs`, against the real database, skipping
without it:

| Design | Set bits | Unexplained | Arcs decoded = arcs routed | Hops through a site | Signals |
|---|---|---|---|---|---|
| `pmod_bidir` (`IOBUF`, pull-up) | 155 | 0 | 26 = 26 | 7 | 4 of 4 |
| a tri-stated `output` (`OBUFT`) | 96 | 0 | 14 = 14 | 4 | 3 of 3 |

"Arcs decoded = arcs routed" is a set equality: every interconnect pip
the frames switch on is one the router took, and every pip it took with
bits is in the frames. On top of that the test asserts, half by half,
K17's pad (`.IN`, `DRIVE.I12_I16`, `SLEW.SLOW`, `PULLTYPE.PULLUP`, no
`IN_ONLY`, no `NONE`, the other half untouched) and its IO logic
(`ZINV_D`, `OMUX.D1`, `OQUSED`, `DATA_RATE_TQ.BUF`, `ZINV_T1`, nothing on
`Y0`), that the two LEDs' plain outputs got **no** `ZINV_T1`, and that
the `OBUFT`'s pad has no input setting at all.

`the_enable_reaches_the_pad_the_right_way_round` checks the whole
polarity chain *given* prjxray's reading: it walks the synthesised netlist
from the `IOBUF`'s `T` back to the lookup table that drives it and on to
SW0's buffer, evaluates the table, applies `ZINV_T1`, and asserts that
SW0 up gives the pad `T = 0` (drive) and SW0 down `T = 1` (release). It
would catch the mapper's inversion lost or doubled, the enable wired to
the wrong switch, or the bit missing. If prjxray's reading were the wrong
way round, it would pass anyway — which is the honest limit of a desk.

### The demo, and what it should do

`examples/basys3/pmod_bidir.v` with `pmod_bidir.rcf`: SW0 (V17) enables
the driver, SW1 (V16) is the value, Pmod JC pin 1 (K17) is the
bidirectional pad with its pull-up, LD0 (U16) shows what K17 **reads**
through its own input buffer, LD1 (E19) shows SW0.

```sh
reticle fpga --device xc7a35t-cpg236 \
    --constraints examples/basys3/pmod_bidir.rcf \
    --bitstream pmod_bidir.bit \
    examples/basys3/pmod_bidir.v
```

| SW0 | SW1 | K17 | LD0 | LD1 |
|---|---|---|---|---|
| down | down | released, pulled up | on | off |
| down | up | released, pulled up | on | off |
| up | down | driven low | **off** | on |
| up | up | driven high | on | on |

LD0 is dark in exactly one position, and from there flipping SW0 down
must relight it at once: that is the pad letting go and the pull-up
taking it. With the enable inverted the dark position moves to SW0 down,
SW1 down, and LD0 follows SW1 only while SW0 is down. Nothing should be
plugged into JC: K17 goes to that header and nowhere else Digilent's
`Basys-3-Master.xdc` names, so the FPGA is the only driver the net has
whichever way the enable turns out to be.

### What is not verified

- That `ZINV_T1` set means "not inverted" on silicon. Quoted twice,
  measured never.
- That `LVCMOS25_LVCMOS33_LVTTL.IN` without `IN_ONLY` gives a working
  receiver beside a working driver. Quoted.
- That the pull-up pulls. Its name and bits are the database's; its
  effect has not been seen.
- `OBUFT` instantiated by name in Verilog. Reticle has no library of
  vendor primitives to elaborate it against, so only the mapper's own
  `OBUFT` — from a tri-stated `output` port — is built.
- A tristate whose data is a constant (`assign pin = en ? 1'b0 : 1'bz`,
  an open drain). The tristate hop sets `DATA_RATE_TQ.BUF` for itself for
  that case, but nothing has built one.
- A `_SING` IO tile at the **bottom** end of a bank used as an *input*,
  or one at the **top** end used as an *output*. The other two
  combinations are measured against Vivado's own bitstreams and all four
  rest on the same shift, but no harness design drives either of these
  and nothing has.

## A distributed RAM on a `SLICEM`

`examples/basys3/lutram.v` — sixteen words of four bits, written from
the switches on a button and read at another address onto four LEDs —
maps to four `RAM64X1D`, places, **routes completely** (112 of 112
signals) and comes out as a `.bit` for the XC7A35T-CPG236. Decoded back
through the database:

```
decoded: 4033 bit(s) over 178 tile(s) into 2185 feature(s); 0 bit(s) unexplained, 0 tile(s) with no segbits file
112 of 112 signal(s) routed; 1008 interconnect pip(s) routed, 1008 decoded; 53 fixed path(s) through a site
```

and the two sets of 1008 are the same set.

(4033 is with an `INIT` of three set bits given to one RAM by the test, in
both of its copies; the design as `reticle fpga` builds it sets 4027.)
Every bit is named, and the interconnect the decoding finds is exactly the
interconnect the router chose. That is
`tests/fpga_xray_lutram.rs::a_distributed_ram_reaches_a_bit_file_and_every_bit_decodes`.

**Nobody has loaded it into a part.** Everything below is either read
from the database or quoted, and each line says which.

### What a `RAM64X1D` is on this fabric

One `lutram` bel per `CLBLM`, `SLICEM_X0_RAM64X1D`, declared by
`src/fpga/xray/lutram.rs`:

| | | Source |
|---|---|---|
| write port, and `SPO` | the `D` lookup table: `A0..A5` on `CLBLM_M_D1..D6` | quoted |
| read port | the `C` lookup table: `DPRA0..5` on `CLBLM_M_C1..C6`, `DPO` on `CLBLM_M_C` | quoted |
| contents | the cell's `INIT`, unpermuted, into **both** `DLUT.INIT` and `CLUT.INIT` | quoted |
| mode | `SLICEM_X0.DLUT.RAM` and `SLICEM_X0.CLUT.RAM`, one bit each | read |
| left clear | `SMALL` (32 words), `SRL`, `WA7USED`, `WA8USED`, `WEMUX.CE` (enable from `CE` rather than `WE`), `CLKINV` | read |
| the read port's data | `CLUT.DI1MUX`: its no-bit value is `DI_DMC31`, the `D` table's `DI` | read |
| `din`, `we`, `wclk` | `CLBLM_M_DI` off `FAN3`, `CLBLM_M_WE` off `FAN4`, `CLBLM_M_CLK` off `CLK1`, all `always` in `ppips` | read |
| blocks | `SLICEM_X0_DLUT` and `SLICEM_X0_CLUT`, nothing else | follows from the two above |

So a RAM costs two lookup tables. The slice's `A` and `B` lookup tables,
its four flip-flops and the whole `SLICEL` of the same tile stay usable,
and in the demo eleven lookup tables and flip-flops share a tile with a
RAM in the build the test makes. `BelDecl::blocks`, which the ECP5's distributed RAM introduced, is the
mechanism; nothing in the placer was changed. Only a `CLBLM` offers the
bel: a `CLBLL` has no `RAM` feature and no `WE` wire.

Empty contents cost nothing: these `INIT` bits are not `!`-marked, so an
empty RAM is the two mode bits. The mapper still declines a memory with
initial contents, so the `INIT` path is exercised only by the test, which
sets one by hand on the netlist.

### The address permutation, and why it is quoted

Which lookup table is which port, and in what order the address bits
reach its inputs, is not in `prjxray-db`, and the one Vivado bitstream it
ships for this board has no RAM in it. Getting it wrong is silent: the
design places, routes, decodes bit for bit and reads every word from the
wrong address. The reading taken here comes from two sources that agree:

- **nextpnr-xilinx** (`gatecat/nextpnr-xilinx`, branch `xilinx-upstream`),
  `xilinx/pack_dram.cc`: for a `RAM64X1D` the "write address input" cell
  goes at the top `z` of the slice, `SPO` is folded into it, and `DPO`
  goes at the next `z` down. `xilinx/fasm.cc`'s `write_luts_config`
  names those `"ABCD"[3]` and `[2]`, the `D` and the `C`. Its `dram_rules`
  map `RADR<i>` to `A<i+1>` and `WADR<i>` to `WA<i+1>`, copy the cell's
  `INIT` to every lookup table of the RAM, and `get_lut_init` writes it
  with the identity physical-to-logical map.
- **Project X-Ray**, `fuzzers/018-clb-ram/generate.py`: a single
  `RAM64X1D` is tagged as occupying `(a, b, c, d) = (0, 0, 1, 1)`, "D is
  always occupied first (due to WA/A sharing on D)", and a sample is only
  kept when Vivado's own placement matched that tuple. That is the
  nearest thing to a Vivado observation available, and it covers the
  lookup tables, not the order of the inputs.

That the write address `WA1..6` *is* the `D` lookup table's `D1..6` is
also how Xilinx UG474 describes a `SLICEM`. **No measurement backs any of
it.** `lutram.rs`'s own test pins the table so it cannot drift, and it
would pass with the table wrong.

### What a person should do with the demo

```sh
reticle fpga --device xc7a35t-cpg236 \
    --constraints examples/basys3/lutram.rcf \
    --bitstream lutram.bit --no-timing-driven \
    examples/basys3/lutram.v
```

(`--no-timing-driven` since 11 December 2026: `lutram.rcf` declares a
clock, so the build without it is now timing-driven and not the one this
section describes.)

`SW0..SW3` is the write address, `SW4..SW7` the word, `SW8..SW11` the read
address; `BTNC` writes while held; `LD0..LD3` show the word at the read
address, `LD5` lights while writing, `LD7` blinks to say the design is
alive. With every switch down the four LEDs are dark. Then, for each `k`
of 0 to 3, write the word `1<<k` at the address `1<<k` (`SW<k>` and
`SW<4+k>` up, press `BTNC`, switches down). Reading `SW8` alone should
light `LD0` alone, `SW9` alone `LD1` alone, and so on; every other read
address should stay dark. A disagreement between the two ports about
which input is which address bit puts some other word, or none, on one of
those four. The header of `lutram.v` has the full procedure.

`LD6` is not used because its pin, U14, is the only buffer of a
`LIOB33_SING` tile, which this flow had no IO table for when this demo
was written; the write strobe went on LD5 instead and has stayed there.
The tile type is reachable now — see "LD6 was a missing feature, not a
dead ball" — and a ball that still cannot be driven is refused with a
diagnostic naming the ball, its site, its tile and its tile type rather
than a bare "maps to no usable site".

### What is not established

- Anything on silicon: the permutation, `DI_DMC31` meaning `DI` for a RAM,
  and that `WEMUX` clear selects the `WE` pin.
- A slice's clock is one for all its storage elements, and its `CLKINV` is
  one bit. A RAM and a flip-flop on different clocks in one `SLICEM` fail
  to route rather than mis-configure, because both pins are the one wire
  `CLBLM_M_CLK`; but a falling-edge flip-flop beside a RAM sets `CLKINV`
  and would invert the RAM's write clock too, and nothing refuses that —
  the caveat `sites.rs`'s `slice_pass_throughs` already states for two
  kinds of flip-flop in one slice.
- One RAM per `SLICEM`. Two `RAM64X1D` that share a write address could
  share one slice (the `B`/`A` pair, written through the `D` inputs), and
  `RAM32X1D`, `RAM128X1D` and the `RAM64M` family are not offered.

## The PLL

`examples/basys3/pll_blink.v` asks for a 25 MHz clock by leaving a net
undriven with `(* clock_mhz = 25 *)` on it, and for that clock's lock
indicator with `(* clock_locked = "clk_pll" *)` on another (`docs/fpga.md`,
"Generated clocks"). Mapping makes one `PLLE2_BASE` with `DIVCLK_DIVIDE =
1`, `CLKFBOUT_MULT = 8`, `CLKOUT0_DIVIDE = 32`. It builds to a `.bit` for
the XC7A35T, **routed completely** (177 of 177 signals), and decoded back
through the database:

```
decoded: 6297 bit(s) over 151 tile(s) into 3563 feature(s); 0 bit(s) unexplained
1426 arc(s) decoded, the same 1426 the router chose
```

**Nothing of it has run on a part.** What the user should see when it
does, and why that test is sharp, is in the file's header: two LEDs
blinking in step, one off the raw oscillator and one off the PLL, and
`LOCKED` lit on a third. `tests/fpga_xray_pll.rs` holds both checks below.

### Where it sits, and how the clock gets in and out

A clock management tile is four tiles of the grid. Only its `UPPER_T`
quarter has a site of interest, `PLLE2_ADV`; `LOWER_B` holds the
`MMCME2_ADV`, and the two in between have no bits at all, only wires
(`ppips` and `tileconn`). In both orientations prjxray calls the PLL's own
wires `CMT_TOP_R_UPPER_T_PLLE2_*`, even in an `L` tile. The PLL's feature
prefix, `PLLE2_ADV`, carries no `_X`/`_Y` suffix, so the prefix machinery
made it a pinless bel of kind `other`; `src/fpga/xray/cmt.rs` gives it the
kind `pll` and seven pins and keeps every feature the reader had filed
under it.

| Pin | Wire, and what reaches it |
|---|---|
| `CLKIN1` | the `PLLE2_CLKIN1` mux: from the tile's `CLKIN1` (the clock row's `HCLK_CMT_MUX_PLLE2_CLKIN1`, which takes a clock-capable pad's `CCIO` or a global clock's `BUFHCLK`), from a frequency backbone, or from general routing |
| `CLKFBIN` | the `PLLE2_CLKFBIN` mux, which can take `CLKFBOUT2IN` |
| `CLKOUT0`, `CLKFBOUT` | `CLKPLL0`, `CLKPLL6` and on into the clock row's `HCLK_CMT_MUX_CLK_PLL*`, the way to a `BUFG` |
| `LOCKED` | `CMT_TOP_LOGIC_OUTS_L_B21_11`, through the `CMT_FIFO` tile into an interconnect tile: an ordinary fabric signal |
| `RST`, `PWRDWN` | an `IMUX` of that interconnect tile |

In the demo the placer chose the left-hand PLL, `PLLE2_ADV_X0Y0`, because
the LEDs are on the left. So the reference arrives from the raw clock's
`BUFG`, along the bottom clock row into `HCLK_CMT_X8Y26` and its
`CK_BUFHCLK0`, and not straight from the pad's `CCIO`. Both are legal, and
both end on the PLL's dedicated `CLKIN1` input rather than general routing.

**The feedback closes inside the tile.** `ppips` records `CLKFBOUT` reaching
`CMT_TOP_{L,R}_CLKFBOUT2IN` unconditionally, and the `CLKFBIN` mux selects
it with a pip of its own, so the router closes the `CLKFBOUT` to `CLKFBIN`
net that mapping makes in one arc and the test asserts exactly that. That
is `COMPENSATION = INTERNAL`, whose only other bit is
`COMPENSATION.Z_ZHOLD_OR_CLKIN_BUF`, the one f4pga and nextpnr-xilinx both
write. A loop through a `BUFG` would be `ZHOLD`, which needs bits this flow
does not set.

### The registers: computed, quoted, and how each was checked

A PLL's parameters are not stored as parameters. The frames hold its DRP
register file, the words a design could rewrite at run time, and
prjxray-db names every field after XAPP888's register map (its fuzzer's
`write_pll_reg.py` lays the register space out bit by bit). The generic
feature reader already turns `PLLE2_ADV.CLKOUT0_CLKOUT1_HIGH_TIME[4]` into a
parameter bit, so what was missing was only the values, which
`cmt::pll_registers` computes:

| Field | Source |
|---|---|
| high time, low time, `EDGE`, `NO_COUNT` of `DIVCLK`, `CLKFBOUT` and `CLKOUT0`..`5` | **computed**, from XAPP888's divider arithmetic for a 50 % duty cycle, no phase shift. An unused output keeps the library's division by one, with its output enable off |
| `LKTABLE[39:0]`, the lock detector | **quoted**: XAPP888's table as f4pga-arch-defs transcribes it (`pll_lktable_lookup`), extracted by script and not retyped |
| `TABLE[9:0]`, the loop filter | **quoted** the same way (`pll_table_lookup`). f4pga's `OPTIMIZED` table equals its `HIGH` one |
| `FILTREG1_RESERVED = 0x008`, `LOCKREG3_RESERVED = 1`, the rest and `POWER_REG` zero | **quoted**: f4pga and nextpnr-xilinx both write these, and neither says why |
| `IN_USE`, `Z_ZHOLD_OR_CLKIN_BUF` | **quoted**, from the same two |
| `ZINV_RST`, `ZINV_PWRDWN` | **derived**; see the next section |

An earlier draft of the lock table in this module was typed from memory,
and a script comparing it with f4pga's file found it wrong from the
eleventh entry on. The table is now the script's output, and the
comparison is the reason to trust it.

What checks these values, and how far:

- `the_pll_registers_land_where_the_database_says` writes two settings
  into the same tile, (1, 8, 32, `OPTIMIZED`) and (2, 20, 7, `LOW`,
  `STARTUP_WAIT`, routed reset), decodes the frames, and compares the
  whole tile with a feature list worked out by hand: 56 and 60 features,
  162 and 166 bits, nothing else set. It catches a field at the wrong
  bit, high and low time swapped or `EDGE` lost on an odd division, a
  table indexed off by one, and the wrong bandwidth's table.
- At a multiplier of 8 the two quoted tables give `0xB5BE8FA401` and
  `0x3B4`, **the constants nextpnr-xilinx writes for every PLL**. That
  is a second, independent source for one entry of each table, and no
  more than that.
- ~~**Nothing here has been compared with a Vivado bitstream holding a
  PLL.**~~ The four harness designs in `artix7/harness/` contain none, and
  Vivado was not available, so a reserved field Vivado sets that both open
  tools leave clear would have been invisible to every check above.
  **Since compared, 2026-10-16:** NewAE's shipped ChipWhisperer-Husky image
  holds a `PLLE2_ADV` (multiply 10, six dividers, `CLKINSEL` routed), and
  `tests/fpga_xray_cmt.rs` builds the same instance and finds its whole
  register file — zeros included, the quoted lock and filter tables at a
  multiplier of 10 included — equal to Vivado's. No reserved field differs.

### The reset that reads as one

An unrouted interconnect input on this fabric is not left floating.
Every `IMUX` of an `INT_L` or `INT_R` has a `default` pseudo-pip from
`VCC_WIRE`, so a site pin nothing drives **reads one**. The ECP5 has the
same trap, and it cost a USB device eight rounds there. A PLL whose
`RST` and `PWRDWN` are "tied low" by being left unrouted is held in reset
and powered down, and never locks.

The bit that rescues it is prjxray's `ZINV_RST`, and the name points the
wrong way. prjxray's `032-cmt-pll` fuzzer tagged it `1 ^ IS_RST_INVERTED`
on PLLs whose `RST` was **unconnected**, so what it found is the bit
Vivado sets when it ties a reset low by inverting the default one.
nextpnr-xilinx writes `ZINV_RST = IS_RST_INVERTED` for a reset it routes,
with a comment that the name looks wrong. f4pga writes `ZINV_RST = 1` with
the pin tied to `VCC` for a constant zero, and 0 for a routed reset. All
three agree once read that way: **the bit set means the inverter is on**.
So a reset tied low stays unrouted with the bit set, and a routed reset
gets the bit clear. `CLKINSEL` needs nothing: `PLLE2_BASE` holds it high,
which selects `CLKIN1`, and the default one already reads high.

That reading is consistent across three sources and has not been
measured. If it is wrong, the PLL never locks: `LOCKED` stays dark, and
since the PLL then outputs nothing, the LED counting its output stays
dark too.

The DRP's own inputs (`DEN`, `DWE`, `DADDR`, `DI`) are left unrouted as
well, and so read one. `DCLK` is left unrouted too, so it never changes,
and a DRP access needs a `DCLK` edge. That is the reasoning, and it has
not been tried.

### `PLLE2_ADV` and `MMCME2_ADV` by name

A design may instantiate both now: the PLL with all six outputs, both
clock inputs and `CLKINSEL`, and the DRP; the MMCM — on its own sites, the
`LOWER_B` quarter of each CMT, as a bel of kind `mmcm` so the placer never
puts it where a PLL goes — with `CLKOUT0B`, the stopped flags, fine phase
shift (`PSCLK`, `PSEN`, `PSINCDEC`, `PSDONE`) and the DRP. A clock
manager's clock outputs may use the global network on their way to a
`BUFG`; its `LOCKED` and DRP outputs may not, being data.

The MMCM's registers are `cmt::mmcm_registers`, the PLL's arithmetic with
three differences, each **checked against Vivado** on the Husky's three
MMCMs — the glitch generator's (multiply 6, divide 6, fine phase shift),
the logic analyser's (6 and 5, its phase-shift pins unconnected) and the
trace block's (32 and 32):

- its filter table is its own, quoted from f4pga, and equals Vivado's at 6
  and at 32;
- `POWER_REG` is `0x0199` with fine phase shift and `0x0100` without,
  which is Vivado's. f4pga writes the first as `0x9900`, the same pattern in
  other bits;
- an output with fine phase shift sets its phase mux `MX`, which f4pga
  does not.

`tests/fpga_xray_cmt.rs` builds all four of the Husky's clock managers and
requires each register file to equal Vivado's for the same instance.

The DRP's own inputs have no inverter, so they are never absorbed: a
`DEN` tied low and left unrouted would read one and, with `DCLK` running,
write the registers on every edge. A constant there gets a driver like
any other.

### What is not done

- **An inferred `MMCME2_BASE`.** The mapper's solver can choose an MMCM
  for a frequency the PLL cannot hit exactly, and that cell still lands
  on a PLL site and is refused by name. An MMCM a design instantiates is
  done, above.
- **A fractional divider, a phase shift fixed at build time, a duty cycle
  other than one half.** Refused with the parameter's name; the Husky
  shifts phase only at run time.
- **`COMPENSATION = ZHOLD`, or feedback through a `BUFG`.** Only the
  internal loop is written.

## Block RAM

**Status, 2026-10-08:** a `RAMB18E1` — inferred from a Verilog memory
with an `initial` block, or instantiated — builds through
`reticle fpga --bitstream` for the XC7A35T to a `.bit` in which every set
bit, contents included, decodes back through the database and the
decoded arcs are exactly the router's plus the ties'. **Nothing with a
block RAM has been loaded into a part.** `RAMB36E1` is not done: nothing
places one (the device file declares only the 18 kbit block, for the
reason it gives), and the seven `RAMB36.*` features are left alone.

The demo is `examples/basys3/bram_rom.v`: a 256-word ROM addressed by
SW0..SW7, each word its own address plus one, shown on LD7..LD14. Its
header lists what each kind of failure would look like on the LEDs.

```sh
reticle fpga examples/basys3/bram_rom.v --device xc7a35t-cpg236 \
    --constraints examples/basys3/bram_rom.rcf \
    --bitstream /tmp/bram_rom.bit --output-dir /tmp --no-timing-driven
```

(The notes below were printed on 2026-10-08, by a build with no regard to
time; `bram_rom.rcf`'s 10 ns clock makes today's build without
`--no-timing-driven` a timing-driven one, whose counts were not measured.
`tests/fpga_xray_bram.rs` places through the library, which is not
timing-driven unless asked, so what it asserts below is still the untimed
build.)

```
note: 17 of 17 signal(s) with a reader routed
note: 1 block RAM(s) configured with 87 mode feature(s); 73 input(s) tied to zero
      over 82 pip(s), 5 left at the interconnect's VCC default, 0 idle input(s) left untied
note: decoded: 1735 bit(s) over 154 tile(s) into 1400 feature(s); 0 bit(s) unexplained,
      0 tile(s) with no segbits file
```

`tests/fpga_xray_bram.rs::the_rom_demo_decodes_bit_for_bit` adds that the
205 decoded arcs are exactly the 205 the router and the ties switched on
(17 more hops go through IO sites and cost site features, as they always
have), and that the 1024 decoded contents bits are exactly the set bits
of the cell's `INIT_00..INIT_3F`, which in turn are exactly the ROM in
the 16-bit layout.

### Why it did not route, which was not the reason item 4 gave

The loader decides a feature prefix is a *site* when it heads a feature
of three or more components (`SLICEL_X0.AFF.ZINI`). Every block RAM
feature has two: `RAMB18_Y0.IN_USE`, `RAMB18_Y0.INIT_00[000]`. So both
halves were read as wires, their 37 000 features as pips into nothing,
and a `BRAM_L` tile got **no bel**. The placer then said "the design needs
1 `bram` site(s) and the part has 0". `RAMB18_Y0` and `RAMB18_Y1` are now
named as sites (`bram::is_two_part_site`); naming rather than loosening
the rule, because a looser rule would misread interconnect wires.

### What else had to change, each found by building the design

| Problem | Found by | Fix |
|---|---|---|
| A block RAM tile has **two frame windows** — 28 configuration frames on `CLB_IO_CLK`, 128 contents frames on `BLOCK_RAM` — and both start at tile frame 0. The frame map put a bit in "whichever window claims it", so the first claimed every bit. | reading `tilegrid.json` for `BRAM_L` | the windows **stack**, `CLB_IO_CLK` first (sorted by the frame address block type, not by name, which put `BLOCK_RAM` first); contents rows are 28 and up. `xc7::FrameMap::locate` |
| `segbits_bram_l.block_ram.db` numbers its frames from the `BLOCK_RAM` window | the same | read with its rows moved by 28 and merged into the tile type's features |
| which half `RAMB18_Y0` is | the `IOB` rule (descending rank) would have named the *upper* half | parity, below |
| an undriven interconnect input reads **one** | `ppips_int_l.db`: every `IMUX_L*`, `BYP_ALT*` and `FAN_ALT*` is `default` from `VCC_WIRE` | every input the design leaves alone is tied after routing, below |
| the router carried four address bits up the **address cascade** through four unused block RAMs below the placed one (`ADDRARDADDRU<n> <- CASCINBOT`), which decoded and matched and is a path nobody takes for a lone block | the first decode of the demo | cascade inputs are left out of the graph; nothing here cascades |
| a data input of the idle port sat behind `BYP_ALT6`, which the router had used as a hop for another signal, so the pin *carries* that signal | the four-block test | an idle input (data, or anything on a port whose enable is tied low) is tied when it can be and otherwise left; an input that matters and is behind a routed wire is **refused** |

### Checked, and quoted

| Claim | Status | Source |
|---|---|---|
| which frame bit is `INIT_xx[k]` of each half | **quoted** — the database's statement, read and applied with no transformation | `segbits_bram_l.block_ram.db`, produced by prjxray fuzzer `026-bram-data`, whose generator gives Vivado random 256-bit `INIT_xx` values and tags bit `k` with `val & (1 << k)` (read in the fuzzer's source) |
| that `INIT_xx[k]` is bit `k` of the Verilog parameter `INIT_xx` | **quoted**, and the same reading as nextpnr-xilinx's `write_bram_init` (`init.str[k]` to `INIT_xx[k]`) | prjxray `026-bram-data/generate.py`; nextpnr-xilinx `fasm.cc` |
| which memory word lands in which `INIT_xx` bit | **quoted** from UG473 by `xc7.dev` (MEDIUM-HIGH there), and **checked** here only in the sense that the test recomputes the 16-bit layout independently and compares | `xc7.dev`, `init_params` |
| the decoded contents equal the cell's `INIT` | **checked**: 1024 of 1024 bits, both halves (`the_upper_half_holds_the_same_rom` moves the block to `RAMB18_Y1`), and four blocks of different contents in the 4-bit mode | `tests/fpga_xray_bram.rs` |
| `RAMB18_Y0` is the even-`Y` site, the lower, `FIFO18E1`-typed one | **quoted** from prjxray `segmaker.py` (`name_bram18`); **corroborated** by the database: all 75 block RAM tiles have the even site lower and typed `FIFO18E1`, and every `RAMB18_Y0` contents bit is in bits 0..175 of the window, `Y1`'s in 176..319 — and a higher word is a higher site everywhere else this was checked | `the_lower_half_is_ramb18_y0_by_both_readings` |
| a `BRAM_FIFO18_<PIN>` tile wire is the lower half's site pin `<PIN>` | **quoted**: the naming every site-pin wire of the database follows | `ppips_bram_l.db` |
| `ADDRARDADDR[i]` is site pin `ADDRARDADDR<i>`, `WEA[0]` is `WEA0` and `WEA1`, `WEA[1]` is `WEA2` and `WEA3`, `WEBWE[7:4]` tied low | **quoted** | nextpnr-xilinx `pack.cc`, `XC7Packer::pack_bram` |
| the mode features a 16-bit block sets: `IN_USE`, the four `*_WIDTH_*_18`, ten `ZINV_*`, `ZINIT_A/B` and `ZSRVAL_A/B` all eighteen bits (so `INIT_A = SRVAL_A = 0`); nothing for `WRITE_FIRST` or `DO*_REG = 0` | **quoted** | nextpnr-xilinx `fasm.cc`, `write_bram_half`; the feature names and bits are the database's |
| an undriven `IMUX`, `BYP_ALT`, `FAN_ALT` reads one | **the database's statement** (`default` from `VCC_WIRE`); not seen on silicon | `ppips_int_l.db` |
| a zero is `GND_WIRE -> GFAN0/1 -> IMUX/CTRL` | **the database's statement** (`INT_L.GFAN0.GND_WIRE` has bits); in `INT_L` every `IMUX_L`, `CTRL_L`, `BYP_ALT` and `FAN_ALT` is one hop from `GFAN0` or `GFAN1` (counted; `INT_R` not counted) | `segbits_int_l.db` |

### What a block RAM's inputs are tied to

The mapper connects only the pins a memory uses. The ROM connects the
read port's clock, its enable (`1'b1`) and twelve address bits
(`{sw, 4'd0}`), and nothing on the other port. Left like that, `WEA`
would read one, `DIADI` all ones — so every read would also write
`0xFFFF` — and the idle port would be enabled and writing too.
`TiePolicy` says what each unconnected input becomes:

| Inputs | Value |
|---|---|
| write enables, `RSTRAM*`, `RSTREG*`, the enable of an unconnected port, address bits | zero, through `GND_WIRE`; refused if no free path |
| data and parity inputs, and everything but the enable of a port whose enable is tied low | zero when a path is free, otherwise left |
| `ADDRATIEHIGH0/1`, `ADDRBTIEHIGH0/1` | one: the default, accepted only once the walk back from the pin reaches a `VCC_WIRE`-default wire with nothing driving the way |
| the clocks of an unused port, `REGCE*` (nothing while `DO*_REG = 0`) | left |

The demo ties 73 inputs to zero over 82 pips and leaves 5 at one (the
four tie-highs and its own enable).

### Not verified, in order of how much rides on it

1. **Nothing has been on a board.** The demo exists so that one look
   settles the contents order, the address order and the data order at
   once.
2. The undriven-is-one reading and the ground tie are the database's
   word; if an undriven input reads zero instead, the ties are still
   right and only the four tie-highs and the demo's enable change.
3. The demo's clock reaches the block over general routing, not a
   `BUFG`: the mapper gives a clock with one load local routing (the
   threshold is eight), and the Verilog frontend has no `BUFG` to
   instantiate. With one clocked element nothing can skew against it.
4. Only the true-dual-port widths 1, 2, 4, 9 and 18 are described;
   `RAM_MODE = "SDP"` and the 36-bit width are refused by name.

### The parity bits, as data (2026-10-16)

Until this date the device file used the 16 kbit of data in each
`RAMB18E1` and left the 2 kbit of parity alone, because the parity
bits' initial contents live in a second parameter series (`INITP_xx`)
that the contents model does not describe. NewAE's ChipWhisperer-Husky
made that untenable: its FIFOs hold 1.83 Mbit on a part with 1.84 Mbit,
which is 100 blocks at 18 bits wide and 112 at 16 — on a part with 100.

There are now two more modes, `18 1024` and `9 2048`, whose top bits
travel on `DIPADIP`/`DIPBDIP` in and `DOPADOP`/`DOPBDOP` out. A `mode`
line says so with `parity 2` or `parity 1`, and the ports with
`dinp=`/`doutp=`; the netlist's roles are `p<n>_dinp<i>` and
`p<n>_doutp<i>`, which used to be tie-only. Because the modes describe no
contents, the mapper offers them only to a memory with no initial value,
and because a mode without parity wins a tie, a 16-bit memory keeps the
16-bit mode it always had.

| Claim | Status | Source |
|---|---|---|
| 18 bits is `DI[15:0]` + `DIP[1:0]`, 9 bits `DI[7:0]` + `DIP[0]`, at the same `READ/WRITE_WIDTH` values the data-only modes already set | **quoted** | UG473's port tables; the widths the database's fuzzers set |
| an 18 × 1024 memory takes one block, its four parity pins carry routed signals, every set bit decodes and the arcs are the router's | **checked** | `tests/fpga_xray_bram.rs::an_eighteen_bit_memory_uses_the_parity_pins` |
| a parity bit stores and returns the bit written | **not checked**: nothing has read one back off a part | — |

## Global clock buffers by name: `BUFGCE`, `BUFGMUX`, `IBUFG`

A design may now instantiate the 7-series clock buffers it used to get
only by inference. Three things had to change, and each was found by
building the buffers NewAE's ChipWhisperer-Husky gateware instantiates:

- **An instantiated primitive was never a cell.** It elaborates to an
  instance of a module nothing declares, and survived flattening as one,
  which the placer's netlist refuses. `primitive_instances` in
  `src/fpga/flow.rs` now turns it into the cell mapping would have made.
  An instance does not say which of its ports are outputs, so the device
  does: a `bel` line's `outputs O` clause. An `IBUF`, `IBUFG` or `OBUF`
  instantiated by name becomes a wire, because every top-level port
  already gets its buffer, with the standard its constraint gives.
- **A `BUFGMUX`'s `S` is two pins.** Every global buffer is a `BUFGCTRL`
  (UG472), and a `BUFGMUX` selects with its *enables*: `CE0` is `!S` and
  `CE1` is `S`. A device port may now map to more than one role
  (`port ce=S ce1=S`), and each pin is routed on its own.
- **Its bits depend on what was routed.** `XrayFabric::configure_global_buffers`
  (`src/fpga/xray/bufg.rs`) writes each control's inverter from whether the
  pin is routed or fixed, and from `CLK_SEL_TYPE`. An unrouted control
  reads one; `ZINV_<pin>` and `IS_IGNORE<n>_INVERTED` *set* mean the
  inverter is off.

**CHECKED against Vivado**, not against a reading. Decoded through this
database, NewAE's shipped image holds thirteen `BUFGCTRL`s in exactly
three configurations, and its source predicts the counts: eight `ASYNC`
`BUFGMUX`es, two `SYNC`, and three plain buffers. The `IGNORE` reading was
fixed by those counts — the other way round, eight and two would swap.
`tests/fpga_xray_bufg.rs` builds `testdata/fpga/husky/clock_buffers.v`
with the command line and requires every buffer it configures to be one of
Vivado's three, with one of each `BUFGMUX`.

Two defects the test found on the way, both fixed: the elaborator dropped
a black box's parameters, so `CLK_SEL_TYPE("ASYNC")` never reached the
cell; and clock inference put a second `BUFG` behind a clock the design
had already buffered.

What is **not** the same as Vivado: a buffer's output reaches another
buffer's input directly only from the sites beside it
(`CLK_BUFG_R_FBG_OUT<n±1>`), and this placer does not yet put a chain of
buffers side by side. The router then passes the clock through a free
`BUFGCTRL`, configured as a `BUFG` — a cascade that computes the same
thing and costs a site. And the region the command line loads now
reaches the interconnect two columns left of the buffer column and three
rows down, where the controls come from; before, a `BUFGCE`'s enable had
no path at all.

A `BUFMRCE` and a `BUFR` are **built as global buffers**, which is not
what Vivado does with them: the Husky's logic analyser uses the pair as a
gated clock (`BUFR_DIVIDE("1")`, always enabled, never cleared), and a
`BUFGCE` followed by a `BUFG` is the same function on the global network,
at the cost of two of the part's 32 global buffers. A `BUFR` that divides,
or whose enable or clear is used, is refused by name.

Nothing here has run on a part.

## Every pad its own standard: LVCMOS25, LVDS_25, a drive, a pull

Until NewAE's ChipWhisperer-Husky, one IO standard was chosen at load
time and attached to every pad as a fixed feature list, and a design whose
constraints named two standards was refused. The Husky has three on one
part — LVCMOS33, LVCMOS25 and LVDS_25 — four LVCMOS33 outputs at 8 mA,
pull-ups, and a pull-down. Each pad is now configured on its own, after
placement, by `XrayFabric::configure_io` (`src/fpga/xray/io.rs`), from the
buffer cell's own attributes, which mapping sets from the pin's
constraint. The loader keeps every pad feature of every IO tile type by
name (`XrayFabric::io`), the pair's (`DIFF.ZIBUF_LOW_PWR`) included, which
no bel holds.

A differential pair is an `IBUFDS` or `OBUFDS` instantiated by name: its
first ball's buffer configures both halves of the tile, and the second
ball's port gets no buffer of its own (`pad_n` on the device's `bel`
line). The first ball must be the pair's `_P`, which prjxray calls
`IOB_Y0`; a pair constrained the other way round is refused.

**CHECKED against Vivado, ball for ball.** `tests/fpga_xray_io.rs` builds
`testdata/fpga/husky/io_standards.v` on ten of the Husky's own pins with
its own standards, drive and pulls, and every half of every one of those
pads decodes to exactly the features Vivado set on the same ball in
NewAE's image: an LVDS input pair with its tile's `DIFF.ZIBUF_LOW_PWR`, an
LVDS output pair whose second ball is input-only, LVCMOS25 in and out,
LVCMOS33 at 8 mA, and a pull-up and a pull-down on bidirectional pads. The
recipe for every request, and which ones only the database's feature names
say (the 4 and 16 mA drives, a fast slew), is in the module's
documentation. A standard with no recipe is refused by name.

Nothing here has run on a part.

## The registers beside a pad: `IDDR` and `ODDR` by name

The `ILOGIC` and `OLOGIC` beside every pad were wires to this flow, the
fixed paths a plain input or output takes through them. NewAE's
ChipWhisperer-Husky samples its ADC with ten `IDDR`s and forwards clocks
with five `ODDR`s, so they are bels now as well (`src/fpga/xray/iologic.rs`),
of kind `ddr_in` and `ddr_out`, with their bits written per cell by
`XrayFabric::configure_io_logic`.

An `IDDR`'s `D` comes only from its own pad and an `ODDR`'s `Q` goes only
to its own, and the pad's buffer is the instance a `set_io` fixes. The
placer's dedicated-wiring groups leave fixed instances out, so a new step,
`place::follow_fixed_ends`, fixes the other end: walking from the free
end's pin away from the design, on every site of its kind, closes within a
few wires, and the one site whose walk reaches the fixed pin is where it
goes. It asks from the register's side because the pad's side is not
dedicated — an output pad is also the plain path from the interconnect,
through the very `OLOGIC` the `ODDR` takes. A lookup table's walk never
closes, so nothing else is ever fixed this way.

**CHECKED against Vivado.** `tests/fpga_xray_iologic.rs` builds
`testdata/fpga/husky/io_registers.v` — an `IDDR` behind an `IBUFDS` on the
ADC's first data pair, an `ODDR` into an `OBUFDS` on its clock pair, both
on the Husky's own balls and with its own parameters, and a third `ODDR`
with the glitch outputs' `ASYNC` reset type and routed reset — and every
one decodes to exactly the features Vivado set for the same register in
NewAE's image, the `IDDR`'s clock reaching both `CLK` and `CLKB` as
Vivado routes it. Only the clock's route differs: Vivado took the
forwarded clock to its `ODDR` through interconnect, and this flow takes
it off the leaf clock.

What is refused rather than guessed, because no Husky instance does it: a
clock edge other than `OPPOSITE_EDGE` and `SAME_EDGE`, a set or reset tied
to one, an enable tied to zero, an inverted clock, and an `IDDR` whose set
or reset is routed. A `ddr` *port* constraint still does not build one: the
roles are the primitives' own pin names, not the `q0`/`d0` that mapping
infers onto, and `xc7.dev` says so.

Nothing here has run on a part.

## The XADC: a tile prjxray never described

prjxray-db has no `segbits` and no `ppips` for `MONITOR_BOT`, the tile
that holds the `XADC`: every image that uses one has bits there no
decoder could name, and its pins reached nothing in this loader's graph.
NewAE's ChipWhisperer-Husky uses one, through Vivado's `xadc_wiz`, for its
temperature and supply alarms, which gate its SAD trigger. Both halves are
supplied now (`src/fpga/xray/xadc.rs`).

**The pins** are prjxray's own: its `tile_type_MONITOR_BOT.json`, which the
fetch does not take, gives every site pin's wire and the one fixed
connection from it to the interconnect side. That was read once by script
into a table — 71 fabric-facing pins, the DRP, the alarms, `OT`, the
status outputs — and each connection is a free fixed path. The analogue
inputs are the dedicated pads' and are not offered.

**The register layout** was derived, and how is the evidence. The
wizard's `.xci` records the 27 initial registers it writes; leaving out
the six that exist only on a Zynq, they hold 92 ones, and NewAE's image
holds exactly 92 bits in the tile besides frame ECC. The layout prjxray
found for a PLL's DRP registers — register `r`, bit `b`,
`i = (r - 0x40) * 16 + b`, frame `28 + i % 2`, bit `1696 + i / 2` — places
88 of the 89 that are in frames 28 and 29 exactly. The 89th is register
`0x5C`, the VBRAM lower alarm, where Vivado wrote `0x5111` and the
`.xci` records `0x9999`: which wizard field feeds that register is a
question about the wizard, and with Vivado's value all 89 land. The other
three bits belong to no register and are set whenever an XADC is used;
they are called `XADC.IN_USE` here. The layout becomes decoder features,
so **NewAE's image now decodes with no tile lacking a description**, its
unexplained bits falling from 24 211 to 24 119 — the 92 — and the rest is
frame ECC and the other gaps listed at the top of this account.

`tests/fpga_xray_xadc.rs` builds an `XADC` with the Husky's values and
requires the tile's register file to read back as Vivado's. What one image
cannot settle is a register bit Vivado's values never set; the layout is
regular and is the PLL's, so it is taken to hold there too, and a second
image with other values would confirm it.

Nothing here has run on a part.

## Two functions in one lookup table: `LUT6_2`

A slice's six-input table is two five-input ones sharing their inputs:
with `A6` high `O6` reads the upper 32 bits of `INIT`, and `O5` reads the
lower 32 whatever `A6` is. `xray::pack_lut_pairs` runs after the carry
chains are legalised and puts two mapped tables whose inputs number five
or fewer between them into one `LUT6_2`: the first on `O6`, the second on
`O5`, `INIT = {first, second}`, and `I5` tied to one — what an unrouted
`A6` reads here, so no route is needed for it. Tables using all six
inputs and kept ones are left alone, and so are tables on a carry chain,
except that a lane's propagate and generate tables pair with each other
(the next section).

`O5` sits on an invented wire (`<wires>_MUX_<L>O5`) whose one way out is
the output mux, `<L>OUTMUX.O5`. The flip-flop's data mux has an `O5`
choice too (`<L>FFMUX.O5`) and it is deliberately **not** offered: the
placer counts every wire of that mux as a way in for any signal, `O5`
carries only its own table's lower half, and with it offered a 72 x 4096
FIFO placed flip-flops beside single-function tables on the strength of a
source that did not exist; the router then fought over the bypass inputs
and did not converge (66 nodes oversubscribed, iteration after iteration).

That account was right about the effect and vague about the cause, which
was in the placer's pool matching rather than in the mux: it treated a
wire nothing routes into — a table's `O6` or `O5` — as room for any
signal at all, so every table that left its `O5` idle looked like a spare
way into the flip-flop beside it. The next section fixes the matching,
because the carry chain's generate needed `O5` too. `<L>FFMUX.O5` is still
not offered; nothing has needed it since.

| Claim | Status | Source |
|---|---|---|
| `O6` reads `INIT[63:32]` with `A6` high, `O5` reads `INIT[31:0]` | **quoted** | UG474, the `LUT6_2` primitive |
| an unrouted `A6` reads one | **the database's statement** (`IMUX` default `VCC_WIRE`) | `ppips_int_l.db` |
| the packed tables compute what the two did | **checked** exhaustively, six tables with constants on some pins | `two_tables_in_one_answer_as_they_did_apart` |
| a design packed this way routes and every bit decodes | **checked**: eight small functions in four `LUT6_2`s; the 72 x 4096 FIFO saves 52 of 248 sites | `small_functions_share_lookup_tables_and_still_route` |
| it works on a part | **not checked** | — |

## Two adders behind a multiplexer, and a generate on `O5` (2026-10-17)

NewAE's `esad` has 256 counters, and each computes
`decision ? x - r : y + r` into an 8-bit register. Mapped as written that
was an adder on a `CARRY4` (eight propagate tables) and a subtraction in
lookup tables — a subtraction is not put on the chain — whose fourteen
tables also absorbed the multiplexer: 22 per counter, 5,600 for the
design. Vivado shares the two (`-resource_sharing`): one adder whose
*operands* are chosen.

Three things stood in the way, found in this order by building the
design.

**The registers' shape.** `counter_incr` is an array, written element by
element from a `generate` loop, so it reaches synthesis as a memory and
`MemScalarize` makes it registers. A word with several writers became a
chain of multiplexers in port order ending in the word itself:
`ce&~d ? add : (ce&d ? sub : (ce ? q : 0))`, whose hold can never happen
and which nothing downstream could see through. `MemScalarize` now builds
a word's next value as a decision tree over its writers' enables when they
are products of literals — split on the literal most of them test, then
cofactor — so the same writers give `ce ? (d ? sub : add) : 0`, the shape
a plain register's `if` makes, and `FfOpt` turns the zero into a
synchronous reset. It keeps the chain when the tree would put the hold on
more than one leaf, since `FfOpt` lifts an enable off one hold at the top
of `d` and no more. Pinned by `testdata/synth/mem_regs.rtl`, whose word 4
is exactly this, and checked by the golden's own simulation before and
after.

**One adder.** `primitives::share_muxed_adders` rewrites
`s ? (c ± d) : (a ± b)` — two adders or subtractions of the result's
width that nothing else reads — into one adder of
`(s ? c : a) + (s ? d' : b')`, the second operand complemented on a
side that subtracts, and the `+ 1` a subtraction needs as a carry in of
`s`, `~s` or one. The carry in rides in an extra low bit,
`{X, cin} + {Y, cin}`, whose bit 0 sums to zero and carries `cin` out, so
it costs a lane and leaves the chain's fabric carry in alone. Only for the
wide carry (`CARRY4`). Each lane then has a propagate table,
`S = X ^ Y` over `s`, `a`, `c`, `b`, and a generate table, `DI = X`,
which the bypass input carried in from a table somewhere else — so on its
own it saves little, and a first version that took the priority chain as
it stood, sharing through the nested multiplexer, made the Husky
**worse**: the hold kept a multiplexer on every bit.

| Husky, whole die | lookup-table sites |
|---|---|
| before | 34,010 |
| shared through the nested multiplexer (withdrawn) | 34,186 |
| the decision tree, then sharing | 32,906 |
| and the generate on `O5` | 30,855 |

**The generate on `O5`.** A lane's generate mux reads the bypass input
`<L>X` with `CARRY4.<L>CY0` clear and the lane table's `O5` with it set
(prjxray's `013-clb-ncy0`, quoted). The `di` pin used to sit on `<L>X`
itself, which could say the first and not the second; it now sits on an
invented wire, `<wires>_CARRY_DI_<L>`, reached from `<L>X` by a hop with
no bit and from `O5` by a hop setting `<L>CY0`. `pack_lut_pairs` pairs a
lane's two tables first — propagate on `O6`, where `S` is wired, generate
on `O5` — whenever their inputs number five or fewer, which for a shared
adder they always do.

That needed the placer's pool matching to know what `O5` is. A pool is
the set of a tile's own wires some pins must arrive through, and the
matching gives each signal a wire of its own; it now also knows that a
wire nothing routes into is a bel's **output** (a pin on it is one the
netlist drives, or none on it is one it reads) and carries that bel's
signal or nothing. A signal its readers can take off the wire it is
driven onto costs no wire more; any other signal with a reader needs a
wire that is not an output. The first version of the rule held a
signal's readers to its driver's wire, which refused a flip-flop reading
its own lane's `O5` — legal: out through the output mux and back in on
the bypass — and stopped the Husky's placement with every flip-flop site
of the part free; it surfaced as *the design needs 27618 `ff` site(s)
and the part has 32600*, an error that now names the cell and says the
sites were refused rather than missing (`PlaceError::NoLegalSite`).

| Claim | Status | Source |
|---|---|---|
| the tree computes what the chain did | **checked**: the golden's simulation before and after | `testdata/synth/mem_regs.rtl` |
| a shared adder answers what the two did | **checked** exhaustively at 4 bits, all four add/subtract combinations, mapped, legalised and packed; **proved** at 13 bits | `a_chosen_sum_shares_a_chain_and_is_still_right`, `a_chosen_sum_is_proved_equivalent` |
| a packed lane's generate is its own table's `O5` and its propagate that table's `O6` | **checked** structurally — a simulation cannot see which pin a net leaves by, and a mutation swapping the halves passed it until this was added | `generates_come_off_their_own_o5` |
| the pool rule refuses an idle `O5` and allows a flip-flop reading its own lane's | **checked**, each with a mutation that fails it | `a_wire_nothing_routes_into_carries_only_what_drives_it` |
| a design using it routes and every bit decodes | **checked**: `sel ? a - b : c + b` on eight bits, eight lanes paired, 0 bits unexplained | by hand, `reticle fpga --bitstream` |
| `<L>CY0` set selects `O5` | **quoted** | prjxray `013-clb-ncy0` |
| it works on a part | **not checked** | — |

On the Husky: 39,026 lookup tables, 8,171 pairs of which 2,051 are carry
lanes, **30,855 sites of the 32,600** — the first build that fits.

## NewAE's ChipWhisperer-Husky: the whole design, and where it stops

Every primitive section above was found by building NewAE's Husky
gateware, an XC7A35T-FTG256 design of about 23,300 lookup tables in
Vivado's hands. [`examples/husky/`](../examples/husky/README.md) is the
recipe: stand-ins for its Vivado IP cores, its pins, and the command
line. It elaborates, synthesises and maps in about 25 seconds. On
2026-10-16 it then **stopped at placement**: 35,176 `LUT6` and 27,618
flip-flops against a die this backend offers 32,600 of each, because it
placed one function per lookup table and four flip-flops per slice of
the eight. With the two sections above it fits — 30,855 lookup-table
sites — and on 2026-10-17 placement then stopped in the legaliser, on
`oadc.U_reg_openadc_adcfifo.ddr_la_start_address$ff$ff7`, which found no
flip-flop site it may take: every free one was refused by a shared pin or
a tile's pool, not missing. Counted by refusal (`SiteRules::refusal`,
which the error now reports): of 8,926 free, 6,214 for the slice's clock,
876 for its clock enable and 1,836 for `D`'s wire — control-set
fragmentation in the legaliser, measured. The guess before the
count was a shortage of sites from offering four flip-flops per slice
of the eight; with 8,926 free, it was not that.

**That last sentence was half wrong**, and counting control sets is what
showed it. Grouped by clock, clock enable, set/reset and its kind, the
27,618 flip-flops made 2,764 control sets, 2,249 of them a single
flip-flop; at four per slice they need at least 8,779 slices, and the
part has 8,150. No legaliser could have placed it. 2,051 of the
singletons were `esad`'s `counter_incr` bits, each reset by its own
one-input lookup table inverting `compare_en_r[i]`: the flip-flop
mapper's inverter cache was keyed by whole nets, and a part-select
missed it every time, so counter *i*'s eight bits had eight reset nets.
Keyed by part too (`a_bit_of_a_vector_is_inverted_once_for_every_flip_flop`),
the design has 1,014 control sets and needs at least 7,278 slices at
four per slice, 3,936 at eight. The legaliser then charges a cell
`OPENING` = 4 tiles for putting a signal on a shared pin of a slice
nobody uses yet (`the_legaliser_joins_a_slice_before_it_opens_one`),
which took the clock refusals at the stop from 6,214 to 1,056, measured
before the inverter fix; with both, legalisation completes. The
README has the measurements and what is checked and what is not.

## Why a Husky build took hours, and what it takes now

Once the design fitted and legalised, a build ran for hours with no
output, and "it is slow" was all that could be said. Two things made it
something more. `--timing` now laps every stage of the 7-series flow and
prints each routing pass as it ends (`RouteOptions::on_iteration`). And
a sampling profile: no profiler is installed on the machine this was
measured on and `ptrace_scope` is 1, so the build was started through a
wrapper that calls `prctl(PR_SET_PTRACER, PR_SET_PTRACER_ANY)` before
`exec`, and `eu-stack -i -s` took a stack every two seconds from a
release build with line tables. Each finding below is what those
samples said, in the order they said it, measured on 2026-10-17.

| Where | What it was | Fix |
|---|---|---|
| analytic solve | all 61 samples in `Sparse::add`: a net is a clique, and a 13,000-pin clock or reset net is 10⁸ pairs, each added with a search along its row | a net of more than 64 pins is the equivalent star (`a_star_net_solves_to_the_clique_it_replaces`); hours to seconds |
| annealer | most of its samples cloning the whole placement to propose a macro move | the macro's members lifted off and put back |
| annealer | the legality check walking every pool of the tile arrived at, about twenty | only the pools the moved sites draw on — and the tile *left*, which it had not checked at all (`a_cell_that_leaves_a_tile_can_break_it`) |
| router | each sink of a net searched from the net's whole tree: quadratic in fan-out | a data net of more than 64 sinks starts from the tree near each sink (`NearTree`); a clock does not, see below |
| router | a distance charge of 0.3 a tile, an iCE40's figure, where a 7-series path cost 1.23 nodes a tile: every search flooded | 2.0 (`xray::ASTAR_WEIGHT`); the first 5,000 nets went from 553 s to 16 s |
| router | the first pass charging for congestion: late nets paid for wires early ones took and flooded, 700,000 visits a net | the first pass free, as VPR's is |

**The near-tree search was pushed once with its gate failing, and
reverted.** Applied to every net, it routed a clock from the clock leaves
near each pin, and a 7-series leaf also drives the slices' bypass
inputs: the shift register of `fpga_xray_wide` no longer converged, six
`BYP_ALT` wires shared after forty passes. Kept to signals barred from the
clock network, it passes. The gate had said `CHECKEXIT=101`; the number
was misread, which is the mistake the gate's instructions warn about.

**A bounding box was a regression until it was drawn round the right
wires.** Drawn round the terminals' tiles it left a 7-series MMCM's DRP
pins — a site one tile wide whose interconnect is fifty rows of it —
outside their boxes, their searches failed and flooded the box before
retrying without, and the first pass took five times as long. It now
takes in the wires two hops from each terminal, applies from the second
pass, and a signal whose bounded search fails once is not boxed again.

Where a Husky build stood with all of it, on 2026-10-17:

| Stage | Time |
|---|---|
| synthesis and mapping | about 25 s |
| carry legalisation, pairing, the graph | about 25 s |
| placement | 220–290 s |
| routing, first pass | about 70 s |
| routing, the second pass | **over an hour**: 65,000 of its 70,000-odd nets in 68 minutes; the overuse then *grew* pass on pass, 162,000 nodes to 422,000 over five passes of two and a half hours each |

And on 2026-10-19, after three more found the same way. Carry
legalisation built a bit-level view of the whole module for each of the
1,681 chains, to ask it one thing the planning view already knew (15.8 s
to 1.3 s). The routing graph hashed `(x, y, name)` to resolve both ends
of every pip of every tile, though a tile type's pips are the same in
every tile of it (4.9 s to 0.7 s on `blink_carry`'s region). And the
annealer found a macro's members through hash maps keyed by site, which
are arrays now (`SiteMap`; placement 285 s to 237 s side by side). Each
left the result as it was — `blink_carry`'s bitstream byte for byte, the
Husky's wirelength to the unit:

| Stage | Time |
|---|---|
| synthesis and mapping | about 25 s |
| carry legalisation, pairing, the graph | about 6 s (the graph 0.8 s, from 5–7) |
| placement | about 240 s |
| routing, the first pass | about 40 s |
| routing, the later passes | thirty seconds each at first, twenty-five minutes each by the twentieth; see the next sections |

### The next day: the wires cost too much, and the placement was not one

The route was diverging, and the wire classes said why. After the first
pass 457,471 uses of the north hex `NN6END` and 447,063 of the south hex
`SS6BEG` — north and south almost exactly equal, thirteen vertical hexes
a net. Two separate faults were behind it.

**A wire cost one per tile it crosses.** The loader gives every wire
span zero and joins its pieces with bit-less pips (this module's first
mismatch), so a hex line is seven nodes, and at one apiece a tile cost
more than a node: a path of 118 tiles cost 145. The UltraScale+ flow had
met exactly this (`Board::node_bases`) and the 7-series flow never took
the fix. `XrayFabric::node_costs` makes a node only bit-less pips enter
free; and the distance estimate, which scales by a node's own base
cost, now takes one for a free node, which had made every piece of every
wire look as if it stood on the sink (`route::heuristic_base`). The
second pass went from about 85 minutes to about 220 s.

**And the placer had thrown its analytic solve away.** Reported now
(`PlacementReport::displacement`): legalisation moved a cell **sixty
tiles** on average from where the solve had put it. The solve piled the
cells about the middle, the legaliser took sites outward from there in
the order of the targets, and an anneal that starts one tile wide —
which the range limiter was meant to widen, and did not: one tile at the
first temperature and one at the last — took the wirelength only from
4,176,953 to 3,948,882, leaving 11,451 nets of four sinks or fewer more
than a hundred tiles long. Two changes:

- the anneal starts at least as wide as legalisation moved a cell
  (`the_anneal_starts_as_wide_as_legalisation_moved_a_cell`): 1,670,844;
- a site kind of 256 cells or more filling over half its sites is spread
  by recursive bisection before it is legalised, keeping the solve's
  order (`spread_dense`), and the kinds it cannot spread — a slice's
  flip-flops, whose sites share a control set — are solved again with the
  spread cells held: 1,288,014 after annealing, 2,144,236 before; a cell
  moves 25 tiles in legalisation.

More annealing is not the next step: 300 temperature steps reached
1,278,228, and twice the moves a step 1,215,133 for two and a half times
the time.

| | wirelength after annealing | routing, overused nodes at the ninth pass |
|---|---|---|
| 2026-10-17 | 3,948,882 | diverging, 422,000 at the fifth |
| anneal started wide | 1,670,844 | 130,508 at the eighth, passes of up to 40 minutes |
| and spread before legalising | 1,288,014 | 82,014, passes of a few minutes to twenty |
| and a carry's flip-flops in its macro | 1,201,682 | 92,621; 59,587 at the seventeenth, passes of ten to twenty minutes by then |

The last row is `registered_outputs`: a flip-flop that registers a
carry's sum or carry-out from the site beside it joins the carry's macro
there, as Vivado packs it, and the 2,946 two-pin nets from a carry to a
flip-flop went from 36.7 tiles long on average to 0.2. Doing the same
for a lookup table and the flip-flop on its lane, the 11,354 nets of
which average 14.4 tiles, stopped legalisation — 9,908 flip-flop sites
free and every one refused for its clock or enable — because two-cell
macros are legalised before the free flip-flops and set slices' control
sets all over the die; that wants clustering by control set first, and
is not done.

The route now converges, and too slowly to finish: the overuse falls by
about seven per cent a pass, and from 80,000 nodes that is well over a
hundred passes. By the ninth pass nearly every overused node carries
exactly one signal too many, and they are every class of wire — hexes,
doubles, bypass inputs — so this is not a bottleneck but demand a little
above what the fabric has, everywhere: the placement is still too
spread for a design this full. A two-pin net is 11.3 tiles long on
average, and nets of two to four sinks 29.3. The congestion charge now
grows by VPR's 1.3 a pass rather than 1.8 (`xray::PRESENT_GROWTH`),
which reached the same overuse in two thirds of the time.

### Two days on: fewer lookup tables, and two triggers that were constants (2026-10-19)

The run above was left going. It reached the 38th pass after eighteen
hours with 46,347 nodes still overused, falling by under one per cent a
pass: demand above the fabric, as said. So the next question was what
the demand is, and the answer was mostly the mapper's, not the
placer's. Counted by the hierarchy each lookup table reads, three kinds
of logic were far larger than what they compute:

- **A register written a byte at a time.** `registers[bc*8 +: 8] <=
  reg_datai` under a bus address leaves `d = {bc == 3 ? x : r[31:24],
  …, bc == 0 ? x : r[7:0]}`, and enable extraction only knew a `d`
  that is one multiplexer. Every bit's hold multiplexer was a lookup
  table: a bank of sixteen 64-bit registers was 1,642 of them, and is
  756 with each byte its own register on its own enable
  (`ff_opt::split_by_slice`). The Husky went from 33,636 `LUT6` to
  26,751.
- **A counter that restarts at its increment**, each of `esad`'s 256:
  `if (restart) c <= {0, inc}; else if (~&c) c <= c + inc;`. As an
  array element the hold is one multiplexer further down than enable
  extraction looked, and a reset value only some of whose bits are
  constant was not a reset at all, so every bit chose between the
  restart and the sum. Found through the tree (`hold_split`) and split
  by the constant bits (`split_by_reset`), it is 24,924 `LUT6`.
- **A field at a stride that is not a power of two.** The clock-glitch
  module picks one of 32 13-bit glitch lengths as
  `all_max_glitches_reg[glitch_count*13 +: 13]`, which was cellified as
  a shift of the 416-bit register by the product — a barrel shifter over
  every amount up to 416, since the mapper cannot see through the
  multiplication. A model of it was 1,191 lookup tables, and as a
  32-way multiplexer of constant slices (`cellify::select_by_stride`) is
  234. The Husky maps to 23,967 `LUT6`.

Looking at those found a fault, not a cost. **An unpacked wire array
was `x`.** `wire [W-1:0] min_wait [0:N-2]; assign min_wait[i] = …;` is a
memory written by continuous assignments to its elements: `dce` woke a
memory's writers through its ports only and deleted the assignments,
`mem_scalarize` read a word only an assignment writes as one nothing
writes, and removing a memory renumbered the rest in the ports alone, so
a surviving assignment named whichever memory took its id — on the
Husky, a 6-bit FIFO given a byte. The trigger sequencer's wait windows
and TraceWhisperer's match patterns and masks were therefore constants
in every earlier build, and nothing said so; nothing could, since the
mapped-netlist check starts after synthesis and the bit-level checks
after mapping. Fixed, they cost 77 lookup tables. The synthesis golden
`wire_array` is what would have caught it: its behavioural self-check
reads `xx` where the reference reads a value.

Tried and dropped: cutting a variable part-select's offset to the bits
that reach inside its base, since an offset past the end reads `x`.
Alone, `r[bc*8 +: 8]` of a 32-bit `r` with a seven-bit `bc` went from 24
lookup tables to 8; inside the Husky's `case` of registers it was 35
*more*, and in the IP library a dozen fewer on one block and two more on
another. Not kept.

**A register written in part, through multiplexers** (11 December 2026,
from the H.264 decoder's fifth round). `split_by_slice` takes a `d`
that is a concatenation of `cond ? value : q[slice]` at its top. A
register written in part under several conditions, `if (a) r[7:0] <= x;
if (b) r[15:8] <= y;`, or inside a `case` whose arms write different
fields, does not reach `FfOpt` that way: process lowering makes it a
tree of multiplexers (and a `case`'s `pmux`) over concatenations, some
bits of which are the register's own, and enable extraction took one
enable for the whole register and left a choice per bit between the bit
and its new value. The decoder's round split such registers by hand in
the RTL and got 806 lookup tables back from `h264_intra` alone
(`ip/video/h264_dec/README.md`, *The fifth round*). `ff_opt::split_by_hold`
does it in synthesis: the register is cut where the shape of `d`
changes, at the boundaries of the concatenations and slices down its
trees, each run is given the enable and value `hold_split` would give a
whole register, and runs with one enable are one register again. A
`pmux` with an arm that holds loads under the OR of the other arms'
selects, and its value is a `pmux` of what those load — or that value
alone where every loading arm loads the same, which was most of them:
before that case was taken, `h264_intra` came out at 2 915, after it at
2 731.

Measured by builds of this tree before and after it, `--speed-grade 2
--report`, LUT6 (flip-flops as they were, within a few):

| | before | after |
|---|---|---|
| `h264_intra`, the sources before the hand split (`61939294^`) | 3 478 | **2 731** (by hand: 2 672) |
| `h264_parse`, today's sources | 12 208 | **10 345** |
| `h264_recon`, the round's starting sources (`d8ff0f92`) | 11 157 | **10 237** |
| `h264_recon`, today's | 8 904 | **8 725** |
| the Constrained Baseline decoder's harness, `d8ff0f92` | 22 489 | **21 465** |
| the same, today's sources | 20 142 | **20 090** |
| `rv32i`, `sdram_burst`, `i2c_master` | 1 405, 1 705, 76 | **1 373, 1 693, 66** |
| `riscv_clint`, `riscv_plic`, `uart16550`, `usb_device_fs`, `spi_master`, `h264_deblock`, `h264_itrans4` | | unchanged |

The "before" figures of the two harness rows are the decoder README's
own, to the table, which is how the measurement was checked. What the
hand split still does better (`h264_intra`, 59 tables) it does from
knowing what the flow cannot: that `cg`'s edge bytes and its inner ones
are two disjoint sets, written by two conditions no proof here relates.
The cost is enables: the Baseline harness has 645 distinct clock-enable
nets where it had 527. Routed (grade 2, timing-driven, seed 1,
10 ns asked), `testdata/fpga/rv32imac/rv32i_harness.v` went from 1 413 to
1 381 lookup tables with its 11 enable nets unchanged, and from 9.43 ns
(14 endpoints over 9.0) to 9.49 ns (39): one placement each, so two
placements and not a measurement. Both builds: every set bit decoded
(101 902 and 101 138), 0 unexplained, no tile without a segbits file, no
frame with a wrong ECC, and the arcs the bits select exactly the
router's.

The Constrained Baseline decoder, routed the same way at 9.0 ns asked
(the command of `ip/video/h264_dec/README.md`, *The fourth round*),
before and after on one base (`5d890683`): 20 142 → 20 090 lookup
tables, 527 → 645 enable nets, 39 610 → 39 560 signals routed, all of
them; **9.60 ns (7 endpoints over 9.0, the parser's bit window latest)
→ 9.73 ns (9 over, the CAVLC block's `d_signs` latest)**. The before
column is the README's fifth-round figure to the endpoint. One seed
each, so 0.13 ns is two placements and not a measurement of the
enables; it was not separated further. Both: 1 398 581 and 1 392 063
set bits decoded, 0 unexplained, no tile without a segbits file, no
frame with a wrong ECC, the arcs exactly the router's and the block RAM
ties.

`tests/synth_partial_writes.rs` holds four shapes of it, each simulated
against its source and each checked to have no flip-flop choosing
between its own output and something else through multiplexers; all
four fail that with `split_by_hold` disabled.

**A place computed from several indices** (2026-11-27, from the H.264
decoder's work). `select_by_stride` takes one index times one stride; a
power-of-two stride it leaves to the shifter, whose amount then has
constant low bits the mapper sees through. Neither covers a sum:
`x[128 * r + 32 * w +: 32]` of a 512-bit register was 1,440 lookup
tables, `x[8 * i + 8 +: 8]` 263, and a *write* at such a place was far
worse, since the frontend hands `n[o +: P] = d` over as `P` one-bit
writes, each lowered as two shifts the width of `n`:
`n[128 * r + 32 * w +: 32] = d` into 512 bits was **49,713**. That is
what `h264_deblock` was made of when it was first written, at 205,796
lookup tables, and its author rewrote it to turn its registers under the
edges instead (6,432). The comment in the commit that did it, "the flow
builds part-selects at computed offsets as shifters across the whole
vector", was right.

Now a select (`cellify::select_by_value`) or a run of one-bit writes
(`proc::exec::assign_bits_by_value`) at a place that reads eight bits of
nets or fewer enumerates them: the place is worked out with
`synth::eval` for each value they can take, and a read is a multiplexer
tree of constant slices, a write a choice per bit of what it held and
what lands on it. A bit of a net read through a slice counts alone, so
`s[3:0]` is four bits however wide `s` is. It is taken only where the
values name at least half as many distinct places as there are values:
`n[a + b] = d` with two four-bit indices names 31 places with 256 values,
and two shifts are 49 lookup tables where a choice per value was 199.
Measured on `xc7a100t-ftg256`, before and after:

| design | before | after |
|---|---|---|
| `x[8 * i + 8 +: 8]`, 128 bits | 263 | 32 |
| `x[8 * i + 7 -: 8]`, 128 bits | 255 | 32 |
| `x[128 * r + 32 * w +: 32]`, 512 bits | 1,440 | 128 |
| `n[8 * i + 8 +: 8] = d`, 136 bits | 3,349 | 128 |
| `n[128 * r + 32 * w +: 32] = d`, 512 bits | 49,713 | 512 |
| `v[8 * i + 8 +: 8] <= d`, a register | 3,349 | 16 |
| `h264_deblock` as first written (`9c6ee118`) | 205,796 | 9,419 |

The shapes before are left as they were, for a read and for a write: a
plain index, an index above constant zero bits (`IFACE[{j, 3'b000} +: 8]`),
a power-of-two stride, a non-power-of-two one, a sum whose values repeat
places, and for a write `r[i +: P]` at a plain `i` and the aligned
`r[x * 8 +: 8]` (`assign_aligned_part`) build exactly what they did. *The
first version enumerated those too*, where its indices read eight bits or
fewer: the gate's footprint table then moved for eleven blocks, the USB
cores among them, some by a few lookup tables up and some down, with a
level of depth gained or lost here and there — no gain worth changing
netlists that have been on a board for, and their synthesis is checked by
nothing independent of the lowering this changes. Narrowed to arithmetic
places, the table moves for `jpeg_quant` and `mjpeg_enc` alone (314 to 296
lookup tables at four inputs; the zig-zag order's read of `blk[nat]`). `tests/fpga_computed_selects.rs` maps each
row above but the last and simulates the netlist against the source, the
source through the simulator's own reading of the select. The last row is
not a test: the deblocker's old source is in the history, not the tree.
Its *before* was measured again with the flow of the commit before, and
agrees with its author's figure; that build also failed, on a sum of
products left undriven (`lb_addr`), the fault `fpga-vivado-parity.md`'s "A
sum with a product too small for a block" describes, and the *after* is
with that fixed. The 9,419 is the mapped netlist's, not a placed one.
An array element `a[i]` at a computed index is not part of this; a
register array that is not a memory reached the mapper as a multiplexer
already (`a[i + 1]` and `a[2 * i + 3]` of sixteen bytes, 217 lookup
tables with the writes and a reset).

Before the odd stride, with the pairing, 28,523 functions took 22,447
sites, from 30,855: 69 per cent of the die, from 95. Placement took
239 s, from 361. With it, 27,158 functions take 21,217 sites.

The route, measured on the netlist before the odd stride against the
run of the day before:

| pass | 2026-10-17's netlist | 2026-10-19's |
|---|---|---|
| 1 | 163,828 overused, 3,291,352 pips | 137,592, 2,585,698 pips |
| 9 | 92,621 at 931 s | 49,754 at 580 s |
| 14 | 67,291 at 2,586 s | 30,609 at 1,060 s |
| 20 | 55,116 at 9,796 s | 20,644 at 4,121 s |

It converges faster and further, and **it still does not finish**: by
the twentieth pass it falls about five per cent a pass, and the passes
grow, from thirty seconds to over a thousand, while the overuse they
work on shrinks. Each pass now reports the signals it rerouted and the
nodes its searches visited (`Iteration::rerouted`, `visited`), so a
late pass can say whether it is doing more searches or longer ones.

They said longer ones: from pass 3 to pass 14 the signals rerouted fell
from 45,117 to 26,255 while the nodes visited rose from 126 million to
1.6 billion, some sixty thousand a search. Two things were tried
against that, and one thing found on the way that mattered more.

- **Keeping a congested signal's legal branches** (VPR does it for its
  high-fan-out nets): rip up only what crosses an overused node and
  search only for the sinks that cut off. It saved three per cent of the
  visits by the tenth pass and none by the fourteenth, at the same
  overuse, because most rerouted signals here have two or three sinks
  and the work is in each search, not in their number. Not kept.
- **A smaller history factor.** History grows by one each pass a node
  is overused and never decays, so whole regions stay dear after they
  are free and the searches flood round them. At 0.2 a pass visits a
  third of the nodes and converges more slowly per pass;

  at equal time it is ahead throughout, but not by much. On the
  placement below, at about 8,300 s of routing, the default 1.0 had
  12,437 nodes overused, 0.5 had 11,659 at 8,749 s and 0.2 about 11,300.
  Seven to ten per cent, with every setting still falling four or five
  per cent a pass by then and the passes twenty-five minutes long: not
  the lever, and left at 1.0.

**And the odd stride made the route worse**, from the first pass,
though it took 1,241 sites out. Not its logic: `spread_dense` spread a
kind once its cells filled **half** its sites, and with the smaller
netlist 15,612 spreadable lookup tables against 32,600 sites no longer
did, where 16,842 had. Legalisation then moved a cell 48.3 tiles where
it had moved one 20.9, and the wirelength after annealing was 1,184,807
where it had been 927,882. The threshold is a third now
(`place::SPREAD_FROM`): 20.1 tiles and 889,405, and at the thirteenth
pass 27,658 nodes overused where the unspread placement had 48,126.
At zero the carry chains are spread too, with their macros' flip-flops,
and flip-flop legalisation stops on control sets.

Where it stands, with all of that: 14,766 nodes overused at the
twentieth pass after 4,336 s, 11,962 at the twenty-fourth after
10,277 s, and that pass visiting 5.7 billion nodes for 10,144
signals, some 560,000 a search — a search floods its whole
box, because what blocks it is at its sink. It will not finish in forty
passes. What would change that is fewer signals fighting for the same
wires, and the largest thing the backend leaves on the table there is
**half of every slice's flip-flops**: Vivado puts 6,700 of the Husky's
26,000 in the `A5FF`..`D5FF` this backend does not offer. Their `D`
comes from the bypass input with `<L>5FFMUX.IN_B`, which is checked
here against NewAE's bitstream (in all 1,219 `CLBLL_L` slices where
Vivado set `IN_B`, the slice's `AX` is driven; with `IN_A` it is often
not, so `IN_A` is the other source, `O5`), and their `Q` leaves only
through the output mux the carry and `O5` also use — which is what a
placer would have to know before it could be offered them.

**They were offered, and it was not enough.** With the five-input
flip-flops as sites — `D` off the bypass input, `Q` out through the
output mux, their own `ZINI` and `ZRST` — and a placer rule that two
outputs whose one way out of the tile is the same wire carry one signal
between them, `blink_carry` and the IO-register design placed, routed
and decoded with nothing unexplained, and the Husky had 65,200
flip-flop sites where it had 32,600. Its route was no better: 33,469
nodes overused at the twelfth pass against 30,973, and a wirelength
after annealing of 930,313 against 889,405. More sites a slice do not
shorten the net from a lookup table to the flip-flop it feeds unless
the placer puts the two together, which is the clustering by control
set that is not done. And offering them would move the flip-flops of
the two designs a person has watched work on a Basys 3. Not kept.

### Three days on: it routes (2026-10-20)

The question the last section left was *what the demand is*, and this
time it was asked of the route itself and of Vivado's bitstream rather
than of the netlist. Three measurements, each of which changed what was
worked on.

**Which wires ran out.** Counted by class at each pass (a wire's name
with its digits taken off), the overused nodes of the second pass were
`BYP_ALT` 14,554, `FAN_ALT` 14,543, `FAN_BOUNCE` 12,944 and the doubles
after them; and **used**, not overused, the first two were 48,764 and
48,478 signal-nodes over 45,200 nodes each — more than one signal per
wire across the whole die — while the bypass pins they exist to feed
carried 10,701. The router was using the slices' input-side local wires
as general detours, and nearly every slice wanted all its bypass inputs.

**What feeds the flip-flops.** 16,988 of the netlist's 27,618
flip-flops are fed by another flip-flop and 4,621 by a carry; 3,952 by a
lookup table's `O6` and 1,948 by an `O5`. Filling 85 % of the four
flip-flop sites a slice was offered, wherever there was room, nearly
every one came in on a bypass input. Vivado's
bitstream of the same design, decoded (`<L>FFMUX` and `<L>5FFMUX` per
lane, and each lookup table's `INIT`), puts 8,475 flip-flops on their
own lane's `O6` and 1,963 five-input ones on `O5`, 4,769 five-input
ones on the bypass input, and uses 3,808 tables as nothing but a wire
into the flip-flop beside them (an `INIT` that is one of its inputs). It also routes the whole design in about
300,000 configured interconnect pips; this flow's route used 570,000 to
630,000 in its early passes.

**Where the wire went.** Per net, after annealing: two-sink nets 32.8
tiles of half-perimeter on average, and the longest of them almost all
`esad`'s reference-sample chain — `nextrefsample_short[i] <=
nextrefsample_short[i-1]` for 256 stages, each stage also read by its
own counter — at 60 to 70 tiles between neighbouring stages. A chain
that long, scrambled across the die, is not something the anneal's
few-tile moves at a low temperature can undo. Legalisation moved a
cell 20.2 tiles on average, and the 17,333 flip-flops outside any
macro 35 tiles: one quadratic solve, one spread of the lookup tables,
and a second solve of the flip-flops around them piled the flip-flops
where the lookup tables had been.

So, in the order they went in:

- **Global placement** (`place::global_place`). SimPL in its plainest
  form: thirty rounds of spreading every kind over its own sites by
  bisection and solving again with each cell drawn to where it was
  spread, harder each round, from a Jacobi-preconditioned solve warm
  started from the last. Legalisation's displacement went from 20.2
  tiles to 5.5, the flip-flops' from 35 to 12.8, the reference chain's
  links to about 30 tiles, and the wirelength after annealing from
  964,496 to 636,749; overuse at the sixth pass from 71,569 to 48,589.
  Pulls of 0.01 to 0.5 and 30 to 60 rounds, measured before the
  flip-flops were spread with the rest, all landed between 639,724 and
  703,803. It replaces the one spread only where that spread ran: a
  design with no kind a third full and 256 cells strong is placed as
  before. (A fifth since the Husky Plus: see the section after this.)
- **The five-input flip-flops, and a lookup table's flip-flops with
  it.** `A5FF`..`D5FF` are offered, `D` from the bypass input (`IN_B`,
  checked before) or from the lane's `O5` (`IN_A`, the other source of
  the mux, and Vivado's use of it: 1,950 lanes with `FFMUX.O6` and
  `5FFMUX.IN_A` together). And a lookup table now takes the flip-flop
  its `O6` feeds, and the five-input one its `O5` feeds, into a rigid
  macro (`place::registered_tables`) — one slice, so only on one control
  set, and not an `O5` that also leaves the tile, whose one way out is
  the output mux the five-input flip-flop's `Q` needs. On the Husky that
  is 5,722 tables. Offered alone the five-input flip-flops did nothing
  (the previous section); packed, the lookup-table side of the
  congestion went, and the legaliser needed two more things: a macro
  pays the same penalty for opening a slice that a lone flip-flop does,
  and the penalty is sixteen tiles, not four — spread flip-flops reach
  every slice in turn, and at four the flip-flops of a clock of their
  own found 36,991 of 37,765 free sites in slices another clock held.
  On iCE40, whose logic cell is a table and a flip-flop, the same rule
  packs them as nextpnr does: `blinky_ice40` and `carry_ice40`'s goldens
  moved, and still route and decode.
- **A lookup table's inputs are the router's to choose**
  (`RouteOptions::equivalent`, `xray::lutswap`). The six inputs are one
  function of whatever arrives, and each input's own multiplexer takes
  only some of the tile's wires, so a router held to the pin the mapper
  named has to bounce to it. A sink on a table input may now end on any
  of the table's inputs that carry a signal or that its truth table does
  not read, and nobody holds; afterwards each moved table's `INIT`, its
  connections and the netlist's pins are rewritten, before the route is
  checked or anything written. An input tied to a constant the table
  reads stays — a `LUT6_2`'s `I5` is high because an unrouted input
  reads one here. So does the second of two inputs carrying one signal
  (2026-11-09): the router ends a sink on an input of its class that no
  other signal holds and that is not in its own tree, and the other
  input of the same signal, not yet routed, was neither; `sdp_65536x4`'s
  read multiplexer had the first ended on the second's input and the
  second on its own, two sinks on one input, and the build stopped
  (`` `$lut4` has two signals routed to one input ``). And a table
  that drives `O5` keeps its `I5` whatever its truth table reads
  (2026-12-10): a pair of two equal functions — every lane of a negation
  on the carry chain, `S = DI = ~x[i]`, and any two duplicate tables —
  has equal halves, so does not read `I5`, and was offered `A6`; where
  the router took it, `O5`, which cannot see `A6`, became a constant.
  An XC7A100T board's processor converted negative integers to floats
  wrongly while the RTL and the mapped netlist simulated right; the
  routed netlist showed it (`tests/fpga_xray_routed.rs`,
  `testdata/fpga/negate`). Measured on one placement with a first version of it:
  13,731 nodes overused at the thirteenth pass without it, 9,698 with
  it, and the later passes cheaper. Vivado's 3,808 tables that are only
  a wire, a flip-flop's way in through the table's own inputs, are not
  done. `tests/fpga_xray_lutswap.rs` re-derives what each moved table
  of a routed Basys 3 design must compute from the pins alone and
  compares all 64 entries.
- **A congested signal's box grows** (`route::BOX_GROWTH`). Three tiles
  around its terminals, VPR's, held the last hundred-odd overused nodes
  where they were: the route fell to 110 by the 43rd pass and stayed
  there until the 87th, because a box widened only when a search found
  no path at all and a congested path is a path. Grown by a tile each
  pass a signal ends on an overused node, the route converged at the
  48th pass, in 2,781 s of routing, where it had needed 87 and 4,383 s.
  The pass limit for this fabric is 100 (`xray::ROUTE_PASSES`).

**And then the clocks.** The first route to converge was refused by the
flow's own check: 99 flip-flops' clock pins came in off general
interconnect, `FAN_ALT5` to `FAN_BOUNCE5` to the slice's clock wire, a
hop before the pin, instead of off a leaf of the clock network. The
network is a cost the router prefers, and a preference loses to
congestion. A signal the network carries may now enter the wire in front
of a clock pin only from the network (`RouteOptions::network_entry`,
`XrayFabric::clock_pin_entries`); the refusal, for whatever else trips
it, now names the wire each pin came in on. With it the route converged
at the 59th pass, and every one of the 27,882 clock pins a global buffer
drives arrived on the network.

**Two checks that had not been there.** A slice has one `FFSYNC` and
one `CLKINV` for its eight flip-flops, and the model gives each
flip-flop a bel of its own, so an `FDCE` placed beside an `FDRE` became
synchronous with nothing to say so — written down in `xray::sites` as a
known hazard, and with eight flip-flops a slice and 505 asynchronous and
576 falling-edge ones in the Husky, no longer one to leave. Flip-flops that
share a slice's pins must now agree on both (`place::slice_mode`). And
the flow decoded every bitstream back and counted unexplained bits, but
did not ask, as the ECP5 flow does, whether the arcs the bits select are
the router's: it does now, before writing
(`XrayDatabase::arc_differences`), and `tests/fpga_xray_carry.rs` checks
that it agrees with that file's own reading and that it can disagree.

Where it stands, built by `examples/husky/build.sh` on 2026-10-20: 200 s
to place, to a wirelength of 635,591 after annealing; the route
converged at the 78th pass after 2,956 s; and

    note: 62989 of 62989 signal(s) with a reader routed
    note: 27882 of 27882 clock pin(s) a global buffer drives arrived on the global clock network
    note: decoded: 2103642 bit(s) over 10304 tile(s) into 1290860 feature(s); 0 bit(s) unexplained, 0 tile(s) with no segbits file
    note: the interconnect arcs those bits select are exactly the ones the router chose and the block RAM ties added

Compared by feature class with NewAE's bitstream of the same design,
digits taken off, outside the interconnect: 626 classes against 721, of
which 26 only here — block RAM width and inversion settings, and clock
paths through regional clock wires and a non-dividing `BUFR` that
Vivado's routing did not take. None is a slice's. That says the
bitstream uses no kind of setting Vivado's does not, almost; it says
nothing about whether it computes what Vivado's computes, which only a
Husky can.

Tried and dropped, on the way:

- **A hotter, wider anneal** (`--place-hot-start --place-start-window
  0`): 1,136,561 after annealing, against 964,496. And
  **`--place-effort` did nothing on this design**: the moves per
  temperature are capped at a million, which `n^(4/3)` passes at ten
  thousand cells. Raised to three million, the wirelength fell from
  636,749 to 604,480 and the route was a few per cent ahead pass for
  pass, for more than twice the placement time. Not kept.

### A clock pad's road to its buffer (2026-10-21)

On a Husky Plus the 96 MHz bus clock, `clk_usb` on a clock-capable pin,
went from its pad to its `BUFG` over **133 to 361 pips of general
routing**, 4.4 to 12.4 ns by the routed estimate, a figure that moved
with every placement. Vivado takes the pin's own road: the input logic's
`I2GCLK`, the `HCLK` row's `CCIO` to the clock management tile, its
`HCLK_CMT_CK_IN`, the row's `CK_IN` to the centre, `CLK_HROW_CK_IN`,
and up the buffer cascade (`CASCO`, `CK_BUFG_CASC`, `CK_MUXED`) into a
`BUFGCTRL`. NewAE's image of the 35T Husky sets `HCLK_CMT_CCIO0_ACTIVE`,
`_USED` and `HCLK_CMT_CK_IN0.HCLK_CMT_CCIO0` in `HCLK_CMT_L_X106Y78`
for D4; built here, `testdata/fpga/husky/clock_buffers.v` on the same
pin set none of them. The graph had the road all along — a search from
the pad's `RIOI_ILOGIC0_D` reached every `BUFGCTRL` of one buffer tile,
for a cost of 8 — and the enables (`sites::wire_enable_features`) were
already right, as the Basys 3's W5 showed. Three things kept the clock
off it, found one behind the other:

1. **The estimate.** The router's A\* charges `ASTAR_WEIGHT` per tile,
   scaled by the cost of the node it stands on, and a node that costs
   nothing is charged a full wire (`route::heuristic_base`). The road's
   links are mostly bit-less pips, so cost nothing, so were estimated as
   dear as general routing; its first step, at the pad's own tile, lost
   by the three tiles general routing could gain from there, and the
   search never came back to it. The road's wires now cost what the
   clock network's do, bit-less ones included
   (`xray::is_clock_input_wire`). Read off the `xc7a100t` graph, every
   pip into or out of them: none comes from or goes to general
   interconnect, once three families that share the spelling are left
   out (the row's `*TEST*` wires, `CLK_HROW_CK_INT_<n>_` which general
   routing drives, and `HCLK_CK_INOUT_<L|R>` which the horizontal
   buffers drive). With that alone, `examples/husky/probe` routed its
   clock in 2.18 ns and passed on the part, as it had at 7.68.
2. **The order.** On the Plus it changed nothing: 10.77 ns. A sink's
   search starts from the tree built so far, and `clk_usb` has fifteen
   sinks; the first, in netlist order, was a PLL's `CLKIN2` across the
   die, which the road does not reach (a pad's road reaches the clock
   management tiles of its own clock region only), and its branch of
   general routing passed the buffer column, where the four buffers the
   pad feeds joined it two to six pips away. `RouteOptions::first`
   names pins to reach while the tree is still the pad; the flow names
   a pad's buffer inputs, and not a clock manager's, for that reason.
3. **The half.** Still general routing: the first buffer, routed from
   the pad alone, took 58 pips. The road climbs the cascade from the
   pad's own clock row and reaches the sixteen buffers of that half of
   the die — the search from the pad reached `X78Y103`'s and none of
   `X78Y108`'s — and the placer had put all four in the other half.
   `PlaceOptions::clock_roads` confines a buffer a pad drives to the
   sites the pad's road reaches.

With the three, the Plus's bus clock reaches its buffer in 2.18 ns over
94 pips — `IOI_ILOGIC0_O`, `HCLK_CMT_CCIO0`, `HCLK_CMT_CK_IN0`,
`CLK_HROW_CK_IN_R0`, `CASCO25`, `BUFGCTRL12_I1` — and the other three
buffers branch off at the clock row in two pips each; every bit decodes
and the arcs are the router's.

**It did not make the Plus read its registers.** That build, and the same
placement routed without the road (its clock 12.41 ns late), both read
VERSION as zeros and ECHO as a constant. So the clock's road was not
what stood between this build and a working bus; it is what Vivado
does, and it takes a clock insertion that moved by eight nanoseconds
with the placement out of the question.

### What the bus needs of its inputs (2026-10-21)

The routed estimate was asked what it had not been: for every register
a bus pad feeds, when the pad's data arrives and when the clock does
(each from its edge at the pad, with the input buffer). Of the builds on
the part:

| build | NRD at `reg_read` | its clock | on the part |
|---|---|---|---|
| tdp7 (clock over general routing) | 3.85 ns | 6.80 ns | reads every register |
| tdp7's placement, routed again | 3.99 ns | 7.48 ns | reads, bit 5 lost by burst position |
| the road's first full build | 4.81 ns | 4.62 ns | reads nothing |

`usb_reg_main` registers `~NRD` as `reg_read` and drives the pins from a
read register a cycle after that; the SAM3U samples them when NRD rises,
three cycles after it fell. It launches NRD on the very edge the FPGA must
catch it on: caught one edge late, the data reaches the pins after NRD
has risen. So each of the bus's strobes must reach its register **before**
the clock does — which a long clock insertion gives for free and the
road's does not, and which no constraint of NewAE's states; Vivado's
placement of those registers keeps them close to their pads. The third
build had `reg_read` 73 tiles from its pad.

**Shown on the part.** That build's placement with the eleven input
registers — `reg_read` and its inverter, the address, NWE's and ALE's
first synchroniser stage — moved into the nearest empty slices, 10 to 17
tiles from their pads, and nothing else changed: NRD then arrived 1.64
ns ahead of the clock and the bus came back — VERSION's second byte,
ECHO 0x5A, 0xA5 and 0x20 exactly, OFFSET, SAMPLES, DECIMATE and
GLITCH_OFFSET written and read back. What it still gets wrong follows
the byte's place in a burst (`reg_bytecnt`), which is a path inside the
design and the next thing.

**What does it now** is `set_input_delay`, SDC's, which the constraints
read and the timing model applies: a pad it names launches that long after
its clock's edge, plus its input buffer, less the clock's own arrival at
the register (`xray::timing::CLOCK_INSERTION`, 4.6 ns, the least the
routed estimate gave any of the Plus's bus registers), in that clock's
domain alone. `husky.rcf` gives the bus's inputs a period and a margin
for the SAM3U's clock to output and the routed estimate's error
together, which the part bounds below by −0.19 ns (failed) and 1.64
(worked). It is not NewAE's; it is what their bus needs of a placer that
does not do what Vivado's did on its own.

**A weight was not enough.** With the delay in the model and nothing
else, the timing rounds left `reg_read` where the wirelength placement
had put it, 73 tiles from its pad: they move a cell a few tiles at a
time, and its one connection to the pad is outweighed by the dozens to
its readers. NRD arrived at 5.42 ns, the clock at 4.62. So the placer
turns such a budget into a distance before it places anything
(`place::confine_to_input_budget`): what the period leaves after the
pad's launch, the register's setup and a connection's fixed part, at a
connection's cost per tile — 26.9 tiles for an address bit, 4.4 for
`reg_read` behind its inverter, each of the two hops held to a third. And
the legaliser now takes the cells confined to a few sites first: the
inverter is one half of a `LUT6_2` whose other half feeds six more
registers of four control sets, all held near the same pad, and placed
after cells free to go anywhere they found every site taken. The fewest
sites a cell keeps grows with the cells of its kind held near one pad,
sixteen each.

Three builds, each placed afresh, on the part:

| `husky.rcf` | latest bus input, against the clock's 4.62 ns | on the part |
|---|---|---|
| strobes and address, 2.0 ns | NRD 2.84; write data bit 1 8.89 | VERSION, ECHO (300 of 300), MAX_SAMPLES right; SAMPLES and SAD_THRESHOLD written with bit 1 a one |
| and the write data, 2.0 ns | write data bit 7 4.88 | bit 7 written wrong (ECHO byte 6, 84 of 300); SAMPLES read as zero |
| all of them, 3.0 ns | write data bit 4 5.97 | VERSION, MAX_SAMPLES, SAMPLES (300 of 300) right, every register of the check written and read back; ECHO 7 of 300 wrong, bit 5 of an odd byte |

The write data was first left out, on the reading that `reg_datao`
takes it a cycle after NWE's rise is seen and so has time; the first
build's failing bit was its latest by 0.7 ns, and tdp7, which also
failed SAMPLES, had the same bit latest, so it went in. At 2.0 ns the
budget allowed a register 27 tiles from its pad at the wire model's
0.035 ns a tile, and the routed estimate put the one connection that
used it at 3.68 ns: a pad's own connection costs far more than the fit
says, which is a line through every connection in the design. At 3.0 the
budget is spent before any wire and each register is held to the sites
nearest its pad. That build's write data bit 4 still arrived behind the
clock, by a route that detoured — the router takes no account of timing
— and wrote correctly, so the estimate is not exact either. The ECHO
errors left follow the byte's place in a burst, a path inside the
design (`reg_bytecnt` to `read_data_reg`), which is the next thing.

### Buffers that feed buffers (2026-10-22)

NewAE's glitch module, logic analyser and trace front end each choose
their clock through a chain of `BUFGMUX`es, and the analyser's MMCM output
goes through two `BUFG`s in a row. A buffer's output reaches another
buffer's input only through the cascade between neighbours —
`CLK_BUFG_BUFGCTRL<n>_O` joins `CLK_BUFG_R_FBG_OUT<n>` with no bits, and
that reaches `I0` and `I1` of buffers `n-1` and `n+1` through one pip — or
else over general routing. (**"With no bits" is wrong**: it is what
prjxray's `ppips` file says, read as fact. The join has a bit of its own,
and without it every cascade this flow built was dead; see the next
section.) The placer did not know: the buffers sit in
one column and their wirelength is nothing, so where it put them was an
accident, and the routed estimate of one build had the analyser's two
output buffers joined over 164 pips and its third multiplexer taking the
trace clock over 401 pips and 24.8 ns. On the part, that build's analyser
sampling clock measured 11 Hz where it should be some hundreds of MHz,
and the trace front end's clock was dead.

`place::seat_buffer_chains`, after the anneal, makes each such join one
hop where it can: an unmet join moves one end to a free site the graph
says is one programmable pip from the other, provided every join already
met at that end stays met, or both ends to a free pair when neither has
another. Not a seating of every join at once, which was the first
version: nine of the Plus's buffers are joined by eight, one of them to
three others, and a site has two neighbours, so no seating met them all
and the search moved nothing. Greedily, the next build had every join
but two at 2 pips and 0.14 ns.

What it did on the part is less than that. The trace front end's clock
is still not alive, the glitch module's MMCMs still do not lock with the
board PLL as their source (they lock with the bus clock, and an MMCM from
this flow — two cascaded, with internal feedback, reprogrammed through
its DRP with exactly the words NewAE's software writes — locks on the
part in `examples/husky/probe`'s way of building), and the ADC clock
counted zero in that build where it had counted 29 MHz in the one before.
Each build also loses a different bit of some register now and then: a
placement that moves the read paths moves which of them fails, because
the design's own paths in `clk_usb`'s domain are, by the estimate, about
twice its period. Those are the next things, and the last is the largest.

### The cascade's own bit (2026-10-22)

The glitch module's MMCMs did not lock on the board PLL, and the path
there turned out to have two faults, each found by measuring on the part.

**The PLL's clock never took its road.** The left half of the die names
its clock tile's outputs `HCLK_CMT_MUX_CLK_<n>` where the right half says
`HCLK_CMT_CK_IN<n>`, and the road (`is_clock_input_wire`) knew only the
right half's names. So the placer's walk from the PLL's pad (`D13`)
reached no buffer and held its buffers nowhere in particular, and the
clock went to them over 190 pips of general routing. Fixed, it takes
`HCLK_CMT_MUX_CLK_1.HCLK_CMT_CCIO0` as NewAE's image does. The MMCMs
still did not lock.

**No buffer-to-buffer cascade worked.** The glitch module chooses its
source through two `BUFGMUX`es in a row. Looping the chosen clock out on
the AUX connector and counting it back with the design's own `extclk`
counter (`CW_EXTCLK[2:0] = 0` reads AUX) gave 10.000 MHz and 96.000 MHz
on NewAE's image and nothing at all on this flow's. A probe of three
chains built here, counters on each end, said exactly where:

| chain | sending buffer | receiving buffer, cascade input | receiving buffer, other input |
|---|---|---|---|
| `BUFGMUX` → `BUFGMUX`.`I0` | 10.0 MHz on its own line | 0 | 96 MHz |
| `BUFGMUX` → `BUFGMUX`.`I1` | — | 0 | 96 MHz |
| `BUFG` → `BUFG` | — | 0 | — |

— the same with the cells forced onto the very site pairs NewAE's image
cascades through (2 → 1, 15 → 0, 11 → 12). The buffer tile's decoded
features were Vivado's for the same pairs, pip for pip, and every bit
of this flow's bitstreams decoded. **Both checks passed on a fabric
configuration that could not work**, because what was missing is a bit
the database does not name, so neither check could see its absence.

What found it was reading raw bits rather than features. NewAE's image
sets frame 26, bit `16n + 14` of the top buffer tile for buffers 1, 2, 11
and 15, exactly the four whose outputs it cascades, and for no other.
No `segbits` entry has it, in the buffer tile or the `INT_R` tile whose
words it shares, and this decoder had been counting it among NewAE's
image's unexplained bits all along — 39,853 of them, which "every bit
decodes" on this flow's own output says nothing about. Then, on the
part:

- NewAE's image with `26_190` (buffer 11 → 12) cleared: the glitch clock
  from the PLL stopped, and the bus clock through the same multiplexer
  did not.
- The probe with the bit set on its three sending buffers: all three
  cascades carried 10 MHz.
- A cascade forced into the bottom buffer tile (5 → 6), which NewAE's
  image has none of, built with the bit: 5 MHz.

So `xray::bufg::cascade_enables` names it, `CLK_BUFG_R_FBG_OUT<n>_ACTIVE`
— this crate's name, in the shape of the clock tiles' other wire enables
— and the wire-enable rule charges it to every pip on that wire.
`seat_buffer_chains` had counted a cascade as one programmable pip; it
is two now, so a hop is any path whose programmable pips stay in the
sending buffer's tile, which nothing but the cascade does.

**What else NewAE's image sets that the database does not name**,
checked by matching every set bit against `segbits` the way the decoder
does (a measurement of the image, not of what each bit does). That
survey, a script outside the crate, counts 31,530 unexplained bits where
the decoder counts 39,853; the difference is not yet accounted for, and
the rows below are the survey's. A bit in words two tiles share is
counted once:

| where | bits | what it looks like |
|---|---|---|
| word 50 of every frame (`HCLK_*`, `CLK_HROW_*`, `CFG_CENTER_MID` ...) | about 31,000 | the frame's ECC, which Vivado computes and this flow leaves zero |
| `BRAM_L`/`BRAM_R` `27_173` | 131, one in each block RAM tile it uses | beside `EN_SYN` and `EN_ECC_READ`; unknown, and not needed for what was measured: a 1024 × 8 block RAM from this flow on the Plus, one clock, read back 512 random bytes of 512 right with the bit and without it |
| `INT_L` | 2 | unknown |
| `MONITOR_BOT` | 91 | the XADC, beyond what `xadc` derives |
| `RIOI3`/`LIOI3` at the three `ODDR` outputs | 6 | inside the `IOI_OCLKM_<n>` pattern, from a source prjxray did not fuzz. **Named since 2026-11-18**: `IOI_OCLKM_<n>.IOI_IMUX31_<1-n>`, `OCLK`'s own option from the interconnect with frames 28 and 29 turned into 31 and 30 (`xray::iologic::oclkm_from_interconnect`), which this flow now drives as Vivado does |
| `CLK_BUFG_TOP_R` | 4 | the cascade enables above: now named |
| `CMT_*`, `HCLK_CMT*` | 14 | unknown |

The `ODDR`s are the ADC's forwarded clock and the two crowbar outputs.

**Corrected, 2026-11-04: the first row of that table is out of date, and its
reading was right.** The 13 low bits of word 50 are the frame's ECC, and this flow
writes it now: `docs/fpga-vivado-parity.md` has the code and what it was checked on.
One thing the row could not have said: a block RAM frame's ECC bits are zero, so "of
every frame" holds only for the configuration bus.

### Routing for time (2026-10-23)

With the clocks and the cascades right, what the Plus still got wrong
moved with each build: a register bit here, a capture there, the trace
clock. Its own estimate said why — the bus clock's paths, placed, were
about twice the 10.4 ns period — and the router was making them longer
still, because it did not know time existed. `--timing-driven` timed the
placement and not the route.

**Measuring the route.** A pip's delay is in prjxray's
`tile_type_<type>.json` (`src_to_dst.delay`, the slow corner's maximum),
which this crate had never read, its module documentation saying the
file was not in the repository; it is, and `XrayDatabase::node_delays`
reads it. A timing-driven build now prints the routed counterpart of the
placement's estimate, the latest path of each late domain pin by pin,
and what a connection costs against its distance. The first of those on
the Plus, routed as before: **24.62 ns** against 19.27 placed. The
latest path ran from a register to two tables to a reset pin 92 tiles
away, the last connection **16.36 ns** on its own; a probe of the bus
had its read logic 130 tiles from its pin. The cost by distance:

| tiles | mean routed delay | connections |
|---|---|---|
| 0–1 | 0.28 ns | 42,669 |
| 2–4 | 0.54 ns | 18,021 |
| 5–9 | 0.82 ns | 18,417 |
| 10–19 | 1.41 ns | 19,498 |
| 20–39 | 2.62 ns | 24,265 |
| 40–79 | 4.59 ns | 34,001 |
| 80–159 | 7.67 ns | 33,522 |

and fitted by least squares, 0.310 ns and 0.048 ns a tile, where the
placement had been told 0.035 (`xray::timing::WIRE`, now the fit).

**Routing for it.** The router has had VPR's criticality since the
UltraScale+ flow; it gets the placer's own model here
(`route::Timing::paths`), so that each domain is timed against its own
period, with its input delays and exceptions, from each connection's
routed delay. Four things then had to be true before it was usable,
each found by a build that was not:

| without | what the Plus did |
|---|---|
| a criticality exponent | overuse rose from 135k nodes to 183k on the second pass, with the cap at 0.9: every connection at all late weighed delay over congestion |
| an estimate of delay by distance | the sixteenth pass visited 1.9 billion nodes: a node of no delay — every bit-less piece of a wire — estimated the rest of the journey at nothing |
| critical signals rerouted only early | the twentieth pass visited 1.5 billion: reset nets of hundreds of sinks were ripped up whole every pass |
| a high cap on criticality | 31.17 ns at a cap of 0.9 against 21.77 at 0.99: congestion pushed the critical connections into detours |

With all four (`exponent` 8 as in VPR, `tile_delay` 25 ps a tile, critical
reroutes for the first four passes, the cap at 0.99), on one placement:
**26.95 ns routed for congestion alone, 21.77 ns routed for time**. It
takes longer: 48 passes, and the whole build at 7,038 s when routing
ended, against 32 passes and 1,334 s.

**What the part said.** That build, loaded: the clock looped out on AUX
and back now counted 10.000 MHz, as did the glitch source through both
its multiplexers, and the glitch MMCMs locked — but the bus lost a bit
in half its reads, bit 4 of every byte of `SAMPLES`. Its latest path was
not the bus at all: the write data register's broadcast to the design's
registers, one connection 78 tiles and 21.3 ns.

**Why the bus got worse.** A connection's criticality is its slack
against the domain's latest path, and the bus's inputs, which have a few
tenths of a nanosecond to reach their registers after their input delay,
were measured against a register path of 21.8 ns: half critical, and
with the exponent, nothing. The router let them detour. Path analysis
tools measure each **path group** against its own latest — from a pad,
to a pad, register to register — and so does this now
(`place::analyse_paths`), for the placement and the route alike.

**And then it was not the bus.** Built again with path groups, routed
for time: 23.81 ns, against 31.15 ns routed for congestion alone on the
same placement — and on the part, every read wrong somewhere (ECHO wrong
in 300 of 300), worse than any build before it; routed for congestion
alone it could not even be identified. One build each, so that is not a
verdict on path groups. What every build agrees on is where the bits go:
a build with the new fit and no groups lost bit 5 of `SAMPLES` in bytes
0 and 2 and not in 1 and 3 — not a pin, a register. `usb_reg_main`
raises `reg_write` on the same edge that loads `reg_datao` from the bus,
and every register of the design takes `reg_datao` on the next: the
write data's broadcast to the whole die has one period, and it is the
latest path of the domain in build after build (21.3 ns, 78 tiles, to a
trace register). A bit that arrives late keeps its old value, and which
bits arrive late is wherever the placement put the registers at the far
end of the slowest branches. The bus inputs had been the suspects; the
broadcast inside the design is the culprit, and a period of 10.4 ns for
it is what the design needs.

*That last reading was too sure, and for the read lanes wrong: see the
next section. The broadcast is late on paper; what took whole lanes of
the bus was a router told that one kind of wire cost nothing.*

### A lane that read zero: the buffer the delays left out (2026-10-23)

Two builds, two different failures of the same shape. Build M read every
byte with bits 0 and 1 wrong, and `VERSION` as `[0, 88]` where a Plus
says `[2, 88]`; build N, with the FIFO stand-in's crossing registered,
read `VERSION` right and lost bit 5 of every byte. Bit 5 of `ECHO` only
ever came back cleared, never set; `0x20` written read `0x00`; and
`SYSTEMCLK`, a constant, read `00d89805` for `00d8b805` — the same on
every read. A late path flickers. This did not.

`cwusb_dout` is combinational from `read_data_reg` through the
`ADCREAD` multiplexer to the pad, and between reads every module drives
zero, so a lane that never arrives in the strobe reads the zero that was
there before. The pads' report could not see it: it gave each output
pad its latest input, and all eight were the shared enable at 14.91 ns.
Timed per pin (`PadPath::pin`), N's latest data lanes were 0 and 1 at
12.9 ns — not 5, at 11.71. The estimate was wrong about lane 5.

**Reading the bitstream.** Each lane walked back from its `OLOGIC` `D1`
through the decoded features, a node at a time, to the table that
drives it (a scratch tool on `RoutingGraph`; every step had exactly one
switched-on pip into it, so nothing was disconnected). The pads were
configured alike — `IOB_Y0` is the higher-numbered site of a pair, which
is easy to read backwards. The routes were not:

| build | lane 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | wrong on the part |
|---|---|---|---|---|---|---|---|---|---|
| M, pips | **125** | **78** | 34 | 19 | 19 | 26 | 35 | 30 | 0, 1 |
| M, bypass hops | **97** | **51** | 12 | 1 | 4 | 0 | 19 | 13 | |
| N, pips | 31 | 28 | 28 | 18 | 22 | **117** | 28 | 28 | 5 |
| N, bypass hops | 5 | 5 | 11 | 0 | 2 | **90** | 9 | 11 | |

N's lane 5 left its table at `CLBLM_L_X28Y109`, went east along row 111
on `EE2` wires to the IO column, and then climbed **thirty-five tiles**
up `INT_R_X57` to row 146 through `BYP_ALT` and `BYP_BOUNCE`, three
bypass hops a tile, where one `NN6` goes six tiles.

**Why the router chose it.** `node_delays` charged a node the delay of
the programmable pip into it and gave a node only bit-less pips enter
nothing, on the reading that a bit-less pip is the loader's join between
a wire's pieces. Not all are. prjxray times `BYP_BOUNCE0 ->> BYP_ALT5`
at **0.000** ns at every corner, with only an input capacitance, and
`BYP_ALT0 ->> BYP_BOUNCE0` — always on, so bit-less here — at
**0.178** ns: the stage's delay is in the buffer. So the climb cost the
router 25 ps a tile, the tile charge, and an `NN6` about 30. On the
part, ~105 buffered stages are ~19 ns by the database's own figures.
Checked: the timing file's numbers, the routes and the lanes. Not
measured: the lanes' delay itself.

A bit-less pip the file times now costs that delay; one it does not list
is a join and still costs nothing. `tests/fpga_xray_timing.rs` checks
both kinds over a corner of the grid.

**What the part said.** Build O, the same sources routed with the
buffers charged: estimated at 16.55 ns, its latest path now the bus's
shared output enable, which NewAE's constraints give 15 ns. Its slowest
data lane is 13.25 ns, and it is no longer an outlier. On the part, through
NewAE's own `cw.scope()` with nothing worked around: `ECHO` and
`SAMPLES` 0 wrong in 200 each, `SYSTEMCLK` `00d8b805`, `VERSION`
`[2, 88]`, the ADC clock measured at 10.000 MHz, the AUX loop and both
glitch sources counted, and the glitch MMCMs locked. The register bus
works. The whole build took 31 minutes, against 47 for N.

**What it does not do yet: capture.** The ADC's test ramp, armed on a
level trigger and read back, is exact at 8 and 12 bits up to 131,070
samples on NewAE's bitstream. On O every capture times out, with `slow
FIFO underflow` and, for the long ones, `fast FIFO overflow`. That is
the ADC side, which `husky.rcf` does not time, and the FIFO
stand-ins. No earlier build was tested with a capture, so this is not
known to be a regression.

### Captures: a power-up value, a glitch, and a clock that left the network (2026-10-24, 25)

Three faults stood between O's working bus and a capture, and none of
them was where the estimate pointed.

**A flip-flop's power-up value.** NewAE's testbench, run on Reticle's
own mapped netlist (`examples/husky/sim/run_cwhusky_netlist.sh`), failed
as the part did, and the first waveform to leave the RTL's was
`presamp_running` at time zero: declared `= 1'b0`, set synchronously, so
an `FDSE`, which the mapper gave its primitive's default of 1. Every
flip-flop took its primitive's `INIT`; 540 of the Plus's disagreed with
their registers. Fixed in `techcells::set_init`. Checked: the netlist
then reads all 90 samples in simulation, and the part captured short runs
exactly. The bitstream writer was right throughout: it writes `ZINI` from
the cell's `INIT`.

**A glitch.** The FIFO stand-in's gray pointers were an exclusive-or of
the binary ones, sampled by the other clock's synchroniser: the textbook
glitch, which no zero-delay simulation shows and `reticle timing --cdc`
had called an error. Registered on their own side now.

**A clock off the network.** Builds after that, from the same sources
placed differently, never armed: the state machine stayed idle, and the
netlist each bitstream was generated from (`--routed-netlist`) still ran
the testbench correctly. `--timing-endpoints`, which now prints each
clock's spread of arrival and its route to the flip-flop it reaches
last, showed the ADC clock at 1.6 to **16.2 ns** after its buffer. The
route to the latest:

    CLK_BUFG_BUFGCTRL0_O -> CLK_FEED_R_CK_GCLK16 -> ... -> CLK_HROW_CK_MUX_OUT_L4
    -> HCLK_LEAF_CLK_B_BOT1 (X5Y78) -> GFAN1 (X4Y103) -> FAN_BOUNCE5 -> FAN_BOUNCE2
    -> ... (some 300 bounces, a tile at a time up column 4) ...
    -> back onto a clock row through its interconnect input -> GCLK_L_B -> CLK

The router kept a clock off general interconnect only at the wire in
front of a clock pin (`RouteOptions::network_entry`), so a path could
leave earlier and come back. And `XrayFabric::clock_network_use`, which
`--bitstream` refuses on, asked only about the last programmable pip,
which here came off the network: it reported every clock pin on it.

Now a clock pin a global buffer drives is reached over the network alone
(`RouteOptions::network_pins`: once off it, joins only), and the check
asks every programmable pip of the path. Checked on the part, same
sources: the ADC clock's latest arrival 6.4 ns, and test ramps at a
10 MHz ADC clock exact at 8 and 12 bits up to 131,070 samples but for
12-bit captures longer than the slow FIFO.

**Not known**: whether the remaining spread is real. The model charges
each of the four wires of a spine rebuffer 175 ps, which puts the far
clock regions some 4 ns behind the near ones; 7-series clock trees are
built for far less skew than that, and the hold check `--timing-endpoints`
prints is no better than this.

### A critical connection that wound through what was left (2026-10-25)

The latest `clk_usb` path of the build above was a single connection,
the FIFO stand-in's write pointer in `U_hw_bb_trig` to a distributed
RAM's write address: **16.7 ns over 82 tiles and 100 wires**, its route
going east and north on its way west and south. Two causes, found in
that order.

**The router's analysis timed a swapped input at the wrong node.** A
lookup-table input may end on any pin of its table (`xray::lutswap`),
and `Route::moved` says where. The analysis of each pass read the delay
at the sink's own node, which a moved sink's tree does not reach, and so
saw no delay at all; the finished route's report, which honours `moved`,
then found it late. Fixed (`route::sink_delays`). Checked on the Husky
Plus: 17.49 to 17.14 ns, and the route 1,952 to 1,461 s. That
connection stayed.

**Congestion had become dearer than delay.** A search for delay alone
from the same source, on the routing as it ended, found **2.66 ns**.
But the present factor grows every pass, and by the last a wire another
signal holds costs even a critical connection, which weighs congestion
at a hundredth, more than a long way round on wires nobody holds.
`Timing::present_cap` bounds the factor a critical connection's search
uses, as VPR's `max_pres_fac` bounds it for all: it takes the wire, and
the holder is rerouted. Checked, one placement: uncapped 17.14 ns; cap
300 the same; cap 30, 16.63 ns, with that connection off the list. On
the build with the Plus's FIFO depths the cap made the route oscillate,
two critical connections taking one wire from each other for a hundred
passes, so it is lifted when ten passes in a row fail to lower the
overuse; that build then converged in 87 passes at **16.51 ns**, where
the same depths had made 21.5 ns before either fix.

**Tried and shelved**: a repair after convergence, routing each critical
signal again for delay and displacing the signals in its way. It found
the 2.66 ns route; it never made room for it. Displaced signals rerouted
onto free wires failed at their pins, which in a dense tile are fed by a
few wires all held; renegotiated, they cascaded (18,317 signals for one
attempt from the first pass's charge, and an unsettled dozen from the
last). The cap does the same thing inside the negotiation, which is
built to make room.

**On the part**: the default depths' build (16.63 ns) captures as before,
exact to 131,070 samples at 8 bits and to 30,000 at 12; NewAE's suite
passed 9 of 47 tests against 11 for the previous build, the two lost
being segmented 12-bit ramps at 20 MHz, which pass or fail by placement.
With the Plus's depths, 12-bit captures of 131,070 samples were exact two
times in three, and of 30,000 once. What is late there, and the likely
cause, is the write data of the slow FIFO stand-in's 64 block RAMs, half
of the die's: one register drives every one of them. Registering the
memory's write a cycle later (tried, `p1_din` still 16.8 ns) cannot
help, because the delay is the broadcast itself; a stand-in in banks,
each with its own copy of the registers, could.

**Not carried over, and why the latest path is not the one to fix
next.** It is now `USB_WRn` to the `T` of every `USB_Data` buffer,
pad to pad through one table, which `husky.rcf`'s 13.4 ns input delay
(measured for the bus's input registers) makes 6 ns late against
`clk_usb`. NewAE give it `set_max_delay 15 -through` the buffers' `T`,
and Reticle's constraints have no `set_max_delay`. Nor generated clocks:
NewAE declare the ADC clock at 4 ns and its two `BUFGCE` halves as
divided by two. Declared at 4 ns here, in place of the false paths
`husky.rcf` has from those ports, the ADC domain's latest path was 21.2
ns, the ADC data's broadcast to the SAD engine's counters over half the
die, and `clk_usb` went to 19.9 ns.

### Banks, derived clocks, and a subtraction the part disagrees with (2026-10-25, 26)

**The slow FIFO in banks.** The stand-in for the Plus's 72 x 32768 FIFO
fed 64 block RAMs from one write pointer and one `din`. Registering the
write once in front of the memory left `p1_din` at 16.8 ns and the part
worse, because the delay is the broadcast itself. Split into banks of
8192 words, each with its own kept copy of the read pointer and its own
write registers, the late `clk_usb` endpoints in `oadc` went from 1,787
to 145, and test ramps at 8 and 12 bits were exact up to 131,070 samples
six times in six, the first build to capture 12-bit 131,070 at all.
Banks of 4096 crowded the block RAM columns and the route was stopped
after 77 minutes. Checked on the part.

**Clocks the managers make.** A clock manager's outputs were in no
domain and untimed; each is now one, its period derived from its
parameters as Vivado derives it, which times the logic analyser's
observer clock (240 MHz by its parameters; NewAE's software runs it at
384) and the glitch generator's. A pad carrying a declared clock now
launches it, as data, in that clock's domain alone: the analyser samples
`target_hs1` through the clock multiplexers, and that had been the
observer's latest path, 20 ns of 4.17. A manager's fine phase shift is
timed on its `PSCLK`. On the part, with these, the analyser captured at
384 MHz where it had left its FIFO empty (NewAE's `scope.LA` with an
oversampling factor of 4 on `clk_usb`, a manual trigger).
NewAE's glitch tests still find its FIFO empty in their own settings.
*"Each is now one" was true of an MMCM's outputs and of a PLL's but its
first* (found 2026-11-27, by the SDRAM controller, which moved off it to be
timed): `xc7.dev` gives a `PLLE2_ADV`'s `CLKOUT0` the role `out`, every
family's name for a generated clock, where an MMCM's is `out0`, and the
derivation read the output's number after `out`, found none and gave no
period. Logic on a PLL's `CLKOUT0` was in no domain, reported as nothing
more than its reference's "0.00 ns of 20 ns". The role `out` is output 0
now; `a_clock_managers_outputs_are_clocks_of_their_own` holds a PLL's
`CLKOUT0` to `20 × 6 ÷ 20` ns.

**A subtraction on the chain: proved, simulated, and wrong on the part.**
Only adders went onto `CARRY4`, so the analyser's `capture_count ==
capture_depth - 1` was sixteen tables in a row. Mapping `a - b` as
`{a, 1} + {~b, 1}` without its low bit took the observer domain from 9.2
to 6.3 ns, is proved equivalent at 16 and 32 bits, simulates on every
input at 4 and 8 bits (legalised for a slice too), and a routed design
of three such subtractions computes what its RTL does. On the Husky
Plus, with subtractions of sixteen bits and more on the chain, the ramps
were exact two, two and one times in three at 8-bit 131,070, 12-bit
30,000 and 12-bit 131,070, the same counts in five builds from three
placements; with none on the chain, twelve in twelve. Keeping groups of
`fifo_top_husky`'s subtractions off the chain found the one:
`last_sample <= sample_counter == samples_to_collect-1`. Off alone,
twelve in twelve; the others off and it on, the same failures. It
subtracts a constant one, which gives nearly every lane a constant
generate of **one** beside a propagate that is a real function; a
counter's constant generates are zeros and work. That was the suspect,
and **it is wrong**: measured on the part on 2026-10-27, five
subtractions of constants (1, 2, 3, 6 and `0x5A5A5`) from the sample
count, on the chain, read back through the register `max_samples` is
read from (a scratch copy of NewAE's sources), were right for every one
of 2,098 sample counts. The chain computes; what the capture then does
wrong is dynamic. **Not known**: what. A candidate, not checked: the
comparison is a few tables after a static chain, where in tables it was
sixteen in a row, and a short path between two clock regions can race
the clock; the flow's rough hold check cannot say, since it reports
hundreds of such races in every build, those that capture right
included. `MapOptions::min_subtract_carry_width` is
`u32::MAX` by default since 5543ba7; the shelved rewrite of `x == p - q`
as `x + q == p` was built once, into a placement too poor to judge it
(`clk_usb` 20.4 ns, register reads failing).

**`set_max_delay`**, added for NewAE's 15 ns bus exceptions, is right
and not used for the Husky: with those four in `husky.rcf` the placer
spread the bus logic, the route took 3.2 hours, and `clk_usb` was
19.3 ns with late endpoints in every block.

**What decides the part now is placement.** Builds of the same sources
differ by up to 4 ns in `clk_usb` and by up to half the suite, and the
late paths are wire: one register reaching every block of the die (the
register bus's address and data, the FIFO's read enable), 4 to 6 ns a
connection. NewAE's test_husky_dev passed 9 to 18 of 47 across the
builds of these two days, against 42 for NewAE's own bitstream.

### Seeds, and four changes the part did not want (2026-10-26)

With `--place-seed` the same sources can be placed several ways, which
is what tells a change's effect from a placement's luck. Six builds of
master's flow, three seeds each with and without one change, all had
test ramps exact twelve times in twelve; that much is settled. The rest
was measured that way, NewAE's test_husky_dev without the overclocked
and fastest ramp tests (which hang after a failure in some builds):

- **Copying a flip-flop read across the die** for each part that reads
  it (56 flip-flops, 127 copies, 7,113 pins moved): 13, 10 and 12
  passed against 15, 15 and 12 without, and routes of 36 to 124
  minutes against 25 to 60. Dropped, and not on master.
- **`x == p - q` compared as `x + q == p`**: a ramp missed once in
  twelve on both seeds tried, where none had missed on six builds
  without it; 9 and 13 passed. Dropped.
- **A cap on the congestion charge** (VPR's `max_pres_fac`, 1000):
  routes of 1,076, 1,609 and 3,921 s against 647, 2,295 and 3,461 s
  uncapped at the same seeds. Dropped. *These route times were
  measured with other builds, and once another program using 84 cores,
  running beside them; they are not comparable to a second, and none of
  these was a large effect.*
- **A budget on a critical search** (pushed, aa12085): it gives up
  after four million nodes and searches again as an uncritical
  connection. It bounds a flood like the 5.7 billion nodes of one pass
  seen before it, and changed nothing measurable on the seed tried.

**The logic analyser at 400 MHz.** NewAE's glitch tests sample at 40
times a 10 MHz clock. Probed directly on the part: the analyser
captures at 40, 100 and 200 MHz and leaves its FIFO empty at 400, with
either trigger source, on every build. Its domain is timed at the
240 MHz its MMCM's parameters give, and its latest paths are 7 to 10
ns: the capture counter's 32-bit compare against `capture_depth - 1`
among them, a subtraction in lookup tables. That is the fourteen glitch
tests.

**Not reached, and why.** `test_fpga_version` compares the build date
with NewAE's own release, which a build of theirs by anyone else does
not have. `test_max_samples` asks for 346,246 twelve-bit samples, about
57,700 words of 72 bits; the stand-in FIFOs hold about 21 words fewer
than NewAE's, whose FIFO Generator cores are its built-in FIFOs
(`C_IMPLEMENTATION_TYPE` 6) and hold a few words over their nominal
depths, which the stand-ins do not model.

*Corrected the next day: twenty-one words short was the arithmetic, and
it was not why. Every capture past 32,769 words failed, a sixth of the
way to the maximum; see the next section.*

### What the FIFOs hold, and faults only some placements have (2026-10-27)

**The capacity.** Measured on the part with master's flow: twelve-bit
captures of 195,000 samples (32,500 words) were exact, and every one tried
from 197,000 (32,834 words) up to 346,246 timed out with "slow FIFO
overflow". The boundary is `usb_slow_fifo2`'s 32,768 words and the one on
`dout`. NewAE's `slow_fifo_wrapper` moves words into that FIFO while its
`prog_full` is low, and doesn't look at `full`. On the Plus that
threshold is 32,782 (`cwhusky_plus.srcs`'s `.xci`), past the depth, so it
never rose and the words past 32,769 were dropped. `usb_slow_fifo1`'s is
16,390, past its 16,384. Vivado accepted both thresholds, so the
built-in FIFO holds at least that many. One word for each `2kx18`
primitive of its depth fits both: 16,392 and 32,784. The stand-in now holds
those, with a queue in distributed RAM between the memory and `dout`
(`extra_words` in `examples/husky/fifo_generator.v`). The figures are
read from the thresholds, not measured from the core.

With that, the longest capture without an error was 346,243 twelve-bit
samples and 518,338 eight-bit ones, 3 and 6 short of NewAE's maximum, the
fast FIFO overflowing. The same count gives `fast_slower_fifo` 8,196
words, and with it `test_internal_ramp[maxsamples12]` passes.
`test_max_samples` then got to 162 MHz of its sweep from 150 to 250 MHz
before the fast FIFO overflowed, on its second capture at that clock: so
it still holds no more than NewAE's maximum needs, if that, at the higher
ADC clocks.

**The queue's first form failed on one placement in two.** It was
written straight from the memory, through the multiplexer choosing a
bank. On the first build every capture read back bits set that the ramp
had clear, never one cleared: in every word at the same place at 1,000
samples, and scattered at 131,070. The second build (same sources, seed
2) was exact. The queue's inputs were that build's latest `clk_usb`
paths, at 12.5 ns of 10.4. A register between the memory and the queue
moved them, and is in the committed form; it moved the late paths onto
that register's own input (12.6 ns on a third build).

**Then a different failure, on one build in two again.** Of two builds
of the committed form, seed 2 had test ramps exact twelve times in twelve
and passed 13 of NewAE's tests before one hung
(`test_triggered_glitch_counter[max]`, killed after 25 minutes),
`maxsamples12` and `ADCslow` among them, and all four `test_pll` cases,
which one earlier build (DC5) had also passed. Seed 3 returned
no trace at all, from a freshly loaded part, where NewAE's bitstream
on the same part captured exactly just before. Both, and seed 2 of the
form before (which captured exactly), printed "Failed to update the MMCM
secondary divider" from the driver on almost every test, a read back
over the clock manager's DRP that disagreed with the write. That had
been seen once before (RS3, 26 October) and not on the two builds that
passed 15 and 14. *Its cause is not found*, this paragraph said at first;
it is found, under **The register port that answered the read before**
below. The rest of the failure is placement's luck again:
with 408 endpoints of `clk_usb` late by the router's estimate on seed 3,
which ones the part gets wrong is down to the placement. Some of the
latest are LUT-built subtractions (`wused_next` into `prog_full_q`,
13.6 ns), which is the cost of keeping them off the carry chain.

**The ADC's clock, timed.** `husky.rcf` declared no clock on the ADC's pad,
so the ADC domain was untimed. On the part, test-ramp captures were exact
at 160 and 186 MHz and at 220 MHz timed out with the fast FIFO overflowed,
on every build. Declaring it at NewAE's 4 ns made it worse (25 October):
the SAD trigger engine's 16,000 endpoints at 20 ns were most of the
domain, and the route took 90 minutes. NewAE times that engine at half
the rate, on generated clocks this flow cannot declare. With the SAD
engine false-pathed instead (not NewAE's; `husky.rcf` says why), two
builds routed in 8 and 9 minutes, `clk_usb` as before, and the domain at
10.5 and 11.3 ns of 4. On the part, every capture at 220 MHz completed,
some with wrong samples and one exact. Both passed `test_max_samples`, the
first builds to, and one passed `ADCfastsegments`, the first fast ADC test
to pass. Its suite passed 16 and 14 against 13 and 15 for the same seeds
untimed; the other differences go both ways.

**A clock row's skew was the model's.** The report's clock arrivals spread
over several nanoseconds in one domain: `clk_usb` from 1.64 to 5.66 ns, the
logic analyser's clock to 6.54, the trace's to 8.29. Its rough hold check
counted 273 paths with the data before the hold, in builds that worked.
The routes it printed were on the network the whole way, so the spread
came from `node_delays`. prjxray times a clock row's multiplexer and its
leaf drivers, but not the pips that carry a track from one tile to the
next along a row or a spine, and an untimed pip was charged the median,
0.175 ns. A row of thirty tiles came to five nanoseconds, where the
silicon is a balanced, buffered tree. Those pips now cost nothing. Every
clock then arrives at 0.94 ns, the hold check finds no race, and the worst
setup estimates hardly move (`clk_usb` 16.50 ns, the ADC 10.58, the
analyser 9.05, against 16.50, 10.54 and 9.x at the same seed), so the
spread was in the report rather than in the paths. On the part, seeds 2
and 3 passed 15 and 17 of NewAE's tests, against 14 and 16 without it.
Seed 1 did not converge (below). That every clock reaches every flip-flop
at the same moment is an idealisation too: it is nearer the part than
five nanoseconds, and not measured.

**`x == p - q` compared as `x + q == p`, measured again and dropped
again.** The logic analyser's latest path ends a capture at
`capture_count == capture_depth - 1`, sixteen tables in a row. The rewrite
(25 October, above) makes `capture_depth - 1` a sum on the carry chain.
It had been dropped on one wrong ramp in twelve, when other faults were
in every build, so it was measured again on today's master, three seeds.
The analyser's path fell to 7.9 to 8.6 ns from 9.0 to 9.2, now a 32-bit
carry chain and four tables. On the part all three builds' captures were
wrong: test ramps exact 0 to 3 times of 3 at each length, wrong samples
at every ADC clock from 20 MHz up (54 at 20 MHz on one, none captured at
all on another), and 7 and 13 of NewAE's tests. The same rewrite turns
`last_sample <= sample_counter == samples_to_collect - 1` into a carry
chain. That is the comparison whose subtraction on the chain broke
captures the same way (above). Twice, then: a carry chain in that compare
is wrong on the part, at 20 MHz where no setup can fail, and a static
readback of the same arithmetic is right. Not found; a probe of it
alone, counting the cycles the compare is true, is the next step.

*The probe, the same day, says it is not that compare.* A build with the
rewrite and three registers recording `last_sample` (read back through
the presample limits' fields of `max_samples`) showed it high for one cycle
per capture at the count NewAE's logic expects. That count was 107, 1,007
and 30,005 for 100, 1,000 and 30,000 samples, three times each, the same as
a build without the rewrite. That build's captures were exact, though:
the probe moved its placement, and it is not one of the failing ones. With
the rewrite, three builds of four failed; without it, none of six. The
rewrite also makes the capture's other compares against a difference
sums, `presample_counter == presample_i - 2` and
`segment_counter == num_segments - 1` among them, and which of them fails
on the part, and why, is not known.

**A chain read at its top sum lost the lanes below it.** An equality
compared on the carry chain (`compare_on_the_chain`, written this day) is
the carry out of `{0, L} + 1`, where each bit of `L` says three bit pairs
are equal. Only the top lane's sum is read. Three builds with it on the
Husky Plus never ended a capture, every capture timing out. The cause
was in `xray::legalise_carries`, which leaves a lane nothing reads to
whatever lookup table the placer seats at its position. It counted a lane
as read when its own sum was, or a carry out at or above it, but not
when a sum above it was. A sum is `S ^ CO` of the lane below, so the
three lanes under the read one lost their propagates, and the compare
read the tables placed there. `tests/fpga_carry.rs`'s new equality shape,
simulated on every input at 9 and 10 bits after legalisation, gave
`0 == 0` as false before the fix. With it, three builds' test ramps were
exact twelve times in twelve, and the analyser's latest path was 6.5 to
7.1 ns where it had been about 9. The rule is not specific to the compare:
any chain whose upper sums are read and lower ones are not had the same
hole, and which earlier failures it explains is not known.

**And then measured, four ways, three seeds each, and still off.** With
the fix in, NewAE's suite passed (master's own figures 15 and 17 on two
seeds):

| build | compares on the chain | pairing | tests passed | test ramps |
|---|---|---|---|---|
| O | every wide equality | as master | 14, 12, 9 | exact on one |
| Q | every wide equality | carry lanes only | 18, 21, 20 | long ones wrong on all three |
| S | against a sum or difference only | carry lanes only | 11, 17, 8 | wrong on all three |
| T | against a sum or difference only | as master | 14, 16, (did not finish) | ADC wrong from 160 MHz |

Q's 21 is the most any build has passed, and the glitch tests passed on
all three: the logic analyser's latest path was 6.1 to 6.7 ns. But Q's
`clk_usb` had 1,370 to 1,812 late endpoints against master's 279, and
its long captures were wrong, so it is not a build to keep. Subtractions
on the chain as well (R, 16 bits and up) passed 11, 12 and 16 with
ramps wrong; the fix did not rescue them either.

On S2, whose captures never finish, the capture's state machine
(`FIFO_STATE`, register 110) was back in idle a tenth of a second after
the trigger. The status read 22 and stayed there, and the driver timed
out waiting for the FIFO to hold data. So the samples did not reach the
slow FIFO, on the `clk_usb` side, though the compares on the chain were
`last_sample`, `last_segment`, one feeding the capture's `state` (all ADC
domain), the analyser's, and one in the trace UART. Why is not found.
`compare_on_the_chain` is in the tree, narrowed to a compare against a
sum or a difference, and off.

What it is not, as far as the netlist can say. The read-out of S2's
capture begins without the offset word NewAE's capture writes first, so
the stream it reads is shifted. Two of S2's compares on the chain are 32
bits only because Verilog widens `presample_i - 2` and
`num_segments - 1`, their upper lanes comparing constant zeros; an
equality of that shape (`EqualWidened` in `tests/fpga_carry.rs`) is right
on every input once legalised. A small design with four such compares
on the chain, built with the same binary, gave a routed netlist that
computed what its RTL did for 2,000 cycles, with 175 tables taking their
inputs on other pins than mapped (`--routed-netlist`, simulated with
`examples/husky/sim`'s cell models). The mapping, the legalisation and
the router's input moves are right for these compares, then. What is
left is what the routed netlist does not describe, the bits that select
`O5` for a generate and the halves of a table, and timing.

**Not the chain at all.** The same five compares were then built with no
carry chain (`compare_in_lanes`): each three-bit-pair lane is a net marked
`keep`, so it stays one lookup table, and the AND of the lanes is a tree
of its own. The logic analyser's latest path was 5.7 ns on three seeds,
the shortest any build has had (master's is about 9). `fifo_top_husky`
mapped with it alone proves equivalent to its source (`--verify`). On the
part, two of the three builds' captures were wrong at every ADC clock,
20 MHz included, and the third was refused for ten clock pins off the
network. So any form of these compares that makes their paths short
breaks the capture, chain or none. The logic is proved right and the
routed netlist simulates right, so the fault is physical. A hold race
fits: this router does not pad a short path, and a register's clock in
one region can arrive after a short path's data from another. Not
measured. Both rewrites stay in the tree and off.

*That reading was wrong* (2026-10-28, below): the captures of those
builds broke where every build's broke then, in the stand-in slow FIFOs'
read, whatever else the build changed, and no hold race was ever found.
With that read given two cycles, `compare_in_lanes` at 16 bits read every
test ramp back exact on three seeds and passed more of NewAE's tests than
without it, and it is on by default. One of those builds also gave the
logic analyser's capture-length probe (`hw/lalen.py`) exactly master's
counts, where V1 had been one cycle long.

**Pairing fewer lookup tables, not adopted.** On the Plus a path of the
ADC domain went from a flip-flop at (52, 56) to a lookup table at (30, 97)
and back, 10 ns. The table was half of a `LUT6_2`. `xray::pack_lut_pairs`
pairs two functions into one site before placement, and the half that
needs to be near its flip-flops goes wherever its partner is placed. Its
last resort pairs tables that share no input at all, to save sites. On a
die twice the design's size that saves nothing needed. Two binaries were
measured: P0 without that last resort (976 of 5,885 pairs fewer) and P2
pairing only tables sharing two inputs or more (3,204 pairs). P0-2: route
6.5 minutes against 14, the logic analyser's latest path 7.5 ns against
9.4, `clk_usb`'s 19.9 against 16.5, 564 endpoints past 12 ns against 81,
and 9 of NewAE's tests against 13. P0-3 did not converge (the clock
network, below). P2-2's tests ran while another probe was using the board,
so its count is not one. One seed each says nothing against the spread
between seeds, and neither is on master.

**A route that did not converge, and what it now says.** Seed 1 of
the committed form cycled between two or three signals for sixty passes
over one node and gave up after 100: `X12Y173/BYP_ALT7`, whose only way
out is `CLBLM_L_DX`, the bypass input of the slice beside it. That pin
serves the `D` flip-flop, the `D5` flip-flop and the carry chain's fourth
generate, so two cells placed in that slice both needed it. The placer
should have refused that, and the warning could not say which cells they
were: the explanation it gives for a shared wire looks only in the
wire's own tile, and on the 7 series the pin is in the next one. It now
names, for each of the three worst nodes it has no explanation for, every
signal on the node and the cell pins each reaches through it
(`occupants` in `src/fpga/route.rs`). The next build that does this will
say which cells.

It did, two builds later, with the same placement (seed 1 of the same
netlist): `oadc.U_sad.refsamples$ff$and`, a clock enable of 2,267 sinks,
to a flip-flop's `CE`, and `oadc.U_sad.refsamples[3007]` to a `D5`
flip-flop's data. That flip-flop's only way in is `BYP_ALT7`, then `BYP7`,
then `DX`. The enable reached `BYP_BOUNCE7` from `BYP_ALT7` through a fixed
buffer, and from there `FAN_ALT6` in the tile below, whose 23 other inputs
it could have used. A trace of every reroute touching the node, on a
debug build of the same netlist and seed, showed the loop. Every third
pass the enable was rerouted for congestion somewhere else and took
`BYP_ALT7` again, with the data already on it, at a charge of 7 × 10⁵ in
pass 46. The pass after, it left, and the conflict went round again.

The router now leaves a wire that is the only way into a sink to that
sink's signal (`reserve_sink_entries` in `src/fpga/route.rs`, VPR's
reasoning for an input pin's feed). It walks back from each sink while the
way in is single, and any other signal pays ten thousand times the wire's
cost to use it. It is a price, not a bar: a wire two signals' sinks need
alike favours neither, and an illegal placement fails as it did. Its first
two forms reserved nothing on the Husky. One stopped at the join between
`BYP7` and `CLBLM_BYP7`, two names of one wire. The next counted the
flip-flop's other input, its slice's lookup table, as a second way in,
when nothing can be routed onto a cell's own output. The third reserved
`BYP_ALT7`: the same placement converged at the 36th pass, the enable
leaving at the 9th and not coming back. Three seeds of master's netlist
routed in 546, 493 and 740 s with it, against 529, 701 and 998 s without.

**And when it is not enough, the next seed.** Seed 1 under the clock-delay
change below did not converge either, five nodes after 100 passes, and the
give-up message, which now says whose each worst node is, answered at once.
`X75Y61/BYP_ALT3` and four more were each the only way into a flip-flop of
`clockglitch_offset_reg`, reserved for its data. `U_usb_reg_main.reg_bytecnt[0]`
used them anyway, paying the charge, to reach three lookup tables' `i2` in
the same tiles. That is a tile asked for more than it has, and no price
fixes a placement. So a 7-series build that does not converge is placed
again with the next seed and routed again (`--route-attempts`, two tries by
default), and says so. `--route-passes` sets the passes a route is given.

The next non-convergence was a third kind (a build pairing
fewer lookup tables, seed 3, below). Three nodes of the clock network
stayed oversubscribed after 100 passes, `X78Y78/CLK_HROW_CK_MUX_OUT_L0`
the worst, and the message named both signals on it:
`reg_chipwhisperer.rearclk` to four lookup tables' inputs, and the
user-IO PLL's `CLKOUT3` to one. Both are clocks read as data. A signal a
global buffer drives reaches a lookup table only through the clock
network: the horizontal row's mux, a leaf buffer, then `GFAN0` from
`GCLK_L_B0` to `B5` or `GFAN1` from `B6` to `B11` (`segbits_int_l.db`).
The row's mux takes any of the 32 spines onto any of its twelve outputs,
so another track existed for one of them. Why the router did not move one
there in 100 passes is not found: a guess is that the Plus's other clocks
held the tracks a `GFAN0` input can use in that region. Placement that
knows the clock regions is what would rule it out.

**The register port that answered the read before.** The driver's error
comes from `set_sec_div` reading back a divider it has just written. A
probe of every clock manager's register port on the part, writing and
reading dividers other than one: NewAE's bitstream, 0 wrong of 56 on each
of the three. A build of ours (P0-2, below): the glitch generator's
offset MMCM wrong 53 times in 56, the other two right. Its registers,
dumped right after configuration and set beside the same dump of NewAE's,
were NewAE's **shifted by one address**: our `0x09` held their `0x08`, our
`0x05` their `0x04`. Reading one register twice settled it. The first read
returned the previous register's value and the second the right one, every
time. The port took each read's strobe a clock edge before its address,
so it read the address left from the transaction before.

The port's clock `DCLK` is `clk_usb`, and it is a site pin a clock reaches
through an interconnect tile's `CLK_L0`, as a flip-flop's does. But
`CLK_L0` can also be driven from general wires (`ER1END1`, `WR1END1`,
`SR1END1`, `FAN_BOUNCE5` in `segbits_int_l.db`). The rule that a global
clock comes off the network at a clock pin (`clock_pin_entries`, the
router's strict pins, and the bitstream check `clock_network_use`)
named flip-flop, distributed RAM and block RAM clocks only. Decoded from
the bitstreams: on P0-2 the MMCM's `CLK_L0` came from `SR1END1`; on another
build (P2-2), with the same MMCM on the same site, from `ER1END1`. Both
came from general routing, so both had a `DCLK` later than the clock at the
flip-flops writing the port, and on P0-2 later than the strobe's own
path. P2-2 read back right.

A clock manager's `DCLK` and `PSCLK` and the XADC's `DCLK` are clock pins
now (`xray::clock_pin_roles`, one list for all three uses), so they are
reached over the network or the bitstream is refused. On the four clock
managers of `testdata/fpga/husky/clock_managers.v` that is 36 clock
pins on the network where it was 32.

**That alone changed nothing on the Husky Plus**, and the build said so: 29,878
clock pins on the network, as before, and a new warning, "9 clock pin(s)
driven by a clock no global buffer drives". The Husky's `clk_usb` has no
`BUFG` of NewAE's: the flow inserts one (`Mapper::clock_buffers`), and the
insertion moved flip-flop and memory clocks onto it and left every other
reader on the pad's net. The nine register-port clocks were among them,
a clock no buffer drives, which the network rule does not hold. The
decoded bitstream still showed `CLK_L0` from `SR1END1`. The insertion now
moves a clock manager's and the XADC's `DCLK` and `PSCLK` too, taken from
each primitive's port map as the memories' clocks are. The next build
reported 29,887 of 29,887, its glitch MMCM was on the same site as P0-2's,
and its `CLK_L0` came off a clock leaf. On the part all three clock
managers read back right 56 times in 56.

### Late paths routed the long way (2026-10-28)

Builds of the Husky Plus that differed only in their netlist kept
breaking captures in ways that followed the placement: changing how
lookup tables pair, or a FIFO stand-in's structure, took the test ramps
from exact to wrong in builds of every seed, the wrong samples having
bits set that the ramp had clear and differently in each capture. Read
from the routed paths rather than the totals, the late paths of those
builds held connections many nanoseconds slower than their length: in
the `--timing-endpoints` listing of one, 179 connections on late paths
were routed more than 5 ns over the placement's estimate from their tile
distance, one of 29 tiles in 13.7 ns. Master's own seed-2 build had 44.
That those connections are what broke the captures is a reading, not
shown here: the table below changes the router only, under placements
whose captures already worked.

The router weighs each connection's delay by its criticality, `1 -
slack / longest path`, raised to `route::Timing::exponent`, which was 8,
VPR's default. Against a domain whose longest path is 14 ns, a path two
nanoseconds past the 10.4 ns period weighs delay at about a third of its
cost; with hundreds of paths past the period, congestion sent their
connections round. At 4 (`xray::CRITICALITY_EXPONENT`), routed from the
same two placements as master's seeds 2 and 3:

| | exponent 8 | exponent 4 |
|---|---|---|
| connections on late paths more than 5 ns over the estimate | 44, 39 | 1, 0 |
| `clk_usb` endpoints past the period | 299, 346 | 202, 225 |
| route | 425 s, 662 s | 520 s, 830 s |
| test ramps exact, 8 and 12 bits to 131,070 samples | 36 of 36, both | 36 of 36, both |
| ADC ramp exact at 20, 160, 186 and 220 MHz | all, both | all, both |
| NewAE's tests passed | 15, 17 | 17, 18 |

Measured on the part with `hw/eval2.sh`. The worst figures do not move —
`clk_usb`'s 16.5 ns is a pad's path, and the rest is the placement's —
so what changed is how many paths sit near the worst. At 2, from the
first placement, the route took 1,230 s and the ADC ramp read wrong
samples at 220 MHz in two captures of three. Two placements each, not a
measured optimum.

### Pairing tables that share inputs, and only those (2026-10-28)

**Pairing fewer lookup tables**, above, was not adopted on one seed each.
With the late paths routed the short way it was measured again, three
ways, on master's sources with the router at exponent 4:

| `--pair-tables` | pairs | seeds | routed | NewAE's tests passed | test ramps exact |
|---|---|---|---|---|---|
| `all` (master's) | 5,885 | 2, 3 | 520 s, 830 s | 17, 18 | 36 of 36, both |
| `needed`: lanes only, the die being twice the design | 2,061 | 1, 2, 3 | 1 and 2 did not converge in 100 passes; 3 in 484 s | —, —, 14 | 12-bit ramps wrong on 3 |
| `related`: tables sharing two inputs or more | 3,204 | 1, 2, 3 | 1,054 s, 966 s, 2,461 s | 23, 21, 27 | 36 of 36, all three |

So pairing is not only for a design short of sites, as the first reading
had it: a pair's shared inputs are routed once, to one site, and taking
the lanes' pairs alone left more than the router could settle. What
costs is the pair whose halves share nothing (the greedy pass's last
resort) or one input: on one build a pair sat more than 120 rows from
everything its halves read and drove, 5 to 6 ns of wire each way, on
the latest `clk_usb` path. `related` is the default now
(`xray::PairOptions::min_shared`); `all` is still there for a design
short of sites. With it `clk_usb`'s late endpoints were 69, 68 and 90
against 202 and 225, and the logic analyser's latest path 8.0, 8.1 and
7.7 ns against 9.2 and 8.9. What it costs is the route's time, up to
three times longer.

Against NewAE's own bitstream on the same 40 tests (`hw/ref_run1.txt`),
seed 3 passes 27 to their 35. NewAE's fails five: all four
`test_glitch_width` cases and `test_pll` at 15 MHz from the crystal, of
which seed 3 passes `test_glitch_width[1600]`. The rest of the
difference: `test_fpga_version`, which asks for the build time of
NewAE's release bitstream and so fails for any other build;
`test_adc_reset`; the two fastest ADC ramps; `test_glitch_offset` at
1600; three of `test_glitch_output_sweep_width`; and `test_pll` with the
crystal multiplied by three.

### The slow FIFOs' read, given two cycles (2026-10-28)

With the late paths routed short and the tables paired by what they
share, what still broke captures from one placement to the next was one
path: the stand-in slow FIFOs' memory to the register `stage` behind it
(`fifo_generator.v`, `extra_words`). Their memory is 192 of the die's
270 block RAMs of 18 kbit, so it spreads over the die, and the word read gathers from all of
them in one cycle of `clk_usb`. The builds that read test ramps back
wrong had that path late: 13.6 ns on one, 12.3 on another, the wrong
samples having bits set that the ramp had clear and differently in each
capture.

Four structures were tried that kept one cycle, and none is here:

| what | the latest path into `stage` | why not |
|---|---|---|
| the output multiplexer's word registered first (one build) | those registers late in turn, the mapping's multiplexer still in front | late endpoints 600 against 299 |
| each bank as 36 memories two bits wide, no multiplexer (three builds) | — | 268 of the 270 block RAMs; a read address fanned out to 36 of them took up to 25 ns |
| each 1024-word segment's word registered beside it (six builds) | — | the columns beside the block RAMs crowded; none had settled after 19 to 26 passes |
| `prog_full` from a count of its own (three builds) | removed the latest `prog_full` path | all three placements it led to read some ramps wrong |

What is here gives the path two cycles. The FIFO reads its memory at
most every other cycle, so the word on `mem_q` stays two cycles, and
`stage` takes it on the second; `husky.rcf` declares the paths into
`stage` two periods. Every other cycle of `clk_usb` is 48 million words
a second, more than the 41.7 million a 250 MHz ADC writes in 12-bit
samples, six to a word, and USB 2.0's 60 MB/s is under 7 million words:
arithmetic, not a measurement. The testbench checks that every
word `stage` hands on was on `mem_q` through both cycles before.

That alone (three builds) passed 20, 27 and 25 of NewAE's tests, routed
in 450 to 520 s, and the first build read 12-bit ramps wrong: given two
periods, its path into `stage` had grown to fill them, 21.1 ns of 20.8,
13 ns of it from the select register of the mapping's own output
multiplexer to the multiplexer, at the far side of the die. So the
banks are segments of 1024 words now, each four block RAMs and no
multiplexer, and each segment has one register of its own, beside it,
that says the word read is its; the word is the OR of every segment's
output gated by its register. 48 flip-flops in all, against the 3,456 of
registering each segment's word.

| seed | routed | late `clk_usb` endpoints | test ramps exact | ADC exact at 20 to 220 MHz | NewAE's tests passed |
|---|---|---|---|---|---|
| 1 | 696 s | 113 | 36 of 36 | 12 of 12 | 27 |
| 2 | did not settle its clocks; placed again with seed 3 | — | — | — | — |
| 2, built again with the clock check fixed (below) | 524 s | 55 | 36 of 36 | 10 of 12, two at 220 MHz wrong | 26 |
| 3 | 521 s | 83 | 36 of 36 | 12 of 12 | 24 |

Seed 2's route converged, with five clock pins a global buffer drives
reached through general interconnect, and `--route-attempts` placed it
again with seed 3, which gave seed 3's bitstream bit for bit. Those five
were not off the network: they came down a clock row's track as it
crosses between the two halves of an `HCLK` tile pair, `HCLK_CK_INOUT_R5`
on one side and `HCLK_CK_OUTIN_L5` on the other, which nothing but the
row's tracks drives (`ppips_hclk_r.db`: `HCLK_CK_BUFHCLK5` to it,
always). The check did not know those names; it does now, and seed 2
built again wrote its bitstream, 29,923 of 29,923 clock pins on the
network, every bit decoded. That
bitstream was so measured twice: 24 both times, everything else alike,
but not the same 24 — `test_glitch_output_sweep_width` at 100 MHz passed
only the first time and `test_pll` at 15 MHz only the second (NewAE's
own bitstream fails that one). A test or two of any count here is noise.
Measured on the part with `hw/eval2.sh`.

### Equalities in lanes, measured again (2026-10-28)

`MapOptions::min_compare_lane_width` is 16 now: an equality of sixteen
bits or more against a sum or a difference is compared in kept lanes of
three bit pairs and a tree of their AND. On the Husky Plus that is seven
compares, among them the logic analyser's `capture_count == capture_depth
- 1`, which mapped as it comes was sixteen lookup tables in a row.

| seed | without | with lanes at 16 | latest logic-analyser path, without / with | routed, with |
|---|---|---|---|---|
| 1 | 27 | 29 | 8.6 / 6.0 ns | 1,422 s |
| 2 | 26 | 28 | 8.1 / 5.6 ns | 493 s |
| 3 | 24 | 26 | 7.6 / 5.8 ns | 743 s |

NewAE's tests passed, of the 40 the harness runs, on master's sources with
every change above; every test ramp exact on all six builds, and the ADC
ramp exact to 220 MHz on seed 1 with lanes. NewAE's own bitstream passes
35 of the same 40.

### The logic analyser's clock as the suite runs it (2026-10-28)

The glitch tests sample with the logic analyser at up to 400 MHz (40
times a 10 MHz clock) and twice at 500, through a clock manager that
software reprograms; the build times its domain at what that manager's
parameters make at power-up, 4.17 ns. A clock can now be declared on a
net below the top module, as the flattened design names it
(`create_clock -period 2.5 reg_la.observer_clk_prebuf`), which the check
used to refuse. On the Husky Plus it changed nothing: seeds 2 and 3 gave
the same bitstreams bit for bit. A connection's criticality is its slack
against the period or the domain's longest path, whichever is longer,
and the analyser's longest path (5.6 to 6.0 ns) was past both periods.
So that constraint is not in `husky.rcf`; the analyser's paths at 2.5 ns
are a question of how close the placer puts its capture registers to
`capturing` (65 rows apart on one build), not of what it is told.

### The ADC's own data, which no build had read (2026-10-28)

*Every "ADC exact" in the sections above measured the wrong thing.* Their
captures (`hw/fastadc.py`, `hw/ramps.sh`) used `scope.adc.test_mode`, a
counter inside the FPGA put in the ADC's place, so they timed the
capture path and never the ADC. Asked for the ADC's own test patterns
(register `0x25` over its SPI port: zeros, ones, alternating
`0x555`/`0xaaa`, a ramp), every build of this flow read one constant —
`0x0ff`, later `0xfff` — where NewAE's image reads each pattern exactly.
NewAE's own ADC ramp tests had passed on those builds all the same:
their check (`check_ramp`, `ADCramp`) starts counting at the first
change in the data, and data that never changes is never wrong.

Three faults, each found by decoding a tile of both images and setting
what differs beside it, and every other tile around the ADC's six data
pairs identical:

| | NewAE's image | this flow's | fixed in |
|---|---|---|---|
| the `IDDR`s' clock | `IOI_ILOGIC0_CLK.IOI_LEAF_GCLK5`, a leaf of the global network | `IOI_IMUX20_1`, general interconnect | `xray::clock_pin_roles` now names a DDR register's `clk` and `clkb`, and the flow's buffer insertion moves them |
| the bank's LVDS features | `HCLK_IOI3.LVDS_25_IN_USE`, `HCLK_IOI3.ONLY_DIFF_IN_USE` on bank 15's clock-row tile | neither | `xray::io` sets both on the bank of every LVDS_25 input |
| the `IDDR`s' set and reset | `INT_L.CTRL_L1.GFAN0`, `INT_L.GFAN0.GND_WIRE`: tied to zero | unrouted, which reads one | tied to zero with the block RAMs' inputs (`xray::bram`) |

The third is the hazard this repository's notes name first for the ECP5:
an unrouted input reads one. `xray::iologic` already left a data input
tied to zero unrouted *with its inverter on* for that reason, but a set
or reset has no inverter and an `ILOGIC` no `SRUSED`, so every `IDDR`
sat held set — the `0xfff`. With the clock alone fixed the data still
read `0xfff`; with the bank's features too, still `0xfff`; with all
three, on the part: the alternating pattern exactly, 20,000 samples of
20,000, at 20 MHz and at 250.

### The ADC at 250 MHz: the crossing FIFO's read too (2026-10-28)

With the ADC's data finally arriving, its alternating pattern at 250 MHz
came back wrong in about one sample in 27, and in a shape that said
where: in each capture either the low six bits or the high six were
wrong, never both, and the same six in every wrong sample of that
capture. The fast path's crossing FIFO (`fast_slower_fifo`) holds words
of six 12-bit samples, 72 bits as four 18-bit block RAM columns, so the
samples astride a column boundary are six bits in one column and six in
the next; one column now and then giving a word other than the one read
is exactly that. The FIFO was one memory eight blocks deep behind the
mapping's multiplexer — the structure that had broken the slow FIFOs —
so it is banked and segmented as they are, and `husky.rcf` gives the
paths into its `stage` the two periods its every-other-cycle read
already allowed; the testbench checks that schedule on its read clock
too.

On the part, one build (seed 2): the alternating pattern exact in
400,000 samples at 250 MHz, and NewAE's `fastest`, `ADCaltfast`,
`ADCfastsegments`, `ADCfastsegmentspresamples` and `ADCreset`, all five
of which had failed, passed.

### A word every cycle again: interleaved banks (2026-10-28)

*The two-cycle read above was wrong in kind, not only in degree.* NewAE's
`slow_fifo_wrapper` moves words from `usb_slow_fifo1` to
`usb_slow_fifo2` with `rd1` high every cycle while the first's count
says there are words (`!empty_threshold1`), and writes whatever `dout1`
shows into the second (`wr2 = rd1`): it takes a word every cycle, as the
built-in FIFO gives them. A stand-in that gives one every other cycle,
or every third, keeps up only while its queue lasts, and when it does
not the capture is wrong in ways that depend on how full things were —
which is what the builds showed: the ramps of some placements wrong, or
a capture finishing (`CAPTURE_DONE`, the state machine idle) and no word
of it ever reaching USB. Reading every third cycle made it worse:
captures of 30,000 samples never came back at all.

So the banks are interleaved now: a word's bank is the low bits of its
address, consecutive words sit in consecutive banks, and the memory is
read every cycle while no bank is read twice in a row. Each bank keeps a
register of its own word (`bank_stage`), which therefore has two cycles
to fill from block RAMs spread over half the die — `husky.rcf` gives
those paths two periods — and `stage` takes the word from the register
of the bank it came from, one cycle and a small multiplexer later. The
testbench reads a word every cycle once the first is there and checks
that every word taken stood its two cycles in its bank's register; a
read every other cycle, banks all read on every fetch, or `stage` a
cycle early each fail it.

Measured on the board, one build per row, each read with
`hw/eval2.sh`: the ADC's own alternating pattern (`0x555`/`0xaaa`,
20,000 samples) at 20 and 250 MHz, and NewAE's 40 tests, which their
own bitstream passes 35 of.

| build | FIFO | pattern at 20 MHz | pattern at 250 MHz | tests passed |
|---|---|---|---|---|
| FX1 | every other cycle (`3c73641`) | exact | exact | 22 |
| FX2 | every other cycle | 23 wrong | 23 wrong | 23 |
| FX3 | every other cycle | 1 wrong | 512 wrong | 25 |
| FX4 | every other cycle | 6 wrong | not reached | 17 |
| FX5 | every other cycle | exact | exact | 29 |
| IL1 | interleaved | not reached | not reached | 16 |
| IL2 | interleaved | exact | 1,016 wrong | 23 |
| IL3 | interleaved | exact | 13 wrong | 21 |
| IL4 | interleaved | exact | exact | none: the suite stopped at its first test, the trigger I/O register read back as 6 (a routing fault: "One wire, two drivers" below) |
| IL5 | interleaved | exact | exact | 31 |

IL5 failed nothing of the ADC's or the logic analyser's: its nine
failures are `test_fpga_version` (this build is not NewAE's) and eight
of the glitch tests, four of which NewAE's own bitstream fails as well.
Seed for seed the two designs score alike — 22, 23, 25, 17 and 29
tests against 16, 23, 21, none and 31 — so the case for interleaving is
that it does what NewAE's design asks of the FIFO, not the counts. And
IL5 is one build of five, and IL1 read 1,000-sample ramps wrong
and never returned a 30,000-sample capture with nothing late in its
routed estimate — a fault this flow's model does not see. What decides
a build is still its placement, not its design.

### One wire, two drivers: a long line driven from both ends (2026-10-28)

The fourth interleaved build (IL4 above) could not start NewAE's suite:
its first read of the trigger I/O modes returned 6, which is no mode.
Writing patterns into the registers and reading them back
(`examples/husky/regsweep.py`: every bit of ten plain read/write
registers, in seconds rather than the suite's 25 minutes) found
bit 2 of the bus wrong in five bytes of `ECHO` and one of `CW_IOROUTE`,
and in only one direction: a written zero read back as a one, a written
one as a one. It did not depend on the neighbouring bytes or on what
was written, and `CW_IOROUTE`'s reset value read back right until it was
written. So the registers were storing a one, not the read path showing one.

Each of those registers' bit 2 takes the write data's bit 2
(`usb_reg_main`'s `reg_datao[2]`) straight into `D` through the
slice's bypass input. The slices were configured as they should be
(set and reset kinds matching each byte's reset value, `<L>5FFMUX.IN_B`
and so on), and an identical `A5FF` passed in one slice and failed in
another. What separated them was the route: `reg_datao[2]` is one net
of 9,901 pips, and every failing register, and no passing one, hung
from one branch of it. That branch drove the long vertical line in
column 27 at its bottom end (`INT_R_X27Y111`, `LV0` from `WR1END0`) and
read it at its middle (`INT_R_X27Y120`, `LV9`). Fifty-nine wires further
on, another branch came back to the line's top end (`INT_R_X27Y129`) and
drove it again (`LV18` from `WR1END0`), only to step off it in the same
tile. So one piece of metal had two drivers, one fed from the other
through the line itself: a loop that holds a one once it has one. Every
pip on both branches is a kind Vivado uses in NewAE's image, and the
image decodes back to exactly the router's arcs, so nothing here was
checked against was wrong. The model let the router drive one wire twice.

The router keeps a long line as one physical node (`physical_nodes`)
for pricing congestion and for `shorts`, which refuses two *signals*
on one. Nothing refused one signal driving one physical node twice.
`verify` checks drivers per graph node, and the line is a graph node in
every tile. And a net of more than 64 sinks searches from the part of its
tree near each sink (`NearTree`). So the search for a register near the
line's top end started from tree nodes near there, did not include the
line's `LV0`..`LV9` (driven, but far), and found `LV18` free.
`route_one` already cut a path where it crossed a tree *node* it had not
started from. It did not know that `LV18` was the same wire as the
`LV0` the tree drove.

Now (`route.rs`, `Scratch::holds`): the search never switches onto a
piece of metal its tree already drives, except at a tree node itself,
where the path is cut. Riding along the wire on its own joins drives
nothing and is still allowed. A path that drives one wire twice by itself
is searched again without that wire (`second_entry`, four times at
most). And `verify` refuses any route that enters one physical node at
two places, counting the source's own wire, so a build where this
happens anyway stops rather than ships.

Measured: the same sources at the same seed, rebuilt with the fix (and
in 20 minutes), read every bit of the ten registers back as written, and
passed 27 of NewAE's 40 tests where the build without it passed none.
The ramps were exact at every length, the ADC clean from 20 to 220 MHz, and
the ADC's own pattern exact at 20 and 250 MHz. What it failed is what the
other builds fail: the ramps at the ADC's top rate, the ADC reset, the
glitch widths and offsets, and one PLL setting.

It is not the fault of every build that failed this way. Seed 1 (IL1
above) rebuilt with the fix also reads its registers right, and still
reads its captures wrong: the ADC's `0xaaa` came back as `0xeaa`, bit 10
set, in 415 samples of 20,000 at 20 MHz and 730 at 250 MHz, and it passed
19 tests. That is the same signature (a one where a zero was) somewhere
in the capture path, and not yet traced. The failure on one build in two
of 2026-10-27 (bits set that the ramp had clear, never one cleared) has it
too and was put down to timing; it was not traced either.

**How often.** Counted from the bitstreams alone, independent of
this flow's model: decode every switch set in the interconnect tiles,
join the wires into nodes as `tileconn.json` does, and count the nodes more
than one switch drives. Every build measured before the fix had some: the five
interleaved builds 5, 3, 3, 2 and 6, the five of the design before them 4,
3, 2, 4 and 3. The good ones too: IL5, the build that passed 31, had six.
The five built with the fix have none, counted over the switches of
every tile type, not only the interconnect. So this was in every build and not only
the bad ones, and where each of those wires was decided what broke.

With the fix, seeds 2 to 5 read the ramps exactly at every length and the
ADC's own pattern exactly at 20 and 250 MHz. Before it, seeds 2 and 3 read the
pattern wrong at 250 MHz in 1,016 and 13 samples. Their test counts were 23, 24,
27 and 13. Seed 5's glitch generator failed most of its tests, which no
other build did, and that is not traced.

### At 250 MHz: a gearbox enabled late in one lane (2026-10-29)

With the routing fixed, the build that does best (IL4 rebuilt) captures the
FPGA's own counter exactly up to 230 MHz. At 250 MHz a 30,000-sample
capture is exact one time in three, and in the others it goes wrong
partway through (from sample 6,859 in one, 26,005 in another) and stays
wrong: every 12 samples one is dropped and the next repeated
(`298 29a 29b 29b`). That is NewAE's gearbox (`fast_fifo_wrapper`,
`din_stage2`): a 72-bit shift register that takes a twelve-bit sample on
each cycle `ren_stage1_r` is set and writes the crossing FIFO every six.
The routed estimate has the enables of bits 64 to 71, one sample's lane,
at 4.72 ns of 4: the lane shifts a cycle after the others whenever the
enable changes, which it does only when the first FIFO runs empty, hence
the random start. The register is spread over 44 columns (bit 6 at
column 30, bit 64 at 74) and its enable comes from one table at column 33.
Each of its bits is written into both banks of the crossing FIFO's
stand-in, whose registers sit by their block RAMs far apart, so each bit is
drawn toward them and away from the others.

*Tried and not kept:* a register in the stand-in for the write, in front of
the banks' (`WRITE_STAGE`), so that the gearbox writes one place. The
gearbox's enables were no longer late in the estimate and the domain's
late endpoints fell from 542 to 368, but on the part three builds did
worse: seed 4 failed at 220 MHz where it had passed, read the ADC's
pattern wrong at 250, and passed 20 tests where it had passed 27, and
seed 3 read the pattern wrong even at 20 MHz. Nothing in the write stage
could do that at 20 MHz. A change to the netlist moves the whole placement,
and what moved broke something else, as every netlist change has done
here. The one at 20 MHz was again a one where a zero belongs (`0x555`
as `0xd55`), the signature that remains after the double drivers: seed 1
rebuilt with the fix has it, in bit 2 of the bus during fast reads at 12
bits. Its routed estimate has the read enables of the slow FIFO's second
bank (`fetch` into each segment's `mine` and block RAMs) at 12.88 ns of
10.4, where seed 4's has none. That is a candidate, not a finding.

### Five more tries at the fast domains, none kept (2026-10-29)

Each built at seeds 2, 3 and 4 with the router fixed, against the same
seeds without it, which passed 23, 24 and 27 of the 40 tests and read the
ADC's pattern exactly at 250 MHz all three times. One build per seed is
not much, and between seeds the counts move by four or five on their own,
so only a change much larger than that would show. None was.

| change | tests passed (seeds 2, 3, 4) | ADC's pattern at 250 MHz |
|---|---|---|
| none (`d4a83b6`) | 23, 24, 27 | exact, exact, exact |
| crossing FIFO unbanked again | 26, 25, 23 | 1 wrong, at least 25 wrong, exact |
| a connection on a path past the period at least 0.8 critical | –, –, 16 | 7,798 of 20,000 wrong (seed 4); seeds 2 and 3 stopped |
| a clock read by a lookup table routed for delay | 24, –, 28 | exact (seeds 2 and 4) |
| the fast FIFO's word from a register (`husky_fifo_registered`) | 28, 25, 24 | exact, 1,667 wrong, 1,667 wrong |
| a carry chain timed as `CLBLL_L.sdf` has it | 22, 22, 23 | 1,024 wrong, 2,048 wrong, exact |

* *Unbanked:* the crossing FIFO as one memory, which the double drivers
  may have made look worse than it was. It is not better: seed 3 read
  internal ramps at 220 MHz wrong by about 1,200 samples in each capture.
* *A floor under late connections:* the criticality of every connection
  on a path that misses its period raised to at least 0.8, so that the
  ADC domain's paths do not weigh a twentieth of `hw_bb_trig`'s 9.5 ns
  (which no test uses). The routes congested (3.2 million pips where
  the others take 2.8) and seed 4 read the counter wrong in thousands of
  samples at 220 MHz.
* *Clocks read as data:* NewAE's glitch is two phase-shifted clocks ANDed
  in a lookup table, and on seed 1 the route of one clock to that table
  wandered through some thirty bounce wires of the interconnect tiles
  while the other came off the clock network in one hop. A rule that
  made such connections fully critical left the glitch width tests
  failing as before (`test_glitch_output_sweep_width`, all three at
  10 MHz), so their widths are not this, or not only this. Not
  checked: whether the rule shortened that route.
* *The fast FIFO's word from a register:* NewAE's gearbox takes each
  sample from the stand-in's memory, two blocks of 1024 and a
  multiplexer, through a table of its own, at 4.64 ns of 4. A standard
  FIFO built from the fall-through one with a register on `dout`
  (testbench checks: every word in order, one a cycle, `full` exact)
  made both paths one step each, and two of three builds then read one
  sample in six wrong at 250 MHz.
* *Carry chains timed as the part has them:* each cell of a chain past
  its first is 0.114 ns (`CIN` to `CO3`) where the model gave every input
  0.3, and the pip that continues a chain from the slice below,
  `PRECYINIT.CIN`, a pip of this flow's own that prjxray does not time,
  costs nothing where it cost the untimed median, 0.175 ns. A 32-bit
  counter came out 2.3 ns quicker, and the counters stopped being the
  latest paths of the ADC's and the analyser's domains. Other paths
  then were, and the placements that followed did worse on the part:
  seeds 2 and 3 read internal ramps wrong at 220 MHz. A model nearer the
  part's, and a worse result. The estimate is not what limits these
  builds; where the placer puts things is.

The patches are not in the tree. What these builds share is
placement: the gearbox, the analyser's capture registers and the crossing
FIFO's write each spread over tens of columns, and the part has four
block RAM columns (19, 94, 108, 128) nearly all in use, so the memories
cannot come closer. NewAE's design builds the same way under Vivado.

### The logic analyser's sampling, kept together (2026-10-29)

*The glitch width tests measure the analyser, not the glitch.* Swept as
`test_glitch_output_sweep_width` sweeps it, the glitch's width counted by
the analyser at 40 times a 10 MHz clock (400 MHz) came back from NewAE's
bitstream as one run of samples growing by two a step, exactly what the
test expects. From IL4 rebuilt (27 tests) each glitch came back in two to
seven pieces with the wrong total. At 20 times it was one run off by one,
and at 10 times exact. Captured with no glitch at all, the analyser's
channels that carry plain clocks (the 10 MHz source and the glitch
generator's two clock managers) show a working analyser as steady runs, 20
samples high and 20 low at 40 times. A build whose analyser fails shows
runs of two. Both probes take seconds.

The analyser shifts each channel's sample into a two-bit register on
`capturing && downsample_wr_en` and writes the pair every other cycle. On
IL4 the capture registers sat at rows 113 to 116, `downsample_wr_en` at
row 55 and the capture counter at rows 32 to 43: the enable crossed 59 rows
(4.54 ns in the routed estimate) to registers that have 2.5. The domain is
timed at what its clock manager's parameters make at power-up, 4.17 ns,
and its latest path, the counter's compare, was past both, so nothing
there looked worse than anything else.

`husky_plus.rcf` now holds those registers in a region (columns 40 to 64,
rows 90 to 125, around the capture sources), and `build_plus.sh` passes it
after `husky.rcf`. That needed `--constraints` to be repeatable, which
it now is, the first file winning where two disagree, as files win over
attributes. On five seeds:

| seed | without the region | with it |
|---|---|---|
| 1 | 19 | 25 |
| 2 | 23 | 33 |
| 3 | 24 | 23 |
| 4 | 27 | 24 |
| 5 | 13 | 28 |

Every one of those builds warned that no instance matches
`reg_la.capture*` and the other three patterns (`F0211`), and the
region was applied all the same: the placer matches the flattened design's
names, and the check matched the top module's own. Measured by moving the
region: a build with one too small for what it was given stopped with that
region's error. The check now matches names below the top too.

The mean went from 21.2 to 26.6. Seed 2's 33 passed every glitch width
sweep, the 1600 offset, and every ADC test at 250 MHz. What it failed was
`test_fpga_version`, three `test_glitch_width` cases (NewAE's own bitstream
fails these too), two `test_glitch_offset` at 100 MHz with 5 times
oversampling (500 MHz, where the capture never finished: "FIFO is
empty"), and one PLL setting. NewAE's bitstream passes 35 of the same 40.

It does not fix every seed. Seed 4 with the region showed runs of two at
both 20 and 40 times: its analyser, not its glitch, was wrong. Its routed
estimate against 2.5 ns (`create_clock -period 2.5` on the analyser's
clock, which leaves the bitstream bit for bit as it was) has the same
paths late as seed 2's, so the estimate does not see what separates them.
Not traced yet.

### A clock through a `BUFGMUX`, and the analyser's FIFO in no domain (2026-10-29)

Why seed 4's analyser failed with the region and seed 2's did not came
down to what the analyser writes. Its samples go into NewAE's shared
`fifo` (the trace's too), clocked by `fifo_wr_clk`, a `BUFGMUX` choosing
the trace clock or the analyser's. A clock's domain was found by walking
back through global buffers by their input `I0`, and the analyser's clock
is on `I1`, so the walk reached the trace clock: and the FIFO's write side,
70 flip-flops at 400 MHz, and every path into it from the capture
registers, were timed in no domain at all. On the part those paths are as
synchronous as any, and whether a build's analyser worked depended on how
the router had happened to lay them. A failing one stored words from far
apart in time, two equal samples each, which is what a write pointer that
cannot keep up does.

Now (`timing::through_muxes`) a buffer choosing between two clocks is
timed at the faster: Vivado times what it drives against each in turn,
and this flow has one domain to give it. That made the stand-in FIFO's
write side the analyser domain's latest paths: its `full` and `prog_full`
flags, a subtraction and a compare where the built-in FIFO has hard logic,
at 10 ns of the 4.17 the domain is timed at. On their own the placements
that followed were worse, and `husky_plus.rcf` gives the write side two
periods. The analyser writes every other cycle (`ticktock`), so its pointer
and flags change at most every second edge.

| configuration | seed 1 | 2 | 3 | 4 | 5 | mean |
|---|---|---|---|---|---|---|
| the analyser's region (`bee8f53`) | 25 | 33 | 23 | 24 | 28 | 26.6 |
| and the `BUFGMUX` timed | – | 22 | – | 23 | 22 | |
| and the FIFO's write side two periods | 27 | 30 | 24 | 31 | 27 | 27.8 |
| and clocks read by tables routed for delay | – | 30 | – | 25 | 23 | |
| and the shared FIFO in a region at block RAM column 94, beside the analyser's | – | 10 | – | 17 | 16 | |

The fourth row is the clocks-as-data rule of the tries above, retried now
that analysers measure: it did no better. The last moved both the
analyser's region and the shared FIFO's (16 block RAMs, the analyser
writing all of them at 400 MHz) to column 94, so that the write would not
cross the die; the routes congested and the results were the worst of
any. That build needed the placer to seat a region's cells before free
ones, which it did not (`place::legalise`): its block RAMs found every
site of a region of 52 taken by block RAMs no region held. That is fixed,
and the experiment is not kept. The fix seated every region's cells first
at first (`d854b85`), and master so built passed 23, 25, 24, 24 and 24:
the analyser's region, which has room to spare, placed worse seated ahead
of everything. Now a region's cells go first only when the usual order
leaves one of them no site, and seed 4 so built is bit for bit the build
of the third row, which therefore stands for master. The kept row is a little better
and steadier than the region alone, by less than seeds move on their own.
The change is kept for what it fixes in the model, and the numbers are why
it is not given more credit than that. Of the five, only seed 2's analyser
shows the clean runs of 20 at 40 times that NewAE's does.

### The input delays lost, and a multicycle path weighed as slack (2026-10-29)

**The bus's input delays were lost for a day.** Once `--constraints` could
be given twice (`bee8f53`), every file went through `Constraints::merge`,
and `merge` copied every kind of constraint but `set_input_delay`. Nothing
had noticed while the only merge was a source's attributes, where none can
be written. The Husky Plus's bus pads lost their 13.4 ns and were timed
from their buffers alone in every domain; every count in the two sections
above was measured so, and is comparable with the others there but not with
what follows. Fixed in `f846ea9`, with a test that merges a file of every
directive into nothing and wants it back unchanged.

With the delays back, five seeds of master passed 30, 14, 32, 23 and 25.
Seed 2's captures came back empty or wrong in every ramp test. **The first
reading, not right:** its slow FIFO's bank read was estimated at 22.9 ns of
the 20.8 its two periods give it, so that was the fault. Seed 3 passed 32
with the same path at 23.3 ns. What did follow the counts was how many
`clk_usb` endpoints in `oadc`, the slow FIFO's, were late: 27 and 39 for the
seeds passing 30 and 32, 113 for 23, 160 for 14.

**Why so many.** A connection's criticality is its slack against the period
or its group's latest path, whichever is longer, and the groups (pad or
register, at each end) did not separate a path given several periods from
those given one. `clk_usb`'s single-period paths ran to about 15 ns, so a
two-period path was allowed 30 and came out with no weight at all, in the
placer and the router both: a bank's 16 segments, block RAMs wherever the
four columns had room, were joined by an OR across the die, routed around
congestion. Paths ending where a multicycle constraint applies now form
groups of their own (`place::analyse_paths`, `69299ab`; the test is
`a_multicycle_path_is_weighed_against_its_own_groups_latest`).

| configuration | seed 1 | 2 | 3 | 4 | 5 | mean |
|---|---|---|---|---|---|---|
| master, input delays restored (`f846ea9`) | 30 | 14 | 32 | 23 | 25 | 24.8 |
| and a registered write in the shared FIFO | 24 | 32 | 22 | 22 | 23 | 24.6 |
| and multicycle paths in their own groups (`69299ab`) | **35** | 32 | 26 | 25* | 24 | 28.4 |

\* Seed 4 did not converge and was placed again at seed 5, as
`--route-attempts` does, so it is seed 5's bitstream, byte for byte: two
runs of one bitstream, one test apart, which is the suite's own noise.

Seed 1 fails what NewAE's bitstream fails, the four `test_glitch_width`
cases, and `test_fpga_version`, which checks NewAE's build time; it passes
the PLL test NewAE's fails. Every build of the last row captures every ramp
exactly and reads the ADC chip exactly at 250 MHz; no bank read is late.
What still varies by seed is the analyser at 400 MHz (`laclk.py` shows clean
runs of 20 on seeds 1 and 2 and pieces on 3 and 5), the fastest ADC ramps
and `adc_reset`, and `test_pll`'s third multiple. The routes took longer:
1,100 to 3,700 s, and seed 4's first did not converge.

The registered write (the second row) staged the shared FIFO's write a cycle
so its pointer and flags had a whole period; it gained nothing and is not
kept.

**What a broken analyser stores.** On seed 5 of the last row, captured at 40
times, every second word the shared FIFO gives back is zero, and it gives 256
words for 512 samples; its overflow flag stays clear (`scope.LA.errors`). At
20 times the same bitstream is clean. That is the write side losing step
with the writes, not a full flag raised wrongly. The stand-in FIFO's logic
sat at column 107 on every seed, the analyser's region at 40 to 64, and
`fifo_wr` (not in the region) as far out as column 33. Note too that
`husky_plus.rcf` gives the write pointer two periods, and the write enable
it adds changes on every edge, so that path has one; the exception is kept
for now only because removing it has not been measured on its own.

Two tries at closing that distance, neither kept:

| configuration | seed 1 | 2 | 3 | 4 | 5 | mean |
|---|---|---|---|---|---|---|
| the analyser's region beside the FIFO (columns 92 to 106), with `fifo_wr`, and the pointer at one period | 22 | 20 | 24 | 22 | 19 | 21.4 |
| the FIFO's write two registers late, for the placer to put between | 23 | 19 | 25 | 31 | 26 | 24.8 |

The first left the analyser's trigger logic where it was, now about 40
columns behind its capture registers: on all five seeds the analyser
stored nothing at all above 200 MHz ("FIFO is empty"), and was clean at
200. The second was no better than without it.

The pointer's exception has since been measured on its own: without it,
seeds 1 to 5 passed 26, 27, 27, 25 and 35 (mean 28.0, against 28.4 with
it). That is noise either way, so the line stays, though it remains wrong
in principle.

**The fast ADC captures: a block RAM far from its pointers.** The tests
that fail most after the analyser are the 250 MHz captures (`fastest`,
`ADCaltfast`, the fast segment ramps and `adc_reset`). A capture repeated
outside the suite (the `fastest` settings, the FPGA's own counter, every
sample of 346,246 compared) separates the builds cleanly. NewAE's bitstream
and the 35-pass seed are exact at 250 MHz. Seed 2 without the pointer
exception is wrong from 200 MHz, where every second sample is a counter
value from an earlier cycle; that is a write port catching an address or
enable late, not a value bit late. In that build the fast FIFO's block RAM
is at column 19, row 135, and its pointers are at (46, 37). Its
write-enable and address paths are estimated at 6.5 to 6.7 ns of 4, against
4.5 on the clean seed, which put the same RAM at row 72. The trigger FIFO's
RAM is also at column 19 on every seed.

The reading was that a block RAM cannot leave the column legalisation gave
it. The anneal's move window is counted in tiles and a timing round starts
it at eight, while the XC7A100T's block RAM columns are tens of tiles
apart. A change that let the window always reach the next column and row of
a cell's own kind (VPR counts its window in the kind's own columns for this
reason) was built at five seeds:

| configuration | seed 1 | 2 | 3 | 4 | 5 | mean |
|---|---|---|---|---|---|---|
| the window reaching the next column of its kind | (seed 2's) | 16 | 33 | 23 | 26 | 24.5 |

Seed 1 did not route and retried at seed 2, so it is the same bitstream.
It is worse than without the change, and three of the four builds lost the
20 MHz ramps that every seed had passed. Moving block RAMs freely disturbs
the slow FIFO's banks, which were made to pass by constraining where they
go. It is not kept. That the window holds block RAMs is read from the code, not
measured; that this is the fast captures' cause is a reading the one build
supports and the change did not confirm.

### Faster routing from the literature, measured on the part and not kept (2026-10-30)

A Husky Plus build took 34 to 140 minutes over five seeds, most of it the
router's last passes: from the 30th or so a few hundred signals are left
overused, and each one's search visits one to two and a half million
nodes before the overuse moves somewhere else rather than going away. The
overused nodes of a late pass have almost no history (the overuse is
fresh each time, not one hot spot that never clears). Four things from
the literature were built against that and measured on one placement
(seed 1 of the multicycle-group build, routed alone from a saved
placement, which reproduces the route pass for pass):

| change | route | visits | legal at |
|---|---|---|---|
| as it is | 1,765 s | 4.44 G | pass 63 |
| each node expanded once (weighted A\* without re-expansions, as ARA\* does; Likhachev, Gordon and Thrun, NIPS 2003, quoted) | 1,254 s | 3.15 G | |
| the *hybrid updating strategy*: present growth 1.1 and history 2 a pass once 2,000 nodes or fewer are overused (Zang, Lin, Lin, Liu and Young, GLSVLSI 2024, quoted) | 924 s | 2.55 G | pass 59 |
| both | 1,202 s | 2.71 G | |
| the hybrid strategy with a box margin capped at 8 | 904 s | 2.32 G | |
| present growth held at 1.0 after the switch, not 1.1 | not converged at 80 passes | | |

Seconds are wall time on a machine whose load moved a route by a fifth, so
the visits are the figure to trust. Also measured and not kept:
negotiating signals in parallel batches whose boxes do not overlap (the
routing it gave depended on the thread count, which this crate does not
accept); packing the search's per-node record into one structure (kept,
since it is no worse, but 1,732 s against 1,765 s is within the noise);
growing a congested signal's box only on the side its overuse is (1,445 s
and 1,242 s from two placements); doubling the box growth, or removing the
box at the fifth pass, from two others (2,122 s and 2,853 s, and one went
back up to 735 nodes overused); and capping the present factor at 1,000
(1,852 s).

**What the part said.** Each change was taken apart and tried at five
placements with the router before and after, all ten bitstreams on the
board (passes of NewAE's 40):

| placements | router | seeds 1 to 5 | mean | visits, all five |
|---|---|---|---|---|
| the anneal stopped early (below) | as it was | 26, 31, 30, 29, 25 | 28.2 | 28.3 G |
| the same | the hybrid strategy | 25, 32, 25, 25, 25 | 26.4 | 23.3 G |
| the same | the hybrid strategy, each node expanded once | 23, 27, 25, 25, 24 | 24.8 | 22.4 G |
| master's anneal | as it was | 35, 32, 26, 25, 24 | 28.4 | |
| master's anneal | the hybrid strategy, each node expanded once | 29, 27, 25, 18, 32 | 26.2 | |

On the same placements the hybrid strategy took a sixth off the work and
cost a test or two on three seeds of five; expanding each node once took a
little more work off and cost more tests. On master's placements the two
together cost two tests on average too, though one seed at a time moved
by as much as eight either way (seed 5 gained eight, seed 4 lost seven),
which says how far one bitstream is from a measurement of a router. The routed timing estimates
hardly differ (`clk_usb`'s latest path 16.5 to 16.9 ns in all of them), so
what the board lost is something the estimate does not see. Neither is
kept: this design is short of NewAE's 35 for timing, and a faster route
that passes fewer tests is not progress. The hybrid strategy's late passes
also did not always save anything: on seeds 2 and 4 it needed 91 and 83
passes against 73 and 64.

**What is kept: the anneal stops when it has stopped improving.** Most of
the wirelength anneal's late steps on this die take less than half a
percent off: many moves change nothing, so the acceptance rate stays near
43 %, and neither the stall limit nor VPR's temperature criterion fires.
`PlaceOptions::flat_steps` stops it once ten steps have taken less than
0.2 % off the best cost *and* the last step ended within that of the best.
The first version had only the first half, and Basys 3 `blink`, whose
anneal starts from a good placement and walks uphill before it cools,
stopped at its eleventh step with four times the wirelength the full
schedule reaches; the command-line test that builds `blink` at two efforts
caught it. Placement went from about 950 s to about 715 s at five seeds,
and the board counts above (28.2 against 28.4 with the router unchanged)
say it costs nothing there.

### Critical connections pulled together before the anneal (2026-10-30)

After routing, 381 to 509 endpoints of the 4 ns ADC domain were late on
every seed, all of which Vivado meets with no exception in NewAE's
constraints. The latest ones were paths of four or five tables that
crossed the die between them: `U_hw_bb_trig.running` at (80, 93), then
(56, 66), (61, 62), (98, 46) and a reset at (74, 46), 7.5 ns. The anneal's
timing rounds move a cell a few tiles at a time, so whatever the global
placement scattered stays scattered; and the global placement
(`place::global_place`, SimPL) weighed wire alone.

**Net weighting in the global placement.** From its tenth round, and
every fifth after, the paths are analysed with each cell where that
round spread it, and each connection gets a spring of its own between
driver and sink of `4 × criticality³` against a two-pin net's one (the
net weighting of timing-driven analytical placement; Kong, ICCAD 2002,
quoted). Every seed's estimate after the timing rounds improved, and so
did the routed one:

| build | placement estimate, `clk_usb` / `ADC_clk_fb` | routed `ADC_clk_fb` | route passes, visits (five seeds) | on the part, seeds 1 to 5 | mean |
|---|---|---|---|---|---|
| master (MC) | 25.5 to 27.1 / 16.6 to 17.4 ns | 10.0 to 10.3 ns | 484, 49.2 G (seed 4 retried) | 35, 32, 26, 25, 24 | 28.4 |
| distributed RAMs may evict (EV, below) | 26.1 to 27.4 / 15.5 to 19.4 ns | 9.6 to 12.2 ns | 335, 33.9 G | 28, 27, 26, 25, 33 | 27.8 |
| and net weighting at 4 (GT, kept) | 23.3 to 24.2 / 13.0 to 14.4 ns | 7.5 to 8.4 ns | 312, 25.5 G | 24, 28, 26, 33, 26 | 27.4 |
| net weighting at 16 (GW) | 20.2 to 23.4 / 12.4 to 14.5 ns | 7.0 to 7.9 ns | 389, 48.6 G | 32, 28, 22, 29, 34 | 29.0 |

The part does not follow the estimate yet: a domain of 4 ns at 7.8 is
still late, and the fast-capture tests (`fastest`, `ADCaltfast`,
`adc_reset`) fail on most seeds of every row, their FIFO paths at 4.8 to
5.7 ns. The means differ by less than one seed's spread (seeds of one
row run from 22 to 34). The weight of 4 is kept for what it does to the
route: every seed routed at its first placement, in half the visits of
master and of the weight of 16, which pulls tighter and congests. That a
tighter pull helps the part is not shown.

**A distributed RAM that could not move.** On every seed the same
`U_hw_bb_trig` FIFO's distributed RAMs sat between x 17 and 33, rows 100
to 145, whatever their readers did; its pointer at (84, 40) read one at
(30, 131) and handed the word to (74, 114). A `SLICEM`'s RAM blocks the
slice's `D` and `C` tables, and on a die this full nearly every slice has
tables there, so nearly every move of a RAM was illegal. A move that
finds the way blocked now takes the tables in the way to the like sites
of the slice the RAM leaves (`place::evict_blockers`). It changed little
by itself: the RAMs of seeds 1, 3 and 5 still sat at x 23 to 33, the
first at (33, 118), and the board's mean is within noise of master's.
Kept, as the move a full die needs for its RAMs to move at all; not
shown to matter here.

### Subtractions on the chain again, and what the part's failures follow (2026-10-31)

**Logic depth, not distance, on the fast FIFOs' paths.** With the global
timing pull in, the fast FIFOs' late paths were short in tiles and long in
tables: `full_q <= wused_next[AW]` in this flow's own FIFO stand-in
(`examples/husky/fifo_generator.v`) was a carry and then seven tables in a
row, because a subtraction is still mapped to tables
(`MapOptions::min_subtract_carry_width` is off; see it for the 2026-10-25
reason). A 13-bit `a - b` alone maps to 23 tables six deep; `a < b`, to
seven tables six deep, as neither has a chain.

Put back on the chain at eight bits and more, **every seed failed to
route**, two signals ending on one `CLBLM_L_AMUX`. The router's message
now names them (`out_next$sub[0]` and `out_next[0]` in the slow FIFO):
`outside - take` was both the generate of the adder `outside - take +
fetch` and read by `outside - take <= EXTRA`, and the lane pairing had put
it on its lane's `O5`, which leaves the slice by the same mux as the lane's
sum. A generate read anywhere but its chain now keeps its own table
(`lutpack::pairs_with_its_lane`).

Then routed (SD), the test ramps that failed on 10-25 were exact on all
five seeds, the ADC domain's routed estimate fell to 6.5 to 7.6 ns, and
the part passed 24, 18, 14, 32 and 17: `clk_usb` rose to 19 to 22 ns,
through `outside - take <= EXTRA` at the 32 bits of `EXTRA`, nine `CARRY4`s
in a row for six bits and one. A subtraction of zero-extended operands is
now a chain of their width plus one, its top bit copied up, and the
threshold is against that width (SE): 29, 29, 24, 22, 30 (seed 1 retried
at seed 2, so the first two are one bitstream), mean 26.8, `clk_usb` back
to 16.5 and the ADC domain 7.3 to 8.0 ns. Within noise of the 27.4 without
it, so the threshold stays off; the narrowing and the pairing rule are
kept for when it is on.

**What the part's failures follow.** 195 builds have both a list of late
endpoints and the suite's results. For each test, the endpoint whose
lateness best separates its passes from its failures:

- The glitch tests (`glitch_offset`, `glitch_output_sweep_width`,
  `glitch_width[1600]`) follow the logic analyser's domain
  (`reg_la.U_mmcm2_observer.out0`): `capturing`'s enable and
  `downsample_ctr` predict them at 0.81 to 0.85 against 0.66 to 0.73 for
  guessing the commoner outcome.
- `fastest`, `ADCaltfast` and `adc_reset` pass on 12 to 19 builds of 152
  to 195, and **no endpoint predicts them** better than guessing. The
  builds that pass them are mostly the best ones (35 on MC1, 33 on GT4
  and EV5, 32 on NF5 and HU2), so these three are most of the spread
  between seeds, and what decides them is not a path this model calls
  late.

**The ADC's own pattern says where.** The suite's `adcalt.py` capture at
250 MHz reads the ADC's alternating test pattern, `0x555` and `0xaaa`. On
about half the builds some words come back as `0xa95` or `0x56a`: the upper
six bits of one sample with the lower six of the next. Bits 0 to 5 are the
`IDDR`s of pairs 0 to 2, both edges, so whole pairs are captured a sample
apart from the others. The model has no late path from an `IDDR` on any of
them and its hold check finds nothing. What it does not model is where
the clock arrives at the IO tiles against the data at the pads: the
pairs' sampling point at 250 MHz double data rate, 2 ns a bit, depends on
the clock's insertion through whichever global buffer and clock regions
the placement chose. That is the next thing to measure; it is a reading,
not yet a finding.

**Not the connections out of the `IDDR`s.** `--timing-endpoints` now lists
every connection out of an IO tile's register with its tiles and routed
delay. Five more seeds of master (2026-10-31) read the pattern wrong on
two (`0xa95` 643 times, `0x56a` 1,027) and right on two, and in all four
the twelve `IDDR` outputs reach tables 9 to 17 tiles away in 0.46 to 1.49
ns, with nothing to tell the good from the bad. The slip happens at the
`IDDR`s' own sampling or after the first tables: the slow FIFO stores the
twelve bits over several memories, and the correlation above tied some of
the capture tests to its banks' enables. The part passed 25, 28, 27, 34
and 26.

**Nor a hold race the model can see.** The words' halves meet where the
second FIFO stage's 72-bit word (six samples) is cut into 18-bit block
RAM columns, which is what a column written or read a word apart from
its neighbour would give. The hold check now ends paths at block RAM
inputs too, with a hold of 0.35 ns: on the same four builds, rebuilt to
the same bitstreams, no path into those RAMs is within 0.5 ns, good or
bad. The model gives every clock pin the same arrival, so a race through
clock skew would still not show. That stage is this flow's own banked
FIFO (`examples/husky/fifo_generator.v`, 32 `RAMB18`s over banks and
segments), so its read selects are the next place to look.

### A block RAM on two clocks, timed on one (2026-10-31)

**The finding.** The second stage of the ADC's fast FIFO
(`fast_slower_fifo`) is written on `ADC_clk_fb` at 250 MHz and read on
`clk_usb`. The timing model gave each instance one domain, from its first
clock pin, and a block RAM's first is its read port's: every pin of
those 32 `RAMB18`s, write enables and data included, was timed against
`clk_usb`'s 10.4 ns. No write into them was ever late, by the model; on
the part, words came back as halves of two samples, the halves meeting at
the 18-bit columns of that stage's 72-bit word (see the section before).
`PlaceTiming::pin_domain` now gives a pin a domain of its own, and a block
RAM's `p0_` and `p1_` pins their own port's clock's. With it, 133 to 212
of those writes were late on five seeds, at up to 5.8 to 7.2 ns, from
write registers to RAMs in block RAM columns 19 and 94, 75 tiles apart;
the part passed 26, 29, 24, 31 and 34 (mean 28.8, against 28.0 for the
same seeds without it), and kept.

**Keeping the stage together.** With the two FIFO stages confined to
columns 8 to 45, rows 0 to 110 (a region in `husky_plus.rcf`, not kept),
the ADC's test pattern came back exact at 250 MHz on every seed that read
it, for the first time on five seeds running; the stage's write enables
were still late at up to 6.6 ns, one register reaching four segments of
four RAMs each, and the suite passed 29, 32, 26, 27 and 27 (mean 28.2):
`fastest`, `ADCaltfast` and `adc_reset` still failed on four of five.
Registering the write again in each segment (`husky_fifo`'s banked
memory; its testbench passed, and caught a segment that never wrote) made
four seeds of five fail to build: 28 clock pins on general interconnect
on one, a clock row's `BUFHCLK` wanted by two clocks on two. The placer
does not budget a clock region's clock lines, and a few hundred more
registers in the wrong places is enough to find that out. Not kept.

### The second FIFO stage's writes registered by each segment: past NewAE's count (2026-10-31)

With block RAMs timed in their own ports' domains (the section before),
what was late in the ADC's second FIFO stage was the write's **address
and enable**, never its data: one `wen` and `waddr` a bank reached four
segments of four `RAMB18`s each, 40 rows of block RAM. `husky_fifo`'s
banked memory now registers the address and the enable again in each
segment, from the same sources and in the same cycle as before, so that
the registers can sit by that segment's memories: eleven registers a
segment, 88 in all. The data stays one register a bank (a copy a segment
was 576 more registers, and with them four builds of five did not
route). The stand-ins' testbench passes with and without `PLUS`, and
fails with a segment that never writes.

Five seeds of master with it, on the part:

| seed | 1 | 2 | 3 | 4 | 5 | mean |
|---|---|---|---|---|---|---|
| passed of NewAE's 40 | 32 | 36 | 38 | 39 | 37 | 36.4 |

And seeds 6 to 10 of the same: 38, 38, 34, 34 and 30. Over the ten, a
mean of 35.6, seven at NewAE's 35 or above; all ten routed at their first
placement, all ten read the ADC's test pattern exactly at 250 MHz, and
`fastest`, `ADCaltfast` and `adc_reset` passed on all ten. What is left
to vary with the seed is the logic analyser:
`glitch_output_sweep_width` failed on five of the ten, `glitch_width` on
five (NewAE's own bitstream fails it), and `fpga_version` on all, which
checks for NewAE's own build time.

**The analyser's FIFO banked: its sweeps pass, the rest does not.** The
analyser writes its samples at 400 MHz into `fifo_generator_semipro`, one
16K-word memory over sixteen block RAMs with one write address and
enable: the shape the ADC's FIFO had. Made two banks (`BANK_AW` 13), so
each segment registers its own write, `glitch_output_sweep_width` passed
on all five seeds, but the suite passed 24, 31, 30, 21 and 33 (mean
27.8): every `pll` case failed on every seed, and the ADC captures on
two. Not kept. The PLL tests failed in `find0to1trans(refclock)[0]`: the
analyser's capture of the reference clock had no rising edge in it. In
those tests the analyser samples at about 12 MHz, slower than the 96 MHz
read side, which the testbench had not tried; with its write clock at
that ratio both the banked and the original FIFO pass in simulation, so
what the part does differently is physical and not yet traced.

On the part, set up as `test_pll[15e6-1-True-16]` sets it up (the 20-pin
group, 100 samples, sampled at 240 MHz), a banked build (seed 5) captured
the ADC's clock on channel 8 as a clean square wave and channel 5, `hs2`,
as all ones; seed 4 of master captured both. So the capture works and
what it samples on channel 5 does not move. Channel 5 is not the pin:
`reg_la`'s `hs2` is `target_hs2`, a tristated top-level output, and the
mapping reads `rearclk` (the `BUFGMUX` of the PLL and glitch clocks)
itself, which leaves the clock network for a table input through a
clock fan-out wire (`GFAN`) or a bounce. Listed for both builds, the
route to the pad, its enable's and every such clock-to-data connection
enter their tiles the same ways; nothing in the routes says which build
the part will read as all ones. Master's seeds fail a `pll` case on three
of ten, so this is not the banked FIFO's alone. Not traced further.
*(That reading is wrong, and kept because it is where the search went
astray: the listing compared each connection's first and last tiles and
not the way between them. Listed whole, the banked build's `rearclk`
went through a regional clock buffer that is never lit. See "A regional
buffer taken for wiring", below.)*

**It is not the FIFO's bits.** The analyser's group 7 (not in NewAE's
driver; written to `LA_CAPTURE_GROUP` directly) feeds each channel a
fixed toggling pattern. On the banked build channel 5 toggled there as
on master's; so the FIFO stores bit 5 and bit 14 as it should, and what
the PLL capture sees as all ones is `rearclk` itself, sampled as data.

**What the glitch sweeps follow.** The ten seeds of master built again
with the analyser's clock declared at the 400 MHz the tests run it at
(`create_clock -name la_obs -period 2.5 reg_la.observer_clk_prebuf`, a
measurement only: all ten bitstreams came out bit for bit as before) put
about 670 of its endpoints past 2.5 ns on every seed. Of them one
separates the five seeds whose `glitch_output_sweep_width` failed (1, 5,
8, 9, 10) from the five whose passed: the write address of the
analyser's FIFO's block RAMs, `single.mem$ram_w0_d2.p1_addr`, at 3.57 to
3.81 ns on every failing seed and 3.06 to 3.47 on every passing one. That
is the shape the ADC's FIFO had, one write address for all its RAMs, and
banking it (above) made the sweeps pass on five seeds of five; what
banking also did to `rearclk` is the open question. The stand-ins' testbench now checks that FIFO too (a stream
across its clocks in order, and 16,385 words held and given back in
order), which the original passes, banked or not.

**One bitstream, three times.** What varies is the placement a seed
gives, not the part: seed 4's bitstream passed 39, 39 and 38 in three
runs of the suite, seed 3's 38, 37 and 38, the differences being glitch
cases that move by one either way. The flow is deterministic, so
`examples/husky/build_plus.sh` now passes `--place-seed 4`; built through
that script on 2026-10-31 it wrote seed 4's bitstream bit for bit, in 41
minutes. (Its default before was the placer's own seed, never measured
on the part.) Any change to the sources or the flow gives every seed a
new placement, and the choice has to be measured again.
*(Measured again on 2026-11-01, after the BUFR hop left the graph; see
below. Seed 4's build now passes 32, and the script passes
`--place-seed 3`, whose bitstream passed 38, 38 and 39 in three runs and
which the script reproduces byte for byte in 39 minutes.)*

**Not the clock regions' twelve lines.** The four builds of five that
failed with every segment's write data copied were read first as a
placement putting more than twelve clocks in one clock region. Counted,
the most any region of the failing build (or of a good one) held was
eight or nine: the route put `reg_la.frequency_int`'s clock, at
`X55Y54`, onto a regional line (`HCLK_CMT_CK_BUFRCLK1`) and general
interconnect, though the region's own `HCLK` row reaches it; another
build (not counted) ended with two clocks on one horizontal clock line.
The reading now is the router's assignment of a clock region's lines,
in some placements, not the placer's; it was not seen on any of the ten
builds above. *(Qualified on 2026-11-01: that count took only the global
buffers' outputs as clocks. The PLL's outputs are clocks too, and so is
a clock read as data by a table, and both take a region's line. Counted
that way, banked builds were asked for up to fifteen clocks in one region.
The count above was not repeated for those builds, so whether it holds
for them is not known. See below.)*

NewAE's own bitstream passes 35. `fastest`, `ADCaltfast` and `adc_reset`,
which had failed on about nine builds in ten, passed on all five. What
failed: `test_fpga_version` on every seed (it wants NewAE's build time,
which no other build has), `glitch_width` and `glitch_output_sweep_width`
cases on some (the first fails on NewAE's bitstream too), and a `pll`
case on two. With the two FIFO stages also confined to one block RAM
column (`ex_RG2`'s region, not in `husky_plus.rcf`) the five passed 36,
32, 30, 34 and 37 (mean 33.8): worse, and not kept. Every seed of both
that read the ADC's test pattern read it exactly at 250 MHz.

### A regional buffer taken for wiring, and a clock region's twelve lines (2026-11-01)

**The PLL failures came from a route through a buffer this flow never lights.**
Listed hop by hop, the route that the banked build's (seed 5) `rearclk`
took to the analyser's tables left the clock network at `X4Y157`. It went
down the column to the I/O tile at `X1Y132`, then through
`HCLK_IOI_RCLK_BEFORE_DIV0 → HCLK_IOI_RCLK_OUT0` at `X1Y130`, then along
the regional line `CK_BUFRCLK0` into row 130's leaves. Project X-Ray's
`ppips_hclk_ioi3.db` lists that hop as `always`. It is in fact the `BUFR`
site, which only its `HCLK_IOI3.BUFR_Y0` feature lights. This flow puts
every `BUFR` on a global buffer and never sets that feature, so the hop
carries nothing, and the analyser read all ones. Master's seed 4 reached
the same tables over row 130's own `HCLK_CK_BUFHCLK1` and read the clock.
Checked by building the route as listed, not by a diff: the earlier
listing (above) compared only each connection's first and last tiles,
and those were the same in both builds.

**A cost did not keep the router off it; taking the hop out did.** The
first fix put a node cost of a million on the regional lines. The same
build took the hop again, because a critical connection's search weighs
`slack × cost + criticality × delay`, and the hop's delay is small. The
hop is now never built (`is_regional_buffer` in `xray/mod.rs`). Two tests
cover this: a name-level one, and `a_regional_buffer_this_flow_never_lights_is_no_road`,
which loads `HCLK_IOI3` tiles from the database. The second fails with
the skip disabled. Neither would catch another `always` pseudo-pip that
is really a site.

**Master's sources with the hop gone (MF, seeds 1 to 5)** passed 30, 35,
38, 32 and 37 tests (mean 34.4). Before the change, master's same seeds
passed 32, 36, 38, 39 and 37. All five MF builds routed on the first
try, and all five read the ADC's test pattern exactly at 250 MHz. The
spread is in the glitch sweeps, as before. A `pll` case failed on seeds
1, 2 and 3, one case each, so this is not all of what the `pll` tests
follow.

**With the hop gone, the banked builds stopped routing.** Of the banked
builds (BF, seeds 1 to 5), only seed 1 routed (27 passed: the ramps,
`adc_reset` and glitch cases failed). The other four gave up after 100
passes, and placing again once did not help. Each ended with two clocks
on one horizontal line of the region left of the spine around row 130
(`X46Y124/CFG_CENTER_CK_BUFHCLK1` to `4`): `rearclk`, the user I/O PLL's
outputs and `ADC_clk_fb`. The hop had been the overflow: a thirteenth
clock with no line had gone onto a regional line instead.

**A clock region has twelve lines, and the placer now counts them.** A
7-series clock region carries twelve clocks on its horizontal lines
(`HCLK_CK_BUFHCLK0` to `11`) on each side of the `CLK_HROW` spine. The
regions are banded by the `HCLK` rows. A region spends a line on a clock
when any of its cells reads that clock, as a clock or as data. The clocks
counted are the global buffers' outputs and the PLL's and MMCM's clock
outputs (`CLKOUT*` and `CLKFBOUT`), not their `DO` or `LOCKED`. Counting
those as well put 86 clocks in one region, a count no route could match.
Read this way, seed 2's busiest region was asked for 15 clocks. Six of
them had one reader each: the user I/O PLL's four outputs, each muxed
onto a `USERIO_D` pin by a table beside its pad; the glitch trigger's
clock; and `reg_la.source_clk`.

The anneal is now charged `CLOCK_LINE_COST` for each clock a region is
asked for past its lines. That alone left the region at 15: a lone reader
pinned beside its pad cannot leave its region in one move of the
anneal's window. So a pass after the anneal (`relieve_clock_regions`)
takes each overfull region's least-read clock. It moves every reader of
that clock to the nearest free site the cell may take, inside its
constraint region, in a region with a line to spare. If a reader cannot
move, it tries the next clock. Two tests cover this. One checks that the
charge equals a fresh count after every move and its undo. The other
checks that a full region's clock leaves with its readers. Each was
mutation-checked twice and failed both times. On master's sources no
region asks for more than 11, the pass moves nothing, and all five seeds' bitstreams came out byte for byte the same
as the MF builds' (checked with `cmp`).

The banked builds with the budget (CR, seeds 1 to 5) all placed with at
most twelve clocks in any region, moving two or three cells. They are
slow to route all the same. Seeds 2 and 4 converged at about pass 60,
seed 3 at 76, and seed 5 was still going past 85. Seed 1 gave up after
100 passes and was placed again. It gave up on general interconnect: of
the 16 nodes still overused, the eight it named (`WW4END1`, a block RAM
address's bypass, and others) include no clock line. At pass 30, seeds
1 and 5 still had about 700 nodes overused, where master's seeds had 55
to 176. Seed 5 too gave up on general interconnect (`NW6END0`,
`SS6BEG3` and others, no clock line) and was placed again.

On the part they passed 38, 38, 38, 26 and 34 (mean 34.8, against MF's
34.4), and every seed read the ADC's test pattern exactly at 250 MHz.
`pll` cases still failed on three of five: one on seed 3, three on seed
5 and four on seed 4. So the BUFR hop was not all of what the `pll`
tests follow, as master's seeds had already shown. Seed 4 also failed
nine glitch cases. The sweeps passed on seeds 1, 3 and 5. Four tenths of
a test is within one seed's swing, and two seeds in five took a second
placement against none for MF. Banking the analyser's FIFO stays out of
`examples/husky/fifo_generator.v`.

**NewAE's bitstream measured on the same forty: 36, not 35.** The 35
quoted throughout came from one run of a wider selection (47 tests,
`hw/ref_run1.txt`), counted down to the forty. On 2026-11-01, NewAE's
bitstream ran through exactly the suite every build above runs. Run
twice, it passed 36 both times. It failed the four `test_glitch_width`
cases each time, and on neither run any `pll` case. So the `pll` failures
above are Reticle's: on master's seeds a phase between the reference and
the ADC clock 2 to 3 analyser samples off its first reading, where the
test allows 1. Where a count above is compared with 35, read 36. The
pinned seed 3 passed 38, 38 and 39, and failed `test_pll[5000000.0-4-True-40-1-1-xtal_ref_mul4]`
on two of the three runs. Of MF's five seeds, two reach 36 (38 and 37).

**Not the wiring into the analyser's capture flip-flops.** `test_pll`
measures the phase by sampling two clocks as data. The analyser
registers hs2 (`reg_chipwhisperer.rearclk`, a BUFGMUX that clocks no
flip-flop) into `reg_la.capture5_source`, and the ADC clock
(`ADC_clk_fb`) into `capture8_source`. A seed whose route made one of
those paths longer than the other would shift the reading. To check,
a throwaway report was added to `--timing-endpoints`. It walked from
each clock through at most four LUTs to the first sequential pin and
printed the router's wire delay per hop. Rebuilding the five seeds with
it produced bitstreams byte-identical to MF's. Wire delay summed along
each path, LUT delays excluded:

| seed | `pll` on the board, MF's run | hs2 → `capture5` | ADC → `capture8` | difference |
|---|---|---|---|---|
| 1 | fails 5 MHz ×4 | 3.30 ns | 2.85 ns | 0.45 ns |
| 2 | fails 15 MHz ×3 | 3.64 ns | 2.71 ns | 0.93 ns |
| 3 | fails 5 MHz ×4 | 3.11 ns | 2.16 ns | 0.95 ns |
| 4 | passes | 3.68 ns | 2.54 ns | 1.14 ns |
| 5 | passes | 3.01 ns | 2.57 ns | 0.44 ns |

Neither the paths nor their difference sort the failing seeds from the
passing ones: seeds 1 and 5 differ by 0.01 ns. ("Passes" is one run
each, and seed 3 alone fails only one run in five, so it is weak
evidence in that direction too.) Nor could they. A
failure is a jump of exactly two analyser samples, 10 ns at the 200 MS/s
of the 5 MHz ×40 case, and these paths differ by under a nanosecond.
On the board, the failing case run alone on seed 3 failed one run in
five, "delta -3 with reset on iteration 4", always just after
`reset_adc` reset the CDCI6214. A 40-reading histogram of the same
measurement without the reset (`hw/pllphase.py`) gave −1 on all forty,
for seeds 3 and 4 and for NewAE's bitstream alike. So the shift comes
in with the clock chip's reset. Something in the design responds to it
differently. It is not the static delay of these paths, and the report
was not kept.

*Corrected the same day: it is not the reset either, and not a phase.
Forty readings were too few. Three hundred, 150 recalibrations and 150
resets, on seed 3 gave −1 296 times, and 1 and 3 twice each. NewAE's
bitstream gave −1 299 times and 0 once. In each of seed 3's four
outliers the analyser's capture is broken at one instant on both
channels: an ADC clock pulse 7 or 9 samples high where every other is 5,
or a stray pulse in the reference. Across the 300, the analyser logged
"FIFO overflow" fourteen times. NewAE's bitstream logged it never. The
captures were 100 samples deep, against a FIFO of 16,384 words. The
reset only happened to come before the capture that lost a word.*

**The analyser's FIFO refusing a write it had room for.** The analyser
writes NewAE's shared `fifo` on its observer clock, and inside that is
the stand-in `fifo_generator_semipro` (`examples/husky/fifo_generator.v`).
The overflow flag is `fifo_overflow_blocked`, set by a write while
`prog_full` is high. `prog_full`'s threshold is 14,376 words, so the
flag cannot be set honestly by a 100-sample capture. In the endpoint
report of seeds 1 to 5 (ME, the same bitstreams as MF), on every seed, `full_q` was at 8.41 to 9.02 ns and `prog_full_q`
at 8.85 to 9.64 ns, against the domain's 4.17 ns. `test_pll` runs that
clock at 200 MHz, 5 ns. Each path ran from `reg_la.fifo_wr` through
`do_write`, the pointer's increment, the subtraction of the synchronised
read pointer and the comparison: the stand-in computed both flags as
the one-clock FIFO does. A `full` captured before it settles refuses the
next write. The word refused holds two samples, which is the two-sample
jump `test_pll` reports.

The routed summary showed none of this, giving the domain 5.67 ns,
because `husky_plus.rcf` set those registers to two periods (2026-10-29).
Its reading was that the analyser writes only every other cycle
(`ticktock`), so the pointer and flags change at most on every second
edge. That was wrong. `wr_en` is a register, and it falls on the edge
after each write. So what `full` takes on that next edge was launched one
period before it. Those lines are gone. In its place the stand-in's
two-clock write side has every path from `wr_en` go through one choice
at its end:

- the pointer takes `wptr_inc`, a register one ahead;
- `full` is the pointer, or that one ahead, equal to the synchronised read
  pointer a lap on, against the read pointer's own register;
- `prog_full` is the count a cycle late.

On the next build (FG) those paths were 6 to 7 ns. What remained was one
lookup table, `do_write`, placed 60 columns from `fifo_wr` and the flags,
because it also drove the write enable of every block RAM. With two
clocks the memory now takes each write a cycle late from registers of
its own. The read side cannot see the word sooner, because the pointer
showing it is registered as gray code on that same edge and then crosses
two flip-flops. The testbench checks both changes and fails each of these
mutations:

- `full` a word early;
- `full` without the write's choice, which overwrote a word;
- `wptr_inc` reset to 0;
- the pointer always taking `wptr_inc`;
- the memory written at the live pointer.

Nothing in it checks a two-clock `prog_full` cycle by cycle.

Measured, 2026-11-01. FG4, with the flags from registers but the memory
still written from `do_write`, gave a phase of 0 on all 300 readings
with no overflow logged. A constant of 0 rather than −1 is a different
placement's fixed offset, and the test only checks that the phase stays
the same. FH, with both changes, places the analyser clock's latest
endpoint at 5.57 to 5.93 ns on seeds 1 to 5, now the capture counter and
the memory's enables. Timed honestly, that is better than the 7.89 to
8.55 ns the flags had given FG. NewAE's forty tests passed:

| seed | MF (master) | FH |
|---|---|---|
| 1 | 30 | 37 |
| 2 | 35 | 39 |
| 3 | 38 | 34 |
| 4 | 32 | 39 |
| 5 | 37 | 35 |

That is a mean of 36.8 against 34.4. Against NewAE's own 36, three
seeds are above and two below. No `pll` case failed on any seed. Seeds
2 and 4 failed only `fpga_version`, which reads a build date and which
every build of ours fails. Seed 1 failed one `glitch_width` case, and
seeds 3 and 5 three each, from the four that NewAE's bitstream fails.
Seeds 1, 3 and 5 each failed one `glitch_offset`, and seed 3 one
`glitch_output_sweep_width`. Each seed ran once.

Seed 4 passed 39 again in two more runs, failing only `fpga_version`
each time. `build_plus.sh` now places with seed 4. Built through it, the
result is FH4 byte for byte, in 43 minutes beside a board job.

Seeds 3 and 5 ran again and failed exactly the same tests as before:
34 and 35. Every failure beyond `fpga_version` is a case at 40 times a
10 MHz clock, where the analyser samples at 400 MHz, 2.5 ns. The
analyser's domain is timed at 4.17 ns. On every seed of FH, the 76 to 94
endpoints of that clock later than 2.5 ns are all later than 3.5 ns as
well. The main ones are the FIFO memory's write enables, at up to
4.87 ns, from the one address register 76 columns from a block RAM's
decoder, and NewAE's 32-bit `capture_count`, at 5.66 ns along its carry
chain. So at 400 MHz a seed passes or fails by where its late paths
happen to fall on the part, not by a margin the estimate shows.

**The hybrid strategy measured again, with the FIFO fixed.** The
board-side reason it was set aside above was measured while the FIFO
was losing words at a rate that differed by seed. It was ported onto
master (FH's sources) and routed at FH's five placements, all ten
builds side by side:

| seed | FH passes, visits | hybrid passes, visits |
|---|---|---|
| 1 | 76, 12.50 G | 91, 12.32 G |
| 2 | 76, 13.18 G | 89, 16.16 G |
| 3 | 84, 12.93 G | 77, 17.17 G |
| 4 | 72, 6.83 G | 85, 5.97 G |
| 5 | 73, 10.31 G | 77, 7.36 G |

In all, 59.0 G against 55.8 G: on these placements it saves no work.
(The 4.44 G above was one placement of an earlier build; these routes
visit between 1.3 and 3.9 times as much.) It was not taken to the board, and
is not kept.

**The analyser's FIFO banked again, with the flags fixed.** Banking
(`BANK_AW` 13, above) had been set aside for `pll` failures. Both faults
behind those have since been fixed: the regional buffer used as wiring,
and the late flags. So it was measured once more, on master at 6c6f38d,
seeds 1 to 5 (HB, 2026-11-02). The suite passed 34, 34, 32, 24 and 24.
Every seed failed `fastest`, `ADCaltfast`, both `ADCfastsegments` cases
and `adc_reset`, which every FH seed passed. The ADC clock's routed
estimate went from 6.27–7.37 ns to 8.35–10.16 ns. The 400 MHz cases it
was for passed on four seeds of five, but what it took from the ADC's
fast FIFO costs more. Not kept.

**Nor segmented writes alone.** A gentler version left the ADC's FIFOs
alone and the analyser's memory as one. Each of its sixteen 1024-word
segments wrote from its own registered enable and address, and on the
read side only the segment choice the single memory already makes (SG,
the same five seeds, 2026-11-02). It passed 36, 36, 39, 27 and 35, a mean
of 34.6 against FH's 36.8:
- seed 3 went from 34 to 39;
- seed 4 went from 39 to 27, failing every 40× glitch case, a 100 MHz
  sweep and two `pll` cases;
- seed 1 lost `ADCaltfast` and an `ADCfastsegments` case.

Not kept. Across FH, HB and SG, the 400 MHz analyser cases pass or fail
by seed whatever is done to this FIFO's write side.

### Vivado on the same sources, and small designs against it (2026-11-02)

**Where the 400 MHz failures are.** On seed 3 of FH, `test_glitch_width`
read ratios about half of what it expects (0.48 for 0.95, 0.25 for 0.52).
Captured whole on the part (`hw/gwprobe.py`), every other word of the
analyser's capture read back as zero, on every channel. A second capture
after it (`hw/staleprobe.py`) began with the first capture's words: so
the zeros were USB reads that got nothing and popped nothing, leaving
half the capture in the FIFO. FH4 read both captures whole. The read
side's `stored` in the analyser's stand-in, `fifo_generator_semipro`,
was at 12.2 to 14.8 ns of `clk_usb`'s 10.4 on every seed, and
`prog_empty_q` at 13.5 to 16.5. Computed from registers instead,
mirroring the write side, the five seeds (RF) passed 24, 27, 26, 29 and
29. The change also applied to the ADC's two-clock FIFO, and the ADC's
captures above 160 MHz came back empty; the 40x cases were still wrong.
Not kept. Which half of that was the ADC's and which the analyser's is not
separated.

**Vivado's build of NewAE's own project.** NewAE's documentation says
they build with Vivado 2022.1. It says the errors about missing IP when
opening the project are development ILAs and harmless. It also says a
build whose register reads and writes fail (`test_reg_rw`) happens, and
that the cure is another strategy. At 2dfe1bc the Plus's project also
expects these, none of them in the repository:
- `fifo_generator_semipro` and `trigger_fifo`, from a sibling
  `plus_optimization` checkout;
- `async_resetFFstyle2.v` from the same sibling;
- `trigger_cdc.v`, which `develop` added to its sources but not to the
  project (c98eb2f).

Branch `main` carries the semipro FIFO as a `.xcix`. It is 32,768 words
deep with `prog_full` at 32,776, and NewAE's driver allows the Plus 65,535
samples a channel, two to a word. *So the stand-in's 16,384, quoted from
`fifo_generator_semipro_sim_netlist.v` in tracewhisperer's `sim/`, is half
the real depth. That simulation netlist is stale. No test of the forty
captures enough to notice.* Our checkout's tracewhisperer submodule is at
542b1cc (`origin/pro`), not the 79cd9a2 that 2dfe1bc records. Every
Reticle build above used 542b1cc, and so did the Vivado build here.

With those supplied, Vivado 2026.1 built the project in 8 min 41 s. Its
`clk_usb` had 461 setup and 6,858 hold violations, worst −4.7 and
−6.8 ns, through NewAE's USB read path with 7.6 ns of clock skew. On the
part it passed 3 of the 40, failing `test_reg_rw`, twice. That is the
failure the documentation describes. Vivado 2024.1 did not synthesise the
project's FIFO cores, and was not pursued.

**Speed, on the same sources.** Run non-project with our stand-ins and
NewAE's `cwhusky_100.xdc` alone, Vivado 2026.1 took 8 min 18 s. Of that:
- synthesis 5 min 11 s;
- optimisation, placement and physical optimisation 1 min 48 s;
- routing 47 s;
- bitstream 26 s.

Five Reticle builds were running beside it. Reticle's own build of the
same sources takes about 41 minutes, 31 of them routing. Vivado's
non-project bitstream, constrained by `cwhusky_100.xdc` alone and so
without what `husky.rcf` adds, passed 3 of 40 on the part, failing
register reads too.

**Small designs against Vivado.** `testdata/fpga/vivado/` holds designs
the shape of something this flow got wrong in the Plus. Each comes with:
- Vivado's constraints;
- Reticle's constraints;
- the script that ran Vivado;
- an excerpt of Vivado's own timing report.

`tests/fpga_xray_vivado.rs` builds each with Reticle and compares the
estimate with the excerpt, without needing Vivado.

| design | path | Vivado 2026.1 | Reticle |
|---|---|---|---|
| `carry_counter` (`reg_la.capture_count`) | into the top bit | 1.972 ns | 4.60 ns |
| `analyser_fifo` (the stand-in alone) | write count `wused_q[14]` | 1.929 ns | 3.74 ns |
| | `stored` | 4.147 ns | 6.37 ns |
| | the word read, `dout` | 4.251 ns | 6.94 ns |

The counter's gap is the timing model's. It charges 0.3 ns per `CARRY4`
where Vivado gives 0.089 along the chain. It also charges the untimed
pip's 0.175 ns on the hop into each `CARRY4`, which is this flow's own
pip, where Vivado's net is 0.000. Corrected (0.114 along, 0.42 to enter,
nothing on the hop), the estimate was 2.40 ns. Five Husky Plus builds
with that model (TM) passed 32, 20, 37 and 33 on seeds 1, 2, 3 and 5,
against FH's 37, 39, 34 and 35. Seed 4 did not route, and the ADC
clock's estimate rose from 6.3–7.4 ns to 7.6–8.2. So the pessimism is
standing in for something else the model gets wrong, and it stays until
that is found.

The FIFO's first gap is the mapper's. Vivado puts `wptr - rptr_w` on the
carry chain, as a `LUT2` and four `CARRY4`s. This flow keeps
subtractions off the chain, for the October board failure recorded at
`PrimitiveOptions::min_subtract_carry_width`. Both tests are ignored
targets, which `cargo test -- --ignored` runs, so a fix shows as a pass.

### Where the build's time goes, against Vivado (2026-11-03)

**A benchmark Vivado can run too.** The Apple II for the Basys 3
(`examples/apple2`, top `apple2_basys3`) maps to 1,663 lookup tables, 320
flip-flops and 13.5 block RAMs. Reticle exports that mapped netlist with
a Vivado script, so both tools place and route the same cells.

| | Vivado 2026.1 | Reticle (effort 10) |
|---|---|---|
| placement | 16 s | 138 s |
| routing | 25 s | 20 s |
| worst path | 18.29 ns (WNS −8.29 at 10 ns) | 18.16 ns, estimated |

On a design this size Reticle's result is as good as Vivado's and its
routing as fast, and the placement is the gap. Kept from it:

- **A timing round that moves nothing ends the rounds** (7f008d6). Rounds
  2 and 3 left the Apple II exactly as round 1 did. Placement fell from
  138 s to 96 s, with the same route. On the Husky Plus every round moves
  something, and all three still run.
- **The move generator reads a column's rows from a table** (d14b0a7),
  not two binary searches per move: the same picks, about 7 % faster.
- **Effort 3 by default on this fabric** (b2af71d). The Apple II gave
  18.95 and 18.17 ns at 3 against 18.73 and 18.40 at 10. The NES gave
  18.63 against 19.56. Placement took a third of the time.

**Not kept: fewer moves on the Husky Plus.** The Plus asks for more than
the per-temperature cap of a million moves at any effort, so effort 5 and
10 built the same five seeds bit for bit. Capped at 300,000 instead, it
placed in 332 to 455 s against 639 to 760 run beside it. But wirelength
rose 13 to 33 %, and the ADC clock's placement estimate from 10.0–11.1 ns
to 14.7–17.8. A design this dense uses its million.

**The Husky Plus's route, and three remedies that did not help.**
Routing seed 4's placement, cached so that the router runs alone, takes
2,109 s, 72 passes and 6.83 G node visits. Passes 15 to 26 are most of
it, at 200 to 400 M visits each. About a third of that is the eight bits
of `U_usb_reg_main.reg_datao`, 535 sinks each. Single searches in those
passes visit up to 9.4 M nodes.

Probed, the reason is the cost and not the estimate. In a late pass an
uncritical search's estimate starts at 0 to 80. The path it finds costs
100 to 165, and its dearest step, 80 to 107, is one wire another signal
holds: occupancy 1 times a present factor near 20 and the history. The
search must cross one such wire, and first it visits every node cheaper
than that. A signal's box grows a tile on each side for every congested
pass, so by pass 20 that is thousands of tiles. What was tried:

| change | route | passes | visits |
|---|---|---|---|
| as it is | 2,109 s | 72 | 6.83 G |
| an uncritical search past 200,000 visits made again with the estimate weighed 4x | 2,946 s | 80 | 9.59 G |
| the same past 50,000 | not legal after 4,650 s | | |
| the box's margin capped at 8 | 2,529 s | 69 | 7.21 G |
| capped at 5 | 2,902 s | 82 | 7.82 G |

Weighting the estimate made paths worse, and the negotiation took longer
to settle. Bounding the box made bounded searches fail and the signals
unboxed. Two changes to the inner loop gave the same bitstream and no
measurable time:
- a signal's box kept between passes;
- its physical node read from the same record as its geometry.

The visits are the cost, not what one visit costs.

**A cap on what an uncritical search pays for congestion, lifted before the end.**
The probe above suggested capping, for uncritical searches only, the
present factor at 10, so that crossing a held wire stays cheap enough not
to flood. On seed 4's cached placement it routed in 1,581 s, 89 passes
and 4.55 G visits, against 2,109 s, 72 and 6.83 G. The clock estimates
were the same. Built from scratch on five seeds beside the uncapped
binary, measured in visits because contention differed between builds:

| seed | uncapped | capped at 10 | capped, lifted below 100 overused |
|---|---|---|---|
| 1 | 76 passes, 12.50 G | did not converge | did not converge |
| 2 | 76, 13.18 G | did not converge | 91, 7.02 G |
| 3 | 84, 12.93 G | 82, 5.87 G | not built |
| 4 | 72, 6.83 G | 89, 4.55 G | 78, 4.37 G |
| 5 | 73, 10.31 G | did not converge | 96, 5.21 G |

"Did not converge" means a hundred passes ending with two or three nodes
overused and two signals rerouted each pass, then the flow's re-placement,
an extra 40 to 70 minutes. A capped charge leaves the last few signals no
reason to leave a shared wire. Lifting the cap once fewer than 100 nodes
are overused, or on the existing stall rule, fixed seeds 2 and 5 and
roughly halved their visits. Seed 1 still ended its hundred passes on two
nodes. One seed in four that falls back to re-placing costs more than the
other three save, and the build must route every seed, so this was not
kept. It shows where the time is: the middle passes, with thousands of
nodes overused, cost up to half again what they need to. The last few
nodes need the full charge. A remedy has to cut the first without
weakening the second.

Lifted below 1,000 overused nodes instead, which is still the middle of
the route, it is kept (`xray::UNCRITICAL_PRESENT_CAP` and
`UNCRITICAL_CAP_UNTIL`). Six seeds, each built beside the uncapped router:

| seed | uncapped | lifted below 1,000 | pips | `clk_usb`, ADC |
|---|---|---|---|---|
| 1 | 76 passes, 12.50 G | 80, 10.47 G | −2.5 % | same |
| 2 | 76, 13.18 G | 74, 9.34 G | −3.4 % | same |
| 3 | 84, 12.93 G | 83, 8.54 G | −3.1 % | same |
| 4 | 72, 6.83 G | 75, 5.58 G | −1.6 % | same |
| 5 | 73, 10.31 G | 72, 6.95 G | −2.1 % | 16.62 ns against 16.81, ADC same |
| 6 | 87, 15.05 G | 85, 9.07 G | −2.9 % | 6.41 ns against 6.55, `clk_usb` same |

Every route converged. Visits fell from 70.8 G to 50.0 G, 29 %. The
clock-glitch MMCM's estimate rose by 0.7 to 2.4 ns, against a 100 ns
period. Lifted below 100, seeds 2 to 6 visited less still (4.4 to 7.0 G),
but seed 1 did not converge. This is checked in software only: the
Husky Plus was in use by another project, and how the new routes do in
NewAE's tests has not been measured.

**Lifting the cap gradually: at first not kept, and then kept.** Lifted, the cap jumps from 10
to the full charge, near 120 by then, and on seed 4 the next pass
visited 665 M nodes against 123 M. Passes 23 to 28 took 870 s of the
1,959 s route. Growing the cap by the charge's own 1.3 a pass instead,
on the same six placements:

| seed | lifted at once | grown |
|---|---|---|
| 1 | 80 passes, 10.47 G | did not converge (3 nodes) |
| 2 | 74, 9.34 G | 71, 7.92 G |
| 3 | 83, 8.54 G | 67, 5.64 G |
| 4 | 75, 5.58 G | 75, 4.80 G |
| 5 | 72, 6.95 G | 73, 5.52 G |
| 6 | 85, 9.07 G | 63, 5.99 G, ADC 7.11 ns against 6.41 |

Seed 1 is the one that fails every variant that weakens the late charge.
It ended on two signals of `U_usb_reg_main.reg_address` sharing
`X136Y92/SS2BEG0`, and two bits of `reg_la.capture_count` sharing a
`FAN_ALT5` into one carry. Those are pairs taking a wire from each other
every pass, so a cheaper middle is only safe once that end is
understood.

That reading blamed the wrong thing. "Weakens the late charge" was a
guess, and a trace of seed 1's last passes showed the pairs were not
uncritical searches at all. All four connections have criticality 0.90 to
0.99, so they pay [`Timing::present_cap`]'s capped charge, weighed at
1 − criticality, and the ways round cost little more: 1,985 against 1,958
for one of `capture_count`'s, 3,207 against 2,945 for one of
`reg_address`'s. The search was not boxed in: over 128 traced searches,
the way round cost the same with the box and without it. The rule meant for this is the stall
that lifts that cap, and it never fired, because the overuse went on
falling by one node at a time (8, 7, 6, 5, 4, 3) and every new low reset
its count. `FAN_ALT5` had by then been overused for 84 passes.

So a critical connection now pays the uncapped charge on a node overused
for 20 passes in a row (`xray::CRITICAL_CAP_RUN`). The cap stays
everywhere else. Against the same six placements, with the two together:

| seed | lifted at once | grown | run alone | grown, with the run |
|---|---|---|---|---|
| 1 | 80 passes, 10.47 G | did not converge | 81, 12.14 G | 74, 7.98 G |
| 2 | 74, 9.34 G | 71, 7.92 G | 81, 10.69 G | 69, 8.17 G |
| 3 | 83, 8.54 G | 67, 5.64 G | 80, 8.49 G | 76, 6.24 G |
| 4 | 75, 5.58 G | 75, 4.80 G | 69, 6.54 G | 62, 4.42 G |
| 5 | 72, 6.95 G | 73, 5.52 G | 67, 8.18 G | 73, 5.41 G |
| 6 | 85, 9.07 G | 63, 5.99 G | 92, 8.96 G | 56, 6.66 G |

The last column is kept: 38.9 G against 50.0 G lifted at once and 70.8 G
with no cap, 45 % less than where this began. `clk_usb`'s and the ADC's
estimates equal the lifted-at-once route's on all six. Seed 6's 7.11 ns
in the grown column is 6.41 with the run. The observer's are unchanged,
and the clock-glitch MMCM's moved from 13.04–17.19 to 13.86–18.01 ns,
better on two seeds and worse on four, against its 100 ns period. The
run alone is slower than the route without it, so it is what makes the
growth safe, and not a saving of its own.

Seeds 7 to 12, which took no part in choosing any of this, also converged
on the first placement: 58 to 84 passes, 4.19 to 7.75 G. Their `clk_usb`
is 16.50 to 16.62 ns. Their ADC is 6.91 to 7.47 ns and 9.09 on seed 11,
the worst of the twelve. Those six have no uncapped build beside them, so
whether seed 11's figure is the placement's or the router's is not known.
Twelve seeds converging says this fails rarely, not that it cannot.
Checked in software only, as above: NewAE's tests on these routes wait
for the board.

**Not kept: a table for a macro's sites.** A profile of the whole Husky
Plus placement (870 s, 49 samples a second) put 17 % in
`SiteRules::allows`, 14 % in its check of each control pool, 14 % in
`propose`, 13 % in `macro_sites` and 10 % in `apply`. `macro_sites` scanned
every site of a kind for each member's tile, which looked like most of
its 13 %, and the estimate was a saving of up to 10 %. Reading them from
`KindSites` instead, built beside the old binary on seed 4, placed in
904 s against 911 s. That is under 1 %, within the noise, so the scan
was not what the profile was showing, and what it was showing is
probably `allows` inlined. The legality checks are the placer's cost, and
they do real work on every move.

**Asking legality after cost: kept (2026-11-04).** Most moves are refused on
cost, so the anneal now applies a move, tests it, and only asks `SiteRules` of
the moves that passed. Measured on the Husky Plus, twelve seeds, all built at
nice 19 alongside each other:

| | before | after |
|---|---|---|
| place, seed 4, side by side, twice | 799 s, 833 s | 698 s, 717 s |
| route visits, seeds 1-12 | 70.9 G | 63.3 G |
| seeds routed on their first placement | 12 of 12 | 12 of 12 |
| worst final `ADC_clk_fb` path, of a 4.0 ns period | 9.09 ns | 7.18 ns |
| worst final `clk_usb` path | 24.67 ns | 20.24 ns |

Seconds of routing are not in the table, because the two sets ran under
different loads; visits are the comparison. By seed visits fell on nine and
rose on three, seeds 4, 5 and 10, so 11% of the total is a measurement over seeds
and not a promise for one. The timing rows are from the static timer,
not from a board: the Husky was off limits, and **none of these routes has been
loaded**.

The first version was wrong, and the way it was wrong is worth keeping. It
counted the acceptance rate over moves that were both cheap and legal, as the old
order had in effect done over legal moves only. About half of what passes the
cost test turns out illegal on this die (22.7 M moves on seed 4), so the rate read
low, the window shrank and the walk cooled fast. That placed in 729 s, and the
first routing pass came out 8.7% longer, 2703670 pips against 2487839. Reading
the rate from what passed the cost test gave 2459082. A move's legality says
nothing about how hot the walk is. Only on a design where legality refuses
anything does this differ at all: with no shared pins `allows` always says yes, so
those designs take the moves they took before.

This is a modest gain against the build's real cost: placement is about 700 s of
some 3000 s here, and routing, single-threaded, is the rest.

**Not changed: clean-ups that run out.** Once a route is legal, a clean-up
reroutes the critical signals, and after 12 passes still overused it falls back
on the legal routing (`CLEANUP_PASSES`). Those 12 passes are spent for nothing.
Of the twelve seeds above four ran out (1, 4, 7 and 12), at 1.73 G visits of
63.3 G, 2.7 %, and at most 356 s, on seed 4. Could the route tell sooner? Over
all the Husky logs kept on this machine, from many versions of the router, so
only a rough guide, 333 clean-ups stayed legal, 289 opened and recovered and 62
ran out. The first pass's overuse does not separate the last two: at 100 nodes or
more, 28 recovered and 55 did not, and one that opened at 597 recovered. Stopping
sooner was not built. It would save under 3 %, and it changes the bitstream of
any seed whose clean-up recovers late, with no board to say what that costs.

### The same bitstream, sooner (2026-11-09)

Changes that build every bitstream byte for byte as it was, and take a
tenth off the Husky Plus and an eighth to a half off the corpus's designs. Each was checked the same way: both Husky builds' bitstreams have
the hashes they had (`3fd3e4c8…` and, for the Plus at seed 4,
`e57fca47…`), and the seventeen designs of the timing corpus (`qor/` and
the four built with it in "Placement and routing against Vivado's own
flow") at seeds 1 and 5 write the same bitstream, the same Verilog,
constraints and script, and the same log but for the `timing:` lines. All
of that is checked, not quoted.

**Where the time went, profiled** (`perf record`, sampled; the Husky Plus at
49 Hz over its whole build, the corpus at 999 Hz):

- The Husky Plus, 2,003 s: the route 1,582 s, of which the maze expansion was
  47 % of every sample and its queue's pops 26 %; placement 379 s, about a
  quarter of it finding a macro move's sites and judging them
  (`macro_sites`, `SiteRules::allows_lifted`) and most of the rest the
  random reads of drawing and making a move;
  synthesis about 36 s, a third of which was picking names (below).
- A small design, `fsm` at 12.6 s: some 8 s of it is the same for every
  design. `tilegrid.json` was parsed again for each of its nine or so readers
  (29 %), `SiteRules::find_with`
  read the whole die twice (19 %), `node_delays` cloned two strings for every
  pip (12 %), and `physical_nodes` ran three times (5 %).
- `sad`: placement, 47 s of 58, a quarter of it judging the legality of its
  303 carry macros, which is asked before a move is priced because whether
  the move is made at all decides the random stream (so it cannot be asked
  after, as a single cell's is).
- `widemux`: the refinement's three rounds, 2.8 s each, 8.3 s of an 11.9 s
  route.

**What changed:**

| change | where it showed |
|---|---|
| the tile grid parsed once and kept with the text it came from (`XrayDatabase::tiles_shared`) | 3 s of every build |
| `node_delays` keyed by numbered wire names, each tile-type file parsed once, each clock question asked once a name | 1 s of every build |
| `find_with` compares the pins of two sites only when they share a wire, caches role ids, finds shared pools from each wire's sites; and its rules, built once, also answer `route_throughs_needed` | about 2 s of every build |
| `Placement` as `u32`s; `SiteRules::judge` lists the pools a move touches by marking them | placement 10 % on the corpus |
| the maze's queue a radix heap with a four-way heap beside it for what an inconsistent estimate pushes below its floor (`route::Queue`) | Husky Plus route 8 %, corpus routes 10 % |
| `physical_nodes` over the pips in order, skipping joins already made | small |
| new cells and nets named from one index of the module's names (`primitives::Names`, `util::FreshNames`) in the runs that add many | Husky Plus synthesis 36 s to 11 s |
| `const_fold::propagate` finds every aliased net's readers in one walk | Husky Plus synthesis, with the above |

Every one is the same computation done with less: an index instead of a
scan, a parse kept instead of repeated, a priority queue that pops the same
least entry by another route. The queue is held to `std`'s binary heap by a
test over runs whose estimates are few and runs whose estimates are spread
and half below the last pop; each name index is held by a test to the scan
it replaces, the primitives' over names that read as suffixes only through
`u32`'s parse (`a$01`, `a$+2`).

**Measured**, side by side in one session on a shared machine, all at nice 19.
The Husky Plus, two pairs of builds (base is `d94956ac`), each pair started
together:

| | base | after | |
|---|---|---|---|
| first pair, total | 2,037 s | 1,844 s | −9.5 % |
| second pair, total | 2,045 s | 1,812 s | −11.4 % |
| second pair: place, route | 414 s, 1,575 s | 370 s, 1,419 s | |
| second pair: before the database is opened | 36 s | 11 s | |
| peak memory | 5.16 GB | 5.35 GB | |

The Husky (not timing-driven), two pairs: 386 s against 360 s, and 352 s
against 322 s. The first pair of each is the first three commits (the tile
grid, the site rules and legality checks, the queue), the second adds the
names and `const_fold` but not the last two (`mem_scalarize`'s names, and
the clock questions asked once a name). The corpus, both binaries building it
at once, twice over, mean of the four builds of each design (seeds 1 and 5),
with everything but the last commit:

| design | whole build | place | route |
|---|---|---|---|
| `fsm` | 16.2 → 8.1 s | 7.3 → 3.5 | 1.5 → 1.5 |
| `barrel` | 17.6 → 10.2 | 7.5 → 4.0 | 3.0 → 3.1 |
| `regfile_alu` | 37.2 → 28.2 | 14.1 → 10.5 | 15.8 → 14.6 |
| `widemux` | 46.8 → 38.2 | 29.3 → 26.3 | 10.3 → 8.9 |
| `sad` | 71.8 → 62.8 | 58.4 → 54.1 | 5.5 → 5.2 |
| `esad` | 57.2 → 46.5 | 44.0 → 38.2 | 4.6 → 4.3 |
| all 17, summed | 934 → 647 s (−31 %) | 551 → 418 | 126 → 121 |

Those builds ran beside two Husky builds, so the seconds are this session's
and not a benchmark: a design's four builds spread by up to a tenth (a
route alone by more), and a change smaller than that is not claimed.

**Tried, and not kept:**

- *Routing signals in parallel, speculatively, keeping only what a
  sequential route would have made.* Each signal of a batch of eight routed
  against the state at the batch's start, and kept unless an earlier one of
  the batch had changed a node its search read; the rest routed again in
  order. That gives the sequential routing at any thread count, so it was
  simulated before it was built, by recording every search's reads in the
  sequential router: on `regfile_alu` 75 % of the visits are in searches an
  earlier member of their batch invalidates (55 % on `barrel`), and with the
  time of a batch its longest search plus the ones routed again, it would
  have taken 0.77 times as long as it does now, that is longer (0.95 to 1.0
  on `sad` and `widemux`). The searches that cost are the long ones, and a
  long search reads what the others write. Not built.
- *The heap laid out so that an entry's four children are one 64-byte cache
  line.* The same bitstream and no faster: 1,721 s of route against 1,652
  beside it.
- *The router's per-node records aligned to 32 bytes*, so that none straddles
  two lines: 1,719 s, no faster.
- *A node's geometry and its search record in one 64-byte entry*, one line
  read per relaxed pip where there were two: the corpus's routes 9 % slower,
  the copy and the larger table costing more than the line saved.
- *The refinement's search reading ahead*, as the maze does: no difference
  beyond the spread.

**What is left.** The route is three quarters of the Husky Plus, and in it
the expansion's reads of each pip's node (its geometry, its physical node's
use and its search record, each a cache miss into a table of tens of
millions) and the pops of what is now a smaller heap beside the radix one.
The placement's own time is random reads of a move's cells and sites. Both
are the same work done in fewer misses or not at all; neither has an index
to add. The refinement spends its time in visits, 12 million a round on
`widemux`, and only fewer of them would change that.

### The same bitstream, sooner again (2026-12-03)

The whole H.264 decoder takes 83 minutes on a busy machine, half of it
placement. Four changes that write every bitstream byte for byte as it
was. Sampled first (`sample`, resolved to lines with `atos`):

- **A proposal allocated up to four times**: the move, and for a macro the
  members lifted, each member's site and the sites taken. The allocator
  was an eighth of the decoder's anneal. The storage is kept from one
  proposal to the next (`MoveScratch`).
- **Putting a move back priced it.** `undo` ran the same `retile` as
  `apply` and threw the answer away, so a refused move asked what each
  critical connection it touches costs four times, two of them for
  nothing. Most moves are refused.
- **`SiteRules::signal_driven` searched a list** for a role, for every pin
  of every pool a move touches: an eighth of `h264_dpb`'s anneal. It is
  one table now, four bytes a role an instance (a 7-series part has about
  150 roles, so 40 MB for the decoder's 67 719 cells).
- **The route's refinement built an ordered map of a signal's whole tree
  for every search**: a quarter of the decoder's second route. It is a
  list in the route's own order; nothing read the map's order, since the
  search's queue gives nodes back by estimate and then by number.

Counted in instructions retired, the whole build, same seed; the
bitstream's hash is the same before and after for each:

| | before | after | |
|---|---|---|---|
| `blink` (Basys 3) | 45.12 G | 45.08 G | |
| a counter on the FGG484's four pins | 40.78 G | 40.01 G | −1.9 % |
| `h264_dpb`, 2 826 tables | 850.19 G | 715.37 G | −15.9 % |
| the SNES console, 8 810 tables and 72 block RAMs | 2 860.58 G | 2 532.52 G | −11.5 % |

Peak memory footprint is a little down in each (`h264_dpb` 1 055 MB to
1 041, the console 3 438 MB to 3 319). The console's peak *resident* size
read 3.17 GB before and 3.62 after, against a footprint that fell. Why
the two disagree was not found; the machine was under memory pressure
from other builds for the second run, and that is a guess.

The console is `feat/snes-console`'s harness with all its RAM, built from
a copy of that branch: it is not on this one.

**Not measured on the decoder itself**: its build at this commit, before
and after, is three hours on this machine as it is loaded, and the four
above are what was asked for. Its profile says where it would gain.

**What the samples say is left**, on the console's route in passes 5 and
6: 30 % of the router is the small heap that holds what the radix queue
cannot (an estimate weighted past the true cost makes later entries less
than earlier ones, and those go to the heap), and the rest the
expansion's own reads. Neither moved here.

### A way through a table that had no input left (2026-12-03)

The N64 RDP's harness (`feat/n64-rdp-rtl`, `32f44feb`; 7 882 signals) did
not route: "2 node(s) are still oversubscribed after 100 iteration(s)",
`out_r[108]` and a flip-flop's data both on `CLBLL_L_B5`, and with the
retry's seed the same signal against another flip-flop at another site.
It routed on the whole die, where there are bypass inputs to spare.

A flip-flop may take its data through the lower half of a lookup table
beside a function of four inputs or fewer, by one of `A1` to `A5` (`thru`).
Whether a table "leaves room" was counted by the inputs its function
*reads*. A table can carry a signal on an input it does not read; that
signal is still routed, and to the pin it was mapped to, because the
router lets a table's signals change places only among the inputs it
reads. So a table reading four of five connected inputs was offered as
having room, the way had no input to come in by, and it fought the unread
input's signal for one pin until the passes ran out. Room is now counted
by the inputs that carry a signal: at most four of `I0` to `I4`, and none
on `I5`, which would put a signal on the `A6` such a table needs left at
one.

*Run:* that harness, same command, built from a copy of its branch. Before:
0 of 7 882 signals routed, on both seeds. After: 7 882 of 7 882 on the
first seed, 260 408 bits decoded with none unexplained, the arcs exactly
the router's. *Not shown:* that the table in question had a signal on an
input it does not read. That is the reading that fits ("a LUT's `I4`
against a flip-flop's `D`", the same signal twice), and the fix made from
it routes the design; the netlist was not opened to see it.

**This can change a placement**: a table with a signal on an unread input
no longer has a flip-flop's way put through it. Blink, the counter on
the FGG484 and `h264_dpb` have none and write the bitstreams they did;
the RDP harness routes at 8.62 ns of its 16.

Why synthesis leaves a signal on an input a table does not read was not
looked into; it is wire and a pin spent for nothing, wherever it happens.

### A flip-flop beside a carry lane nothing reads (2026-12-04)

`h264_recon` behind its harness (`wip/h264-timing`'s
`ip/video/h264_recon/README.md`, *Timing*: 9.0 ns asked, speed grade 2,
`--place-seed 2`) placed 34 633 cells and routed **0 of 40 339 signals**:
"no path exists from the driver of `dut.deblock.filter_a.mid[21]` to
`dut.deblock.s2_mid$ff$ff21.D[0]`: the architecture has no wire joining
them". Seeds 1 and 3 routed. The third of this family in two days, after
the cut site and the way with no input left above, and like them a
placement the router could not finish whatever it did; unlike them the
placer was not at fault.

**What the router saw**, from a walk of the graph at the failure (a
temporary print, not kept): the driver is the carry's sum of lane `B`
(`CLBLM_L_CARRY_XOR_B`, `s1`), the reader the flip-flop on `DFF` of the
same slice. `DFFMUX` selects the lane's own table, sum and carry, the
bypass `DX`, and the two ways through the table. Both ways were closed,
which is right: the placement did not need them. And `DX` was closed, with
`CLBLM_BYP7`, `BYP_L7` and `BYP_ALT7` behind it, **the chain
`XrayFabric::unread_lane_ties` shuts for a ground**. With closed nodes
ignored the walk found a path; with them honoured it found none. The
lane-`B` sum has a way out, `BMUX`, and then no way into lane `D` but `DX`.

**Why it was shut.** Under the fitted model the router keeps clear of the
wires Vivado's ground to an unread carry lane will hold (*"A ground on the
bypass input"* in `docs/fpga-vivado-parity.md`), unless a cell of the slice
may need that bypass input. A flip-flop of the lane was taken not to need
it when its data came "from the carry or the lane's table". **That was
asked of the cell and not of the wires.** `<L>FFMUX` selects the carry's
sum and carry out *of its own lane*; a sum of another lane comes back in
on `<L>X` like anything from outside. Lane `D` read nothing (`DI` is `x`)
and its flip-flop held a bit of the adder two lanes down, so its only way
in was closed. The placer counted `DX` as free, which it is until this
pass runs: it is decided after placement, from the placement, and the
placer has no reason to know of it.

The rule is now asked of the wires (`reaches_inside` in `xray::bram`):
the flip-flop is fed inside when its data's driving pin reaches its `D`
through the slice's own wires without the bypass chain. That covers the
carry's other lanes and, by the same walk, a table's output the lane's
flip-flop mux does not offer (`<L>FFMUX.O5` is not, nor `O6` to the
`<L>5FF`), which the old rule called inside as well.
`tests/fpga_xray.rs::an_unread_carry_lanes_bypass_is_closed_as_vivados_ground_will_hold_it`
has a fourth case, `CFF` reading the sum of lane `D`: `CX` stays open.
**It fails without the change** (checked: the old rule closes `CX`). It
would not catch the table's case, which no case of it builds, nor a closer
other than this one; the class (a wire closed after placement that a
placed cell needs) has no check of its own.

*The table's case has a test since* (4 December 2026):
`an_unread_carry_lanes_bypass_stays_open_for_a_table_output_its_flip_flop_mux_cannot_select`,
the same `CARRY4` with a `LUT6_2` on `CLUT` and one flip-flop of lane `C`
reading one of its outputs. `CFF` from `O6` and `C5FF` from `O5` may lose
`CX`; `CFF` from `O5` and `C5FF` from `O6` keep it. **Checked against the
old rule** (the test run on a copy of `ce4bb5df^`, not committed): it
closes `CX` in all four and the test fails, on `CFF` from `O5` and, with
the cases reordered, on `C5FF` from `O6`. "`<L>FFMUX.O5` is not" offered
is this flow's graph and not the database: prjxray has `CFFMUX.O5`, and
`xray::sites` leaves it out on purpose. Were it added, the test's second
case would fail, rightly, and need changing. The class still has no check
of its own.

*Run:* that build, the README's command with `--place-seed 2`, on the
sources of `wip/h264-timing` at `c38846d1` and a binary of this branch
before and after the change (both with the temporary print, which acts
only on a failure). The placement is the same in both, to the estimate
of every round (14.42 ns, wirelength 334 662, kept from round 2); the
change acts after it. Before: 0 of 40 339 signals routed, the failure
above word for word. After: **40 339 of 40 339**, routed estimate
8.76 ns of 9.0; 1 526 163 set bits decoded with none unexplained, no
tile without a segbits file and no frame with a wrong ECC, and the arcs
they select exactly the router's and the block RAM ties'. Seeds 1 and 3
were not built again, nor anything given to Vivado. *Seeds 1 and 3 were
built since; see below. Nothing has been given to Vivado.*

**This can change a bitstream**, and only under the fitted model: where a
flip-flop of an unread lane reads another lane's sum or such a table
output, its bypass is now left open, as the router needs. Where the old
rule closed it, the build routed only if a way through the lane's table
was open for that flip-flop, so a build that routed can change only
there; none of the small designs below was checked for one. The Vivado export already wrote such a lane's generate as
the signal on the bypass (`unread_bypasses`).

*Checked since* (4 December 2026): no bitstream of these five changed. Each
was built twice from the same sources and options: once with a binary of
`ce4bb5df^` and once with one of `master` at `f2aaab8d`. No `src/` file
differs between the two but `bram.rs`. Every pair is byte for byte the same.
In each build every signal with a reader routed, every set bit decoded with
none unexplained, no tile lacked a segbits file, no frame had a wrong ECC,
and the arcs were exactly the router's and the block RAM ties':

| design | lanes nothing reads | routed | set bits | bitstream, both |
|---|---|---|---|---|
| `blink` (Basys 3, the command under "Getting the database") | no `CARRY4` | 86 of 86 | 3 616 | `99b8af11…` |
| a 24-bit counter on `h264_dec_fpga.xdc`'s four pins, grade 2, `--timing-driven` | 0 of 6 `CARRY4` | 83 of 83 | 1 684 | `a4c2d4f3…` |
| `h264_dpb`, `ip/video/h264_dec/README.md`'s command | 105 (253 `CARRY4`) | 7 000 of 7 000, 7.93 ns of 10 | 248 556 | `5a1dffa3…` |
| `h264_recon`, `--place-seed 1`, the command under *Timing* in its README | 546 (1 499 `CARRY4`) | 40 339 of 40 339, 8.64 ns of 9 | 1 534 415 | `5c80c942…` |
| the same, `--place-seed 3` | 546 | 40 339 of 40 339, 8.97 ns of 9 | 1 547 949 | `c86e766c…` |

The two seeds' figures are those `ip/video/h264_recon/README.md` gives,
and so are their bit counts. Blink and the counter could not have changed:
the pass has no lane to act on in either. The counter is not the one the
tables above measured, which is not committed. It is a reconstruction:
`count <= count + 1` on 24 bits with an enable and a reset, `count[23]`
registered out, on the same pins. `h264_dpb` and `h264_recon` each have
hundreds of unread lanes and write the same bits. So none had a flip-flop
whose way in the old rule closed, or none whose route the router then
changed. Which of the two was not looked at: the closed sets were not
printed. The builds of `h264_recon` took 34 to 39 minutes each, two at a
time, on a machine at a load average of 20 to 48.

### A constant routed like a signal (2026-12-09)

The N64 RDP behind its harness (`ip/video/n64_rdp/README.md`, *Timing*,
`--place-seed 1`, on `90278355`) did not route: "1 node(s) are still
oversubscribed after 100 iteration(s), worst at `X106Y110/BYP_ALT0` (2
signals: `const0`, `u_rdp.r_y0$pmux[5]`)", and the flow placed again with
seed 2 by itself, which routed. With `--route-attempts 1` it is an error,
0 of 19 747 signals routed. The fourth of this family in a week, after the
cut site, the way with no input left and the flip-flop beside an unread
carry lane above; like the last, a placement the router could not finish
because of something the flow itself had put in the way.

**What the router saw**, from a temporary print at the failure (not kept):
`X106Y110/BYP_ALT0` is the only way into `e_yh`'s flip-flop on `A5FF` of
the `SLICEL` of `CLBLM_L_X107Y110` (`BYP_ALT0`, `BYP0`, `CLBLM_L_AX`), so
`reserve_sink_entries` gives it to `r_y0$pmux[5]`. The `SLICEM` beside it
holds `tile_b$lr0_r0_p7`, a `RAM32M` of `tile_b`, eight words of 48 bits:
each port's two upper address bits are zero, and so are both bits of its
port `D`'s data, which nothing writes. Those ten pins were `const0`'s, the
one lookup table `techcells::drive_constant_data` builds for every zero of
the design, routed like any signal. It came down the column on bounces,
`BYP_BOUNCE7` to `BYP_ALT1`, `BYP_ALT2`, `BYP_ALT7`, into `X106Y110` on
`BYP_BOUNCE_N3_7`, and from there through `BYP_ALT0` to `BYP_BOUNCE0` and
on to `IMUX28`, `IMUX44`, `BYP_ALT5`, `FAN_ALT3` and `BYP_ALT6`. A
breadth-first walk from its tree to each of those six pins avoiding
`BYP_ALT0` found a way for every one, and the shortest of each passed
nodes other signals held: the tile was full, or near it. That the router
found taking the reservation's ten thousand on one node cheaper than
displacing signals on several, every pass for a hundred, is the reading
that fits; the costs it weighed were not printed.

**That pin had no business being a signal.** A zero on a slice's input is
two pips in its own interconnect tile, `GND_WIRE` to a ground fan and the
fan to the input, which is how Vivado makes a shift register's fixed
address (`xray::srl`, decoded) and how this flow ties a block RAM's,
a `DSP48E1`'s, an IO register's and a clock manager's. A distributed RAM's
had been given a driver instead since the table under "A third variant of
the constant-driver defect", on the reading that the 7 series has no other
way; it has, and the hunt that table rejected was a different thing, a
search after routing for a fan the router may have spent.

**The fix.** Each `lutram` line of `xc7.dev` `absorbs` its addresses and
data in, so they reach the backend as constants and
`xray::lutram::wants` gives each wire a tie: a zero from a ground fan, a
one the wire left undriven, both through `bram.rs`'s ties, whose fans the
router is kept off as for a block RAM (`block_ram_ground_fans`) and whose
`BYP_ALT` and `FAN_ALT` hops are held outright, since a signal through one
would be written into the RAM. The write enable and the clock keep their
driver. *Quoted, not measured*: that Vivado ties a distributed RAM's zero
this way. No fixture here has a RAM's interconnect, only its slices; its
contents say the value is zero (`ram16x1d`'s sixteen words are the low
ones of a 32-word table) and not how it got there.

**The first build of the fix found the class of the last section again**:
"no path exists from the driver of `u_rdp.tg_b[1]` to
`u_rdp.tg_c$ff$ff1.D[0]`". With the RAM's data bit a constant and no
longer a signal, the placer counted `DX` free and seated a flip-flop on it,
and the tie then held it. A constant pin of a distributed RAM now counts as
a signal of its own in `SiteRules`, a zero and a one apart, as a shift
register's enable tied high already did.

*Run:* the README's command at `--place-seed 1` with `--route-attempts 1`,
on this branch's binary, one at a time under `nice` (the peak is `VmHWM`
read every five seconds):

| seed | before | after: routed estimate | latest endpoint | signals routed | RAM wires tied | bits set | seconds | peak |
|---|---|---|---|---|---|---|---|---|
| 1 | 0 of 19 747, `BYP_ALT0` | **11.21 ns** | `pp_t`'s operand | 19 747 of 19 747 | 393 zeros | 672 078 | 216 | 1.71 GiB |
| 2 | not built | **11.14 ns** | `pp_s`'s operand | 19 747 of 19 747 | 393 zeros | 672 910 | 220 | 1.71 GiB |
| 3 | not built | **11.34 ns** | `pp_t`'s operand | 19 747 of 19 747 | 393 zeros | 679 250 | 170 | 1.71 GiB |

Every row: every set bit decoded with none unexplained, and the arcs they
select exactly the router's and the ties'. The placements are not the old
flow's: absorbing the constants changes what the placer is given, `const0`
loses its RAM sinks, so no figure here is comparable to the RDP README's
table row for row.

*Tests.* `place`'s `a_distributed_rams_constant_data_bit_keeps_its_wire`
fails without the second change (checked, the RAM's constant left out of
`SiteRules`). `fpga_xray_lutram_vivado`'s
`a_rams_constant_address_is_grounded_beside_it` would catch the zero routed
from a table again, and not a tie on the wrong pin. Neither reproduces a
full tile: `fpga_xray_fgg484`'s `the_rdp_routes_at_seed_1_without_placing_again`
is the RDP at seed 1, `#[ignore]`d for its four minutes, and would not catch
the defect at another seed. Every test of `fpga_xray_lutram_vivado` passes,
the routed netlist of each of its designs answering as Vivado's build does,
and so do `fpga_xray_bram_vivado`, `fpga_xray_memarr_vivado`,
`fpga_xray_slice_cells`, `fpga_xray_bram`, `fpga_xray_lutram` and
`fpga_constants`.

**This can change a bitstream** wherever a distributed RAM has a constant
address or data bit, `--memories legacy` included: the bit is tied in its
tile instead of routed from a table, the same value. Nothing of it has been
on a part. *Not done*: the other pins `const0` still reaches, a flip-flop's
constant data among them, are routed as before; this class of collision is
closed for a RAM's pins only. *Done the same day for a flip-flop's data,
below.*

#### The flip-flops' constant data, tied too (2026-12-09)

**What was still routed from a table.** Every pin the 7 series' `.dev` file
does not say `absorbs` and that holds a constant gets the design's one
`const0` or `const1` table (`techcells::pins_needing_a_driver`): after the RAM
fix those are a flip-flop's `D`, a distributed RAM's write enable, a shift
register's `D`, an output buffer's `I`, a `MUXF7`/`MUXF8` input and a latch's
`D`. A `CARRY4`'s constant generate was already tied on its bypass input, a
`DSP48E1`'s and a block RAM's constant inputs at the block, and a clock
buffer's, IO register's and clock manager's controls by their inverters or
ties. Counted on the netlist each build writes (sinks of `const0`/`const1`,
on `88aa22e8`'s flow):

| design | sinks of the constant tables before | after |
|---|---|---|
| N64 RDP harness (README's command) | 3, all `FDRE.D` zero | **0**: 3 flip-flop ties |
| N64 console harness (`examples/n64`, synthesis only) | 79: `FDCE.D` 70 zeros and 3 ones, `FDRE.D` 5 zeros, `FDPE.D` 1 zero | **0** |
| `testdata/fpga/vivado/qor`'s 13 designs, `carry_counter`, and `examples/basys3`'s `io_exercise`, `lutram`, `pll_blink`, `blink_carry` | 0 | 0 |

So on every design measured, the flip-flop's data was the only class left,
and none of the others was reached at all.

**The tie.** Each `FD*` line of `xc7.dev` now says `absorbs d`, so the
constant reaches the backend as a constant, and `xray::ffdata` ties it on the
slice's bypass input `<L>X`, which the flip-flop's data mux selects
(`<L>FFMUX.<L>X`, or `<L>5FFMUX.IN_B` for the five-input one): a zero is
`GND_WIRE -> GFAN<k> -> BYP_ALT<n>`, with `BYP<n>` and `<L>X` behind it
unswitched, and a one is the input left undriven, reading `VCC_WIRE`. It is
the carry generate's tie, made by the same code after routing
(`configure_block_rams`, `bypass_ties`) over the same held wires
(`bypass_tie_wires`), plus the data mux's bits, which go into the tie pips so
that every bit is still accounted for. The placer is told as for the
generate: the pin is given a signal of its own nothing drives
(`tie_flip_flop_data`), which holds the bypass input.

*Checked*: the interconnect half, on Vivado's own routes of a `CARRY4`
generate (`docs/fpga-vivado-parity.md`, "A ground on the bypass input"): the
wire is the same `<L>X` whichever cell of the slice reads it, and the one
measured the same way. The slice half, `<L>FFMUX.<L>X` and `<L>5FFMUX.IN_B`,
is what every flip-flop fed from outside its slice already takes here.
*Inferred, not measured*: that Vivado makes a flip-flop's constant data this
way. No fixture here has a flip-flop whose `D` Vivado routed from `<const0>`
or `<const1>`, and Vivado was not run for this.

**Two faults the first build found**, both on the RDP:

- *A tie counted on a way through a table.* Seeds 1 to 3 all failed with "no
  path exists" (`r_cur[0]` to a carry's `DI[0]`; `rd_mux[22]` to
  `dp_rdata[22]`'s flip-flop; `major[2]` to a carry's `DI[2]`). The placer's
  pools (`SiteRules`) let the tied flip-flop's signal arrive through the
  lane's free table (`xray::thru`'s way through), and gave the bypass input to
  its neighbour; the tie then held the bypass. A tie, a signal nothing drives
  whose every pin holds a constant, now counts on no way through a bel
  (`SiteRules::undriven`, `reachable`), as nothing is ever routed into one.
  This applies to the carry generates' ties as well, which had been lucky.
- *Constant flip-flops kept out of the merge.* The first version kept a
  flip-flop whose data is a constant out of `srl::stages` so that no shift
  register would start on it (its `D` is a table input with no tie). That
  also kept the copies `srl::merge` folds from being found: 28 more
  flip-flops on the RDP (`dp_rdata` and `reg_rdata` bits 25 to 31,
  `out_r`'s). The rule is now in `chains`: such a flip-flop starts no chain,
  and the chain begins after it.

*Run*, the README's command with `--place-seed` and `--route-attempts 1`, this
branch's release binary, one at a time under `nice` (peak is `VmHWM`, read
every five seconds):

| seed | before (RAM fix only) | after: routed estimate | signals routed | flip-flop ties | bits set | seconds | peak |
|---|---|---|---|---|---|---|---|
| 1 | 11.21 ns | **11.23 ns** | 19 746 of 19 746 | 3 zeros | 668 840 | 246 | 1.71 GiB |
| 2 | 11.14 ns | **11.29 ns** | 19 746 of 19 746 | 3 zeros | 672 362 | 180 | 1.71 GiB |
| 3 | 11.34 ns | **11.51 ns** | 19 746 of 19 746 | 3 zeros | 670 470 | 175 | 1.71 GiB |

Every row: every set bit decoded with none unexplained, the arcs exactly the
router's and the ties', 188 carry generates and 393 RAM inputs tied as before,
and the written netlist names no constant table. One signal fewer than before
is `const0` itself. The placements differ from the RAM fix's, so the
estimates are not a comparison of the two.

*Tests.* `fpga_xray_ffdata`'s `a_flip_flops_constant_data_is_tied_on_its_bypass_input`
builds a zero and a one on the real fabric: the log counts one tie of each,
the bitstream decodes to two bypass data muxes and one grounded `BYP_ALT`, and
no constant table is in the netlist; it would not catch a tie on another
lane's bypass than its register's. `place`'s
`a_flip_flops_constant_data_keeps_its_bypass_input` (the tie holds the wire)
and `a_tie_counts_on_no_way_through_a_table` (fails with the rule taken out,
checked), `srl`'s `a_flip_flop_with_constant_data_starts_no_shift_register`
(fails with the `chains` rule taken out, checked, and would have caught the
merge fault), `ffdata`'s own, and `fpga_constants`, which now names the 7
series' `ff`/`d` beside the ECP5's `io`/`dout` as a device file's exemption.
`fpga_xray_fgg484`'s ignored RDP test asserts the flip-flop ties too.

**This can change a bitstream** wherever a flip-flop's data is a constant:
the value arrives on the bypass input from a tie instead of from a table
somewhere else, and that table is gone. Nothing of it has been on a part.
*Not done*: the other classes above keep their table. None was reached on
any design measured, so the collision cannot happen there today; the likely
one is an output pad's constant (`assign led = 1'b1`), and a tie there would
need the `IOI` tile's way in from the interconnect, which no fixture here
records (`testdata/fpga/vivado/io` has `o_lvcmos33`'s `assign r = 1'b0`, but
only the `IOB` tile's features). Making the table's net cheaper to give way
(one table a clock region, or a net the router may rip up first) was not
done, since nothing measured still has one.

#### A zero whose ground fan is taken (2026-12-12)

**What stopped.** A full design on a board with an XC7A100T, most of the
part's lookup tables in use, placed, routed and met its timing on several
seeds and then stopped at the bitstream on each: `tying a flip-flop's data to Zero:
no free GND_WIRE path reaches <tile>/CLBL?_?_AX within two pips`. Hours of
placement and route, lost at the last step.

**Why the flip-flops are there at all.** Not a constant that stopped at a
module's port: the hierarchy is inlined before synthesis, and a register
that can only ever hold its constant is removed. Of seven registers loading
zero through a port (`fpga_xray_ffdata`'s `THROUGH_PORTS`), the five that
start at zero or at nothing, and reset to zero if they reset, leave no
flip-flop. The two that stay have to: one starts at one and is zero from its
first edge, one is set to one by its reset and loaded with zero after. A
status bit that a reset raises and an event clears is that register, and a
real design has many. (A module kept whole with `keep_hierarchy` is not a
way for a constant to stop at a port either: `reticle fpga` refuses an
instance that is left, since it places one flat netlist.)

**Why the tie could not be made.** A bypass input's ground is one of its
interconnect tile's two fans: `BYP_ALT0`, `1`, `4` and `5` hang off `GFAN0`,
`BYP_ALT2`, `3`, `6` and `7` off `GFAN1` (`segbits_int_l.db`), and the tile
has no other ground. The fan is reserved before routing
(`bypass_tie_wires`): closed to every signal but one on the clock network,
which pays a base cost of a million for it. And a signal on the clock
network has **no other way** to a slice's control pins: `GCLK_B*` reaches
`CTRL0`/`CTRL1` (`SR`, `CE`) only through `GFAN0` or `GFAN1`. So a reset or
an enable on a global buffer takes a fan in every tile where it resets a
flip-flop, whatever the fan costs, and a flip-flop there whose constant zero
is on a lane of that fan has no ground. The tie is made after routing, finds
the fan carrying the reset, and that was an error.

*Reproduced* on `297abcff`, small: sixteen bytes that a `BUFG`'s output sets
to ones and an enable loads with zero (128 `FDSE`, 170 tables,
XC7A100T-FGG484): `error: cell X17Y109/CLBLM_L_CX: tying a flip-flop's data
to Zero: no free GND_WIRE path reaches X17Y109/CLBLM_L_CX within two pips`,
after a route that had finished. The same registers with the reset off the
fabric built (1,024 of them, with the clock itself read as data beside
each): it is the clock network's signal on the control pin that makes it
happen, and density that makes it likely.

*How certain it is depends on the router*, which is why it came and went by
seed. A reserved fan costs the reset a million, so it takes the tile's other
fan, or a neighbour's and a bounce, wherever one is not wanted for a tie,
and a tied tile loses its fan only where the reset has nothing cheaper left.
The router's lookahead of the same day (`05f0cdb1`, `454e901f`) finds such a
way for all sixteen bytes: on `840a97c0` that design builds with or without
what follows, the reset leaving the clock network over 32 fans, none of them
a tie's. At sixty-four bytes (512 `FDSE`, `fpga_xray_ffdata`'s
`GLOBAL_RESET`) it leaves over 67 and six tied lanes lose theirs, and
`840a97c0` stops as `297abcff` did.

**The tie now.** A zero whose fan is not free waits until every other tie is
made, and then takes its ground from **an empty slice's lookup table**
(`bram::tie_zero_from_table`): back from `BYP_ALT<n>` over the interconnect
tiles' own wires that nothing uses, the fewest pips first, to where a table
of a slice with nothing placed in it enters the interconnect
(`LOGIC_OUTS8` to `15`), or to a wire an earlier such tie already holds at
zero. A table nothing configures holds zeros and reads zero whatever its
inputs do, with no bit of the slice's to set; it is the ground Vivado's `GND`
net takes where the fans are spent, measured on a `PLLE2_ADV`'s `CLKIN2`
(`tie_zero_over_slice`). The way is switched on with the other ties' pips,
so every bit is still accounted for and the arcs are exactly the router's
and the ties'. It passes over no cell's input or a hop to one (`IMUX`,
`CTRL`, `CLK`, `BYP`, `FAN` and their bounces), which would drive that input
too, and over no wire of a logic tile but the table's own output: a fixed hop
followed backwards there would be a way through a cell. The search goes 16
pips and 400,000 wires before it gives up, and then the error says both what
took the fan and that no table was near; on the reproduction 6 of the 512
zeros come from tables (4 of the 128 at sixteen bytes on `297abcff`, each
two pips away, from the tile beside its own: `LOGIC_OUTS11`, `NL1BEG2`, and
`BYP_ALT2.NL1END2` a tile south).

*Inferred, not measured*: that Vivado ties a flip-flop's data this way where
its fan is taken, as that it ties one on the bypass input at all (above).
**Nothing of it has been on a part.**

**And it was not enough.** The same day, a full design on a board with an
XC7A100T, most of the part's lookup tables in use, routed whole and with its
timing met, stopped with the new message: `tying a flip-flop's data to zero:
the ground fan of its interconnect tile ... carries a signal ..., and no
empty slice's lookup table reaches it over free wires within 16 pips`.
On some seeds. A tie decided after the route can always find the route has
left it nothing, and a design that full has few empty slices.

**So a flip-flop's zero is not a tie any more.** `xc7.dev`'s `FD*` lines say
`absorbs_one d` where they said `absorbs d` (`BelKind::absorbs_one`): a one
is still the bypass input left undriven, which nothing can take from it, its
wires being closed to the router. A zero is driven by **a lookup table of
the flip-flop's own that holds zeros** (`techcells::drive_constant_data`,
one a flip-flop, named `<register>$zero$lut`, not the module's one shared
`const0`). It is a table feeding one flip-flop, so the placer holds the two
in one lane as it holds any such pair, the data mux selects the table
(`<L>FFMUX.O6`), and the wire between them is the slice's own: no bypass
input, no fan, nothing routed, nothing to find out later.

What it costs is a lookup table for each such flip-flop: 512 on the
reproduction, which is all it is made of; 76 on the N64 console harness by
the count above (its 79 less the three ones). Two of them could share a table (`O6`
for the lane's flip-flop, `O5` for its second), which was not done.

#### Every constant's wires before the route (2026-12-12)

A flip-flop's zero was one class of tie. The others were still made after
the route, from what it left: a `CARRY4` generate on a bypass input, a
distributed RAM's and a block RAM's constant inputs, a `DSP48E1`'s, a shift
register's enable, an IO or configuration cell's. Each could in principle
find its fan taken, at the bitstream, after hours.

**They are all decided after placement now, before anything is routed**
(`XrayFabric::plan_ties`, `TiePlan`). Once the cells are placed, every
constant pin that needs fabric is known, and with nothing routed every wire
is free to give it: the ties are made then, by the code that made them
afterwards, and the wires they take are handed to the router as taken
(`TiePlan::close`, `RouteOptions::closed`), from its first pass and for
every signal, a clock's too. A placement whose constants cannot all be
given wires stops there, before it is routed, naming the cell and the pin
and how many pins had theirs. After the route nothing of a tie is left to
decide: `configure_block_rams` checks that the same pins want the same
constants now the routes are known and that no route crosses a wire of the
plan, and switches the plan's pips on. Either check failing is a fault of
the flow, and is said as one, not as something the design did.

**The tie wins, and is not negotiated.** Where a tie and a signal want one
fan, the tie has it: the signal has other ways (the tile's other fan, a
neighbour's and a bounce, ordinary wires) and the tie has none. The
alternative was to give the router each tie as a net with a constant for
its source and let it negotiate. It was not taken, because there is nothing
among ties to negotiate: a fan serves every zero of its tile at once, and a
tie's way is one or two pips fixed by its pin. The only contest is between
a tie and a signal, and that one has one right answer.

What this changes for a design that built before: its ground fans were
kept from ordinary signals already (`block_ram_ground_fans`,
`bypass_tie_wires`) and open to signals on the clock network at a price;
they are now closed to those too. And a pin whose tie was optional (an
input nothing reads, `TiePolicy::Idle`), which was left untied where a
route had its wire, is now always tied, since it is tied first.

*Measured*, the timing corpus (`testdata/fpga/vivado/qor` on the
XC7A100T-FTG256 at its own grade, and the two harnesses on the FGG484 at
grade 2), routed estimate before (`7263e2cd`) and after, one build each:

| design | before | after | bitstream |
|---|---|---|---|
| `adders` | 2.07 ns | 2.07 ns | the same |
| `barrel` | 2.31 ns | 2.31 ns | the same |
| `bram_fifo` | 4.16 ns | 4.16 ns | the same |
| `counter64` | 3.33 ns | 3.33 ns | the same |
| `crc32` | 2.04 ns | 2.04 ns | the same |
| `fir8` | 9.17 ns | 9.17 ns | differs |
| `fsm` | 2.03 ns | 2.03 ns | the same |
| `gray_cdc` | 1.37 and 1.45 ns | 1.37 and 1.45 ns | the same |
| `lutram32` | 2.00 ns | 2.00 ns | the same |
| `mul18` | 2.07 ns | 2.07 ns | differs |
| `regfile_alu` | 5.50 ns | 5.47 ns | differs |
| `srl_delay` | 1.66 ns | 1.66 ns | the same |
| `widemux` | 2.62 ns | 2.62 ns | the same |
| `cpu5a22` harness | 11.44 ns | 11.44 ns | the same |
| `snes_apu` harness | 10.07 ns | 10.03 ns | differs |

Nothing is later. The four whose bitstreams differ have DSP blocks or
memories with inputs nothing reads, tied now where a route had been over
them, or a route moved off a wire now kept.

*Not measured*: a design that failed. None was to hand: the small
reproductions route round their ties, as the router does when it can. What
is tested is that the ties are made first, are said, and hold
(`fpga_xray_ffdata`'s `every_constant_pin_has_its_wires_before_routing`,
384 `CARRY4`s under a reset on a global buffer, 240 generates tied, none
from a table), and `bram`'s `a_plans_wires_are_closed_outright`.

*Tests.* `bram`'s `a_bypass_zero_with_no_fan_comes_from_an_empty_table`, on
a tile of eleven wires, for the tie a carry generate still takes: the fan
routed over, the zero comes from the table over the one free way, its two
pips recorded and every wire of it held; that way routed over as well, the
other table's, which is over a cell's input, is refused. `fpga_xray_ffdata`:
`a_constant_through_a_port_leaves_only_the_registers_that_must_stay`
(synthesis alone: two flip-flops of seven);
`a_constant_one_is_the_bypass_input_and_a_zero_a_table_of_its_own` (one of
each: the log's counts, the zero's table in the netlist, one data mux on the
bypass input and one on the lane's table, no grounded `BYP_ALT`); and
`a_zero_under_a_global_reset_is_a_table_and_asks_for_no_fan` (the sixty-four
bytes: 512 tables, no tie, no grounded `BYP_ALT`, every bit decoded).

### A pblock out of slices (2026-12-12)

**What stopped.** A full design on a board with an XC7A100T that had placed
two days before stopped in placement: ``$lut…$dual` is one of 2 cell(s) that
the fabric's own dedicated wiring holds in one rigid group, and no run of
that shape is free; the part has … `lut` site(s)`. The two cells, a table
and the flip-flop it feeds, belonged to a block assigned to a pblock that
was far from full by its flip-flops. Without the pblock it placed.

*Reproduced*, small (`tests/fpga_xray_pblock.rs`): two blocks in one pblock,
each a CRC and eighty registers of four bits with a clock enable each, 392
flip-flops in 82 control sets, in `SLICE_X30Y60:SLICE_X35Y75`, 96 slices.
Builds on `591c9446` (2026-12-10); on `7da8c7bc` stops on `$lut1055` and
`u_a.word$part_5$ff$ff3`. **Bisected** over `src/fpga`, `src/synth` and
`src/bin`: the first that fails is `42385e08`, "place every 7-series design
without a seed by default", which starts every placement from a global
placement that spreads the cells.

**Why.** A slice has one clock, one clock enable and one reset for its eight
flip-flops, so what a pblock of registers runs out of is slices, not sites.
The legaliser seats each rigid group on the fit nearest its target, and
charges one that opens a slice sixteen tiles (`OPENING`), so that a
flip-flop joins a slice of its own signals nearby before it closes an empty
one to the rest. Two things made that charge nothing for a table and its
flip-flop:

- **the table "opens" too.** A table on a lane nothing else holds opens that
  lane's ways through, which is a group of shared pins like any other, so
  every seating of such a pair opened something: beside its own clock
  enable, in a slice with three lanes free, it cost what an empty slice
  did, and the nearer won. Seen at the failure: of 56 registers seated, 27
  were over two slices, and the pblock's 96 slices were all taken by 267
  flip-flops;
- within a tile the first sites that fit were taken, the tile's first slice
  before its second, whichever held the group's own signals.

From targets that sat together, as the analytic placement left them before,
neither showed: a register's four bits went to the same tile in turn. From
spread targets they do. And the seating of a region's cells first, which
exists for a region that would otherwise be filled by cells free to go
anywhere, was asked for only when a single cell found no site
(`RegionTooSmall`), not a group, and did not put a region's groups before
the others.

**Now.** When a cell or a group a region holds finds no site, the placement
is legalised again with the region's cells first (`legalise`,
`regions_first`), as before, and in that pass: the region's groups go
before the other groups; what a group opens is judged by its flip-flops and
not its tables; a tile is looked through for sites that open nothing before
ones that do (`exact_sites`); and opening a slice costs a region's cell more
than the region is across (`opening_in`), so that it joins a slice of its
own signals anywhere in the region first. The first pass is as it was, so a
design whose pblocks place is placed as before: nothing here changes a
build that did not stop.

**And when it does not fit, the message is the region's.** `` `$lut1034` is
one of 2 cell(s) … and no run of that shape is free where
`u_a.word$part_9$ff$ff3` is assigned: region `pb_units` holds 512 `ff`
site(s): 251 taken by cells assigned to it, 0 by cells that are not, and 261
free, of which `u_a.word$part_9$ff$ff3` may take none: 261 because its `en`
pin is shared and wanted otherwise … a larger region, or fewer different
clock enables and resets among the flip-flops assigned to it, is what makes
room`` (the same design in 64 slices, which cannot hold 82 control sets). A
single cell in the same position said `region … holds 1408 ff site(s) and
368 cell(s) were assigned to it`, the two numbers of a region that is not
too small; it says the same as the group now (`PlaceError::RegionRefused`).
The count of cells not assigned to the region is what tells a pblock filled
by its neighbours from one that is short of slices.

*Not known*: whether this is all of what stopped the full design, which was
not available. If its pblock's registers have more control sets than the
pblock has slices, no placement fits it, and the message now says so with
the numbers.

*Tried in the first pass too, measured, and not kept.* The charge for
opening counts a table's lane in every other seating as well: the first
pass, and every design with no region. With a group's opening judged by its
flip-flops there too, and a tile looked through for sites that open nothing
first, the timing corpus moved both ways (routed estimate, one build each,
on the tree with the constants' wires decided before routing):

| design | as it is | opening by the flip-flops in the first pass |
|---|---|---|
| `adders` | 2.07 ns | 2.07 ns |
| `barrel` | 2.31 ns | 2.28 ns |
| `bram_fifo` | 4.16 ns | 4.03 ns |
| `counter64` | 3.33 ns | 3.33 ns |
| `crc32` | 2.04 ns | 1.96 ns |
| `fir8` | 9.17 ns | 9.17 ns |
| `fsm` | 2.03 ns | 2.08 ns |
| `gray_cdc` | 1.37 and 1.45 ns | 1.37 and 1.45 ns |
| `lutram32` | 2.00 ns | 2.00 ns |
| `mul18` | 2.07 ns | 2.07 ns |
| `regfile_alu` | 5.47 ns | 5.47 ns |
| `srl_delay` | 1.66 ns | 1.66 ns |
| `widemux` | 2.62 ns | 2.62 ns |
| `cpu5a22` harness, 11.64 ns asked | 11.44 ns | **11.80 ns** |
| `snes_apu` harness | 10.03 ns | 9.91 ns |

Four earlier, two later, and one of the two is the processor's harness
going from met to missed by 0.16 ns. One build of each is not a
distribution, and a seating that packs registers tighter may simply have
moved that one placement; but a change to every placement that costs the
largest design of the corpus its period is not one to make on this
evidence. It stays in the pass that seats a region's cells first, where it
is what makes the pblock fit.

### A second route only where it can matter (2026-12-03)

**This changes which builds are routed twice, and so can change a
bitstream.** No golden in the gate moved.

After its first route a timing-driven build gives the cells on late paths
other bels of their tiles (`place::refine_bels`) and, if any moved, routes
again and keeps the faster of the two. The second route does start from
the first (`RouteOptions::start`). It does not stay there: on the whole
H.264 decoder 2 424 moved cells left 23 322 signals to route again in the
first pass, the overuse was back at 78 000 nodes by the third, and it took
29 passes as the first had. It was no faster, and was thrown away.

What the pass's own estimate says beforehand does not tell which builds
gain (one seed each, 2 December):

| | first route, of its period | `refine_bels`' estimate | the second route |
|---|---|---|---|
| `h264_dpb` | 8.83 ns of 10, 0.88 | 8.834 to 8.834 | faster, 8.57, kept |
| the SNES console | 13.50 of 12, 1.12 | 13.495 to 13.471 | faster by the sum of logarithms, kept |
| `h264_dec` | 18.36 of 10, 1.84 | 18.356 to 18.356 | no faster, discarded |

So the rule is about what the pass can buy and not what it predicts: a
route whose longest path is more than **one and a half periods** is not
given other bels and not routed again (`xray::SECOND_ROUTE_WITHIN`). The
pass buys tenths of a nanosecond, which is what a design near its period
needs and cannot bring in one half as long again. 1.5 is about midway
between the two builds that gained and the one that did not; three points
are not a fit, and nothing between 1.12 and 1.84 was measured. A domain
with no period is not counted, so a design with no constraint is built as
it was, and so is every design within the ratio: `h264_dpb`'s bitstream
has the hash it had. Since 2026-12-10 the path is a domain's own: a path
into it from a related clock, timed against the time between two clocks'
edges, is left out of the ratio ("Paths between two outputs of one clock
manager", below).

The decoder, built before and after with the same seed (`b67185f9` and
this change), instructions retired over the whole build:

| | before | after |
|---|---|---|
| instructions | 7 498.99 G | 5 470.88 G (−27.0 %) |
| after placement | route, bels, route: 728 s, 8 s, 635 s | route: 677 s |
| routed estimate | 18.36 ns of 10 | 18.36 ns of 10 |
| bitstream | `baa71914…` | the same |

The bitstream is the same because the second route was the one thrown
away. Both builds routed 80 693 of 80 693 signals; in both, the 3 305 936
set bits decode with none unexplained and the arcs are exactly the
router's. The seconds are a busy machine's and are there for their
proportions.

`tests/fpga_xray_timing.rs::a_route_far_past_its_period_is_not_routed_again`
builds blink at a 1 ns clock and at 10: the first says it was not routed
again, the second does not, and both decode whole with the router's arcs.

### A small design on the whole die places worse, and by how much (2026-12-03)

`h264_parse` behind four pins was reported at 10.68 ns before its scaling
lists and 14.27 ns after, one seed each, both with `--region 0,0,147,208`
(the whole die, a workaround from before the region grew by itself).
Three seeds of each, and of the later version in the region the flow
chooses unasked (65,67 to 147,182, 9 628 of 30 932 tiles); grade 2,
`--timing-driven`, a 10 ns clock. Every build routed every signal, decoded
with none unexplained, and has the router's arcs. *Run*, from copies of
`feat/h264-weighted` at `a3b4c942` (before) and `c627edce` (after); the
harness is not on this branch.

| | region | seed | the placement's estimates, round by round | routed | endpoints past 10 ns | of its box's slices, used |
|---|---|---|---|---|---|---|
| before | whole die | 1 | 34.3, 19.6, 19.5, 19.4 | 10.68 | 38 | 48 % |
| before | whole die | 2 | 30.9, 36.6, 23.2, 19.6 | 10.96 | 294 | 38 % |
| before | whole die | 3 | 32.9, 22.5, 17.3, 17.3 | 11.05 | 6 | 46 % |
| after | whole die | 1 | 32.4, 27.7, 21.9, 28.9 | 14.27 | 2 001 | 46 % |
| after | whole die | 2 | 30.5, 27.8, 32.9, 21.6 | 12.35 | 137 | 40 % |
| after | whole die | 3 | 31.2, 24.7, 19.0, 19.5 | 10.67 | 16 | 37 % |
| after | the flow's own | 1 | 22.9, 15.8, 14.4, 17.9 | 10.27 | 3 | 72 % |
| after | the flow's own | 2 | 22.5, 16.3, 15.3, 15.2 | 10.56 | 3 | 69 % |
| after | the flow's own | 3 | 22.1, 16.1, 16.1 | 9.99 | 0 | 68 % |

- **14.27 ns was a seed.** The same sources on the same die are 10.67 at
  seed 3. On the whole die the later version spreads 3.6 ns over three
  seeds; in the flow's own region, 0.6.
- **The whole die spreads a small design.** Its cells fill 37 to 48 % of
  the slices of their bounding box there, against 68 to 72 %, and sit in
  the middle of the die (slice columns 10 to 73) with the pins at its edge.
  Nothing pulls a placement together but wirelength, and four pins hold
  little.
- **The estimate the rounds steer by is loose and does not settle.** It is
  one and a half to two times what routes, and a round can end later than
  it began (21.9 to 28.9; 30.9 to 36.6): the weights are one estimate's for
  a whole round, so a path the round's own moves make late is not seen
  until the next.
- **Growing the region to what the design needs is the better default**,
  and it is what the flow does. Those builds also cost about half the
  instructions (2 200 to 2 900 G against 4 000 to 4 700 G). The whole-die
  `--region` in the H.264 blocks' and consoles' build commands is what to
  take out.

`--place-rounds best` on the later version, whole die: seed 1 kept round
2 and routed 13.64 for 14.27; seed 2 kept its last round and is the same
build; seed 3 kept round 2 and routed **12.79 for 10.67**. On `h264_dpb`
it was better on three seeds of three. An estimate that is half as much
again as the route is not one to choose a placement by, so the option
stays off.

Not measured: the earlier version in the flow's own region, more than
three seeds of anything, and why seed 1 on the whole die is as bad as it
is. Four of the whole-die builds were run two at a time by mistake; they
are deterministic, and seed 1 gives the 14.27 ns it gave elsewhere.

### A design note: routing in parallel, with one answer (2026-12-03)

Not built. Written down so that the reasoning is not lost; nothing in it
was measured.

**Why it is not a patch.** A pass routes its signals one after another,
and every search reads the occupancy the ones before it left
(`State::usage`), which is what makes two signals that want one wire
disagree about its price. Two searches run at once cannot both see the
other's result, so any parallel schedule routes differently from this
one. The question is therefore not whether today's bitstreams can be had
sooner on eight cores (they cannot) but whether a *different* schedule
can give one answer whatever the number of threads, and routes as good.

**What would make the answer one.**

- *The batches are the design's, not the machine's.* The signals of a
  pass are split by where they are: the die is cut in two along its
  longer side at the median of the signals' boxes, signals whose box
  (with `bounding_margin`) lies wholly on one side go to that side, the
  ones that straddle the cut stay at this level, and each side is cut
  again down to some least count. The tree depends on the placement and
  the pass and on nothing else. This is the recursive bipartition of
  ParaLaR and of RWRoute's parallel mode, as their papers describe them:
  quoted from memory, not re-read for this note.
- *A batch searches a frozen picture.* The two sides of a cut cannot touch
  each other's nodes, since a bounded search stays in its box, so each
  side may route its own signals in order against the usage as it stood
  when the cut was made plus its own changes. That is exactly what one
  thread would compute doing the left side and then the right. The
  straddlers are routed after both, alone, in signal order.
- *Commits in a fixed order.* Each side keeps its changes to `usage` in
  its own list and they are applied left then right; nothing reads the
  clock or the order threads finished in.

Under those three, one thread walking the tree depth-first and eight
threads walking it together write the same routing, so the test is cheap
to state: the bitstream's hash at one thread and at many.

**What it changes, and has to be measured.** The order signals are routed
in within a pass becomes the tree's and not `terminals`' order, so every
routed bitstream moves once, when the schedule is adopted, even at one
thread. The searches that leave their box (`unboxed`, after a bounded
search fails) and the clock network's signals cannot be confined and go
with the straddlers, serially. How much of a pass is left serial decides
the gain: on the H.264 decoder's first pass all 80 693 signals are routed,
and a late pass reroutes a few thousand scattered ones, where there is
little to split. On that build the first five passes were 640 s of the
1 132 s the first route's 29 passes took (2026-12-02, a busy machine), and
they are the ones with the most to split.

**What it costs.** A search's record is one entry a node
(`Scratch::reached`, 24 bytes) with a bit set and a mark array beside it:
about 320 MB a thread on the whole XC7A100T's 11.4 million nodes, so eight
threads are 2.5 GB over a 7 GB build. `unsafe` is forbidden here and
`usage` is one vector, so a side's writes go to its own list and its
reads go through "the frozen vector, then my list", which is a map
lookup the serial router does not pay; that is the part most likely to
eat the gain, and the first thing a prototype should measure. Threads are
`std::thread::scope`, the wasm build has none and walks the tree alone,
and the timing analysis between passes is as serial as it is.

**What would have to be shown before it replaced the router.** The same
hash at 1, 2 and 8 threads on the corpus; the corpus's routed estimates
and pass counts against today's, seed for seed, since the order changed;
every bit decoding and the arcs the router's, as ever; and the decoder's
route in instructions and in seconds on a quiet machine, since this is
the one change here whose point is the seconds.

### Paths between two outputs of one clock manager (2026-12-10)

**Found on a part, by a board (issue #20).** `examples/snes`'s console at
83.333 MHz and its ROM adapter at 166.67 MHz are two outputs of one PLL,
edge aligned, and the ROM port crosses between them register to register
with no synchroniser, 6 ns between edges. The placement's estimate timed
paths within one domain only, so those paths were not timed at all, and
on an XC7A100T-2 whether they made 6 ns changed with each placement: the
best build of a batch by the estimate read bit 4 of every ROM byte as 1;
two others raised `rom_late`; others ran. Nothing in the log told them
apart, and a `set_max_delay` with both ends was no help, since the
placement cannot tell the paths between two ends apart.

**What was done.** Two domains that are outputs of one manager instance
— traced back through single-input global or horizontal buffers, each
with its `CLKOUTn_PHASE`, a `CLKOUTnB` half a period later — are related
(`xray::timing::manager_origin`), and each way they get a setup relation:
the least time from a launching edge to the next capturing edge over
their common period (`place::setup_relation`). A related crossing is a
path group of the capturing domain, launched from the other domain's
registers, scaled into the capturing domain's period as a multicycle path
is, so it is in that domain's estimate, in the criticalities the
placement anneals by and the route refines by, and in the late endpoints.
The flow says the relations before it places (`clocks of one clock
manager, timed across from edge to next edge`) and, after the route,
every pair of clocks with paths between them, timed or not.
`docs/timing.md` has the rule and what it leaves out by decision: two
managers on one pad, a manager's input against its outputs, a
`BUFGMUX` or `BUFR` on the way, and `CLKFBOUT`.

**Checked**, by `tests/fpga_xray_related_clocks.rs` on the XC7A100T at
grade 2: a `PLLE2_BASE` making 12 and 6 ns from a 20 ns pad, a byte crossing
12 → 6 → 12 ns and on to the pad's clock. Edge aligned, the relation is
6 ns both ways and the routed log has each direction's eight endpoints,
latest 1.17 and 1.06 ns, slack 4.83 and 4.94 ns; the crossing to the pad's
clock is listed as not timed (eight endpoints, 1.05 ns). With `CLKOUT1`
shifted 30 degrees (0.5 ns), the relation is 0.5 ns one way and 5.5 the
other; the placement's first round put the 6 ns clock at 17.22 ns of 6 and
its second at 11.52 — it sees the crossing and pulls it in — and the route
left it at 11.80 ns, the 0.98 ns crossing at −0.48 ns of slack: no
register-to-register path makes 0.5 ns. Both builds' bits all decode and
their arcs are the router's. On the whole console (`examples/snes/README.md`,
"The ROM port's two clocks"), its harness on a PLL with the ROM adapter on the
6 ns clock, one build at seed 2: console to adapter 100 endpoints, latest
2.39 ns of 6, adapter to console 18, latest 2.43 ns, the console's clock 11.33
ns of 12.

**And what it broke, the same day.** A design on an XC7A100T board with
three outputs of one MMCM, 16, 12 and 6 ns, that crosses between the 16 ns
clock and the other two through synchronisers and held values, and between
the 12 and the 6 ns clocks synchronously, had built and run while none of it
was timed. Timed, the 16 ns clock's crossings have 4 and 2 ns between edges
and were late (4.57 ns of 2.00, 3.68 of 2.00, 5.97 of 4.00); scaled into
their capturing clocks they made the routed estimate 36.55 ns of 16, 17.92
of 12 and 11.03 of 6 where the build before read 16.03, 13.02 and 4.93; the
route's longest path was 2.28 of its period, so `SECOND_ROUTE_WITHIN`
stopped the cells of every late path being given other bels; and the file
could not say the crossings were not to be timed, because an exception
between two outputs of one manager was a warning that nothing applied it.
Three things were done. An exception naming the two clocks is applied to
the pair's relation (`xray::timing`'s `except_clocks`, from
`Constraints::clock_exceptions`): a false path or a clock group takes it
out, a multicycle path or a maximum delay changes it. The XDC reading
derives the clocks Vivado derives on a manager's outputs, so a file can name
them as it would for Vivado (`get_clocks -of_objects [get_pins
u_mmcm/CLKOUT2]`), and `-include_generated_clocks` puts them in their
master's group. And the second route's ratio is read from each domain's own
paths, not from the crossings into it. `docs/timing.md` has the table.
**Checked** by `tests/fpga_xray_related_clocks.rs` on the shifted `PLLE2_BASE`
above: with a false path over the 0.5 ns direction the 6 ns clock's estimate
is inside 6 ns and the pair is listed as not timed by a constraint, with a
clock group neither direction is timed, with a multicycle path of two the
crossing is timed against 6.5 ns and makes it, and with nothing said the
late crossing no longer stops the late cells being given other bels. And on
that design at the same seed, with one line added to its XDC, a clock group
between the 16 ns clock and the other two by their pins: the four pairs are
said as not timed by a constraint before placing and after the route (28,
126, 111 and 43 endpoints), the cells of late paths are given other bels and
the second route kept, and the routed estimate is 15.53 ns of 16, 12.53 of
12 (that clock's paths have multicycle exceptions) and 5.37 of 6, with the
12 and 6 ns clocks' crossings still timed, 5.34 and 2.43 ns of 6.00. **Not
checked**: on a part.

**Not checked**: that a manager's outputs share
an edge at zero phase is UG472's account, quoted; the relation takes the
parameter's phase, not the eighth of a VCO cycle the bitstream rounds it
to; there is no hold check; and nothing here has run on a part.

### A placement the seed does not choose, and why it is not the default (2026-12-12)

Asked for: routing that does not depend on which `--place-seed` a build
happened to use. *Measured*, on the 13 designs of `testdata/fpga/vivado/qor`
(at their `.rcf` periods on the `xc7a100t-ftg256`), `examples/rv32_mcu` and
the Apple II and the NES for the Basys 3; `docs/fpga-placement.md`, "A
placement the seed does not choose", has every number.

- **Before**, the routed critical path of a design moved between seeds 1 to 5
  by 0.27 ns on average, and by 1.81 ns on the Apple II (19.82 to 21.63).
- **Every design is now placed globally** (`--place-global always`, SimPL's
  rounds, a sparse kind spread over the box around its first solve that
  holds it at 0.6). Alone that moved the Apple II to 18.31 to 19.48.
- **A seedless refinement exists** (`--place-refine descend`): a greedy
  descent over every site within `--place-reach` tiles, in a fixed order,
  with the anneal's cost. It gives one build per design whatever the seed,
  0.3 % earlier than the anneal's mean on the small designs and **4.5 % later
  on the NES** (24.21 ns against 23.17), its wirelength a quarter longer. So
  it is an option and not the default.
- **The default** is the global placement, the anneal, then threshold
  passes and the descent (`Refine::Both`, `xray::PLACE_REFINE`): over seeds 1 to 3,
  1.2 % earlier than the anneal's mean on average, the spread a third
  narrower (0.17 ns against 0.25), the Apple II at 18.44 to 18.95 against
  19.82 to 21.63, the NES at 22.69 to 23.30 against 22.89 to 23.38. The seed
  still chose the placement.
- **Then the default stopped reading a seed** (the same day; "A placement no
  seed chooses"): `--place-refine sweep`, the anneal with every choice made
  in a fixed order, two walks of it (`--place-walks 2`) and the one whose
  estimate is the earlier kept. Against the default above, re-measured on the
  router of `37bec54f`, 0.09 % earlier on average, earlier on the Apple II
  (18.45 ns against a mean of 18.64), the NES (22.43 against 22.82) and
  `rv32_mcu` (7.82 against 8.07), with no spread; placement takes up to
  twice as long. One walk alone is a draw as one seed is.
- **Then one walk again** (the same day; "A macro that displaces"): in the
  wirelength stage a macro may move onto sites single cells hold, which move
  onto the sites it leaves (`--place-displace`, `xray::PLACE_DISPLACE`), and
  one such walk is the default (`xray::PLACE_WALKS`). Over three walks of
  each design, 0.5 % earlier on average than the two walks above, in about
  half their placement time; the NES is the one large design it routes later.
- **`--route-attempts`** still places again with the next seed; under a
  seedless refinement the retry anneals, or it would route the same
  placement again.

The two checks held on every build of the sweep: every set bit decodes,
none unexplained, and the arcs are exactly the router's.

## What remains before an LED could light

In rough order of how much stands behind each.

1. **Somebody looking at the board.** `reticle program` exists, the
   cable works, and `blink.bit` configures the part with `DONE` high.
   What is missing is a pair of eyes: LED 0 either blinks about three
   times every two seconds or it does not, and that single observation is
   worth more than anything else on this list.
2. **Everything outside the tiles that were compared.** The oracle
   covers the IO path and the clock path. It says nothing about the
   5420-frame image as a
   whole: whether the unconfigured tiles need bits Vivado sets and
   Reticle does not, whether a tile type has a "default" configuration
   that a zero-filled frame does not give it, or whether the
   configuration engine needs anything the container does not carry.
   `XrayDatabase::decode` counts this rather than leaving it to
   impression:

   | | Reticle's `sw_led` | Vivado's harness |
   |---|---|---|
   | set bits | 85 | 3146 |
   | tiles touched | 17 | 681 |
   | named features | 56 | 912 |
   | **bits no named feature explains** | **0** | **1315** |
   | tiles with no `segbits` file at all | 0 | 11 |

   Every bit Reticle sets, it can name. Vivado sets 1315 bits that
   nothing in `prjxray-db` names, over 681 tiles — a much bigger design,
   but also, very likely, configuration a real part needs and this one
   does not have. That is the largest known unknown, and no amount of
   structural checking will close it.
3. **A carry chain — placed, routed and decoded; not yet seen on a
   part.** `examples/basys3/blink_carry.v`, a 32-bit `count <= count + 1`,
   builds to a `.bit` whose eight `CARRY4` sit up one column of slices
   with their carry on the dedicated `COUT` → `CIN` path, and every one of
   its bits decodes. *Carry chains on this fabric* below has how, what is
   checked and what is only quoted. What is missing is the board: nobody
   has loaded it.

   What this item said before 2026-10-08 is kept, because each of its
   three obstacles is what the work below answers, and the first one was
   stated as a placer limitation when it is a fact about the metal:

   > **A carry chain.** This is now the biggest hole in what the loader can
   > route, and it is not a missing table — it is packing. Three things
   > stand in the way and each is a real piece of work:
   >
   > - **`S` has no tile wire.** A `CARRY4`'s four propagate inputs are
   >   wired inside the slice to the four lookup tables' `O6` outputs and
   >   reach no wire the interconnect can drive. `ppips_clbll_l.db` lists
   >   `CLBLL_LL_A.CLBLL_LL_A1 hint`, which is the lookup table used as a
   >   wire, and taking a `hint` means putting a cell on that lookup table.
   >   So every bit of the propagate needs a lookup table **in the same
   >   slice at the same position**, which the placer cannot express: it
   >   places bels independently and its only relative-placement mechanism,
   >   the `rloc` macro, works in whole tiles.
   > - **The chain must run up one column.** `CIN` comes only from the
   >   `COUT` of the slice below (`tileconn` joins `CLBLL_LL_CIN` to the
   >   next tile's `CLBLL_LL_COUT_N`), so a seven-element chain needs seven
   >   vertically adjacent slices of the same half. Nothing in the placer
   >   knows that, and annealing for wirelength does not produce it.
   > - **`CYINIT` is a constant.** An incrementer's carry in is a one, and
   >   the bit that says so is `PRECYINIT.C1` — a feature that depends on a
   >   *pin being tied to a constant*, which `ConfigEntry` has no variant
   >   for. `PRECYINIT.CIN` for the rest of the chain would fit the
   >   existing pass-through mechanism; `C1` would not.
   >
   > What does work is mapping: `count + 1` becomes seven `CARRY4` with the
   > right wiring, `tests/fpga_carry.rs` proves the chain against the
   > primitive's own model, and the Vivado export path uses it. It is only
   > this loader's placement and routing that cannot. `examples/basys3/blink.v`
   > therefore spells its increment out as a toggle chain, which
   > `the_blink_designs_toggle_chain_is_an_increment` proves equal to
   > `count + 1`, and says so in its header.

   How each was answered: (a) the propagate pin is now declared *on* the
   lookup table's output wire, so the requirement is a property of the
   routing graph, and the placer learned to read such properties off the
   graph in general rather than to know about slices; (b) the same reading
   gives the chain's vertical adjacency; (c) `ConfigEntry` gained the
   variant it had no room for, `Tied`. Mapping was never the gap, as the
   item said. One premise of (c) was wrong, though: an incrementer's
   carry in is **not** a one. The mapper adds the one through the
   propagate — `S[0]` is `~count[0]` — and ties the carry in to zero,
   which is `PRECYINIT.C0` and costs no bits at all, so `count + 1` never
   needed `C1`. It is supported anyway, for a design that asks for it.

4. **A memory, and a `SLICEM`.** ~~Nothing has looked at `RAMB18E1`, so a
   design with one will not route.~~ *Corrected 2026-10-08:* a `RAMB18E1`
   now places, routes and configures, contents included — see *Block RAM*
   above. What this sentence missed is *why* it did not route: not an
   absent table but the loader reading both block RAM halves as wires,
   so a `BRAM_L` tile had no bel at all. Block RAM is **not** tried on a
   part. A `SLICEM`'s **distributed RAM** has now
   been looked at, because the ECP5 gained one on 2026-09-28 and the
   question "does the 7 series need the same shape of work?" had to be
   answered rather than assumed. It does, and the answer is written out
   below because it is more specific than "not done".

   `src/fpga/devices/xc7.dev` declares
   `bel RAM64X1D lutram port wclk=WCLK we=WE waddr=A0..A5 din=D
   raddr=DPRA0..DPRA5 dout=DPO`, `fpga::primitives` maps a small memory onto
   it, and `tests/fpga_flow.rs`'s `logicram_xc7` case proves it fires. What
   is missing is the fabric half: `parse::site_kind` makes nine kinds of bel
   — `lut`, `ff`, `carry`, `site`, `io`, `gb`, `bram`, `dsp`, `other` — and
   no `lutram`, so `fpga::place` counts zero of them and refuses with
   `the design needs N lutram site(s) and the part has 0`. That is the same
   message the ECP5 gave, and the same cause: a `.dev` `count` is a budget
   and the placer counts `RoutingGraph::sites`.

   **It is not the same *relationship*, and that is the news.** The ECP5's
   defining oddity is that `SLICEA.MODE = DPRAM`, `SLICEB.MODE = DPRAM` and
   `SLICEC.MODE = RAMW` are **one bit**, so a distributed RAM is three
   slices and a placer that ignored it would write a lookup table's truth
   table into a RAM's contents. The 7 series has nothing like it.
   `prjxray-db`'s `artix7/segbits_clblm_l.db` gives four *independent* bits,
   one per lookup table of the one slice:

   ```
   CLBLM_L.SLICEM_X0.ALUT.RAM 31_16
   CLBLM_L.SLICEM_X0.BLUT.RAM 31_17
   CLBLM_L.SLICEM_X0.CLUT.RAM 31_46
   CLBLM_L.SLICEM_X0.DLUT.RAM 31_47
   ```

   plus `WEMUX.CE`, `WA7USED`, `WA8USED` and `CLKINV` **per slice**, and per
   lookup table a `SMALL` (32 words rather than 64), an `SRL` and a `DI1MUX`
   whose second arm is the cascade into the next lookup table. So a
   `RAM64X1D` is contained in **one `SLICEM`** and the `SLICEL` beside it in
   the same `CLBLM` stays fully usable. The exclusion a 7-series `lutram`
   bel would need is intra-slice and smaller than the ECP5's six-of-eight.

   **Only a `SLICEM` can be one**, and that is the database's own statement
   rather than an inference from the datasheet: `segbits_clbll_l.db`, whose
   two sites are both `SLICEL`, has **zero** `RAM`, `SRL`, `SMALL`, `WA*`,
   `WEMUX` or `DI1MUX` features, and `ppips_clbll_l.db` has no `WE` wire at
   all. The 23-line difference between the two files is exactly that set.
   `sites.rs` already knows a `CLBLM` holds `SLICEM_X0` and `SLICEL_X1`;
   what it does not do is *act* on it, because `site_kind` collapses
   `SLICEL | SLICEM` into one `"slice"` and nothing downstream can ask for
   the `M`.

   The write port's wires are already there, which is the part that was
   missing for the carry chain and is not missing here.
   `ppips_clblm_l.db` has `CLBLM_M_WE` and `CLBLM_M_{A,B,C,D}I` fed
   unconditionally off the shared `FAN` bus — the same `always` shape
   `sites.rs` already reads for a flip-flop's clock — and only on the `M`
   half. `sites.rs` knows none of the five.

   And the contents may need no new code at all: `ALUT.INIT[00..63]` are
   ordinary one-bit features and `parse::parameter_bit` already turns an
   `INIT[n]` into a `ConfigEntry::Param`, which is the generic path a lookup
   table's truth table takes. Unlike the ECP5's, these bits are **not**
   `!`-marked, so an empty 7-series distributed RAM is free where an empty
   ECP5 one costs 97 bits.

   **The one piece with no ground truth here is the address permutation** —
   which of the slice's lookup tables is the read port and which the write
   port, and in what order `A0..A5` reach their inputs. On the ECP5 that came
   from nextpnr (`RAD[0]` is the `D` input, and getting it wrong is silent:
   the design places, routes, decodes and reads every word from the wrong
   address). The Vivado harness bitstream this file is checked against is
   switches-to-LEDs and contains no RAM, so it cannot settle it. That needs
   either a Vivado design with one or a board.

   Nothing of this has been attempted. One family at a time.

   **Done on 2026-10-08, except on silicon** — see *A distributed RAM on a
   `SLICEM`* below. The paragraphs above are left as they were written
   because every structural claim in them held when the code was written
   against it: one bit per lookup table, one `SLICEM`, the `SLICEL` beside
   it untouched, the five write-port wires off the `FAN` bus, `INIT` through
   the ordinary parameter path. Two things were added that they did not
   say: `CLUT.DI1MUX` with **no** bit set is the one a `RAM64X1D` wants,
   and the open question about the permutation now has an answer — quoted
   from two sources, still not measured.
5. **Feature-name to primitive-name mapping.** The loader still emits
   `ConfigEntry::Cell { primitive: "ZINI", .. }` for a flip-flop feature
   because `ZINI` is what the database calls it; Reticle's primitive is
   `FDRE` with `INIT=1'b0`. Nothing connects the two. The IO buffers
   work because `sites.rs` gathers their features under the names `IBUF`
   and `OBUF` explicitly; nothing else does.
6. **IO standards other than LVCMOS33, and tristate.** *(Written before
   2026-10-08:)* `OBUFT` and `IOBUF` need `OLOGIC` `T` features that have
   not been measured, so a tristate design will not route here. Other
   standards are refused rather than approximated.

   **The tristate half of that is done as far as a desk can take it, and
   the "not measured" is still true.** Since 2026-10-08 an `inout` port
   builds an `IOBUF` and a tri-stated `output` an `OBUFT`; both route,
   every bit of both bitstreams decodes, and the arcs read back are
   exactly the arcs routed. The `T` features were identified from the
   database and from two named sources rather than from a Vivado
   bitstream, because no harness design has a tristate pin — so the
   polarity is quoted, not checked. *A tristate, and a pad that reads
   itself* below has all of it. Pull-ups (`set_io -pullup yes`) came with
   it. Other standards, `DRIVE` and `SLEW` other than the one recipe are
   still refused or ignored as before.

   Two things about that changed on 2026-09-27 and neither of them makes it
   work. `xc7.dev` used to declare `IOBUF`'s tristate as `oe=T`, an **output
   enable**, where a `T` is a tristate and a one *releases* the pad; it now
   says `oen=T`, which is the sense the silicon has. And the mapper now does
   build a bidirectional buffer for an `inout` port a tri-state driver
   drives, rather than an output with a warning. So a 7-series tristate gets
   further than it used to and then stops in the same place: at features
   `sites.rs` has never gathered. The family where this was carried through
   to a part is Lattice; `docs/fpga-trellis.md` has it, including the `ecppack`
   comparison that says a bidirectional pad on an ECP5 costs nothing beyond
   its base type.
   One more thing the paragraph above got wrong by omission: *where* the
   mapper stopped was not only at `sites.rs`. A tri-stated `output` port
   — as opposed to an `inout` one — never got as far as the backend; the
   mapper left the `$tristate` cell behind and the netlist check refused
   it as "a generic cell, not a primitive". `xc7.dev` had declared
   `OBUFT` as `other`, so nothing could have placed one on a pad anyway.
7. **A `DSP48E1`.** Done on 2026-11-04, by name and inferred, with its bits
   compared with Vivado's and nothing yet on a board. It was mapped for Vivado
   from 2026-10-08 and refused here by name, with multiplies kept in lookup tables;
   the section *A DSP48E1: mapped, not placed* below has why that was thought
   necessary and why it was not.
8. **Six million `String`s.** The routing graph holds the whole die in
   1386 MiB, most of it wire names. Interning those is what makes
   whole-die routing comfortable rather than merely possible.
9. **A PLL on a part.** This list did not mention the PLL at all until
   2026-10-08, which was itself a gap: `xc7.dev` declared `PLLE2_BASE` and
   mapping instantiated it, but no fabric bel existed, so a design with a
   generated clock could not be placed. One now can be (*The PLL* above).
   `examples/basys3/pll_blink.v` is the test that settles it on a board,
   and until someone runs it, every register value the PLL section
   calls quoted is a reading and not a measurement. The `MMCME2_BASE` is
   still not done. (Since 2026-10-16 the register values have been
   compared with Vivado's — *`PLLE2_ADV` and `MMCME2_ADV` by name* — which
   settles the bits and still not the board.)

Until 1 is done, what this flow writes for a clocked design is a
bitstream whose every feature on the clock path matches a working one and
whose effect on silicon nobody has seen.

## A DSP48E1: mapped, not placed

**Since 2026-11-04 it is placed.** Everything in this section down to the next
heading was written with no Vivado on the machine, and is kept because the path
to the answer is the useful part: each fact it lists about the database is still
true, and **the conclusion it drew from them was wrong**. Item 2 reads a `USE_MULT`
missing from the database as a thing a guess would get silently wrong; a sweep of
one block through Vivado shows it is missing because the multiplying mode sets no
bit at all. Item 4 reads a zero on `CARRYINSEL` as a route this router cannot make;
it is the same `GFAN` route block RAM's inputs take, and most other zeros on the
block cost no route at all. `src/fpga/xray/dsp.rs` has what was measured, and
`docs/fpga-vivado-parity.md` what Reticle now does against Vivado.

`xc7.dev` declares `DSP48E1` and `fpga::primitives` puts a multiply on
it (`docs/fpga.md`, *The DSP48E1*, and `tests/fpga_dsp.rs`, which proves
the mapping against the block's model). That is the Vivado route. This
backend does not place one, and **a netlist holding one is refused by
name** (`fpga::xray::dsp_refusal`) before the database is opened; with
`--bitstream` the command line turns DSP inference off, so a `*` stays in
lookup tables and the refusal only meets a `DSP48E1` instantiated by hand.
Before this, such a netlist met the placer's generic "the design needs 1
`dsp` site(s) and the part has 0", which is true of the loaded fabric and
false of the part.

What stands in the way, each item **checked** against the pinned database
unless it says otherwise:

1. **No site, no pins.** `parse::site_kind` maps the site type `DSP48E1`
   to `dsp`, but the loader names a tile's bels by the prefix of its
   features, and every `DSP_L` / `DSP_R` feature is `DSP48.DSP_0.*` or
   `DSP48.DSP_1.*`. Loaded around the `DSP_R` column at grid x 28, each
   DSP tile becomes **one** site called `DSP48`, of kind `other`, with
   **zero pins**, and the region has no `dsp` site at all.
   `the_fabric_has_no_dsp_site_and_the_database_no_use_mult` pins this.
   The pins are in the database: `ppips_dsp_l.db` is 560 `always` lines
   from site pin to tile wire (`DSP_L.DSP_0_A0.DSP_IMUX23_0 always`), the
   shape a slice's pins already have, so this part is ordinary work in
   `sites.rs` — two sites per tile, 560 pin lines between them.
2. **`USE_MULT` has no bits.** `segbits_dsp_{l,r}.db` hold 436 lines each
   from Project X-Ray's fuzzer `100-dsp-mskpat`: the registers (`AREG_0`,
   `BREG_0`, `ZMREG`, `ZPREG`, `ZCREG`, …), `A_INPUT`, `B_INPUT`,
   `USE_DPORT`, `USE_SIMD`, `MASK`, `PATTERN`, the `ZIS_*_INVERTED`
   inverters, and local `DSP_GND_L` / `DSP_VCC_L` ties for `D`, `INMODE`,
   `OPMODE6`, `ALUMODE2..3`, `CARRYINSEL2`, four clock enables and `RSTD`. The fuzzer's
   own `generate.py` (read upstream, **quoted**: f4pga/prjxray `master`)
   varies `USE_MULT` over `NONE` / `MULTIPLY` / `DYNAMIC` and tags it as
   `USE_MULT[0..1]`, and also tags `USE_PATTERN_DETECT` — and **neither
   survived into the database**. Either a multiply needs no bit, or the
   solver could not find it. Which one is the difference between a
   multiplier and a block that outputs its `C` input, and nothing here can
   tell them apart.
3. **The `Z` features are inverted.** `generate.py` writes a `Z` tag as
   the complement of the parameter, so a blank tile is a DSP with every
   register *on* and every input *inverted*. A configured block must set
   `ZMREG`, `ZPREG`, `ZCREG`, `ZOPMODEREG`, `ZALUMODEREG`, `ZINMODEREG`,
   `ZCARRYINREG` and `ZCARRYINSELREG` to turn the registers off, and
   `AREG_0` / `BREG_0`. `ConfigEntry::ParamZero` already expresses this;
   what is missing is the table from `DSP48E1` parameters to those names.
4. **Zeros need a constant route.** An unrouted 7-series input reads one:
   `ppips_int_l.db` has `INT_L.IMUX_L0.VCC_WIRE default` for all 48 `IMUX`es.
   `OPMODE`, `ALUMODE`, `INMODE` and `CARRYIN` can take their zeros from
   their own inverters, but `CARRYINSEL[1:0]` has neither an inverter nor
   a local tie, so `000` needs `GND_WIRE` routed through `GFAN0`/`GFAN1`
   into its `IMUX`, and `INT_L.GFAN0.GND_WIRE` is a five-bit pip with two
   bits that must be *clear*. The router has no constant source.
5. **No oracle.** Every tile this backend configures was compared with
   what Vivado wrote for the same cell; the Vivado bitstream in
   `artix7/harness/` is switches to LEDs and contains no DSP. Without a
   Vivado-built design holding a `DSP48E1`, items 2 and 3 would be
   guesses on silicon.

`segbits_dsp_*.db`, `ppips_dsp_*.db` and `mask_dsp_*.db` are already in
`src/bin/reticle/prjxray-db.manifest`; nothing needed fetching.

### A register on one operand, timed as a register (2026-12-03)

The timing model gave a `DSP48E1` one figure for its input registers, its
operand's with fewer. With `BREG` 1 and `AREG` 0 (and no `M` or `P`
register) that made a block with no input register: `B` passed whatever
reached it on through the multiplier. The part has no such path; it ends
at the `B` register and another starts there. `h264_residual` was
reported 22.24 ns for one, and worked around it by resetting the register
so that it stayed in the fabric.

Under the fitted model each operand is now timed at its own register
(`timing.rs`, `dsp_operand_registers`): the registered one ends paths at
its setup (0.254 ns for `A`, 0.324 for `B`, grade 2) and launches `P`
2.93 ns after the clock, and the other still goes through. The legacy
model is as it was, because builds measured on a board were placed by it.

*Run:* `testdata/fpga/dsp_one_operand_register_fpga.v`, the reproducer
behind four pins, on the XC7A100T-FGG484 with `--timing-driven`, one
seed. Before: routed estimate 8.29 ns, latest endpoint `dut.y[34]`, and no
`B` pin among the endpoints. After: 7.36 ns, and the block's `B` pins are
endpoints at 2.7 to 3.3 ns. Both bitstreams decoded whole, arcs the
router's. They differ, since the placement is timing-driven.

*Quoted, not checked:* the figures. Project X-Ray's database has no arc
of a `DSP48E1` (each site pin is 0.001 ns and nothing joins two pins), and
there was no Vivado to ask. The setups and the clock-to-`P` are the ones
already fitted to Vivado's reports of blocks with both operands
registered; that they hold with one registered is the cell's structure
and has not been measured. `h264_recon` before its workaround was not
rebuilt, so the 22.24 ns figure is not shown gone, only its cause.

## An active-low reset on a block's registers (2026-12-04)

`h264_mvpred` with temporal direct prediction multiplies two operands it
registers with `if (!rst_n) ... <= 0`, and its routed build stopped before
placing with one line, ``error: `not` is not a netlist connection; synthesise
the design to cells first``: no location, no cell, and advice that did not
apply, since the design had been synthesised. The mapped build (`--report`)
and the exported Verilog were fine, which is why the README's mapped figures
had been taken with no complaint.

**Cause.** `fpga::dsp_absorb` moves a register with a synchronous reset into
the block, whose `RSTA`, `RSTB`, `RSTM` and `RSTP` are active high, and wrote
an active-low reset onto the pin as the expression `~rst_n`. A black box's pin
is a boundary for LUT mapping, which maps what drives the nets a pin reads
and not an operator on the pin itself, so the inverter stayed there. Vivado
reads `.RSTA(~rst_n)` and makes the table; every step of this backend after
mapping wants a net, a constant or a slice of one, and the first to meet the
operator ended the run with `BitView`'s message, span dropped. Every block
with an active-low reset had this; nothing had had one through `--bitstream`
before. `tests/fpga_dsp_vivado.rs`'s `reset_active_low` maps one and
simulates the exported netlist, which is right, and is why it passed.

**Fix.** The inverted reset goes on a net of its own, `<reset>$dsp_rst`,
assigned `~rst_n` and read by every pin and block that wants it, as
`fpga::primitives` already did for a tri-state's enable. LUT mapping makes
that assignment one table. And `fpga::unwired_pins`, run before any
`--bitstream` place and route, says any operator still left on a
primitive's pin at its source, naming the cell, the primitive and the pin,
as a defect of the flow: the next pass that does this gets a located error
rather than the bare line.

*Checked:* the reduction (`c_rstn` in `tests/fpga_dsp_vivado.rs`, `c_rst`
with `!rr`) failed on the old code with `.RSTA(~rr)` in the mapped netlist, and
places, routes, decodes every bit and simulates routed to the source with the
fix. `testdata/ip/h264_mvpred_fpga.v` on the branch that found it, built with
`--device xc7a100t-fgg484 --speed-grade 2 --timing-driven --constraints
testdata/ip/h264_dec_fpga_9ns.xdc --place-seed 1 --place-rounds best
--bitstream`: routed estimate 8.17 ns of 9, 8 218 of 8 218
signals routed, 334 372 bits set and none unexplained, the arcs the router's.

## Carry chains on this fabric

`examples/basys3/blink_carry.v` is `count <= count + 1` on 32 bits with
the top sixteen on the LEDs (fifteen of them; see the file for why LED 6
is left alone). Mapping makes it eight `CARRY4`. Built with

```sh
reticle fpga --device xc7a35t-cpg236 \
    --constraints examples/basys3/blink_carry.rcf \
    --bitstream blink_carry.bit --no-timing-driven \
    examples/basys3/blink_carry.v
```

(`--no-timing-driven` since 11 December 2026, when a design with a
period, as `blink_carry.rcf` gives this one, became timing-driven by
default: the counts below are the untimed build's. `tests/fpga_xray_carry.rs`
still asserts them of that build, since it places through the library,
which is timing-driven only when asked; the command line's default
build's counts were not measured.)

it places, routes every signal that has a reader (105 of them; the other
25 are carry-out bits nothing reads), and **every one of the 2560 bits it
sets decodes back into a feature `prjxray-db` names, with none left over.
The 453 interconnect arcs those features name are exactly the 453
bit-costing pips the router took**, tile for tile and name for name.
`tests/fpga_xray_carry.rs` asserts both. The chain lands on
`SLICEL_X1` of `CLBLM_R_X11Y30` up to `CLBLM_R_X11Y37`, one tile per
link.

**Nothing of this has been on a board.** What a person should see is in
the design's header: a binary count, each visible LED blinking at half
the rate of the one to its right, LED 9 at the 1.49 Hz `blink.v` was
watched at.

### What the slice requires, and where each requirement now lives

Three facts about the silicon, each read off the database:

| Fact | Where it is in the database | How the flow obeys it |
|---|---|---|
| `S[n]` *is* the `O6` of the lookup table at position `n` | `ppips_clbll_l.db` gives `S` no wire; the only line near it is the `hint` that is the table used as a wire | the `CARRY4` bel's `p<n>` pin is declared **on the lookup table's output wire** (`CLBLL_LL_A`), so the router can reach it only from that table |
| `CIN` comes only from the `COUT` of the slice below, same half | `tileconn.json` joins `CLBLL_LL_CIN` to the next tile's `CLBLL_LL_COUT_N` (and through `HCLK_CLB` across a clock row) | `co3` is on `COUT`, `ci` on a wire fed from `CIN` by a hop costing `PRECYINIT.CIN` |
| a constant carry in is `PRECYINIT.C0` / `C1`; a constant generate is `O5` via `<L>CY0` | `segbits_clbll_l.db`; meaning from prjxray's fuzzers, see below | a new `ConfigEntry::Tied { pin, value, bits }`: bits set when the cell's pin is tied to that constant |

The first two are now properties of the **routing graph**, and the placer
reads them from there rather than knowing anything about slices:
`place::build_clusters` walks back from every sink pin a signal has; when
the walk closes within eight wires on every site of the sink's kind and
finds exactly one site of the driver's kind each time, the driver's site
is a function of the sink's, and the instances so related become one rigid
macro that legalisation and the annealer move as a whole. For the counter
that is one macro of 40 cells — eight `CARRY4` and 32 lookup tables. On a
family whose pins are all on the interconnect no walk closes and nothing
changes; the whole test suite, ECP5, Gowin and iCE40 goldens included,
is unchanged by it.

The third needs no placement: `PRECYINIT.C0` is every bit clear, so the
mapper's first `CARRY4` (carry in tied to zero) sets nothing, and
`PRECYINIT.C1` — which the mapper never asks for, because an `add` has no
carry-in port — is there for a design that ties a carry in to one.

What the mapped netlist lacked is supplied by `xray::legalise_carries`:
`count + 1` folds 31 of the 32 propagate bits into plain flip-flop
outputs (`count[i] ^ 0`), so each gets a **buffer lookup table**,
`INIT = 0xAAAAAAAAAAAAAAAA`, which is a route-through. A lane whose
generate is a constant gets a table of its own whose lower half is the
constant, for `O5`, with `I5` tied to one in the netlist so the cell's
model reads the upper half just as `O6` does with `A6` high. With the
default `--synthesis vivado`, a lane whose propagate is already a table of
five inputs or fewer has the constant put on that table's own `O5` instead,
the table made a `LUT6_2` (`CarryOptions::generates_on_their_tables`): an
equality's lanes of two bit pairs are one table before the chain, not two
(`docs/fpga-vivado-parity.md`, "The netlist against Vivado's, placed by
Vivado"). A lane whose outputs nothing reads is left alone and its inputs
become `x`.
`tests/fpga_carry.rs::legalising_a_chain_for_a_slice_changes_no_sum`
simulates the legalised netlist exhaustively against the arithmetic.

The sums leave the carry two ways and the router picks: into the
flip-flop beside them (`<L>FFMUX.XOR`) or out through the slice's output
mux (`<L>OUTMUX.XOR`) to a flip-flop elsewhere. The placer did not pack
the flip-flops: in the build above five sums take the first way and 27
the second. That is wire, not a fault.

A lane's carry out leaves by the same output mux (`<L>OUTMUX.CY`), so a
lane whose sum and carry out the fabric both reads has one way out for
two signals. `{0, a} + {0, b}`, whose top bit the mapper takes off the
last lane's carry out (`MapOptions::carry_ends`), is that lane when
something reads the top sum as well, and a second adder reading both is
enough: four builds of the language corpus (`docs/fpga-vivado-parity.md`)
ended with the router giving up on `<L>MUX` after 100 passes. Vivado never
reads the two off one lane. Built by Vivado 2026.1, `{co, s} = a + b`
takes `co` off the lane above the top sum, whose propagate is a constant
one and whose generate is zero: `CO[2]` beside `O[1]` at six bits, and at
eight bits `CO[0]` of a third `CARRY4` whose `CI` is the second's `CO[3]`.
It does that at eight bits even when every sum is registered and the
flip-flop beside the lane could have taken one of them (**measured**,
2026-11-08, placed and routed, `get_site_pins` of each net).
`legalise_carries` does the same first (`move_carry_outs`), and
`tests/fpga_carry.rs::no_lane_puts_out_both_its_sum_and_its_carry` holds
it at four to eight bits. A lane above that something reads, or a chain
that goes on above, is left as it was; neither has been seen.

### Checked, quoted, and not known

**Checked**, against the database or by a test:

- every bit set decodes, and the decoded arcs are the routed pips
  (`the_carry_counter_decodes_into_exactly_what_was_placed_and_routed`);
- the chain is one column, one slice half, each link one tile up or two
  across a clock row (`the_chain_runs_up_one_column_of_one_slice_half`);
- each `S[n]`'s driver is the lookup table at letter `n` of the same slice
  (`every_propagate_bit_comes_from_the_lookup_table_beside_it`);
- the first slice carries no `PRECYINIT` feature, each later one exactly
  `PRECYINIT.CIN`, and each carry is routed `COUT` → `COUT_N` → `CIN`
  without touching the interconnect
  (`the_chain_starts_from_a_constant_and_continues_on_cin`);
- the legalised netlist computes the same sums
  (`legalising_a_chain_for_a_slice_changes_no_sum`), and that test fails
  when the buffer table reads the wrong input — tried;
- no wire in `artix7/` contains `_CARRY_`, so the invented in-slice wires
  cannot collide (a `grep` over every `segbits`, `ppips` and `tileconn`
  file of the pinned commit).

**Quoted**, from documents and not measured here — there is no Vivado
bitstream with a carry chain in `artix7/harness/`, so none of this has an
oracle the way the IO and clock paths do:

- `PRECYINIT`'s four settings mean logic 0, logic 1, `AX` and `CIN`:
  prjxray's `fuzzers/017-clb-precyinit/README.md`;
- `<L>CY0` clear takes `DI` from the bypass input `<L>X`, set from `O5`:
  `fuzzers/013-clb-ncy0/README.md`. **This is the opposite of the reading
  first made while writing this**, which took the bit as "use `AX`"; the README's table and
  nextpnr-xilinx's `fasm.cc`, which writes `<L>CY0` only when the `CY0`
  mux's source pin is `O5`, both say otherwise. Had the guess stood, every
  generate would have come from an `O5` nobody configured;
- the output mux's `XOR` is the `CARRY4`'s `O[n]` and its `CY` is
  `CO[n]`: the variants of `fuzzers/016-clb-noutmux/top.py`;
- `S[n]` is position `n`'s `O6`: UG474's slice diagram;
- an unrouted interconnect input reads one: `ppips_int_l.db` records
  `VCC_WIRE` as every `IMUX`'s `default` source. The buffer tables do not
  depend on it — their halves are equal — but a lane with a constant
  generate does, through `A6`.

**Not known**: whether it counts. A carry chain is the first path in this
flow whose every feature is a reading of a fuzzer rather than a
transcription of a working bitstream, so the board is the first oracle it
will have.


## Where the code is

| | |
|---|---|
| `src/fpga/xc7.rs` | the UG470 container: frames, packets, the frame address register, the CRC, the `.bit` wrapper, a reader |
| `src/fpga/xray/mod.rs` | the loader: the database as an `Arch` plus a `FrameMap`, with the region and the measurement |
| `src/fpga/xray/parse.rs` | one reader per file of the database |
| `src/fpga/xray/lutram.rs` | a `SLICEM`'s distributed RAM: the `RAM64X1D` bel, its pins, its blocks and its bits, with the sources of the quoted part |
| `src/fpga/xray/carry.rs` | `legalise_carries`: a lookup table for every propagate bit of a `CARRY4` that has none, and the constant generates in `O5` |
| `src/fpga/xray/ffdata.rs` | a flip-flop whose data is a constant, tied on its lane's bypass input after routing (2026-12-09), with what of it is measured and what inferred |
| `tests/fpga_xray_ffdata.rs` | that tie on the real fabric: one zero and one one, the data muxes and the ground decoded |
| `src/fpga/xray/sites.rs` | the inside of a site: pin names from UG474 and UG471, the wire each sits on, the orientations the database only implies, the IO recipe read off Vivado's own bitstream, and the clock tables — the `BUFGCTRL`, the `BUFHCE` of a clock row, the wires that cost bits to touch and the rebuffer enables |
| `src/fpga/xray/clock_rules.rs` | the bits that belong to no pip: a global clock's rebuffer enables at the ends of its live segments, and a clock row's `HCLK_CMT_CK_BUFHCLK<n>_USED` for each `BUFHCE` in use, both by Vivado's rules, once the routing is known (until 2026-11-18, `XrayFabric::enable_global_clocks` set both enables over the whole column) |
| `src/fpga/xray/xadc.rs` | the XADC: its pins from prjxray's tile JSON, and its register layout, derived from NewAE's Husky image |
| `src/fpga/xray/iologic.rs` | an `IDDR` on an `ILOGIC` and an `ODDR` on an `OLOGIC`, each configured from its parameters and pins as Vivado configured the Husky's |
| `src/fpga/xray/io.rs` | a pad per buffer: its standard, drive, slew and pull, and a differential pair across its tile, each recipe checked against NewAE's Husky image |
| `src/fpga/xray/bufg.rs` | a `BUFGCE` and a `BUFGMUX` on a `BUFGCTRL`: each control's inverter from what was routed to it, checked against the thirteen buffers of NewAE's Husky image |
| `src/fpga/xray/cmt.rs` | the clock management tile: the PLL as a bel, its DRP register values (computed and quoted, each said which), and `XrayFabric::configure_clock_managers` |
| `tests/fpga_xray_pll.rs` | the PLL design end to end, and two register settings decoded back |
| `src/fpga/devices/xc7.dev` | the device: primitives, pins, and now the IDCODE |
| `tests/fpga_xray.rs` | everything above, against the real database, skipping without it |
| `tests/fpga_xray_lutram.rs` | the distributed RAM, built from `examples/basys3/lutram.v` and decoded |
| `examples/basys3/` | the two designs that have reached a part, the tristate, distributed-RAM, PLL and carry-chain demos that have not yet, and their constraints |
| `src/fpga/xray/dsp.rs` | a `DSP48E1`'s sites, pins and features, and the account of why it used to be refused |
| `tests/fpga_xray_carry.rs` | the carry chain: placed up one column, propagate from the lookup table beside it, `CIN` and a constant carry in, every bit decoded and every arc the router's |
| `src/fpga/xray/bram.rs` | block RAM: the `RAMB18E1` bel's pins, its mode features, and `XrayFabric::configure_block_rams`, which also ties every input the design leaves alone |
| `tests/fpga_xray_bram.rs` | block RAM: both halves, the frame-window stacking, `examples/basys3/bram_rom.v` and a four-block design, every bit decoded, every arc the router's or a tie's, the contents bit for bit |
| `XrayDatabase::decode` | the other direction: a bitstream back into the database's feature names, with an accounting of every bit it could not name |

`src/fpga/arch/synthetic.rs` is untouched and still says what it always
said: that fabric is synthetic, it is not an iCE40, and it programs
nothing. Nothing here changes that.

## Routing that settles (2026-12-12)

The router is deterministic: a placement routes to the same bitstream
every time. What varies from seed to seed is the placement, and a route
that does not converge costs a whole placement and route again
(`--route-attempts`). This section measured where the router itself loses
passes, on a corpus small enough to build many times.

**The corpus.** The sixteen designs of `testdata/fpga/vivado/qor/` that
build alone (`analyser_fifo` needs a FIFO core the corpus does not hold)
on the XC7A100T, `carry_counter`, and two mid-size designs on the Basys 3's
XC7A35T: the Apple II (`examples/apple2`, top `apple2_basys3`, about 2,300
cells) and the NES (`examples/nes`, top `nes_basys3`). Each was built at
`--place-seed` 1, 2 and 3 with the default flow, which on this fabric is
timing-driven under the fitted delay model and routes twice (the second
time after late cells are given other bels). The placer was not changed,
so each seed's placement is the same before and after and the difference
is the router's. Figures are summed over the three seeds; *passes* counts
both routes of a build, *visits* are the nodes the passes' searches took
off their queues (the refinement's are not in it), and the critical path
is the routed estimate, the geometric mean over the seeds. Route seconds
are wall time on a shared machine running other work, and move by a tenth
from one run to the next; passes and visits are the figures to trust.

### Two connections that traded one input

Before any change, 102 routes took 2,092 passes, and 9 of them ended a
clean-up (`Timing::cleanups`) with two to four nodes still overused after
its twelve passes, so the route fell back on the legal routing it had
before the clean-up: `bram_fifo` at seed 1 made 50 passes of its first
route that way. Printing the holders of each overused node in the late
passes answered at once. Every one was a lookup table's input, its pin
(`CLBLL_L_B5`) and the `IMUX` in front of it, held by two signals at the
criticality cap of 0.99:

```text
X38Y33/CLBLL_L_B5 occ 2 hist 7 for 7:
  $lut101 sink $lut1434.I4  own CLBLL_L_B5  ends CLBLL_L_B5  0.989
  $lut102 sink $lut1434.I2  own CLBLL_L_B3  ends CLBLL_L_B5  0.990
```

The fitted model lets a critical search end on an input of its table that
another signal holds (`Timing::claim_inputs`), so that a critical
connection takes the fast pin from a slack one. Between two connections
that are both critical it did not settle anything: `$lut102` claimed
`B5`, `$lut101` came back to `B5` because it is its own pin, which a
search may always end on, and `$lut102` claimed it again. The present
charge a critical connection pays is capped (`Timing::present_cap`), so
only the history ended it, a dozen passes later, and on a table whose six
inputs were all critical the overuse moved from pin to pin and no pin's
history ever grew (`bram_fifo`, `CLBLL_IMUX29` then `22` then `31`).

**Kept: a held input is taken only from a connection less critical than
the search** (`State::claimed`). For each interchangeable input a sink
ends on, the router files every signal ending there with the criticality
it was routed at. A search ends on a held input of its class only if it
is more critical than every other holder, and that includes its own pin;
when nothing else can be ended on, the search is made again with its own
pin allowed, as before, so a sink is never left unroutable by it. The
first version filed one criticality per input, and the second holder's
rip-up erased the first's entry with its own: the input looked free and
the two traded on, `apple2` showing it on `X38Y33/CLBLL_L_B5` above. It
keeps every holder now (`a_claimed_input_keeps_every_holder`). The unit
test `equally_critical_connections_do_not_trade_an_input` routes two
connections that each reach both of one cell's inputs, one of them slow,
as the 7-series flow routes; with the claim as it was it takes 13 passes,
ten of them ending with the input overused, and now 4, the least its timing
asks for.

| design | passes before | after | visits before | after | route s before | after | critical ns before | after |
|---|---|---|---|---|---|---|---|---|
| adders | 63 | 59 | 4.0 M | 6.1 M | 6.6 | 7.0 | 2.206 | 2.219 |
| barrel | 120 | 100 | 59.7 M | 51.6 M | 14.1 | 13.4 | 2.336 | 2.323 |
| bram_fifo | 215 | 111 | 36.6 M | 31.5 M | 11.5 | 10.1 | 3.863 | 3.860 |
| carry_counter | 45 | 33 | 1.9 M | 1.8 M | 1.7 | 1.6 | 1.946 | 1.946 |
| counter64 | 167 | 106 | 36.3 M | 26.5 M | 10.3 | 9.2 | 3.336 | 3.287 |
| crc32 | 147 | 112 | 78.2 M | 54.8 M | 22.6 | 17.5 | 1.980 | 1.980 |
| fir8 | 20 | 19 | 2.6 M | 2.6 M | 2.8 | 2.8 | 9.170 | 9.170 |
| fsm | 171 | 94 | 30.4 M | 19.6 M | 10.4 | 7.8 | 2.056 | 2.066 |
| gray_cdc | 143 | 48 | 3.4 M | 2.0 M | 5.1 | 4.1 | 1.498 | 1.485 |
| lutram32 | 164 | 97 | 19.0 M | 16.2 M | 8.6 | 7.8 | 1.903 | 1.936 |
| mul18 | 140 | 90 | 16.6 M | 12.5 M | 6.4 | 6.5 | 2.025 | 2.033 |
| regfile_alu | 183 | 110 | 177.0 M | 189.9 M | 50.4 | 46.6 | 5.695 | 5.703 |
| srl_delay | 177 | 103 | 17.2 M | 28.8 M | 7.9 | 9.4 | 1.690 | 1.676 |
| widemux | 123 | 103 | 136.0 M | 113.0 M | 54.2 | 48.2 | 2.540 | 2.487 |
| apple2 | 96 | 64 | 190.2 M | 190.0 M | 71.4 | 76.4 | 20.707 | 20.850 |
| nes | 118 | 71 | 596.8 M | 604.8 M | 210.6 | 185.4 | 23.172 | 23.178 |
| **all** | **2,092** | **1,320** | **1,406 M** | **1,352 M** | **494.5** | **453.6** | geomean 3.2446 | 3.2393 |

Every build routed at its first placement before and after. Passes fell by
37 %, and no clean-up was abandoned after (9 before). The visits fell
much less than the passes, because the passes saved were the late ones,
with a few signals each; most of the visits are the first eight passes of
the two mid-size designs, with thousands of nodes overused. The critical
paths moved by a percent either way, `apple2` 0.7 % later and `widemux`
2 % earlier; over the corpus they are the same within what one seed moves
them by, and nothing here was measured under Vivado's timer.

Under `--delay-model legacy`, which claims no input, the rule only keeps a
search off its own pin where another signal's sink ended first, and it
changed little: six designs (`crc32`, `regfile_alu`, `widemux`,
`bram_fifo`, `lutram32`, `apple2`) at seeds 1 and 2 took 248 passes
against 252 and 159.5 M visits against 165.4 M, every one routing at its
first placement, with critical paths at a geometric mean of 6.848 ns
against 6.886 (`widemux` at seed 2 0.53 ns earlier, `apple2` at seed 2
0.35 ns later).

**What this would not catch.** The Husky Plus builds with the legacy delay
model, under which no input is claimed, and its routes that did not
converge ended with two signals trading a node too (the account above,
"A cap on what an uncritical search pays"). Whether those were the same
fault is not known: the Husky's sources are not in this repository and
no Husky build was made for this.

**What it moved that only Vivado can check.** Five primitive probes of
`tests/fpga_xray_placed.rs` (`fifo18e1`, `fifo36e1`, `ibuf_intermdisable`,
`iserdese2`, `ramb18e1`, on the XC7A100T) are routed otherwise, and their
fixture is Vivado's bitstream of the old routes. `fifo18e1_probe` differs
from the build before in 476 decoded features and `ramb18e1_probe` in 322,
every one an interconnect pip or a bit of a truth table whose inputs were
given other pins. The machine this was measured on had no Vivado, so the
test holds the five to their fixture in everything else (`ROUTED_SINCE`)
until `run_placed.sh` is run on them again, as it already does for the
clock managers (`AWAITING_VIVADO`).

### The refinement's searches, read ahead

On the Apple II the refinement (`route::refine`) was a third of the
route. Its searches read each node's physical node, its delay and its
usage from three tables, one cache miss each, behind the branches of the
pip before. They now read the first two from `Geometry`, which carries
the delay in picoseconds beside the one in cost units, and read a run of
pips ahead before relaxing any, as the router's own expansion does.
`qor/regfile_alu.v` and the Apple II wrote the same bitstreams, byte for
byte, and the Apple II's refinement took 3.4 and 2.6 s against 4.0 and 3.7
run beside it.

## A lookahead built from the graph (2026-12-12)

The router's A\* estimate was a flat charge per tile of Manhattan distance:
`ASTAR_WEIGHT` (2.0) a tile for an uncritical search and
`CRITICAL_ASTAR_WEIGHT` (1.0) times slack and the tile delay for a critical
one. On this fabric a tile is not one price. A hex line crosses six rows for
one node of cost, a long line eighteen, and the last hops into a lookup
table's input cost what they cost whatever the distance, so the flat charge
is far over the long lines' cost and blind to which wires near the sink lead
into it. Under the fitted delay model nearly every connection has some
criticality after the first pass, so it is the critical charge that guides
most searches.

**Kept: a table read off the graph, taken where it is more than the flat
charge** (`route::lookahead`, `RouteOptions::lookahead`,
`xray::LOOKAHEAD_WEIGHT`). For each kind of sink the design has, a kind
being the sink's wire name and its tile's type, the sink nearest the die's
centre is a sample. From all the sink-kind nodes of a sample's tile the
graph is walked backwards over the tiles within `RADIUS` (8) of it, and
two Dijkstra searches file, for each wire name and offset to the sample, the
least base cost and the least delay of the rest of the way. A search's
estimate at a node is then `max(flat, slack * base + critical * delay)` read
at the node's name and its offset to its sink, the flat charge alone where
the table has nothing and for a clock's searches. The table is built once
per build (`RouteOptions::lookahead_shared`: the flow's second route reads
the first's), in 0.16 s for `crc32` on the XC7A100T and 0.32 s for the
Apple II, so it is not cached on disk.

Measured on the corpus of "Routing that settles", one build per design on
the seedless placer of `76358ad6` (seeds no longer change a default build),
the same binary with the table and without:

| design | passes before | after | visits before | after | route s before | after | critical ns before | after |
|---|---|---|---|---|---|---|---|---|
| adders | 20 | 26 | 1.6 M | 1.5 M | 1.9 | 2.3 | 2.070 | 2.070 |
| barrel | 47 | 41 | 41.8 M | 31.1 M | 8.4 | 9.5 | 2.280 | 2.290 |
| bram_fifo | 18 | 21 | 9.3 M | 7.2 M | 2.6 | 2.6 | 4.160 | 3.990 |
| carry_counter | 16 | 16 | 0.5 M | 0.3 M | 0.5 | 0.6 | 1.870 | 1.870 |
| counter64 | 38 | 39 | 9.5 M | 5.5 M | 3.4 | 2.8 | 3.330 | 3.330 |
| crc32 | 35 | 34 | 21.6 M | 11.2 M | 6.8 | 6.5 | 1.980 | 1.950 |
| fir8 | 7 | 7 | 0.9 M | 0.8 M | 1.0 | 1.2 | 9.170 | 9.170 |
| fsm | 36 | 36 | 22.5 M | 18.2 M | 5.4 | 6.0 | 2.030 | 2.030 |
| gray_cdc | 13 | 18 | 1.2 M | 0.5 M | 1.7 | 1.8 | 1.409 | 1.409 |
| lutram32 | 31 | 35 | 3.0 M | 2.9 M | 2.3 | 2.5 | 2.000 | 2.010 |
| mul18 | 22 | 22 | 9.6 M | 5.5 M | 2.7 | 2.0 | 2.070 | 2.070 |
| regfile_alu | 36 | 38 | 66.8 M | 39.7 M | 16.6 | 14.0 | 5.530 | 5.540 |
| srl_delay | 34 | 34 | 8.8 M | 7.5 M | 3.1 | 3.4 | 1.660 | 1.660 |
| widemux | 31 | 33 | 26.1 M | 22.1 M | 9.2 | 9.2 | 2.640 | 2.650 |
| apple2 | 26 | 26 | 83.1 M | 45.3 M | 28.4 | 25.3 | 18.140 | 17.990 |
| nes | 23 | 23 | 190.9 M | 124.6 M | 62.0 | 49.8 | 23.060 | 23.180 |
| **all** | **433** | **449** | **497 M** | **324 M** | **155.9** | **139.5** | geomean 3.1945 | 3.1860 |

The visits fell by 35 %, the NES's by a third and the Apple II's by 45 %,
and route time by 11 %; the small designs, whose route is a second or two,
pay the table's build and are no faster. Every build routed at its first
placement. Passes rose by 16 over the corpus, five of them `adders` and five
`gray_cdc`, both designs whose route is two seconds and whose pass count
moved by as much between the radii tried below; the critical paths moved
by a percent either way, `bram_fifo` 4 % earlier, and their geometric mean
is the same within what one build moves it by. Nothing here was measured
under Vivado's timer. Route seconds are wall time on a shared machine.

### What was tried and dropped

The first figures are on the placer of 2026-12-12 morning at seeds 1–3, the
rest on the seedless one; each line compares like with like.

- **The table alone, in place of the flat charge.** At a weight of one
  (the table a lower bound) over the whole corpus at three seeds: 1,346 M
  visits against 1,410 M, 1,419 passes against 1,372, and 634 s of route
  against 484, 101 s of it building a table of radius 24 twice a build. The
  Apple II visited 310 M against 223 M: far from the sink the table is a
  lower bound and the flat charge is not, so the table held its searches
  back less. At two, at seed 1, the searches visited more on every design
  but `fir8` (`srl_delay` 26 M against 8 M); at four, on eight
  designs, 797 M against 198 M and 427 passes against 274. Greed in the
  delay a critical search estimates sends critical connections onto the
  same fast wires, and the negotiation takes longer.
- **A node the table has no figure for, charged as unreachable.** For
  another table's input it is true, and pruning them cut `fsm`'s visits by
  three quarters and `barrel`'s by half. But a table built round one sample
  has holes wherever the sample's neighbourhood had another column or a
  clock row, and the penalty took those wires out: on the same eight
  designs, 708 M visits
  and `widemux`'s passes from 33 to 118. Filling the holes from the cells
  beside them (`lookahead::fill`, kept) brought it to 252 M, but wires of
  tiles the sample never saw — a break row's pieces of a long line, a block
  RAM's of a hex, `INT_FEEDTHRU` — still had none, and the Apple II's first
  pass visited 290 M nodes. A penalty of 3 or 10 cost units instead of ten
  thousand made 245 M and 425 M against 273 M without the table, the Apple
  II worse at both. Dropped: no figure means the flat charge.
- **A kind of sink by its name alone.** A block RAM's pins have the same
  names in a `BRAM_L` and a `BRAM_R`, whose interconnect is on either side,
  and the table built round one said the other's inputs could not be
  reached. Kept: the kind is the name and the tile's type.
- **The table added to the flat charge** rather than the larger of the two,
  radius 12: 156 M visits against 184 M for the larger, but 301 passes
  against 258.
- **A weight of 1.5** on the table under the larger of the two, radius 12:
  249 M visits against 184 M at one.
- **The radius.** Under the larger of the two at a weight of one, on eight
  designs: 24, 184 M visits and 92.6 s of route, 11.6 s of it building;
  12, 184 M and 75.7 s; 8, 176 M and 71.8 s; 6, 236 M; 4, 173 M. 6 against
  4 and 8 is one route's chaos, not a trend; 8 was kept for its critical
  paths (geometric mean 3.444 ns against 3.472 at 4 and 3.468 without).
- **The searches in place.** The first backward searches read each pip and
  the node behind it from the whole graph's tables, twice a sample: a
  second a build on the XC7A100T at radius 24. Gathering the window once
  into small arrays (`lookahead::Window`) halved it, and the radius did the
  rest. Running the samples on threads would have been next; nothing in
  `fpga` uses threads, and at 0.2 s it was not needed.
- **A cache on disk** (`docs/cache.md`): the table depends on the design's
  sink kinds and on the delays of its model and grade, and at a fifth of a
  second a build it would save less than reading it back costs to get right.

**What this would not catch.** The corpus is the XC7A100T and the XC7A35T,
both Artix-7; a Kintex part or the ChipWhisperer-Husky Plus, whose routes
are a thousand seconds, was not built. The table's samples sit near the
die's centre and a design placed in one corner reads offsets from them
through other columns; the hole filling covers the columns it has seen, and
the flat charge the rest.

## The refinement's searches, read off the table (2026-12-12)

The section above left two things open: the refinement (`route::refine`)
still estimated the rest of a search's way at a flat 25 ps a tile, and the
router's first pass took its criticalities from the placer's straight-line
estimate, where the placer now has a curve ("An estimate that bends",
`docs/fpga-placement.md`). Both were measured on that section's corpus, one
build per design on the seedless placer of `603335a4`, every build compared
with one of the same master. A temporary line printed the refinement's
visits and seconds; *visits* below are the PathFinder passes' unless they
say refinement.

**Where the refinement's time went.** On master the refinement took 40.3 s
of 110.5 s of route over the corpus, 18.4 s of the NES's 38.5, and its
searches visited 304 M nodes: as many as all of PathFinder's passes (324
M). A table's input is a dozen ways from many wires, and a search for six
pins settles every node nearer than the slowest of them.

### The table read at each piece's own name: worse

The first version took the larger of the flat charge and the table's delay,
in picoseconds (the table is in cost units, at the scale `Geometry::of`
gave every node's), at a weight of one. The refinement visited 201 M nodes
against 304 M, but the critical paths moved the wrong way: the NES 24.78 ns
against 23.18, `adders` 2.22 against 2.07, `lutram32` 2.22 against 2.01, the
geometric mean 3.2375 against 3.1860. The NES is routed once, so its
difference is the refinement's alone.

Running each search twice, with and without the table, and printing the
ways the flat search found under its bound that the table's did not, found
22 on `adders`, all of one shape:

```text
X98Y86/CLBLM_L_B4 flat 425 la None bound 539:
  X92Y86/EE2BEG1@(92, 86)                rem 260 la 58
  X93Y86/CLBLM_EE2BEG1@(93, 86)          rem 260 la 319
  X94Y88/BRAM_EE2BEG1_2@(94, 88)         rem 260 la None
  X95Y86/INT_INTERFACE_EE2BEG1@(95, 86)  rem 260 la 1174
  X96Y86/EE2A1@(96, 86)                  rem 260 la 58
```

One hex is one piece of metal named anew in every tile it crosses
(`physical_nodes`), and the pieces are joined by free pips both ways, so
the rest of the way is the same from each. But the table files a piece
named after a column the wire passes, `CLBLM_EE2BEG1` or
`INT_INTERFACE_EE2BEG1`, at the offsets the sample's own columns put it;
elsewhere on the die that name at that offset is another column's figure,
here 1,174 ps for a way whose rest was 260. The search reached the piece,
its estimate went over the bound, and the way was given up. The router's
own searches read the same figures, but take them weighed against
congestion and with no bound to give up at.

**Kept: every piece of a wire reads the table at the piece whose name the
backward searches found most often** (`Lookahead::at`,
`Geometry::ahead_at`), the least node of those; for the interconnect's
wires that is the interconnect tile's own piece, which is in every column.
The unit test `every_piece_of_a_wire_reads_the_table_at_the_piece_it_knows_best`
joins a track and an input of a line into one node and reads the input at
the track. Rerun with it, the comparison above found 1 such way on
`adders` and 7 on `lutram32`, each within a few picoseconds of its bound.
It changes the router's searches as well; alone, with the refinement as on
master: 428 passes against 449, 313 M visits against 324 M, the
refinement's 326 M against 304 M, and critical paths at 3.1969 against
3.1860 (`bram_fifo` 4.16 against 3.99, the NES 23.17 against 23.18).

**Kept: the refinement's searches take the larger of the flat charge and
0.8 of the table's delay** (`Timing::refine_lookahead`,
`xray::FITTED_REFINE_LOOKAHEAD`). On the router with the pieces read as
above, the refinement's visits and the critical paths at three weights:

| weight | refinement visits | refinement s | critical ns, geomean | the NES | `crc32` |
|---|---|---|---|---|---|
| none | 326 M | 52.1 | 3.1969 | 23.17 | 1.98 |
| 0.8 | 205 M | 38.4 | 3.2017 | 23.12 | 2.04 |
| 1.0 | 160 M | 30.7 | 3.2076 | 23.31 | 2.06 |

The table at one is still over the rest of the way here and there (it is
built round sixteen samples, and filled from neighbouring offsets where
a sample had another column), and the refinement's bound turns an estimate
over into a way not found. 0.8 kept most of the saving for half the cost
in critical path.

Both together, against master: master's binary and this one, the corpus
built with one and then the other (the refinement's visits from the runs
with the temporary line, which wrote the same bitstreams):

| design | passes before | after | visits before | after | refinement visits before | after | route s before | after | critical ns before | after |
|---|---|---|---|---|---|---|---|---|---|---|
| adders | 26 | 20 | 1.5 M | 0.9 M | 2.1 M | 0.8 M | 2.2 | 2.0 | 2.070 | 2.070 |
| barrel | 41 | 43 | 31.1 M | 27.9 M | 12.8 M | 7.2 M | 7.3 | 7.1 | 2.290 | 2.310 |
| bram_fifo | 21 | 18 | 7.2 M | 6.8 M | 0.9 M | 0.5 M | 2.4 | 2.3 | 3.990 | 4.160 |
| carry_counter | 16 | 16 | 0.3 M | 0.3 M | 0.5 M | 0.3 M | 0.6 | 0.6 | 1.870 | 1.870 |
| counter64 | 39 | 38 | 5.5 M | 5.3 M | 3.8 M | 2.8 M | 2.7 | 2.7 | 3.330 | 3.330 |
| crc32 | 34 | 36 | 11.2 M | 13.6 M | 20.6 M | 9.8 M | 5.2 | 5.1 | 1.950 | 2.040 |
| fir8 | 7 | 7 | 0.8 M | 0.8 M | 0.0 M | 0.0 M | 1.1 | 1.1 | 9.170 | 9.170 |
| fsm | 36 | 36 | 18.2 M | 18.2 M | 3.4 M | 1.9 M | 5.1 | 4.5 | 2.030 | 2.030 |
| gray_cdc | 18 | 13 | 0.5 M | 0.5 M | 0.1 M | 0.1 M | 1.7 | 1.7 | 1.370, 1.450 | 1.370, 1.450 |
| lutram32 | 35 | 31 | 2.9 M | 1.6 M | 1.4 M | 0.8 M | 2.2 | 2.0 | 2.010 | 2.000 |
| mul18 | 22 | 22 | 5.5 M | 5.7 M | 1.0 M | 0.6 M | 1.8 | 1.8 | 2.070 | 2.070 |
| regfile_alu | 38 | 33 | 39.7 M | 37.2 M | 34.4 M | 23.2 M | 13.1 | 11.0 | 5.540 | 5.500 |
| srl_delay | 34 | 34 | 7.5 M | 7.5 M | 0.8 M | 0.4 M | 3.1 | 2.9 | 1.660 | 1.660 |
| widemux | 33 | 33 | 22.1 M | 19.5 M | 21.4 M | 35.2 M | 8.6 | 11.5 | 2.650 | 2.620 |
| apple2 | 26 | 21 | 45.3 M | 41.8 M | 70.0 M | 31.9 M | 23.5 | 16.5 | 17.990 | 18.250 |
| nes | 23 | 26 | 124.6 M | 102.6 M | 131.2 M | 89.8 M | 51.8 | 41.0 | 23.180 | 23.120 |
| **all** | **449** | **427** | **324 M** | **290 M** | **304 M** | **205 M** | **132.5** | **113.8** | geomean 3.1860 | 3.2017 |

The route took 14 % less time, the NES's 21 % and the Apple II's 30 %; the
refinement visited a third fewer nodes and PathFinder a tenth fewer. The
critical paths' geometric mean is 0.5 % later, most of it `bram_fifo`
(4 %) and `crc32` (5 %), both of which route twice, and whose second route
starts from a placement the first route's refinement moved cells for; the
NES, routed once, is 0.06 ns earlier. That is within what one build moves
it by, as the sections above found, but it is later and not earlier, and
nothing here was measured under Vivado's timer. `widemux` visited more in
its refinement because it kept 333 groups where master kept none: a
different route. Every build routed at its first placement, and in every
one each set bit decoded (0 unexplained) and the arcs were exactly the
router's. The binary from the committed source wrote the same bitstreams,
byte for byte, as the measured one with the weight read from the
environment.

### What was tried and dropped

- **The router's first criticalities by the placer's curve.** With
  `Timing::seed_from_placement` reading `place::curved_wire` under
  `xray::place_wire_curve` in place of the line, the refinement as on
  master: 444 passes against 449, 328 M visits against 324 M, 118.3 s of
  route against 110.5, critical paths 3.1925 against 3.1860; the NES took
  31 passes against 23 and 141 M visits against 125 M, and the Apple II
  routed 2 % later. The curve calls a long critical connection faster than
  the line does, so fewer connections start critical, and the first pass
  puts more of them on wires the later passes have to take back. Not kept.
- **Every pin of a used table's class among the table's samples**, so that
  an input no sink of the design names, often a table's `A6`, is a kind of
  its own. On four designs, with the table read at each piece's own name,
  `crc32` routed the same bitstream and `adders`, `lutram32` and
  `regfile_alu` moved by what any change moves them: the pins were kinds
  already, or the fast pin was not what the table had wrong.
- **A weight of one** on the table in the refinement: in the table above.

**What this would not catch.** One build of each design; the 0.5 % in the
critical paths' mean is no more than the builds' spread, and a run of
several seeds of a seeded placement would say whether it is a cost. (That
run is the next section: it is not a cost. The 0.5 % was the seedless
placement's draw; over four placements the two changes together are 0.03 %
earlier.) The choice of piece is the best-known name, which on this fabric is the
interconnect's; on a fabric whose pieces were all named after their columns
it would choose among bad figures as before. The Husky Plus, under the
legacy delay model, runs no refinement and reads the pieces' change only
in its router.

## The refinement's lookahead, over four placements (2026-12-12)

The section above measured one build per design and found the critical
paths' geometric mean 0.5 % later, most of it `bram_fifo` (+4 %) and
`crc32` (+5 %), and could not say whether that was a cost or a draw. It is
a draw. *Measured* here: four placements per design, every one routed
under each configuration by one binary, the corpus that section used (the
13 designs of `testdata/fpga/vivado/qor` and `carry_counter` on the
`xc7a100t-ftg256`, the Apple II and the NES on the Basys 3's
`xc7a35t-cpg236`). The placements are the seedless default's and the
annealed refinement's at seeds 1 to 3 (`--place-refine both --place-seed
N`); the route of one placement is fixed, so each pair of builds differs
only in the router. The two changes were switched apart by temporary
environment reads that are not committed: the refinement's weight
(`Timing::refine_lookahead` at 0 or `xray::FITTED_REFINE_LOOKAHEAD`), and
the piece each wire reads the table at (`Lookahead::at`, or each node's
own name and tile as before `05f0cdb1`). With both off, the seedless
placement's builds reproduced the section above's *before* column
exactly; with both on, its *after* column.

Critical path per design, mean of the four builds (least–most), in ns; a
design with two clocks counts the geometric mean of its two:

| design | neither | pieces only | both (now) | both / neither |
|---|---|---|---|---|
| adders | 2.117 (2.07–2.15) | 2.115 (2.07–2.15) | 2.115 (2.07–2.15) | 0.999 |
| barrel | 2.288 (2.25–2.31) | 2.302 (2.30–2.31) | 2.300 (2.29–2.31) | 1.005 |
| bram_fifo | 3.917 (3.87–3.99) | 3.947 (3.87–4.16) | 3.950 (3.87–4.16) | 1.008 |
| carry_counter | 1.895 (1.87–1.96) | 1.895 (1.87–1.96) | 1.895 (1.87–1.96) | 1.000 |
| counter64 | 3.325 (3.29–3.38) | 3.322 (3.29–3.38) | 3.322 (3.29–3.38) | 0.999 |
| crc32 | 1.965 (1.95–1.97) | 1.975 (1.95–2.00) | 1.992 (1.96–2.04) | 1.014 |
| fir8 | 9.170 (9.17–9.17) | 9.170 (9.17–9.17) | 9.170 (9.17–9.17) | 1.000 |
| fsm | 2.013 (1.98–2.06) | 2.013 (1.98–2.06) | 2.013 (1.98–2.06) | 1.000 |
| gray_cdc | 1.465 (1.41–1.49) | 1.465 (1.41–1.49) | 1.465 (1.41–1.49) | 1.000 |
| lutram32 | 1.952 (1.87–2.04) | 1.950 (1.87–2.04) | 1.950 (1.87–2.04) | 0.999 |
| mul18 | 2.037 (1.94–2.09) | 1.998 (1.95–2.07) | 1.998 (1.95–2.07) | 0.980 |
| regfile_alu | 5.570 (5.54–5.61) | 5.552 (5.51–5.62) | 5.527 (5.43–5.66) | 0.992 |
| srl_delay | 1.675 (1.65–1.70) | 1.675 (1.65–1.70) | 1.675 (1.65–1.70) | 1.000 |
| widemux | 2.570 (2.50–2.65) | 2.567 (2.51–2.62) | 2.575 (2.51–2.62) | 1.002 |
| apple2 | 18.473 (17.99–18.94) | 18.545 (18.25–18.97) | 18.530 (18.25–18.96) | 1.003 |
| nes | 23.172 (22.58–23.55) | 23.023 (22.64–23.17) | 23.023 (22.67–23.17) | 0.994 |
| **geomean** | **3.3563** | **3.3541** | **3.3554** | **0.9997** |

Paired, build against build (64 pairs each):

| comparison | geomean ratio | later / earlier / same | per placement: seedless, seeds 1–3 | std error | route s |
|---|---|---|---|---|---|
| refinement's table, on against off | 1.0004 | 7 / 8 / 49 | 1.0016, 1.0009, 1.0005, 0.9984 | 0.06 % | 466 against 494 |
| pieces read at the best-known name, against own | 0.9993 | 13 / 16 / 35 | 1.0036, 0.9991, 0.9981, 0.9965 | 0.14 % | 494 against 517 |
| both, against neither | 0.9997 | 14 / 16 / 34 | 1.0052, 1.0001, 0.9986, 0.9949 | 0.16 % | 466 against 517 |

**Verdict: noise.** The seedless placement (the first figure in *per
placement*) is the one the section above measured, and on it both changes
together are 0.5 % later, as it found; on the other three placements they
are 0.0, 0.1 and 0.5 % *earlier*. Over all four the mean moves by less
than its own standard error. `bram_fifo`'s 4 % is that one placement
alone (3.99 against 4.16 ns, and that difference is the pieces' change in
the router, not the refinement); at seed 3 it went the other way (3.92
against 3.88). Three in four builds of the refinement's change wrote a
routed estimate the same to the picosecond. The route time, which is wall
clock on a shared machine, came out 10 % less over the 64 builds.

`crc32` is the one design later on more placements than not (1.95, 1.97,
1.97, 1.97 against 2.04, 1.96, 2.00, 1.97 ns), 1.4 % on its mean, 0.03 ns;
`mul18`, `regfile_alu` and the NES moved by as much the other way. Nothing
here says that is more than the draw of four placements.

Every one of the 320 builds of this section (the two ideas below
included) decoded with 0 bits unexplained, and its arcs were
exactly the router's.

### What was tried and dropped

Both measured over the same 64 placements against the committed router
(both changes on):

- **The table for ordering only, the flat charge for the bound.** The
  search queued by the larger of the flat charge and the table, as now,
  but gave a way up only where the flat estimate passed the bound, so an
  estimate over the rest of the way could no longer lose a way the bound
  allows. Geometric mean ratio 1.0002 (11 later, 9 earlier, 44 the same,
  standard error 0.12 %), route time 1 % more. Nothing to recover, and no
  gain.
- **A group that kept nothing searched again without the table.** Ratio
  0.9999 (6 later, 8 earlier, 50 the same), route time 20 % more: it
  spends what the table saved to find nothing.

A third idea, the table only for groups below a criticality, was built
but not run: with no cost to recover there is nothing for it to win back,
and the two above show that the ways the table's bound loses are not the
ones the critical path is made of.

**What this would not catch.** Four placements per design are enough to
show that a 0.5 % move is inside the spread (one build's ratio has a
standard deviation of about 1 %), not to rule out a per-design effect of
a percent or two: `crc32`'s 1.4 % would need many more to call. Every
figure is Reticle's own routed estimate; nothing was measured under
Vivado's timer.

## A pad held before its clock's edge: output delays (2026-12-12)

`set_output_delay` was a warning. Under the fitted delay model no pad is
timed unless a constraint puts it in a clock's domain, and only an input
delay did, so a path from a register to an output pad was in no estimate:
it could take any time and every check of the flow passed. A board with an
XC7A100T and a ULPI PHY is the case that asks for it. The PHY supplies the
60 MHz clock (16.667 ns) and wants what the part drives, `STP` and the
eight data lines, settled 5 ns before each rising edge at its own pins;
the part launches them on that clock, which comes in at a pad and through
a global buffer. From the clock's edge at its pad there are 11.667 ns for
the clock to reach a register, the register to launch, the route to the
pad, and the output buffer.

It is honoured now, from an XDC and from a `.rcf`
(`set_output_delay -clock <clock> [-clock_fall] [-max] <ns> <port>...`).
`docs/timing.md`, "Output delays", is the account of what is read and what
is said of the rest; this is what was built and how it was checked.

### What a held pad is

A pad already ended paths at its buffer's inputs, with a capture of the
output buffer's delay, in whatever domain it was in: none, under the
fitted model. An output delay makes those inputs endpoints of its clock
(`xray::timing::place_timing`), on the edge it names, with a capture of

    the output buffer + the delay + the clock's way in to a register

so that an arrival at the pad's buffer, counted as every arrival is from
the launching register's ideal clock edge, is held to the period by the
same analysis that holds a flip-flop's `D` to it. Nothing downstream is
special to pads: the placement's criticalities, the router's, the routed
estimate, `F0410`, the latest path and the endpoints file have them
because they are endpoints. `-clock_fall` is the clock's falling-edge
domain, which is made for the pad when no register is on that edge, and
the registers on the rising edge reach it across the relation between the
two edges that 2026-12-12's other change added.

What the pad carries *in* is a different pin of the same buffer, and an
output delay says nothing of it. A bidirectional pad's input side stays in
the domain an input delay gave it, or in none
(`PlaceTiming::pin_domain`): otherwise every bus with an output delay
would have had its inputs timed as if they arrived an input buffer's delay
after an ideal edge, which nobody wrote.

**Held near, not only weighed.** The registers that drive a held pad,
directly or through one table, are confined to the sites its budget
reaches, as an input delay's are (`place::confine_to_input_budget`), for
the reason found on the Husky's bus: one connection to a pad is outweighed
in the anneal by a register's many others. A register a region holds
elsewhere is left to the region. The first design this was tried on had
such a register, and holding it to sites it may not take stopped the
placement with "may take none"; the cells held for an *input* are still
held as they were, so that nothing with input delays alone moves.

### The figures, and what they are not

Two of the capture's three parts are single figures a speed grade, both
Vivado 2026.1's and both read off the timing corpus, not off this design:

- **The clock's way in**, `CLOCK_INSERTION`: 4.2, 4.62 and 5.27 ns at
  grades 3, 2 and 1. It is the figure an input delay uses, Vivado's
  clock delay to the registers of `qor/gray_cdc.v`.
  For an input delay it is taken *off* the pad's launch, where too small a
  figure errs late; here it is *added*, and too small a figure errs
  **early**: a clock that enters at a pad far from its buffer reaches its
  registers later than this, and its pads are later than reported. The
  router's own delays along the clock network are not a substitute: on the
  test design they put the global buffer's output 0.68 to 0.70 ns from the
  registers, where Vivado's whole way in is over four, and the pad's road
  to the buffer is not among the clock routes the endpoints file lists.
- **The output buffer**, `OUTPUT_BUFFER`: 3.151, 3.274 and 3.529 ns, the
  corpus's `OBUF`s at `LVCMOS33`, whatever the pad's standard, drive and
  slew.

**What the device data does not have.** Project X-Ray's timing files time
neither the output buffer nor the `OLOGIC` (`LIOB33.sdf` times only
`IBUFDISABLE`), and nothing here asked Vivado for an `OLOGIC` register's
clock to output or for when the clock reaches an IO tile. This flow never
puts a plain register in an `OLOGIC`, so every held path starts in a
slice; an `ODDR` by name is in one, and is timed as a slice flip-flop
with no clock arrival of its own. That is a stand-in and is said as one.

Two clocks the figure does not fit are warned of when a held pad is
behind them: one no global buffer drives (fewer than eight clock pins:
its route through the interconnect is not counted, and the check does not
hold), and a clock manager's output (the feedback takes out some of the
way in, how much is not known here, and the check errs late).

### Hold

Not checked, and said once a file for `-min`. There is no minimum-delay
analysis in this flow. For the PHY above, which asks for no hold after
the edge, the data cannot leave the pad before the clock's way in, a
clock to output, a route and the buffer have all passed, each positive:
that is an argument about a clock that comes straight from a pad, not a
check, and it does not carry to a clock a manager has aligned.

### What was checked

**Against the flow's own reports, never a part and never Vivado's timer
for a pad.**

- `fpga::xray::timing`, `an_output_delay_holds_its_pad_before_its_clocks_edge`:
  a netlist of a clock pad, a global buffer, a register on each edge and
  six pads. The capture is the three parts and no more, under both delay
  models; the later of two delays on one pad stands; `-clock_fall` and a
  falling register to a rising pad are each held to half the period; a
  bidirectional pad's input side and a pad with no delay are where they
  were; a delay against a clock nothing is on, and one naming no pad, are
  each said; a clock no global buffer drives is warned of.
- `fpga::place`, `a_register_driving_a_held_pad_is_confined_to_what_its_budget_reaches`:
  the confinement, its thirds through a table, a pad in a clock's domain
  with no output delay left alone, and a register in a far region left to
  it.
- `fpga::constraints` and `tests/fpga_xdc.rs`: the `.rcf` line and each
  form of the XDC's, kept or spoken of.
- `tests/fpga_xray_output_delay.rs`, on the XC7A100T's real fabric at
  grade 2, every bit decoded and every arc the router's: eleven registers
  on a 20 ns clock, every output given 8 ns. With one register held by a
  pblock in the opposite corner of the die its pad arrives at 12.93 ns of
  12 (4.69 for the clock, 4.97 from the register to the buffer, 3.27 for
  the buffer) and is reported late, the clock is warned of (`F0410`) and
  the five other paths have about 2 ns to spare; free, all six do; with
  no delay no pad is an endpoint. From a `.rcf`, a pad against the falling
  edge has 10 ns less its delay.

**The corpus is unchanged.** The thirteen designs of
`testdata/fpga/vivado/qor`, none of which has an output delay, built
timing-driven on `xc7a100t-ftg256` from their `.rcf` and from their
`.xdc` by the commit before this and by this one: the 26 bitstreams are
byte for byte the same, and so are the 26 logs and the 26 endpoints
files.

**The case that asked for it, as far as a design of this shape goes.** A
stand-in written for the measurement and not committed, with the PHY's
shape (a 16.667 ns clock at a clock-capable pad, `STP` and eight
bidirectional data pads all given 5 ns, twenty-seven registers, one
register enabling all eight tristates), on `xc7a100t-fgg484`:

| Speed grade | The clock's way in | The buffer | Latest register to buffer | Least slack |
|---|---|---|---|---|
| 3 | 4.270 | 3.151 | 2.132 | 2.114 |
| 2 | 4.691 | 3.274 | 2.399 | 1.303 |
| 1 | 5.338 | 3.529 | 2.951 | **−0.151** |

At grade 1 the two fixed figures take 8.87 of the 11.67 ns, and the
latest pad is one of two late: both the enable, which one register
drives to eight pads spread over a bank. The data pads and `STP` have
0.51 to 0.66 ns. The nearest slice to these pads is about ten tiles away, 1.2 ns
of route, and that is the floor of a path this flow can build: Vivado
would put such a register in the pad's `OLOGIC`, with no route at all,
and this flow has no such packing. That is the next thing an interface
like this wants, with a figure for the `OLOGIC`'s clock to output, which
has to be measured first.

**What this would not catch.** Either figure being wrong for a design:
they are one corpus design's clock and the corpus's buffers. A pad whose
clock enters far from its buffer, a standard or a drive other than
`LVCMOS33`'s default, and anything about hold. Nothing here has been
compared with `report_timing` on an output pad, which is the measurement
that would turn the two quoted figures into checked ones.

## The paths between two ends: exceptions naming both (2026-12-13)

The first real use of an output delay met a path it should not have
timed. A board with an XC7A100T and a ULPI PHY that supplies the clock
gates the strobe it drives with the direction signal, sampled in a
falling-edge register: `stp = stp_q & ~dir_f`. The strobe's pad has an
output delay of 5 ns, so the path from `dir_f` through the gate to the
pad was held to the next rising edge less the delay, 8.334 − 5 = 3.334
ns from the clock's edge at its pad, where the clock's way in and the
output buffer alone are 8 ns. One path a port; the clock's estimate read
about two periods because of it, and the pad was listed late whatever
the design's real paths did.

The file can say what that path is: `set_false_path -from [get_cells
dir_f_reg] -to [get_ports stp]`, or `set_multicycle_path 2` between the
same two. Both were read and **not applied**, with a warning that this
timing names a path by one of its ends. The one-ended forms do not say
it: from the register alone takes out everything else it drives, and to
the pad alone takes out `stp_q`'s own path, the one the output delay is
there for.

They are applied now, on the 7-series (`docs/timing.md`, "Exceptions
naming both ends", is the account of the forms). The analysis is still by
blocks. What makes it possible is the device the maximum delays already
used: the paths from a set of starts are a path group of their own. Cells
are classed by which lines' `-from` they are among
(`place::Betweens`), each class's paths are timed apart in every domain
and across every relation, and within a class an exception is a property
of the endpoint. A design with no such line has no class and the groups
it always had.

On a stand-in of the case (eight registers and the gate, a 16.667 ns
clock, grade 2, `tests/fpga_xray_between.rs`):

| Constraints | The pad's checks, required by | Slack | Clock's estimate |
|---|---|---|---|
| the output delay alone | from the rising edge 11.667; from the falling 3.334 | 1.60; **−6.75** | 30.17 ns of 16.667 |
| and `set_false_path -from dir_f -to stp` | from the rising edge 11.667 | 1.60 | 15.07 |
| and `set_multicycle_path 2` between them | 11.667; from the falling edge 20.001 | 1.59; 9.60 | 15.08 |

The false path written from the cell, from its clock pin, and as globs in
a `.rcf` gives the same. A pad-to-pad gate (`stp_q & ~dir` with an input
delay on `dir`) is the same form from a port, and was tried by hand:
15.96 ns against 11.667 without, and timed from `stp_q` alone with.

**The corpus is unchanged**: the thirteen designs of
`testdata/fpga/vivado/qor`, from `.rcf` and `.xdc`, 26 bitstreams, logs
and endpoints files byte for byte those of the commit before.

**What this would not catch**, beyond what `docs/timing.md` lists as not
covered: that the placement is no longer drawn by an excepted path is
argued from every analysis reading the same groups, and from the
confinement near a held pad skipping a false path; no test measures a
placement with and without. Nothing was compared with Vivado's timer.
And whether the gate's path *is* false on a given transceiver is not a
question this flow can answer: `ip/usb/usb_device_ulpi/README.md` §9
says what each line states.
