//! Routing: which pips carry which signal, by negotiated congestion.
//!
//! This is PathFinder (McMurchie and Ebeling, 1995), which is what every
//! open FPGA router since has been a variation of. The idea is that a
//! router which refuses to overuse a wire has to make routing decisions
//! in an arbitrary order and lives with them; a router which *allows*
//! overuse and then makes it progressively more expensive lets every
//! signal bid for the wire it wants, and the ones with an alternative
//! give way.
//!
//! One iteration rips up every signal and routes it again through a maze
//! expansion (A\* over the routing graph, with the distance to the sink
//! as the heuristic). The cost of entering a node is
//!
//! ```text
//! cost(n) = base(n) * (1 + present_factor * overuse(n)) * (1 + history(n))
//! ```
//!
//! where `overuse(n)` counts how many signals beyond its capacity would
//! be on the node, `history(n)` accumulates every iteration in which the
//! node was oversubscribed, and `present_factor` grows each iteration.
//! History is what makes the algorithm converge rather than oscillate: a
//! node that has been fought over stays expensive even once it is free,
//! so the loser looks elsewhere instead of taking it straight back.
//!
//! Iteration stops when no node is oversubscribed. [`RoutingReport`]
//! keeps the overuse of every iteration, so the convergence is visible
//! rather than asserted, and a design that will not converge is reported
//! ([`RouteError::Congested`]) rather than looped on.
//!
//! # What is routed
//!
//! One *signal* is one bit of one net with a driver and at least one
//! sink, as [`Netlist`] presents them. Its source is the graph node the
//! driving pin reaches on the site it was placed on, its sinks are the
//! nodes the reading pins reach. A constant is not a signal: the netlist
//! check ([`super::check_nextpnr_json`]) has already established that
//! every constant is a 0 or a 1, and tying those is the packer's job.
//!
//! A multi-sink signal is routed sink by sink onto a growing tree, with
//! the nodes already in the tree free, which is the usual way of getting
//! a shared trunk out of a shortest-path search.
//!
//! # Determinism
//!
//! Nothing here is random. Signals are routed in netlist order, sinks in
//! pin order, and the priority queue breaks ties by node id, so the same
//! placement always produces the same routing.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::error::Error;
use std::fmt;
use std::sync::{Arc, OnceLock};

use super::arch::{FastMap, NodeId, PipId, RoutingGraph};
use super::place::{Netlist, Placement};

mod lookahead;
pub use lookahead::Lookahead;
mod refine;

/// Why a design could not be routed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteError {
    /// A pin was not placed, so the router has no node to start from.
    Unplaced {
        /// The instance's name.
        instance: String,
    },
    /// A pin of a placed instance reaches no wire, which means the
    /// architecture's bel does not offer that pin role.
    NoNode {
        /// The instance's name.
        instance: String,
        /// The pin role the architecture lacks.
        role: String,
    },
    /// No path exists from a signal's source to one of its sinks, at any
    /// price. This is a fact about the architecture, not about
    /// congestion: rerouting cannot fix it.
    Unroutable {
        /// The signal's name.
        signal: String,
        /// The sink that could not be reached, as `cell.port[bit]`.
        sink: String,
    },
    /// The iteration cap was reached with nodes still oversubscribed.
    Congested {
        /// How many iterations ran.
        iterations: u32,
        /// How many nodes were still oversubscribed.
        overused: usize,
        /// The worst of them by name, most contended first, at most
        /// eight, so a report says *where* the design did not fit.
        worst: Vec<String>,
        /// For those of them that are a wire the cells of one tile have
        /// to agree about — a clock, an enable, a set/reset — what
        /// contends for it and what can be done about it. Empty when the
        /// contention is ordinary interconnect, which is a design that is
        /// simply too dense and not a legality problem.
        ///
        /// This exists because `oversubscribed node X24Y3/LSR1` names a
        /// tile and not a cause, and nobody meeting it for the first time
        /// can tell that a distributed RAM's write enable and a
        /// flip-flop's reset are the same piece of metal.
        contention: Vec<String>,
    },
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RouteError::Unplaced { instance } => {
                write!(f, "`{instance}` is not placed, so its pins have no wire")
            }
            RouteError::NoNode { instance, role } => write!(
                f,
                "the site `{instance}` is on offers no wire for its `{role}` pin"
            ),
            RouteError::Unroutable { signal, sink } => write!(
                f,
                "no path exists from the driver of `{signal}` to `{sink}`: \
                 the architecture has no wire joining them"
            ),
            RouteError::Congested {
                iterations,
                overused,
                worst,
                contention,
            } => {
                write!(
                    f,
                    "routing did not converge: {overused} node(s) are still oversubscribed \
                     after {iterations} iteration(s), worst at {}",
                    worst.join(", ")
                )?;
                for line in contention {
                    write!(f, "\n{line}")?;
                }
                Ok(())
            }
        }
    }
}

impl Error for RouteError {}

/// Knobs for [`route`].
#[derive(Clone, Debug)]
pub struct RouteOptions {
    /// How many rip-up and reroute iterations to allow.
    pub max_iterations: u32,
    /// The present-congestion factor of the first iteration.
    pub present_factor: f64,
    /// What the present-congestion factor is multiplied by each
    /// iteration. Growing it is what forces a decision.
    pub present_growth: f64,
    /// The present-congestion factor of the first iteration only, or
    /// `None` for [`RouteOptions::present_factor`]; when set, the second
    /// iteration starts at `present_factor` and growth runs from there.
    ///
    /// VPR routes its first iteration with no congestion cost at all
    /// (`first_iter_pres_fac`, 0 by default). Charging for it from the
    /// first net makes each later net of that pass pay for wires the
    /// earlier ones took, which the distance estimate knows nothing of,
    /// so its search floods: on the ChipWhisperer-Husky the visits per net
    /// rose tenfold across the pass, to 700 000. With no charge every net
    /// takes its own shortest path and the negotiation starts at the
    /// second pass, where it belongs.
    pub first_pass_present: Option<f64>,
    /// Confine a signal kept off [`RouteOptions::network`] to the box
    /// around its terminals widened by this many tiles, from the second
    /// iteration on, or `None` for no box. A search that finds nothing
    /// inside it is made again without, and that signal is not boxed
    /// again: a pin whose wires lie outside the box its tile draws — a
    /// 7-series MMCM's, whose site is one tile and whose interconnect is
    /// fifty rows of it — would otherwise pay for a failed search every
    /// pass. The first pass is not boxed because it is the cheap one, and
    /// on the Husky boxing it made it five times slower.
    ///
    /// This is VPR's bounding box (`bb_factor`, 3 by default). Without one
    /// a search on a congested pass is free to flood the die, and on the
    /// ChipWhisperer-Husky the second pass did: congestion made every
    /// wire dearer than the distance estimate says, so the estimate held
    /// nothing back.
    pub bounding_margin: Option<u32>,
    /// How much one iteration of overuse adds to a node's history cost.
    pub history_factor: f64,
    /// The cost the distance heuristic charges per tile of Manhattan
    /// distance still to cover.
    ///
    /// It must not exceed what a tile of travel really costs, or the
    /// search stops at the first path it finds instead of the cheapest
    /// one, which is exactly what a congestion-negotiating router must
    /// not do. On a fabric whose span-4 lines cross four tiles for one
    /// node, a tile costs about a quarter of a node, so the default is
    /// a little below that. Raising it makes the search faster and the
    /// routes worse; zero turns it into Dijkstra.
    ///
    /// The charge is scaled per node by [`RouteOptions::node_base`], for
    /// exactly the reason in the paragraph above: a node whose class costs a
    /// twentieth of an ordinary wire cannot be charged a whole tile of
    /// distance for standing on it.
    pub astar_weight: f64,
    /// What a search's estimate of the rest of its way read off a lookahead
    /// built from the graph ([`Lookahead`]) is weighed by, or zero for no
    /// lookahead.
    ///
    /// With one, a search's estimate at a node the table has is the larger
    /// of the distance charge ([`RouteOptions::astar_weight`]) and the
    /// table's figure times this. The table is built from the router's own
    /// sinks and serves a signal kept off [`RouteOptions::network`]; a
    /// clock's searches and a node the table has nothing for are estimated by
    /// distance alone. At one the table's figure is under what the rest of
    /// the way costs wherever the samples it was built from stand for the
    /// sink; above one it is greedier.
    pub lookahead: f64,
    /// Where the lookahead ([`RouteOptions::lookahead`]) is kept between
    /// routes, or `None` to build it for each. The first route given one
    /// builds the table into it and every later route reads that, which is
    /// what a flow that routes one design twice wants: the table depends on
    /// the fabric and on the kinds of sink the design has, and a second
    /// placement of the same cells has the same kinds.
    pub lookahead_shared: Option<Arc<OnceLock<Arc<Lookahead>>>>,
    /// The base cost of entering each node, by node id, or empty for "one
    /// for every node".
    ///
    /// This is the `base(n)` of the cost formula in this module's header,
    /// which was 1 everywhere until a family turned up whose clock network
    /// a signal has to be *steered* onto rather than merely allowed to
    /// reach. On a Lattice ECP5 a flip-flop's clock mux takes sixteen
    /// global branch wires **and** seven ordinary interconnect wires, so the
    /// shortest path from a pad to a clock pin goes through general routing
    /// — seven hops against about eighteen — and a router with no
    /// preference builds a clock tree out of data wires. It works and it is
    /// the wrong answer: the skew across a dozen sinks is nobody's model.
    ///
    /// Making the network cheap is **a preference and not a permission**.
    /// Capacity is still one signal per node, so nothing here can put two
    /// signals on one wire, and a cheap wire a signal has no reason to
    /// enter is not entered: `super::trellis`' network is a one-way funnel
    /// whose only exits are flip-flop control pins, so the only signal that
    /// can traverse it is one that clocks or resets something.
    ///
    /// A base below one makes the distance heuristic inadmissible, so the
    /// search may return a path that is not the cheapest. That costs
    /// optimality and not correctness, and it errs towards the network,
    /// which is the direction the caller asked for.
    pub node_base: Vec<f32>,
    /// Nodes only some signals may enter, by node id, or empty for "none":
    /// a node marked `true` is closed to every signal
    /// [`RouteOptions::network_signals`] does not allow.
    ///
    /// This exists because a cheap class of wire is only sound when nothing
    /// but the signals it is meant for can reach it. On an ECP5 the clock
    /// network is a one-way funnel, so [`RouteOptions::node_base`] alone is
    /// enough. A 7-series clock network is **not**: the clock row takes
    /// interconnect inputs and a break tile joins general routing onto the
    /// vertical tracks, so making it cheap drew data signals onto it — a
    /// flip-flop's output rode 1322 pips of global clock wire, and took the
    /// ground fans a block RAM's write enable needed.
    pub network: Vec<bool>,
    /// Nodes no signal may enter at all, the network's included, by node
    /// id, or empty for none.
    ///
    /// These are the wires a constant will hold after routing: on a 7-series
    /// part, every wire behind a block RAM input that Vivado ties, which a
    /// signal walked through would reach the pin with no switch in its way.
    /// They were closed before as [`RouteOptions::network`] nodes with a
    /// [`RouteOptions::node_base`] of a million, and **that base is what cost
    /// the ChipWhisperer-Husky Plus its route, not the wires**: the base is
    /// also what the router averages (`delay_scale`) to turn a delay into a
    /// cost, and 9,914 timed nodes at a million made every delay 5,000 times
    /// dearer against congestion than the fabric's own wires say, so the
    /// router negotiated for time alone. A node closed here is left out of
    /// that average and costs nothing to keep shut.
    /// `docs/fpga-vivado-parity.md` has the measurements.
    pub closed: Vec<bool>,
    /// The signals allowed onto [`RouteOptions::network`], by signal index,
    /// or empty for "every signal".
    pub network_signals: Vec<bool>,
    /// Nodes a signal allowed onto [`RouteOptions::network`] may enter
    /// through a programmable pip only from a node of the network, by node
    /// id, or empty for none: the interconnect wire in front of a clock
    /// pin.
    ///
    /// The network is a preference (`node_base`), and a preference loses to
    /// congestion. On the ChipWhisperer-Husky, the first route to converge
    /// brought 99 flip-flops' clocks in off general interconnect a hop
    /// before the pin, which `xray::XrayFabric::clock_network_use` refuses
    /// because it is skew no model accounts for. A signal the network bars
    /// is not held to this: a clock no global buffer drives has no network
    /// to come from.
    pub network_entry: Vec<bool>,
    /// Sinks, by netlist pin index, that a signal allowed onto
    /// [`RouteOptions::network`] must reach over the network alone, or
    /// empty for none: once a path to one leaves the network it takes only
    /// joins, the pieces of the wire it is on, and no programmable pip out
    /// of a wire that is not the network's (the source's own excepted).
    ///
    /// [`RouteOptions::network_entry`] only bars the wire in front of a
    /// clock pin from general interconnect. A path could still leave the
    /// network earlier and come back onto it: on the Husky Plus the ADC
    /// clock left a leaf clock for a fan wire, climbed twenty-five tiles of
    /// general bounces to a clock region whose row it had not enabled,
    /// and re-entered the network there through the row's interconnect
    /// input, reaching its flip-flop 16 ns after its buffer where the rest
    /// were clocked at under 2. Every check of the route's last pip passed,
    /// and the part did not capture.
    pub network_pins: Vec<bool>,
    /// Pins a signal reaches before its others, by index into
    /// [`Netlist::pins`], or empty for none; among themselves, and among
    /// the rest, the order is as it would have been.
    ///
    /// A sink's search starts from the whole tree built so far, which is
    /// what makes it a tree. But a clock-capable pad has a road of its own
    /// to a global buffer that general routing does not join, and once the
    /// pad's signal has gone some way over general routing to a data sink,
    /// reaching the buffer from there is shorter than taking the road from
    /// the pad. On the ChipWhisperer-Husky Plus the bus clock is also read
    /// as data (a debug bus), and its buffer and the six other buffers it
    /// feeds all joined a data branch: 4.9 ns of general routing, 261 pips,
    /// in front of the clock of the whole register interface. A pin named
    /// here is routed while the tree is still only the pad.
    pub first: Vec<bool>,
    /// After the first iteration, reroute only the signals whose route
    /// shares a node, and leave the rest where they are.
    ///
    /// Off by default, which is PathFinder as published: every signal is
    /// ripped up and rerouted every iteration. That is what every family
    /// here was measured with, so turning it on changes their routes. On
    /// an UltraScale+ region of 1.3 million nodes a pass over 9 416
    /// signals takes about a minute, and most of them were never in
    /// contention; this is the usual remedy, and the congested signals
    /// still see the history and present costs every other node has
    /// accumulated.
    pub reroute_congested_only: bool,
    /// With [`RouteOptions::reroute_congested_only`], a signal rerouted
    /// for congestion alone keeps every sink whose branch from the source
    /// is clear, and only the sinks whose branches cross an overused node
    /// are routed again, from the tree that is left. Off, the signal is
    /// ripped up whole, as PathFinder has it. A net of hundreds of sinks
    /// one of whose branches shares a wire was searched for again sink by
    /// sink: on the ChipWhisperer-Husky Plus a late pass rerouted 664
    /// signals and visited 1.8 billion nodes. A signal rerouted because it
    /// is critical is still ripped up whole, so that its tree can change
    /// shape.
    pub incremental: bool,
    /// Classes of interchangeable sink nodes, by node id, or empty for
    /// none: a sink on a node of class `c` (anything but `u32::MAX`) may
    /// end instead on any other node of class `c` that no signal holds, and
    /// [`Route::moved`] says where it did.
    ///
    /// This is a lookup table's inputs. The six of a 7-series slice's table
    /// are one function of whichever wires reach them, so the truth table
    /// can follow the wires rather than the wires the truth table; and each
    /// input's own multiplexer reaches only some of the tile's wires, so a
    /// router held to the pin the mapper named has to bounce through a
    /// bypass or fan wire to get there. Vivado permutes them as it routes.
    /// The caller decides what is interchangeable — inputs the function
    /// does not read, or that are tied to a constant it does, are not —
    /// and rewrites the truth table afterwards.
    pub equivalent: Vec<u32>,
    /// What makes the router timing-driven, or `None` for a router that
    /// minimises wire alone; see [`Timing`].
    pub timing: Option<Timing>,
    /// A routing to start from, or `None` to route every signal afresh.
    ///
    /// Each signal whose route there still joins its source to every one of
    /// its sinks — a sink moved to another input of its class
    /// ([`Route::moved`]) only if that input is still in its pin's class —
    /// is kept: it is not routed in the first pass, and not ripped up in any
    /// pass for being critical, only for sharing a node. The rest are routed
    /// as ever. A placement a few cells of which moved after it was routed
    /// is routed again so without the rest of the routing changing under it
    /// (`place::refine_bels`).
    pub start: Option<Routing>,
    /// The most a search that is not critical pays for a node another
    /// signal holds, as a present factor, while the route is still far
    /// from legal: until a pass ends with fewer than
    /// [`RouteOptions::uncritical_cap_until`] nodes overused. From then on
    /// it grows by [`RouteOptions::present_growth`] a pass, as the charge
    /// itself does. A stalled overuse lifts it outright, as it lifts
    /// [`Timing::present_cap`]. Infinity, the default, is no cap.
    ///
    /// In the middle passes of a congested design, a held wire costs an
    /// uncritical search more than every free node near it, so it visits
    /// all of those before taking the one it has to cross. On the
    /// ChipWhisperer-Husky Plus a pass's single searches visited up to 9.4
    /// million nodes, and passes 15 to 26 were most of the route. Capped,
    /// those searches cross sooner and the negotiation still settles.
    ///
    /// The cap has to go before the end. Kept to the last pass, it left
    /// three placements of five with two or three nodes overused after a
    /// hundred passes, the last signals having too little reason to leave
    /// a shared wire. And it has to go gradually: lifted at once, it took
    /// the charge from 10 to about 120 in one step, and the next pass's
    /// searches visited five times the nodes. `docs/fpga-xray.md` has the
    /// measurements.
    pub uncritical_present_cap: f64,
    /// The overuse below which [`RouteOptions::uncritical_present_cap`]
    /// starts to grow; zero leaves it to the stall alone.
    pub uncritical_cap_until: usize,
    /// After this many queue pops on a data connection kept off the
    /// clock network, try joining the forward search from the sink.
    /// The reverse search is bounded and leaves the forward queue intact
    /// if no join is found. Zero disables it.
    pub reverse_after: u64,
    /// Called with each iteration as it finishes, or `None`. The router
    /// writes nothing itself; this is how a caller that does — the
    /// command line's `--timing` — shows a route of many minutes moving
    /// rather than only its summary at the end.
    pub on_iteration: Option<fn(&Iteration)>,
}

/// What the branches leaving a node load a connection through it with, in
/// [`Timing::node_delay`]'s unit: nothing for one branch, [`BranchLoad::first`]
/// for the second and [`BranchLoad::more`] for each after it. A timer that
/// sees the whole tree charges it (`xray::delay::branch_load`); a sum of the
/// nodes' own delays does not see it. [`BranchLoad::NONE`] charges nothing,
/// as `--delay-model legacy` does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BranchLoad {
    /// What the second branch leaving a node adds.
    pub first: u32,
    /// What each branch after the second adds.
    pub more: u32,
}

impl BranchLoad {
    /// No charge at all.
    pub const NONE: BranchLoad = BranchLoad { first: 0, more: 0 };

    /// What a node `branches` pips leave adds to each connection through it.
    #[must_use]
    pub fn charge(self, branches: u64) -> u64 {
        if branches < 2 {
            0
        } else {
            u64::from(self.first) + (branches - 2) * u64::from(self.more)
        }
    }
}

/// What the router needs to weigh delay against congestion.
///
/// This is the criticality of VPR's timing-driven router (Betz, Rose and
/// Marquardt, 1999) on top of PathFinder. After each pass a static timing
/// analysis over the routed netlist gives every connection a slack, and
/// its criticality is `1 - slack / longest path`: one on the longest path,
/// falling towards zero the more slack it has. On the next pass a
/// connection pays for each node it enters
///
/// ```text
/// criticality * delay(n) + (1 - criticality) * cost(n)
/// ```
///
/// with `cost(n)` the congestion cost of this module's header, so a
/// critical connection takes the fast path and a slack one the
/// uncongested one. Its start counts too: a sink joining the tree at a
/// node far from the source inherits the delay to that node.
///
/// **The delays are a model, not a measurement.** They are numbers the
/// caller chose for each node and for a lookup table, in units only the
/// ratio of which matters; the analysis is as good as they are, and what
/// it reports ([`Iteration::critical`]) is in the same units.
#[derive(Clone, Debug)]
pub struct Timing {
    /// Each node's delay, by node id, in the caller's unit. A node not
    /// listed costs nothing.
    pub node_delay: Vec<u32>,
    /// The delay through an instance [`Timing::combinational`] marks, input
    /// to output, in the same unit.
    pub cell_delay: u32,
    /// The instances whose outputs follow their inputs within a cycle, by
    /// instance index; every other instance starts and ends paths. Every
    /// input of a combinational instance is taken to reach every output,
    /// which is what a lookup table does.
    pub combinational: Vec<bool>,
    /// Pin roles that are not data, and that the analysis leaves out: a
    /// flip-flop's clock pin ends no path, and the clock network's delay
    /// is skew, which this does not model.
    pub clock_roles: Vec<String>,
    /// The highest criticality any connection is given, below one so that
    /// congestion still costs a critical connection something.
    pub max_criticality: f64,
    /// Once a pass ends with nothing overused, how many passes more
    /// reroute the critical signals as the first [`Timing::passes`] do —
    /// each followed by as many passes as congestion then needs — before
    /// the route is done. After the first passes a signal is rerouted only
    /// when it is congested, with the criticality of the pass before, so a
    /// connection that had slack then may be rerouted the long way and,
    /// its signal never congested again, stay so: on the
    /// ChipWhisperer-Husky Plus the write data's broadcast to every
    /// register ended at 29 ns to a register 60 tiles away. Zero routes
    /// as before.
    pub cleanups: u32,
    /// What a tile of distance still to go is reckoned to delay, in
    /// [`Timing::node_delay`]'s unit, for the search's estimate of the
    /// rest of a critical connection's journey; zero estimates from the
    /// delay of the node the search stands on, as this did before it had
    /// the choice. On a fabric whose wires are pieces joined by bit-less
    /// pips that cost nothing, a node's own delay is mostly zero, the
    /// estimate with it, and the search for a critical connection spreads
    /// over the die: on the ChipWhisperer-Husky Plus its sixteenth pass
    /// visited 1.9 billion nodes and took 700 s. VPR keeps a table of
    /// delay against distance for the same reason; one number a tile is
    /// the least of that.
    pub tile_delay: u32,
    /// The power each connection's criticality is raised to before it
    /// weighs delay against congestion: VPR's criticality exponent (8 by
    /// default there). At one, a connection a tenth short of the longest
    /// path weighs delay nine times over congestion; at eight, a little
    /// over twice — so the few connections that are really critical take
    /// the fast way, and the many that are merely late do not crowd the
    /// fabric doing it. [`Timing::reroute_above`] is against the raised
    /// value too.
    pub exponent: i32,
    /// How many passes to make at least, so that the analysis of one pass
    /// steers another: a design that routes cleanly at the first pass
    /// would otherwise never see its timing.
    pub passes: u32,
    /// After the first pass and up to [`Timing::passes`], reroute also
    /// every signal one of whose connections is at least this critical,
    /// even when [`RouteOptions::reroute_congested_only`] would leave it.
    /// Not after: a signal is ripped up whole, sinks and all, and on the
    /// ChipWhisperer-Husky Plus the critical ones include reset nets of
    /// hundreds of sinks, which rerouted every pass made the twentieth
    /// visit 1.5 billion nodes and take 400 s where congestion alone had
    /// a pass visit under a hundred million. From then on a critical
    /// signal is rerouted when it is congested, and still weighs delay
    /// when it is.
    pub reroute_above: f64,
    /// The placer's own model of the paths, when the caller has one: then
    /// each pass is analysed as [`place::path_criticality`] analyses a
    /// placement — per clock domain, against each domain's period, with
    /// its launches, captures, input delays and exceptions — from each
    /// connection's routed delay, and [`Timing::node_delay`] is in
    /// picoseconds. [`Timing::cell_delay`], [`Timing::combinational`] and
    /// [`Timing::clock_roles`] are not used then: the model has its own.
    /// Without it, every path is in one domain and measured against the
    /// longest, which on a design of several clocks lets the slowest
    /// clock's long paths make a fast clock's look slack.
    ///
    /// [`place::path_criticality`]: crate::fpga::place::path_criticality
    pub paths: Option<crate::fpga::place::PlaceTiming>,
    /// The most a critical connection's search is charged for congestion:
    /// the present factor it weighs another signal's wire at is the
    /// pass's, or this, whichever is less. Infinite charges every search
    /// alike.
    ///
    /// The charge grows every pass, and by the last ones a wire another
    /// signal holds costs a critical connection, for all that it weighs
    /// congestion at a hundredth, more than a long way round on wires
    /// nobody holds. So a critical connection rerouted late winds through
    /// what is left: on the ChipWhisperer-Husky Plus the latest `clk_usb`
    /// path was one connection of 82 tiles over 100 wires and 16.7 ns,
    /// going east and north on its way west and south, where a search for
    /// delay alone found 2.7 ns. Capped, it takes the wire, the signal
    /// that held it is the one rerouted, and negotiation goes on as it
    /// does for any overuse — the cap is what VPR's `max_pres_fac` does
    /// for every connection.
    ///
    /// Two critical connections that want one wire would each take it
    /// from the other for ever, the history charge growing too slowly
    /// against a gap in delay of nanoseconds: the Husky Plus with its
    /// deeper FIFOs ended a hundred passes with one node overused. So the
    /// cap is lifted once ten passes in a row have left nodes
    /// overused and not brought the overuse below its least so far, and the
    /// passes after are as they were without it.
    pub present_cap: f64,
    /// How many passes in a row a node may end overused before a critical
    /// connection pays the uncapped charge for it, whatever
    /// [`Timing::present_cap`] says of every other node.
    ///
    /// The stall that lifts the cap watches the overuse as a whole, so
    /// anything else still settling keeps it away. On the ChipWhisperer-Husky
    /// Plus, the overuse fell by one node every few passes to the hundredth,
    /// each low resetting the count, while two bits of a counter held one
    /// `FAN_ALT5` for 84 passes, each taking it from the other, against a
    /// way round that cost 1.4 % more.
    pub present_cap_run: u32,
    /// The most nodes a critical connection's search takes before it gives
    /// up and is made again as an uncritical one: see
    /// [`CRITICAL_SEARCH_BUDGET`], the default.
    pub search_budget: u64,
    /// What the branches leaving each node on a connection's way add to its
    /// delay ([`BranchLoad`]): the load of the other branches, which
    /// Vivado's timer charges (`xray::delay::branch_load`) and
    /// [`connection_delays`] with it. [`BranchLoad::NONE`] charges none, as
    /// every pass's analysis did before it had the choice and as
    /// `--delay-model legacy` still does.
    pub branch: BranchLoad,
    /// The criticality from which a search may end on an input of its
    /// class ([`RouteOptions::equivalent`]) that another signal holds, so
    /// that a critical connection takes a lookup table's fast input from a
    /// slack one and the negotiation moves the other; above one, never, and
    /// a search ends only on a free input or its own.
    ///
    /// A held input is claimed only from connections less critical than the
    /// search, and a search's own pin is no exception when a connection at
    /// least as critical holds it: it is ended on only when no other input
    /// can be. Otherwise two connections at the criticality cap traded one
    /// input pass after pass, the one on its own pin and the one that
    /// claimed it, until the history charge outgrew the delay between the
    /// pins: `qor/bram_fifo.v`'s first route took 50 passes and abandoned its
    /// clean-up for it (`docs/fpga-xray.md`, "Routing that settles").
    pub claim_inputs: f64,
    /// The distance charge a search with any criticality weighs its estimate
    /// by, in place of [`RouteOptions::astar_weight`]; zero takes that.
    pub critical_astar: f64,
    /// Whether the first pass starts from the placement's estimate of each
    /// connection's criticality ([`place::estimated_wire`]) rather than from
    /// none, and routes the signals most critical by it first, so that the
    /// first signals routed are the ones a lookup table's fast inputs and the
    /// short ways matter to. Only with [`Timing::paths`].
    ///
    /// [`place::estimated_wire`]: crate::fpga::place::estimated_wire
    pub seed_from_placement: bool,
    /// What a unit of delay costs against a node of congestion, as a multiple
    /// of what the fabric's own wires make it, or zero for the scale as it
    /// was. The scale (`delay_scale`) is the mean base cost of the timed nodes over
    /// their mean delay, which counts a node closed by a base of
    /// [`TIE_BASE`] or more at that base. Above zero such nodes are left out,
    /// so that the balance between delay and congestion is the fabric's and
    /// not a count of a design's tied wires, and the scale is multiplied by
    /// this.
    pub delay_weight: f64,
    /// Whether a connection's criticality, once a pass has given it one, is
    /// never lowered by a later pass: each pass's analysis is the larger of
    /// what it finds and what the passes before found.
    ///
    /// The latest path moves as connections are rerouted, and a connection
    /// off it for a pass is rerouted for congestion as if it had slack: on
    /// `crc32` one went from 0.41 ns to 1.04 ns at a criticality of 0.22, was
    /// 0.70 critical at the next pass, and was on the latest path when the
    /// route ended. Kept, it is weighed as the critical connection
    /// it was.
    pub keep_criticality: bool,
    /// How many rounds of refinement a legal route ends with, or zero for
    /// none: each lookup table one of whose inputs is at least
    /// [`Timing::refine_above`] critical has its inputs given the table's
    /// pins again, the latest the fastest, over wires no signal holds, and
    /// every other sink that critical its branch again for delay alone. A
    /// round that makes any domain's latest path later is put back unless
    /// it reduces the worst period violation. Only with [`Timing::paths`].
    /// See `route::refine`.
    pub refine_rounds: u32,
    /// The criticality, before [`Timing::exponent`], from which a sink is
    /// refined: see [`Timing::refine_rounds`].
    pub refine_above: f64,
    /// What the refinement's searches weigh the route's lookahead
    /// ([`RouteOptions::lookahead`]) by, or zero for none. A search's estimate
    /// of the rest of its way is then the larger of its flat charge a tile and
    /// this times the delay the table reads, in picoseconds; without a
    /// lookahead it is the flat charge. See `route::refine`.
    pub refine_lookahead: f64,
    /// Whether each pass's analysis, the first pass's seed and the
    /// refinement weigh a connection against its path group's longest path
    /// whether or not the period is met, rather than against the period or
    /// the longest, whichever is longer. Only with [`Timing::paths`]. See
    /// [`place::path_slack_against`].
    ///
    /// [`place::path_slack_against`]: crate::fpga::place::path_slack_against
    pub against_longest: bool,
}

/// The worst fraction of a clock period used by any late path. A domain
/// that meets its period contributes one, as does an unconstrained design.
fn worst_period_ratio(periods_ns: &[f64], longest_ps: &[u64]) -> f64 {
    periods_ns
        .iter()
        .zip(longest_ps)
        .filter(|(period, _)| **period > 0.0)
        .map(|(period, path)| *path as f64 / (period * 1000.0))
        .fold(1.0, f64::max)
}

/// Choose between complete legal routes, with each clock's period in
/// nanoseconds and its longest path in picoseconds. Prefer the route
/// closest to meeting all periods. Otherwise use the geometric mean of
/// the delay ratios over the domains timed in both routes.
#[must_use]
pub fn prefer_route(periods_ns: &[f64], candidate_ps: &[u64], current_ps: &[u64]) -> bool {
    let candidate = worst_period_ratio(periods_ns, candidate_ps);
    let current = worst_period_ratio(periods_ns, current_ps);
    match candidate.total_cmp(&current) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => {
            candidate_ps
                .iter()
                .zip(current_ps)
                .filter(|(a, b)| **a > 0 && **b > 0)
                .map(|(a, b)| (*a as f64 / *b as f64).ln())
                .sum::<f64>()
                < 0.0
        }
    }
}

impl Timing {
    /// Timing for `netlist` with every node delaying by `node_delay`,
    /// `lut` and `carry` instances combinational and `clk` pins left out.
    pub fn for_netlist(netlist: &Netlist, node_delay: Vec<u32>, cell_delay: u32) -> Timing {
        Timing {
            node_delay,
            cell_delay,
            combinational: netlist
                .instances
                .iter()
                .map(|i| matches!(i.kind.as_str(), "lut" | "carry"))
                .collect(),
            clock_roles: vec!["clk".to_owned()],
            max_criticality: 0.99,
            cleanups: 0,
            tile_delay: 0,
            exponent: 1,
            passes: 4,
            reroute_above: 0.9,
            paths: None,
            present_cap: f64::INFINITY,
            present_cap_run: u32::MAX,
            search_budget: CRITICAL_SEARCH_BUDGET,
            branch: BranchLoad::NONE,
            claim_inputs: f64::INFINITY,
            critical_astar: 0.0,
            seed_from_placement: false,
            delay_weight: 0.0,
            keep_criticality: false,
            refine_rounds: 0,
            refine_above: 1.0,
            refine_lookahead: 0.0,
            against_longest: false,
        }
    }
}

impl Default for RouteOptions {
    fn default() -> Self {
        RouteOptions {
            max_iterations: 40,
            present_factor: 0.5,
            present_growth: 1.8,
            first_pass_present: None,
            bounding_margin: None,
            history_factor: 1.0,
            astar_weight: 0.3,
            lookahead: 0.0,
            lookahead_shared: None,
            node_base: Vec::new(),
            network: Vec::new(),
            closed: Vec::new(),
            network_signals: Vec::new(),
            network_entry: Vec::new(),
            network_pins: Vec::new(),
            first: Vec::new(),
            reroute_congested_only: false,
            incremental: false,
            equivalent: Vec::new(),
            timing: None,
            start: None,
            uncritical_present_cap: f64::INFINITY,
            uncritical_cap_until: 0,
            reverse_after: 0,
            on_iteration: None,
        }
    }
}

/// One signal's route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    /// The signal, as an index into [`Netlist::signals`].
    pub signal: usize,
    /// The node its driver reaches.
    pub source: NodeId,
    /// The pips it uses, in the order they were taken.
    pub pips: Vec<PipId>,
    /// Every node it occupies, including the source, sorted.
    pub nodes: Vec<NodeId>,
    /// The sinks that ended on a node [`RouteOptions::equivalent`] puts in
    /// their own pin's class rather than on that pin's, as `(the pin, as an
    /// index into [`Netlist::pins`], the node it ended on)`. Empty when
    /// the caller gave no classes.
    pub moved: Vec<(usize, NodeId)>,
}

/// Every signal's route.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Routing {
    /// One entry per signal of the netlist; `None` for a signal with no
    /// driver or no sink.
    routes: Vec<Option<Route>>,
}

impl Routing {
    /// An empty routing for a netlist with `signals` signals.
    pub fn new(signals: usize) -> Self {
        Routing {
            routes: vec![None; signals],
        }
    }

    /// The route of one signal.
    pub fn route(&self, signal: usize) -> Option<&Route> {
        self.routes.get(signal).and_then(Option::as_ref)
    }

    /// The pips one signal uses; empty when it was not routed.
    pub fn pips(&self, signal: usize) -> &[PipId] {
        self.route(signal).map_or(&[][..], |r| r.pips.as_slice())
    }

    /// Every route, in signal order.
    pub fn routes(&self) -> impl Iterator<Item = &Route> {
        self.routes.iter().flatten()
    }

    /// How many signals were routed.
    pub fn routed(&self) -> usize {
        self.routes.iter().flatten().count()
    }

    /// How many pips the whole routing uses.
    pub fn pip_count(&self) -> usize {
        self.routes.iter().flatten().map(|r| r.pips.len()).sum()
    }

    /// The routing as `signal: wire -> wire` lines, sorted by signal
    /// name, for reports and golden files.
    pub fn to_text(&self, netlist: &Netlist, graph: &RoutingGraph) -> String {
        let mut lines: Vec<String> = Vec::new();
        for route in self.routes() {
            let mut out = format!(
                "{} ({} pips)\n",
                netlist.signals[route.signal].name,
                route.pips.len()
            );
            for pip in &route.pips {
                let pip = graph.pip(*pip);
                out.push_str(&format!(
                    "  {} -> {}\n",
                    graph.wire(pip.from).full_name(),
                    graph.wire(pip.to).full_name()
                ));
            }
            lines.push(out);
        }
        lines.sort();
        lines.concat()
    }

    /// Physical nodes that carry more than one signal, one line each.
    ///
    /// The router keeps capacity per physical node (see
    /// [`physical_nodes`]), so this is empty for any routing it returns;
    /// it is here so that a writer can refuse what it is about to write
    /// rather than trust that, and because the defect it catches -- two
    /// signals on the two ends of one long line -- passes every per-route
    /// check there is.
    #[must_use]
    pub fn shorts(&self, netlist: &Netlist, graph: &RoutingGraph) -> Vec<String> {
        let group = physical_nodes(graph);
        let mut owner: HashMap<NodeId, usize> = HashMap::new();
        let mut out = Vec::new();
        for route in self.routes() {
            let mut roots: Vec<NodeId> = route.nodes.iter().map(|n| group[*n as usize]).collect();
            roots.sort_unstable();
            roots.dedup();
            for root in roots {
                match owner.get(&root) {
                    Some(other) if *other != route.signal => out.push(format!(
                        "`{}` and `{}` share {}",
                        netlist.signals[*other].name,
                        netlist.signals[route.signal].name,
                        graph.wire(root).full_name()
                    )),
                    Some(_) => {}
                    None => {
                        owner.insert(root, route.signal);
                    }
                }
            }
        }
        out
    }

    /// Checks that the routing really connects every sink to its driver.
    ///
    /// This is the property that matters, and it is checked the hard way:
    /// each sink node is walked *backwards* through the pips the signal
    /// was given until the source is reached, so a route that happens to
    /// occupy the right nodes without joining them is caught. Every
    /// failure is returned as a sentence; an empty result means the
    /// routing implements the netlist.
    pub fn verify(
        &self,
        netlist: &Netlist,
        graph: &RoutingGraph,
        placement: &Placement,
    ) -> Vec<String> {
        let mut problems = Vec::new();
        let group = physical_nodes(graph);
        for signal in netlist.routable() {
            let name = &netlist.signals[signal].name;
            let Some(route) = self.route(signal) else {
                problems.push(format!("`{name}` has a driver and sinks but no route"));
                continue;
            };
            // One piece of metal, one driver. The checks below are per graph
            // node, and a 7-series long line is a graph node in every tile
            // it crosses: a route that drives it at both ends passes them,
            // and on the part the two drivers fight. See `Scratch::holds`.
            let mut entries: HashMap<NodeId, usize> =
                HashMap::from([(group[route.source as usize], 1)]);
            for pip in &route.pips {
                let pip = graph.pip(*pip);
                let root = group[pip.to as usize];
                if group[pip.from as usize] != root {
                    *entries.entry(root).or_default() += 1;
                }
            }
            let mut twice: Vec<NodeId> = entries
                .into_iter()
                .filter(|(_, count)| *count > 1)
                .map(|(root, _)| root)
                .collect();
            twice.sort_unstable();
            for root in twice {
                problems.push(format!(
                    "`{name}` drives {} from more than one place",
                    graph.wire(root).full_name()
                ));
            }
            // Where each node came from, for this signal only: the first
            // pip into it. A map and not a list searched for each pip and
            // each step back, which made checking a net of thousands of
            // sinks quadratic in its pips.
            let mut driven: HashMap<NodeId, NodeId> = HashMap::with_capacity(route.pips.len());
            for pip in &route.pips {
                let pip = graph.pip(*pip);
                match driven.entry(pip.to) {
                    std::collections::hash_map::Entry::Occupied(_) => {
                        problems.push(format!(
                            "`{name}` drives {} from two pips",
                            graph.wire(pip.to).full_name()
                        ));
                    }
                    std::collections::hash_map::Entry::Vacant(slot) => {
                        slot.insert(pip.from);
                    }
                }
            }
            for pin in &netlist.signals[signal].sinks {
                let pin = &netlist.pins[*pin];
                let Some(site) = placement.site_of(pin.instance) else {
                    continue;
                };
                // A sink role may name several wires — a distributed RAM's
                // read address is one address read by four lookup tables —
                // and every one of them has to be reached.
                let wires: Vec<NodeId> = graph.sites[site].pin_nodes(&pin.role).collect();
                for mut node in wires {
                    let mut steps = 0usize;
                    while node != route.source {
                        let Some(from) = driven.get(&node) else {
                            problems.push(format!(
                                "`{name}` does not reach {}.{}[{}]: {} is driven by nothing",
                                netlist.instances[pin.instance].name,
                                pin.port,
                                pin.bit,
                                graph.wire(node).full_name()
                            ));
                            break;
                        };
                        node = *from;
                        steps += 1;
                        if steps > route.pips.len() {
                            problems.push(format!("`{name}` has a loop in its route"));
                            break;
                        }
                    }
                }
            }
        }
        problems
    }
}

/// What one rip-up and reroute iteration achieved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Iteration {
    /// Which iteration, from 1.
    pub index: u32,
    /// How many nodes carry more signals than they can.
    pub overused_nodes: usize,
    /// The sum of the excess over every such node.
    pub total_overuse: usize,
    /// How many pips the routing used at the end of the iteration.
    pub pips: usize,
    /// The longest path the timing analysis found after it, in
    /// [`Timing`]'s unit, or `None` when the router is not timing-driven.
    pub critical: Option<u64>,
    /// How many signals it ripped up and routed again.
    pub rerouted: usize,
    /// How many nodes its maze expansions took off the queue: the
    /// iteration's work, as [`RoutingReport::visited`] is the whole
    /// route's.
    pub visited: u64,
}

/// What [`route`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoutingReport {
    /// One entry per iteration, in order.
    pub iterations: Vec<Iteration>,
    /// How many signals were routed.
    pub signals: usize,
    /// How many pips the finished routing uses.
    pub pips: usize,
    /// How many distinct nodes it occupies.
    pub nodes: usize,
    /// How many nodes the maze expansions took off the queue, over every
    /// iteration. This is the router's work, and unlike a number of
    /// seconds it means the same thing on every machine: a sharper
    /// distance estimate shows up here and nowhere else.
    pub visited: u64,
    /// How many nodes those expansions put on the queue.
    pub queued: u64,
    /// How many critical connections' searches gave up at
    /// [`Timing::search_budget`] and were made again as uncritical ones.
    pub gave_up: u64,
    /// When a clean-up did not converge within twelve passes, the
    /// pass whose routing, legal, was kept instead.
    pub kept_legal: Option<u32>,
    /// How many lookup tables and other sinks the refinement
    /// ([`Timing::refine_rounds`]) gave new routes and kept.
    pub refined: usize,
}

impl RoutingReport {
    /// The report as plain text, one line per iteration so that the
    /// convergence can be read off.
    pub fn to_text(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::from("routing:\n");
        for it in &self.iterations {
            let _ = write!(
                out,
                "  iteration {}: {} pips, {} overused node(s), {} total overuse",
                it.index, it.pips, it.overused_nodes, it.total_overuse
            );
            match it.critical {
                Some(delay) => {
                    let _ = writeln!(out, ", longest path {delay}");
                }
                None => out.push('\n'),
            }
        }
        let _ = writeln!(
            out,
            "  routed {} signal(s) with {} pips over {} node(s)",
            self.signals, self.pips, self.nodes
        );
        let _ = writeln!(
            out,
            "  work: {} node(s) visited, {} queued",
            self.visited, self.queued
        );
        out
    }
}

/// A cost as a sort key the queue can compare with one integer
/// instruction.
///
/// For a non-negative `f64` — and every cost here is a sum and a product of
/// non-negative numbers — `to_bits` is monotonically non-decreasing, so
/// this orders exactly as `total_cmp` does, ties and all, and the router
/// takes the same decisions. What it saves is the comparison itself:
/// the expansion pushes 1.3 billion entries for one design on this die and
/// each push sifts up through about twenty of them.
fn score(cost: f64) -> u64 {
    debug_assert!(cost >= 0.0, "a routing cost is never negative: {cost}");
    cost.to_bits()
}

/// What the maze expansion needs to know about one node, in one cache
/// line's worth of plain numbers.
///
/// A [`Wire`](super::arch::Wire) owns its name, so it is fifty-odd bytes
/// with a pointer in it, and the expansion reads one per node *and* one
/// per edge it relaxes: five hundred million reads for one design, every
/// one of them a cache miss into a vector of strings. This holds the four
/// numbers the distance estimate uses and the node's base cost beside
/// them, which is one sequential-ish read instead of two scattered ones.
#[derive(Clone, Copy, Debug, Default)]
struct Geometry {
    /// The tile the wire starts in.
    tile: (u32, u32),
    /// How far it reaches from there, east and north.
    span: (i32, i32),
    /// Its base cost; see [`RouteOptions::node_base`].
    base: f32,
    /// True when it reaches every tile.
    global: bool,
    /// True when it is one of [`RouteOptions::network`]'s nodes.
    reserved: bool,
    /// True when it is one of [`RouteOptions::closed`]'s.
    closed: bool,
    /// Its [`Timing::node_delay`] in units of cost: see [`delay_scale`].
    delay: f32,
    /// Its [`Timing::node_delay`] itself, which the refinement's searches
    /// (`route::refine`) read for every pip they relax: from here and not
    /// from the timing's own table, whose entry was one more cache miss.
    ps: u32,
    /// Its physical node ([`physical_nodes`]): [`State::group`]'s entry,
    /// kept here too because the expansion reads it for every pip it
    /// relaxes, and beside the rest it is in a cache line already read.
    root: NodeId,
    /// True when it is one of [`RouteOptions::network_entry`]'s, read on
    /// every pip likewise.
    entry: bool,
    /// Its row of the lookahead (`route::lookahead`), or none.
    ahead: u32,
    /// The tile the row is read at: the tile of the piece of its wire the
    /// lookahead reads for every piece (`Lookahead::at`).
    ahead_at: (u32, u32),
}

impl Geometry {
    /// The table for a whole graph.
    fn of(
        graph: &RoutingGraph,
        base: &[f32],
        reserved: &[bool],
        closed: &[bool],
        timing: Option<&Timing>,
    ) -> Vec<Geometry> {
        let delays = timing.map_or(&[][..], |t| &t.node_delay[..]);
        let weight = timing.map_or(0.0, |t| t.delay_weight);
        let scale = delay_scale(graph.nodes.len(), base, closed, delays, weight);
        graph
            .nodes
            .iter()
            .enumerate()
            .map(|(index, wire)| Geometry {
                tile: wire.tile,
                span: wire.span,
                base: base.get(index).copied().unwrap_or(1.0),
                global: wire.global,
                reserved: reserved.get(index).copied().unwrap_or(false),
                closed: closed.get(index).copied().unwrap_or(false),
                #[allow(clippy::cast_possible_truncation, reason = "a delay in cost units")]
                delay: (f64::from(delays.get(index).copied().unwrap_or(0)) * scale) as f32,
                ps: delays.get(index).copied().unwrap_or(0),
                root: NodeId::try_from(index).unwrap_or(NodeId::MAX),
                entry: false,
                ahead: lookahead::NO_ROW,
                ahead_at: wire.tile,
            })
            .collect()
    }

    /// Files each node's physical node and whether it is a network entry,
    /// which [`Geometry::of`] leaves as the node itself and not one.
    fn join(table: &mut [Geometry], group: &[NodeId], entry: &[bool]) {
        for (index, at) in table.iter_mut().enumerate() {
            if let Some(root) = group.get(index) {
                at.root = *root;
            }
            at.entry = entry.get(index).copied().unwrap_or(false);
        }
    }

    /// The tile of this wire closest to `(x, y)`; see
    /// [`Wire::nearest_tile`](super::arch::Wire::nearest_tile), which this
    /// has to agree with.
    fn nearest_tile(&self, x: u32, y: u32) -> (u32, u32) {
        if self.global {
            return (x, y);
        }
        (
            super::arch::clamp_span(self.tile.0, self.span.0, x),
            super::arch::clamp_span(self.tile.1, self.span.1, y),
        )
    }
}

/// The router's per-node state.
struct State {
    /// How each **physical** node is used, indexed by its root in
    /// `group`; only roots are ever used.
    usage: Vec<Usage>,
    /// Each graph node's physical node: see [`physical_nodes`].
    group: Vec<NodeId>,
    /// Physical nodes that are the only way into a sink, one bit each:
    /// see [`reserve_sink_entries`].
    reserved: Vec<u64>,
    /// And whose sink each is, by signal, or [`CONTESTED`] when two
    /// signals' sinks have the same only way in.
    owner: FastMap<NodeId, usize>,
    /// The nodes of each input class in node order, for searches
    /// starting at the pins and for the final timing refinement.
    class_nodes: FastMap<u32, Vec<NodeId>>,
    /// Each interchangeable input ([`RouteOptions::equivalent`]) a sink
    /// ends on, with every signal that ends there and the criticality its
    /// connection was routed at: what a claim ([`Timing::claim_inputs`]) has
    /// to beat. A node with no entry is held by no sink.
    ///
    /// Every holder and not the last: on an overused input, one holder
    /// ripped up took the other's entry with its own, the input looked held
    /// by nothing, and the two took it from each other every pass.
    claimed: FastMap<NodeId, Vec<(usize, f64)>>,
    /// The nodes each signal has filed in `claimed`, by signal, to take
    /// out when it is ripped up.
    claims_of: Vec<Vec<NodeId>>,
    /// What the rest of a search's way costs, read off the graph, when
    /// [`RouteOptions::lookahead`] asks for it: see `route::lookahead`.
    lookahead: Option<Arc<Lookahead>>,
}

/// What [`State`] keeps of one physical node, together because the
/// expansion reads all of it for every pip it relaxes: as three arrays
/// that was three cache misses where this is one.
#[derive(Clone, Copy, Debug, Default)]
struct Usage {
    /// The accumulated congestion history.
    history: f64,
    /// How many signals are on it.
    occupancy: u32,
    /// How many passes in a row it has ended overused: see
    /// [`Timing::present_cap_run`].
    overused_for: u32,
}

impl Usage {
    /// The cost of putting one more signal on the node, its base cost
    /// being `base`.
    fn cost(&self, base: f32, present: f64) -> f64 {
        // Capacity is one signal per wire; the excess is what the present
        // factor multiplies.
        let overuse = f64::from(self.occupancy);
        f64::from(base) * (1.0 + present * overuse) * (1.0 + self.history)
    }
}

/// How many of a node's pips the expansion reads ahead of relaxing them;
/// see [`maze`].
const AHEAD: usize = 16;

/// An entry [`reserve_sink_entries`] found in front of two signals' sinks:
/// a placement that asks one wire to carry two signals, which no price
/// makes legal, so neither is favoured on it.
const CONTESTED: usize = usize::MAX;

/// What a signal pays for a node that is the only way into another
/// signal's sink, on top of the node's cost: see [`reserve_sink_entries`].
const RESERVED_PENALTY: f64 = 1.0e4;

impl State {
    fn new(group: Vec<NodeId>) -> Self {
        let nodes = group.len();
        State {
            usage: vec![Usage::default(); nodes],
            group,
            reserved: vec![0; nodes.div_ceil(64)],
            owner: FastMap::default(),
            class_nodes: FastMap::default(),
            claimed: FastMap::default(),
            claims_of: Vec::new(),
            lookahead: None,
        }
    }

    /// Files the interchangeable inputs `signal`'s sinks end on, each with
    /// the criticality its connection was routed at, in place of what the
    /// signal had filed before: see [`State::claimed`].
    fn file_claims(
        &mut self,
        signal: usize,
        ends: impl Iterator<Item = (NodeId, f64)>,
        equivalent: &[u32],
    ) {
        self.drop_claims(signal);
        if self.claims_of.len() <= signal {
            self.claims_of.resize_with(signal + 1, Vec::new);
        }
        for (end, critical) in ends {
            if equivalent.get(end as usize).is_some_and(|c| *c != u32::MAX) {
                self.claimed
                    .entry(end)
                    .or_default()
                    .push((signal, critical));
                self.claims_of[signal].push(end);
            }
        }
    }

    /// Takes out what [`State::file_claims`] filed for `signal`.
    fn drop_claims(&mut self, signal: usize) {
        if let Some(ends) = self.claims_of.get_mut(signal) {
            for end in ends.drain(..) {
                if let Some(holders) = self.claimed.get_mut(&end) {
                    holders.retain(|(holder, _)| *holder != signal);
                    if holders.is_empty() {
                        self.claimed.remove(&end);
                    }
                }
            }
        }
    }

    /// The highest criticality at which a signal other than `signal` ends
    /// a sink on `node`, or `None` when none does: see [`State::claimed`].
    fn held_at(&self, node: NodeId, signal: usize) -> Option<f64> {
        self.claimed.get(&node).and_then(|holders| {
            holders
                .iter()
                .filter(|(holder, _)| *holder != signal)
                .map(|(_, critical)| *critical)
                .reduce(f64::max)
        })
    }

    /// Whether the physical node `root` (see [`State::group`]) is the only
    /// way into a sink of a signal other than `signal`.
    fn reserved_against(&self, root: NodeId, signal: usize) -> bool {
        let (word, bit) = (root as usize / 64, root % 64);
        if self.reserved[word] >> bit & 1 == 0 {
            return false;
        }
        self.owner
            .get(&root)
            .is_some_and(|owner| *owner != signal && *owner != CONTESTED)
    }

    /// The physical nodes a route occupies, each once.
    fn roots(&self, nodes: &[NodeId]) -> Vec<NodeId> {
        let mut out: Vec<NodeId> = nodes.iter().map(|n| self.group[*n as usize]).collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The nodes carrying more than one signal.
    fn overuse(&self) -> (usize, usize) {
        let mut nodes = 0;
        let mut total = 0;
        for usage in &self.usage {
            if usage.occupancy > 1 {
                nodes += 1;
                total += usize::try_from(usage.occupancy - 1).unwrap_or(0);
            }
        }
        (nodes, total)
    }
}

/// Routes a placed netlist.
///
/// # Errors
///
/// [`RouteError::Unplaced`] and [`RouteError::NoNode`] when the placement
/// and the architecture disagree, [`RouteError::Unroutable`] when the
/// fabric has no path at all, and [`RouteError::Congested`] when the
/// iteration cap is reached with overuse left.
pub fn route(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    options: &RouteOptions,
) -> Result<(Routing, RoutingReport), RouteError> {
    let signals = netlist.routable();
    let mut terminals: Vec<Terminals> = Vec::new();
    for signal in &signals {
        let s = &netlist.signals[*signal];
        let driver = s.driver.expect("routable signals have a driver");
        let source = node_of(netlist, graph, placement, driver)?;
        let mut sinks = Vec::new();
        for pin in &s.sinks {
            // One pin, and possibly several wires: see
            // [`ArchSite::pin_nodes`](super::arch::ArchSite::pin_nodes).
            // They are sinks of the same net, which is what the fabric
            // says they are, so the router sees them as it sees any other
            // fan-out.
            let nodes = nodes_of(netlist, graph, placement, *pin)?;
            let index = *pin;
            let pin = &netlist.pins[index];
            let name = format!(
                "{}.{}[{}]",
                netlist.instances[pin.instance].name, pin.port, pin.bit
            );
            for node in nodes {
                if node != source && !sinks.iter().any(|s: &Sink| s.node == node) {
                    sinks.push(Sink {
                        node,
                        name: name.clone(),
                        pin: index,
                    });
                }
            }
        }
        terminals.push(Terminals {
            signal: *signal,
            source,
            sinks,
        });
    }

    let mut state = State::new(physical_nodes(graph));
    if options.reverse_after != 0 || options.timing.as_ref().is_some_and(|t| t.refine_rounds > 0) {
        for (node, &class) in options
            .equivalent
            .iter()
            .take(graph.nodes.len())
            .enumerate()
        {
            if class != u32::MAX {
                state
                    .class_nodes
                    .entry(class)
                    .or_default()
                    .push(NodeId::try_from(node).unwrap_or(NodeId::MAX));
            }
        }
    }
    reserve_sink_entries(graph, &terminals, &options.equivalent, &mut state);
    let mut geometry = Geometry::of(
        graph,
        &options.node_base,
        &options.network,
        &options.closed,
        options.timing.as_ref(),
    );
    Geometry::join(&mut geometry, &state.group, &options.network_entry);
    if options.lookahead > 0.0 {
        let build = || {
            Arc::new(Lookahead::build(
                graph,
                &geometry,
                terminals
                    .iter()
                    .flat_map(|t| t.sinks.iter().map(|s| s.node)),
            ))
        };
        let built = match &options.lookahead_shared {
            Some(shared) => Arc::clone(shared.get_or_init(build)),
            None => build(),
        };
        for ((at, row), tile) in geometry.iter_mut().zip(built.rows()).zip(built.at()) {
            at.ahead = *row;
            at.ahead_at = *tile;
        }
        state.lookahead = Some(built);
    }
    // Every outgoing pip with the node it reaches, in the order
    // [`RoutingGraph::outgoing`] hands the pips over, so the inner loop of
    // the expansion walks one sequential array instead of chasing a
    // twenty-byte `Pip` per edge. Eight bytes an edge, against a cache miss
    // per edge relaxed — 1.3 billion of them for one design on this die.
    // The pip and the node were two arrays, read side by side, and so two
    // cache misses where one will do.
    let mut reach_start: Vec<u32> = Vec::with_capacity(graph.nodes.len() + 1);
    let mut reach: Vec<(PipId, NodeId)> = Vec::with_capacity(graph.pips.len());
    for node in 0..graph.nodes.len() {
        reach_start.push(u32::try_from(reach.len()).unwrap_or(u32::MAX));
        for pip in graph.outgoing(NodeId::try_from(node).unwrap_or(0)) {
            reach.push((*pip, graph.pip(*pip).to));
        }
    }
    reach_start.push(u32::try_from(reach.len()).unwrap_or(u32::MAX));
    let mut scratch = Scratch::new(graph.nodes.len());
    if let Some(timing) = options.timing.as_ref().filter(|t| t.tile_delay > 0) {
        scratch.tile_delay = f64::from(timing.tile_delay)
            * delay_scale(
                graph.nodes.len(),
                &options.node_base,
                &options.closed,
                &timing.node_delay,
                timing.delay_weight,
            );
    }
    if let Some(timing) = options.timing.as_ref() {
        scratch.present_cap = timing.present_cap;
        scratch.present_cap_run = timing.present_cap_run;
        scratch.claim_inputs = timing.claim_inputs;
        scratch.critical_astar = timing.critical_astar;
        scratch.budget = timing.search_budget;
    }
    scratch.uncritical_cap = options.uncritical_present_cap;
    let mut routing = Routing::new(netlist.signals.len());
    // The signals `RouteOptions::start` routes already, kept as they are.
    let mut pinned = vec![false; netlist.signals.len()];
    // And the part of a signal's route there that still serves some of its
    // sinks, to be routed on from in the first pass, in `terminals` order.
    let mut started: Vec<Option<Kept>> = Vec::new();
    if let Some(start) = options.start.as_ref() {
        started = terminals.iter().map(|_| None).collect();
        for (which, terminals) in terminals.iter().enumerate() {
            let Some(route) = start.route(terminals.signal) else {
                continue;
            };
            let Some(kept) = start_part(graph, &geometry, options, route, terminals) else {
                continue;
            };
            pinned[terminals.signal] = true;
            if kept.connected.iter().all(|c| *c) {
                let mut nodes: Vec<NodeId> = kept.tree.keys().copied().collect();
                nodes.sort_unstable();
                for root in state.roots(&nodes) {
                    state.usage[root as usize].occupancy += 1;
                }
                routing.routes[terminals.signal] = Some(Route {
                    signal: terminals.signal,
                    source: terminals.source,
                    pips: kept.pips,
                    nodes,
                    moved: kept.moved,
                });
            } else {
                started[which] = Some(kept);
            }
        }
    }
    let mut report = RoutingReport::default();
    let mut present = options.present_factor;
    // The signals a bounded search failed for; see `route_one`.
    let mut unboxed = vec![false; netlist.signals.len()];
    // How many tiles each signal's box has grown by; see `BOX_GROWTH`.
    let mut widened = vec![0u32; netlist.signals.len()];
    // Each signal's box before any margin, in `terminals` order, drawn the
    // first time it is asked for: see `route_one`.
    let mut reach_boxes: Vec<Option<Bounds>> = vec![None; terminals.len()];
    let present_at = |index: u32, present: f64| -> f64 {
        match options.first_pass_present {
            Some(first) if index == 1 => first,
            _ => present,
        }
    };

    // Each signal's sinks' criticality, in `terminals` order, all zero
    // until a pass has been analysed.
    let mut criticality: Vec<Vec<f64>> =
        terminals.iter().map(|t| vec![0.0; t.sinks.len()]).collect();
    // Or, with `Timing::seed_from_placement`, the placement's estimate of each,
    // and every pass in the order that estimate gives.
    let mut order: Vec<usize> = (0..terminals.len()).collect();
    if let Some(timing) = options.timing.as_ref().filter(|t| t.seed_from_placement)
        && let Some(paths) = &timing.paths
    {
        let wire = crate::fpga::place::estimated_wire(netlist, graph, placement, paths);
        let (pins, _, _) =
            crate::fpga::place::path_slack_against(netlist, paths, &wire, timing.against_longest);
        for (which, terminals) in terminals.iter().enumerate() {
            for (k, sink) in terminals.sinks.iter().enumerate() {
                criticality[which][k] = pins
                    .get(sink.pin)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0)
                    .powi(timing.exponent)
                    .min(timing.max_criticality);
            }
        }
        order = most_critical_first(&criticality);
    }
    // `Timing::cleanups`: passes left to reroute the critical signals once
    // nothing is overused, and whether this pass is one.
    let mut cleanups_left = options.timing.as_ref().map_or(0, |t| t.cleanups);
    let mut cleaning = false;
    // The routing as it stood when a pass last ended with nothing
    // overused, the pass, and the nodes it occupied: what a clean-up
    // that does not converge falls back to. See `CLEANUP_PASSES`.
    let mut legal: Option<(Routing, u32, usize)> = None;
    // `Timing::present_cap`: the least overuse so far, and how many passes
    // since it fell.
    let (mut least, mut stalled) = (usize::MAX, 0);
    let mut uncritical_cap_grows = false;
    for index in 1..=options.max_iterations {
        let visited_before = scratch.visited;
        let mut rerouted = 0;
        for &which in &order {
            let terminals = &terminals[which];
            // A signal `RouteOptions::start` routes whole is not routed in the
            // first pass, and one it routes in part is routed on from there.
            let mut kept_start = None;
            if index == 1 && pinned[terminals.signal] {
                kept_start = started.get_mut(which).and_then(Option::take);
                if kept_start.is_none() {
                    continue;
                }
            }
            let critical = !pinned[terminals.signal]
                && options.timing.as_ref().is_some_and(|timing| {
                    (index <= timing.passes || cleaning)
                        && criticality[which]
                            .iter()
                            .any(|c| *c >= timing.reroute_above)
                });
            if index > 1
                && options.reroute_congested_only
                && !critical
                && routing.routes[terminals.signal].as_ref().is_some_and(|r| {
                    state
                        .roots(&r.nodes)
                        .iter()
                        .all(|n| state.usage[*n as usize].occupancy <= 1)
                })
            {
                continue;
            }
            // What a signal rerouted for congestion alone keeps: see
            // `RouteOptions::incremental`.
            let kept = if index > 1
                && options.reroute_congested_only
                && options.incremental
                && !critical
            {
                routing.routes[terminals.signal]
                    .as_ref()
                    .map(|r| kept_part(graph, &geometry, &state, r, terminals))
            } else {
                kept_start
            };
            rip_up(&mut state, &mut routing, terminals.signal);
            state.drop_claims(terminals.signal);
            rerouted += 1;
            // The box from the second pass on: the first is free, and so
            // quick, and a box costs a failed search wherever a pin's
            // wires lie outside the box its tile draws. A signal that has
            // failed one is unboxed from then on, and one that is still
            // congested has its box grown each pass: see `BOX_GROWTH`.
            let margin = options
                .bounding_margin
                .filter(|_| index > 1 && !unboxed[terminals.signal])
                .map(|margin| margin.saturating_add(widened[terminals.signal]));
            let (route, escaped) = route_one(
                graph,
                &geometry,
                (&reach_start, &reach),
                &state,
                &mut scratch,
                terminals,
                kept,
                &criticality[which],
                present_at(index, present),
                options,
                netlist,
                margin.map(|margin| (margin, &mut reach_boxes[which])),
            )?;
            if escaped {
                unboxed[terminals.signal] = true;
            }
            for root in state.roots(&route.nodes) {
                state.usage[root as usize].occupancy += 1;
            }
            if options.timing.is_some() && !options.equivalent.is_empty() {
                let ends = terminals.sinks.iter().enumerate().map(|(k, sink)| {
                    let end = route
                        .moved
                        .iter()
                        .find(|(pin, _)| *pin == sink.pin)
                        .map_or(sink.node, |(_, node)| *node);
                    (end, criticality[which].get(k).copied().unwrap_or(0.0))
                });
                state.file_claims(terminals.signal, ends, &options.equivalent);
            }
            routing.routes[terminals.signal] = Some(route);
        }
        let (overused_nodes, total_overuse) = state.overuse();
        uncritical_cap_grows |= overused_nodes < options.uncritical_cap_until;
        if overused_nodes < least {
            (least, stalled) = (overused_nodes, 0);
        } else if overused_nodes > 0 {
            stalled += 1;
            if stalled >= STALL {
                scratch.present_cap = f64::INFINITY;
                scratch.uncritical_cap = f64::INFINITY;
            }
        }
        if options.bounding_margin.is_some() {
            for terminals in &terminals {
                let congested = routing.routes[terminals.signal].as_ref().is_some_and(|r| {
                    state
                        .roots(&r.nodes)
                        .iter()
                        .any(|n| state.usage[*n as usize].occupancy > 1)
                });
                if congested {
                    widened[terminals.signal] += BOX_GROWTH;
                }
            }
        }
        let critical = options.timing.as_ref().map(|timing| {
            let (mut sinks, longest) = analyse(netlist, graph, &terminals, &routing, timing);
            if timing.keep_criticality {
                keep_highest(&mut sinks, &criticality);
            }
            criticality = sinks;
            longest
        });
        report.iterations.push(Iteration {
            index,
            overused_nodes,
            total_overuse,
            pips: routing.pip_count(),
            critical,
            rerouted,
            visited: scratch.visited - visited_before,
        });
        if let (Some(hook), Some(last)) = (options.on_iteration, report.iterations.last()) {
            hook(last);
        }
        let passes = options.timing.as_ref().map_or(0, |t| t.passes);
        cleaning = false;
        if overused_nodes == 0 && index >= passes {
            if cleanups_left == 0 {
                break;
            }
            let nodes = state.usage.iter().filter(|u| u.occupancy > 0).count();
            legal = Some((routing.clone(), index, nodes));
            cleanups_left -= 1;
            cleaning = true;
            // A clean-up opens the negotiation again.
            (least, stalled) = (usize::MAX, 0);
        }
        for usage in &mut state.usage[..graph.nodes.len()] {
            if usage.occupancy > 1 {
                usage.history += options.history_factor;
                usage.overused_for += 1;
            } else {
                usage.overused_for = 0;
            }
        }
        if uncritical_cap_grows {
            scratch.uncritical_cap *= options.present_growth;
        }
        if index > 1 || options.first_pass_present.is_none() {
            present *= options.present_growth;
        }
        if overused_nodes > 0
            && legal
                .as_ref()
                .is_some_and(|(_, at, _)| index - at >= CLEANUP_PASSES)
        {
            break;
        }
    }

    let (overused, _) = state.overuse();
    if overused > 0
        && let Some((mut kept, at, nodes)) = legal
    {
        // The occupancy is the abandoned clean-up's: counted again from the
        // routing kept, for the refinement.
        for usage in &mut state.usage {
            usage.occupancy = 0;
        }
        for route in kept.routes() {
            for root in state.roots(&route.nodes) {
                state.usage[root as usize].occupancy += 1;
            }
        }
        report.refined = refine_routing(
            netlist,
            graph,
            (&geometry, (&reach_start, &reach)),
            &terminals,
            options,
            (&mut state, &mut scratch),
            &mut kept,
        );
        report.kept_legal = Some(at);
        report.signals = kept.routed();
        report.pips = kept.pip_count();
        report.visited = scratch.visited;
        report.queued = scratch.queued;
        report.gave_up = scratch.gave_ups;
        report.nodes = nodes;
        return Ok((kept, report));
    }
    if overused > 0 {
        let mut worst: Vec<(u32, NodeId)> = state
            .usage
            .iter()
            .enumerate()
            .filter(|(_, usage)| usage.occupancy > 1)
            .map(|(node, usage)| (usage.occupancy, NodeId::try_from(node).unwrap_or(0)))
            .collect();
        worst.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        return Err(RouteError::Congested {
            iterations: options.max_iterations,
            overused,
            worst: worst
                .iter()
                .take(8)
                .map(|(count, node)| {
                    // Which signals, by name: a slice's output multiplexer
                    // two of them want is a placement no wire can mend,
                    // and the names say which cells to look at.
                    let holders: Vec<&str> = routing
                        .routes()
                        .filter(|r| r.nodes.iter().any(|n| state.group[*n as usize] == *node))
                        .map(|r| netlist.signals[r.signal].name.as_str())
                        .collect();
                    format!(
                        "{} ({count} signals: {})",
                        graph.wire(*node).full_name(),
                        holders.join(", ")
                    )
                })
                .collect(),
            contention: worst
                .iter()
                .take(8)
                .enumerate()
                .filter_map(|(rank, (_, node))| {
                    contention(netlist, graph, placement, &routing, *node).or_else(|| {
                        (rank < OCCUPANTS_NAMED)
                            .then(|| occupants(netlist, graph, placement, &routing, &state, *node))
                            .flatten()
                    })
                })
                .collect(),
        });
    }
    report.refined = refine_routing(
        netlist,
        graph,
        (&geometry, (&reach_start, &reach)),
        &terminals,
        options,
        (&mut state, &mut scratch),
        &mut routing,
    );
    report.signals = routing.routed();
    report.pips = routing.pip_count();
    report.visited = scratch.visited;
    report.queued = scratch.queued;
    report.gave_up = scratch.gave_ups;
    report.nodes = state.usage.iter().filter(|u| u.occupancy > 0).count();
    Ok((routing, report))
}

/// Each node's run of `(pip, the node it reaches)` in the second slice, by
/// the first: the expansion's table of the graph, built once a route.
type Edges<'a> = (&'a [u32], &'a [(PipId, NodeId)]);

/// [`Timing::refine_rounds`] of refinement on a legal `routing`, `state`'s
/// occupancy in step with it: how many groups it kept. None without timing.
fn refine_routing(
    netlist: &Netlist,
    graph: &RoutingGraph,
    (geometry, edges): (&[Geometry], Edges<'_>),
    terminals: &[Terminals],
    options: &RouteOptions,
    (state, scratch): (&mut State, &mut Scratch),
    routing: &mut Routing,
) -> usize {
    let Some(timing) = options.timing.as_ref().filter(|t| t.refine_rounds > 0) else {
        return 0;
    };
    // The lookahead's delay is in cost units, at the scale `Geometry::of`
    // gave every node's; the refinement's searches count picoseconds.
    let lookahead = state
        .lookahead
        .clone()
        .filter(|_| timing.refine_lookahead > 0.0);
    let scale = delay_scale(
        graph.nodes.len(),
        &options.node_base,
        &options.closed,
        &timing.node_delay,
        timing.delay_weight,
    );
    let cx = refine::Context {
        netlist,
        graph,
        geometry,
        ahead: lookahead
            .as_deref()
            .filter(|_| scale > 0.0)
            .map(|table| (table, timing.refine_lookahead / scale)),
        edges,
        terminals,
        timing,
        equivalent: &options.equivalent,
        network_signals: &options.network_signals,
    };
    refine::refine(&cx, state, scratch, routing).groups
}

/// The most nodes a critical connection's search takes off its queue before
/// it gives up and the connection is searched for again as an uncritical
/// one, by default ([`Timing::search_budget`]). A critical search weighs delay, and its estimate of the rest of the
/// way is in delay too; when congestion has grown dearer than any delay, as
/// in the passes after [`Timing::present_cap`] is lifted, the estimate is
/// far below what the way costs, and the search floods the die: on the
/// ChipWhisperer-Husky Plus one such pass searched 5.7 billion nodes for
/// 445 signals and took 2,055 s, a quarter of the route. An uncritical
/// search's estimate is in the costs it pays. Four million is past the
/// 1.7 million one 118-tile connection of that design took.
pub const CRITICAL_SEARCH_BUDGET: u64 = 4_000_000;

/// How many passes in a row may leave the overuse above zero and no lower
/// than its least since the route or its last clean-up began before
/// [`Timing::present_cap`] is lifted. Over the Husky Plus's passes on
/// 2026-10-25, ten would never have lifted it on the build that converged
/// in 70 and would have at the 63rd of the one that ended a hundred with
/// one node overused; five would have lifted it on both, the first when
/// its overuse was still settling after a clean-up.
const STALL: usize = 10;

/// How many passes a clean-up ([`Timing::cleanups`]) has to end with
/// nothing overused again before the route stops and keeps the legal
/// routing it had before the clean-up began.
///
/// A clean-up reroutes the critical signals of a legal routing and opens
/// the negotiation again, and it used to have the route's whole budget to
/// close it: when it did not, the legal routing was thrown away with the
/// rest, the route reported as not converging, and the design placed and
/// routed again. On the Husky Plus on 2026-10-29 a build was legal at its
/// 57th pass, began its second clean-up, ended its hundredth with two
/// nodes overused and was placed again — 2.8 hours where 1.4 would have
/// done. Over 40 builds of that design a clean-up that converged at all
/// did so within one pass in most and within 42 in the slowest; the ones
/// that took more than a few were the hour-long builds. Twelve keeps the
/// clean-ups that converge quickly and stops paying for the rest.
const CLEANUP_PASSES: u32 = 12;

/// Raises each of `new`'s criticalities to what `old` gave the same sink, where
/// that was higher: [`Timing::keep_criticality`].
fn keep_highest(new: &mut [Vec<f64>], old: &[Vec<f64>]) {
    for (new, old) in new.iter_mut().zip(old) {
        for (n, o) in new.iter_mut().zip(old) {
            *n = n.max(*o);
        }
    }
}

/// The signals in the order their most critical sink says, the most critical
/// first and a tie in netlist order: the order of every pass when
/// [`Timing::seed_from_placement`] gives the criticality before the first.
fn most_critical_first(criticality: &[Vec<f64>]) -> Vec<usize> {
    let most = |which: usize| criticality[which].iter().copied().fold(0.0f64, f64::max);
    let mut order: Vec<usize> = (0..criticality.len()).collect();
    order.sort_by(|a, b| most(*b).total_cmp(&most(*a)).then(a.cmp(b)));
    order
}

/// What a search's estimate of the rest of its way is weighed by: `critical`
/// ([`Timing::critical_astar`]) for a search with any criticality, when it is
/// set, and [`RouteOptions::astar_weight`] otherwise.
fn estimate_weight(criticality: f64, critical: f64, otherwise: f64) -> f64 {
    if criticality > 0.0 && critical > 0.0 {
        critical
    } else {
        otherwise
    }
}

/// What one unit of [`Timing::node_delay`] costs, so that a critical
/// connection weighs delay and an uncritical one congestion on the same
/// scale: the mean base cost of the nodes that have a delay, over their
/// mean delay. A wire of average delay then costs what a wire of average
/// base cost does.
///
/// A node of [`RouteOptions::closed`] is no wire anybody pays for, and is
/// left out. A node closed through [`RouteOptions::network`] with a base
/// of a million is still counted, as it always was: the 7-series flow's
/// ground fans are, and a few hundred of them already make a delay about
/// a hundred times dearer on the ChipWhisperer-Husky Plus than its own
/// wires would. That is what every build of it on a part was measured
/// with, so it is kept until a build without it has been.
///
/// With a `weight` above zero ([`Timing::delay_weight`]) a node of base
/// [`TIE_BASE`] or more is left out as well, and the scale is multiplied by
/// the weight. Counted, the 7-series ground fans made one unit of cost
/// anything from 2.7 ps (`fir8`) to 170 ps (a design with no fans) over the
/// designs of
/// `testdata/fpga/vivado/qor/`: the same connection weighed delay sixty
/// times over congestion in one design and not in another.
fn delay_scale(nodes: usize, base: &[f32], closed: &[bool], delays: &[u32], weight: f64) -> f64 {
    let (mut cost, mut delay) = (0.0, 0.0);
    for node in 0..nodes {
        let d = delays.get(node).copied().unwrap_or(0);
        let b = base.get(node).copied().unwrap_or(1.0);
        if weight > 0.0 && b >= TIE_BASE {
            continue;
        }
        if d > 0 && !closed.get(node).copied().unwrap_or(false) {
            cost += f64::from(b);
            delay += f64::from(d);
        }
    }
    let scale = if delay > 0.0 { cost / delay } else { 0.0 };
    if weight > 0.0 { scale * weight } else { scale }
}

/// The base cost from which `delay_scale`, given a weight, takes a node for
/// a wire closed by its price rather than a wire anybody pays for: the
/// 7-series flow closes its ground fans at a million
/// (`xray::TieWires::close`), and no wire of any fabric here costs more than a
/// few.
pub const TIE_BASE: f32 = 1.0e3;

/// Static timing analysis of a routing: every connection's criticality,
/// by signal in `terminals` order and sink in its order, and the longest
/// path, in [`Timing`]'s unit.
///
/// A path starts at an output of an instance [`Timing::combinational`]
/// does not mark — a flip-flop, a pad, the processor — at time zero, and
/// ends at an input of one. A connection's delay is the sum of the
/// [`Timing::node_delay`] of the nodes from its source to its sink along
/// the routed tree, the source's own excluded. A combinational loop is
/// broken where it is met, which under-reports it rather than looping.
fn analyse(
    netlist: &Netlist,
    graph: &RoutingGraph,
    terminals: &[Terminals],
    routing: &Routing,
    timing: &Timing,
) -> (Vec<Vec<f64>>, u64) {
    let pins = netlist.pins.len();
    if let Some(paths) = &timing.paths {
        return analyse_paths(netlist, graph, terminals, routing, timing, paths);
    }
    let combinational =
        |instance: usize| timing.combinational.get(instance).copied().unwrap_or(false);
    let timed = |pin: usize| {
        !timing
            .clock_roles
            .iter()
            .any(|r| *r == netlist.pins[pin].role)
    };
    // Each input pin's connection delay.
    let mut wire = vec![0u64; pins];
    for terminals in terminals {
        let Some(route) = routing.routes[terminals.signal].as_ref() else {
            continue;
        };
        let delays = sink_delays(
            graph,
            route,
            &terminals.sinks,
            &timing.node_delay,
            timing.branch,
        );
        for (sink, d) in terminals.sinks.iter().zip(delays) {
            wire[sink.pin] = wire[sink.pin].max(d);
        }
    }
    let driver = |pin: usize| -> Option<usize> {
        netlist.pins[pin]
            .signal
            .and_then(|s| netlist.signals[s].driver)
    };
    // The instances in an order in which every combinational instance
    // comes after the combinational instances driving it.
    let mut waiting = vec![0usize; netlist.instances.len()];
    for (index, instance) in netlist.instances.iter().enumerate() {
        if !combinational(index) {
            continue;
        }
        for pin in &instance.pins {
            if !netlist.pins[*pin].output
                && timed(*pin)
                && driver(*pin).is_some_and(|d| combinational(netlist.pins[d].instance))
            {
                waiting[index] += 1;
            }
        }
    }
    let mut order: Vec<usize> = (0..netlist.instances.len())
        .filter(|i| waiting[*i] == 0)
        .collect();
    let mut placed = vec![false; netlist.instances.len()];
    for i in &order {
        placed[*i] = true;
    }
    let mut next = 0;
    loop {
        while next < order.len() {
            let instance = order[next];
            next += 1;
            if !combinational(instance) {
                continue;
            }
            for pin in &netlist.instances[instance].pins {
                let pin = &netlist.pins[*pin];
                let Some(signal) = pin.signal.filter(|_| pin.output) else {
                    continue;
                };
                for sink in &netlist.signals[signal].sinks {
                    let reader = netlist.pins[*sink].instance;
                    if combinational(reader) && timed(*sink) && !placed[reader] {
                        waiting[reader] = waiting[reader].saturating_sub(1);
                        if waiting[reader] == 0 {
                            placed[reader] = true;
                            order.push(reader);
                        }
                    }
                }
            }
        }
        // A loop: take the first instance it holds up, and go on.
        match (0..netlist.instances.len()).find(|i| !placed[*i]) {
            Some(i) => {
                placed[i] = true;
                order.push(i);
            }
            None => break,
        }
    }
    // Arrival at every output pin.
    let mut arrival = vec![0u64; pins];
    let arrives =
        |arrival: &[u64], pin: usize| -> u64 { driver(pin).map_or(0, |d| arrival[d]) + wire[pin] };
    for instance in &order {
        if !combinational(*instance) {
            continue;
        }
        let pins = &netlist.instances[*instance].pins;
        let latest = pins
            .iter()
            .filter(|p| !netlist.pins[**p].output && timed(**p))
            .map(|p| arrives(&arrival, *p))
            .max()
            .unwrap_or(0)
            + u64::from(timing.cell_delay);
        for pin in pins {
            if netlist.pins[*pin].output {
                arrival[*pin] = latest;
            }
        }
    }
    let mut longest = 0;
    for (index, pin) in netlist.pins.iter().enumerate() {
        if !pin.output && timed(index) && !combinational(pin.instance) {
            longest = longest.max(arrives(&arrival, index));
        }
    }
    // Required time at every input pin, backwards.
    let mut required = vec![longest; pins];
    for instance in order.iter().rev() {
        if !combinational(*instance) {
            continue;
        }
        let pins = &netlist.instances[*instance].pins;
        let mut latest = longest;
        for pin in pins.iter().filter(|p| netlist.pins[**p].output) {
            let Some(signal) = netlist.pins[*pin].signal else {
                continue;
            };
            for sink in &netlist.signals[signal].sinks {
                if timed(*sink) {
                    latest = latest.min(required[*sink].saturating_sub(wire[*sink]));
                }
            }
        }
        let latest = latest.saturating_sub(u64::from(timing.cell_delay));
        for pin in pins.iter().filter(|p| !netlist.pins[**p].output) {
            required[*pin] = latest;
        }
    }
    let criticality = terminals
        .iter()
        .map(|terminals| {
            terminals
                .sinks
                .iter()
                .map(|sink| {
                    if longest == 0 || !timed(sink.pin) {
                        return 0.0;
                    }
                    let slack = required[sink.pin].saturating_sub(arrives(&arrival, sink.pin));
                    #[allow(clippy::cast_precision_loss, reason = "a ratio of delays")]
                    let ratio = slack as f64 / longest as f64;
                    (1.0 - ratio)
                        .clamp(0.0, 1.0)
                        .powi(timing.exponent)
                        .min(timing.max_criticality)
                })
                .collect()
        })
        .collect();
    (criticality, longest)
}

/// Each of `sinks`' delay along `route` from its source, the sum of
/// `node_delay` along its branch of the tree, the source's own node
/// excluded. A sink is timed where the route reached it: its own node, or
/// the node of its class [`Route::moved`] names. Timing it at its own node
/// regardless read a moved sink — on a 7-series part most lookup-table
/// inputs, which `xray::lutswap` lets end on any pin of the table — as
/// arriving with no delay at all whenever its own node was not on the
/// tree, so that the router's analysis saw slack on connections that the
/// finished route's report then found late.
///
/// `branch` is [`Timing::branch`]: the branches leaving each node on the
/// sink's way add what it says, as [`connection_delays`] charges them.
fn sink_delays(
    graph: &RoutingGraph,
    route: &Route,
    sinks: &[Sink],
    node_delay: &[u32],
    branch: BranchLoad,
) -> Vec<u64> {
    // The sinks moved to another input of their class looked up in a map of
    // their own, the first entry for a pin as the scan found it, where a scan
    // for each sink was quadratic in a wide net's.
    let delay = tree_delays(graph, route, node_delay, branch);
    let mut moved: FastMap<usize, NodeId> = FastMap::default();
    for (pin, node) in &route.moved {
        moved.entry(*pin).or_insert(*node);
    }
    sinks
        .iter()
        .map(|sink| {
            let node = moved.get(&sink.pin).copied().unwrap_or(sink.node);
            delay.get(&node).copied().unwrap_or(0)
        })
        .collect()
}

/// Each node of `route`'s tree and its delay from the source: the sum of
/// `node_delay` along its branch, the source's own excluded, and what
/// `branch` charges for the branches leaving each node on the way. What
/// [`sink_delays`] and [`connection_delays`] both read, every signal's every
/// pass, so hashed with `FastMap`.
fn tree_delays(
    graph: &RoutingGraph,
    route: &Route,
    node_delay: &[u32],
    branch: BranchLoad,
) -> FastMap<NodeId, u64> {
    let mut branches: FastMap<NodeId, u64> = FastMap::default();
    if branch != BranchLoad::NONE {
        for pip in &route.pips {
            *branches.entry(graph.pip(*pip).from).or_default() += 1;
        }
    }
    let mut delay: FastMap<NodeId, u64> = FastMap::default();
    delay.insert(route.source, 0);
    for pip in &route.pips {
        let pip = graph.pip(*pip);
        let load = branch.charge(branches.get(&pip.from).copied().unwrap_or(0));
        let to = delay.get(&pip.from).copied().unwrap_or(0)
            + u64::from(node_delay.get(pip.to as usize).copied().unwrap_or(0))
            + load;
        delay.insert(pip.to, to);
    }
    delay
}

/// [`analyse`] with the placer's model of the paths ([`Timing::paths`]):
/// each sink's routed delay, the sum of [`Timing::node_delay`] in
/// picoseconds along its branch of the tree, given to
/// [`place::path_criticality`](crate::fpga::place::path_criticality).
/// The longest path reported is the longest of any domain's, in
/// picoseconds.
fn analyse_paths(
    netlist: &Netlist,
    graph: &RoutingGraph,
    terminals: &[Terminals],
    routing: &Routing,
    timing: &Timing,
    paths: &crate::fpga::place::PlaceTiming,
) -> (Vec<Vec<f64>>, u64) {
    let mut wire = vec![0.0f64; netlist.pins.len()];
    for terminals in terminals {
        let Some(route) = routing.routes[terminals.signal].as_ref() else {
            continue;
        };
        let delays = sink_delays(
            graph,
            route,
            &terminals.sinks,
            &timing.node_delay,
            timing.branch,
        );
        for (sink, ps) in terminals.sinks.iter().zip(delays) {
            #[allow(clippy::cast_precision_loss, reason = "a delay in picoseconds")]
            let ns = ps as f64 / 1000.0;
            wire[sink.pin] = wire[sink.pin].max(ns);
        }
    }
    let (pins, _, longest) =
        crate::fpga::place::path_slack_against(netlist, paths, &wire, timing.against_longest);
    let criticality = terminals
        .iter()
        .map(|terminals| {
            terminals
                .sinks
                .iter()
                .map(|sink| {
                    pins.get(sink.pin)
                        .copied()
                        .unwrap_or(0.0)
                        .clamp(0.0, 1.0)
                        .powi(timing.exponent)
                        .min(timing.max_criticality)
                })
                .collect()
        })
        .collect();
    (criticality, longest.into_iter().max().unwrap_or(0))
}

/// Each sink pin's routed delay from its driver, in nanoseconds, by
/// netlist pin, with `node_delay` in picoseconds as [`Timing::paths`]
/// takes it: the sum along the sink's branch of the routed tree, the
/// source's own node excluded. A pin that is not a routed sink takes
/// none. What a caller gives
/// [`place::path_criticality`](crate::fpga::place::path_criticality) to
/// time a finished route, as the router does each pass.
///
/// `branch` is what the branches leaving each node on the sink's way add to
/// it: the load of the others, which a timer that sees the whole tree
/// charges (`xray::delay::branch_load`). [`BranchLoad::NONE`] charges none.
pub fn connection_delays(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    routing: &Routing,
    node_delay: &[u32],
    branch: BranchLoad,
) -> Vec<f64> {
    let mut wire = vec![0.0f64; netlist.pins.len()];
    for route in routing.routes() {
        let delay = tree_delays(graph, route, node_delay, branch);
        for sink in &netlist.signals[route.signal].sinks {
            let pin = &netlist.pins[*sink];
            let node = route
                .moved
                .iter()
                .find(|(moved, _)| moved == sink)
                .map(|(_, node)| *node)
                .or_else(|| {
                    placement
                        .site_of(pin.instance)
                        .and_then(|site| graph.sites[site].pin(&pin.role))
                });
            if let Some(ps) = node.and_then(|n| delay.get(&n)) {
                #[allow(clippy::cast_precision_loss, reason = "a delay in picoseconds")]
                let ns = *ps as f64 / 1000.0;
                wire[*sink] = ns;
            }
        }
    }
    wire
}

/// One pin of a path through a finished route ([`latest_paths`]), and
/// when the path reaches it, in [`Timing`]'s unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathStep {
    /// The pin, by index into [`Netlist::pins`].
    pub pin: usize,
    /// When the path reaches it: an output when its instance drives it,
    /// an input when the connection to it ends.
    pub arrival: u64,
}

/// The `count` latest endpoints of a finished route, latest first, each
/// with the path that reaches it, from the pin that starts it.
///
/// It times the route as the router's own analysis does: a path starts
/// at time zero at an output of an instance [`Timing::combinational`]
/// does not mark, a connection costs the [`Timing::node_delay`] of the
/// nodes along its branch of the tree, an instance it marks costs
/// [`Timing::cell_delay`] from its latest input, and the path ends at an
/// input of an instance it does not mark. Clock pins
/// ([`Timing::clock_roles`]) neither start nor end one. A combinational
/// loop is cut where it is met. **The delays are the caller's model**, so
/// the paths are ranked by that model and say nothing about time on the
/// part.
#[must_use]
pub fn latest_paths(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    routing: &Routing,
    timing: &Timing,
    count: usize,
) -> Vec<Vec<PathStep>> {
    let combinational =
        |instance: usize| timing.combinational.get(instance).copied().unwrap_or(false);
    let timed = |pin: usize| {
        !timing
            .clock_roles
            .iter()
            .any(|r| *r == netlist.pins[pin].role)
    };
    let mut wire = vec![0u64; netlist.pins.len()];
    for route in routing.routes() {
        let mut delay: HashMap<NodeId, u64> = HashMap::new();
        delay.insert(route.source, 0);
        for pip in &route.pips {
            let pip = graph.pip(*pip);
            let to = delay.get(&pip.from).copied().unwrap_or(0)
                + u64::from(timing.node_delay.get(pip.to as usize).copied().unwrap_or(0));
            delay.insert(pip.to, to);
        }
        for sink in &netlist.signals[route.signal].sinks {
            let pin = &netlist.pins[*sink];
            let node = route
                .moved
                .iter()
                .find(|(moved, _)| moved == sink)
                .map(|(_, node)| *node)
                .or_else(|| {
                    placement
                        .site_of(pin.instance)
                        .and_then(|site| graph.sites[site].pin(&pin.role))
                });
            if let Some(d) = node.and_then(|n| delay.get(&n)) {
                wire[*sink] = *d;
            }
        }
    }
    let driver = |pin: usize| -> Option<usize> {
        netlist.pins[pin]
            .signal
            .and_then(|s| netlist.signals[s].driver)
    };
    // Each output's arrival, and for a combinational instance's outputs
    // the input it waited for. Worked out on demand, without recursion,
    // because a path may pass through thousands of tables.
    let mut arrival: Vec<Option<u64>> = vec![None; netlist.pins.len()];
    let mut latest_input: Vec<Option<usize>> = vec![None; netlist.pins.len()];
    let mut active = vec![false; netlist.instances.len()];
    let mut resolve = |start: usize, arrival: &mut Vec<Option<u64>>| {
        let mut stack = vec![start];
        while let Some(&out) = stack.last() {
            if arrival[out].is_some() {
                stack.pop();
                continue;
            }
            let instance = netlist.pins[out].instance;
            if !combinational(instance) {
                arrival[out] = Some(0);
                stack.pop();
                continue;
            }
            active[instance] = true;
            let inputs = netlist.instances[instance]
                .pins
                .iter()
                .copied()
                .filter(|p| !netlist.pins[*p].output && timed(*p));
            let mut pending = None;
            let mut best: Option<(u64, usize)> = None;
            for input in inputs {
                let from = driver(input).map_or(Some(0), |d| {
                    // A driver still being worked out is a loop: cut it.
                    if arrival[d].is_none() && active[netlist.pins[d].instance] {
                        Some(0)
                    } else {
                        arrival[d]
                    }
                });
                match from {
                    Some(at) => {
                        let at = at + wire[input];
                        if best.is_none_or(|(b, _)| at > b) {
                            best = Some((at, input));
                        }
                    }
                    None => pending = driver(input),
                }
            }
            if let Some(d) = pending {
                stack.push(d);
                continue;
            }
            let at = best.map_or(0, |(at, _)| at) + u64::from(timing.cell_delay);
            for pin in &netlist.instances[instance].pins {
                if netlist.pins[*pin].output {
                    arrival[*pin] = Some(at);
                    latest_input[*pin] = best.map(|(_, input)| input);
                }
            }
            active[instance] = false;
            stack.pop();
        }
    };
    let mut ends: Vec<(u64, usize)> = Vec::new();
    for (index, pin) in netlist.pins.iter().enumerate() {
        if pin.output || !timed(index) || combinational(pin.instance) {
            continue;
        }
        let Some(d) = driver(index) else { continue };
        resolve(d, &mut arrival);
        ends.push((arrival[d].unwrap_or(0) + wire[index], index));
    }
    ends.sort_by_key(|(at, pin)| (std::cmp::Reverse(*at), *pin));
    ends.into_iter()
        .take(count)
        .map(|(at, end)| {
            let mut path = vec![PathStep {
                pin: end,
                arrival: at,
            }];
            let mut input = end;
            while let Some(out) = driver(input) {
                path.push(PathStep {
                    pin: out,
                    arrival: arrival[out].unwrap_or(0),
                });
                // Back round a loop, the path stops where the analysis
                // cut it.
                let looped =
                    |next: usize| driver(next).is_some_and(|d| path.iter().any(|s| s.pin == d));
                match latest_input[out] {
                    Some(next) if !looped(next) => {
                        let from = driver(next).and_then(|d| arrival[d]).unwrap_or(0);
                        path.push(PathStep {
                            pin: next,
                            arrival: from + wire[next],
                        });
                        input = next;
                    }
                    _ => break,
                }
            }
            path.reverse();
            path
        })
        .collect()
}

/// What a signal rerouted for congestion alone keeps of its route
/// ([`RouteOptions::incremental`]): the branches of the sinks whose way
/// from the source crosses no overused node, as the tree a new search
/// starts from, with each node's delay from the source.
struct Kept {
    tree: BTreeMap<NodeId, f64>,
    pips: Vec<PipId>,
    moved: Vec<(usize, NodeId)>,
    /// Per sink, in `Terminals::sinks` order, whether it is still reached.
    connected: Vec<bool>,
}

/// [`Kept`] for `route`, with the occupancy as it stands — this signal's
/// own share included, so a node it alone holds is clear.
fn kept_part(
    graph: &RoutingGraph,
    geometry: &[Geometry],
    state: &State,
    route: &Route,
    terminals: &Terminals,
) -> Kept {
    let bad = |node: NodeId| state.usage[state.group[node as usize] as usize].occupancy > 1;
    let mut parent: FastMap<NodeId, PipId> = FastMap::default();
    for pip in &route.pips {
        parent.insert(graph.pip(*pip).to, *pip);
    }
    let mut keep: FastMap<NodeId, ()> = FastMap::default();
    let mut connected = vec![false; terminals.sinks.len()];
    let mut moved = Vec::new();
    // Where each moved sink ended: the first entry for its pin, as a scan
    // of the list for each sink found it.
    let mut ends: FastMap<usize, NodeId> = FastMap::default();
    for (pin, node) in &route.moved {
        ends.entry(*pin).or_insert(*node);
    }
    if !bad(route.source) {
        for (which, sink) in terminals.sinks.iter().enumerate() {
            let end = ends.get(&sink.pin).copied().unwrap_or(sink.node);
            let mut path = Vec::new();
            let mut node = end;
            let mut clear = true;
            while node != route.source {
                if bad(node) {
                    clear = false;
                    break;
                }
                path.push(node);
                match parent.get(&node) {
                    Some(pip) => node = graph.pip(*pip).from,
                    None => {
                        clear = false;
                        break;
                    }
                }
            }
            if clear {
                connected[which] = true;
                keep.extend(path.into_iter().map(|node| (node, ())));
                if end != sink.node {
                    moved.push((sink.pin, end));
                }
            }
        }
    }
    let mut tree = BTreeMap::from([(route.source, 0.0)]);
    let mut pips = Vec::new();
    for pip in &route.pips {
        let at = graph.pip(*pip);
        if keep.contains_key(&at.to) {
            let delay = tree.get(&at.from).copied().unwrap_or(0.0)
                + f64::from(geometry[at.to as usize].delay);
            tree.insert(at.to, delay);
            pips.push(*pip);
        }
    }
    Kept {
        tree,
        pips,
        moved,
        connected,
    }
}

/// What [`RouteOptions::start`] keeps of `route`, a route of the same signal
/// from a routing of another placement: the branches to the sinks it still
/// reaches as they are now, each ending on its own node or on the node of its
/// class it moved to, if that node is still of its pin's class, and crossing no
/// node `options` closes. `None` when the source is not the route's, or no
/// sink is reached.
fn start_part(
    graph: &RoutingGraph,
    geometry: &[Geometry],
    options: &RouteOptions,
    route: &Route,
    terminals: &Terminals,
) -> Option<Kept> {
    if route.source != terminals.source {
        return None;
    }
    let class = |node: NodeId| {
        options
            .equivalent
            .get(node as usize)
            .copied()
            .unwrap_or(u32::MAX)
    };
    let closed = |node: NodeId| options.closed.get(node as usize).copied().unwrap_or(false);
    let mut parent: FastMap<NodeId, PipId> = FastMap::default();
    for pip in &route.pips {
        parent.insert(graph.pip(*pip).to, *pip);
    }
    let mut keep: FastMap<NodeId, ()> = FastMap::default();
    let mut connected = vec![false; terminals.sinks.len()];
    let mut moved = Vec::new();
    let mut ends: Vec<NodeId> = Vec::new();
    for (which, sink) in terminals.sinks.iter().enumerate() {
        let end = match route.moved.iter().find(|(pin, _)| *pin == sink.pin) {
            Some((_, node)) if class(*node) != u32::MAX && class(*node) == class(sink.node) => {
                *node
            }
            Some(_) => continue,
            None => sink.node,
        };
        if ends.contains(&end) {
            continue;
        }
        let mut path = Vec::new();
        let mut node = end;
        let mut clear = true;
        while node != route.source {
            if closed(node) {
                clear = false;
                break;
            }
            path.push(node);
            match parent.get(&node) {
                Some(pip) => node = graph.pip(*pip).from,
                None => {
                    clear = false;
                    break;
                }
            }
        }
        if clear {
            connected[which] = true;
            ends.push(end);
            keep.extend(path.into_iter().map(|node| (node, ())));
            if end != sink.node {
                moved.push((sink.pin, end));
            }
        }
    }
    if !connected.iter().any(|c| *c) {
        return None;
    }
    let mut tree = BTreeMap::from([(route.source, 0.0)]);
    let mut pips = Vec::new();
    for pip in &route.pips {
        let at = graph.pip(*pip);
        if keep.contains_key(&at.to) {
            let delay = tree.get(&at.from).copied().unwrap_or(0.0)
                + f64::from(geometry[at.to as usize].delay);
            tree.insert(at.to, delay);
            pips.push(*pip);
        }
    }
    Some(Kept {
        tree,
        pips,
        moved,
        connected,
    })
}

/// How many pips forward [`contention`] looks for the cell pins a wire
/// serves. A control wire reaches its slice's pin in one or two.
const CONTROL_DEPTH: usize = 3;

/// Why an oversubscribed node could not be shared, when it is a wire the
/// cells of one tile have to agree about.
///
/// `oversubscribed node X24Y3/LSR1` is where this backend's distributed
/// RAM defect surfaced, and the message named a tile and not a cause.
/// `LSR1` is one of a logic tile's two set/reset wires; a
/// `TRELLIS_DPR16X4` joins its write enable to it with a `.fixed_conn`,
/// and a flip-flop of the same tile whose reset is a different net then
/// has nowhere to go. Nobody could have read that off the name.
///
/// Nothing here knows what an `LSR` is. What it asks is the question that
/// makes a wire a control wire on any family: **do several of this tile's
/// bels have a pin only reachable through it?** If two or more do, the
/// node is shared silicon rather than interconnect, and the answer says
/// which cells wanted it and which signals they wanted on it. Returns
/// `None` for an ordinary congested wire, where the honest answer is that
/// the design is too dense there and the placer is not at fault.
fn contention(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    routing: &Routing,
    node: NodeId,
) -> Option<String> {
    let tile = graph.wire(node).tile;
    // Everything this wire reaches without leaving the tile.
    let mut reached = vec![node];
    let mut from = 0usize;
    for _ in 0..CONTROL_DEPTH {
        let until = reached.len();
        for at in from..until {
            for pip in graph.outgoing(reached[at]) {
                let to = graph.pip(*pip).to;
                if graph.wire(to).tile == tile && !reached.contains(&to) {
                    reached.push(to);
                }
            }
        }
        from = until;
    }
    // The bel pins among them, and the cells sitting on those bels.
    let mut pins: Vec<(usize, &str)> = Vec::new();
    for (index, site) in graph.sites.iter().enumerate() {
        if site.tile != tile {
            continue;
        }
        for (role, wire) in &site.pins {
            if reached.contains(wire) && !pins.iter().any(|(s, r)| *s == index && *r == role) {
                pins.push((index, role.as_str()));
            }
        }
    }
    let bels = pins
        .iter()
        .map(|(site, _)| *site)
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    if bels < 2 {
        return None;
    }
    // And which signal each of the cells on them asked for.
    let mut wanted: Vec<String> = Vec::new();
    for (signal, route) in routing.routes.iter().enumerate() {
        if route.as_ref().is_none_or(|r| !r.nodes.contains(&node)) {
            continue;
        }
        let name = &netlist.signals[signal].name;
        let by = pins.iter().find_map(|(site, role)| {
            let instance = placement.instance_at(*site)?;
            netlist
                .pins
                .iter()
                .find(|pin| {
                    pin.instance == instance && pin.role == *role && pin.signal == Some(signal)
                })
                .map(|pin| {
                    format!(
                        "`{}`'s `{}` pin",
                        netlist.instances[instance].name, pin.role
                    )
                })
        });
        wanted.push(match by {
            Some(by) => format!("`{name}` for {by}"),
            None => format!("`{name}`"),
        });
    }
    if wanted.len() < 2 {
        return None;
    }
    Some(format!(
        "  {} is a control wire of X{}Y{}: {bels} of that tile's bels have a pin that can only be \
         reached through it, and {} signals were routed onto it — {}. A wire carries one signal, \
         so there are two ways out and a placement has to take one of them: give the cells that \
         share the tile the **same** signal on that pin, or put the ones that disagree in \
         **different tiles**. The placer rejects this arrangement before it is made \
         (`SiteRules` in `src/fpga/place.rs`), so a design that gets here has found a control \
         wire the architecture does not describe yet — say which one, it is a fabric fact and \
         not a budget.",
        graph.wire(node).full_name(),
        tile.0,
        tile.1,
        wanted.len(),
        wanted.join(" and "),
    ))
}

/// How many of the worst nodes [`occupants`] names the signals of.
const OCCUPANTS_NAMED: usize = 3;

/// The signals on an oversubscribed node and the cell pins each reaches
/// through it, for a node [`contention`] does not explain.
///
/// `worst at X12Y173/BYP_ALT7 (2 signals)` was a Husky Plus build that
/// cycled between the same two or three signals for sixty passes and
/// gave up: a wire with one way out, the bypass input of the slice beside
/// it, and two signals that each needed it. `contention` looks for pins
/// inside the node's own tile, and on the 7 series that pin is in the
/// next one. This says which signals and which pins, so that the cells
/// sharing the slice can be found. `None` when the node holds no route.
fn occupants(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    routing: &Routing,
    state: &State,
    node: NodeId,
) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    for (signal, route) in routing.routes.iter().enumerate() {
        let Some(route) = route.as_ref() else {
            continue;
        };
        if route.nodes.binary_search(&node).is_err() {
            continue;
        }
        // What the route reaches from the node, following its own pips.
        let mut below = vec![node];
        let mut grew = true;
        while grew {
            grew = false;
            for pip in &route.pips {
                let pip = graph.pip(*pip);
                if below.contains(&pip.from) && !below.contains(&pip.to) {
                    below.push(pip.to);
                    grew = true;
                }
            }
        }
        let mut sinks: Vec<String> = Vec::new();
        for &pin in &netlist.signals[signal].sinks {
            let ends = route
                .moved
                .iter()
                .find(|(p, _)| *p == pin)
                .map(|(_, n)| vec![*n]);
            let ends = match ends {
                Some(ends) => ends,
                None => nodes_of(netlist, graph, placement, pin).unwrap_or_default(),
            };
            if ends.iter().any(|end| below.contains(end)) {
                let at = &netlist.pins[pin];
                sinks.push(format!(
                    "`{}`'s `{}` pin",
                    netlist.instances[at.instance].name, at.role
                ));
            }
        }
        let name = &netlist.signals[signal].name;
        lines.push(if sinks.is_empty() {
            format!("`{name}`, passing through")
        } else {
            format!("`{name}` to {}", sinks.join(", "))
        });
    }
    if lines.is_empty() {
        return None;
    }
    // Whose it is, by `reserve_sink_entries`: the question a node like
    // this raises first, and one a route that would not converge with it
    // answered left unasked.
    let root = state.group[node as usize];
    let reserved = match state.owner.get(&root) {
        Some(&CONTESTED) => "; it is the only way into sinks of two signals".to_owned(),
        Some(owner) => format!(
            "; it is the only way into a sink of `{}`",
            netlist.signals[*owner].name
        ),
        None => "; it is no sink's only way in".to_owned(),
    };
    Some(format!(
        "  {} carries {}{reserved}",
        graph.wire(node).full_name(),
        lines.join("; and ")
    ))
}

/// The graph node one pin reaches, given where its instance was placed.
///
/// A role naming several wires gives the first of them, which is what a
/// *driver* is: a cell output drives one wire, and a bel that offered two
/// would be two nets. Sinks go through [`nodes_of`].
fn node_of(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    pin: usize,
) -> Result<NodeId, RouteError> {
    let pin = &netlist.pins[pin];
    let instance = &netlist.instances[pin.instance];
    let Some(site) = placement.site_of(pin.instance) else {
        return Err(RouteError::Unplaced {
            instance: instance.name.clone(),
        });
    };
    graph.sites[site].pin(&pin.role).ok_or(RouteError::NoNode {
        instance: instance.name.clone(),
        role: pin.role.clone(),
    })
}

/// Every graph node one pin reaches, given where its instance was placed.
fn nodes_of(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    pin: usize,
) -> Result<Vec<NodeId>, RouteError> {
    let pin = &netlist.pins[pin];
    let instance = &netlist.instances[pin.instance];
    let Some(site) = placement.site_of(pin.instance) else {
        return Err(RouteError::Unplaced {
            instance: instance.name.clone(),
        });
    };
    let nodes: Vec<NodeId> = graph.sites[site].pin_nodes(&pin.role).collect();
    if nodes.is_empty() {
        return Err(RouteError::NoNode {
            instance: instance.name.clone(),
            role: pin.role.clone(),
        });
    }
    Ok(nodes)
}

/// Takes a signal's route out of the occupancy counts.
fn rip_up(state: &mut State, routing: &mut Routing, signal: usize) {
    if let Some(route) = routing.routes[signal].take() {
        for root in state.roots(&route.nodes) {
            let slot = &mut state.usage[root as usize].occupancy;
            *slot = slot.saturating_sub(1);
        }
    }
}

/// Marks, for each sink, the nodes in front of it that are its only way
/// in, as that sink's signal's own: walking back from the sink node while a
/// node has one incoming pip, and the first node with more, which is where
/// every path to the sink has to pass.
///
/// PathFinder has no such notion, and on the Husky Plus it cost a route.
/// A flip-flop's data needed a slice's bypass input, `CLBLM_L_DX`, whose
/// only way in is `BYP_ALT7`; a clock enable of 2,267 sinks used the same
/// `BYP_ALT7` to reach `BYP_BOUNCE7` and from there a slice's enable that
/// two dozen wires reach. Each pass the enable was rerouted for congestion
/// elsewhere and took `BYP_ALT7` again, because every other way in was
/// dearer by then, and after 100 passes the route gave up with that one
/// node held twice. VPR reserves an input pin's feed for its net for the
/// same reason. Here it is a price ([`RESERVED_PENALTY`]) and not a bar:
/// a node in front of two signals' sinks is [`CONTESTED`] and favours
/// neither, so a placement that is wrong fails as it did. A sink whose
/// lookup-table input is interchangeable (`equivalent`) has other ways in
/// and reserves nothing.
fn reserve_sink_entries(
    graph: &RoutingGraph,
    terminals: &[Terminals],
    equivalent: &[u32],
    state: &mut State,
) {
    for terminals in terminals {
        for sink in &terminals.sinks {
            if equivalent
                .get(sink.node as usize)
                .is_some_and(|class| *class != u32::MAX)
            {
                continue;
            }
            let mut node = sink.node;
            for _ in 0..8 {
                let root = state.group[node as usize];
                state.reserved[root as usize / 64] |= 1 << (root % 64);
                let owner = state.owner.entry(root).or_insert(terminals.signal);
                if *owner != terminals.signal {
                    *owner = CONTESTED;
                }
                // The ways onto this piece of metal from another, into any
                // of its names: a join between two names of one wire is no
                // way in, and the way in may reach the other name.
                let mut names = vec![node];
                let mut at = 0;
                while at < names.len() && names.len() < 16 {
                    for pip in graph.incoming(names[at]) {
                        let from = graph.pip(*pip).from;
                        if state.group[from as usize] == root && !names.contains(&from) {
                            names.push(from);
                        }
                    }
                    at += 1;
                }
                // Nor is a wire nothing can be routed onto, a cell's own
                // output, unless it is this signal's: a flip-flop's data
                // has its slice's lookup table as a second way in, and for
                // a signal from anywhere else the bypass input is the only
                // one.
                let mut ways = names
                    .iter()
                    .flat_map(|name| graph.incoming(*name))
                    .map(|pip| graph.pip(*pip).from)
                    .filter(|from| state.group[*from as usize] != root)
                    .filter(|from| *from == terminals.source || !graph.incoming(*from).is_empty());
                match (ways.next(), ways.next()) {
                    (Some(from), None) => node = from,
                    _ => break,
                }
            }
        }
    }
}

/// Each graph node's **physical** node, as the smallest graph node id of
/// the metal it is part of.
///
/// A graph node is a wire *name in one tile*. On a 7-series part one piece
/// of metal has a different name in every tile it crosses, and the loader
/// joins those names with a free pip **each way** (`xray`'s module header,
/// mismatch 1), because the architecture has no other way to say it. To
/// the router those were separate nodes, each with a capacity of one
/// signal. For a wire driven only from its start that cost nothing, since
/// a second signal had no way on. **A long line is driven from either
/// end**, and the router put one signal on `LV0` and another on `LV18` of
/// the same `LV` -- 38 such pairs in one build of
/// `examples/basys3/iso_display.v`, every route individually valid, and on
/// the part the two signals shorted. One of them was the enable that
/// loads the terminal's output byte, so `8` printed as `0`.
///
/// So two nodes are one physical node when a free pip runs between them
/// **in both directions**: that is exactly what a join is. A fixed buffer
/// (`always` in a `ppips` file) or a site's own wiring is one-way and is
/// not merged -- its two ends really are two wires. On a family whose
/// architecture spells wires by span, and so declares no joins, every
/// node is its own physical node and this changes nothing.
pub fn physical_nodes(graph: &RoutingGraph) -> Vec<NodeId> {
    let n = graph.nodes.len();
    let mut parent: Vec<NodeId> = (0..n).map(|i| NodeId::try_from(i).unwrap_or(0)).collect();
    fn find(parent: &mut [NodeId], mut x: NodeId) -> NodeId {
        while parent[x as usize] != x {
            let up = parent[parent[x as usize] as usize];
            parent[x as usize] = up;
            x = up;
        }
        x
    }
    // Every free pip in the order the graph holds them, which reads the pips
    // front to back where walking each node's own read them scattered. The
    // order the joins are found in changes nothing: a component's root is its
    // least node, whichever join came first.
    for (index, pip) in graph.pips.iter().enumerate() {
        let index = PipId::try_from(index).unwrap_or(PipId::MAX);
        let (a, b) = (pip.from, pip.to);
        if b == a || !graph.pip_bits(index).is_empty() {
            continue;
        }
        // Already one piece of metal, so a join back changes nothing, and
        // looking for the way back is most of the cost.
        if find(&mut parent, a) == find(&mut parent, b) {
            continue;
        }
        let back = graph
            .outgoing(b)
            .iter()
            .any(|p| graph.pip(*p).to == a && graph.pip_bits(*p).is_empty());
        if back {
            let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
            if ra != rb {
                let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
                parent[hi as usize] = lo;
            }
        }
    }
    (0..n)
        .map(|i| find(&mut parent, NodeId::try_from(i).unwrap_or(0)))
        .collect()
}

/// Where one signal starts and where it has to get to, resolved onto the
/// graph once and reused by every iteration.
struct Terminals {
    /// The signal, as an index into [`Netlist::signals`].
    signal: usize,
    /// The node its driver reaches.
    source: NodeId,
    /// The nodes its sinks reach.
    sinks: Vec<Sink>,
}

/// One node a signal has to reach.
struct Sink {
    node: NodeId,
    /// `cell.port[bit]`, for diagnostics.
    name: String,
    /// The pin, as an index into [`Netlist::pins`]; one pin may reach
    /// several nodes.
    pin: usize,
}

/// Routes one signal onto a tree that starts at its source.
#[allow(clippy::too_many_arguments, reason = "the expansion's whole state")]
fn route_one(
    graph: &RoutingGraph,
    geometry: &[Geometry],
    edges: (&[u32], &[(PipId, NodeId)]),
    state: &State,
    scratch: &mut Scratch,
    terminals: &Terminals,
    kept: Option<Kept>,
    criticality: &[f64],
    present: f64,
    options: &RouteOptions,
    netlist: &Netlist,
    margin: Option<(u32, &mut Option<Bounds>)>,
) -> Result<(Route, bool), RouteError> {
    let source = terminals.source;
    let mut escaped = false;
    let signal = terminals.signal;
    scratch.signal = signal;
    // Each tree node's delay from the source, in cost units, which is
    // where a critical sink joining the tree there starts.
    let (mut tree, mut pips, mut moved, connected) = match kept {
        Some(kept) => (kept.tree, kept.pips, kept.moved, kept.connected),
        None => (
            BTreeMap::from([(source, 0.0)]),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
    };
    scratch.new_tree();
    for node in tree.keys() {
        scratch.hold(&state.group, *node);
    }
    let barred = !options
        .network_signals
        .get(signal)
        .copied()
        .unwrap_or(options.network_signals.is_empty());
    // The pins `RouteOptions::first` names, and then the most critical
    // sinks first, so that they have the tree's choice of trunk; with no
    // timing every criticality is zero and the order is the netlist's.
    let mut order: Vec<usize> = (0..terminals.sinks.len()).collect();
    let first = |sink: usize| options.first.get(terminals.sinks[sink].pin) == Some(&true);
    order.sort_by(|a, b| {
        let critical = |sink: usize| criticality.get(sink).copied().unwrap_or(0.0);
        first(*b)
            .cmp(&first(*a))
            .then_with(|| critical(*b).total_cmp(&critical(*a)))
    });
    // A net of many sinks starts each search from the part of its tree
    // near the sink rather than from all of it; see `HIGH_FANOUT`.
    let mut near = (barred && terminals.sinks.len() > HIGH_FANOUT).then(NearTree::default);
    if let Some(near) = &mut near {
        for node in tree.keys() {
            near.add(geometry, *node);
        }
    }
    // A data signal's searches stay in the box around its terminals; see
    // `RouteOptions::bounding_margin`. What the box is drawn round depends
    // on the terminals alone, so it is walked once per route and kept, and
    // only the margin is applied each pass: walking it again for every
    // signal every pass was a twentieth of a route.
    let mut bounds = margin.filter(|_| barred).map(|(margin, drawn)| {
        drawn
            .get_or_insert_with(|| Bounds::around(geometry, terminal_reach(graph, terminals), 0))
            .widened(margin)
    });
    for which in order {
        if connected.get(which).copied().unwrap_or(false) {
            continue;
        }
        let sink = &terminals.sinks[which];
        let critical = criticality.get(which).copied().unwrap_or(0.0);
        // A clock pin of a buffered clock is reached over the network alone:
        // see `RouteOptions::network_pins`.
        let strict =
            (!barred && options.network_pins.get(sink.pin) == Some(&true)).then_some(source);
        // A path that drives one piece of metal twice on its own is made
        // again without that piece: see `Scratch::holds`, which keeps it
        // off what the tree already drives.
        let mut kept_off: Vec<NodeId> = Vec::new();
        let path = loop {
            let mut path = None;
            // A critical search that gives up is made again as an uncritical
            // one: see `CRITICAL_SEARCH_BUDGET`.
            let search = |scratch: &mut Scratch,
                          seeds: &BTreeMap<NodeId, f64>,
                          bounds: Option<Bounds>|
             -> Option<Vec<PipId>> {
                let attempt = |scratch: &mut Scratch, critical: f64| {
                    let found = maze(
                        graph, geometry, edges, state, scratch, seeds, sink.node, critical,
                        present, options, barred, strict, bounds,
                    );
                    if found.is_some() || scratch.gave_up || options.equivalent.is_empty() {
                        return found;
                    }
                    // Every input it could end on is held by something at
                    // least as critical: the sink's own pin, whoever holds it.
                    scratch.own_sink = true;
                    let found = maze(
                        graph, geometry, edges, state, scratch, seeds, sink.node, critical,
                        present, options, barred, strict, bounds,
                    );
                    scratch.own_sink = false;
                    found
                };
                scratch.gave_up = false;
                let found = attempt(scratch, critical);
                if found.is_some() || !scratch.gave_up {
                    return found;
                }
                scratch.gave_up = false;
                scratch.gave_ups += 1;
                attempt(scratch, 0.0)
            };
            if let Some(near) = &near {
                let seeds = near.seeds(geometry, &tree, sink.node, source, critical);
                path = search(scratch, &seeds, bounds);
                // A search from part of the tree may cross a tree node it was
                // not started from, and taking that pip would give the node a
                // second driver. What joins the sink to the tree is the path
                // after the last tree node it reaches.
                if let Some(found) = &mut path
                    && let Some(last) = found
                        .iter()
                        .rposition(|pip| tree.contains_key(&graph.pip(*pip).to))
                {
                    found.drain(..=last);
                }
            }
            if path.is_none() {
                path = search(scratch, &tree, bounds);
            }
            if path.is_none() && bounds.is_some() {
                escaped = true;
                bounds = None;
                path = search(scratch, &tree, None);
            }
            match path {
                Some(found) if kept_off.len() < SECOND_ENTRY_RETRIES => {
                    match second_entry(graph, &state.group, &found) {
                        Some(root) => {
                            scratch.drive(root);
                            kept_off.push(root);
                        }
                        None => break Some(found),
                    }
                }
                other => break other,
            }
        };
        for root in kept_off {
            scratch.release(root);
        }
        let Some(path) = path else {
            return Err(RouteError::Unroutable {
                signal: netlist.signals[signal].name.clone(),
                sink: sink.name.clone(),
            });
        };
        if let Some(last) = path.last() {
            let end = graph.pip(*last).to;
            if end != sink.node {
                moved.push((sink.pin, end));
            }
        }
        for pip in path {
            let pip_ = graph.pip(pip);
            let delay = tree.get(&pip_.from).copied().unwrap_or(0.0)
                + f64::from(geometry[pip_.to as usize].delay);
            scratch.hold(&state.group, pip_.to);
            if tree.insert(pip_.to, delay).is_none()
                && let Some(near) = &mut near
            {
                near.add(geometry, pip_.to);
            }
            pips.push(pip);
        }
    }
    Ok((
        Route {
            signal,
            source,
            pips,
            nodes: tree.into_keys().collect(),
            moved,
        },
        escaped,
    ))
}

/// How many times one sink's search is made again for a path that
/// drives one piece of metal twice; see [`second_entry`]. After that the
/// path stands and [`Routing::verify`] refuses it.
const SECOND_ENTRY_RETRIES: usize = 4;

/// The first piece of metal ([`physical_nodes`]) that `path` drives
/// twice, if any: two of its pips entering one physical node from outside
/// it. See [`Scratch::holds`].
fn second_entry(graph: &RoutingGraph, group: &[NodeId], path: &[PipId]) -> Option<NodeId> {
    let mut entered: Vec<NodeId> = Vec::new();
    for pip in path {
        let pip = graph.pip(*pip);
        let root = group[pip.to as usize];
        if group[pip.from as usize] == root {
            continue;
        }
        if entered.contains(&root) {
            return Some(root);
        }
        entered.push(root);
    }
    None
}

/// The per-expansion arrays, reused across the sinks of one signal.
struct Scratch {
    /// Per graph node, what the search knows of it: see [`Reached`].
    reached: Vec<Reached>,
    generation: u32,
    /// Nodes taken off the queue, for [`RoutingReport::visited`].
    visited: u64,
    /// Nodes put on it, for [`RoutingReport::queued`].
    queued: u64,
    /// [`Timing::tile_delay`] in units of cost, or zero.
    tile_delay: f64,
    /// [`Timing::present_cap`], or infinity.
    present_cap: f64,
    /// [`Timing::present_cap_run`], or never.
    present_cap_run: u32,
    /// [`Timing::claim_inputs`], or never.
    claim_inputs: f64,
    /// Whether a search may end on its sink's own pin whoever holds it: set
    /// for the search made again when one held to [`State::claimed`] found
    /// no input it could end on.
    own_sink: bool,
    /// [`Timing::critical_astar`], or zero.
    critical_astar: f64,
    /// [`RouteOptions::uncritical_present_cap`], grown or lifted as it says.
    uncritical_cap: f64,
    /// [`Timing::search_budget`], or no limit.
    budget: u64,
    /// Whether the last search was a critical one that gave up at the
    /// budget.
    gave_up: bool,
    /// How many critical searches gave up, for [`RoutingReport::gave_up`].
    gave_ups: u64,
    /// The signal being routed, for [`State::reserved_against`].
    signal: usize,
    /// Per physical node ([`physical_nodes`]), one bit, set when the tree
    /// being built drives it: see [`Scratch::holds`]. A bit and not a
    /// generation stamp because the expansion reads it for every pip it
    /// relaxes, and a bit a node is a table a thirty-second the size, which
    /// stays in the cache where the stamps did not.
    held: Vec<u64>,
    /// The physical nodes whose bits in `held` the tree has set, to clear
    /// when the next one starts.
    held_list: Vec<NodeId>,
    /// Per graph node, [`Scratch::tree_mark`] when it is a node of that tree.
    in_tree: Vec<u32>,
    /// Which tree [`Scratch::in_tree`] is about.
    tree_mark: u32,
    /// The search's queue, kept between searches for its storage.
    queue: Queue,
}

/// A min-heap of `(estimate, node)`, four children a node: the part of a
/// [`Queue`] that holds what is below its floor.
///
/// It was the whole queue once: `std`'s `BinaryHeap` is binary, and on the
/// ChipWhisperer-Husky Plus the sifting in it was a fifth of the whole
/// build, half a billion pops of a queue millions long whose every level
/// is a cache miss. Four children a node is half the levels. What is popped
/// is the least entry, as it was: entries are ordered as tuples, and two
/// equal ones are the same entry, so the order things leave in does not
/// depend on how the heap is laid out.
///
/// Laying it out so that the four children of an entry are always one cache
/// line, 64-byte aligned blocks of four, gave the same bitstream and no
/// measurable time on the Husky Plus (1,721 s of route against 1,652 for the
/// plain vector beside it, 2026-11-09), so it is a plain vector.
#[derive(Default)]
struct Heap {
    items: Vec<(u64, NodeId)>,
}

impl Heap {
    /// Empties the heap, keeping its storage.
    fn clear(&mut self) {
        self.items.clear();
    }

    /// Whether it holds nothing.
    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Adds an entry.
    fn push(&mut self, item: (u64, NodeId)) {
        let mut at = self.items.len();
        self.items.push(item);
        while at > 0 {
            let parent = (at - 1) / 4;
            if self.items[parent] <= item {
                break;
            }
            self.items[at] = self.items[parent];
            at = parent;
        }
        self.items[at] = item;
    }

    /// The least entry, left in.
    fn peek(&self) -> Option<(u64, NodeId)> {
        self.items.first().copied()
    }

    /// Takes the least entry out.
    fn pop(&mut self) -> Option<(u64, NodeId)> {
        let last = self.items.pop()?;
        let Some(top) = self.items.first().copied() else {
            return Some(last);
        };
        // The hole the top leaves goes down to the bottom by the least
        // child, without asking at each level whether `last` would do
        // there, and `last` then comes up from the bottom, which is
        // seldom more than a level: it was a leaf. Fewer comparisons on
        // the way down than sifting `last` itself, which is what `std`'s
        // heap does too.
        let len = self.items.len();
        let mut at = 0;
        loop {
            let first = 4 * at + 1;
            let least = if let Some(kids) = self.items.get(first..first + 4) {
                // A pair of pairs, so the comparisons do not wait on
                // one another.
                let low = if kids[1] < kids[0] { 1 } else { 0 };
                let high = if kids[3] < kids[2] { 3 } else { 2 };
                first + if kids[high] < kids[low] { high } else { low }
            } else if first < len {
                let mut least = first;
                for child in first + 1..len {
                    if self.items[child] < self.items[least] {
                        least = child;
                    }
                }
                least
            } else {
                break;
            };
            self.items[at] = self.items[least];
            at = least;
        }
        while at > 0 {
            let parent = (at - 1) / 4;
            if self.items[parent] <= last {
                break;
            }
            self.items[at] = self.items[parent];
            at = parent;
        }
        self.items[at] = last;
        Some(top)
    }
}

/// The expansion's min-queue of `(estimate, node)`: what is popped is always
/// the least entry, entries ordered as tuples.
///
/// Two equal entries are the same entry, so any structure that pops the least
/// pops in the same order, and the routing does not depend on which one it
/// is. This one is a *radix heap* (Ahuja, Mehlhorn, Orlin and Tarjan, 1990,
/// quoted) with a [`Heap`] beside it. A radix heap files an entry in the
/// bucket of the highest bit in which it differs from its *floor*, the least
/// entry it holds once a pop has settled it, so a push is an append and a pop
/// rarely more than a scan of one bucket; but it needs every entry pushed to
/// be no less than that floor. An A\* search's estimate is not always that:
/// the weighted estimate is not consistent, and 14 % of `regfile_alu`'s
/// pushes were below the entry last popped. Such an entry is below
/// everything the radix part holds, so it goes on the heap beside it, which
/// stays small because what is on it is popped next; a pop takes the lesser of
/// the two parts' least.
///
/// It replaced the four-way heap alone, which on the ChipWhisperer-Husky Plus
/// was a third of the route, a queue millions long whose every level is a
/// cache miss (2026-11-09).
#[derive(Default)]
struct Queue {
    /// The entries below `floor`.
    below: Heap,
    /// No entry of `buckets` is less; see [`Queue::settle`].
    floor: u128,
    /// Bucket `b` holds the entries whose highest bit differing from
    /// `floor` is bit `b - 1`; bucket 0 those equal to it.
    buckets: Vec<Vec<(u64, NodeId)>>,
    /// Which buckets hold anything, a bit each.
    occupied: [u64; 3],
    /// How many entries the buckets hold.
    filed: usize,
}

/// A [`Queue`] entry as one number, ordered as the tuple is.
fn queue_key(item: (u64, NodeId)) -> u128 {
    (u128::from(item.0) << 32) | u128::from(item.1)
}

impl Queue {
    /// Empties the queue, keeping its storage.
    fn clear(&mut self) {
        self.below.clear();
        for (word, bits) in self.occupied.iter_mut().enumerate() {
            while *bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                *bits &= *bits - 1;
                self.buckets[word * 64 + bit].clear();
            }
        }
        self.floor = 0;
        self.filed = 0;
    }

    /// The bucket of `key`, which is no less than the floor.
    fn bucket(&self, key: u128) -> usize {
        128 - (key ^ self.floor).leading_zeros() as usize
    }

    /// Files an entry no less than the floor in its bucket.
    fn file(&mut self, item: (u64, NodeId)) {
        let bucket = self.bucket(queue_key(item));
        if self.buckets.len() <= bucket {
            self.buckets.resize_with(129, Vec::new);
        }
        self.buckets[bucket].push(item);
        self.occupied[bucket / 64] |= 1 << (bucket % 64);
        self.filed += 1;
    }

    /// Adds an entry.
    fn push(&mut self, item: (u64, NodeId)) {
        // With both parts empty the floor may go anywhere, and it goes to the
        // entry, so that a search starts with an empty heap beside it.
        if self.filed == 0 && self.below.is_empty() {
            self.floor = queue_key(item);
        }
        if queue_key(item) < self.floor {
            self.below.push(item);
        } else {
            self.file(item);
        }
    }

    /// Makes the floor the least entry the buckets hold, and bucket 0 hold it,
    /// when they hold anything: the lowest bucket that holds anything is
    /// emptied and its entries filed again against the new floor, each in a
    /// lower bucket than it was.
    fn settle(&mut self) {
        if self.filed == 0 || self.occupied[0] & 1 != 0 {
            return;
        }
        let Some(lowest) = (0..3).find_map(|word| {
            let bits = self.occupied[word];
            (bits != 0).then(|| word * 64 + bits.trailing_zeros() as usize)
        }) else {
            return;
        };
        let entries = std::mem::take(&mut self.buckets[lowest]);
        self.occupied[lowest / 64] &= !(1 << (lowest % 64));
        self.filed -= entries.len();
        if let Some(least) = entries.iter().map(|item| queue_key(*item)).min() {
            self.floor = least;
        }
        for item in &entries {
            self.file(*item);
        }
        // The storage goes back, empty, so the bucket keeps its capacity.
        let mut entries = entries;
        entries.clear();
        self.buckets[lowest] = entries;
    }

    /// Takes the least entry out.
    fn pop(&mut self) -> Option<(u64, NodeId)> {
        self.settle();
        let below = self.below.peek();
        if self.filed == 0 || below.is_some_and(|item| queue_key(item) < self.floor) {
            return self.below.pop();
        }
        let item = self.buckets[0].pop()?;
        self.filed -= 1;
        if self.buckets[0].is_empty() {
            self.occupied[0] &= !1;
        }
        Some(item)
    }
}

impl Scratch {
    fn new(nodes: usize) -> Self {
        Scratch {
            reached: vec![Reached::default(); nodes],
            generation: 0,
            visited: 0,
            queued: 0,
            tile_delay: 0.0,
            present_cap: f64::INFINITY,
            present_cap_run: u32::MAX,
            claim_inputs: f64::INFINITY,
            own_sink: false,
            critical_astar: 0.0,
            uncritical_cap: f64::INFINITY,
            budget: u64::MAX,
            gave_up: false,
            gave_ups: 0,
            signal: 0,
            held: vec![0; nodes.div_ceil(64)],
            held_list: Vec::new(),
            in_tree: vec![0; nodes],
            tree_mark: 0,
            queue: Queue::default(),
        }
    }

    /// Starts a new tree: nothing is held.
    fn new_tree(&mut self) {
        for root in self.held_list.drain(..) {
            self.held[root as usize / 64] &= !(1 << (root % 64));
        }
        self.tree_mark = self.tree_mark.wrapping_add(1);
        if self.tree_mark == 0 {
            self.in_tree.fill(0);
            self.tree_mark = 1;
        }
    }

    /// Files `node` as part of the tree, and its piece of metal as driven.
    fn hold(&mut self, group: &[NodeId], node: NodeId) {
        self.in_tree[node as usize] = self.tree_mark;
        self.drive(group[node as usize]);
    }

    /// Marks the physical node `root` as driven by the tree.
    fn drive(&mut self, root: NodeId) {
        self.held[root as usize / 64] |= 1 << (root % 64);
        self.held_list.push(root);
    }

    /// Marks the physical node `root` as not driven by the tree after all.
    fn release(&mut self, root: NodeId) {
        self.held[root as usize / 64] &= !(1 << (root % 64));
    }

    /// Whether the tree drives the physical node `root`.
    fn drives(&self, root: NodeId) -> bool {
        self.held[root as usize / 64] >> (root % 64) & 1 != 0
    }

    /// Whether a pip from `from` into `to` would drive, a second time, a
    /// piece of metal the tree already drives.
    ///
    /// A 7-series long line is one wire with a name in every tile it
    /// crosses, and its two ends are both inputs: `LV0` at one end and
    /// `LV18` eighteen rows away. A high-fanout search starts from part of
    /// its tree ([`NearTree`]), and on the Husky Plus one such search for
    /// the write data's bit 2 found `LV18` free while the tree already
    /// drove the line at `LV0`, so it drove it again from a branch that
    /// had itself come off that line: two drivers on one wire, one fed
    /// from the other. Every register written through that line read the
    /// bit as a one whatever was written. Entering a tree node itself is
    /// not this: the path is cut there (see `route_one`), and the line's
    /// own joins (`group[from] == group[to]`) drive nothing.
    /// `from_root` and `root` are `from`'s and `to`'s physical nodes, which
    /// the caller has already read.
    fn holds(&self, from_root: NodeId, to: NodeId, root: NodeId) -> bool {
        self.drives(root) && from_root != root && self.in_tree[to as usize] != self.tree_mark
    }

    fn start(&mut self) {
        self.generation += 1;
    }

    fn cost_of(&self, node: NodeId) -> f64 {
        let reached = &self.reached[node as usize];
        if reached.stamp == self.generation {
            reached.cost
        } else {
            f64::INFINITY
        }
    }

    /// The estimate this node was last queued under, or infinity.
    fn estimate_of(&self, node: NodeId) -> f64 {
        let reached = &self.reached[node as usize];
        if reached.stamp == self.generation {
            reached.estimate
        } else {
            f64::INFINITY
        }
    }

    /// The pip the search last reached this node by.
    fn from(&self, node: NodeId) -> PipId {
        self.reached[node as usize].from
    }

    fn set(&mut self, node: NodeId, cost: f64, estimate: f64, from: PipId) {
        self.reached[node as usize] = Reached {
            cost,
            estimate,
            from,
            stamp: self.generation,
        };
    }
}

/// What a search knows of one node, together so that reading it is one
/// cache line rather than four: the search relaxes billions of pips on a
/// large die, and each relaxation reads its node's. Measured on one
/// ChipWhisperer-Husky Plus placement it saved little: 1,732 s against
/// 1,765 s for the same 4.44 billion visits (2026-10-30), which is within
/// what the machine's load moves a route by.
#[derive(Clone, Copy, Debug, Default)]
struct Reached {
    cost: f64,
    /// The cost plus the distance estimate, so that a stale queue entry is
    /// recognised by one comparison rather than by estimating the distance
    /// again. The expansion pops half a billion nodes for one design here.
    estimate: f64,
    from: PipId,
    /// [`Scratch::generation`] when this was written; anything else is a
    /// node the current search has not reached.
    stamp: u32,
}

/// The most sinks a net may have and still start every search from its
/// whole tree.
///
/// A sink's search is seeded with every node of the tree built so far, so
/// a net of `k` sinks pushes and expands `O(k)` nodes per sink and
/// `O(k^2)` in all: the ChipWhisperer-Husky's resets, thousands of sinks
/// on general routing, made one routing pass take longer than the rest of
/// the build together. Above this a search starts from the tree nodes
/// near its sink ([`NearTree`]), as VPR's high-fanout routing does, and
/// falls back to the whole tree when that finds nothing. Below it nothing
/// changed, and every design the golden routes pin is below it.
///
/// **Only a signal kept off [`RouteOptions::network`] does this.** A clock
/// net's tree near a sink is clock leaves, and on a 7-series a leaf also
/// drives the slices' bypass inputs: seeded from them, the clock found its
/// way to its pins through `BYP_ALT` wires the data needed, and a shift
/// register that had routed in a few iterations no longer converged in
/// forty (`the_placed_design_keeps_every_pin_on_the_signal_the_netlist_names`,
/// six `BYP_ALT` nodes shared). From its whole tree the clock comes down
/// its own row. A family with no network bars nothing, so for it nothing
/// changed at all.
const HIGH_FANOUT: usize = 64;

/// The tree nodes a high-fanout search starts from at least, before the
/// box around its sink stops growing.
const NEAR_SEEDS: usize = 16;

/// The side of [`NearTree`]'s bins, in tiles.
const NEAR_BIN: u32 = 4;

/// A routing tree's nodes binned by where they are, so that the part near
/// a sink can be found without looking at the rest; see [`HIGH_FANOUT`].
#[derive(Default)]
struct NearTree {
    /// Bin `(x / NEAR_BIN, y / NEAR_BIN)` to the nodes reaching it. A wire
    /// is filed under every bin it spans.
    bins: FastMap<(u32, u32), Vec<NodeId>>,
    /// Nodes that reach every tile, which are near everything.
    everywhere: Vec<NodeId>,
}

impl NearTree {
    /// Files `node`.
    fn add(&mut self, geometry: &[Geometry], node: NodeId) {
        let at = &geometry[node as usize];
        if at.global {
            self.everywhere.push(node);
            return;
        }
        let ends = |start: u32, span: i32| {
            let end = u32::try_from(i64::from(start) + i64::from(span)).unwrap_or(0);
            (start.min(end) / NEAR_BIN, start.max(end) / NEAR_BIN)
        };
        let (x0, x1) = ends(at.tile.0, at.span.0);
        let (y0, y1) = ends(at.tile.1, at.span.1);
        for bx in x0..=x1 {
            for by in y0..=y1 {
                self.bins.entry((bx, by)).or_default().push(node);
            }
        }
    }

    /// Where a search for `sink` starts in a net of many sinks: the tree
    /// near it ([`NearTree::around`]), and, for a sink with any
    /// criticality, the source too, at no delay. Seeded only from the tree
    /// near it, a critical sink had to join whatever branch was close,
    /// however far that branch had come, and on the ChipWhisperer-Husky
    /// Plus the write data's broadcast to every register took 21 ns to a
    /// register 78 tiles from its driver. Uncritical, the far source would
    /// be a seed the search seldom expands, and is left out.
    fn seeds(
        &self,
        geometry: &[Geometry],
        tree: &BTreeMap<NodeId, f64>,
        sink: NodeId,
        source: NodeId,
        critical: f64,
    ) -> BTreeMap<NodeId, f64> {
        let mut seeds = self.around(geometry, tree, sink);
        if critical > 0.0 {
            seeds.entry(source).or_insert(0.0);
        }
        seeds
    }

    /// The tree nodes within a box around `sink`, with their delays from
    /// `tree`: the box doubles until it holds [`NEAR_SEEDS`] of them or
    /// every bin there is.
    fn around(
        &self,
        geometry: &[Geometry],
        tree: &BTreeMap<NodeId, f64>,
        sink: NodeId,
    ) -> BTreeMap<NodeId, f64> {
        let (sx, sy) = geometry[sink as usize].tile;
        let (cx, cy) = (sx / NEAR_BIN, sy / NEAR_BIN);
        let mut out: BTreeMap<NodeId, f64> = self
            .everywhere
            .iter()
            .map(|n| (*n, tree.get(n).copied().unwrap_or(0.0)))
            .collect();
        let mut radius = 0u32;
        let mut inside: Option<u32> = None;
        let mut scanned = 0usize;
        loop {
            // Only the bins the box grew by are new: farther than the last
            // box reached and within this one.
            for bx in cx.saturating_sub(radius)..=cx + radius {
                for by in cy.saturating_sub(radius)..=cy + radius {
                    let distance = bx.abs_diff(cx).max(by.abs_diff(cy));
                    if inside.is_some_and(|last| distance <= last) {
                        continue;
                    }
                    if let Some(nodes) = self.bins.get(&(bx, by)) {
                        scanned += 1;
                        for node in nodes {
                            out.insert(*node, tree.get(node).copied().unwrap_or(0.0));
                        }
                    }
                }
            }
            if out.len() >= NEAR_SEEDS || scanned >= self.bins.len() {
                return out;
            }
            inside = Some(radius);
            radius = if radius == 0 { 1 } else { radius * 2 };
        }
    }
}

/// How many pips of each wire the walk that draws a box follows; see
/// [`terminal_reach`]. A pin has a few dozen at most, a wire in the
/// interconnect a few dozen more, so this bounds the walk without cutting
/// it short anywhere it matters.
const BOX_HOP_FAN: usize = 64;

/// How many nodes [`terminal_reach`] follows along bit-less pips from one
/// node before it stops: a wire's pieces, one a tile, are joined by them,
/// and the longest 7-series wire has about twenty; a global net, joined
/// across the die, would otherwise take the walk everywhere.
const BOX_JOIN_LIMIT: usize = 256;

/// The terminals of a signal and the wires two programmable hops from
/// each, outwards from the source and inwards to the sinks, which is what
/// its box is drawn round. A pin's own tile is not always where the
/// interconnect that serves it is: drawn round the tiles alone, the box
/// left a 7-series MMCM's DRP pins outside it, and their searches failed
/// and flooded it.
///
/// **A hop is a pip with bits.** The bit-less pips that join a wire's
/// pieces in neighbouring tiles are followed without being counted. When
/// they were counted, two hops back from an MMCM's `daddr0` on the
/// XC7A100T reached three nodes, all in the CMT and its interface tiles
/// (x 7–8, y 43–44), and not one programmable pip; the interconnect that
/// serves the pin spans x 2–12 and y 43–53. Every search for the Husky
/// Plus's glitch MMCMs' DRP signals failed inside its box and was made
/// again across the die, visiting up to 23 million nodes for a signal of
/// two sinks.
fn terminal_reach(graph: &RoutingGraph, terminals: &Terminals) -> impl Iterator<Item = NodeId> {
    let mut nodes: Vec<NodeId> = Vec::new();
    let walk = |start: NodeId, forward: bool, nodes: &mut Vec<NodeId>| {
        let step = |node: NodeId| {
            let pips = if forward {
                graph.outgoing(node)
            } else {
                graph.incoming(node)
            };
            pips.iter().take(BOX_HOP_FAN).map(move |pip| {
                let pip = *pip;
                let p = graph.pip(pip);
                (
                    if forward { p.to } else { p.from },
                    graph.pip_bits(pip).is_empty(),
                )
            })
        };
        let mut seen: HashSet<NodeId> = HashSet::new();
        seen.insert(start);
        nodes.push(start);
        let mut frontier = vec![start];
        for round in 0..=2 {
            // The whole of each frontier node's wire, along its joins.
            let mut joined = frontier.clone();
            let mut k = 0;
            while k < joined.len() && joined.len() < frontier.len() + BOX_JOIN_LIMIT {
                let node = joined[k];
                k += 1;
                for (next, join) in step(node) {
                    if join && seen.insert(next) {
                        nodes.push(next);
                        joined.push(next);
                    }
                }
            }
            // Then one programmable hop from any of it, but for the last
            // wire, which is the end of the second hop.
            if round == 2 {
                break;
            }
            let mut next_frontier = Vec::new();
            for node in &joined {
                for (next, join) in step(*node) {
                    if !join && seen.insert(next) {
                        nodes.push(next);
                        next_frontier.push(next);
                    }
                }
            }
            frontier = next_frontier;
        }
    };
    walk(terminals.source, true, &mut nodes);
    for sink in &terminals.sinks {
        walk(sink.node, false, &mut nodes);
    }
    nodes.into_iter()
}

/// How many tiles a signal's box grows by after each pass that leaves it
/// on an overused node.
///
/// A box of three tiles is VPR's, and VPR grows a net's box when its route
/// reaches the edge; this grows it when the route is still congested,
/// which is the case that matters. On the ChipWhisperer-Husky the route
/// fell to about 110 overused nodes by the 43rd pass and stayed there:
/// the last congested signals, in one crowded stretch of the die, had no
/// uncongested path inside their boxes, and a box widens only when a
/// search finds no path at all, which a congested path never is. It
/// converged at the 87th pass after 4,383 s of routing; growing the box,
/// at the 48th after 2,781 s, from the same placement.
const BOX_GROWTH: u32 = 1;

/// The tiles a search may enter; see [`RouteOptions::bounding_margin`].
#[derive(Clone, Copy, Debug)]
struct Bounds {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
}

impl Bounds {
    /// The box around `nodes`, widened by `margin` tiles.
    fn around(geometry: &[Geometry], nodes: impl Iterator<Item = NodeId>, margin: u32) -> Bounds {
        let mut b = Bounds {
            x0: u32::MAX,
            y0: u32::MAX,
            x1: 0,
            y1: 0,
        };
        for node in nodes {
            if geometry[node as usize].global {
                continue;
            }
            let (x, y) = geometry[node as usize].tile;
            b.x0 = b.x0.min(x);
            b.y0 = b.y0.min(y);
            b.x1 = b.x1.max(x);
            b.y1 = b.y1.max(y);
        }
        b.widened(margin)
    }

    /// The box widened by `margin` tiles each way, short of the edges of
    /// the coordinates. Widening by `a` and then by `b` is widening by
    /// `a + b`, short of those edges, so a box drawn with no margin and
    /// widened later is the box drawn with the margin.
    fn widened(self, margin: u32) -> Bounds {
        Bounds {
            x0: self.x0.saturating_sub(margin),
            y0: self.y0.saturating_sub(margin),
            x1: self.x1.saturating_add(margin),
            y1: self.y1.saturating_add(margin),
        }
    }

    /// Whether any tile `at` reaches is inside.
    fn touches(&self, at: &Geometry) -> bool {
        if at.global {
            return true;
        }
        let ends = |start: u32, span: i32| {
            let end = u32::try_from(i64::from(start) + i64::from(span)).unwrap_or(0);
            (start.min(end), start.max(end))
        };
        let (x0, x1) = ends(at.tile.0, at.span.0);
        let (y0, y1) = ends(at.tile.1, at.span.1);
        x1 >= self.x0 && x0 <= self.x1 && y1 >= self.y0 && y0 <= self.y1
    }
}

/// The base cost the distance estimate scales by at a node: its own, but
/// one for a node that costs nothing. A free node is the rest of a wire
/// already paid for (`XrayFabric::node_costs`, the UltraScale+ flow's
/// `Board::node_bases`), and the journey from it costs what any other
/// wire's does; scaled by its zero, every piece of every wire looked as
/// if it stood on the sink.
fn heuristic_base(base: f32) -> f32 {
    if base == 0.0 { 1.0 } else { base }
}

/// A short search backwards over incoming pips. A costly last hop
/// (a held mux, for example) can make the forward search visit nearly
/// the whole die before taking that hop. From the pins that price is
/// paid first. Join the two searches where the sum of the prefix and
/// suffix costs is lowest among the nodes examined.
///
/// Only data searches barred from the clock network use this. Traversing
/// a pip backwards still charges and tests its forward destination. The
/// suffix is stored separately so a miss cannot disturb the forward path.
#[allow(
    clippy::too_many_arguments,
    reason = "the forward expansion's state and goals"
)]
fn reverse_join(
    graph: &RoutingGraph,
    geometry: &[Geometry],
    state: &State,
    scratch: &Scratch,
    bounds: Option<Bounds>,
    targets: impl Iterator<Item = NodeId>,
    price: impl Fn(&Geometry, Usage) -> f64,
    limit: u64,
) -> (u64, u64, Option<(NodeId, Vec<PipId>)>) {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let mut queue = BinaryHeap::new();
    let mut tail = FastMap::default();
    let (mut popped, mut pushed) = (0, 0);
    for node in targets {
        tail.insert(node, (0.0, PipId::MAX));
        queue.push(Reverse((score(0.0), node)));
        pushed += 1;
    }
    let mut best = f64::INFINITY;
    let mut meeting = None;
    while popped < limit.min(2048) {
        let Some(Reverse((key, node))) = queue.pop() else {
            break;
        };
        popped += 1;
        let cost = tail[&node].0;
        if key != score(cost) {
            continue;
        }
        if cost >= best {
            break;
        }
        let total = cost + scratch.cost_of(node);
        if total < best {
            best = total;
            meeting = Some(node);
        }
        // Joining a tree node is legal. Following another incoming
        // pip past it could give a slow branch a second driver.
        if scratch.in_tree[node as usize] == scratch.tree_mark {
            continue;
        }
        let at = &geometry[node as usize];
        if at.reserved || at.closed || bounds.is_some_and(|b| !b.touches(at)) {
            continue;
        }
        let candidate = cost + price(at, state.usage[at.root as usize]);
        if candidate >= best {
            continue;
        }
        for &pip in graph.incoming(node) {
            let from = graph.pip(pip).from;
            if scratch.holds(geometry[from as usize].root, node, at.root) {
                continue;
            }
            let entry = tail.entry(from).or_insert((f64::INFINITY, PipId::MAX));
            if candidate < entry.0 {
                *entry = (candidate, pip);
                queue.push(Reverse((score(candidate), from)));
                pushed += 1;
            }
        }
    }
    let joined = meeting.map(|start| {
        let mut path = Vec::new();
        let mut node = start;
        while let Some(&(_, pip)) = tail.get(&node) {
            if pip == PipId::MAX {
                break;
            }
            path.push(pip);
            node = graph.pip(pip).to;
        }
        (start, path)
    });
    (popped, pushed, joined)
}

/// A\* from every node of `tree` to `sink`, returning the pips of the
/// path from the tree to the sink, nearest the tree first.
#[allow(clippy::too_many_arguments, reason = "the expansion's whole state")]
fn maze(
    graph: &RoutingGraph,
    geometry: &[Geometry],
    edges: (&[u32], &[(PipId, NodeId)]),
    state: &State,
    scratch: &mut Scratch,
    tree: &BTreeMap<NodeId, f64>,
    sink: NodeId,
    critical: f64,
    present: f64,
    options: &RouteOptions,
    barred: bool,
    strict: Option<NodeId>,
    bounds: Option<Bounds>,
) -> Option<Vec<PipId>> {
    let slack = 1.0 - critical;
    let target = geometry[sink as usize].tile;
    // The per-tile charge is scaled by the node's own base cost, because
    // the estimate has to stay below what the rest of the journey really
    // costs and on a fabric with a cheap wire class it would not. A clock
    // network node costs a twentieth of an ordinary wire
    // (`RouteOptions::node_base`), so charging a full tile of distance for
    // standing on one is twenty times too much — enough to make the search
    // walk past the network and build a clock tree out of data wires, which
    // is exactly what it did before this line. With a uniform base this is
    // what it always was.
    let tile_delay = scratch.tile_delay;
    let astar_weight = estimate_weight(critical, scratch.critical_astar, options.astar_weight);
    // A data signal's estimate is read off the lookahead where it has one:
    // see `RouteOptions::lookahead`.
    let ahead = state.lookahead.as_ref().filter(|_| barred);
    let heuristic = |node: NodeId| -> f64 {
        let geometry = &geometry[node as usize];
        let (x, y) = geometry.nearest_tile(target.0, target.1);
        let distance = u64::from(x.abs_diff(target.0)) + u64::from(y.abs_diff(target.1));
        let delay = if tile_delay > 0.0 {
            tile_delay
        } else {
            f64::from(geometry.delay)
        };
        let flat = astar_weight
            * distance as f64
            * (slack * f64::from(heuristic_base(geometry.base)) + critical * delay);
        // Where the lookahead has the node, the larger of the two: the table
        // knows the last hops into a sink and which wires head away from it,
        // and the flat charge is the greedier far from it, which is what kept
        // the searches narrow before there was a table.
        if let Some(ahead) = ahead
            && let Some([base, delay]) = ahead.estimate(geometry.ahead, geometry.ahead_at, target)
        {
            let read = options.lookahead * (slack * f64::from(base) + critical * f64::from(delay));
            return flat.max(read);
        }
        flat
    };

    scratch.start();
    // The queue's storage is the last search's, so that a search does not
    // grow a new one from nothing: it is put back below.
    let mut heap = std::mem::take(&mut scratch.queue);
    heap.clear();
    for (node, delay) in tree {
        let start = critical * delay;
        let estimate = start + heuristic(*node);
        scratch.set(*node, start, estimate, PipId::MAX);
        heap.push((score(estimate), *node));
    }
    let (reach_start, reach) = edges;
    let mut reached = false;
    // The node the search ended on: the sink's own, or one of its class
    // that nobody holds; see `RouteOptions::equivalent`. A node already in
    // this signal's tree is its own other input and is not a new one.
    let class = options
        .equivalent
        .get(sink as usize)
        .copied()
        .unwrap_or(u32::MAX);
    // A held input of the class is taken only by a search more critical than
    // the connection that holds it, the sink's own included: two as critical
    // as each other would otherwise take it from each other every pass, the
    // one on its own pin and the one that claimed it, for as long as the
    // delay between the pins outweighs the congestion (`State::claimed`).
    // The sink's own pin is still the end of a search that has found no
    // other (`Scratch::own_sink`).
    let claims = critical >= scratch.claim_inputs;
    let own_sink = class == u32::MAX || scratch.own_sink;
    let signal = scratch.signal;
    let interchangeable = |node: NodeId| {
        class != u32::MAX
            && options.equivalent.get(node as usize) == Some(&class)
            && (state.usage[state.group[node as usize] as usize].occupancy == 0
                || match state.held_at(node, signal) {
                    Some(held) => claims && critical > held,
                    None => claims || node == sink,
                })
            && !tree.contains_key(&node)
    };
    let present_cap = scratch.present_cap;
    let present_cap_run = scratch.present_cap_run;
    let uncritical_cap = scratch.uncritical_cap;
    let price = |at: &Geometry, usage: Usage| {
        let step = if critical > 0.0 {
            let cap = if usage.overused_for >= present_cap_run {
                f64::INFINITY
            } else {
                present_cap
            };
            slack * usage.cost(at.base, present.min(cap)) + critical * f64::from(at.delay)
        } else {
            usage.cost(at.base, present.min(uncritical_cap))
        };
        if state.reserved_against(at.root, signal) {
            step * RESERVED_PENALTY
        } else {
            step
        }
    };
    let target_pin = |node| (node == sink && own_sink) || interchangeable(node);
    let mut suffix = Vec::new();
    let mut end = sink;
    let first = scratch.visited;
    while let Some((estimate, node)) = heap.pop() {
        scratch.visited += 1;
        if critical > 0.0 && scratch.visited - first > scratch.budget {
            scratch.gave_up = true;
            scratch.queue = heap;
            return None;
        }
        if barred && scratch.visited - first == options.reverse_after {
            let pins = state
                .class_nodes
                .get(&class)
                .map_or(std::slice::from_ref(&sink), Vec::as_slice);
            let limit = if critical > 0.0 {
                scratch.budget.saturating_sub(scratch.visited - first)
            } else {
                u64::MAX
            };
            let (popped, pushed, join) = reverse_join(
                graph,
                geometry,
                state,
                scratch,
                bounds,
                pins.iter().copied().filter(|n| target_pin(*n)),
                price,
                limit,
            );
            scratch.visited += popped;
            scratch.queued += pushed;
            if let Some((meeting, tail)) = join {
                end = meeting;
                suffix = tail;
                reached = true;
                break;
            }
        }
        if estimate > score(scratch.estimate_of(node)) {
            continue;
        }
        if target_pin(node) {
            reached = true;
            end = node;
            break;
        }
        let here = scratch.cost_of(node);
        let from = &geometry[node as usize];
        let run = reach_start[node as usize] as usize..reach_start[node as usize + 1] as usize;
        // What every pip reaches is read first, a few at a time, and then
        // the pips are relaxed: the reads of one pip's node and of its
        // physical node's usage do not depend on another pip's, but
        // relaxing one is a run of branches the processor cannot see far
        // past, so read as part of it they were a cache miss after
        // another. Nothing the reads see changes during the expansion.
        for chunk in reach[run].chunks(AHEAD) {
            let mut ahead = [Geometry::default(); AHEAD];
            for (slot, (_, next)) in ahead.iter_mut().zip(chunk) {
                *slot = geometry[*next as usize];
            }
            let mut used = [Usage::default(); AHEAD];
            for (slot, at) in used.iter_mut().zip(&ahead[..chunk.len()]) {
                *slot = state.usage[at.root as usize];
            }
            for ((pip, next), (at, usage)) in chunk.iter().zip(ahead.iter().zip(&used)) {
                if barred && at.reserved {
                    continue;
                }
                if at.closed {
                    continue;
                }
                if !barred && at.entry && !from.reserved && !graph.pip_bits(*pip).is_empty() {
                    continue;
                }
                // Off the network, a strict sink's path takes joins only: no
                // programmable pip out of a wire that is not the network's but
                // the source's own.
                if let Some(source) = strict
                    && node != source
                    && !from.reserved
                    && !graph.pip_bits(*pip).is_empty()
                {
                    continue;
                }
                if bounds.is_some_and(|b| !b.touches(at)) {
                    continue;
                }
                // Its physical node, which the checks below all read.
                let root = at.root;
                if scratch.holds(from.root, *next, root) {
                    continue;
                }
                let step = price(at, *usage);
                let candidate = here + step;
                if candidate < scratch.cost_of(*next) {
                    let estimate = candidate + heuristic(*next);
                    scratch.set(*next, candidate, estimate, *pip);
                    scratch.queued += 1;
                    heap.push((score(estimate), *next));
                }
            }
        }
    }
    scratch.queue = heap;
    if !reached {
        return None;
    }
    let mut path = Vec::new();
    let mut node = end;
    while !tree.contains_key(&node) {
        let pip = scratch.from(node);
        if pip == PipId::MAX {
            return None;
        }
        path.push(pip);
        node = graph.pip(pip).from;
    }
    path.reverse();
    path.extend(suffix);
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fpga::arch::{Arch, BelDecl, ConfigBit, PipDecl, TileType, WireDecl, WireRef};
    use crate::fpga::place::{Instance, NetPin, Signal};
    use crate::ir::{CellId, Id};
    use std::collections::BTreeSet;

    #[test]
    fn spare_time_on_one_clock_cannot_pay_for_another_clocks_miss() {
        let periods = [4.0, 16.0, 0.0];
        let closes = [3900, 15990, 9000];
        let misses = [3100, 16020, 8000];
        assert!(prefer_route(&periods, &closes, &misses));
        assert!(!prefer_route(&periods, &misses, &closes));
        // Both miss by 20 ps. The faster clock loses more of its period.
        assert!(prefer_route(&periods, &misses, &[4020, 12000, 5000]));
        // When both close, or neither clock is constrained, use all
        // their common paths. Never switch routes for an exact tie.
        assert!(prefer_route(&periods, &[3800, 16000, 0], &closes));
        assert!(prefer_route(&[], &misses, &closes));
        assert!(!prefer_route(&periods, &closes, &closes));
    }

    /// A line of tiles, each with two source bels and two sink bels
    /// joined by `tracks` parallel tracks running the length of the row.
    /// How many tracks there are is what decides whether two signals fit.
    pub(super) fn line(length: u32, tracks: usize) -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("line", "test", length, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        for k in 0..tracks {
            tile.wires.push(WireDecl {
                name: format!("track{k}"),
                dx: 0,
                dy: 0,
            });
        }
        for n in 0..2 {
            tile.wires.push(WireDecl {
                name: format!("out{n}"),
                dx: 0,
                dy: 0,
            });
            tile.wires.push(WireDecl {
                name: format!("in{n}"),
                dx: 0,
                dy: 0,
            });
            let mut src = BelDecl::new(format!("src{n}"), "lut");
            src.pins
                .push(("o".to_owned(), WireRef::local(format!("out{n}"))));
            tile.bels.push(src);
            let mut dst = BelDecl::new(format!("dst{n}"), "ff");
            dst.pins
                .push(("d".to_owned(), WireRef::local(format!("in{n}"))));
            tile.bels.push(dst);
        }
        let mut bit = 0u32;
        let mut next_bit = || {
            let at = ConfigBit::new(bit / 8, bit % 8);
            bit += 1;
            at
        };
        for k in 0..tracks {
            let track = format!("track{k}");
            for n in 0..2 {
                tile.pips.push(PipDecl {
                    from: WireRef::local(format!("out{n}")),
                    to: WireRef::local(&track),
                    bits: vec![next_bit()],
                });
                tile.pips.push(PipDecl {
                    from: WireRef::local(&track),
                    to: WireRef::local(format!("in{n}")),
                    bits: vec![next_bit()],
                });
            }
            // The track continues east and west.
            tile.pips.push(PipDecl {
                from: WireRef::at(&track, -1, 0),
                to: WireRef::local(&track),
                bits: vec![next_bit()],
            });
            tile.pips.push(PipDecl {
                from: WireRef::at(&track, 1, 0),
                to: WireRef::local(&track),
                bits: vec![next_bit()],
            });
        }
        arch.tile_types.push(tile);
        for x in 0..length {
            arch.set_tile(x, 0, 0);
        }
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// **Each pass's analysis charges the branches' load past them**
    /// ([`Timing::branch`]), as the finished route's report
    /// ([`connection_delays`]) does: nothing for one branch, the first figure
    /// for the second and the other for each after. A source reaches a track
    /// that branches three ways, to two sinks of its tile and to the next
    /// tile's track, which reaches a third: with every node one unit, the
    /// sinks are two, two and three; at 4 for the second branch and 11 for
    /// each after, each is 15 more, the track having three; with the third
    /// branch gone, 4 more; a route that does not branch is charged nothing.
    /// Would catch the charge left out of the passes, given to every pip
    /// rather than to the branches past the first, counted from the pip's end
    /// rather than the node it leaves, or one figure for every branch (8 or
    /// 22 here, not 15) as it was until "A wide signal's connections"
    /// (`docs/fpga-vivado-parity.md`); would not catch the figures
    /// themselves being wrong, which `xray::delay::branch_load` is fitted to.
    #[test]
    fn a_pass_charges_a_branch_to_the_sinks_past_it() {
        let (_, graph) = line(2, 1);
        let node = |name: &str| -> NodeId {
            let index = (0..graph.nodes.len())
                .find(|i| graph.wire(NodeId::try_from(*i).unwrap_or(0)).full_name() == name)
                .unwrap_or_else(|| panic!("no node {name}"));
            NodeId::try_from(index).unwrap_or(0)
        };
        let (out, track) = (node("X0Y0/out0"), node("X0Y0/track0"));
        let (a, b) = (node("X0Y0/in0"), node("X0Y0/in1"));
        let (next, c) = (node("X1Y0/track0"), node("X1Y0/in0"));
        let pip = |from: NodeId, to: NodeId| {
            *graph
                .outgoing(from)
                .iter()
                .find(|p| graph.pip(**p).to == to)
                .expect("a pip")
        };
        let route = Route {
            signal: 0,
            source: out,
            pips: vec![
                pip(out, track),
                pip(track, a),
                pip(track, b),
                pip(track, next),
                pip(next, c),
            ],
            nodes: vec![out, track, a, b, next, c],
            moved: Vec::new(),
        };
        let sink = |node: NodeId, pin: usize| Sink {
            node,
            name: String::new(),
            pin,
        };
        let sinks = [sink(a, 1), sink(b, 2), sink(c, 3)];
        let ones = vec![1u32; graph.nodes.len()];
        let load = BranchLoad { first: 4, more: 11 };
        assert_eq!(
            sink_delays(&graph, &route, &sinks, &ones, BranchLoad::NONE),
            vec![2, 2, 3]
        );
        assert_eq!(
            sink_delays(&graph, &route, &sinks, &ones, load),
            vec![17, 17, 18]
        );
        let two = Route {
            pips: vec![
                pip(out, track),
                pip(track, a),
                pip(track, next),
                pip(next, c),
            ],
            nodes: vec![out, track, a, next, c],
            ..route.clone()
        };
        let (ac, single_a) = ([sink(a, 1), sink(c, 3)], [sink(a, 1)]);
        assert_eq!(sink_delays(&graph, &two, &ac, &ones, load), vec![6, 7]);
        let single = Route {
            pips: vec![pip(out, track), pip(track, a)],
            nodes: vec![out, track, a],
            ..route.clone()
        };
        assert_eq!(
            sink_delays(&graph, &single, &single_a, &ones, load),
            vec![2]
        );
        assert_eq!(load.charge(0), 0);
        assert_eq!(load.charge(1), 0);
        assert_eq!(load.charge(20), 4 + 18 * 11);
    }

    /// **A critical connection takes its class's fast input from a slack
    /// one** ([`Timing::claim_inputs`]). Two sources reach one cell's
    /// interchangeable inputs `a`, which delays nothing, and `b`, which delays
    /// ten; the second source's way to either is a wire of a hundred, so its
    /// connection is the longest path and the first's has nearly all its time
    /// to spare. The first is routed first and takes `a`, its own. Without the
    /// claim the second ends on `b`, since `a` is held; with it the second ends
    /// on `a` and the negotiation moves the first to `b`. Would catch a held
    /// input never offered to a critical search, or offered to an uncritical
    /// one (the first would take `b` from the second's own pin and the two
    /// trade every pass); would not catch the threshold being the wrong figure,
    /// which `xray::CLAIM_INPUTS` was measured for.
    #[test]
    fn a_critical_connection_claims_a_held_fast_input() {
        let mut arch = Arch::new("claim", "test", 1, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        for name in ["out0", "out1", "far", "a", "b"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for n in 0..2 {
            let mut src = BelDecl::new(format!("src{n}"), "ff");
            src.pins
                .push(("o".to_owned(), WireRef::local(format!("out{n}"))));
            tile.bels.push(src);
        }
        let mut dst = BelDecl::new("dst", "ff");
        dst.pins.push(("i0".to_owned(), WireRef::local("a")));
        dst.pins.push(("i1".to_owned(), WireRef::local("b")));
        tile.bels.push(dst);
        let ways = [
            ("out0", "a"),
            ("out0", "b"),
            ("out1", "far"),
            ("far", "a"),
            ("far", "b"),
        ];
        for (k, (from, to)) in ways.iter().enumerate() {
            tile.pips.push(PipDecl {
                from: WireRef::local(*from),
                to: WireRef::local(*to),
                bits: vec![ConfigBit::new(0, u32::try_from(k).unwrap_or(0))],
            });
        }
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();

        let mut netlist = pairs(2);
        netlist.pins[3].instance = 1;
        netlist.pins[1].role = "i0".to_owned();
        netlist.pins[3].role = "i1".to_owned();
        netlist.instances[1].pins = vec![1, 3];
        netlist.instances[3].pins.clear();
        for instance in &mut netlist.instances {
            instance.kind = "ff".to_owned();
        }
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, site) in ["X0Y0/src0", "X0Y0/dst", "X0Y0/src1"].iter().enumerate() {
            placement.place(index, graph.site_index(site).expect("site"));
        }
        let node = |name: &str| -> NodeId {
            let index = (0..graph.nodes.len())
                .find(|i| graph.wire(NodeId::try_from(*i).unwrap_or(0)).full_name() == name)
                .unwrap_or_else(|| panic!("no node {name}"));
            NodeId::try_from(index).unwrap_or(0)
        };
        let (a, b, far) = (node("X0Y0/a"), node("X0Y0/b"), node("X0Y0/far"));
        let mut equivalent = vec![u32::MAX; graph.nodes.len()];
        equivalent[a as usize] = 7;
        equivalent[b as usize] = 7;
        let mut delays = vec![0u32; graph.nodes.len()];
        delays[b as usize] = 10;
        delays[far as usize] = 100;
        let ends = |claim: f64, reverse_after| {
            let mut timing = Timing::for_netlist(&netlist, delays.clone(), 0);
            timing.claim_inputs = claim;
            let options = RouteOptions {
                equivalent: equivalent.clone(),
                network_signals: vec![false; 2],
                reverse_after,
                timing: Some(timing),
                ..RouteOptions::default()
            };
            let (routing, _) = route(&netlist, &graph, &placement, &options).expect("it routes");
            let end = |signal: usize| {
                let route = routing.route(signal).expect("routed");
                route.pips.last().map(|p| graph.pip(*p).to)
            };
            (end(0), end(1))
        };
        // The same holders are eligible from either end of the search.
        for after in [0, 1] {
            assert_eq!(ends(f64::INFINITY, after), (Some(a), Some(b)));
            assert_eq!(ends(0.5, after), (Some(b), Some(a)));
        }
    }

    /// **An input two sinks end on stays held by the one that is left when
    /// the other is ripped up** ([`State::held_at`]). Signals 1 and 2 end on
    /// node 5, at 0.9 and 0.5; each sees the other, a third sees the higher,
    /// and once signal 1 drops its claims the input is held at 0.5, by signal
    /// 2. Would catch the holders kept as one entry, the last filed, which an
    /// overused input on Apple II showed: the second holder's rip-up took the
    /// first's entry, the input looked free, and the two traded it every pass.
    #[test]
    fn a_claimed_input_keeps_every_holder() {
        let mut state = State::new((0..8).collect());
        let mut equivalent = vec![u32::MAX; 8];
        equivalent[5] = 3;
        equivalent[6] = 3;
        state.file_claims(1, [(5, 0.9), (2, 0.9)].into_iter(), &equivalent);
        state.file_claims(2, [(5, 0.5)].into_iter(), &equivalent);
        assert_eq!(state.held_at(5, 1), Some(0.5));
        assert_eq!(state.held_at(5, 2), Some(0.9));
        assert_eq!(state.held_at(5, 3), Some(0.9));
        assert_eq!(state.held_at(2, 3), None, "not an interchangeable input");
        state.drop_claims(1);
        assert_eq!(state.held_at(5, 3), Some(0.5));
        state.file_claims(2, [(6, 0.7)].into_iter(), &equivalent);
        assert_eq!(state.held_at(5, 3), None);
        assert_eq!(state.held_at(6, 3), Some(0.7));
    }

    /// **Two connections as critical as each other do not take one input
    /// from each other for ever** ([`State::claimed`]). Two sources reach one
    /// cell's interchangeable inputs `a`, which delays nothing, and `b`, which
    /// delays ten, each directly and alike. Whichever ends on `b` is the
    /// longest path and is critical; allowed to claim `a` whenever it is
    /// critical enough, it took `a` from the other, which ended on `b`, was the
    /// critical one at the next pass and took `a` back, and the two traded
    /// until the congestion charge outgrew the delay. A claim is now only of an
    /// input held at a lower criticality, so the second claim is refused and
    /// the route is legal in a few passes: routed as the 7-series flow routes
    /// (the charge capped, the criticality kept, congested signals alone
    /// rerouted), 4 passes, where the claim as it was took 13. Would catch a
    /// claim made against a holder as critical, or a search's own pin ended
    /// on past one; would not catch a claim refused against a less critical
    /// holder, which `a_critical_connection_claims_a_held_fast_input`
    /// catches.
    #[test]
    fn equally_critical_connections_do_not_trade_an_input() {
        let mut arch = Arch::new("trade", "test", 1, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        for name in ["out0", "out1", "a", "b"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for n in 0..2 {
            let mut src = BelDecl::new(format!("src{n}"), "ff");
            src.pins
                .push(("o".to_owned(), WireRef::local(format!("out{n}"))));
            tile.bels.push(src);
        }
        let mut dst = BelDecl::new("dst", "ff");
        dst.pins.push(("i0".to_owned(), WireRef::local("a")));
        dst.pins.push(("i1".to_owned(), WireRef::local("b")));
        tile.bels.push(dst);
        let ways = [("out0", "a"), ("out0", "b"), ("out1", "a"), ("out1", "b")];
        for (k, (from, to)) in ways.iter().enumerate() {
            tile.pips.push(PipDecl {
                from: WireRef::local(*from),
                to: WireRef::local(*to),
                bits: vec![ConfigBit::new(0, u32::try_from(k).unwrap_or(0))],
            });
        }
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();

        let mut netlist = pairs(2);
        netlist.pins[3].instance = 1;
        netlist.pins[1].role = "i0".to_owned();
        netlist.pins[3].role = "i1".to_owned();
        netlist.instances[1].pins = vec![1, 3];
        netlist.instances[3].pins.clear();
        for instance in &mut netlist.instances {
            instance.kind = "ff".to_owned();
        }
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, site) in ["X0Y0/src0", "X0Y0/dst", "X0Y0/src1"].iter().enumerate() {
            placement.place(index, graph.site_index(site).expect("site"));
        }
        let node = |name: &str| -> NodeId {
            let index = (0..graph.nodes.len())
                .find(|i| graph.wire(NodeId::try_from(*i).unwrap_or(0)).full_name() == name)
                .unwrap_or_else(|| panic!("no node {name}"));
            NodeId::try_from(index).unwrap_or(0)
        };
        let (a, b) = (node("X0Y0/a"), node("X0Y0/b"));
        let mut equivalent = vec![u32::MAX; graph.nodes.len()];
        equivalent[a as usize] = 7;
        equivalent[b as usize] = 7;
        let mut delays = vec![0u32; graph.nodes.len()];
        delays[b as usize] = 10;
        let mut timing = Timing::for_netlist(&netlist, delays, 0);
        timing.claim_inputs = 0.5;
        // As the 7-series flow routes: a critical connection's charge capped,
        // a criticality once given kept, and only congested signals rerouted.
        timing.present_cap = 30.0;
        timing.keep_criticality = true;
        let options = RouteOptions {
            equivalent,
            timing: Some(timing),
            reroute_congested_only: true,
            present_growth: 1.3,
            ..RouteOptions::default()
        };
        let (routing, report) = route(&netlist, &graph, &placement, &options).expect("it routes");
        let mut ends: Vec<NodeId> = [0, 1]
            .iter()
            .filter_map(|signal| {
                let pip = routing.route(*signal)?.pips.last()?;
                Some(graph.pip(*pip).to)
            })
            .collect();
        ends.sort_unstable();
        let mut want = vec![a, b];
        want.sort_unstable();
        assert_eq!(ends, want, "one input each");
        let overused: Vec<usize> = report.iterations.iter().map(|i| i.overused_nodes).collect();
        assert!(
            report.iterations.len() <= 6,
            "{} passes, overuse {overused:?}",
            report.iterations.len()
        );
    }

    /// **The refinement gives a table's fast input to its latest input**
    /// ([`Timing::refine_rounds`]). Two registers feed one table's
    /// interchangeable inputs `a`, which delays nothing, and `b`, which delays
    /// 300 ps; the first register reaches either directly, the second over a
    /// wire of 100 ps, and the table drives a third register. Routed in order,
    /// the first takes `a` and the second `b`, 400 ps, the latest path. The
    /// refinement gives `a` to the second (100 ps) and `b` to the first (300),
    /// the table's latest input 300, and the routes it writes are legal: one
    /// signal a node, and each moved sink where its route ends. With the far
    /// wire free, swapping the two gains nothing, and nothing is refined. Would
    /// catch the refinement not run, a moved sink not recorded, and a group
    /// whose slack is no better kept (it would count the second case); would
    /// not catch a round that made another path later being kept, which this
    /// fabric has no other path to show. Run again with the searches reading a
    /// lookahead, it would catch the table's delay read in cost units larger
    /// than picoseconds, which puts the way over `far` past the search's bound;
    /// it would not catch one read too small, which only searches more.
    #[test]
    fn the_refinement_gives_a_tables_fast_input_to_its_latest_input() {
        use crate::fpga::place::{PathDomain, PinTiming, PlaceTiming};
        let mut arch = Arch::new("refine", "test", 1, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        for name in ["out0", "out1", "far", "a", "b", "lo", "cd"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for n in 0..2 {
            let mut src = BelDecl::new(format!("src{n}"), "ff");
            src.pins
                .push(("q".to_owned(), WireRef::local(format!("out{n}"))));
            tile.bels.push(src);
        }
        let mut lut = BelDecl::new("lut", "lut");
        lut.pins.push(("i0".to_owned(), WireRef::local("a")));
        lut.pins.push(("i1".to_owned(), WireRef::local("b")));
        lut.pins.push(("o".to_owned(), WireRef::local("lo")));
        tile.bels.push(lut);
        let mut cap = BelDecl::new("cap", "ff");
        cap.pins.push(("d".to_owned(), WireRef::local("cd")));
        tile.bels.push(cap);
        let ways = [
            ("out0", "a"),
            ("out0", "b"),
            ("out1", "far"),
            ("far", "a"),
            ("far", "b"),
            ("lo", "cd"),
        ];
        for (k, (from, to)) in ways.iter().enumerate() {
            tile.pips.push(PipDecl {
                from: WireRef::local(*from),
                to: WireRef::local(*to),
                bits: vec![ConfigBit::new(0, u32::try_from(k).unwrap_or(0))],
            });
        }
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();

        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut add = |name: &str, kind: &str, pins: &[(&str, bool, usize)]| {
            let instance = netlist.instances.len();
            let mut ids = Vec::new();
            for (role, output, signal) in pins {
                ids.push(netlist.pins.len());
                netlist.pins.push(NetPin {
                    instance,
                    port: role.to_uppercase(),
                    bit: 0,
                    role: (*role).to_owned(),
                    output: *output,
                    signal: Some(*signal),
                    constant: None,
                });
            }
            netlist.instances.push(Instance {
                cell: CellId::from_index(instance),
                name: name.to_owned(),
                primitive: kind.to_uppercase(),
                kind: kind.to_owned(),
                pins: ids,
                pin: None,
            });
        };
        add("src0", "ff", &[("q", true, 0)]);
        add("src1", "ff", &[("q", true, 1)]);
        add(
            "lut",
            "lut",
            &[("i0", false, 0), ("i1", false, 1), ("o", true, 2)],
        );
        add("cap", "ff", &[("d", false, 2)]);
        for signal in 0..3 {
            netlist.signals.push(Signal {
                name: format!("s{signal}"),
                driver: netlist
                    .pins
                    .iter()
                    .position(|p| p.output && p.signal == Some(signal)),
                sinks: (0..netlist.pins.len())
                    .filter(|p| !netlist.pins[*p].output && netlist.pins[*p].signal == Some(signal))
                    .collect(),
            });
        }
        let pins: Vec<PinTiming> = netlist
            .pins
            .iter()
            .map(
                |pin| match (netlist.instances[pin.instance].kind.as_str(), pin.output) {
                    ("ff", true) => PinTiming::Start,
                    ("ff", false) => PinTiming::End,
                    _ => PinTiming::Through,
                },
            )
            .collect();
        let paths = PlaceTiming {
            pins,
            cell: vec![0.0, 0.0, 0.1, 0.0],
            launch: vec![0.0; 4],
            capture: vec![0.0; 4],
            domain: vec![
                PathDomain::Clock(0),
                PathDomain::Clock(0),
                PathDomain::Untimed,
                PathDomain::Clock(0),
            ],
            periods: vec![1.0],
            wire: (0.0, 0.0, 0.0),
            rounds: 1,
            weight: 1.0,
            exponent: 1,
            reaches: Vec::new(),
            cycles: Vec::new(),
            untimed_from: Vec::new(),
            untimed_to: Vec::new(),
            frozen: vec![false; 4],
            pin_domain: Vec::new(),
            pin_delays: crate::fpga::place::PinDelays::default(),
            local_wire: None,
            local: Vec::new(),
            clock: Vec::new(),
            skew: Vec::new(),
            bel_launch: Vec::new(),
            clock_region: Vec::new(),
            region_margin: (0.0, 0.0),
            region: Vec::new(),
            related: Vec::new(),
            excepted: Vec::new(),
            max_from: Vec::new(),
            max_to: Vec::new(),
            other_edge: Vec::new(),
            output_delay: Vec::new(),
            between: crate::fpga::place::Betweens::default(),
        };
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, site) in ["X0Y0/src0", "X0Y0/src1", "X0Y0/lut", "X0Y0/cap"]
            .iter()
            .enumerate()
        {
            placement.place(index, graph.site_index(site).expect("site"));
        }
        let node = |name: &str| -> NodeId {
            let index = (0..graph.nodes.len())
                .find(|i| graph.wire(NodeId::try_from(*i).unwrap_or(0)).full_name() == name)
                .unwrap_or_else(|| panic!("no node {name}"));
            NodeId::try_from(index).unwrap_or(0)
        };
        let (a, b, far) = (node("X0Y0/a"), node("X0Y0/b"), node("X0Y0/far"));
        let mut equivalent = vec![u32::MAX; graph.nodes.len()];
        equivalent[a as usize] = 7;
        equivalent[b as usize] = 7;
        let mut delays = vec![0u32; graph.nodes.len()];
        delays[b as usize] = 300;
        delays[far as usize] = 100;
        let ends = |rounds: u32, delays: &[u32], ahead: f64| {
            let mut timing = Timing::for_netlist(&netlist, delays.to_vec(), 0);
            timing.paths = Some(paths.clone());
            timing.refine_rounds = rounds;
            timing.refine_above = 0.0;
            timing.refine_lookahead = ahead;
            let options = RouteOptions {
                equivalent: equivalent.clone(),
                timing: Some(timing),
                lookahead: ahead,
                ..RouteOptions::default()
            };
            let (routing, report) =
                route(&netlist, &graph, &placement, &options).expect("it routes");
            assert!(
                routing.shorts(&netlist, &graph).is_empty(),
                "no node is shared"
            );
            let end = |signal: usize| {
                let route = routing.route(signal).expect("routed");
                let end = route.pips.last().map(|p| graph.pip(*p).to);
                let pin = netlist.signals[signal].sinks[0];
                let moved = route.moved.iter().find(|(p, _)| *p == pin).map(|(_, n)| *n);
                let own =
                    graph.sites[placement.site_of(2).expect("placed")].pin(&netlist.pins[pin].role);
                assert_eq!(end, moved.or(own), "signal {signal} ends where it says");
                end
            };
            (end(0), end(1), report.refined)
        };
        // And the same with the searches reading the route's lookahead
        // (`Timing::refine_lookahead`), whose delay is in cost units and read
        // back in picoseconds.
        for ahead in [0.0, 1.0] {
            delays[far as usize] = 100;
            assert_eq!(ends(0, &delays, ahead), (Some(a), Some(b), 0));
            let (first, second, refined) = ends(2, &delays, ahead);
            assert_eq!((first, second), (Some(b), Some(a)), "lookahead {ahead}");
            assert!(refined >= 1, "{refined}");
            delays[far as usize] = 0;
            assert_eq!(ends(2, &delays, ahead), (Some(a), Some(b), 0));
        }
    }

    /// **A group the refinement's searches find better but whose new branch's
    /// load leaves no better is not kept** ([`Timing::branch`]). As
    /// [`the_refinement_gives_a_tables_fast_input_to_its_latest_input`], but the
    /// second register also feeds a register of its own at `cd2`, and reaches
    /// the table's slow input `b` only through it: `out1 far cd2 b`, a chain
    /// with no branch, 400 ps. The searches find `a` 100 ps from `far` and give
    /// it to the second, the first taking `b` in 300; but `far` then has two
    /// branches, and at 300 ps a branch the new way is 400 ps, no better than
    /// before. With no load it is kept and counted; with the load it is put
    /// back and nothing is refined. Would catch the check made on the searches'
    /// figures alone, which kept such a group and gave it the same routes again
    /// in every round (`qor/carry_counter.v` seed 1's comparison table, 8 ps a
    /// branch); would not catch a group that is better by more than its load
    /// being refused, which the first case here shows is not.
    #[test]
    fn a_group_no_better_once_its_branch_is_loaded_is_not_kept() {
        use crate::fpga::place::{PathDomain, PinTiming, PlaceTiming};
        let mut arch = Arch::new("refine", "test", 1, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        for name in ["out0", "out1", "far", "cd2", "a", "b", "lo", "cd"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for n in 0..2 {
            let mut src = BelDecl::new(format!("src{n}"), "ff");
            src.pins
                .push(("q".to_owned(), WireRef::local(format!("out{n}"))));
            tile.bels.push(src);
        }
        let mut lut = BelDecl::new("lut", "lut");
        lut.pins.push(("i0".to_owned(), WireRef::local("a")));
        lut.pins.push(("i1".to_owned(), WireRef::local("b")));
        lut.pins.push(("o".to_owned(), WireRef::local("lo")));
        tile.bels.push(lut);
        for (name, d) in [("cap", "cd"), ("cap2", "cd2")] {
            let mut cap = BelDecl::new(name, "ff");
            cap.pins.push(("d".to_owned(), WireRef::local(d)));
            tile.bels.push(cap);
        }
        let ways = [
            ("out0", "a"),
            ("out0", "b"),
            ("out1", "far"),
            ("far", "cd2"),
            ("far", "a"),
            ("cd2", "b"),
            ("lo", "cd"),
        ];
        for (k, (from, to)) in ways.iter().enumerate() {
            tile.pips.push(PipDecl {
                from: WireRef::local(*from),
                to: WireRef::local(*to),
                bits: vec![ConfigBit::new(0, u32::try_from(k).unwrap_or(0))],
            });
        }
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();

        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut add = |name: &str, kind: &str, pins: &[(&str, bool, usize)]| {
            let instance = netlist.instances.len();
            let mut ids = Vec::new();
            for (role, output, signal) in pins {
                ids.push(netlist.pins.len());
                netlist.pins.push(NetPin {
                    instance,
                    port: role.to_uppercase(),
                    bit: 0,
                    role: (*role).to_owned(),
                    output: *output,
                    signal: Some(*signal),
                    constant: None,
                });
            }
            netlist.instances.push(Instance {
                cell: CellId::from_index(instance),
                name: name.to_owned(),
                primitive: kind.to_uppercase(),
                kind: kind.to_owned(),
                pins: ids,
                pin: None,
            });
        };
        add("src0", "ff", &[("q", true, 0)]);
        add("src1", "ff", &[("q", true, 1)]);
        add(
            "lut",
            "lut",
            &[("i0", false, 0), ("i1", false, 1), ("o", true, 2)],
        );
        add("cap", "ff", &[("d", false, 2)]);
        add("cap2", "ff", &[("d", false, 1)]);
        for signal in 0..3 {
            netlist.signals.push(Signal {
                name: format!("s{signal}"),
                driver: netlist
                    .pins
                    .iter()
                    .position(|p| p.output && p.signal == Some(signal)),
                sinks: (0..netlist.pins.len())
                    .filter(|p| !netlist.pins[*p].output && netlist.pins[*p].signal == Some(signal))
                    .collect(),
            });
        }
        let pins: Vec<PinTiming> = netlist
            .pins
            .iter()
            .map(
                |pin| match (netlist.instances[pin.instance].kind.as_str(), pin.output) {
                    ("ff", true) => PinTiming::Start,
                    ("ff", false) => PinTiming::End,
                    _ => PinTiming::Through,
                },
            )
            .collect();
        let paths = PlaceTiming {
            pins,
            cell: vec![0.0, 0.0, 0.1, 0.0, 0.0],
            launch: vec![0.0; 5],
            capture: vec![0.0; 5],
            domain: vec![
                PathDomain::Clock(0),
                PathDomain::Clock(0),
                PathDomain::Untimed,
                PathDomain::Clock(0),
                PathDomain::Clock(0),
            ],
            periods: vec![1.0],
            wire: (0.0, 0.0, 0.0),
            rounds: 1,
            weight: 1.0,
            exponent: 1,
            reaches: Vec::new(),
            cycles: Vec::new(),
            untimed_from: Vec::new(),
            untimed_to: Vec::new(),
            frozen: vec![false; 5],
            pin_domain: Vec::new(),
            pin_delays: crate::fpga::place::PinDelays::default(),
            local_wire: None,
            local: Vec::new(),
            clock: Vec::new(),
            skew: Vec::new(),
            bel_launch: Vec::new(),
            clock_region: Vec::new(),
            region_margin: (0.0, 0.0),
            region: Vec::new(),
            related: Vec::new(),
            excepted: Vec::new(),
            max_from: Vec::new(),
            max_to: Vec::new(),
            other_edge: Vec::new(),
            output_delay: Vec::new(),
            between: crate::fpga::place::Betweens::default(),
        };
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, site) in [
            "X0Y0/src0",
            "X0Y0/src1",
            "X0Y0/lut",
            "X0Y0/cap",
            "X0Y0/cap2",
        ]
        .iter()
        .enumerate()
        {
            placement.place(index, graph.site_index(site).expect("site"));
        }
        let node = |name: &str| -> NodeId {
            let index = (0..graph.nodes.len())
                .find(|i| graph.wire(NodeId::try_from(*i).unwrap_or(0)).full_name() == name)
                .unwrap_or_else(|| panic!("no node {name}"));
            NodeId::try_from(index).unwrap_or(0)
        };
        let (a, b, far) = (node("X0Y0/a"), node("X0Y0/b"), node("X0Y0/far"));
        let mut equivalent = vec![u32::MAX; graph.nodes.len()];
        equivalent[a as usize] = 7;
        equivalent[b as usize] = 7;
        let mut delays = vec![0u32; graph.nodes.len()];
        delays[b as usize] = 300;
        delays[far as usize] = 100;
        let ends = |first: u32| {
            let mut timing = Timing::for_netlist(&netlist, delays.clone(), 0);
            timing.paths = Some(paths.clone());
            timing.refine_rounds = 2;
            timing.refine_above = 0.0;
            timing.branch = BranchLoad { first, more: 0 };
            let options = RouteOptions {
                equivalent: equivalent.clone(),
                timing: Some(timing),
                ..RouteOptions::default()
            };
            let (routing, report) =
                route(&netlist, &graph, &placement, &options).expect("it routes");
            assert!(
                routing.shorts(&netlist, &graph).is_empty(),
                "no node is shared"
            );
            let end = |signal: usize| {
                let route = routing.route(signal).expect("routed");
                let pin = netlist.signals[signal].sinks[0];
                let moved = route.moved.iter().find(|(p, _)| *p == pin).map(|(_, n)| *n);
                let own =
                    graph.sites[placement.site_of(2).expect("placed")].pin(&netlist.pins[pin].role);
                moved.or(own)
            };
            (end(0), end(1), report.refined)
        };
        let (first, second, refined) = ends(0);
        assert_eq!((first, second), (Some(b), Some(a)));
        assert!(refined >= 1, "{refined}");
        assert_eq!(ends(300), (Some(a), Some(b), 0));
    }

    /// **The signals most critical by the placement go first, and a critical
    /// search weighs its estimate as it is told.** Three signals whose most
    /// critical sinks are 0.2, 0.9 and 0.9 go in the order 1, 2, 0: the ties in
    /// netlist order, a signal's most critical sink and not its first. A
    /// critical search takes [`Timing::critical_astar`] when it is set and the
    /// options' weight when it is not, and an uncritical one the options'
    /// weight either way. Would catch the order reversed, a tie broken by
    /// anything but the netlist, the weight given to every search or to none;
    /// would not catch either making a route better, which only Vivado's timer
    /// on the routes has said (`docs/fpga-vivado-parity.md`).
    #[test]
    fn critical_signals_go_first_and_weigh_their_estimate_as_told() {
        let criticality = vec![vec![0.2, 0.1], vec![0.0, 0.9], vec![0.9]];
        assert_eq!(most_critical_first(&criticality), vec![1, 2, 0]);
        assert!((estimate_weight(0.5, 1.0, 2.0) - 1.0).abs() < 1e-12);
        assert!((estimate_weight(0.5, 0.0, 2.0) - 2.0).abs() < 1e-12);
        assert!((estimate_weight(0.0, 1.0, 2.0) - 2.0).abs() < 1e-12);
    }

    /// Two tiles whose `long` wires are **one piece of metal**, joined the
    /// way the 7-series loader joins a long line -- a free pip each way --
    /// and each with a `short` wire of its own. Each tile has a source and
    /// a sink that can use either.
    fn joined_long(base_long: f32) -> (RoutingGraph, Vec<f32>) {
        joined_long_across(2, base_long)
    }

    /// [`joined_long`] over `tiles` tiles in a row, all of whose `long`
    /// wires are one piece of metal.
    fn joined_long_across(tiles: u32, base_long: f32) -> (RoutingGraph, Vec<f32>) {
        let mut arch = Arch::new("joined", "test", tiles, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        for name in ["long", "short", "out0", "in0"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        let mut src = BelDecl::new("src0", "lut");
        src.pins.push(("o".to_owned(), WireRef::local("out0")));
        tile.bels.push(src);
        let mut dst = BelDecl::new("dst0", "ff");
        dst.pins.push(("d".to_owned(), WireRef::local("in0")));
        tile.bels.push(dst);
        let mut bit = 0u32;
        let mut next = || {
            let at = ConfigBit::new(bit / 8, bit % 8);
            bit += 1;
            vec![at]
        };
        for track in ["long", "short"] {
            tile.pips.push(PipDecl {
                from: WireRef::local("out0"),
                to: WireRef::local(track),
                bits: next(),
            });
            tile.pips.push(PipDecl {
                from: WireRef::local(track),
                to: WireRef::local("in0"),
                bits: next(),
            });
        }
        for dx in [-1, 1] {
            tile.pips.push(PipDecl {
                from: WireRef::at("long", dx, 0),
                to: WireRef::local("long"),
                bits: Vec::new(),
            });
        }
        arch.tile_types.push(tile);
        for x in 0..tiles {
            arch.set_tile(x, 0, 0);
        }
        let graph = arch.build_graph();
        let base = graph
            .nodes
            .iter()
            .map(|w| if w.name == "long" { base_long } else { 1.0 })
            .collect();
        (graph, base)
    }

    /// **A sink may end on an interchangeable node, and says so.** Two
    /// sources and one table with inputs `a` and `b`: the first source
    /// reaches only `b`, the second both. Mapped to `a` and `b`, the first
    /// signal has no way to its pin, and without classes the route fails.
    /// With `a` and `b` one class the first signal ends on `b`, the
    /// second is negotiated off `b` and onto `a`, and each route's
    /// `moved` names its pin and where it ended. Would catch the class
    /// ignored (no route) and `moved` left empty or pointing at the pin's
    /// own node, or the router's analysis timing a moved sink at its own
    /// node (which is on neither tree, so read as no delay) rather than
    /// where it ended. Would not catch a held alternative taken: here the
    /// negotiation moves the second signal off `b` either way (checked by
    /// dropping the occupancy test), so that rule is a saving in passes
    /// rather than in correctness. Nor a class spanning two instances,
    /// which is the caller's to build and `xray::lutswap`'s to refuse.
    #[test]
    fn a_sink_may_end_on_another_node_of_its_class() {
        let mut arch = Arch::new("swap", "test", 1, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        for name in ["out0", "out1", "a", "b"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for n in 0..2 {
            let mut src = BelDecl::new(format!("src{n}"), "lut");
            src.pins
                .push(("o".to_owned(), WireRef::local(format!("out{n}"))));
            tile.bels.push(src);
        }
        let mut dst = BelDecl::new("dst", "lut");
        dst.pins.push(("i0".to_owned(), WireRef::local("a")));
        dst.pins.push(("i1".to_owned(), WireRef::local("b")));
        tile.bels.push(dst);
        for (k, (from, to)) in [("out0", "b"), ("out1", "a"), ("out1", "b")]
            .iter()
            .enumerate()
        {
            tile.pips.push(PipDecl {
                from: WireRef::local(*from),
                to: WireRef::local(*to),
                bits: vec![ConfigBit::new(0, u32::try_from(k).unwrap_or(0))],
            });
        }
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();

        let mut netlist = pairs(2);
        // The two sinks become one table's two inputs.
        netlist.pins[3].instance = 1;
        netlist.pins[1].role = "i0".to_owned();
        netlist.pins[3].role = "i1".to_owned();
        netlist.instances[1].kind = "lut".to_owned();
        netlist.instances[1].pins = vec![1, 3];
        netlist.instances[3].pins.clear();
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, site) in ["X0Y0/src0", "X0Y0/dst", "X0Y0/src1"].iter().enumerate() {
            placement.place(index, graph.site_index(site).expect("site"));
        }
        assert!(matches!(
            route(&netlist, &graph, &placement, &RouteOptions::default()),
            Err(RouteError::Unroutable { .. })
        ));

        let node = |name: &str| -> NodeId {
            let index = (0..graph.nodes.len())
                .find(|i| graph.wire(NodeId::try_from(*i).unwrap_or(0)).full_name() == name)
                .unwrap_or_else(|| panic!("no node {name}"));
            NodeId::try_from(index).unwrap_or(0)
        };
        let (a, b) = (node("X0Y0/a"), node("X0Y0/b"));
        let mut equivalent = vec![u32::MAX; graph.nodes.len()];
        equivalent[a as usize] = 7;
        equivalent[b as usize] = 7;
        let options = RouteOptions {
            equivalent,
            ..RouteOptions::default()
        };
        let (routing, report) = route(&netlist, &graph, &placement, &options).expect("it routes");
        assert_eq!(report.iterations.last().map(|i| i.overused_nodes), Some(0));
        assert_eq!(routing.route(0).unwrap().moved, vec![(1, b)]);
        assert_eq!(routing.route(1).unwrap().moved, vec![(3, a)]);

        // Each moved sink is timed where it ended: one pip of delay 1, not
        // its own node's absence from the tree read as no delay.
        let ones = vec![1u32; graph.nodes.len()];
        for (signal, pin, own) in [(0, 1, a), (1, 3, b)] {
            let sink = Sink {
                node: own,
                name: String::new(),
                pin,
            };
            let route = routing.route(signal).unwrap();
            assert_eq!(
                sink_delays(&graph, route, &[sink], &ones, BranchLoad::NONE),
                vec![1]
            );
        }
    }

    /// Two signals may not share a physical wire just because it has a
    /// different name in each tile. Before [`physical_nodes`] the router
    /// counted capacity per name, and on a 7-series part it put two
    /// signals on the two ends of one long line, which the part shorted.
    ///
    /// What it would catch: capacity kept per graph node again, or joins
    /// not recognised as joins. What it would not catch: a family whose
    /// loader joins wires some other way than a free pip each way.
    /// [`RouteOptions::reroute_congested_only`] judges a signal by its
    /// physical nodes. Two signals in the second and third tiles of a
    /// three-tile long wire each take their own tile's piece of it, and
    /// neither piece is the one the wire is counted under (the first
    /// tile's). Read by graph node, as the option first did after physical
    /// nodes arrived, both looked uncontended and were never rerouted: a
    /// network of 6 989 tables on the ZCU104 kept 43 nodes oversubscribed
    /// through 100 iterations. With two tiles this would not have caught
    /// it, because one signal always holds the counted piece.
    #[test]
    fn rerouting_only_the_congested_reads_physical_nodes() {
        let (graph, base) = joined_long_across(3, 0.1);
        let netlist = pairs(2);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, site) in ["X1Y0/src0", "X1Y0/dst0", "X2Y0/src0", "X2Y0/dst0"]
            .iter()
            .enumerate()
        {
            placement.place(index, graph.site_index(site).expect("site"));
        }
        let options = RouteOptions {
            node_base: base,
            reroute_congested_only: true,
            ..RouteOptions::default()
        };
        let (routing, report) = route(&netlist, &graph, &placement, &options).expect("it routes");
        assert!(report.iterations.len() > 1, "{}", report.to_text());
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        assert!(routing.shorts(&netlist, &graph).is_empty());
    }

    #[test]
    fn two_signals_never_share_one_piece_of_metal() {
        let (graph, base) = joined_long(0.1);
        let groups = physical_nodes(&graph);
        let node = |name: &str| -> NodeId {
            let index = (0..graph.nodes.len())
                .find(|i| graph.wire(NodeId::try_from(*i).unwrap_or(0)).full_name() == name)
                .unwrap_or_else(|| panic!("no node {name}"));
            NodeId::try_from(index).unwrap_or(0)
        };
        let (long0, long1, short0) = (node("X0Y0/long"), node("X1Y0/long"), node("X0Y0/short"));
        assert_eq!(
            groups[long0 as usize], groups[long1 as usize],
            "a join is one node"
        );
        assert_ne!(groups[long0 as usize], groups[short0 as usize]);

        let netlist = pairs(2);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, site) in ["X0Y0/src0", "X0Y0/dst0", "X1Y0/src0", "X1Y0/dst0"]
            .iter()
            .enumerate()
        {
            placement.place(index, graph.site_index(site).expect("site"));
        }
        let options = RouteOptions {
            node_base: base,
            ..RouteOptions::default()
        };
        let (routing, _) = route(&netlist, &graph, &placement, &options).expect("it routes");
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        assert!(
            routing.shorts(&netlist, &graph).is_empty(),
            "{:?}",
            routing.shorts(&netlist, &graph)
        );
        let on_long = routing
            .routes()
            .filter(|r| {
                r.nodes
                    .iter()
                    .any(|n| groups[*n as usize] == groups[long0 as usize])
            })
            .count();
        assert_eq!(on_long, 1, "exactly one signal takes the long wire");
    }

    /// `n` independent source-to-sink signals.
    fn pairs(n: usize) -> Netlist {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        for i in 0..n {
            let source = netlist.instances.len();
            let pin = netlist.pins.len();
            netlist.pins.push(NetPin {
                instance: source,
                port: "O".to_owned(),
                bit: 0,
                role: "o".to_owned(),
                output: true,
                signal: Some(i),
                constant: None,
            });
            netlist.instances.push(Instance {
                cell: CellId::from_index(netlist.instances.len()),
                name: format!("src{i}"),
                primitive: "L".to_owned(),
                kind: "lut".to_owned(),
                pins: vec![pin],
                pin: None,
            });
            let sink = netlist.instances.len();
            let sink_pin = netlist.pins.len();
            netlist.pins.push(NetPin {
                instance: sink,
                port: "D".to_owned(),
                bit: 0,
                role: "d".to_owned(),
                output: false,
                signal: Some(i),
                constant: None,
            });
            netlist.instances.push(Instance {
                cell: CellId::from_index(netlist.instances.len()),
                name: format!("dst{i}"),
                primitive: "F".to_owned(),
                kind: "ff".to_owned(),
                pins: vec![sink_pin],
                pin: None,
            });
            netlist.signals.push(Signal {
                name: format!("n{i}"),
                driver: Some(pin),
                sinks: vec![sink_pin],
            });
        }
        netlist
    }

    /// Places instance `i` on the first free site of the kind it needs
    /// in tile `tiles[i]`.
    fn place_in_order(netlist: &Netlist, graph: &RoutingGraph, tiles: &[u32]) -> Placement {
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, instance) in netlist.instances.iter().enumerate() {
            let tile = tiles[index];
            let site = graph
                .sites
                .iter()
                .position(|s| {
                    s.kind == instance.kind
                        && s.tile == (tile, 0)
                        && placement
                            .instance_at(graph.site_index(&s.name).unwrap())
                            .is_none()
                })
                .expect("a free site of that kind in that tile");
            placement.place(index, site);
        }
        placement
    }

    /// A short connection with an expensive last hop. Forward A* floods
    /// the row before it pays for that hop. Joining backwards has to find
    /// the same directed pips and count the work in both queues. The cost
    /// here is fixed rather than raised by a previous congestion pass.
    #[test]
    fn reverse_search_pays_for_a_bottleneck_before_crossing_the_row() {
        let (_, graph) = line(512, 1);
        let netlist = pairs(1);
        let placement = place_in_order(&netlist, &graph, &[0, 3]);
        let mut base = vec![1.0; graph.nodes.len()];
        let pin = graph.sites[placement.site_of(1).unwrap()].pin("d").unwrap();
        base[pin as usize] = 1_000.0;
        let run = |reverse_after| {
            route(
                &netlist,
                &graph,
                &placement,
                &RouteOptions {
                    node_base: base.clone(),
                    network_signals: vec![false],
                    reverse_after,
                    ..RouteOptions::default()
                },
            )
            .unwrap()
        };
        let (forward, before) = run(0);
        let (joined, after) = run(4);
        assert_eq!(joined, forward);
        assert!(joined.verify(&netlist, &graph, &placement).is_empty());
        assert!(after.visited > 4 && after.visited * 10 < before.visited);
        assert_eq!(after.visited, after.iterations[0].visited);
    }

    /// A critical branch already reaches a track after a long delay.
    /// A reverse walk sees a cheaper route to that same track. Joining
    /// there must still use the tree's driver.
    #[test]
    fn reverse_search_does_not_drive_an_existing_branch_again() {
        let (_, graph) = line(1, 1);
        let state = State::new(physical_nodes(&graph));
        let mut geometry = Geometry::of(&graph, &[], &[], &[], None);
        Geometry::join(&mut geometry, &state.group, &[]);
        let mut scratch = Scratch::new(graph.nodes.len());
        scratch.new_tree();
        scratch.start();
        let node = |name: &str| {
            let index = graph
                .nodes
                .iter()
                .position(|wire| wire.full_name() == name)
                .unwrap();
            NodeId::try_from(index).unwrap()
        };
        let source = node("X0Y0/out0");
        let track = node("X0Y0/track0");
        let pin = node("X0Y0/in0");
        for (n, cost) in [(source, 0.0), (track, 50.0)] {
            scratch.hold(&state.group, n);
            scratch.set(n, cost, cost, PipId::MAX);
        }
        let (_, _, join) = reverse_join(
            &graph,
            &geometry,
            &state,
            &scratch,
            None,
            [pin].into_iter(),
            |_, _| 1.0,
            32,
        );
        let (meeting, pips) = join.unwrap();
        assert_eq!(meeting, track);
        assert_eq!(pips.len(), 1);
        assert_eq!(graph.pip(pips[0]).to, pin);
    }

    /// The reverse walk has a cheap but closed track and a reserved
    /// clock track. It must take the third one and finish on the free
    /// equivalent pin, without crossing the closed original pin.
    #[test]
    fn reverse_search_respects_wire_restrictions_and_pin_classes() {
        let (mut arch, _) = line(8, 3);
        arch.tile_types[0].bels[1]
            .pins
            .push(("alt".to_owned(), WireRef::local("in1")));
        let graph = arch.build_graph();
        let mut netlist = pairs(1);
        let placement = place_in_order(&netlist, &graph, &[0, 7]);
        let node = |name: &str| {
            let index = graph
                .nodes
                .iter()
                .position(|wire| wire.full_name() == name)
                .unwrap();
            NodeId::try_from(index).unwrap()
        };
        let mut closed = vec![false; graph.nodes.len()];
        let mut network = closed.clone();
        let mut equivalent = vec![u32::MAX; graph.nodes.len()];
        let a = node("X7Y0/in0");
        let b = node("X7Y0/in1");
        equivalent[a as usize] = 7;
        equivalent[b as usize] = 7;
        closed[a as usize] = true;
        closed[node("X5Y0/track0") as usize] = true;
        network[node("X5Y0/track1") as usize] = true;
        let options = RouteOptions {
            equivalent,
            closed,
            network,
            network_signals: vec![false],
            reverse_after: 2,
            ..RouteOptions::default()
        };
        let (joined, _) = route(&netlist, &graph, &placement, &options).unwrap();
        let selected = joined.route(0).unwrap();
        assert_eq!(selected.moved, [(1, b)]);
        assert!(selected.nodes.contains(&node("X5Y0/track2")));
        // As with a LUT permutation, verify after assigning the new pin.
        netlist.pins[1].role = "alt".to_owned();
        assert!(joined.verify(&netlist, &graph, &placement).is_empty());
    }

    /// A long one-track row outlasts the reverse search. A miss
    /// must leave both the queued nodes and their predecessors intact.
    #[test]
    fn a_reverse_miss_continues_the_forward_search() {
        let (_, graph) = line(1500, 1);
        let netlist = pairs(1);
        let placement = place_in_order(&netlist, &graph, &[0, 1499]);
        let mut options = RouteOptions {
            network_signals: vec![false],
            ..RouteOptions::default()
        };
        let (forward, before) = route(&netlist, &graph, &placement, &options).unwrap();
        options.reverse_after = 4;
        let (continued, after) = route(&netlist, &graph, &placement, &options).unwrap();
        assert_eq!(forward, continued);
        assert!(after.visited > before.visited);
        assert!(continued.verify(&netlist, &graph, &placement).is_empty());
    }

    #[test]
    fn a_routable_design_converges_in_one_iteration() {
        let (_, graph) = line(6, 2);
        let netlist = pairs(1);
        let placement = place_in_order(&netlist, &graph, &[0, 5]);
        let (routing, report) =
            route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap();
        assert_eq!(report.iterations.len(), 1);
        assert_eq!(report.iterations[0].overused_nodes, 0);
        assert_eq!(report.signals, 1);
        // out -> track -> four hops east -> in.
        assert_eq!(routing.pips(0).len(), 7, "{:?}", routing.pips(0));
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        assert!(report.to_text().contains("iteration 1"));
        assert!(
            routing
                .to_text(&netlist, &graph)
                .starts_with("n0 (7 pips)\n")
        );
        assert_eq!(routing.routes().count(), 1);
        assert!(routing.route(1).is_none());
        assert!(routing.pips(1).is_empty());
    }

    /// **A route guided by the lookahead finds what the flat estimate finds,
    /// and a shared table is built once.** Two pairs on a line of two tracks,
    /// routed with [`RouteOptions::lookahead`] and a
    /// [`RouteOptions::lookahead_shared`] cell twice: both routes converge in
    /// one pass, every signal takes as many pips as the flat estimate gives it,
    /// the second route is the first's, and it reads the table the first
    /// built rather than its own.
    ///
    /// Would catch a table that sends a search the wrong way (a longer
    /// route), one that loses the sink (`verify`), or a cell built into twice.
    /// Would not catch a table worse than the flat estimate on a real
    /// fabric, which is what the corpus measures.
    #[test]
    fn a_lookahead_guided_route_finds_the_shortest_way_and_shares_its_table() {
        let (_, graph) = line(12, 2);
        let netlist = pairs(2);
        let placement = place_in_order(&netlist, &graph, &[0, 5, 1, 9]);
        let shared = Arc::new(OnceLock::new());
        let options = RouteOptions {
            lookahead: 1.0,
            lookahead_shared: Some(Arc::clone(&shared)),
            ..RouteOptions::default()
        };
        let (routing, report) = route(&netlist, &graph, &placement, &options).unwrap();
        assert_eq!(report.iterations.len(), 1);
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        let built = Arc::clone(shared.get().expect("the first route built the table"));
        let (again, _) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(Arc::ptr_eq(&built, shared.get().unwrap()));
        assert_eq!(again, routing);
        let flat = route(&netlist, &graph, &placement, &RouteOptions::default())
            .unwrap()
            .0;
        for signal in 0..2 {
            assert_eq!(routing.pips(signal).len(), flat.pips(signal).len());
        }
    }

    /// **A routing given to start from is kept where it still serves the
    /// placement** ([`RouteOptions::start`]). Two pairs on a line of two
    /// tracks: routed again from its own routing, nothing is routed in the
    /// first pass and the routing is the same; with the second pair's sink a
    /// tile nearer, that signal alone is routed again, the first's route
    /// kept as it was, and the routing is whole.
    ///
    /// Would catch the start ignored (both signals routed in the first
    /// pass), kept for a signal whose sink moved (the route would not reach
    /// it, and `verify` says so), or a kept signal ripped up all the same.
    /// Would not catch a kept route that a later pass makes slower, which
    /// the flow guards by keeping the faster of its two routes.
    #[test]
    fn a_start_routing_is_kept_where_it_still_serves() {
        let (_, graph) = line(6, 2);
        let netlist = pairs(2);
        let placement = place_in_order(&netlist, &graph, &[0, 5, 1, 4]);
        let (first, _) = route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap();
        let again = RouteOptions {
            start: Some(first.clone()),
            ..RouteOptions::default()
        };
        let (second, report) = route(&netlist, &graph, &placement, &again).unwrap();
        assert_eq!(report.iterations[0].rerouted, 0);
        assert_eq!(second, first);
        let moved = place_in_order(&netlist, &graph, &[0, 5, 1, 3]);
        let (third, report) = route(&netlist, &graph, &moved, &again).unwrap();
        assert_eq!(report.iterations[0].rerouted, 1);
        assert_eq!(third.route(0), first.route(0));
        assert!(third.verify(&netlist, &graph, &moved).is_empty());
    }

    /// **A kept route is not ripped up for being critical.** The two pairs of
    /// [`a_start_routing_is_kept_where_it_still_serves`], routed for time with
    /// only congested signals rerouted, as the 7-series flow routes: every
    /// signal is on the latest path, and each of the timed passes after the
    /// first reroutes them; routed again from that routing, no pass reroutes
    /// anything and the routing is the same.
    ///
    /// Would catch a kept signal rerouted for its criticality, which is most
    /// of what made a second route differ from the first where nothing near
    /// it moved. Would not catch one rerouted for congestion, which it must
    /// be.
    #[test]
    fn a_kept_route_is_not_ripped_up_for_being_critical() {
        let (_, graph) = line(6, 2);
        let netlist = pairs(2);
        let placement = place_in_order(&netlist, &graph, &[0, 5, 1, 4]);
        let timed = RouteOptions {
            reroute_congested_only: true,
            timing: Some(Timing::for_netlist(&netlist, vec![1; graph.nodes.len()], 1)),
            ..RouteOptions::default()
        };
        let (first, report) = route(&netlist, &graph, &placement, &timed).unwrap();
        assert!(
            report.iterations.iter().skip(1).any(|i| i.rerouted > 0),
            "{}",
            report.to_text()
        );
        let again = RouteOptions {
            start: Some(first.clone()),
            ..timed
        };
        let (second, report) = route(&netlist, &graph, &placement, &again).unwrap();
        assert!(
            report.iterations.iter().all(|i| i.rerouted == 0),
            "{}",
            report.to_text()
        );
        assert_eq!(second, first);
    }

    /// **A started route is not kept through a node now closed, nor to a
    /// sink moved to a node no longer of its pin's class.** One pair on a
    /// line of two tracks, its route on one of them: with a node of that
    /// track closed, it is routed again, on the other. And with the sink's
    /// two inputs `in0` and `in1` made one class and the route ending on
    /// `in1` for the pin of `in0`, it is kept, `in1` and all; with the two in
    /// classes of their own, so that `in1` is no longer the pin's, it is
    /// routed again to `in0`.
    ///
    /// Would catch a route kept through a closed node (a way through a bel
    /// a cell holds since), and a sink kept on a node of another class: the
    /// flow, before it checked, wrote a table's input on a pin of the bel
    /// the table had left, and refused the bitstream. Would not catch a
    /// class wrongly drawn, which is `xray::lut_input_classes`' to say.
    #[test]
    fn a_started_route_is_not_kept_through_a_closed_node_or_to_another_class() {
        let (_, graph) = line(6, 2);
        let netlist = pairs(1);
        let placement = place_in_order(&netlist, &graph, &[0, 5]);
        let (first, _) = route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap();
        let route0 = first.route(0).unwrap();
        let track = *route0
            .nodes
            .iter()
            .find(|n| graph.wire(**n).name.starts_with("track") && graph.wire(**n).tile.0 == 2)
            .unwrap();
        let mut closed = vec![false; graph.nodes.len()];
        closed[track as usize] = true;
        let shut = RouteOptions {
            start: Some(first.clone()),
            closed,
            ..RouteOptions::default()
        };
        let (second, report) = route(&netlist, &graph, &placement, &shut).unwrap();
        assert_eq!(report.iterations[0].rerouted, 1);
        assert!(!second.route(0).unwrap().nodes.contains(&track));
        assert!(second.verify(&netlist, &graph, &placement).is_empty());

        // The sink's two inputs, and the route ending on `in1` instead.
        let node = |name: &str| {
            u32::try_from(
                graph
                    .nodes
                    .iter()
                    .position(|w| w.name == name && w.tile == (5, 0))
                    .unwrap(),
            )
            .unwrap()
        };
        let (in0, in1) = (node("in0"), node("in1"));
        let into = |to: NodeId| {
            *graph
                .incoming(to)
                .iter()
                .find(|p| route0.nodes.contains(&graph.pip(**p).from))
                .unwrap()
        };
        let mut ended = route0.clone();
        ended.pips.retain(|p| graph.pip(*p).to != in0);
        ended.pips.push(into(in1));
        ended.nodes.retain(|n| *n != in0);
        ended.nodes.push(in1);
        ended.nodes.sort_unstable();
        ended.moved = vec![(netlist.signals[0].sinks[0], in1)];
        let mut start = first.clone();
        start.routes[0] = Some(ended.clone());
        let mut one_class = vec![u32::MAX; graph.nodes.len()];
        one_class[in0 as usize] = 7;
        one_class[in1 as usize] = 7;
        let same = RouteOptions {
            start: Some(start.clone()),
            equivalent: one_class.clone(),
            ..RouteOptions::default()
        };
        let (kept, report) = route(&netlist, &graph, &placement, &same).unwrap();
        assert_eq!(report.iterations[0].rerouted, 0);
        assert_eq!(kept.route(0).unwrap().moved, ended.moved);
        let mut two_classes = one_class;
        two_classes[in1 as usize] = 8;
        let apart = RouteOptions {
            start: Some(start),
            equivalent: two_classes,
            ..RouteOptions::default()
        };
        let (again, report) = route(&netlist, &graph, &placement, &apart).unwrap();
        assert_eq!(report.iterations[0].rerouted, 1);
        assert!(again.route(0).unwrap().moved.is_empty());
        assert!(again.route(0).unwrap().nodes.contains(&in0));
    }

    #[test]
    fn two_signals_take_a_track_each() {
        // Two signals crossing the same stretch with two tracks: the
        // router gives them one each, and the present-congestion cost is
        // enough to do it in the first pass.
        let (_, graph) = line(6, 2);
        let netlist = pairs(2);
        let placement = place_in_order(&netlist, &graph, &[0, 5, 1, 4]);
        let (routing, report) =
            route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap();
        assert_eq!(report.iterations.last().unwrap().overused_nodes, 0);
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        let a: BTreeSet<NodeId> = routing.route(0).unwrap().nodes.iter().copied().collect();
        let b: BTreeSet<NodeId> = routing.route(1).unwrap().nodes.iter().copied().collect();
        assert!(a.is_disjoint(&b), "{a:?} {b:?}");
    }

    /// A row of tiles with one track each, plus a second row of tracks
    /// above it: going the long way round costs two extra hops.
    fn detour(length: u32) -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("detour", "test", length, 2);
        let track = |t: &mut TileType| {
            t.wires.push(WireDecl {
                name: "track".to_owned(),
                dx: 0,
                dy: 0,
            });
            for (dx, row) in [(-1, 0), (1, 0)] {
                t.pips.push(PipDecl {
                    from: WireRef::at("track", dx, row),
                    to: WireRef::local("track"),
                    bits: vec![ConfigBit::new(0, 0)],
                });
            }
        };
        let mut main = TileType::new("main", "main", 8, 8);
        track(&mut main);
        for n in 0..2 {
            main.wires.push(WireDecl {
                name: format!("out{n}"),
                dx: 0,
                dy: 0,
            });
            main.wires.push(WireDecl {
                name: format!("in{n}"),
                dx: 0,
                dy: 0,
            });
            let mut src = BelDecl::new(format!("src{n}"), "lut");
            src.pins
                .push(("o".to_owned(), WireRef::local(format!("out{n}"))));
            main.bels.push(src);
            let mut dst = BelDecl::new(format!("dst{n}"), "ff");
            dst.pins
                .push(("d".to_owned(), WireRef::local(format!("in{n}"))));
            main.bels.push(dst);
            main.pips.push(PipDecl {
                from: WireRef::local(format!("out{n}")),
                to: WireRef::local("track"),
                bits: vec![ConfigBit::new(1, 0)],
            });
            main.pips.push(PipDecl {
                from: WireRef::local("track"),
                to: WireRef::local(format!("in{n}")),
                bits: vec![ConfigBit::new(1, 1)],
            });
        }
        main.pips.push(PipDecl {
            from: WireRef::local("track"),
            to: WireRef::at("track", 0, 1),
            bits: vec![ConfigBit::new(2, 0)],
        });
        main.pips.push(PipDecl {
            from: WireRef::at("track", 0, 1),
            to: WireRef::local("track"),
            bits: vec![ConfigBit::new(2, 1)],
        });
        let mut aux = TileType::new("aux", "aux", 8, 8);
        track(&mut aux);
        arch.tile_types.push(main);
        arch.tile_types.push(aux);
        for x in 0..length {
            arch.set_tile(x, 0, 0);
            arch.set_tile(x, 1, 1);
        }
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// The property PathFinder exists for: two signals want one track,
    /// the detour is too expensive to take at first, and the growing
    /// present-congestion cost makes one of them take it anyway.
    #[test]
    fn a_free_first_pass_collides_and_the_second_starts_the_negotiation() {
        // The detour fabric with a present factor high enough that a
        // charged first pass would send the second signal round at once:
        // with the first pass free, both take the short track, collide,
        // and the negotiation from the second pass on resolves it. Would
        // catch `first_pass_present` being ignored (no collision, one
        // pass) or applied past the first pass (a free second pass
        // collides again, and so does every one after it); would not
        // catch a growth that started a pass late.
        let (_, graph) = detour(8);
        let netlist = pairs(2);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, (bel, tile)) in [("src0", 0), ("dst0", 7), ("src1", 1), ("dst1", 6)]
            .into_iter()
            .enumerate()
        {
            let site = graph
                .site_index(&format!("X{tile}Y0/{bel}"))
                .expect("the bel exists");
            placement.place(index, site);
        }
        let options = RouteOptions {
            present_factor: 10.0,
            first_pass_present: Some(0.0),
            ..RouteOptions::default()
        };
        let (routing, report) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(
            report.iterations[0].total_overuse > 0,
            "{}",
            report.to_text()
        );
        assert_eq!(report.iterations.len(), 2, "{}", report.to_text());
        assert_eq!(report.iterations[1].overused_nodes, 0);
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        // Each pass's own work adds up to the route's, and the first pass
        // routes every signal: the counts a long route's log is read by.
        let visited: u64 = report.iterations.iter().map(|i| i.visited).sum();
        assert_eq!(visited, report.visited);
        assert!(report.iterations.iter().all(|i| i.visited > 0));
        assert_eq!(report.iterations[0].rerouted, 2);
    }

    /// **A signal's box is drawn round where its terminals are served,
    /// and holds the search to it.** On the detour fabric the second
    /// signal has to go round by the row above. The box takes in the wires
    /// two hops from each terminal (`terminal_reach`), and the sink's
    /// track reaches the row above in one, so even a margin of zero holds
    /// the detour and the two separate. Drawn round the terminals' tiles
    /// alone it would not, and a congested path inside a box is still a
    /// path: the negotiation could not have finished. That is what left a
    /// 7-series MMCM's pins outside their boxes.
    ///
    /// Would catch the two hops being dropped (margin zero would no longer
    /// converge); the box's own geometry is the next test's.
    #[test]
    fn a_signals_box_takes_in_the_wires_that_serve_its_terminals() {
        let (_, graph) = detour(8);
        let netlist = pairs(2);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, (bel, tile)) in [("src0", 0), ("dst0", 7), ("src1", 1), ("dst1", 6)]
            .into_iter()
            .enumerate()
        {
            let site = graph
                .site_index(&format!("X{tile}Y0/{bel}"))
                .expect("the bel exists");
            placement.place(index, site);
        }
        let options = RouteOptions {
            present_factor: 0.05,
            present_growth: 3.0,
            max_iterations: 12,
            bounding_margin: Some(0),
            // The box is for signals kept off a clock network; these two
            // are, though this fabric has none.
            network_signals: vec![false, false],
            ..RouteOptions::default()
        };
        let (routing, report) = route(&netlist, &graph, &placement, &options)
            .expect("the row above is two hops from the sinks, so inside the box");
        assert_eq!(report.iterations.last().unwrap().overused_nodes, 0);
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
    }

    /// **A box's hops are programmable pips; a wire's joins are followed
    /// free.** A column of five tiles in which a pin at the bottom is fed
    /// along a wire that is a chain of bit-less joins up to the top, where
    /// the only programmable pip feeds it, as a 7-series MMCM's DRP pins
    /// are fed from interconnect up to ten rows away. The pin's reach must
    /// take in the top tile's track. Counting every pip a hop, as the box
    /// once did, reaches the first two rows only — checked here too, so the
    /// fixture is known to need the change. Would catch the joins counted
    /// as hops again; would not catch a join limit too small for a real
    /// wire, which this chain of four is well within.
    #[test]
    fn a_boxs_hops_are_programmable_pips_and_a_wires_joins_are_free() {
        let mut arch = Arch::new("column", "test", 1, 5);
        let wire = |t: &mut TileType, name: &str| {
            t.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        };
        let join_from_above = |t: &mut TileType| {
            t.pips.push(PipDecl {
                from: WireRef::at("j", 0, 1),
                to: WireRef::local("j"),
                bits: vec![],
            });
        };
        let mut bottom = TileType::new("bottom", "bottom", 8, 8);
        wire(&mut bottom, "j");
        wire(&mut bottom, "in");
        join_from_above(&mut bottom);
        bottom.pips.push(PipDecl {
            from: WireRef::local("j"),
            to: WireRef::local("in"),
            bits: vec![],
        });
        let mut dst = BelDecl::new("dst", "ff");
        dst.pins.push(("d".to_owned(), WireRef::local("in")));
        bottom.bels.push(dst);
        let mut middle = TileType::new("middle", "middle", 8, 8);
        wire(&mut middle, "j");
        join_from_above(&mut middle);
        let mut top = TileType::new("top", "top", 8, 8);
        wire(&mut top, "j");
        wire(&mut top, "track");
        top.pips.push(PipDecl {
            from: WireRef::local("track"),
            to: WireRef::local("j"),
            bits: vec![ConfigBit::new(0, 0)],
        });
        arch.tile_types.push(bottom);
        arch.tile_types.push(middle);
        arch.tile_types.push(top);
        arch.set_tile(0, 0, 0);
        for y in 1..4 {
            arch.set_tile(0, y, 1);
        }
        arch.set_tile(0, 4, 2);
        let graph = arch.build_graph();
        let pin = graph.sites[graph.site_index("X0Y0/dst").expect("the bel exists")]
            .pin("d")
            .expect("the pin has a node");
        let track = (0..u32::try_from(graph.nodes.len()).unwrap())
            .find(|n| graph.wire(*n).name == "track")
            .expect("the top tile has its track");
        // The pin as the only terminal that matters: its own walk inwards.
        let sink_only = Terminals {
            signal: 0,
            source: pin,
            sinks: vec![Sink {
                node: pin,
                name: "dst.d".to_owned(),
                pin: 0,
            }],
        };
        let reached: HashSet<NodeId> = terminal_reach(&graph, &sink_only).collect();
        assert!(
            reached.contains(&track),
            "the top tile's track is two programmable hops at most"
        );
        // Every pip a hop: two from the pin are its own tile's `j` and the
        // row above's.
        let mut every: HashSet<NodeId> = HashSet::from([pin]);
        let mut frontier = vec![pin];
        for _ in 0..2 {
            let next: Vec<NodeId> = frontier
                .iter()
                .flat_map(|n| graph.incoming(*n).iter().map(|p| graph.pip(*p).from))
                .collect();
            every.extend(next.iter().copied());
            frontier = next;
        }
        let highest = every.iter().map(|n| graph.wire(*n).tile.1).max();
        assert_eq!(
            highest,
            Some(1),
            "counting joins as hops stops at the second row"
        );
        assert!(!every.contains(&track));
    }

    /// The box's own geometry: a wire is inside when any tile it reaches
    /// is, and a global wire always is. Would catch a wire judged by its
    /// first tile alone, which would shut a long line out of a box it
    /// crosses.
    #[test]
    fn a_wire_is_in_a_box_when_any_tile_it_reaches_is() {
        let at = |tile: (u32, u32), span: (i32, i32), global: bool| Geometry {
            tile,
            span,
            base: 1.0,
            global,
            reserved: false,
            closed: false,
            delay: 0.0,
            ps: 0,
            root: 0,
            entry: false,
            ahead: lookahead::NO_ROW,
            ahead_at: tile,
        };
        let b = Bounds {
            x0: 4,
            y0: 4,
            x1: 6,
            y1: 6,
        };
        assert!(b.touches(&at((5, 5), (0, 0), false)));
        assert!(!b.touches(&at((8, 5), (0, 0), false)));
        assert!(
            b.touches(&at((8, 5), (-3, 0), false)),
            "a long line west into the box"
        );
        assert!(
            !b.touches(&at((8, 5), (3, 0), false)),
            "and one east, away from it"
        );
        assert!(b.touches(&at((0, 0), (0, 0), true)));
    }

    #[test]
    fn congestion_is_negotiated_away() {
        let (_, graph) = detour(8);
        let netlist = pairs(2);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, (bel, tile)) in [("src0", 0), ("dst0", 7), ("src1", 1), ("dst1", 6)]
            .into_iter()
            .enumerate()
        {
            let site = graph
                .site_index(&format!("X{tile}Y0/{bel}"))
                .expect("the bel exists");
            placement.place(index, site);
        }
        let options = RouteOptions {
            // Low enough that one shared track is cheaper than the
            // detour, so the first pass collides.
            present_factor: 0.05,
            present_growth: 3.0,
            ..RouteOptions::default()
        };
        let (routing, report) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(
            report.iterations.len() > 1,
            "the first pass should have collided:\n{}",
            report.to_text()
        );
        assert!(report.iterations[0].total_overuse > 0);
        assert_eq!(report.iterations.last().unwrap().overused_nodes, 0);
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        // One of them ended up on the second row.
        let used_aux = routing
            .routes()
            .any(|r| r.nodes.iter().any(|n| graph.wire(*n).tile.1 == 1));
        assert!(used_aux, "nobody took the detour");
    }

    /// [`RouteOptions::node_base`]: a class of wire made cheap is taken
    /// although the path through it is longer.
    ///
    /// The detour fabric is the smallest thing that can show it. One signal,
    /// nothing in its way, and two ways across: the main row, which is the
    /// shortest, and the row above it, which costs two extra hops. With a
    /// uniform base the router takes the short way; with the second row at a
    /// twentieth of the cost it takes the long one.
    ///
    /// **This pins the cost half of the knob and not the heuristic half.**
    /// It was checked: with the `state.base_of(node)` taken out of
    /// [`maze`]'s heuristic this test still passes, because eight tiles is
    /// too short a detour for the over-estimate to matter. The heuristic
    /// half was needed on a real fabric and its evidence is a measurement
    /// there rather than a synthetic case here — seven of a counter's
    /// twenty-six flip-flops on a Lattice ECP5 took a data wire to their
    /// clock pin with the base alone in place, because the search had
    /// already reached the sink by another route before the cheap class was
    /// expanded. See
    /// `super::trellis::TrellisFabric::clock_node_costs`.
    /// With [`RouteOptions::reroute_congested_only`], a signal nothing
    /// contends with is routed once and left alone, and the two that
    /// collide still negotiate. Two signals collide on one track as in
    /// `congestion_is_negotiated_away`, and a third, far from them, is
    /// alone. It would catch the option skipping the colliding signals
    /// (they would never converge) or doing nothing (the expansion would
    /// queue as much as without it); it would not catch a congested
    /// signal skipped in one iteration and taken up in the next.
    #[test]
    fn rerouting_only_congested_signals_leaves_the_others_and_still_converges() {
        let (_, graph) = detour(12);
        let netlist = pairs(3);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, (bel, tile)) in [
            ("src0", 0),
            ("dst0", 7),
            ("src1", 1),
            ("dst1", 6),
            ("src0", 9),
            ("dst0", 11),
        ]
        .into_iter()
        .enumerate()
        {
            let site = graph
                .site_index(&format!("X{tile}Y0/{bel}"))
                .expect("the bel exists");
            placement.place(index, site);
        }
        let all = RouteOptions {
            present_factor: 0.05,
            present_growth: 3.0,
            ..RouteOptions::default()
        };
        let some = RouteOptions {
            reroute_congested_only: true,
            ..all.clone()
        };
        let (every, every_report) = route(&netlist, &graph, &placement, &all).unwrap();
        let (only, only_report) = route(&netlist, &graph, &placement, &some).unwrap();
        assert!(
            only_report.iterations.len() > 1,
            "{}",
            only_report.to_text()
        );
        assert_eq!(only_report.iterations.last().unwrap().overused_nodes, 0);
        assert!(only.verify(&netlist, &graph, &placement).is_empty());
        let alone = netlist.routable()[2];
        assert_eq!(every.route(alone), only.route(alone));
        assert!(
            only_report.queued < every_report.queued,
            "{} against {}",
            only_report.queued,
            every_report.queued
        );
    }

    #[test]
    fn a_cheap_class_of_wire_is_taken_although_the_path_is_longer() {
        let (_, graph) = detour(8);
        let netlist = pairs(1);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, (bel, tile)) in [("src0", 0), ("dst0", 7)].into_iter().enumerate() {
            let site = graph
                .site_index(&format!("X{tile}Y0/{bel}"))
                .expect("the bel exists");
            placement.place(index, site);
        }
        let on_second_row = |routing: &Routing| {
            routing
                .routes()
                .any(|r| r.nodes.iter().any(|n| graph.wire(*n).tile.1 == 1))
        };

        let (plain, _) = route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap();
        assert!(
            !on_second_row(&plain),
            "with nothing in the way the short path is the one to take"
        );

        let mut base = vec![1.0f32; graph.nodes.len()];
        for (index, wire) in graph.nodes.iter().enumerate() {
            if wire.tile.1 == 1 {
                base[index] = 0.05;
            }
        }
        let options = RouteOptions {
            node_base: base,
            ..RouteOptions::default()
        };
        let (steered, report) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(on_second_row(&steered), "the preference was not followed");
        assert!(
            steered.pips(0).len() > plain.pips(0).len(),
            "the cheap path should be the longer one: {} against {}",
            steered.pips(0).len(),
            plain.pips(0).len()
        );
        // And it is still a route: a preference changes which wires are
        // chosen and nothing about whether they join up.
        assert!(steered.verify(&netlist, &graph, &placement).is_empty());
        assert_eq!(report.iterations.last().unwrap().overused_nodes, 0);

        // A vector of the wrong length is ignored rather than trusted, so a
        // caller that builds one against a stale graph gets the old
        // behaviour instead of a panic or a silent mis-scaling.
        let options = RouteOptions {
            node_base: vec![0.05; graph.nodes.len() - 1],
            ..RouteOptions::default()
        };
        let (ignored, _) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(!on_second_row(&ignored));
    }

    /// [`Timing`]: a critical connection leaves a cheap long path for the
    /// fast short one. This is `a_cheap_class_of_wire_is_taken_although_the_path_is_longer`
    /// with the router told about delay: the second row is cheap, so the
    /// first pass takes it, and the one connection there is is the longest
    /// path, so the analysis makes it as critical as anything can be and
    /// the next pass weighs its delay and takes the main row.
    ///
    /// It pins the reported longest path too, which is the analysis' sum:
    /// one unit for the lookup table and one for each node after the
    /// source. It would catch the criticality never reaching the cost (the
    /// route would stay on the second row), the delay never reaching the
    /// sum, or the router stopping before the analysis had been used. It
    /// would not catch a wrong criticality of an uncritical connection:
    /// there is only one connection, and `the_analysis_finds_the_longest_path_and_who_is_on_it`
    /// is the test of that.
    #[test]
    fn a_critical_connection_takes_the_fast_path_over_the_cheap_one() {
        let (_, graph) = detour(8);
        let netlist = pairs(1);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, (bel, tile)) in [("src0", 0), ("dst0", 7)].into_iter().enumerate() {
            let site = graph
                .site_index(&format!("X{tile}Y0/{bel}"))
                .expect("the bel exists");
            placement.place(index, site);
        }
        let on_second_row = |routing: &Routing| {
            routing
                .routes()
                .any(|r| r.nodes.iter().any(|n| graph.wire(*n).tile.1 == 1))
        };
        let mut base = vec![1.0f32; graph.nodes.len()];
        for (index, wire) in graph.nodes.iter().enumerate() {
            if wire.tile.1 == 1 {
                base[index] = 0.05;
            }
        }
        let options = RouteOptions {
            node_base: base,
            timing: Some(Timing::for_netlist(&netlist, vec![1; graph.nodes.len()], 1)),
            ..RouteOptions::default()
        };
        let (routing, report) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(!on_second_row(&routing), "{}", report.to_text());
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        let critical: Vec<u64> = report
            .iterations
            .iter()
            .map(|i| i.critical.unwrap())
            .collect();
        // The cheap way: up, along nine tracks, down and in, and the table.
        // The fast way: eight tracks and in, and the table.
        let fast = u64::try_from(routing.pips(0).len()).unwrap() + 1;
        assert_eq!(fast, 10);
        assert!(critical[0] > fast, "{critical:?}");
        assert_eq!(*critical.last().unwrap(), fast, "{critical:?}");
        assert_eq!(report.iterations.len(), 4, "{}", report.to_text());
        assert!(report.to_text().contains("longest path 10"));
    }

    /// **[`Timing::search_budget`]: a critical search that gives up is
    /// made again as an uncritical one.** The fast-path test's design,
    /// whose one connection is as critical as can be and so takes the fast
    /// main row; with a budget of one node every critical search gives up,
    /// the connection is routed for congestion alone, takes the cheap
    /// second row, and the report counts the searches that gave up. Would
    /// catch the budget ignored (the main row, no count), or a search that
    /// gives up left unrouted (an error); would not catch a budget too
    /// small for a real design, which is the default's to get right.
    #[test]
    fn a_critical_search_past_its_budget_is_made_uncritical() {
        let (_, graph) = detour(8);
        let netlist = pairs(1);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, (bel, tile)) in [("src0", 0), ("dst0", 7)].into_iter().enumerate() {
            let site = graph
                .site_index(&format!("X{tile}Y0/{bel}"))
                .expect("the bel exists");
            placement.place(index, site);
        }
        let on_second_row = |routing: &Routing| {
            routing
                .routes()
                .any(|r| r.nodes.iter().any(|n| graph.wire(*n).tile.1 == 1))
        };
        let mut base = vec![1.0f32; graph.nodes.len()];
        for (index, wire) in graph.nodes.iter().enumerate() {
            if wire.tile.1 == 1 {
                base[index] = 0.05;
            }
        }
        let run = |budget: u64| {
            let mut timing = Timing::for_netlist(&netlist, vec![1; graph.nodes.len()], 1);
            timing.search_budget = budget;
            let options = RouteOptions {
                node_base: base.clone(),
                timing: Some(timing),
                ..RouteOptions::default()
            };
            let (routing, report) = route(&netlist, &graph, &placement, &options).unwrap();
            assert!(routing.verify(&netlist, &graph, &placement).is_empty());
            (on_second_row(&routing), report.gave_up)
        };
        assert_eq!(run(CRITICAL_SEARCH_BUDGET), (false, 0));
        let (second, gave_up) = run(1);
        assert!(second, "uncritical, the cheap row");
        assert!(gave_up > 0);
    }

    /// **A signal rerouted for congestion keeps its clear branches.** One
    /// source at the west end of a line and two sinks, three and eight
    /// tiles along it, routed; then a node of the far branch, past the
    /// near sink, is made overused. The near sink's branch is kept, with
    /// its pips and the source, and the far sink is the one left to route
    /// again; with the overused node on the shared trunk instead, neither
    /// is kept. Would catch a branch kept through an overused node, a
    /// clear one dropped, or a kept tree with nodes no kept sink needs;
    /// would not catch the router then failing to join the rest, which
    /// the congestion test with this on is for.
    #[test]
    fn a_signal_rerouted_for_congestion_keeps_its_clear_branches() {
        let (_, graph) = line(10, 1);
        let mut netlist = pairs(2);
        // Make it one signal of two sinks: dst1 reads src0.
        let dst1_pin = netlist.signals[1].sinks[0];
        netlist.pins[dst1_pin].signal = Some(0);
        netlist.signals[0].sinks.push(dst1_pin);
        netlist.signals[1].sinks.clear();
        let placement = place_in_order(&netlist, &graph, &[0, 3, 0, 8]);
        let (routing, _) = route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap();
        let route = routing.route(0).unwrap().clone();
        let node_of = |pin: usize| {
            let p = &netlist.pins[pin];
            graph.sites[placement.site_of(p.instance).unwrap()]
                .pin(&p.role)
                .unwrap()
        };
        let terminals = Terminals {
            signal: 0,
            source: route.source,
            sinks: netlist.signals[0]
                .sinks
                .iter()
                .map(|pin| Sink {
                    node: node_of(*pin),
                    name: String::new(),
                    pin: *pin,
                })
                .collect(),
        };
        let mut geometry = Geometry::of(&graph, &[], &[], &[], None);
        let mut state = State::new(physical_nodes(&graph));
        Geometry::join(&mut geometry, &state.group, &[]);
        for root in state.roots(&route.nodes) {
            state.usage[root as usize].occupancy += 1;
        }
        let track = |x: u32| {
            graph
                .nodes
                .iter()
                .position(|w| w.name == "track0" && w.tile == (x, 0))
                .map(|n| NodeId::try_from(n).unwrap())
                .unwrap()
        };
        // Past the near sink: the far one goes, the near one stays.
        let far = state.group[track(6) as usize] as usize;
        state.usage[far].occupancy += 1;
        let kept = kept_part(&graph, &geometry, &state, &route, &terminals);
        assert_eq!(kept.connected, vec![true, false]);
        assert!(kept.tree.contains_key(&route.source));
        assert!(
            kept.tree
                .contains_key(&node_of(netlist.signals[0].sinks[0]))
        );
        assert!(!kept.tree.contains_key(&track(6)));
        assert!(
            !kept.tree.contains_key(&track(5)),
            "no node only the far sink needed"
        );
        for pip in &kept.pips {
            assert!(kept.tree.contains_key(&graph.pip(*pip).to));
        }
        // On the trunk both share: nothing is kept but the source.
        state.usage[far].occupancy -= 1;
        let trunk = state.group[track(1) as usize] as usize;
        state.usage[trunk].occupancy += 1;
        let kept = kept_part(&graph, &geometry, &state, &route, &terminals);
        assert_eq!(kept.connected, vec![false, false]);
        assert!(kept.pips.is_empty());
    }

    /// The congestion test with [`RouteOptions::incremental`] on: the
    /// congested signal keeps what is clear and the rest is rerouted, and
    /// the route still converges to one the netlist says is right. Would
    /// catch a kept tree the new branches cannot join, or a route whose
    /// kept part and new part leave a sink unreached (the verify fails);
    /// would not catch a convergence that is slower than ripping up whole.
    #[test]
    fn incremental_rerouting_still_negotiates_congestion_away() {
        let (_, graph) = detour(8);
        let netlist = pairs(2);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, (bel, tile)) in [("src0", 0), ("dst0", 7), ("src1", 1), ("dst1", 6)]
            .into_iter()
            .enumerate()
        {
            let site = graph
                .site_index(&format!("X{tile}Y0/{bel}"))
                .expect("the bel exists");
            placement.place(index, site);
        }
        let options = RouteOptions {
            present_factor: 0.05,
            present_growth: 3.0,
            reroute_congested_only: true,
            incremental: true,
            ..RouteOptions::default()
        };
        let (routing, report) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(report.iterations.len() > 1, "{}", report.to_text());
        assert_eq!(report.iterations.last().unwrap().overused_nodes, 0);
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
    }

    /// **A pass that cleans up reroutes the critical signals once the
    /// route has converged.** The fast-path test's design, told to make
    /// only one pass of timing: it converges on the first, cheap and slow,
    /// and with no clean-up stops there; with one, the next pass reroutes
    /// its connection, the longest path, and takes the fast row. Would
    /// catch the clean-up pass not rerouting critical signals (the route
    /// stays on the second row) or not run at all (one iteration); would
    /// not catch a clean-up that unsettles a congested design, which this
    /// one is not.
    #[test]
    fn a_pass_that_cleans_up_reroutes_the_critical_signals() {
        let (_, graph) = detour(8);
        let netlist = pairs(1);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, (bel, tile)) in [("src0", 0), ("dst0", 7)].into_iter().enumerate() {
            let site = graph
                .site_index(&format!("X{tile}Y0/{bel}"))
                .expect("the bel exists");
            placement.place(index, site);
        }
        let on_second_row = |routing: &Routing| {
            routing
                .routes()
                .any(|r| r.nodes.iter().any(|n| graph.wire(*n).tile.1 == 1))
        };
        let mut base = vec![1.0f32; graph.nodes.len()];
        for (index, wire) in graph.nodes.iter().enumerate() {
            if wire.tile.1 == 1 {
                base[index] = 0.05;
            }
        }
        let run = |cleanups: u32| {
            let mut timing = Timing::for_netlist(&netlist, vec![1; graph.nodes.len()], 1);
            timing.passes = 1;
            timing.cleanups = cleanups;
            let options = RouteOptions {
                node_base: base.clone(),
                reroute_congested_only: true,
                timing: Some(timing),
                ..RouteOptions::default()
            };
            route(&netlist, &graph, &placement, &options).unwrap()
        };
        let (plain, report) = run(0);
        assert!(on_second_row(&plain), "{}", report.to_text());
        assert_eq!(report.iterations.len(), 1);
        let (cleaned, report) = run(1);
        assert!(!on_second_row(&cleaned), "{}", report.to_text());
        assert_eq!(report.iterations.len(), 2, "{}", report.to_text());
    }

    /// **[`Timing::present_cap`]: a critical connection takes a held wire
    /// when congestion is dear, and the holder moves.** One tile: `n0`
    /// (routed first) has a fast wire `f1` and a dearer `g1`; `n1` has
    /// `f1` too, or a slow way of three wires. With a present factor as
    /// high as the last passes of a big design's, the first pass leaves
    /// `n1` the slow way, and uncapped every later one does too, a held
    /// wire costing it more than the long way round; capped, its second
    /// pass takes `f1`, the next moves `n0` to `g1`, and the longest path
    /// shortens. Would catch the cap not reaching the cost (`n1` stays
    /// slow). Would not catch the cap reaching an uncritical search too:
    /// `n0`'s `g1` is still cheaper than a held `f1` at a cap of 30
    /// (checked by capping every search). Nor a cap that stops a
    /// congested design converging, which two signals cannot show.
    #[test]
    fn a_capped_critical_connection_takes_a_held_wire_and_the_holder_moves() {
        let mut arch = Arch::new("cap", "test", 1, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        for name in ["out0", "out1", "in0", "in1", "f1", "g1", "s1", "s2", "s3"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for n in 0..2 {
            let mut src = BelDecl::new(format!("src{n}"), "lut");
            src.pins
                .push(("o".to_owned(), WireRef::local(format!("out{n}"))));
            tile.bels.push(src);
            let mut dst = BelDecl::new(format!("dst{n}"), "ff");
            dst.pins
                .push(("d".to_owned(), WireRef::local(format!("in{n}"))));
            tile.bels.push(dst);
        }
        let arcs = [
            ("out0", "f1"),
            ("f1", "in0"),
            ("out0", "g1"),
            ("g1", "in0"),
            ("out1", "f1"),
            ("f1", "in1"),
            ("out1", "s1"),
            ("s1", "s2"),
            ("s2", "s3"),
            ("s3", "in1"),
        ];
        for (k, (from, to)) in arcs.into_iter().enumerate() {
            tile.pips.push(PipDecl {
                from: WireRef::local(from),
                to: WireRef::local(to),
                bits: vec![ConfigBit::new(0, u32::try_from(k).unwrap_or(0))],
            });
        }
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();
        let netlist = pairs(2);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, site) in ["src0", "dst0", "src1", "dst1"].iter().enumerate() {
            let site = graph.site_index(&format!("X0Y0/{site}")).expect("site");
            placement.place(index, site);
        }
        let wire = |name: &str| {
            (0..graph.nodes.len())
                .map(|i| NodeId::try_from(i).unwrap_or(0))
                .find(|n| graph.wire(*n).full_name() == format!("X0Y0/{name}"))
                .expect("the wire")
        };
        let mut base = vec![1.0f32; graph.nodes.len()];
        base[wire("g1") as usize] = 1.5;
        let run = |cap: f64| {
            let mut timing = Timing::for_netlist(&netlist, vec![1; graph.nodes.len()], 1);
            timing.present_cap = cap;
            let options = RouteOptions {
                node_base: base.clone(),
                present_factor: 1e6,
                timing: Some(timing),
                ..RouteOptions::default()
            };
            let (routing, report) = route(&netlist, &graph, &placement, &options).unwrap();
            assert!(routing.verify(&netlist, &graph, &placement).is_empty());
            assert_eq!(report.iterations.last().map(|i| i.overused_nodes), Some(0));
            let on = |signal: usize, name: &str| {
                routing.route(signal).unwrap().nodes.contains(&wire(name))
            };
            (
                on(0, "f1"),
                on(1, "f1"),
                report.iterations.last().and_then(|i| i.critical),
            )
        };
        // Uncapped: n0 on the fast wire, n1 the slow way, five long (the
        // table and four wires).
        assert_eq!(run(f64::INFINITY), (true, false, Some(5)));
        // Capped: n1 on the fast wire, three long, and n0 moved off it.
        assert_eq!(run(30.0), (false, true, Some(3)));
    }

    /// **[`RouteOptions::uncritical_present_cap`] reaches an uncritical
    /// search, and grows once the overuse falls below
    /// [`RouteOptions::uncritical_cap_until`].** One tile: `n0` (routed
    /// first) has the wire `f` or a way of six wires, and `n1` has `f` or
    /// `g`, which costs fifty, so `n0` is the one to move. The first pass
    /// is free, so both take `f`. Uncapped, the second pass's charge moves
    /// `n0` at once. Capped at 1 and never grown, only the history moves
    /// it, at the fourth. Capped, and growing below two overused nodes, the
    /// third. Would catch the cap not reaching an uncritical search (the
    /// capped route is the uncapped one), never growing (the grown one is
    /// the capped one), or lifted at once (the grown one is the uncapped
    /// one). Would not catch it reaching critical searches too, with no
    /// timing here, nor the stall lifting it.
    #[test]
    fn an_uncritical_search_pays_the_capped_charge_until_it_grows() {
        let mut arch = Arch::new("loose", "test", 1, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        let long = ["s1", "s2", "s3", "s4", "s5", "s6"];
        for name in ["out0", "out1", "in0", "in1", "f", "g"].iter().chain(&long) {
            tile.wires.push(WireDecl {
                name: (*name).to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for n in 0..2 {
            let mut src = BelDecl::new(format!("src{n}"), "lut");
            src.pins
                .push(("o".to_owned(), WireRef::local(format!("out{n}"))));
            tile.bels.push(src);
            let mut dst = BelDecl::new(format!("dst{n}"), "ff");
            dst.pins
                .push(("d".to_owned(), WireRef::local(format!("in{n}"))));
            tile.bels.push(dst);
        }
        let mut arcs = vec![
            ("out0", "f"),
            ("f", "in0"),
            ("out1", "f"),
            ("f", "in1"),
            ("out1", "g"),
            ("g", "in1"),
        ];
        let way: Vec<&str> = ["out0"]
            .iter()
            .chain(&long)
            .chain(&["in0"])
            .copied()
            .collect();
        arcs.extend(way.windows(2).map(|w| (w[0], w[1])));
        for (k, (from, to)) in arcs.into_iter().enumerate() {
            tile.pips.push(PipDecl {
                from: WireRef::local(from),
                to: WireRef::local(to),
                bits: vec![ConfigBit::new(0, u32::try_from(k).unwrap_or(0))],
            });
        }
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();
        let netlist = pairs(2);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, site) in ["src0", "dst0", "src1", "dst1"].iter().enumerate() {
            let site = graph.site_index(&format!("X0Y0/{site}")).expect("site");
            placement.place(index, site);
        }
        let g = (0..graph.nodes.len())
            .find(|n| graph.wire(NodeId::try_from(*n).unwrap_or(0)).full_name() == "X0Y0/g")
            .expect("the wire");
        let mut base = vec![1.0f32; graph.nodes.len()];
        base[g] = 50.0;
        let run = |cap: f64, until: usize| {
            let options = RouteOptions {
                node_base: base.clone(),
                present_factor: 1e6,
                first_pass_present: Some(0.0),
                uncritical_present_cap: cap,
                uncritical_cap_until: until,
                ..RouteOptions::default()
            };
            let (routing, report) = route(&netlist, &graph, &placement, &options).unwrap();
            assert!(routing.verify(&netlist, &graph, &placement).is_empty());
            assert_eq!(report.iterations.last().map(|i| i.overused_nodes), Some(0));
            let on_f = routing
                .route(0)
                .unwrap()
                .nodes
                .iter()
                .any(|n| graph.wire(*n).full_name() == "X0Y0/f");
            assert!(!on_f, "{}", report.to_text());
            report.iterations.len()
        };
        assert_eq!(run(f64::INFINITY, 0), 2);
        assert_eq!(run(1.0, 0), 4);
        assert_eq!(run(1.0, 2), 3);
    }

    /// **A clean-up that does not converge keeps the legal routing it
    /// began from.** The capped-wire test's tile, with one pass of timing
    /// and one clean-up: the first pass is legal (`n1` the slow way), and
    /// the clean-up moves `n1` onto `n0`'s fast wire, overusing it, which
    /// the pass after resolves. Stopped after the clean-up's first pass,
    /// the route is the first pass's, legal, and says so; given the pass
    /// after, the clean-up converges and is what is kept. Would catch the
    /// legal routing thrown away (an error, as every such route was
    /// before), or kept when the clean-up did converge. Would not catch
    /// [`CLEANUP_PASSES`] itself, which needs a clean-up that goes on
    /// failing for twelve passes; the stop is the same as the route's
    /// budget running out.
    #[test]
    fn a_clean_up_that_does_not_converge_keeps_the_legal_routing() {
        let mut arch = Arch::new("cleanup", "test", 1, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        for name in ["out0", "out1", "in0", "in1", "f1", "g1", "s1", "s2", "s3"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for n in 0..2 {
            let mut src = BelDecl::new(format!("src{n}"), "lut");
            src.pins
                .push(("o".to_owned(), WireRef::local(format!("out{n}"))));
            tile.bels.push(src);
            let mut dst = BelDecl::new(format!("dst{n}"), "ff");
            dst.pins
                .push(("d".to_owned(), WireRef::local(format!("in{n}"))));
            tile.bels.push(dst);
        }
        let arcs = [
            ("out0", "f1"),
            ("f1", "in0"),
            ("out0", "g1"),
            ("g1", "in0"),
            ("out1", "f1"),
            ("f1", "in1"),
            ("out1", "s1"),
            ("s1", "s2"),
            ("s2", "s3"),
            ("s3", "in1"),
        ];
        for (k, (from, to)) in arcs.into_iter().enumerate() {
            tile.pips.push(PipDecl {
                from: WireRef::local(from),
                to: WireRef::local(to),
                bits: vec![ConfigBit::new(0, u32::try_from(k).unwrap_or(0))],
            });
        }
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();
        let netlist = pairs(2);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, site) in ["src0", "dst0", "src1", "dst1"].iter().enumerate() {
            let site = graph.site_index(&format!("X0Y0/{site}")).expect("site");
            placement.place(index, site);
        }
        let f1 = (0..graph.nodes.len())
            .map(|i| NodeId::try_from(i).unwrap_or(0))
            .find(|n| graph.wire(*n).full_name() == "X0Y0/f1")
            .expect("the wire");
        let mut base = vec![1.0f32; graph.nodes.len()];
        for (index, wire) in graph.nodes.iter().enumerate() {
            if wire.full_name() == "X0Y0/g1" {
                base[index] = 1.5;
            }
        }
        let run = |max_iterations: u32| {
            let mut timing = Timing::for_netlist(&netlist, vec![1; graph.nodes.len()], 1);
            timing.present_cap = 30.0;
            timing.passes = 1;
            timing.cleanups = 1;
            let options = RouteOptions {
                node_base: base.clone(),
                present_factor: 1e6,
                max_iterations,
                timing: Some(timing),
                ..RouteOptions::default()
            };
            let (routing, report) = route(&netlist, &graph, &placement, &options).unwrap();
            assert!(routing.verify(&netlist, &graph, &placement).is_empty());
            assert!(
                report.iterations.iter().any(|i| i.overused_nodes > 0),
                "the clean-up never overused anything: {}",
                report.to_text()
            );
            (
                routing.route(1).unwrap().nodes.contains(&f1),
                report.kept_legal,
            )
        };
        assert_eq!(run(2), (false, Some(1)));
        assert_eq!(run(40), (true, None));
    }

    /// **[`Timing::present_cap`] is lifted when two critical connections
    /// fight over one wire.** One tile: `n0` and `n1` both want the fast
    /// wire `f`, and each has its own slow way of three wires of a thousand
    /// units' delay. Both are the longest path and as critical as anything
    /// can be, so capped, each takes `f` from the other every pass, history
    /// growing far too slowly against a gap of 3,000 in delay, a hundred
    /// wires' worth among the 200 spare wires of one unit that make the
    /// fabric's mean (with no spares the gap was three wires' worth and
    /// history settled them at the eighteenth pass of forty). Lifted after
    /// [`STALL`] passes, one gives way and the route converges. Would catch
    /// the cap never lifted (the route ends congested); would not catch it
    /// lifted too early, which only costs the design the cap's gain.
    #[test]
    fn a_stalled_route_lifts_the_critical_cap() {
        let (iterations, report) = two_critical_connections_on_one_wire(u32::MAX);
        assert!(iterations > STALL, "{report}");
    }

    /// **[`Timing::present_cap_run`]: a node overused too long is charged
    /// in full, before the overuse as a whole has stalled.** The same tile
    /// as [`a_stalled_route_lifts_the_critical_cap`], where the route is
    /// held until the stall lifts the cap; with a run of three, one
    /// connection gives way well before that. Would catch the run not
    /// reaching the cost, or being reset by a pass the node stays overused.
    /// Would not catch the run lifting the cap for nodes that have not
    /// reached it, nor show the case that found it, an overuse that goes on
    /// falling elsewhere, which needs more nodes in dispute than this.
    #[test]
    fn a_node_overused_too_long_is_charged_in_full() {
        let (iterations, report) = two_critical_connections_on_one_wire(3);
        assert!(iterations < STALL, "{report}");
    }

    /// Routes `n0` and `n1`, both wanting one fast wire, each with its own
    /// slow way, under a [`Timing::present_cap`] of 30 and the given
    /// [`Timing::present_cap_run`]: how many passes it took, and the report.
    fn two_critical_connections_on_one_wire(run: u32) -> (usize, String) {
        let mut arch = Arch::new("stall", "test", 1, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        let mut names = vec!["out0", "out1", "in0", "in1", "f"];
        let slow = ["a1", "a2", "a3", "b1", "b2", "b3"];
        names.extend(slow);
        // Wires nothing reaches, of the fast wires' delay: the delay is
        // charged against the mean, and on a real fabric most wires are
        // fast, so that the slow way's gap is a hundred wires' worth.
        let spare: Vec<String> = (0..200).map(|k| format!("spare{k}")).collect();
        for name in names.into_iter().chain(spare.iter().map(String::as_str)) {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for n in 0..2 {
            let mut src = BelDecl::new(format!("src{n}"), "lut");
            src.pins
                .push(("o".to_owned(), WireRef::local(format!("out{n}"))));
            tile.bels.push(src);
            let mut dst = BelDecl::new(format!("dst{n}"), "ff");
            dst.pins
                .push(("d".to_owned(), WireRef::local(format!("in{n}"))));
            tile.bels.push(dst);
        }
        let arcs = [
            ("out0", "f"),
            ("f", "in0"),
            ("out1", "f"),
            ("f", "in1"),
            ("out0", "a1"),
            ("a1", "a2"),
            ("a2", "a3"),
            ("a3", "in0"),
            ("out1", "b1"),
            ("b1", "b2"),
            ("b2", "b3"),
            ("b3", "in1"),
        ];
        for (k, (from, to)) in arcs.into_iter().enumerate() {
            tile.pips.push(PipDecl {
                from: WireRef::local(from),
                to: WireRef::local(to),
                bits: vec![ConfigBit::new(0, u32::try_from(k).unwrap_or(0))],
            });
        }
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();
        let netlist = pairs(2);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, site) in ["src0", "dst0", "src1", "dst1"].iter().enumerate() {
            let site = graph.site_index(&format!("X0Y0/{site}")).expect("site");
            placement.place(index, site);
        }
        let mut delay = vec![1u32; graph.nodes.len()];
        for (index, slot) in delay.iter_mut().enumerate() {
            let name = graph.wire(NodeId::try_from(index).unwrap_or(0)).full_name();
            if slow.iter().any(|w| name == format!("X0Y0/{w}")) {
                *slot = 1000;
            }
        }
        let mut timing = Timing::for_netlist(&netlist, delay, 1);
        timing.present_cap = 30.0;
        timing.present_cap_run = run;
        let options = RouteOptions {
            // Past the cap from the first pass, or the run has nothing to lift.
            present_factor: 40.0,
            timing: Some(timing),
            ..RouteOptions::default()
        };
        let (routing, report) = route(&netlist, &graph, &placement, &options)
            .unwrap_or_else(|e| panic!("the route should converge: {e}"));
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        assert_eq!(report.iterations.last().map(|i| i.overused_nodes), Some(0));
        (report.iterations.len(), report.to_text())
    }

    /// **A critical sink of a net of many sinks may start at the
    /// source.** A tree along a line of forty tiles from a source at its
    /// west end, and a sink at its east end: the tree near the sink does
    /// not reach back to the source, and a sink of no criticality starts
    /// only from it; a critical one has the source among its seeds too,
    /// at no delay. Would catch the source left out of a critical sink's
    /// seeds, or put into an uncritical one's; would not catch the search
    /// then preferring the branch, which a line, where the branch and the
    /// direct way are the same track, cannot show.
    #[test]
    fn a_critical_sink_of_a_wide_net_may_start_at_the_source() {
        let (_, graph) = line(40, 1);
        let geometry = Geometry::of(&graph, &[], &[], &[], None);
        let track = |x: u32| {
            graph
                .nodes
                .iter()
                .position(|w| w.name == "track0" && w.tile == (x, 0))
                .map(|n| NodeId::try_from(n).unwrap())
                .unwrap()
        };
        let source = track(0);
        let mut near = NearTree::default();
        let mut tree = BTreeMap::new();
        for x in 0..40 {
            near.add(&geometry, track(x));
            tree.insert(track(x), f64::from(x));
        }
        let sink = track(39);
        assert!(
            !near
                .seeds(&geometry, &tree, sink, source, 0.0)
                .contains_key(&source)
        );
        let seeds = near.seeds(&geometry, &tree, sink, source, 0.5);
        assert_eq!(seeds.get(&source), Some(&0.0));
        assert!(
            seeds.contains_key(&sink),
            "the tree near the sink is there too"
        );
    }

    /// **A tile's delay guides the search for a critical connection where
    /// the nodes' own delays do not.** A connection from the middle of a
    /// line of forty tiles to its end, made critical by being the only
    /// one, over tracks every other piece of which has no delay, as the
    /// bit-less pieces of a 7-series wire have. From a node of no delay
    /// the estimate of the rest of the journey is nothing, and the search
    /// spreads back down the line as far as it goes forward; with
    /// [`Timing::tile_delay`] set it heads for the end, and takes the same
    /// path visiting fewer nodes. Counts work rather than time. Would
    /// catch the estimate ignoring `tile_delay` (the counts equal); would
    /// not catch a `tile_delay` too large to stay under the journey, which
    /// finds worse paths rather than more work.
    #[test]
    fn a_tiles_delay_guides_the_search_where_the_nodes_do_not() {
        let (_, graph) = line(40, 2);
        let netlist = pairs(1);
        let placement = place_in_order(&netlist, &graph, &[20, 39]);
        let delays: Vec<u32> = (0..graph.nodes.len())
            .map(|n| u32::from(n % 2 == 0) * 2)
            .collect();
        let run = |tile_delay: u32| {
            let mut timing = Timing::for_netlist(&netlist, delays.clone(), 1);
            timing.tile_delay = tile_delay;
            let options = RouteOptions {
                timing: Some(timing),
                ..RouteOptions::default()
            };
            route(&netlist, &graph, &placement, &options).unwrap()
        };
        let (blind, blind_report) = run(0);
        let (guided, guided_report) = run(1);
        assert_eq!(blind.pips(0), guided.pips(0), "the same path either way");
        assert!(
            guided_report.visited < blind_report.visited,
            "{} visited guided, {} blind",
            guided_report.visited,
            blind_report.visited
        );
    }

    /// Two clocks, as `with_the_placers_model_each_clock_is_timed_against_its_own_period`
    /// has them: a fast one of 1 ns whose path is one table of 0.9 ns between two
    /// registers (signals 0 and 1), and a slow one of 100 ns whose path is two
    /// tables of 2 ns each (signals 2 to 4); every signal's terminals on one
    /// node, so that no wire delays anything.
    fn two_clocks() -> (
        Netlist,
        crate::fpga::place::PlaceTiming,
        RoutingGraph,
        Vec<Terminals>,
    ) {
        use crate::fpga::place::{PathDomain, PinTiming, PlaceTiming};
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut add = |name: &str, kind: &str, pins: &[(&str, bool, usize)]| {
            let instance = netlist.instances.len();
            let mut ids = Vec::new();
            for (role, output, signal) in pins {
                ids.push(netlist.pins.len());
                netlist.pins.push(NetPin {
                    instance,
                    port: role.to_uppercase(),
                    bit: 0,
                    role: (*role).to_owned(),
                    output: *output,
                    signal: Some(*signal),
                    constant: None,
                });
            }
            netlist.instances.push(Instance {
                cell: CellId::from_index(instance),
                name: name.to_owned(),
                primitive: kind.to_uppercase(),
                kind: kind.to_owned(),
                pins: ids,
                pin: None,
            });
        };
        // Fast: a -> t1 -> b (signals 0, 1). Slow: c -> t2 -> t3 -> d
        // (signals 2, 3, 4).
        add("a", "ff", &[("q", true, 0)]);
        add("t1", "lut", &[("i0", false, 0), ("o", true, 1)]);
        add("b", "ff", &[("d", false, 1)]);
        add("c", "ff", &[("q", true, 2)]);
        add("t2", "lut", &[("i0", false, 2), ("o", true, 3)]);
        add("t3", "lut", &[("i0", false, 3), ("o", true, 4)]);
        add("d", "ff", &[("d", false, 4)]);
        for signal in 0..5 {
            netlist.signals.push(Signal {
                name: format!("s{signal}"),
                driver: netlist
                    .pins
                    .iter()
                    .position(|p| p.output && p.signal == Some(signal)),
                sinks: (0..netlist.pins.len())
                    .filter(|p| !netlist.pins[*p].output && netlist.pins[*p].signal == Some(signal))
                    .collect(),
            });
        }
        let pins = netlist
            .pins
            .iter()
            .map(
                |pin| match (netlist.instances[pin.instance].kind.as_str(), pin.output) {
                    ("ff", true) => PinTiming::Start,
                    ("ff", false) => PinTiming::End,
                    _ => PinTiming::Through,
                },
            )
            .collect();
        let paths = PlaceTiming {
            pins,
            cell: vec![0.0, 0.9, 0.0, 0.0, 2.0, 2.0, 0.0],
            launch: vec![0.0; 7],
            capture: vec![0.0, 0.0, 0.05, 0.0, 0.0, 0.0, 0.05],
            domain: vec![
                PathDomain::Clock(0),
                PathDomain::Untimed,
                PathDomain::Clock(0),
                PathDomain::Clock(1),
                PathDomain::Untimed,
                PathDomain::Untimed,
                PathDomain::Clock(1),
            ],
            periods: vec![1.0, 100.0],
            wire: (0.0, 0.0, 0.0),
            rounds: 1,
            weight: 1.0,
            exponent: 1,
            reaches: Vec::new(),
            cycles: Vec::new(),
            untimed_from: Vec::new(),
            untimed_to: Vec::new(),
            frozen: vec![false; 7],
            pin_domain: Vec::new(),
            pin_delays: crate::fpga::place::PinDelays::default(),
            local_wire: None,
            local: Vec::new(),
            clock: Vec::new(),
            skew: Vec::new(),
            bel_launch: Vec::new(),
            clock_region: Vec::new(),
            region_margin: (0.0, 0.0),
            region: Vec::new(),
            related: Vec::new(),
            excepted: Vec::new(),
            max_from: Vec::new(),
            max_to: Vec::new(),
            other_edge: Vec::new(),
            output_delay: Vec::new(),
            between: crate::fpga::place::Betweens::default(),
        };
        let (_, graph) = line(1, 1);
        let terminals: Vec<Terminals> = (0..5)
            .map(|signal| Terminals {
                signal,
                source: 0,
                sinks: netlist.signals[signal]
                    .sinks
                    .iter()
                    .map(|pin| Sink {
                        node: 0,
                        name: String::new(),
                        pin: *pin,
                    })
                    .collect(),
            })
            .collect();
        (netlist, paths, graph, terminals)
    }

    /// **With the placer's model, each clock is timed against its own
    /// period.** Two clocks: a fast one of 1 ns whose path is one table
    /// of 0.9 ns between two registers, and a slow one of 100 ns whose
    /// path is two tables of 2 ns each. Against its period the fast path
    /// is nearly full and the slow one nearly empty, so the fast path's
    /// connections are critical and the slow path's are not. The single
    /// domain of [`Timing::for_netlist`] says the opposite, its longest
    /// path being the slow one, and so the assertion on it is that it
    /// does. Would catch [`analyse`] not handing over to the model when
    /// [`Timing::paths`] is set, or the criticality mapped back to the
    /// wrong sinks; would not catch the model's own analysis being wrong,
    /// which `place`'s tests pin.
    #[test]
    fn with_the_placers_model_each_clock_is_timed_against_its_own_period() {
        let (netlist, paths, graph, terminals) = two_clocks();
        let routing = Routing::new(netlist.signals.len());
        let mut timing = Timing::for_netlist(&netlist, Vec::new(), 10);
        let (single, _) = analyse(&netlist, &graph, &terminals, &routing, &timing);
        assert!(single[0][0] < single[2][0], "one domain: {single:?}");
        timing.paths = Some(paths);
        let (criticality, longest) = analyse(&netlist, &graph, &terminals, &routing, &timing);
        assert_eq!(
            longest, 4050,
            "the slow clock's 4.05 ns, the longer of the two"
        );
        for (signal, row) in criticality.iter().enumerate() {
            let fast = signal < 2;
            assert!(
                if fast { row[0] > 0.9 } else { row[0] < 0.1 },
                "signal {signal}: {criticality:?}"
            );
        }
    }

    /// **[`Timing::against_longest`]: a period met is weighed against the
    /// longest path.** The two clocks above: the slow one's path is 4.05 ns of
    /// its 100, so against its period its connections are near nothing, and
    /// with the flag every clock's latest path is as critical as the cap
    /// allows, the slow one's included. Would catch the router's analysis not
    /// passing the flag on (the slow path stays near nothing); would not catch
    /// the refinement or the first pass's seed not passing it, which no test
    /// here routes, nor what it does to a route, which
    /// `tools/vivado-parity/achieved.sh` measured.
    #[test]
    fn the_router_weighs_a_met_period_against_the_longest_path() {
        let (netlist, paths, graph, terminals) = two_clocks();
        let routing = Routing::new(netlist.signals.len());
        let mut timing = Timing::for_netlist(&netlist, Vec::new(), 10);
        timing.paths = Some(paths);
        let (period, _) = analyse(&netlist, &graph, &terminals, &routing, &timing);
        assert!(period[2][0] < 0.1, "{period:?}");
        timing.against_longest = true;
        let (longest, _) = analyse(&netlist, &graph, &terminals, &routing, &timing);
        for (signal, row) in longest.iter().enumerate() {
            assert!(
                (row[0] - timing.max_criticality).abs() < 1e-9,
                "signal {signal}: {longest:?}"
            );
        }
    }

    /// The analysis on its own: a register drives two tables in a row into
    /// another register, and straight into a third. With no wires routed,
    /// the longest path is the two tables, every connection on it is as
    /// critical as the cap allows, and the direct one has all the slack
    /// there is. A loop of two tables is broken rather than looped on, and
    /// a clock pin is left out: a clock's delay is skew, not a path. It
    /// would catch arrival or required times summed
    /// the wrong way, a missing cell delay, or a criticality that does not
    /// fall with slack; it would not catch a wrong wire delay, which the
    /// routed test above pins. [`latest_paths`] is held to the same
    /// netlist, which catches a path missing a pin, an arrival summed
    /// differently from the analysis, endpoints out of order, and a walk
    /// back round a loop; it shares the wire delay's blind spot, since
    /// nothing here is routed.
    #[test]
    fn the_analysis_finds_the_longest_path_and_who_is_on_it() {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut add = |name: &str, kind: &str, pins: &[(&str, bool, usize)]| {
            let instance = netlist.instances.len();
            let mut ids = Vec::new();
            for (role, output, signal) in pins {
                ids.push(netlist.pins.len());
                netlist.pins.push(NetPin {
                    instance,
                    port: role.to_uppercase(),
                    bit: 0,
                    role: (*role).to_owned(),
                    output: *output,
                    signal: Some(*signal),
                    constant: None,
                });
            }
            netlist.instances.push(Instance {
                cell: CellId::from_index(instance),
                name: name.to_owned(),
                primitive: kind.to_uppercase(),
                kind: kind.to_owned(),
                pins: ids,
                pin: None,
            });
        };
        // Signals: 0 a.q, 1 t1.o, 2 t2.o, 3 the clock, 4 and 5 the loop.
        add("a", "ff", &[("q", true, 0), ("clk", false, 3)]);
        add(
            "t1",
            "lut",
            &[("i0", false, 0), ("i1", false, 3), ("o", true, 1)],
        );
        add("t2", "lut", &[("i0", false, 1), ("o", true, 2)]);
        add("b", "ff", &[("d", false, 2), ("clk", false, 3)]);
        add("c", "ff", &[("d", false, 0), ("clk", false, 3)]);
        add("pad", "io", &[("o", true, 3)]);
        add("l1", "lut", &[("i0", false, 5), ("o", true, 4)]);
        add("l2", "lut", &[("i0", false, 4), ("o", true, 5)]);
        for signal in 0..6 {
            netlist.signals.push(Signal {
                name: format!("s{signal}"),
                driver: netlist
                    .pins
                    .iter()
                    .position(|p| p.output && p.signal == Some(signal)),
                sinks: (0..netlist.pins.len())
                    .filter(|p| !netlist.pins[*p].output && netlist.pins[*p].signal == Some(signal))
                    .collect(),
            });
        }
        let (_, graph) = line(1, 1);
        let terminals: Vec<Terminals> = (0..6)
            .map(|signal| Terminals {
                signal,
                source: 0,
                sinks: netlist.signals[signal]
                    .sinks
                    .iter()
                    .map(|pin| Sink {
                        node: 0,
                        name: String::new(),
                        pin: *pin,
                    })
                    .collect(),
            })
            .collect();
        let routing = Routing::new(netlist.signals.len());
        let mut timing = Timing::for_netlist(&netlist, Vec::new(), 10);
        timing.max_criticality = 0.9;
        let (criticality, longest) = analyse(&netlist, &graph, &terminals, &routing, &timing);
        assert_eq!(longest, 20);
        // a.q reaches t1 (on the path) and c (twenty units of slack).
        assert_eq!(criticality[0], vec![0.9, 0.0]);
        assert_eq!(criticality[1], vec![0.9]);
        assert_eq!(criticality[2], vec![0.9]);
        // The clock reaches a, t1, b and c. Its clock pins are left out;
        // t1 takes it on a data pin, where it is data, and starts as early
        // as a.q does.
        assert_eq!(criticality[3], vec![0.0, 0.9, 0.0, 0.0]);
        assert_eq!(criticality[4].len(), 1);
        assert_eq!(criticality[5].len(), 1);

        // The same, as a finished route's paths: b by the two tables
        // first, every pin of the way with its arrival, then c straight
        // from a. Clock pins end nothing.
        let placement = Placement::new(netlist.instances.len(), graph.sites.len());
        let step = |pin, arrival| PathStep { pin, arrival };
        let paths = latest_paths(&netlist, &graph, &placement, &routing, &timing, 10);
        assert_eq!(
            paths,
            vec![
                vec![
                    step(0, 0),
                    step(2, 0),
                    step(4, 10),
                    step(5, 10),
                    step(6, 20),
                    step(7, 20)
                ],
                vec![step(0, 0), step(9, 0)],
            ]
        );
        // A flip-flop reading the loop: the walk forward is cut where it
        // meets the loop, and so is the walk back, which would otherwise go
        // round it.
        let pin = netlist.pins.len();
        netlist.pins.push(NetPin {
            instance: netlist.instances.len(),
            port: "D".to_owned(),
            bit: 0,
            role: "d".to_owned(),
            output: false,
            signal: Some(4),
            constant: None,
        });
        netlist.instances.push(Instance {
            cell: CellId::from_index(netlist.instances.len()),
            name: "d".to_owned(),
            primitive: "FF".to_owned(),
            kind: "ff".to_owned(),
            pins: vec![pin],
            pin: None,
        });
        netlist.signals[4].sinks.push(pin);
        let mut timing = Timing::for_netlist(&netlist, Vec::new(), 10);
        timing.max_criticality = 0.9;
        let paths = latest_paths(&netlist, &graph, &placement, &routing, &timing, 3);
        // b and d tie at twenty, and the lower pin comes first. l1.i0 is
        // pin 12, l1.o 13, l2.o 15.
        assert_eq!(paths.len(), 3);
        assert_eq!(
            paths[1],
            vec![step(15, 10), step(12, 10), step(13, 20), step(pin, 20)]
        );
    }

    /// [`RouteOptions::network`] closes the cheap class to a signal
    /// [`RouteOptions::network_signals`] does not allow, and leaves it open
    /// to one it does. This is the half a 7-series clock network needs and
    /// an ECP5's does not: there, data signals can reach the clock wires,
    /// and making them cheap drew a flip-flop's output across 1322 pips of
    /// them.
    ///
    /// What it would catch: the barrier ignored, applied to the wrong
    /// signals, or applied to an allowed one. What it would not catch: the
    /// wrong set of nodes being marked on a real fabric, which is
    /// `xray::is_clock_wire`'s test and a real build's business.
    #[test]
    fn a_barred_signal_keeps_off_the_network_and_an_allowed_one_takes_it() {
        let (_, graph) = detour(8);
        let netlist = pairs(1);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, (bel, tile)) in [("src0", 0), ("dst0", 7)].into_iter().enumerate() {
            let site = graph
                .site_index(&format!("X{tile}Y0/{bel}"))
                .expect("the bel exists");
            placement.place(index, site);
        }
        let on_second_row = |routing: &Routing| {
            routing
                .routes()
                .any(|r| r.nodes.iter().any(|n| graph.wire(*n).tile.1 == 1))
        };
        let network: Vec<bool> = graph.nodes.iter().map(|wire| wire.tile.1 == 1).collect();
        let base: Vec<f32> = network
            .iter()
            .map(|on| if *on { 0.05 } else { 1.0 })
            .collect();
        let signal = netlist
            .signals
            .iter()
            .position(Signal::is_routable)
            .expect("one signal to route");

        let mut allowed = vec![false; netlist.signals.len()];
        allowed[signal] = true;
        let options = RouteOptions {
            node_base: base.clone(),
            network: network.clone(),
            network_signals: allowed,
            ..RouteOptions::default()
        };
        let (taken, _) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(
            on_second_row(&taken),
            "an allowed signal should take the cheap network"
        );

        let options = RouteOptions {
            node_base: base,
            network,
            network_signals: vec![false; netlist.signals.len()],
            ..RouteOptions::default()
        };
        let (kept_off, _) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(
            !on_second_row(&kept_off),
            "a barred signal went onto the network however cheap it was"
        );
        assert!(kept_off.verify(&netlist, &graph, &placement).is_empty());
    }

    /// **A node of [`RouteOptions::closed`] is entered by no signal**, one
    /// the network allows included, however cheap it is. The detour's upper
    /// row is made both the network and twenty times cheaper than the
    /// lower, which an allowed signal takes while it is open (as in the test
    /// above); closed as well, the same signal stays on the lower row.
    ///
    /// What it would catch: `closed` ignored by the search, or honoured only
    /// for a signal the network bars, which is how a clock could reach a pin
    /// a block RAM's tie holds. What it would not catch: the 7-series flow
    /// closing the wrong wires, which the block RAM ties' own tests and a
    /// build's decode are for.
    #[test]
    fn a_closed_node_is_entered_by_no_signal_an_allowed_one_included() {
        let (_, graph) = detour(8);
        let netlist = pairs(1);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, (bel, tile)) in [("src0", 0), ("dst0", 7)].into_iter().enumerate() {
            let site = graph
                .site_index(&format!("X{tile}Y0/{bel}"))
                .expect("the bel exists");
            placement.place(index, site);
        }
        let upper: Vec<bool> = graph.nodes.iter().map(|wire| wire.tile.1 == 1).collect();
        let base: Vec<f32> = upper
            .iter()
            .map(|on| if *on { 0.05 } else { 1.0 })
            .collect();
        let on_upper_row = |routing: &Routing| {
            routing
                .routes()
                .any(|r| r.nodes.iter().any(|n| upper[*n as usize]))
        };
        let options = RouteOptions {
            node_base: base,
            network: upper.clone(),
            network_signals: vec![true; netlist.signals.len()],
            ..RouteOptions::default()
        };
        let (open, _) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(
            on_upper_row(&open),
            "the cheap row should be taken while open"
        );
        let options = RouteOptions {
            closed: upper.clone(),
            ..options
        };
        let (shut, _) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(
            !on_upper_row(&shut),
            "a signal the network allows went onto a closed node"
        );
        assert!(shut.verify(&netlist, &graph, &placement).is_empty());
    }

    /// **Given a weight, a tie does not weigh in what a delay costs either,
    /// and the weight does.** Three timed nodes of 10 ps, one of them a ground
    /// fan's base of a million: with no weight the scale is the million's, as
    /// the legacy model has it; with a weight of 2 it is twice the two wires'
    /// own, 0.2, and a node of the tie's base just under [`TIE_BASE`] still
    /// counts.
    ///
    /// What it would catch: the tie counted when weighed, the weight left out,
    /// or the threshold moved past a wire that does cost something. What it
    /// would not catch: a fabric pricing a wire it means to close below
    /// [`TIE_BASE`], whose delay would then be weighed as before.
    #[test]
    fn a_weighed_delay_leaves_the_ties_out_and_takes_the_weight() {
        let base = [1.0, 1.0, 1.0e6];
        let delays = [10, 10, 10];
        assert!(delay_scale(3, &base, &[], &delays, 0.0) > 1.0e4);
        let weighed = delay_scale(3, &base, &[], &delays, 2.0);
        assert!(
            (weighed - 0.2).abs() < 1e-12,
            "twice 2 over 20 ps: {weighed}"
        );
        let under = [1.0, 1.0, TIE_BASE - 1.0];
        let counted = delay_scale(3, &under, &[], &delays, 1.0);
        let expected = f64::from(TIE_BASE + 1.0) / 30.0;
        assert!(
            (counted - expected).abs() < 1e-9,
            "{counted} against {expected}"
        );
    }

    /// **A kept criticality is the larger of the pass's and the one before.**
    /// A sink that fell keeps its old figure, one that rose takes its new one.
    /// What it would catch: the old figure ignored, or taken over a higher
    /// new one. What it would not catch: the route not calling it, which only
    /// the corpus under Vivado's timer showed (`docs/fpga-vivado-parity.md`).
    #[test]
    fn a_kept_criticality_never_falls() {
        let mut new = vec![vec![0.2, 0.9], vec![0.5]];
        keep_highest(&mut new, &[vec![0.7, 0.4], vec![0.5]]);
        assert_eq!(new, vec![vec![0.7, 0.9], vec![0.5]]);
    }

    /// **A closed node does not weigh in what a delay costs.**
    /// [`delay_scale`] is the mean base cost of the timed nodes over their
    /// mean delay; a node closed by a base of a million, as the 7-series
    /// ground fans are, counts at a million, and one of
    /// [`RouteOptions::closed`] not at all. The Husky Plus's 9,914 timed
    /// tied wires at a million made the scale 25.6 where its wires alone
    /// make it 0.005, and the router negotiated for time alone and did not
    /// converge.
    ///
    /// What it would catch: the closed nodes counted, by the scale or by
    /// the per-node delay [`Geometry::of`] derives from it. What it would
    /// not catch: the flow putting a tied wire in the base instead of in
    /// `closed`, which is the caller's (`block_ram_ground_fans`' `held`).
    #[test]
    fn a_closed_node_is_left_out_of_what_a_delay_costs() {
        let base = [1.0, 1.0, 1.0e6];
        let delays = [10, 10, 10];
        let open = delay_scale(3, &base, &[], &delays, 0.0);
        assert!(
            open > 1.0e4,
            "a base of a million counts when it is not closed: {open}"
        );
        let shut = delay_scale(3, &base, &[false, false, true], &delays, 0.0);
        assert!(
            (shut - 0.1).abs() < 1e-12,
            "two nodes of base 1 over 20 ps: {shut}"
        );

        let (_, graph) = detour(4);
        let nodes = graph.nodes.len();
        let mut base = vec![1.0; nodes];
        base[nodes - 1] = 1.0e6;
        let mut closed = vec![false; nodes];
        closed[nodes - 1] = true;
        let timing = Timing::for_netlist(&pairs(1), vec![10; nodes], 1);
        let plain = Geometry::of(&graph, &vec![1.0; nodes], &[], &[], Some(&timing));
        let held = Geometry::of(&graph, &base, &[], &closed, Some(&timing));
        assert!(held[nodes - 1].closed && !held[0].closed);
        for node in 0..nodes - 1 {
            assert!(
                (held[node].delay - plain[node].delay).abs() < 1e-6,
                "node {node}: a closed node changed what a delay costs"
            );
        }
    }

    /// **A clock pin named in [`RouteOptions::network_pins`] is reached
    /// over the network alone.** The detour's upper row is the network, and
    /// so are the tracks of the two end tiles, standing for a buffer's
    /// output and the wire in front of the pin; the network's middle node
    /// costs fifty. By cost the clock drops to the general row round it and
    /// climbs back, as the Husky Plus's ADC clock left a leaf for general
    /// bounces and came back onto a clock row; named strict, it stays on
    /// the network and pays. Would catch the option ignored, or a path off
    /// the network let back on; would not catch the 7-series flow naming
    /// the wrong pins, which a build's own clock check is for.
    #[test]
    fn a_strict_clock_pin_is_reached_over_the_network_alone() {
        let (_, graph) = detour(8);
        let netlist = pairs(1);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, (bel, tile)) in [("src0", 0), ("dst0", 7)].into_iter().enumerate() {
            let site = graph
                .site_index(&format!("X{tile}Y0/{bel}"))
                .expect("the bel exists");
            placement.place(index, site);
        }
        let network: Vec<bool> = graph
            .nodes
            .iter()
            .map(|wire| {
                wire.name == "track" && (wire.tile.1 == 1 || wire.tile.0 == 0 || wire.tile.0 == 7)
            })
            .collect();
        let base: Vec<f32> = graph
            .nodes
            .iter()
            .zip(&network)
            .map(|(wire, on)| match (on, wire.tile) {
                (true, (3, 1)) => 50.0,
                (true, _) => 0.05,
                (false, _) => 1.0,
            })
            .collect();
        let sink = netlist.signals[0].sinks[0];
        let leaves = |routing: &Routing| {
            routing.routes().any(|r| {
                r.nodes.iter().any(|n| {
                    let wire = graph.wire(*n);
                    wire.name == "track" && wire.tile.1 == 0 && (1..7).contains(&wire.tile.0)
                })
            })
        };
        let run = |strict: bool| {
            let mut pins = vec![false; netlist.pins.len()];
            pins[sink] = strict;
            let options = RouteOptions {
                node_base: base.clone(),
                network: network.clone(),
                network_signals: vec![true; netlist.signals.len()],
                network_pins: pins,
                ..RouteOptions::default()
            };
            route(&netlist, &graph, &placement, &options).unwrap().0
        };
        assert!(leaves(&run(false)), "by cost it goes round the dear node");
        let strict = run(true);
        assert!(
            !leaves(&strict),
            "a strict clock pin's path left the network"
        );
        assert!(strict.verify(&netlist, &graph, &placement).is_empty());
    }

    /// A line of tiles with general `track` both ways, as [`line`] has,
    /// and a `road` that only a tile's `src0` enters and that only leads
    /// east and on to `dst1`: a clock pad's own way to its buffer, which
    /// general routing neither joins nor leaves by.
    fn road(length: u32) -> RoutingGraph {
        let mut arch = Arch::new("road", "test", length, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        for name in ["track", "road", "out0", "in0", "in1"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        let mut src = BelDecl::new("src0", "lut");
        src.pins.push(("o".to_owned(), WireRef::local("out0")));
        tile.bels.push(src);
        for (bel, wire) in [("dst0", "in0"), ("dst1", "in1")] {
            let mut dst = BelDecl::new(bel, "ff");
            dst.pins.push(("d".to_owned(), WireRef::local(wire)));
            tile.bels.push(dst);
        }
        let mut bit = 0u32;
        let mut pip = |from: WireRef, to: &str| {
            let at = ConfigBit::new(bit / 8, bit % 8);
            bit += 1;
            tile.pips.push(PipDecl {
                from,
                to: WireRef::local(to),
                bits: vec![at],
            });
        };
        pip(WireRef::local("out0"), "track");
        pip(WireRef::at("track", -1, 0), "track");
        pip(WireRef::at("track", 1, 0), "track");
        pip(WireRef::local("track"), "in0");
        pip(WireRef::local("track"), "in1");
        pip(WireRef::local("out0"), "road");
        pip(WireRef::at("road", -1, 0), "road");
        pip(WireRef::local("road"), "in1");
        arch.tile_types.push(tile);
        for x in 0..length {
            arch.set_tile(x, 0, 0);
        }
        arch.build_graph()
    }

    /// [`RouteOptions::first`]: a signal from tile 0 to a data sink in
    /// tile 5 and a "buffer" in tile 7, which the `road` reaches for 4 and
    /// the data's branch, once it is there, for 2. Routed data first, the
    /// buffer joins the branch, as the Husky Plus's bus clock joined its
    /// debug bus's; named first, it takes the road while the tree is
    /// only the source, and the data goes its own way. Would catch the
    /// option ignored or applied to the wrong sinks; would not catch a
    /// real fabric's pins named wrongly, which is the 7-series flow's
    /// business and `tests/fpga_xray_bufg.rs`'s.
    #[test]
    fn a_pin_named_first_is_reached_before_the_tree_grows() {
        let graph = road(8);
        let mut netlist = pairs(1);
        let pin = netlist.pins.len();
        netlist.pins.push(NetPin {
            instance: netlist.instances.len(),
            port: "D".to_owned(),
            bit: 0,
            role: "d".to_owned(),
            output: false,
            signal: Some(0),
            constant: None,
        });
        netlist.instances.push(Instance {
            cell: CellId::from_index(netlist.instances.len()),
            name: "buffer".to_owned(),
            primitive: "F".to_owned(),
            kind: "ff".to_owned(),
            pins: vec![pin],
            pin: None,
        });
        netlist.signals[0].sinks.push(pin);
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for (index, site) in ["X0Y0/src0", "X5Y0/dst0", "X7Y0/dst1"]
            .into_iter()
            .enumerate()
        {
            placement.place(index, graph.site_index(site).expect("the bel exists"));
        }
        let base: Vec<f32> = graph
            .nodes
            .iter()
            .map(|wire| if wire.name == "road" { 0.5 } else { 1.0 })
            .collect();
        let on_the_road = |routing: &Routing| {
            routing
                .route(0)
                .expect("routed")
                .nodes
                .iter()
                .any(|n| graph.wire(*n).name == "road" && graph.wire(*n).tile.0 == 7)
        };

        let options = RouteOptions {
            node_base: base.clone(),
            ..RouteOptions::default()
        };
        let (joined, _) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(
            !on_the_road(&joined),
            "routed after the data, the buffer should have joined its branch"
        );

        let mut first = vec![false; netlist.pins.len()];
        first[pin] = true;
        let options = RouteOptions {
            node_base: base,
            first,
            ..RouteOptions::default()
        };
        let (taken, _) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(on_the_road(&taken), "the buffer named first took no road");
        assert!(taken.verify(&netlist, &graph, &placement).is_empty());
    }

    #[test]
    fn an_over_subscribed_fabric_is_reported_not_looped_on() {
        // Three signals, one track: no rerouting can fix it.
        let (_, graph) = line(4, 1);
        let netlist = pairs(3);
        let placement = place_in_order(&netlist, &graph, &[0, 3, 0, 3, 1, 2]);
        let options = RouteOptions {
            max_iterations: 5,
            ..RouteOptions::default()
        };
        let err = route(&netlist, &graph, &placement, &options).unwrap_err();
        let RouteError::Congested {
            iterations,
            overused,
            ..
        } = err
        else {
            panic!("expected congestion, got {err}");
        };
        assert_eq!(iterations, 5);
        assert!(overused > 0);
        assert!(err.to_string().contains("did not converge"));
    }

    /// **A wire that is the only way into one signal's sink is left to that
    /// signal.** `E` is the only way into `B`'s pin and, through a fixed
    /// buffer, the cheap way to `A`'s; `A` has a dear way of its own. Without
    /// [`reserve_sink_entries`] both take `E` and PathFinder needs pass after
    /// pass to price `A` off it (five here, measured with the charge off);
    /// with it, `A` pays for `E` from the start and the route converges in
    /// one. On the Husky Plus the same shape never converged. Would catch
    /// the reservation not made or not charged, the walk back stopping at a
    /// join between a wire's two names, and it counting a cell's own output
    /// as a way in (five passes each, measured), which are where its first
    /// two forms stopped on the Husky Plus; would not
    /// catch an entry reserved that a sink has other ways into, which this
    /// graph has none of.
    #[test]
    fn a_wire_that_is_the_only_way_into_a_sink_is_left_to_its_signal() {
        let build = || {
            let mut arch = Arch::new("entry", "test", 1, 1);
            let mut tile = TileType::new("t", "t_tile", 8, 8);
            for name in [
                "out0", "out1", "e", "bounce", "alt", "in0", "in1", "byp", "byp_clb", "local",
            ] {
                tile.wires.push(WireDecl {
                    name: name.to_owned(),
                    dx: 0,
                    dy: 0,
                });
            }
            for n in 0..2 {
                let mut src = BelDecl::new(format!("src{n}"), "lut");
                src.pins
                    .push(("o".to_owned(), WireRef::local(format!("out{n}"))));
                tile.bels.push(src);
                let mut dst = BelDecl::new(format!("dst{n}"), "ff");
                dst.pins
                    .push(("d".to_owned(), WireRef::local(format!("in{n}"))));
                tile.bels.push(dst);
            }
            let mut bit = 0u32;
            let mut pip = |from: &str, to: &str, programmable: bool| {
                let bits = if programmable {
                    bit += 1;
                    vec![ConfigBit::new(bit / 8, bit % 8)]
                } else {
                    Vec::new()
                };
                PipDecl {
                    from: WireRef::local(from),
                    to: WireRef::local(to),
                    bits,
                }
            };
            // Both sources onto `e`; `e` alone into `in1`, and through a
            // fixed buffer to `bounce`, which reaches `in0`; `out0`'s own
            // dear way round is `alt`.
            tile.pips.push(pip("out0", "e", true));
            tile.pips.push(pip("out1", "e", true));
            // `e` reaches `in1` over a wire with two names, `byp` and
            // `byp_clb`, joined each way as the 7-series loader joins a
            // wire's names between tiles: the way in is at one name and
            // the pin at the other.
            tile.pips.push(pip("e", "byp", false));
            tile.pips.push(pip("byp", "byp_clb", false));
            tile.pips.push(pip("byp_clb", "byp", false));
            tile.pips.push(pip("byp_clb", "in1", false));
            // And `in1` has a second way in, from a wire nothing drives but
            // a cell of its own, as a flip-flop's data has from the lookup
            // table beside it; for `B`, from elsewhere, it is no way in.
            tile.pips.push(pip("local", "in1", true));
            tile.pips.push(pip("e", "bounce", false));
            tile.pips.push(pip("bounce", "in0", true));
            tile.pips.push(pip("out0", "alt", true));
            tile.pips.push(pip("alt", "in0", true));
            arch.tile_types.push(tile);
            arch.set_tile(0, 0, 0);
            arch.build_graph()
        };
        let graph = build();
        let netlist = pairs(2);
        let placement = place_in_order(&netlist, &graph, &[0, 0, 0, 0]);
        let base: Vec<f32> = graph
            .nodes
            .iter()
            .map(|w| if w.name == "alt" { 20.0 } else { 1.0 })
            .collect();
        let options = RouteOptions {
            node_base: base,
            ..RouteOptions::default()
        };
        let (routing, report) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        assert_eq!(report.iterations.len(), 1, "{}", report.to_text());
        let on = |signal: usize, name: &str| {
            routing
                .route(signal)
                .unwrap()
                .nodes
                .iter()
                .any(|n| graph.wire(*n).name == name)
        };
        assert!(on(1, "e") && !on(0, "e") && on(0, "alt"));
    }

    /// A wire with one way out, in a tile of its own: two signals need it
    /// and no rerouting can share it. The report says which two and where
    /// each was going, which a Husky Plus build that gave up at
    /// `X12Y173/BYP_ALT7` did not, because the pin behind that wire is in
    /// the next tile and [`contention`] only looks in the wire's own. Would
    /// catch the signals or their sinks left out again; would not catch a
    /// sink named that the route reaches some other way, which a route
    /// through one wire cannot have.
    #[test]
    fn a_wire_nothing_can_share_names_its_signals_and_their_pins() {
        let mut arch = Arch::new("narrows", "test", 3, 1);
        let mut cells = TileType::new("c", "c_tile", 8, 8);
        let mut bit = 0u32;
        let mut next_bit = || {
            let at = ConfigBit::new(bit / 8, bit % 8);
            bit += 1;
            at
        };
        for n in 0..2 {
            for name in [format!("out{n}"), format!("in{n}")] {
                cells.wires.push(WireDecl { name, dx: 0, dy: 0 });
            }
            let mut src = BelDecl::new(format!("src{n}"), "lut");
            src.pins
                .push(("o".to_owned(), WireRef::local(format!("out{n}"))));
            cells.bels.push(src);
            let mut dst = BelDecl::new(format!("dst{n}"), "ff");
            dst.pins
                .push(("d".to_owned(), WireRef::local(format!("in{n}"))));
            cells.bels.push(dst);
            cells.pips.push(PipDecl {
                from: WireRef::at("mid", -1, 0),
                to: WireRef::local(format!("in{n}")),
                bits: vec![next_bit()],
            });
        }
        let mut narrows = TileType::new("n", "n_tile", 8, 8);
        narrows.wires.push(WireDecl {
            name: "mid".to_owned(),
            dx: 0,
            dy: 0,
        });
        for n in 0..2 {
            narrows.pips.push(PipDecl {
                from: WireRef::at(format!("out{n}"), -1, 0),
                to: WireRef::local("mid"),
                bits: vec![next_bit()],
            });
        }
        arch.tile_types.push(cells);
        arch.tile_types.push(narrows);
        arch.set_tile(0, 0, 0);
        arch.set_tile(1, 0, 1);
        arch.set_tile(2, 0, 0);
        let graph = arch.build_graph();
        let netlist = pairs(2);
        let placement = place_in_order(&netlist, &graph, &[0, 2, 0, 2]);
        let options = RouteOptions {
            max_iterations: 5,
            ..RouteOptions::default()
        };
        let err = route(&netlist, &graph, &placement, &options).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("worst at X1Y0/mid (2 signals: n0, n1)"),
            "{text}"
        );
        assert!(
            text.contains(
                "X1Y0/mid carries `n0` to `dst0`'s `d` pin; and `n1` to `dst1`'s `d` pin"
            ),
            "{text}"
        );
        // And whose it is: here the only way into both sinks, which no
        // price can share.
        assert!(
            text.contains("; it is the only way into sinks of two signals"),
            "{text}"
        );
    }

    #[test]
    fn a_disconnected_fabric_is_reported() {
        // Two tiles with no track between them at all.
        let mut arch = Arch::new("split", "test", 2, 1);
        let mut tile = TileType::new("t", "t", 2, 2);
        tile.wires.push(WireDecl {
            name: "out".to_owned(),
            dx: 0,
            dy: 0,
        });
        tile.wires.push(WireDecl {
            name: "in".to_owned(),
            dx: 0,
            dy: 0,
        });
        let mut src = BelDecl::new("src", "lut");
        src.pins.push(("o".to_owned(), WireRef::local("out")));
        tile.bels.push(src);
        let mut dst = BelDecl::new("dst", "ff");
        dst.pins.push(("d".to_owned(), WireRef::local("in")));
        tile.bels.push(dst);
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        arch.set_tile(1, 0, 0);
        let graph = arch.build_graph();
        let netlist = pairs(1);
        let placement = place_in_order(&netlist, &graph, &[0, 1]);
        let err = route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap_err();
        assert_eq!(
            err,
            RouteError::Unroutable {
                signal: "n0".to_owned(),
                sink: "dst0.D[0]".to_owned(),
            }
        );
        assert!(err.to_string().contains("no wire joining them"));
    }

    #[test]
    fn an_unplaced_or_pinless_instance_is_reported() {
        let (_, graph) = line(3, 1);
        let netlist = pairs(1);
        let placement = Placement::new(netlist.instances.len(), graph.sites.len());
        let err = route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap_err();
        assert_eq!(
            err,
            RouteError::Unplaced {
                instance: "src0".to_owned()
            }
        );
        assert!(err.to_string().contains("is not placed"));

        let mut netlist = pairs(1);
        netlist.pins[1].role = "nope".to_owned();
        let placement = place_in_order(&netlist, &graph, &[0, 2]);
        let err = route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap_err();
        assert_eq!(
            err,
            RouteError::NoNode {
                instance: "dst0".to_owned(),
                role: "nope".to_owned(),
            }
        );
        assert!(err.to_string().contains("offers no wire"));
    }

    #[test]
    fn verification_catches_a_route_that_does_not_connect() {
        let (_, graph) = line(4, 1);
        let netlist = pairs(1);
        let placement = place_in_order(&netlist, &graph, &[0, 3]);
        let (mut routing, _) =
            route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap();
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        // Drop the last pip: the sink is no longer driven.
        let route = routing.routes[0].as_mut().unwrap();
        route.pips.pop();
        let problems = routing.verify(&netlist, &graph, &placement);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("is driven by nothing"), "{problems:?}");

        // No route at all for a signal that needs one.
        routing.routes[0] = None;
        let problems = routing.verify(&netlist, &graph, &placement);
        assert!(problems[0].contains("no route"), "{problems:?}");
    }

    /// A row of tiles whose `long` wires are one piece of metal (joined
    /// both ways with no bits, as the 7-series loader joins a long line)
    /// and whose `hop` wires each reach the next tile through a switch.
    /// A source drives either; `long` and `hop` switch onto each other in
    /// every tile; a sink is reached from `long` alone. So a branch can
    /// leave the line on `hop` and come back onto it further along, which
    /// is the shape [`Scratch::holds`] is about.
    fn looping_line(tiles: u32) -> RoutingGraph {
        let mut arch = Arch::new("loop", "test", tiles, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        for name in ["long", "hop", "out0", "in0"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        let mut src = BelDecl::new("src0", "lut");
        src.pins.push(("o".to_owned(), WireRef::local("out0")));
        tile.bels.push(src);
        let mut dst = BelDecl::new("dst0", "ff");
        dst.pins.push(("d".to_owned(), WireRef::local("in0")));
        tile.bels.push(dst);
        let mut bit = 0u32;
        let mut next = || {
            let at = ConfigBit::new(bit / 8, bit % 8);
            bit += 1;
            vec![at]
        };
        for (from, to) in [
            ("out0", "long"),
            ("out0", "hop"),
            ("long", "hop"),
            ("hop", "long"),
            ("long", "in0"),
        ] {
            tile.pips.push(PipDecl {
                from: WireRef::local(from),
                to: WireRef::local(to),
                bits: next(),
            });
        }
        for dx in [-1, 1] {
            tile.pips.push(PipDecl {
                from: WireRef::at("long", dx, 0),
                to: WireRef::local("long"),
                bits: Vec::new(),
            });
            tile.pips.push(PipDecl {
                from: WireRef::at("hop", dx, 0),
                to: WireRef::local("hop"),
                bits: next(),
            });
        }
        arch.tile_types.push(tile);
        for x in 0..tiles {
            arch.set_tile(x, 0, 0);
        }
        arch.build_graph()
    }

    fn node_named(graph: &RoutingGraph, name: &str, x: u32) -> NodeId {
        graph
            .nodes
            .iter()
            .position(|w| w.name == name && w.tile == (x, 0))
            .map(|n| NodeId::try_from(n).unwrap())
            .unwrap()
    }

    fn pip_between(graph: &RoutingGraph, from: NodeId, to: NodeId) -> PipId {
        *graph
            .outgoing(from)
            .iter()
            .find(|p| graph.pip(**p).to == to)
            .expect("a pip between them")
    }

    /// **A search does not drive again a wire its tree already drives.**
    /// The tree drives the long line in tile 0 and has run `hop` out to
    /// tile 3; a search for the sink in tile 3 started from that end of
    /// `hop` alone, as a high-fanout search starts from the tree near its
    /// sink, could switch `hop` back onto the line there, and the line
    /// would have two drivers, one fed from the other. That is what put a
    /// stuck one into every register a Husky Plus build wrote through one
    /// long line. Seeded so, and from the whole tree, every switch onto the
    /// line must land on a node of the tree, where `route_one` cuts the
    /// path. Would catch the check in `maze` dropped (the seeded search
    /// switches `hop` onto the line in tile 3) or a tree whose metal is not
    /// marked; would not catch a path that drives one wire twice on its
    /// own, which `second_entry` is for.
    #[test]
    fn a_search_does_not_drive_again_a_wire_its_tree_drives() {
        let graph = looping_line(4);
        let mut geometry = Geometry::of(&graph, &[], &[], &[], None);
        let state = State::new(physical_nodes(&graph));
        Geometry::join(&mut geometry, &state.group, &[]);
        let mut reach_start = Vec::new();
        let mut reach = Vec::new();
        for node in 0..graph.nodes.len() {
            reach_start.push(u32::try_from(reach.len()).unwrap());
            for pip in graph.outgoing(NodeId::try_from(node).unwrap()) {
                reach.push((*pip, graph.pip(*pip).to));
            }
        }
        reach_start.push(u32::try_from(reach.len()).unwrap());
        let mut scratch = Scratch::new(graph.nodes.len());
        let source = node_named(&graph, "out0", 0);
        let mut tree: BTreeMap<NodeId, f64> = BTreeMap::new();
        for node in [
            source,
            node_named(&graph, "long", 0),
            node_named(&graph, "hop", 0),
            node_named(&graph, "hop", 1),
            node_named(&graph, "hop", 2),
            node_named(&graph, "hop", 3),
        ] {
            tree.insert(node, 0.0);
        }
        scratch.new_tree();
        for node in tree.keys() {
            scratch.hold(&state.group, *node);
        }
        let sink = node_named(&graph, "in0", 3);
        let options = RouteOptions::default();
        let search = |scratch: &mut Scratch, seeds: &BTreeMap<NodeId, f64>| {
            maze(
                &graph,
                &geometry,
                (&reach_start, &reach),
                &state,
                scratch,
                seeds,
                sink,
                0.0,
                1.0,
                &options,
                true,
                None,
                None,
            )
        };
        let long = state.group[node_named(&graph, "long", 0) as usize];
        // Onto the line only where the tree already is: a tree node is
        // where `route_one` cuts the path, so it adds no driver.
        let enters_only_the_tree = |path: &[PipId]| {
            for pip in path {
                let pip = graph.pip(*pip);
                if state.group[pip.to as usize] == long && state.group[pip.from as usize] != long {
                    assert!(
                        tree.contains_key(&pip.to),
                        "{} drives the line again",
                        graph.wire(pip.from).full_name()
                    );
                }
            }
            assert_eq!(graph.pip(*path.last().unwrap()).to, sink);
        };
        let near = BTreeMap::from([(node_named(&graph, "hop", 3), 0.0)]);
        enters_only_the_tree(&search(&mut scratch, &near).expect("a path"));
        let whole = search(&mut scratch, &tree).expect("a path along the line");
        enters_only_the_tree(&whole);
    }

    /// **A route that drives one wire from two places is refused.** Off
    /// the long line onto `hop`, along it a tile, and back onto the line:
    /// every node of it has one driver and the sink is reached, so the
    /// per-node checks pass, and on the part the line is driven twice.
    /// `second_entry` finds it in the path and `verify` in the route.
    /// Would catch either check counting graph nodes rather than physical
    /// ones (each entry is into a different node of the line), or `verify`
    /// not counting the source's own wire. Would not catch a router that
    /// makes such a path and retries no more, since this route is built by
    /// hand.
    #[test]
    fn one_wire_driven_from_two_places_is_refused() {
        let graph = looping_line(3);
        let netlist = pairs(1);
        let placement = place_in_order(&netlist, &graph, &[0, 1]);
        let (mut routing, _) =
            route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap();
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        let hops = [
            ("out0", 0, "long", 0),
            ("long", 0, "hop", 0),
            ("hop", 0, "hop", 1),
            ("hop", 1, "long", 1),
            ("long", 1, "in0", 1),
        ];
        let pips: Vec<PipId> = hops
            .iter()
            .map(|(a, x, b, y)| {
                pip_between(&graph, node_named(&graph, a, *x), node_named(&graph, b, *y))
            })
            .collect();
        let group = physical_nodes(&graph);
        let long = group[node_named(&graph, "long", 0) as usize];
        assert_eq!(second_entry(&graph, &group, &pips), Some(long));
        assert_eq!(second_entry(&graph, &group, &pips[..3]), None);
        let route = routing.routes[0].as_mut().unwrap();
        route.nodes = std::iter::once(route.source)
            .chain(pips.iter().map(|p| graph.pip(*p).to))
            .collect();
        route.pips = pips;
        let problems = routing.verify(&netlist, &graph, &placement);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("from more than one place"),
            "{problems:?}"
        );
    }

    #[test]
    fn a_high_fanout_signal_routes_from_the_tree_near_each_sink() {
        // A source at one end and 120 sinks along 60 tiles, two a tile:
        // above `HIGH_FANOUT`, so each sink's search starts from the tree
        // near it. It has to reach every sink, and it has to share its
        // trunk as the whole-tree search does.
        //
        // Would catch a path from part of the tree kept whole when it
        // crosses a tree node it did not start from: with `NearTree`
        // cut to one seed, that gave a node two drivers and failed the
        // verification below, and the trim in `route_one` is what passes
        // it. Would not catch a search seeded worse than it could be —
        // one seed, or none and the whole-tree fallback — since both
        // still find a shared tree here, only more slowly.
        let sinks = 120;
        assert!(sinks > HIGH_FANOUT);
        let (_, graph) = line(64, 2);
        let mut netlist = pairs(1);
        netlist.signals[0].sinks.clear();
        netlist.instances.truncate(1);
        netlist.pins.truncate(1);
        for k in 0..sinks {
            let instance = netlist.instances.len();
            let pin = netlist.pins.len();
            netlist.pins.push(NetPin {
                instance,
                port: "D".to_owned(),
                bit: 0,
                role: "d".to_owned(),
                output: false,
                signal: Some(0),
                constant: None,
            });
            netlist.instances.push(Instance {
                cell: CellId::from_index(instance),
                name: format!("dst{k}"),
                primitive: "F".to_owned(),
                kind: "ff".to_owned(),
                pins: vec![pin],
                pin: None,
            });
            netlist.signals[0].sinks.push(pin);
        }
        let tiles: Vec<u32> = std::iter::once(0)
            .chain((0..sinks).map(|k| 2 + u32::try_from(k).unwrap() / 2))
            .collect();
        let placement = place_in_order(&netlist, &graph, &tiles);
        // Kept off a clock network, which this fabric does not have: that
        // is the kind of signal the near-tree search is for.
        let options = RouteOptions {
            network_signals: vec![false],
            ..RouteOptions::default()
        };
        let (routing, report) = route(&netlist, &graph, &placement, &options).unwrap();
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        // The trunk is a track along 62 tiles, and each sink a tap off it.
        assert!(
            report.pips < 62 + 2 * sinks,
            "{} pips: the tree was not shared\n{}",
            report.pips,
            report.to_text()
        );
    }

    #[test]
    fn a_multi_sink_signal_shares_its_trunk() {
        let (_, graph) = line(8, 2);
        let mut netlist = pairs(1);
        // A second sink at the far end, on the same signal.
        let instance = netlist.instances.len();
        let pin = netlist.pins.len();
        netlist.pins.push(NetPin {
            instance,
            port: "D".to_owned(),
            bit: 0,
            role: "d".to_owned(),
            output: false,
            signal: Some(0),
            constant: None,
        });
        netlist.instances.push(Instance {
            cell: CellId::from_index(instance),
            name: "dst1".to_owned(),
            primitive: "F".to_owned(),
            kind: "ff".to_owned(),
            pins: vec![pin],
            pin: None,
        });
        netlist.signals[0].sinks.push(pin);
        let placement = place_in_order(&netlist, &graph, &[0, 4, 7]);
        let (routing, report) =
            route(&netlist, &graph, &placement, &RouteOptions::default()).unwrap();
        assert!(routing.verify(&netlist, &graph, &placement).is_empty());
        // One trunk to the far sink plus a tap, not two full paths.
        assert!(report.pips < 16, "{}", report.to_text());
        assert_eq!(report.signals, 1);
    }

    /// **The queue pops what `std`'s binary heap pops**, in the same order,
    /// over a long random run of pushes and pops with many equal estimates
    /// and repeated entries — which is what makes swapping one for the other
    /// leave every routing as it was. The estimates are drawn from a few
    /// values and, for a second run, from values spread over most of a `u64`,
    /// half of them below the last entry popped, so that the radix part files
    /// entries in buckets far apart and the heap beside it holds many. The
    /// four-way [`Heap`] alone is held to the same.
    ///
    /// Would catch a sift that compares the wrong child, stops a level
    /// early or loses an entry, a bucket filed against the wrong floor, or a
    /// pop that looked at one part only, any of which changes what a search
    /// expands next. Would not catch a slower queue.
    #[test]
    fn the_queue_pops_what_the_binary_heap_pops() {
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;
        for wide in [false, true] {
            let mut rng = crate::fpga::place::Rng::new(7);
            let mut ours = Queue::default();
            let mut heap = Heap::default();
            let mut theirs: BinaryHeap<Reverse<(u64, NodeId)>> = BinaryHeap::new();
            let mut popped = 0;
            let mut last = 0u64;
            for round in 0..200_000 {
                if rng.below(5) < 3 {
                    // Few distinct estimates, so ties on the estimate are
                    // common and the node decides; and some entries twice.
                    let estimate = if wide {
                        let spread = u64::try_from(rng.below(1 << 30)).unwrap() << rng.below(33);
                        if rng.below(2) == 0 {
                            last - spread % last.saturating_add(1)
                        } else {
                            last.saturating_add(spread)
                        }
                    } else {
                        u64::try_from(rng.below(50)).unwrap()
                    };
                    let item = (estimate, NodeId::try_from(rng.below(400)).unwrap());
                    ours.push(item);
                    heap.push(item);
                    theirs.push(Reverse(item));
                } else {
                    let mine = ours.pop();
                    let expected = theirs.pop().map(|Reverse(item)| item);
                    assert_eq!(mine, expected, "pop {round}");
                    assert_eq!(heap.pop(), expected, "heap pop {round}");
                    if let Some((estimate, _)) = mine {
                        last = estimate;
                    }
                    popped += usize::from(mine.is_some());
                }
                if round % 50_000 == 0 {
                    ours.clear();
                    heap.clear();
                    theirs.clear();
                }
            }
            while let Some(Reverse(item)) = theirs.pop() {
                assert_eq!(ours.pop(), Some(item));
                assert_eq!(heap.pop(), Some(item));
            }
            assert_eq!(ours.pop(), None);
            assert_eq!(heap.pop(), None);
            assert!(popped > 50_000, "{popped} pops");
        }
    }
}
