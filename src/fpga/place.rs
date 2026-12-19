//! Placement: which site each cell of a mapped netlist sits on.
//!
//! Two passes, the usual pair:
//!
//! 1. **Analytic.** The netlist is a weighted graph — every signal a
//!    clique over the pins that touch it, weighted so that a wide net
//!    does not outvote a two-pin one — and the placement that minimises
//!    the sum of squared wire lengths is the solution of two sparse
//!    symmetric systems, one for `x` and one for `y`. They are solved by
//!    a hand-written conjugate-gradient iteration ([`solve`]). Pins tied
//!    to a package pin are the fixed boundary that makes the systems
//!    non-singular; a small pull towards the middle of the die keeps a
//!    design with no fixed pins bounded. The result is a cloud of real
//!    numbers, not a placement: two cells may want the same site.
//! 2. **Legalisation and annealing.** Every cell is assigned the nearest
//!    free site of the kind it needs *and may legally take*, then
//!    simulated annealing improves the result against a half-perimeter
//!    wirelength cost with a move set of swaps, moves to free sites and
//!    relative-placement macro moves.
//!
//! # What the constraints mean here
//!
//! - A **pin constraint** (`set_io`) is hard: the cell lands on the site
//!   the architecture's `pinmap` gives for that package pin, and never
//!   moves. Two cells on one pin is an error, not a warning.
//! - A **region** confines every cell whose name matches the pattern to a
//!   rectangle of tiles, in legalisation and in every annealing move.
//! - **`keep_hierarchy`** is honoured by giving each matched group its
//!   own region: the bounding box its members legalised into, grown by
//!   one tile. The group is then free to improve inside that box and
//!   cannot be scattered across the die. It is a placement constraint,
//!   not a synthesis one; whether the hierarchy survived synthesis is
//!   [`Constraints::keeps_hierarchy`]'s business.
//! - An **`rloc` macro** is rigid: its members keep the exact tile
//!   offsets the constraint states, and the annealer moves the macro, not
//!   its members.
//! - **Dedicated wiring** makes a macro of its own. A sink pin that the
//!   routing graph can reach from only one site of its driver's kind — a
//!   7-series carry in, fed only from the carry out of the slice below —
//!   ties the two cells' sites together, and the cells so tied move as
//!   one rigid group onto exact sites. It is read off the graph, not
//!   named: see `build_clusters`. Nothing in it is about the 7 series,
//!   and that is measured rather than hoped for — the same code holds an
//!   ECP5 `CCU2C` chain to slices A, B, C, D of a tile and then the tile
//!   one column east, which is a different shape of chain on a different
//!   family. A group it cannot fit anywhere is
//!   [`PlaceError::NoDedicatedRun`], which is not the same thing as
//!   running out of sites.
//!
//! # What a legal site is
//!
//! Three things beyond "a site of the right kind that is free":
//!
//! - nothing else in the tile may want a bel pin this cell also wants,
//!   nor a wire out of a pool the tile shares (`SiteRules`);
//! - a cell confined by a region or a macro must stay where it says;
//! - and the fabric has to be able to **carry the cell's signals to and
//!   from the site** (`confine_to_reachable`). That last one only ever
//!   rules anything out on a global wire, whose neighbourhood is not a
//!   function of distance — a clock buffer's — and it is the difference
//!   between a design the router refuses after a whole placement and one
//!   the placer refuses before it starts.
//!
//! # Determinism
//!
//! Everything random here comes from one seeded generator ([`Rng`], an
//! xorshift), whose seed is [`PlaceOptions::seed`]. Every iteration order
//! is over a `Vec` or a `BTreeMap`. Two runs of the same design with the
//! same options produce the same placement, byte for byte, which is what
//! makes the golden tests meaningful.
//!
//! That guarantee has to hold across platforms too, which rules out the
//! two library calls a textbook annealer makes. The acceptance
//! probability of an uphill move is therefore the Cauchy rule
//! `T / (T + delta)` rather than `exp(-delta / T)`, and the moves per
//! temperature are computed with an integer cube root rather than
//! `powf`: both are monotone in exactly the same way, and neither can
//! differ in its last bit between one libm and another.
//!
//! The same seed giving the same placement is not the same as the
//! placement not depending on the seed, and the anneal's does: on the 7
//! series the routed critical path of one design moved between seeds by up
//! to a tenth. So there are ways to refine that read no seed at all.
//! [`Refine::Sweep`], the 7-series default, is the anneal with every choice
//! made in a fixed order (`Ordered`): the cells in turn, each cell's
//! destinations and the acceptance test from low-discrepancy sequences.
//! [`Refine::Wander`] and [`Refine::Descend`] (`descend`) are passes that
//! take each cell's first move under a falling threshold, and a greedy
//! descent, every cell and every site visited in a fixed order; they are
//! not as good as the anneal on a large design, and the sweep runs them
//! after its walk. One sweep is a draw much as one seed is — move its
//! sequences and the routed path moves by as much as a seed moves it — so
//! the 7-series flow makes two ([`PlaceOptions::walks`]) and keeps the one
//! whose estimate is the earlier. `docs/fpga-placement.md`, "A placement the
//! seed does not choose" and "A placement no seed chooses", has what each
//! was measured against. The ECP5, iCE40 and Gowin flows sweep too, every
//! design placed globally and without the threshold passes
//! ([`PlaceOptions::seedless`], [`PlaceOptions::wander`]), which on those
//! fabrics ended longer than they began; "The other fabrics" there. None of it asks anything of libm: the sequences
//! are integer arithmetic, and the thresholds and the box `+ - * /`,
//! `floor` and `ceil`.
//!
//! # Failure
//!
//! A design that does not fit is reported, not approximated:
//! [`PlaceError::NoSites`] says which kind of site ran out and by how
//! much, [`PlaceError::PinTaken`] which two cells want one package pin,
//! and [`PlaceError::RegionTooSmall`] which region cannot hold what was
//! assigned to it.
//!
//! [`Constraints::keeps_hierarchy`]: super::Constraints::keeps_hierarchy

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::error::Error;
use std::fmt;
use std::rc::Rc;

use super::arch::{Arch, FastMap, NodeId, RoutingGraph};
use super::constraints::{Constraints, matches_glob};
use super::device::{BelRole, Device, PllDividerRole};
use crate::ir::emit::{BitView, SigBit};
use crate::ir::{CellId, CellKind, Design, ModuleId, ModuleRef};

mod bels;
mod descend;
pub use bels::{BelDelays, BelReport};

/// A seeded xorshift generator.
///
/// Reticle has no dependencies, and a placer needs reproducible
/// randomness rather than good randomness: this is `xorshift64*`, which
/// is four lines, passes the tests a simulated annealer cares about, and
/// gives the same sequence on every platform.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    /// A generator seeded with `seed`; zero is replaced, since xorshift
    /// has a fixed point there.
    pub fn new(seed: u64) -> Self {
        Rng(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    /// The next 64 bits.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number in `0 .. n`, or 0 when `n` is 0.
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let v = self.next_u64() % (n as u64);
        usize::try_from(v).unwrap_or(0)
    }

    /// A number in `[0, 1)`.
    pub fn unit(&mut self) -> f64 {
        // 53 bits is exactly what an f64 mantissa holds, so the division
        // is exact and the result is uniform.
        let bits = self.next_u64() >> 11;
        bits as f64 / (1u64 << 53) as f64
    }
}

/// Where the anneal's choices come from: which cell moves, where to, whether
/// the draw is a median move, and whether the move is kept.
///
/// [`Rng`] draws them, from [`PlaceOptions::seed`]; [`Ordered`] makes them
/// in a fixed order, from no seed at all ([`Refine::Sweep`]).
trait Draw {
    /// A number in `0 .. n`, or 0 when `n` is 0: one coordinate of a
    /// destination.
    fn below(&mut self, n: usize) -> usize;
    /// The cell the next move is of.
    fn instance(&mut self, movable: &[usize]) -> usize;
    /// Whether that move is a median move ([`DIRECTED_EVERY`]).
    fn directed(&mut self) -> bool;
    /// Whether a move that changes the cost by `delta` is kept at
    /// `temperature`.
    fn passes(&mut self, delta: f64, temperature: f64) -> bool;
}

impl Draw for Rng {
    fn below(&mut self, n: usize) -> usize {
        Rng::below(self, n)
    }

    fn instance(&mut self, movable: &[usize]) -> usize {
        movable[Rng::below(self, movable.len())]
    }

    fn directed(&mut self) -> bool {
        Rng::below(self, DIRECTED_EVERY) == 0
    }

    /// Metropolis's test: downhill always, uphill with a chance that falls
    /// as the climb grows against the temperature.
    fn passes(&mut self, delta: f64, temperature: f64) -> bool {
        delta <= 0.0 || self.unit() * (temperature + delta) < temperature
    }
}

/// The anneal's choices made in a fixed order, from no seed: the cells in
/// turn, sweep after sweep, and each cell's destinations from a
/// low-discrepancy sequence over its window, so that the walk is a function
/// of the design alone.
///
/// Sweep `j` offers cell `i` the point `frac(j·a + i·b)` of its window in
/// each of two dimensions, where `a` is `1/g` and `1/g²` for the plastic
/// number `g` — Roberts' *R2* sequence (quoted, not checked here: it is the
/// two-dimensional Weyl sequence whose points spread most evenly over a
/// square) — and `b` is the golden ratio's and `√2`'s fractional part, so
/// that cells side by side in the netlist do not start their sequences at
/// the same point. The acceptance test is [`Rng`]'s, Metropolis's with the
/// Cauchy rule, its number for the `n`th move tested `frac(n·(√3 − 1))`.
/// Walk `k` ([`PlaceOptions::walks`]) offsets every sequence by `k` times a
/// constant. It is integer arithmetic, and one conversion to `f64` that is
/// exact, so it is the same on every platform.
///
/// A threshold test in place of Metropolis's (Dueck and Scheuer's threshold
/// accepting, *J. Comp. Phys.* 1990; quoted, not checked here) was measured
/// and dropped: routed 0.5 % later over the corpus than this test with the
/// same sequences. See `docs/fpga-placement.md`, "A placement no seed
/// chooses".
struct Ordered {
    /// Moves drawn so far.
    drawn: u64,
    /// The cell the current move is of, by its place in `movable`.
    cell: u64,
    /// How many sweeps over the cells came before this move.
    sweep: u64,
    /// Which coordinate the next [`Draw::below`] gives.
    dimension: usize,
    /// Moves tested so far.
    tested: u64,
    /// The walk this is ([`PlaceOptions::walks`]), which moves every
    /// sequence's start.
    walk: u64,
}

impl Ordered {
    /// Per coordinate, the sequence's step from one sweep to the next.
    const STEP: [u64; 2] = [0xC13F_A9A9_02A6_328F, 0x91E1_0DA5_C79E_7B1C];
    /// Per coordinate, the offset from one cell to the next.
    const OFFSET: [u64; 2] = [0x9E37_79B9_7F4A_7C15, 0x6A09_E667_F3BC_C908];
    /// Per coordinate, the offset from one walk to the next.
    const WALK: [u64; 2] = [0xD1B5_4A32_D192_ED03, 0x68DA_A519_68C9_7681];
    /// The step of the acceptance test's sequence, `√3 − 1`.
    const TEST: u64 = 0xBB67_AE85_84CA_A73B;
    /// How far apart two walks start the acceptance test's sequence.
    const WALK_TESTS: u64 = 1_000_003;

    /// Starts walk number `walk` with the first cell's first move.
    fn new(walk: u64) -> Ordered {
        Ordered {
            drawn: 0,
            cell: 0,
            sweep: 0,
            dimension: 0,
            tested: walk.wrapping_mul(Self::WALK_TESTS),
            walk,
        }
    }
}

impl Draw for Ordered {
    fn below(&mut self, n: usize) -> usize {
        let d = self.dimension % 2;
        self.dimension += 1;
        let point = self
            .sweep
            .wrapping_mul(Self::STEP[d])
            .wrapping_add(self.cell.wrapping_mul(Self::OFFSET[d]))
            .wrapping_add(self.walk.wrapping_mul(Self::WALK[d]));
        usize::try_from((u128::from(point) * n as u128) >> 64).unwrap_or(0)
    }

    fn instance(&mut self, movable: &[usize]) -> usize {
        let n = movable.len().max(1) as u64;
        self.cell = self.drawn % n;
        self.sweep = self.drawn / n;
        self.drawn += 1;
        self.dimension = 0;
        movable[usize::try_from(self.cell).unwrap_or(0)]
    }

    /// One sweep in [`DIRECTED_EVERY`] for each cell, the cells staggered.
    fn directed(&mut self) -> bool {
        (self.sweep + self.cell).is_multiple_of(DIRECTED_EVERY as u64)
    }

    /// Metropolis's test, as [`Rng`]'s, with the `n`th test's number
    /// `frac(n·(√3 − 1))` rather than a random one.
    fn passes(&mut self, delta: f64, temperature: f64) -> bool {
        self.tested = self.tested.wrapping_add(1);
        let unit = (self.tested.wrapping_mul(Self::TEST) >> 11) as f64 / (1u64 << 53) as f64;
        delta <= 0.0 || unit * (temperature + delta) < temperature
    }
}

/// Why a design could not be placed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaceError {
    /// The module id does not belong to the design.
    NoSuchModule,
    /// The netlist holds something that is not a device primitive, so the
    /// flow was not run to the end.
    NotAPrimitive {
        /// The cell's name.
        cell: String,
        /// What it is instead.
        kind: String,
    },
    /// An instance is left in the module. The netlist holds only cells,
    /// so reading on would leave the instance's outputs driven by nothing
    /// and route a design that is not the one written.
    Instance {
        /// The instance's name.
        instance: String,
        /// The module or primitive it instantiates.
        module: String,
    },
    /// A primitive the device database does not declare.
    UnknownPrimitive {
        /// The cell's name.
        cell: String,
        /// The primitive it instantiates.
        primitive: String,
    },
    /// The architecture has no site of a kind the design needs, or too
    /// few of them.
    NoSites {
        /// The site kind (`lut`, `ff`, `io`, ...).
        kind: String,
        /// How many the design wants.
        needed: usize,
        /// How many the part has.
        available: usize,
    },
    /// A cell held to the sites near what it must reach in time — a
    /// register after an input pad, see `confine_to_reachable` — found
    /// none of them it may take. Reported as the part running out of
    /// sites, it read "the design needs 27961 `ff` site(s) and the part
    /// has 32" on an XC7A100T, which has 126,800.
    Confined {
        /// The cell.
        cell: String,
        /// The site kind.
        kind: String,
        /// How many sites it is held to.
        allowed: usize,
        /// Why each of those still free was refused, most common first.
        refused: Vec<(String, usize)>,
    },
    /// There are sites of the kind enough for the design, and none left
    /// that this cell may legally take: every free one shares a pin, or a
    /// pool of its tile's own wires, with something already placed that
    /// wants a different signal there.
    NoLegalSite {
        /// The cell.
        cell: String,
        /// The site kind.
        kind: String,
        /// How many the design wants.
        needed: usize,
        /// How many the part has.
        available: usize,
        /// The sites still free that it could have taken, counted by the
        /// rule that refused each, most common first.
        refused: Vec<(String, usize)>,
    },
    /// A package pin the architecture cannot place: either it maps to no
    /// site, or the site it maps to is not one this cell can use.
    NoPinSite {
        /// The cell's name.
        cell: String,
        /// The package pin it is constrained to.
        pin: String,
        /// Why, when the architecture says
        /// ([`Arch::unplaceable_pins`](super::arch::Arch::unplaceable_pins)).
        /// A loader that knows the ball sits in a tile type it has no
        /// tables for says so here, so the message names the tile and
        /// not only the ball.
        why: Option<String>,
    },
    /// Two cells were constrained to one package pin.
    PinTaken {
        /// The cell that could not be placed.
        cell: String,
        /// The pin both want.
        pin: String,
        /// The cell that got there first.
        by: String,
    },
    /// A region cannot hold what was assigned to it.
    RegionTooSmall {
        /// The region's name.
        region: String,
        /// The site kind that ran out inside it.
        kind: String,
        /// How many cells of that kind were assigned to the region.
        needed: usize,
        /// How many sites of that kind the region holds.
        available: usize,
    },
    /// No site of the kind a cell needs can carry one of its signals: the
    /// fabric has no path between that pin and the other end of the net,
    /// wherever either of them is put.
    ///
    /// This is the global network's error. A clock buffer's input and
    /// output are global wires, and a global wire's neighbourhood is not a
    /// function of distance: on this ECP5 seven of the part's fifty-six
    /// buffer sites cannot be reached from a given top-edge pad at all,
    /// and on the iCE40-like architecture a block RAM's clock pin cannot
    /// be reached from a global buffer at all. Both used to be found by
    /// the router, one signal at a time and after the whole placement was
    /// finished. See `confine_to_reachable`.
    NoReachableSite {
        /// The pin that cannot be connected, as `<cell>.<role>` — the
        /// same spelling the router's own unroutable-sink message uses.
        pin: String,
        /// The kind of site the cell needs.
        kind: String,
        /// How many sites of that kind the part has.
        available: usize,
        /// The pin at the other end of that signal, spelled the same way.
        other: String,
        /// True when the signal arrives on `pin`, false when it leaves.
        inbound: bool,
    },
    /// A group of cells that dedicated wiring holds rigid found nowhere
    /// on the part that fits it.
    ///
    /// This is the rigid group's own error, and it is a different thing
    /// from running out of sites: the part may have thousands free and
    /// still have no run of *this shape* left, because such a group's
    /// cells cannot be spread. The wiring between them has no mux on it,
    /// so each member is on the one site its neighbour reaches or there
    /// is no path at all. A carry chain is the case that occurs: on an
    /// ECP5 a run is four slices of a logic tile and then the tile one
    /// column east, so the longest possible run is one row of the die.
    /// `build_clusters` is where the relationship is read off the fabric.
    NoDedicatedRun {
        /// The group's anchor cell, which names it.
        cell: String,
        /// The kind of site the anchor needs.
        kind: String,
        /// How many cells are in the group.
        members: usize,
        /// The others, up to eight, each as `name (kind)`: which is what
        /// says what tied the anchor to them.
        others: Vec<String>,
        /// How many sites of the anchor's kind the part has.
        available: usize,
        /// When a member of the group is assigned to a region, and so the
        /// group has only the region to fit in: what the region had for it.
        region: Option<Box<RegionRoom>>,
    },
    /// A cell assigned to a region found no site in it that it may take,
    /// though the region holds as many as were assigned to it: every one
    /// still free shares a pin, or a tile's own wires, with something placed
    /// that wants another signal there.
    RegionRefused {
        /// The cell.
        cell: String,
        /// What the region had for it.
        room: Box<RegionRoom>,
        /// How many cells of the kind were assigned to the region.
        needed: usize,
    },
    /// The netlist could not be read bit by bit, from the emitter's
    /// bit-level view.
    Netlist(String),
    /// A cell asks for a site its own parameters rule out, or for one another
    /// cell has: a `BSCANE2` whose `LOC` is not its `JTAG_CHAIN`'s site.
    Site {
        /// The cell.
        cell: String,
        /// What is wrong, with the rule Vivado refuses it by.
        message: String,
    },
    /// The finished placement breaks a rule of the fabric's sites: a wire
    /// two signals need as their only way out of a tile ([`shared_exits`]),
    /// or a cell its own site's rules refuse beside its neighbours, which is
    /// the placer's legality asked once more of what it produced. Either is a
    /// placement no route can finish, or one that routes to the wrong logic,
    /// so the flow stops here and says which.
    Illegal {
        /// Each problem, in words, in netlist order.
        problems: Vec<String>,
    },
    /// The placer put a cell on a site another cell held: a fault in the
    /// placer and not in the design, reported rather than panicked over
    /// (see [`Clash`]).
    Clash {
        /// The cell it put there.
        cell: String,
        /// The site.
        site: String,
        /// The cell that held the site.
        occupant: String,
        /// What the placer was doing.
        stage: &'static str,
    },
}

/// What a region had for a cell that found no site in it: see
/// [`PlaceError::NoDedicatedRun`] and [`PlaceError::RegionRefused`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionRoom {
    /// The region's name.
    pub region: String,
    /// The cell assigned to it that is counted for, a member of the group.
    pub member: String,
    /// The kind of site that cell needs.
    pub kind: String,
    /// How many sites of that kind the region holds.
    pub sites: usize,
    /// How many of them hold a cell not assigned to the region.
    pub by_others: usize,
    /// How many of them hold a cell assigned to it.
    pub by_its_own: usize,
    /// The free ones, by the rule that refused the cell each, the most
    /// common first.
    pub refused: Vec<(String, usize)>,
}

impl fmt::Display for RegionRoom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let free: usize = self.refused.iter().map(|(_, n)| n).sum();
        write!(
            f,
            "region `{}` holds {} `{}` site(s): {} taken by cells assigned to it, {} by cells \
             that are not, and {free} free",
            self.region, self.sites, self.kind, self.by_its_own, self.by_others
        )?;
        if free > 0 {
            write!(f, ", of which `{}` may take none:", self.member)?;
            for (i, (why, n)) in self.refused.iter().enumerate() {
                let sep = if i == 0 { " " } else { ", " };
                write!(f, "{sep}{n} because {why}")?;
            }
        }
        Ok(())
    }
}

impl fmt::Display for PlaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlaceError::NoDedicatedRun {
                cell,
                kind,
                members,
                others,
                available,
                region: None,
            } => write!(
                f,
                "`{cell}` is one of {members} cell(s) that the fabric's own dedicated wiring \
                 holds in one rigid group, and no run of that shape is free; the part has \
                 {available} `{kind}` site(s), but such a group cannot be spread — the wires \
                 between its members have no mux on them, so each cell must sit on the one site \
                 the cell before it reaches. With it: {}",
                others.join(", ")
            ),
            // In a region, what ran out is the region's, and what took it
            // is the answer: the part's count says nothing.
            PlaceError::NoDedicatedRun {
                cell,
                members,
                others,
                region: Some(room),
                ..
            } => write!(
                f,
                "`{cell}` is one of {members} cell(s) that the fabric's own dedicated wiring \
                 holds in one rigid group (with it: {}), and no run of that shape is free \
                 where `{}` is assigned: {room}. Such a group cannot be spread — the wires \
                 between its members have no mux on them — so every member sits in the region \
                 or none does; a larger region, or fewer different clock enables and resets \
                 among the flip-flops assigned to it, is what makes room",
                others.join(", "),
                room.member
            ),
            PlaceError::RegionRefused { cell, room, needed } => write!(
                f,
                "`{cell}` found no `{}` site it may take in the region it is assigned to, \
                 which {needed} cell(s) of that kind are: {room}. A larger region, or fewer \
                 different clock enables and resets among the flip-flops assigned to it, is \
                 what makes room",
                room.kind
            ),
            PlaceError::NoSuchModule => f.write_str("the module is not part of the design"),
            PlaceError::NotAPrimitive { cell, kind } => write!(
                f,
                "`{cell}` is a generic `{kind}` cell, not a primitive: run the target flow first"
            ),
            PlaceError::UnknownPrimitive { cell, primitive } => write!(
                f,
                "`{cell}` instantiates `{primitive}`, which the device database does not declare"
            ),
            PlaceError::Instance { instance, module } => write!(
                f,
                "`{instance}` is an instance of `{module}`, which place and route cannot hold: \
                 the flow does not yet turn an instantiated primitive into a cell, so write the \
                 logic instead, or flatten the design if `{module}` is a module of it"
            ),
            PlaceError::NoSites {
                kind,
                needed,
                available,
            } => write!(
                f,
                "the design needs {needed} `{kind}` site(s) and the part has {available}"
            ),
            PlaceError::Confined {
                cell,
                kind,
                allowed,
                refused,
            } => {
                write!(
                    f,
                    "`{cell}` is held to the {allowed} `{kind}` site(s) near what it must reach \
                     in time, and found none of them it may take"
                )?;
                let free: usize = refused.iter().map(|(_, n)| n).sum();
                if free > 0 {
                    write!(f, "; of the {free} free:")?;
                    for (i, (why, n)) in refused.iter().enumerate() {
                        let sep = if i == 0 { " " } else { ", " };
                        write!(f, "{sep}{n} because {why}")?;
                    }
                } else {
                    write!(f, "; every one is taken")?;
                }
                Ok(())
            }
            PlaceError::NoLegalSite {
                cell,
                kind,
                needed,
                available,
                refused,
            } => {
                write!(
                    f,
                    "`{cell}` found no `{kind}` site it may take: the design needs {needed} of \
                     the {available} the part has, and every one still free shares a pin or a \
                     tile's own wires with something placed that wants another signal there"
                )?;
                let free: usize = refused.iter().map(|(_, n)| n).sum();
                if free > 0 {
                    write!(f, "; of the {free} free:")?;
                    for (i, (why, n)) in refused.iter().enumerate() {
                        let sep = if i == 0 { " " } else { ", " };
                        write!(f, "{sep}{n} because {why}")?;
                    }
                }
                Ok(())
            }
            PlaceError::NoPinSite { cell, pin, why } => match why {
                Some(why) => write!(
                    f,
                    "`{cell}` is constrained to package pin `{pin}`, which the architecture \
                     maps to no usable site: {why}"
                ),
                None => write!(
                    f,
                    "`{cell}` is constrained to package pin `{pin}`, which the architecture maps to no usable site"
                ),
            },
            PlaceError::PinTaken { cell, pin, by } => write!(
                f,
                "`{cell}` and `{by}` are both constrained to package pin `{pin}`"
            ),
            PlaceError::RegionTooSmall {
                region,
                kind,
                needed,
                available,
            } => write!(
                f,
                "region `{region}` holds {available} `{kind}` site(s) and {needed} cell(s) were assigned to it"
            ),
            PlaceError::NoReachableSite {
                pin,
                kind,
                available,
                other,
                inbound,
            } => {
                let (from, to) = if *inbound { (other, pin) } else { (pin, other) };
                write!(
                    f,
                    "none of the part's {available} `{kind}` site(s) has a path from `{from}` to `{to}`"
                )
            }
            PlaceError::Netlist(message) => write!(f, "the netlist cannot be read: {message}"),
            PlaceError::Site { cell, message } => write!(f, "`{cell}`: {message}"),
            PlaceError::Clash {
                cell,
                site,
                occupant,
                stage,
            } => write!(
                f,
                "internal error in the placer, while {stage}: `{cell}` was put on `{site}`, \
                 which `{occupant}` held; the design is not at fault, and another \
                 `--place-seed` may place it"
            ),
            PlaceError::Illegal { problems } => {
                write!(
                    f,
                    "the placement is not one the fabric can hold, {} problem(s):",
                    problems.len()
                )?;
                for problem in problems.iter().take(8) {
                    write!(f, "\n  {problem}")?;
                }
                if problems.len() > 8 {
                    write!(f, "\n  and {} more", problems.len() - 8)?;
                }
                Ok(())
            }
        }
    }
}

impl Error for PlaceError {}

// ---------------------------------------------------------------------------
// The netlist the placer and the router share
// ---------------------------------------------------------------------------

/// The tile offsets a cell makes unusable, from the device's block-RAM
/// mode layouts, or empty when it makes none.
///
/// A block RAM's mode is not written on the cell as a mode: it is written
/// as the parameters that select one (`DATA_WIDTH_A=18` on an ECP5), the
/// same ones [`BramShape::mode_params`] holds. So the mode is the one
/// whose every parameter the cell agrees with, and a cell that matches
/// none — a primitive the device has no shape for, or a mode nothing
/// selected — sterilises nothing.
///
/// `src/fpga/trellis` refuses a bitstream in which an 18-bit block RAM
/// and the block two columns east of it are both used, and until this
/// existed nothing stopped the placer making exactly that: it is how
/// `testdata/fpga/cynthion/usb_mjpeg.v` reached place-and-route and then
/// wrote no bitstream at the default seed, with two memories in the
/// 18-bit mode landing two columns apart.
fn sterilised_by(device: &Device, primitive: &str, cell: &crate::ir::Cell) -> Vec<(i32, i32)> {
    let Some(shape) = device.block_rams.iter().find(|b| b.name == primitive) else {
        return Vec::new();
    };
    for (mode, params) in shape.mode_params.iter().enumerate() {
        if params.is_empty() {
            continue;
        }
        if params
            .iter()
            .all(|(name, want)| cell.params.get(name) == Some(want))
        {
            return shape
                .mode_layouts
                .get(mode)
                .map(|layout| layout.sterilises.clone())
                .unwrap_or_default();
        }
    }
    Vec::new()
}

/// One cell to place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instance {
    /// The cell in the module's arena.
    pub cell: CellId,
    /// The cell's name.
    pub name: String,
    /// The primitive it instantiates.
    pub primitive: String,
    /// The kind of site it needs, which is the device's role keyword:
    /// `lut`, `ff`, `carry`, `io`, `gb`, `bram`.
    pub kind: String,
    /// Its pins, as indices into [`Netlist::pins`].
    pub pins: Vec<usize>,
    /// The package pin it is tied to, when a constraint says so.
    pub pin: Option<String>,
}

/// One pin of one instance, already reduced to a single bit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetPin {
    /// The instance it belongs to.
    pub instance: usize,
    /// The cell port it comes from.
    pub port: String,
    /// Which bit of that port.
    pub bit: u32,
    /// The pin role the architecture knows it by (`i0`, `clk`,
    /// `p0_addr3`).
    pub role: String,
    /// True when the instance drives the pin.
    pub output: bool,
    /// The signal it carries, or `None` for a constant.
    pub signal: Option<usize>,
    /// The constant driving it, when [`NetPin::signal`] is `None` because
    /// the pin is tied rather than wired.
    ///
    /// The router does not route a constant — tying one is a property of
    /// the fabric, not a connection to find — but a fabric that *can* tie
    /// a pin has to know which constant to tie it to. An ECP5's
    /// interconnect can drive a wire to a fixed zero or one
    /// (`CIB.<wire>MUX`), which is how an output pad with a constant
    /// behind it is configured, and before this field the netlist recorded
    /// that a pin was tied without recording to what.
    pub constant: Option<crate::logic::Bit>,
}

/// One bit of one net: what the router has to connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signal {
    /// A name for reports: the net's name, with the bit when it is a
    /// vector.
    pub name: String,
    /// The pin that drives it, if one does.
    pub driver: Option<usize>,
    /// The pins that read it, in netlist order.
    pub sinks: Vec<usize>,
}

impl Signal {
    /// True when the signal has a driver and at least one sink, which is
    /// what makes it worth routing.
    pub fn is_routable(&self) -> bool {
        self.driver.is_some() && !self.sinks.is_empty()
    }
}

/// A mapped netlist, reduced to what placement and routing need.
///
/// Built from the IR's bit-level view ([`BitView`]), so continuous
/// assignments, slices and concatenations are already resolved and every
/// pin is one bit of one signal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Netlist {
    /// The cells to place, in arena order.
    pub instances: Vec<Instance>,
    /// Every pin of every instance.
    pub pins: Vec<NetPin>,
    /// Every signal, in the order their driving bits were first seen.
    pub signals: Vec<Signal>,
    /// Pins the architecture has no wire for, by
    /// `instance.port[bit]`. A package pad is the usual one: it reaches
    /// the outside world, not the fabric.
    pub off_fabric: Vec<String>,
    /// Per instance, the tile offsets a cell of its kind and
    /// configuration makes unusable, from
    /// [`BramModeLayout::sterilises`](crate::fpga::device::BramModeLayout::sterilises).
    /// Empty for every instance of every family that has no such rule,
    /// and empty for a block RAM in a mode that sterilises nothing.
    ///
    /// It is here and not read off the cell because the placer never sees
    /// the module: [`Netlist::build`] takes the `device`, which is what
    /// says a mode sterilises anything, and the placer takes a `Netlist`.
    pub sterilises: Vec<Vec<(i32, i32)>>,
    /// Per instance, whether a parameter inverts its clock or gate, which a
    /// slice has one bit for and the placer has to know (`slice_mode`). May
    /// be shorter than [`Netlist::instances`]: an instance past its end has no
    /// such parameter.
    pub gate_inverted: Vec<bool>,
}

/// Every pin of a primitive that carries logic rather than a wire, as an error
/// naming the cell, its primitive, the pin and the operator, at the source the
/// operator came from; empty when there is none, or no such module.
///
/// Place and route wires a pin to a net, a constant or a slice of one, and
/// nothing else: an operator on a pin is logic nobody mapped to a table. The
/// steps after mapping that read the netlist each refuse one in their own words,
/// with no location, and the first to meet it ends the run; this says it once, at
/// the source, before any of them. It is a flow defect when it fires, not the
/// design's: a design reaches here through synthesis and mapping, which give
/// every pin a wire. An active-low reset on a `DSP48E1`'s registers, written
/// `~rst_n` on `RSTA`, was one (`fpga::dsp_absorb`).
#[must_use]
pub fn unwired_pins(design: &Design, module: ModuleId) -> crate::diag::Diagnostics {
    let mut out = crate::diag::Diagnostics::new();
    let Some(m) = design.modules.get(module) else {
        return out;
    };
    let view = match BitView::new(m) {
        Ok(view) => view,
        Err(err) => {
            out.push(
                crate::diag::Diagnostic::error(format!(
                    "the mapped netlist cannot be wired: {}",
                    err.message
                ))
                .with_span(err.span),
            );
            return out;
        }
    };
    for (_, cell) in m.cells.iter() {
        let CellKind::Blackbox(primitive) = &cell.kind else {
            continue;
        };
        for (pin, expr) in &cell.inputs {
            if let Err(err) = view.expr_bits(*expr) {
                out.push(
                    crate::diag::Diagnostic::error(format!(
                        "pin `{pin}` of `{}` (`{primitive}`) is not wired to a net: {}",
                        cell.name,
                        err.message
                            .split(';')
                            .next()
                            .unwrap_or(err.message.as_str())
                    ))
                    .with_span(err.span)
                    .with_note(
                        "the flow left logic on a primitive's pin that place and route has \
                         no table for; this is a defect of the flow, not of the design",
                    ),
                );
            }
        }
    }
    out
}

impl Netlist {
    /// Reads `module` into the form the placer works on.
    ///
    /// `graph` decides which pins are routable: a pin role no bel of the
    /// right kind offers a wire for is recorded in
    /// [`Netlist::off_fabric`] and left alone.
    ///
    /// # Errors
    ///
    /// [`PlaceError::NotAPrimitive`], [`PlaceError::UnknownPrimitive`] and
    /// [`PlaceError::Instance`] when the netlist is not one the device
    /// could hold, and
    /// [`PlaceError::Netlist`] when a cell connection is not structural.
    pub fn build(
        design: &Design,
        module: ModuleId,
        device: &Device,
        graph: &RoutingGraph,
    ) -> Result<Netlist, PlaceError> {
        let Some(m) = design.modules.get(module) else {
            return Err(PlaceError::NoSuchModule);
        };
        let view = BitView::new(m).map_err(|e| PlaceError::Netlist(e.to_string()))?;
        let mut out = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        if let Some((_, instance)) = m.instances.iter().next() {
            return Err(PlaceError::Instance {
                instance: instance.name.as_str().to_owned(),
                module: match &instance.module {
                    ModuleRef::Resolved(id) => design
                        .modules
                        .get(*id)
                        .map_or_else(String::new, |m| m.name.as_str().to_owned()),
                    ModuleRef::Unresolved(name) => name.as_str().to_owned(),
                },
            });
        }
        let mut by_slot: BTreeMap<usize, usize> = BTreeMap::new();
        let roles = pin_roles(graph);
        let site_kinds = config_site_kinds(device, m)?;

        for (id, cell) in m.cells.iter() {
            let CellKind::Blackbox(primitive) = &cell.kind else {
                return Err(PlaceError::NotAPrimitive {
                    cell: cell.name.as_str().to_owned(),
                    kind: cell.kind.keyword().to_owned(),
                });
            };
            let primitive = primitive.as_str().to_owned();
            let Some((kind, bases)) = describe(device, &primitive) else {
                return Err(PlaceError::UnknownPrimitive {
                    cell: cell.name.as_str().to_owned(),
                    primitive,
                });
            };
            let kind = site_kinds.get(&id).cloned().unwrap_or(kind);
            let instance = out.instances.len();
            let mut pins = Vec::new();
            let mut connections: Vec<(String, bool, Vec<SigBit>)> = Vec::new();
            for (port, expr) in &cell.inputs {
                let bits = view
                    .expr_bits(*expr)
                    .map_err(|e| PlaceError::Netlist(e.to_string()))?;
                connections.push((port.as_str().to_owned(), false, bits));
            }
            for (port, net) in &cell.outputs {
                let bits = view
                    .net_bits(*net, cell.span)
                    .map_err(|e| PlaceError::Netlist(e.to_string()))?;
                connections.push((port.as_str().to_owned(), true, bits));
            }
            for (port, output, bits) in connections {
                let mut roles_of_port: Vec<Option<String>> = bases
                    .iter()
                    .filter(|(p, _)| *p == port)
                    .map(|(_, b)| Some(b.clone()))
                    .collect();
                if roles_of_port.is_empty() {
                    roles_of_port.push(None);
                }
                for base in roles_of_port {
                    let width = u32::try_from(bits.len()).unwrap_or(u32::MAX);
                    for (index, bit) in bits.iter().enumerate() {
                        let index = u32::try_from(index).unwrap_or(u32::MAX);
                        let role = match &base {
                            // A one-bit port's pin is usually the base with no
                            // index at all -- a flip-flop's `d`, a block RAM's
                            // `we` -- and the architecture is the only thing
                            // that knows which. Asking it, rather than reading
                            // the width, is the whole of this: a `DP16KD` in
                            // 1-bit mode has a one-bit `DOB` whose pin is
                            // still `p0_dout0`, so dropping the index named a
                            // role the fabric has no wire for, the pin went to
                            // `off_fabric`, and the net was left with nothing
                            // driving it. See [`Netlist::driverless`] for what
                            // that costs on a part.
                            Some(base)
                                if width == 1 && roles.contains(&(kind.clone(), base.clone())) =>
                            {
                                base.clone()
                            }
                            Some(base) => format!("{base}{index}"),
                            None => format!("{port}{index}"),
                        };
                        if !roles.contains(&(kind.clone(), role.clone())) {
                            out.off_fabric
                                .push(format!("{}.{port}[{index}]", cell.name));
                            continue;
                        }
                        let mut constant = None;
                        let signal = match view.canonical(*bit) {
                            SigBit::Slot(slot) => {
                                let next = out.signals.len();
                                let index = *by_slot.entry(slot).or_insert(next);
                                if index == next {
                                    let (net, netbit) = view.owner(slot);
                                    let name = if m.nets[net].ty.width().unwrap_or(1) == 1 {
                                        m.nets[net].name.as_str().to_owned()
                                    } else {
                                        format!("{}[{netbit}]", m.nets[net].name)
                                    };
                                    out.signals.push(Signal {
                                        name,
                                        driver: None,
                                        sinks: Vec::new(),
                                    });
                                }
                                Some(index)
                            }
                            SigBit::Const(value) => {
                                constant = Some(value);
                                None
                            }
                        };
                        let pin = out.pins.len();
                        out.pins.push(NetPin {
                            instance,
                            port: port.clone(),
                            bit: index,
                            role,
                            output,
                            signal,
                            constant,
                        });
                        pins.push(pin);
                        if let Some(signal) = signal {
                            if output {
                                out.signals[signal].driver = Some(pin);
                            } else {
                                out.signals[signal].sinks.push(pin);
                            }
                        }
                    }
                }
            }
            out.sterilises.push(sterilised_by(device, &primitive, cell));
            out.gate_inverted.push(
                ["IS_G_INVERTED", "IS_CLK_INVERTED", "NEG_CLK"]
                    .iter()
                    .filter_map(|key| cell.params.get(key))
                    .any(|value| match value {
                        crate::ir::AttrValue::Const(c) => c.bit(0) == crate::logic::Bit::One,
                        other => other.as_int().is_some_and(|v| v & 1 == 1),
                    }),
            );
            out.instances.push(Instance {
                cell: id,
                name: cell.name.as_str().to_owned(),
                primitive,
                kind,
                pins,
                pin: cell
                    .attrs
                    .get("pin")
                    .and_then(|v| v.as_str().map(str::to_owned)),
            });
        }
        Ok(out)
    }

    /// How many instances of each site kind, sorted by kind.
    pub fn kind_counts(&self) -> Vec<(String, usize)> {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for inst in &self.instances {
            *counts.entry(inst.kind.clone()).or_default() += 1;
        }
        counts.into_iter().collect()
    }

    /// The signals worth routing, as indices.
    pub fn routable(&self) -> Vec<usize> {
        (0..self.signals.len())
            .filter(|s| self.signals[*s].is_routable())
            .collect()
    }

    /// The signals something reads and nothing drives, one sentence each.
    ///
    /// Such a signal is not [routable](Signal::is_routable), so the router
    /// never looks at it, and `routed N of M signal(s)` counts it in the
    /// M beside every signal nothing reads — which is why it has to be
    /// said separately rather than inferred from that line.
    ///
    /// It is not harmless and it is not visible in the bitstream. An
    /// unrouted interconnect input on an ECP5 reads as a **one** at every
    /// sink and a 7-series one reads as a zero, so the pin takes a value
    /// the netlist never asked for while every structural check
    /// downstream still passes: the routing verifies, every set bit
    /// decodes, and the arcs are exactly the arcs the router chose.
    /// `testdata/fpga/cynthion/bram_echo.v` read `ff` for all 32768 of
    /// its bytes on a part because of twenty of these, and the only
    /// number that differed from a build that worked was the M.
    pub fn driverless(&self) -> Vec<String> {
        let mut out = Vec::new();
        for signal in &self.signals {
            if signal.driver.is_some() || signal.sinks.is_empty() {
                continue;
            }
            // The readers, named the way a person reading Verilog would
            // find them. One is the common case and all of them would be
            // a wall of text, so the rest are counted.
            let mut readers: Vec<String> = signal
                .sinks
                .iter()
                .map(|sink| {
                    let pin = &self.pins[*sink];
                    format!(
                        "{}.{}[{}]",
                        self.instances[pin.instance].name, pin.port, pin.bit
                    )
                })
                .collect();
            readers.sort();
            readers.dedup();
            let how_many = readers.len();
            let first = readers.first().map_or_else(String::new, Clone::clone);
            let rest = match how_many {
                0 | 1 => String::new(),
                2 => " and 1 other pin".to_owned(),
                n => format!(" and {} other pin(s)", n - 1),
            };
            out.push(format!(
                "`{}` is read by {first}{rest} and nothing drives it",
                signal.name
            ));
        }
        out
    }
}

/// The site kind of each cell whose role has sites that are not alike: a
/// `BSCANE2` goes on the site of its `JTAG_CHAIN` and nowhere else, and an
/// `ICAPE2` on the top or the bottom one, which the stream says (`CTL0`'s
/// `ICAP_SELECT`).
///
/// **Measured**, `testdata/fpga/vivado/config/`: chain `n` is always on
/// `BSCAN_X0Y<n-1>`, and a `LOC` elsewhere is refused (`PDRC-2`); a
/// `JTAG_CHAIN` outside 1 to 4 is built as 1, with no error (`bscan_chain0`,
/// `bscan_chain5`); one `ICAPE2` with no `LOC` goes on `ICAP_X0Y1`, and a second
/// on `ICAP_X0Y0`. So the kinds are `bscan1` to `bscan4`, `icap0` and `icap1`,
/// and an architecture names its sites so.
fn config_site_kinds(
    device: &Device,
    m: &crate::ir::Module,
) -> Result<BTreeMap<CellId, String>, PlaceError> {
    let role_of = |primitive: &str| {
        device
            .bels
            .iter()
            .find(|b| b.name == primitive)
            .map(|b| b.role)
    };
    let loc = |cell: &crate::ir::Cell| {
        cell.attrs
            .get("LOC")
            .and_then(|v| v.as_str().map(str::to_ascii_uppercase))
    };
    let mut out = BTreeMap::new();
    let mut icaps: Vec<(CellId, Option<String>)> = Vec::new();
    for (id, cell) in m.cells.iter() {
        let CellKind::Blackbox(primitive) = &cell.kind else {
            continue;
        };
        match role_of(primitive.as_str()) {
            Some(BelRole::Bscan) => {
                let chain = cell
                    .params
                    .get("JTAG_CHAIN")
                    .and_then(crate::ir::AttrValue::as_int)
                    .filter(|c| (1..=4).contains(c))
                    .unwrap_or(1);
                let site = format!("BSCAN_X0Y{}", chain - 1);
                if let Some(asked) = loc(cell)
                    && asked != site
                {
                    return Err(PlaceError::Site {
                        cell: cell.name.as_str().to_owned(),
                        message: format!(
                            "a `BSCANE2` with JTAG_CHAIN {chain} goes on `{site}` and nowhere \
                             else, and this one asks for `{asked}`; Vivado refuses that (PDRC-2)"
                        ),
                    });
                }
                out.insert(id, format!("bscan{chain}"));
            }
            Some(BelRole::Icap) => icaps.push((id, loc(cell))),
            _ => {}
        }
    }
    let mut taken = [false; 2];
    for (id, asked) in &icaps {
        let Some(asked) = asked else { continue };
        let Some(y) = asked
            .strip_prefix("ICAP_X0Y")
            .and_then(|y| y.parse::<usize>().ok())
            .filter(|y| *y < 2)
        else {
            return Err(PlaceError::Site {
                cell: m.cells[*id].name.as_str().to_owned(),
                message: format!(
                    "`{asked}` is not an `ICAPE2` site; they are ICAP_X0Y0 and ICAP_X0Y1"
                ),
            });
        };
        if taken[y] {
            return Err(PlaceError::Site {
                cell: m.cells[*id].name.as_str().to_owned(),
                message: format!("another `ICAPE2` asks for `{asked}` too"),
            });
        }
        taken[y] = true;
        out.insert(*id, format!("icap{y}"));
    }
    for (id, asked) in &icaps {
        if asked.is_some() {
            continue;
        }
        // The top one first, as Vivado's placer chooses.
        let y = usize::from(!taken[1]);
        taken[y] = true;
        out.insert(*id, format!("icap{y}"));
    }
    Ok(out)
}

/// Every `(site kind, pin role)` the architecture offers a wire for.
fn pin_roles(graph: &RoutingGraph) -> std::collections::BTreeSet<(String, String)> {
    let mut out = std::collections::BTreeSet::new();
    for site in &graph.sites {
        for (role, _) in &site.pins {
            out.insert((site.kind.clone(), role.clone()));
        }
    }
    out
}

/// The site kind and the port-to-role map of one primitive.
///
/// Roles are the architecture's names for pins. A device port that is one
/// of several under a role (a LUT's `i=I0,I1,I2,I3`) takes that role plus
/// its position; a block RAM's ports take their physical port's index as
/// a prefix, since both ports call their clock `clk`.
///
/// One role is renamed on the way through: an IO buffer's `oen` — the
/// active-low spelling of its enable, see
/// [`BelKind::enable_port`](super::device::BelKind::enable_port) — becomes
/// `oe`. The two are the same *pin*, differing only in which way round
/// its logic is, and the routing graph knows nothing about logic: every
/// architecture declares the wire under `oe` and a fabric that had to
/// declare it twice would be describing metal that does not differ.
/// Whether the pin is inverted is decided once, where the buffer is built.
fn describe(device: &Device, primitive: &str) -> Option<(String, Vec<(String, String)>)> {
    let mut bases: Vec<(String, String)> = Vec::new();
    let mut kind: Option<String> = None;
    for bel in device.bels.iter().filter(|b| b.name == primitive) {
        kind = Some(bel.site_kind().to_owned());
        for (role, names) in &bel.ports {
            let role = if role == "oen" { "oe" } else { role.as_str() };
            let names: Vec<&str> = names.split(',').collect();
            for (index, name) in names.iter().enumerate() {
                let base = if names.len() == 1 {
                    role.to_owned()
                } else {
                    format!("{role}{index}")
                };
                // A port may reach more than one pin of its site: a
                // `BUFGMUX`'s `S` is both `CE0` and `CE1` of the
                // `BUFGCTRL` it is (`port ce0=S ce1=S`), and each pin is
                // routed to on its own.
                if !bases.iter().any(|(p, b)| p == name && *b == base) {
                    bases.push(((*name).to_owned(), base));
                }
            }
        }
    }
    for bram in device.block_rams.iter().filter(|b| b.name == primitive) {
        kind = Some(bram.site_kind().to_owned());
        for (index, port) in bram.port_map.iter().enumerate() {
            for (role, name) in &port.signals {
                if !bases.iter().any(|(p, _)| p == name) {
                    bases.push((name.clone(), format!("p{index}_{role}")));
                }
            }
        }
    }
    for dsp in device.dsps.iter().filter(|d| d.name == primitive) {
        kind = Some(BelRole::Dsp.keyword().to_owned());
        for (role, name) in &dsp.ports {
            if !bases.iter().any(|(p, _)| p == name) {
                bases.push((name.clone(), role.clone()));
            }
        }
    }
    // A clock generator: its `pll` line names the clock ports by role
    // (`ref`, `out`, `fb`, `fbout`, `lock`), and the pins it ties to a
    // constant (a reset, a power-down) keep their own name, lowercased,
    // so that a fabric which can route one says which wire it is on.
    for pll in device
        .clock_resources
        .plls
        .iter()
        .filter(|p| p.name == primitive)
    {
        // A clock generator whose feedback divider is fractional is an MMCM,
        // not a plain PLL: the fraction is what lets it reach the frequencies
        // a PLL cannot (which is why the solver legitimately picks it), and it
        // has its own site (`mmcm`) with its own register map, so placing it
        // where a PLL goes builds a clock that never runs. The 7 series' MMCM
        // writes its feedback to `CLKFBOUT_MULT_F` where its PLL writes
        // `CLKFBOUT_MULT`; a family with no MMCM site keeps every generator on
        // its PLL site. (CHECKED: a synthesized `MMCME2_BASE` reaches its
        // config arm and its bitstream decodes only with this; see
        // `fpga_xray_freq`.)
        let fractional = pll
            .divider(PllDividerRole::Feedback)
            .is_some_and(|d| d.param.ends_with("_F"));
        let has_mmcm_site = device.bels.iter().any(|b| b.role == BelRole::Mmcm);
        kind = Some(if fractional && has_mmcm_site {
            BelRole::Mmcm.keyword().to_owned()
        } else {
            BelRole::Pll.keyword().to_owned()
        });
        for (role, name) in &pll.ports {
            if !bases.iter().any(|(p, _)| p == name) {
                bases.push((name.clone(), role.clone()));
            }
        }
        for (name, _) in &pll.ties {
            if !bases.iter().any(|(p, _)| p == name) {
                bases.push((name.clone(), name.to_lowercase()));
            }
        }
    }
    kind.map(|kind| (kind, bases))
}

// ---------------------------------------------------------------------------
// The placement itself
// ---------------------------------------------------------------------------

/// Which site every instance sits on.
///
/// Both ways round as `u32`s with `UNPLACED` for none, not as
/// `Option<usize>`: the anneal and its legality checks read `instance_at` for
/// every site a move touches and every site that shares a pin with one, tens
/// of millions of times, and four bytes a site keep the table of a die's
/// sites in a quarter of the cache the sixteen of an `Option<usize>` took.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Placement {
    /// Instance to site index, parallel to [`Netlist::instances`].
    of_instance: Vec<u32>,
    /// Site index to instance, parallel to [`RoutingGraph::sites`].
    of_site: Vec<u32>,
    /// The first time [`Placement::place`] was asked to put an instance on
    /// a site another one held; see [`Clash`].
    clash: Option<Clash>,
}

/// An instance put on a site another instance held: what [`Placement::place`]
/// records rather than panicking, and the placer then reports as
/// [`PlaceError::Clash`].
///
/// Every caller is meant to find its site free first, so this is a fault in
/// the placer and not in the design. It was an assertion, which one build of
/// `regfile_alu` at seed 16 in 1,360 hit and no rerun of it has since
/// (`docs/fpga-placement.md`, "Reproducible builds"): a panic there loses the
/// build's report and says nothing a person can act on. The occupant is taken
/// off the site, so that the two tables stay each other's inverse, and the
/// placer stops at its next check and says which cells and which site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clash {
    /// The instance that was put on the site.
    pub instance: usize,
    /// The site.
    pub site: usize,
    /// The instance that held it, now on no site.
    pub occupant: usize,
}

/// What [`Placement`] files for an instance on no site or a site with no
/// instance. Neither count comes near it: a site and an instance are each
/// numbered below a routing graph's `u32` node ids.
const UNPLACED: u32 = u32::MAX;

/// `index` as [`Placement`] files it.
fn placed_index(index: usize) -> u32 {
    let filed = u32::try_from(index).unwrap_or(UNPLACED);
    assert!(
        filed != UNPLACED,
        "index {index} past what a placement files"
    );
    filed
}

/// What [`Placement`] filed, as an index.
fn filed_index(filed: u32) -> Option<usize> {
    (filed != UNPLACED).then_some(filed as usize)
}

impl Placement {
    /// An empty placement for a netlist and a graph.
    pub fn new(instances: usize, sites: usize) -> Self {
        Placement {
            of_instance: vec![UNPLACED; instances],
            of_site: vec![UNPLACED; sites],
            clash: None,
        }
    }

    /// The site of an instance.
    pub fn site_of(&self, instance: usize) -> Option<usize> {
        self.of_instance
            .get(instance)
            .copied()
            .and_then(filed_index)
    }

    /// The instance on a site.
    pub fn instance_at(&self, site: usize) -> Option<usize> {
        self.of_site.get(site).copied().and_then(filed_index)
    }

    /// Puts `instance` on `site`, taking it off whatever it was on.
    ///
    /// The site should be free. One that holds another instance is a fault
    /// in the caller, which this does not panic over: the instance that
    /// held it is taken off, and the first such [`Clash`] is kept for
    /// [`Placement::clash`], which the placer checks and reports as
    /// [`PlaceError::Clash`]. Putting an instance on the site it is on
    /// changes nothing.
    pub fn place(&mut self, instance: usize, site: usize) {
        if let Some(occupant) = filed_index(self.of_site[site])
            && occupant != instance
        {
            self.clash.get_or_insert(Clash {
                instance,
                site,
                occupant,
            });
            self.of_instance[occupant] = UNPLACED;
            self.of_site[site] = UNPLACED;
        }
        if let Some(old) = filed_index(self.of_instance[instance]) {
            self.of_site[old] = UNPLACED;
        }
        self.of_instance[instance] = placed_index(site);
        self.of_site[site] = placed_index(instance);
    }

    /// Takes `instance` off whatever site it is on.
    pub fn unplace(&mut self, instance: usize) {
        let was = std::mem::replace(&mut self.of_instance[instance], UNPLACED);
        if let Some(site) = filed_index(was) {
            self.of_site[site] = UNPLACED;
        }
    }

    /// The first instance put on a site another one held, if any: see
    /// [`Clash`].
    pub fn clash(&self) -> Option<Clash> {
        self.clash
    }

    /// How many instances are placed.
    pub fn placed(&self) -> usize {
        self.of_instance.iter().filter(|s| **s != UNPLACED).count()
    }

    /// The placement as `instance site` lines, sorted by instance name.
    pub fn to_text(&self, netlist: &Netlist, graph: &RoutingGraph) -> String {
        let mut lines: Vec<String> = Vec::new();
        for (index, instance) in netlist.instances.iter().enumerate() {
            let site = match self.site_of(index) {
                Some(site) => graph.sites[site].name.clone(),
                None => "(unplaced)".to_owned(),
            };
            lines.push(format!("{} {site}\n", instance.name));
        }
        lines.sort();
        lines.concat()
    }
}

/// How much work a placement cost, counted rather than timed.
///
/// A wall-clock number means nothing on another machine and cannot be
/// asserted on; these can be. They are what the annealer actually does,
/// so a change that makes a move cheaper shows up here as a smaller
/// number per move and a change that makes the *schedule* shorter shows
/// up as fewer moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlaceWork {
    /// Candidate moves offered to the legality check.
    pub legality_tests: u64,
    /// Shared-pin entries and control-pool slots those checks looked at.
    /// This is the one that was three figures per move before the pools
    /// were visited once each instead of once per pool.
    pub legality_steps: u64,
    /// Pin positions the wirelength cost read. One net of a thousand
    /// sinks read from scratch on every move is what made a big design
    /// grow faster than its move count.
    pub cost_pins: u64,
    /// Times the best placement so far was recorded.
    pub snapshots: u64,
    /// Wires the reachability sweeps took off their queue, which is what
    /// `confine_to_reachable` costs. It is paid once, before
    /// legalisation, and no move pays any of it: a move's share of this
    /// check is one binary search in a list of at most a few dozen sites.
    pub reach_steps: u64,
}

thread_local! {
    /// [`PlaceWork`] for the placement running on this thread, read into
    /// [`PlacementReport::work`] when [`place`] returns.
    ///
    /// A thread-local rather than an argument: the cost function and the
    /// legality check are called from closures several layers inside the
    /// legaliser, and threading a counter through all of them would bury
    /// the code it is there to measure. Nothing reads it but [`place`],
    /// which zeroes it on the way in.
    static WORK: Cell<PlaceWork> = const { Cell::new(PlaceWork {
        legality_tests: 0,
        legality_steps: 0,
        cost_pins: 0,
        snapshots: 0,
        reach_steps: 0,
    }) };
}

/// Adds to one counter of [`WORK`].
fn count(what: fn(&mut PlaceWork) -> &mut u64, by: u64) {
    WORK.with(|cell| {
        let mut work = cell.get();
        *what(&mut work) += by;
        cell.set(work);
    });
}

/// Knobs for [`place`].
#[derive(Clone, Debug)]
pub struct PlaceOptions {
    /// The seed every random choice comes from.
    pub seed: u64,
    /// How many conjugate-gradient iterations the analytic pass runs.
    pub analytic_iterations: u32,
    /// Run the annealing pass. Turning it off leaves the legalised
    /// analytic placement, which is useful for comparing the two.
    pub anneal: bool,
    /// A fixed geometric cooling factor in `(0, 1)`, instead of the
    /// adaptive one.
    ///
    /// `None`, the default, is VPR's acceptance-rate schedule: the step is
    /// chosen per temperature from `cooling_factor`. This is here so the
    /// two can be compared on one design without recompiling, and because
    /// a test that pins what the fixed schedule did needs to ask for it.
    pub cooling: Option<f64>,
    /// How the start temperature is chosen.
    ///
    /// `None` is the paper's rule, `20 x` the standard deviation of the
    /// cost change over a random move sequence, which is picked so that
    /// "initially virtually any move is accepted at the start of the
    /// anneal". That is right when the anneal starts from a *random*
    /// placement, which is what VPR does and what this placer does not:
    /// there is an analytic solve and a legalisation in front of it, and
    /// a temperature hot enough to accept anything throws their answer
    /// away. Measured on `clock_blink.v`, it does exactly that — the
    /// first temperature takes a wirelength of 240 to 5793, and a
    /// hundred and twenty temperatures later the walk is at 353 and has
    /// still never been back under where it started.
    ///
    /// `Some(rate)`, the default, instead solves for the temperature at
    /// which `rate` of the sampled moves would be accepted, so the walk
    /// begins where the schedule is trying to hold it rather than far
    /// above it. See `start_temperature`.
    pub start_acceptance: Option<f64>,
    /// The move window the anneal starts with, in tiles, or `None` for
    /// the whole die.
    ///
    /// `None` is the paper's rule — "initially, `D_limit` is set to the
    /// entire chip" — and it is right for the same reason the hot start
    /// is: VPR anneals a *random* placement, which has nothing worth
    /// keeping and everything worth mixing. Here an analytic solve and a
    /// legaliser have already put every cell roughly where it belongs,
    /// and a die-wide move at any temperature warm enough to accept one
    /// undoes that.
    ///
    /// **It is a floor, not the start.** The window starts at least as
    /// wide as legalisation moved a cell on average
    /// ([`PlacementReport::displacement`]), because a cell the legaliser
    /// sent ten tiles from where it belongs cannot come back one tile at a
    /// time. The limiter was meant to widen a window that is too narrow
    /// and in practice does not: on the ChipWhisperer-Husky — 95 % of its
    /// lookup tables used, 98 pins fixed, the solve's cells piled at the
    /// middle and the legaliser spreading them outward — the window was
    /// one tile at the first temperature and one at the last, and the
    /// anneal took the wirelength from 4,176,953 to 3,948,882. Started at
    /// sixteen tiles it reached 1,752,306, at forty-eight 1,639,339, and at
    /// the whole die 1,710,199. A design the solve placed well is legalised
    /// a tile or less away and starts where it always did.
    ///
    /// With [`PlaceOptions::block_window`], the wirelength stage's window
    /// is also at least as wide as legalisation moved the block RAMs and
    /// multipliers on average.
    pub start_window: Option<u32>,
    /// The acceptance rate the move window aims to hold, 0.44 by default.
    ///
    /// Not a cooling parameter: it is the setpoint of the range limiter,
    /// which widens the window when more than this fraction of moves is
    /// accepted and narrows it when less is. See [`PlaceOptions::range_limit`].
    pub target_acceptance: f64,
    /// Shrink the move window with the acceptance rate.
    ///
    /// With this off, a move may send a cell to any site of its kind on
    /// the die, which is what this placer did before and is why its
    /// annealer could not improve on legalisation at all: at a
    /// temperature low enough to be selective, a die-wide move is always
    /// a large uphill one and is always rejected, so the walk spends its
    /// whole budget being refused.
    pub range_limit: bool,
    /// Consecutive temperature steps that fail to improve the best
    /// placement, once the acceptance rate has fallen into the quench
    /// band (`QUENCHED`, 0.15), after which the anneal stops. Zero never
    /// stops for this reason.
    ///
    /// This is the exit criterion the fixed schedule did not have. VPR's
    /// own — stop when the temperature is below `0.005 * cost / nets` —
    /// is still there and still fires first on most designs; this one
    /// catches a walk that has converged while the temperature is still
    /// nominally warm.
    pub stall_limit: u32,
    /// Stop once the best cost has fallen by less than
    /// [`PlaceOptions::flat_fraction`] of itself over this many steps, and
    /// the step ended within that fraction of the best. Zero never stops
    /// for this reason.
    ///
    /// The second half is what keeps a hot anneal going. It walks uphill
    /// from a good start, and its best does not move until it has cooled
    /// past where it began: on the best alone, Basys 3 `blink` stopped at
    /// its eleventh step with a wirelength of 1,136, where the whole
    /// schedule reaches 276 (2026-10-30), and
    /// `place_effort_changes_a_seven_series_placement` found every effort
    /// building one bitstream. Nor is the step's own cost enough by
    /// itself: hot, it rose from 1,216 to 1,388 over ten steps, which is
    /// no fall at all. A walk that ends its steps on its best has stopped
    /// wandering.
    ///
    /// The acceptance rate says nothing about this on a die where many
    /// moves change nothing: on the Husky Plus most accepted moves in the
    /// wirelength anneal's last ninety steps were such, the rate held at
    /// 43 %, neither [`PlaceOptions::stall_limit`] nor VPR's temperature
    /// criterion fired, and the anneal ran to
    /// [`PlaceOptions::max_temperatures`] — a third of the placement's
    /// moves for 0.5 % of its wirelength.
    pub flat_steps: u32,
    /// See [`PlaceOptions::flat_steps`].
    pub flat_fraction: f64,
    /// Upper bound on temperature steps, so a pathological design stops.
    pub max_temperatures: u32,
    /// Moves tried per temperature, or `None` for
    /// [`PlaceOptions::move_effort`] `* n^(4/3)`.
    pub moves_per_temperature: Option<usize>,
    /// What multiplies `n^(4/3)` to get the moves tried per temperature,
    /// when [`PlaceOptions::moves_per_temperature`] does not say.
    ///
    /// **This is the knob that decides how long a placement takes.** The
    /// schedule is VPR's, and its `inner_num` is exactly this number; 10 is
    /// the high-quality setting and 1 is VPR's own default. On a design of
    /// 4300 cells, 10 is 70.7 million moves and 135 seconds, which is most
    /// of what a bitstream costs. A caller iterating on hardware can trade
    /// that: see `docs/fpga-trellis.md` for what the wirelength does when it
    /// is lowered, measured rather than guessed.
    ///
    /// Zero is treated as one, and the result is clamped to at least 20
    /// moves and at most a million, so a tiny design still gets a walk and
    /// a huge one does not get an unbounded one.
    pub move_effort: usize,
    /// What makes the placement timing-driven, or `None` for one that
    /// minimises wirelength alone; see [`PlaceTiming`].
    pub timing: Option<PlaceTiming>,
    /// The nodes of a fabric's dedicated roads into its global buffers, by
    /// node id, or empty for none: a global buffer (`gb`) whose input a
    /// package pin's buffer drives is confined to the buffer sites that
    /// pad reaches over these alone. See `confine_to_roads`.
    pub clock_roads: Vec<bool>,
    /// The clock region of each tile, indexed `y * width + x` of the
    /// routing graph, or empty for a fabric with no budget of clock lines;
    /// a tile no region's lines reach is [`NO_CLOCK_REGION`]. See
    /// [`PlaceOptions::clock_region_lines`].
    pub clock_regions: Vec<u16>,
    /// How many clocks one clock region's lines carry. Every signal a
    /// global buffer or a clock manager drives that a cell in a region
    /// reads — on a clock pin, or as data through the leaves — takes one
    /// of them, and the anneal
    /// charges [`CLOCK_LINE_COST`] for each a region is asked for past
    /// this. A 7-series region has twelve (`HCLK_CK_BUFHCLK0` to `11`).
    pub clock_region_lines: u32,
    /// Each regional clock buffer's site, by the clock region it serves
    /// ([`clock_regions`](PlaceOptions::clock_regions)' numbers): empty for a
    /// family without them. See `confine_regional_clocks`.
    pub regional_sites: BTreeMap<usize, u16>,
    /// Packs a distributed RAM's registered outputs into its slice, as Vivado
    /// does: a flip-flop that reads a RAM's output and nothing else of its
    /// slice disagrees with joins the RAM's group on the flip-flop site that
    /// output reaches inside the tile (`registered_tables`). Off by default,
    /// and off under `--memories legacy`, whose one `RAM64X1D` shape writes on
    /// its own `WE` pin and was placed without it on a board.
    pub memory_packing: bool,
    /// The ways through a bel no cell needs into a pin beside it, which a
    /// placement may count on as wires into its tile; empty for none, which is
    /// every family but the 7 series' and that one under `--route-throughs off`.
    /// See [`RouteThroughs`].
    pub route_throughs: RouteThroughs,
    /// Whether one move in `DIRECTED_EVERY` is drawn toward the cells a
    /// cell connects to rather than around where it is (`median_region`).
    /// Off by default; the 7-series flow turns it on with its fitted delay
    /// model, and the Husky's measured builds, made without it, keep the
    /// legacy one.
    pub median_moves: bool,
    /// Whether a timing-driven placement ends on the round whose estimate
    /// ranks first under [`prefer_timing`] ([`TimingRound`],
    /// [`PlacementReport::kept_round`]). Off by default.
    ///
    /// A round anneals from where the last left the cells, with weights
    /// from the last's estimate, and nothing says it ends better than it
    /// began: `h264_dpb`'s third round took its estimate from 9.43 ns to
    /// 11.24, and the whole H.264 decoder's from 24.44 to 25.27 with its
    /// wirelength up by three tenths (2026-12-02).
    pub best_round: bool,
    /// Extra timing rounds that concentrate on the most critical
    /// connections. Each retains half the previous round's extra pull.
    /// Zero by default. Combine with [`PlaceOptions::best_round`] to
    /// keep earlier placements eligible.
    pub focus_rounds: u32,
    /// What [`refine_bels`], the pass after a route that gives the cells on
    /// late paths other bels of their tiles, times a connection inside a tile
    /// by; `None` for no such pass, and then [`place_keeping_rules`] keeps no
    /// [`BelRules`]. The 7-series flow gives it with its fitted delay model.
    pub bel_delays: Option<BelDelays>,
    /// Place every design by `global_place` (SimPL's rounds of solving and
    /// spreading), not only one dense enough that `dense_kinds` names a
    /// kind; a sparse kind is then spread over the box around the first
    /// solve that holds it at 0.6, not over every site of the fabric
    /// (`near_the_solve`). Off by default, and on in the 7-series flow.
    pub global_always: bool,
    /// What improves the legalised placement, and each timing round's.
    pub refine: Refine,
    /// The window, in tiles each way, the descent offers a cell: around
    /// where it is and around where its signals' boxes put it. 6 by default.
    pub reach: u32,
    /// How many placements to make from the legalised one, each refined
    /// its own way, keeping the one whose last timing estimate is the
    /// earliest (or, untimed, whose wirelength is the least). 1 by default;
    /// 0 is taken as 1.
    ///
    /// Walk `k` anneals with seed [`PlaceOptions::seed`]` + k`, or under
    /// [`Refine::Sweep`] offsets every sequence it draws from by `k` times a
    /// constant (`Ordered`), so a sweep of several walks still reads no
    /// seed.
    pub walks: u32,
    /// Whether, in the wirelength stage, a macro may move onto sites single
    /// cells hold, those cells moving onto the sites it leaves, as a single
    /// cell swaps with the one in its way (`displaced`); without it a macro
    /// moves only to sites that are all free. The anneal and the descent
    /// both make such moves; the timing rounds do not. Off by default, and
    /// on under the 7-series flow's default refinement.
    ///
    /// A carry chain or a table and the flip-flop it feeds is wanted where
    /// single cells usually are, and with only free sites to go to it is
    /// left where legalisation put it more often than its own cost would
    /// say. Measured over three walks of each of sixteen designs, the
    /// wirelength stage displacing routed 0.6 % earlier on average than it
    /// not (and 0.5 % earlier than two walks without, in about half their
    /// placement time); the timing rounds displacing too routed 0.3 % later
    /// than that and took a quarter longer. See `docs/fpga-placement.md`, "A
    /// macro that displaces".
    pub displace: bool,
    /// Whether [`Refine::Sweep`] and [`Refine::Both`] make
    /// [`Refine::Wander`]'s threshold passes between their anneal and their
    /// descent (`WANDER_THRESHOLDS`). On by default, as the 7-series flow has
    /// them; off under the ECP5's and the iCE40's default refinement.
    /// [`Refine::Wander`] makes them whatever this says, since they are what
    /// it is.
    ///
    /// A threshold pass takes a cell's first move under the threshold,
    /// uphill or not, and nothing keeps the placement it started from. After
    /// an anneal on an ECP5 or an iCE40 the passes and the descent ended
    /// longer than they found it on every one of fourteen ECP5 and iCE40
    /// designs where it was checked; over sixteen ECP5 and thirteen iCE40
    /// designs, the sweep with them placed 11 % longer on both than the
    /// seeded anneal's mean, and without them 4 % longer and 3 % shorter
    /// (placed locally, as the anneal was). See
    /// `docs/fpga-placement.md`, "The other fabrics".
    ///
    /// On the 7 series they end worse than they began too, on eleven of its
    /// sixteen designs, but the descent after them ends 1.7 % shorter than
    /// the descent without them, and the routes were 0.4 % earlier, one build
    /// each; putting their start back when they end worse was later still.
    /// So the 7 series keeps them. See `docs/fpga-placement.md`, "The
    /// threshold passes on the 7 series".
    pub wander: bool,
    /// Whether the wirelength stage's anneal starts with a move window at
    /// least as wide as legalisation moved the block RAMs and multipliers on
    /// average ([`PlacementReport::block_displacement`]), as well as all the
    /// cells ([`PlaceOptions::start_window`]). Off by default; on under the
    /// ECP5's placement (`trellis::place_options`).
    ///
    /// There are few of them and few sites for them, so a solve that put
    /// them beside the pins they read is legalised tens of tiles from it,
    /// and the average over every cell does not show it: on the ECP5's
    /// `block_ram_18bit_pair` the two blocks moved about 25 tiles to the
    /// die's two rows of block RAM, the average over all 75 cells was 1.1,
    /// and an anneal started in a window of 2 stopped after six temperatures
    /// at a wirelength of 1,251, where one started at 25 ran 111 and reached
    /// 876. Over the seventeen ECP5 designs it changed only the four whose
    /// block RAMs legalisation moved, none for the worse: 0.6 % fewer routed
    /// wires and 2.2 % shorter on the geometric mean. On six 7-series
    /// designs with block RAMs or multipliers it routed 0.9 % earlier, but
    /// 7 % longer and with 2.7 % more wires, `rv32_mcu` 7 % later, in a fifth
    /// more placement time: not a gain there by one build each, so the 7
    /// series does not ask for it. See `docs/fpga-placement.md`, "A block
    /// RAM's window".
    pub block_window: bool,
    /// What the placement's estimate of each domain's longest path
    /// ([`TimingRound::longest_ps`]) takes a connection's delay to be, in
    /// place of [`PlaceTiming::wire`]'s line; `None` for that line. It is what
    /// the report says, what [`PlaceOptions::walks`] and
    /// [`PlaceOptions::best_round`] choose by; the rounds' criticalities, and
    /// so the placement, are the line's still, and [`estimated_wire`], which
    /// the router starts from, is the line.
    ///
    /// Weighed by the curve too, the rounds placed the sixteen designs of
    /// `docs/fpga-placement.md` no earlier over three walks (0.9943 of the
    /// line's routed paths against 0.9939) in a sixth more time.
    pub wire_curve: Option<WireCurve>,
    /// The timing rounds' [`PlaceOptions::move_effort`], or `None` for the
    /// wirelength stage's. The rounds are most of a placement's time, and
    /// each anneals in a narrow window from a placement already near where
    /// it will end.
    pub round_effort: Option<usize>,
}

/// A connection's delay by its tile distance `t`, bent where a routed
/// connection's is: `base + near * min(t, knee) + far * max(t - knee, 0)`, and
/// `wide * t` more on a signal of more than [`WIDE_FANOUT`] sinks
/// ([`PlaceOptions::wire_curve`]). In nanoseconds.
///
/// A straight line through every connection's routed delay is what
/// [`PlaceTiming::wire`] is, and it is the mean connection's: a long
/// connection a timing-driven router takes on the fabric's long wires is
/// much faster than the line says. A placement's estimate made by the line
/// is dominated by the paths with the most long connections, which are not
/// the paths the route makes late.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WireCurve {
    /// The delay of a connection inside one tile.
    pub base: f64,
    /// What each tile adds up to [`WireCurve::knee`].
    pub near: f64,
    /// Where the curve bends, in tiles.
    pub knee: u32,
    /// What each tile past the knee adds.
    pub far: f64,
    /// What each tile adds on a wide signal, over the rest.
    pub wide: f64,
}

impl WireCurve {
    /// The delay of a connection `tiles` long, on a wide signal or not.
    #[must_use]
    pub fn delay(&self, tiles: u32, wide: bool) -> f64 {
        let near = f64::from(tiles.min(self.knee));
        let far = f64::from(tiles.saturating_sub(self.knee));
        let mut d = self.base + self.near * near + self.far * far;
        if wide {
            d += self.wide * f64::from(tiles);
        }
        d
    }
}

/// What improves a legalised placement: [`PlaceOptions::refine`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Refine {
    /// The seeded anneal, as always.
    #[default]
    Anneal,
    /// The deterministic descent (`descend`), which no seed touches.
    Descend,
    /// The anneal, then [`Refine::Wander`]'s passes from where it ended:
    /// the seed still chooses the placement, but over a narrower spread.
    /// The 7-series flow's default until [`Refine::Sweep`].
    Both,
    /// The descent, after passes that take a cell's first move under a
    /// falling threshold (`WANDER_THRESHOLDS`) in the wirelength stage:
    /// threshold accepting, in a fixed order, and no seed either.
    Wander,
    /// The anneal's schedule with its choices made in a fixed order
    /// (`Ordered`), then [`Refine::Wander`]'s passes: no seed anywhere.
    /// The 7-series flow's default, with two [`PlaceOptions::walks`].
    Sweep,
}

/// A way through a bel into a pin beside it, which Vivado calls a
/// route-through: on a 7-series slice, a lookup table passing one of its
/// inputs on to the flip-flop of its lane.
///
/// `node` is the way's own wire, between the bel's input and the pin it
/// reaches. It is a wire like the bypass input beside it, which any one signal
/// may take, but only while the bel it goes through is free: a cell on `site`
/// shuts it, as does one on any site that excludes `site`, unless `beside` and
/// the cell leaves the way room ([`RouteThroughs::room`]). The placer counts it
/// so; the router is told after placement which of them a placement needs
/// ([`route_throughs_needed`]), and the rest are closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteThrough {
    /// The way's wire.
    pub node: NodeId,
    /// The site it goes through.
    pub site: usize,
    /// Whether a cell on that site that leaves room may share it.
    pub beside: bool,
}

/// Every [`RouteThrough`] of a fabric, and which cells leave one room.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteThroughs {
    /// The ways, in node order.
    pub nodes: Vec<RouteThrough>,
    /// Per instance of the netlist, whether a cell of it on a site leaves a
    /// `beside` way through that site open; empty for none. On a 7-series
    /// slice, a lookup table of four inputs or fewer that does not read `A6`
    /// leaves its lower half to pass a fifth input on to the flip-flop
    /// (`<L>FFMUX.O5`), as Vivado has it.
    pub room: Vec<bool>,
}

/// [`PlaceOptions::clock_regions`] for a tile in none.
pub const NO_CLOCK_REGION: u16 = u16::MAX;

/// What the anneal charges for each clock a region is asked to carry past
/// [`PlaceOptions::clock_region_lines`]: more than any wirelength a move
/// can save, so that no placement keeps one it can move away. The router
/// cannot finish a region asked for more clocks than it has lines, and it
/// spends its hundred passes finding that out.
pub const CLOCK_LINE_COST: u64 = 1 << 24;

impl Default for PlaceOptions {
    fn default() -> Self {
        PlaceOptions {
            seed: 0x5EED_1CE4_0000_0001,
            analytic_iterations: 200,
            anneal: true,
            cooling: None,
            start_acceptance: Some(0.44),
            start_window: Some(1),
            target_acceptance: 0.44,
            range_limit: true,
            stall_limit: 4,
            flat_steps: 0,
            flat_fraction: 0.0,
            max_temperatures: 120,
            moves_per_temperature: None,
            move_effort: 10,
            timing: None,
            clock_roads: Vec::new(),
            clock_regions: Vec::new(),
            clock_region_lines: 0,
            regional_sites: BTreeMap::new(),
            memory_packing: false,
            route_throughs: RouteThroughs::default(),
            median_moves: false,
            best_round: false,
            focus_rounds: 0,
            bel_delays: None,
            global_always: false,
            refine: Refine::Anneal,
            reach: 6,
            walks: 1,
            displace: false,
            wander: true,
            block_window: false,
            wire_curve: None,
            round_effort: None,
        }
    }
}

impl PlaceOptions {
    /// The defaults with a placement no seed chooses, as the ECP5, iCE40 and
    /// Gowin flows make it: every design placed globally
    /// ([`PlaceOptions::global_always`]), then the anneal's schedule with its
    /// choices made in a fixed order ([`Refine::Sweep`]) and the descent,
    /// without the threshold passes between them ([`PlaceOptions::wander`]).
    /// [`PlaceOptions::seed`] changes nothing it places.
    ///
    /// Measured against the seeded anneal over the designs each flow's tests
    /// build, five seeds each (`docs/fpga-placement.md`, "The other
    /// fabrics"): on seventeen ECP5 designs 0.7 % fewer routed wires and
    /// 0.9 % shorter, in four fifths of the placement time; on thirteen iCE40
    /// designs a 4 % earlier critical path, 2 % fewer wires and 6 % shorter,
    /// in two thirds of the time. The 7-series flow makes its own
    /// (`xray::PLACE_REFINE`), with the threshold passes.
    #[must_use]
    pub fn seedless() -> Self {
        PlaceOptions {
            global_always: true,
            refine: Refine::Sweep,
            wander: false,
            ..PlaceOptions::default()
        }
    }
}

/// One temperature step of the annealing schedule, as it ran.
///
/// Nothing here is a wall-clock number: a step is described by the work
/// it did and by the two quantities the schedule steers on, so a test
/// may assert on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TemperatureStep {
    /// Moves proposed at this temperature. A proposal whose window held
    /// no site of the right kind is not one.
    pub tried: u64,
    /// How many of those the cost test passed, legal or not. `passed /
    /// tried` is the `R_accept` the range limiter and the cooling factor
    /// both read. It is not `accepted / tried`, which reads a full die as a
    /// walk gone cold: `docs/fpga-xray.md` measures that.
    pub passed: u64,
    /// How many moves were made.
    pub accepted: u64,
    /// The half-side of the move window, in tiles, during this step.
    pub range_limit: u32,
    /// The whole placement's half-perimeter wirelength when the step
    /// ended, recounted rather than accumulated.
    pub cost: u64,
}

impl TemperatureStep {
    /// `R_accept`: what share of the moves tried passed the cost test.
    fn rate(&self) -> f64 {
        if self.tried == 0 {
            0.0
        } else {
            self.passed as f64 / self.tried as f64
        }
    }
}

/// Why the annealer stopped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnnealStop {
    /// It did not run: no movable cell, or
    /// [`PlaceOptions::anneal`] was off.
    #[default]
    NotRun,
    /// The temperature fell below `0.005 * cost / nets`, VPR's criterion:
    /// below that, an uphill move is unlikely to be accepted at all.
    Cold,
    /// [`PlaceOptions::stall_limit`] steps in a row improved nothing
    /// while the acceptance rate was in the quench band.
    Stalled,
    /// [`PlaceOptions::max_temperatures`] steps ran. This is the
    /// backstop, not an outcome to be pleased about.
    Exhausted,
    /// The best cost fell by less than [`PlaceOptions::flat_fraction`] over
    /// [`PlaceOptions::flat_steps`] steps, and the walk was at it.
    Flat,
}

impl AnnealStop {
    /// The reason, as a clause that follows "stopped because".
    fn clause(self) -> &'static str {
        match self {
            AnnealStop::NotRun => "it did not run",
            AnnealStop::Cold => "the temperature fell below 0.005 of the cost per net",
            AnnealStop::Stalled => "the best placement stopped improving",
            AnnealStop::Exhausted => "it ran out of temperature steps",
            AnnealStop::Flat => "the best placement had stopped improving by much",
        }
    }
}

/// What [`place`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlacementReport {
    /// How many instances of each site kind, and how many sites the part
    /// has, sorted by kind.
    pub usage: Vec<(String, usize, usize)>,
    /// Half-perimeter wirelength after legalising the analytic pass.
    pub hpwl_before: u64,
    /// Half-perimeter wirelength after annealing.
    pub hpwl_after: u64,
    /// The site kinds `global_place` spread before legalisation, as
    /// `(kind, cells)`.
    pub spread: Vec<(String, usize)>,
    /// How far legalisation moved the cells that were free to move from
    /// where the analytic solve put them, as `(tiles in all, cells)`. The
    /// anneal starts with a move window at least as wide as the average;
    /// see [`PlaceOptions::start_window`].
    pub displacement: (u64, u64),
    /// Of [`PlacementReport::displacement`], the block RAMs' and the
    /// multipliers' alone. With [`PlaceOptions::block_window`] the
    /// wirelength stage's anneal starts with a move window at least as wide
    /// as their average too.
    pub block_displacement: (u64, u64),
    /// Instances held at a package pin.
    pub fixed: usize,
    /// Instances confined to a region, including the ones
    /// `keep_hierarchy` confined.
    pub confined: usize,
    /// Relative-placement macros, and how many instances are in them.
    /// Groups held together by dedicated wiring are counted here too.
    pub macros: (usize, usize),
    /// Of those, the groups held together by dedicated wiring rather than
    /// by a constraint; see `build_clusters`.
    pub dedicated: usize,
    /// Temperature steps the annealer ran.
    pub temperatures: u32,
    /// Moves tried and moves accepted.
    pub moves: (u64, u64),
    /// One entry per temperature step, in order.
    ///
    /// This is the schedule as it actually ran rather than as it was
    /// configured, which is the only way to see whether the acceptance
    /// rate went where the range limiter was trying to put it.
    pub schedule: Vec<TemperatureStep>,
    /// Why the annealer stopped.
    pub stop: AnnealStop,
    /// Pins the architecture gives no wire, which are not routed.
    pub off_fabric: usize,
    /// One entry per cell whose site set reachability narrowed, as
    /// `(the cell, sites left, sites of its kind)`, sorted by name.
    ///
    /// Empty for every design on a family whose bels have no global pin,
    /// and empty for a design whose clock buffers can go anywhere. A
    /// non-empty entry is the placer saying which cells it may not place
    /// by distance alone; see `confine_to_reachable`.
    pub reach: Vec<(String, usize, usize)>,
    /// Cells held near their pads to keep an input within its budget that
    /// found none of those sites free and were seated on the nearest legal
    /// site instead, by name. Each is an input path likely to be late.
    pub outside_budget: Vec<String>,
    /// What the pass cost, in work rather than in seconds.
    pub work: PlaceWork,
    /// What each round of a timing-driven placement estimated, the
    /// wirelength placement's first: empty when [`PlaceOptions::timing`] is
    /// `None`.
    pub timing: Vec<TimingRound>,
    /// With [`PlaceOptions::best_round`], which of
    /// [`PlacementReport::timing`]'s estimates the placement kept is the one
    /// of, when that is not the last.
    pub kept_round: Option<usize>,
    /// With [`PlaceOptions::walks`] past one, which walk the placement is
    /// (from 0) and how many there were.
    pub kept_walk: Option<(u32, u32)>,
    /// The placement's clock regions, when [`PlaceOptions::clock_regions`]
    /// gives them: the most clocks one region is asked to carry, and how
    /// many regions are asked for more than they have lines.
    pub clock_regions: Option<(u32, usize)>,
    /// The clocks of the region asked for the most, when that is past its
    /// lines: each clock's name and how many of the region's cells read
    /// it, fewest first.
    pub busiest_region: Vec<(String, u32)>,
    /// Cells the pass after the anneal moved to take a clock out of a
    /// region asked for more than its lines.
    pub clock_moves: usize,
    /// Per netlist pin, whether it is the sink of a connection one of the
    /// groups dedicated wiring holds together makes on that wiring:
    /// [`PlaceTiming::local`], for a timing that was not placed with.
    pub local: Vec<bool>,
    /// What [`route_throughs_needed`] answers for the placement returned,
    /// worked out from the rules the placer already holds rather than from
    /// a second reading of the whole die's sites.
    pub route_throughs_needed: Vec<NodeId>,
}

/// One round of [`PlaceOptions::timing`]: the estimate the placement it
/// started from gave.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimingRound {
    /// Per domain of [`PlaceTiming::periods`], the longest estimated path,
    /// in picoseconds.
    pub longest_ps: Vec<u64>,
    /// How many signals had a connection over half critical.
    pub critical: usize,
    /// The half-perimeter wirelength.
    pub hpwl: u64,
}

impl PlacementReport {
    /// [`PlacementReport::displacement`] as an average, in tiles.
    pub fn mean_displacement(&self) -> f64 {
        let (total, cells) = self.displacement;
        if cells == 0 {
            0.0
        } else {
            total as f64 / cells as f64
        }
    }

    /// [`PlacementReport::block_displacement`] as an average, in tiles: 0
    /// for a design with no block RAM or multiplier free to move.
    pub fn mean_block_displacement(&self) -> f64 {
        let (total, cells) = self.block_displacement;
        if cells == 0 {
            0.0
        } else {
            total as f64 / cells as f64
        }
    }

    /// The report as plain text.
    pub fn to_text(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::from("placement:\n");
        for (kind, used, available) in &self.usage {
            let _ = writeln!(out, "  {used} of {available} {kind} sites");
        }
        let _ = writeln!(
            out,
            "  wirelength: {} before annealing, {} after",
            self.hpwl_before, self.hpwl_after
        );
        for (kind, cells) in &self.spread {
            let _ = writeln!(out, "  spread {cells} {kind} cell(s) before legalising");
        }
        let _ = writeln!(
            out,
            "  legalisation moved a cell {:.1} tile(s) on average",
            self.mean_displacement()
        );
        if let Some((most, over)) = self.clock_regions {
            let _ = writeln!(
                out,
                "  clock regions: at most {most} clock(s) asked of one, {over} region(s) past their lines"
            );
        }
        if self.fixed > 0 || self.confined > 0 || self.macros.0 > 0 {
            let _ = writeln!(
                out,
                "  constrained: {} at a package pin, {} in a region, {} macro(s) over {} cell(s)",
                self.fixed, self.confined, self.macros.0, self.macros.1
            );
        }
        if self.dedicated > 0 {
            let _ = writeln!(
                out,
                "  dedicated wiring: {} of those macro(s) nobody asked for",
                self.dedicated
            );
        }
        let _ = writeln!(
            out,
            "  annealing: {} temperature(s), {} move(s), {} accepted",
            self.temperatures, self.moves.0, self.moves.1
        );
        if let Some((walk, walks)) = self.kept_walk {
            let _ = writeln!(
                out,
                "  walks: {walks}, the placement kept walk {walk}'s, its estimate the earliest"
            );
        }
        if let (Some(first), Some(last)) = (self.schedule.first(), self.schedule.last()) {
            let _ = writeln!(
                out,
                "  schedule: acceptance {} then {}, window {} then {} tile(s), stopped because {}",
                percent(first.passed, first.tried),
                percent(last.passed, last.tried),
                first.range_limit,
                last.range_limit,
                self.stop.clause(),
            );
        }
        let _ = writeln!(
            out,
            "  work: {} legality test(s) over {} step(s), {} cost pin read(s), {} snapshot(s)",
            self.work.legality_tests,
            self.work.legality_steps,
            self.work.cost_pins,
            self.work.snapshots
        );
        if !self.reach.is_empty() {
            let _ = writeln!(
                out,
                "  reachable sites: {}",
                self.reach
                    .iter()
                    .map(|(cell, left, all)| format!("{cell} {left} of {all}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        if !self.outside_budget.is_empty() {
            let _ = writeln!(
                out,
                "  held near their pads for time and seated farther: {}",
                self.outside_budget.join(", ")
            );
        }
        if self.work.reach_steps > 0 {
            let _ = writeln!(
                out,
                "  reachability: {} wire(s) swept",
                self.work.reach_steps
            );
        }
        if self.off_fabric > 0 {
            let _ = writeln!(out, "  off-fabric pins: {}", self.off_fabric);
        }
        out
    }

    /// The whole schedule, one line per temperature step.
    ///
    /// [`PlacementReport::to_text`] prints the two ends of it; this is
    /// what shows whether the acceptance rate was held near the target
    /// in between, which is the thing the schedule exists to do.
    pub fn schedule_text(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::from("schedule:\n");
        let _ = writeln!(out, "  step   window     tried  accepted  rate   cost");
        for (step, s) in self.schedule.iter().enumerate() {
            let _ = writeln!(
                out,
                "  {step:>4}   {:>6}  {:>8}  {:>8}  {:>4}  {:>6}",
                s.range_limit,
                s.tried,
                s.accepted,
                percent(s.passed, s.tried),
                s.cost,
            );
        }
        out
    }
}

/// `part / whole` as a whole-number percentage, `"-"` when `whole` is 0.
fn percent(part: u64, whole: u64) -> String {
    if whole == 0 {
        return "-".to_owned();
    }
    format!("{}%", part.saturating_mul(100) / whole)
}

/// A rectangle of tiles a cell must stay inside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
}

impl Rect {
    fn holds(self, x: u32, y: u32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
}

/// The most cells of a move [`SiteRules::allows`] scans rather than sorts.
const SHORT_MOVE: usize = 8;

/// Who holds `site` once `moving` has happened. `by_site` and `by_instance`
/// are the move sorted, by `(site, instance)` and by instance, or empty for a
/// short move, which is scanned instead.
fn occupant_after(
    placement: &Placement,
    moving: &[(usize, usize)],
    by_site: &[(usize, usize)],
    by_instance: &[usize],
    site: usize,
) -> Option<usize> {
    if by_site.is_empty() {
        if let Some((instance, _)) = moving.iter().find(|(_, s)| *s == site) {
            return Some(*instance);
        }
        return placement
            .instance_at(site)
            .filter(|i| !moving.iter().any(|(j, _)| j == i));
    }
    // A move names a site once, so which of two equals it would find does
    // not arise.
    let at = by_site.partition_point(|(s, _)| *s < site);
    if let Some((_, instance)) = by_site.get(at).filter(|(s, _)| *s == site) {
        return Some(*instance);
    }
    placement
        .instance_at(site)
        .filter(|i| by_instance.binary_search(i).is_err())
}

/// The constant a distributed RAM's pin tied low stands for in
/// [`SiteRules::per_instance`], beside `usize::MAX` for one tied high: no
/// signal's number, and not the high one's.
const TIED_LOW: usize = usize::MAX - 1;

/// The two ways two sites of one tile are not independent, and what each
/// of them means for a placement.
///
/// # A pin that is the same wire
///
/// A fabric does not always give every bel its own pins. An ECP5 slice is
/// two flip-flops, and its `CLK<c>_SLICE`, `CE<c>_SLICE` and `LSR<c>_SLICE`
/// are one wire each for the pair — `src/fpga/trellis/sites.rs` declares
/// both `SLICE<l>.FF0` and `SLICE<l>.FF1` pointing at them, because that is
/// what the silicon is. A wire carries one signal, so two cells whose pins
/// reach it **must want the same signal on it**, and a placement that puts
/// two flip-flops with different clock enables in one slice is not a
/// placement at all: the router is then asked to carry two signals on one
/// node, which is where this was found — 52 oversubscribed nodes, every one
/// of them a `CE`, on a design with several clock enables.
///
/// This is a legality constraint and not a cost, so it belongs to the
/// legaliser and to every move the annealer proposes rather than to the
/// wirelength. Two things are worth knowing about it:
///
/// - **it is read off the architecture, not hard-coded.** Any two pins of
///   any two bels in one tile that resolve to one node are a constraint, on
///   every family, which is how it can be true of an ECP5's control wires
///   without anything here naming one.
/// - **agreeing means the same signal, including no signal at all.** A
///   flip-flop with no enable is not "indifferent" to the enable wire: on
///   this family the mux that ignores it, `SLICE<l>.CEMUX`, is a setting of
///   the *slice* and not of the flip-flop, so a pair that disagrees cannot
///   be configured either way round. Requiring equality is what both halves
///   of the pair can be written to do.
///
/// # A bel that is the other bel
///
/// Sharing a wire is the weaker case. Sometimes two bels are not two
/// pieces of silicon at all: an ECP5 slice in `DPRAM` mode **is** its two
/// lookup tables, and a distributed RAM therefore takes six of a logic
/// tile's eight. Those six are not "shared" — they are gone, and a lookup
/// table placed on one of them would write its truth table into the RAM's
/// contents. [`ArchSite::blocks`](super::arch::ArchSite::blocks) says so,
/// read off the architecture like everything else here, and the rule is
/// the simple one: a site with something on it excludes every site it
/// blocks and every site that blocks it.
///
/// # A wire that is one of a tile's few
///
/// Both of the cases above are about *one* wire or *one* bel. The third
/// is about a **budget**, and it is what a control wire really is.
///
/// An ECP5 logic tile has four slices and exactly two set/reset wires,
/// `LSR0` and `LSR1`: each slice's `MUXLSR<s>` picks one of the two, and
/// nothing else can reach a flip-flop's reset pin. Two wires for four
/// slices is a budget of two distinct reset signals per tile — and a
/// distributed RAM **spends one of them**, because `WRE0_SLICE` and
/// `WRE1_SLICE`, its write enable, are joined to `LSR1` by a
/// `.fixed_conn` and have no mux to choose with. The same shape holds for
/// the clock (`CLK0`/`CLK1`, with a RAM's `WCK<n>_SLICE` fixed to
/// `CLK1`); it does **not** hold for the clock enable, where `CE0`..`CE3`
/// are four wires for four slices and a distributed RAM uses none.
///
/// A placer that does not know this produces placements the router must
/// reject: `oversubscribed node X24Y3/LSR1`, which is where this was
/// found. The rule it needs is the weak one and not the strong one — a
/// flip-flop with **no** reset shares a RAM's tile freely, and so does one
/// whose reset is a signal the tile already carries. `ecppack`'s own
/// output says exactly that: of the 111 distributed RAMs in Great Scott
/// Gadgets' three Cynthion bitstreams, 79 share their tile with a
/// flip-flop; 51 of those tiles' slices drive a reset, and **all 51 take
/// `LSR0`** — not one takes the `LSR1` the RAM spent. On the clock the
/// vendor does the *other* thing: 158 of those slices clock off `CLK1`,
/// the RAM's own write-clock wire, against 8 off `CLK0`, because a write
/// clock and a flip-flop's clock are usually the same net and a wire that
/// already carries a signal is free to the signal it carries.
///
/// So the constraint is not "a RAM sterilises a tile's flip-flops". It is
/// a **system of distinct representatives**: every distinct signal wanting
/// a wire out of one pool needs a wire of its own, and a placement is
/// legal exactly when such an assignment exists. [`SiteRules::pools`]
/// derives the pools from the routing graph rather than naming a wire:
/// a pin's pool is the set of the tile's **own** wires its signal must
/// pass through, found by walking back from the pin while every way in
/// comes from inside the tile. For a flip-flop's `rst` that walk ends at
/// `{LSR0, LSR1}`, for a RAM's `we` at `{LSR1}`, for a lookup table's
/// input at a wire of its own — and on a family whose bels do not share
/// control wires it ends nowhere and costs nothing.
#[derive(Debug, Default)]
struct SiteRules {
    /// Per site, one entry per *other site* it shares a pin with, as
    /// `(the other site, where its role pairs start in
    /// [`SiteRules::pairs`], how many)`. Both directions are recorded, so
    /// placing something on a site only needs that site's own list.
    ///
    /// It is grouped by the other site and not one entry per pin because
    /// the question asked of each group is "is that site occupied at
    /// all", and the answer is usually no: an ECP5 logic tile's
    /// distributed-RAM bel shares pins with all eight of its lookup
    /// tables, so a flat list made a legality check read a hundred and
    /// fifty entries to decide something sixteen looks settle.
    per_site: Vec<Vec<(usize, u32, u32)>>,
    /// The `(this site's role, the other site's role)` pairs that
    /// [`SiteRules::per_site`]'s runs index. Roles are interned indices
    /// into [`SiteRules::roles`].
    pairs: Vec<(u32, u32)>,
    /// Per site, the sites it cannot be occupied at the same time as, in
    /// both directions. Empty for every site of every family whose
    /// architecture declares no exclusion.
    excludes: Vec<Vec<usize>>,
    /// Per instance, the signal on each of its pins, as `(role, signal,
    /// whether the instance drives it)`, for the pins that carry one. A
    /// role that is absent carries none.
    per_instance: Vec<Vec<(u32, usize, bool)>>,
    /// [`SiteRules::per_instance`] again as one table, an instance's entry
    /// for role `r` at `instance * role_count + r`: what the legality checks
    /// read. They ask it of every pin of every pool a move touches, and a
    /// search of the instance's list for the role was an eighth of
    /// `h264_dpb`'s anneal (2026-12-03). Where a list names a role twice the
    /// first is kept, as the search found it.
    ///
    /// An entry is four bytes, since there is one for every role of every
    /// instance, a hundred and fifty roles on a 7-series part: nought for no
    /// signal, one for the constant every tied-high pin shares (`usize::MAX`
    /// in the list), `u32::MAX` for the tied-low one ([`TIED_LOW`]), and
    /// otherwise the signal's number and one, doubled, with whether the
    /// instance drives it in the last bit. Empty
    /// when a design has too many signals for that, and the lists are
    /// searched as they were.
    by_role: Vec<u32>,
    /// How many roles [`SiteRules::by_role`] has for each instance.
    role_count: usize,
    /// Every role name that takes part, so the checks compare integers.
    roles: BTreeMap<String, u32>,
    /// Per site, one entry per pin that draws on a contended pool of the
    /// tile's own wires, as `(role, pool, which wires of it)`. `pool`
    /// indexes [`ControlGroup::pools`] of the site's group; the mask's bit
    /// *n* is that pool's *n*th wire. Empty for every site of every family
    /// whose bels do not share a control wire.
    captive: Vec<Vec<(u32, u32, u32)>>,
    /// Per site, one entry per output pin of another site of its tile
    /// that may not carry a signal other than this one's, as `(the other
    /// site, this site's role, the other's role)`. Both directions are
    /// recorded. See [`exits_of`] for which pins pair.
    exits: Vec<Vec<(usize, u32, u32)>>,
    /// Per instance, the slice-wide mode its primitive needs, or zero for
    /// none; see [`slice_mode`].
    mode: Vec<u8>,
    /// Per instance, the tile offsets a cell of it makes unusable; see
    /// [`Netlist::sterilises`]. Empty when nothing in the netlist
    /// sterilises anything, which is every design of every family but an
    /// ECP5 with a block RAM in its 18-bit mode.
    sterilises: Vec<Vec<(i32, i32)>>,
    /// Per site, the sites one of those offsets reaches from it, as
    /// `(the other site, the offset that reaches it)`. Only sites of the
    /// same kind are paired: the rule is about one block RAM and another,
    /// and a logic tile two columns east of an EBR is not a block.
    sterilise_to: Vec<Vec<(usize, (i32, i32))>>,
    /// The same pairs the other way round: per site, the sites that
    /// would sterilise *it*. Both directions are recorded for the same
    /// reason [`SiteRules::excludes`] records both — a move is judged
    /// from the site it arrives at.
    sterilise_from: Vec<Vec<(usize, (i32, i32))>>,
    /// Per signal, whether every reader is in its driver's rigid group
    /// and so never leaves the tile, by signal index; empty for none. Set
    /// once the groups are known: see [`SiteRules::exit_shared`].
    contained: Vec<bool>,
    /// Per site, the group it belongs to, or `u32::MAX` for none.
    site_group: Vec<u32>,
    /// One per tile that has a contended pool at all.
    groups: Vec<ControlGroup>,
    /// Per site, the pools `(group, pool)` with a [`RouteThrough`] that a cell
    /// on it opens or shuts: the site the way goes through and every site
    /// that excludes that one. Empty when the fabric has no such way.
    gated: Vec<Vec<(u32, u32)>>,
    /// Per instance, [`RouteThroughs::room`]; empty for none.
    room: Vec<bool>,
    /// Per signal, whether it is a tie: nothing drives it and every pin it
    /// reaches holds a constant, which the backend makes after routing on a
    /// fixed wire (`xray::tie_bypass_generates`, `xray::tie_flip_flop_data`),
    /// and which no way through a bel can carry, since nothing is routed into
    /// one. Empty when there is none.
    undriven: Vec<bool>,
    /// Per group, where its pools start in one numbering of every group's
    /// pools, for [`SiteRules::judge`]'s list of the pools a move touches.
    pool_base: Vec<u32>,
    /// Per pool in that numbering, the judgement that last listed it: a pool
    /// is listed once a judgement by comparing its mark, where the list was
    /// searched for each.
    pool_seen: Vec<Cell<u32>>,
    /// The current judgement's mark.
    pool_mark: Cell<u32>,
    /// The list's storage, kept between judgements.
    touched: std::cell::RefCell<Vec<(u32, u32)>>,
    /// Per site, its tile: `graph.sites[site].tile`, eight bytes a site
    /// where an [`ArchSite`](super::arch::ArchSite) is a hundred and
    /// more with three strings in it. The legaliser's search for the
    /// nearest free site reads every site of a kind for every cell, and
    /// reading them out of the sites themselves was most of what it cost.
    tiles: Vec<(u32, u32)>,
}

/// The contended control wires of one tile, and the sites that draw on
/// them. See [`SiteRules`]' third section.
#[derive(Debug, Default)]
struct ControlGroup {
    /// Every site of the tile with at least one entry in
    /// [`SiteRules::captive`].
    sites: Vec<usize>,
    /// The pools, each the wires of one *independent* budget: two pins
    /// whose wires overlap are in one pool and two whose wires do not are
    /// in two. An ECP5 logic tile has one pool for `{LSR0, LSR1}`, one for
    /// `{CLK0, CLK1}` and one per slice for its `CE`.
    pools: Vec<Vec<NodeId>>,
    /// Per pool, the wires that are a bel's output — nothing routes into
    /// them, and a pin on them is one the netlist drives, or none on them
    /// is one it reads: a lookup table's `O6`, and its `O5` whether or not
    /// any table in the design uses it — one bit per wire as in
    /// [`SiteRules::captive`]'s masks. Such a wire carries what its bel
    /// drives and nothing else, so only that signal may be given it: a
    /// 7-series flip-flop's data mux reads `O6` or the bypass `<L>X`, and
    /// counted as a wire like any other, an empty lookup table's `O6`
    /// looked like room for a flip-flop fed from elsewhere. Offering the
    /// mux `O5` as well made every single-output table such room, and the
    /// placer filled slices the router then could not.
    sources: Vec<u32>,
    /// Per pool, every pin that draws on it, as `(site, role, which wires
    /// of it)`: [`SiteRules::captive`] turned round, so that a check of one
    /// pool reads its own handful of pins and not every pin of the tile.
    entries: Vec<Vec<(usize, u32, u32)>>,
    /// Per pool, its wires that are a [`RouteThrough`], as `(which wire, the
    /// site it goes through, whether a cell that leaves room may share it)`:
    /// a wire any one signal may take while that site lets it, and none
    /// otherwise. Empty for a pool with none.
    gates: Vec<Vec<(u32, usize, bool)>>,
}

/// How many wires a pool may hold, and how far the walk that finds one may
/// go, before a pin is treated as unconstrained.
///
/// A control wire is one of two or four. A lookup table's input is one of
/// two dozen interconnect wires, and stopping there costs nothing but the
/// look: a pool nobody else in the tile draws on is dropped anyway.
const MAX_POOL: usize = 8;

/// The mode a storage primitive needs of the sites it shares its control
/// pins with, as a small number, or zero for a primitive that needs none.
///
/// A 7-series slice has one `FFSYNC` and one `CLKINV` for all eight of its
/// flip-flops (`xray::sites::slice_pass_throughs`), so an `FDCE` beside an
/// `FDRE` gets a synchronous reset, and an `FDRE_1` beside an `FDRE` an
/// inverted clock: the bits of the two are OR-ed, and one of them is
/// wrong with nothing to say so. NewAE's ChipWhisperer-Husky has 505
/// asynchronous flip-flops and 576 on a falling edge among 27,618. The
/// primitives are named here because the device file does not say which
/// share a field; any other family's flip-flops get zero, and are placed
/// as before.
///
/// A latch sets the slice's `LATCH` for all eight elements too, and its gate
/// is `CLKINV`, so it shares a slice only with a latch of the same polarity.
/// Its polarity is a parameter, `gate_inverted`, as Vivado has it.
///
/// A shift register reads the slice's `CLKINV` and no other mode, so one on a
/// rising edge may sit beside either kind of flip-flop on a rising edge: see
/// [`SiteRules::same_mode`]. Vivado puts one beside an `FDRE`, and a `FFSYNC`
/// means nothing to it.
///
/// A `SLICEM`'s distributed RAM is the same: it writes on the slice's `CLK`
/// through the same `CLKINV` and has no reset. Vivado sets `CLKINV` for a RAM
/// whose `IS_WCLK_INVERTED` is one (`testdata/fpga/vivado/lutram/`), which the
/// flow names `<RAM>_1`, so a RAM is a shift register's mode on its edge.
///
/// An iCE40 logic tile is the same shape: one `NegClk` bit for its eight
/// cells' flip-flops, so an `ICESTORM_LC` on a falling edge (`NEG_CLK`, which
/// reaches here as `gate_inverted`) shares a tile only with others on a
/// falling edge. A cell whose flip-flop is unused is an `ICESTORM_LC_COMB`
/// and needs no mode.
fn slice_mode(primitive: &str, gate_inverted: bool) -> u8 {
    match (primitive, gate_inverted) {
        ("ICESTORM_LC", false) => return 9,
        ("ICESTORM_LC", true) => return 10,
        ("LDCE" | "LDPE", false) => return 5,
        ("LDCE" | "LDPE", true) => return 6,
        ("SRLC32E" | "SRL16E" | "SRLC16E", false) => return 7,
        ("SRLC32E" | "SRL16E" | "SRLC16E", true) => return 8,
        _ => {}
    }
    let (base, inverted) = match primitive.strip_suffix("_1") {
        Some(base) => (base, true),
        None => (primitive, false),
    };
    match (base, inverted) {
        ("FDRE" | "FDSE", false) => 1,
        ("FDRE" | "FDSE", true) => 2,
        ("FDCE" | "FDPE", false) => 3,
        ("FDCE" | "FDPE", true) => 4,
        (
            "RAM32X1S" | "RAM64X1S" | "RAM32X2S" | "RAM64X2S" | "RAM32X1D" | "RAM64X1D"
            | "RAM128X1S" | "RAM128X1D" | "RAM256X1S" | "RAM32M" | "RAM64M",
            false,
        ) => 7,
        (
            "RAM32X1S" | "RAM64X1S" | "RAM32X2S" | "RAM64X2S" | "RAM32X1D" | "RAM64X1D"
            | "RAM128X1S" | "RAM128X1D" | "RAM256X1S" | "RAM32M" | "RAM64M",
            true,
        ) => 8,
        _ => 0,
    }
}

/// Whether two [`slice_mode`]s may share a slice: either needs none, both are
/// the same, or one is a shift register beside a flip-flop on its clock edge.
fn modes_agree(a: u8, b: u8) -> bool {
    a == 0
        || b == 0
        || a == b
        || matches!((a, b), (7, 1 | 3) | (1 | 3, 7) | (8, 2 | 4) | (2 | 4, 8))
}

/// Whether a flip-flop may be packed with the shift register that drives it,
/// `AFFMUX.O6` as Vivado has it: they share a slice's clock and its `CLKINV`,
/// and the flip-flop's enable, if it has one, is the wire the shift register's is
/// on. A macro of the two that broke one of these could never be placed.
fn shares_a_slice_with_shift_register(netlist: &Netlist, srl: usize, ff: usize) -> bool {
    let inverted = |i: usize| netlist.gate_inverted.get(i).copied().unwrap_or(false);
    if !modes_agree(
        slice_mode(&netlist.instances[srl].primitive, inverted(srl)),
        slice_mode(&netlist.instances[ff].primitive, inverted(ff)),
    ) {
        return false;
    }
    let pin = |instance: usize, role: &str| {
        netlist.instances[instance]
            .pins
            .iter()
            .map(|p| &netlist.pins[*p])
            .find(|pin| pin.role == role)
    };
    let signal = |instance: usize, role: &str| pin(instance, role).and_then(|p| p.signal);
    signal(srl, "clk") == signal(ff, "clk")
        && match signal(ff, "en") {
            None => true,
            enable => enable == signal(srl, "ce"),
        }
}

/// Whether `kind` is a distributed RAM's: `lutram` or `lutram_<shape>`.
fn is_lut_ram(kind: &str) -> bool {
    kind == "lutram" || kind.starts_with("lutram_")
}

/// Whether a flip-flop may be packed with the distributed RAM whose output it
/// registers: the `SLICEM`'s flip-flops take its clock, `wclk`, and its
/// `CLKINV`, and their enable is the RAM's write enable or none
/// (`xray::lutram`'s `WEMUX.CE`). A macro of the two that broke one of these
/// could never be placed.
fn shares_a_slice_with_ram(netlist: &Netlist, ram: usize, ff: usize) -> bool {
    let inverted = |i: usize| netlist.gate_inverted.get(i).copied().unwrap_or(false);
    if !modes_agree(
        slice_mode(&netlist.instances[ram].primitive, inverted(ram)),
        slice_mode(&netlist.instances[ff].primitive, inverted(ff)),
    ) {
        return false;
    }
    let signal = |instance: usize, role: &str| {
        netlist.instances[instance]
            .pins
            .iter()
            .map(|p| &netlist.pins[*p])
            .find(|pin| pin.role == role)
            .and_then(|p| p.signal)
    };
    signal(ram, "wclk").is_some()
        && signal(ram, "wclk") == signal(ff, "clk")
        && match signal(ff, "en") {
            None => true,
            enable => enable == signal(ram, "we"),
        }
}

/// The wires of `tile` that a signal arriving at `pin` must pass through,
/// or `None` when it can also arrive from outside the tile.
///
/// The walk is backwards, and the rule is "expand a wire every way into
/// which is inside this tile". An ECP5 flip-flop's `rst` pin is
/// `LSR<s>_SLICE`, whose one source is `MUXLSR<s>`, whose two sources are
/// `LSR0` and `LSR1` — and those two are fed from the global network and
/// from neighbouring tiles, so the walk stops and the answer is the pair.
/// A distributed RAM's `we` is `WRE<n>_SLICE`, whose one source is `LSR1`,
/// so the answer is that one wire and the RAM has no choice at all.
///
/// The set is always a **cut**: every path from any driver to the pin
/// crosses exactly one of its wires, which is what lets the caller treat
/// it as a budget. Returning `None` is always safe — it says only that
/// this pin adds no constraint.
///
/// A wire in `through` is a [`RouteThrough`]'s and is not walked past: it is
/// fed from the inputs of the bel it goes through, which are the tile's own
/// wires too, and walking on would make the pool those six inputs, every
/// lookup table input of the lane a wire of the flip-flop's budget.
fn captive_pool(
    graph: &RoutingGraph,
    tile: (u32, u32),
    pin: NodeId,
    through: &HashSet<NodeId>,
) -> Option<Vec<NodeId>> {
    let local = |node: NodeId| {
        let wire = graph.wire(node);
        !wire.global && wire.tile == tile
    };
    if !local(pin) {
        return None;
    }
    let mut set: Vec<NodeId> = vec![pin];
    let mut expanded: Vec<NodeId> = Vec::new();
    for _ in 0..MAX_POOL {
        let next = set.iter().position(|node| {
            let ways = graph.incoming(*node);
            !through.contains(node)
                && !ways.is_empty()
                && ways.iter().all(|pip| local(graph.pip(*pip).from))
        });
        let Some(at) = next else { return Some(set) };
        let node = set.remove(at);
        expanded.push(node);
        for pip in graph.incoming(node) {
            let from = graph.pip(*pip).from;
            // A cycle among a tile's own wires would make the walk
            // meaningless; so would a pool wider than a control wire's.
            if expanded.contains(&from) || set.len() >= MAX_POOL {
                return None;
            }
            if !set.contains(&from) {
                set.push(from);
            }
        }
    }
    None
}

/// Where an output pin's signal can leave `tile`: walked forward from the
/// pin through the tile's own wires, the wires with a way out of the tile
/// (the exits), and whether the walk also reaches a bel input inside the
/// tile — a wire nothing leads on from — which an output with somewhere
/// else to go does. `None` for a pin something routes into, which is not
/// an output, and for a walk wider than [`MAX_POOL`].
///
/// A 7-series slice's five-input flip-flop is the case this is for: its
/// `Q` reaches nothing but the output mux `<L>MUX`, and so do a `LUT6_2`'s
/// `O5` and the carry's sum, which have the mux as their only way out of
/// the tile. Two of those in one lane cannot both leave it, and nothing
/// the router does can make them; [`SiteRules::exits`] pairs a pin that
/// can only leave by one wire with every other output whose one way out
/// is that wire. An `O6`, which also leaves by its own wire, pairs with
/// nothing, and two outputs that each have somewhere inside the tile to
/// go are left alone, since either may be read only there: the carry's
/// sum and the `O5` its lane's generate rides on are such a pair.
fn exits_of(graph: &RoutingGraph, tile: (u32, u32), pin: NodeId) -> Option<(Vec<NodeId>, bool)> {
    walk_out(graph, tile, pin).map(|(exits, inside, _)| (exits, inside))
}

/// [`exits_of`]'s walk, with every wire of the tile it reached as well,
/// the pin's own included: a reader whose pin is one of those is reached
/// without leaving the tile. See [`shared_exits`].
fn walk_out(
    graph: &RoutingGraph,
    tile: (u32, u32),
    pin: NodeId,
) -> Option<(Vec<NodeId>, bool, Vec<NodeId>)> {
    let local = |node: NodeId| {
        let wire = graph.wire(node);
        !wire.global && wire.tile == tile
    };
    if !local(pin) || !graph.incoming(pin).is_empty() {
        return None;
    }
    let mut seen: Vec<NodeId> = vec![pin];
    let mut work: Vec<NodeId> = vec![pin];
    let mut exits: Vec<NodeId> = Vec::new();
    let mut inside = false;
    while let Some(node) = work.pop() {
        let ways = graph.outgoing(node);
        if ways.is_empty() {
            inside |= node != pin;
            continue;
        }
        if ways.iter().any(|pip| !local(graph.pip(*pip).to)) {
            exits.push(node);
        }
        for pip in ways {
            let to = graph.pip(*pip).to;
            if local(to) && !seen.contains(&to) {
                if seen.len() >= MAX_POOL {
                    return None;
                }
                seen.push(to);
                work.push(to);
            }
        }
    }
    exits.sort_unstable();
    Some((exits, inside, seen))
}

/// Two outputs of one tile that both have to leave it by the same wire, and
/// that wire is the only way out either has: what [`shared_exits`] finds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedExit {
    /// The wire, as [`Wire::full_name`](super::arch::Wire::full_name) spells it.
    pub wire: String,
    /// The two pins, each as `<cell>.<role>`, in netlist order.
    pub pins: [String; 2],
    /// The two signals they drive, in the same order.
    pub signals: [String; 2],
}

/// Every wire of a finished placement that two signals need as their one way
/// out of a tile.
///
/// This is the rule `SiteRules::exits` holds the placer to, asked again of
/// the placement that came out, and asked *without* the placer's shortcut. A
/// 7-series slice's lane has one output mux, `<L>OUTMUX`, and one wire out of
/// it, `<L>MUX`; the five-input flip-flop's `Q`, a `LUT6_2`'s `O5`, the
/// carry's sum and carry out and an `F7`/`F8` mux all reach the tile's
/// interconnect through it alone. Two of those in one lane that each have a
/// reader outside the slice are a placement no route can finish.
///
/// An output needs the wire when one of its readers' pins is not among the
/// wires the walk from the output reaches inside the tile: a sum read by the
/// flip-flop of its own lane is not (it goes through `<L>FFMUX`), the same
/// sum read anywhere else is. The placer asks something coarser, whether
/// every reader is in the driver's rigid group (`SiteRules::contain`),
/// because while it moves cells it does not ask where each reader is; here
/// they have all been placed, so this is the exact question.
///
/// An output with more than one way out (a lookup table's `O6`, which has its
/// own wire as well as the mux) claims nothing: the router takes the other.
pub fn shared_exits(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
) -> Vec<SharedExit> {
    let pin_name = |pin: usize| {
        let pin = &netlist.pins[pin];
        format!("{}.{}", netlist.instances[pin.instance].name, pin.role)
    };
    let mut claims: HashMap<NodeId, (usize, usize)> = HashMap::new();
    let mut out = Vec::new();
    for (index, signal) in netlist.signals.iter().enumerate() {
        let Some(driver) = signal.driver else {
            continue;
        };
        if signal.sinks.is_empty() {
            continue;
        }
        let pin = &netlist.pins[driver];
        let Some(site) = placement.site_of(pin.instance) else {
            continue;
        };
        let site = &graph.sites[site];
        let Some(node) = site.pin(&pin.role) else {
            continue;
        };
        let Some((exits, _, seen)) = walk_out(graph, site.tile, node) else {
            continue;
        };
        let [exit] = exits[..] else {
            continue;
        };
        let leaves = signal.sinks.iter().any(|sink| {
            let sink = &netlist.pins[*sink];
            let Some(at) = placement.site_of(sink.instance) else {
                return false;
            };
            let mut nodes = graph.sites[at].pin_nodes(&sink.role).peekable();
            nodes.peek().is_some() && !nodes.any(|n| seen.contains(&n))
        });
        if !leaves {
            continue;
        }
        match claims.get(&exit) {
            Some((other, other_driver)) if *other != index => out.push(SharedExit {
                wire: graph.wire(exit).full_name(),
                pins: [pin_name(*other_driver), pin_name(driver)],
                signals: [netlist.signals[*other].name.clone(), signal.name.clone()],
            }),
            Some(_) => {}
            None => {
                claims.insert(exit, (index, driver));
            }
        }
    }
    out
}

impl SiteRules {
    /// Finds every pair of bel pins in one tile that are one wire, every
    /// pair of sites that exclude each other, and every pool of a tile's
    /// own control wires that more than one of its bels draws on.
    ///
    /// Cost is one pass over the sites grouped by tile, and within a tile
    /// the pins are compared pairwise — sixteen sites of five pins for an
    /// ECP5 logic tile, so the square is small and the grouping keeps it
    /// local. The pool walk is bounded by [`MAX_POOL`] and gives up on the
    /// first wire that can be reached from outside the tile, which is
    /// every interconnect wire, so it costs one look at most pins.
    #[cfg(test)]
    fn find(netlist: &Netlist, graph: &RoutingGraph) -> SiteRules {
        SiteRules::find_with(netlist, graph, &RouteThroughs::default())
    }

    /// [`SiteRules::find`] on a fabric with `throughs`: each is a wire of the
    /// pool it is in that the cells on its site open or shut
    /// ([`ControlGroup::gates`]).
    fn find_with<'a>(
        netlist: &Netlist,
        graph: &'a RoutingGraph,
        throughs: &RouteThroughs,
    ) -> SiteRules {
        let through: HashSet<NodeId> = throughs.nodes.iter().map(|t| t.node).collect();
        let mut out = SiteRules {
            tiles: graph.sites.iter().map(|site| site.tile).collect(),
            per_site: vec![Vec::new(); graph.sites.len()],
            pairs: Vec::new(),
            excludes: vec![Vec::new(); graph.sites.len()],
            per_instance: vec![Vec::new(); netlist.instances.len()],
            by_role: Vec::new(),
            role_count: 0,
            mode: netlist
                .instances
                .iter()
                .enumerate()
                .map(|(i, instance)| {
                    let inverted = netlist.gate_inverted.get(i).copied().unwrap_or(false);
                    slice_mode(&instance.primitive, inverted)
                })
                .collect(),
            sterilises: Vec::new(),
            sterilise_to: Vec::new(),
            sterilise_from: Vec::new(),
            roles: BTreeMap::new(),
            captive: vec![Vec::new(); graph.sites.len()],
            exits: vec![Vec::new(); graph.sites.len()],
            contained: Vec::new(),
            site_group: vec![u32::MAX; graph.sites.len()],
            groups: Vec::new(),
            gated: Vec::new(),
            room: throughs.room.clone(),
            undriven: Vec::new(),
            pool_base: Vec::new(),
            pool_seen: Vec::new(),
            pool_mark: Cell::new(0),
            touched: std::cell::RefCell::new(Vec::new()),
        };
        // The blocks a cell makes unusable two tiles away, which is a
        // rule between *tiles* and not inside one: an ECP5 `DP16KD` in
        // 18-bit mode takes its top two data bits off the interconnect
        // column that is the next block's own, so that block must stay
        // empty. Nothing is built for a netlist in which no cell
        // sterilises anything, which is every design of every other
        // family, and `trivial` keeps the cost at one `is_empty`.
        let offsets: BTreeSet<(i32, i32)> = netlist
            .sterilises
            .iter()
            .flat_map(|list| list.iter().copied())
            .collect();
        if !offsets.is_empty() {
            out.sterilises = (0..netlist.instances.len())
                .map(|i| netlist.sterilises.get(i).cloned().unwrap_or_default())
                .collect();
            let mut site_at: BTreeMap<((u32, u32), &str), usize> = BTreeMap::new();
            for (index, site) in graph.sites.iter().enumerate() {
                site_at.insert((site.tile, site.kind.as_str()), index);
            }
            out.sterilise_to = vec![Vec::new(); graph.sites.len()];
            out.sterilise_from = vec![Vec::new(); graph.sites.len()];
            for (index, site) in graph.sites.iter().enumerate() {
                for offset in &offsets {
                    let Some(x) = i64::from(site.tile.0).checked_add(i64::from(offset.0)) else {
                        continue;
                    };
                    let Some(y) = i64::from(site.tile.1).checked_add(i64::from(offset.1)) else {
                        continue;
                    };
                    let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y)) else {
                        continue;
                    };
                    let Some(other) = site_at.get(&((x, y), site.kind.as_str())) else {
                        continue;
                    };
                    if *other == index {
                        continue;
                    }
                    out.sterilise_to[index].push((*other, *offset));
                    out.sterilise_from[*other].push((index, *offset));
                }
            }
        }
        let mut exclusions = 0usize;
        for (index, site) in graph.sites.iter().enumerate() {
            for other in &site.blocks {
                if *other == index || *other >= graph.sites.len() {
                    continue;
                }
                if !out.excludes[index].contains(other) {
                    out.excludes[index].push(*other);
                    exclusions += 1;
                }
                if !out.excludes[*other].contains(&index) {
                    out.excludes[*other].push(index);
                }
            }
        }
        let mut by_tile: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
        for (index, site) in graph.sites.iter().enumerate() {
            by_tile.entry(site.tile).or_default().push(index);
        }
        // Which `(kind, role)` pins the netlist drives and which it reads:
        // the routing graph says where a pin is and not which way it
        // points, and a wire nothing routes into is a bel's output only
        // when its pins are.
        let mut driven: HashSet<(&str, &str)> = HashSet::new();
        let mut read: HashSet<(&str, &str)> = HashSet::new();
        for pin in &netlist.pins {
            let kind = netlist.instances[pin.instance].kind.as_str();
            if pin.output {
                driven.insert((kind, pin.role.as_str()));
            } else {
                read.insert((kind, pin.role.as_str()));
            }
        }
        let role_id = |roles: &mut BTreeMap<String, u32>, name: &str| -> u32 {
            if let Some(id) = roles.get(name) {
                return *id;
            }
            let id = u32::try_from(roles.len()).unwrap_or(u32::MAX);
            roles.insert(name.to_owned(), id);
            id
        };
        // A role's id by its name, in front of `out.roles`: the pairs below
        // ask for one per shared pin of every pair of sites of the die, and a
        // search of a tree of strings for each was a fifth of this.
        let mut role_ids: FastMap<&str, u32> = FastMap::default();
        let mut role_of = |roles: &mut BTreeMap<String, u32>, name: &'a str| -> u32 {
            *role_ids.entry(name).or_insert_with(|| role_id(roles, name))
        };
        // Per tile, which of its sites share a wire with which: a bit per
        // pair, so that the pins of two sites are compared pin by pin only
        // when they have a wire in common, which most pairs of a tile's
        // forty-odd sites do not.
        let mut on_node: FastMap<NodeId, Vec<usize>> = FastMap::default();
        let mut sharing: Vec<u64> = Vec::new();
        for (tile, sites) in &by_tile {
            let width = sites.len();
            sharing.clear();
            sharing.resize((width * width).div_ceil(64), 0);
            on_node.clear();
            for (i, site) in sites.iter().enumerate() {
                for (_, node) in &graph.sites[*site].pins {
                    let list = on_node.entry(*node).or_default();
                    if list.last() != Some(&i) {
                        list.push(i);
                    }
                }
            }
            for list in on_node.values() {
                for (k, a) in list.iter().enumerate() {
                    for b in &list[k + 1..] {
                        let bit = a * width + b;
                        sharing[bit / 64] |= 1 << (bit % 64);
                    }
                }
            }
            for (i, left) in sites.iter().enumerate() {
                for (j, right) in sites.iter().enumerate().skip(i + 1) {
                    let bit = i * width + j;
                    if sharing[bit / 64] >> (bit % 64) & 1 == 0 {
                        continue;
                    }
                    let start = out.pairs.len();
                    for (lrole, lnode) in &graph.sites[*left].pins {
                        for (rrole, rnode) in &graph.sites[*right].pins {
                            if lnode != rnode {
                                continue;
                            }
                            let l = role_of(&mut out.roles, lrole);
                            let r = role_of(&mut out.roles, rrole);
                            out.pairs.push((l, r));
                        }
                    }
                    let shared = out.pairs.len() - start;
                    if shared == 0 {
                        continue;
                    }
                    // The other direction wants the pairs the other way
                    // round, which is a second run over the same answers.
                    let flipped = out.pairs.len();
                    for index in start..start + shared {
                        let (l, r) = out.pairs[index];
                        out.pairs.push((r, l));
                    }
                    let (start, shared, flipped) = (
                        u32::try_from(start).unwrap_or(0),
                        u32::try_from(shared).unwrap_or(0),
                        u32::try_from(flipped).unwrap_or(0),
                    );
                    out.per_site[*left].push((*right, start, shared));
                    out.per_site[*right].push((*left, flipped, shared));
                }
            }
            // Output pins that leave the tile by one wire only: a pin that
            // can do nothing else and another whose one exit is that wire
            // may not carry two signals. See [`exits_of`].
            let mut outputs: Vec<(usize, &str, Vec<NodeId>, bool)> = Vec::new();
            for site in sites {
                let kind = graph.sites[*site].kind.as_str();
                for (role, node) in &graph.sites[*site].pins {
                    if !driven.contains(&(kind, role.as_str())) {
                        continue;
                    }
                    if let Some((exits, inside)) = exits_of(graph, *tile, *node) {
                        outputs.push((*site, role.as_str(), exits, inside));
                    }
                }
            }
            for (site, role, exits, inside) in &outputs {
                if *inside || exits.len() != 1 {
                    continue;
                }
                for (other, theirs, their_exits, _) in &outputs {
                    if other == site || their_exits != exits {
                        continue;
                    }
                    let (mine, theirs) = (
                        role_of(&mut out.roles, role),
                        role_of(&mut out.roles, theirs),
                    );
                    if !out.exits[*site].contains(&(*other, mine, theirs)) {
                        out.exits[*site].push((*other, mine, theirs));
                    }
                    if !out.exits[*other].contains(&(*site, theirs, mine)) {
                        out.exits[*other].push((*site, theirs, mine));
                    }
                }
            }
            // Every pin of the tile whose signal has to come through the
            // tile's own wires, and then the pools those wires form.
            let mut drawn: Vec<(usize, &str, Vec<NodeId>)> = Vec::new();
            for site in sites {
                // This site's entries, which are the only ones a repeat can be.
                let mine = drawn.len();
                for (role, node) in &graph.sites[*site].pins {
                    let Some(pool) = captive_pool(graph, *tile, *node, &through) else {
                        continue;
                    };
                    // A role naming several wires is one connection, and
                    // on an ECP5 both of a RAM's `we` wires come off the
                    // same `LSR1`; recording it once is what it is.
                    if !drawn[mine..]
                        .iter()
                        .any(|(s, r, p)| *s == *site && *r == role && *p == pool)
                    {
                        drawn.push((*site, role.as_str(), pool));
                    }
                }
            }
            // A wire only one bel can reach is that bel's own business. An
            // entry is shared when a wire of its pool is in the pool of an
            // entry of another site, which is a wire two sites' pools hold:
            // found from each wire's sites, where comparing every pool with
            // every other was most of this pass on a die of logic tiles.
            let mut sites_on: FastMap<NodeId, (usize, bool)> = FastMap::default();
            for (site, _, pool) in &drawn {
                for node in pool {
                    let entry = sites_on.entry(*node).or_insert((*site, false));
                    entry.1 |= entry.0 != *site;
                }
            }
            let shared: Vec<bool> = drawn
                .iter()
                .map(|(_, _, pool)| {
                    pool.iter()
                        .any(|n| sites_on.get(n).is_some_and(|(_, two)| *two))
                })
                .collect();
            let mut keep = shared.iter();
            drawn.retain(|_| *keep.next().unwrap_or(&false));
            if drawn.is_empty() {
                continue;
            }
            let mut group = ControlGroup::default();
            let mut too_wide = false;
            for (_, _, pool) in &drawn {
                let mut merged = pool.clone();
                group.pools.retain(|other| {
                    if other.iter().any(|n| pool.contains(n)) {
                        for node in other {
                            if !merged.contains(node) {
                                merged.push(*node);
                            }
                        }
                        false
                    } else {
                        true
                    }
                });
                // The mask below is one bit per wire of a pool, so a pool
                // this wide is not a control budget and is left alone.
                too_wide |= merged.len() > 32;
                merged.sort_unstable();
                group.pools.push(merged);
            }
            if too_wide {
                continue;
            }
            group.sources = group
                .pools
                .iter()
                .map(|pool| {
                    pool.iter()
                        .enumerate()
                        .filter(|(_, node)| {
                            if !graph.incoming(**node).is_empty() {
                                return false;
                            }
                            let on: Vec<(&str, &str)> = sites
                                .iter()
                                .flat_map(|site| {
                                    let site = &graph.sites[*site];
                                    site.pins
                                        .iter()
                                        .filter(|(_, n)| n == *node)
                                        .map(|(role, _)| (site.kind.as_str(), role.as_str()))
                                })
                                .collect();
                            on.iter().any(|pin| driven.contains(pin))
                                || !on.iter().any(|pin| read.contains(pin))
                        })
                        .fold(0u32, |mask, (bit, _)| mask | 1 << bit)
                })
                .collect();
            // The ways through a bel among each pool's wires.
            group.gates = group
                .pools
                .iter()
                .map(|pool| {
                    pool.iter()
                        .enumerate()
                        .filter_map(|(bit, node)| {
                            let at = throughs.nodes.binary_search_by_key(node, |t| t.node).ok()?;
                            let way = throughs.nodes[at];
                            Some((u32::try_from(bit).unwrap_or(u32::MAX), way.site, way.beside))
                        })
                        .collect()
                })
                .collect();
            let index = u32::try_from(out.groups.len()).unwrap_or(u32::MAX);
            if group.gates.iter().any(|g| !g.is_empty()) {
                if out.gated.is_empty() {
                    out.gated = vec![Vec::new(); graph.sites.len()];
                }
                for (pool, gates) in group.gates.iter().enumerate() {
                    let key = (index, u32::try_from(pool).unwrap_or(u32::MAX));
                    for (_, site, _) in gates {
                        let sites =
                            std::iter::once(*site).chain(out.excludes[*site].iter().copied());
                        for at in sites {
                            if !out.gated[at].contains(&key) {
                                out.gated[at].push(key);
                            }
                        }
                    }
                }
            }
            for (site, role, pool) in &drawn {
                let which = group
                    .pools
                    .iter()
                    .position(|p| p.iter().any(|n| pool.contains(n)))
                    .expect("every pool was merged into one of them");
                let mut mask = 0u32;
                for (bit, node) in group.pools[which].iter().enumerate() {
                    if pool.contains(node) {
                        mask |= 1 << bit;
                    }
                }
                let role = role_id(&mut out.roles, role);
                out.captive[*site].push((role, u32::try_from(which).unwrap_or(0), mask));
                if group.entries.len() < group.pools.len() {
                    group.entries.resize(group.pools.len(), Vec::new());
                }
                group.entries[which].push((*site, role, mask));
                if !group.sites.contains(site) {
                    group.sites.push(*site);
                }
                out.site_group[*site] = index;
            }
            out.groups.push(group);
        }
        // Nothing shares a pin and nothing excludes a site, so the only
        // reason to keep any of this is the sterilisation rule.
        if out.roles.is_empty() && exclusions == 0 && out.sterilise_to.is_empty() {
            return SiteRules {
                tiles: std::mem::take(&mut out.tiles),
                ..SiteRules::default()
            };
        }
        let mut base = 0u32;
        out.pool_base = out
            .groups
            .iter()
            .map(|group| {
                let at = base;
                base += u32::try_from(group.pools.len()).unwrap_or(0);
                at
            })
            .collect();
        out.pool_seen = vec![Cell::new(0); base as usize];
        for pin in &netlist.pins {
            if let Some(signal) = pin.signal
                && let Some(role) = out.roles.get(pin.role.as_str())
            {
                out.per_instance[pin.instance].push((*role, signal, pin.output));
            }
        }
        // A shift register whose enable is tied high is relying on its wire
        // reading one, undriven, and a flip-flop's enable in the same slice
        // would put a signal on that wire. So the constant counts as a signal
        // of its own, one all such pins share: `xray::srl` has why.
        //
        // And so does a distributed RAM's constant address or data pin, which
        // the 7-series backend ties after routing (`xray::lutram::wants`): a
        // data bit on `<L>X` or `<L>I` is on a wire a flip-flop of the slice
        // may want too, and a flip-flop given it there finds it held for the
        // tie, with no way in (the N64 RDP, 2026-12-09). A zero is a constant
        // of its own, [`TIED_LOW`], since a wire held low is no wire held high.
        for pin in &netlist.pins {
            let kind = netlist.instances[pin.instance].kind.as_str();
            let srl_enable = pin.role == "ce"
                && pin.constant == Some(crate::logic::Bit::One)
                && matches!(kind, "srl32" | "srl16");
            let lutram = kind == "lutram" || kind.starts_with("lutram_");
            let tied = match pin.constant {
                Some(crate::logic::Bit::One) if srl_enable || lutram => usize::MAX,
                Some(crate::logic::Bit::Zero) if lutram => TIED_LOW,
                _ => continue,
            };
            if pin.signal.is_none()
                && !pin.output
                && let Some(role) = out.roles.get(pin.role.as_str())
            {
                out.per_instance[pin.instance].push((*role, tied, false));
            }
        }
        // A signal nothing drives is a tie on a fixed wire, and may not count on
        // a way through a bel: see `SiteRules::undriven`. The N64 RDP's
        // flip-flops with constant data found their bypass input taken by
        // another signal when this counted the lane's free table as their way
        // in (2026-12-09).
        let tie = |s: &Signal| {
            s.driver.is_none()
                && !s.sinks.is_empty()
                && s.sinks.iter().all(|p| {
                    matches!(
                        netlist.pins[*p].constant,
                        Some(crate::logic::Bit::Zero | crate::logic::Bit::One)
                    )
                })
        };
        if netlist.signals.iter().any(tie) {
            out.undriven = netlist.signals.iter().map(tie).collect();
        }
        out.role_count = out.roles.len();
        if netlist.signals.len() < (1 << 30) {
            out.by_role = vec![0; out.per_instance.len() * out.role_count];
            for (instance, pins) in out.per_instance.iter().enumerate() {
                for (role, signal, drives) in pins {
                    let entry = &mut out.by_role[instance * out.role_count + *role as usize];
                    if *entry == 0 {
                        *entry = match u32::try_from(*signal) {
                            _ if *signal == TIED_LOW => u32::MAX,
                            Ok(signal) => ((signal + 1) << 1) | u32::from(*drives),
                            Err(_) => 1,
                        };
                    }
                }
            }
        }
        out
    }

    /// Nothing in this architecture shares a pin, excludes a site or
    /// sterilises a neighbouring tile, so nothing has to be checked.
    /// Every family but the ECP5 is in this case today, and the checks
    /// below then cost one `is_empty`.
    fn trivial(&self) -> bool {
        self.per_site.is_empty() && self.sterilise_to.is_empty()
    }

    /// Whether `instance` may sit on `site` as far as the sterilisation
    /// rule goes: nothing it would sterilise is occupied, and nothing
    /// that would sterilise it is.
    ///
    /// `after` answers what is on a site once the move being judged has
    /// happened, which is how a swap is judged against where both halves
    /// land rather than against where they came from.
    fn sterile(
        &self,
        instance: usize,
        site: usize,
        after: &impl Fn(usize) -> Option<usize>,
    ) -> bool {
        if self.sterilise_to.is_empty() {
            return true;
        }
        let mine = &self.sterilises[instance];
        if !mine.is_empty()
            && self.sterilise_to[site]
                .iter()
                .any(|(other, offset)| mine.contains(offset) && after(*other).is_some())
        {
            return false;
        }
        !self.sterilise_from[site].iter().any(|(other, offset)| {
            after(*other).is_some_and(|j| self.sterilises[j].contains(offset))
        })
    }

    /// The signal an instance wants on the wire its `role` pin reaches.
    fn signal(&self, instance: usize, role: u32) -> Option<usize> {
        self.signal_driven(instance, role).map(|(s, _)| s)
    }

    /// Whether two outputs whose one way out of the tile is the same wire
    /// can both be placed: unless one of them carries nothing, they must
    /// carry the same signal.
    ///
    /// A signal that never leaves the tile needs no exit: a `LUT6_2`'s
    /// lower half read only by the five-input flip-flop of its lane, which
    /// [`registered_tables`] put there, shares nothing with that
    /// flip-flop's `Q` on the output mux.
    fn exit_shared(&self, a: usize, a_role: u32, b: usize, b_role: u32) -> bool {
        let inside = |signal: usize| self.contained.get(signal).copied().unwrap_or(false);
        match (self.signal(a, a_role), self.signal(b, b_role)) {
            (Some(x), Some(y)) => x == y || inside(x) || inside(y),
            _ => true,
        }
    }

    /// Whether two instances on sites that share a pin agree on the mode
    /// their sites share: in each field of [`slice_mode`], either needs
    /// none, or both the same.
    fn same_mode(&self, a: usize, b: usize) -> bool {
        modes_agree(self.mode[a], self.mode[b])
    }

    /// Marks each signal whose readers are all in its driver's rigid
    /// group, which [`SiteRules::exit_shared`] lets off.
    fn contain(&mut self, netlist: &Netlist, info: &[Placeable], macros: &[Macro]) {
        self.contained = netlist
            .signals
            .iter()
            .map(|signal| {
                let Some(group) = signal
                    .driver
                    .and_then(|d| info[netlist.pins[d].instance].macro_index)
                else {
                    return false;
                };
                macros[group].exact.is_some()
                    && !signal.sinks.is_empty()
                    && signal
                        .sinks
                        .iter()
                        .all(|p| info[netlist.pins[*p].instance].macro_index == Some(group))
            })
            .collect();
    }

    /// [`SiteRules::signal`], and whether the instance drives it.
    fn signal_driven(&self, instance: usize, role: u32) -> Option<(usize, bool)> {
        // A role past the table's is one no pin has; without the test it
        // would read the next instance's entry.
        if self.by_role.is_empty() {
            return self.per_instance[instance]
                .iter()
                .find(|(r, _, _)| *r == role)
                .map(|(_, s, out)| (*s, *out));
        }
        if role as usize >= self.role_count {
            return None;
        }
        match self.by_role[instance * self.role_count + role as usize] {
            0 => None,
            1 => Some((usize::MAX, false)),
            u32::MAX => Some((TIED_LOW, false)),
            entry => Some(((entry >> 1) as usize - 1, entry & 1 == 1)),
        }
    }

    /// Whether `moving` can be applied: every shared pin of every site it
    /// touches is wanted by one signal only, nothing occupies a site it
    /// excludes, and every control pool of every tile it touches can still
    /// give each of its signals a wire of its own.
    ///
    /// `moving` is the whole move, so a swap is judged after both of its
    /// halves have happened rather than against the placement it is leaving.
    fn allows(&self, placement: &Placement, moving: &[(usize, usize)]) -> bool {
        if self.trivial() {
            return true;
        }
        // A carry chain's whole macro moves at once, and every rule below
        // asks this of many sites for every member: scanning the move each
        // time made a 64-bit counter's placement cost ten times another
        // design's of its size. Only a long move pays for the sorting.
        let mut by_site: Vec<(usize, usize)> = Vec::new();
        let mut by_instance: Vec<usize> = Vec::new();
        if moving.len() > SHORT_MOVE {
            by_site.extend(moving.iter().map(|(instance, site)| (*site, *instance)));
            by_site.sort_unstable();
            by_instance.extend(moving.iter().map(|(instance, _)| *instance));
            by_instance.sort_unstable();
        }
        let after = |site: usize| occupant_after(placement, moving, &by_site, &by_instance, site);
        let left = moving.iter().filter_map(|(i, _)| placement.site_of(*i));
        self.judge(moving, &after, left)
    }

    /// [`SiteRules::allows`] for a move `placement` already holds, with
    /// `left` the sites its cells were on before it, in any order.
    ///
    /// The answer is the one `allows` gives on the placement before the
    /// move, since who holds a site once the move has happened is then the
    /// placement's own answer. It is the cheaper question to ask: the
    /// annealer prices a move by making it, and asking `allows` meant
    /// undoing the move to ask and making it again to keep it, and a
    /// sorted search of the move for every site a long one reads.
    fn allows_made(
        &self,
        placement: &Placement,
        moving: &[(usize, usize)],
        left: impl Iterator<Item = usize>,
    ) -> bool {
        if self.trivial() {
            return true;
        }
        self.judge(moving, &|site: usize| placement.instance_at(site), left)
    }

    /// [`SiteRules::allows`] for a group none of whose cells is placed,
    /// such as a macro's members while their new sites are looked for:
    /// the group is put on `placement`, judged by
    /// [`SiteRules::allows_made`], and taken off again, which leaves
    /// `placement` as it was.
    ///
    /// When a cell of the group is placed already, or a site is taken or
    /// named twice, it asks `allows` instead, so the answer is `allows`'s
    /// in every case.
    fn allows_lifted(&self, placement: &mut Placement, group: &[(usize, usize)]) -> bool {
        if self.trivial() {
            return true;
        }
        let mut put = 0;
        for (instance, site) in group {
            if placement.site_of(*instance).is_some() || placement.instance_at(*site).is_some() {
                break;
            }
            placement.place(*instance, *site);
            put += 1;
        }
        let made =
            (put == group.len()).then(|| self.allows_made(placement, group, std::iter::empty()));
        for (instance, _) in &group[..put] {
            placement.unplace(*instance);
        }
        made.unwrap_or_else(|| self.allows(placement, group))
    }

    /// [`SiteRules::allows`]'s rules, with `after` saying who holds a site
    /// once `moving` has happened and `left` the sites its cells leave.
    fn judge(
        &self,
        moving: &[(usize, usize)],
        after: &impl Fn(usize) -> Option<usize>,
        left: impl Iterator<Item = usize>,
    ) -> bool {
        count(|work| &mut work.legality_tests, 1);
        count(
            |work| &mut work.legality_steps,
            moving
                .iter()
                .map(|(_, site)| {
                    u64::try_from(self.excludes[*site].len() + self.per_site[*site].len())
                        .unwrap_or(0)
                })
                .sum(),
        );
        let pinned = moving.iter().all(|(instance, site)| {
            self.excludes[*site]
                .iter()
                .all(|other| after(*other).is_none())
                && self.sterile(*instance, *site, after)
                && self.per_site[*site].iter().all(|(other, start, len)| {
                    after(*other).is_none_or(|neighbour| {
                        let run = *start as usize..(*start + *len) as usize;
                        self.same_mode(*instance, neighbour)
                            && self.pairs[run].iter().all(|(mine, theirs)| {
                                self.signal(*instance, *mine) == self.signal(neighbour, *theirs)
                            })
                    })
                })
                && self.exits[*site].iter().all(|(other, mine, theirs)| {
                    after(*other).is_none_or(|neighbour| {
                        self.exit_shared(*instance, *mine, neighbour, *theirs)
                    })
                })
        });
        if !pinned {
            return false;
        }
        // Every pool a moved cell arrives at **or leaves**. Leaving matters
        // as much as arriving: a lookup table that goes takes its `O6` with
        // it, and the flip-flop beside it that read that `O6` now needs the
        // bypass wire, which a carry's generate may hold. Only the tiles
        // arrived at used to be checked, and a whole tile at that — every
        // pool of it, twenty on a 7-series logic tile, for a move that
        // touches two or three.
        //
        // Each pool is listed once, in the order the cells first touch it,
        // and asked in that order for the first sixteen and in sorted order
        // past them, which is the order the list was asked in when it was a
        // scan of an array of sixteen and a sorted vector for the rest. A
        // mark a pool replaces the scan, which for a macro of a dozen cells,
        // each touching a handful of pools, was a fifth of judging it.
        let mark = self.pool_mark.get().wrapping_add(1);
        self.pool_mark.set(mark);
        if mark == 0 {
            for seen in &self.pool_seen {
                seen.set(0);
            }
            self.pool_mark.set(1);
        }
        let mark = self.pool_mark.get();
        let mut touched = self.touched.take();
        touched.clear();
        for site in moving.iter().map(|(_, s)| *s).chain(left) {
            let group = self.site_group[site];
            // And every pool whose way through a bel a cell here opens or
            // shuts, which a shift register on the table it goes through is
            // without drawing on the pool itself.
            let gated = self.gated.get(site).map_or(&[][..], Vec::as_slice);
            if group == u32::MAX && gated.is_empty() {
                continue;
            }
            let own = self.captive[site]
                .iter()
                .filter(|_| group != u32::MAX)
                .map(|(_, pool, _)| (group, *pool));
            for key in own.chain(gated.iter().copied()) {
                let index = self.pool_base[key.0 as usize] as usize + key.1 as usize;
                let seen = &self.pool_seen[index];
                if seen.get() == mark {
                    continue;
                }
                seen.set(mark);
                touched.push(key);
            }
        }
        if touched.len() > 16 {
            touched[16..].sort_unstable();
        }
        let fits = touched
            .iter()
            .all(|(group, pool)| self.pool_fits(&self.groups[*group as usize], *pool, after));
        self.touched.replace(touched);
        fits
    }

    /// Whether `instance` on `site` would put a signal on a pin shared
    /// with other sites, none of which is taken: it opens the group, and
    /// sets that signal for the cells that come after. False for a site
    /// that shares nothing, and for a cell that uses none of the pins it
    /// shares.
    fn opens(&self, placement: &Placement, instance: usize, site: usize) -> bool {
        if self.trivial() {
            return false;
        }
        let mut uses = false;
        for (other, start, len) in &self.per_site[site] {
            let run = *start as usize..(*start + *len) as usize;
            if !self.pairs[run]
                .iter()
                .any(|(mine, _)| self.signal(instance, *mine).is_some())
            {
                continue;
            }
            if placement.instance_at(*other).is_some() {
                return false;
            }
            uses = true;
        }
        uses
    }

    /// Why `instance` may not take the free `site`, in words, or `None`
    /// when it may: the first rule of [`SiteRules::allows`] that refuses
    /// it, naming the pin. For the error a legaliser that ran out of
    /// sites reports, which was "every one is refused" and left the
    /// question of *which rule* to a debugger.
    fn refusal(&self, placement: &Placement, instance: usize, site: usize) -> Option<String> {
        if self.trivial() {
            return None;
        }
        let after = |at: usize| -> Option<usize> {
            if at == site {
                return Some(instance);
            }
            placement.instance_at(at).filter(|i| *i != instance)
        };
        let name = |role: u32| -> &str {
            self.roles
                .iter()
                .find(|(_, id)| **id == role)
                .map_or("?", |(name, _)| name.as_str())
        };
        if self.excludes[site]
            .iter()
            .any(|other| after(*other).is_some())
        {
            return Some("a site it excludes is taken".to_owned());
        }
        if !self.sterile(instance, site, &after) {
            return Some("it or a block two tiles away would sterilise the other".to_owned());
        }
        for (other, start, len) in &self.per_site[site] {
            let Some(neighbour) = after(*other) else {
                continue;
            };
            if !self.same_mode(instance, neighbour) {
                return Some(
                    "a flip-flop or RAM of another reset kind or clock edge shares its pins"
                        .to_owned(),
                );
            }
            let run = *start as usize..(*start + *len) as usize;
            if let Some((mine, _)) = self.pairs[run].iter().find(|(mine, theirs)| {
                self.signal(instance, *mine) != self.signal(neighbour, *theirs)
            }) {
                return Some(format!(
                    "its `{}` pin is shared and wanted otherwise",
                    name(*mine)
                ));
            }
        }
        for (other, mine, theirs) in &self.exits[site] {
            if let Some(neighbour) = after(*other)
                && !self.exit_shared(instance, *mine, neighbour, *theirs)
            {
                return Some(format!(
                    "its `{}` leaves the tile by a wire another output needs",
                    name(*mine)
                ));
            }
        }
        let group = self.site_group[site];
        if group == u32::MAX {
            return None;
        }
        let group = &self.groups[group as usize];
        for (pool, _) in group.pools.iter().enumerate() {
            let pool = u32::try_from(pool).unwrap_or(u32::MAX);
            if !self.pool_fits(group, pool, &after) {
                let roles: Vec<&str> = self.captive[site]
                    .iter()
                    .filter(|(_, which, _)| *which == pool)
                    .map(|(role, _, _)| name(*role))
                    .collect();
                return Some(format!(
                    "the tile has no wire left for its `{}`",
                    roles.join("`/`")
                ));
            }
        }
        None
    }

    /// Whether one pool of a tile can give each of the signals that want
    /// it a wire of its own.
    ///
    /// The question is a bipartite matching and it is answered as one:
    /// signals on one side, the pool's wires on the other, an edge where a
    /// pin allows that wire. Two pins wanting the *same* signal share a
    /// wire and cost nothing, which is the whole reason a flip-flop may sit
    /// beside a distributed RAM whose write clock it shares; a pin with no
    /// signal on that role — a flip-flop with no reset — asks for nothing.
    fn pool_fits(
        &self,
        group: &ControlGroup,
        pool: u32,
        after: &impl Fn(usize) -> Option<usize>,
    ) -> bool {
        let entries = &group.entries[pool as usize];
        count(
            |work| &mut work.legality_steps,
            u64::try_from(entries.len()).unwrap_or(0),
        );
        // Per signal, the wires every pin reading it would accept, and the
        // source wires it is driven onto; on the stack, since this is asked
        // on every move, and a pool's pins are a handful.
        let mut stack = [(0usize, 0u32, 0u32); 32];
        let mut heap: Vec<(usize, u32, u32)> = Vec::new();
        let mut len = 0usize;
        for (site, role, mask) in entries {
            let Some(instance) = after(*site) else {
                continue;
            };
            let Some((signal, drives)) = self.signal_driven(instance, *role) else {
                continue;
            };
            // A pin the instance drives puts the signal on its wire; one
            // it reads narrows the wires it may come in on. They are kept
            // apart: a lookup table's `O5` and a flip-flop it feeds in the
            // same lane are one signal on two wires, out through the output
            // mux and back through the bypass input.
            let (sinks, driven) = if drives {
                (u32::MAX, *mask)
            } else {
                (*mask & self.reachable(group, pool, signal), 0)
            };
            let spilled = !heap.is_empty();
            let wanted = if spilled {
                &mut heap[..]
            } else {
                &mut stack[..len]
            };
            if let Some((_, allowed, on)) = wanted.iter_mut().find(|(s, _, _)| *s == signal) {
                *allowed &= sinks;
                *on |= driven;
            } else if !spilled && len < stack.len() {
                stack[len] = (signal, sinks, driven);
                len += 1;
            } else {
                if !spilled {
                    heap.extend_from_slice(&stack[..len]);
                }
                heap.push((signal, sinks, driven));
            }
        }
        let wanted = if heap.is_empty() {
            &stack[..len]
        } else {
            &heap[..]
        };
        // A way through a bel that its site shuts carries nothing, as a
        // source carries only its own driver's signal.
        fits(
            wanted,
            group.sources[pool as usize] | self.shut(group, pool, after, &[]),
            group.pools[pool as usize].len(),
        )
    }

    /// The wires of one pool that are a [`RouteThrough`] its site shuts once
    /// `after` has happened, one bit per wire, and every wire of `also` too:
    /// a cell on the site, or on one excluding it, shuts it, unless the way is
    /// `beside` and the cell on the site leaves it room.
    fn shut(
        &self,
        group: &ControlGroup,
        pool: u32,
        after: &impl Fn(usize) -> Option<usize>,
        also: &[u32],
    ) -> u32 {
        let Some(gates) = group.gates.get(pool as usize) else {
            return 0;
        };
        let mut out = 0u32;
        for (bit, site, beside) in gates {
            let open = match after(*site) {
                None => true,
                Some(cell) => *beside && self.room.get(cell).copied().unwrap_or(false),
            } && self.excludes[*site]
                .iter()
                .all(|other| after(*other).is_none());
            if !open || also.contains(bit) {
                out |= 1 << bit;
            }
        }
        out
    }

    /// The wires of one pool `signal` may arrive on, one bit per wire: all of
    /// them, but for a signal nothing drives ([`SiteRules::undriven`]), which
    /// is tied on a fixed wire after routing and cannot come through a bel.
    fn reachable(&self, group: &ControlGroup, pool: u32, signal: usize) -> u32 {
        if !self.undriven.get(signal).copied().unwrap_or(false) {
            return u32::MAX;
        }
        let ways = group
            .gates
            .get(pool as usize)
            .map_or(&[][..], Vec::as_slice);
        !ways.iter().fold(0u32, |mask, (bit, _, _)| {
            mask | 1u32.checked_shl(*bit).unwrap_or(0)
        })
    }

    /// Whether one pool fits once `after` has happened with the wires of
    /// `shut` taken away as well: [`SiteRules::pool_fits`] asked again with
    /// some of its ways through a bel closed.
    fn pool_fits_without(
        &self,
        group: &ControlGroup,
        pool: u32,
        after: &impl Fn(usize) -> Option<usize>,
        shut: &[u32],
    ) -> bool {
        let mut wanted: Vec<(usize, u32, u32)> = Vec::new();
        for (site, role, mask) in &group.entries[pool as usize] {
            let Some(instance) = after(*site) else {
                continue;
            };
            let Some((signal, drives)) = self.signal_driven(instance, *role) else {
                continue;
            };
            let (sinks, driven) = if drives {
                (u32::MAX, *mask)
            } else {
                (*mask & self.reachable(group, pool, signal), 0)
            };
            if let Some((_, allowed, on)) = wanted.iter_mut().find(|(s, _, _)| *s == signal) {
                *allowed &= sinks;
                *on |= driven;
            } else {
                wanted.push((signal, sinks, driven));
            }
        }
        fits(
            &wanted,
            group.sources[pool as usize] | self.shut(group, pool, after, shut),
            group.pools[pool as usize].len(),
        )
    }
}

/// Which of `throughs` a placement needs: for each pool of a tile's wires
/// with a way through a bel open, whether its signals can be given wires
/// without it. A pool that fits with its ways shut needs none of them, and the
/// router is not offered them, as Vivado takes a flip-flop's bypass input
/// before a lookup table; one that does not is given the first way that makes
/// it fit, a way no cell may share before one beside a cell. The nodes come
/// back sorted.
///
/// The question is the placer's own (`SiteRules`), asked of the placement
/// it made, so a way it counted on is a way the router is given.
#[must_use]
pub fn route_throughs_needed(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    throughs: &RouteThroughs,
) -> Vec<NodeId> {
    if throughs.nodes.is_empty() {
        return Vec::new();
    }
    needed_throughs(
        &SiteRules::find_with(netlist, graph, throughs),
        placement,
        throughs,
    )
}

/// [`route_throughs_needed`] with the rules `throughs` gives: the same
/// [`SiteRules::groups`] whatever [`SiteRules::contain`] has marked since,
/// since only [`SiteRules::exit_shared`] reads that.
fn needed_throughs(
    rules: &SiteRules,
    placement: &Placement,
    throughs: &RouteThroughs,
) -> Vec<NodeId> {
    if throughs.nodes.is_empty() {
        return Vec::new();
    }
    let after = |site: usize| placement.instance_at(site);
    let mut out = Vec::new();
    for group in &rules.groups {
        for (pool, gates) in group.gates.iter().enumerate() {
            if gates.is_empty() {
                continue;
            }
            let pool = u32::try_from(pool).unwrap_or(u32::MAX);
            let all: Vec<u32> = gates.iter().map(|(bit, _, _)| *bit).collect();
            if rules.pool_fits_without(group, pool, &after, &all) {
                continue;
            }
            let mut order: Vec<&(u32, usize, bool)> = gates.iter().collect();
            order.sort_by_key(|(bit, _, beside)| (*beside, *bit));
            for (bit, _, _) in order {
                let others: Vec<u32> = all.iter().copied().filter(|b| b != bit).collect();
                if rules.pool_fits_without(group, pool, &after, &others) {
                    out.push(group.pools[pool as usize][*bit as usize]);
                    break;
                }
            }
        }
    }
    out.sort_unstable();
    out
}

/// Whether each of `wanted`'s signals, as `(signal, the wires every pin
/// reading it would accept — all of them when none reads it — the source
/// wires it is driven onto)`, can reach its readers in a pool of `wires`
/// wires whose `sources` carry only what is driven onto them.
///
/// A signal its readers can take off the wire it is driven onto costs no
/// wire more: a lookup table and the flip-flop beside it reading its `O6`.
/// Any other signal with a reader needs a wire of its own that is not a
/// source, since a source carries its own driver's signal or nothing.
fn fits(wanted: &[(usize, u32, u32)], sources: u32, wires: usize) -> bool {
    // A pool is at most 32 wires; this is asked on every move, so it
    // stays on the stack.
    let mut need = [(0usize, 0u32); 32];
    let mut count = 0usize;
    for (signal, readers, driven) in wanted {
        if *readers == u32::MAX || readers & driven != 0 {
            continue;
        }
        if count == wires.min(32) {
            return false;
        }
        need[count] = (*signal, readers & !sources);
        count += 1;
    }
    matchable(&need[..count])
}

/// Whether each signal can be given a wire of its own, as `(signal, the
/// wires it would accept)` with one bit per wire.
///
/// Kuhn's algorithm, which is the textbook one and is exact. The sizes are
/// a tile's: two wires and two signals on an ECP5 logic tile, so the
/// augmenting search never goes more than a step or two deep.
fn matchable(wanted: &[(usize, u32)]) -> bool {
    fn assign(at: usize, wanted: &[(usize, u32)], taken: &mut [usize], seen: &mut u32) -> bool {
        // Only the wires this pin will actually take, not all thirty-two
        // of the mask. A control pool has two wires; walking the whole
        // word was most of what a legality check spent here, and it is
        // asked once per pool per move.
        let mut left = wanted[at].1 & !*seen;
        while left != 0 {
            let wire = left.trailing_zeros();
            let bit = 1u32 << wire;
            left &= !bit;
            *seen |= bit;
            let wire = wire as usize;
            if taken[wire] == usize::MAX || assign(taken[wire], wanted, taken, seen) {
                taken[wire] = at;
                return true;
            }
            // A deeper call may have claimed more wires; honour that.
            left &= !*seen;
        }
        false
    }
    // One signal needs one wire it allows, which is a bit test, and no
    // signals need nothing. Nearly every tile is one of these two.
    match wanted {
        [] => return true,
        [(_, mask)] => return *mask != 0,
        _ => {}
    }
    let mut taken = [usize::MAX; 32];
    for at in 0..wanted.len() {
        let mut seen = 0u32;
        if !assign(at, wanted, &mut taken, &mut seen) {
            return false;
        }
    }
    true
}

/// A rigid group of instances: the anchor and the tile offsets.
struct Macro {
    /// The instance every offset is measured from.
    anchor: usize,
    /// The members, with their offsets from the anchor. For a group held
    /// together by [`Exact`] wiring the offsets are not used and are zero.
    members: Vec<(usize, i32, i32)>,
    /// When the group is held together by dedicated wiring rather than by
    /// an `rloc` constraint: the exact site of every member follows from
    /// the anchor's site, and this says how.
    exact: Option<Exact>,
}

/// Everything the placer knows about one instance beyond the netlist.
#[derive(Clone)]
struct Placeable {
    /// The site it must be on, from a package pin constraint.
    fixed: Option<usize>,
    /// The rectangle it must stay inside.
    region: Option<(Rect, String)>,
    /// The macro it belongs to.
    macro_index: Option<usize>,
    /// The sites it may take, when reachability rules some of them out:
    /// sorted, so membership is a binary search. `None` means every site
    /// of its kind, which is what every cell of every family whose bels
    /// have no global pin gets. See [`confine_to_reachable`].
    allowed: Option<Vec<usize>>,
    /// True when `allowed` is a preference, not a rule: the sites near a
    /// pad that keep an input path within its budget
    /// ([`confine_to_input_budget`]). A cell that finds none of them free
    /// is seated on the nearest legal site of any and reported, where one
    /// confined by reachability has nowhere else it could be routed.
    soft: bool,
}

impl Placeable {
    /// True when this cell may sit on `site`, as far as reachability is
    /// concerned. Free for a cell that is not reachability-constrained.
    fn may_take(&self, site: usize) -> bool {
        self.allowed
            .as_ref()
            .is_none_or(|sites| sites.binary_search(&site).is_ok())
    }
}

/// The stages of a chain of `SRLC32E`s that may cascade inside a slice: each
/// one's `Q31` read by the next one's `D` and nothing else, on one clock and one
/// enable. A lane's cell takes it from the lane above, `D` to `C` to `B` to `A`, and
/// a slice has four, so a chain is cut into runs of up to four **from its end**, as
/// Vivado's `srlc32e_cascade5` has it: the last four share a slice.
fn srl_cascades(netlist: &Netlist) -> Vec<Vec<usize>> {
    let pin = |instance: usize, role: &str| {
        netlist.instances[instance]
            .pins
            .iter()
            .map(|p| &netlist.pins[*p])
            .find(|pin| pin.role == role)
    };
    let same = |a: usize, b: usize, role: &str| match (pin(a, role), pin(b, role)) {
        (Some(x), Some(y)) => x.signal == y.signal && x.constant == y.constant,
        (None, None) => true,
        _ => false,
    };
    let mut next: Vec<Option<usize>> = vec![None; netlist.instances.len()];
    let mut previous: Vec<Option<usize>> = vec![None; netlist.instances.len()];
    for (index, instance) in netlist.instances.iter().enumerate() {
        if instance.kind != "srl32" {
            continue;
        }
        let Some(signal) = pin(index, "q31").and_then(|p| p.signal) else {
            continue;
        };
        let [sink] = netlist.signals[signal].sinks.as_slice() else {
            continue;
        };
        let reader = &netlist.pins[*sink];
        let following = reader.instance;
        if reader.role == "d"
            && following != index
            && netlist.instances[following].kind == "srl32"
            && same(index, following, "clk")
            && same(index, following, "ce")
            && netlist.gate_inverted.get(index) == netlist.gate_inverted.get(following)
        {
            next[index] = Some(following);
            previous[following] = Some(index);
        }
    }
    let mut out = Vec::new();
    for start in 0..netlist.instances.len() {
        if previous[start].is_some() || next[start].is_none() {
            continue;
        }
        let mut chain = vec![start];
        let mut at = start;
        while let Some(following) = next[at] {
            chain.push(following);
            at = following;
        }
        let first = chain.len() % 4;
        if first > 0 {
            out.push(chain[..first].to_vec());
        }
        out.extend(chain[first..].chunks(4).map(<[usize]>::to_vec));
    }
    out
}

/// Holds a shift register whose last bit leaves its slice to the sites it can
/// leave from.
///
/// A slice lets that bit out of its `A` lane only (`xray::srl`), so a cell whose
/// `Q31` is read by anything but the next cell of its run ([`srl_cascades`]) sits
/// there. This is the one kind whose lanes differ, and every other cell pays one
/// comparison of a kind's name.
fn confine_to_pins(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    info: &mut [Placeable],
) {
    let mut inside: HashSet<usize> = HashSet::new();
    for run in srl_cascades(netlist) {
        inside.extend(run.iter().take(run.len() - 1).copied());
    }
    for (index, instance) in netlist.instances.iter().enumerate() {
        if !matches!(instance.kind.as_str(), "srl32" | "srl16") || inside.contains(&index) {
            continue;
        }
        let wanted = instance.pins.iter().any(|p| {
            let pin = &netlist.pins[*p];
            pin.role == "q31" && pin.signal.is_some()
        });
        if wanted && let Some(sites) = sites_by_kind.get(&instance.kind) {
            info[index].allowed = Some(
                sites
                    .iter()
                    .copied()
                    .filter(|site| {
                        let bel = &graph.sites[*site].bel;
                        bel.ends_with("ASRL32") || bel.ends_with("ASRL16")
                    })
                    .collect(),
            );
        }
    }
}

/// Places `netlist` on `graph`.
///
/// The steps are the ones in the module docs: analytic solve, legalise,
/// anneal. `constraints` decides what is fixed and what is confined;
/// `device` is only needed to relate a package pin to the architecture's
/// pin map.
///
/// # Errors
///
/// Every variant of [`PlaceError`] except the netlist ones, which
/// [`Netlist::build`] has already reported.
pub fn place(
    netlist: &Netlist,
    arch: &Arch,
    graph: &RoutingGraph,
    constraints: &Constraints,
    options: &PlaceOptions,
) -> Result<(Placement, PlacementReport), PlaceError> {
    place_keeping_rules(netlist, arch, graph, constraints, options)
        .map(|(placement, report, _)| (placement, report))
}

/// What [`refine_bels`] needs of the placement it refines that [`place`]
/// found before placing anything: which cells a constraint or dedicated wiring
/// holds, the rules of the fabric's sites, and the sites by kind. Kept by
/// [`place_keeping_rules`], since finding them again is a pass over every site
/// of the die.
pub struct BelRules {
    info: Vec<Placeable>,
    shared: SiteRules,
    sites_by_kind: BTreeMap<String, Vec<usize>>,
}

impl fmt::Debug for BelRules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BelRules")
            .field("instances", &self.info.len())
            .finish_non_exhaustive()
    }
}

/// [`place`], and with [`PlaceOptions::bel_delays`] the [`BelRules`]
/// [`refine_bels`] takes.
///
/// # Errors
///
/// As [`place`].
pub fn place_keeping_rules(
    netlist: &Netlist,
    arch: &Arch,
    graph: &RoutingGraph,
    constraints: &Constraints,
    options: &PlaceOptions,
) -> Result<(Placement, PlacementReport, Option<BelRules>), PlaceError> {
    let mut report = PlacementReport {
        off_fabric: netlist.off_fabric.len(),
        ..PlacementReport::default()
    };
    WORK.with(|cell| cell.set(PlaceWork::default()));
    let mut sites_by_kind: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, site) in graph.sites.iter().enumerate() {
        sites_by_kind
            .entry(site.kind.clone())
            .or_default()
            .push(index);
    }
    for (kind, needed) in netlist.kind_counts() {
        let available = sites_by_kind.get(&kind).map_or(0, Vec::len);
        report.usage.push((kind.clone(), needed, available));
        if needed > available {
            return Err(PlaceError::NoSites {
                kind,
                needed,
                available,
            });
        }
    }

    let mut info: Vec<Placeable> = (0..netlist.instances.len())
        .map(|_| Placeable {
            fixed: None,
            region: None,
            macro_index: None,
            allowed: None,
            soft: false,
        })
        .collect();
    confine_to_pins(netlist, graph, &sites_by_kind, &mut info);
    fix_pins(netlist, arch, graph, &mut info, &mut report)?;
    report.fixed += follow_fixed_ends(netlist, graph, &sites_by_kind, &mut info);
    apply_regions(netlist, graph, constraints, &mut info);
    // After the pin constraints and the regions, because both of them
    // narrow where the *other* end of a global signal can be, and before
    // legalisation, because the answer is a constraint on every site this
    // pass or the annealer may choose.
    confine_to_reachable(netlist, graph, &sites_by_kind, &mut info, &mut report)?;
    confine_to_roads(
        netlist,
        graph,
        &sites_by_kind,
        &mut info,
        &options.clock_roads,
    );
    confine_regional_clocks(netlist, graph, &sites_by_kind, &mut info, options)?;
    if let Some(timing) = &options.timing {
        confine_to_input_budget(netlist, graph, &sites_by_kind, &mut info, timing);
    }
    let mut macros = build_macros(netlist, constraints, &mut info);
    let mut local = Vec::new();
    let clusters = build_clusters(
        netlist,
        graph,
        &sites_by_kind,
        &mut info,
        macros.len(),
        options.memory_packing,
        &mut local,
    );
    report.local = vec![false; netlist.pins.len()];
    for pin in local {
        report.local[pin] = true;
    }
    report.dedicated = clusters.len();
    macros.extend(clusters);
    report.macros = (
        macros.len(),
        macros.iter().map(|m| m.members.len()).sum::<usize>(),
    );

    let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
    let mut shared = SiteRules::find_with(netlist, graph, &options.route_throughs);
    shared.contain(netlist, &info, &macros);
    let mut positions = solve_analytic(netlist, graph, &info, options);
    let dense = dense_kinds(netlist, graph, &info, &macros, &sites_by_kind, &shared);
    // A design dense enough to spread is placed globally instead: see
    // `global_place` for what one solve and one spread did to it.
    report.spread = if dense.is_empty() && !options.global_always {
        dense
    } else {
        let (global, spread) = global_place(
            netlist,
            graph,
            &info,
            &macros,
            &sites_by_kind,
            options.timing.as_ref(),
            dense.is_empty(),
        );
        positions = global;
        spread
    };
    // Cells a region confines are seated among the rest, by target, and
    // only if that leaves one of them no site are they seated first:
    // see `legalise`.
    let outside = match legalise(
        netlist,
        graph,
        &info,
        &macros,
        &positions,
        &sites_by_kind,
        &shared,
        &mut placement,
        false,
    ) {
        Err(
            PlaceError::RegionTooSmall { .. }
            | PlaceError::RegionRefused { .. }
            | PlaceError::NoDedicatedRun {
                region: Some(_), ..
            },
        ) => {
            placement = Placement::new(netlist.instances.len(), graph.sites.len());
            legalise(
                netlist,
                graph,
                &info,
                &macros,
                &positions,
                &sites_by_kind,
                &shared,
                &mut placement,
                true,
            )?
        }
        other => other?,
    };
    clashed(netlist, graph, &placement, "seating the cells")?;
    report.outside_budget = outside
        .iter()
        .map(|i| netlist.instances[*i].name.clone())
        .collect();
    report.displacement = displacement(graph, &info, &positions, &placement, |_| true);
    report.block_displacement = displacement(graph, &info, &positions, &placement, |i| {
        is_block(&netlist.instances[i].kind)
    });
    confine_hierarchy(netlist, graph, constraints, &placement, &mut info);
    report.confined = info.iter().filter(|i| i.region.is_some()).count();
    report.hpwl_before = hpwl(netlist, graph, &placement);
    report.hpwl_after = report.hpwl_before;

    // Each walk from the same legalised placement, and the one whose last
    // estimate is the earliest kept: see `PlaceOptions::walks`.
    let walks = options.walks.max(1);
    let periods = options
        .timing
        .as_ref()
        .map_or(&[][..], |t| t.periods.as_slice());
    let start = (walks > 1).then(|| (placement.clone(), report.clone()));
    let mut kept: Option<(Option<Vec<u64>>, u64, Placement, PlacementReport)> = None;
    for walk in 0..walks {
        let (mut walked, mut walked_report) = match &start {
            Some((placed, reported)) => (placed.clone(), reported.clone()),
            None => (
                std::mem::replace(&mut placement, Placement::new(0, 0)),
                std::mem::take(&mut report),
            ),
        };
        let estimate = refine_walk(
            netlist,
            graph,
            &info,
            &macros,
            &sites_by_kind,
            &shared,
            options,
            u64::from(walk),
            &mut walked,
            &mut walked_report,
        )?;
        let wirelength = walked_report.hpwl_after;
        let better = kept
            .as_ref()
            .is_none_or(|(least, shortest, _, _)| match (&estimate, least) {
                (Some(now), Some(least)) => prefer_timing(periods, now, least),
                _ => wirelength < *shortest,
            });
        if better {
            if walks > 1 {
                walked_report.kept_walk = Some((walk, walks));
            }
            kept = Some((estimate, wirelength, walked, walked_report));
        }
    }
    if let Some((_, _, walked, walked_report)) = kept {
        placement = walked;
        report = walked_report;
    }
    if !options.clock_regions.is_empty() {
        report.clock_moves = relieve_clock_regions(
            netlist,
            graph,
            &info,
            &sites_by_kind,
            &shared,
            options,
            &mut placement,
        );
    }
    seat_buffer_chains(netlist, graph, &sites_by_kind, &info, &mut placement);
    seat_usual_places(netlist, graph, &info, &macros, &shared, &mut placement);
    clashed(
        netlist,
        graph,
        &placement,
        "relieving clock regions and seating buffer chains",
    )?;
    if !options.clock_regions.is_empty() {
        let load = ClockLoad::new(
            netlist,
            graph,
            &placement,
            &options.clock_regions,
            options.clock_region_lines,
        );
        let most = load.clocks.iter().copied().max().unwrap_or(0);
        let over = load
            .clocks
            .iter()
            .filter(|c| **c > options.clock_region_lines)
            .count();
        report.clock_regions = Some((most, over));
        if most > options.clock_region_lines
            && let Some(region) = load.clocks.iter().position(|c| *c == most)
        {
            let mut clocks: Vec<(String, u32)> = load
                .readers
                .iter()
                .filter(|((r, _), _)| usize::from(*r) == region)
                .map(|((_, signal), n)| (netlist.signals[*signal].name.clone(), *n))
                .collect();
            clocks.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
            report.busiest_region = clocks;
        }
    }
    report.work = WORK.with(Cell::get);
    report.route_throughs_needed = needed_throughs(&shared, &placement, &options.route_throughs);
    let problems = audit(netlist, graph, &placement, &shared, &info);
    if !problems.is_empty() {
        return Err(PlaceError::Illegal { problems });
    }
    let rules = options.bel_delays.as_ref().map(|_| BelRules {
        info,
        shared,
        sites_by_kind,
    });
    Ok((placement, report, rules))
}

/// The worst fraction of a clock period used by any late path. A domain
/// that meets its period contributes one, as does an unconstrained design.
pub(super) fn worst_period_ratio(periods_ns: &[f64], longest_ps: &[u64]) -> f64 {
    periods_ns
        .iter()
        .zip(longest_ps)
        .filter(|(period, _)| **period > 0.0)
        .map(|(period, path)| *path as f64 / (period * 1000.0))
        .fold(1.0, f64::max)
}

/// Compare two placement or routing estimates, each with one longest
/// path in picoseconds per clock. Prefer the smaller worst fractional
/// period violation. On a tie, compare the product of delay ratios
/// across the domains timed in both estimates. This avoids depending
/// on the last bit of a platform logarithm.
#[must_use]
pub fn prefer_timing(periods_ns: &[f64], a: &[u64], b: &[u64]) -> bool {
    let left = worst_period_ratio(periods_ns, a);
    let right = worst_period_ratio(periods_ns, b);
    if left != right {
        return left < right;
    }
    a.iter()
        .zip(b)
        .filter(|(a, b)| **a > 0 && **b > 0)
        .map(|(a, b)| *a as f64 / *b as f64)
        .product::<f64>()
        < 1.0
}

/// What improves a legalised placement, the wirelength stage and then each
/// timing round, as the walk numbered `walk` makes it ([`PlaceOptions::walks`]).
/// Returns the last estimate's longest path of each domain, in picoseconds,
/// or `None` when the placement is not timed.
#[allow(clippy::too_many_arguments, reason = "the annealer's whole state")]
fn refine_walk(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    macros: &[Macro],
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    shared: &SiteRules,
    options: &PlaceOptions,
    walk: u64,
    placement: &mut Placement,
    report: &mut PlacementReport,
) -> Result<Option<Vec<u64>>, PlaceError> {
    if options.anneal {
        improve(
            netlist,
            graph,
            info,
            macros,
            sites_by_kind,
            shared,
            options,
            &Weights::default(),
            placement,
            walk,
            report,
        );
        clashed(netlist, graph, placement, "annealing")?;
        report.hpwl_after = hpwl(netlist, graph, placement);
    }
    // The timing the rounds estimate with: the options', and which
    // connections the groups above make on the fabric's own wires.
    let mut estimate = None;
    let mut local_timing = options.timing.as_ref().map(|timing| PlaceTiming {
        local: report.local.clone(),
        ..timing.clone()
    });
    if let Some(timing) = local_timing.as_mut() {
        let order = timing_order(netlist, timing);
        // The clock's arrival in tiles of wire, which is what the pull
        // weighs a connection's distance in.
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a few tiles, which f32 holds"
        )]
        let clock_tiles: Vec<f32> = if timing.wire.1 > 0.0 {
            timing
                .clock
                .iter()
                .map(|t| (f64::from(*t) / timing.wire.1) as f32)
                .collect()
        } else {
            Vec::new()
        };
        // And each site's register's launch over the earliest's, the same
        // way: see `PlaceTiming::bel_launch`.
        let earliest = timing
            .bel_launch
            .iter()
            .copied()
            .filter(|t| t.is_finite())
            .fold(f32::INFINITY, f32::min);
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a few tiles, which f32 holds"
        )]
        let launch_tiles: Vec<f32> = if timing.wire.1 > 0.0 && earliest.is_finite() {
            timing
                .bel_launch
                .iter()
                .map(|t| (f64::from(*t - earliest) / timing.wire.1) as f32)
                .collect()
        } else {
            Vec::new()
        };
        // Each round refines the last: a narrow window and a cool start,
        // so that the weights move the critical cells and the rest stays
        // where the wirelength placement put it.
        let refine = PlaceOptions {
            start_window: Some(TIMING_WINDOW),
            // Only the wirelength stage displaces: a macro that displaces
            // single cells in a timing round is a larger step than the round
            // is for, and measured so it routed later (`PlaceOptions::displace`).
            displace: false,
            start_acceptance: Some(TIMING_ACCEPTANCE),
            move_effort: options.round_effort.unwrap_or(options.move_effort),
            timing: None,
            ..options.clone()
        };
        let mut held = info.to_vec();
        for (instance, place) in held.iter_mut().enumerate() {
            if timing.frozen.get(instance).copied().unwrap_or(false)
                && let Some(site) = placement.site_of(instance)
            {
                place.allowed = Some(vec![site]);
            }
        }
        // Only timing rounds are eligible. A good initial wirelength
        // placement must not hide an improvement over the last round.
        let mut best: Option<(Vec<u64>, usize, Placement)> = None;
        let mut extra = Vec::new();
        for n in 0..timing.rounds.saturating_add(options.focus_rounds) {
            timing.skew_from(placement);
            timing.launch_from(netlist, placement);
            // The weights from the line, the estimate from the curve: see
            // `PlaceOptions::wire_curve`.
            let (critical, round) = estimate_timing(netlist, graph, placement, timing, &order);
            let round = match &options.wire_curve {
                Some(curve) => {
                    estimate_timing_by(netlist, graph, placement, timing, &order, Some(curve)).1
                }
                None => round,
            };
            if options.best_round
                && !report.timing.is_empty()
                && best.as_ref().is_none_or(|(least, _, _)| {
                    prefer_timing(&timing.periods, &round.longest_ps, least)
                })
            {
                best = Some((
                    round.longest_ps.clone(),
                    report.timing.len(),
                    placement.clone(),
                ));
            }
            report.timing.push(TimingRound {
                hpwl: hpwl(netlist, graph, placement),
                ..round
            });
            let mut pins = connection_weights(&critical.pins, timing);
            if n >= timing.rounds {
                extra.resize(pins.len(), 0);
                focus_weights(&mut pins, &critical.pins, &mut extra);
            }
            let weights = Weights {
                nets: vec![16; netlist.signals.len()],
                pins,
                clock: clock_tiles.clone(),
                launch: launch_tiles.clone(),
            };
            if options.anneal {
                let before = placement.clone();
                improve(
                    netlist,
                    graph,
                    &held,
                    macros,
                    sites_by_kind,
                    shared,
                    &refine,
                    &weights,
                    placement,
                    walk,
                    report,
                );
                clashed(netlist, graph, placement, "annealing for time")?;
                // A round that leaves every cell where it was found nothing
                // the next would start from anywhere else: the same
                // placement, so the same weights. On an Apple II for the
                // Basys 3 the second and third rounds each did exactly
                // that, a third of the placement's time apiece; on the
                // ChipWhisperer-Husky Plus every round moves something,
                // and all three run as before.
                // A focus round can change the weights even if the
                // previous round left every cell where it was.
                if options.focus_rounds == 0 && *placement == before {
                    break;
                }
            }
        }
        timing.skew_from(placement);
        timing.launch_from(netlist, placement);
        let (_, round) = estimate_timing_by(
            netlist,
            graph,
            placement,
            timing,
            &order,
            options.wire_curve.as_ref(),
        );
        let last = round.longest_ps.clone();
        report.timing.push(TimingRound {
            hpwl: hpwl(netlist, graph, placement),
            ..round
        });
        // The first estimate is the wirelength placement's, before any
        // round weighed a path, and is never the one kept: a placement no
        // round touched is what `timing: None` asks for.
        estimate = Some(last);
        if let Some((least, at, kept)) = best
            && estimate
                .as_ref()
                .is_some_and(|last| prefer_timing(&timing.periods, &least, last))
        {
            *placement = kept;
            report.kept_round = Some(at);
            estimate = Some(least);
        }
        report.hpwl_after = hpwl(netlist, graph, placement);
    }
    Ok(estimate)
}

/// The pass that gives the cells on late paths other bels of their tiles
/// ([`BelDelays`]), on a placement [`place_keeping_rules`] made and a route of
/// it: each connection between two tiles taken at `routed`, its routed delay by
/// sink pin in nanoseconds, and each inside one at its best way. `rules` are
/// what [`place_keeping_rules`] kept, and `timing` the placement's, as the
/// route timed it. Returns what the pass did and the ways through a bel the
/// moved placement needs ([`PlacementReport::route_throughs_needed`]); a pass
/// with no [`PlaceOptions::bel_delays`] moves nothing.
///
/// A cell is moved only where the rules [`place`] placed it by allow.
///
/// # Errors
///
/// [`PlaceError::Clash`] and [`PlaceError::Illegal`] when the moved placement
/// breaks a rule the one given did not, which every move is checked against
/// before it is made.
pub fn refine_bels(
    netlist: &Netlist,
    graph: &RoutingGraph,
    rules: &BelRules,
    options: &PlaceOptions,
    timing: &PlaceTiming,
    routed: &[f64],
    placement: &mut Placement,
) -> Result<(BelReport, Vec<NodeId>), PlaceError> {
    let BelRules {
        info,
        shared,
        sites_by_kind,
    } = rules;
    let mut report = BelReport::default();
    if let Some(delays) = options.bel_delays.as_ref() {
        let before = audit(netlist, graph, placement, shared, info);
        let mut timing = timing.clone();
        report = bels::detail(
            netlist,
            graph,
            info,
            shared,
            sites_by_kind,
            &mut timing,
            delays,
            routed,
            placement,
        );
        clashed(netlist, graph, placement, "giving cells other bels")?;
        let problems: Vec<String> = audit(netlist, graph, placement, shared, info)
            .into_iter()
            .filter(|p| !before.contains(p))
            .collect();
        if !problems.is_empty() {
            return Err(PlaceError::Illegal { problems });
        }
    }
    Ok((
        report,
        needed_throughs(shared, placement, &options.route_throughs),
    ))
}

/// [`PlaceError::Clash`] for the first cell `placement` was told to put on
/// a site another held, which it records rather than panicking over: see
/// [`Clash`]. Asked after each stage of [`place`], so that what the error
/// names is what the stage did.
fn clashed(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    stage: &'static str,
) -> Result<(), PlaceError> {
    let Some(clash) = placement.clash() else {
        return Ok(());
    };
    let name = |instance: usize| {
        netlist
            .instances
            .get(instance)
            .map_or_else(|| format!("instance {instance}"), |i| i.name.clone())
    };
    Err(PlaceError::Clash {
        cell: name(clash.instance),
        site: graph
            .sites
            .get(clash.site)
            .map_or_else(|| format!("site {}", clash.site), |s| s.name.clone()),
        occupant: name(clash.occupant),
        stage,
    })
}

/// Every rule of the fabric's sites the finished `placement` breaks, in
/// words: [`shared_exits`], then each placed cell put to
/// [`SiteRules::refusal`] on its own site. Empty for a legal placement.
/// A cell a constraint put where it is is not asked: a pad is where the
/// board has it, and the site rules are not what decided it.
///
/// Every move the placer makes is judged by the same rules before it is
/// made, so for the placer's own output this should find nothing. It is
/// asked anyway because a wrong placement is otherwise found late or not
/// at all: by the router after a hundred passes over one wire, or by
/// Vivado, or by nothing, when the route finishes on a wire the rule was
/// wrong about. And [`shared_exits`] is the exact form of a rule the
/// placer asks only roughly.
fn audit(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    shared: &SiteRules,
    info: &[Placeable],
) -> Vec<String> {
    let mut problems: Vec<String> = shared_exits(netlist, graph, placement)
        .into_iter()
        .map(|exit| {
            format!(
                "`{}` (`{}`) and `{}` (`{}`) both have to leave the tile by `{}`, their \
                 only way out",
                exit.pins[0], exit.signals[0], exit.pins[1], exit.signals[1], exit.wire
            )
        })
        .collect();
    for (instance, cell) in netlist.instances.iter().enumerate() {
        let Some(site) = placement.site_of(instance) else {
            continue;
        };
        if info[instance].fixed.is_some() {
            continue;
        }
        if let Some(why) = shared.refusal(placement, instance, site) {
            problems.push(format!(
                "`{}` on `{}`: {why}",
                cell.name, graph.sites[site].name
            ));
        }
    }
    problems
}

/// Takes clocks out of the clock regions asked for more than their lines
/// ([`PlaceOptions::clock_regions`]), returning how many cells it moved.
///
/// The anneal charges for such a region but cannot always leave one: by
/// its last temperatures it moves a cell a tile or two, and a clock read
/// by one table beside a pad — on the ChipWhisperer-Husky Plus each of the
/// user I/O PLL's four outputs drives one table in front of its pin — is
/// taken out of a region only by moving that table into the next one,
/// tens of rows away. So here, for each region past its lines, the clock
/// of the fewest readers there goes: each reader to the nearest free site
/// it may take in a region with lines to spare for every clock it reads.
/// A clock some reader of which cannot move stays, and the next is tried.
/// Deterministic: regions, clocks and sites are visited in a fixed order.
fn relieve_clock_regions(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    shared: &SiteRules,
    options: &PlaceOptions,
    placement: &mut Placement,
) -> usize {
    let mut load = ClockLoad::new(
        netlist,
        graph,
        placement,
        &options.clock_regions,
        options.clock_region_lines,
    );
    let lines = options.clock_region_lines;
    let mut moved = 0;
    for region in 0..load.clocks.len() {
        let region = u16::try_from(region).unwrap_or(NO_CLOCK_REGION);
        let mut refused: HashSet<usize> = HashSet::new();
        while load.clocks[usize::from(region)] > lines {
            // The clock of the fewest readers here not yet refused.
            let mut here: Vec<(u32, usize)> = load
                .readers
                .iter()
                .filter(|((r, signal), _)| *r == region && !refused.contains(signal))
                .map(|((_, signal), n)| (*n, *signal))
                .collect();
            here.sort_unstable();
            let Some((_, clock)) = here.first().copied() else {
                break;
            };
            let readers: Vec<usize> = (0..netlist.instances.len())
                .filter(|i| load.globals[*i].contains(&clock))
                .filter(|i| {
                    placement.site_of(*i).is_some_and(|site| {
                        let (x, y) = graph.sites[site].tile;
                        load.region_at(x, y) == Some(region)
                    })
                })
                .collect();
            // Every reader's move, worked out before any is made.
            let mut plan: Vec<(usize, usize)> = Vec::new();
            let mut taken: HashSet<usize> = HashSet::new();
            let possible = readers.iter().all(|reader| {
                let place = &info[*reader];
                if place.fixed.is_some() || place.macro_index.is_some() {
                    return false;
                }
                let Some(from) = placement.site_of(*reader) else {
                    return false;
                };
                let origin = graph.sites[from].tile;
                let kind = &netlist.instances[*reader].kind;
                let best = sites_by_kind.get(kind).and_then(|sites| {
                    sites
                        .iter()
                        .copied()
                        .filter(|site| {
                            placement.instance_at(*site).is_none() && !taken.contains(site)
                        })
                        .filter(|site| place.may_take(*site))
                        .filter(|site| {
                            let (x, y) = graph.sites[*site].tile;
                            place
                                .region
                                .as_ref()
                                .is_none_or(|(rect, _)| rect.holds(x, y))
                                && load.region_at(x, y).is_some_and(|to| {
                                    to != region && load.has_room(to, &load.globals[*reader])
                                })
                        })
                        .filter(|site| shared.allows(placement, &[(*reader, *site)]))
                        .min_by_key(|site| (manhattan(origin, graph.sites[*site].tile), *site))
                });
                match best {
                    Some(site) => {
                        taken.insert(site);
                        plan.push((*reader, site));
                        true
                    }
                    None => false,
                }
            });
            if !possible || plan.is_empty() {
                refused.insert(clock);
                continue;
            }
            for (reader, site) in plan {
                if let Some(from) = placement.site_of(reader) {
                    let (x, y) = graph.sites[from].tile;
                    load.leave(reader, x, y);
                }
                placement.unplace(reader);
                placement.place(reader, site);
                let (x, y) = graph.sites[site].tile;
                load.arrive(reader, x, y);
                moved += 1;
            }
        }
    }
    moved
}

/// Puts a cell that has two places in one tile on its usual one, as Vivado
/// does, where that moves nothing out of the tile.
///
/// A bel whose name is another's of the same kind and tile with `_LO`
/// after it is that one's second place: `xray::lutram` declares a
/// `RAM32X1D` on a `SLICEM`'s upper halves (`O6`, `INIT[63:32]`) and a
/// second on its lower (`O5`, `INIT[31:0]`). The anneal sees no
/// difference between the two, since both are in one tile, so which a
/// lone cell lands on is a draw, and since 2026-12-12 (`Refine::Wander`
/// annealing first, then `Refine::Sweep`) two of
/// `tests/fpga_xray_lutram_vivado.rs`'s designs drew the lower. Both
/// read the half they were written into, so nothing was wrong but the
/// bits against Vivado's: a lone one Vivado puts on the upper place,
/// and of two in one slice the first of the memory's bits, which in a
/// netlist here is the earlier cell (`mem32x2init`, the one design that
/// has two with contents to tell them apart). So after the anneal a cell
/// on a second place moves to the usual one when that is free, and two
/// sharing the pair change places when the later one is on the usual.
///
/// Each moves with the cells dedicated wiring holds beside it (its
/// registered output, `registered_tables`), which follow it from the
/// lower half's five-input flip-flop to the lane's own, and a single
/// cell in their way takes the site they leave ([`displaced`]). Every
/// site involved is in the one tile, so the wirelength is unchanged. A
/// move the site rules refuse, or a group not led by the cell, is left
/// as it was. The rules do refuse some: the upper place is written from
/// the slice's `CX` and `DX` and the lower from `DI`, so in a tile whose
/// flip-flops take every bypass input the lower place is the only one
/// there is room for (`ram32x1d_dpo`, whose fourteen flip-flops all sit
/// in the RAM's tile). Making room would move a flip-flop to
/// another tile, which costs wire, so it is not done; the lutram suite
/// holds such a slice to Vivado's mirrored, and only where its bits show
/// the lower half is what is read. Returns how many cells moved.
fn seat_usual_places(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    macros: &[Macro],
    shared: &SiteRules,
    placement: &mut Placement,
) -> usize {
    let mut usual_of: HashMap<(u32, u32, &str), usize> = HashMap::new();
    for (index, site) in graph.sites.iter().enumerate() {
        usual_of.insert((site.tile.0, site.tile.1, site.bel.as_str()), index);
    }
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (index, site) in graph.sites.iter().enumerate() {
        let Some(usual) = site.bel.strip_suffix("_LO") else {
            continue;
        };
        if let Some(&at) = usual_of.get(&(site.tile.0, site.tile.1, usual))
            && graph.sites[at].kind == site.kind
        {
            pairs.push((at, index));
        }
    }
    // The cells a cell's group puts on `site` with it, or `None` when the
    // group is not one the cell leads by dedicated wiring alone.
    let carried = |cell: usize, site: usize| -> Option<Move> {
        let mut out = vec![(cell, site)];
        let Some(m) = info[cell].macro_index else {
            return Some(out);
        };
        let exact = macros[m].exact.as_ref()?;
        if macros[m].members.len() != exact.links.len() + 1 {
            return None;
        }
        for (driver, sink, relation) in &exact.links {
            if *driver != cell {
                return None;
            }
            out.push((*sink, relation.sink_of.get(site)?));
        }
        Some(out)
    };
    let movable = |cell: usize| info[cell].fixed.is_none() && info[cell].region.is_none();
    let mut moved = 0;
    for (usual, second) in pairs {
        let (Some(low), high) = (placement.instance_at(second), placement.instance_at(usual))
        else {
            continue;
        };
        if high.is_some_and(|high| high < low) || !movable(low) || !info[low].may_take(usual) {
            continue;
        }
        let Some(mut candidate) = carried(low, usual) else {
            continue;
        };
        if let Some(high) = high {
            if !movable(high) || !info[high].may_take(second) {
                continue;
            }
            let Some(other) = carried(high, second) else {
                continue;
            };
            candidate.extend(other);
        }
        let members = candidate.len();
        let Some(candidate) = displaced(netlist, graph, info, shared, placement, candidate) else {
            continue;
        };
        let tile = graph.sites[usual].tile;
        if candidate[members..]
            .iter()
            .any(|(cell, _)| !displaceable(info, *cell))
            || candidate
                .iter()
                .any(|(cell, site)| graph.sites[*site].tile != tile || !info[*cell].may_take(*site))
        {
            continue;
        }
        for (cell, _) in &candidate {
            placement.unplace(*cell);
        }
        for (cell, site) in &candidate {
            placement.place(*cell, *site);
        }
        moved += candidate.len();
    }
    moved
}

/// Moves global buffers that feed one another to sites the first's output
/// reaches the second's input from directly.
///
/// A global buffer's output reaches another buffer's input only through
/// the cascade between neighbouring buffers — on a 7-series,
/// `CLK_BUFG_R_FBG_OUT<n>` into the next one's `I0` — or else over general
/// routing, or through a free buffer between the two configured to pass
/// the clock on. Placed apart, the router takes general routing: on the
/// ChipWhisperer-Husky Plus a logic analyser's two output buffers were
/// joined by 164 pips, and its third clock multiplexer took the trace
/// clock over 401 pips and 24.8 ns, and neither clock worked on the part.
/// No placement cost sees it: the buffers sit in one column and their
/// wirelength is nothing. So after the anneal, each join of one buffer's
/// output to another's input is made one hop where it can be — a site
/// whose output pin reaches the next's input over bit-less pips and
/// programmable ones that never leave the first buffer's tile, which is
/// what the graph says a cascade is.
/// An unmet join moves one of its ends to a free site, honouring its
/// allowed sites, and only if every join already met at that end stays
/// met. One join at a time and not a seating of every join at once: on
/// the Plus nine buffers are joined by eight, one of them to three others,
/// and a site has two neighbours, so no seating meets them all and a
/// search for one moved nothing. Returns how many moves were made.
fn seat_buffer_chains(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    info: &[Placeable],
    placement: &mut Placement,
) -> usize {
    let Some(sites) = sites_by_kind.get("gb") else {
        return 0;
    };
    // The joins: (driving buffer, its output's role, driven buffer, the
    // input's role).
    let mut joins: Vec<(usize, String, usize, String)> = Vec::new();
    for (sink, inst) in netlist.instances.iter().enumerate() {
        if inst.kind != "gb" {
            continue;
        }
        for pin in &inst.pins {
            let pin = &netlist.pins[*pin];
            if pin.output || !(pin.role == "i" || pin.role == "i1") {
                continue;
            }
            let Some(driver) = pin.signal.and_then(|s| netlist.signals[s].driver) else {
                continue;
            };
            let from = &netlist.pins[driver];
            if from.instance != sink && netlist.instances[from.instance].kind == "gb" {
                joins.push((from.instance, from.role.clone(), sink, pin.role.clone()));
            }
        }
    }
    if joins.is_empty() {
        return 0;
    }
    // What a buffer's output reaches in one hop, from every buffer site,
    // for each output role a join leaves by: over bit-less pips anywhere
    // and programmable ones only in the buffer's own tile, stopping at any
    // buffer's input. Not "one programmable pip", which is what this was
    // until the cascade turned out to need a bit of its own on the way out
    // as well as the one choosing it on the way in (`xray::bufg`, "The
    // cascade"): every other way from one buffer to another leaves the
    // tile, for the clock row's or the interconnect's. Stopping at an
    // input keeps a hop from running on through the next buffer's own
    // path from input to output, which a buffer already there would take.
    let inputs: HashSet<NodeId> = sites
        .iter()
        .flat_map(|site| {
            ["i", "i1"]
                .into_iter()
                .flat_map(move |role| graph.sites[*site].pin_nodes(role))
        })
        .collect();
    let mut hops: HashMap<(usize, String), HashSet<NodeId>> = HashMap::new();
    for (_, out, _, _) in &joins {
        for from in sites {
            if hops.contains_key(&(*from, out.clone())) {
                continue;
            }
            let home = graph.sites[*from].tile;
            let mut seen: HashSet<NodeId> = HashSet::new();
            let mut work: Vec<NodeId> = graph.sites[*from].pin_nodes(out).collect();
            let mut reached = HashSet::new();
            while let Some(node) = work.pop() {
                if !seen.insert(node) || seen.len() > 200_000 {
                    continue;
                }
                if inputs.contains(&node) {
                    reached.insert(node);
                    continue;
                }
                for pip in graph.outgoing(node) {
                    let pip_at = graph.pip(*pip);
                    if graph.pip_bits(*pip).is_empty() || pip_at.tile == home {
                        work.push(pip_at.to);
                    }
                }
            }
            hops.insert((*from, out.clone()), reached);
        }
    }
    let one_hop = |from: usize, out: &str, to: usize, role: &str| -> bool {
        hops.get(&(from, out.to_owned())).is_some_and(|reached| {
            graph.sites[to]
                .pin(role)
                .is_some_and(|node| reached.contains(&node))
        })
    };
    // One join at a time: an unmet one is met by moving either end to a
    // free site one hop from the other, if every join already met at the
    // end that moves stays met. Repeated while that moves anything.
    let mut moved = 0usize;
    let movable = |cell: usize, site: usize, placement: &Placement| {
        info[cell].fixed.is_none()
            && info[cell].may_take(site)
            && placement.instance_at(site).is_none()
    };
    for _ in 0..4 {
        let mut changed = false;
        for (a, out, b, role) in &joins {
            let (Some(sa), Some(sb)) = (placement.site_of(*a), placement.site_of(*b)) else {
                continue;
            };
            if one_hop(sa, out, sb, role) {
                continue;
            }
            // The joins at `cell` other than this one that are met now, and
            // whether each would still be with `cell` at `site`.
            let keeps = |cell: usize, site: usize, placement: &Placement| -> bool {
                joins.iter().all(|(x, xo, y, yr)| {
                    if (*x, *y) == (*a, *b) || (*x != cell && *y != cell) {
                        return true;
                    }
                    let (Some(sx), Some(sy)) = (placement.site_of(*x), placement.site_of(*y))
                    else {
                        return true;
                    };
                    if !one_hop(sx, xo, sy, yr) {
                        return true;
                    }
                    let (nx, ny) = if *x == cell { (site, sy) } else { (sx, site) };
                    one_hop(nx, xo, ny, yr)
                })
            };
            let mut target = None;
            for site in sites {
                if movable(*b, *site, placement)
                    && one_hop(sa, out, *site, role)
                    && keeps(*b, *site, placement)
                {
                    target = Some((*b, *site));
                    break;
                }
            }
            if target.is_none() {
                for site in sites {
                    if movable(*a, *site, placement)
                        && one_hop(*site, out, sb, role)
                        && keeps(*a, *site, placement)
                    {
                        target = Some((*a, *site));
                        break;
                    }
                }
            }
            if let Some((cell, site)) = target {
                placement.unplace(cell);
                placement.place(cell, site);
                moved += 1;
                changed = true;
                continue;
            }
            // Neither end alone: both, to a free pair one hop apart, if
            // neither has another join met now.
            let alone = |cell: usize| {
                joins.iter().all(|(x, xo, y, yr)| {
                    (*x, *y) == (*a, *b)
                        || (*x != cell && *y != cell)
                        || match (placement.site_of(*x), placement.site_of(*y)) {
                            (Some(sx), Some(sy)) => !one_hop(sx, xo, sy, yr),
                            _ => true,
                        }
                })
            };
            if !(alone(*a) && alone(*b)) {
                continue;
            }
            // Free, or held by one of the two that move.
            let open = |cell: usize, site: usize| {
                info[cell].fixed.is_none()
                    && info[cell].may_take(site)
                    && placement
                        .instance_at(site)
                        .is_none_or(|other| other == *a || other == *b)
            };
            let pair = sites.iter().find_map(|from| {
                if !open(*a, *from) {
                    return None;
                }
                sites
                    .iter()
                    .find(|to| *to != from && open(*b, **to) && one_hop(*from, out, **to, role))
                    .map(|to| (*from, *to))
            });
            if let Some((from, to)) = pair {
                placement.unplace(*a);
                placement.unplace(*b);
                placement.place(*a, from);
                placement.place(*b, to);
                moved += 2;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    moved
}

/// Fixes every instance whose site follows from a fixed neighbour through
/// wiring nothing else reaches, and returns how many it fixed.
///
/// [`build_clusters`] makes a rigid group of two instances that dedicated
/// wiring ties together, and leaves out an instance a package pin fixes:
/// two rigid shapes cannot both be obeyed. But one fixed end decides the
/// other completely when the free end's pin is dedicated, and it is the
/// common case at a pad: a 7-series `IDDR`'s `D` comes only from its own
/// pad's input buffer, and an `ODDR`'s `Q` goes only to its own pad's
/// output buffer, and the buffer is the instance a `set_io` fixes.
///
/// The test, for a link whose one end is fixed and other is free: walk
/// from the free end's pin, on every site of its kind, **away** from the
/// rest of the design — forwards from a driver, backwards from a sink —
/// for at most [`DEDICATED_WALK`] wires. If every such walk closes, the
/// free end's pin reaches nothing but those wires, and the one site whose
/// walk reaches the fixed end's pin is where it must sit. The walk is not
/// [`dedicated_drivers`]'s: that one starts at the *sink* and asks whether
/// the sink is fed only from a few wires, which an output pad is not — it
/// is also the plain path from the interconnect, through the same `OLOGIC`
/// an `ODDR` would occupy. Asking from the `ODDR`'s side instead, its `OQ`
/// reaches its pad and nothing else.
///
/// An instance whose pin walk does not close — a lookup table, whose
/// output reaches the whole interconnect — is never fixed this way, so a
/// family whose IO logic is on the general interconnect places exactly as
/// before. Repeated until nothing changes, so a chain of such links
/// resolves from its fixed end.
fn follow_fixed_ends(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    info: &mut [Placeable],
) -> usize {
    // The wires a pin reaches going away from the design, or `None` when
    // that is more than a handful.
    let closure = |site: usize, role: &str, forward: bool| -> Option<Vec<NodeId>> {
        let mut seen: Vec<NodeId> = graph.sites[site].pin_nodes(role).collect();
        if seen.is_empty() {
            return None;
        }
        let mut next = 0;
        while next < seen.len() {
            let node = seen[next];
            next += 1;
            let pips = if forward {
                graph.outgoing(node)
            } else {
                graph.incoming(node)
            };
            for pip in pips {
                let pip = graph.pip(*pip);
                let other = if forward { pip.to } else { pip.from };
                if !seen.contains(&other) {
                    seen.push(other);
                    if seen.len() > DEDICATED_WALK {
                        return None;
                    }
                }
            }
        }
        Some(seen)
    };
    let mut taken: BTreeMap<usize, usize> = info
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.fixed.map(|s| (s, i)))
        .collect();
    let mut fixed = 0usize;
    loop {
        let mut changed = false;
        for signal in &netlist.signals {
            let Some(driver) = signal.driver else {
                continue;
            };
            for sink in &signal.sinks {
                let (dpin, spin) = (&netlist.pins[driver], &netlist.pins[*sink]);
                let (x, y) = (dpin.instance, spin.instance);
                if x == y {
                    continue;
                }
                // Which end is free, and which is fixed where.
                let (free, free_role, forward, anchor_site, anchor_role) =
                    match (info[x].fixed, info[y].fixed) {
                        (Some(site), None) => (y, &spin.role, false, site, &dpin.role),
                        (None, Some(site)) => (x, &dpin.role, true, site, &spin.role),
                        _ => continue,
                    };
                if info[free].macro_index.is_some() {
                    continue;
                }
                let anchor: Vec<NodeId> = graph.sites[anchor_site].pin_nodes(anchor_role).collect();
                if anchor.is_empty() {
                    continue;
                }
                let Some(candidates) = sites_by_kind.get(&netlist.instances[free].kind) else {
                    continue;
                };
                let mut found: Option<usize> = None;
                let mut dedicated = true;
                for &site in candidates {
                    // A site of the kind with no wire for the pin cannot take
                    // the instance at all: half 0 of an IO logic tile has no
                    // `ISERDESE2` cascade in, and half 0's `OSERDESE2`
                    // cascade out reaches nothing, so neither is a slave's.
                    if graph.sites[site].pin_nodes(free_role).next().is_none() {
                        continue;
                    }
                    match closure(site, free_role, forward) {
                        None => {
                            dedicated = false;
                            break;
                        }
                        Some(reach) => {
                            if reach.iter().any(|n| anchor.contains(n)) {
                                if found.is_some() {
                                    dedicated = false;
                                    break;
                                }
                                found = Some(site);
                            }
                        }
                    }
                }
                let (true, Some(site)) = (dedicated, found) else {
                    continue;
                };
                if taken.contains_key(&site) || !info[free].may_take(site) {
                    continue;
                }
                info[free].fixed = Some(site);
                taken.insert(site, free);
                fixed += 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    fixed
}

/// Ties every pin-constrained instance to its site.
fn fix_pins(
    netlist: &Netlist,
    arch: &Arch,
    graph: &RoutingGraph,
    info: &mut [Placeable],
    report: &mut PlacementReport,
) -> Result<(), PlaceError> {
    let mut taken: BTreeMap<usize, String> = BTreeMap::new();
    for (index, instance) in netlist.instances.iter().enumerate() {
        let Some(pin) = &instance.pin else { continue };
        let why = || arch.why_no_pin(pin).map(str::to_owned);
        let Some(site_name) = arch.site_of_pin(pin) else {
            return Err(PlaceError::NoPinSite {
                cell: instance.name.clone(),
                pin: pin.clone(),
                why: why(),
            });
        };
        let Some(site) = graph.site_index(site_name) else {
            return Err(PlaceError::NoPinSite {
                cell: instance.name.clone(),
                pin: pin.clone(),
                why: why(),
            });
        };
        if graph.sites[site].kind != instance.kind {
            return Err(PlaceError::NoPinSite {
                cell: instance.name.clone(),
                pin: pin.clone(),
                why: Some(format!(
                    "it is site `{site_name}`, which holds a `{}` and not a `{}`",
                    graph.sites[site].kind, instance.kind
                )),
            });
        }
        if let Some(by) = taken.get(&site) {
            return Err(PlaceError::PinTaken {
                cell: instance.name.clone(),
                pin: pin.clone(),
                by: by.clone(),
            });
        }
        taken.insert(site, instance.name.clone());
        info[index].fixed = Some(site);
        report.fixed += 1;
    }
    Ok(())
}

/// Applies the region constraints to the instances their patterns match.
fn apply_regions(
    netlist: &Netlist,
    graph: &RoutingGraph,
    constraints: &Constraints,
    info: &mut [Placeable],
) {
    for assignment in &constraints.region_assignments {
        let Some(region) = constraints
            .regions
            .iter()
            .find(|r| r.name == assignment.region)
        else {
            continue;
        };
        let rect = Rect {
            x0: region.x0.min(graph.width.saturating_sub(1)),
            y0: region.y0.min(graph.height.saturating_sub(1)),
            x1: region.x1.min(graph.width.saturating_sub(1)),
            y1: region.y1.min(graph.height.saturating_sub(1)),
        };
        for (index, instance) in netlist.instances.iter().enumerate() {
            if matches_glob(&assignment.pattern, &instance.name) {
                info[index].region = Some((rect, region.name.clone()));
            }
        }
    }
}

/// Gives each `keep_hierarchy` group the box it legalised into, grown by
/// one tile, so that annealing cannot scatter it.
fn confine_hierarchy(
    netlist: &Netlist,
    graph: &RoutingGraph,
    constraints: &Constraints,
    placement: &Placement,
    info: &mut [Placeable],
) {
    for (pattern, _, _) in &constraints.keep_hierarchy {
        let members: Vec<usize> = (0..netlist.instances.len())
            .filter(|i| matches_glob(pattern, &netlist.instances[*i].name))
            .collect();
        if members.len() < 2 {
            continue;
        }
        let mut rect: Option<Rect> = None;
        for member in &members {
            let Some(site) = placement.site_of(*member) else {
                continue;
            };
            let (x, y) = graph.sites[site].tile;
            rect = Some(match rect {
                None => Rect {
                    x0: x,
                    y0: y,
                    x1: x,
                    y1: y,
                },
                Some(r) => Rect {
                    x0: r.x0.min(x),
                    y0: r.y0.min(y),
                    x1: r.x1.max(x),
                    y1: r.y1.max(y),
                },
            });
        }
        let Some(rect) = rect else { continue };
        let grown = Rect {
            x0: rect.x0.saturating_sub(1),
            y0: rect.y0.saturating_sub(1),
            x1: (rect.x1 + 1).min(graph.width.saturating_sub(1)),
            y1: (rect.y1 + 1).min(graph.height.saturating_sub(1)),
        };
        for member in members {
            if info[member].region.is_none() && info[member].fixed.is_none() {
                info[member].region = Some((grown, format!("keep_hierarchy {pattern}")));
            }
        }
    }
}

/// Builds the rigid macros the `rloc` constraints describe.
fn build_macros(
    netlist: &Netlist,
    constraints: &Constraints,
    info: &mut [Placeable],
) -> Vec<Macro> {
    let mut groups: BTreeMap<String, Vec<(usize, i32, i32)>> = BTreeMap::new();
    for rloc in &constraints.rlocs {
        let group = rloc.group.clone().unwrap_or_else(|| rloc.pattern.clone());
        for (index, instance) in netlist.instances.iter().enumerate() {
            if matches_glob(&rloc.pattern, &instance.name) {
                let members = groups.entry(group.clone()).or_default();
                if !members.iter().any(|(i, _, _)| *i == index) {
                    members.push((index, rloc.dx, rloc.dy));
                }
            }
        }
    }
    let mut macros = Vec::new();
    for (_, mut members) in groups {
        if members.len() < 2 {
            continue;
        }
        members.sort_by_key(|(i, dx, dy)| (*dy, *dx, *i));
        let (anchor, ax, ay) = members[0];
        let members: Vec<(usize, i32, i32)> = members
            .iter()
            .map(|(i, dx, dy)| (*i, dx - ax, dy - ay))
            .collect();
        let index = macros.len();
        for (member, _, _) in &members {
            info[*member].macro_index = Some(index);
        }
        macros.push(Macro {
            anchor,
            members,
            exact: None,
        });
    }
    macros
}

// ---------------------------------------------------------------------------
// Dedicated connections
// ---------------------------------------------------------------------------

/// How far [`dedicated_drivers`] walks back from a pin before it decides
/// the pin is reachable from the general interconnect.
///
/// A dedicated connection is a handful of wires: a 7-series carry chain's
/// is four (`CARRY_CI` ← `CIN` ← the slice below's `COUT_N` ← its `COUT`),
/// five where the chain crosses a clock row, and a lookup table feeding the
/// carry beside it is one. A lookup table input reaches two dozen wires in
/// two steps, so a small bound costs a walk nothing and loses nothing.
const DEDICATED_WALK: usize = 8;

/// Where a sink's driver must be, for one kind of dedicated connection:
/// `(sink kind, sink role, driver kind, driver role)`, as two maps that are
/// each other's inverse.
///
/// A sink site that is absent from [`Relation::driver_of`] has no site of
/// the driver's kind that can reach it at all — the bottom slice of a
/// column has no carry coming in — and a member that needs one cannot sit
/// there.
#[derive(Debug, Default)]
struct Relation {
    /// Sink site to the one driver site that can reach it.
    driver_of: SiteMap,
    /// Driver site to the one sink site it reaches.
    sink_of: SiteMap,
}

/// A map from site to site, as an array over every site of the graph.
///
/// A macro's members are found from its anchor through these on every
/// move the annealer proposes for it, several lookups a candidate site;
/// as hash maps they were a fifth of the Husky's placement. There are a
/// handful of relations, one per kind of dedicated connection, so an
/// array of every site each costs a few megabytes on a whole die.
#[derive(Debug, Default)]
struct SiteMap {
    to: Vec<u32>,
    len: usize,
}

impl SiteMap {
    /// The site `site` maps to.
    fn get(&self, site: usize) -> Option<usize> {
        let at = *self.to.get(site)?;
        (at != u32::MAX).then_some(at as usize)
    }

    /// Maps `site` to `to`, returning what it mapped to before.
    fn insert(&mut self, site: usize, to: usize) -> Option<usize> {
        if site >= self.to.len() {
            self.to.resize(site + 1, u32::MAX);
        }
        let before = self.get(site);
        self.to[site] = u32::try_from(to).unwrap_or(u32::MAX);
        if before.is_none() {
            self.len += 1;
        }
        before
    }

    /// The site the lowest mapped site maps to.
    fn first(&self) -> Option<usize> {
        self.to
            .iter()
            .find(|at| **at != u32::MAX)
            .map(|at| *at as usize)
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// A group whose members' sites follow from one another through dedicated
/// wiring: each link says that the driver of a signal must sit on the one
/// site its sink can be reached from.
#[derive(Debug)]
struct Exact {
    /// `(driver instance, sink instance, relation)`.
    links: Vec<(usize, usize, Rc<Relation>)>,
    /// The order to resolve the members in from the anchor: each entry is
    /// an index into `links` and whether the member it resolves is the
    /// link's driver (else its sink).
    order: Vec<(usize, bool)>,
    /// Every site of the anchor's kind, by tile; one table per kind,
    /// shared by every group anchored on that kind.
    anchor_sites: Rc<TileSites>,
    /// Parallel to `links`: where each link's driver and sink are in the
    /// macro's members, which are in ascending order.
    positions: Vec<(usize, usize)>,
    /// Where the anchor is in the macro's members.
    anchor_at: usize,
}

/// The sites of one kind by tile, in the order they come in the kind's
/// list: the ones of tile `(x, y)` are `sites[start[t]..start[t + 1]]`,
/// with `t = y * width + x`.
///
/// What an exact group's anchor is drawn from on every move proposed for
/// it. It was a hash map of every site of the kind, built afresh for each
/// group — thousands of them, each a copy of the same map, on the
/// ChipWhisperer-Husky Plus — and hashed into for each proposal.
#[derive(Debug, Default)]
struct TileSites {
    width: usize,
    height: usize,
    start: Vec<u32>,
    sites: Vec<usize>,
}

impl TileSites {
    /// Indexes `sites`, keeping their order within each tile. A site off
    /// the `width` by `height` grid is in no tile.
    fn new(graph: &RoutingGraph, sites: &[usize]) -> TileSites {
        let (width, height) = (graph.width as usize, graph.height as usize);
        let slot = |site: usize| {
            let (x, y) = graph.sites[site].tile;
            let (x, y) = (x as usize, y as usize);
            (x < width && y < height).then_some(y * width + x)
        };
        let mut count = vec![0u32; width * height + 1];
        for site in sites {
            if let Some(t) = slot(*site) {
                count[t + 1] += 1;
            }
        }
        for t in 0..width * height {
            count[t + 1] += count[t];
        }
        let mut fill = count.clone();
        let mut out = vec![0usize; count[width * height] as usize];
        for site in sites {
            if let Some(t) = slot(*site) {
                out[fill[t] as usize] = *site;
                fill[t] += 1;
            }
        }
        TileSites {
            width,
            height,
            start: count,
            sites: out,
        }
    }

    /// The grid's width and height in tiles.
    fn grid(&self) -> (u32, u32) {
        (
            u32::try_from(self.width).unwrap_or(u32::MAX),
            u32::try_from(self.height).unwrap_or(u32::MAX),
        )
    }

    /// How many sites it holds: all it was given that are on the grid.
    fn len(&self) -> usize {
        self.sites.len()
    }

    /// The sites of tile `(x, y)`, or `None` when it has none.
    fn at(&self, x: u32, y: u32) -> Option<&[usize]> {
        let (x, y) = (x as usize, y as usize);
        if x >= self.width || y >= self.height {
            return None;
        }
        let t = y * self.width + x;
        let run = self.start[t] as usize..self.start[t + 1] as usize;
        (!run.is_empty()).then(|| &self.sites[run])
    }
}

/// How many wires of its own tile the walk from a carry's output visits
/// looking for the flip-flop beside it; see [`registered_outputs`]. The
/// flip-flop is a hop or two away, so this only bounds a walk that has
/// wandered into a tile's interconnect.
const LOCAL_WIRES: usize = 48;

/// Adds to `links` each flip-flop that registers a carry chain's output or
/// a wide multiplexer's from the site beside it, so that it joins the macro.
///
/// A multiplexer is here for what Vivado does: each design of
/// `testdata/fpga/vivado/muxf/` whose `MUXF7` or `MUXF8` is read by one flip-flop
/// and nothing else has that flip-flop in its slice, through `AFFMUX.F7` or
/// `BFFMUX.F8`.
///
/// A carry's sum reaches the flip-flop of its own lane through the slice's
/// data mux and reaches anything else through the interconnect, so the
/// link is no dedicated wiring and [`dedicated_drivers`] does not find it.
/// Left to itself the flip-flop was placed apart from its chain: on the
/// ChipWhisperer-Husky the 2,946 two-pin nets from a carry to a flip-flop
/// were 36.7 tiles long on average, because a chain is a rigid macro the
/// legaliser places first and the annealer can seldom move on a die 95 %
/// full. Vivado packs such a flip-flop into the carry's slice; this makes
/// it a member of the macro on the site the walk from the carry's pin
/// reaches inside the tile.
///
/// The flip-flops of a slice share one clock, enable and set/reset, so a
/// carry's registered outputs join only when every flip-flop joining that
/// carry agrees on them and on its primitive; otherwise none does, and the
/// macro stays one the legaliser can always place.
fn registered_outputs(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    info: &[Placeable],
    relations: &mut BTreeMap<(String, String, String, String), Option<Rc<Relation>>>,
    links: &mut Vec<(usize, usize, Rc<Relation>)>,
    local: &mut Vec<usize>,
) {
    let carry = BelRole::Carry.keyword();
    let (mux7, mux8) = (BelRole::Mux7.keyword(), BelRole::Mux8.keyword());
    let free = |i: usize| info[i].fixed.is_none() && info[i].macro_index.is_none();
    // Only a chain that is a macro already: a carry with no dedicated link
    // is placed on its own, and so is what it drives.
    let in_macro: HashSet<usize> = links.iter().flat_map(|(x, y, _)| [*x, *y]).collect();
    // Per carry, `(carry, flip-flop, relation, the flip-flop's data pin)`.
    type Joining = (usize, usize, Rc<Relation>, usize);
    let mut joining: BTreeMap<usize, Vec<Joining>> = BTreeMap::new();
    for signal in &netlist.signals {
        let Some(driver) = signal.driver else {
            continue;
        };
        let dpin = &netlist.pins[driver];
        let x = dpin.instance;
        let kind = netlist.instances[x].kind.as_str();
        if !(kind == carry || kind == mux7 || kind == mux8) || !in_macro.contains(&x) {
            continue;
        }
        // Its one reader, for a multiplexer: read elsewhere as well, Vivado
        // sends it out by the output mux and the flip-flop stays apart
        // (`f7_d`, `f8_out`).
        if kind != carry && signal.sinks.len() != 1 {
            continue;
        }
        for sink in &signal.sinks {
            let spin = &netlist.pins[*sink];
            let y = spin.instance;
            if y == x || !free(y) || in_macro.contains(&y) {
                continue;
            }
            let key = (
                netlist.instances[y].kind.clone(),
                spin.role.clone(),
                netlist.instances[x].kind.clone(),
                format!("local:{}", dpin.role),
            );
            let relation = relations
                .entry(key)
                .or_insert_with(|| {
                    local_relation(
                        graph,
                        sites_by_kind,
                        &netlist.instances[y].kind,
                        &spin.role,
                        kind,
                        &dpin.role,
                    )
                })
                .clone();
            if let Some(relation) = relation {
                joining.entry(x).or_default().push((x, y, relation, *sink));
            }
        }
    }
    // A flip-flop registered twice — two outputs of one chain into one
    // cell — would be two sites for one member.
    let mut taken: HashSet<usize> = HashSet::new();
    for (_, mut candidates) in joining {
        let control = |y: usize| -> Vec<(String, Option<usize>)> {
            let mut out: Vec<(String, Option<usize>)> = netlist.instances[y]
                .pins
                .iter()
                .map(|p| &netlist.pins[*p])
                .filter(|p| !p.output && p.role != "d")
                .map(|p| (p.role.clone(), p.signal))
                .collect();
            out.sort();
            out
        };
        candidates.retain(|(_, y, _, _)| !taken.contains(y));
        // Two outputs of one lane — its sum and its carry — reach the one
        // flip-flop beside it, and two cells cannot both have that site:
        // the macro would fit nowhere. Compared on one carry site, which
        // stands for them all.
        let mut sites: Vec<Option<usize>> = candidates
            .iter()
            .map(|(_, _, r, _)| r.sink_of.first())
            .collect();
        let all = sites.len();
        sites.sort_unstable();
        sites.dedup();
        if sites.len() != all || sites.contains(&None) {
            continue;
        }
        let Some((_, first, _, _)) = candidates.first() else {
            continue;
        };
        let (want, primitive) = (control(*first), &netlist.instances[*first].primitive);
        if candidates.iter().all(|(_, y, _, _)| {
            control(*y) == want && netlist.instances[*y].primitive == *primitive
        }) {
            for (x, y, relation, sink) in candidates {
                if taken.insert(y) {
                    links.push((x, y, relation));
                    local.push(sink);
                }
            }
        }
    }
}

/// The control pins of a flip-flop, as `(role, signal)` sorted: what the
/// flip-flops of one slice must agree on, with the primitive.
fn control_set(netlist: &Netlist, ff: usize) -> Vec<(String, Option<usize>)> {
    let mut out: Vec<(String, Option<usize>)> = netlist.instances[ff]
        .pins
        .iter()
        .map(|p| &netlist.pins[*p])
        .filter(|p| !p.output && p.role != "d")
        .map(|p| (p.role.clone(), p.signal))
        .collect();
    out.sort();
    out
}

/// Adds to `links` the flip-flop a lookup table's output feeds, on the
/// site that output reaches inside its tile: one per output, so a
/// `LUT6_2` may take two, when they agree on a control set.
///
/// This is the packing Vivado does and this placer did not. A lookup
/// table's `O6` reaches the flip-flop of its own lane through the slice's
/// data mux, and its `O5` the five-input flip-flop beside it; anything
/// else is a trip out to the interconnect and back in through a bypass
/// input. Left to the anneal, the two were placed apart: on NewAE's
/// ChipWhisperer-Husky the flip-flops took 85 % of the four per slice that
/// were offered, wherever there was room, and their bypass inputs and the
/// `BYP_ALT` wires that feed them were what the route ran out of first.
/// In Vivado's bitstream of the same design 8,475 flip-flops read `O6`
/// and 1,963 five-input ones `O5`.
///
/// Like [`registered_outputs`] it joins only cells nothing else holds,
/// and a table's two flip-flops only when they share a clock, enable,
/// set/reset and primitive, since one slice has one of each. An `O5` that
/// also leaves the tile is left alone: its one way out is the output mux
/// the five-input flip-flop's `Q` needs.
///
/// With `memories` a distributed RAM's outputs are such tables too
/// ([`PlaceOptions::memory_packing`]): Vivado registers a RAM's read word
/// in the RAM's own slice (`lutram32`, six of each slice's `q_reg` beside
/// its `RAM32M`), and this flow had the flip-flops a slice away, the RAM's
/// output to the interconnect and back: the latest path of `lutram32` was
/// that connection, 0.51 ns of route where Vivado's is none. A flip-flop
/// joins only on the RAM's write clock and with its write enable or none,
/// since a `SLICEM`'s flip-flops share both with it
/// ([`shares_a_slice_with_ram`]). Bit zero of each `RAM32M` port uses
/// the same O5 exit as the lower half of a dual lookup table.
#[allow(
    clippy::too_many_arguments,
    reason = "the cluster search's whole state"
)]
fn registered_tables(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    info: &[Placeable],
    memories: bool,
    relations: &mut BTreeMap<(String, String, String, String), Option<Rc<Relation>>>,
    links: &mut Vec<(usize, usize, Rc<Relation>)>,
    local: &mut Vec<usize>,
) {
    let lut = BelRole::Lut.keyword();
    let ff = BelRole::Ff.keyword();
    let in_macro: HashSet<usize> = links.iter().flat_map(|(x, y, _)| [*x, *y]).collect();
    let free = |i: usize| {
        info[i].fixed.is_none() && info[i].macro_index.is_none() && !in_macro.contains(&i)
    };
    let mut taken: HashSet<usize> = HashSet::new();
    // A table's flip-flop already joined, which a second must agree with.
    let mut partner: HashMap<usize, usize> = HashMap::new();
    for signal in &netlist.signals {
        let Some(driver) = signal.driver else {
            continue;
        };
        let dpin = &netlist.pins[driver];
        let x = dpin.instance;
        let ram = memories && is_lut_ram(&netlist.instances[x].kind);
        let lower = dpin.role == "o5"
            || (netlist.instances[x].kind == "lutram_m32"
                && matches!(dpin.role.as_str(), "doa0" | "dob0" | "doc0" | "dod0"));
        if !(ram
            || matches!(
                netlist.instances[x].kind.as_str(),
                "lut" | "srl32" | "srl16"
            ))
            || (netlist.instances[x].kind != lut && !ram && dpin.role != "q")
            || !free(x)
            || (lower && signal.sinks.len() != 1)
        {
            continue;
        }
        for sink in &signal.sinks {
            let spin = &netlist.pins[*sink];
            let y = spin.instance;
            if y == x
                || !free(y)
                || taken.contains(&y)
                || netlist.instances[y].kind != ff
                || spin.role != "d"
            {
                continue;
            }
            if ram {
                if !shares_a_slice_with_ram(netlist, x, y) {
                    continue;
                }
            } else if netlist.instances[x].kind != lut
                && !shares_a_slice_with_shift_register(netlist, x, y)
            {
                continue;
            }
            if let Some(other) = partner.get(&x)
                && (control_set(netlist, *other) != control_set(netlist, y)
                    || netlist.instances[*other].primitive != netlist.instances[y].primitive)
            {
                continue;
            }
            let driver_kind = netlist.instances[x].kind.as_str();
            let key = (
                ff.to_owned(),
                spin.role.clone(),
                driver_kind.to_owned(),
                format!("local:{}", dpin.role),
            );
            let relation = relations
                .entry(key)
                .or_insert_with(|| {
                    local_relation(graph, sites_by_kind, ff, "d", driver_kind, &dpin.role)
                })
                .clone();
            if let Some(relation) = relation {
                taken.insert(y);
                partner.insert(x, y);
                links.push((x, y, relation));
                local.push(*sink);
                break;
            }
        }
    }
}

/// The sites of kind `sink_kind` whose `sink_role` pin each `driver_kind`
/// site's `driver_role` pin reaches through wires of its own tile, when
/// that is exactly one per driver site: [`registered_outputs`]' relation.
fn local_relation(
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    sink_kind: &str,
    sink_role: &str,
    driver_kind: &str,
    driver_role: &str,
) -> Option<Rc<Relation>> {
    let mut pins_at: HashMap<NodeId, usize> = HashMap::new();
    for site in sites_by_kind.get(sink_kind)? {
        for node in graph.sites[*site].pin_nodes(sink_role) {
            pins_at.insert(node, *site);
        }
    }
    let mut relation = Relation::default();
    for site in sites_by_kind.get(driver_kind)? {
        let tile = graph.sites[*site].tile;
        let mut seen: Vec<NodeId> = graph.sites[*site].pin_nodes(driver_role).collect();
        let mut reached: Vec<usize> = Vec::new();
        let mut next = 0;
        while next < seen.len() && seen.len() <= LOCAL_WIRES {
            let node = seen[next];
            next += 1;
            if let Some(sink) = pins_at.get(&node)
                && !reached.contains(sink)
            {
                reached.push(*sink);
            }
            for pip in graph.outgoing(node) {
                let to = graph.pip(*pip).to;
                let wire = graph.wire(to);
                if !wire.global && wire.tile == tile && !seen.contains(&to) {
                    seen.push(to);
                }
            }
        }
        if let [one] = reached.as_slice()
            && (relation.sink_of.insert(*site, *one).is_some()
                || relation.driver_of.insert(*one, *site).is_some())
        {
            return None;
        }
    }
    (!relation.driver_of.is_empty()).then(|| Rc::new(relation))
}

/// The sites of kind `driver_kind` whose `driver_role` pin can reach the
/// `role` pin of `site` **only** through wires nothing else drives, or
/// `None` when the walk back from the pin reaches more than
/// [`DEDICATED_WALK`] wires and the pin is therefore fed from the general
/// interconnect.
///
/// The walk follows every pip backwards, whatever its bits. That is the
/// point: a carry chain's hop from `CIN` costs `PRECYINIT.CIN`, and it is
/// still the only way in.
fn dedicated_drivers(
    graph: &RoutingGraph,
    pins_at: &HashMap<NodeId, Vec<(usize, String)>>,
    site: usize,
    role: &str,
    driver_kind: &str,
    driver_role: &str,
) -> Option<Vec<usize>> {
    let mut seen: Vec<NodeId> = graph.sites[site].pin_nodes(role).collect();
    if seen.is_empty() {
        return Some(Vec::new());
    }
    let mut next = 0;
    while next < seen.len() {
        let node = seen[next];
        next += 1;
        for pip in graph.incoming(node) {
            let from = graph.pip(*pip).from;
            if !seen.contains(&from) {
                seen.push(from);
                if seen.len() > DEDICATED_WALK {
                    return None;
                }
            }
        }
    }
    let mut out: Vec<usize> = Vec::new();
    for node in &seen {
        for (other, other_role) in pins_at.get(node).into_iter().flatten() {
            if *other != site
                && other_role == driver_role
                && graph.sites[*other].kind == driver_kind
                && !out.contains(other)
            {
                out.push(*other);
            }
        }
    }
    Some(out)
}

/// Finds every group of instances that dedicated wiring holds together, and
/// makes each one a rigid macro whose members' **exact sites** follow from
/// its anchor's.
///
/// # Why the placer has to know
///
/// Most of a fabric is general interconnect: a signal leaves a site and
/// can reach any other, at a price the router pays. Some of it is not. A
/// 7-series `CARRY4`'s carry in comes only from the `COUT` of the slice
/// directly below, and its propagate input *is* the output of the lookup
/// table at the same position of the same slice. A placement that puts the
/// two ends of such a connection anywhere else is not a worse placement but
/// an impossible one, and the router finds that out only after the whole
/// design has been placed.
///
/// So it is read off the routing graph, before legalisation, as the
/// relations the router will need: for each signal, walk back from each
/// sink pin through the graph ([`dedicated_drivers`]); if the walk closes
/// within a few wires on every site of the sink's kind, and finds exactly
/// one site of the driver's kind for each, then the driver's site is a
/// function of the sink's. Nothing names a carry chain, a slice or a
/// lookup table: on a family whose every pin is on the interconnect no
/// walk closes, no relation is found, and placement is exactly what it was.
///
/// Instances related this way are grouped, and a group moves as a whole —
/// in legalisation and in the annealer's macro move — to wherever its
/// anchor's kind has a site from which every member's site exists and is
/// free. An instance already fixed to a pin or already in an `rloc` macro
/// is never put in such a group: two rigid shapes cannot both be obeyed,
/// and the constraint the user wrote wins.
///
/// # The two families it has been measured on
///
/// The claim that nothing here names a family is worth only what has been
/// measured, and two chains of two different shapes have been:
///
/// - the 7-series `CARRY4`, which this was written for: the carry in is
///   reached from the slice directly *below*, and the propagate input is
///   the lookup table at the same position of the same slice, so a group
///   is a column of carries with their tables beside them.
/// - the ECP5 `CCU2C`, which this was **not** written for and holds
///   anyway. `FCI_SLICE` is reached only over
///   `FCI <- HFIE0000 <- FCO <- FCO_SLICE`, four `.fixed_conn` hops and
///   well inside [`DEDICATED_WALK`], and every carry site has exactly one
///   candidate driver slice — so the nine-cell chain of
///   `testdata/fpga/ecp5/carry_chain_16.v` comes out as one group of
///   nine and lands on slices A, B, C, D of a tile and then the tile one
///   column *east, in the same row*. A chain that runs along a row and a
///   chain that runs up a column are the same statement to this code,
///   because it asks the graph instead of saying which way is forward.
///   `tests/fpga_trellis.rs`'s
///   `a_carry_chain_places_routes_and_every_bit_of_it_decodes` is the
///   measurement, and it checks each consecutive pair over the fabric's
///   own bitless pips rather than over this function's opinion.
///
/// A family whose carry is on the general interconnect still gets no
/// group, which is not a nicety but the thing that keeps it safe: the
/// iCE40 and the synthetic architecture place exactly as they did before,
/// with a real net for the router to find a path for.
fn build_clusters(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    info: &mut [Placeable],
    first_index: usize,
    memory_packing: bool,
    local: &mut Vec<usize>,
) -> Vec<Macro> {
    let free =
        |i: usize, info: &[Placeable]| info[i].fixed.is_none() && info[i].macro_index.is_none();
    // Which site pin sits on which node, built lazily: most designs on most
    // families have no pair of instances worth asking about.
    let mut pins_at: Option<HashMap<NodeId, Vec<(usize, String)>>> = None;
    let mut relations: BTreeMap<(String, String, String, String), Option<Rc<Relation>>> =
        BTreeMap::new();
    let mut links: Vec<(usize, usize, Rc<Relation>)> = Vec::new();

    for signal in &netlist.signals {
        let Some(driver) = signal.driver else {
            continue;
        };
        let dpin = &netlist.pins[driver];
        let x = dpin.instance;
        if !free(x, info) {
            continue;
        }
        for sink in &signal.sinks {
            let spin = &netlist.pins[*sink];
            let y = spin.instance;
            if y == x || !free(y, info) {
                continue;
            }
            let key = (
                netlist.instances[y].kind.clone(),
                spin.role.clone(),
                netlist.instances[x].kind.clone(),
                dpin.role.clone(),
            );
            if !relations.contains_key(&key) {
                let pins_at = pins_at.get_or_insert_with(|| {
                    let mut map: HashMap<NodeId, Vec<(usize, String)>> = HashMap::new();
                    for (index, site) in graph.sites.iter().enumerate() {
                        for (role, node) in &site.pins {
                            map.entry(*node).or_default().push((index, role.clone()));
                        }
                    }
                    map
                });
                let relation = find_relation(graph, pins_at, sites_by_kind, &key);
                relations.insert(key.clone(), relation);
            }
            if let Some(Some(relation)) = relations.get(&key) {
                links.push((x, y, Rc::clone(relation)));
                local.push(*sink);
            }
        }
    }
    registered_outputs(
        netlist,
        graph,
        sites_by_kind,
        info,
        &mut relations,
        &mut links,
        local,
    );
    registered_tables(
        netlist,
        graph,
        sites_by_kind,
        info,
        memory_packing,
        &mut relations,
        &mut links,
        local,
    );
    // A chain of shift registers inside a slice. Not found above because a lane's
    // data has another way in, from the interconnect; on this path the cell is
    // held there because the slice's own wire is what was asked for.
    for run in srl_cascades(netlist) {
        for pair in run.windows(2) {
            let (x, y) = (pair[0], pair[1]);
            if !free(x, info) || !free(y, info) {
                continue;
            }
            let relation = relations
                .entry((
                    "srl32".to_owned(),
                    "d".to_owned(),
                    "srl32".to_owned(),
                    "local:q31".to_owned(),
                ))
                .or_insert_with(|| {
                    local_relation(graph, sites_by_kind, "srl32", "d", "srl32", "q31")
                })
                .clone();
            if let Some(relation) = relation {
                links.push((x, y, relation));
                local.extend(netlist.instances[y].pins.iter().copied().filter(|p| {
                    let pin = &netlist.pins[*p];
                    !pin.output
                        && pin.role == "d"
                        && pin
                            .signal
                            .and_then(|s| netlist.signals[s].driver)
                            .is_some_and(|d| {
                                netlist.pins[d].instance == x && netlist.pins[d].role == "q31"
                            })
                }));
            }
        }
    }
    if links.is_empty() {
        return Vec::new();
    }

    // Group the linked instances.
    let mut parent: BTreeMap<usize, usize> = BTreeMap::new();
    fn root(parent: &mut BTreeMap<usize, usize>, mut i: usize) -> usize {
        while let Some(&p) = parent.get(&i) {
            if p == i {
                break;
            }
            i = p;
        }
        i
    }
    for (x, y, _) in &links {
        parent.entry(*x).or_insert(*x);
        parent.entry(*y).or_insert(*y);
        let (a, b) = (root(&mut parent, *x), root(&mut parent, *y));
        if a != b {
            let (keep, drop) = (a.min(b), a.max(b));
            parent.insert(drop, keep);
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let members: Vec<usize> = parent.keys().copied().collect();
    for i in members {
        let r = root(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }

    let mut out = Vec::new();
    let mut tile_sites: BTreeMap<String, Rc<TileSites>> = BTreeMap::new();
    for (_, members) in groups {
        // The anchor is the member whose kind has the fewest sites, so the
        // macro move draws from the scarcest resource; ties go to the
        // lowest index, so the choice is deterministic.
        let anchor = *members
            .iter()
            .min_by_key(|i| {
                let kind = &netlist.instances[**i].kind;
                (sites_by_kind.get(kind).map_or(0, Vec::len), **i)
            })
            .expect("a group has members");
        let mine: Vec<(usize, usize, Rc<Relation>)> = links
            .iter()
            .filter(|(x, _, _)| members.contains(x))
            .map(|(x, y, r)| (*x, *y, Rc::clone(r)))
            .collect();
        // Resolve outwards from the anchor, one link at a time.
        let mut known = vec![anchor];
        let mut order = Vec::new();
        while known.len() < members.len() {
            let before = known.len();
            for (index, (x, y, _)) in mine.iter().enumerate() {
                if known.contains(x) && !known.contains(y) {
                    order.push((index, false));
                    known.push(*y);
                } else if known.contains(y) && !known.contains(x) {
                    order.push((index, true));
                    known.push(*x);
                }
            }
            if known.len() == before {
                break;
            }
        }
        let kind = &netlist.instances[anchor].kind;
        let anchor_sites = Rc::clone(tile_sites.entry(kind.clone()).or_insert_with(|| {
            Rc::new(TileSites::new(
                graph,
                sites_by_kind.get(kind).map_or(&[][..], Vec::as_slice),
            ))
        }));
        // `members` is ascending, as the groups were filled from an
        // ordered map's keys.
        let at = |member: &usize| {
            members
                .binary_search(member)
                .expect("a link joins members of its own group")
        };
        let positions = mine.iter().map(|(x, y, _)| (at(x), at(y))).collect();
        let anchor_at = at(&anchor);
        let index = first_index + out.len();
        for member in &members {
            info[*member].macro_index = Some(index);
        }
        out.push(Macro {
            anchor,
            members: members.iter().map(|m| (*m, 0, 0)).collect(),
            exact: Some(Exact {
                links: mine,
                order,
                anchor_sites,
                positions,
                anchor_at,
            }),
        });
    }
    out
}

/// The relation for one `(sink kind, sink role, driver kind, driver role)`,
/// or `None` when that connection is not dedicated: some site of the sink's
/// kind is fed from the general interconnect, or can be reached from more
/// than one site of the driver's kind, or two sinks share one driver site.
///
/// **Two sinks on one wire are one site seen twice**, and are left out
/// rather than taken for a connection that is not dedicated. A 7-series
/// `_SING` IO tile has one pad and is declared with both halves' `ILOGIC`s
/// on the same wires (`xray::iologic`), so both reach the one delay its
/// `DDLY` comes from; that pair made the whole `DDLY ← DATAOUT` relation
/// none, and a delay of the fabric was placed apart from the serialiser it
/// feeds, with no way between them (`ddly_datain`). Leaving the twins out
/// is the conservative reading: a group that needs the connection does not
/// sit in that tile at all.
fn find_relation(
    graph: &RoutingGraph,
    pins_at: &HashMap<NodeId, Vec<(usize, String)>>,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    key: &(String, String, String, String),
) -> Option<Rc<Relation>> {
    let (sink_kind, sink_role, driver_kind, driver_role) = key;
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut sinks_of: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for site in sites_by_kind.get(sink_kind)? {
        if graph.sites[*site].pin(sink_role).is_none() {
            continue;
        }
        let drivers =
            dedicated_drivers(graph, pins_at, *site, sink_role, driver_kind, driver_role)?;
        match drivers.as_slice() {
            [] => {}
            [one] => {
                pairs.push((*site, *one));
                sinks_of.entry(*one).or_default().push(*site);
            }
            _ => return None,
        }
    }
    let wires = |site: usize| -> Vec<NodeId> { graph.sites[site].pin_nodes(sink_role).collect() };
    let mut twins: BTreeSet<usize> = BTreeSet::new();
    for (_, sinks) in sinks_of.iter().filter(|(_, sinks)| sinks.len() > 1) {
        let first = wires(sinks[0]);
        if sinks[1..].iter().any(|s| wires(*s) != first) {
            return None;
        }
        twins.extend(sinks.iter().copied());
    }
    let mut relation = Relation::default();
    for (sink, driver) in pairs {
        if twins.contains(&sink) {
            continue;
        }
        relation.sink_of.insert(driver, sink);
        relation.driver_of.insert(sink, driver);
    }
    (!relation.driver_of.is_empty()).then(|| Rc::new(relation))
}

/// The sites a dedicated-wiring group would take with its anchor on some
/// site of the tile `(ax, ay)`, or `None` when no site of that tile works.
#[allow(clippy::too_many_arguments, reason = "the legaliser's whole state")]
fn exact_sites(
    info: &[Placeable],
    m: &Macro,
    exact: &Exact,
    shared: &SiteRules,
    placement: &mut Placement,
    ax: u32,
    ay: u32,
    displace: bool,
    scratch: &mut MoveScratch,
) -> Option<Vec<(usize, usize)>> {
    let candidates = exact.anchor_sites.at(ax, ay)?;
    // With `displace`, the first anchor whose sites are all free or held by
    // single cells, kept for when no anchor's are all free.
    let mut fallback: Option<Move> = None;
    // Each member's site, by its place in `m.members`, which is ascending:
    // what was an ordered map from member to site, in the same order.
    let mut out = scratch.fresh();
    let join = scratch.join;
    let tables = std::mem::take(&mut scratch.join_tables);
    // With `join`, the first sites that fit but open a group, kept for when
    // none of the tile's fits without opening one: a tile's two slices are
    // tried in order, and a group whose own clock enable is on the second
    // took the first, empty, and closed it to every other.
    let mut opening: Option<Move> = None;
    let MoveScratch {
        at, taken, spare, ..
    } = scratch;
    at.clear();
    at.resize(m.members.len(), None);
    'anchor: for start in candidates {
        at.fill(None);
        at[exact.anchor_at] = Some(*start);
        for (link, driver_side) in &exact.order {
            let relation = &exact.links[*link].2;
            let (x, y) = exact.positions[*link];
            let site = if *driver_side {
                relation.driver_of.get(at[y]?)
            } else {
                relation.sink_of.get(at[x]?)
            };
            let Some(site) = site else { continue 'anchor };
            at[if *driver_side { x } else { y }] = Some(site);
        }
        // Every link, including the ones the walk did not use, must hold.
        for ((_, _, relation), (x, y)) in exact.links.iter().zip(&exact.positions) {
            let (Some(sx), Some(sy)) = (at[*x], at[*y]) else {
                continue 'anchor;
            };
            if relation.driver_of.get(sy) != Some(sx) {
                continue 'anchor;
            }
        }
        out.clear();
        taken.clear();
        let placed = at
            .iter()
            .enumerate()
            .filter_map(|(index, site)| site.map(|site| (m.members[index].0, site)));
        let mut occupied = false;
        for (member, site) in placed {
            let (x, y) = shared.tiles[site];
            if let Some(other) = placement.instance_at(site) {
                if !displace || fallback.is_some() || !displaceable(info, other) {
                    continue 'anchor;
                }
                occupied = true;
            }
            if !info[member].may_take(site)
                || info[member]
                    .region
                    .as_ref()
                    .is_some_and(|(rect, _)| !rect.holds(x, y))
            {
                continue 'anchor;
            }
            taken.push(site);
            out.push((member, site));
        }
        // No two members on one site: sorted rather than scanned for each,
        // since a carry chain's macro is a hundred and fifty members.
        taken.sort_unstable();
        if taken.windows(2).any(|pair| pair[0] == pair[1]) {
            continue 'anchor;
        }
        if occupied {
            // Judged whole by `displaced`, once the cells in the way have
            // somewhere to go.
            let mut kept = spare.pop().unwrap_or_default();
            kept.extend_from_slice(&out);
            fallback = Some(kept);
            continue 'anchor;
        }
        if shared.allows_lifted(placement, &out) {
            if join
                && out.iter().any(|(member, site)| {
                    !tables.contains(member) && shared.opens(placement, *member, *site)
                })
            {
                if opening.is_none() {
                    let mut kept = spare.pop().unwrap_or_default();
                    kept.extend_from_slice(&out);
                    opening = Some(kept);
                }
                continue 'anchor;
            }
            if let Some(mut unused) = fallback {
                unused.clear();
                spare.push(unused);
            }
            scratch.join_tables = tables;
            return Some(out);
        }
    }
    scratch.recycle(out);
    scratch.join_tables = tables;
    opening.or(fallback)
}

/// Whether a cell may be moved out of a macro's way ([`displaced`]): one
/// that is not fixed, not itself in a macro and not confined to a region.
fn displaceable(info: &[Placeable], instance: usize) -> bool {
    info[instance].fixed.is_none()
        && info[instance].macro_index.is_none()
        && info[instance].region.is_none()
}

/// A macro's move `candidate`, its members on their new sites, completed with
/// the single cells on those sites moved onto the sites the members leave,
/// each onto one of its own kind; or `None` when one finds none, or the whole
/// is not legal. `candidate` comes from [`macro_sites`] asked to displace, and
/// `placement` holds the members where they were.
///
/// A macro otherwise moves only to sites that are all free, where a single
/// cell swaps with the one in its way: this lets a macro do as much.
fn displaced(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    shared: &SiteRules,
    placement: &Placement,
    mut candidate: Move,
) -> Option<Move> {
    let members = candidate.len();
    // The sites the members leave and none of them takes, in their order.
    let mut left: Vec<usize> = candidate
        .iter()
        .filter_map(|(member, _)| placement.site_of(*member))
        .filter(|site| !candidate.iter().any(|(_, s)| s == site))
        .collect();
    for index in 0..members {
        let (_, site) = candidate[index];
        let Some(other) = placement.instance_at(site) else {
            continue;
        };
        if candidate[..members].iter().any(|(i, _)| *i == other) {
            continue;
        }
        let kind = &netlist.instances[other].kind;
        let at = left
            .iter()
            .position(|to| graph.sites[*to].kind == *kind && info[other].may_take(*to))?;
        candidate.push((other, left.remove(at)));
    }
    shared.allows(placement, &candidate).then_some(candidate)
}

// ---------------------------------------------------------------------------
// Analytic placement
// ---------------------------------------------------------------------------

/// A reusable breadth-first sweep over the routing graph.
///
/// Only [`confine_to_reachable`] uses it, and the reason it is a struct is
/// the stamp: a sweep marks a million wires on a real part, and a design
/// with two clocks asks for several sweeps, so the mark is a generation
/// number rather than a `bool` that would have to be cleared each time.
struct Sweep {
    /// The generation each wire was last reached in.
    stamp: Vec<u32>,
    /// The generation the current sweep is marking with. Starts at 1, so
    /// a zero stamp means "never reached".
    now: u32,
    /// The frontier, as a queue with a read cursor rather than a
    /// `VecDeque`: it is drained once per sweep and never wraps.
    queue: Vec<NodeId>,
}

impl Sweep {
    /// A sweep over a graph of `nodes` wires, with nothing marked.
    fn new(nodes: usize) -> Sweep {
        Sweep {
            stamp: vec![0; nodes],
            now: 0,
            queue: Vec::new(),
        }
    }

    /// Marks every wire reachable from `seeds` — forwards along the pips
    /// when `forward`, backwards against them otherwise — and returns how
    /// many wires of `wanted` it reached, stopping as soon as that count
    /// reaches `enough`.
    ///
    /// `wanted` must be sorted. The early exit is what makes the usual
    /// answer cheap: a sweep that has its answer has no reason to carry
    /// on, and only a sweep whose answer is "no" has to exhaust the
    /// graph. The cost is one visit per wire and one look per pip,
    /// counted into [`PlaceWork::reach_steps`].
    fn mark(
        &mut self,
        graph: &RoutingGraph,
        seeds: &[NodeId],
        forward: bool,
        wanted: &[NodeId],
        enough: usize,
    ) -> usize {
        self.now += 1;
        self.queue.clear();
        let mut found = 0usize;
        for seed in seeds {
            if self.stamp[*seed as usize] != self.now {
                self.stamp[*seed as usize] = self.now;
                self.queue.push(*seed);
                found += usize::from(wanted.binary_search(seed).is_ok());
            }
        }
        let mut head = 0usize;
        let mut steps = 0u64;
        while head < self.queue.len() && found < enough {
            let node = self.queue[head];
            head += 1;
            steps += 1;
            let pips = if forward {
                graph.outgoing(node)
            } else {
                graph.incoming(node)
            };
            for pip in pips {
                let pip = graph.pip(*pip);
                let next = if forward { pip.to } else { pip.from };
                if self.stamp[next as usize] != self.now {
                    self.stamp[next as usize] = self.now;
                    self.queue.push(next);
                    found += usize::from(wanted.binary_search(&next).is_ok());
                }
            }
        }
        count(|work| &mut work.reach_steps, steps);
        found
    }

    /// True when the last [`Sweep::mark`] reached `node`.
    fn reached(&self, node: NodeId) -> bool {
        self.stamp[node as usize] == self.now
    }
}

/// Narrows every cell's site set to the sites the fabric can actually
/// carry its signals to and from, and reports a cell for which that set
/// is empty.
///
/// # Why this exists, and why it is not asked of every cell
///
/// A site's legality was "is it free, and does nothing in the tile want
/// the same bel pin" ([`SiteRules`]). That is enough on general
/// interconnect, where the fabric is uniform and a path exists between
/// any two tiles; it is not enough on a **global** wire, whose
/// neighbourhood is not a function of distance. Two defects came of that,
/// one from each direction:
///
/// - **Nothing can drive it.** An ECP5 clock buffer's input is the global
///   wire `G_CLKI_<name>`, and the part has fifty-six buffers. Measured on
///   an `LFE5U-12F` in caBGA-256, a pad on the top edge (ball A2, site
///   `X4Y0/PIOA`) reaches **49** of them and not the other **7** —
///   `LDCC3`, `LDCC4`, `LDCC8`, `LDCC11` and `LDCC13` at `X3Y25`, and
///   `RDCC11` and `RDCC13` at `X69Y25`. All fourteen `LDCC` sites are in
///   one tile, so to a placer that judges a site by distance they are
///   interchangeable, and five of them cannot be driven.
/// - **It can drive nothing.** On the iCE40-like architecture this crate
///   carries, a block RAM's clock pin is fed from its tile's local tracks
///   and from nothing else, so a global buffer's output cannot reach it
///   from *any* site. A round that put a memory's clock on a buffer made
///   `ram_ice40` stop routing for that reason.
///
/// Both were found by the router, after a whole placement, as an
/// unroutable sink. This asks the question before legalisation instead,
/// and the answer constrains every move.
///
/// # What is asked, and what it costs
///
/// Only a pin the architecture puts on a global wire is asked about, and
/// only against the other end of the signal it carries. **Which end the
/// sweep starts from is decided by which end has one wire**:
///
/// - a counterpart a **package pin fixes** has exactly one, so the sweep
///   runs from there towards the candidate sites — forwards for a pin the
///   signal arrives on, backwards for one it leaves — and one sweep
///   answers the question for every candidate at once, exactly. This is
///   the ECP5 case above: a clock enters the die at a pad, and the pad is
///   `set_io`'d;
/// - a **movable** counterpart has one wire per site of its kind, 24 288
///   for a flip-flop. Seeding with all of them costs thirty times as much
///   and narrows nothing, because the sites of a kind are
///   interchangeable: if one is reachable they all are. So that direction
///   is swept from *this cell's* candidate pins outwards, and answers the
///   question that has actually been wrong — whether a path to that kind
///   of site exists **at all**. This is the iCE40 case above.
///
/// Either way it is one pass over the graph per globally-wired pin per
/// counterpart group, counted in [`PlaceWork::reach_steps`], and a sweep
/// stops as soon as it has its answer. It is paid once, before
/// legalisation; a move pays nothing but a binary search in
/// [`Placeable::allowed`], which
/// `the_reachability_check_does_not_grow_with_the_move_count` asserts by
/// running one design at two move efforts in one process.
///
/// # What it would and would not catch
///
/// Seeding with the union over where a movable counterpart *may* go makes
/// the answer a relaxation: a site is kept when **some** placement of the
/// other end could reach it, so the check never rejects a site that could
/// have worked, and it does not catch a buffer that reaches some sites of
/// a kind but not the ones the rest of the placement wants. It catches
/// exactly the two cases above. A counterpart a package pin fixes — the
/// pad, which is how a clock enters the die — is one seed and the answer
/// is exact; and a kind no site of which is reachable is rejected
/// whatever the relaxation.
/// Confines a global buffer a pad drives to the buffer sites the pad's
/// dedicated road reaches ([`PlaceOptions::clock_roads`]).
///
/// General routing reaches every buffer, so nothing here is about whether
/// a site works; it is about how. On a 7-series a clock-capable pad's
/// road climbs the buffer cascade from its own clock row, and so reaches
/// the sixteen buffers of its half of the die and not the other sixteen.
/// A buffer the placer put in the other half is fed over general routing,
/// a clock insertion that moves with every placement: on the
/// ChipWhisperer-Husky Plus the bus clock's buffers went to the half its
/// road does not reach, and their inputs arrived 4.9 to 10.8 ns after the
/// pad. Vivado will not place a pad's buffer there at all.
///
/// The sweep starts at the pad's pin and follows road nodes and the
/// bit-less pips that join a wire's pieces, and stops at a candidate
/// buffer's input. Each input a pad drives narrows the sites the inputs
/// before it left, so a `BUFGMUX` between two pads keeps the buffers both
/// reach; an input whose pad reaches none of them, whether a pad on no
/// road or one whose road and the others' do not meet, narrows nothing.
/// Only global buffers: a clock manager a pad feeds is reached by the
/// road only in the pad's own clock region, and nothing measured here
/// says it should be moved there.
fn confine_to_roads(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    info: &mut [Placeable],
    roads: &[bool],
) {
    if roads.is_empty() {
        return;
    }
    for index in 0..netlist.instances.len() {
        if !matches!(
            netlist.instances[index].kind.as_str(),
            "gb" | "bufh" | "bufr" | "bufio" | "bufmr"
        ) || info[index].fixed.is_some()
        {
            continue;
        }
        let Some(candidates) = sites_by_kind.get(&netlist.instances[index].kind) else {
            continue;
        };
        let mut allowed: Vec<usize> = info[index]
            .allowed
            .clone()
            .unwrap_or_else(|| candidates.clone());
        for pin in &netlist.instances[index].pins {
            let pin = &netlist.pins[*pin];
            if pin.output {
                continue;
            }
            let Some(driver) = pin.signal.and_then(|signal| netlist.signals[signal].driver) else {
                continue;
            };
            let driver = &netlist.pins[driver];
            let Some(pad) = info[driver.instance].fixed else {
                continue;
            };
            let targets: BTreeMap<NodeId, usize> = allowed
                .iter()
                .filter_map(|site| graph.sites[*site].pin(&pin.role).map(|node| (node, *site)))
                .collect();
            // The walk starts from the pad's pins in the site's own order: a
            // node is marked the first time it is reached, and one reached
            // first over a pip that is neither free nor on a road is not
            // walked on from, so the order can decide which sites are
            // reached. It was the set's own, which is a new one each run.
            let mut seen: HashSet<NodeId> = HashSet::new();
            let mut work: Vec<NodeId> = graph.sites[pad]
                .pin_nodes(&driver.role)
                .filter(|node| seen.insert(*node))
                .collect();
            let mut reached: Vec<usize> = Vec::new();
            while let Some(node) = work.pop() {
                for pip in graph.outgoing(node) {
                    let to = graph.pip(*pip).to;
                    if !seen.insert(to) {
                        continue;
                    }
                    if let Some(site) = targets.get(&to) {
                        reached.push(*site);
                    } else if roads.get(to as usize) == Some(&true)
                        || graph.pip_bits(*pip).is_empty()
                    {
                        work.push(to);
                    }
                }
            }
            if reached.is_empty() {
                continue;
            }
            reached.sort_unstable();
            reached.dedup();
            allowed = reached;
        }
        if allowed.len() < candidates.len() {
            info[index].allowed = Some(allowed);
            info[index].soft = true;
        }
    }
}

/// Holds a regional clock buffer and the clock pins it drives to one clock region,
/// which is as far as its lines go: `BUFH` and `BUFR` drive their region's clock
/// row and no other, and a load outside it could not be routed at all.
///
/// The region is the one its input's pad reaches, when a pad fixes it (Vivado
/// refuses any other for a `BUFR`, `Place 30-7`), then the one a fixed load is in,
/// and otherwise the first of the buffer's sites nearest the design's pads, so
/// that the logic stays where the placer would have had it. Every site of a kind
/// serves one region, from [`PlaceOptions::regional_sites`]. A `BUFIO`, which
/// reaches a bank's IO logic and has fixed loads, is held to the sites that reach
/// each: there being none is Vivado's `Place 30-126`, a load in another bank.
fn confine_regional_clocks(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    info: &mut [Placeable],
    options: &PlaceOptions,
) -> Result<(), PlaceError> {
    if options.regional_sites.is_empty() {
        return Ok(());
    }
    let width = graph.width;
    let region_of = |site: usize| -> u16 {
        let (x, y) = graph.sites[site].tile;
        options
            .clock_regions
            .get((y * width + x) as usize)
            .copied()
            .unwrap_or(NO_CLOCK_REGION)
    };
    // The middle of what a package pin holds, for a buffer nothing else places.
    let pads: Vec<(u32, u32)> = info
        .iter()
        .filter_map(|p| p.fixed)
        .map(|site| graph.sites[site].tile)
        .collect();
    let centre = if pads.is_empty() {
        (0, 0)
    } else {
        let n = u32::try_from(pads.len()).unwrap_or(1);
        (
            pads.iter().map(|p| p.0).sum::<u32>() / n,
            pads.iter().map(|p| p.1).sum::<u32>() / n,
        )
    };
    // A `BUFMR` first: a `BUFR` on one goes in its region.
    let mut order: Vec<usize> = (0..netlist.instances.len()).collect();
    order.sort_by_key(|i| netlist.instances[*i].kind != "bufmr");
    for index in order {
        let kind = netlist.instances[index].kind.clone();
        if !matches!(kind.as_str(), "bufh" | "bufr" | "bufio" | "bufmr") {
            continue;
        }
        let Some(all) = sites_by_kind.get(&kind) else {
            continue;
        };
        let candidates: Vec<usize> = info[index].allowed.clone().unwrap_or_else(|| all.clone());
        let output = netlist.instances[index]
            .pins
            .iter()
            .map(|p| &netlist.pins[*p])
            .find(|p| p.output)
            .and_then(|p| p.signal);
        let sinks: Vec<&NetPin> = output
            .into_iter()
            .flat_map(|s| netlist.signals[s].sinks.iter())
            .map(|p| &netlist.pins[*p])
            .collect();
        if kind == "bufio" {
            // A pad with no road to any is not clock-capable, or not of its
            // bank: `confine_to_roads` would have narrowed them otherwise.
            let on_a_pad = netlist.instances[index]
                .pins
                .iter()
                .map(|p| &netlist.pins[*p])
                .find(|p| p.role == "i")
                .and_then(|p| p.signal)
                .and_then(|s| netlist.signals[s].driver)
                .map(|d| netlist.pins[d].instance)
                .filter(|d| netlist.instances[*d].kind == "io");
            if let Some(pad) = on_a_pad
                && info[index].allowed.is_none()
            {
                return Err(PlaceError::NoReachableSite {
                    pin: format!("{}.i", netlist.instances[index].name),
                    kind: kind.clone(),
                    available: candidates.len(),
                    other: format!(
                        "{}.din (a `BUFIO` takes a clock-capable pad of its own bank)",
                        netlist.instances[pad].name
                    ),
                    inbound: true,
                });
            }
            let mut allowed = candidates.clone();
            for sink in &sinks {
                let Some(site) = info[sink.instance].fixed else {
                    continue;
                };
                let Some(start) = graph.sites[site].pin(&sink.role) else {
                    continue;
                };
                // Back from the load, over what has no choice and each pip
                // that does: a bank's clock lines are few.
                let mut seen = vec![start];
                let mut next = 0;
                while next < seen.len() && seen.len() < 512 {
                    let node = seen[next];
                    next += 1;
                    for pip in graph.incoming(node) {
                        let from = graph.pip(*pip).from;
                        let name = &graph.wire(from).name;
                        if !seen.contains(&from)
                            && (name.contains("IOCLK") || name.contains("OCLK"))
                        {
                            seen.push(from);
                        }
                    }
                }
                allowed.retain(|s| {
                    graph.sites[*s].pin("o").is_some_and(|o| {
                        seen.contains(&o)
                            || graph
                                .outgoing(o)
                                .iter()
                                .any(|pip| seen.contains(&graph.pip(*pip).to))
                    })
                });
                if allowed.is_empty() {
                    return Err(PlaceError::NoReachableSite {
                        pin: format!("{}.o", netlist.instances[index].name),
                        kind: kind.clone(),
                        available: candidates.len(),
                        other: format!(
                            "{}.{} (a `BUFIO` reaches its own bank's IO logic and no other: \
                             Vivado's Place 30-126)",
                            netlist.instances[sink.instance].name, sink.role
                        ),
                        inbound: false,
                    });
                }
            }
            allowed.sort_unstable();
            info[index].allowed = Some(allowed);
            info[index].soft = false;
            continue;
        }
        // Which region: a fixed load's, or else the nearest of what is left.
        let fixed_load = sinks
            .iter()
            .filter_map(|s| info[s.instance].fixed)
            .map(region_of)
            .find(|r| *r != NO_CLOCK_REGION);
        // A pad that drives a `BUFMR` or a `BUFH` keeps it in the pad's own
        // region: the sites of its row are the ones the pad's road reaches.
        let at_pad = netlist.instances[index]
            .pins
            .iter()
            .map(|p| &netlist.pins[*p])
            .find(|p| p.role == "i")
            .and_then(|p| p.signal)
            .and_then(|s| netlist.signals[s].driver)
            .and_then(|d| info[netlist.pins[d].instance].fixed)
            .map(region_of)
            .filter(|r| *r != NO_CLOCK_REGION && kind != "bufr");
        let served = |site: &usize| options.regional_sites.get(site).copied();
        let on_a_bufmr = netlist.instances[index]
            .pins
            .iter()
            .map(|p| &netlist.pins[*p])
            .find(|p| p.role == "i")
            .and_then(|p| p.signal)
            .and_then(|s| netlist.signals[s].driver)
            .map(|d| netlist.pins[d].instance)
            .filter(|d| netlist.instances[*d].kind == "bufmr")
            .and_then(|d| info[d].allowed.as_ref()?.first().and_then(served));
        let region = at_pad.or(fixed_load).or(on_a_bufmr).or_else(|| {
            candidates
                .iter()
                .min_by_key(|site| {
                    let (x, y) = graph.sites[**site].tile;
                    x.abs_diff(centre.0) + y.abs_diff(centre.1)
                })
                .and_then(served)
        });
        let Some(region) = region else {
            continue;
        };
        let mut allowed: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|site| served(site) == Some(region))
            .collect();
        allowed.sort_unstable();
        if allowed.is_empty() {
            return Err(PlaceError::NoReachableSite {
                pin: format!("{}.o", netlist.instances[index].name),
                kind: kind.clone(),
                available: candidates.len(),
                other: format!("clock region {region}"),
                inbound: false,
            });
        }
        info[index].allowed = Some(allowed);
        info[index].soft = false;
        // Its clock pins, on the same region's sites of their own kinds. A
        // `BUFMR`'s are buffers, which go where their own loads say.
        for sink in &sinks {
            let load = &netlist.instances[sink.instance];
            if info[sink.instance].fixed.is_some() || kind == "bufmr" {
                continue;
            }
            let Some(sites) = sites_by_kind.get(&load.kind) else {
                continue;
            };
            let mut here: Vec<usize> = info[sink.instance]
                .allowed
                .clone()
                .unwrap_or_else(|| sites.clone());
            here.retain(|site| region_of(*site) == region);
            here.sort_unstable();
            info[sink.instance].allowed = Some(here);
            info[sink.instance].soft = false;
        }
    }
    Ok(())
}

/// The fewest sites [`confine_to_input_budget`] leaves a cell, for each
/// cell of its kind held near the same pad, so that a budget too tight to
/// meet still leaves legalisation somewhere to put them all.
const INPUT_BUDGET_SITES: usize = 16;

/// Confines the registers a timed pad feeds to the sites near it that
/// its budget allows.
///
/// A pad has a domain of its own only when an input delay gives it one
/// (`xray::place_timing`), and then its data may arrive so late that the
/// register taking it must be close: on the ChipWhisperer-Husky Plus a
/// bus strobe launched on the edge that has to catch it leaves its
/// register a nanosecond or so of wire. The timing rounds cannot meet
/// that by weight: they move a cell a few tiles at a time, and the one
/// connection to its pad is outweighed by the dozens to its readers — the
/// placer put the bus's `reg_read` 73 tiles from its pad, and the bus
/// read nothing until it was moved. So the budget is turned into a
/// distance, from the timing's own figures: what the period leaves after
/// the pad's launch, the register's setup and a connection's fixed part,
/// at a connection's cost per tile. A register behind one cell — an
/// inverter between the pad and it — shares that distance with the cell,
/// each kept within a third so that the two hops fit. A cell keeps at
/// least [`INPUT_BUDGET_SITES`] sites for each cell of its kind held near
/// that pad, the nearest, when the budget allows fewer.
///
/// The registers that drive a pad an output delay holds
/// ([`PlaceTiming::output_delay`]) are confined the same way, by what the
/// pad's time leaves after its capture. A design with no input delays and
/// no output delays confines nothing.
fn confine_to_input_budget(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    info: &mut [Placeable],
    timing: &PlaceTiming,
) {
    let pin = |p: usize| timing.pins.get(p).copied().unwrap_or(PinTiming::Ignored);
    let mut targets: Vec<(usize, (u32, u32), f64)> = Vec::new();
    for (pad, held) in info.iter().enumerate() {
        let Some(site) = held.fixed else {
            continue;
        };
        let at = graph.sites[site].tile;
        for out in &netlist.instances[pad].pins {
            if pin(*out) != PinTiming::Start {
                continue;
            }
            // The pin's own domain: a pad only an output delay holds is in
            // its clock's domain for what ends at it, and starts nothing
            // timed.
            let Some(PathDomain::Clock(domain)) = timing.domain_of_pin(pad, *out) else {
                continue;
            };
            let Some(period) = timing.periods.get(domain) else {
                continue;
            };
            let budget = period - timing.launch_at(pad, *out) - timing.wire.0;
            let Some(signal) = netlist.pins[*out].signal else {
                continue;
            };
            for sink in &netlist.signals[signal].sinks {
                let cell = netlist.pins[*sink].instance;
                match pin(*sink) {
                    PinTiming::End => {
                        targets.push((
                            cell,
                            at,
                            (budget - timing.capture_at(cell, *sink)) / timing.wire.1,
                        ));
                    }
                    PinTiming::Through => {
                        for next in &netlist.instances[cell].pins {
                            if !netlist.pins[*next].output || pin(*next) != PinTiming::Through {
                                continue;
                            }
                            let Some(through) = netlist.pins[*next].signal else {
                                continue;
                            };
                            for end in &netlist.signals[through].sinks {
                                if pin(*end) != PinTiming::End {
                                    continue;
                                }
                                let register = netlist.pins[*end].instance;
                                let tiles = (budget
                                    - timing.cell[cell]
                                    - timing.wire.0
                                    - timing.capture_at(register, *end))
                                    / timing.wire.1;
                                targets.push((cell, at, tiles / 3.0));
                                targets.push((register, at, tiles / 3.0));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    // The cells held for a pad's input, which are held as they always were.
    let for_input: BTreeSet<usize> = targets.iter().map(|(cell, _, _)| *cell).collect();
    // And the other way: a pad an output delay holds
    // (`PlaceTiming::output_delay`) must be settled so long before its
    // clock's edge that the register driving it has only so much wire, which
    // one connection among a register's many cannot ask for by weight any
    // more than an input's can. What the pad's time leaves after its own
    // capture (the output buffer, the delay and the clock's way in), the
    // register's launch and a connection's fixed part is the distance; a
    // register behind one cell shares it with the cell as above. The time is
    // the period, or from a register on the clock's other edge or a related
    // clock the relation between the two.
    for (pad, held) in info.iter().enumerate() {
        let Some(site) = held.fixed else {
            continue;
        };
        if timing.output_delay_of(pad).is_none() {
            continue;
        }
        let at = graph.sites[site].tile;
        for end in &netlist.instances[pad].pins {
            if pin(*end) != PinTiming::End {
                continue;
            }
            let Some(PathDomain::Clock(domain)) = timing.domain_of_pin(pad, *end) else {
                continue;
            };
            let Some(period) = timing.periods.get(domain).copied() else {
                continue;
            };
            // What a path launched at `from`, an output of `cell`, has to
            // reach the pad in.
            let allowed_by_clocks = |cell: usize, from: usize| -> Option<f64> {
                match timing.domain_of_pin(cell, from) {
                    Some(PathDomain::Clock(d)) if d == domain => Some(period),
                    Some(PathDomain::Clock(d)) => timing
                        .related
                        .iter()
                        .find(|r| r.launch == d && r.capture == domain)
                        .map(|r| r.setup),
                    _ => None,
                }
            };
            let allowed = |cell: usize, from: usize| -> Option<f64> {
                // An exception naming both ends: a false path from this
                // register to the pad asks nothing of where it is, and a
                // maximum delay or a multicycle path gives its own time.
                let (cut, max, cycles) = timing.between.of_path(cell, pad);
                if cut {
                    return None;
                }
                if let Some(max) = max {
                    return Some(max);
                }
                let more = cycles.map_or(0.0, |c| f64::from(c.saturating_sub(1)) * period);
                let time = allowed_by_clocks(cell, from)?;
                Some(time + more)
            };
            let driver_of = |input: usize| {
                netlist.pins[input]
                    .signal
                    .and_then(|s| netlist.signals[s].driver)
            };
            let Some(driver) = driver_of(*end) else {
                continue;
            };
            let cell = netlist.pins[driver].instance;
            let capture = timing.capture_at(pad, *end) + timing.wire.0;
            match pin(driver) {
                PinTiming::Start => {
                    if let Some(time) = allowed(cell, driver) {
                        targets.push((
                            cell,
                            at,
                            (time - capture - timing.launch_at(cell, driver)) / timing.wire.1,
                        ));
                    }
                }
                PinTiming::Through => {
                    for input in &netlist.instances[cell].pins {
                        if netlist.pins[*input].output || pin(*input) != PinTiming::Through {
                            continue;
                        }
                        let Some(first) = driver_of(*input).filter(|d| pin(*d) == PinTiming::Start)
                        else {
                            continue;
                        };
                        let register = netlist.pins[first].instance;
                        let Some(time) = allowed(register, first) else {
                            continue;
                        };
                        let tiles = (time
                            - capture
                            - timing.cell[cell]
                            - timing.wire.0
                            - timing.launch_at(register, first))
                            / timing.wire.1;
                        targets.push((cell, at, tiles / 3.0));
                        targets.push((register, at, tiles / 3.0));
                    }
                }
                _ => {}
            }
        }
    }
    let mut confine = |cell: usize, at: (u32, u32), tiles: f64, least: usize| {
        if info[cell].fixed.is_some() {
            return;
        }
        let Some(candidates) = sites_by_kind.get(&netlist.instances[cell].kind) else {
            return;
        };
        let mut near: Vec<(u32, usize)> = candidates
            .iter()
            .filter(|site| info[cell].may_take(**site))
            .map(|site| {
                let (x, y) = graph.sites[*site].tile;
                (x.abs_diff(at.0) + y.abs_diff(at.1), *site)
            })
            .collect();
        near.sort_unstable();
        let keep = near
            .iter()
            .take_while(|(d, _)| f64::from(*d) <= tiles)
            .count()
            .max(least)
            .min(near.len());
        if keep == 0 || keep == candidates.len() {
            return;
        }
        let mut allowed: Vec<usize> = near[..keep].iter().map(|(_, site)| *site).collect();
        // A cell held for a pad's output delay that a region holds elsewhere
        // stays the region's: the sites near the pad are none it may take,
        // and holding it to them left it nowhere at all, which stopped the
        // placement. Its path is as late as the region makes it, and the
        // timing says so.
        if !for_input.contains(&cell)
            && let Some((rect, _)) = &info[cell].region
            && !allowed.iter().any(|site| {
                let (x, y) = graph.sites[*site].tile;
                rect.holds(x, y)
            })
        {
            return;
        }
        allowed.sort_unstable();
        info[cell].allowed = Some(allowed);
        info[cell].soft = true;
    };
    // A cell some paths reach several ways is held to the tightest; and
    // the sites kept grow with how many cells of a kind are held around
    // one pad, since cells that may not share a slice — the Husky Plus's
    // bus strobe reaches seven registers of four control sets through one
    // table — need a slice each.
    let mut tightest: BTreeMap<usize, ((u32, u32), f64)> = BTreeMap::new();
    for (cell, at, tiles) in targets {
        let entry = tightest.entry(cell).or_insert((at, tiles));
        if tiles < entry.1 {
            *entry = (at, tiles);
        }
    }
    let mut crowd: BTreeMap<((u32, u32), &str), usize> = BTreeMap::new();
    for (cell, (at, _)) in &tightest {
        *crowd
            .entry((*at, netlist.instances[*cell].kind.as_str()))
            .or_default() += 1;
    }
    for (cell, (at, tiles)) in &tightest {
        let n = crowd[&(*at, netlist.instances[*cell].kind.as_str())];
        confine(*cell, *at, *tiles, INPUT_BUDGET_SITES * n);
    }
}

fn confine_to_reachable(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    info: &mut [Placeable],
    report: &mut PlacementReport,
) -> Result<(), PlaceError> {
    // Which kinds have a bel pin on a global wire at all. One pass over
    // the sites, so a family whose bels have none — every one but the
    // ECP5 and the iCE40-like fabric's `gb` — leaves at the first `if`.
    let mut global_pins: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for site in &graph.sites {
        if global_pins.contains_key(site.kind.as_str()) {
            continue;
        }
        let roles: Vec<&str> = site
            .pins
            .iter()
            .filter(|(_, node)| graph.wire(*node).global)
            .map(|(role, _)| role.as_str())
            .collect();
        if !roles.is_empty() {
            global_pins.insert(site.kind.as_str(), roles);
        }
    }
    if global_pins.is_empty() {
        return Ok(());
    }

    let mut sweep = Sweep::new(graph.nodes.len());
    for index in 0..netlist.instances.len() {
        let kind = netlist.instances[index].kind.clone();
        let Some(roles) = global_pins.get(kind.as_str()) else {
            continue;
        };
        let Some(candidates) = sites_by_kind.get(&kind) else {
            continue;
        };
        let mut allowed: Vec<usize> = candidates.clone();
        let mut narrowed = false;
        for pin_index in netlist.instances[index].pins.clone() {
            let role = netlist.pins[pin_index].role.clone();
            let output = netlist.pins[pin_index].output;
            if !roles.contains(&role.as_str()) {
                continue;
            }
            let Some(signal) = netlist.pins[pin_index].signal else {
                continue;
            };
            let others: Vec<usize> = if output {
                netlist.signals[signal].sinks.clone()
            } else {
                netlist.signals[signal].driver.into_iter().collect()
            };
            // One sweep per *group* of counterparts that share a seed set:
            // every flip-flop's `clk` asks the same question of the same
            // wires, and a design has sixteen of them.
            let mut asked: Vec<String> = Vec::new();
            for other in others {
                let op = &netlist.pins[other];
                if op.instance == index {
                    continue;
                }
                let key = match info[op.instance].fixed {
                    Some(site) => format!("={site}:{}", op.role),
                    None => format!("~{}:{}", netlist.instances[op.instance].kind, op.role),
                };
                if asked.contains(&key) {
                    continue;
                }
                asked.push(key);
                let theirs = seed_wires(netlist, graph, sites_by_kind, info, op);
                if theirs.is_empty() {
                    continue;
                }
                let mut ours: Vec<NodeId> = allowed
                    .iter()
                    .filter_map(|site| graph.sites[*site].pin(&role))
                    .collect();
                ours.sort_unstable();
                ours.dedup();
                let fail = || PlaceError::NoReachableSite {
                    pin: format!("{}.{role}", netlist.instances[index].name),
                    kind: kind.clone(),
                    available: candidates.len(),
                    other: format!("{}.{}", netlist.instances[op.instance].name, op.role),
                    inbound: !output,
                };
                // Which end to sweep from is decided by which end has one
                // wire. A counterpart a package pin fixes has exactly one,
                // so the sweep starts there and the answer is exact for
                // every candidate site at once. A movable counterpart has
                // one per site of its kind — twenty-four thousand for a
                // flip-flop — and seeding with all of them answers the
                // same question at thirty times the cost and narrows
                // nothing, because the sites of a kind are
                // interchangeable: if one is reachable they all are. So
                // that direction is swept from *our* candidate pins
                // instead, and the question it answers is the one that has
                // been wrong — whether a path to that kind exists at all.
                if info[op.instance].fixed.is_some() {
                    sweep.mark(graph, &theirs, !output, &ours, ours.len());
                    let before = allowed.len();
                    allowed.retain(|site| {
                        graph.sites[*site]
                            .pin(&role)
                            .is_some_and(|node| sweep.reached(node))
                    });
                    narrowed |= allowed.len() != before;
                    if allowed.is_empty() {
                        return Err(fail());
                    }
                    // A cell a package pin fixes has one site rather than a
                    // choice of them, so a constraint that asks for an
                    // unreachable one is refused here too — with the
                    // counterpart that ruled it out named, which is what a
                    // later check could not have said.
                    if info[index]
                        .fixed
                        .is_some_and(|site| allowed.binary_search(&site).is_err())
                    {
                        return Err(fail());
                    }
                } else if sweep.mark(graph, &ours, output, &theirs, 1) == 0 {
                    return Err(fail());
                }
            }
        }
        // A cell a package pin fixes keeps the site the pin names; the
        // loop above has already refused one that cannot be connected.
        if !narrowed || info[index].fixed.is_some() {
            continue;
        }
        report.reach.push((
            netlist.instances[index].name.clone(),
            allowed.len(),
            candidates.len(),
        ));
        info[index].allowed = Some(allowed);
    }
    report.reach.sort();
    Ok(())
}

/// Every wire the other end of a signal could be on: the one its package
/// pin fixes it to, or that role's wire on every site of its kind inside
/// its region.
///
/// Sorted and deduplicated, so the seeds do not depend on the order the
/// netlist happened to give the pins.
fn seed_wires(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    info: &[Placeable],
    pin: &NetPin,
) -> Vec<NodeId> {
    let mut out: Vec<NodeId> = Vec::new();
    if let Some(site) = info[pin.instance].fixed {
        out.extend(graph.sites[site].pin(&pin.role));
    } else if let Some(sites) = sites_by_kind.get(&netlist.instances[pin.instance].kind) {
        let region = info[pin.instance].region.as_ref().map(|(rect, _)| rect);
        for site in sites {
            let (x, y) = graph.sites[*site].tile;
            if region.is_some_and(|rect| !rect.holds(x, y)) {
                continue;
            }
            out.extend(graph.sites[*site].pin(&pin.role));
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// A sparse symmetric matrix in the shape a conjugate gradient wants.
#[derive(Clone, Debug, Default)]
pub struct Sparse {
    /// The diagonal.
    diagonal: Vec<f64>,
    /// Off-diagonal entries per row, as `(column, value)`.
    rows: Vec<Vec<(usize, f64)>>,
}

impl Sparse {
    /// An `n` by `n` zero matrix.
    pub fn new(n: usize) -> Self {
        Sparse {
            diagonal: vec![0.0; n],
            rows: vec![Vec::new(); n],
        }
    }

    /// Adds `value` to entry `(i, j)`.
    pub fn add(&mut self, i: usize, j: usize, value: f64) {
        if i == j {
            self.diagonal[i] += value;
            return;
        }
        match self.rows[i].iter_mut().find(|(c, _)| *c == j) {
            Some(slot) => slot.1 += value,
            None => self.rows[i].push((j, value)),
        }
    }

    /// Adds `value` at `(i, j)` and `(j, i)`, off the diagonal, knowing
    /// neither entry exists yet: a star net's centre is a variable of its
    /// own, so its entries are new, and [`Sparse::add`]'s search along the
    /// row was what made a 13,000-pin clock net quadratic.
    fn add_new_pair(&mut self, i: usize, j: usize, value: f64) {
        self.rows[i].push((j, value));
        self.rows[j].push((i, value));
    }

    /// Adds every entry of `other`, a matrix of the same order, to this
    /// one, off-diagonal entries as new ones.
    fn absorb(&mut self, other: &Sparse) {
        for (i, value) in other.diagonal.iter().enumerate() {
            self.diagonal[i] += value;
        }
        for (i, row) in other.rows.iter().enumerate() {
            self.rows[i].extend_from_slice(row);
        }
    }

    /// Grows the matrix by `extra` rows and columns of zeros.
    fn grow(&mut self, extra: usize) {
        let n = self.diagonal.len() + extra;
        self.diagonal.resize(n, 0.0);
        self.rows.resize(n, Vec::new());
    }

    /// The order of the matrix.
    pub fn len(&self) -> usize {
        self.diagonal.len()
    }

    /// True when the matrix is empty.
    pub fn is_empty(&self) -> bool {
        self.diagonal.is_empty()
    }

    /// `out = self * v`.
    pub fn multiply(&self, v: &[f64], out: &mut [f64]) {
        for i in 0..self.diagonal.len() {
            let mut sum = self.diagonal[i] * v[i];
            for (j, value) in &self.rows[i] {
                sum += value * v[*j];
            }
            out[i] = sum;
        }
    }
}

/// Solves `a x = b` by conjugate gradient, from `x = 0`.
///
/// `a` must be symmetric and positive definite, which the net model plus
/// the pull towards the middle of the die makes it. The iteration stops
/// when the residual is small or after `iterations` steps, whichever
/// comes first; an analytic placement is a hint, so an approximate
/// solution is a fine one.
///
/// ```
/// use reticle::fpga::place::{Sparse, solve};
/// let mut a = Sparse::new(2);
/// a.add(0, 0, 2.0);
/// a.add(1, 1, 2.0);
/// a.add(0, 1, -1.0);
/// a.add(1, 0, -1.0);
/// let x = solve(&a, &[1.0, 1.0], 50);
/// assert!((x[0] - 1.0).abs() < 1e-9 && (x[1] - 1.0).abs() < 1e-9);
/// ```
pub fn solve(a: &Sparse, b: &[f64], iterations: u32) -> Vec<f64> {
    let n = a.len();
    let mut x = vec![0.0; n];
    if n == 0 {
        return x;
    }
    let mut r = b.to_vec();
    let mut p = r.clone();
    let mut ap = vec![0.0; n];
    let mut rs = dot(&r, &r);
    let tolerance = 1e-12 * rs.max(1.0);
    for _ in 0..iterations {
        if rs <= tolerance {
            break;
        }
        a.multiply(&p, &mut ap);
        let denominator = dot(&p, &ap);
        if denominator.abs() < f64::MIN_POSITIVE {
            break;
        }
        let alpha = rs / denominator;
        for i in 0..n {
            x[i] += alpha * p[i];
            r[i] -= alpha * ap[i];
        }
        let next = dot(&r, &r);
        let beta = next / rs;
        for i in 0..n {
            p[i] = r[i] + beta * p[i];
        }
        rs = next;
    }
    x
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// The analytic pass: builds the two systems and solves them.
fn solve_analytic(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    options: &PlaceOptions,
) -> Vec<(f64, f64)> {
    solve_analytic_with(netlist, graph, info, options, CLIQUE_PINS)
}

/// [`solve_analytic`] with the clique bound a parameter, so that a test
/// can solve one net both ways.
fn solve_analytic_with(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    options: &PlaceOptions,
    clique_pins: usize,
) -> Vec<(f64, f64)> {
    let n = netlist.instances.len();
    let (a, bx, by) = net_system(netlist, graph, info, clique_pins);
    let x = solve(&a, &bx, options.analytic_iterations);
    let y = solve(&a, &by, options.analytic_iterations);
    x.into_iter().zip(y).take(n).collect()
}

/// The two linear systems [`solve_analytic_with`] solves, one per axis,
/// sharing their matrix: every net as a clique or a star, each instance
/// pulled weakly to the middle, and the fixed ones held.
fn net_system(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    clique_pins: usize,
) -> (Sparse, Vec<f64>, Vec<f64>) {
    let n = netlist.instances.len();
    let mut a = Sparse::new(n);
    let mut bx = vec![0.0; n];
    let mut by = vec![0.0; n];
    // A weak pull to the middle keeps a design with no fixed pin from
    // collapsing onto one point and the matrix from being singular.
    let centre = (f64::from(graph.width) / 2.0, f64::from(graph.height) / 2.0);
    for i in 0..n {
        a.add(i, i, ANCHOR_WEIGHT);
        bx[i] += ANCHOR_WEIGHT * centre.0;
        by[i] += ANCHOR_WEIGHT * centre.1;
    }
    for i in 0..n {
        if let Some(site) = info[i].fixed {
            let (x, y) = graph.sites[site].tile;
            a.add(i, i, FIXED_WEIGHT);
            bx[i] += FIXED_WEIGHT * f64::from(x);
            by[i] += FIXED_WEIGHT * f64::from(y);
        }
    }
    // Which signal last counted each instance, so that a net's members are
    // found in one pass: `members.contains` was quadratic in the fan-out.
    let mut seen: Vec<usize> = vec![usize::MAX; n];
    let mut members: Vec<usize> = Vec::new();
    for (index, signal) in netlist.signals.iter().enumerate() {
        members.clear();
        for pin in signal.driver.iter().chain(signal.sinks.iter()) {
            let instance = netlist.pins[*pin].instance;
            if seen[instance] != index {
                seen[instance] = index;
                members.push(instance);
            }
        }
        if members.len() < 2 {
            continue;
        }
        // The clique model: every pair, weighted so that the total weight
        // of a k-pin net does not grow with k^2.
        let k = members.len() as f64;
        let weight = 2.0 / (k - 1.0) / k;
        if members.len() > clique_pins {
            // The same net as a star: a centre of its own, joined to each
            // member with weight `k * weight`. Eliminating the centre gives
            // `weight * (k I - 1 1')`, which is the clique's Laplacian, so
            // the system's solution is the clique's — a conjugate gradient
            // cut off early lands near it rather than on it — and the cost
            // is k entries, not k^2.
            let centre = a.len();
            a.grow(1);
            bx.push(0.0);
            by.push(0.0);
            let star = k * weight;
            for i in &members {
                a.add(*i, *i, star);
                a.add(centre, centre, star);
                a.add_new_pair(*i, centre, -star);
            }
            continue;
        }
        for (index, i) in members.iter().enumerate() {
            for j in &members[index + 1..] {
                a.add(*i, *i, weight);
                a.add(*j, *j, weight);
                a.add(*i, *j, -weight);
                a.add(*j, *i, -weight);
            }
        }
    }
    (a, bx, by)
}

/// The pull of the die's middle on every instance.
const ANCHOR_WEIGHT: f64 = 1e-3;

/// Solves `a x = b` by conjugate gradient preconditioned with `a`'s
/// diagonal, starting from `x` and leaving the answer there.
///
/// [`solve`] starts from zero and is unpreconditioned, which is all a
/// small design's one solve needs. [`global_place`] solves the same system
/// thirty times with a little more pull each time, so it starts each solve
/// from the last answer; and a design's diagonal runs from a cell on one
/// two-pin net to a star's centre on a clock of thousands, which is what
/// the preconditioner evens out.
fn solve_from(a: &Sparse, b: &[f64], x: &mut [f64], iterations: u32) {
    let n = a.len();
    if n == 0 {
        return;
    }
    let mut ap = vec![0.0; n];
    a.multiply(x, &mut ap);
    let mut r: Vec<f64> = b.iter().zip(&ap).map(|(b, ax)| b - ax).collect();
    let inverse: Vec<f64> = a
        .diagonal
        .iter()
        .map(|d| if *d > 0.0 { 1.0 / d } else { 1.0 })
        .collect();
    let mut z: Vec<f64> = r.iter().zip(&inverse).map(|(r, m)| r * m).collect();
    let mut p = z.clone();
    let mut rz = dot(&r, &z);
    let tolerance = 1e-14 * dot(b, b).max(1.0);
    for _ in 0..iterations {
        if dot(&r, &r) <= tolerance {
            break;
        }
        a.multiply(&p, &mut ap);
        let denominator = dot(&p, &ap);
        if denominator.abs() < f64::MIN_POSITIVE {
            break;
        }
        let alpha = rz / denominator;
        for i in 0..n {
            x[i] += alpha * p[i];
            r[i] -= alpha * ap[i];
            z[i] = r[i] * inverse[i];
        }
        let next = dot(&r, &z);
        let beta = next / rz;
        for i in 0..n {
            p[i] = z[i] + beta * p[i];
        }
        rz = next;
    }
}

/// How many rounds of spreading and solving [`global_place`] makes.
const GLOBAL_ROUNDS: u32 = 30;

/// How strongly, per round, [`global_place`] pulls a cell to where it was
/// spread, against a two-pin net's pull of one.
const GLOBAL_PULL: f64 = 0.05;

/// The conjugate-gradient iterations of each of [`global_place`]'s solves
/// after the first, which gets four times as many.
const GLOBAL_ITERATIONS: u32 = 300;

/// The fewest cells a kind needs before [`global_place`] spreads it. A
/// handful of clock managers or global buffers are placed by the nets
/// that reach them, as before; spreading four MMCMs over five sites moved
/// them onto interconnect the flow then refused (`fpga_xray_cmt`).
const GLOBAL_SPREAD_MIN: usize = 32;

/// What [`global_place`] returns: where every cell should go, and the
/// kinds it spread as `(kind, cells)`.
type GlobalPlacement = (Vec<(f64, f64)>, Vec<(String, usize)>);

/// One kind [`global_place`] spreads: its name, its movable cells, and the
/// tiles of the sites they may go to.
type SpreadKind = (String, Vec<usize>, Vec<(u32, u32)>);

/// Global placement for a design dense enough that one solve and one
/// spread throw the solve's answer away: what [`dense_kinds`] decides.
/// Returns where every cell should go and the kinds it spread.
///
/// # What it replaced, and why
///
/// One quadratic solve piles a design at the middle of the die; spreading
/// that by bisection keeps the solve's order along each axis but not its
/// neighbourhoods, and a cell the one spread left alone — a flip-flop,
/// whose slice shares its clock — was then solved again around the spread
/// ones, which piled the flip-flops instead. On NewAE's ChipWhisperer-Husky
/// the 17,333 flip-flops in no macro ended 35 tiles from where that solve
/// put them, and `esad`'s 256-stage chain of reference samples had its
/// neighbouring stages 60 to 70 tiles apart: the anneal, whose moves are a
/// few tiles once it is cool, cannot untangle a chain scrambled across the
/// die. Its wirelength after annealing was 964,496.
///
/// This is SimPL (Kim, Lee and Markov, 2012) in its simplest form. Each
/// round spreads every kind of at least [`GLOBAL_SPREAD_MIN`] cells over its
/// own sites by [`bisect`] — an *upper bound*, legal-ish and long — and
/// solves again with each cell drawn towards its spread position — the
/// *lower bound*, short and piled — by a pull that grows each round, so
/// that the two meet. The pull is divided by the square root of the
/// distance between them, which makes a far cell's pull nearer linear in
/// the distance than quadratic, as SimPL's own anchors are. A macro's
/// members other than its anchor follow the anchor. The answer is the last
/// round's spread positions, so every kind is legalised from a place that
/// has room, flip-flops included.
///
/// Measured on the Husky with the same netlist: 30 rounds at a pull of
/// 0.05 took legalisation's displacement from 20.2 tiles to 5.5 and the
/// wirelength after annealing from 964,496 to 636,749, and the route's
/// overuse at the sixth pass from 71,569 nodes to 48,589. A pull of 0.01,
/// 0.1, 0.2 or 0.5 and 50 or 60 rounds all ended between 639,724 and
/// 703,803: the anneal, not the rounds, is what is left.
fn global_place(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    macros: &[Macro],
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    timing: Option<&PlaceTiming>,
    compact: bool,
) -> GlobalPlacement {
    let n = netlist.instances.len();
    let mut follower = vec![false; n];
    for m in macros {
        for (member, _, _) in &m.members {
            if *member != m.anchor {
                follower[*member] = true;
            }
        }
    }
    let (nets, bx, by) = net_system(netlist, graph, info, CLIQUE_PINS);
    let centre = (f64::from(graph.width) / 2.0, f64::from(graph.height) / 2.0);
    let mut x = vec![centre.0; nets.len()];
    let mut y = vec![centre.1; nets.len()];
    solve_from(&nets, &bx, &mut x, 4 * GLOBAL_ITERATIONS);
    solve_from(&nets, &by, &mut y, 4 * GLOBAL_ITERATIONS);
    let mut positions: Vec<(f64, f64)> = x.iter().zip(&y).take(n).map(|(a, b)| (*a, *b)).collect();
    let taken: HashSet<usize> = info.iter().filter_map(|p| p.fixed).collect();
    // Each spread kind's movable cells and the sites they may go to.
    let mut kinds: Vec<SpreadKind> = Vec::new();
    for (kind, sites) in sites_by_kind {
        let cells: Vec<usize> = (0..n)
            .filter(|i| {
                netlist.instances[*i].kind == *kind
                    && info[*i].fixed.is_none()
                    && info[*i].region.is_none()
                    && info[*i].allowed.is_none()
                    && !follower[*i]
            })
            .collect();
        if cells.len() < GLOBAL_SPREAD_MIN {
            continue;
        }
        let mut free: Vec<(u32, u32)> = sites
            .iter()
            .filter(|s| !taken.contains(s))
            .map(|s| graph.sites[*s].tile)
            .collect();
        if compact {
            free = near_the_solve(&free, &cells, &positions);
        }
        kinds.push((kind.clone(), cells, free));
    }
    let spread_all = |positions: &[(f64, f64)]| -> Vec<(f64, f64)> {
        let mut upper = positions.to_vec();
        for (_, cells, sites) in &kinds {
            let mut items: Vec<(usize, f64, f64)> = cells
                .iter()
                .map(|i| (*i, positions[*i].0, positions[*i].1))
                .collect();
            let mut sites = sites.clone();
            bisect(&mut items, &mut sites, &mut upper);
        }
        for m in macros {
            let dx = upper[m.anchor].0 - positions[m.anchor].0;
            let dy = upper[m.anchor].1 - positions[m.anchor].1;
            for (member, _, _) in &m.members {
                if *member != m.anchor && info[*member].fixed.is_none() {
                    upper[*member] = (positions[*member].0 + dx, positions[*member].1 + dy);
                }
            }
        }
        upper
    };

    // The critical connections' own springs, from the last analysis: see
    // `GLOBAL_TIMING_WEIGHT`.
    let mut critical = Sparse::new(nets.len());
    for round in 1..=GLOBAL_ROUNDS {
        let upper = spread_all(&positions);
        if let Some(timing) = timing
            && round >= GLOBAL_TIMING_FROM
            && (round - GLOBAL_TIMING_FROM).is_multiple_of(GLOBAL_TIMING_EVERY)
        {
            critical = critical_springs(netlist, timing, &upper, nets.len());
        }
        let pull = GLOBAL_PULL * f64::from(round);
        let mut a = nets.clone();
        a.absorb(&critical);
        let (mut bx, mut by) = (bx.clone(), by.clone());
        for i in 0..n {
            if info[i].fixed.is_some() {
                continue;
            }
            let (ux, uy) = upper[i];
            let (px, py) = positions[i];
            let weight = pull / ((ux - px).abs() + (uy - py).abs()).max(1.0).sqrt();
            a.add(i, i, weight);
            bx[i] += weight * ux;
            by[i] += weight * uy;
        }
        solve_from(&a, &bx, &mut x, GLOBAL_ITERATIONS);
        solve_from(&a, &by, &mut y, GLOBAL_ITERATIONS);
        positions = x.iter().zip(&y).take(n).map(|(a, b)| (*a, *b)).collect();
    }
    let spread = kinds
        .iter()
        .map(|(kind, cells, _)| (kind.clone(), cells.len()))
        .collect();
    (spread_all(&positions), spread)
}

/// The share of the sites in the box [`near_the_solve`] gives a sparse
/// kind that its cells fill.
const COMPACT_DENSITY: f64 = 0.6;

/// Of `sites`, the tiles of those inside the smallest box around where the
/// first solve put `cells` — grown evenly from the box of the middle half of
/// them — that holds `cells.len()` over [`COMPACT_DENSITY`] of them, in
/// `sites`' order; all of them when no box smaller than theirs does.
///
/// For a design [`global_place`] places though [`dense_kinds`] did not ask:
/// spread over every site of its kind, a design that fills a tenth of the
/// fabric it was given is spread over all of it, and on `rv32_mcu` that
/// was a wirelength of 42,432 at legalisation against 9,234 from one solve.
fn near_the_solve(
    sites: &[(u32, u32)],
    cells: &[usize],
    positions: &[(f64, f64)],
) -> Vec<(u32, u32)> {
    let want = (cells.len() as f64 / COMPACT_DENSITY).ceil();
    if cells.is_empty() || sites.len() as f64 <= want {
        return sites.to_vec();
    }
    let mut xs: Vec<f64> = cells.iter().map(|c| positions[*c].0).collect();
    let mut ys: Vec<f64> = cells.iter().map(|c| positions[*c].1).collect();
    xs.sort_by(f64::total_cmp);
    ys.sort_by(f64::total_cmp);
    let quarter = cells.len() / 4;
    let three = cells.len() - 1 - quarter;
    let (x0, x1, y0, y1) = (xs[quarter], xs[three], ys[quarter], ys[three]);
    let (mut lo, mut hi) = (0.0f64, f64::from(u32::MAX));
    let inside = |g: f64| {
        sites
            .iter()
            .filter(|(x, y)| {
                let (x, y) = (f64::from(*x), f64::from(*y));
                x >= x0 - g && x <= x1 + g && y >= y0 - g && y <= y1 + g
            })
            .count() as f64
    };
    if inside(0.0) >= want {
        hi = 0.0;
    }
    // Whole tiles: the box grows a tile at a time, by bisection.
    for _ in 0..40 {
        if hi - lo <= 1.0 {
            break;
        }
        let mid = ((lo + hi) / 2.0).floor();
        if inside(mid) >= want {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let g = hi;
    sites
        .iter()
        .copied()
        .filter(|(x, y)| {
            let (x, y) = (f64::from(*x), f64::from(*y));
            x >= x0 - g && x <= x1 + g && y >= y0 - g && y <= y1 + g
        })
        .collect()
}

/// The round of [`global_place`] from which its solves weigh timing,
/// and every how many rounds after that the paths are analysed again.
const GLOBAL_TIMING_FROM: u32 = 10;

/// See [`GLOBAL_TIMING_FROM`].
const GLOBAL_TIMING_EVERY: u32 = 5;

/// What a connection of criticality one adds to the pull between its
/// driver and its sink in [`global_place`]'s solves, against a two-pin
/// net's pull of one; a connection of criticality `c` adds this times
/// `c` raised to [`PlaceTiming::exponent`].
///
/// The anneal's timing rounds move a cell a few tiles at a time, so a
/// path the global placement scattered stays scattered: on the
/// ChipWhisperer-Husky Plus a path of the 4 ns ADC domain went (80, 93),
/// (56, 66), (61, 62), (98, 46), (74, 46), 7.5 ns, and 509 of the
/// domain's endpoints were late after routing on every seed. Weighting
/// critical connections in the quadratic system is the net weighting of
/// timing-driven analytical placement (Kong, *A novel net weighting
/// algorithm for timing-driven placement*, ICCAD 2002; quoted, not
/// checked here), applied to SimPL's rounds. At five seeds of the Husky
/// Plus (2026-10-30) it took the routed latest ADC path from 10.0–10.3 ns
/// to 7.5–8.4 and the route's visits from 49 to 26 billion; the part
/// passed as many of NewAE's tests (27.4 against 28.4, within one seed's
/// spread). Sixteen pulled tighter, to 7.0–7.9 ns, and routed in twice
/// the visits, for 29.0.
const GLOBAL_TIMING_WEIGHT: f64 = 4.0;

/// The springs [`GLOBAL_TIMING_WEIGHT`] adds, by an analysis of the
/// paths with each cell at `positions` (rounded to tiles as the anneal's
/// estimate rounds them), in a matrix of order `order`.
fn critical_springs(
    netlist: &Netlist,
    timing: &PlaceTiming,
    positions: &[(f64, f64)],
    order: usize,
) -> Sparse {
    let mut wire = vec![0.0f64; netlist.pins.len()];
    for signal in &netlist.signals {
        let Some(driver) = signal.driver else {
            continue;
        };
        let (fx, fy) = positions[netlist.pins[driver].instance];
        let wide = signal.sinks.len() > WIDE_FANOUT;
        for sink in &signal.sinks {
            let (tx, ty) = positions[netlist.pins[*sink].instance];
            let tiles = (fx - tx).abs().round() + (fy - ty).abs().round();
            let (a, b, c) = timing.wire;
            wire[*sink] = a + b * tiles + if wide { c * tiles } else { 0.0 };
        }
    }
    let (criticality, _) = path_criticality(netlist, timing, &wire);
    let mut springs = Sparse::new(order);
    for signal in &netlist.signals {
        let Some(driver) = signal.driver else {
            continue;
        };
        let from = netlist.pins[driver].instance;
        for sink in &signal.sinks {
            let to = netlist.pins[*sink].instance;
            let c = criticality.get(*sink).copied().unwrap_or(0.0);
            if to == from || c <= 0.0 {
                continue;
            }
            let weight = GLOBAL_TIMING_WEIGHT * c.powi(timing.exponent);
            springs.add(from, from, weight);
            springs.add(to, to, weight);
            springs.add_new_pair(from, to, -weight);
        }
    }
    springs
}

/// The most pins a net may have and still be modelled as a clique by the
/// analytic solve; a larger one is the equivalent star. Small enough that
/// a clock or reset net — 13,000 pins on the ChipWhisperer-Husky, whose
/// clique took the solve hours — is a star, and large enough that every
/// net of the designs the golden placements pin is still the clique it
/// was, summed in the same order.
const CLIQUE_PINS: usize = 64;
/// The pull of a package pin on the instance tied to it, which has to
/// dominate every net the instance is on.
const FIXED_WEIGHT: f64 = 1e3;

// ---------------------------------------------------------------------------
// Legalisation
// ---------------------------------------------------------------------------

/// Rounds an analytic coordinate onto the grid.
///
/// The solver works in tile coordinates but has no idea the grid is
/// finite, so a strongly pulled instance can land outside it. Clamping
/// first makes the conversion exact: after the clamp the value is in
/// `0 ..= limit`, which every grid this crate can hold fits in a `u32`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped into the grid first, so the value is a small non-negative integer"
)]
fn to_grid(value: f64, size: u32) -> u32 {
    let limit = f64::from(size.saturating_sub(1));
    let clamped = value.round().clamp(0.0, limit);
    clamped as u32
}

/// The share of a kind's sites its cells must fill before
/// [`dense_kinds`] counts it, and the design is placed by
/// [`global_place`].
///
/// It was a half, and on NewAE's Husky gateware that was a switch thrown
/// by noise: 16,842 spreadable lookup tables against 32,600 sites were
/// spread, and once the mapper needed fewer, 15,612 were not, so
/// legalisation moved a cell 48.3 tiles where it had moved one 20.9 and
/// the wirelength after annealing was 1,184,807 where it could be
/// 889,405 — and the route was the worse for it from the first pass. At
/// a third those 15,612 are spread. At zero the carry chains are spread
/// too, 1,681 of 8,150 sites, and their macros' flip-flops with them,
/// all over the die: flip-flop legalisation then stops, refused by
/// control sets, which is the reason there is a threshold at all.
///
/// A third was then too high for the Husky Plus, the same gateware on an
/// XC7A100T: its 16,712 spreadable lookup tables fill 26.4 % of 63,400
/// sites, so it was placed by one solve, to a half-perimeter wirelength
/// after annealing of 860,323 against the Husky's 635,591, and the route
/// never converged — at the twentieth pass a pass took seventeen minutes
/// and was getting slower. Placed globally, 691,296, and the route fell to
/// 8,561 overused nodes by the eighth pass where it had been at 31,461.
/// A fifth spreads it. The carry chains' trouble above was the one spread
/// that preceded [`global_place`], which spreads every kind of
/// [`GLOBAL_SPREAD_MIN`] cells once it runs, the Husky's carry chains
/// among them. What a design a tenth full gains or loses by global
/// placement has not been measured.
const SPREAD_FROM: f64 = 0.2;

/// And how many cells it must have. A handful of clock managers on a part
/// with five sites fill most of them, and the legaliser places a handful
/// as well as bisection could; spreading the four MMCMs of
/// `testdata/fpga/husky/clock_managers.v` moved them, and with them where
/// the second solve put the flip-flops they clock, onto general
/// interconnect the flow then refused (`fpga_xray_cmt`).
const SPREAD_MIN: usize = 256;

/// The site kinds of [`SPREAD_MIN`] cells or more that fill more than
/// [`SPREAD_FROM`] of their sites, as `(kind, cells)`: a design with any is
/// placed by [`global_place`], and one with none by one solve, which a
/// small design's legaliser moves a tile or so.
///
/// Until 2026-10-20 this spread those kinds itself, once, and what follows
/// is why that was needed and what it did.
///
/// A quadratic solve puts a design's cells where its nets pull them and
/// nowhere near where they fit: on the ChipWhisperer-Husky, 95 % of whose
/// lookup-table sites are used and 98 of whose cells a pin fixes, the
/// solve piled them about the middle, the legaliser took sites outward
/// from there in the order of the targets, and a cell ended **sixty
/// tiles** on average from where the solve had put it — the solve's
/// answer thrown away, and the anneal left to find a placement from
/// scratch. Here a kind's movable cells and its sites are each sorted
/// along the longer side of the sites' extent, the cells split in half
/// and the sites in the same proportion, and each half recursed into, so
/// every cell ends on a site of its own in the order the solve put them.
/// A kind below the threshold is left alone: a small design's solve is
/// legalised a tile or so away, and spreading it over the die would be
/// a wrong answer, not a better one.
///
/// Left out: cells a pin fixes, cells confined to a region or by
/// reachability, and the members of a macro other than its anchor, whose
/// sites follow from the anchor's.
fn dense_kinds(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    macros: &[Macro],
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    shared: &SiteRules,
) -> Vec<(String, usize)> {
    let mut follower = vec![false; info.len()];
    for m in macros {
        for (member, _, _) in &m.members {
            if *member != m.anchor {
                follower[*member] = true;
            }
        }
    }
    let mut out = Vec::new();
    for (kind, sites) in sites_by_kind {
        // A kind whose sites share pins with each other — a 7-series
        // slice's flip-flops, one clock, enable and reset among four — is
        // legalised by control set, and that needs the freedom a cell
        // spread to a site of its own does not leave: spread too, the
        // Husky's flip-flops took every slice in turn whatever its clock,
        // and legalisation stopped with 6,177 sites free. Such a kind
        // follows the others in a second solve instead. A lookup table
        // shares its output with the carry beside it, which is no control
        // set, and is spread.
        if !shared.trivial()
            && sites.iter().any(|s| {
                shared.per_site[*s]
                    .iter()
                    .any(|(other, _, _)| graph.sites[*other].kind == *kind)
            })
        {
            continue;
        }
        let cells: Vec<usize> = (0..netlist.instances.len())
            .filter(|i| {
                netlist.instances[*i].kind == *kind
                    && info[*i].fixed.is_none()
                    && info[*i].region.is_none()
                    && info[*i].allowed.is_none()
                    && !follower[*i]
            })
            .collect();
        // Sites a fixed cell holds are not there to be spread onto.
        let taken: HashSet<usize> = info.iter().filter_map(|p| p.fixed).collect();
        let free = sites.iter().filter(|s| !taken.contains(s)).count();
        if cells.len() < SPREAD_MIN || (cells.len() as f64) < SPREAD_FROM * free as f64 {
            continue;
        }
        out.push((kind.clone(), cells.len()));
    }
    out
}

/// One step of [`global_place`]'s spreading: `cells` onto `sites`, in
/// proportion.
fn bisect(cells: &mut [(usize, f64, f64)], sites: &mut [(u32, u32)], out: &mut [(f64, f64)]) {
    if cells.is_empty() || sites.is_empty() {
        return;
    }
    let (x0, x1, y0, y1) = sites
        .iter()
        .fold((u32::MAX, 0, u32::MAX, 0), |(a, b, c, d), (x, y)| {
            (a.min(*x), b.max(*x), c.min(*y), d.max(*y))
        });
    let along_x = x1 - x0 >= y1 - y0;
    if cells.len() == 1 || (x0 == x1 && y0 == y1) {
        // Down to one cell, or to one tile: the cells take the sites in
        // turn, which in a tile are all the same place.
        for (n, (cell, _, _)) in cells.iter().enumerate() {
            let (x, y) = sites[n * sites.len() / cells.len()];
            out[*cell] = (f64::from(x), f64::from(y));
        }
        return;
    }
    if along_x {
        cells.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        sites.sort_unstable_by_key(|(x, y)| (*x, *y));
    } else {
        cells.sort_by(|a, b| a.2.total_cmp(&b.2).then(a.0.cmp(&b.0)));
        sites.sort_unstable_by_key(|(x, y)| (*y, *x));
    }
    let half = cells.len() / 2;
    let cut = (sites.len() * half / cells.len()).clamp(1, sites.len() - 1);
    let (left_cells, right_cells) = cells.split_at_mut(half);
    let (left_sites, right_sites) = sites.split_at_mut(cut);
    bisect(left_cells, left_sites, out);
    bisect(right_cells, right_sites, out);
}

/// How far, in tiles in all and over how many instances, legalisation
/// moved the instances that were free to move from where the analytic
/// solve wanted them, of those `counted` takes.
fn displacement(
    graph: &RoutingGraph,
    info: &[Placeable],
    positions: &[(f64, f64)],
    placement: &Placement,
    counted: impl Fn(usize) -> bool,
) -> (u64, u64) {
    let mut total = 0u64;
    let mut count = 0u64;
    for (index, place) in info.iter().enumerate() {
        if place.fixed.is_some() || !counted(index) {
            continue;
        }
        let Some(site) = placement.site_of(index) else {
            continue;
        };
        let (x, y) = positions[index];
        let target = (to_grid(x, graph.width), to_grid(y, graph.height));
        total += manhattan(target, graph.sites[site].tile);
        count += 1;
    }
    (total, count)
}

/// Whether cells of `kind` are block RAMs or multipliers
/// ([`PlacementReport::block_displacement`]): `bram` and `dsp`, and a
/// family's other block RAM kinds, which are named from `bram` (the 7
/// series' 36-kbit `bram36`).
fn is_block(kind: &str) -> bool {
    kind.starts_with(BelRole::Bram.keyword()) || kind == BelRole::Dsp.keyword()
}

/// Assigns every instance a site.
#[allow(clippy::too_many_arguments, reason = "the legaliser's whole state")]
fn legalise(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    macros: &[Macro],
    positions: &[(f64, f64)],
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    shared: &SiteRules,
    placement: &mut Placement,
    regions_first: bool,
) -> Result<Vec<usize>, PlaceError> {
    // The cells seated outside the sites they were held to for time.
    let mut outside: Vec<usize> = Vec::new();
    // Fixed instances first: their sites are not negotiable.
    for (index, place) in info.iter().enumerate() {
        if let Some(site) = place.fixed {
            placement.place(index, site);
        }
    }
    // Then the macros as units, then everything else. Within each group
    // the order is by target position, which keeps the result stable —
    // after the cells confined to a few sites, fewest first, which a cell
    // free to go anywhere would otherwise take from them: the Husky Plus's
    // bus registers, kept by `confine_to_input_budget` to the sixteen
    // flip-flop sites nearest their pads, found them all taken. With
    // `regions_first`, the cells a region confines come next, for the same
    // reason: the Husky Plus's shared FIFO, its 16 block RAMs given a region
    // of 52 block RAM sites on a part whose block RAMs are nearly all in
    // use, found every one of them taken by block RAMs free to go anywhere.
    // Not always: seated first, the logic analyser's region on the same
    // board, which had room to spare, placed worse on the part (24 tests
    // of NewAE's 40 on average over five seeds, against 27.8), so `place`
    // asks for it only when the usual order leaves a region's cell no site.
    let mut order: Vec<usize> = (0..netlist.instances.len())
        .filter(|i| info[*i].fixed.is_none() && info[*i].macro_index.is_none())
        .collect();
    order.sort_by_key(|i| {
        let (x, y) = positions[*i];
        (
            info[*i].allowed.as_ref().map_or(usize::MAX, Vec::len),
            regions_first && info[*i].region.is_none(),
            to_grid(y, graph.height),
            to_grid(x, graph.width),
            netlist.instances[*i].name.clone(),
        )
    });

    // The macros in the order they were found, and with `regions_first`
    // those with a member a region confines before the others, as the
    // single cells are: a group free to go anywhere that is seated first
    // takes the region's slices for its own clock enable and reset, and the
    // region's own group, which has nowhere else, finds none.
    let confined = |m: &Macro| m.members.iter().any(|(i, _, _)| info[*i].region.is_some());
    let mut macro_order: Vec<&Macro> = macros.iter().collect();
    if regions_first {
        macro_order.sort_by_key(|m| !confined(m));
    }
    for m in macro_order {
        legalise_macro(
            netlist,
            graph,
            info,
            m,
            positions,
            sites_by_kind,
            shared,
            placement,
            regions_first,
        )?;
    }
    // Each kind's sites by tile, for `nearest_free`'s search outwards.
    let by_tile: BTreeMap<&str, TileSites> = sites_by_kind
        .iter()
        .map(|(kind, sites)| (kind.as_str(), TileSites::new(graph, sites)))
        .collect();
    for index in order {
        let (x, y) = positions[index];
        let kind = &netlist.instances[index].kind;
        let target = (to_grid(x, graph.width), to_grid(y, graph.height));
        let region = info[index].region.as_ref().map(|(rect, _)| rect);
        let opening = opening_in(region.filter(|_| regions_first));
        let site = nearest_free(
            sites_by_kind,
            &by_tile,
            kind,
            region,
            info[index].allowed.as_deref(),
            target,
            shared,
            index,
            placement,
            opening,
        );
        // A cell held near its pad for time, with none of those sites
        // left, goes to the nearest legal site of any: a late input is
        // a timing problem the report names, and no placement at all is
        // not. See `Placeable::soft`.
        let site = site.or_else(|| {
            let fallback = (info[index].soft && info[index].allowed.is_some())
                .then(|| {
                    nearest_free(
                        sites_by_kind,
                        &by_tile,
                        kind,
                        region,
                        None,
                        target,
                        shared,
                        index,
                        placement,
                        opening,
                    )
                })
                .flatten();
            if fallback.is_some() {
                outside.push(index);
            }
            fallback
        });
        match site {
            Some(site) => placement.place(index, site),
            None => {
                return Err(no_room(
                    netlist,
                    graph,
                    sites_by_kind,
                    index,
                    info,
                    shared,
                    placement,
                ));
            }
        }
    }
    Ok(outside)
}

/// What the region `member` is assigned to has for it, as the placement
/// stands: its sites of `member`'s kind, who holds the taken ones, and what
/// refuses `member` each free one. `None` for a cell in no region.
fn region_room(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    member: usize,
    info: &[Placeable],
    shared: &SiteRules,
    placement: &Placement,
) -> Option<Box<RegionRoom>> {
    let (rect, name) = info[member].region.as_ref()?;
    let kind = netlist.instances[member].kind.clone();
    let empty = Vec::new();
    let sites = sites_by_kind.get(&kind).unwrap_or(&empty);
    let (mut total, mut by_others, mut by_its_own) = (0usize, 0usize, 0usize);
    let mut refused: BTreeMap<String, usize> = BTreeMap::new();
    for site in sites {
        let (x, y) = graph.sites[*site].tile;
        if !rect.holds(x, y) {
            continue;
        }
        total += 1;
        match placement.instance_at(*site) {
            Some(other) => {
                let its_own = info[other]
                    .region
                    .as_ref()
                    .is_some_and(|(_, region)| region == name);
                if its_own {
                    by_its_own += 1;
                } else {
                    by_others += 1;
                }
            }
            None => {
                let why = if info[member].may_take(*site) {
                    shared.refusal(placement, member, *site).unwrap_or_else(|| {
                        "the rest of its group finds no site beside it".to_owned()
                    })
                } else {
                    "it is held to other sites for time or reach".to_owned()
                };
                *refused.entry(why).or_default() += 1;
            }
        }
    }
    let mut refused: Vec<(String, usize)> = refused.into_iter().collect();
    refused.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Some(Box::new(RegionRoom {
        region: name.clone(),
        member: netlist.instances[member].name.clone(),
        kind,
        sites: total,
        by_others,
        by_its_own,
        refused,
    }))
}

/// The error that fits an instance that found no site.
fn no_room(
    netlist: &Netlist,
    graph: &RoutingGraph,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    index: usize,
    info: &[Placeable],
    shared: &SiteRules,
    placement: &Placement,
) -> PlaceError {
    let kind = netlist.instances[index].kind.clone();
    let empty = Vec::new();
    let sites = sites_by_kind.get(&kind).unwrap_or(&empty);
    match &info[index].region {
        Some((rect, name)) => {
            let available = sites
                .iter()
                .filter(|s| {
                    let (x, y) = graph.sites[**s].tile;
                    rect.holds(x, y)
                })
                .count();
            let needed = netlist
                .instances
                .iter()
                .enumerate()
                .filter(|(i, inst)| {
                    inst.kind == kind
                        && info[*i]
                            .region
                            .as_ref()
                            .is_some_and(|(_, other)| other == name)
                })
                .count();
            // A region with as many sites as it was assigned cells is not
            // too small by the count, and saying so with the two numbers
            // (`holds 144 site(s) and 128 cell(s) were assigned to it`)
            // sent the reader nowhere: what refused the free ones is said.
            if needed <= available
                && let Some(room) = region_room(
                    netlist,
                    graph,
                    sites_by_kind,
                    index,
                    info,
                    shared,
                    placement,
                )
            {
                return PlaceError::RegionRefused {
                    cell: netlist.instances[index].name.clone(),
                    room,
                    needed,
                };
            }
            PlaceError::RegionTooSmall {
                region: name.clone(),
                kind,
                needed,
                available,
            }
        }
        None => {
            let needed = netlist
                .instances
                .iter()
                .filter(|inst| inst.kind == kind)
                .count();
            // What ran out is what this cell could have taken, so a cell
            // reachability confined counts its own sites and not the
            // part's. See `confine_to_reachable`.
            let available = info[index].allowed.as_ref().map_or(sites.len(), Vec::len);
            if needed <= available || info[index].allowed.is_some() {
                // Every free site this cell could have had, by the rule
                // that refused it, most common first.
                let mut refused: BTreeMap<String, usize> = BTreeMap::new();
                for site in sites {
                    if placement.instance_at(*site).is_some() || !info[index].may_take(*site) {
                        continue;
                    }
                    let why = shared
                        .refusal(placement, index, *site)
                        .unwrap_or_else(|| "nothing refuses it".to_owned());
                    *refused.entry(why).or_default() += 1;
                }
                let mut refused: Vec<(String, usize)> = refused.into_iter().collect();
                refused.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                if info[index].allowed.is_some() {
                    return PlaceError::Confined {
                        cell: netlist.instances[index].name.clone(),
                        kind,
                        allowed: available,
                        refused,
                    };
                }
                return PlaceError::NoLegalSite {
                    cell: netlist.instances[index].name.clone(),
                    kind,
                    needed,
                    available,
                    refused,
                };
            }
            PlaceError::NoSites {
                kind,
                needed,
                available,
            }
        }
    }
}

/// How much farther, in tiles, the legaliser will carry a cell to join a
/// group of sites already in use than to open an empty one.
///
/// The group is the sites that share a pin — a 7-series slice's flip-flops,
/// which have one clock, one clock enable and one set/reset among them. A
/// flip-flop that opens a slice closes it to every other control set, and
/// taking the nearest legal site regardless did exactly that on the
/// ChipWhisperer-Husky: placement stopped with 8,926 flip-flop sites free,
/// 6,214 of them in slices whose clock already carried another one. A
/// site that shares no pin with any other opens nothing and is not
/// charged, so lookup tables place as before.
///
/// It was four tiles until the flip-flops were spread before legalising
/// (`global_place`) and packed with the tables that feed them
/// (`registered_tables`). Spread, they reach every slice in turn, and at
/// four the Husky's flip-flops on a clock of their own found every slice
/// already holding another (`O_trace_pattern5`, 36,991 of 37,765 free
/// sites refused for their clock); at sixteen they legalise, and the
/// wirelength after annealing was within one per cent of sixty-four's.
const OPENING: u64 = 16;

/// What opening a group of shared pins costs a cell, in tiles
/// ([`OPENING`]), or one held to `region` when the region's cells are
/// seated first: farther than the region is across, so that such a cell
/// joins a slice of its own clock enable and reset anywhere in the region
/// before it opens another.
///
/// A region's slices are what it runs out of. Sixteen tiles is a fair price
/// on the open die, where there is always another slice; in a region of a
/// hundred slices holding eighty registers of four bits, each with an enable
/// of its own, two bits of one register more than sixteen tiles apart open
/// a slice each, and the region has none left for the last registers though
/// it holds twice their flip-flops.
fn opening_in(region: Option<&Rect>) -> u64 {
    match region {
        Some(rect) => {
            OPENING
                + u64::from(rect.x1.saturating_sub(rect.x0))
                + u64::from(rect.y1.saturating_sub(rect.y0))
                + 1
        }
        None => OPENING,
    }
}

/// The free site of `kind` closest to `target`, inside `region` and among
/// `allowed`, that `instance` may legally take, counting a site that opens
/// a group of shared pins `opening` tiles farther than it is
/// ([`opening_in`]).
///
/// `allowed` is [`Placeable::allowed`]: the sites reachability left, or
/// `None` for every site of the kind.
#[allow(clippy::too_many_arguments, reason = "the legaliser's whole state")]
fn nearest_free(
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    by_tile: &BTreeMap<&str, TileSites>,
    kind: &str,
    region: Option<&Rect>,
    allowed: Option<&[usize]>,
    target: (u32, u32),
    shared: &SiteRules,
    instance: usize,
    placement: &Placement,
    opening: u64,
) -> Option<usize> {
    let sites = sites_by_kind.get(kind)?;
    // The answer is the legal site of least distance, counting an opening,
    // and of those the first in the kind's order, which is the lowest
    // index: a site replaces the best only when it is strictly nearer.
    let mut best: Option<(u64, usize)> = None;
    let consider = |site: usize, distance: u64, best: &mut Option<(u64, usize)>| {
        if placement.instance_at(site).is_some() {
            return;
        }
        // The penalty only adds, so a site already no better than the
        // best is not worth asking about.
        if best.is_some_and(|b| (distance, site) >= b) {
            return;
        }
        let cost = if shared.opens(placement, instance, site) {
            distance + opening
        } else {
            distance
        };
        if best.is_none_or(|b| (cost, site) < b) && shared.allows(placement, &[(instance, site)]) {
            *best = Some((cost, site));
        }
    };
    let held = |site: usize| {
        let (x, y) = shared.tiles[site];
        region.is_none_or(|rect| rect.holds(x, y))
    };
    // An index that left a site out, being off the grid, is not used.
    let index = by_tile.get(kind).filter(|index| index.len() == sites.len());
    match (allowed, index) {
        // A short list of its own, or no index: every site, in order.
        (Some(_), _) | (None, None) => {
            for site in sites {
                if allowed.is_some_and(|ok| ok.binary_search(site).is_err()) || !held(*site) {
                    continue;
                }
                consider(*site, manhattan(target, shared.tiles[*site]), &mut best);
            }
        }
        // Outwards from the target, a diamond of tiles at a time. A site
        // at distance `d` costs at least `d`, so once `d` is past the best
        // cost nothing farther can be better or as good: what this finds
        // is what the scan of every site found, without the scan, which
        // read every site of a kind for every cell the legaliser seated.
        (None, Some(index)) => {
            let (width, height) = index.grid();
            for (distance, x, y) in tiles_by_distance(target, width, height) {
                if best.is_some_and(|(cost, _)| distance > cost) {
                    break;
                }
                let Some(here) = index.at(x, y) else {
                    continue;
                };
                for site in here {
                    if held(*site) {
                        consider(*site, distance, &mut best);
                    }
                }
            }
        }
    }
    best.map(|(_, site)| site)
}

/// Places a rigid macro: the anchor goes to the tile closest to its
/// target from which every member finds a site.
#[allow(clippy::too_many_arguments, reason = "the legaliser's whole state")]
fn legalise_macro(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    m: &Macro,
    positions: &[(f64, f64)],
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    shared: &SiteRules,
    placement: &mut Placement,
    regions_first: bool,
) -> Result<(), PlaceError> {
    let (tx, ty) = positions[m.anchor];
    let target = (to_grid(tx, graph.width), to_grid(ty, graph.height));
    let candidates = tiles_by_distance(target, graph.width, graph.height);
    // The member a region holds, if any: the group fits in that region or
    // nowhere, and with `regions_first` opens a slice there only when no
    // slice of its own signals has room (`opening_in`).
    let held = m
        .members
        .iter()
        .map(|(i, _, _)| *i)
        .find(|i| info[*i].region.is_some());
    let opening = opening_in(
        held.and_then(|i| info[i].region.as_ref())
            .map(|(rect, _)| rect)
            .filter(|_| regions_first),
    );
    // The nearest tile that fits, counting one where a member would open a
    // slice [`OPENING`] tiles farther, as `nearest_free` does for a single
    // cell: a macro is a flip-flop too, and once [`registered_tables`] made
    // thousands of them, taking the nearest fit regardless gave every slice
    // of the Husky a clock before the flip-flops on their own were placed.
    let mut best: Option<(u64, Vec<(usize, usize)>)> = None;
    // With the region's cells seated first, what a group opens is judged
    // by its flip-flops and the like, not by its lookup tables. A table on
    // a lane nothing else holds "opens" that lane's ways through, which is
    // a group of shared pins too, and counted, every seating of a table and
    // its flip-flop opened something: one beside its own clock enable, in a
    // slice with three lanes free, cost what an empty slice did, the nearer
    // of the two won, and a register of four bits took two slices or three.
    let joining = regions_first && held.is_some();
    let tables: Vec<usize> = if joining {
        m.members
            .iter()
            .map(|(i, _, _)| *i)
            .filter(|i| netlist.instances[*i].kind == "lut")
            .collect()
    } else {
        Vec::new()
    };
    let mut scratch = MoveScratch {
        join: joining,
        join_tables: tables.clone(),
        ..MoveScratch::default()
    };
    for (distance, ax, ay) in candidates {
        if best.as_ref().is_some_and(|(cost, _)| distance >= *cost) {
            break;
        }
        if let Some(sites) = macro_sites(
            netlist,
            graph,
            info,
            m,
            sites_by_kind,
            shared,
            placement,
            ax,
            ay,
            false,
            &mut scratch,
        ) {
            let opens = sites.iter().any(|(member, site)| {
                !tables.contains(member) && shared.opens(placement, *member, *site)
            });
            let cost = distance + if opens { opening } else { 0 };
            if best.as_ref().is_none_or(|(c, _)| cost < *c) {
                best = Some((cost, sites));
            }
        }
    }
    if let Some((_, sites)) = best {
        for (member, site) in sites {
            placement.place(member, site);
        }
        return Ok(());
    }
    // A rigid group that fits nowhere is not a part that ran out of
    // sites, and saying so would send the reader to the wrong question:
    // the chain of `tests/fpga_trellis.rs` is nine cells on a part with
    // 12 144 of them.
    if m.exact.is_some() {
        let kind = netlist.instances[m.anchor].kind.clone();
        let others = m
            .members
            .iter()
            .filter(|(i, _, _)| *i != m.anchor)
            .take(8)
            .map(|(i, _, _)| {
                let inst = &netlist.instances[*i];
                format!("`{}` ({})", inst.name, inst.kind)
            })
            .collect();
        return Err(PlaceError::NoDedicatedRun {
            cell: netlist.instances[m.anchor].name.clone(),
            members: m.members.len(),
            others,
            available: sites_by_kind.get(&kind).map_or(0, Vec::len),
            kind,
            region: held.and_then(|member| {
                region_room(
                    netlist,
                    graph,
                    sites_by_kind,
                    member,
                    info,
                    shared,
                    placement,
                )
            }),
        });
    }
    // By the member a region holds, when one is: the region is what the
    // group ran out of.
    Err(no_room(
        netlist,
        graph,
        sites_by_kind,
        held.unwrap_or(m.anchor),
        info,
        shared,
        placement,
    ))
}

/// The sites a macro anchored at `(ax, ay)` would take, or `None` when
/// one of its members finds none.
#[allow(clippy::too_many_arguments, reason = "the legaliser's whole state")]
fn macro_sites(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    m: &Macro,
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    shared: &SiteRules,
    placement: &mut Placement,
    ax: u32,
    ay: u32,
    displace: bool,
    scratch: &mut MoveScratch,
) -> Option<Vec<(usize, usize)>> {
    if let Some(exact) = &m.exact {
        return exact_sites(info, m, exact, shared, placement, ax, ay, displace, scratch);
    }
    let mut taken: Vec<usize> = Vec::new();
    let mut out = Vec::new();
    let mut occupied = false;
    for (member, dx, dy) in &m.members {
        let x = u32::try_from(i64::from(ax) + i64::from(*dx)).ok()?;
        let y = u32::try_from(i64::from(ay) + i64::from(*dy)).ok()?;
        if x >= graph.width || y >= graph.height {
            return None;
        }
        if let Some((rect, _)) = &info[*member].region
            && !rect.holds(x, y)
        {
            return None;
        }
        let kind = &netlist.instances[*member].kind;
        let sites = sites_by_kind.get(kind)?;
        let fits = |s: &&usize, free: bool| {
            shared.tiles[**s] == (x, y)
                && (if free {
                    placement.instance_at(**s).is_none()
                } else {
                    placement
                        .instance_at(**s)
                        .is_some_and(|other| displaceable(info, other))
                })
                && !taken.contains(*s)
                && info[*member].may_take(**s)
                && shared.allows(placement, &[(*member, **s)])
        };
        // A free site first; one a single cell holds only when asked to
        // displace it, and then only when no free one fits.
        let site = match sites.iter().find(|s| fits(s, true)) {
            Some(site) => site,
            None if displace => {
                occupied = true;
                sites.iter().find(|s| fits(s, false))?
            }
            None => return None,
        };
        taken.push(*site);
        out.push((*member, *site));
    }
    // The cells in the way are not moved yet, so the whole move is judged
    // by `displaced`, once they have somewhere to go.
    if occupied {
        return Some(out);
    }
    // A macro's members can share a pin with each other as well as with
    // whatever is placed already, and `placement` does not hold them yet,
    // so the group is judged once more as a whole.
    if !shared.allows_lifted(placement, &out) {
        return None;
    }
    Some(out)
}

/// The Manhattan distance between two tiles.
fn manhattan(a: (u32, u32), b: (u32, u32)) -> u64 {
    let dx = u64::from(a.0.abs_diff(b.0));
    let dy = u64::from(a.1.abs_diff(b.1));
    dx + dy
}

/// Every tile of a `width` by `height` grid as `(distance from target, x,
/// y)`, in ascending order: the order sorting the whole grid gives, made
/// a diamond at a time, so that a search that stops at the first few
/// rings neither builds nor sorts the rest. The legaliser sorted thirty
/// thousand tiles for each of the Husky Plus's thousands of macros.
fn tiles_by_distance(
    target: (u32, u32),
    width: u32,
    height: u32,
) -> impl Iterator<Item = (u64, u32, u32)> {
    let (tx, ty) = (i64::from(target.0), i64::from(target.1));
    let (w, h) = (i64::from(width), i64::from(height));
    let far = if w == 0 || h == 0 {
        -1
    } else {
        tx.max(w - 1 - tx) + ty.max(h - 1 - ty)
    };
    (0..=far).flat_map(move |d| {
        ((tx - d).max(0)..=(tx + d).min(w - 1)).flat_map(move |x| {
            let dy = d - (x - tx).abs();
            let low = (dy >= 0 && ty - dy >= 0 && ty - dy < h).then_some(ty - dy);
            let high = (dy > 0 && ty + dy >= 0 && ty + dy < h).then_some(ty + dy);
            // Inside the grid, so none of these conversions can fail.
            let small = |v: i64| u32::try_from(v).unwrap_or(u32::MAX);
            low.into_iter()
                .chain(high)
                .map(move |y| (u64::try_from(d).unwrap_or(0), small(x), small(y)))
        })
    })
}

// ---------------------------------------------------------------------------
// Simulated annealing
// ---------------------------------------------------------------------------

/// The annealer's wirelength bookkeeping: every signal's bounding box,
/// kept up to date as cells move rather than recomputed from its pins.
///
/// This is the structure the placer did not have, and not having it is
/// what made a big design cost more than its move count. The cost of a
/// move is the change in half-perimeter wirelength of the signals it
/// touches, and that was worked out by reading **every pin of every one of
/// those signals, twice, for every move**. A design with a thousand
/// flip-flops has a clock net with a thousand sinks, a quarter of the
/// moves touch it, and a move of one cell cannot change where the other
/// nine hundred and ninety-nine pins are. `usb_host_target.v` read
/// 24 billion pin positions to place 4304 cells.
///
/// What is kept instead, per signal, is **how many of its pins are in each
/// tile column and in each tile row**, with the lowest and highest
/// occupied index of each. Moving one pin is two decrements, two
/// increments, and a walk of as many columns and rows as the box really
/// shrank by — nothing in the net's fan-out at all.
///
/// The numbers are **exactly** the ones [`signal_hpwl`] produces, because a
/// bounding box is decided by which columns and rows hold a pin and by
/// nothing else. So the same moves are accepted in the same order and the
/// placement does not change.
///
/// The counts cost `signals * (width + height)` `u32`s: 2 MiB for that
/// design on this die.
struct Spans {
    /// Tile columns of the die.
    width: usize,
    /// Tile rows of the die.
    height: usize,
    /// Per signal, how many of its placed pins are in each column, at
    /// `signal * width + x`.
    columns: Vec<u32>,
    /// Per signal, the same by row, at `signal * height + y`.
    rows: Vec<u32>,
    /// Per signal, its box, its weight and how many of its pins are
    /// placed: what every move reads and writes of every signal it
    /// touches, together, where three arrays were three cache misses.
    boxes: Vec<SignalBox>,
}

/// One signal's part of [`Spans`].
#[derive(Clone, Copy, Debug)]
struct SignalBox {
    /// The lowest and highest occupied column and row. Meaningless while
    /// `placed` is zero.
    x0: u32,
    x1: u32,
    y0: u32,
    y1: u32,
    /// How many of its pins are on a placed instance.
    placed: u32,
    /// How much its box costs per tile: one each for a wirelength
    /// placement; see [`PlaceTiming`] and [`Spans::weigh`].
    weight: u32,
}

impl Default for SignalBox {
    fn default() -> Self {
        SignalBox {
            x0: 0,
            x1: 0,
            y0: 0,
            y1: 0,
            placed: 0,
            weight: 1,
        }
    }
}

impl Spans {
    /// The bounding boxes of `placement`, counted from scratch.
    fn new(netlist: &Netlist, graph: &RoutingGraph, placement: &Placement) -> Spans {
        let signals = netlist.signals.len();
        let width = (graph.width as usize).max(1);
        let height = (graph.height as usize).max(1);
        let mut out = Spans {
            width,
            height,
            columns: vec![0; signals * width],
            rows: vec![0; signals * height],
            boxes: vec![SignalBox::default(); signals],
        };
        for (signal, s) in netlist.signals.iter().enumerate() {
            for pin in s.driver.iter().chain(s.sinks.iter()) {
                let Some(site) = placement.site_of(netlist.pins[*pin].instance) else {
                    continue;
                };
                let (x, y) = graph.sites[site].tile;
                out.add(signal, x, y);
            }
        }
        out
    }

    /// Where in `columns` and `rows` a position of `signal` lives.
    fn slots(&self, signal: usize, x: u32, y: u32) -> (usize, usize) {
        let x = (x as usize).min(self.width - 1);
        let y = (y as usize).min(self.height - 1);
        (signal * self.width + x, signal * self.height + y)
    }

    /// Records one more pin of `signal` at `(x, y)`, growing its box.
    fn add(&mut self, signal: usize, x: u32, y: u32) {
        let (column, row) = self.slots(signal, x, y);
        self.columns[column] += 1;
        self.rows[row] += 1;
        let b = &mut self.boxes[signal];
        if b.placed == 0 {
            (b.x0, b.x1, b.y0, b.y1) = (x, x, y, y);
        } else {
            (b.x0, b.x1, b.y0, b.y1) = (b.x0.min(x), b.x1.max(x), b.y0.min(y), b.y1.max(y));
        }
        b.placed += 1;
    }

    /// Takes one pin of `signal` at `(x, y)` away again.
    ///
    /// The box is left alone: it may now be wider than the pins that are
    /// left, and [`Spans::settle`] is what narrows it once a whole batch of
    /// removals and additions is in.
    fn remove(&mut self, signal: usize, x: u32, y: u32) {
        let (column, row) = self.slots(signal, x, y);
        self.columns[column] = self.columns[column].saturating_sub(1);
        self.rows[row] = self.rows[row].saturating_sub(1);
        let b = &mut self.boxes[signal];
        b.placed = b.placed.saturating_sub(1);
    }

    /// Narrows `signal`'s box onto the columns and rows that still hold a
    /// pin.
    ///
    /// The invariant [`Spans::add`] keeps is that no column below `x0` and
    /// none above `x1` holds a pin, so this walk only crosses what the box
    /// actually lost and never the width of the die.
    fn settle(&mut self, signal: usize) {
        let b = self.boxes[signal];
        if b.placed == 0 {
            let b = &mut self.boxes[signal];
            (b.x0, b.x1, b.y0, b.y1) = (0, 0, 0, 0);
            return;
        }
        let (mut x0, mut x1, mut y0, mut y1) = (b.x0, b.x1, b.y0, b.y1);
        let base = signal * self.width;
        while x0 < x1 && self.columns[base + x0 as usize] == 0 {
            x0 += 1;
        }
        while x1 > x0 && self.columns[base + x1 as usize] == 0 {
            x1 -= 1;
        }
        let base = signal * self.height;
        while y0 < y1 && self.rows[base + y0 as usize] == 0 {
            y0 += 1;
        }
        while y1 > y0 && self.rows[base + y1 as usize] == 0 {
            y1 -= 1;
        }
        let b = &mut self.boxes[signal];
        (b.x0, b.x1, b.y0, b.y1) = (x0, x1, y0, y1);
    }

    /// `signal`'s half-perimeter wirelength, in tiles.
    fn hpwl_of(&self, signal: usize) -> u64 {
        let b = &self.boxes[signal];
        if b.placed == 0 {
            return 0;
        }
        u64::from(b.x1 - b.x0) + u64::from(b.y1 - b.y0)
    }

    /// What `signal`'s box costs the anneal: its wirelength, times its
    /// weight.
    fn cost_of(&self, signal: usize) -> u64 {
        self.hpwl_of(signal) * u64::from(self.boxes[signal].weight)
    }

    /// Every signal's cost, summed. Unweighted, this is [`hpwl`] by
    /// another route and has to agree with it.
    fn total(&self) -> u64 {
        (0..self.boxes.len()).map(|s| self.cost_of(s)).sum()
    }

    /// Gives each signal the weight `weights` names, and one each past
    /// its end: none at all is a wirelength placement.
    fn weigh(&mut self, weights: &[u32]) {
        for (signal, b) in self.boxes.iter_mut().enumerate() {
            b.weight = weights.get(signal).copied().unwrap_or(1);
        }
    }
}

/// The buffers one annealing move reuses, so that a move allocates
/// nothing.
///
/// `carried` is the part that is not scratch: every instance's pins that
/// carry a signal, worked out once. The annealer used to ask
/// [`signals_of`] for that on every move, which allocated a `Vec` and
/// deduplicated it by scanning, for an answer that is a property of the
/// netlist and never changes.
struct Churn {
    /// The bounding boxes; see [`Spans`].
    spans: Spans,
    /// Per instance, `(signal, pin)` for each of its pins that carries
    /// one.
    carried: Vec<Vec<(usize, usize)>>,
    /// The signals the move in hand touches, without repeats.
    touched: Vec<usize>,
    /// Which signals are in `touched` already.
    seen: Marks,
    /// Where each instance of the move in hand came from, for [`undo`].
    previous: Vec<(usize, Option<usize>)>,
    /// The critical connections' pull, for a timing-driven placement:
    /// empty for a wirelength one.
    pull: Pull,
    /// The clock regions' lines; see [`ClockLoad`].
    clocks: ClockLoad,
    /// Per site, its tile; see [`SiteRules::tiles`].
    tiles: Vec<(u32, u32)>,
}

/// How many clocks each clock region is asked to carry, kept as cells
/// move ([`PlaceOptions::clock_regions`]).
///
/// A region's count is of distinct signals, each held by however many of
/// the region's cells read it, so a move changes it only when the last
/// reader of a clock leaves a region or the first arrives.
#[derive(Default)]
struct ClockLoad {
    /// Per tile, its region; empty when there is no budget.
    region: Vec<u16>,
    /// The routing graph's width, to index `region`.
    width: u32,
    /// [`PlaceOptions::clock_region_lines`].
    lines: u32,
    /// Per instance, the distinct clocks its inputs read: the outputs of
    /// global buffers and of clock managers.
    globals: Vec<Vec<usize>>,
    /// Per (region, signal), how many of the region's cells read it.
    readers: FastMap<(u16, usize), u32>,
    /// Per region, how many distinct clocks it is asked for.
    clocks: Vec<u32>,
    /// The clocks asked for past `lines`, over every region.
    over: u64,
}

impl ClockLoad {
    /// The load of `placement`, or an empty one when `region` is.
    fn new(
        netlist: &Netlist,
        graph: &RoutingGraph,
        placement: &Placement,
        region: &[u16],
        lines: u32,
    ) -> ClockLoad {
        if region.is_empty() {
            return ClockLoad::default();
        }
        let buffer = BelRole::GlobalBuffer.keyword();
        let manager =
            |kind: &str| kind == BelRole::Pll.keyword() || kind == BelRole::Mmcm.keyword();
        let globals = netlist
            .instances
            .iter()
            .map(|inst| {
                if inst.kind == buffer {
                    return Vec::new();
                }
                let mut out: Vec<usize> = inst
                    .pins
                    .iter()
                    .map(|pin| &netlist.pins[*pin])
                    .filter(|pin| !pin.output)
                    .filter_map(|pin| pin.signal)
                    .filter(|signal| {
                        // A global buffer's output, or a clock manager's
                        // clock (`out*`, `fbout*`; not its `lock` or its
                        // `do` bus) read by anything but a buffer or
                        // another manager, whose feedback and cascades are
                        // dedicated: both reach a cell over the region's
                        // lines.
                        netlist.signals[*signal].driver.is_some_and(|d| {
                            let pin = &netlist.pins[d];
                            let driver = &netlist.instances[pin.instance].kind;
                            let clock =
                                pin.role.starts_with("out") || pin.role.starts_with("fbout");
                            driver == buffer || (manager(driver) && clock && !manager(&inst.kind))
                        })
                    })
                    .collect();
                out.sort_unstable();
                out.dedup();
                out
            })
            .collect();
        let regions = region
            .iter()
            .filter(|r| **r != NO_CLOCK_REGION)
            .map(|r| usize::from(*r) + 1)
            .max()
            .unwrap_or(0);
        let mut load = ClockLoad {
            region: region.to_vec(),
            width: graph.width,
            lines,
            globals,
            readers: FastMap::default(),
            clocks: vec![0; regions],
            over: 0,
        };
        for instance in 0..netlist.instances.len() {
            if let Some(site) = placement.site_of(instance) {
                let (x, y) = graph.sites[site].tile;
                load.arrive(instance, x, y);
            }
        }
        load
    }

    /// The region of tile `(x, y)`, if it is in one.
    fn region_at(&self, x: u32, y: u32) -> Option<u16> {
        let index = usize::try_from(y * self.width + x).ok()?;
        self.region
            .get(index)
            .copied()
            .filter(|r| *r != NO_CLOCK_REGION)
    }

    /// `instance` arrives at tile `(x, y)`.
    fn arrive(&mut self, instance: usize, x: u32, y: u32) {
        let Some(region) = self.region_at(x, y) else {
            return;
        };
        for index in 0..self.globals[instance].len() {
            let signal = self.globals[instance][index];
            let readers = self.readers.entry((region, signal)).or_insert(0);
            *readers += 1;
            if *readers == 1 {
                let clocks = &mut self.clocks[usize::from(region)];
                *clocks += 1;
                if *clocks > self.lines {
                    self.over += 1;
                }
            }
        }
    }

    /// `instance` leaves tile `(x, y)`.
    fn leave(&mut self, instance: usize, x: u32, y: u32) {
        let Some(region) = self.region_at(x, y) else {
            return;
        };
        for index in 0..self.globals[instance].len() {
            let signal = self.globals[instance][index];
            let Some(readers) = self.readers.get_mut(&(region, signal)) else {
                continue;
            };
            *readers -= 1;
            if *readers == 0 {
                self.readers.remove(&(region, signal));
                let clocks = &mut self.clocks[usize::from(region)];
                if *clocks > self.lines {
                    self.over -= 1;
                }
                *clocks -= 1;
            }
        }
    }

    /// Whether region `region` has lines for every clock of `clocks` it
    /// does not already carry.
    fn has_room(&self, region: u16, clocks: &[usize]) -> bool {
        let new = clocks
            .iter()
            .filter(|c| !self.readers.contains_key(&(region, **c)))
            .count();
        let carried = self.clocks.get(usize::from(region)).copied().unwrap_or(0);
        carried as usize + new <= self.lines as usize
    }

    /// What the load costs the anneal.
    fn cost(&self) -> u64 {
        self.over * CLOCK_LINE_COST
    }
}

/// What a timing-driven anneal charges on top of the wirelength
/// ([`PlaceTiming`]): each critical connection's weight times its tile
/// distance, driver to sink. A signal's box is no measure of one late
/// connection on it — the box of a wide bus is the die whatever is moved —
/// and this is, which is why it is per connection, as VPR's timing cost
/// is, and not a weight on the box.
#[derive(Default)]
struct Pull {
    /// Per netlist pin, for a sink: its connection's weight.
    weight: Vec<u32>,
    /// Per instance, the weighted sink pins on it and the weighted sink
    /// pins it drives: the connections a move of it changes.
    touches: Vec<Vec<usize>>,
    /// The connections the move in hand touches, without repeats.
    touched: Vec<usize>,
    /// Which connections are in `touched` already.
    seen: Marks,
    /// Per netlist pin, parallel to `weight`: the instances of its
    /// connection's driver and sink, or `u32::MAX` twice for a pin of no
    /// weight or no driver. Read off the netlist once, where each pricing
    /// used to walk from the pin to its signal to the driver's pin.
    ends: Vec<(u32, u32)>,
    /// Per site, [`PlaceTiming::clock`] in tiles of wire, or empty for
    /// none: a connection from a site the clock reaches later to one it
    /// reaches earlier costs the difference on top of its distance.
    clock: Vec<f32>,
    /// Per site, [`PlaceTiming::bel_launch`] over the least of it, in tiles
    /// of wire, or empty for none: a connection from a register on a site
    /// whose register launches later costs that on top of its distance.
    launch: Vec<f32>,
}

/// A set of small integers that empties in constant time: each member is
/// stamped with the generation it was added in, and [`Marks::start`]
/// begins a new one.
///
/// What a move's signals and connections are deduplicated with. They were
/// kept unique by scanning the list for each new one, which is nothing for
/// a move of two cells and quadratic for a carry chain's macro of a
/// hundred and fifty, which touches hundreds of signals on every draw.
#[derive(Default)]
struct Marks {
    /// Per member, the generation it was last added in.
    stamp: Vec<u32>,
    /// The current generation; zero is never one, so a fresh stamp is out.
    now: u32,
}

impl Marks {
    /// Empties the set.
    fn start(&mut self) {
        self.now = self.now.wrapping_add(1);
        if self.now == 0 {
            self.stamp.fill(0);
            self.now = 1;
        }
    }

    /// Adds `member`, returning whether it was not in the set already.
    fn first(&mut self, member: usize) -> bool {
        if member >= self.stamp.len() {
            self.stamp.resize(member + 1, 0);
        }
        let fresh = self.stamp[member] != self.now;
        self.stamp[member] = self.now;
        fresh
    }
}

/// The weights an anneal runs with: per signal for its box (empty for one
/// each) and per sink pin for its connection (empty for none).
#[derive(Default)]
struct Weights {
    nets: Vec<u32>,
    pins: Vec<u32>,
    /// [`Pull::clock`].
    clock: Vec<f32>,
    /// [`Pull::launch`].
    launch: Vec<f32>,
}

impl Pull {
    /// The pull of `weight`'s connections over `netlist`.
    fn new(netlist: &Netlist, weight: &[u32]) -> Pull {
        let mut touches = vec![Vec::new(); netlist.instances.len()];
        if weight.iter().any(|w| *w > 0) {
            for signal in &netlist.signals {
                let Some(driver) = signal.driver else {
                    continue;
                };
                for sink in &signal.sinks {
                    if weight.get(*sink).copied().unwrap_or(0) == 0 {
                        continue;
                    }
                    touches[netlist.pins[driver].instance].push(*sink);
                    touches[netlist.pins[*sink].instance].push(*sink);
                }
            }
        }
        let none = (u32::MAX, u32::MAX);
        let ends = weight
            .iter()
            .enumerate()
            .map(|(sink, w)| {
                if *w == 0 {
                    return none;
                }
                let Some(driver) = netlist
                    .pins
                    .get(sink)
                    .and_then(|pin| pin.signal)
                    .and_then(|s| netlist.signals[s].driver)
                else {
                    return none;
                };
                let instance = |pin: usize| u32::try_from(netlist.pins[pin].instance).ok();
                match (instance(driver), instance(sink)) {
                    (Some(a), Some(b)) if a != u32::MAX && b != u32::MAX => (a, b),
                    _ => none,
                }
            })
            .collect();
        Pull {
            weight: weight.to_vec(),
            touches,
            touched: Vec::new(),
            seen: Marks::default(),
            ends,
            clock: Vec::new(),
            launch: Vec::new(),
        }
    }

    /// What one connection costs where its two ends are now, with `tiles`
    /// each site's tile.
    fn cost_of(&self, tiles: &[(u32, u32)], placement: &Placement, sink: usize) -> u64 {
        let weight = self.weight.get(sink).copied().unwrap_or(0);
        if weight == 0 {
            return 0;
        }
        let Some((driver, sink)) = self.ends.get(sink).filter(|(d, _)| *d != u32::MAX) else {
            return 0;
        };
        let (Some(from), Some(to)) = (
            placement.site_of(*driver as usize),
            placement.site_of(*sink as usize),
        ) else {
            return 0;
        };
        let distance = u64::from(weight) * manhattan(tiles[from], tiles[to]);
        // A register on a site that launches later, as the clock's arrival
        // below: the two are added before they are weighed and rounded, so a
        // connection with no launch to charge costs what it did before.
        let launch = self
            .launch
            .get(from)
            .copied()
            .filter(|t| t.is_finite() && *t > 0.0);
        if self.clock.is_empty() && launch.is_none() {
            return distance;
        }
        let late = |site: usize| self.clock.get(site).copied().filter(|t| t.is_finite());
        let skew = match (late(from), late(to)) {
            (Some(a), Some(b)) if a > b => f64::from(a - b),
            _ => 0.0,
        };
        let skew = match launch {
            Some(t) => f64::from(weight) * (skew + f64::from(t)),
            None if skew > 0.0 => f64::from(weight) * skew,
            None => return distance,
        };
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a non-negative cost of a few thousand tiles, rounded"
        )]
        let skew = skew.round() as u64;
        distance + skew
    }

    /// Every weighted connection's cost, summed.
    fn total(&self, tiles: &[(u32, u32)], placement: &Placement) -> u64 {
        (0..self.weight.len())
            .map(|pin| self.cost_of(tiles, placement, pin))
            .sum()
    }
}

impl Churn {
    /// The buffers for annealing `placement`.
    fn new(netlist: &Netlist, graph: &RoutingGraph, placement: &Placement) -> Churn {
        Churn {
            spans: Spans::new(netlist, graph, placement),
            carried: netlist
                .instances
                .iter()
                .map(|inst| {
                    inst.pins
                        .iter()
                        .filter_map(|pin| netlist.pins[*pin].signal.map(|signal| (signal, *pin)))
                        .collect()
                })
                .collect(),
            touched: Vec::new(),
            seen: Marks::default(),
            previous: Vec::new(),
            pull: Pull::default(),
            clocks: ClockLoad::default(),
            tiles: graph.sites.iter().map(|site| site.tile).collect(),
        }
    }

    /// The anneal's cost: the boxes, and the critical connections' pull.
    fn total(&self, placement: &Placement) -> u64 {
        self.spans.total() + self.pull.total(&self.tiles, placement) + self.clocks.cost()
    }
}

/// The half-perimeter wirelength of one signal, in tiles.
fn signal_hpwl(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    signal: usize,
) -> u64 {
    let s = &netlist.signals[signal];
    count(
        |work| &mut work.cost_pins,
        (1 + s.sinks.len()).try_into().unwrap_or(u64::MAX),
    );
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for pin in s.driver.iter().chain(s.sinks.iter()) {
        let Some(site) = placement.site_of(netlist.pins[*pin].instance) else {
            continue;
        };
        let (x, y) = graph.sites[site].tile;
        bounds = Some(match bounds {
            None => (x, y, x, y),
            Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
        });
    }
    match bounds {
        Some((x0, y0, x1, y1)) => u64::from(x1 - x0) + u64::from(y1 - y0),
        None => 0,
    }
}

/// The half-perimeter wirelength of the whole placement, in tiles.
pub fn hpwl(netlist: &Netlist, graph: &RoutingGraph, placement: &Placement) -> u64 {
    (0..netlist.signals.len())
        .map(|s| signal_hpwl(netlist, graph, placement, s))
        .sum()
}

/// One candidate move: which instances go where.
type Move = Vec<(usize, usize)>;

/// Storage the move generator uses again from one proposal to the next.
///
/// A proposal was up to four allocations: the move itself, and for a macro
/// the members lifted off the placement, each member's site and the sites
/// taken. On the whole H.264 decoder the allocator was an eighth of the
/// anneal's samples (2026-12-03), all of it from here. None of it decides
/// anything: which moves are drawn and made is as it was, and so is every
/// placement.
#[derive(Default)]
struct MoveScratch {
    /// Moves handed back by [`MoveScratch::recycle`], empty, with their
    /// storage.
    spare: Vec<Move>,
    /// A macro's members and the sites they were lifted from.
    lifted: Vec<(usize, usize)>,
    /// [`exact_sites`]'s site for each member.
    at: Vec<Option<usize>>,
    /// [`exact_sites`]'s and [`macro_sites`]'s sites taken so far.
    taken: Vec<usize>,
    /// Whether [`exact_sites`] looks through a tile for sites that open no
    /// group of shared pins before it takes ones that do: set by the
    /// legaliser for a group a region holds, when the region's cells are
    /// seated first ([`opening_in`]). Otherwise the first sites that fit,
    /// as every move and every other seating has it.
    join: bool,
    /// With `join`, the members whose opening is not counted: the group's
    /// lookup tables (`legalise_macro` has why).
    join_tables: Vec<usize>,
}

impl MoveScratch {
    /// An empty move, with a spare one's storage when there is one.
    fn fresh(&mut self) -> Move {
        self.spare.pop().unwrap_or_default()
    }

    /// Takes a move nobody needs any more, for its storage.
    fn recycle(&mut self, mut used: Move) {
        used.clear();
        self.spare.push(used);
    }
}

/// Every kind's [`KindSites`], and which one each instance draws from:
/// looked up by index on every move, where it was an ordered map keyed by
/// the kind's name.
struct Windows {
    /// One per kind of `sites_by_kind`, in its order.
    kinds: Vec<KindSites>,
    /// Per instance, its kind's index in `kinds`, or `u32::MAX` for a kind
    /// with no sites.
    of_instance: Vec<u32>,
}

impl Windows {
    /// The windows of every kind, and every instance's.
    fn build(
        netlist: &Netlist,
        graph: &RoutingGraph,
        sites_by_kind: &BTreeMap<String, Vec<usize>>,
    ) -> Windows {
        let index: BTreeMap<&str, u32> = sites_by_kind
            .keys()
            .enumerate()
            .map(|(at, kind)| (kind.as_str(), u32::try_from(at).unwrap_or(u32::MAX)))
            .collect();
        Windows {
            kinds: sites_by_kind
                .values()
                .map(|sites| KindSites::build(graph, sites))
                .collect(),
            of_instance: netlist
                .instances
                .iter()
                .map(|inst| index.get(inst.kind.as_str()).copied().unwrap_or(u32::MAX))
                .collect(),
        }
    }

    /// The sites `instance` may be drawn to, by its kind.
    fn of(&self, instance: usize) -> Option<&KindSites> {
        let at = *self.of_instance.get(instance)?;
        self.kinds.get(at as usize)
    }
}

/// Where the sites of one kind are, so that a move can be drawn from a
/// window of tiles rather than from the whole die.
///
/// The move generator used to pick uniformly from every site of the kind,
/// wherever it was. That is fine while the temperature is hot enough to
/// accept anything and useless afterwards: a cell sent to a random site
/// on a 46-by-56 die changes the wirelength by tens of tiles, so once the
/// temperature is small compared with that, every single move is refused
/// and the remaining budget buys nothing. Betz and Rose's answer is a
/// *range limit*: only sites within `D_limit` tiles in x and y are
/// offered, and `D_limit` is driven by the acceptance rate, so the
/// window shrinks exactly as fast as the walk becomes selective.
///
/// Drawing from a window needs the sites indexed by position, which is
/// what this is: the columns that hold a site of the kind, and within
/// each, its sites ordered by row. Both searches are binary, so a draw
/// costs two `partition_point`s and two random numbers however big the
/// die is.
struct KindSites {
    /// The tile columns holding at least one site of this kind,
    /// ascending.
    columns: Vec<u32>,
    /// Parallel to [`KindSites::columns`]: that column's sites as
    /// `(tile y, site index)`, ascending by `y`.
    rows: Vec<Vec<(u32, usize)>>,
    /// Parallel to [`KindSites::columns`]: for each row `y` from 0 to one
    /// past the column's last, how many of its sites lie below `y`. What
    /// [`KindSites::pick`] searched `rows` for on every move, a third of
    /// the Husky Plus's placement in two binary searches whose every step
    /// missed the cache; here it is two reads.
    below: Vec<Vec<u32>>,
}

impl KindSites {
    /// Indexes `sites`, which are all of one kind.
    fn build(graph: &RoutingGraph, sites: &[usize]) -> KindSites {
        let mut by_column: BTreeMap<u32, Vec<(u32, usize)>> = BTreeMap::new();
        for site in sites {
            let (x, y) = graph.sites[*site].tile;
            by_column.entry(x).or_default().push((y, *site));
        }
        let mut columns = Vec::with_capacity(by_column.len());
        let mut rows = Vec::with_capacity(by_column.len());
        let mut below = Vec::with_capacity(by_column.len());
        for (x, mut column) in by_column {
            column.sort_unstable();
            let top = column.last().map_or(0, |(y, _)| *y as usize + 1);
            let mut counts = Vec::with_capacity(top + 1);
            let mut at = 0usize;
            for y in 0..=top {
                while at < column.len() && (column[at].0 as usize) < y {
                    at += 1;
                }
                counts.push(u32::try_from(at).unwrap_or(u32::MAX));
            }
            columns.push(x);
            rows.push(column);
            below.push(counts);
        }
        KindSites {
            columns,
            rows,
            below,
        }
    }

    /// A site of this kind inside the tile rectangle, or `None` when the
    /// rectangle holds none.
    ///
    /// A column is drawn first and a row inside it second, which is not
    /// quite uniform over the sites of the rectangle — a sparse column is
    /// over-weighted. That is deliberate and matches VPR, which draws a
    /// *location* in the window and then asks what is there: what the
    /// window has to do is bound the distance a cell moves, and no part
    /// of the schedule reads the shape of the distribution inside it.
    fn pick(&self, rng: &mut impl Draw, rect: Rect) -> Option<usize> {
        let first = self.columns.partition_point(|c| *c < rect.x0);
        let last = self.columns.partition_point(|c| *c <= rect.x1);
        if first == last {
            return None;
        }
        let which = first + rng.below(last - first);
        let column = &self.rows[which];
        let below = &self.below[which];
        // Sites below row `y`: past the column's last row, all of them.
        let under =
            |y: u32| -> usize { below.get(y as usize).map_or(column.len(), |n| *n as usize) };
        let low = under(rect.y0);
        let high = under(rect.y1.saturating_add(1));
        if low >= high {
            return None;
        }
        Some(column[low + rng.below(high - low)].1)
    }

    /// Every site of this kind inside the tile rectangle, column by column
    /// and row by row within one: the order [`descend`](descend::descend)
    /// tries them in.
    fn each_in(&self, rect: Rect, mut visit: impl FnMut(usize)) {
        let first = self.columns.partition_point(|c| *c < rect.x0);
        let last = self.columns.partition_point(|c| *c <= rect.x1);
        for which in first..last {
            let column = &self.rows[which];
            let below = &self.below[which];
            let under =
                |y: u32| -> usize { below.get(y as usize).map_or(column.len(), |n| *n as usize) };
            for (_, site) in &column[under(rect.y0)..under(rect.y1.saturating_add(1))] {
                visit(*site);
            }
        }
    }
}

/// The acceptance rate below which the walk is quenching rather than
/// searching.
///
/// It is the bottom band of [`cooling_factor`]'s table, and the paper's
/// reason for that band is the reason this constant exists: "if very few
/// moves are being accepted ... there is also little improvement in
/// cost". A stall above this rate is not a stall, it is a walk that has
/// not finished exploring — which is why
/// [`PlaceOptions::stall_limit`] is not allowed to fire until the rate
/// is here.
const QUENCHED: f64 = 0.15;

/// The range limit as a whole number of tiles, at least one.
///
/// Same shape as [`to_grid`] and for the same reason: the clamp comes
/// before the conversion, so what is converted is a small non-negative
/// integer and the cast cannot lose anything. `round` and `clamp` are
/// exactly specified by IEEE 754, unlike `exp` and `powf`, so the window
/// is the same integer on every platform — which it has to be, because
/// the placement is a golden.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped into 1 ..= u32::MAX first, so the value is a non-negative integer"
)]
fn window_tiles(window: f64) -> u32 {
    window.round().clamp(1.0, f64::from(u32::MAX)) as u32
}

/// The move window for the next temperature.
///
/// `D_limit_new = D_limit_old * (1 - 0.44 + R_accept_old)`, clamped to
/// `1 ..= max FPGA dimension` — Betz and Rose again, and the whole
/// mechanism is in the sign of the bracket: above the target rate the
/// window grows, below it the window shrinks, and at the target it
/// holds. Nothing else in the schedule is a feedback loop; this is the
/// one that keeps the acceptance rate near 0.44 "for as long as
/// possible", which is what the cooling table alone cannot do.
fn next_window(window: f64, rate: f64, target: f64, widest: f64) -> f64 {
    (window * (1.0 - target + rate)).clamp(1.0, widest)
}

/// The cooling factor for an acceptance rate, from VPR's table.
///
/// Betz and Rose, *VPR: a new packing, placement and routing tool for
/// FPGA research* (FPL 1997), Table 1. The shape of it is the whole
/// point: cool fast while almost everything is accepted, because nothing
/// is being learned there; cool slowly in the band where some moves are
/// accepted and some are not, because that is where the search happens;
/// cool fast again once almost nothing is accepted, because the walk is
/// finished and only the budget is left.
///
/// | `R_accept` | factor |
/// |---|---|
/// | `> 0.96` | 0.5 |
/// | `0.8 ..= 0.96` | 0.9 |
/// | `0.15 ..= 0.8` | 0.95 |
/// | `<= 0.15` | 0.8 |
fn cooling_factor(accepted: f64) -> f64 {
    if accepted > 0.96 {
        0.5
    } else if accepted > 0.8 {
        0.9
    } else if accepted > 0.15 {
        0.95
    } else {
        0.8
    }
}

/// Runs the annealing pass, filling in the schedule part of `report`.
///
/// The schedule is Betz and Rose's, in all four of its parts:
///
/// 1. **Start temperature** `20 ×` the standard deviation of the cost
///    change over `N` random moves, where `N` is the number of movable
///    cells — the paper's `N_blocks`, not a fixed hundred. A hundred
///    samples of a quantity whose own spread is what is being measured
///    is not a sample of a 4000-cell design at all.
/// 2. **`effort · n^(4/3)` moves per temperature**, as before.
/// 3. **An adaptive cooling factor** read off the acceptance rate of the
///    step that just ended: [`cooling_factor`].
/// 4. **A range limit** on the move generator, updated as
///    `D' = D · (1 - 0.44 + R_accept)` and clamped to
///    `1 ..= max(width, height)`, which is what holds the acceptance
///    rate near 0.44 instead of letting it collapse.
///
/// A move's legality is asked after its cost, and the rate in 3 and 4 is
/// the share that passed the cost test whether or not they turned out
/// legal. Counting only the legal ones reads a full die as a walk that has
/// gone cold, and the Husky Plus came out 8.7% longer on its first routing
/// pass for it: see `docs/fpga-xray.md`.
///
/// Plus one thing the paper does not have: a stall exit, so a placement
/// that has converged stops rather than spending the rest of
/// [`PlaceOptions::max_temperatures`] proving it.
///
/// The best placement seen is kept, so the pass is monotone — it cannot
/// return something worse than legalisation handed it. That snapshot is
/// taken at a temperature boundary rather than on every improving move:
/// a move is now accepted a hundred times more often than it was, and
/// cloning the placement on each one would cost more than the move does.
/// The end of a temperature is within a move or two of the best point
/// inside it once the walk is cold, which is where it matters.
#[allow(clippy::too_many_arguments, reason = "the annealer's whole state")]
fn anneal(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    macros: &[Macro],
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    shared: &SiteRules,
    options: &PlaceOptions,
    weights: &Weights,
    rng: &mut impl Draw,
    placement: &mut Placement,
    report: &mut PlacementReport,
) {
    let movable: Vec<usize> = (0..netlist.instances.len())
        .filter(|i| info[*i].fixed.is_none())
        .collect();
    if movable.is_empty() {
        return;
    }
    let windows = Windows::build(netlist, graph, sites_by_kind);
    let inner = options
        .moves_per_temperature
        .unwrap_or_else(|| moves_for(movable.len(), options.move_effort));
    let widest = f64::from(graph.width.max(graph.height).max(1));
    // The wirelength stage's window as wide as the block RAMs and multipliers
    // were moved, when asked: see `PlaceOptions::block_window`. A timing
    // round's is its own.
    let blocks = if options.block_window && weights.pins.is_empty() {
        report.mean_block_displacement().ceil()
    } else {
        0.0
    };
    let mut window = match options.start_window {
        Some(start) => f64::from(start)
            .max(report.mean_displacement().ceil())
            .max(blocks)
            .clamp(1.0, widest),
        None => widest,
    };
    // The probe samples the same window the walk will start in, so that
    // the temperature it yields is a temperature for the moves that will
    // actually be made.
    let probe_reach = if options.range_limit {
        window_tiles(window)
    } else {
        u32::MAX
    };

    // The sample the start temperature is read off. The paper takes
    // `N_blocks` moves, so the count is the number of movable cells and
    // not a fixed hundred: a hundred draws from a distribution whose own
    // spread is the thing being measured is not a sample of a four
    // thousand cell design.
    //
    // Each probe move is undone. The paper's probe accepts every move,
    // but it starts from a random placement and so stays on one; here
    // the placement to be annealed is the legaliser's, and a probe that
    // wanders off it measures the neighbourhood of a placement that will
    // never be visited. What the schedule needs to know is how big a
    // cost change a move makes *here*.
    let mut samples = Vec::new();
    let mut churn = Churn::new(netlist, graph, placement);
    churn.spans.weigh(&weights.nets);
    churn.pull = Pull::new(netlist, &weights.pins);
    churn.pull.clock.clone_from(&weights.clock);
    churn.pull.launch.clone_from(&weights.launch);
    churn.clocks = ClockLoad::new(
        netlist,
        graph,
        placement,
        &options.clock_regions,
        options.clock_region_lines,
    );
    let mut scratch = MoveScratch::default();
    for _ in 0..movable.len().clamp(20, 100_000) {
        if let Some(candidate) = propose(
            netlist,
            graph,
            info,
            macros,
            sites_by_kind,
            &windows,
            shared,
            &movable,
            rng,
            placement,
            probe_reach,
            options.displace,
            &mut scratch,
        ) {
            samples.push(apply(&mut churn, placement, &candidate));
            if placement.clash().is_some() {
                return;
            }
            undo(&mut churn, placement);
        }
    }
    let mut temperature = start_temperature(&samples, options.start_acceptance);

    let mut current = churn.total(placement);
    let mut best = placement.clone();
    let mut best_cost = current;
    let mut stalled = 0u32;
    // The best cost after each step, for `PlaceOptions::flat_steps`.
    let mut bests: Vec<f64> = Vec::new();
    let signals = netlist.signals.len().max(1) as f64;
    report.stop = AnnealStop::Exhausted;
    // Counted here, not in the report, which a timing-driven placement
    // accumulates over several anneals.
    let mut temperatures = 0;
    while temperatures < options.max_temperatures {
        temperatures += 1;
        let reach = if options.range_limit {
            window_tiles(window)
        } else {
            u32::MAX
        };
        let mut step = TemperatureStep {
            range_limit: reach.min(graph.width.max(graph.height)),
            ..TemperatureStep::default()
        };
        for _ in 0..inner {
            let Some(candidate) = draw_move(
                netlist,
                graph,
                info,
                macros,
                sites_by_kind,
                &windows,
                shared,
                &movable,
                rng,
                placement,
                reach,
                options
                    .median_moves
                    .then_some((&churn.spans, churn.carried.as_slice())),
                options.displace,
                &mut scratch,
            ) else {
                continue;
            };
            // Whatever becomes of the move, its storage is the next one's.
            let mut candidate = candidate;
            'made: {
                // A global buffer moved within its tile changes no wirelength
                // and nothing the router weighs — which of a 7-series tile's
                // 32 `BUFGCTRL`s it is only picks the clock track — so the
                // move is a random walk among equal sites, and which one
                // blink's clock buffer ended on changed with a flip-flop
                // legalisation rule that had nothing to do with it. Such a
                // move is not made; the site is the legaliser's. Every other
                // cell keeps its moves within a tile: an iCE40 logic cell's
                // position in its tile is invisible to the wirelength and not
                // to the router, and refusing them all cost `blinky_ice40` a
                // tenth of its pips.
                if candidate.iter().all(|(instance, site)| {
                    netlist.instances[*instance].kind == BelRole::GlobalBuffer.keyword()
                        && placement
                            .site_of(*instance)
                            .is_some_and(|was| shared.tiles[was] == shared.tiles[*site])
                }) {
                    break 'made;
                }
                step.tried += 1;
                let delta = apply(&mut churn, placement, &candidate);
                // A move that put a cell on a site another held is a fault of
                // the placer's own: stop here, the clash kept for `place` to
                // report, rather than anneal on from a placement that has lost
                // a cell. See `Clash`.
                if placement.clash().is_some() {
                    return;
                }
                if !rng.passes(delta, temperature) {
                    undo(&mut churn, placement);
                    break 'made;
                }
                step.passed += 1;
                // Legality is asked only now, because `SiteRules::allows` was
                // the largest single cost of the Husky Plus's anneal and most
                // moves never get this far. It is asked of the placement the
                // move has made, which answers as `allows` does of the one it
                // starts from: undoing the move to ask and making it again to
                // keep it was a fifth of a 64-bit counter's placement.
                // `draw_move` already found a macro's sites legal.
                if info[candidate[0].0].macro_index.is_none() {
                    let left = churn.previous.iter().filter_map(|(_, was)| *was);
                    if !shared.allows_made(placement, &candidate, left) {
                        undo(&mut churn, placement);
                        let Some(evicted) = evict_blockers(
                            graph,
                            info,
                            shared,
                            placement,
                            std::mem::take(&mut candidate),
                        ) else {
                            break 'made;
                        };
                        candidate = evicted;
                        let delta = apply(&mut churn, placement, &candidate);
                        if placement.clash().is_some() {
                            return;
                        }
                        if !rng.passes(delta, temperature) {
                            undo(&mut churn, placement);
                            break 'made;
                        }
                    }
                }
                step.accepted += 1;
            }
            scratch.recycle(candidate);
        }
        // Recounted, not accumulated: a few million `+= delta` on an f64
        // drift, and both the exit criterion and the best-so-far compare
        // against this number. The recount is one pass over the signals
        // per temperature, which is nothing beside the moves.
        current = churn.total(placement);
        step.cost = current;
        let rate = step.rate();
        let improved = current < best_cost;
        if improved {
            best_cost = current;
            best.clone_from(placement);
            count(|work| &mut work.snapshots, 1);
            stalled = 0;
        } else if rate <= QUENCHED {
            stalled += 1;
        }
        report.moves.0 += step.tried;
        report.moves.1 += step.accepted;
        report.schedule.push(step);
        report.temperatures += 1;
        if options.stall_limit > 0 && stalled >= options.stall_limit {
            report.stop = AnnealStop::Stalled;
            break;
        }
        bests.push(best_cost as f64);
        let span = options.flat_steps as usize;
        if span > 0
            && let Some(then) = bests.len().checked_sub(span + 1).map(|i| bests[i])
            && then - best_cost as f64 <= options.flat_fraction * then
            && current.saturating_sub(best_cost) as f64 <= options.flat_fraction * best_cost as f64
        {
            report.stop = AnnealStop::Flat;
            break;
        }
        temperature *= options.cooling.unwrap_or_else(|| cooling_factor(rate));
        window = next_window(window, rate, options.target_acceptance, widest);
        // VPR's exit: "the anneal is terminated when
        // T < 0.005 * Cost / N_nets", because below that an uphill move
        // is unlikely to be accepted at all.
        //
        // Checked after a step, and only when that step improved
        // nothing. Both of those are needed because this anneal does not
        // start from a random placement: the start temperature is solved
        // for the target acceptance rate at the legalised placement, and
        // on a design whose neighbourhood is mostly level it comes out
        // below the threshold immediately. The criterion describes a walk
        // that has finished, not one that has not begun, and a step that
        // still found an improvement has not finished.
        if temperature < 0.005 * current as f64 / signals && !improved {
            report.stop = AnnealStop::Cold;
            break;
        }
    }
    *placement = best;
}

/// The thresholds, in tiles of wirelength, of [`Refine::Wander`]'s passes.
const WANDER_THRESHOLDS: [f64; 6] = [4.0, 3.0, 2.0, 1.5, 1.0, 0.5];

/// [`anneal`], [`descend::descend`] or both, as [`PlaceOptions::refine`] asks.
#[allow(clippy::too_many_arguments, reason = "the annealer's whole state")]
fn improve(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    macros: &[Macro],
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    shared: &SiteRules,
    options: &PlaceOptions,
    weights: &Weights,
    placement: &mut Placement,
    walk: u64,
    report: &mut PlacementReport,
) {
    if options.refine == Refine::Sweep {
        anneal(
            netlist,
            graph,
            info,
            macros,
            sites_by_kind,
            shared,
            options,
            weights,
            &mut Ordered::new(walk),
            placement,
            report,
        );
        if placement.clash().is_some() {
            return;
        }
    }
    if matches!(options.refine, Refine::Anneal | Refine::Both) {
        anneal(
            netlist,
            graph,
            info,
            macros,
            sites_by_kind,
            shared,
            options,
            weights,
            &mut Rng::new(options.seed.wrapping_add(walk)),
            placement,
            report,
        );
        if placement.clash().is_some() {
            return;
        }
    }
    if options.refine != Refine::Anneal {
        // Only the wirelength stage wanders: a timing round starts from a
        // placement worth keeping.
        let wanders = match options.refine {
            Refine::Wander => true,
            Refine::Sweep | Refine::Both => options.wander,
            Refine::Anneal | Refine::Descend => false,
        };
        let thresholds: &[f64] = if wanders && weights.pins.is_empty() {
            &WANDER_THRESHOLDS
        } else {
            &[]
        };
        descend::descend(
            netlist,
            graph,
            info,
            macros,
            sites_by_kind,
            shared,
            options,
            weights,
            options.reach,
            thresholds,
            placement,
            report,
        );
    }
}

/// Moves to try per temperature: `effort * n^(4/3)`, computed in integers.
///
/// `powf` is not guaranteed to give the same last bit on every platform,
/// and a golden placement has to, so the exponent is taken as an integer
/// fourth power and an integer cube root instead.
fn moves_for(instances: usize, effort: usize) -> usize {
    let fourth = (instances as u128).pow(4);
    let root = cube_root(fourth);
    usize::try_from(root.saturating_mul(effort.max(1) as u128))
        .unwrap_or(usize::MAX)
        .clamp(20, 1_000_000)
}

/// The integer cube root of `value`, by bisection.
fn cube_root(value: u128) -> u128 {
    let (mut low, mut high) = (0u128, 1u128 << 43);
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if mid.saturating_mul(mid).saturating_mul(mid) <= value {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low
}

/// The temperature the walk starts at, from a sample of cost changes.
///
/// `want` is `None` for the paper's rule, `20 x` the standard deviation
/// of the sample, and `Some(rate)` to solve instead for the temperature
/// at which `rate` of the sample would be accepted.
///
/// The solve is a bisection on
/// `A(T) = mean over the sample of (delta <= 0 ? 1 : T / (T + delta))`,
/// which is the placer's own acceptance rule — the Cauchy one, for the
/// reason in the module docs — and is increasing in `T`, so sixty steps
/// of bisection pin it far below anything that matters. Nothing here is
/// a libm call, so the answer is the same on every platform.
///
/// `A` counts a level or downhill move as accepted, because the rate the
/// schedule later steers on counts it too: the point of solving is to
/// start where the feedback loop is trying to sit, and a definition that
/// disagreed with the loop's would not do that. It is why the answer can
/// be the floor — a neighbourhood more than `rate` of which is already
/// level or downhill has no positive temperature that accepts only
/// `rate` of it, and the right reading of that is "descend, do not warm
/// up". Something has to stop the walk ending there after one step, and
/// it is the exit criterion, which asks for a step that improved nothing
/// as well as for a low temperature.
fn start_temperature(samples: &[f64], want: Option<f64>) -> f64 {
    let Some(rate) = want else {
        return 20.0 * stddev(samples).max(1.0);
    };
    if samples.is_empty() {
        return 1.0;
    }
    let n = samples.len() as f64;
    let acceptance = |t: f64| {
        samples
            .iter()
            .map(|d| if *d <= 0.0 { 1.0 } else { t / (t + d) })
            .sum::<f64>()
            / n
    };
    let (mut low, mut high) = (1e-9_f64, 1e9_f64);
    for _ in 0..60 {
        let mid = 0.5 * (low + high);
        if acceptance(mid) < rate {
            low = mid;
        } else {
            high = mid;
        }
    }
    0.5 * (low + high)
}

/// The standard deviation of a sample, 0 for fewer than two values.
fn stddev(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n;
    variance.sqrt()
}

/// The tiles a cell at `(x, y)` may move to: the `reach`-tile window
/// around it, clipped to the die and to the cell's region.
///
/// `None` when the two do not overlap, which cannot happen for a cell
/// legalisation put inside its own region but is checked rather than
/// assumed.
fn window_of(
    graph: &RoutingGraph,
    region: Option<&Rect>,
    x: u32,
    y: u32,
    reach: u32,
) -> Option<Rect> {
    let mut rect = Rect {
        x0: x.saturating_sub(reach),
        y0: y.saturating_sub(reach),
        x1: x.saturating_add(reach).min(graph.width.saturating_sub(1)),
        y1: y.saturating_add(reach).min(graph.height.saturating_sub(1)),
    };
    if let Some(region) = region {
        rect.x0 = rect.x0.max(region.x0);
        rect.y0 = rect.y0.max(region.y0);
        rect.x1 = rect.x1.min(region.x1);
        rect.y1 = rect.y1.min(region.y1);
    }
    (rect.x0 <= rect.x1 && rect.y0 <= rect.y1).then_some(rect)
}

/// What a median move reads: the boxes, and each instance's pins that carry a
/// signal ([`Churn`]'s).
type Aim<'a> = (&'a Spans, &'a [Vec<(usize, usize)>]);

/// One draw in this many is a median move, when the anneal makes them
/// ([`PlaceOptions::median_moves`]).
const DIRECTED_EVERY: usize = 8;

/// Signals of more sinks than this are left out of a median move's region:
/// a clock's box is the design's, and says nothing of where a cell belongs.
const DIRECTED_FANOUT: usize = 64;

/// The region a median move draws from: per axis, from the median of the
/// low edges of the boxes of the signals `members` carry to the median of
/// their high edges, as VPR's median move has it (Elgammal, Murray and
/// Betz, *RLPlace*, 2021). With `exclude`, a single cell's own pin is taken
/// out of each box first, when it is the box's only pin on that edge, so
/// that a cell far from everything it connects to is drawn back to them
/// rather than to boxes it stretches. `None` when no signal says anything.
///
/// The window of an anneal shrinks with its acceptance rate, so a cell an
/// early, hot step sent across the die is left with moves of a tile or two
/// around where it landed: on `qor/counter64.v` one of `limit`'s
/// sixty-four flip-flops sat forty tiles from both its neighbours and the
/// table that reads it through every round, on four seeds of five, and its
/// connection was the latest path's first.
fn median_region(
    spans: &Spans,
    carried: &[Vec<(usize, usize)>],
    members: impl Iterator<Item = (usize, (u32, u32))>,
    exclude: bool,
) -> Option<Rect> {
    let mut edges: [Vec<u32>; 4] = Default::default();
    for (member, (x, y)) in members {
        for (signal, _) in &carried[member] {
            let b = spans.boxes[*signal];
            if b.placed < 2 || b.placed as usize > DIRECTED_FANOUT + 1 {
                continue;
            }
            let (mut x0, mut x1, mut y0, mut y1) = (b.x0, b.x1, b.y0, b.y1);
            if exclude {
                let column = |at: u32| spans.columns[*signal * spans.width + at as usize];
                let row = |at: u32| spans.rows[*signal * spans.height + at as usize];
                if x == x0 && x0 < x1 && column(x) == 1 {
                    x0 += 1;
                    while x0 < x1 && column(x0) == 0 {
                        x0 += 1;
                    }
                }
                if x == x1 && x0 < x1 && column(x) == 1 {
                    x1 -= 1;
                    while x1 > x0 && column(x1) == 0 {
                        x1 -= 1;
                    }
                }
                if y == y0 && y0 < y1 && row(y) == 1 {
                    y0 += 1;
                    while y0 < y1 && row(y0) == 0 {
                        y0 += 1;
                    }
                }
                if y == y1 && y0 < y1 && row(y) == 1 {
                    y1 -= 1;
                    while y1 > y0 && row(y1) == 0 {
                        y1 -= 1;
                    }
                }
            }
            edges[0].push(x0);
            edges[1].push(x1);
            edges[2].push(y0);
            edges[3].push(y1);
        }
    }
    if edges[0].is_empty() {
        return None;
    }
    // The lower median of the low edges and the upper of the high ones, so
    // that two signals, one each side, give the span between them.
    let mut median = |at: usize, upper: bool| {
        let v = &mut edges[at];
        v.sort_unstable();
        v[if upper {
            v.len() / 2
        } else {
            (v.len() - 1) / 2
        }]
    };
    let (x0, x1) = (median(0, false), median(1, true));
    let (y0, y1) = (median(2, false), median(3, true));
    Some(Rect {
        x0: x0.min(x1),
        y0: y0.min(y1),
        x1: x0.max(x1),
        y1: y0.max(y1),
    })
}

/// Proposes a move: a macro relocation, a move to a free site, or a swap.
///
/// `reach` is the range limit in tiles: the destination is drawn from the
/// square of that half-side around where the cell is now. `u32::MAX`
/// means the whole die, which is what the start-temperature probe uses
/// and what [`PlaceOptions::range_limit`] turns off to.
///
/// With `aim`, one draw in [`DIRECTED_EVERY`] is a *median move* instead:
/// the destination is drawn from the region between the medians of the
/// low and the high edges of the cell's signals' boxes, the cell left out
/// ([`median_region`]), wherever that is, rather than from the window
/// around where the cell is now.
#[allow(clippy::too_many_arguments, reason = "the annealer's whole state")]
fn draw_move(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    macros: &[Macro],
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    windows: &Windows,
    shared: &SiteRules,
    movable: &[usize],
    rng: &mut impl Draw,
    placement: &mut Placement,
    reach: u32,
    aim: Option<Aim<'_>>,
    displace: bool,
    scratch: &mut MoveScratch,
) -> Option<Move> {
    let instance = rng.instance(movable);
    let here = placement.site_of(instance)?;
    let (hx, hy) = shared.tiles[here];
    let directed = aim.filter(|_| rng.directed());
    if let Some(index) = info[instance].macro_index {
        let m = &macros[index];
        // A macro moves as a whole, so the window is around its anchor
        // and not around whichever member was drawn.
        let (ax0, ay0) = match placement.site_of(m.anchor) {
            Some(site) => shared.tiles[site],
            None => (hx, hy),
        };
        let toward = directed.and_then(|(spans, carried)| {
            let members = m.members.iter().filter_map(|(member, _, _)| {
                placement
                    .site_of(*member)
                    .map(|s| (*member, shared.tiles[s]))
            });
            median_region(spans, carried, members, false)
        });
        let rect = match toward {
            Some(rect) => rect,
            None => window_of(graph, None, ax0, ay0, reach)?,
        };
        let ax = rect.x0 + u32::try_from(rng.below((rect.x1 - rect.x0 + 1) as usize)).unwrap_or(0);
        let ay = rect.y0 + u32::try_from(rng.below((rect.y1 - rect.y0 + 1) as usize)).unwrap_or(0);
        // The members are taken off the placement while their new sites
        // are looked for, and put back before the answer is returned.
        // This used to be a clone of the whole placement per proposal —
        // two vectors the size of the design for a macro of four — and was
        // most of what the Husky's anneal spent.
        let mut lifted = std::mem::take(&mut scratch.lifted);
        lifted.clear();
        for (member, _, _) in &m.members {
            if let Some(site) = placement.site_of(*member) {
                lifted.push((*member, site));
                placement.unplace(*member);
            }
        }
        let found = macro_sites(
            netlist,
            graph,
            info,
            m,
            sites_by_kind,
            shared,
            placement,
            ax,
            ay,
            displace,
            scratch,
        );
        for (member, site) in &lifted {
            placement.place(*member, *site);
        }
        scratch.lifted = lifted;
        let found = found?;
        if displace
            && found.iter().any(|(_, site)| {
                placement
                    .instance_at(*site)
                    .is_some_and(|other| info[other].macro_index != Some(index))
            })
        {
            return displaced(netlist, graph, info, shared, placement, found);
        }
        return Some(found);
    }
    let region = info[instance].region.as_ref().map(|(rect, _)| rect);
    let toward = directed
        .and_then(|(spans, carried)| {
            median_region(spans, carried, std::iter::once((instance, (hx, hy))), true)
        })
        .and_then(|rect| match region {
            Some(region) => {
                let r = Rect {
                    x0: rect.x0.max(region.x0),
                    y0: rect.y0.max(region.y0),
                    x1: rect.x1.min(region.x1),
                    y1: rect.y1.min(region.y1),
                };
                (r.x0 <= r.x1 && r.y0 <= r.y1).then_some(r)
            }
            None => Some(rect),
        });
    let rect = match toward {
        Some(rect) => rect,
        None => window_of(graph, region, hx, hy, reach)?,
    };
    let target = windows.of(instance)?.pick(rng, rect)?;
    if target == here {
        return None;
    }
    // Reachability, which for everything but a cell on the global network
    // is one `is_none` and free: see `confine_to_reachable`. Without it
    // the annealer would move a clock buffer between the sites of one
    // tile for nothing — all fourteen of this ECP5's `LDCC` buffers are
    // in `X3Y25` and five of them cannot be driven from a top-edge pad —
    // because such a move changes the tile-granular wirelength by exactly
    // zero and is accepted at any temperature.
    if !info[instance].may_take(target) {
        return None;
    }
    let mut made = scratch.fresh();
    made.push((instance, target));
    if let Some(other) = placement.instance_at(target) {
        let allowed = info[other].fixed.is_none()
            && info[other].macro_index.is_none()
            && info[other]
                .region
                .as_ref()
                .is_none_or(|(rect, _)| rect.holds(hx, hy))
            && info[other].may_take(here);
        if !allowed {
            scratch.recycle(made);
            return None;
        }
        made.push((other, here));
    }
    Some(made)
}

/// A move from [`draw_move`] that is legal, for the start-temperature probe,
/// whose samples have to be moves the anneal could make. Legal for a swap
/// means legal after both halves have happened: see `SiteRules`.
#[allow(clippy::too_many_arguments, reason = "the annealer's whole state")]
fn propose(
    netlist: &Netlist,
    graph: &RoutingGraph,
    info: &[Placeable],
    macros: &[Macro],
    sites_by_kind: &BTreeMap<String, Vec<usize>>,
    windows: &Windows,
    shared: &SiteRules,
    movable: &[usize],
    rng: &mut impl Draw,
    placement: &mut Placement,
    reach: u32,
    displace: bool,
    scratch: &mut MoveScratch,
) -> Option<Move> {
    let candidate = draw_move(
        netlist,
        graph,
        info,
        macros,
        sites_by_kind,
        windows,
        shared,
        movable,
        rng,
        placement,
        reach,
        None,
        displace,
        scratch,
    )?;
    if info[candidate[0].0].macro_index.is_some() || shared.allows(placement, &candidate) {
        return Some(candidate);
    }
    evict_blockers(graph, info, shared, placement, candidate)
}

/// The move `candidate` again, with the cells on the sites its first
/// cell's new site blocks moved onto the like sites of the one it leaves,
/// or `None` when that is not legal either.
///
/// A cell whose site blocks others — a 7-series `SLICEM`'s distributed
/// RAM is its slice's `D` and `C` lookup tables — can otherwise only move
/// to a slice whose blocked sites are empty, and on a full die there are
/// almost none: on the ChipWhisperer-Husky Plus every seed left the same
/// distributed RAMs in the same corner, x 17 to 33, whatever their
/// readers did, and a FIFO's pointer at (84, 40) read a RAM at (30, 131)
/// and handed the word to (74, 114), 10 ns of a 4 ns period (2026-10-30).
/// The sites the cell leaves are free as it leaves them, so the lookup
/// tables in its way go there, each to the site of the same bel.
fn evict_blockers(
    graph: &RoutingGraph,
    info: &[Placeable],
    shared: &SiteRules,
    placement: &Placement,
    mut candidate: Vec<(usize, usize)>,
) -> Option<Vec<(usize, usize)>> {
    let (instance, target) = *candidate.first()?;
    let here = placement.site_of(instance)?;
    let blocked = &graph.sites[target].blocks;
    if blocked.is_empty() {
        return None;
    }
    for site in blocked {
        let Some(other) = placement.instance_at(*site) else {
            continue;
        };
        if other == instance || candidate.iter().any(|(i, _)| *i == other) {
            return None;
        }
        if info[other].fixed.is_some() || info[other].macro_index.is_some() {
            return None;
        }
        let bel = &graph.sites[*site].bel;
        let to = graph.sites[here]
            .blocks
            .iter()
            .copied()
            .find(|s| graph.sites[*s].bel == *bel)?;
        let (tx, ty) = shared.tiles[to];
        if info[other]
            .region
            .as_ref()
            .is_some_and(|(rect, _)| !rect.holds(tx, ty))
            || !info[other].may_take(to)
        {
            return None;
        }
        candidate.push((other, to));
    }
    (candidate.len() > 1 && shared.allows(placement, &candidate)).then_some(candidate)
}

/// Applies a move, returning the change in wirelength.
///
/// Where each instance came from is recorded in [`Churn::previous`], which
/// is what [`undo`] puts back; the wirelength comes out of [`Spans`] and
/// not out of a rescan of the nets.
fn apply(churn: &mut Churn, placement: &mut Placement, m: &Move) -> f64 {
    churn.previous.clear();
    for (instance, _) in m {
        let was = placement.site_of(*instance);
        churn.previous.push((*instance, was));
    }
    retile(
        churn,
        placement,
        m.iter().map(|(i, s)| (*i, Some(*s))),
        true,
    )
}

/// Puts back what [`apply`] moved.
fn undo(churn: &mut Churn, placement: &mut Placement) {
    // `previous` is borrowed from the same value `retile` writes into, so
    // the plan is taken out and put back rather than aliased.
    let back = std::mem::take(&mut churn.previous);
    // Unpriced: nobody reads what putting a move back changes the cost by,
    // and most moves are put back. Pricing it was two of the four times a
    // refused move asked what each critical connection it touches costs.
    let _ = retile(churn, placement, back.iter().copied(), false);
    churn.previous = back;
}

/// Moves every instance of `plan` onto the site it names, keeping
/// [`Churn::spans`] exact, and returns the change in half-perimeter
/// wirelength.
///
/// The order matters: every affected pin leaves its old column and row
/// before any of them arrives at a new one, because two cells of one move
/// may be swapping places and a box told of the arrival first would
/// believe a column still holds a pin it has lost.
///
/// Without `priced` the cells are moved and the boxes kept exact just the
/// same, and what is returned is nothing: for [`undo`], which does not ask.
fn retile(
    churn: &mut Churn,
    placement: &mut Placement,
    plan: impl Iterator<Item = (usize, Option<usize>)> + Clone,
    priced: bool,
) -> f64 {
    // The critical connections the move changes, priced before it.
    churn.pull.touched.clear();
    if priced && !churn.pull.weight.is_empty() {
        churn.pull.seen.start();
        for (instance, _) in plan.clone() {
            for index in 0..churn.pull.touches[instance].len() {
                let pin = churn.pull.touches[instance][index];
                if churn.pull.seen.first(pin) {
                    churn.pull.touched.push(pin);
                }
            }
        }
    }
    let pulled_before: u64 = churn
        .pull
        .touched
        .iter()
        .map(|pin| churn.pull.cost_of(&churn.tiles, placement, *pin))
        .sum();
    churn.touched.clear();
    churn.seen.start();
    for (instance, _) in plan.clone() {
        for (signal, _) in &churn.carried[instance] {
            if churn.seen.first(*signal) {
                churn.touched.push(*signal);
            }
        }
    }
    let before: u64 = if priced {
        churn.touched.iter().map(|s| churn.spans.cost_of(*s)).sum()
    } else {
        0
    };
    let clocks_before = churn.clocks.cost();
    let mut pins = 0u64;
    for (instance, _) in plan.clone() {
        if let Some(site) = placement.site_of(instance) {
            let (x, y) = churn.tiles[site];
            churn.clocks.leave(instance, x, y);
            for index in 0..churn.carried[instance].len() {
                let signal = churn.carried[instance][index].0;
                churn.spans.remove(signal, x, y);
                pins += 1;
            }
        }
        placement.unplace(instance);
    }
    for (instance, site) in plan {
        let Some(site) = site else { continue };
        placement.place(instance, site);
        let (x, y) = churn.tiles[site];
        churn.clocks.arrive(instance, x, y);
        for index in 0..churn.carried[instance].len() {
            let signal = churn.carried[instance][index].0;
            churn.spans.add(signal, x, y);
            pins += 1;
        }
    }
    for index in 0..churn.touched.len() {
        let signal = churn.touched[index];
        churn.spans.settle(signal);
    }
    count(|work| &mut work.cost_pins, pins);
    if !priced {
        return 0.0;
    }
    let after: u64 = churn.touched.iter().map(|s| churn.spans.cost_of(*s)).sum();
    let pulled_after: u64 = churn
        .pull
        .touched
        .iter()
        .map(|pin| churn.pull.cost_of(&churn.tiles, placement, *pin))
        .sum();
    (after + pulled_after + churn.clocks.cost()) as f64
        - (before + pulled_before + clocks_before) as f64
}

// ---------------------------------------------------------------------------
// Timing
// ---------------------------------------------------------------------------

/// What one pin does in [`PlaceTiming`]'s analysis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinTiming {
    /// Not followed: a clock pin, or a pin with no timing worth estimating.
    Ignored,
    /// An input that reaches the instance's `Through` outputs, or an
    /// output those inputs reach, [`PlaceTiming::cell`] later.
    Through,
    /// An output that starts paths, [`PlaceTiming::launch`] after the
    /// instance's clock.
    Start,
    /// An input that ends paths: checked against its domain's period,
    /// [`PlaceTiming::capture`] before the edge.
    End,
}

/// Which clock domain an instance's paths start and end in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathDomain {
    /// None the analysis times.
    Untimed,
    /// One of [`PlaceTiming::periods`].
    Clock(usize),
    /// Every one: a package pin, which an outside device clocks.
    Every,
}

/// What a timing-driven placement needs: how delay is estimated, and what
/// it is measured against.
///
/// **The delays are an estimate.** A connection's is a straight line in
/// its tile distance (`wire`), fitted by the caller to what its router
/// made of a placement; a cell's is a number the caller chose. Paths are
/// timed within a domain, and between two domains only where
/// [`PlaceTiming::related`] says their clocks are related (two outputs of
/// one clock manager): any other path that crosses from one clock to
/// another is taken to be synchronised, which is what a design's own
/// constraints usually say of it and what this cannot check.
///
/// Each of [`PlaceTiming::rounds`] estimates every connection's
/// criticality — one less its slack over its domain's period, as VPR's
/// timing-driven placer has it (Marquardt, Betz and Rose, 2000) — weights
/// each signal's box by `1 + weight * criticality^exponent`, and anneals
/// again from where the last round left the cells. A signal's weight is its
/// most critical connection's, which over-weights a wide net for one late
/// sink: net weighting is the cruder relative of VPR's per-connection
/// timing cost, chosen because the annealer's cost is per net.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaceTiming {
    /// Per netlist pin, what the analysis does with it.
    pub pins: Vec<PinTiming>,
    /// Per instance, the delay from a `Through` input to a `Through`
    /// output, in nanoseconds.
    pub cell: Vec<f64>,
    /// Per instance, the delay from its clock to a `Start` output.
    pub launch: Vec<f64>,
    /// Per instance, how long before the clock an `End` input must settle:
    /// a flip-flop's setup, or an output buffer's own delay.
    pub capture: Vec<f64>,
    /// Per instance, the domain its paths start and end in.
    pub domain: Vec<PathDomain>,
    /// Per instance, how many periods a path ending at it may take: one,
    /// or what a multicycle constraint says. Empty is one for every
    /// instance.
    pub cycles: Vec<u32>,
    /// Per instance, whether paths starting at it are not timed (a false
    /// path from it), and whether paths ending at it are not. Empty is
    /// every one timed.
    pub untimed_from: Vec<bool>,
    /// See [`PlaceTiming::untimed_from`].
    pub untimed_to: Vec<bool>,
    /// Each domain's period, in nanoseconds.
    pub periods: Vec<f64>,
    /// A connection's delay: `wire.0 + wire.1 * tiles`, plus `wire.2 *
    /// tiles` on a signal of more than [`WIDE_FANOUT`] sinks, whose tree
    /// detours.
    pub wire: (f64, f64, f64),
    /// How many rounds of estimate and anneal follow the wirelength
    /// placement.
    pub rounds: u32,
    /// How much a fully critical signal's box costs over a slack one's.
    pub weight: f64,
    /// How sharply the weight falls off below fully critical.
    pub exponent: i32,
    /// Per netlist pin, for a `Through` input: which of its instance's
    /// `Through` outputs it reaches, bit `j` for the `j`th in the
    /// instance's pin order. Empty, or a pin past its end, reaches them
    /// all. A `LUT6_2` holds two functions, and an input only one of them
    /// reads is no path to the other's output: taken as one, the
    /// analysis finds paths that are not there.
    pub reaches: Vec<u8>,
    /// Per instance, whether the timing rounds leave it on the site the
    /// wirelength placement gave it. For cells whose connections have few
    /// ways to be made at all, which moving can leave with none: see
    /// `xray::place_timing`.
    pub frozen: Vec<bool>,
    /// Per netlist pin, a domain of its own in place of its instance's,
    /// or `None` for its instance's; empty for none anywhere. A block RAM
    /// whose ports are on two clocks: the Husky Plus's second ADC FIFO
    /// stage writes at 250 MHz and is read at 96, and with one domain an
    /// instance its write port was timed against the read clock's 10.4
    /// ns, whichever port's clock came first.
    pub pin_domain: Vec<Option<PathDomain>>,
    /// Single pins' delays in place of their instance's, for a model that
    /// knows them; empty for none anywhere.
    pub pin_delays: PinDelays,
    /// The delay of a connection the fabric makes inside a group of cells
    /// its dedicated wiring holds together ([`PlaceTiming::local`]), in
    /// place of [`PlaceTiming::wire`]'s line; `None` charges such a
    /// connection the line like any other.
    ///
    /// A carry chain's carry from one slice to the next, a lookup table's
    /// output into its lane's flip-flop or carry and a multiplexer's are
    /// wires of the slice or of the chain, not of the interconnect, and
    /// Vivado's timer puts nothing on them. Charged the line's 0.414 ns
    /// each, `qor/counter64.v`'s sixteen `CARRY4`s came to 10.42 ns in the
    /// placement's estimate where its routes were 4.07, and every
    /// criticality was against that.
    pub local_wire: Option<f64>,
    /// Per netlist pin, whether it is a sink of such a connection: filled by
    /// [`place`] from the groups it finds, and empty before; a pin past its
    /// end is not.
    pub local: Vec<bool>,
    /// Per site, when the global clock reaches a register on it, in
    /// nanoseconds after it reaches the earliest; `NaN` for a site the
    /// figures do not cover, and empty for a fabric with none. A register's
    /// clock arrives later in some clock regions than in others, and a path
    /// from a late one to an early one has that much less of its period.
    /// See [`PlaceTiming::skew`].
    pub clock: Vec<f32>,
    /// Per instance, its clock's arrival on the site it is placed on, from
    /// [`PlaceTiming::clock`], for an instance in a clock's domain: a path
    /// it starts launches that much later, and one it ends must settle that
    /// much later too. Empty, or past its end, is none: before placement,
    /// and with no figures.
    pub skew: Vec<f64>,
    /// Per site, when a register there launches as its sinks see it, in
    /// nanoseconds after its clock; `NaN` for a site that holds no
    /// register, and empty for no figures. [`PlaceTiming::launch`] is one
    /// figure for every register before the placement says where each is,
    /// where a 7-series slice's `<L>5FF` launches 0.08 ns later than its
    /// `<L>FF` as its sinks see it (`xray::bel_launch`). The timing rounds of
    /// [`place`] time each register by its site's
    /// ([`PlaceTiming::launch_from`]), and their anneal charges a weighted
    /// connection from a register what its site's figure is over the
    /// earliest's, in tiles of wire, as it charges the clock's arrival.
    pub bel_launch: Vec<f32>,
    /// Per site, its clock region, numbered as
    /// [`PlaceOptions::clock_regions`] numbers them (a region row's two
    /// halves `2 * row` and `2 * row + 1`), or [`NO_CLOCK_REGION`]; empty
    /// for none. With [`PlaceTiming::region_margin`], what a path between two
    /// regions is charged by.
    pub clock_region: Vec<u16>,
    /// What a path's capture is charged over its own when the path launched
    /// in another clock region than the one it ends in: in the other half of
    /// the same region row, and in another region row, in nanoseconds.
    ///
    /// Vivado's timer takes a path's launch on the clock's late delay and its
    /// capture on its early one, and gives back the difference only on the
    /// part of the two clock paths they share. Two registers of one region
    /// share the clock's way to it, and what is left on the capture is a few
    /// tens of picoseconds, which [`PlaceTiming::capture`] carries; two of
    /// different region rows share nothing past the global buffer, and the
    /// whole difference stays, about 0.07 ns more at grade 3. See
    /// `xray::timing::REGION_MARGIN`.
    pub region_margin: (f64, f64),
    /// Per instance, the clock region of its site from
    /// [`PlaceTiming::clock_region`], for an instance in a clock's domain:
    /// filled by [`PlaceTiming::skew_from`], and empty, or past its end, or
    /// [`NO_CLOCK_REGION`], for none.
    pub region: Vec<u16>,
    /// The pairs of domains whose clocks are related, so that a path from a
    /// register of one to a register of the other is timed, against the
    /// least time from a launching edge to the next capturing edge
    /// ([`setup_relation`]). Empty for none: every path between two domains
    /// is then untimed, as it was before 2026-12-10.
    ///
    /// Such a path is timed in its capture domain, as a path given several
    /// periods is: its arrival is scaled to that domain's period by the
    /// ratio of the period to its relation, so the domain's longest path,
    /// and the verdict read from it, includes the crossings into it.
    pub related: Vec<ClockRelation>,
    /// The pairs of related domains a constraint between clocks changed
    /// (`constraints::ClockException`): taken out of
    /// [`PlaceTiming::related`], so that their paths are untimed as any two
    /// unrelated domains' are, or left in it with another time than their
    /// edges give. Nothing reads it but the reports, which say of such a pair
    /// why it is not timed or what it is timed against; empty for none.
    pub excepted: Vec<ClockExcepted>,
    /// Per instance, the most a path that starts at it may take, in ns after
    /// its launching edge, in place of what its clocks give it: a maximum
    /// delay from it (`set_max_delay -from`). `NaN`, or past its end, or empty,
    /// is none.
    ///
    /// The paths from the instances given one figure are a path group of
    /// their own in every analysis here, timed against that figure whatever
    /// the edges at their two ends and whatever their endpoint is given: a
    /// maximum delay from a path's start stands over one to its end and over
    /// a multicycle path, as Vivado ranks them.
    ///
    /// It is a field of its own, and not an earlier
    /// [`PlaceTiming::launch`], because a launch is rewritten once the
    /// placement says which site a register is on
    /// ([`PlaceTiming::launch_from`], `xray::place_timing_on_sites`): until
    /// 2026-12-12 a maximum delay was a launch moved by its difference from
    /// the period, which the placement's first round read and nothing after
    /// it did, so the route, its report and the verdict held those paths to
    /// the period and said nothing.
    pub max_from: Vec<f64>,
    /// Per instance, the most a path that ends at it may take, as
    /// [`PlaceTiming::max_from`] is for one that starts at it
    /// (`set_max_delay -to`): in place of its period, its cycles and, across
    /// from a related domain, the relation.
    pub max_to: Vec<f64>,
    /// Per domain, the domain of the other edge of the same clock, when the
    /// design has registers on both: a clock's falling edge is a domain of
    /// its own, related to the rising one ([`PlaceTiming::related`]) by the
    /// time from one edge to the other. Empty, or past its end, is none.
    ///
    /// What it changes here is which pads a crossing between the two takes:
    /// a pad timed against one edge of a clock (an input delay) starts paths
    /// to the registers on the other, where between two clocks of one clock
    /// manager only registers do.
    pub other_edge: Vec<Option<usize>>,
    /// Per instance, for a pad an output delay holds
    /// (`constraints::OutputDelay`), that delay in ns: how long before its
    /// clock's edge at the device outside the pad must be settled. `NaN`, or
    /// past its end, or empty, is none.
    ///
    /// The pad's [`PlaceTiming::capture`] carries the delay already, with the
    /// output buffer and the clock's own way in from its pad, so no analysis
    /// reads this to time anything. It says which pads are held: to the
    /// placement, which keeps the registers that drive them near
    /// (`confine_to_input_budget`), and to the reports, which name them and
    /// take the figure apart.
    pub output_delay: Vec<f64>,
    /// The exceptions that name both ends of their paths
    /// (`set_false_path -from a -to b` and the others), and the classes
    /// they put the instances that start paths in: see [`Betweens`].
    pub between: Betweens,
}

/// What the paths from one set of instances to another are given, in place
/// of what their clocks give them: one exception naming both ends. See
/// [`Betweens`].
#[derive(Clone, Debug, PartialEq)]
pub struct Between {
    /// Per instance, whether a path that starts at it is one of these.
    pub from: Vec<bool>,
    /// Per instance, whether a path that ends at it is one of these; empty
    /// for every endpoint (a multicycle path by its start alone).
    pub to: Vec<bool>,
    /// What those paths are given.
    pub kind: BetweenKind,
}

/// What a [`Between`] gives its paths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BetweenKind {
    /// Not timed: a false path.
    False,
    /// This many periods of the capturing clock: a multicycle path, which
    /// across from another edge or a related clock is the relation and one
    /// period fewer than this more.
    Multicycle(u32),
    /// This long after the launching edge, ns: a maximum delay.
    MaxDelay(f64),
}

/// The exceptions of a [`PlaceTiming`] that name both ends of their paths.
///
/// The analysis here is by blocks: one forward pass gives every pin its
/// latest arrival over all the paths of a group, so it cannot say of an
/// arrival at an endpoint which start it came from. What it can do is make
/// the paths from a set of starts a group of their own, as it does for a
/// maximum delay from cells ([`PlaceTiming::max_from`]). So the instances
/// are put in classes by which exceptions' starts they are among; the paths
/// from each class are a path group of every analysis, and within one group
/// every path to a given endpoint is under the same exceptions, which is
/// then a property of the endpoint: not timed, or its periods, or its
/// delay. The instances in no exception's starts are class 0, and their
/// groups are the ones a design with no such exception has.
///
/// The cost is a forward and a backward pass more for each class in each
/// domain, so a file with a hundred such lines of different starts times a
/// hundred groups more.
///
/// Of several exceptions on one path a false path stands over a maximum
/// delay, and a maximum delay over a multicycle path, as Vivado ranks them;
/// of two maximum delays the shorter stands and of two multicycle paths the
/// longer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Betweens {
    exceptions: Vec<Between>,
    /// Per instance, its class: 0 for none, or one more than an index into
    /// `classes`. Empty for no exceptions.
    class: Vec<u32>,
    /// Per class, the exceptions whose starts its instances are among.
    classes: Vec<Vec<usize>>,
}

/// What a path of one class is given at one endpoint: see
/// [`Betweens::given`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Given {
    /// Not timed.
    cut: bool,
    /// A maximum delay, ns.
    max: Option<f64>,
    /// A multicycle path's periods.
    cycles: Option<u32>,
}

impl Betweens {
    /// `exceptions` over a netlist of `instances` instances, each instance
    /// classed by which of them it starts paths of.
    #[must_use]
    pub fn new(instances: usize, exceptions: Vec<Between>) -> Self {
        if exceptions.is_empty() {
            return Self::default();
        }
        let mut class = vec![0u32; instances];
        let mut classes: Vec<Vec<usize>> = Vec::new();
        let mut known: BTreeMap<Vec<usize>, u32> = BTreeMap::new();
        for (instance, slot) in class.iter_mut().enumerate() {
            let among: Vec<usize> = (0..exceptions.len())
                .filter(|e| exceptions[*e].from.get(instance).copied().unwrap_or(false))
                .collect();
            if among.is_empty() {
                continue;
            }
            *slot = *known.entry(among.clone()).or_insert_with(|| {
                classes.push(among);
                u32::try_from(classes.len()).unwrap_or(u32::MAX)
            });
        }
        Self {
            exceptions,
            class,
            classes,
        }
    }

    /// Whether there is no such exception.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.exceptions.is_empty()
    }

    /// The exceptions.
    #[must_use]
    pub fn exceptions(&self) -> &[Between] {
        &self.exceptions
    }

    /// The class of `instance`: 0 for one that starts no exception's paths.
    fn class_of(&self, instance: usize) -> u32 {
        self.class.get(instance).copied().unwrap_or(0)
    }

    /// How many classes there are, class 0 not counted.
    fn classes(&self) -> u32 {
        u32::try_from(self.classes.len()).unwrap_or(u32::MAX)
    }

    /// What a path from an instance of `class` is given at the endpoint
    /// `instance`.
    fn given(&self, class: u32, instance: usize) -> Given {
        let mut given = Given::default();
        let Some(among) = class
            .checked_sub(1)
            .and_then(|c| self.classes.get(c as usize))
        else {
            return given;
        };
        for e in among {
            let exception = &self.exceptions[*e];
            if !exception.to.is_empty() && !exception.to.get(instance).copied().unwrap_or(false) {
                continue;
            }
            match exception.kind {
                BetweenKind::False => given.cut = true,
                BetweenKind::MaxDelay(ns) => {
                    given.max = Some(given.max.map_or(ns, |m| m.min(ns)));
                }
                BetweenKind::Multicycle(n) => {
                    given.cycles = Some(given.cycles.map_or(n, |c| c.max(n)));
                }
            }
        }
        given
    }

    /// What a path from `from` to the endpoint `to` is given by these
    /// exceptions: whether it is not timed, and otherwise its maximum delay
    /// and its periods, each `None` for what its clocks give it.
    #[must_use]
    pub fn of_path(&self, from: usize, to: usize) -> (bool, Option<f64>, Option<u32>) {
        let given = self.given(self.class_of(from), to);
        (given.cut, given.max, given.cycles)
    }
}

/// Two related domains whose relation a constraint changed: see
/// [`PlaceTiming::excepted`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockExcepted {
    /// The domain that launches.
    pub launch: usize,
    /// The domain that captures.
    pub capture: usize,
    /// What the constraint gives a path from one to the other, ns, which is
    /// what [`PlaceTiming::related`] now holds for the pair; `None` when the
    /// constraint leaves the paths untimed, and the pair is in
    /// [`PlaceTiming::related`] no more.
    pub setup: Option<f64>,
}

/// Two domains of [`PlaceTiming::periods`] whose clocks are related, in one
/// direction: see [`PlaceTiming::related`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockRelation {
    /// The domain that launches.
    pub launch: usize,
    /// The domain that captures.
    pub capture: usize,
    /// The least time from an active edge of the launching clock to the next
    /// active edge of the capturing one, ns: what a path from one to the
    /// other has, as [`setup_relation`] works it out.
    pub setup: f64,
}

/// The setup relation between two clocks: the least time, in ns, from an
/// active edge of the launching clock to the next active edge of the
/// capturing clock strictly after it, over every launching edge of their
/// common period. Each clock is `(period, phase)`, the phase being when its
/// first active edge comes, in ns, against an edge the two share at time
/// zero.
///
/// `None` when the two periods have no common period of at most
/// [`RELATION_EDGES`] edges of either (to a part in a million), or a period
/// is not a positive number: two clocks with no common period have no
/// worst case to time against, and a path between them is left untimed.
///
/// One clock against itself is its period. 12 ns against 6 ns, edge
/// aligned, is 6 ns both ways; 10 ns against 4 ns is 2 ns both ways (the
/// launch at 10 is captured at 12, and the launch at 8 at 10); a clock
/// against its own inversion is half its period.
#[must_use]
pub fn setup_relation(launch: (f64, f64), capture: (f64, f64)) -> Option<f64> {
    let (ta, pa) = launch;
    let (tb, pb) = capture;
    if !(ta.is_finite() && tb.is_finite() && pa.is_finite() && pb.is_finite())
        || ta <= 0.0
        || tb <= 0.0
    {
        return None;
    }
    // The fewest launching edges after which both clocks are where they
    // started: `q × ta = p × tb`.
    let q = (1..=RELATION_EDGES).find(|q| {
        let p = (f64::from(*q) * ta / tb).round();
        p >= 1.0
            && p <= f64::from(RELATION_EDGES)
            && (f64::from(*q) * ta - p * tb).abs() <= 1e-6 * ta.max(tb)
    })?;
    let eps = 1e-9 * ta.max(tb);
    let pb = pb.rem_euclid(tb);
    let mut least = f64::INFINITY;
    for k in 0..q {
        let at = pa.rem_euclid(ta) + f64::from(k) * ta;
        // The first capturing edge strictly after `at`.
        let m = ((at - pb) / tb + eps / tb).floor() + 1.0;
        let mut edge = pb + m * tb;
        if edge <= at + eps {
            edge += tb;
        }
        least = least.min(edge - at);
    }
    least.is_finite().then_some(least)
}

/// The most edges of either clock [`setup_relation`] looks over for their
/// common period.
pub const RELATION_EDGES: u32 = 1000;

/// What [`PlaceTiming::pin_delays`] holds: delays of single pins in place of
/// their instance's [`PlaceTiming::launch`], [`PlaceTiming::capture`] and
/// [`PlaceTiming::cell`]. Each list is by netlist pin, and empty, or a pin
/// past its end or `None`, takes the instance's.
///
/// A flip-flop's clock enable and reset have setups of their own, longer than
/// its data input's, and a carry chain's carry in reaches its carry out in a
/// fifth of the time a select input reaches it: one figure an instance is wrong
/// for most of its pins.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PinDelays {
    /// A `Start` output's own launch; or a `Through` output's, a register
    /// behind it that starts paths there too, its arrival the later of that
    /// and its inputs' (a `DSP48E1` in a chain of sums without its own `P`
    /// register, whose `M` register launches at its `PCOUT`).
    pub launch: Vec<Option<f64>>,
    /// An `End` input's own capture; or a `Through` input's, which then ends
    /// paths as well as passing them on ([`PlaceTiming::ends_at`]): a
    /// distributed RAM's write address, which in a `SLICEM` is the write
    /// table's own read address too.
    pub capture: Vec<Option<f64>>,
    /// A `Through` input's delay to each of its instance's `Through`
    /// outputs, the `j`th for the `j`th in the instance's pin order.
    pub through: Vec<Option<[f64; 8]>>,
    /// Whether the analysis orders each `Through` output on its own rather
    /// than each instance: an output waits only for the inputs that reach it
    /// ([`PlaceTiming::reaches`]).
    ///
    /// A `LUT6_2` is two functions in one instance, and one's output can read
    /// the other's through a third table: `A.o5` to `B`, and `B` back to
    /// `A.i0`, which only `A.o6` reads. By instance that is a loop, and the
    /// analysis cut it where it met it, which cut the path. On `qor/crc32.v`
    /// a path Vivado times at 6.31 ns came out at 4.09, because `$lut332`
    /// was timed before the table that drives it; every connection on the
    /// path was within 5 % of Vivado's.
    pub per_output: bool,
}

/// One step of the analysis's order: an instance, and which of its `Through`
/// outputs, or all of them ([`PinDelays::per_output`]).
type Step = (usize, Option<usize>);

impl PlaceTiming {
    /// When `pin`, a `Start` output of `instance`, launches.
    #[must_use]
    pub fn launch_at(&self, instance: usize, pin: usize) -> f64 {
        self.pin_delays
            .launch
            .get(pin)
            .copied()
            .flatten()
            .unwrap_or(self.launch[instance])
            + self.skew.get(instance).copied().unwrap_or(0.0)
    }

    /// Whether `pin`, an input, ends paths: an `End` one, or a `Through` one
    /// with a capture of its own ([`PinDelays::capture`]).
    ///
    /// A distributed RAM's write address is both. Every shape but one reads
    /// at it as well (`SPO`, a `RAM32M`'s `DOD`), since in a `SLICEM` the
    /// write address is the `D` table's own inputs, and a pin was one or the
    /// other: taken as the read address it was, no path ended at it, and
    /// Vivado's timer put the worst path of 19 of the corpus's 420 clocks and
    /// seeds there, 0.80 ns past the model's latest on one.
    #[must_use]
    pub fn ends_at(&self, pin: usize) -> bool {
        match self.pins.get(pin) {
            Some(PinTiming::End) => true,
            Some(PinTiming::Through) => matches!(self.pin_delays.capture.get(pin), Some(Some(_))),
            _ => false,
        }
    }

    /// How long before the clock `pin`, an input of `instance` that ends
    /// paths ([`PlaceTiming::ends_at`]), must settle.
    #[must_use]
    pub fn capture_at(&self, instance: usize, pin: usize) -> f64 {
        self.pin_delays
            .capture
            .get(pin)
            .copied()
            .flatten()
            .unwrap_or(self.capture[instance])
            - self.skew.get(instance).copied().unwrap_or(0.0)
    }

    /// [`PlaceTiming::skew`] for `placement`: each instance in a clock's
    /// domain takes [`PlaceTiming::clock`] of its site, every other none.
    /// Left empty when there are no figures.
    pub fn skew_from(&mut self, placement: &Placement) {
        self.skew.clear();
        self.region.clear();
        if !self.clock_region.is_empty() {
            self.region = (0..self.domain.len())
                .map(|instance| {
                    if !matches!(self.domain[instance], PathDomain::Clock(_)) {
                        return NO_CLOCK_REGION;
                    }
                    placement
                        .site_of(instance)
                        .and_then(|site| self.clock_region.get(site).copied())
                        .unwrap_or(NO_CLOCK_REGION)
                })
                .collect();
        }
        if self.clock.is_empty() {
            return;
        }
        self.skew = (0..self.domain.len())
            .map(|instance| {
                if !matches!(self.domain[instance], PathDomain::Clock(_)) {
                    return 0.0;
                }
                placement
                    .site_of(instance)
                    .and_then(|site| self.clock.get(site).copied())
                    .filter(|t| t.is_finite())
                    .map_or(0.0, f64::from)
            })
            .collect();
    }

    /// The clock region `instance` is timed in, from [`PlaceTiming::region`].
    fn region_of(&self, instance: usize) -> Option<u16> {
        self.region
            .get(instance)
            .copied()
            .filter(|r| *r != NO_CLOCK_REGION)
    }

    /// What a path launched at `instance` is charged at a capture in clock
    /// region `view` over one launched in that region: see
    /// [`PlaceTiming::region_margin`]. Nothing for no view, or a launch in
    /// no region.
    fn launch_offset(&self, instance: usize, view: Option<u16>) -> f64 {
        match (view, self.region_of(instance)) {
            (Some(capture), Some(launch)) if capture != launch => {
                if capture / 2 == launch / 2 {
                    self.region_margin.0
                } else {
                    self.region_margin.1
                }
            }
            _ => 0.0,
        }
    }

    /// The clock regions the instances `ends` accepts are timed in, each
    /// once, a region-less one as `None`: the views an analysis takes, each
    /// endpoint's arrival the one of its own region's view
    /// ([`PlaceTiming::launch_offset`]). One view, `None`, when no path is
    /// charged for its regions.
    fn views(&self, instances: usize, ends: &dyn Fn(usize) -> bool) -> Vec<Option<u16>> {
        if self.region.is_empty() || self.region_margin == (0.0, 0.0) {
            return vec![None];
        }
        let mut views: Vec<Option<u16>> = Vec::new();
        for instance in (0..instances).filter(|i| ends(*i)) {
            let view = self.region_of(instance);
            if !views.contains(&view) {
                views.push(view);
            }
        }
        if views.is_empty() {
            views.push(None);
        }
        views
    }

    /// Which of `views` an endpoint at `instance` takes its arrival from.
    fn view_index(&self, views: &[Option<u16>], instance: usize) -> usize {
        if views.len() == 1 {
            return 0;
        }
        let view = self.region_of(instance);
        views.iter().position(|v| *v == view).unwrap_or(0)
    }

    /// [`PinDelays::launch`] of every `Start` output of an instance on a site
    /// [`PlaceTiming::bel_launch`] has a figure for: that figure. Nothing
    /// when it is empty, so a model without one is timed as before.
    pub fn launch_from(&mut self, netlist: &Netlist, placement: &Placement) {
        if self.bel_launch.is_empty() {
            return;
        }
        for (instance, inst) in netlist.instances.iter().enumerate() {
            let Some(launch) = placement
                .site_of(instance)
                .and_then(|site| self.bel_launch.get(site).copied())
                .filter(|t| t.is_finite())
            else {
                continue;
            };
            for pin in &inst.pins {
                if !matches!(self.pins.get(*pin), Some(PinTiming::Start)) {
                    continue;
                }
                if self.pin_delays.launch.len() < netlist.pins.len() {
                    self.pin_delays.launch.resize(netlist.pins.len(), None);
                }
                self.pin_delays.launch[*pin] = Some(f64::from(launch));
            }
        }
    }

    /// The delay from `pin`, a `Through` input of `instance`, to its `j`th
    /// `Through` output.
    #[must_use]
    pub fn through_at(&self, instance: usize, pin: usize, j: usize) -> f64 {
        self.pin_delays
            .through
            .get(pin)
            .copied()
            .flatten()
            .and_then(|arcs| arcs.get(j).copied())
            .unwrap_or(self.cell[instance])
    }

    /// The maximum delay a path from `instance` is given
    /// ([`PlaceTiming::max_from`]).
    fn max_from_of(&self, instance: usize) -> Option<f64> {
        self.max_from
            .get(instance)
            .copied()
            .filter(|m| m.is_finite())
    }

    /// The maximum delay a path to `instance` is given
    /// ([`PlaceTiming::max_to`]).
    fn max_to_of(&self, instance: usize) -> Option<f64> {
        self.max_to.get(instance).copied().filter(|m| m.is_finite())
    }

    /// Every figure of [`PlaceTiming::max_from`], each once, ascending.
    fn max_from_values(&self) -> Vec<f64> {
        let mut values: Vec<f64> = self
            .max_from
            .iter()
            .copied()
            .filter(|m| m.is_finite())
            .collect();
        values.sort_by(f64::total_cmp);
        values.dedup();
        values
    }

    /// The output delay `instance`, a pad, is held to
    /// ([`PlaceTiming::output_delay`]), if it is held to one.
    #[must_use]
    pub fn output_delay_of(&self, instance: usize) -> Option<f64> {
        self.output_delay
            .get(instance)
            .copied()
            .filter(|d| d.is_finite())
    }

    /// Whether `a` and `b` are the two edges of one clock
    /// ([`PlaceTiming::other_edge`]).
    #[must_use]
    pub fn edges_of_one_clock(&self, a: usize, b: usize) -> bool {
        a != b && self.other_edge.get(a).copied().flatten() == Some(b)
    }

    /// The domain `pin` of `instance` launches or captures in.
    fn domain_of_pin(&self, instance: usize, pin: usize) -> Option<PathDomain> {
        self.pin_domain
            .get(pin)
            .copied()
            .flatten()
            .or_else(|| self.domain.get(instance).copied())
    }

    /// Whether `pin` of `instance` launches or captures in `domain`.
    fn pin_in(&self, instance: usize, pin: usize, domain: usize) -> bool {
        match self.domain_of_pin(instance, pin) {
            Some(PathDomain::Clock(d)) => d == domain,
            Some(PathDomain::Every) => true,
            _ => false,
        }
    }

    /// Whether any pin of `instance` launches or captures in `domain`.
    fn touches(&self, netlist: &Netlist, instance: usize, domain: usize) -> bool {
        if self.pin_domain.is_empty() {
            return match self.domain.get(instance) {
                Some(PathDomain::Clock(d)) => *d == domain,
                Some(PathDomain::Every) => true,
                _ => false,
            };
        }
        netlist.instances[instance]
            .pins
            .iter()
            .any(|p| self.pin_in(instance, *p, domain))
    }
}

/// The fanout above which [`PlaceTiming::wire`]'s third term applies.
pub const WIDE_FANOUT: usize = 4;

/// The move window a timing round starts with, in tiles.
const TIMING_WINDOW: u32 = 8;

/// The acceptance a timing round's start temperature aims for: cool, so
/// that a round refines the placement rather than redoing it.
const TIMING_ACCEPTANCE: f64 = 0.2;

/// The instances with `Through` outputs, each after every instance one of
/// its `Through` inputs is driven through; an instance on a loop comes
/// after the instances it can, and the loop is cut there.
fn timing_order(netlist: &Netlist, timing: &PlaceTiming) -> Vec<Step> {
    if timing.pin_delays.per_output {
        output_order(netlist, timing)
    } else {
        instance_order(netlist, timing)
            .into_iter()
            .map(|i| (i, None))
            .collect()
    }
}

/// The order by instance: see [`timing_order`].
fn instance_order(netlist: &Netlist, timing: &PlaceTiming) -> Vec<usize> {
    let through = |pin: usize| timing.pins.get(pin) == Some(&PinTiming::Through);
    let n = netlist.instances.len();
    let mut is_comb = vec![false; n];
    for (i, inst) in netlist.instances.iter().enumerate() {
        is_comb[i] = inst
            .pins
            .iter()
            .any(|p| netlist.pins[*p].output && through(*p));
    }
    // Kahn's algorithm over "a Through input driven by a Through output".
    let mut waiting = vec![0usize; n];
    let mut readers: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, inst) in netlist.instances.iter().enumerate() {
        if !is_comb[i] {
            continue;
        }
        for pin in &inst.pins {
            let p = &netlist.pins[*pin];
            if p.output || !through(*pin) {
                continue;
            }
            let Some(driver) = p.signal.and_then(|s| netlist.signals[s].driver) else {
                continue;
            };
            let d = netlist.pins[driver].instance;
            if is_comb[d] && through(driver) && d != i {
                waiting[i] += 1;
                readers[d].push(i);
            }
        }
    }
    let mut order: Vec<usize> = (0..n).filter(|i| is_comb[*i] && waiting[*i] == 0).collect();
    let mut done = vec![false; n];
    let mut next = 0;
    loop {
        while next < order.len() {
            let i = order[next];
            next += 1;
            done[i] = true;
            for r in &readers[i] {
                // A loop cut below already left this one waiting for none, and
                // it wraps past zero rather than coming due a second time.
                waiting[*r] = waiting[*r].wrapping_sub(1);
                if waiting[*r] == 0 {
                    order.push(*r);
                }
            }
        }
        // A loop: take the first instance still waiting, as if its loop
        // inputs were not there.
        let Some(stuck) = (0..n).find(|i| is_comb[*i] && !done[*i] && waiting[*i] > 0) else {
            break;
        };
        waiting[stuck] = 0;
        order.push(stuck);
    }
    order
}

/// The order by `Through` output, each waiting for the outputs that drive the
/// inputs reaching it: see [`PinDelays::per_output`]. A loop is cut as
/// [`instance_order`] cuts one, at the first output still waiting.
fn output_order(netlist: &Netlist, timing: &PlaceTiming) -> Vec<Step> {
    let through = |pin: usize| timing.pins.get(pin) == Some(&PinTiming::Through);
    // Each `Through` output's step, and each step's place in `steps`.
    let mut steps: Vec<Step> = Vec::new();
    let mut step_of = vec![usize::MAX; netlist.pins.len()];
    for (i, inst) in netlist.instances.iter().enumerate() {
        let outputs = inst
            .pins
            .iter()
            .copied()
            .filter(|p| netlist.pins[*p].output && through(*p));
        for (j, out) in outputs.enumerate() {
            step_of[out] = steps.len();
            steps.push((i, Some(j)));
        }
    }
    let mut waiting = vec![0usize; steps.len()];
    let mut readers: Vec<Vec<usize>> = vec![Vec::new(); steps.len()];
    for (step, &(i, j)) in steps.iter().enumerate() {
        let j = j.unwrap_or(0);
        for pin in &netlist.instances[i].pins {
            let p = &netlist.pins[*pin];
            if p.output || !through(*pin) || !reaches_output(timing, *pin, j) {
                continue;
            }
            let Some(driver) = p.signal.and_then(|s| netlist.signals[s].driver) else {
                continue;
            };
            let from = step_of[driver];
            if from != usize::MAX && from != step {
                waiting[step] += 1;
                readers[from].push(step);
            }
        }
    }
    let mut order: Vec<usize> = (0..steps.len()).filter(|s| waiting[*s] == 0).collect();
    let mut done = vec![false; steps.len()];
    let mut next = 0;
    loop {
        while next < order.len() {
            let s = order[next];
            next += 1;
            done[s] = true;
            for r in &readers[s] {
                waiting[*r] = waiting[*r].wrapping_sub(1);
                if waiting[*r] == 0 {
                    order.push(*r);
                }
            }
        }
        let Some(stuck) = (0..steps.len()).find(|s| !done[*s] && waiting[*s] > 0) else {
            break;
        };
        waiting[stuck] = 0;
        order.push(stuck);
    }
    order.into_iter().map(|s| steps[s]).collect()
}

/// Per signal, the criticality of its most critical connection over every
/// domain; and the round's longest path per domain. Each connection is
/// estimated from the distance between its ends ([`PlaceTiming::wire`]);
/// [`analyse_paths`] does the rest.
fn estimate_timing(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    timing: &PlaceTiming,
    order: &[Step],
) -> (Criticality, TimingRound) {
    estimate_timing_by(netlist, graph, placement, timing, order, None)
}

/// [`estimate_timing`], each connection by `curve` when one is given
/// ([`PlaceOptions::wire_curve`]).
fn estimate_timing_by(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    timing: &PlaceTiming,
    order: &[Step],
    curve: Option<&WireCurve>,
) -> (Criticality, TimingRound) {
    let wire = match curve {
        Some(curve) => curved_wire(netlist, graph, placement, timing, curve),
        None => estimated_wire(netlist, graph, placement, timing),
    };
    analyse_paths(netlist, timing, order, &wire)
}

/// [`estimated_wire`], each connection between two tiles by `curve` in place
/// of [`PlaceTiming::wire`]'s line: what the timing rounds estimate with under
/// [`PlaceOptions::wire_curve`].
#[must_use]
pub fn curved_wire(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    timing: &PlaceTiming,
    curve: &WireCurve,
) -> Vec<f64> {
    wire_by(netlist, graph, placement, timing, |tiles, wide| {
        curve.delay(tiles, wide)
    })
}

/// Each sink pin's estimated connection delay from its driver, in
/// nanoseconds, from where the two ends are placed: [`PlaceTiming::wire`]'s
/// line in their tile distance, which is what a timing-driven placement
/// weighs and what a router may start from before it has routed anything.
#[must_use]
pub fn estimated_wire(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    timing: &PlaceTiming,
) -> Vec<f64> {
    let (a, b, c) = timing.wire;
    wire_by(netlist, graph, placement, timing, |tiles, wide| {
        let tiles = f64::from(tiles);
        a + b * tiles + if wide { c * tiles } else { 0.0 }
    })
}

/// Each sink pin's connection delay from its driver, `delay` of the tiles
/// between them and whether the signal is wide, or [`PlaceTiming::local_wire`]
/// for a connection a dedicated group makes.
fn wire_by(
    netlist: &Netlist,
    graph: &RoutingGraph,
    placement: &Placement,
    timing: &PlaceTiming,
    delay: impl Fn(u32, bool) -> f64,
) -> Vec<f64> {
    let tile = |instance: usize| placement.site_of(instance).map(|s| graph.sites[s].tile);
    // Each input pin's connection delay, from its driver.
    let mut wire = vec![0.0f64; netlist.pins.len()];
    for signal in &netlist.signals {
        let Some(driver) = signal.driver else {
            continue;
        };
        let Some(from) = tile(netlist.pins[driver].instance) else {
            continue;
        };
        let wide = signal.sinks.len() > WIDE_FANOUT;
        for sink in &signal.sinks {
            let Some(to) = tile(netlist.pins[*sink].instance) else {
                continue;
            };
            if let Some(local) = timing.local_wire
                && timing.local.get(*sink).copied().unwrap_or(false)
            {
                wire[*sink] = local;
                continue;
            }
            wire[*sink] = delay(from.0.abs_diff(to.0) + from.1.abs_diff(to.1), wide);
        }
    }
    wire
}

/// Each connection's criticality and each domain's longest path, routed:
/// the analysis a timing-driven placement makes, given what the router
/// made of each connection rather than an estimate from distance. `wire` is each sink pin's delay from
/// its driver, in nanoseconds, by netlist pin; a pin past its end, or a
/// connection nothing routed, takes none. Returns each pin's criticality,
/// zero for any pin that is not a sink on a timed path, and each
/// domain's longest path in picoseconds, in [`PlaceTiming::periods`]
/// order.
pub fn path_criticality(
    netlist: &Netlist,
    timing: &PlaceTiming,
    wire: &[f64],
) -> (Vec<f64>, Vec<u64>) {
    let order = timing_order(netlist, timing);
    let (critical, round) = analyse_paths(netlist, timing, &order, wire);
    (critical.pins, round.longest_ps)
}

/// [`path_criticality`], and each sink pin's least slack in nanoseconds
/// (infinity for a pin no path times): what the router's refinement
/// (`route::Timing::refine_rounds`) weighs one input of a lookup table
/// against another by, where a criticality is relative to its domain.
#[must_use]
pub fn path_slack(
    netlist: &Netlist,
    timing: &PlaceTiming,
    wire: &[f64],
) -> (Vec<f64>, Vec<f64>, Vec<u64>) {
    path_slack_against(netlist, timing, wire, false)
}

/// [`path_slack`], and with `against_longest` each connection's criticality
/// and slack against its path group's longest path whether or not the period
/// is met: what a timing-driven route weighs connections by
/// (`route::Timing::against_longest`).
///
/// Against the period, a design whose paths meet it in the model has no
/// connection near one: on `testdata/fpga/vivado/qor/` at the periods
/// `achieved.sh` asks for, `sad`'s latest `clk_usb` path was 1.75 ns of
/// 2.69 in the routed estimate, a criticality of 0.65 and 0.42 after the
/// router's exponent, and a connection on it took a detour of 600 ps that
/// Vivado's timer counts. The model's figure is not Vivado's, so a period
/// met in it is not a period met.
#[must_use]
pub fn path_slack_against(
    netlist: &Netlist,
    timing: &PlaceTiming,
    wire: &[f64],
    against_longest: bool,
) -> (Vec<f64>, Vec<f64>, Vec<u64>) {
    let order = timing_order(netlist, timing);
    let (critical, round) = analyse_paths_against(netlist, timing, &order, wire, against_longest);
    (critical.pins, critical.slack, round.longest_ps)
}

/// The path analysis behind [`estimate_timing`] and [`path_criticality`]:
/// arrival forwards from every launch, required time backwards from every
/// capture, per domain, and each connection's criticality from its slack
/// against the period or the longest path, whichever is longer. `wire` is
/// each sink pin's connection delay, in nanoseconds.
fn analyse_paths(
    netlist: &Netlist,
    timing: &PlaceTiming,
    order: &[Step],
    wire: &[f64],
) -> (Criticality, TimingRound) {
    analyse_paths_against(netlist, timing, order, wire, false)
}

/// [`analyse_paths`], each connection's criticality against its group's
/// longest path alone when `against_longest` is set: see
/// [`path_slack_against`].
fn analyse_paths_against(
    netlist: &Netlist,
    timing: &PlaceTiming,
    order: &[Step],
    wire: &[f64],
    against_longest: bool,
) -> (Criticality, TimingRound) {
    let pins = netlist.pins.len();
    let wires = wire;
    let wire = |pin: usize| wires.get(pin).copied().unwrap_or(0.0);
    let class = |pin: usize| timing.pins.get(pin).copied().unwrap_or(PinTiming::Ignored);
    let reaches = |pin: usize, j: usize| {
        timing
            .reaches
            .get(pin)
            .is_none_or(|mask| j >= 8 || mask & (1 << j) != 0)
    };
    let through_outputs = |inst: &Instance| {
        inst.pins
            .iter()
            .copied()
            .filter(|p| netlist.pins[*p].output && class(*p) == PinTiming::Through)
            .collect::<Vec<usize>>()
            .into_iter()
    };
    let driver = |pin: usize| {
        netlist.pins[pin]
            .signal
            .and_then(|s| netlist.signals[s].driver)
    };
    let mut critical = vec![0.0f64; netlist.signals.len()];
    let mut pin_critical = vec![0.0f64; pins];
    let mut pin_slack = vec![f64::INFINITY; pins];
    let mut longest_ps = Vec::with_capacity(timing.periods.len());
    for (domain, period) in timing.periods.iter().enumerate() {
        let here = |instance: usize| timing.touches(netlist, instance, domain);
        let flag = |flags: &[bool], instance: usize| flags.get(instance).copied().unwrap_or(false);
        let mut domain_longest = 0.0f64;
        // Each path group on its own: from a pad or a register, to a pad
        // or a register. A bus input with a few tenths of a nanosecond to
        // reach its register is critical against its own group's latest
        // path; against the whole domain's, a register path twice the
        // period long made it look half slack, and the router's exponent
        // made that nothing. And a path given several periods is weighed
        // against the latest of those, not of the paths given one: in a
        // domain whose single-period paths ran to 15 ns, a two-period path
        // was allowed 30, and the Husky Plus's slow-FIFO bank read was
        // placed and routed to 22.9 ns of its 20.8 as if it had nothing to
        // lose.
        let cycles_of =
            |index: usize| f64::from(timing.cycles.get(index).copied().unwrap_or(1).max(1));
        // And the paths into this domain from each domain whose clock is
        // related to its own (`PlaceTiming::related`), register to register,
        // each pair a group of its own.
        let groups: Vec<PathGroup> = [false, true]
            .into_iter()
            .flat_map(|multi| {
                [(false, false), (true, false), (false, true), (true, true)].map(
                    |(from_pad, to_pad)| PathGroup {
                        launch: domain,
                        from_pad: Some(from_pad),
                        to_pad: Some(to_pad),
                        multi: Some(multi),
                        setup: None,
                        pads: false,
                        max_from: None,
                        between: 0,
                    },
                )
            })
            .chain(crossings_into(timing, domain))
            .collect();
        // And the paths from the instances given a maximum delay, each
        // figure's a group of its own beside each of those
        // (`PlaceTiming::max_from`).
        for group in with_max_from(timing, groups) {
            let launch_domain = group.launch;
            // What an endpoint's path may take, in periods: its cycles, or
            // across, its relation and any further cycles of this domain's;
            // or what a maximum delay gives it.
            let periods_of =
                |index: usize| group.periods_of(timing, index, cycles_of(index), *period);
            let ends = |index: usize| {
                here(index)
                    && !flag(&timing.untimed_to, index)
                    && group.ends(netlist, timing, domain, index)
                    && group
                        .multi
                        .is_none_or(|multi| (periods_of(index) > 1.0) == multi)
            };
            if !(0..netlist.instances.len()).any(ends) {
                continue;
            }
            // Forwards: every output pin's arrival, once for each clock
            // region the group's endpoints are in when a path between two
            // regions is charged more than one inside one, each endpoint
            // reading its own region's (`PlaceTiming::views`).
            let views = timing.views(netlist.instances.len(), &ends);
            let arrivals: Vec<Vec<f64>> = views
                .iter()
                .map(|view| {
                    domain_arrival(
                        netlist,
                        timing,
                        order,
                        wires,
                        launch_domain,
                        &|instance| group.starts(netlist, timing, instance),
                        *view,
                    )
                })
                .collect();
            let input_arrival = |pin: usize, arrival: &[f64]| -> f64 {
                driver(pin).map_or(f64::NEG_INFINITY, |d| arrival[d] + wire(pin))
            };
            // The longest path, a path allowed several periods measured in
            // one: what it is late by, in the period's terms.
            let mut longest = 0.0f64;
            for (index, inst) in netlist.instances.iter().enumerate() {
                if !ends(index) {
                    continue;
                }
                let arrival = &arrivals[timing.view_index(&views, index)];
                for pin in &inst.pins {
                    if !netlist.pins[*pin].output
                        && timing.ends_at(*pin)
                        && timing.pin_in(index, *pin, domain)
                    {
                        let at = input_arrival(*pin, arrival) + timing.capture_at(index, *pin);
                        if at.is_finite() {
                            longest = longest.max(at / periods_of(index));
                        }
                    }
                }
            }
            // Backwards: every pin's required time, from the endpoints, against
            // the period or the longest path, whichever is longer. Against the
            // period alone every late connection is equally critical, and on
            // the Husky Plus thousands were: the 15 ns read path to the USB pins
            // was one of them, weighed as no worse than a path two ns late.
            // Against the longest, the latest path is 1 and the rest in
            // proportion, as VPR has it.
            //
            // Or against the longest alone, met or not, when asked: see
            // `path_slack_against`.
            let span = if against_longest && longest > 0.0 {
                longest
            } else {
                period.max(longest)
            };
            // What a slack is a part of: the span, or for a group whose
            // paths are allowed less than a period by what it is — from one
            // edge of a clock to the other, or from a maximum delay — that
            // part of it. Against the whole span a connection with half a
            // period to spare of the half it has read as half critical.
            let unit = if group.pads || group.max_from.is_some() || group.between != 0 {
                (0..netlist.instances.len())
                    .filter(|index| ends(*index))
                    .map(periods_of)
                    .fold(f64::INFINITY, f64::min)
            } else {
                1.0
            };
            let unit = if unit.is_finite() && unit > 0.0 {
                unit
            } else {
                1.0
            };
            // Each view's endpoints, against its own arrivals.
            for (view, arrival) in arrivals.iter().enumerate() {
                let mut required = vec![f64::INFINITY; pins];
                for (index, inst) in netlist.instances.iter().enumerate() {
                    if !ends(index) || timing.view_index(&views, index) != view {
                        continue;
                    }
                    for pin in &inst.pins {
                        if !netlist.pins[*pin].output
                            && timing.ends_at(*pin)
                            && timing.pin_in(index, *pin, domain)
                        {
                            required[*pin] =
                                periods_of(index) * span - timing.capture_at(index, *pin);
                        }
                    }
                }
                let output_required = |pin: usize, required: &[f64]| -> f64 {
                    let Some(signal) = netlist.pins[pin].signal else {
                        return f64::INFINITY;
                    };
                    netlist.signals[signal]
                        .sinks
                        .iter()
                        .map(|s| required[*s] - wire(*s))
                        .fold(f64::INFINITY, f64::min)
                };
                for &(index, only) in order.iter().rev() {
                    let inst = &netlist.instances[index];
                    let outputs: Vec<f64> = through_outputs(inst)
                        .map(|p| output_required(p, &required))
                        .collect();
                    for pin in &inst.pins {
                        if netlist.pins[*pin].output || class(*pin) != PinTiming::Through {
                            continue;
                        }
                        let earliest = outputs
                            .iter()
                            .enumerate()
                            .filter(|(j, _)| only.is_none_or(|k| k == *j) && reaches(*pin, *j))
                            .map(|(j, r)| *r - timing.through_at(index, *pin, j))
                            .fold(f64::INFINITY, f64::min);
                        if earliest < f64::INFINITY {
                            required[*pin] = required[*pin].min(earliest);
                        }
                    }
                }
                // Each connection's slack, and from it its criticality.
                for (index, signal) in netlist.signals.iter().enumerate() {
                    let Some(d) = signal.driver else { continue };
                    if arrival[d] == f64::NEG_INFINITY {
                        continue;
                    }
                    for sink in &signal.sinks {
                        if required[*sink] == f64::INFINITY {
                            continue;
                        }
                        let slack = required[*sink] - (arrival[d] + wire(*sink));
                        let c = (1.0 - slack / (unit * span)).clamp(0.0, 1.0);
                        critical[index] = critical[index].max(c);
                        pin_critical[*sink] = pin_critical[*sink].max(c);
                        pin_slack[*sink] = pin_slack[*sink].min(slack);
                    }
                }
            }
            domain_longest = domain_longest.max(longest);
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a path of a few microseconds at most, rounded to picoseconds"
        )]
        longest_ps.push((domain_longest * 1000.0).round().max(0.0) as u64);
    }
    let round = TimingRound {
        critical: critical.iter().filter(|c| **c > 0.5).count(),
        longest_ps,
        hpwl: 0,
    };
    (
        Criticality {
            pins: pin_critical,
            slack: pin_slack,
        },
        round,
    )
}

/// One path group of [`analyse_paths_against`]: the paths from the domain
/// `launch`, from pads or not, to pads or not (`None` for either), of one
/// period or of several (`None` for either), across from a related domain
/// with its relation, and from the instances given one maximum delay or from
/// those given none.
#[derive(Clone, Copy, Debug)]
struct PathGroup {
    launch: usize,
    from_pad: Option<bool>,
    to_pad: Option<bool>,
    multi: Option<bool>,
    setup: Option<f64>,
    /// Across, whether a pad of the launching domain starts its paths and
    /// one of the capturing domain ends them: between the two edges of one
    /// clock ([`PlaceTiming::other_edge`]). Between two other related
    /// domains a crossing is register to register, a pad's paths being timed
    /// in its own domain.
    pads: bool,
    /// The paths from the instances given this maximum delay
    /// ([`PlaceTiming::max_from`]), or from those given none.
    max_from: Option<f64>,
    /// The paths from the instances of this class of [`Betweens`]: those
    /// among the starts of the same exceptions naming both ends, or with 0
    /// those among none's.
    between: u32,
}

impl PathGroup {
    /// Whether a path of the group starts at `instance`, an instance of the
    /// launching domain.
    fn starts(&self, netlist: &Netlist, timing: &PlaceTiming, instance: usize) -> bool {
        let pad = netlist.instances[instance].kind == "io";
        let admitted = if self.setup.is_some() {
            !pad || (self.pads
                && timing.domain.get(instance) == Some(&PathDomain::Clock(self.launch)))
        } else {
            self.from_pad.is_none_or(|from_pad| pad == from_pad)
        };
        admitted
            && timing.max_from_of(instance) == self.max_from
            && timing.between.class_of(instance) == self.between
    }

    /// Whether a path of the group ends at `instance`, an instance of the
    /// domain `capture`, by what kind of instance it is.
    fn ends(
        &self,
        netlist: &Netlist,
        timing: &PlaceTiming,
        capture: usize,
        instance: usize,
    ) -> bool {
        let pad = netlist.instances[instance].kind == "io";
        let admitted = if self.setup.is_some() {
            !pad || (self.pads && timing.domain.get(instance) == Some(&PathDomain::Clock(capture)))
        } else {
            self.to_pad.is_none_or(|to_pad| pad == to_pad)
        };
        // A false path from the group's starts to this end takes it out.
        admitted && !timing.between.given(self.between, instance).cut
    }

    /// How many of its domain's periods (`period`) a path of the group may
    /// take to the endpoint `instance`, which a multicycle path gives
    /// `cycles`: the group's maximum delay, or the endpoint's
    /// ([`PlaceTiming::max_to`]), or [`group_periods`].
    fn periods_of(&self, timing: &PlaceTiming, instance: usize, cycles: f64, period: f64) -> f64 {
        let given = timing.between.given(self.between, instance);
        match self
            .max_from
            .or(given.max)
            .or_else(|| timing.max_to_of(instance))
        {
            Some(max) if period > 0.0 => max / period,
            _ => group_periods(self.setup, given.cycles.map_or(cycles, f64::from), period),
        }
    }
}

/// `groups`, and after them each once more for every other set of starts
/// whose paths are a group of their own: the instances given one maximum
/// delay ([`PlaceTiming::max_from`]) and those of one class of the
/// exceptions naming both ends ([`Betweens`]), each pair of the two that
/// some instance has. The group as it came is the paths from the instances
/// given no maximum delay and in no such class. Nothing is added when no
/// instance is given either.
fn with_max_from(timing: &PlaceTiming, groups: Vec<PathGroup>) -> Vec<PathGroup> {
    let mut starts: Vec<(u32, Option<f64>)> = Vec::new();
    if timing.between.is_empty() {
        starts.extend(timing.max_from_values().into_iter().map(|m| (0, Some(m))));
    } else {
        let instances = timing.max_from.len().max(timing.between.class.len());
        let mut seen: BTreeSet<(u32, Option<u64>)> = BTreeSet::new();
        for instance in 0..instances {
            let key = (
                timing.between.class_of(instance),
                timing.max_from_of(instance),
            );
            if key != (0, None) && seen.insert((key.0, key.1.map(f64::to_bits))) {
                starts.push(key);
            }
        }
        starts.sort_by(|a, b| {
            a.0.cmp(&b.0).then(match (a.1, b.1) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                (x, y) => x.is_some().cmp(&y.is_some()),
            })
        });
        debug_assert!(starts.iter().all(|s| s.0 <= timing.between.classes()));
    }
    if starts.is_empty() {
        return groups;
    }
    let mut out = groups.clone();
    for (between, max_from) in starts {
        for group in &groups {
            // One group for every endpoint, whatever their cycles.
            if group.multi == Some(true) {
                continue;
            }
            out.push(PathGroup {
                multi: None,
                max_from,
                between,
                ..*group
            });
        }
    }
    out
}

/// The groups of the paths into `domain` from each domain related to it:
/// register to register, as a pad's paths are timed in its own domain, and
/// between the two edges of one clock from and to the pads of those two
/// domains as well.
fn crossings_into(timing: &PlaceTiming, domain: usize) -> impl Iterator<Item = PathGroup> + '_ {
    timing
        .related
        .iter()
        .filter(move |r| r.capture == domain && r.launch != domain && r.setup > 0.0)
        .map(move |r| PathGroup {
            launch: r.launch,
            from_pad: Some(false),
            to_pad: Some(false),
            multi: None,
            setup: Some(r.setup),
            pads: timing.edges_of_one_clock(r.launch, domain),
            max_from: None,
            between: 0,
        })
}

/// How many of its domain's periods (`period`) a path may take: `cycles`
/// within the domain, and from a related one its relation `setup` and
/// `cycles - 1` periods more, as a multicycle moves the capturing edge.
fn group_periods(setup: Option<f64>, cycles: f64, period: f64) -> f64 {
    match setup {
        Some(setup) if period > 0.0 => (setup + (cycles - 1.0) * period) / period,
        _ => cycles,
    }
}

/// Every output pin's arrival in one domain, in nanoseconds, over the
/// paths from the instances `starts` accepts: each such `Start` output of
/// the domain at its launch time, and each `Through` output at
/// the latest of the inputs that reach it plus the cell's delay, in
/// `order`. An output no path of the domain reaches is negative infinity.
/// With a `view`, each launch carries what a capture in that clock region
/// is charged for it ([`PlaceTiming::launch_offset`]).
fn domain_arrival(
    netlist: &Netlist,
    timing: &PlaceTiming,
    order: &[Step],
    wire: &[f64],
    domain: usize,
    starts: &dyn Fn(usize) -> bool,
    view: Option<u16>,
) -> Vec<f64> {
    let wire = |pin: usize| wire.get(pin).copied().unwrap_or(0.0);
    let class = |pin: usize| timing.pins.get(pin).copied().unwrap_or(PinTiming::Ignored);
    let here = |instance: usize| timing.touches(netlist, instance, domain);
    let untimed_from =
        |instance: usize| timing.untimed_from.get(instance).copied().unwrap_or(false);
    let mut arrival = vec![f64::NEG_INFINITY; netlist.pins.len()];
    for (index, inst) in netlist.instances.iter().enumerate() {
        if !here(index) || untimed_from(index) || !starts(index) {
            continue;
        }
        for pin in &inst.pins {
            if !netlist.pins[*pin].output || !timing.pin_in(index, *pin, domain) {
                continue;
            }
            let own = matches!(timing.pin_delays.launch.get(*pin), Some(Some(_)));
            let at = || timing.launch_at(index, *pin) + timing.launch_offset(index, view);
            match class(*pin) {
                PinTiming::Start => arrival[*pin] = at(),
                PinTiming::Through if own => arrival[*pin] = at(),
                _ => {}
            }
        }
    }
    for &(index, only) in order {
        let inst = &netlist.instances[index];
        let outputs: Vec<usize> = inst
            .pins
            .iter()
            .copied()
            .filter(|p| netlist.pins[*p].output && class(*p) == PinTiming::Through)
            .collect();
        for (j, out) in outputs.into_iter().enumerate() {
            if only.is_some_and(|k| k != j) {
                continue;
            }
            let latest = inst
                .pins
                .iter()
                .copied()
                .filter(|p| !netlist.pins[*p].output && class(*p) == PinTiming::Through)
                .filter(|p| reaches_output(timing, *p, j))
                .map(|p| {
                    input_arrival(netlist, &arrival, &wire, p) + timing.through_at(index, p, j)
                })
                .fold(f64::NEG_INFINITY, f64::max);
            if latest > f64::NEG_INFINITY {
                arrival[out] = arrival[out].max(latest);
            }
        }
    }
    arrival
}

/// Whether `pin`, a `Through` input, reaches its instance's `j`th
/// `Through` output; see [`PlaceTiming::reaches`].
fn reaches_output(timing: &PlaceTiming, pin: usize, j: usize) -> bool {
    timing
        .reaches
        .get(pin)
        .is_none_or(|mask| j >= 8 || mask & (1 << j) != 0)
}

/// An input pin's arrival: its driver's, plus its connection.
fn input_arrival(
    netlist: &Netlist,
    arrival: &[f64],
    wire: &dyn Fn(usize) -> f64,
    pin: usize,
) -> f64 {
    netlist.pins[pin]
        .signal
        .and_then(|s| netlist.signals[s].driver)
        .map_or(f64::NEG_INFINITY, |d| arrival[d] + wire(pin))
}

/// One pin on a path [`worst_path`] traces.
#[derive(Clone, Debug, PartialEq)]
pub struct PathStep {
    /// The instance, as an index into [`Netlist::instances`].
    pub instance: usize,
    /// The pin, as an index into [`Netlist::pins`].
    pub pin: usize,
    /// When the signal arrives at the pin, in nanoseconds from the clock's
    /// edge; at an endpoint, with the capture time added.
    pub arrival: f64,
    /// For an input, its connection's delay in nanoseconds; zero for an
    /// output.
    pub wire: f64,
}

/// The latest path of one domain, from its launch to its capture, with
/// `wire` each sink pin's connection delay as [`path_criticality`] takes
/// it: the endpoint whose arrival plus capture time is latest, and back
/// from it, at each cell, the input whose arrival was latest among those
/// reaching the output on the path. Empty when the domain has no timed
/// path. A path allowed several periods is not scaled here: this is where
/// the time goes, not whether it is late.
pub fn worst_path(
    netlist: &Netlist,
    timing: &PlaceTiming,
    wire: &[f64],
    domain: usize,
) -> Vec<PathStep> {
    let order = timing_order(netlist, timing);
    let wire_of = |pin: usize| wire.get(pin).copied().unwrap_or(0.0);
    let here = |instance: usize| timing.touches(netlist, instance, domain);
    let ends =
        |index: usize| here(index) && !timing.untimed_to.get(index).copied().unwrap_or(false);
    let views = timing.views(netlist.instances.len(), &ends);
    let arrivals: Vec<Vec<f64>> = views
        .iter()
        .map(|view| domain_arrival(netlist, timing, &order, wire, domain, &|_| true, *view))
        .collect();
    let mut end: Option<(usize, f64, usize)> = None;
    for (index, inst) in netlist.instances.iter().enumerate() {
        if !ends(index) {
            continue;
        }
        let view = timing.view_index(&views, index);
        let arrival = &arrivals[view];
        for pin in &inst.pins {
            if netlist.pins[*pin].output
                || !timing.ends_at(*pin)
                || !timing.pin_in(index, *pin, domain)
            {
                continue;
            }
            let at =
                input_arrival(netlist, arrival, &wire_of, *pin) + timing.capture_at(index, *pin);
            if at.is_finite() && end.is_none_or(|(_, latest, _)| at > latest) {
                end = Some((*pin, at, view));
            }
        }
    }
    let Some((pin, at, view)) = end else {
        return Vec::new();
    };
    trace_back(netlist, timing, wire, &arrivals[view], views[view], pin, at)
}

/// The paths to every endpoint of `domain` later than it is allowed, the
/// latest first, at most `limit` of them, each as [`worst_path`] traces
/// one: back from the endpoint through the latest input at each cell. Each
/// with the time it is allowed, ns: its period times its cycles, or for a
/// path from a related domain ([`PlaceTiming::related`]) its relation, and
/// traced back through that domain's arrivals.
pub fn late_paths(
    netlist: &Netlist,
    timing: &PlaceTiming,
    wire: &[f64],
    domain: usize,
    limit: usize,
) -> Vec<(f64, Vec<PathStep>)> {
    let order = timing_order(netlist, timing);
    let here = |instance: usize| timing.touches(netlist, instance, domain);
    let ends =
        |index: usize| here(index) && !timing.untimed_to.get(index).copied().unwrap_or(false);
    let views = timing.views(netlist.instances.len(), &ends);
    let mut late: Vec<(PathGroup, EndpointCheck)> = grouped_checks(netlist, timing, wire)
        .into_iter()
        .filter(|(_, c)| c.capture == domain && c.at > c.required)
        .collect();
    late.sort_by(|(_, a), (_, b)| {
        (b.at - b.required)
            .total_cmp(&(a.at - a.required))
            .then(a.pin.cmp(&b.pin))
            .then(a.launch.cmp(&b.launch))
    });
    late.truncate(limit);
    // Each group's arrivals in each view, worked out once: a group is its
    // launching domain and the maximum delay its starts are given.
    let mut arrivals: BTreeMap<(usize, Option<u64>, u32), Vec<Vec<f64>>> = BTreeMap::new();
    late.into_iter()
        .map(|(group, check)| {
            let key = (
                check.launch,
                group.max_from.map(f64::to_bits),
                group.between,
            );
            let each = arrivals.entry(key).or_insert_with(|| {
                views
                    .iter()
                    .map(|view| {
                        domain_arrival(
                            netlist,
                            timing,
                            &order,
                            wire,
                            check.launch,
                            &|instance| group.starts(netlist, timing, instance),
                            *view,
                        )
                    })
                    .collect()
            });
            let view = timing.view_index(&views, netlist.pins[check.pin].instance);
            let path = trace_back(
                netlist,
                timing,
                wire,
                &each[view],
                views[view],
                check.pin,
                check.at,
            );
            (check.required, path)
        })
        .collect()
}

/// The path back from endpoint `pin`, which the signal reaches at `at`,
/// through the latest input of each cell; see [`worst_path`]. `arrival` is
/// [`domain_arrival`]'s in `view`, the endpoint's clock region.
fn trace_back(
    netlist: &Netlist,
    timing: &PlaceTiming,
    wire: &[f64],
    arrival: &[f64],
    view: Option<u16>,
    mut pin: usize,
    at: f64,
) -> Vec<PathStep> {
    let wire_of = |pin: usize| wire.get(pin).copied().unwrap_or(0.0);
    let class = |pin: usize| timing.pins.get(pin).copied().unwrap_or(PinTiming::Ignored);
    let mut steps = vec![PathStep {
        instance: netlist.pins[pin].instance,
        pin,
        arrival: at,
        wire: wire_of(pin),
    }];
    while let Some(driver) = netlist.pins[pin]
        .signal
        .and_then(|s| netlist.signals[s].driver)
    {
        let instance = netlist.pins[driver].instance;
        steps.push(PathStep {
            instance,
            pin: driver,
            arrival: arrival[driver],
            wire: 0.0,
        });
        if class(driver) != PinTiming::Through || steps.len() > netlist.pins.len() {
            break;
        }
        let outputs: Vec<usize> = netlist.instances[instance]
            .pins
            .iter()
            .copied()
            .filter(|p| netlist.pins[*p].output && class(*p) == PinTiming::Through)
            .collect();
        let j = outputs.iter().position(|p| *p == driver).unwrap_or(0);
        let through = |p: usize| {
            input_arrival(netlist, arrival, &wire_of, p) + timing.through_at(instance, p, j)
        };
        let Some(input) = netlist.instances[instance]
            .pins
            .iter()
            .copied()
            .filter(|p| !netlist.pins[*p].output && class(*p) == PinTiming::Through)
            .filter(|p| reaches_output(timing, *p, j))
            .max_by(|a, b| through(*a).total_cmp(&through(*b)))
        else {
            break;
        };
        // A `Through` output with its own launch starts the path when that
        // launch is its arrival.
        if matches!(timing.pin_delays.launch.get(driver), Some(Some(_)))
            && timing.launch_at(instance, driver) + timing.launch_offset(instance, view)
                >= through(input)
        {
            break;
        }
        steps.push(PathStep {
            instance,
            pin: input,
            arrival: input_arrival(netlist, arrival, &wire_of, input),
            wire: wire_of(input),
        });
        pin = input;
    }
    steps.reverse();
    steps
}

/// Every timed endpoint's arrival in each domain, given each
/// connection's delay as [`path_criticality`] takes it: `(the endpoint
/// pin, its domain, its arrival with its capture time, the period times
/// its cycles)`, an endpoint no path reaches left out. What a summary of
/// where a design is late is drawn from. An endpoint of a domain that a
/// related domain's registers reach ([`PlaceTiming::related`]) is there
/// once more for those paths, against their relation: see
/// [`endpoint_checks`].
pub fn endpoint_arrivals(
    netlist: &Netlist,
    timing: &PlaceTiming,
    wire: &[f64],
) -> Vec<(usize, usize, f64, f64)> {
    endpoint_checks(netlist, timing, wire)
        .into_iter()
        .map(|c| (c.pin, c.capture, c.at, c.required))
        .collect()
}

/// One endpoint's check: see [`endpoint_checks`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EndpointCheck {
    /// The endpoint pin, as an index into [`Netlist::pins`].
    pub pin: usize,
    /// The domain whose paths reach it: its own, or a related one's.
    pub launch: usize,
    /// Its own domain.
    pub capture: usize,
    /// The latest path's arrival, with the capture time, in ns after the
    /// launching edge.
    pub at: f64,
    /// When it has to be there, in ns after the launching edge: the period
    /// times its cycles, or across, the relation and any further cycles.
    pub required: f64,
}

/// [`endpoint_arrivals`] with the domain each check's paths are launched in:
/// every endpoint against its own domain's paths, and against each related
/// domain's ([`PlaceTiming::related`]) register-to-register paths as well,
/// in the order of the domains and then of the relations.
pub fn endpoint_checks(
    netlist: &Netlist,
    timing: &PlaceTiming,
    wire: &[f64],
) -> Vec<EndpointCheck> {
    grouped_checks(netlist, timing, wire)
        .into_iter()
        .map(|(_, check)| check)
        .collect()
}

/// [`endpoint_checks`], each with the group its paths are of: within a
/// domain every start and end, across a relation's, and of each again the
/// paths from the instances given each maximum delay
/// ([`PlaceTiming::max_from`]), a check for each group that reaches the
/// endpoint.
fn grouped_checks(
    netlist: &Netlist,
    timing: &PlaceTiming,
    wire: &[f64],
) -> Vec<(PathGroup, EndpointCheck)> {
    let order = timing_order(netlist, timing);
    let wire_of = |pin: usize| wire.get(pin).copied().unwrap_or(0.0);
    let cycles_of = |index: usize| f64::from(timing.cycles.get(index).copied().unwrap_or(1).max(1));
    let mut out = Vec::new();
    for (domain, period) in timing.periods.iter().enumerate() {
        let here = |instance: usize| timing.touches(netlist, instance, domain);
        let ends =
            |index: usize| here(index) && !timing.untimed_to.get(index).copied().unwrap_or(false);
        let views = timing.views(netlist.instances.len(), &ends);
        let own = PathGroup {
            launch: domain,
            from_pad: None,
            to_pad: None,
            multi: None,
            setup: None,
            pads: false,
            max_from: None,
            between: 0,
        };
        let groups: Vec<PathGroup> = std::iter::once(own)
            .chain(crossings_into(timing, domain))
            .collect();
        for group in with_max_from(timing, groups) {
            let arrivals: Vec<Vec<f64>> = views
                .iter()
                .map(|view| {
                    domain_arrival(
                        netlist,
                        timing,
                        &order,
                        wire,
                        group.launch,
                        &|instance| group.starts(netlist, timing, instance),
                        *view,
                    )
                })
                .collect();
            for (index, inst) in netlist.instances.iter().enumerate() {
                if !ends(index) || !group.ends(netlist, timing, domain, index) {
                    continue;
                }
                let arrival = &arrivals[timing.view_index(&views, index)];
                for pin in &inst.pins {
                    if netlist.pins[*pin].output
                        || !timing.ends_at(*pin)
                        || !timing.pin_in(index, *pin, domain)
                    {
                        continue;
                    }
                    let at = input_arrival(netlist, arrival, &wire_of, *pin)
                        + timing.capture_at(index, *pin);
                    if at.is_finite() {
                        let periods = group.periods_of(timing, index, cycles_of(index), *period);
                        out.push((
                            group,
                            EndpointCheck {
                                pin: *pin,
                                launch: group.launch,
                                capture: domain,
                                at,
                                required: periods * period,
                            },
                        ));
                    }
                }
            }
        }
    }
    out
}

/// The paths between two domains, for each ordered pair of domains that
/// has any: see [`clock_crossings`].
#[derive(Clone, Debug, PartialEq)]
pub struct ClockCrossing {
    /// The domain that launches.
    pub launch: usize,
    /// The domain that captures.
    pub capture: usize,
    /// For two related domains ([`PlaceTiming::related`]), the relation the
    /// paths are timed against, ns; `None` for two domains not known to be
    /// related, whose paths are not timed.
    pub setup: Option<f64>,
    /// How many endpoints of the capturing domain a register of the
    /// launching one reaches.
    pub endpoints: usize,
    /// The latest of those paths, with the capture time, ns after the
    /// launching edge.
    pub latest: f64,
    /// For related domains, the least slack of those paths, ns: the
    /// required time less the arrival, negative when one is late.
    pub slack: Option<f64>,
}

/// Every pair of domains with a path from a register of one to a register of
/// the other, timed or not: for a related pair, what [`endpoint_checks`]
/// times across; for any other, what the paths would take if they were
/// timed, which nothing asks of them. Sorted by the launching domain and
/// then the capturing one.
///
/// The paths of a pair not related are the launching domain's arrival with
/// no clock region charged ([`PlaceTiming::region_margin`]), since nothing is
/// required of them; a related pair's are what the verdict reads.
pub fn clock_crossings(
    netlist: &Netlist,
    timing: &PlaceTiming,
    wire: &[f64],
) -> Vec<ClockCrossing> {
    let order = timing_order(netlist, timing);
    let wire_of = |pin: usize| wire.get(pin).copied().unwrap_or(0.0);
    let pad = |instance: usize| netlist.instances[instance].kind == "io";
    let mut pairs: BTreeMap<(usize, usize), ClockCrossing> = BTreeMap::new();
    for check in endpoint_checks(netlist, timing, wire) {
        if check.launch == check.capture {
            continue;
        }
        let setup = timing
            .related
            .iter()
            .find(|r| r.launch == check.launch && r.capture == check.capture)
            .map(|r| r.setup);
        let entry = pairs
            .entry((check.launch, check.capture))
            .or_insert(ClockCrossing {
                launch: check.launch,
                capture: check.capture,
                setup,
                endpoints: 0,
                latest: f64::NEG_INFINITY,
                slack: Some(f64::INFINITY),
            });
        entry.endpoints += 1;
        entry.latest = entry.latest.max(check.at);
        entry.slack = entry.slack.map(|s| s.min(check.required - check.at));
    }
    let domains = timing.periods.len();
    let related = |a: usize, b: usize| {
        timing
            .related
            .iter()
            .any(|r| r.launch == a && r.capture == b && r.setup > 0.0)
    };
    for launch in 0..domains {
        if !(0..domains).any(|b| b != launch && !related(launch, b)) {
            continue;
        }
        let arrival = domain_arrival(
            netlist,
            timing,
            &order,
            wire,
            launch,
            &|instance| !pad(instance),
            None,
        );
        for (index, inst) in netlist.instances.iter().enumerate() {
            if pad(index) || timing.untimed_to.get(index).copied().unwrap_or(false) {
                continue;
            }
            for pin in &inst.pins {
                if netlist.pins[*pin].output || !timing.ends_at(*pin) {
                    continue;
                }
                let Some(PathDomain::Clock(capture)) = timing.domain_of_pin(index, *pin) else {
                    continue;
                };
                if capture == launch || related(launch, capture) {
                    continue;
                }
                let at = input_arrival(netlist, &arrival, &wire_of, *pin)
                    + timing.capture_at(index, *pin);
                if !at.is_finite() {
                    continue;
                }
                let entry = pairs.entry((launch, capture)).or_insert(ClockCrossing {
                    launch,
                    capture,
                    setup: None,
                    endpoints: 0,
                    latest: f64::NEG_INFINITY,
                    slack: None,
                });
                entry.endpoints += 1;
                entry.latest = entry.latest.max(at);
            }
        }
    }
    pairs.into_values().collect()
}

/// One pad's latest timed path: see [`pad_paths`].
#[derive(Clone, Debug, PartialEq)]
pub struct PadPath {
    /// The pad, as an index into [`Netlist::instances`].
    pub instance: usize,
    /// Its domain, as an index into [`PlaceTiming::periods`].
    pub domain: usize,
    /// Whether the paths are the pad's own, into the design, or the
    /// design's into it.
    pub inward: bool,
    /// Outward, the pad's input pin they end at: each is reported on its
    /// own, because a bidirectional pad's enable is usually shared by a
    /// whole bus and, if later, would hide every lane's own data path.
    /// Inward, `None`.
    pub pin: Option<usize>,
    /// The latest of them, in nanoseconds from the clock's edge, its
    /// capture time included.
    pub latest: f64,
    /// When it has to be there: the period, times the cycles a multicycle
    /// constraint gives its end, or what a maximum delay gives the pad or
    /// that end ([`PlaceTiming::max_from`], [`PlaceTiming::max_to`]).
    pub required: f64,
}

/// Each pad's latest timed path in each domain, given each connection's
/// delay as [`path_criticality`] takes it: for a pad that starts paths,
/// the latest arrival at any endpoint it reaches; for one that ends them,
/// the latest arrival at it. What a bus whose every pin has to be in time
/// is checked by, one pin at a time, where [`worst_path`] gives only the
/// latest of all.
pub fn pad_paths(netlist: &Netlist, timing: &PlaceTiming, wire: &[f64]) -> Vec<PadPath> {
    let order = timing_order(netlist, timing);
    let wire_of = |pin: usize| wire.get(pin).copied().unwrap_or(0.0);
    let class = |pin: usize| timing.pins.get(pin).copied().unwrap_or(PinTiming::Ignored);
    let flag = |flags: &[bool], instance: usize| flags.get(instance).copied().unwrap_or(false);
    let cycles_of = |index: usize| f64::from(timing.cycles.get(index).copied().unwrap_or(1).max(1));
    let mut out = Vec::new();
    for (domain, period) in timing.periods.iter().enumerate() {
        let here = |instance: usize| timing.touches(netlist, instance, domain);
        let ends = |index: usize| here(index) && !flag(&timing.untimed_to, index);
        let pads: Vec<usize> = (0..netlist.instances.len())
            .filter(|i| netlist.instances[*i].kind == "io" && here(*i))
            .collect();
        // Into the design: from each pad on its own.
        for &pad in &pads {
            let starts = netlist.instances[pad]
                .pins
                .iter()
                .any(|p| netlist.pins[*p].output && class(*p) == PinTiming::Start);
            if !starts || flag(&timing.untimed_from, pad) {
                continue;
            }
            let arrival =
                domain_arrival(netlist, timing, &order, wire, domain, &|i| i == pad, None);
            let mut latest: Option<(f64, f64)> = None;
            for (index, inst) in netlist.instances.iter().enumerate() {
                if !ends(index) {
                    continue;
                }
                for pin in &inst.pins {
                    if netlist.pins[*pin].output
                        || !timing.ends_at(*pin)
                        || !timing.pin_in(index, *pin, domain)
                    {
                        continue;
                    }
                    let at = input_arrival(netlist, &arrival, &wire_of, *pin)
                        + timing.capture_at(index, *pin);
                    // What an exception naming both ends gives the path
                    // from this pad to this end (`Betweens`).
                    let (cut, max, cycles) = timing.between.of_path(pad, index);
                    if cut {
                        continue;
                    }
                    if at.is_finite() && latest.is_none_or(|(l, _)| at > l) {
                        let required = timing
                            .max_from_of(pad)
                            .or(max)
                            .or_else(|| timing.max_to_of(index))
                            .unwrap_or(cycles.map_or(cycles_of(index), f64::from) * period);
                        latest = Some((at, required));
                    }
                }
            }
            if let Some((latest, required)) = latest {
                out.push(PadPath {
                    instance: pad,
                    domain,
                    inward: true,
                    pin: None,
                    latest,
                    required,
                });
            }
        }
        // Out of it: to each pad, from every start. A pad is in no clock
        // region, so no launch is charged for its own.
        // With exceptions naming both ends a pad's paths are of several
        // groups, each with its own time: the one furthest past its own.
        if !timing.between.is_empty() {
            let mut worst: BTreeMap<usize, (f64, f64)> = BTreeMap::new();
            for check in endpoint_checks(netlist, timing, wire) {
                if check.capture != domain || check.launch != domain {
                    continue;
                }
                let entry = worst.entry(check.pin).or_insert((check.at, check.required));
                if check.at - check.required > entry.0 - entry.1 {
                    *entry = (check.at, check.required);
                }
            }
            for &pad in &pads {
                for pin in &netlist.instances[pad].pins {
                    if let Some((latest, required)) = worst.get(pin).copied() {
                        out.push(PadPath {
                            instance: pad,
                            domain,
                            inward: false,
                            pin: Some(*pin),
                            latest,
                            required,
                        });
                    }
                }
            }
            continue;
        }
        let arrival = domain_arrival(netlist, timing, &order, wire, domain, &|_| true, None);
        for &pad in &pads {
            if !ends(pad) {
                continue;
            }
            for pin in &netlist.instances[pad].pins {
                if netlist.pins[*pin].output
                    || !timing.ends_at(*pin)
                    || !timing.pin_in(pad, *pin, domain)
                {
                    continue;
                }
                let latest =
                    input_arrival(netlist, &arrival, &wire_of, *pin) + timing.capture_at(pad, *pin);
                if latest.is_finite() {
                    out.push(PadPath {
                        instance: pad,
                        domain,
                        inward: false,
                        pin: Some(*pin),
                        latest,
                        required: timing.max_to_of(pad).unwrap_or(cycles_of(pad) * period),
                    });
                }
            }
        }
    }
    out
}

/// What [`estimate_timing`] found critical: each connection, by its sink
/// pin.
struct Criticality {
    /// Per netlist pin, for a sink; zero for anything else.
    pins: Vec<f64>,
    /// Per netlist pin, for a sink, its least slack over the domains and
    /// path groups that time it, in nanoseconds; infinity for anything else.
    slack: Vec<f64>,
}

/// Each connection's pull for [`Pull`], by its sink pin, from its
/// criticality: in sixteenths of a tile of wirelength, `16 * weight *
/// criticality^exponent`, so that a fully critical connection costs
/// `weight` times what a tile of a box does, and a slack one nothing.
fn connection_weights(critical: &[f64], timing: &PlaceTiming) -> Vec<u32> {
    critical
        .iter()
        .map(|c| {
            let w = 16.0 * timing.weight * c.powi(timing.exponent);
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a weight of zero to a few thousand, clamped"
            )]
            let w = w.round().clamp(0.0, 1.0e6) as u32;
            w
        })
        .collect()
}

/// Concentrate on the paths still near their group's delay limit.
/// In sixteenths of a tile, add 48 tiles at criticality one, about
/// 11 at 0.95 and less than a tenth at 0.8. Keep half the previous
/// addition so that shortening a path does not immediately remove
/// all the pressure that held it together.
fn focus_weights(weights: &mut [u32], critical: &[f64], extra: &mut [u32]) {
    for ((weight, old), c) in weights.iter_mut().zip(extra).zip(critical) {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "criticality lies in 0..=1, the rounded weight in 0..=768"
        )]
        let pull = (768.0 * c.powi(28)).round() as u32;
        *old = pull + *old / 2;
        *weight += *old;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fpga::arch::{Arch, BelDecl, PipDecl, TileType, WireDecl, WireRef};
    use crate::ir::Id;

    /// **Logic on a primitive's pin is an error at its source, naming the cell, the
    /// primitive, the pin and the operator.** Before it was, an active-low reset
    /// written `~rst_n` on a `DSP48E1`'s `RSTA` stopped Reticle's own place and
    /// route with "`not` is not a netlist connection; synthesise the design to
    /// cells first": no location, no cell, and advice that was wrong, since the
    /// design had been synthesised. Would catch the check going quiet on an
    /// operator, or losing the operator's span or the cell's name. Would not catch
    /// a pass putting an operator on a pin, which `tests/fpga_dsp_vivado.rs`'s
    /// `an_active_low_reset_on_a_block_places_and_routes` does for the one found.
    #[test]
    fn logic_on_a_primitive_pin_is_said_at_its_source() {
        use crate::ir::builder::ModuleBuilder;
        use crate::ir::{Name, Type};
        let mut sources = crate::source::SourceMap::new();
        let file = sources.add("top.v", "module top; endmodule\n").unwrap();
        let span = crate::source::Span::new(file, 7, 10);
        let build = |invert: bool| {
            let mut b = ModuleBuilder::new("top", span);
            let rst_n = b.input("rst_n", Type::bit());
            let p = b.output("p", Type::bit());
            let wire = b.net(rst_n);
            let rst = if invert { b.not(wire) } else { wire };
            b.cell(
                "mul$dsp",
                CellKind::Blackbox(Name::new("DSP48E1")),
                vec![(Name::new("RSTA"), rst)],
                vec![(Name::new("P"), p)],
            );
            let mut design = Design::new();
            let top = design.add_module(b.finish());
            (design, top)
        };
        let (design, top) = build(true);
        let diags = unwired_pins(&design, top);
        assert_eq!(diags.error_count(), 1);
        let text = diags.render(&sources);
        for word in ["`RSTA`", "`mul$dsp`", "`DSP48E1`", "`not`", "top.v:1:8"] {
            assert!(text.contains(word), "no {word} in: {text}");
        }
        assert!(!text.contains("synthesise"), "{text}");
        let (design, top) = build(false);
        assert_eq!(unwired_pins(&design, top).error_count(), 0);
    }

    /// A grid of one-LUT tiles, small enough to reason about.
    fn grid(width: u32, height: u32) -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("t", "test", width, height);
        let mut tile = TileType::new("logic", "logic_tile", 4, 4);
        for name in ["i", "o"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        let mut bel = BelDecl::new("lut", "lut");
        bel.pins.push(("i0".to_owned(), WireRef::local("i")));
        bel.pins.push(("o".to_owned(), WireRef::local("o")));
        tile.bels.push(bel);
        arch.tile_types.push(tile);
        for y in 0..height {
            for x in 0..width {
                arch.set_tile(x, y, 0);
            }
        }
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// A row of block-RAM tiles, one bel each, so a sterilised
    /// neighbour is `(2, 0)` away exactly as it is on an ECP5.
    fn bram_row(width: u32) -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("t", "test", width, 1);
        let mut tile = TileType::new("ebr", "ebr_tile", 4, 4);
        for name in ["i", "o"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        let mut bel = BelDecl::new("bram", "bram");
        bel.pins.push(("i0".to_owned(), WireRef::local("i")));
        bel.pins.push(("o".to_owned(), WireRef::local("o")));
        tile.bels.push(bel);
        arch.tile_types.push(tile);
        for x in 0..width {
            arch.set_tile(x, 0, 0);
        }
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// **A block that sterilises a neighbour keeps it empty, both ways
    /// round.**
    ///
    /// An ECP5 `DP16KD` in 18-bit mode takes its top two data bits off
    /// the interconnect column two east, which is the next block's own,
    /// so the two cannot both be used. `src/fpga/trellis` has refused
    /// that bitstream for as long as the mode has existed; until this
    /// rule, nothing stopped the placer building one, and
    /// `testdata/fpga/cynthion/usb_mjpeg.v` is the design that walked
    /// into it — placed and routed for twenty-eight minutes at the
    /// default seed and then wrote no bitstream, with
    /// `u_enc.u_fdct.blk` and `u_enc.u_quant.blk` two columns apart.
    ///
    /// Both directions are checked because a move is judged from the
    /// site it arrives at: the wide block refuses to land west of
    /// something, and anything refuses to land east of a wide block.
    ///
    /// What this would not catch: the offset being wrong. It is `(2, 0)`
    /// here because this test says so and `src/fpga/devices/ecp5.dev`
    /// says so; what makes those the same number is that the device file
    /// is now the only place it is written, and
    /// `the_eighteen_bit_mode_declares_the_block_it_sterilises` reads it
    /// back from there.
    #[test]
    fn a_block_that_sterilises_its_neighbour_is_not_placed_beside_one() {
        let (_, graph) = bram_row(5);
        let instance = |name: &str| Instance {
            cell: CellId::from_index(0),
            name: name.to_owned(),
            primitive: "DP16KD".to_owned(),
            kind: "bram".to_owned(),
            pins: Vec::new(),
            pin: None,
        };
        let netlist = Netlist {
            instances: vec![instance("wide"), instance("narrow")],
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            // Only the first one is in the 18-bit mode.
            sterilises: vec![vec![(2, 0)], Vec::new()],
            gate_inverted: Vec::new(),
        };
        let rules = SiteRules::find(&netlist, &graph);
        assert!(!rules.trivial(), "the rule has to be looked at");

        let at = |x: u32| {
            graph
                .sites
                .iter()
                .position(|s| s.tile == (x, 0))
                .expect("a site per column")
        };

        // The wide block on column 0 sterilises column 2 and nothing else.
        let mut placement = Placement::new(2, graph.sites.len());
        placement.place(0, at(0));
        assert_eq!(
            rules.refusal(&placement, 1, at(2)),
            Some("it or a block two tiles away would sterilise the other".to_owned()),
            "two columns east of a wide block is not free"
        );
        for x in [1, 3, 4] {
            assert_eq!(
                rules.refusal(&placement, 1, at(x)),
                None,
                "column {x} is not two east of column 0"
            );
        }

        // And the other way round: the narrow block first, the wide one
        // arriving two columns west of it.
        let mut placement = Placement::new(2, graph.sites.len());
        placement.place(1, at(4));
        assert_eq!(
            rules.refusal(&placement, 0, at(2)),
            Some("it or a block two tiles away would sterilise the other".to_owned()),
            "a wide block may not land two columns west of a block in use"
        );
        assert_eq!(rules.refusal(&placement, 0, at(3)), None);

        // A netlist where nothing sterilises anything pays nothing.
        let narrow = Netlist {
            instances: vec![instance("a"), instance("b")],
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: vec![Vec::new(), Vec::new()],
            gate_inverted: Vec::new(),
        };
        assert!(
            SiteRules::find(&narrow, &graph).trivial(),
            "no cell sterilises anything, so there is nothing to check"
        );
    }

    /// `driverless` names the signals something reads and nothing drives,
    /// and stays quiet about the two shapes that are fine: a signal with
    /// both ends, and a signal with a driver that nothing reads.
    ///
    /// Built by hand rather than compiled, because the condition comes of
    /// a pin whose role the architecture has no wire for — `build` drops
    /// those into [`Netlist::off_fabric`] and carries on — so no source
    /// text produces it on the generic device. `tests/fpga_trellis.rs`'s
    /// `a_one_bit_memory_reaches_the_narrowest_mode_with_every_pin_driven`
    /// is the end-to-end half, on the shape that really did it.
    ///
    /// What this would not catch: a pin that reaches the fabric on the
    /// *wrong* wire. Both ends exist there, and nothing in this file can
    /// tell a right wire from a wrong one.
    #[test]
    fn a_signal_something_reads_and_nothing_drives_is_named() {
        let pin = |instance: usize, port: &str, bit: u32, output: bool, signal: usize| NetPin {
            instance,
            port: port.to_owned(),
            bit,
            role: port.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let instance = |name: &str| Instance {
            cell: CellId::from_index(0),
            name: name.to_owned(),
            primitive: "LUT4".to_owned(),
            kind: "lut".to_owned(),
            pins: Vec::new(),
            pin: None,
        };
        // Three signals: one with both ends, one read by two pins and
        // driven by none, one driven and unread.
        let netlist = Netlist {
            instances: vec![instance("u_drive"), instance("u_read"), instance("u_other")],
            pins: vec![
                pin(0, "o", 0, true, 0),
                pin(1, "i0", 0, false, 0),
                pin(1, "i1", 0, false, 1),
                pin(2, "i0", 0, false, 1),
                pin(2, "o", 0, true, 2),
            ],
            signals: vec![
                Signal {
                    name: "whole".to_owned(),
                    driver: Some(0),
                    sinks: vec![1],
                },
                Signal {
                    name: "orphan".to_owned(),
                    driver: None,
                    sinks: vec![2, 3],
                },
                Signal {
                    name: "unread".to_owned(),
                    driver: Some(4),
                    sinks: Vec::new(),
                },
            ],
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let found = netlist.driverless();
        assert_eq!(
            found,
            vec![
                "`orphan` is read by u_other.i0[0] and 1 other pin and nothing drives it"
                    .to_owned()
            ],
            "only the signal with sinks and no driver, naming a reader and counting the rest"
        );
        // And the pair that is the whole point of the distinction: a
        // signal nothing reads is not routed either, and is not a fault.
        assert_eq!(netlist.routable(), vec![0]);
    }

    /// An instance left in the module is refused by name. The netlist
    /// used to read only the cells, so an instantiated `LUT2` vanished and
    /// the signal it drove reached its readers driven by nothing; a
    /// network of 1 355 such instances was routed, written and would have
    /// been loaded, computing something else. This catches any leftover
    /// instance; it would not catch a cell whose pins are wrongly read.
    #[test]
    fn an_instance_left_in_the_module_is_refused() {
        let text = "top t\nmodule t\n  net %a u1 wire\n  net %t u1 wire\n  \
                    port a in %a\n  port y out %t\n  \
                    instance u of LUT2 (I0=%a, I1=%a, O=%t)\nend\n";
        let mut sources = crate::source::SourceMap::new();
        let file = sources.add("t.rtl", text).unwrap();
        let design = Design::parse_text(text, file).unwrap();
        let device = crate::fpga::target("generic").unwrap();
        let (_, graph) = grid(2, 2);
        let error = Netlist::build(&design, design.top.unwrap(), device, &graph).unwrap_err();
        assert_eq!(
            error,
            PlaceError::Instance {
                instance: "u".to_owned(),
                module: "LUT2".to_owned()
            }
        );
        assert!(error.to_string().contains("`u` is an instance of `LUT2`"));
    }

    /// A chain of `n` LUTs, each feeding the next.
    fn chain(n: usize) -> Netlist {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        for i in 0..n {
            let instance = netlist.instances.len();
            let mut pins = Vec::new();
            if i > 0 {
                let pin = netlist.pins.len();
                netlist.pins.push(NetPin {
                    instance,
                    port: "I0".to_owned(),
                    bit: 0,
                    role: "i0".to_owned(),
                    output: false,
                    signal: Some(i - 1),
                    constant: None,
                });
                netlist.signals[i - 1].sinks.push(pin);
                pins.push(pin);
            }
            if i + 1 < n {
                let pin = netlist.pins.len();
                netlist.pins.push(NetPin {
                    instance,
                    port: "O".to_owned(),
                    bit: 0,
                    role: "o".to_owned(),
                    output: true,
                    signal: Some(i),
                    constant: None,
                });
                netlist.signals.push(Signal {
                    name: format!("n{i}"),
                    driver: Some(pin),
                    sinks: Vec::new(),
                });
                pins.push(pin);
            }
            netlist.instances.push(Instance {
                cell: CellId::from_index(i),
                name: format!("lut{i}"),
                primitive: "L".to_owned(),
                kind: "lut".to_owned(),
                pins,
                pin: None,
            });
        }
        netlist
    }

    /// The four-cell chain of [`chain`] on a row of ten tiles, at
    /// columns 0, 3, 4 and 9, timed from its first cell to its last.
    fn timed_chain() -> (RoutingGraph, Netlist, Placement, PlaceTiming) {
        let (_, graph) = grid(10, 1);
        let netlist = chain(4);
        let mut placement = Placement::new(4, graph.sites.len());
        for (instance, x) in [0u32, 3, 4, 9].iter().enumerate() {
            let site = graph.sites.iter().position(|s| s.tile == (*x, 0)).unwrap();
            placement.place(instance, site);
        }
        let mut pins = vec![PinTiming::Through; netlist.pins.len()];
        for (index, pin) in netlist.pins.iter().enumerate() {
            if pin.instance == 0 {
                pins[index] = PinTiming::Start;
            }
            if pin.instance == 3 {
                pins[index] = PinTiming::End;
            }
        }
        let timing = PlaceTiming {
            pins,
            cell: vec![0.0, 0.1, 0.1, 0.0],
            launch: vec![0.3, 0.0, 0.0, 0.0],
            capture: vec![0.0, 0.0, 0.0, 0.05],
            domain: vec![
                PathDomain::Clock(0),
                PathDomain::Untimed,
                PathDomain::Untimed,
                PathDomain::Clock(0),
            ],
            periods: vec![5.0],
            wire: (0.2, 0.1, 0.0),
            rounds: 1,
            weight: 8.0,
            exponent: 3,
            reaches: Vec::new(),
            cycles: Vec::new(),
            untimed_from: Vec::new(),
            untimed_to: Vec::new(),
            frozen: vec![false; 4],
            pin_domain: Vec::new(),
            pin_delays: PinDelays::default(),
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
            between: Betweens::default(),
        };
        (graph, netlist, placement, timing)
    }

    /// **[`critical_springs`]: each timed connection pulls its driver and
    /// sink together by its criticality.** The chain of [`timed_chain`]
    /// at its columns: every connection is on the one path, of
    /// criticality `1 - 2.95 / 5` (see the test after this one), so each
    /// gets a spring of [`GLOBAL_TIMING_WEIGHT`] times that cubed —
    /// on both ends' diagonal and, negated, between them — and a middle
    /// cell, on two connections, twice that on its diagonal.
    ///
    /// Would catch the springs left out, weighed without the exponent,
    /// put on the wrong pair, or not symmetric. Would not catch
    /// [`global_place`] ignoring them, which is what the Husky Plus's
    /// routed estimates (`GLOBAL_TIMING_WEIGHT`'s documentation) are the
    /// evidence for.
    #[test]
    fn a_critical_connection_pulls_its_ends_together() {
        let (_, netlist, _, timing) = timed_chain();
        let positions = [(0.0, 0.0), (3.0, 0.0), (4.0, 0.0), (9.0, 0.0)];
        let springs = critical_springs(&netlist, &timing, &positions, 4);
        let w = GLOBAL_TIMING_WEIGHT * (1.0 - 2.95 / 5.0f64).powi(3);
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        for (index, expected) in [w, 2.0 * w, 2.0 * w, w].iter().enumerate() {
            assert!(
                close(springs.diagonal[index], *expected),
                "{index}: {:?}",
                springs.diagonal
            );
        }
        let entry = |i: usize, j: usize| -> f64 {
            springs.rows[i]
                .iter()
                .filter(|(c, _)| *c == j)
                .map(|(_, v)| v)
                .sum()
        };
        for (i, j) in [(0, 1), (1, 2), (2, 3)] {
            assert!(close(entry(i, j), -w), "{:?}", springs.rows);
            assert!(close(entry(j, i), -w), "{:?}", springs.rows);
        }
        assert!(close(entry(0, 2), 0.0) && close(entry(0, 3), 0.0));
    }

    /// **A pin of its own domain is timed in it** ([`PlaceTiming::pin_domain`]).
    /// A launch in a 4 ns domain reaching a pin of an instance in a 10 ns
    /// one: without the pin's own domain, neither domain has the path
    /// (launch and capture disagree) and its 6 ns go unseen; with it, the
    /// 4 ns domain's latest path is that one and its connection critical.
    /// Would catch the override ignored where an endpoint is chosen, or
    /// where a launch is; would not catch `xray::timing` giving a block
    /// RAM's port pins the wrong clock, which the Husky Plus's late list
    /// is the evidence for.
    #[test]
    fn a_pin_of_its_own_domain_is_timed_in_it() {
        // A register in a fast domain writing a block RAM whose instance
        // is in a slow one, as the RAM's read port is: the write pin
        // belongs to the fast domain.
        let netlist = chain(2);
        let start = netlist.signals[0].driver.unwrap();
        let end = netlist.signals[0].sinks[0];
        let mut pins = vec![PinTiming::Ignored; netlist.pins.len()];
        pins[start] = PinTiming::Start;
        pins[end] = PinTiming::End;
        let timing = |pin_domain: Vec<Option<PathDomain>>| PlaceTiming {
            pins: pins.clone(),
            cell: vec![0.0, 0.0],
            launch: vec![0.3, 0.0],
            capture: vec![0.0, 0.1],
            domain: vec![PathDomain::Clock(1), PathDomain::Clock(0)],
            periods: vec![10.0, 4.0],
            wire: (0.2, 0.1, 0.0),
            rounds: 1,
            weight: 8.0,
            exponent: 3,
            reaches: Vec::new(),
            cycles: Vec::new(),
            untimed_from: Vec::new(),
            untimed_to: Vec::new(),
            frozen: vec![false; 2],
            pin_domain,
            pin_delays: PinDelays::default(),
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
            between: Betweens::default(),
        };
        let mut wire = vec![0.0; netlist.pins.len()];
        wire[end] = 5.6;
        let (_, longest) = path_criticality(&netlist, &timing(Vec::new()), &wire);
        assert_eq!(longest, vec![0, 0], "the write is in neither domain");
        let mut own = vec![None; netlist.pins.len()];
        own[end] = Some(PathDomain::Clock(1));
        let (critical, longest) = path_criticality(&netlist, &timing(own), &wire);
        assert_eq!(
            longest,
            vec![0, 6000],
            "0.3 + 5.6 + 0.1 ns, in the fast domain"
        );
        assert!(critical[end] > 0.9, "{critical:?}");
    }

    /// **[`setup_relation`] is the least time from a launching edge to the
    /// next capturing edge over the two clocks' common period.** Worked by
    /// hand: one clock against itself is its period; 12 ns and 6 ns, edge
    /// aligned (`examples/snes`'s console and ROM clocks), 6 ns both ways;
    /// 10 ns and 4 ns, 2 ns both ways (a launch at 10 is captured at 12, and
    /// one at 8 at 10); a clock against its own inversion half its period;
    /// 10 ns against 10 ns shifted 90 degrees (2.5 ns) 2.5 ns one way and 7.5
    /// the other; 6 ns launching into 12 ns shifted by 3 ns, 3 ns (the
    /// launch at 0 is captured at 3), and back 3 ns (the launch at 3 at 6);
    /// a negative phase taken modulo the period; and two periods with no
    /// common period in reach, or a period that is no positive number, no
    /// relation at all.
    ///
    /// Would catch the next edge taken at or before the launch (a relation
    /// of zero, or the period, for edge-aligned clocks), only the first
    /// launching edge looked at (10 ns into 4 would be 4, not 2), or the
    /// phase applied to the wrong clock; would not catch a manager's phase
    /// read wrongly off its parameters, which `xray::timing`'s tests are for.
    #[test]
    fn the_setup_relation_is_the_least_edge_to_next_edge() {
        let close = |got: Option<f64>, want: f64| {
            assert!(
                got.is_some_and(|g| (g - want).abs() < 1e-9),
                "{got:?}, wanted {want}"
            );
        };
        close(setup_relation((10.0, 0.0), (10.0, 0.0)), 10.0);
        close(setup_relation((12.0, 0.0), (6.0, 0.0)), 6.0);
        close(setup_relation((6.0, 0.0), (12.0, 0.0)), 6.0);
        close(setup_relation((10.0, 0.0), (4.0, 0.0)), 2.0);
        close(setup_relation((4.0, 0.0), (10.0, 0.0)), 2.0);
        close(setup_relation((10.0, 0.0), (10.0, 5.0)), 5.0);
        close(setup_relation((10.0, 5.0), (10.0, 0.0)), 5.0);
        close(setup_relation((10.0, 0.0), (10.0, 2.5)), 2.5);
        close(setup_relation((10.0, 2.5), (10.0, 0.0)), 7.5);
        close(setup_relation((6.0, 0.0), (12.0, 3.0)), 3.0);
        close(setup_relation((12.0, 3.0), (6.0, 0.0)), 3.0);
        close(setup_relation((10.0, 0.0), (10.0, -2.5)), 7.5);
        // 83.333 MHz and 166.67 MHz as a PLL divides them: 6 × 2 and 6.
        close(setup_relation((12.0, 0.0), (6.0, 0.0)), 6.0);
        // Thirds: 7.5 ns and 5 ns, a common period of 15, worst 2.5 ns.
        close(setup_relation((7.5, 0.0), (5.0, 0.0)), 2.5);
        close(setup_relation((5.0, 0.0), (7.5, 0.0)), 2.5);
        assert_eq!(
            setup_relation((1.0, 0.0), (std::f64::consts::PI, 0.0)),
            None
        );
        assert_eq!(setup_relation((0.0, 0.0), (4.0, 0.0)), None);
        assert_eq!(setup_relation((f64::NAN, 0.0), (4.0, 0.0)), None);
    }

    /// **A path between two related domains is timed in the capturing one,
    /// against their relation, and between two that are not, it is not.**
    /// The chain of the test before: a register of a 10 ns domain (1)
    /// reaching one of a 4 ns domain (0), 0.3 + 5.6 + 0.1 = 6.0 ns. Unrelated,
    /// neither domain has it, and nothing on it is critical. Related from 1
    /// to 0 at 2 ns (`setup_relation` of 10 into 4), it is the 4 ns domain's
    /// latest path, scaled by 4 / 2 to 12 ns of 4, its connection critical,
    /// its endpoint 6.0 ns of 2.0, late, traced back from the 10 ns
    /// register, and [`clock_crossings`] reports the pair with that slack.
    /// Related only the other way (0 to 1), still untimed, and reported as
    /// such. Given two cycles at its end, the path has 2 + 4 ns, and is
    /// 6.0 × 4 / 6 = 4 ns of the domain's 4.
    ///
    /// Would catch a crossing launched from the capturing domain's registers
    /// (nothing reached), a relation applied in the wrong direction, the
    /// arrival not scaled into the capturing domain's terms, a crossing
    /// left out of the criticality the placement weighs, or a multicycle on
    /// a crossing ignored; would not catch two clocks called related that
    /// are not, which is `xray::timing::manager_origin`'s to decide.
    #[test]
    fn a_path_between_related_domains_is_timed_against_their_relation() {
        let netlist = chain(2);
        let start = netlist.signals[0].driver.unwrap();
        let end = netlist.signals[0].sinks[0];
        let mut pins = vec![PinTiming::Ignored; netlist.pins.len()];
        pins[start] = PinTiming::Start;
        pins[end] = PinTiming::End;
        let timing = |related: Vec<ClockRelation>, cycles: Vec<u32>| PlaceTiming {
            pins: pins.clone(),
            cell: vec![0.0, 0.0],
            launch: vec![0.3, 0.0],
            capture: vec![0.0, 0.1],
            domain: vec![PathDomain::Clock(1), PathDomain::Clock(0)],
            periods: vec![4.0, 10.0],
            wire: (0.2, 0.1, 0.0),
            rounds: 1,
            weight: 8.0,
            exponent: 3,
            reaches: Vec::new(),
            cycles,
            untimed_from: Vec::new(),
            untimed_to: Vec::new(),
            frozen: vec![false; 2],
            pin_domain: Vec::new(),
            pin_delays: PinDelays::default(),
            local_wire: None,
            local: Vec::new(),
            clock: Vec::new(),
            skew: Vec::new(),
            bel_launch: Vec::new(),
            clock_region: Vec::new(),
            region_margin: (0.0, 0.0),
            region: Vec::new(),
            related,
            excepted: Vec::new(),
            max_from: Vec::new(),
            max_to: Vec::new(),
            other_edge: Vec::new(),
            output_delay: Vec::new(),
            between: Betweens::default(),
        };
        let mut wire = vec![0.0; netlist.pins.len()];
        wire[end] = 5.6;
        let relation = |launch: usize, capture: usize| ClockRelation {
            launch,
            capture,
            setup: setup_relation((10.0, 0.0), (4.0, 0.0)).unwrap(),
        };

        let unrelated = timing(Vec::new(), Vec::new());
        let (critical, longest) = path_criticality(&netlist, &unrelated, &wire);
        assert_eq!(longest, vec![0, 0], "the crossing is in neither domain");
        assert_eq!(critical[end], 0.0);
        assert!(endpoint_checks(&netlist, &unrelated, &wire).is_empty());
        let untimed = clock_crossings(&netlist, &unrelated, &wire);
        assert_eq!(untimed.len(), 1, "{untimed:?}");
        assert_eq!((untimed[0].launch, untimed[0].capture), (1, 0));
        assert_eq!((untimed[0].setup, untimed[0].slack), (None, None));
        assert!((untimed[0].latest - 6.0).abs() < 1e-9, "{untimed:?}");

        let related = timing(vec![relation(1, 0)], Vec::new());
        let (critical, longest) = path_criticality(&netlist, &related, &wire);
        assert_eq!(longest, vec![12000, 0], "6 ns of 2, as 12 of 4");
        assert!(critical[end] > 0.9, "{critical:?}");
        let checks = endpoint_checks(&netlist, &related, &wire);
        assert_eq!(checks.len(), 1, "{checks:?}");
        assert_eq!(
            (checks[0].pin, checks[0].launch, checks[0].capture),
            (end, 1, 0)
        );
        assert!((checks[0].at - 6.0).abs() < 1e-9 && (checks[0].required - 2.0).abs() < 1e-9);
        let late = late_paths(&netlist, &related, &wire, 0, 8);
        assert_eq!(late.len(), 1);
        assert!((late[0].0 - 2.0).abs() < 1e-9);
        assert_eq!(
            late[0].1.iter().map(|s| s.pin).collect::<Vec<_>>(),
            vec![start, end]
        );
        let crossings = clock_crossings(&netlist, &related, &wire);
        assert_eq!(crossings.len(), 1, "{crossings:?}");
        assert_eq!(crossings[0].setup, Some(2.0));
        assert_eq!(crossings[0].endpoints, 1);
        assert!(crossings[0].slack.is_some_and(|s| (s + 4.0).abs() < 1e-9));

        let backwards = timing(vec![relation(0, 1)], Vec::new());
        let (_, longest) = path_criticality(&netlist, &backwards, &wire);
        assert_eq!(longest, vec![0, 0], "related the other way only");
        assert_eq!(clock_crossings(&netlist, &backwards, &wire)[0].setup, None);

        let two = timing(vec![relation(1, 0)], vec![1, 2]);
        let (_, longest) = path_criticality(&netlist, &two, &wire);
        assert_eq!(longest, vec![4000, 0], "6 ns of 2 + 4, as 4 of 4");
    }

    /// **A paired table's two halves are timed apart, so a path through both
    /// is not cut.** A flip-flop `s` drives `a.i1`, which only `a.o5` reads;
    /// `a.o5` drives table `b`, which drives `a.i0`, which only `a.o6` reads;
    /// and `a.o6` ends at flip-flop `e`. By instance `a` and `b` wait for each
    /// other, and the order cuts the loop, and with it the one path,
    /// 0.3 + 0.1 + 0.1 + 0.1 + 0.05 = 0.65 ns. By output there is no loop, and
    /// the path is whole. Would catch the outputs ordered by instance again
    /// under [`PinDelays::per_output`], or a reach ignored; would not catch a
    /// real loop timed wrongly, which is cut either way.
    #[test]
    fn a_paired_tables_halves_are_timed_apart() {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        // Instances: 0 `s`, 1 `a`, 2 `b`, 3 `e`; signals: 0 s.q, 1 a.o6,
        // 2 a.o5, 3 b.o.
        let roles: [(usize, &str, bool, usize); 9] = [
            (0, "q", true, 0),
            (1, "i0", false, 3),
            (1, "i1", false, 0),
            (1, "o", true, 1),
            (1, "o5", true, 2),
            (2, "i0", false, 2),
            (2, "o", true, 3),
            (3, "d", false, 1),
            (3, "clk", false, usize::MAX),
        ];
        for (i, kind) in ["ff", "lut", "lut", "ff"].iter().enumerate() {
            netlist.instances.push(Instance {
                cell: CellId::from_index(i),
                name: format!("c{i}"),
                primitive: String::new(),
                kind: (*kind).to_owned(),
                pins: Vec::new(),
                pin: None,
            });
        }
        for s in 0..4 {
            netlist.signals.push(Signal {
                name: format!("n{s}"),
                driver: None,
                sinks: Vec::new(),
            });
        }
        for (instance, role, output, signal) in roles {
            let pin = netlist.pins.len();
            let signal = (signal != usize::MAX).then_some(signal);
            netlist.pins.push(NetPin {
                instance,
                port: role.to_uppercase(),
                bit: 0,
                role: role.to_owned(),
                output,
                signal,
                constant: None,
            });
            netlist.instances[instance].pins.push(pin);
            if let Some(s) = signal {
                if output {
                    netlist.signals[s].driver = Some(pin);
                } else {
                    netlist.signals[s].sinks.push(pin);
                }
            }
        }
        let pins: Vec<PinTiming> = netlist
            .pins
            .iter()
            .map(|p| match (p.instance, p.output, p.role.as_str()) {
                (_, _, "clk") => PinTiming::Ignored,
                (0, _, _) => PinTiming::Start,
                (3, _, _) => PinTiming::End,
                _ => PinTiming::Through,
            })
            .collect();
        // `a.i0` reaches `o` (bit 0) alone, and `a.i1` `o5` (bit 1) alone.
        let mut reaches = vec![u8::MAX; netlist.pins.len()];
        reaches[1] = 0b01;
        reaches[2] = 0b10;
        let mut timing = PlaceTiming {
            pins,
            cell: vec![0.0, 0.1, 0.1, 0.0],
            launch: vec![0.3, 0.0, 0.0, 0.0],
            capture: vec![0.0, 0.0, 0.0, 0.05],
            domain: vec![
                PathDomain::Clock(0),
                PathDomain::Untimed,
                PathDomain::Untimed,
                PathDomain::Clock(0),
            ],
            periods: vec![5.0],
            wire: (0.0, 0.0, 0.0),
            rounds: 1,
            weight: 8.0,
            exponent: 3,
            reaches,
            cycles: Vec::new(),
            untimed_from: Vec::new(),
            untimed_to: Vec::new(),
            frozen: vec![false; 4],
            pin_domain: Vec::new(),
            pin_delays: PinDelays::default(),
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
            between: Betweens::default(),
        };
        let wire = vec![0.0; netlist.pins.len()];
        let (_, cut) = path_criticality(&netlist, &timing, &wire);
        assert!(cut[0] < 650, "{cut:?}");
        timing.pin_delays.per_output = true;
        let (_, whole) = path_criticality(&netlist, &timing, &wire);
        assert_eq!(whole, vec![650]);
        let path = worst_path(&netlist, &timing, &wire, 0);
        let roles: Vec<&str> = path
            .iter()
            .map(|s| netlist.pins[s.pin].role.as_str())
            .collect();
        assert_eq!(
            roles,
            ["q", "i1", "o5", "i0", "o", "i0", "o", "d"],
            "{path:?}"
        );
    }

    /// **A pin's own delay takes the place of its instance's.** The chain of
    /// [`a_paths_estimate_is_its_cells_and_wires_summed`], 2.05 ns, with the
    /// first cell's output launching at 0.5 ns rather than 0.3, the second
    /// cell's input reaching its output in 0.4 ns rather than 0.1, and the
    /// last cell's input needing 0.25 ns rather than 0.05: 2.05 + 0.2 + 0.3 +
    /// 0.2 = 2.75 ns, forwards, and its slack the same backwards, so every
    /// connection on the one path is `1 - 2.25 / 5` critical; traced with no
    /// wire at all, the path arrives at 0.5 + 0.4 + 0.1 + 0.25. An arc of no path
    /// (`NEG_INFINITY`) takes the cell out of the path, as a carry chain's input
    /// that does not reach an output must. Would catch any of the three left
    /// unread, forwards or backwards; would not catch a figure that is wrong,
    /// which is the caller's.
    #[test]
    fn a_pins_own_delay_takes_the_place_of_its_instances() {
        let (graph, netlist, placement, mut timing) = timed_chain();
        let pins = netlist.pins.len();
        let output_of = |i: usize| {
            netlist.instances[i]
                .pins
                .iter()
                .copied()
                .find(|p| netlist.pins[*p].output)
                .unwrap()
        };
        let input_of = |i: usize| {
            netlist.instances[i]
                .pins
                .iter()
                .copied()
                .find(|p| !netlist.pins[*p].output)
                .unwrap()
        };
        timing.pin_delays.launch = vec![None; pins];
        timing.pin_delays.launch[output_of(0)] = Some(0.5);
        timing.pin_delays.through = vec![None; pins];
        timing.pin_delays.through[input_of(1)] = Some([0.4; 8]);
        timing.pin_delays.capture = vec![None; pins];
        timing.pin_delays.capture[input_of(3)] = Some(0.25);
        let order = timing_order(&netlist, &timing);
        let (critical, round) = estimate_timing(&netlist, &graph, &placement, &timing, &order);
        assert_eq!(round.longest_ps, vec![2750]);
        for signal in &netlist.signals {
            let c = critical.pins[signal.sinks[0]];
            assert!((c - (1.0 - 2.25 / 5.0)).abs() < 1e-9, "{:?}", critical.pins);
        }
        let path = worst_path(&netlist, &timing, &vec![0.0; pins], 0);
        assert!(
            (path.last().unwrap().arrival - 1.25).abs() < 1e-9,
            "{path:?}"
        );
        timing.pin_delays.through[input_of(1)] = Some([f64::NEG_INFINITY; 8]);
        let (_, round) = estimate_timing(&netlist, &graph, &placement, &timing, &order);
        assert_eq!(round.longest_ps, vec![0]);
    }

    /// **A path's estimate is its cells and its wires, summed.** The
    /// chain's first cell launches at 0.3 ns; its three connections cross
    /// 3, 1 and 5 tiles at 0.2 ns and 0.1 ns a tile; the two cells between
    /// add 0.1 ns each and the last needs 0.05 ns before the edge: 2.05 ns
    /// in all, by hand. Every connection is on that one path, so each has
    /// its slack, 5 - 2.05 = 2.95 ns, and a criticality of 1 - 2.95 / 5.
    /// Would catch a cell's delay or a connection's left out or counted
    /// twice, the capture time forgotten, and the backward pass's slack
    /// taken from the wrong end; would not catch a delay model that is
    /// wrong about the fabric, which is the caller's numbers.
    #[test]
    fn a_paths_estimate_is_its_cells_and_wires_summed() {
        let (graph, netlist, placement, timing) = timed_chain();
        let order = timing_order(&netlist, &timing);
        assert_eq!(order, vec![(1, None), (2, None)]);
        let (critical, round) = estimate_timing(&netlist, &graph, &placement, &timing, &order);
        assert_eq!(round.longest_ps, vec![2050]);
        for signal in &netlist.signals {
            let c = critical.pins[signal.sinks[0]];
            assert!((c - (1.0 - 2.95 / 5.0)).abs() < 1e-9, "{:?}", critical.pins);
        }
        assert_eq!(round.critical, 0);
        // Out of its domain, nothing is timed.
        let mut other = timing.clone();
        other.domain[0] = PathDomain::Clock(1);
        other.periods.push(5.0);
        let (critical, round) = estimate_timing(&netlist, &graph, &placement, &other, &order);
        assert_eq!(round.longest_ps, vec![0, 0]);
        assert!(
            critical.pins.iter().all(|c| *c == 0.0),
            "{:?}",
            critical.pins
        );
    }

    /// **A routed path is timed from the delays it is given.** The same
    /// chain, its three connections given 1.0, 0.5 and 2.0 ns as a router
    /// would measure them, where the placement estimates 0.5, 0.3 and 0.7:
    /// 0.3 + 1.0 + 0.1 + 0.5 + 0.1 + 2.0 + 0.05 = 4.05 ns, by hand, and
    /// every connection's criticality 1 - 0.95 / 5. Would catch
    /// [`path_criticality`] timing the placement instead of the delays
    /// (2.05 ns), or dropping them (0.55 ns); would not catch a router
    /// that measures its connections wrongly, which is the router's to
    /// test.
    #[test]
    fn a_routed_path_is_timed_from_the_delays_given() {
        let (_, netlist, _, timing) = timed_chain();
        let mut wire = vec![0.0; netlist.pins.len()];
        for (signal, delay) in netlist.signals.iter().zip([1.0, 0.5, 2.0]) {
            wire[signal.sinks[0]] = delay;
        }
        let (critical, longest) = path_criticality(&netlist, &timing, &wire);
        assert_eq!(longest, vec![4050]);
        for signal in &netlist.signals {
            let c = critical[signal.sinks[0]];
            assert!((c - (1.0 - 0.95 / 5.0)).abs() < 1e-9, "{critical:?}");
        }
    }

    /// **The worst path is traced back from its latest endpoint.** The
    /// chain with 1.0, 0.5 and 2.0 ns connections, as above: six pins from
    /// the first cell's output at 0.3 ns to the last cell's input at
    /// 4.0 ns plus its 0.05 ns capture, each arrival and connection delay
    /// by hand. Would catch a step skipped or out of order, an arrival
    /// taken from the wrong pin, or the capture time left off the end;
    /// would not catch the latest input chosen wrongly at a cell of
    /// several, which this one-input chain cannot show.
    #[test]
    fn the_worst_path_is_traced_back_from_its_latest_endpoint() {
        let (_, netlist, _, timing) = timed_chain();
        let mut wire = vec![0.0; netlist.pins.len()];
        for (signal, delay) in netlist.signals.iter().zip([1.0, 0.5, 2.0]) {
            wire[signal.sinks[0]] = delay;
        }
        let path = worst_path(&netlist, &timing, &wire, 0);
        let got: Vec<(usize, bool, f64, f64)> = path
            .iter()
            .map(|s| (s.instance, netlist.pins[s.pin].output, s.arrival, s.wire))
            .collect();
        let want = [
            (0, true, 0.3, 0.0),
            (1, false, 1.3, 1.0),
            (1, true, 1.4, 0.0),
            (2, false, 1.9, 0.5),
            (2, true, 2.0, 0.0),
            (3, false, 4.05, 2.0),
        ];
        assert_eq!(got.len(), want.len(), "{got:?}");
        for (g, w) in got.iter().zip(want) {
            assert_eq!((g.0, g.1), (w.0, w.1), "{got:?}");
            assert!(
                (g.2 - w.2).abs() < 1e-9 && (g.3 - w.3).abs() < 1e-9,
                "{got:?}"
            );
        }
        assert!(worst_path(&netlist, &timing, &wire, 1).is_empty());
    }

    /// **A `Through` output with a launch of its own arrives at the later of
    /// it and its inputs, and starts the path when the launch is later.** The
    /// chain with 1.0, 0.5 and 2.0 ns connections, its third cell's output
    /// given a launch in the clock's domain, as a `DSP48E1` in a chain of sums
    /// has its `M` register's at its `PCOUT`: at 1.5 ns, under the 2.0 its
    /// input brings, the chain is timed and traced as before (4.05 ns, six
    /// pins); at 2.5, the endpoint is 2.5 + 2.0 + 0.05 and the path is that
    /// output and the endpoint. Would catch the launch ignored (4.05 both
    /// times), taken in place of a later input (3.55 the first time), or the
    /// trace going on past it to the first cell; would not catch a block given
    /// the launch wrongly, which `xray::timing`'s tests hold.
    #[test]
    fn a_through_output_with_its_own_launch_takes_the_later() {
        let (_, netlist, _, mut timing) = timed_chain();
        let mut wire = vec![0.0; netlist.pins.len()];
        for (signal, delay) in netlist.signals.iter().zip([1.0, 0.5, 2.0]) {
            wire[signal.sinks[0]] = delay;
        }
        let out = netlist.signals[2].driver.unwrap();
        timing.domain[2] = PathDomain::Clock(0);
        timing.pin_delays.launch = vec![None; netlist.pins.len()];
        timing.pin_delays.launch[out] = Some(1.5);
        let (_, longest) = path_criticality(&netlist, &timing, &wire);
        assert_eq!(longest, vec![4050]);
        assert_eq!(worst_path(&netlist, &timing, &wire, 0).len(), 6);
        timing.pin_delays.launch[out] = Some(2.5);
        let (_, longest) = path_criticality(&netlist, &timing, &wire);
        assert_eq!(longest, vec![4550]);
        let path = worst_path(&netlist, &timing, &wire, 0);
        let got: Vec<(usize, bool, f64)> = path
            .iter()
            .map(|s| (s.instance, netlist.pins[s.pin].output, s.arrival))
            .collect();
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!((got[0].0, got[0].1, got[1].0), (2, true, 3), "{got:?}");
        assert!((got[0].2 - 2.5).abs() < 1e-9 && (got[1].2 - 4.55).abs() < 1e-9);
    }

    /// **A `Through` input with a setup of its own ends paths too, and still
    /// passes them on** — a distributed RAM's write address, which its shape
    /// reads at as well. The chain with 1.0, 0.5 and 2.0 ns connections, its
    /// third cell clocked and its input given a setup: at 2.5 ns that input is
    /// the latest endpoint (1.9 + 2.5 = 4.4 ns, four pins traced), the last
    /// cell's 4.05 still timed through it, and the connection into it has the
    /// endpoint's slack (5 - 2.5 - 1.9 = 0.6) rather than the path's through
    /// it (0.95); at 0.1 the last cell's 4.05 is the latest again, the input an
    /// endpoint at 2.0; with none it is no endpoint. Would catch a `Through`
    /// pin's own setup ignored (one endpoint, 4.05), taken in place of its
    /// passing paths on (the last cell's endpoint lost), the required times
    /// set from one and not the least of the two (0.95), or every `Through`
    /// input taken for an endpoint; would not catch a RAM's pin given the
    /// setup wrongly, which `xray::timing`'s tests hold.
    #[test]
    fn a_through_input_with_its_own_setup_ends_paths_too() {
        let (_, netlist, _, mut timing) = timed_chain();
        let mut wire = vec![0.0; netlist.pins.len()];
        for (signal, delay) in netlist.signals.iter().zip([1.0, 0.5, 2.0]) {
            wire[signal.sinks[0]] = delay;
        }
        let input = netlist.signals[1].sinks[0];
        let last = netlist.signals[2].sinks[0];
        timing.domain[2] = PathDomain::Clock(0);
        let ends = |timing: &PlaceTiming| -> Vec<(usize, f64)> {
            endpoint_arrivals(&netlist, timing, &wire)
                .into_iter()
                .map(|(pin, _, at, _)| (pin, (at * 1000.0).round() / 1000.0))
                .collect()
        };
        assert!(!timing.ends_at(input));
        assert_eq!(ends(&timing), vec![(last, 4.05)], "no setup, no endpoint");
        timing.pin_delays.capture = vec![None; netlist.pins.len()];
        timing.pin_delays.capture[input] = Some(2.5);
        assert!(timing.ends_at(input));
        assert_eq!(ends(&timing), vec![(input, 4.4), (last, 4.05)]);
        let (_, longest) = path_criticality(&netlist, &timing, &wire);
        assert_eq!(longest, vec![4400]);
        let path = worst_path(&netlist, &timing, &wire, 0);
        assert_eq!(path.len(), 4, "{path:?}");
        assert_eq!(path.last().map(|s| s.pin), Some(input));
        let (_, slack, _) = path_slack(&netlist, &timing, &wire);
        assert!((slack[input] - 0.6).abs() < 1e-9, "{}", slack[input]);
        timing.pin_delays.capture[input] = Some(0.1);
        assert_eq!(ends(&timing), vec![(input, 2.0), (last, 4.05)]);
        let (_, slack, _) = path_slack(&netlist, &timing, &wire);
        assert!((slack[input] - 0.95).abs() < 1e-9, "{}", slack[input]);
        assert_eq!(worst_path(&netlist, &timing, &wire, 0).len(), 6);
    }

    /// **Late paths are the late endpoints' own.** The chain of 5 ns, in
    /// time at 1.0, 0.5 and 2.0 ns of connection (4.05 ns) and late at
    /// 3.0 each (9.55 ns): in time it has none, late it has its one
    /// endpoint's, the same path [`worst_path`] traces. Would catch an
    /// endpoint in time listed or a late one left out, or the path traced
    /// differently from the worst one; would not catch the order of
    /// several late endpoints, which one endpoint cannot show.
    #[test]
    fn late_paths_are_the_late_endpoints_own() {
        let (_, netlist, _, timing) = timed_chain();
        let mut wire = vec![0.0; netlist.pins.len()];
        for (signal, delay) in netlist.signals.iter().zip([1.0, 0.5, 2.0]) {
            wire[signal.sinks[0]] = delay;
        }
        assert!(late_paths(&netlist, &timing, &wire, 0, usize::MAX).is_empty());
        for signal in &netlist.signals {
            wire[signal.sinks[0]] = 3.0;
        }
        let late = late_paths(&netlist, &timing, &wire, 0, usize::MAX);
        assert_eq!(late.len(), 1);
        assert_eq!(late[0].1, worst_path(&netlist, &timing, &wire, 0));
        // Allowed its domain's one period of 5 ns.
        assert!((late[0].0 - 5.0).abs() < 1e-9, "{late:?}");
        assert!(
            (late[0].1.last().unwrap().arrival - 9.55).abs() < 1e-9,
            "{late:?}"
        );
        assert!(late_paths(&netlist, &timing, &wire, 0, 0).is_empty());
    }

    /// **A path is critical against the latest path of its own group.**
    /// One domain of 10 ns, two paths: a pad launched at 9.5 ns — an
    /// input delay — reaching a register over 0.5 ns, late by its 0.1 ns
    /// setup; and a register path through two tables of 10 ns each, 20.7
    /// ns in all. Against the domain's latest path the pad's connection
    /// has 10.6 ns of slack and a criticality near one half; against the
    /// latest path from a pad, which it is, it has none and is fully
    /// critical. The register path is fully critical either way. Would
    /// catch the groups merged back into one (the pad's connection near
    /// a half), or a group seeded from the wrong starts (the pad's path
    /// not found at all); would not catch a pad that is not an `io`
    /// instance, which is the netlist's to say.
    #[test]
    fn a_path_is_critical_against_the_latest_of_its_own_group() {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut chain = |kinds: &[&str]| {
            let first_signal = netlist.signals.len();
            for (i, kind) in kinds.iter().enumerate() {
                let instance = netlist.instances.len();
                let mut pins = Vec::new();
                if i > 0 {
                    let pin = netlist.pins.len();
                    netlist.pins.push(NetPin {
                        instance,
                        port: "I".to_owned(),
                        bit: 0,
                        role: "i".to_owned(),
                        output: false,
                        signal: Some(first_signal + i - 1),
                        constant: None,
                    });
                    netlist.signals[first_signal + i - 1].sinks.push(pin);
                    pins.push(pin);
                }
                if i + 1 < kinds.len() {
                    let pin = netlist.pins.len();
                    netlist.pins.push(NetPin {
                        instance,
                        port: "O".to_owned(),
                        bit: 0,
                        role: "o".to_owned(),
                        output: true,
                        signal: Some(first_signal + i),
                        constant: None,
                    });
                    netlist.signals.push(Signal {
                        name: format!("s{}", first_signal + i),
                        driver: Some(pin),
                        sinks: Vec::new(),
                    });
                    pins.push(pin);
                }
                netlist.instances.push(Instance {
                    cell: CellId::from_index(instance),
                    name: format!("c{instance}"),
                    primitive: kind.to_uppercase(),
                    kind: (*kind).to_owned(),
                    pins,
                    pin: None,
                });
            }
        };
        chain(&["io", "ff"]);
        chain(&["ff", "lut", "lut", "ff"]);
        let pins = netlist
            .pins
            .iter()
            .map(
                |pin| match (netlist.instances[pin.instance].kind.as_str(), pin.output) {
                    ("lut", _) => PinTiming::Through,
                    (_, true) => PinTiming::Start,
                    (_, false) => PinTiming::End,
                },
            )
            .collect();
        let timing = PlaceTiming {
            pins,
            cell: vec![0.0, 0.0, 0.0, 10.0, 10.0, 0.0],
            launch: vec![9.5, 0.0, 0.3, 0.0, 0.0, 0.0],
            capture: vec![0.0, 0.1, 0.0, 0.0, 0.0, 0.1],
            domain: vec![
                PathDomain::Clock(0),
                PathDomain::Clock(0),
                PathDomain::Clock(0),
                PathDomain::Untimed,
                PathDomain::Untimed,
                PathDomain::Clock(0),
            ],
            periods: vec![10.0],
            wire: (0.0, 0.0, 0.0),
            rounds: 1,
            weight: 1.0,
            exponent: 1,
            reaches: Vec::new(),
            cycles: Vec::new(),
            untimed_from: Vec::new(),
            untimed_to: Vec::new(),
            frozen: vec![false; 6],
            pin_domain: Vec::new(),
            pin_delays: PinDelays::default(),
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
            between: Betweens::default(),
        };
        let mut wire = vec![0.0; netlist.pins.len()];
        wire[netlist.signals[0].sinks[0]] = 0.5;
        for signal in &netlist.signals[1..] {
            wire[signal.sinks[0]] = 0.1;
        }
        let (critical, longest) = path_criticality(&netlist, &timing, &wire);
        assert_eq!(longest, vec![20700]);
        let pad = critical[netlist.signals[0].sinks[0]];
        assert!(
            (pad - 1.0).abs() < 1e-9,
            "the pad's connection: {critical:?}"
        );
        for signal in &netlist.signals[1..] {
            let c = critical[signal.sinks[0]];
            assert!((c - 1.0).abs() < 1e-9, "{critical:?}");
        }
    }

    /// **Each pad's own latest path is reported, in and out.** A pad
    /// launched at 9.5 ns reaching a register over 0.5 ns with a 0.1 ns
    /// setup — 10.1 ns of a 10 ns period — and a register launching at
    /// 0.3 ns into an output pad over 2.0 ns with 3.0 ns before its edge:
    /// 5.3 ns; the same pad's enable, over 0.5 ns, on its own at 3.8 ns;
    /// and the same three ends from `endpoint_arrivals`. Would catch the capture time left off, a pad's
    /// direction mistaken, a pad or endpoint reported that has no path,
    /// or an output pad's pins folded into one; would not catch an
    /// input pad timed from every start rather than its own, since no
    /// other path here reaches its register, nor a pad whose paths cross
    /// domains, which are not timed.
    #[test]
    fn each_pads_own_latest_path_is_reported_in_and_out() {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut connect = |driver_kind: &str, sink_kind: &str| {
            let signal = netlist.signals.len();
            let a = netlist.instances.len();
            for (instance, kind, output) in [(a, driver_kind, true), (a + 1, sink_kind, false)] {
                let pin = netlist.pins.len();
                netlist.pins.push(NetPin {
                    instance,
                    port: "P".to_owned(),
                    bit: 0,
                    role: if output { "o" } else { "i" }.to_owned(),
                    output,
                    signal: Some(signal),
                    constant: None,
                });
                netlist.instances.push(Instance {
                    cell: CellId::from_index(instance),
                    name: format!("c{instance}"),
                    primitive: kind.to_uppercase(),
                    kind: kind.to_owned(),
                    pins: vec![pin],
                    pin: None,
                });
            }
            netlist.signals.push(Signal {
                name: format!("s{signal}"),
                driver: Some(netlist.pins.len() - 2),
                sinks: vec![netlist.pins.len() - 1],
            });
        };
        connect("io", "ff");
        connect("ff", "io");
        // A second input on the output pad, an enable, from the same
        // register over less wire.
        let enable = netlist.pins.len();
        netlist.pins.push(NetPin {
            instance: 3,
            port: "T".to_owned(),
            bit: 0,
            role: "i".to_owned(),
            output: false,
            signal: Some(1),
            constant: None,
        });
        netlist.instances[3].pins.push(enable);
        netlist.signals[1].sinks.push(enable);
        let pins = netlist
            .pins
            .iter()
            .map(|pin| {
                if pin.output {
                    PinTiming::Start
                } else {
                    PinTiming::End
                }
            })
            .collect();
        let timing = PlaceTiming {
            pins,
            cell: vec![0.0; 4],
            launch: vec![9.5, 0.0, 0.3, 0.0],
            capture: vec![0.0, 0.1, 0.0, 3.0],
            domain: vec![PathDomain::Clock(0); 4],
            periods: vec![10.0],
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
            pin_delays: PinDelays::default(),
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
            between: Betweens::default(),
        };
        let mut wire = vec![0.0; netlist.pins.len()];
        wire[netlist.signals[0].sinks[0]] = 0.5;
        wire[netlist.signals[1].sinks[0]] = 2.0;
        wire[enable] = 0.5;
        let pads = pad_paths(&netlist, &timing, &wire);
        assert_eq!(pads.len(), 3, "{pads:?}");
        let into = pads.iter().find(|p| p.inward).unwrap();
        assert_eq!((into.instance, into.pin), (0, None));
        assert!((into.latest - 10.1).abs() < 1e-9 && (into.required - 10.0).abs() < 1e-9);
        // Out, each input pin on its own: the data at 5.3 ns, the enable
        // at 0.3 + 0.5 + 3.0.
        let data = netlist.signals[1].sinks[0];
        for (pin, want) in [(data, 5.3), (enable, 3.8)] {
            let out = pads.iter().find(|p| p.pin == Some(pin)).unwrap();
            assert!(!out.inward && out.instance == 3, "{pads:?}");
            assert!((out.latest - want).abs() < 1e-9, "{pads:?}");
        }
        // The same three ends, as endpoints: the register's at 10.1 ns and
        // the output pad's at 5.3 and 3.8, each against the 10 ns period.
        let mut ends = endpoint_arrivals(&netlist, &timing, &wire);
        ends.sort_by_key(|e| e.0);
        let got: Vec<(usize, f64, f64)> = ends.iter().map(|e| (e.0, e.2, e.3)).collect();
        let want = [
            (netlist.signals[0].sinks[0], 10.1, 10.0),
            (netlist.signals[1].sinks[0], 5.3, 10.0),
            (enable, 3.8, 10.0),
        ];
        assert_eq!(got.len(), 3, "{got:?}");
        for (g, w) in got.iter().zip(want) {
            assert_eq!(g.0, w.0);
            assert!(
                (g.1 - w.1).abs() < 1e-9 && (g.2 - w.2).abs() < 1e-9,
                "{got:?}"
            );
        }
    }

    /// **Criticality is against the longest path when it is past the
    /// period.** The chain split at its third cell, which ends one path
    /// and starts another: cells 0, 1, 2 at columns 0, 3, 4 make 1.25 ns,
    /// cells 2, 3 at 4 and 9 make 1.05 ns, and the period is 0.5. Both are
    /// late; against the period both would be fully critical, and on the
    /// Husky Plus thousands of connections were, a path two ns late
    /// weighed as heavily as the read path to the USB pins. Against the
    /// longest, the first path is 1 and the second `1 - 0.2 / 1.25`. Would
    /// catch the normalisation back on the period (the second is 1 too);
    /// would not catch a domain whose longest path is wrongly computed,
    /// which the test above pins.
    #[test]
    fn criticality_is_against_the_longest_path_past_the_period() {
        let (graph, netlist, placement, mut timing) = timed_chain();
        for (index, pin) in netlist.pins.iter().enumerate() {
            if pin.instance == 2 {
                timing.pins[index] = if pin.output {
                    PinTiming::Start
                } else {
                    PinTiming::End
                };
            }
        }
        timing.domain[2] = PathDomain::Clock(0);
        timing.launch[2] = 0.3;
        timing.capture[2] = 0.05;
        timing.periods = vec![0.5];
        let order = timing_order(&netlist, &timing);
        let (critical, round) = estimate_timing(&netlist, &graph, &placement, &timing, &order);
        assert_eq!(round.longest_ps, vec![1250]);
        let into = |instance: usize| {
            netlist.instances[instance]
                .pins
                .iter()
                .copied()
                .find(|p| !netlist.pins[*p].output)
                .unwrap()
        };
        assert!(
            (critical.pins[into(1)] - 1.0).abs() < 1e-9,
            "{:?}",
            critical.pins
        );
        assert!(
            (critical.pins[into(2)] - 1.0).abs() < 1e-9,
            "{:?}",
            critical.pins
        );
        let second = 1.0 - 0.2 / 1.25;
        assert!(
            (critical.pins[into(3)] - second).abs() < 1e-9,
            "{:?}",
            critical.pins
        );
    }

    /// **A period met is weighed against the longest path when asked.** The
    /// chain split as above, 1.25 ns and 1.05, at a period of 5 ns: against
    /// the period, the latest path's connections are `1 - 3.75 / 5`, a
    /// quarter, which a router's exponent of 2 makes a sixteenth; with
    /// `against_longest`, 1 and the second path `1 - 0.2 / 1.25`, as if the
    /// period were missed. The router asks for it: on the timing corpus a
    /// design the model said met its period routed its latest `clk_usb` path
    /// as slack and took a detour of 590 ps that Vivado's timer counts. Would
    /// catch the flag ignored (a quarter) or applied without being asked (the
    /// placer's analysis changed); would not catch a router that does not pass
    /// it, which `the_router_weighs_a_met_period_against_the_longest_path`
    /// (`route`) holds.
    #[test]
    fn a_met_period_is_weighed_against_the_longest_path_when_asked() {
        let (graph, netlist, placement, mut timing) = timed_chain();
        for (index, pin) in netlist.pins.iter().enumerate() {
            if pin.instance == 2 {
                timing.pins[index] = if pin.output {
                    PinTiming::Start
                } else {
                    PinTiming::End
                };
            }
        }
        timing.domain[2] = PathDomain::Clock(0);
        timing.launch[2] = 0.3;
        timing.capture[2] = 0.05;
        timing.periods = vec![5.0];
        let wire = estimated_wire(&netlist, &graph, &placement, &timing);
        let into = |instance: usize| {
            netlist.instances[instance]
                .pins
                .iter()
                .copied()
                .find(|p| !netlist.pins[*p].output)
                .unwrap()
        };
        let (period, _, longest) = path_slack_against(&netlist, &timing, &wire, false);
        assert_eq!(longest, vec![1250]);
        assert!((period[into(1)] - 0.25).abs() < 1e-9, "{period:?}");
        assert_eq!(path_slack(&netlist, &timing, &wire).0, period);
        let (against, slack, _) = path_slack_against(&netlist, &timing, &wire, true);
        assert!((against[into(1)] - 1.0).abs() < 1e-9, "{against:?}");
        assert!((against[into(2)] - 1.0).abs() < 1e-9, "{against:?}");
        assert!(
            (against[into(3)] - (1.0 - 0.2 / 1.25)).abs() < 1e-9,
            "{against:?}"
        );
        assert!(slack[into(1)].abs() < 1e-9, "{slack:?}");
    }

    /// **A multicycle path is weighed against its own group's latest.**
    /// The chain split as above, period 0.5: the first path 1.25 ns in
    /// one period, the second 1.05 ns in the two its end is given, so
    /// 0.05 ns late. Against the domain's latest, 1.25 ns, it had 2.5 ns
    /// to arrive in and came out with no criticality at all; on the Husky
    /// Plus that let a slow FIFO's two-period bank read, in a domain whose
    /// single-period paths ran to 15 ns, wander to 22.9 ns of its 20.8
    /// and lose every capture. Against the latest of the paths given
    /// several periods, it is 1, and the single-period path is still 1.
    /// Would catch multicycle ends timed against the single-period paths
    /// again; would not catch two multicycle paths of different counts
    /// sharing a group, which this does not separate.
    #[test]
    fn a_multicycle_path_is_weighed_against_its_own_groups_latest() {
        let (graph, netlist, placement, mut timing) = timed_chain();
        for (index, pin) in netlist.pins.iter().enumerate() {
            if pin.instance == 2 {
                timing.pins[index] = if pin.output {
                    PinTiming::Start
                } else {
                    PinTiming::End
                };
            }
        }
        timing.domain[2] = PathDomain::Clock(0);
        timing.launch[2] = 0.3;
        timing.capture[2] = 0.05;
        timing.periods = vec![0.5];
        timing.cycles = vec![1, 1, 1, 2];
        let order = timing_order(&netlist, &timing);
        let (critical, round) = estimate_timing(&netlist, &graph, &placement, &timing, &order);
        assert_eq!(round.longest_ps, vec![1250]);
        let into = |instance: usize| {
            netlist.instances[instance]
                .pins
                .iter()
                .copied()
                .find(|p| !netlist.pins[*p].output)
                .unwrap()
        };
        for instance in [1, 2, 3] {
            assert!(
                (critical.pins[into(instance)] - 1.0).abs() < 1e-9,
                "{instance}: {:?}",
                critical.pins
            );
        }
    }

    /// **An input reaches only the outputs its mask names.** The same
    /// chain, with the middle cell's input marked as reaching none of its
    /// outputs: there is no path from the first cell to the last, so the
    /// longest path is nothing and no connection is critical; with the
    /// mask reaching its one output, it is the 2.05 ns above. Would catch
    /// the forward pass or the backward pass ignoring the mask (the path
    /// or the slack would come back); would not catch a wrong mask, which
    /// is `xray::timing`'s to compute and test.
    #[test]
    fn an_input_reaches_only_the_outputs_its_mask_names() {
        let (graph, netlist, placement, mut timing) = timed_chain();
        let order = timing_order(&netlist, &timing);
        let input = netlist.instances[1]
            .pins
            .iter()
            .copied()
            .find(|p| !netlist.pins[*p].output)
            .unwrap();
        timing.reaches = vec![u8::MAX; netlist.pins.len()];
        timing.reaches[input] = 0;
        let (critical, round) = estimate_timing(&netlist, &graph, &placement, &timing, &order);
        assert_eq!(round.longest_ps, vec![0]);
        assert!(
            critical.pins.iter().all(|c| *c == 0.0),
            "{:?}",
            critical.pins
        );
        timing.reaches[input] = 1;
        let (_, round) = estimate_timing(&netlist, &graph, &placement, &timing, &order);
        assert_eq!(round.longest_ps, vec![2050]);
    }

    /// **A critical connection pulls, and a slack one does not.**
    /// Weights are sixteenths of a tile of box: criticality 0 is nothing,
    /// 1 is `16 * weight`, and half is `16 * weight / 8` at an exponent of
    /// three. Would catch the exponent or the weight dropped, and a slack
    /// connection pulling (the placement would no longer be the
    /// wirelength one where nothing is critical).
    #[test]
    fn a_connections_pull_grows_with_its_criticality() {
        let (_, _, _, timing) = timed_chain();
        assert_eq!(
            connection_weights(&[0.0, 1.0, 0.5], &timing),
            vec![0, 128, 16]
        );
    }

    #[test]
    fn focused_connections_keep_half_the_previous_extra_weight() {
        let mut extra = [0; 3];
        let mut weights = [0, 16, 128];
        focus_weights(&mut weights, &[0.0, 0.5, 1.0], &mut extra);
        assert_eq!(weights, [0, 16, 896]);
        weights = [128, 16, 0];
        focus_weights(&mut weights, &[1.0, 0.5, 0.0], &mut extra);
        assert_eq!(weights, [896, 16, 384]);
    }

    #[test]
    fn the_solver_finds_the_obvious_answer() {
        // Two nodes pulled to 0 and 10 with a spring between them settle
        // at the thirds.
        let mut a = Sparse::new(2);
        a.add(0, 0, 2.0);
        a.add(1, 1, 2.0);
        a.add(0, 1, -1.0);
        a.add(1, 0, -1.0);
        let x = solve(&a, &[0.0, 10.0], 100);
        assert!((x[0] - 10.0 / 3.0).abs() < 1e-9, "{x:?}");
        assert!((x[1] - 20.0 / 3.0).abs() < 1e-9, "{x:?}");
        assert_eq!(solve(&Sparse::new(0), &[], 10), Vec::<f64>::new());
        assert!(Sparse::new(0).is_empty());
    }

    /// One driver and `n` sinks: a clock net's shape, with nothing else in
    /// the design to confuse the measurement.
    fn fan_out(n: usize) -> Netlist {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: vec![Signal {
                name: "net".to_owned(),
                driver: None,
                sinks: Vec::new(),
            }],
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        for i in 0..=n {
            let instance = netlist.instances.len();
            let pin = netlist.pins.len();
            let output = i == 0;
            netlist.pins.push(NetPin {
                instance,
                port: if output { "O" } else { "I0" }.to_owned(),
                bit: 0,
                role: if output { "o" } else { "i0" }.to_owned(),
                output,
                signal: Some(0),
                constant: None,
            });
            if output {
                netlist.signals[0].driver = Some(pin);
            } else {
                netlist.signals[0].sinks.push(pin);
            }
            netlist.instances.push(Instance {
                cell: CellId::from_index(i),
                name: format!("lut{i}"),
                primitive: "L".to_owned(),
                kind: "lut".to_owned(),
                pins: vec![pin],
                pin: None,
            });
        }
        netlist
    }

    /// **A move costs what the cells it moves have on them, not what the
    /// nets they are on have on them.** The guard on [`Spans`], counted
    /// rather than timed.
    ///
    /// This is the regression that cost the most: the annealer worked out a
    /// move's cost by reading every pin of every signal it touched, twice,
    /// so a design with a thousand-sink clock net paid a thousand pin reads
    /// per move. `usb_host_target.v` read 84.5 **billion** pin positions to
    /// place 4304 cells, which was 489 of its 694 seconds.
    ///
    /// A number of seconds cannot be asserted — CI runs on slower machines —
    /// so this compares two placements in one process. Both have the same
    /// number of cells and the same number of moves to make; one net has
    /// eight sinks and the other two hundred. If the cost of a move scales
    /// with fan-out, the second does twenty-five times the reading. What it
    /// must do is **the same**: a bounding box kept per column and per row
    /// is updated by the pins that moved and by nothing else.
    ///
    /// What it would catch: any return to recomputing a signal's bounding
    /// box from its pins inside the move loop, which is the shape of the
    /// bug and not a particular number. What it would **not** catch: a
    /// bounding box that is updated cheaply and *wrongly* — that is
    /// `the_annealers_boxes_agree_with_a_full_recount`'s job.
    /// **With [`PlaceOptions::best_round`] the placement is the one of its
    /// earliest estimate, and without a better round than the last it is the
    /// last's, cell for cell.** A chain of forty tables on a 7 by 7 grid,
    /// every fifth a register, three rounds of a short anneal, 24 seeds, each
    /// placed both ways.
    /// Where a round is kept it is not the first estimate (the wirelength
    /// placement's) nor the last, its estimate is the earlier of the two,
    /// and the placement returned estimates to exactly that figure; where
    /// none is, the two placements are the same and estimate to the last
    /// figure.
    ///
    /// Would catch the wrong round's placement returned, a later estimate
    /// kept over an earlier, the wirelength placement kept, and the option
    /// changing a placement it had no better round for; and the option
    /// doing nothing, since one seed of these has a last round later than
    /// its second and the test fails if none does. Would not catch the
    /// option being worth having: that was measured on `h264_dpb`
    /// (`docs/fpga-xray.md`), not here.
    #[test]
    fn the_best_round_is_the_placement_kept() {
        let (arch, graph) = grid(7, 7);
        let netlist = chain(40);
        let mut pins = vec![PinTiming::Through; netlist.pins.len()];
        // Every fifth table is a register: five paths end to end, which a
        // round can only shorten one of at another's cost.
        let mut domain = vec![PathDomain::Untimed; 40];
        for (index, pin) in netlist.pins.iter().enumerate() {
            if pin.instance % 5 == 0 || pin.instance == 39 {
                pins[index] = if pin.output {
                    PinTiming::Start
                } else {
                    PinTiming::End
                };
                domain[pin.instance] = PathDomain::Clock(0);
            }
        }
        let (_, _, _, small) = timed_chain();
        let timing = PlaceTiming {
            pins,
            cell: vec![0.1; 40],
            launch: vec![0.3; 40],
            capture: vec![0.05; 40],
            domain,
            rounds: 3,
            frozen: vec![false; 40],
            ..small
        };
        let order = timing_order(&netlist, &timing);
        let estimate = |placement: &Placement, report: &PlacementReport| {
            let local = PlaceTiming {
                local: report.local.clone(),
                ..timing.clone()
            };
            estimate_timing(&netlist, &graph, placement, &local, &order)
                .1
                .longest_ps
        };
        let mut kept = 0;
        for seed in 1..=24 {
            let placed = |best_round: bool, focus_rounds| {
                let options = PlaceOptions {
                    seed,
                    moves_per_temperature: Some(60),
                    max_temperatures: 5,
                    timing: Some(timing.clone()),
                    best_round,
                    focus_rounds,
                    ..PlaceOptions::default()
                };
                place(&netlist, &arch, &graph, &Constraints::default(), &options).expect("it fits")
            };
            let (last, last_report) = placed(false, 0);
            let (best, report) = placed(true, 0);
            let (focused, longer) = placed(true, 3);
            assert_eq!(longer.timing.len(), timing.rounds as usize + 4);
            assert!(longer.timing.starts_with(&report.timing), "seed {seed}");
            assert!(estimate(&focused, &longer) <= estimate(&best, &report));
            assert_eq!(last_report.kept_round, None);
            assert_eq!(report.timing, last_report.timing, "seed {seed}");
            let figures = &report.timing;
            let chosen = report.kept_round.unwrap_or(figures.len() - 1);
            assert_eq!(
                figures[chosen].longest_ps[0],
                figures[1..]
                    .iter()
                    .map(|round| round.longest_ps[0])
                    .min()
                    .unwrap(),
                "seed {seed}"
            );
            match report.kept_round {
                None => {
                    assert_eq!(best, last, "seed {seed}");
                    assert_eq!(
                        estimate(&best, &report),
                        figures.last().unwrap().longest_ps,
                        "seed {seed}"
                    );
                }
                Some(round) => {
                    kept += 1;
                    assert!(
                        round >= 1 && round + 1 < figures.len(),
                        "seed {seed}: {round}"
                    );
                    assert!(
                        figures[round].longest_ps[0] < figures.last().unwrap().longest_ps[0],
                        "seed {seed}: {figures:?}"
                    );
                    assert!(
                        figures[1..]
                            .iter()
                            .all(|f| f.longest_ps[0] >= figures[round].longest_ps[0]),
                        "seed {seed}: {figures:?}"
                    );
                    assert_eq!(
                        estimate(&best, &report),
                        figures[round].longest_ps,
                        "seed {seed}"
                    );
                }
            }
        }
        eprintln!("{kept} of 24 seeds kept a round that was not the last");
        assert!(kept > 0, "no seed had a round later than one before it");
    }

    /// **A wire curve bends where it says.** Up to its knee each tile adds
    /// `near`, past it `far`, and a wide signal `wide` a tile on top.
    #[test]
    fn a_wire_curve_bends_at_its_knee() {
        let curve = WireCurve {
            base: 0.5,
            near: 0.25,
            knee: 2,
            far: 0.125,
            wide: 0.0625,
        };
        assert_eq!(curve.delay(0, false), 0.5);
        assert_eq!(curve.delay(2, false), 1.0);
        assert_eq!(curve.delay(6, false), 1.5);
        assert_eq!(curve.delay(6, true), 1.875);
    }

    /// **The curve is the estimate's and not the weights'.** The five
    /// register-to-register paths of [`the_best_round_is_the_placement_kept`],
    /// placed with and without a [`WireCurve`] that bends hard at one tile:
    /// the same placement, because the rounds weigh their connections by the
    /// line either way, and estimates that are the curve's. Would catch the
    /// curve leaking into the criticalities, which moved cells and cost the
    /// corpus a sixth more placement time for no earlier route
    /// (`docs/fpga-placement.md`, "An estimate that bends"); would not catch a
    /// curve fitted wrong, which is a measurement and not a rule.
    #[test]
    fn the_curve_changes_the_estimate_and_not_the_placement() {
        let (arch, graph) = grid(7, 7);
        let netlist = chain(40);
        let mut pins = vec![PinTiming::Through; netlist.pins.len()];
        let mut domain = vec![PathDomain::Untimed; 40];
        for (index, pin) in netlist.pins.iter().enumerate() {
            if pin.instance % 5 == 0 || pin.instance == 39 {
                pins[index] = if pin.output {
                    PinTiming::Start
                } else {
                    PinTiming::End
                };
                domain[pin.instance] = PathDomain::Clock(0);
            }
        }
        let (_, _, _, small) = timed_chain();
        let timing = PlaceTiming {
            pins,
            cell: vec![0.1; 40],
            launch: vec![0.3; 40],
            capture: vec![0.05; 40],
            domain,
            rounds: 3,
            frozen: vec![false; 40],
            ..small
        };
        let curve = WireCurve {
            base: timing.wire.0,
            near: timing.wire.1 * 2.0,
            knee: 1,
            far: timing.wire.1 / 8.0,
            wide: 0.0,
        };
        let placed = |wire_curve: Option<WireCurve>| {
            let options = PlaceOptions {
                moves_per_temperature: Some(60),
                max_temperatures: 5,
                timing: Some(timing.clone()),
                wire_curve,
                ..PlaceOptions::default()
            };
            place(&netlist, &arch, &graph, &Constraints::default(), &options).expect("it fits")
        };
        let (line, line_report) = placed(None);
        let (bent, report) = placed(Some(curve));
        assert_eq!(bent, line);
        assert_ne!(report.timing, line_report.timing);
        let local = PlaceTiming {
            local: report.local.clone(),
            ..timing.clone()
        };
        let order = timing_order(&netlist, &local);
        let last = estimate_timing_by(&netlist, &graph, &bent, &local, &order, Some(&curve)).1;
        assert_eq!(report.timing.last().unwrap().longest_ps, last.longest_ps);
    }

    /// **A timing round that moves nothing ends the rounds.** The chain of
    /// [`timed_chain`] placed with three timing rounds and every cell
    /// frozen, so no round can move one: the first round's anneal leaves
    /// the placement as it found it, and the next would start from the
    /// same placement with the same weights. Two estimates are reported,
    /// the round's and the last, where all three rounds made four. On an
    /// Apple II for the Basys 3 the second and third rounds did exactly
    /// this and were 40 % of the placement's time. Would catch the rounds
    /// run regardless again; would not catch a round that changes the
    /// placement being taken for one that does not, since no cell here
    /// can move.
    #[test]
    fn a_timing_round_that_moves_nothing_ends_the_rounds() {
        let (arch, graph) = grid(10, 1);
        let (_, netlist, _, mut timing) = timed_chain();
        timing.rounds = 3;
        timing.frozen = vec![true; 4];
        let options = PlaceOptions {
            moves_per_temperature: Some(200),
            max_temperatures: 4,
            timing: Some(timing),
            ..PlaceOptions::default()
        };
        let (_, report) =
            place(&netlist, &arch, &graph, &Constraints::default(), &options).expect("it fits");
        assert_eq!(report.timing.len(), 2, "{:?}", report.timing);
    }

    /// **The timing rounds anneal at their own effort when given one.** The
    /// five register paths of [`the_best_round_is_the_placement_kept`] placed
    /// at an effort of 4 throughout and with the rounds at 1: the second
    /// tries fewer moves, and its last step, a round's, no more than an
    /// effort of 1 offers. Would catch `PlaceOptions::round_effort` not
    /// reaching the rounds, or reaching the wirelength stage too (whose steps
    /// would then be the shorter); would not catch what an effort is worth,
    /// which `docs/fpga-placement.md` measures.
    #[test]
    fn the_timing_rounds_anneal_at_their_own_effort() {
        let (arch, graph) = grid(7, 7);
        let netlist = chain(40);
        let mut pins = vec![PinTiming::Through; netlist.pins.len()];
        let mut domain = vec![PathDomain::Untimed; 40];
        for (index, pin) in netlist.pins.iter().enumerate() {
            if pin.instance % 5 == 0 || pin.instance == 39 {
                pins[index] = if pin.output {
                    PinTiming::Start
                } else {
                    PinTiming::End
                };
                domain[pin.instance] = PathDomain::Clock(0);
            }
        }
        let (_, _, _, small) = timed_chain();
        let timing = PlaceTiming {
            pins,
            cell: vec![0.1; 40],
            launch: vec![0.3; 40],
            capture: vec![0.05; 40],
            domain,
            rounds: 2,
            frozen: vec![false; 40],
            ..small
        };
        let placed = |round_effort: Option<usize>| {
            let options = PlaceOptions {
                move_effort: 4,
                max_temperatures: 3,
                timing: Some(timing.clone()),
                round_effort,
                ..PlaceOptions::default()
            };
            place(&netlist, &arch, &graph, &Constraints::default(), &options)
                .expect("it fits")
                .1
        };
        let same = placed(None);
        let quick = placed(Some(1));
        let first = same.schedule.first().expect("it annealed");
        assert_eq!(quick.schedule.first(), Some(first));
        assert!(
            quick.moves.0 < same.moves.0,
            "{:?} {:?}",
            quick.moves,
            same.moves
        );
        let last = quick.schedule.last().expect("a round annealed");
        assert!(last.tried <= moves_for(40, 1) as u64, "{last:?}");
        assert!(same.schedule.last().unwrap().tried > moves_for(40, 1) as u64);
    }

    #[test]
    fn a_move_costs_the_cells_it_moves_and_not_the_fan_out_of_their_nets() {
        let (arch, graph) = grid(16, 16);
        let options = PlaceOptions {
            // The same number of moves either way, so the only thing that
            // can differ is what one move costs.
            moves_per_temperature: Some(2_000),
            max_temperatures: 4,
            ..PlaceOptions::default()
        };
        let cost_per_move = |sinks: usize| -> f64 {
            let netlist = fan_out(sinks);
            let (_, report) =
                place(&netlist, &arch, &graph, &Constraints::default(), &options).expect("it fits");
            assert!(
                report.moves.0 > 1_000,
                "the annealer ran: {:?}",
                report.moves
            );
            report.work.cost_pins as f64 / report.moves.0 as f64
        };
        let narrow = cost_per_move(8);
        let wide = cost_per_move(200);
        assert!(
            wide < 4.0 * narrow,
            "a move on a 200-sink net costs {wide:.1} pin read(s) against {narrow:.1} on an \
             8-sink one, which is the fan-out being read again per move"
        );
    }

    /// The bounding boxes the annealer keeps are the ones a full recount
    /// gives, which is what makes [`Spans`] a speed-up and not a different
    /// cost function.
    ///
    /// It is the other half of the test above: that one says the update is
    /// cheap, this one says it is right. Without it a box that was updated
    /// wrongly would still be fast, and the placer would quietly be
    /// optimising something else.
    #[test]
    fn the_annealers_boxes_agree_with_a_full_recount() {
        let (arch, graph) = grid(8, 8);
        let netlist = chain(12);
        let (placement, report) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::default(),
            &PlaceOptions::default(),
        )
        .expect("it fits");
        let spans = Spans::new(&netlist, &graph, &placement);
        for signal in 0..netlist.signals.len() {
            assert_eq!(
                spans.hpwl_of(signal),
                signal_hpwl(&netlist, &graph, &placement, signal),
                "signal {signal}"
            );
        }
        assert_eq!(spans.total(), hpwl(&netlist, &graph, &placement));
        assert_eq!(report.hpwl_after, spans.total());
    }

    /// Two global buffers and four tables reading them, on a row of
    /// `width` tiles: `gb0` at 0 and `gb1` at 1 drive `c0` and `c1`, and
    /// `lut2` to `lut5`, at 2 to 5, read what `reads` gives them.
    fn clocked_row(width: u32, reads: [&[usize]; 4]) -> (RoutingGraph, Netlist, Placement) {
        let (_, graph) = grid(width, 1);
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let none: &[usize] = &[];
        let reads = [none, none, reads[0], reads[1], reads[2], reads[3]];
        for (i, read) in reads.iter().enumerate() {
            let mut pins = Vec::new();
            if i < 2 {
                let pin = netlist.pins.len();
                netlist.pins.push(NetPin {
                    instance: i,
                    port: "O".to_owned(),
                    bit: 0,
                    role: "o".to_owned(),
                    output: true,
                    signal: Some(i),
                    constant: None,
                });
                netlist.signals.push(Signal {
                    name: format!("c{i}"),
                    driver: Some(pin),
                    sinks: Vec::new(),
                });
                pins.push(pin);
            }
            for (n, signal) in read.iter().enumerate() {
                let pin = netlist.pins.len();
                netlist.pins.push(NetPin {
                    instance: i,
                    port: format!("I{n}"),
                    bit: 0,
                    role: format!("i{n}"),
                    output: false,
                    signal: Some(*signal),
                    constant: None,
                });
                netlist.signals[*signal].sinks.push(pin);
                pins.push(pin);
            }
            netlist.instances.push(Instance {
                cell: CellId::from_index(i),
                name: if i < 2 {
                    format!("gb{i}")
                } else {
                    format!("lut{i}")
                },
                primitive: "L".to_owned(),
                kind: if i < 2 { "gb" } else { "lut" }.to_owned(),
                pins,
                pin: None,
            });
        }
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for i in 0..6u32 {
            let site = graph.sites.iter().position(|s| s.tile == (i, 0)).unwrap();
            placement.place(i as usize, site);
        }
        (graph, netlist, placement)
    }

    /// **A clock region is charged for each clock past its lines, a clock
    /// once however many of its cells read it, and a move's change is
    /// what a recount gives.** [`clocked_row`] in two regions, tiles 0-2
    /// and 3-5, of one line each: the first is asked for `c0`, the second
    /// for `c1` and `c0`, one past (`lut2` reads `c0`, `lut3` `c1`, `lut4`
    /// both, `lut5` `c0`). A swap that leaves that, one that
    /// puts the first region past too, and a move that takes a clock out
    /// of the second, each priced against a fresh count and undone. The global buffers read nothing and are
    /// not counted. Would catch a clock counted per reader rather than
    /// once, a region's last reader leaving without the clock leaving
    /// with it, and an undo that leaves the count behind; would not catch
    /// a fabric's regions drawn wrongly (`tests/fpga_xray.rs` reads the
    /// real ones), nor show that the anneal moves cells out of a region
    /// that is over, which the part showed.
    #[test]
    fn a_clock_region_is_charged_for_each_clock_past_its_lines() {
        let (graph, netlist, mut placement) = clocked_row(6, [&[0], &[1], &[0, 1], &[0]]);
        let regions = vec![0, 0, 0, 1, 1, 1];
        let mut churn = Churn::new(&netlist, &graph, &placement);
        churn.clocks = ClockLoad::new(&netlist, &graph, &placement, &regions, 1);
        assert_eq!(churn.clocks.clocks, vec![1, 2]);
        assert_eq!(churn.clocks.over, 1);
        let start = churn.total(&placement);
        let site = |x: u32| graph.sites.iter().position(|s| s.tile == (x, 0)).unwrap();
        // (move, regions' clocks after it)
        let moves: Vec<(Move, Vec<u32>)> = vec![
            // `lut2` and `lut3` trade: `c1` comes to the first, `c0` stays
            // in the second through `lut5`.
            (vec![(2, site(3)), (3, site(2))], vec![1, 2]),
            // `lut2` and `lut4`: the first now has both, and so does the
            // second, through `lut3` and `lut5`.
            (vec![(2, site(4)), (4, site(2))], vec![2, 2]),
            // `lut3` and `lut4` trade with the buffers: `c1` leaves the
            // second region, whose last readers of it they were, and a
            // buffer arriving adds nothing.
            (
                vec![(3, site(0)), (0, site(3)), (4, site(1)), (1, site(4))],
                vec![2, 1],
            ),
        ];
        for (m, clocks) in &moves {
            let before = churn.total(&placement);
            let delta = apply(&mut churn, &mut placement, m);
            let after = churn.total(&placement);
            assert_eq!(delta, after as f64 - before as f64, "{m:?}");
            let fresh = ClockLoad::new(&netlist, &graph, &placement, &regions, 1);
            assert_eq!(churn.clocks.clocks, fresh.clocks, "{m:?}");
            assert_eq!(churn.clocks.over, fresh.over, "{m:?}");
            assert_eq!(&fresh.clocks, clocks, "{m:?}");
            undo(&mut churn, &mut placement);
            assert_eq!(churn.total(&placement), start, "{m:?} undone");
            assert_eq!(churn.clocks.clocks, vec![1, 2], "{m:?} undone");
        }
        // With no regions there is no charge.
        let none = ClockLoad::new(&netlist, &graph, &placement, &[], 1);
        assert_eq!(none.cost(), 0);
    }

    /// **A clock is taken out of a full region by moving its readers to
    /// one with room** (`relieve_clock_regions`). [`clocked_row`] on eight
    /// tiles in three regions of one line, 0-2, 3-5 and 6-7, the last
    /// empty: the second is asked for `c1` (`lut3`, `lut5`) and `c0`
    /// (`lut4`). `c0` has the fewer readers there, and `lut4` cannot go to
    /// the first region, which carries `c0` but is full, so it goes to the
    /// nearest site of the third, 6. Then a fourth table reading both
    /// clocks, which no region with one line can take, stays where it is.
    /// Would catch the pass moving the clock of more readers, sending a
    /// reader to a region without room, or moving one whose clocks fit
    /// nowhere; would not catch a move that is legal here and illegal on a
    /// fabric's real sites, which `SiteRules` is for.
    #[test]
    fn a_full_regions_clock_moves_out_with_its_readers() {
        let free = |netlist: &Netlist| -> Vec<Placeable> {
            (0..netlist.instances.len())
                .map(|_| Placeable {
                    fixed: None,
                    region: None,
                    macro_index: None,
                    allowed: None,
                    soft: false,
                })
                .collect()
        };
        let options = PlaceOptions {
            clock_regions: vec![0, 0, 0, 1, 1, 1, 2, 2],
            clock_region_lines: 1,
            ..PlaceOptions::default()
        };
        for (reads, moved, at) in [
            ([&[0][..], &[1], &[0], &[1]], 1, Some(6)),
            ([&[0][..], &[1], &[0, 1], &[1]], 0, None),
        ] {
            let (graph, netlist, mut placement) = clocked_row(8, reads);
            let info = free(&netlist);
            let mut sites_by_kind: BTreeMap<String, Vec<usize>> = BTreeMap::new();
            for (site, s) in graph.sites.iter().enumerate() {
                sites_by_kind.entry(s.kind.clone()).or_default().push(site);
            }
            let shared = SiteRules::find(&netlist, &graph);
            let n = relieve_clock_regions(
                &netlist,
                &graph,
                &info,
                &sites_by_kind,
                &shared,
                &options,
                &mut placement,
            );
            assert_eq!(n, moved, "{reads:?}");
            let lut4 = placement.site_of(4).map(|s| graph.sites[s].tile.0);
            assert_eq!(lut4, Some(at.unwrap_or(4)), "{reads:?}");
            let load = ClockLoad::new(&netlist, &graph, &placement, &options.clock_regions, 1);
            assert_eq!(load.over, u64::from(moved == 0), "{reads:?}");
        }
    }

    /// **A move's cost change is what the cost changed by, pull
    /// included.** The timed chain, its boxes weighted as a timing round
    /// weights them and every connection pulling: moves of one cell and
    /// swaps of two, each of whose deltas must equal the difference of the
    /// recounted totals, and each undone to the total it started from.
    /// Would catch a connection priced only on one side of the move (its
    /// driver's or its sink's), a connection counted twice when both ends
    /// move, and an undo that leaves the pull behind; would not catch a
    /// pull that is consistent and wrong, which the weights' own test is
    /// for.
    #[test]
    fn a_moves_cost_change_includes_the_pull() {
        let (graph, netlist, mut placement, _) = timed_chain();
        let mut churn = Churn::new(&netlist, &graph, &placement);
        churn.spans.weigh(&vec![16; netlist.signals.len()]);
        let mut weight = vec![0; netlist.pins.len()];
        for (index, pin) in netlist.pins.iter().enumerate() {
            if !pin.output {
                weight[index] = 40 + 10 * u32::try_from(index).unwrap();
            }
        }
        churn.pull = Pull::new(&netlist, &weight);
        let start = churn.total(&placement);
        let site = |x: u32| graph.sites.iter().position(|s| s.tile == (x, 0)).unwrap();
        let moves: Vec<Move> = vec![
            vec![(1, site(8))],
            vec![(0, site(5)), (3, site(0))],
            vec![(2, site(9)), (3, site(4))],
            vec![(1, site(1)), (2, site(2))],
        ];
        for m in &moves {
            let before = churn.total(&placement);
            let delta = apply(&mut churn, &mut placement, m);
            let after = churn.total(&placement);
            assert_eq!(delta, after as f64 - before as f64, "{m:?}");
            undo(&mut churn, &mut placement);
            assert_eq!(churn.total(&placement), start, "{m:?} undone");
        }
    }

    #[test]
    fn legalisation_gives_every_cell_its_own_site() {
        let (arch, graph) = grid(4, 4);
        let netlist = chain(6);
        let (placement, report) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .unwrap();
        assert_eq!(placement.placed(), 6);
        let mut sites: Vec<usize> = (0..6).map(|i| placement.site_of(i).unwrap()).collect();
        sites.sort_unstable();
        sites.dedup();
        assert_eq!(sites.len(), 6, "two cells share a site");
        assert_eq!(report.usage, vec![("lut".to_owned(), 6, 16)]);
        // A chain of six on a four by four grid routes to a short path.
        assert!(report.hpwl_after <= report.hpwl_before, "{report:?}");
        assert!(report.hpwl_after <= 8, "{}", report.to_text());
        assert!(report.to_text().contains("6 of 16 lut sites"));
    }

    #[test]
    fn a_design_that_does_not_fit_says_so() {
        let (arch, graph) = grid(2, 2);
        let netlist = chain(9);
        let err = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .unwrap_err();
        assert_eq!(
            err,
            PlaceError::NoSites {
                kind: "lut".to_owned(),
                needed: 9,
                available: 4,
            }
        );
        assert!(err.to_string().contains("needs 9 `lut` site(s)"));
    }

    #[test]
    fn a_region_confines_what_it_matches() {
        use crate::fpga::{Origin, Region, RegionAssignment};
        use crate::source::{SourceMap, Span};

        let (arch, graph) = grid(6, 6);
        let netlist = chain(4);
        let mut sources = SourceMap::new();
        let file = sources.add("c.rcf", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut constraints = Constraints::new();
        constraints.regions.push(Region {
            name: "corner".to_owned(),
            x0: 4,
            y0: 4,
            x1: 5,
            y1: 5,
            span,
        });
        constraints.region_assignments.push(RegionAssignment {
            pattern: "lut*".to_owned(),
            region: "corner".to_owned(),
            span,
            origin: Origin::File,
        });
        let (placement, report) = place(
            &netlist,
            &arch,
            &graph,
            &constraints,
            &PlaceOptions::default(),
        )
        .unwrap();
        for i in 0..4 {
            let (x, y) = graph.sites[placement.site_of(i).unwrap()].tile;
            assert!((4..=5).contains(&x) && (4..=5).contains(&y), "({x}, {y})");
        }
        assert_eq!(report.confined, 4);

        // One more cell than the region holds is reported as such.
        let netlist = chain(5);
        let err = place(
            &netlist,
            &arch,
            &graph,
            &constraints,
            &PlaceOptions::default(),
        )
        .unwrap_err();
        assert_eq!(
            err,
            PlaceError::RegionTooSmall {
                region: "corner".to_owned(),
                kind: "lut".to_owned(),
                needed: 5,
                available: 4,
            }
        );
        assert!(err.to_string().contains("region `corner` holds 4"));
    }

    /// **A region's cells are seated first when the usual order leaves them
    /// no site.** Every site of a 6 by 6 grid taken, and six of the cells
    /// held to a corner of six sites: it places, the six in the corner.
    /// Seated by target position alone, cells with no region take corner
    /// sites first and the region's own find none, which stopped the Husky
    /// Plus's build with its shared FIFO's block RAMs given a region three
    /// times their number; `place` then seats again with the region's cells
    /// first. Would catch that second attempt dropped or made the same as
    /// the first; would not catch the first attempt made region-first
    /// always, which places this as well (and which placed the Husky Plus's
    /// logic analyser worse, measured on the part, not here).
    #[test]
    fn a_regions_cells_are_seated_before_free_ones() {
        use crate::fpga::{Origin, Region, RegionAssignment};
        use crate::source::{SourceMap, Span};

        let (arch, graph) = grid(6, 6);
        let netlist = chain(36);
        let mut sources = SourceMap::new();
        let file = sources.add("c.rcf", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut constraints = Constraints::new();
        constraints.regions.push(Region {
            name: "corner".to_owned(),
            x0: 4,
            y0: 3,
            x1: 5,
            y1: 5,
            span,
        });
        // `lut0`'s neighbours in the chain, which sit far from the corner.
        for name in ["lut0", "lut1", "lut2", "lut3", "lut4", "lut5"] {
            constraints.region_assignments.push(RegionAssignment {
                pattern: name.to_owned(),
                region: "corner".to_owned(),
                span,
                origin: Origin::File,
            });
        }
        let (placement, _) = place(
            &netlist,
            &arch,
            &graph,
            &constraints,
            &PlaceOptions::default(),
        )
        .unwrap();
        for i in 0..6 {
            let (x, y) = graph.sites[placement.site_of(i).unwrap()].tile;
            assert!(
                (4..=5).contains(&x) && (3..=5).contains(&y),
                "lut{i} at ({x}, {y})"
            );
        }
    }

    /// A long move answers as a scan of it would. The cells it moves leave
    /// sites that others may arrive at, a site it passes over keeps its
    /// occupant, and a cell it moves no longer holds the site it left. Would
    /// catch the sorted lookup getting any of those wrong, which the place and
    /// route tests do not: they passed with its last line inverted.
    #[test]
    fn a_long_move_is_read_as_a_scan_of_it_would_read_it() {
        let mut placement = Placement::new(40, 60);
        for instance in 0..40 {
            placement.place(instance, instance);
        }
        // Instances 0..12 each move on by one: 11 and below still end up
        // somewhere another of them left, 12 is left by nobody.
        let moving: Vec<(usize, usize)> = (0..12).rev().map(|i| (i, i + 1)).collect();
        assert!(moving.len() > SHORT_MOVE);
        let mut by_site: Vec<(usize, usize)> = moving.iter().map(|(i, s)| (*s, *i)).collect();
        by_site.sort_unstable();
        let mut by_instance: Vec<usize> = moving.iter().map(|(i, _)| *i).collect();
        by_instance.sort_unstable();
        for site in 0..60 {
            assert_eq!(
                occupant_after(&placement, &moving, &by_site, &by_instance, site),
                occupant_after(&placement, &moving, &[], &[], site),
                "site {site}"
            );
        }
        assert_eq!(occupant_after(&placement, &moving, &[], &[], 0), None);
        assert_eq!(occupant_after(&placement, &moving, &[], &[], 1), Some(0));
        assert_eq!(occupant_after(&placement, &moving, &[], &[], 30), Some(30));
        assert_eq!(occupant_after(&placement, &moving, &[], &[], 50), None);
    }

    #[test]
    fn an_rloc_macro_keeps_its_shape() {
        use crate::fpga::{Origin, Rloc};
        use crate::source::{SourceMap, Span};

        let (arch, graph) = grid(6, 6);
        let netlist = chain(3);
        let mut sources = SourceMap::new();
        let file = sources.add("c.rcf", "").unwrap();
        let span = Span::new(file, 0, 0);
        let mut constraints = Constraints::new();
        for (index, (dx, dy)) in [(0, 0), (1, 0), (2, 0)].into_iter().enumerate() {
            constraints.rlocs.push(Rloc {
                pattern: format!("lut{index}"),
                dx,
                dy,
                group: Some("row".to_owned()),
                span,
                origin: Origin::File,
            });
        }
        let (placement, report) = place(
            &netlist,
            &arch,
            &graph,
            &constraints,
            &PlaceOptions::default(),
        )
        .unwrap();
        assert_eq!(report.macros, (1, 3));
        let tiles: Vec<(u32, u32)> = (0..3)
            .map(|i| graph.sites[placement.site_of(i).unwrap()].tile)
            .collect();
        assert_eq!(tiles[1].0, tiles[0].0 + 1);
        assert_eq!(tiles[2].0, tiles[0].0 + 2);
        assert_eq!(tiles[0].1, tiles[1].1);
        assert_eq!(tiles[0].1, tiles[2].1);
    }

    /// A fabric with a carry chain in miniature: each tile has a lookup
    /// table and a carry element whose propagate pin **is** the table's
    /// output wire, and whose carry in is fed only from the carry out of
    /// the tile one row down (`dy = +1`), the way `tileconn` joins a
    /// 7-series `CIN` to the `COUT_N` below it. Two other lookup tables
    /// per tile are free-standing.
    fn chained(width: u32, height: u32) -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("t", "test", width, height);
        let mut tile = TileType::new("logic", "logic_tile", 4, 4);
        for name in ["i", "o", "j", "q", "cin", "cout"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        let mut lut = BelDecl::new("lut", "lut");
        lut.pins.push(("i0".to_owned(), WireRef::local("i")));
        lut.pins.push(("o".to_owned(), WireRef::local("o")));
        tile.bels.push(lut);
        let mut other = BelDecl::new("lut2", "lut");
        other.pins.push(("i0".to_owned(), WireRef::local("j")));
        other.pins.push(("o".to_owned(), WireRef::local("q")));
        tile.bels.push(other);
        let mut carry = BelDecl::new("cy", "carry");
        carry.pins.push(("p0".to_owned(), WireRef::local("o")));
        carry.pins.push(("ci".to_owned(), WireRef::local("cin")));
        carry.pins.push(("co3".to_owned(), WireRef::local("cout")));
        tile.bels.push(carry);
        tile.pips.push(PipDecl {
            from: WireRef::at("cout", 0, 1),
            to: WireRef::local("cin"),
            bits: Vec::new(),
        });
        arch.tile_types.push(tile);
        for y in 0..height {
            for x in 0..width {
                arch.set_tile(x, y, 0);
            }
        }
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// `n` carry elements chained `co3` to `ci`, each with its own lookup
    /// table on `p0`.
    fn carry_chain(n: usize) -> Netlist {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let pin = |netlist: &mut Netlist, instance, role: &str, output, signal: usize| {
            let index = netlist.pins.len();
            netlist.pins.push(NetPin {
                instance,
                port: role.to_owned(),
                bit: 0,
                role: role.to_owned(),
                output,
                signal: Some(signal),
                constant: None,
            });
            if output {
                netlist.signals[signal].driver = Some(index);
            } else {
                netlist.signals[signal].sinks.push(index);
            }
            netlist.instances[instance].pins.push(index);
        };
        for k in 0..n {
            for (name, kind) in [(format!("lut{k}"), "lut"), (format!("cy{k}"), "carry")] {
                netlist.instances.push(Instance {
                    cell: CellId::from_index(netlist.instances.len()),
                    name,
                    primitive: kind.to_owned(),
                    kind: kind.to_owned(),
                    pins: Vec::new(),
                    pin: None,
                });
            }
            netlist.signals.push(Signal {
                name: format!("s{k}"),
                driver: None,
                sinks: Vec::new(),
            });
            let s = netlist.signals.len() - 1;
            pin(&mut netlist, 2 * k, "o", true, s);
            pin(&mut netlist, 2 * k + 1, "p0", false, s);
            if k > 0 {
                netlist.signals.push(Signal {
                    name: format!("c{k}"),
                    driver: None,
                    sinks: Vec::new(),
                });
                let c = netlist.signals.len() - 1;
                pin(&mut netlist, 2 * (k - 1) + 1, "co3", true, c);
                pin(&mut netlist, 2 * k + 1, "ci", false, c);
            }
        }
        netlist
    }

    /// **Dedicated wiring is read off the graph and obeyed.** Nothing here
    /// names a carry chain: the placer finds that `p0` can be reached only
    /// from the lookup table of the same tile and `ci` only from the `co3`
    /// one row down, and keeps the whole chain rigid through legalisation
    /// and annealing.
    ///
    /// Would catch: the walk stopping too early or too late, the relation
    /// inverted (the chain stacked downwards), the annealer moving one
    /// member of the group on its own, and a group that fits nowhere being
    /// reported as a part that ran out of sites. Would not catch: a real
    /// fabric whose dedicated path is longer than `DEDICATED_WALK` wires —
    /// the 7-series one is four, which `tests/fpga_xray_carry.rs`
    /// exercises, and the ECP5's is five, which
    /// `tests/fpga_trellis.rs` does.
    #[test]
    fn dedicated_wiring_holds_a_chain_together() {
        let (arch, graph) = chained(4, 6);
        let netlist = carry_chain(4);
        let (placement, report) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .unwrap();
        assert_eq!(report.dedicated, 1, "one group");
        assert_eq!(report.macros, (1, 8));
        let site = |i: usize| &graph.sites[placement.site_of(i).unwrap()];
        for k in 0..4 {
            assert_eq!(
                site(2 * k).tile,
                site(2 * k + 1).tile,
                "lut{k} beside cy{k}"
            );
            assert_eq!(
                site(2 * k).bel,
                "lut",
                "lut{k} on the table whose output is p0"
            );
            if k > 0 {
                let (below, here) = (site(2 * k - 1).tile, site(2 * k + 1).tile);
                assert_eq!(here.0, below.0, "the chain leaves its column");
                assert_eq!(here.1 + 1, below.1, "cy{k} is not one row up");
            }
        }
        // And a chain too tall for the fabric is refused, not bent — with
        // the rigid group's own error and not "the part is full", because
        // this fabric has 24 carry sites and the chain wants 7 of them.
        let netlist = carry_chain(7);
        let error = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .expect_err("a seven-tall chain on a six-tall die");
        match &error {
            PlaceError::NoDedicatedRun {
                members,
                others,
                available,
                ..
            } => {
                assert_eq!(*members, 14, "seven carries and their seven tables");
                assert_eq!(others.len(), 8, "the others, eight of them named");
                assert!(
                    others.iter().any(|o| o.ends_with("(carry)")),
                    "the others name their kinds: {others:?}"
                );
                assert_eq!(*available, 24, "and the part is nowhere near full");
            }
            other => panic!("the rigid group reported `{other}` instead"),
        }
        // A design with no dedicated wiring makes no group at all.
        let (arch, graph) = grid(4, 4);
        let (_, report) = place(
            &chain(6),
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .unwrap();
        assert_eq!(report.dedicated, 0);
    }

    /// **A macro displaces the single cells in its way, which take the sites
    /// it leaves.** A chain of four on [`chained`]'s first column, and four
    /// single lookup tables on the second's `lut` bels, which are the ones
    /// a chain's tables must take: without `displace` the chain has nowhere
    /// to go in the second column, and with it the move is the chain's
    /// eight members there and the four tables on the four `lut` sites the
    /// chain leaves, legal and made without a clash.
    ///
    /// Would catch: a displaced cell left on a member's site (a clash when
    /// the move is made), one sent to a site of another kind or to a site a
    /// member takes, a fixed cell or another macro's displaced, and the
    /// option changing a move it does not ask for. Would not catch a
    /// displacement the rules of a real slice refuse: [`SiteRules`] judges
    /// that, as it judges every other move.
    #[test]
    fn a_macro_displaces_the_single_cells_in_its_way() {
        let (_, graph) = chained(2, 4);
        let mut netlist = carry_chain(4);
        for k in 0..4 {
            netlist.instances.push(Instance {
                cell: CellId::from_index(netlist.instances.len()),
                name: format!("single{k}"),
                primitive: "lut".to_owned(),
                kind: "lut".to_owned(),
                pins: Vec::new(),
                pin: None,
            });
        }
        let sites_by_kind = kinds_of(&graph);
        let mut info: Vec<Placeable> = (0..netlist.instances.len())
            .map(|_| Placeable {
                fixed: None,
                region: None,
                macro_index: None,
                allowed: None,
                soft: false,
            })
            .collect();
        let macros = build_clusters(
            &netlist,
            &graph,
            &sites_by_kind,
            &mut info,
            0,
            false,
            &mut Vec::new(),
        );
        assert_eq!(macros.len(), 1, "the chain is one macro");
        let mut shared = SiteRules::find(&netlist, &graph);
        shared.contain(&netlist, &info, &macros);
        let site = |x: u32, y: u32, bel: &str| {
            graph
                .sites
                .iter()
                .position(|s| s.tile == (x, y) && s.bel == bel)
                .unwrap()
        };
        // The chain bottom-up in column 0, cy0 on the top row as
        // `dedicated_wiring_holds_a_chain_together` finds it stacked.
        let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
        for k in 0..4u32 {
            let y = 3 - k;
            placement.place(2 * k as usize, site(0, y, "lut"));
            placement.place(2 * k as usize + 1, site(0, y, "cy"));
            placement.place(8 + k as usize, site(1, y, "lut"));
        }
        let m = &macros[0];
        let anchor = graph.sites[placement.site_of(m.anchor).unwrap()].tile;
        let mut scratch = MoveScratch::default();
        let mut find = |displace: bool, placement: &mut Placement| {
            let lifted: Vec<(usize, usize)> = m
                .members
                .iter()
                .map(|(i, _, _)| (*i, placement.site_of(*i).unwrap()))
                .collect();
            for (i, _) in &lifted {
                placement.unplace(*i);
            }
            let found = macro_sites(
                &netlist,
                &graph,
                &info,
                m,
                &sites_by_kind,
                &shared,
                placement,
                1,
                anchor.1,
                displace,
                &mut scratch,
            );
            for (i, s) in &lifted {
                placement.place(*i, *s);
            }
            found
        };
        assert_eq!(find(false, &mut placement), None, "nowhere free to go");
        let found = find(true, &mut placement).expect("the chain's sites, held");
        let whole = displaced(&netlist, &graph, &info, &shared, &placement, found)
            .expect("the tables have the chain's sites to go to");
        assert_eq!(whole.len(), 12, "eight members and four tables");
        for (instance, to) in &whole {
            let tile = graph.sites[*to].tile;
            if *instance < 8 {
                assert_eq!(tile.0, 1, "a member goes to the second column");
            } else {
                assert_eq!(
                    (tile.0, graph.sites[*to].bel.as_str()),
                    (0, "lut"),
                    "a table goes where a member's table was"
                );
            }
        }
        let mut churn = Churn::new(&netlist, &graph, &placement);
        apply(&mut churn, &mut placement, &whole);
        assert_eq!(placement.clash(), None);
        assert_eq!(placement.placed(), 12);
    }

    /// **A connection a dedicated group makes on its own wiring is marked
    /// local, and the estimate charges it [`PlaceTiming::local_wire`].** On
    /// [`chained`], every connection of [`carry_chain`] is the fabric's own,
    /// each table's `o` to its carry's `p0` and each `co3` to the next `ci`,
    /// so every input pin is local and no output is; the plain chain of
    /// [`chain`] on [`grid`] has none. In [`timed_chain`], the connection
    /// from the second cell to the third, a tile apart, costs the line's
    /// 0.3 ns unmarked, the figure given, nothing, when it is marked local,
    /// and the line again with no figure, which is the legacy model. A
    /// flip-flop a table or a carry registers is marked by
    /// `a_flip_flop_that_registers_a_carry_joins_its_macro` and
    /// `a_lookup_table_takes_the_flip_flops_it_feeds_on_one_control_set`.
    ///
    /// Would catch the links' sink pins not recorded (no pin local), a
    /// group's every pin marked (the outputs too), a connection through the
    /// interconnect marked, and the estimate ignoring the mark or applying
    /// it without a figure. Would not catch a fabric whose dedicated wire
    /// has a delay of its own: that the 7-series' have none is Vivado's
    /// timer's reading, `xray::timing`'s.
    #[test]
    fn a_dedicated_connection_costs_its_own_figure_in_the_estimate() {
        let (arch, graph) = chained(4, 6);
        let netlist = carry_chain(4);
        let (_, report) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .unwrap();
        assert_eq!(report.local.len(), netlist.pins.len());
        for (index, pin) in netlist.pins.iter().enumerate() {
            assert_eq!(
                report.local[index], !pin.output,
                "{}.{}",
                netlist.instances[pin.instance].name, pin.role
            );
        }
        let (arch, graph) = grid(4, 4);
        let (_, report) = place(
            &chain(6),
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .unwrap();
        assert!(report.local.iter().all(|local| !local));

        let (graph, netlist, placement, mut timing) = timed_chain();
        let into_third = *netlist.instances[2]
            .pins
            .iter()
            .find(|p| !netlist.pins[**p].output)
            .unwrap();
        let line = estimated_wire(&netlist, &graph, &placement, &timing);
        assert!((line[into_third] - 0.3).abs() < 1e-9, "{line:?}");
        timing.local = vec![false; netlist.pins.len()];
        timing.local[into_third] = true;
        let unfigured = estimated_wire(&netlist, &graph, &placement, &timing);
        assert_eq!(unfigured, line, "no figure, the line");
        timing.local_wire = Some(0.0);
        let local = estimated_wire(&netlist, &graph, &placement, &timing);
        for (pin, (was, now)) in line.iter().zip(&local).enumerate() {
            let want = if pin == into_third { 0.0 } else { *was };
            assert!((now - want).abs() < 1e-9, "pin {pin}: {now} for {want}");
        }
    }

    /// **A register the clock reaches later launches later and must settle
    /// later, and the anneal charges a critical connection from a later
    /// site to an earlier one.** [`timed_chain`] with the clock 0.1 ns late
    /// everywhere and 0.3 at its first cell's site: [`PlaceTiming::skew_from`]
    /// gives the first cell and the last, in the clock's domain, 0.3 and 0.1,
    /// and the cells between, in none, nothing; the path's end moves 0.2 ns
    /// later; the clock 0.3 at the last cell instead moves it 0.2 earlier. [`Pull`] charges the connection
    /// from the first cell to the second, of weight 10, its distance and, with
    /// the clock 2.5 tiles of wire later at the first cell's site, those 2.5
    /// tiles; with the clock later at the second cell's, its distance alone.
    ///
    /// Would catch the skew left out of the launch or the capture, applied
    /// with its sign wrong, given to a cell in no clock's domain, or taken
    /// from the wrong site; and the pull charging the difference both ways or
    /// not at all. Would not catch the figures being wrong, which are
    /// Vivado's (`xray::timing::XC7A100T_CLOCK` and `XC7A35T_CLOCK`).
    #[test]
    fn a_later_clock_launches_later_and_the_pull_charges_its_fall() {
        let (graph, netlist, placement, mut timing) = timed_chain();
        let order = timing_order(&netlist, &timing);
        let end = |timing: &PlaceTiming| {
            let wire = estimated_wire(&netlist, &graph, &placement, timing);
            analyse_paths(&netlist, timing, &order, &wire).1.longest_ps[0]
        };
        let none = end(&timing);
        let site = |instance: usize| placement.site_of(instance).unwrap();
        // Every site 0.1 ns late, the first cell's 0.3.
        timing.clock = vec![0.1; graph.sites.len()];
        timing.clock[site(0)] = 0.3;
        timing.skew_from(&placement);
        let (late, base) = (f64::from(0.3f32), f64::from(0.1f32));
        assert_eq!(timing.skew, vec![late, 0.0, 0.0, base]);
        assert_eq!(end(&timing), none + 200);
        timing.clock[site(0)] = 0.1;
        timing.clock[site(3)] = 0.3;
        timing.skew_from(&placement);
        assert_eq!(timing.skew, vec![base, 0.0, 0.0, late]);
        assert_eq!(end(&timing), none - 200);
        timing.clock.clear();
        timing.skew_from(&placement);
        assert!(timing.skew.is_empty(), "no figures, no skew");

        let tiles: Vec<(u32, u32)> = graph.sites.iter().map(|s| s.tile).collect();
        let into = |instance: usize| {
            *netlist.instances[instance]
                .pins
                .iter()
                .find(|p| !netlist.pins[**p].output)
                .unwrap()
        };
        let mut weight = vec![0u32; netlist.pins.len()];
        weight[into(1)] = 10;
        let mut pull = Pull::new(&netlist, &weight);
        // The first cell at column 0, the second at 3.
        assert_eq!(pull.cost_of(&tiles, &placement, into(1)), 30);
        pull.clock = vec![0.0; graph.sites.len()];
        pull.clock[site(0)] = 2.5;
        assert_eq!(pull.cost_of(&tiles, &placement, into(1)), 30 + 25);
        pull.clock[site(0)] = 0.0;
        pull.clock[site(1)] = 2.5;
        assert_eq!(
            pull.cost_of(&tiles, &placement, into(1)),
            30,
            "rising is free"
        );
    }

    /// **A path between two clock regions is charged the pessimism Vivado's
    /// timer keeps on it, and a path inside one is not.** A register at
    /// column 0 of a row of ten drives two registers, at columns 1 and 2;
    /// the clock regions are 0 at columns 0 and 1, and at column 2 region 0,
    /// then 1 (the other half of the row), then 2 (another row), with
    /// [`PlaceTiming::region_margin`] 0.06 and 0.07 ns. The register at
    /// column 2 arrives 0.75 ns after the clock, 0.81 and 0.82; the one at
    /// column 1 at 0.65 throughout, in every one of [`endpoint_arrivals`],
    /// [`analyse_paths`]' longest, [`worst_path`] and the slack
    /// [`path_slack_against`] gives each connection against the longest:
    /// 0.17 ns for the near register's beside the far one's 0.82. No margin,
    /// or no regions, is the arrival with none.
    ///
    /// Would catch the margin not charged, charged to a path inside one
    /// region, the row's two figures swapped, a launch's region taken for its
    /// capture's, and the views mixed so that an endpoint reads another
    /// region's arrivals (the near register's slack 0.10). Would not catch
    /// the figures being wrong, which are Vivado's
    /// (`xray::timing::REGION_MARGIN`), nor a fabric's regions numbered
    /// otherwise than `xray::Fabric::clock_regions` numbers them.
    #[test]
    fn a_path_between_clock_regions_keeps_the_clocks_pessimism() {
        let (_, graph) = grid(10, 1);
        let mut netlist = chain(2);
        let pin = netlist.pins.len();
        netlist.pins.push(NetPin {
            instance: 2,
            port: "I0".to_owned(),
            bit: 0,
            role: "i0".to_owned(),
            output: false,
            signal: Some(0),
            constant: None,
        });
        netlist.signals[0].sinks.push(pin);
        netlist.instances.push(Instance {
            cell: CellId::from_index(2),
            name: "lut2".to_owned(),
            primitive: "L".to_owned(),
            kind: "lut".to_owned(),
            pins: vec![pin],
            pin: None,
        });
        let site = |x: u32| graph.sites.iter().position(|s| s.tile == (x, 0)).unwrap();
        let mut placement = Placement::new(3, graph.sites.len());
        for x in 0..3u32 {
            placement.place(x as usize, site(x));
        }
        let (_, _, _, mut timing) = timed_chain();
        timing.pins = netlist
            .pins
            .iter()
            .map(|p| {
                if p.output {
                    PinTiming::Start
                } else {
                    PinTiming::End
                }
            })
            .collect();
        timing.cell = vec![0.0; 3];
        timing.launch = vec![0.3, 0.0, 0.0];
        timing.capture = vec![0.0, 0.05, 0.05];
        timing.domain = vec![PathDomain::Clock(0); 3];
        timing.frozen = vec![false; 3];
        let order = timing_order(&netlist, &timing);
        let wire = estimated_wire(&netlist, &graph, &placement, &timing);
        let into = |instance: usize| netlist.instances[instance].pins[0];
        let ends = |timing: &PlaceTiming| {
            let at = endpoint_arrivals(&netlist, timing, &wire);
            let of = |instance: usize| at.iter().find(|e| e.0 == into(instance)).unwrap().2;
            let longest = analyse_paths(&netlist, timing, &order, &wire).1.longest_ps[0];
            let worst = worst_path(&netlist, timing, &wire, 0)
                .last()
                .unwrap()
                .arrival;
            let (_, slack, _) = path_slack_against(&netlist, timing, &wire, true);
            (of(1), of(2), longest, worst, slack[into(1)], slack[into(2)])
        };
        let close = |got: f64, want: f64, what: &str| {
            assert!((got - want).abs() < 1e-9, "{what}: {got}, not {want}");
        };
        let check = |timing: &PlaceTiming, far: f64, far_ps: u64| {
            let (near_at, far_at, longest, worst, near_slack, far_slack) = ends(timing);
            close(near_at, 0.65, "the near register");
            close(far_at, far, "the far register");
            assert_eq!(longest, far_ps);
            close(worst, far, "the worst path's end");
            close(near_slack, far - 0.65, "the near register's slack");
            close(far_slack, 0.0, "the far register's slack");
        };
        check(&timing, 0.75, 750);
        timing.region_margin = (0.06, 0.07);
        timing.clock_region = vec![0; graph.sites.len()];
        timing.skew_from(&placement);
        check(&timing, 0.75, 750);
        timing.clock_region[site(2)] = 1;
        timing.skew_from(&placement);
        check(&timing, 0.81, 810);
        timing.clock_region[site(2)] = 2;
        timing.skew_from(&placement);
        check(&timing, 0.82, 820);
        // The launch in the other row, both captures charged.
        timing.clock_region[site(0)] = 4;
        timing.skew_from(&placement);
        let (near_at, far_at, ..) = ends(&timing);
        close(near_at, 0.72, "the near register, launched a row away");
        close(far_at, 0.82, "the far register, launched a row away");
        timing.region_margin = (0.0, 0.0);
        check(&timing, 0.75, 750);
        timing.region_margin = (0.06, 0.07);
        timing.clock_region.clear();
        timing.skew_from(&placement);
        assert!(timing.region.is_empty(), "no regions, none charged");
        check(&timing, 0.75, 750);
    }

    /// **A register launches when its site says, and the anneal charges a
    /// critical connection from a site whose register launches later.**
    /// [`timed_chain`], its first cell launching 0.25 ns after the clock:
    /// with [`PlaceTiming::bel_launch`] 0.5 at that cell's site and 1.0 at
    /// the last cell's, [`PlaceTiming::launch_from`] gives the first cell's
    /// outputs 0.5 and the path's end moves 0.25 ns later, and gives the last
    /// cell, which starts nothing, nothing; with no figures it gives none.
    /// [`Pull`] charges the connection from the first cell to the second, of
    /// weight 10, its distance and 2.5 tiles of later launch at the first
    /// cell's site, nothing for one at the second's, and the clock's arrival
    /// on top of the launch.
    ///
    /// Would catch the site's figure not used, given to a pin that starts
    /// nothing, kept with no figures; the pull charging a later launch at the
    /// sink, not at all, or in place of the clock's. Would not catch the
    /// figures being wrong (`xray::bel_launch`, Vivado's), nor whether the
    /// anneal then keeps a late launch off the `<L>5FF`s, which only a
    /// placement under Vivado's timer measures (`docs/fpga-vivado-parity.md`,
    /// "The other `MUX` outputs").
    #[test]
    fn a_register_launches_as_its_site_says_and_the_pull_charges_a_later_one() {
        let (graph, netlist, placement, mut timing) = timed_chain();
        timing.launch[0] = 0.25;
        let order = timing_order(&netlist, &timing);
        let end = |timing: &PlaceTiming| {
            let wire = estimated_wire(&netlist, &graph, &placement, timing);
            analyse_paths(&netlist, timing, &order, &wire).1.longest_ps[0]
        };
        let none = end(&timing);
        let site = |instance: usize| placement.site_of(instance).unwrap();
        timing.launch_from(&netlist, &placement);
        assert!(timing.pin_delays.launch.is_empty(), "no figures, none");
        timing.bel_launch = vec![f32::NAN; graph.sites.len()];
        timing.bel_launch[site(0)] = 0.5;
        timing.bel_launch[site(3)] = 1.0;
        timing.launch_from(&netlist, &placement);
        for (pin, p) in netlist.pins.iter().enumerate() {
            let want = (p.instance == 0).then_some(0.5);
            assert_eq!(timing.pin_delays.launch[pin], want, "pin {pin}");
        }
        assert_eq!(end(&timing), none + 250);

        let tiles: Vec<(u32, u32)> = graph.sites.iter().map(|s| s.tile).collect();
        let into = |instance: usize| {
            *netlist.instances[instance]
                .pins
                .iter()
                .find(|p| !netlist.pins[**p].output)
                .unwrap()
        };
        let mut weight = vec![0u32; netlist.pins.len()];
        weight[into(1)] = 10;
        let mut pull = Pull::new(&netlist, &weight);
        pull.launch = vec![0.0; graph.sites.len()];
        pull.launch[site(1)] = 2.5;
        assert_eq!(
            pull.cost_of(&tiles, &placement, into(1)),
            30,
            "the sink's site's launch is not this connection's"
        );
        pull.launch[site(0)] = 2.5;
        assert_eq!(pull.cost_of(&tiles, &placement, into(1)), 30 + 25);
        pull.clock = vec![0.0; graph.sites.len()];
        pull.clock[site(0)] = 2.5;
        assert_eq!(pull.cost_of(&tiles, &placement, into(1)), 30 + 50);
    }

    /// **A median move brings back a cell an anneal left far from what it
    /// connects to.** [`chain`] of six on a row of a hundred tiles, its cells
    /// at columns 0, 2, 4, 8 and 10 but the fourth, which is at 99. A cold
    /// anneal whose window is a tile and whose moves are few walks that cell
    /// a few dozen tiles at best; with [`PlaceOptions::median_moves`] one draw
    /// in [`DIRECTED_EVERY`] is from between its neighbours (4 to 8, the
    /// lower and upper medians of two boxes), and it ends there. And
    /// [`median_region`] itself: between the neighbours with the cell left
    /// out of its boxes, and out to the cell's own column when it is not.
    ///
    /// Would catch the median moves never drawn, drawn around the cell, the
    /// cell's own pin kept in its boxes (the region would reach 99), and the
    /// median taken of the wrong edges (a region of one column, which holds
    /// a neighbour, and the move a swap the cold walk refuses). Would not
    /// catch a share of median moves that helps one design and hurts
    /// another, which only the corpus's runs against Vivado's timer say.
    #[test]
    fn a_median_move_brings_a_stranded_cell_back() {
        let (_, graph) = grid(100, 1);
        let netlist = chain(6);
        let at = |x: u32| graph.sites.iter().position(|s| s.tile == (x, 0)).unwrap();
        let start = || {
            let mut placement = Placement::new(6, graph.sites.len());
            for (instance, x) in [0u32, 2, 4, 99, 8, 10].iter().enumerate() {
                placement.place(instance, at(*x));
            }
            placement
        };
        let spans = Spans::new(&netlist, &graph, &start());
        let churn = Churn::new(&netlist, &graph, &start());
        let region =
            median_region(&spans, &churn.carried, std::iter::once((3, (99, 0))), true).unwrap();
        assert_eq!((region.x0, region.x1), (4, 8));
        let kept =
            median_region(&spans, &churn.carried, std::iter::once((3, (99, 0))), false).unwrap();
        assert_eq!((kept.x0, kept.x1), (4, 99), "out to its own column, kept");
        let info: Vec<Placeable> = (0..6)
            .map(|_| Placeable {
                fixed: None,
                region: None,
                macro_index: None,
                allowed: None,
                soft: false,
            })
            .collect();
        let shared = SiteRules::find(&netlist, &graph);
        let column_of = |median_moves: bool| {
            let options = PlaceOptions {
                start_window: Some(1),
                start_acceptance: Some(0.01),
                max_temperatures: 2,
                moves_per_temperature: Some(120),
                stall_limit: 0,
                median_moves,
                ..PlaceOptions::default()
            };
            let mut placement = start();
            anneal(
                &netlist,
                &graph,
                &info,
                &[],
                &kinds_of(&graph),
                &shared,
                &options,
                &Weights::default(),
                &mut Rng::new(options.seed),
                &mut placement,
                &mut PlacementReport::default(),
            );
            graph.sites[placement.site_of(3).unwrap()].tile.0
        };
        let without = column_of(false);
        assert!(without > 40, "a tile at a time it walked to {without}");
        let with = column_of(true);
        assert!((5..=7).contains(&with), "drawn back to {with}");
    }

    /// [`chained`] with a flip-flop beside each carry that its sum `s0`
    /// reaches through the tile's own `dmux`, and that a `track` the
    /// interconnect drives reaches too: the link is local and preferred,
    /// not dedicated.
    fn chained_with_flip_flops(width: u32, height: u32) -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("t", "test", width, height);
        let mut tile = TileType::new("logic", "logic_tile", 4, 4);
        for name in [
            "i", "o", "j", "q", "cin", "cout", "sum", "dmux", "track", "clk",
        ] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        let mut lut = BelDecl::new("lut", "lut");
        lut.pins.push(("i0".to_owned(), WireRef::local("i")));
        lut.pins.push(("o".to_owned(), WireRef::local("o")));
        tile.bels.push(lut);
        let mut carry = BelDecl::new("cy", "carry");
        carry.pins.push(("p0".to_owned(), WireRef::local("o")));
        carry.pins.push(("ci".to_owned(), WireRef::local("cin")));
        carry.pins.push(("co3".to_owned(), WireRef::local("cout")));
        carry.pins.push(("s0".to_owned(), WireRef::local("sum")));
        tile.bels.push(carry);
        let mut ff = BelDecl::new("ff", "ff");
        ff.pins.push(("d".to_owned(), WireRef::local("dmux")));
        ff.pins.push(("clk".to_owned(), WireRef::local("clk")));
        tile.bels.push(ff);
        for (from, to) in [
            (WireRef::at("cout", 0, 1), WireRef::local("cin")),
            (WireRef::local("sum"), WireRef::local("dmux")),
            (WireRef::local("sum"), WireRef::at("track", 1, 0)),
            (WireRef::at("track", -1, 0), WireRef::local("dmux")),
        ] {
            tile.pips.push(PipDecl {
                from,
                to,
                bits: Vec::new(),
            });
        }
        arch.tile_types.push(tile);
        for y in 0..height {
            for x in 0..width {
                arch.set_tile(x, y, 0);
            }
        }
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// **A flip-flop that registers a carry's sum joins the carry's
    /// macro, beside it.** A chain of four, each carry's `s0` read by a
    /// flip-flop of one clock: the four flip-flops end in their carries'
    /// tiles, as members of the one macro. On the ChipWhisperer-Husky the
    /// two-pin nets from a carry to a flip-flop went from 36.7 tiles long
    /// on average to 0.2. A carry no macro holds draws nothing in.
    ///
    /// Would catch the link not being made (the flip-flops would place on
    /// their own, and the annealer on this tiny die might still put them
    /// close — the macro count is the check), or a carry outside any
    /// macro drawing its flip-flop in; would not catch two flip-flops of
    /// one carry that disagree on their clock joining, which this fixture
    /// has no second output to show.
    #[test]
    fn a_flip_flop_that_registers_a_carry_joins_its_macro() {
        let (arch, graph) = chained_with_flip_flops(4, 6);
        let mut netlist = carry_chain(4);
        netlist.signals.push(Signal {
            name: "clk".to_owned(),
            driver: None,
            sinks: Vec::new(),
        });
        let clk = netlist.signals.len() - 1;
        let push =
            |netlist: &mut Netlist, instance: usize, role: &str, output: bool, signal: usize| {
                let index = netlist.pins.len();
                netlist.pins.push(NetPin {
                    instance,
                    port: role.to_owned(),
                    bit: 0,
                    role: role.to_owned(),
                    output,
                    signal: Some(signal),
                    constant: None,
                });
                if output {
                    netlist.signals[signal].driver = Some(index);
                } else {
                    netlist.signals[signal].sinks.push(index);
                }
                netlist.instances[instance].pins.push(index);
            };
        for k in 0..4 {
            netlist.signals.push(Signal {
                name: format!("sum{k}"),
                driver: None,
                sinks: Vec::new(),
            });
            let sum = netlist.signals.len() - 1;
            let ff = netlist.instances.len();
            netlist.instances.push(Instance {
                cell: CellId::from_index(ff),
                name: format!("ff{k}"),
                primitive: "FDRE".to_owned(),
                kind: "ff".to_owned(),
                pins: Vec::new(),
                pin: None,
            });
            push(&mut netlist, 2 * k + 1, "s0", true, sum);
            push(&mut netlist, ff, "d", false, sum);
            push(&mut netlist, ff, "clk", false, clk);
        }
        let (placement, report) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .unwrap();
        assert_eq!(
            report.macros,
            (1, 12),
            "four carries, their tables and flip-flops"
        );
        let tile = |i: usize| graph.sites[placement.site_of(i).unwrap()].tile;
        for k in 0..4 {
            assert_eq!(tile(8 + k), tile(2 * k + 1), "ff{k} beside cy{k}");
            // Its data is the slice's own wire, its clock is not.
            for pin in &netlist.instances[8 + k].pins {
                let role = netlist.pins[*pin].role.as_str();
                assert_eq!(report.local[*pin], role == "d", "ff{k}.{role}");
            }
        }

        // A lone carry, which no macro holds: its flip-flop is its own.
        let mut lone = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: vec![
                Signal {
                    name: "sum".to_owned(),
                    driver: None,
                    sinks: Vec::new(),
                },
                Signal {
                    name: "clk".to_owned(),
                    driver: None,
                    sinks: Vec::new(),
                },
            ],
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        for (name, kind) in [("cy", "carry"), ("ff", "ff")] {
            lone.instances.push(Instance {
                cell: CellId::from_index(lone.instances.len()),
                name: name.to_owned(),
                primitive: kind.to_owned(),
                kind: kind.to_owned(),
                pins: Vec::new(),
                pin: None,
            });
        }
        push(&mut lone, 0, "s0", true, 0);
        push(&mut lone, 1, "d", false, 0);
        push(&mut lone, 1, "clk", false, 1);
        let (_, report) = place(
            &lone,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .unwrap();
        assert_eq!(report.macros, (0, 0));
    }

    #[test]
    fn the_same_seed_gives_the_same_placement() {
        let (arch, graph) = grid(5, 5);
        let netlist = chain(8);
        let options = PlaceOptions::default();
        let (a, _) = place(&netlist, &arch, &graph, &Constraints::new(), &options).unwrap();
        let (b, _) = place(&netlist, &arch, &graph, &Constraints::new(), &options).unwrap();
        assert_eq!(a.to_text(&netlist, &graph), b.to_text(&netlist, &graph));
        let other = PlaceOptions {
            seed: 12345,
            ..options
        };
        let (c, _) = place(&netlist, &arch, &graph, &Constraints::new(), &other).unwrap();
        // A different seed is allowed to differ; what matters is that it
        // is still a legal placement.
        assert_eq!(c.placed(), 8);
    }

    /// **The descent does not read the seed.** Placed globally and refined
    /// by `descend`, with or without the thresholds' passes before it, a
    /// forty-cell chain lands on the same sites at two seeds, no anneal runs,
    /// and the placement ends no longer than legalisation left it. The
    /// `temperatures` assertion is the one that would have caught `Wander`
    /// annealing first, as it did for a day: the seed then reached it only
    /// through the anneal, and a seed sweep of the 7-series flow found it. The anneal
    /// on the same netlist at the same two seeds does not agree with itself,
    /// which is what makes the first assertion worth having: a seed that
    /// leaked into the descent's path, through the anneal or the probe, would
    /// fail it.
    #[test]
    fn the_descent_gives_one_placement_whatever_the_seed() {
        let (arch, graph) = grid(10, 10);
        let netlist = chain(40);
        let at = |seed: u64, refine: Refine| {
            let options = PlaceOptions {
                seed,
                global_always: true,
                refine,
                ..PlaceOptions::default()
            };
            let (placement, report) =
                place(&netlist, &arch, &graph, &Constraints::new(), &options).unwrap();
            (placement.to_text(&netlist, &graph), report)
        };
        for refine in [Refine::Descend, Refine::Wander] {
            let (one, report) = at(1, refine);
            let (two, _) = at(2, refine);
            assert_eq!(one, two, "{refine:?}");
            assert!(
                report.hpwl_after <= report.hpwl_before,
                "{refine:?}: {report:?}"
            );
            assert_eq!(report.temperatures, 0, "{refine:?}: an anneal ran");
        }
        // The sweep anneals, and still reads no seed.
        let (one, report) = at(1, Refine::Sweep);
        let (two, _) = at(2, Refine::Sweep);
        assert_eq!(one, two, "the sweep read the seed");
        assert!(report.temperatures > 0, "the sweep did not anneal");
        assert!(report.hpwl_after <= report.hpwl_before, "{report:?}");
        assert_eq!(report.kept_walk, None, "one walk is not a choice");
        let (_, report) = at(1, Refine::Descend);
        assert_eq!(
            report.spread,
            vec![("lut".to_owned(), 40)],
            "placed globally though no kind is dense"
        );
        let (a, _) = at(1, Refine::Anneal);
        let (b, _) = at(2, Refine::Anneal);
        assert_ne!(a, b, "the anneal reads the seed, so this test can fail");
    }

    /// **`PlaceOptions::seedless`, the ECP5's, iCE40's and Gowin's default,
    /// reads no seed either**, and ends no longer than legalisation left it.
    /// It is the sweep without the threshold passes, so this would catch the
    /// passes' switch (`PlaceOptions::wander`) letting a seed in, or the
    /// options naming a refinement that anneals by the seed; it would not
    /// catch the passes running when they should not, which change nothing a
    /// seed reaches.
    #[test]
    fn the_seedless_options_give_one_placement_whatever_the_seed() {
        let (arch, graph) = grid(10, 10);
        let netlist = chain(40);
        let at = |seed: u64| {
            let options = PlaceOptions {
                seed,
                ..PlaceOptions::seedless()
            };
            let (placement, report) =
                place(&netlist, &arch, &graph, &Constraints::new(), &options).unwrap();
            (placement.to_text(&netlist, &graph), report)
        };
        let (one, report) = at(1);
        let (two, _) = at(2);
        assert_eq!(one, two, "the seedless options read the seed");
        assert!(report.temperatures > 0, "the sweep did not anneal");
        assert!(report.hpwl_after <= report.hpwl_before, "{report:?}");
        assert!(!PlaceOptions::seedless().wander);
        assert!(
            PlaceOptions::default().wander,
            "the 7 series keeps its passes"
        );
    }

    /// **Walks: each its own placement, the best kept, and no seed read under
    /// the sweep.** Untimed, the kept walk is the one of least wirelength, so
    /// two walks end no longer than the first alone, which is the one walk's
    /// placement; the report names the walk kept. Would catch a second walk
    /// that started from the first's end rather than from legalisation (the
    /// first walk's placement would differ from one walk's), a seed reaching
    /// a sweep walk, or the choice made the wrong way round; would not catch a
    /// timed choice made wrongly, which `earlier_than`'s test covers.
    #[test]
    fn walks_keep_the_best_and_the_sweeps_read_no_seed() {
        let (arch, graph) = grid(10, 10);
        let netlist = chain(40);
        let at = |seed: u64, walks: u32| {
            let options = PlaceOptions {
                seed,
                global_always: true,
                refine: Refine::Sweep,
                walks,
                ..PlaceOptions::default()
            };
            let (placement, report) =
                place(&netlist, &arch, &graph, &Constraints::new(), &options).unwrap();
            (placement.to_text(&netlist, &graph), report)
        };
        let (one, alone) = at(1, 1);
        let (two, both) = at(1, 2);
        let (again, _) = at(9, 2);
        assert_eq!(two, again, "a walk read the seed");
        assert!(both.hpwl_after <= alone.hpwl_after, "{both:?}");
        match both.kept_walk {
            Some((0, 2)) => assert_eq!(one, two, "the first walk is not one walk's"),
            Some((1, 2)) => assert!(both.hpwl_after < alone.hpwl_after),
            other => panic!("kept {other:?}"),
        }
    }

    #[test]
    fn spare_time_on_one_clock_cannot_pay_for_another_clocks_miss() {
        let periods = [4.0, 16.0, 0.0];
        let closes = [3900, 15990, 9000];
        let misses = [3100, 16020, 8000];
        assert!(prefer_timing(&periods, &closes, &misses));
        assert!(!prefer_timing(&periods, &misses, &closes));
        // Both miss by 20 ps. The faster clock loses more of its period.
        assert!(prefer_timing(&periods, &misses, &[4020, 12000, 5000]));
        // When both close, or neither clock is constrained, use all
        // their common paths. Never switch for an exact tie.
        assert!(prefer_timing(&periods, &[3800, 16000, 0], &closes));
        assert!(prefer_timing(&[], &misses, &closes));
        assert!(!prefer_timing(&periods, &closes, &closes));
    }

    /// One estimate is earlier than another as the product of the ratios of
    /// their domains' paths says, a domain one of them does not time left
    /// out.
    #[test]
    fn an_estimate_is_earlier_by_the_product_of_its_ratios() {
        assert!(prefer_timing(&[], &[900], &[1000]));
        assert!(!prefer_timing(&[], &[1000], &[1000]));
        // 0.8 times 1.2 is 0.96: earlier on the whole.
        assert!(prefer_timing(&[], &[800, 1200], &[1000, 1000]));
        assert!(!prefer_timing(&[], &[800, 1300], &[1000, 1000]));
        // An untimed domain says nothing.
        assert!(prefer_timing(&[], &[900, 0], &[1000, 5]));
    }

    /// `near_the_solve` gives a sparse kind the box around its cells that
    /// holds them at `COMPACT_DENSITY`, and a dense one every site.
    #[test]
    fn a_sparse_kind_is_spread_near_where_the_solve_put_it() {
        let sites: Vec<(u32, u32)> = (0..20).flat_map(|y| (0..20).map(move |x| (x, y))).collect();
        // Twelve cells about (15, 4): twenty sites wanted.
        let positions: Vec<(f64, f64)> = (0..12)
            .map(|i| (15.0 + f64::from(i % 3), 4.0 + f64::from(i / 3)))
            .collect();
        let cells: Vec<usize> = (0..12).collect();
        let near = near_the_solve(&sites, &cells, &positions);
        assert!(near.len() >= 20, "{}", near.len());
        assert!(near.len() < 60, "{}", near.len());
        assert!(
            near.iter().all(|(x, y)| (12..=19).contains(x) && *y <= 9),
            "{near:?}"
        );
        // 300 cells want 500 sites of the 400: all of them.
        let many: Vec<(f64, f64)> = (0..300).map(|_| (3.0, 3.0)).collect();
        let cells: Vec<usize> = (0..300).collect();
        assert_eq!(near_the_solve(&sites, &cells, &many), sites);
    }

    /// `KindSites::each_in` visits exactly the sites inside the rectangle,
    /// once each.
    #[test]
    fn every_site_of_a_window_is_offered_once() {
        let (_, graph) = grid(6, 5);
        let sites: Vec<usize> = (0..graph.sites.len()).collect();
        let kind = KindSites::build(&graph, &sites);
        let rect = Rect {
            x0: 1,
            y0: 2,
            x1: 3,
            y1: 4,
        };
        let mut seen = Vec::new();
        kind.each_in(rect, |s| seen.push(s));
        let mut want: Vec<usize> = sites
            .iter()
            .copied()
            .filter(|s| {
                let (x, y) = graph.sites[*s].tile;
                rect.holds(x, y)
            })
            .collect();
        want.sort_unstable();
        let mut got = seen.clone();
        got.sort_unstable();
        got.dedup();
        assert_eq!(got.len(), seen.len(), "a site offered twice");
        assert_eq!(got, want);
        assert_eq!(want.len(), 9);
    }

    /// The cooling factor is the one in VPR's Table 1, at every boundary.
    ///
    /// A table is the kind of thing that gets transcribed with a `<` where
    /// a `<=` belongs, and the bands are what the whole schedule is, so
    /// each is checked on both sides of its edge.
    #[test]
    fn the_cooling_factor_follows_the_published_table() {
        assert_eq!(cooling_factor(1.0), 0.5);
        assert_eq!(cooling_factor(0.97), 0.5);
        assert_eq!(cooling_factor(0.96), 0.9);
        assert_eq!(cooling_factor(0.81), 0.9);
        assert_eq!(cooling_factor(0.80), 0.95);
        assert_eq!(cooling_factor(0.16), 0.95);
        assert_eq!(cooling_factor(0.15), 0.8);
        assert_eq!(cooling_factor(0.0), 0.8);
    }

    /// The range limiter is a feedback loop around the target rate: it
    /// widens above, narrows below, holds at it, and never leaves
    /// `1 ..= widest`.
    #[test]
    fn the_move_window_tracks_the_acceptance_rate() {
        assert_eq!(next_window(10.0, 0.44, 0.44, 40.0), 10.0);
        assert!(next_window(10.0, 0.9, 0.44, 40.0) > 10.0);
        assert!(next_window(10.0, 0.1, 0.44, 40.0) < 10.0);
        // Both clamps, which are what stop a run of refusals from driving
        // the window to zero and a run of acceptances from making it
        // bigger than the die.
        assert_eq!(next_window(1.0, 0.0, 0.44, 40.0), 1.0);
        assert_eq!(next_window(40.0, 1.0, 0.44, 40.0), 40.0);
    }

    /// The start temperature is solved for, not guessed: at the
    /// temperature it returns, the sample it was given would be accepted
    /// at the rate that was asked for.
    ///
    /// The second half is the degenerate case the solve has to get right
    /// — a neighbourhood that is already mostly downhill cannot be made
    /// *less* acceptable by cooling, so the answer is the floor and not a
    /// number that overshoots.
    #[test]
    fn the_start_temperature_is_the_one_that_accepts_what_was_asked() {
        let samples: Vec<f64> = (1..=100).map(|i| f64::from(i) - 40.0).collect();
        let t = start_temperature(&samples, Some(0.44));
        let got = samples
            .iter()
            .map(|d| if *d <= 0.0 { 1.0 } else { t / (t + d) })
            .sum::<f64>()
            / samples.len() as f64;
        assert!((got - 0.44).abs() < 1e-6, "{got} at T = {t}");

        // A neighbourhood already more than 44% downhill wants no
        // temperature at all, and the bisection has to say so rather than
        // overshoot: the answer is its floor, and what keeps that from
        // ending the anneal after one step is the exit criterion.
        assert!(start_temperature(&[-1.0; 10], Some(0.44)) < 1e-6);

        // And the paper's rule is still there, unchanged, for the run
        // that wants to start from scratch.
        let spread = vec![-10.0, 10.0];
        assert_eq!(start_temperature(&spread, None), 200.0);
    }

    /// A move window holds: every site the generator offers is inside the
    /// rectangle it was given, and a rectangle with nothing in it offers
    /// nothing rather than something far away.
    #[test]
    fn the_move_generator_stays_inside_its_window() {
        let (_, graph) = grid(16, 16);
        let sites: Vec<usize> = (0..graph.sites.len())
            .filter(|s| graph.sites[*s].kind == "lut")
            .collect();
        let index = KindSites::build(&graph, &sites);
        let mut rng = Rng::new(7);
        let rect = Rect {
            x0: 4,
            y0: 5,
            x1: 6,
            y1: 9,
        };
        let mut seen = 0;
        for _ in 0..2_000 {
            let Some(site) = index.pick(&mut rng, rect) else {
                continue;
            };
            let (x, y) = graph.sites[site].tile;
            assert!(rect.holds(x, y), "({x}, {y}) is outside {rect:?}");
            seen += 1;
        }
        assert!(seen > 1_000, "the window offered only {seen} site(s)");
        assert_eq!(
            index.pick(
                &mut rng,
                Rect {
                    x0: 40,
                    y0: 40,
                    x1: 44,
                    y1: 44
                }
            ),
            None
        );
    }

    /// **The move generator's row index is the search it replaced.** For
    /// every column and every window, including windows past the column's
    /// top, how many of its sites lie below a row is what a binary search
    /// of the column says. Columns made uneven by dropping every third
    /// site. Would catch an off-by-one at either end of a window, or past
    /// the top; the picks themselves, and so every placement golden, are
    /// what would show it otherwise.
    #[test]
    fn the_move_generators_row_index_is_the_search_it_replaced() {
        let (_, graph) = grid(12, 20);
        let sites: Vec<usize> = (0..graph.sites.len())
            .filter(|s| graph.sites[*s].kind == "lut" && s % 3 != 0)
            .collect();
        let index = KindSites::build(&graph, &sites);
        for (column, below) in index.rows.iter().zip(&index.below) {
            let under = |y: u32| below.get(y as usize).map_or(column.len(), |n| *n as usize);
            for y in 0..40u32 {
                assert_eq!(under(y), column.partition_point(|(r, _)| *r < y), "row {y}");
            }
        }
    }

    /// **The annealer improves on what legalisation hands it, at the
    /// lowest effort.** The regression this whole schedule exists for.
    ///
    /// The placer used to end at *exactly* the wirelength legalisation
    /// produced on `usb_host_target.v` at any effort below 10, and on
    /// `clock_blink.v` at every effort including 10: seven million moves
    /// for nothing. The cause was the move generator, not the move count
    /// — a die-wide move is a large uphill one, so once the temperature
    /// is low enough to be selective every move is refused, and while it
    /// is high enough to accept one the placement is scattered.
    ///
    /// What this would catch: a schedule that goes back to offering
    /// die-wide moves, or a start temperature hot enough to throw the
    /// analytic placement away, both of which show up as
    /// `hpwl_after == hpwl_before`. What it would **not** catch: a
    /// schedule that improves the wirelength a little when it could
    /// improve it a lot; only a measurement on a real design says that,
    /// and `docs/fpga-trellis.md` has it.
    #[test]
    fn the_annealer_improves_on_legalisation_at_the_lowest_effort() {
        let (arch, graph) = grid(12, 12);
        let netlist = chain(96);
        let options = PlaceOptions {
            move_effort: 1,
            ..PlaceOptions::default()
        };
        let (_, report) =
            place(&netlist, &arch, &graph, &Constraints::new(), &options).expect("it fits");
        assert!(
            report.hpwl_after < report.hpwl_before,
            "{} move(s) left the wirelength at {}\n{}",
            report.moves.0,
            report.hpwl_after,
            report.schedule_text()
        );
    }

    /// And the range limit is *why*: the same design and the same budget,
    /// annealed the way this placer used to, ends worse.
    ///
    /// This is a comparison and not an absolute number, because what is
    /// being claimed is a mechanism. A placer whose moves may go anywhere
    /// has a neighbourhood whose cost changes are enormous beside any
    /// temperature that would accept them.
    #[test]
    fn the_range_limit_is_what_makes_the_annealing_work() {
        let (arch, graph) = grid(12, 12);
        let netlist = chain(96);
        let options = PlaceOptions {
            move_effort: 1,
            ..PlaceOptions::default()
        };
        let (_, limited) =
            place(&netlist, &arch, &graph, &Constraints::new(), &options).expect("it fits");
        let wide = PlaceOptions {
            range_limit: false,
            start_window: None,
            start_acceptance: None,
            cooling: Some(0.9),
            stall_limit: 0,
            ..options
        };
        let (_, old) = place(&netlist, &arch, &graph, &Constraints::new(), &wide).expect("it fits");
        assert!(
            limited.hpwl_after < old.hpwl_after,
            "range-limited {} against die-wide {}",
            limited.hpwl_after,
            old.hpwl_after
        );
    }

    /// **An anneal that has stopped improving by much stops**
    /// ([`PlaceOptions::flat_steps`]). The chain on the 12-by-12 grid with
    /// the other exits off: asked to stop when three steps have taken
    /// less than half the cost off, it stops for that reason after its
    /// fourth step or later, and the schedule then shows three steps that
    /// took less than that off the best, and a last step that ended within
    /// half of it. With the rule off it runs on past where it
    /// stopped.
    ///
    /// Would catch the rule never firing, firing before it has the steps
    /// it needs to look back over, or comparing against the wrong step.
    /// Would not catch the rule dropping its second half, the step ending
    /// near the best, which on this chain is always so; Basys 3 `blink` is
    /// where it is not, and `place_effort_changes_a_seven_series_placement`
    /// is what catches that.
    /// Would not catch a threshold that is a poor trade on a real design,
    /// which only the Husky Plus's numbers in `xray::PLACE_FLAT_STEPS`
    /// say anything about.
    #[test]
    fn an_anneal_that_has_stopped_improving_stops() {
        let (arch, graph) = grid(12, 12);
        let netlist = chain(96);
        let base = PlaceOptions {
            move_effort: 1,
            stall_limit: 0,
            max_temperatures: 400,
            ..PlaceOptions::default()
        };
        let flat = PlaceOptions {
            flat_steps: 3,
            flat_fraction: 0.5,
            ..base.clone()
        };
        let (_, report) =
            place(&netlist, &arch, &graph, &Constraints::new(), &flat).expect("it fits");
        assert_eq!(report.stop, AnnealStop::Flat, "{}", report.schedule_text());
        let steps = report.schedule.len();
        assert!(steps >= 4, "{}", report.schedule_text());
        let best_by = |n: usize| {
            report.schedule[..n]
                .iter()
                .map(|s| s.cost)
                .min()
                .unwrap_or(u64::MAX) as f64
        };
        let (then, now) = (best_by(steps - 3), best_by(steps));
        let last = report.schedule[steps - 1].cost as f64;
        assert!(
            then - now <= 0.5 * then && last - now <= 0.5 * now,
            "{then} to {now}\n{}",
            report.schedule_text()
        );
        let (_, off) = place(&netlist, &arch, &graph, &Constraints::new(), &base).expect("it fits");
        assert_ne!(off.stop, AnnealStop::Flat);
        assert!(off.schedule.len() > steps, "{}", off.schedule_text());
    }

    /// A placement that has converged stops, rather than spending the
    /// rest of its budget.
    ///
    /// Either exit is a pass — the temperature criterion is VPR's and
    /// fires first on most designs, the stall criterion catches the rest.
    /// What must not happen is `Exhausted`, which means the schedule ran
    /// to its backstop and the budget, rather than the search, decided
    /// when to stop.
    #[test]
    fn a_converged_placement_stops_before_its_budget() {
        let (arch, graph) = grid(12, 12);
        let netlist = chain(96);
        let (_, report) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .expect("it fits");
        assert!(
            matches!(report.stop, AnnealStop::Cold | AnnealStop::Stalled),
            "stopped because {}, after {} of {} temperature(s)\n{}",
            report.stop.clause(),
            report.temperatures,
            PlaceOptions::default().max_temperatures,
            report.schedule_text()
        );
        assert_eq!(report.temperatures as usize, report.schedule.len());
        assert_eq!(
            report.moves,
            report
                .schedule
                .iter()
                .fold((0, 0), |(t, a), s| (t + s.tried, a + s.accepted))
        );
    }

    /// The schedule that is reported is the one that ran, and the
    /// placement that comes back is the best step of it.
    ///
    /// `TemperatureStep::cost` is recounted from the bounding boxes at
    /// each temperature rather than accumulated from the move deltas,
    /// which is what keeps the exit criterion honest over tens of
    /// millions of `+=` on an `f64`; this checks that recount against
    /// [`hpwl`], which reads the pins.
    #[test]
    fn the_reported_schedule_is_the_one_that_ran() {
        let (arch, graph) = grid(12, 12);
        let netlist = chain(96);
        let (placement, report) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .expect("it fits");
        let best = report
            .schedule
            .iter()
            .map(|s| s.cost)
            .min()
            .expect("the annealer ran");
        assert_eq!(best.min(report.hpwl_before), report.hpwl_after);
        assert_eq!(hpwl(&netlist, &graph, &placement), report.hpwl_after);
        assert!(report.to_text().contains("schedule: acceptance"));
    }

    /// Legality is asked after the cost test now, so what these catch is a
    /// move the test passed being made without being asked, which a tile
    /// holding two enables shows, and the rate reading legal moves only,
    /// which a schedule whose moves all cost nothing shows: every move
    /// passes, a good many cannot be made, and the rate must still be 1.
    ///
    /// Would not catch `anneal` itself reading `accepted` rather than
    /// [`TemperatureStep::rate`]: a design with no wirelength to find starts
    /// at temperature zero and stops at once whichever it reads. The next
    /// test is the one for that.
    #[test]
    fn an_illegal_move_passes_the_cost_test_and_is_not_made() {
        let (arch, graph) = pairs(4, 4);
        let netlist = enabled(16, 16);
        let (placement, report) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .expect("sixteen enables and sixteen tiles");
        let mut tiles: Vec<(u32, u32)> = (0..16)
            .map(|i| graph.sites[placement.site_of(i).unwrap()].tile)
            .collect();
        tiles.sort_unstable();
        tiles.dedup();
        assert_eq!(tiles.len(), 16, "two enables share a tile's one wire");
        let (passed, accepted) = report
            .schedule
            .iter()
            .fold((0, 0), |(p, a), s| (p + s.passed, a + s.accepted));
        assert!(
            accepted < passed,
            "half of these moves are to a tile already holding another enable: {}",
            report.schedule_text()
        );
        for step in &report.schedule {
            assert!(step.tried > 0);
            assert_eq!(step.passed, step.tried, "no move here costs anything");
            assert_eq!(step.rate(), 1.0);
        }
    }

    /// The move window follows the moves that passed the cost test and not
    /// the moves that were legal as well, which is the mistake that made
    /// the Husky Plus 8.7% longer. Every flip-flop here has its own enable,
    /// so half the die is illegal to it, and a chain so that a move costs
    /// something and the walk has a temperature.
    #[test]
    fn the_move_window_reads_the_moves_that_passed_the_cost_test() {
        let (arch, graph) = pairs(24, 24);
        let mut netlist = enabled(576, 576);
        for i in 0..575 {
            let (from, to) = (netlist.pins.len(), netlist.pins.len() + 1);
            netlist.pins.push(NetPin {
                instance: i,
                port: "Q".to_owned(),
                bit: 0,
                role: "q".to_owned(),
                output: true,
                signal: Some(netlist.signals.len()),
                constant: None,
            });
            netlist.pins.push(NetPin {
                instance: i + 1,
                port: "D".to_owned(),
                bit: 0,
                role: "d".to_owned(),
                output: false,
                signal: Some(netlist.signals.len()),
                constant: None,
            });
            netlist.signals.push(Signal {
                name: format!("q{i}"),
                driver: Some(from),
                sinks: vec![to],
            });
            netlist.instances[i].pins.push(from);
            netlist.instances[i + 1].pins.push(to);
        }
        let (_, report) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .expect("one flip-flop a tile");
        let target = PlaceOptions::default().target_acceptance;
        let mut told_apart = 0;
        for pair in report.schedule.windows(2) {
            let (was, next) = (&pair[0], &pair[1]);
            // Whole tiles are reported, so the window is known to half a
            // tile, and only a window with room to move says anything.
            if next.range_limit <= 1 || next.range_limit >= 24 || was.range_limit >= 24 {
                continue;
            }
            let window = f64::from(was.range_limit);
            let read = next_window(window, was.rate(), target, 24.0);
            let legal = next_window(window, was.accepted as f64 / was.tried as f64, target, 24.0);
            assert!(
                (read - f64::from(next.range_limit)).abs() <= 1.5,
                "from {window}: {read} expected, {} taken\n{}",
                next.range_limit,
                report.schedule_text()
            );
            if (read - legal).abs() > 3.0 {
                told_apart += 1;
            }
        }
        assert!(
            told_apart > 0,
            "no step where the two readings differ, so this checked nothing\n{}",
            report.schedule_text()
        );
    }

    /// A grid of tiles holding **two** flip-flops each, whose enable pin is
    /// one wire for the pair — an ECP5 slice in miniature, and the shape
    /// `SiteRules` is for.
    fn pairs(width: u32, height: u32) -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("t", "test", width, height);
        let mut tile = TileType::new("logic", "logic_tile", 4, 4);
        for name in ["d0", "d1", "q0", "q1", "ce"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for half in 0..2 {
            let mut bel = BelDecl::new(format!("ff{half}"), "ff");
            bel.pins
                .push(("d".to_owned(), WireRef::local(format!("d{half}"))));
            bel.pins
                .push(("q".to_owned(), WireRef::local(format!("q{half}"))));
            // The whole point: both halves name one wire for the enable.
            bel.pins.push(("en".to_owned(), WireRef::local("ce")));
            tile.bels.push(bel);
        }
        arch.tile_types.push(tile);
        for y in 0..height {
            for x in 0..width {
                arch.set_tile(x, y, 0);
            }
        }
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// `n` flip-flops whose enables come from `groups` distinct signals,
    /// round-robin, and nothing else — the shape a state machine with
    /// several clock enables has.
    fn enabled(n: usize, groups: usize) -> Netlist {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        for g in 0..groups {
            netlist.signals.push(Signal {
                name: format!("en{g}"),
                driver: None,
                sinks: Vec::new(),
            });
        }
        for i in 0..n {
            let instance = netlist.instances.len();
            let pin = netlist.pins.len();
            let signal = i % groups;
            netlist.pins.push(NetPin {
                instance,
                port: "CE".to_owned(),
                bit: 0,
                role: "en".to_owned(),
                output: false,
                signal: Some(signal),
                constant: None,
            });
            netlist.signals[signal].sinks.push(pin);
            netlist.instances.push(Instance {
                cell: CellId::from_index(i),
                name: format!("ff{i}"),
                primitive: "F".to_owned(),
                kind: "ff".to_owned(),
                pins: vec![pin],
                pin: None,
            });
        }
        netlist
    }

    /// Two cells in one tile whose pins are one wire must want the same
    /// signal on it.
    ///
    /// This is the constraint an ECP5 slice's `CE`, `CLK` and `LSR` wires
    /// impose, and without it a design with several clock enables places
    /// happily and then asks the router to carry two signals on one node —
    /// which is how it was found, as 52 oversubscribed `CE` nodes on the
    /// eight-bit ULPI device core.
    #[test]
    fn two_cells_that_share_a_pin_must_agree_about_it() {
        // Nothing to check when nothing is shared, which is every family
        // but the ECP5 today and is why the check costs them nothing.
        let (_, plain) = grid(4, 4);
        assert!(
            SiteRules::find(&chain(6), &plain).trivial(),
            "a one-bel tile has no shared pin"
        );

        // Four tiles, eight flip-flops, one enable between them: every pair
        // agrees, so both halves of every tile are used.
        let (arch, graph) = pairs(2, 2);
        let netlist = enabled(8, 1);
        let (placement, _) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .expect("eight flip-flops with one enable fit in four pairs");
        assert_eq!(placement.placed(), 8);
        let mut tiles: Vec<(u32, u32)> = (0..8)
            .map(|i| graph.sites[placement.site_of(i).unwrap()].tile)
            .collect();
        tiles.sort_unstable();
        tiles.dedup();
        assert_eq!(
            tiles.len(),
            4,
            "agreeing flip-flops must still be allowed to pair up, or this check is just              spreading everything out"
        );

        // Eight flip-flops, eight enables, on a grid with room: no tile may
        // hold two of them.
        let (arch, graph) = pairs(4, 4);
        let netlist = enabled(8, 8);
        let (placement, _) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .expect("eight enables and sixteen tiles");
        let mut tiles: Vec<(u32, u32)> = (0..8)
            .map(|i| graph.sites[placement.site_of(i).unwrap()].tile)
            .collect();
        tiles.sort_unstable();
        let before = tiles.len();
        tiles.dedup();
        assert_eq!(
            tiles.len(),
            before,
            "two flip-flops with different enables share a tile, so the wire they share would              have to carry two signals"
        );

        // And the predicate itself, since the placements above could pass by
        // luck: the two halves of one tile, with disagreeing enables, are
        // refused, and with agreeing ones allowed.
        let shared = SiteRules::find(&netlist, &graph);
        assert!(!shared.trivial());
        let pair: Vec<usize> = (0..graph.sites.len())
            .filter(|s| graph.sites[*s].tile == (0, 0))
            .collect();
        assert_eq!(pair.len(), 2, "two flip-flops a tile");
        let mut empty = Placement::new(netlist.instances.len(), graph.sites.len());
        empty.place(0, pair[0]);
        assert!(
            !shared.allows(&empty, &[(1, pair[1])]),
            "`ff1` wants `en1` where `ff0` wants `en0`"
        );
        let same = enabled(2, 1);
        let shared_same = SiteRules::find(&same, &graph);
        let mut both = Placement::new(same.instances.len(), graph.sites.len());
        both.place(0, pair[0]);
        assert!(
            shared_same.allows(&both, &[(1, pair[1])]),
            "two flip-flops with one enable belong in one tile"
        );
    }

    /// One lane of a 7-series slice, reduced to what the pool rule is
    /// about: a lookup table driving `o6` and `o5`, a flip-flop whose data
    /// mux reads `o6` or the bypass `ax`, and a carry generate whose mux
    /// reads `ax` or `o5`. `ax` is the only one of them the interconnect
    /// reaches, from the next tile, so the tile at `(0, 0)` is the one to
    /// ask about.
    fn lane() -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("t", "test", 2, 1);
        let mut tile = TileType::new("clb", "logic_tile", 8, 8);
        for name in ["o6", "o5", "ax", "d", "di", "track"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for (from, to) in [("o6", "d"), ("ax", "d"), ("ax", "di"), ("o5", "di")] {
            tile.pips.push(PipDecl {
                from: WireRef::local(from),
                to: WireRef::local(to),
                bits: Vec::new(),
            });
        }
        tile.pips.push(PipDecl {
            from: WireRef::at("track", 1, 0),
            to: WireRef::local("ax"),
            bits: Vec::new(),
        });
        let mut lut = BelDecl::new("lut", "lut");
        lut.pins.push(("o".to_owned(), WireRef::local("o6")));
        lut.pins.push(("o5".to_owned(), WireRef::local("o5")));
        tile.bels.push(lut);
        let mut ff = BelDecl::new("ff", "ff");
        ff.pins.push(("d".to_owned(), WireRef::local("d")));
        tile.bels.push(ff);
        let mut carry = BelDecl::new("carry", "carry");
        carry.pins.push(("di".to_owned(), WireRef::local("di")));
        tile.bels.push(carry);
        arch.tile_types.push(tile);
        for x in 0..2 {
            arch.set_tile(x, 0, 0);
        }
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// A 7-series lane with its ways through the table, one tile of it on
    /// each of two columns: a table (`i0` on `a1`, `i5` on `a6`, `o` on
    /// `o6`), a flip-flop whose `d` reads `o6`, the bypass `ax` or either way
    /// (`thru6` from `a6`, `thru5` from `a1`), and a second whose `d5` reads
    /// `ax` alone, as `<L>FF` and `<L>5FF` do. Every input comes from the
    /// other column.
    fn through_lane() -> (RoutingGraph, RouteThroughs) {
        let mut arch = Arch::new("t", "test", 2, 1);
        let mut tile = TileType::new("clb", "logic_tile", 8, 8);
        for name in ["a1", "a6", "o6", "ax", "thru5", "thru6", "d", "d5", "track"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for (from, to) in [
            ("o6", "d"),
            ("ax", "d"),
            ("ax", "d5"),
            ("a6", "thru6"),
            ("a1", "thru5"),
            ("thru6", "d"),
            ("thru5", "d"),
        ] {
            tile.pips.push(PipDecl {
                from: WireRef::local(from),
                to: WireRef::local(to),
                bits: Vec::new(),
            });
        }
        for to in ["ax", "a1", "a6"] {
            tile.pips.push(PipDecl {
                from: WireRef::at("track", 1, 0),
                to: WireRef::local(to),
                bits: Vec::new(),
            });
        }
        let mut lut = BelDecl::new("lut", "lut");
        lut.pins.push(("i0".to_owned(), WireRef::local("a1")));
        lut.pins.push(("i5".to_owned(), WireRef::local("a6")));
        lut.pins.push(("o".to_owned(), WireRef::local("o6")));
        tile.bels.push(lut);
        for (name, d) in [("ffa", "d"), ("ffb", "d5")] {
            let mut ff = BelDecl::new(name, "ff");
            ff.pins.push(("d".to_owned(), WireRef::local(d)));
            tile.bels.push(ff);
        }
        arch.tile_types.push(tile);
        for x in 0..2 {
            arch.set_tile(x, 0, 0);
        }
        let graph = arch.build_graph();
        let site = (0..graph.sites.len())
            .find(|s| graph.sites[*s].tile == (0, 0) && graph.sites[*s].kind == "lut")
            .unwrap();
        let node = |name: &str| {
            (0..graph.nodes.len())
                .find(|n| graph.nodes[*n].name == name && graph.nodes[*n].tile == (0, 0))
                .map(|n| NodeId::try_from(n).unwrap())
                .unwrap()
        };
        let mut nodes = vec![
            RouteThrough {
                node: node("thru6"),
                site,
                beside: false,
            },
            RouteThrough {
                node: node("thru5"),
                site,
                beside: true,
            },
        ];
        nodes.sort_by_key(|t| t.node);
        (
            graph,
            RouteThroughs {
                nodes,
                room: Vec::new(),
            },
        )
    }

    /// **A tie may not count on a way through a table.** Two flip-flops of a
    /// lane whose data comes from elsewhere share it, one on the bypass input
    /// and one through the free table; two whose data is a tie the backend
    /// makes on the bypass input after routing may not, since nothing is routed
    /// through a table to a tie. The N64 RDP placed a tied flip-flop counting
    /// on the table and a flip-flop beside it on the bypass, and the tie then
    /// held the bypass: "no path exists" (2026-12-09). Would catch a tie
    /// allowed a way through again; would not catch a tie on a wire this model
    /// leaves out, nor a tie the backend makes without a constant on its pin.
    #[test]
    fn a_tie_counts_on_no_way_through_a_table() {
        let (graph, throughs) = through_lane();
        let site = |bel: &str| {
            (0..graph.sites.len())
                .find(|s| graph.sites[*s].tile == (0, 0) && graph.sites[*s].bel == bel)
                .unwrap()
        };
        let (ffa, ffb) = (site("ffa"), site("ffb"));
        // Two flip-flops of one lane, each with data nothing drives: two signals
        // fed from elsewhere, or two ties (`xray::tie_flip_flop_data`'s, each
        // its own signal and its pin a constant).
        for (tied, allowed) in [(false, true), (true, false)] {
            let mut netlist = netlist_of(
                2,
                &[
                    ("ff", "FDRE", &[("d", 0, false)]),
                    ("ff", "FDRE", &[("d", 1, false)]),
                ],
            );
            if tied {
                for pin in &mut netlist.pins {
                    pin.constant = Some(crate::logic::Bit::Zero);
                }
            }
            let rules = SiteRules::find_with(&netlist, &graph, &throughs);
            let mut placement = Placement::new(2, graph.sites.len());
            placement.place(0, ffa);
            assert_eq!(
                rules.allows(&placement, &[(1, ffb)]),
                allowed,
                "tied: {tied}"
            );
        }
    }

    /// **A way through a table is a wire into the lane while the table lets
    /// it.** Two flip-flops fed from elsewhere in one lane have the bypass
    /// for one and need a way for the other: with the table free the upper
    /// half's, beside a table that leaves room the lower half's, and beside
    /// one that does not, none. `route_throughs_needed` gives the router the
    /// way the placement counted on, the upper half's first, and none to a
    /// lane the bypass alone serves.
    ///
    /// Would catch the walk going on past a way (the pool its six inputs, no
    /// constraint at all: two flip-flops beside a full table would fit), a
    /// way counted whatever its table holds, `room` ignored or read for the
    /// upper half's way, and a way given to the router where the bypass
    /// serves, which Vivado does not do. Would not catch a fabric declaring
    /// its ways wrongly, which is `xray::thru`'s and its Vivado comparison's.
    #[test]
    fn a_way_through_a_table_counts_only_while_the_table_lets_it() {
        let (graph, mut throughs) = through_lane();
        let site = |bel: &str| {
            (0..graph.sites.len())
                .find(|s| graph.sites[*s].tile == (0, 0) && graph.sites[*s].bel == bel)
                .unwrap()
        };
        let (lut, ffa, ffb) = (site("lut"), site("ffa"), site("ffb"));
        let six = throughs.nodes.iter().find(|t| !t.beside).unwrap().node;
        let five = throughs.nodes.iter().find(|t| t.beside).unwrap().node;
        // Instances: 0 and 1 the flip-flops, 2 a table whose output goes
        // elsewhere; signals 0 and 1 their data, 2 the table's output and 3
        // its input.
        let netlist = netlist_of(
            4,
            &[
                ("ff", "FDRE", &[("d", 0, false)]),
                ("ff", "FDRE", &[("d", 1, false)]),
                ("lut", "LUT6", &[("o", 2, true), ("i0", 3, false)]),
            ],
        );
        let ask = |throughs: &RouteThroughs, table: bool| -> (bool, Vec<NodeId>) {
            let rules = SiteRules::find_with(&netlist, &graph, throughs);
            let mut placement = Placement::new(3, graph.sites.len());
            if table {
                placement.place(2, lut);
            }
            placement.place(0, ffa);
            let allowed = rules.allows(&placement, &[(1, ffb)]);
            placement.place(1, ffb);
            let needed = route_throughs_needed(&netlist, &graph, &placement, throughs);
            // The placer answers from the rules it holds, which must be the
            // same answer (`PlacementReport::route_throughs_needed`).
            assert_eq!(needed_throughs(&rules, &placement, throughs), needed);
            (allowed, needed)
        };
        // The table free: the upper half's way.
        assert_eq!(ask(&throughs, false), (true, vec![six]));
        // Beside a table with no room, none.
        throughs.room = vec![false; 3];
        assert!(
            !ask(&throughs, true).0,
            "a way through a table a cell fills"
        );
        // Beside one that leaves room, the lower half's.
        throughs.room[2] = true;
        assert_eq!(ask(&throughs, true), (true, vec![five]));
        // One flip-flop alone takes the bypass and no way.
        let rules = SiteRules::find_with(&netlist, &graph, &throughs);
        let mut placement = Placement::new(3, graph.sites.len());
        placement.place(0, ffa);
        assert!(rules.allows(&placement, &[(2, lut)]));
        assert!(route_throughs_needed(&netlist, &graph, &placement, &throughs).is_empty());
    }

    /// One lookup table and two flip-flops a tile, sharing one clock: the
    /// table's `o` reaches the first flip-flop's `d` inside the tile and
    /// its `o5` the second's, as a 7-series lane's `O6` reaches `AFF` and
    /// its `O5` `A5FF`, and either `d` can also come from the tile to the
    /// east, so that neither is dedicated wiring `build_clusters` would
    /// have tied already.
    fn registered_lane() -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("t", "test", 2, 1);
        let mut tile = TileType::new("clb", "logic_tile", 8, 8);
        for name in ["o6", "o5", "da", "db", "clk", "track"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for (from, to) in [
            (WireRef::local("o6"), WireRef::local("da")),
            (WireRef::local("o5"), WireRef::local("db")),
            (WireRef::at("track", 1, 0), WireRef::local("da")),
            (WireRef::at("track", 1, 0), WireRef::local("db")),
            (WireRef::local("o6"), WireRef::local("track")),
            (WireRef::local("o5"), WireRef::local("track")),
        ] {
            tile.pips.push(PipDecl {
                from,
                to,
                bits: Vec::new(),
            });
        }
        let mut lut = BelDecl::new("lut", "lut");
        lut.pins.push(("o".to_owned(), WireRef::local("o6")));
        lut.pins.push(("o5".to_owned(), WireRef::local("o5")));
        tile.bels.push(lut);
        for (name, d) in [("ffa", "da"), ("ffb", "db")] {
            let mut ff = BelDecl::new(name, "ff");
            ff.pins.push(("d".to_owned(), WireRef::local(d)));
            ff.pins.push(("clk".to_owned(), WireRef::local("clk")));
            tile.bels.push(ff);
        }
        arch.tile_types.push(tile);
        for x in 0..2 {
            arch.set_tile(x, 0, 0);
        }
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// **A lookup table takes the flip-flops it feeds into its macro, one
    /// an output, and a second only on the first one's control set.** A
    /// table's `o` and `o5` each register into a flip-flop of `
    /// registered_lane`: on one clock both join the table, on two clocks
    /// only the first does, and an `o5` someone else reads too is left
    /// alone, since its one way out of the tile is the output mux the
    /// second flip-flop's `Q` needs. Would catch `registered_tables`
    /// gone (no macro), one flip-flop per table (two members where three
    /// are wanted), the control set unchecked (three on two clocks, which
    /// no slice can hold) and the shared `o5` taken; would not catch a
    /// relation found on the wrong site, which `local_relation`'s own
    /// walk decides and `registered_outputs`' tests pin.
    #[test]
    fn a_lookup_table_takes_the_flip_flops_it_feeds_on_one_control_set() {
        let (_, graph) = registered_lane();
        let mut sites_by_kind: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, site) in graph.sites.iter().enumerate() {
            sites_by_kind
                .entry(site.kind.clone())
                .or_default()
                .push(index);
        }
        // Signals: 0 = o, 1 = o5, 2 and 3 = clocks. Each group's members,
        // and the pins the groups' links end on, as (instance, role).
        let members =
            |b_clock: usize, o5_elsewhere: bool| -> (Vec<Vec<usize>>, Vec<(usize, String)>) {
                let mut netlist = lane_netlist([
                    &[("o", 0, true), ("o5", 1, true)],
                    &[("d", 0, false), ("clk", 2, false)],
                    &[("d", 1, false), ("clk", b_clock, false)],
                ]);
                netlist.instances[2].kind = "ff".to_owned();
                netlist.instances[2].primitive = "FF".to_owned();
                if o5_elsewhere {
                    // A fourth instance, a lookup table that reads `o5` too.
                    let pin = netlist.pins.len();
                    netlist.pins.push(NetPin {
                        instance: 3,
                        port: "I0".to_owned(),
                        bit: 0,
                        role: "i0".to_owned(),
                        output: false,
                        signal: Some(1),
                        constant: None,
                    });
                    netlist.signals[1].sinks.push(pin);
                    netlist.instances.push(Instance {
                        cell: CellId::from_index(3),
                        name: "reader".to_owned(),
                        primitive: "LUT".to_owned(),
                        kind: "lut".to_owned(),
                        pins: vec![pin],
                        pin: None,
                    });
                }
                let mut info: Vec<Placeable> = (0..netlist.instances.len())
                    .map(|_| Placeable {
                        fixed: None,
                        region: None,
                        macro_index: None,
                        allowed: None,
                        soft: false,
                    })
                    .collect();
                let mut local = Vec::new();
                let groups = build_clusters(
                    &netlist,
                    &graph,
                    &sites_by_kind,
                    &mut info,
                    0,
                    false,
                    &mut local,
                )
                .iter()
                .map(|m| {
                    let mut members: Vec<usize> = m.members.iter().map(|(i, _, _)| *i).collect();
                    members.sort_unstable();
                    members
                })
                .collect();
                local.sort_unstable();
                let local = local
                    .iter()
                    .map(|p| (netlist.pins[*p].instance, netlist.pins[*p].role.clone()))
                    .collect();
                (groups, local)
            };
        let d = |instance: usize| (instance, "d".to_owned());
        assert_eq!(members(2, false), (vec![vec![0, 1, 2]], vec![d(1), d(2)]));
        assert_eq!(members(3, false), (vec![vec![0, 1]], vec![d(1)]));
        assert_eq!(members(2, true), (vec![vec![0, 1]], vec![d(1)]));
    }

    /// One lane's output mux of a 7-series slice, reduced to the exit rule:
    /// the five-input flip-flop's `q` (on `q5`) and the carry's sum (`o3`, on
    /// `xor`) both reach `dmux`, the tile's one wire out for either; the sum
    /// also reaches the lane flip-flop's `d` (`dffd`) without leaving, as
    /// `DFFMUX.XOR` does. A lookup table's `i0` (`lin`) is fed from `track`,
    /// which `dmux` drives in the next tile, so a table is a reader outside
    /// the slice wherever it is. Two tiles of it in a row.
    fn mux_lane() -> RoutingGraph {
        let mut arch = Arch::new("t", "test", 2, 1);
        let mut tile = TileType::new("clb", "logic_tile", 8, 8);
        for name in ["q5", "xor", "dmux", "dffd", "track", "lin"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for (from, to) in [
            (WireRef::local("q5"), WireRef::local("dmux")),
            (WireRef::local("xor"), WireRef::local("dmux")),
            (WireRef::local("xor"), WireRef::local("dffd")),
            (WireRef::local("dmux"), WireRef::at("track", 1, 0)),
            (WireRef::local("track"), WireRef::local("lin")),
        ] {
            tile.pips.push(PipDecl {
                from,
                to,
                bits: Vec::new(),
            });
        }
        for (name, kind, role, wire) in [
            ("five", "ff", "q", "q5"),
            ("carry", "carry", "o3", "xor"),
            ("ff", "ff", "d", "dffd"),
            ("lut", "lut", "i0", "lin"),
        ] {
            let mut bel = BelDecl::new(name, kind);
            bel.pins.push((role.to_owned(), WireRef::local(wire)));
            tile.bels.push(bel);
        }
        arch.tile_types.push(tile);
        for x in 0..2 {
            arch.set_tile(x, 0, 0);
        }
        arch.build_graph()
    }

    /// **Two outputs that need one wire out of a tile are found, and a sum
    /// its own lane's flip-flop reads is not one of them.** `mux_lane` with a
    /// five-input flip-flop whose `q` a table in the next tile reads, beside
    /// a carry whose sum the lane's flip-flop reads: legal, the sum never
    /// leaves the slice, which is what `sad` at seed 2 had and Vivado took
    /// once its `CARRY4` was placed last. The same sum read by a table as
    /// well has to leave by `dmux`, which the `q` holds: one shared exit,
    /// naming both pins and the wire, and the audit reports it. Would catch
    /// a reader inside the tile counted as leaving (the first case refused,
    /// as `SiteRules::contain`'s coarser test would refuse it were the
    /// flip-flop not in the carry's group), a conflict not reported, and the
    /// audit not asking. Would not catch an output with a second way out made
    /// to claim the one (no output here has two), nor a fabric whose walk is
    /// wrong: it reads the graph it is given.
    #[test]
    fn two_outputs_that_need_one_wire_out_of_a_tile_are_found() {
        let graph = mux_lane();
        let at = |name: &str| {
            graph
                .sites
                .iter()
                .position(|s| s.name == name)
                .unwrap_or_else(|| panic!("no site {name}"))
        };
        // s0: the five-input flip-flop's q, read by the next tile's table.
        // s1: the carry's sum, read by the lane's flip-flop, and with
        // `outside` by this tile's table too.
        let build = |outside: bool| {
            let mut specs: Vec<Spec<'_>> = vec![
                ("ff", "FDRE", &[("q", 0, true)]),
                ("carry", "CARRY4", &[("o3", 1, true)]),
                ("ff", "FDRE", &[("d", 1, false)]),
                ("lut", "LUT1", &[("i0", 0, false)]),
            ];
            if outside {
                specs.push(("lut", "LUT1", &[("i0", 1, false)]));
            }
            let netlist = netlist_of(2, &specs);
            let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
            placement.place(0, at("X0Y0/five"));
            placement.place(1, at("X0Y0/carry"));
            placement.place(2, at("X0Y0/ff"));
            placement.place(3, at("X1Y0/lut"));
            if outside {
                placement.place(4, at("X0Y0/lut"));
            }
            (netlist, placement)
        };
        let (netlist, placement) = build(false);
        assert_eq!(shared_exits(&netlist, &graph, &placement), Vec::new());
        let (netlist, placement) = build(true);
        let found = shared_exits(&netlist, &graph, &placement);
        assert_eq!(
            found,
            vec![SharedExit {
                wire: "X0Y0/dmux".to_owned(),
                pins: ["ff0.q".to_owned(), "carry1.o3".to_owned()],
                signals: ["s0".to_owned(), "s1".to_owned()],
            }]
        );
        let shared = SiteRules::find(&netlist, &graph);
        let info: Vec<Placeable> = (0..netlist.instances.len())
            .map(|_| Placeable {
                fixed: None,
                region: None,
                macro_index: None,
                allowed: None,
                soft: false,
            })
            .collect();
        let problems = audit(&netlist, &graph, &placement, &shared, &info);
        assert!(
            problems
                .first()
                .is_some_and(|p| p.contains("`ff0.q`") && p.contains("`X0Y0/dmux`")),
            "{problems:?}"
        );
        let error = PlaceError::Illegal { problems }.to_string();
        assert!(
            error.starts_with("the placement is not one the fabric can hold"),
            "{error}"
        );
    }

    /// One instance for [`netlist_of`]: its kind, primitive and pins.
    type Spec<'a> = (&'a str, &'a str, &'a [(&'a str, usize, bool)]);

    /// A netlist of `instances`, each `(kind, primitive, pins)` with each pin
    /// `(role, signal, whether the instance drives it)`, over `signals`
    /// signals.
    fn netlist_of(signals: usize, instances: &[Spec<'_>]) -> Netlist {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: (0..signals)
                .map(|n| Signal {
                    name: format!("s{n}"),
                    driver: None,
                    sinks: Vec::new(),
                })
                .collect(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        for (instance, (kind, primitive, pins)) in instances.iter().enumerate() {
            let mut own = Vec::new();
            for (role, signal, output) in *pins {
                let pin = netlist.pins.len();
                netlist.pins.push(NetPin {
                    instance,
                    port: role.to_uppercase(),
                    bit: 0,
                    role: (*role).to_owned(),
                    output: *output,
                    signal: Some(*signal),
                    constant: None,
                });
                if *output {
                    netlist.signals[*signal].driver = Some(pin);
                } else {
                    netlist.signals[*signal].sinks.push(pin);
                }
                own.push(pin);
            }
            netlist.instances.push(Instance {
                cell: CellId::from_index(instance),
                name: format!("{kind}{instance}"),
                primitive: (*primitive).to_owned(),
                kind: (*kind).to_owned(),
                pins: own,
                pin: None,
            });
        }
        netlist
    }

    /// Every site of `graph` by kind, as `place` builds it.
    fn kinds_of(graph: &RoutingGraph) -> BTreeMap<String, Vec<usize>> {
        let mut sites_by_kind: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, site) in graph.sites.iter().enumerate() {
            sites_by_kind
                .entry(site.kind.clone())
                .or_default()
                .push(index);
        }
        sites_by_kind
    }

    /// The members of each group `build_clusters` makes of `netlist`, sorted.
    fn clusters_of(netlist: &Netlist, graph: &RoutingGraph, memories: bool) -> Vec<Vec<usize>> {
        let mut info: Vec<Placeable> = (0..netlist.instances.len())
            .map(|_| Placeable {
                fixed: None,
                region: None,
                macro_index: None,
                allowed: None,
                soft: false,
            })
            .collect();
        build_clusters(
            netlist,
            graph,
            &kinds_of(graph),
            &mut info,
            0,
            memories,
            &mut Vec::new(),
        )
        .iter()
        .map(|m| {
            let mut members: Vec<usize> = m.members.iter().map(|(i, _, _)| *i).collect();
            members.sort_unstable();
            members
        })
        .collect()
    }

    /// The kind of a `RAM32X1D`'s places, as `xray::lutram` declares them.
    const RAM_KIND: &str = "lutram_d32";

    /// A `SLICEM` reduced to two `RAM32X1D` places and their flip-flops: the
    /// upper place's output `o6` reaches `ffa`'s `d` inside the tile and the
    /// lower's `o5` `ffb`'s, as a 7-series `C` table's `O6` reaches `CFF` and
    /// its `O5` `C5FF`; both places read the one write address and clock, and
    /// either `d` can come from the tile to the east too. Two tiles.
    fn ram_lane() -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("t", "test", 2, 1);
        let mut tile = TileType::new("clbm", "logic_tile", 8, 8);
        for name in ["o6", "o5", "da", "db", "clk", "wa", "track"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        for (from, to) in [
            (WireRef::local("o6"), WireRef::local("da")),
            (WireRef::local("o5"), WireRef::local("db")),
            (WireRef::at("track", 1, 0), WireRef::local("da")),
            (WireRef::at("track", 1, 0), WireRef::local("db")),
            (WireRef::at("track", 1, 0), WireRef::local("wa")),
            (WireRef::local("o6"), WireRef::local("track")),
            (WireRef::local("o5"), WireRef::local("track")),
        ] {
            tile.pips.push(PipDecl {
                from,
                to,
                bits: Vec::new(),
            });
        }
        for (name, out) in [("ram", "o6"), ("ram_lo", "o5")] {
            let mut ram = BelDecl::new(name, RAM_KIND);
            ram.pins.push(("dout".to_owned(), WireRef::local(out)));
            ram.pins.push(("wclk".to_owned(), WireRef::local("clk")));
            ram.pins.push(("waddr0".to_owned(), WireRef::local("wa")));
            tile.bels.push(ram);
        }
        for (name, d) in [("ffa", "da"), ("ffb", "db")] {
            let mut ff = BelDecl::new(name, "ff");
            ff.pins.push(("d".to_owned(), WireRef::local(d)));
            ff.pins.push(("clk".to_owned(), WireRef::local("clk")));
            tile.bels.push(ff);
        }
        arch.tile_types.push(tile);
        for x in 0..2 {
            arch.set_tile(x, 0, 0);
        }
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// **A distributed RAM takes the flip-flop it registers into, with
    /// `memory_packing` only.** Signals: 0 and 1 the RAMs' outputs, 2 the
    /// clock, 3 the address, 4 another clock. Would catch `registered_tables`
    /// not offered a RAM (no group with the option on), offered one without
    /// the option (a group with it off, which is what `--memories legacy` and
    /// the Husky's builds must not see), and a flip-flop on another clock than
    /// the RAM's write clock joined (a group no slice holds, since its
    /// flip-flops take that clock). And that the two RAMs, which share their
    /// address, are not made one group: putting a slice's two `RAM32X1D` in
    /// one, as Vivado does, was measured and cost the clock (see
    /// `docs/fpga-vivado-parity.md`, "Packing against Vivado's"). Would not
    /// catch the RAM's write enable unchecked against the flip-flop's, which
    /// this lane has no wire for; the lutram suite's
    /// `a_rams_write_enable_does_not_enable_its_slices_flip_flops` builds it.
    #[test]
    fn a_ram_takes_the_flip_flops_it_registers_when_memories_are_packed() {
        let (_, graph) = ram_lane();
        let ram = |out: usize| {
            vec![
                ("dout", out, true),
                ("wclk", 2, false),
                ("waddr0", 3, false),
            ]
        };
        let build = |ff_clock: usize, memories: bool| {
            let (r0, r1) = (ram(0), ram(1));
            let f0 = [("d", 0, false), ("clk", ff_clock, false)];
            let f1 = [("d", 1, false), ("clk", 2, false)];
            let netlist = netlist_of(
                5,
                &[
                    (RAM_KIND, "RAM32X1D", &r0),
                    (RAM_KIND, "RAM32X1D", &r1),
                    ("ff", "FDRE", &f0),
                    ("ff", "FDRE", &f1),
                ],
            );
            clusters_of(&netlist, &graph, memories)
        };
        assert_eq!(build(2, false), Vec::<Vec<usize>>::new());
        assert_eq!(build(2, true), vec![vec![0, 2], vec![1, 3]]);
        assert_eq!(build(4, true), vec![vec![1, 3]]);
    }

    /// Bit zero of each RAM32M port reaches the five-input flip-flop.
    /// If another reader needs that bit, the flip-flop's Q would need
    /// the same exit. The upper bit can still take a local flip-flop.
    #[test]
    fn a_shared_ram32m_lower_output_keeps_its_exit() {
        for (lower, upper) in [
            ("doa0", "doa1"),
            ("dob0", "dob1"),
            ("doc0", "doc1"),
            ("dod0", "dod1"),
        ] {
            let (mut arch, _) = ram_lane();
            let bels = &mut arch.tile_types[0].bels;
            bels.remove(1);
            let ram = &mut bels[0];
            ram.kind = "lutram_m32".to_owned();
            ram.pins[0].0 = upper.to_owned();
            ram.pins.push((lower.to_owned(), WireRef::local("o5")));
            let graph = arch.build_graph();
            let build = |port, shared| {
                let pins = [(port, 0, true), ("wclk", 1, false)];
                let ff = [("d", 0, false), ("clk", 1, false)];
                let other = [("d", 0, false), ("clk", 2, false)];
                let mut cells: Vec<Spec<'_>> =
                    vec![("lutram_m32", "RAM32M", &pins), ("ff", "FDRE", &ff)];
                if shared {
                    cells.push(("ff", "FDRE", &other));
                }
                clusters_of(&netlist_of(3, &cells), &graph, true)
            };
            assert!(build(lower, true).is_empty(), "{lower}");
            assert_eq!(build(lower, false), vec![vec![0, 1]], "{lower}");
            assert_eq!(build(upper, true), vec![vec![0, 1]], "{upper}");
        }
    }

    /// **A `RAM32X1D` the anneal left on its second place is moved to its
    /// usual one, with its flip-flop, and of two the earlier cell takes the
    /// usual place**, as Vivado's are (`seat_usual_places`). The cells are
    /// put where a placement might leave them, so this holds whatever the
    /// placer's default does: `tests/fpga_xray_lutram_vivado.rs` sees the
    /// same only through the placement it happens to get, which is how it
    /// went red on 2026-12-12. Would catch the pass not running, moving a
    /// cell without its registered output, refusing the single flip-flop in
    /// that output's way, ordering a pair the other way round, and moving a
    /// pair already in order. Would not catch the bits of either place,
    /// which `xray::lutram` declares and the lutram suite compares.
    #[test]
    fn a_ram_on_its_second_place_takes_its_usual_one() {
        let (mut arch, _) = ram_lane();
        arch.tile_types[0].bels[1].name = "ram_LO".to_owned();
        let graph = arch.build_graph();
        let site = |name: &str| {
            graph
                .sites
                .iter()
                .position(|s| s.name == format!("X0Y0/{name}"))
                .unwrap()
        };
        let ram = |out: usize| {
            vec![
                ("dout", out, true),
                ("wclk", 2, false),
                ("waddr0", 3, false),
            ]
        };
        // `seat_usual_places` on `cells` placed as `at`, returning where
        // each cell ends up.
        let run = |cells: &[Spec<'_>], at: &[&str]| -> Vec<String> {
            let netlist = netlist_of(6, cells);
            let mut info: Vec<Placeable> = (0..netlist.instances.len())
                .map(|_| Placeable {
                    fixed: None,
                    region: None,
                    macro_index: None,
                    allowed: None,
                    soft: false,
                })
                .collect();
            let macros = build_clusters(
                &netlist,
                &graph,
                &kinds_of(&graph),
                &mut info,
                0,
                true,
                &mut Vec::new(),
            );
            let shared = SiteRules::find(&netlist, &graph);
            let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
            for (cell, name) in at.iter().enumerate() {
                placement.place(cell, site(name));
            }
            seat_usual_places(&netlist, &graph, &info, &macros, &shared, &mut placement);
            assert!(placement.clash().is_none());
            (0..netlist.instances.len())
                .map(|cell| graph.sites[placement.site_of(cell).unwrap()].bel.clone())
                .collect()
        };
        let (r0, r1) = (ram(0), ram(1));
        let f0 = [("d", 0, false), ("clk", 2, false)];
        let f1 = [("d", 1, false), ("clk", 2, false)];
        let other = [("d", 4, false), ("clk", 2, false)];

        // A lone one, its flip-flop beside it and another in the way.
        let lone: [Spec<'_>; 3] = [
            (RAM_KIND, "RAM32X1D", &r0),
            ("ff", "FDRE", &f0),
            ("ff", "FDRE", &other),
        ];
        assert_eq!(run(&lone, &["ram_LO", "ffb", "ffa"]), ["ram", "ffa", "ffb"]);
        assert_eq!(run(&lone, &["ram", "ffa", "ffb"]), ["ram", "ffa", "ffb"]);

        // Two, each with its flip-flop: the earlier takes the usual place.
        let two: [Spec<'_>; 4] = [
            (RAM_KIND, "RAM32X1D", &r0),
            (RAM_KIND, "RAM32X1D", &r1),
            ("ff", "FDRE", &f0),
            ("ff", "FDRE", &f1),
        ];
        assert_eq!(
            run(&two, &["ram_LO", "ram", "ffb", "ffa"]),
            ["ram", "ram_LO", "ffa", "ffb"]
        );
        assert_eq!(
            run(&two, &["ram", "ram_LO", "ffa", "ffb"]),
            ["ram", "ram_LO", "ffa", "ffb"]
        );
    }

    /// Two tiles with a delay feeding a serialiser's `ddly`: the first tile's
    /// two serialiser places on **one wire**, as a 7-series `_SING` IO tile
    /// declares both halves' `ILOGIC`s on its one half's wires
    /// (`xray::iologic`), and the second's on one each. With `apart` the
    /// first tile's two are on two wires that still reach the one delay.
    fn ddly_tiles(apart: bool) -> RoutingGraph {
        let mut arch = Arch::new("t", "test", 2, 1);
        for (index, twin) in [true, false].into_iter().enumerate() {
            let mut tile = TileType::new(format!("ioi{index}"), "io_tile", 8, 8);
            for name in ["out", "ddly0", "ddly1"] {
                tile.wires.push(WireDecl {
                    name: name.to_owned(),
                    dx: 0,
                    dy: 0,
                });
            }
            let mut delay = BelDecl::new("delay", "iodelay");
            delay
                .pins
                .push(("dataout".to_owned(), WireRef::local("out")));
            tile.bels.push(delay);
            let (first, second) = if twin && !apart {
                ("ddly0", "ddly0")
            } else {
                ("ddly0", "ddly1")
            };
            for (name, wire) in [("ilogic0", first), ("ilogic1", second)] {
                let mut ilogic = BelDecl::new(name, "ddr_in");
                ilogic.pins.push(("ddly".to_owned(), WireRef::local(wire)));
                tile.bels.push(ilogic);
            }
            tile.pips.push(PipDecl {
                from: WireRef::local("out"),
                to: WireRef::local("ddly0"),
                bits: Vec::new(),
            });
            if twin {
                tile.pips.push(PipDecl {
                    from: WireRef::local("out"),
                    to: WireRef::local("ddly1"),
                    bits: Vec::new(),
                });
            }
            arch.tile_types.push(tile);
            arch.set_tile(u32::try_from(index).unwrap_or(0), 0, index);
        }
        arch.build_graph()
    }

    /// **Two sinks on one wire are one site seen twice, not a connection
    /// fed from two places.** In `ddly_tiles` the second tile's first
    /// serialiser place is reached from its delay alone; the first tile's
    /// two places are twins. Would catch the twins making the whole relation
    /// none, which placed a delay of the fabric in one IO tile and the
    /// serialiser it feeds in another, unroutable (`ddly_datain`), and the
    /// twins taken into the relation, either of which would let a group sit
    /// on a place whose twin something else may hold. The second case is
    /// the rule as it was: two places on two wires that reach one delay are
    /// no dedicated connection, and stay none. Would not catch a `_SING`
    /// tile declared another way; `tests/fpga_xray_idelay.rs` builds
    /// `ddly_datain` on the part's own tiles.
    #[test]
    fn two_sinks_on_one_wire_are_one_site_seen_twice() {
        let key = (
            "ddr_in".to_owned(),
            "ddly".to_owned(),
            "iodelay".to_owned(),
            "dataout".to_owned(),
        );
        let relation = |graph: &RoutingGraph| {
            let mut pins_at: HashMap<NodeId, Vec<(usize, String)>> = HashMap::new();
            for (index, site) in graph.sites.iter().enumerate() {
                for (role, node) in &site.pins {
                    pins_at
                        .entry(*node)
                        .or_default()
                        .push((index, role.clone()));
                }
            }
            find_relation(graph, &pins_at, &kinds_of(graph), &key)
        };
        let graph = ddly_tiles(false);
        let found = relation(&graph).expect("the second tile's connection is dedicated");
        let name = |site: Option<usize>| site.map(|s| graph.sites[s].name.clone());
        let in_tile = |tile: (u32, u32), bel: &str| {
            (0..graph.sites.len())
                .find(|s| graph.sites[*s].tile == tile && graph.sites[*s].bel == bel)
                .unwrap()
        };
        let (twin0, twin1) = (in_tile((0, 0), "ilogic0"), in_tile((0, 0), "ilogic1"));
        let (second, delay) = (in_tile((1, 0), "ilogic0"), in_tile((1, 0), "delay"));
        assert_eq!(name(found.driver_of.get(second)), name(Some(delay)));
        assert_eq!(name(found.sink_of.get(delay)), name(Some(second)));
        assert_eq!(found.driver_of.get(twin0), None);
        assert_eq!(found.driver_of.get(twin1), None);
        assert!(relation(&ddly_tiles(true)).is_none());
    }

    /// A lookup table, a flip-flop and a carry, each pin `(role, signal,
    /// whether the instance drives it)`.
    fn lane_netlist(pins: [&[(&str, usize, bool)]; 3]) -> Netlist {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: (0..4)
                .map(|n| Signal {
                    name: format!("s{n}"),
                    driver: None,
                    sinks: Vec::new(),
                })
                .collect(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        for (instance, (kind, pins)) in ["lut", "ff", "carry"].iter().zip(pins).enumerate() {
            let mut own = Vec::new();
            for (role, signal, output) in pins {
                let pin = netlist.pins.len();
                netlist.pins.push(NetPin {
                    instance,
                    port: role.to_uppercase(),
                    bit: 0,
                    role: (*role).to_owned(),
                    output: *output,
                    signal: Some(*signal),
                    constant: None,
                });
                if *output {
                    netlist.signals[*signal].driver = Some(pin);
                } else {
                    netlist.signals[*signal].sinks.push(pin);
                }
                own.push(pin);
            }
            netlist.instances.push(Instance {
                cell: CellId::from_index(instance),
                name: format!("{kind}{instance}"),
                primitive: (*kind).to_uppercase(),
                kind: (*kind).to_owned(),
                pins: own,
                pin: None,
            });
        }
        netlist
    }

    /// **A wire nothing routes into carries what its bel drives, or
    /// nothing.** The rule `SiteRules::fits` adds to the pool matching,
    /// asked of one lane in its three cases.
    ///
    /// Would catch: an idle `O5` counted as room for any signal, which is
    /// what offering it to the flip-flop's data mux did — the placer
    /// filled slices on it, and the router then had one bypass wire for
    /// two signals (66 nodes overused on the ChipWhisperer-Husky); and a
    /// signal driven onto `O5` held to `O5` for its readers too, which
    /// refused a flip-flop reading its own lane's `O5` (it goes out
    /// through the output mux and back in on `AX`) and stopped the Husky's
    /// placement with every site of the kind free. Also that
    /// `SiteRules::refusal`, which the legaliser's error is made of, says
    /// no exactly when `allows` does and names the carry's `di`. Would not
    /// catch a pool wrongly drawn, which is `captive_pool`'s and not this.
    #[test]
    fn a_wire_nothing_routes_into_carries_only_what_drives_it() {
        let (_, graph) = lane();
        let here: Vec<usize> = (0..graph.sites.len())
            .filter(|s| graph.sites[*s].tile == (0, 0))
            .collect();
        let site = |kind: &str| {
            *here
                .iter()
                .find(|s| graph.sites[**s].kind == kind)
                .unwrap_or_else(|| panic!("no `{kind}` site"))
        };
        let (lut, ff, carry) = (site("lut"), site("ff"), site("carry"));
        let fits = |netlist: &Netlist| -> bool {
            let rules = SiteRules::find(netlist, &graph);
            let mut placement = Placement::new(netlist.instances.len(), graph.sites.len());
            placement.place(0, lut);
            placement.place(1, ff);
            let allowed = rules.allows(&placement, &[(2, carry)]);
            // What the legaliser's error reports agrees with the check,
            // and names the pin that ran out.
            let why = rules.refusal(&placement, 2, carry);
            assert_eq!(allowed, why.is_none(), "{why:?}");
            if let Some(why) = why {
                assert!(why.contains("`di`"), "{why}");
            }
            allowed
        };
        // A plain table, a flip-flop and a generate both fed from
        // elsewhere: one bypass wire for two signals, and `O5` is no help
        // because nothing drives it.
        let plain = lane_netlist([&[("o", 0, true)], &[("d", 1, false)], &[("di", 2, false)]]);
        assert!(!fits(&plain), "an idle `O5` counted as a wire");
        // The generate off the table's own `O5`: the bypass is the
        // flip-flop's.
        let paired = lane_netlist([
            &[("o", 0, true), ("o5", 2, true)],
            &[("d", 1, false)],
            &[("di", 2, false)],
        ]);
        assert!(fits(&paired), "a generate off its own table's `O5`");
        // A flip-flop reading the table's `O5`, with no generate in the
        // way: out through the output mux and back in on the bypass.
        let looped = lane_netlist([&[("o", 0, true), ("o5", 1, true)], &[("d", 1, false)], &[]]);
        assert!(fits(&looped), "a flip-flop reading its own lane's `O5`");
        // And beside a generate that needs the bypass too, it cannot.
        let crowded = lane_netlist([
            &[("o", 0, true), ("o5", 1, true)],
            &[("d", 1, false)],
            &[("di", 2, false)],
        ]);
        assert!(!fits(&crowded), "two signals on one bypass wire");
    }

    /// **A distributed RAM moves into a slice whose tables are taken, and
    /// the tables go where it was.** Two tiles of a RAM bel blocking two
    /// lookup-table bels: the RAM in the first, tables on both blocked
    /// sites of the second. Moving the RAM alone is illegal;
    /// [`evict_blockers`] moves each table onto its own bel in the first
    /// tile, and that is legal. A fixed table in the way, or a blocked bel
    /// with no like site in the tile being left, gives nothing.
    ///
    /// Would catch the eviction leaving a table on a site the RAM blocks,
    /// sending a table to the wrong bel, or moving a cell it must not.
    /// Would not catch the anneal never proposing it, which only the
    /// Husky Plus's placements say anything about.
    #[test]
    fn a_ram_moves_into_a_slice_and_its_tables_move_out() {
        let mut arch = Arch::new("t", "test", 2, 1);
        let mut tile = TileType::new("logic", "logic_tile", 8, 8);
        let mut ram = BelDecl::new("ram", "lutram");
        ram.blocks = vec!["lutd".to_owned(), "lutc".to_owned()];
        tile.bels.push(ram);
        for name in ["lutd", "lutc", "luta"] {
            tile.bels.push(BelDecl::new(name, "lut"));
        }
        arch.tile_types.push(tile);
        for x in 0..2 {
            arch.set_tile(x, 0, 0);
        }
        let graph = arch.build_graph();
        let site = |bel: &str, x: u32| {
            (0..graph.sites.len())
                .find(|s| graph.sites[*s].bel == bel && graph.sites[*s].tile == (x, 0))
                .unwrap_or_else(|| panic!("no `{bel}` site at {x}"))
        };
        let instance = |index: usize, kind: &str| Instance {
            cell: CellId::from_index(index),
            name: format!("i{index}"),
            primitive: kind.to_uppercase(),
            kind: kind.to_owned(),
            pins: Vec::new(),
            pin: None,
        };
        let netlist = Netlist {
            instances: vec![
                instance(0, "lutram"),
                instance(1, "lut"),
                instance(2, "lut"),
            ],
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let rules = SiteRules::find(&netlist, &graph);
        let mut placement = Placement::new(3, graph.sites.len());
        placement.place(0, site("ram", 0));
        placement.place(1, site("lutd", 1));
        placement.place(2, site("lutc", 1));
        let mut info: Vec<Placeable> = (0..3)
            .map(|_| Placeable {
                fixed: None,
                region: None,
                macro_index: None,
                allowed: None,
                soft: false,
            })
            .collect();
        let alone = vec![(0, site("ram", 1))];
        assert!(
            !rules.allows(&placement, &alone),
            "the tables block the RAM"
        );
        assert_eq!(
            evict_blockers(&graph, &info, &rules, &placement, alone.clone()),
            Some(vec![
                (0, site("ram", 1)),
                (1, site("lutd", 0)),
                (2, site("lutc", 0)),
            ])
        );
        info[2].fixed = Some(site("lutc", 1));
        assert_eq!(
            evict_blockers(&graph, &info, &rules, &placement, alone.clone()),
            None,
            "a fixed table stays, and so does the RAM"
        );
        info[2].fixed = None;
        // Leaving from a site that blocks nothing, there is nowhere like.
        let mut free = Placement::new(3, graph.sites.len());
        free.place(0, site("luta", 0));
        free.place(1, site("lutd", 1));
        free.place(2, site("lutc", 1));
        assert_eq!(evict_blockers(&graph, &info, &rules, &free, alone), None);
    }

    /// **A cell that leaves a tile can break it.** A lookup table whose
    /// `O6` the flip-flop beside it reads, and a carry whose generate
    /// comes in on the bypass: legal, the flip-flop off `O6` and the carry
    /// off `ax`. Moving the table to the next tile leaves the flip-flop
    /// wanting `ax` too, and two signals on one wire.
    ///
    /// Would catch the legality check looking only at the tiles a move
    /// arrives at, which is what it did: the annealer would accept the
    /// move and the router find the conflict. Would not catch a pool drawn
    /// wrongly in the first place.
    #[test]
    fn a_cell_that_leaves_a_tile_can_break_it() {
        let (_, graph) = lane();
        let site = |kind: &str, x: u32| {
            (0..graph.sites.len())
                .find(|s| graph.sites[*s].kind == kind && graph.sites[*s].tile == (x, 0))
                .unwrap_or_else(|| panic!("no `{kind}` site at {x}"))
        };
        let netlist = lane_netlist([&[("o", 0, true)], &[("d", 0, false)], &[("di", 2, false)]]);
        let rules = SiteRules::find(&netlist, &graph);
        let mut placement = Placement::new(3, graph.sites.len());
        placement.place(0, site("lut", 0));
        placement.place(1, site("ff", 0));
        assert!(
            rules.allows(&placement, &[(2, site("carry", 0))]),
            "the flip-flop reads `O6` and the carry has `ax`"
        );
        placement.place(2, site("carry", 0));
        assert!(
            !rules.allows(&placement, &[(0, site("lut", 1))]),
            "with the table gone, the flip-flop and the carry both want `ax`"
        );
    }

    /// A tile with **two** control wires for four flip-flops, and a
    /// memory whose own control pin is joined to one of them: the shape of
    /// an ECP5 logic tile's `LSR0`/`LSR1` with a `TRELLIS_DPR16X4` in it.
    ///
    /// `feed` is where the two wires come from. A wire the interconnect
    /// can drive is a **cut** the pool walk stops at; one that nothing
    /// outside the tile drives is not a control wire at all, which is the
    /// case the second half of the test below covers.
    fn budget(width: u32, height: u32, feed: bool) -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("t", "test", width, height);
        let mut tile = TileType::new("logic", "logic_tile", 8, 8);
        for name in ["lsr0", "lsr1", "wre", "track"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        // The memory's control pin, wired to `lsr1` and to nothing else.
        tile.pips.push(PipDecl {
            from: WireRef::local("lsr1"),
            to: WireRef::local("wre"),
            bits: Vec::new(),
        });
        let mut ram = BelDecl::new("ram", "lutram");
        ram.pins.push(("we".to_owned(), WireRef::local("wre")));
        tile.bels.push(ram);
        // Four flip-flops, each with a mux of its own over the two wires.
        for slice in 0..4 {
            let mux = format!("mux{slice}");
            tile.wires.push(WireDecl {
                name: mux.clone(),
                dx: 0,
                dy: 0,
            });
            for wire in ["lsr0", "lsr1"] {
                tile.pips.push(PipDecl {
                    from: WireRef::local(wire),
                    to: WireRef::local(&mux),
                    bits: Vec::new(),
                });
            }
            let mut ff = BelDecl::new(format!("ff{slice}"), "ff");
            ff.pins.push(("rst".to_owned(), WireRef::local(&mux)));
            tile.bels.push(ff);
        }
        if feed {
            // What makes `lsr0` and `lsr1` the frontier: the interconnect
            // reaches them, so the walk stops there instead of going on.
            for wire in ["lsr0", "lsr1"] {
                tile.pips.push(PipDecl {
                    from: WireRef::at("track", 1, 0),
                    to: WireRef::local(wire),
                    bits: Vec::new(),
                });
            }
        }
        arch.tile_types.push(tile);
        for y in 0..height {
            for x in 0..width {
                arch.set_tile(x, y, 0);
            }
        }
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// `n` flip-flops whose resets come from `groups` distinct signals,
    /// round-robin, with a `lutram` in front of them whose write enable is
    /// a signal of its own.
    fn reset_by(n: usize, groups: usize) -> Netlist {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: Vec::new(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        for g in 0..groups {
            netlist.signals.push(Signal {
                name: format!("rst{g}"),
                driver: None,
                sinks: Vec::new(),
            });
        }
        netlist.signals.push(Signal {
            name: "we".to_owned(),
            driver: None,
            sinks: Vec::new(),
        });
        let cell = |netlist: &mut Netlist, kind: &str, role: &str, signal: usize| {
            let instance = netlist.instances.len();
            let pin = netlist.pins.len();
            netlist.pins.push(NetPin {
                instance,
                port: role.to_uppercase(),
                bit: 0,
                role: role.to_owned(),
                output: false,
                signal: Some(signal),
                constant: None,
            });
            netlist.signals[signal].sinks.push(pin);
            netlist.instances.push(Instance {
                cell: CellId::from_index(instance),
                name: format!("{kind}{instance}"),
                primitive: "P".to_owned(),
                kind: kind.to_owned(),
                pins: vec![pin],
                pin: None,
            });
        };
        cell(&mut netlist, "lutram", "we", groups);
        for i in 0..n {
            cell(&mut netlist, "ff", "rst", i % groups);
        }
        netlist
    }

    /// A tile's control wires are a **budget**, and a cell that is joined
    /// to one of them has spent it.
    ///
    /// This is the ECP5's `LSR0`/`LSR1` with a distributed RAM in the tile,
    /// which is where it was found: `oversubscribed node X24Y3/LSR1`, on a
    /// design with 32 `TRELLIS_DPR16X4` and two reset nets. The rule is the
    /// weak one — a flip-flop with no reset, or with the *same* reset as
    /// the tile already carries, is welcome — and the wires it applies to
    /// are read off the graph rather than named.
    #[test]
    fn a_control_wire_is_a_budget_and_a_memory_spends_one() {
        // One reset and one write enable: two signals, two wires, and the
        // memory may share its tile with all four flip-flops.
        let (arch, graph) = budget(2, 2, true);
        let netlist = reset_by(4, 1);
        let (placement, _) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .expect("one reset beside a memory fits");
        let ram = graph.sites[placement.site_of(0).unwrap()].tile;
        assert_eq!(
            (1..5)
                .filter(|i| graph.sites[placement.site_of(*i).unwrap()].tile == ram)
                .count(),
            4,
            "a memory must not sterilise its tile's flip-flops: that is the strong rule, and it \
             is not what `ecppack` does"
        );

        // Two resets and a write enable is three signals for two wires, so
        // the tile that holds the memory can hold only one of the two
        // reset domains.
        let netlist = reset_by(4, 2);
        let (placement, _) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .expect("four tiles is room enough to separate them");
        let ram = graph.sites[placement.site_of(0).unwrap()].tile;
        let mut wanted: Vec<usize> = (1..5)
            .filter(|i| graph.sites[placement.site_of(*i).unwrap()].tile == ram)
            .map(|i| (i - 1) % 2)
            .collect();
        wanted.sort_unstable();
        wanted.dedup();
        assert!(
            wanted.len() <= 1,
            "the memory's tile holds flip-flops of {} reset domains, and it has one wire left",
            wanted.len()
        );

        // And the predicate, since a placement could pass by luck.
        let shared = SiteRules::find(&netlist, &graph);
        assert!(!shared.trivial());
        let sites: Vec<usize> = (0..graph.sites.len())
            .filter(|s| graph.sites[*s].tile == (0, 0))
            .collect();
        let mut held = Placement::new(netlist.instances.len(), graph.sites.len());
        held.place(0, sites[0]);
        held.place(1, sites[1]);
        assert!(
            shared.allows(&held, &[(3, sites[2])]),
            "`ff3` resets from `rst0`, which this tile already carries"
        );
        assert!(
            !shared.allows(&held, &[(2, sites[2])]),
            "`ff2` resets from `rst1`, and the memory has spent the other wire"
        );

        // The pool is the same whether or not the interconnect reaches the
        // two wires: a wire nothing drives stops the walk too, because it
        // is a source and not a choice. What it is *not* is a wire only one
        // bel can reach — that is the bel's own business, and a tile of one
        // bel has no pool at all, which is every family but the ECP5 today
        // and is why the check costs them nothing.
        let (_, loose) = budget(2, 2, false);
        assert_eq!(
            SiteRules::find(&reset_by(4, 2), &loose).groups.len(),
            4,
            "one pool per tile either way"
        );
        let (_, plain) = grid(2, 2);
        assert!(
            SiteRules::find(&chain(2), &plain).groups.is_empty(),
            "a one-bel tile shares nothing, so there is no budget to keep"
        );
    }

    /// Random moves on `graph` of `netlist`'s cells, each judged three
    /// ways: by `allows` on the placement it starts from, by `allows_made`
    /// on the placement it makes, and — with its cells lifted off — by
    /// `allows_lifted` against `allows`. Returns how many were legal and
    /// how many were not, so a caller can see both answers were asked.
    fn judge_three_ways(netlist: &Netlist, graph: &RoutingGraph, seed: u64) -> (usize, usize) {
        let rules = SiteRules::find(netlist, graph);
        assert!(!rules.trivial());
        let mut rng = Rng::new(seed);
        let n = netlist.instances.len();
        let of_kind = |kind: &str| -> Vec<usize> {
            (0..graph.sites.len())
                .filter(|s| graph.sites[*s].kind == kind)
                .collect()
        };
        let (mut legal, mut illegal) = (0, 0);
        for _ in 0..400 {
            // A placement of a random subset of the cells.
            let mut pre = Placement::new(n, graph.sites.len());
            for (instance, inst) in netlist.instances.iter().enumerate() {
                let sites = of_kind(&inst.kind);
                let site = sites[rng.below(sites.len())];
                if rng.below(4) != 0 && pre.instance_at(site).is_none() {
                    pre.place(instance, site);
                }
            }
            // A move of up to twelve cells, so that both the scan and the
            // sorted search of `occupant_after` are compared: each to a
            // distinct site of its kind that is free or that a cell of the
            // move leaves.
            let size = 1 + rng.below(12.min(n));
            let mut cells: Vec<usize> = (0..n).collect();
            for i in 0..size {
                let j = i + rng.below(n - i);
                cells.swap(i, j);
            }
            cells.truncate(size);
            let mut moving: Vec<(usize, usize)> = Vec::new();
            for instance in &cells {
                let sites: Vec<usize> = of_kind(&netlist.instances[*instance].kind)
                    .into_iter()
                    .filter(|s| {
                        pre.instance_at(*s)
                            .is_none_or(|holder| cells.contains(&holder))
                            && !moving.iter().any(|(_, t)| t == s)
                    })
                    .collect();
                if !sites.is_empty() {
                    moving.push((*instance, sites[rng.below(sites.len())]));
                }
            }
            if moving.is_empty() {
                continue;
            }
            let before = rules.allows(&pre, &moving);
            let mut made = pre.clone();
            for (instance, _) in &moving {
                made.unplace(*instance);
            }
            let mut lifted = made.clone();
            for (instance, site) in &moving {
                made.place(*instance, *site);
            }
            let left = moving.iter().filter_map(|(i, _)| pre.site_of(*i));
            assert_eq!(
                rules.allows_made(&made, &moving, left),
                before,
                "a made move is judged as the move is: {moving:?}"
            );
            let unmoved = lifted.clone();
            assert_eq!(
                rules.allows_lifted(&mut lifted, &moving),
                rules.allows(&unmoved, &moving),
                "a lifted group is judged as `allows` judges it: {moving:?}"
            );
            assert_eq!(lifted, unmoved, "and the placement is left as it was");
            if before {
                legal += 1;
            } else {
                illegal += 1;
            }
        }
        (legal, illegal)
    }

    /// **Asked of the placement a move has made, legality is what it was
    /// of the placement the move started from**, and a lifted group is
    /// judged as `allows` judges it — on a tile with a control budget and
    /// on a lane whose exits and bypass are shared, over random moves of
    /// one to twelve cells.
    ///
    /// Would catch the annealer's cheaper question giving another answer
    /// than the one it replaced: an `after` that missed a cell leaving a
    /// site, or the pools of the sites left not being asked about. That
    /// would change placements, which the bitstream hashes of the designs
    /// placed before and after the change would also show, but only for
    /// the designs that happened to exercise it. Would not catch both
    /// being wrong in the same way.
    #[test]
    fn a_made_move_is_judged_as_the_move_was() {
        let (_, graph) = budget(3, 2, true);
        let (legal, illegal) = judge_three_ways(&reset_by(14, 3), &graph, 1);
        assert!(legal > 20 && illegal > 20, "{legal} legal, {illegal} not");
        let (_, graph) = lane();
        let netlist = lane_netlist([&[("o", 0, true)], &[("d", 0, false)], &[("di", 2, false)]]);
        let (legal, illegal) = judge_three_ways(&netlist, &graph, 2);
        assert!(legal > 20 && illegal > 20, "{legal} legal, {illegal} not");
    }

    /// **The search outwards finds the site the scan of every site
    /// found**: the same answer, or none, over random placements on tiles
    /// with a control budget — so that the opening penalty and legality
    /// both decide — for targets on and off the grid, with and without a
    /// region, and with a list of allowed sites.
    ///
    /// Would catch the search stopping a ring early or late, a tie at one
    /// distance going to another site than the lowest, or the penalty
    /// taken for a nearness it does not have: each seats a cell elsewhere
    /// and changes the placement. Would not catch the search being slow.
    #[test]
    fn the_nearest_free_site_is_the_scans_own() {
        let (_, graph) = budget(6, 5, true);
        let netlist = reset_by(118, 3);
        let shared = SiteRules::find(&netlist, &graph);
        let mut sites_by_kind: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, site) in graph.sites.iter().enumerate() {
            sites_by_kind
                .entry(site.kind.clone())
                .or_default()
                .push(index);
        }
        let by_tile: BTreeMap<&str, TileSites> = sites_by_kind
            .iter()
            .map(|(kind, sites)| (kind.as_str(), TileSites::new(&graph, sites)))
            .collect();
        let none: BTreeMap<&str, TileSites> = BTreeMap::new();
        let mut rng = Rng::new(11);
        let n = netlist.instances.len();
        let (mut found, mut lost) = (0, 0);
        for _ in 0..600 {
            // Each cell on a free site of its kind, most of them: a die
            // from a third to nearly full.
            let mut placement = Placement::new(n, graph.sites.len());
            let crowd = 1 + rng.below(16);
            for instance in 0..n {
                let free: Vec<usize> = sites_by_kind[&netlist.instances[instance].kind]
                    .iter()
                    .copied()
                    .filter(|s| placement.instance_at(*s).is_none())
                    .collect();
                if !free.is_empty() && rng.below(crowd + 1) != 0 {
                    placement.place(instance, free[rng.below(free.len())]);
                }
            }
            let instance = rng.below(n);
            placement.unplace(instance);
            let kind = netlist.instances[instance].kind.as_str();
            let target = (
                u32::try_from(rng.below(9)).unwrap(),
                u32::try_from(rng.below(8)).unwrap(),
            );
            let region = (rng.below(3) == 0).then_some(Rect {
                x0: 1,
                y0: 0,
                x1: 3,
                y1: 2,
            });
            let allowed: Option<Vec<usize>> = (rng.below(4) == 0).then(|| {
                sites_by_kind[kind]
                    .iter()
                    .copied()
                    .filter(|_| rng.below(2) == 0)
                    .collect()
            });
            let ask = |index: &BTreeMap<&str, TileSites>| {
                nearest_free(
                    &sites_by_kind,
                    index,
                    kind,
                    region.as_ref(),
                    allowed.as_deref(),
                    target,
                    &shared,
                    instance,
                    &placement,
                    OPENING,
                )
            };
            let outwards = ask(&by_tile);
            assert_eq!(outwards, ask(&none), "{kind} to {target:?} in {region:?}");
            if outwards.is_some() {
                found += 1;
            } else {
                lost += 1;
            }
        }
        assert!(found > 100 && lost > 10, "{found} found, {lost} not");
    }

    /// The tiles by distance are the whole grid sorted, as the legaliser
    /// sorted it: for targets inside the grid, on its edges and corners and
    /// past them, and for grids of one row, one column and none.
    ///
    /// Would catch a tile left out or given twice, a ring visited out of
    /// order or its tiles not by `x` and then `y` — each of which changes
    /// where a macro is seated. Would not catch it being slow.
    #[test]
    fn the_tiles_by_distance_are_the_grid_sorted() {
        for (width, height) in [(7, 5), (1, 6), (6, 1), (1, 1), (0, 4), (4, 0)] {
            for target in [(0, 0), (3, 2), (6, 4), (0, 4), (9, 1), (2, 8), (20, 20)] {
                let mut sorted: Vec<(u64, u32, u32)> = Vec::new();
                for y in 0..height {
                    for x in 0..width {
                        sorted.push((manhattan(target, (x, y)), x, y));
                    }
                }
                sorted.sort();
                let made: Vec<(u64, u32, u32)> = tiles_by_distance(target, width, height).collect();
                assert_eq!(made, sorted, "{width} by {height} around {target:?}");
            }
        }
    }

    /// [`TileSites`] answers as the hash map it replaced: for every tile,
    /// the sites of the list on it in the list's order, `None` for a tile
    /// with none and for one off the grid — over a kind with several sites
    /// a tile and over a list with gaps in it.
    ///
    /// Would catch a site filed under the wrong tile, a tile's sites out
    /// of order, which changes which anchor an exact group tries first and
    /// so the placement, or a run that reads into the next tile. Would not
    /// catch the index being slower than the map.
    #[test]
    fn the_sites_by_tile_are_the_maps_own() {
        let (_, graph) = budget(3, 2, true);
        let every: Vec<usize> = (0..graph.sites.len())
            .filter(|s| graph.sites[*s].kind == "ff")
            .collect();
        let gaps: Vec<usize> = every.iter().copied().step_by(3).collect();
        for list in [&every, &gaps] {
            let mut map: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
            for site in list {
                map.entry(graph.sites[*site].tile).or_default().push(*site);
            }
            let index = TileSites::new(&graph, list);
            for y in 0..graph.height + 2 {
                for x in 0..graph.width + 2 {
                    assert_eq!(
                        index.at(x, y),
                        map.get(&(x, y)).map(Vec::as_slice),
                        "tile ({x}, {y})"
                    );
                }
            }
        }
        assert!(every.len() > 2 * 6, "several sites a tile");
    }

    /// A [`Marks`] set: empty after `start`, a member new once per
    /// generation, and the stamps cleared when the generation wraps.
    ///
    /// Would catch a wrapped generation leaving old stamps that read as
    /// members — a signal left out of a move's cost — or `first` saying
    /// new twice. Not caught: nothing here exercises the annealer.
    #[test]
    fn a_marked_set_empties_at_each_start() {
        let mut marks = Marks::default();
        marks.start();
        assert!(marks.first(3));
        assert!(!marks.first(3));
        assert!(marks.first(10), "a member past the end grows the set");
        marks.start();
        assert!(marks.first(3), "a new generation is empty");
        marks.now = u32::MAX;
        marks.stamp[5] = 1;
        marks.start();
        assert_eq!(marks.now, 1);
        assert!(marks.first(5), "a wrapped generation clears the old stamps");
        assert!(!marks.first(5));
    }

    /// A row of three tiles, each with a pad and a global buffer, joined
    /// by general `track` both ways and by a `road` that runs east only
    /// from a pad to the buffers: a clock pad's own way up the buffer
    /// cascade, which reaches some buffers and not others.
    fn roads() -> RoutingGraph {
        let mut arch = Arch::new("t", "test", 3, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        for name in ["track", "road", "pad_o", "gin"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        let mut pad = BelDecl::new("pad", "io");
        pad.pins.push(("din".to_owned(), WireRef::local("pad_o")));
        tile.bels.push(pad);
        let mut buffer = BelDecl::new("buf", "gb");
        buffer.pins.push(("i".to_owned(), WireRef::local("gin")));
        tile.bels.push(buffer);
        for (from, to) in [
            (WireRef::local("pad_o"), "track"),
            (WireRef::at("track", -1, 0), "track"),
            (WireRef::at("track", 1, 0), "track"),
            (WireRef::local("track"), "gin"),
            (WireRef::local("pad_o"), "road"),
            (WireRef::at("road", -1, 0), "road"),
            (WireRef::local("road"), "gin"),
        ] {
            tile.pips.push(PipDecl {
                from,
                to: WireRef::local(to),
                bits: vec![crate::fpga::arch::ConfigBit::new(0, 0)],
            });
        }
        arch.tile_types.push(tile);
        for x in 0..3 {
            arch.set_tile(x, 0, 0);
        }
        arch.build_graph()
    }

    /// **A pad's buffer is confined to the buffers its road reaches.** The
    /// pad in the middle tile: general routing reaches all three buffers
    /// and the road the middle and east ones, so those two are what the
    /// buffer may take. With no roads named, nothing is confined; and a
    /// buffer whose driver is not fixed is left alone. Would catch the
    /// sweep following general routing (all three allowed), not following
    /// the road past its first wire (the east one missing), or confining a
    /// buffer no pad fixes; would not catch a real fabric's road named
    /// wrongly, which is `xray::XrayFabric::clock_roads`' and the Husky
    /// Plus build's business.
    #[test]
    fn a_pads_buffer_is_confined_to_the_buffers_its_road_reaches() {
        let graph = roads();
        let netlist = Netlist {
            instances: vec![
                Instance {
                    cell: CellId::from_index(0),
                    name: "pad".to_owned(),
                    primitive: "IBUF".to_owned(),
                    kind: "io".to_owned(),
                    pins: vec![0],
                    pin: None,
                },
                Instance {
                    cell: CellId::from_index(1),
                    name: "buffer".to_owned(),
                    primitive: "BUFG".to_owned(),
                    kind: "gb".to_owned(),
                    pins: vec![1],
                    pin: None,
                },
            ],
            pins: vec![
                NetPin {
                    instance: 0,
                    port: "O".to_owned(),
                    bit: 0,
                    role: "din".to_owned(),
                    output: true,
                    signal: Some(0),
                    constant: None,
                },
                NetPin {
                    instance: 1,
                    port: "I".to_owned(),
                    bit: 0,
                    role: "i".to_owned(),
                    output: false,
                    signal: Some(0),
                    constant: None,
                },
            ],
            signals: vec![Signal {
                name: "clk".to_owned(),
                driver: Some(0),
                sinks: vec![1],
            }],
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut sites_by_kind: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, site) in graph.sites.iter().enumerate() {
            sites_by_kind
                .entry(site.kind.clone())
                .or_default()
                .push(index);
        }
        let site = |name: &str| graph.site_index(name).expect("the bel exists");
        let info = |pad: Option<usize>| -> Vec<Placeable> {
            [pad, None]
                .into_iter()
                .map(|fixed| Placeable {
                    fixed,
                    region: None,
                    macro_index: None,
                    allowed: None,
                    soft: false,
                })
                .collect()
        };
        let road: Vec<bool> = graph.nodes.iter().map(|w| w.name == "road").collect();

        let mut fixed = info(Some(site("X1Y0/pad")));
        confine_to_roads(&netlist, &graph, &sites_by_kind, &mut fixed, &road);
        let mut want = vec![site("X1Y0/buf"), site("X2Y0/buf")];
        want.sort_unstable();
        assert_eq!(fixed[1].allowed, Some(want));

        let mut unnamed = info(Some(site("X1Y0/pad")));
        confine_to_roads(&netlist, &graph, &sites_by_kind, &mut unnamed, &[]);
        assert_eq!(unnamed[1].allowed, None, "no roads, no confinement");

        let mut loose = info(None);
        confine_to_roads(&netlist, &graph, &sites_by_kind, &mut loose, &road);
        assert_eq!(loose[1].allowed, None, "a pad no pin fixes has no road");
    }

    /// **A register a timed pad feeds is confined to what its budget
    /// reaches.** A row of forty tiles of four tables and four flip-flops;
    /// `pad0` and `pad2` in the first, `pad1` in the last, so that no two
    /// cells held near one pad crowd each other's minimum. Each pad
    /// launches at 8 ns of a 10 ns
    /// period and a connection costs 0.1 ns a tile, so 2 ns of wire is 20
    /// tiles: the register `pad0` feeds may sit 20 tiles out. `pad1`'s
    /// reaches its register through a table of 0.5 ns, 15 tiles for the
    /// two hops, so each keeps within 5. `pad2`, in every domain as a pad
    /// with no input delay is, confines nothing. Would catch the budget
    /// left unconverted (nothing confined), the table's delay or the
    /// thirds left out (the second pair kept to 6 or 15), a pad with no
    /// delay acted on, or a confinement not marked soft, which the
    /// legaliser may give up; would not catch the estimate's wire costs
    /// being wrong for a part, which the Husky Plus build is for, nor the
    /// minimum's growth with the cells held near one pad, which only that
    /// build has exercised.
    #[test]
    fn a_timed_pads_register_is_confined_to_what_its_budget_reaches() {
        let mut arch = Arch::new("t", "test", 40, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        let mut wire = |name: String| {
            tile.wires.push(WireDecl {
                name: name.clone(),
                dx: 0,
                dy: 0,
            });
            WireRef::local(name)
        };
        let mut bels = Vec::new();
        for n in 0..3 {
            let mut pad = BelDecl::new(format!("pad{n}"), "io");
            pad.pins.push(("din".to_owned(), wire(format!("pad{n}_o"))));
            bels.push(pad);
        }
        for n in 0..4 {
            let mut lut = BelDecl::new(format!("lut{n}"), "lut");
            lut.pins.push(("i0".to_owned(), wire(format!("lut{n}_i"))));
            lut.pins.push(("o".to_owned(), wire(format!("lut{n}_o"))));
            bels.push(lut);
            let mut ff = BelDecl::new(format!("ff{n}"), "ff");
            ff.pins.push(("d".to_owned(), wire(format!("ff{n}_d"))));
            bels.push(ff);
        }
        tile.bels = bels;
        arch.tile_types.push(tile);
        for x in 0..40 {
            arch.set_tile(x, 0, 0);
        }
        let graph = arch.build_graph();

        // pad0 -> f1; pad1 -> table -> f2; pad2 -> f3.
        let kinds = ["io", "io", "io", "ff", "lut", "ff", "ff"];
        let roles: [(usize, &str, bool, usize); 8] = [
            (0, "din", true, 0),
            (3, "d", false, 0),
            (1, "din", true, 1),
            (4, "i0", false, 1),
            (4, "o", true, 2),
            (5, "d", false, 2),
            (2, "din", true, 3),
            (6, "d", false, 3),
        ];
        let mut netlist = Netlist {
            instances: kinds
                .iter()
                .enumerate()
                .map(|(i, kind)| Instance {
                    cell: CellId::from_index(i),
                    name: format!("c{i}"),
                    primitive: String::new(),
                    kind: (*kind).to_owned(),
                    pins: Vec::new(),
                    pin: None,
                })
                .collect(),
            pins: Vec::new(),
            signals: (0..4)
                .map(|i| Signal {
                    name: format!("s{i}"),
                    driver: None,
                    sinks: Vec::new(),
                })
                .collect(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut pins = vec![PinTiming::Ignored; roles.len()];
        for (index, (instance, role, output, signal)) in roles.into_iter().enumerate() {
            netlist.pins.push(NetPin {
                instance,
                port: role.to_uppercase(),
                bit: 0,
                role: role.to_owned(),
                output,
                signal: Some(signal),
                constant: None,
            });
            netlist.instances[instance].pins.push(index);
            if output {
                netlist.signals[signal].driver = Some(index);
            } else {
                netlist.signals[signal].sinks.push(index);
            }
            pins[index] = match (kinds[instance], output) {
                ("io", _) => PinTiming::Start,
                ("lut", _) => PinTiming::Through,
                _ => PinTiming::End,
            };
        }
        let timing = PlaceTiming {
            pins,
            cell: vec![0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0],
            launch: vec![8.0, 8.0, 8.0, 0.0, 0.0, 0.0, 0.0],
            capture: vec![0.0; 7],
            domain: vec![
                PathDomain::Clock(0),
                PathDomain::Clock(0),
                PathDomain::Every,
                PathDomain::Clock(0),
                PathDomain::Untimed,
                PathDomain::Clock(0),
                PathDomain::Clock(0),
            ],
            periods: vec![10.0],
            wire: (0.0, 0.1, 0.0),
            rounds: 1,
            weight: 8.0,
            exponent: 3,
            reaches: Vec::new(),
            cycles: Vec::new(),
            untimed_from: Vec::new(),
            untimed_to: Vec::new(),
            frozen: vec![false; 7],
            pin_domain: Vec::new(),
            pin_delays: PinDelays::default(),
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
            between: Betweens::default(),
        };
        let mut sites_by_kind: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, site) in graph.sites.iter().enumerate() {
            sites_by_kind
                .entry(site.kind.clone())
                .or_default()
                .push(index);
        }
        let mut info: Vec<Placeable> = (0..7)
            .map(|i| Placeable {
                fixed: (i < 3).then(|| {
                    let x = if i == 1 { 39 } else { 0 };
                    graph.site_index(&format!("X{x}Y0/pad{i}")).unwrap()
                }),
                region: None,
                macro_index: None,
                allowed: None,
                soft: false,
            })
            .collect();
        confine_to_input_budget(&netlist, &graph, &sites_by_kind, &mut info, &timing);
        let within = |kind: &str, from: u32, tiles: u32| -> Option<Vec<usize>> {
            Some(
                sites_by_kind[kind]
                    .iter()
                    .copied()
                    .filter(|s| graph.sites[*s].tile.0.abs_diff(from) <= tiles)
                    .collect(),
            )
        };
        assert_eq!(info[3].allowed, within("ff", 0, 20), "pad0's register");
        assert_eq!(info[4].allowed, within("lut", 39, 5), "pad1's table");
        assert_eq!(info[5].allowed, within("ff", 39, 5), "pad1's register");
        assert_eq!(info[6].allowed, None, "pad2 has no input delay");
        // Held for time, which the legaliser may give up rather than fail.
        assert!(info[3].soft && info[4].soft && info[5].soft);
        assert!(!info[6].soft);
    }

    /// **A register that drives a pad an output delay holds is confined to
    /// what the pad's budget reaches.** The same row of forty tiles; `pad0`,
    /// `pad2` and `pad3` in the first, `pad1` in the last. A held pad's
    /// capture is 8 ns of a 10 ns period and a connection costs 0.1 ns a
    /// tile, so the register driving `pad0` may sit 20 tiles out. `pad1` is
    /// driven through a table of 0.5 ns, 15 tiles for the two hops, so the
    /// table and its register each keep within 5. `pad2` is in the clock's
    /// domain with no output delay, as a pad an input delay names is, and
    /// confines nothing. `pad3` is held, and the register driving it is
    /// assigned a region at the far end: it is left to its region.
    ///
    /// Would catch the output side not confined at all, a pad with no output
    /// delay acted on (which would move every design with input delays), the
    /// table's delay or the thirds left out, and a register in a region held
    /// to sites outside it, which stopped the placement of the first design
    /// this was tried on. Would not catch the estimate's wire costs being
    /// wrong for a part, nor a path through more than one table, which is
    /// left to the timing rounds' weights.
    #[test]
    fn a_register_driving_a_held_pad_is_confined_to_what_its_budget_reaches() {
        let mut arch = Arch::new("t", "test", 40, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        let mut wire = |name: String| {
            tile.wires.push(WireDecl {
                name: name.clone(),
                dx: 0,
                dy: 0,
            });
            WireRef::local(name)
        };
        let mut bels = Vec::new();
        for n in 0..4 {
            let mut pad = BelDecl::new(format!("pad{n}"), "io");
            pad.pins
                .push(("dout".to_owned(), wire(format!("pad{n}_i"))));
            bels.push(pad);
        }
        for n in 0..4 {
            let mut lut = BelDecl::new(format!("lut{n}"), "lut");
            lut.pins.push(("i0".to_owned(), wire(format!("lut{n}_i"))));
            lut.pins.push(("o".to_owned(), wire(format!("lut{n}_o"))));
            bels.push(lut);
            let mut ff = BelDecl::new(format!("ff{n}"), "ff");
            ff.pins.push(("q".to_owned(), wire(format!("ff{n}_q"))));
            bels.push(ff);
        }
        tile.bels = bels;
        arch.tile_types.push(tile);
        for x in 0..40 {
            arch.set_tile(x, 0, 0);
        }
        let graph = arch.build_graph();

        // f4 -> pad0; f5 -> table 6 -> pad1; f7 -> pad2; f8 -> pad3.
        let kinds = ["io", "io", "io", "io", "ff", "ff", "lut", "ff", "ff"];
        let roles: [(usize, &str, bool, usize); 10] = [
            (4, "q", true, 0),
            (0, "dout", false, 0),
            (5, "q", true, 1),
            (6, "i0", false, 1),
            (6, "o", true, 2),
            (1, "dout", false, 2),
            (7, "q", true, 3),
            (2, "dout", false, 3),
            (8, "q", true, 4),
            (3, "dout", false, 4),
        ];
        let mut netlist = Netlist {
            instances: kinds
                .iter()
                .enumerate()
                .map(|(i, kind)| Instance {
                    cell: CellId::from_index(i),
                    name: format!("c{i}"),
                    primitive: String::new(),
                    kind: (*kind).to_owned(),
                    pins: Vec::new(),
                    pin: None,
                })
                .collect(),
            pins: Vec::new(),
            signals: (0..5)
                .map(|i| Signal {
                    name: format!("s{i}"),
                    driver: None,
                    sinks: Vec::new(),
                })
                .collect(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let mut pins = vec![PinTiming::Ignored; roles.len()];
        for (index, (instance, role, output, signal)) in roles.into_iter().enumerate() {
            netlist.pins.push(NetPin {
                instance,
                port: role.to_uppercase(),
                bit: 0,
                role: role.to_owned(),
                output,
                signal: Some(signal),
                constant: None,
            });
            netlist.instances[instance].pins.push(index);
            if output {
                netlist.signals[signal].driver = Some(index);
            } else {
                netlist.signals[signal].sinks.push(index);
            }
            pins[index] = match kinds[instance] {
                "io" => PinTiming::End,
                "lut" => PinTiming::Through,
                _ => PinTiming::Start,
            };
        }
        let timing = PlaceTiming {
            pins,
            cell: vec![0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0],
            launch: vec![0.0; 9],
            capture: vec![8.0, 8.0, 8.0, 8.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            domain: vec![
                PathDomain::Clock(0),
                PathDomain::Clock(0),
                PathDomain::Clock(0),
                PathDomain::Clock(0),
                PathDomain::Clock(0),
                PathDomain::Clock(0),
                PathDomain::Untimed,
                PathDomain::Clock(0),
                PathDomain::Clock(0),
            ],
            periods: vec![10.0],
            wire: (0.0, 0.1, 0.0),
            rounds: 1,
            weight: 8.0,
            exponent: 3,
            reaches: Vec::new(),
            cycles: Vec::new(),
            untimed_from: Vec::new(),
            untimed_to: Vec::new(),
            frozen: vec![false; 9],
            pin_domain: Vec::new(),
            pin_delays: PinDelays::default(),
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
            output_delay: vec![
                5.0,
                5.0,
                f64::NAN,
                5.0,
                f64::NAN,
                f64::NAN,
                f64::NAN,
                f64::NAN,
                f64::NAN,
            ],
            between: Betweens::default(),
        };
        let mut sites_by_kind: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, site) in graph.sites.iter().enumerate() {
            sites_by_kind
                .entry(site.kind.clone())
                .or_default()
                .push(index);
        }
        let mut info: Vec<Placeable> = (0..9)
            .map(|i| Placeable {
                fixed: (i < 4).then(|| {
                    let x = if i == 1 { 39 } else { 0 };
                    graph.site_index(&format!("X{x}Y0/pad{i}")).unwrap()
                }),
                region: (i == 8).then(|| {
                    (
                        Rect {
                            x0: 30,
                            y0: 0,
                            x1: 39,
                            y1: 0,
                        },
                        "far".to_owned(),
                    )
                }),
                macro_index: None,
                allowed: None,
                soft: false,
            })
            .collect();
        confine_to_input_budget(&netlist, &graph, &sites_by_kind, &mut info, &timing);
        let within = |kind: &str, from: u32, tiles: u32| -> Option<Vec<usize>> {
            Some(
                sites_by_kind[kind]
                    .iter()
                    .copied()
                    .filter(|s| graph.sites[*s].tile.0.abs_diff(from) <= tiles)
                    .collect(),
            )
        };
        assert_eq!(info[4].allowed, within("ff", 0, 20), "pad0's register");
        assert_eq!(info[6].allowed, within("lut", 39, 5), "pad1's table");
        assert_eq!(info[5].allowed, within("ff", 39, 5), "pad1's register");
        assert_eq!(info[7].allowed, None, "pad2 has no output delay");
        assert_eq!(info[8].allowed, None, "pad3's register is its region's");
        assert!(info[4].soft && info[5].soft && info[6].soft);
        assert!(!info[7].soft && !info[8].soft);

        // With no output delay at all, nothing: as every design before.
        let mut none = timing.clone();
        none.output_delay.clear();
        for held in &mut info {
            held.allowed = None;
            held.soft = false;
        }
        confine_to_input_budget(&netlist, &graph, &sites_by_kind, &mut info, &none);
        assert!(info.iter().all(|i| i.allowed.is_none() && !i.soft));
    }

    /// **Buffers that feed one another are seated a cascade apart.** One
    /// tile of four global buffer sites, each one's output reaching the
    /// next's input over a programmable pip of the tile — the cascade —
    /// and every input from every output over a shared general track in
    /// the tile beside it, two pips there. A buffer feeding another,
    /// legalised two sites apart, is moved so the join is the cascade;
    /// placed one apart already, nothing moves; and a buffer a table
    /// drives is left where it is. Would catch the track taken for a join
    /// (nothing moved), the search returning a seating that breaks the
    /// join, or a buffer moved that no buffer drives; would not catch a
    /// real fabric's cascade read wrongly, which the Husky Plus build
    /// exercises. The track was in the buffers' own tile until the
    /// cascade was found to cost a pip of bits at each end
    /// (`xray::bufg`): a hop is now any path that stays in the first
    /// buffer's tile, which a track in that tile would be too.
    #[test]
    fn buffers_that_feed_one_another_are_seated_a_cascade_apart() {
        let mut arch = Arch::new("t", "test", 2, 1);
        let mut tile = TileType::new("t", "t_tile", 8, 8);
        let mut beside = TileType::new("u", "u_tile", 8, 8);
        beside.wires.push(WireDecl {
            name: "track".to_owned(),
            dx: 0,
            dy: 0,
        });
        let mut bit = 0u32;
        for n in 0..4 {
            for name in [format!("in{n}"), format!("out{n}")] {
                tile.wires.push(WireDecl { name, dx: 0, dy: 0 });
            }
            let mut buffer = BelDecl::new(format!("buf{n}"), "gb");
            buffer
                .pins
                .push(("i".to_owned(), WireRef::local(format!("in{n}"))));
            buffer
                .pins
                .push(("o".to_owned(), WireRef::local(format!("out{n}"))));
            tile.bels.push(buffer);
        }
        let mut next_bit = || {
            bit += 1;
            vec![crate::fpga::arch::ConfigBit::new(
                (bit - 1) / 8,
                (bit - 1) % 8,
            )]
        };
        for n in 0..4 {
            if n < 3 {
                tile.pips.push(PipDecl {
                    from: WireRef::local(format!("out{n}")),
                    to: WireRef::local(format!("in{}", n + 1)),
                    bits: next_bit(),
                });
            }
            beside.pips.push(PipDecl {
                from: WireRef::at(format!("out{n}"), -1, 0),
                to: WireRef::local("track"),
                bits: next_bit(),
            });
            beside.pips.push(PipDecl {
                from: WireRef::local("track"),
                to: WireRef::at(format!("in{n}"), -1, 0),
                bits: next_bit(),
            });
        }
        arch.tile_types.push(tile);
        arch.tile_types.push(beside);
        arch.set_tile(0, 0, 0);
        arch.set_tile(1, 0, 1);
        let graph = arch.build_graph();
        let site = |n: usize| graph.site_index(&format!("X0Y0/buf{n}")).unwrap();
        let mut sites_by_kind: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, s) in graph.sites.iter().enumerate() {
            sites_by_kind.entry(s.kind.clone()).or_default().push(index);
        }

        // c0 (a buffer) -> c1 (a buffer); c2 (a table, off-fabric here) -> c3.
        let pin = |instance: usize, role: &str, output: bool, signal: usize| NetPin {
            instance,
            port: role.to_uppercase(),
            bit: 0,
            role: role.to_owned(),
            output,
            signal: Some(signal),
            constant: None,
        };
        let instance = |i: usize, kind: &str, pins: Vec<usize>| Instance {
            cell: CellId::from_index(i),
            name: format!("c{i}"),
            primitive: String::new(),
            kind: kind.to_owned(),
            pins,
            pin: None,
        };
        let netlist = Netlist {
            instances: vec![
                instance(0, "gb", vec![0]),
                instance(1, "gb", vec![1]),
                instance(2, "lut", vec![2]),
                instance(3, "gb", vec![3]),
            ],
            pins: vec![
                pin(0, "o", true, 0),
                pin(1, "i", false, 0),
                pin(2, "o", true, 1),
                pin(3, "i", false, 1),
            ],
            signals: vec![
                Signal {
                    name: "a".to_owned(),
                    driver: Some(0),
                    sinks: vec![1],
                },
                Signal {
                    name: "b".to_owned(),
                    driver: Some(2),
                    sinks: vec![3],
                },
            ],
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        let info: Vec<Placeable> = (0..4)
            .map(|_| Placeable {
                fixed: None,
                region: None,
                macro_index: None,
                allowed: None,
                soft: false,
            })
            .collect();
        let joined = |placement: &Placement| {
            let (a, b) = (placement.site_of(0).unwrap(), placement.site_of(1).unwrap());
            graph.sites[b]
                .name
                .trim_start_matches("X0Y0/buf")
                .parse::<usize>()
                .unwrap()
                == graph.sites[a]
                    .name
                    .trim_start_matches("X0Y0/buf")
                    .parse::<usize>()
                    .unwrap()
                    + 1
        };

        let mut apart = Placement::new(4, graph.sites.len());
        apart.place(0, site(0));
        apart.place(1, site(2));
        apart.place(3, site(1));
        let moved = seat_buffer_chains(&netlist, &graph, &sites_by_kind, &info, &mut apart);
        assert!(moved > 0, "nothing moved");
        assert!(
            joined(&apart),
            "{:?} {:?}",
            apart.site_of(0),
            apart.site_of(1)
        );
        assert_eq!(apart.site_of(3), Some(site(1)), "a table's buffer moved");

        let mut beside = Placement::new(4, graph.sites.len());
        beside.place(0, site(1));
        beside.place(1, site(2));
        beside.place(3, site(0));
        assert_eq!(
            seat_buffer_chains(&netlist, &graph, &sites_by_kind, &info, &mut beside),
            0
        );
        assert_eq!(beside.site_of(1), Some(site(2)));
    }

    /// A row of tiles, each one slice of two flip-flops sharing a clock.
    fn clocked(width: u32) -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("t", "test", width, 1);
        let mut tile = TileType::new("slice", "logic_tile", 8, 8);
        tile.wires.push(WireDecl {
            name: "clk".to_owned(),
            dx: 0,
            dy: 0,
        });
        for n in 0..2 {
            let mut ff = BelDecl::new(format!("ff{n}"), "ff");
            ff.pins.push(("clk".to_owned(), WireRef::local("clk")));
            tile.bels.push(ff);
        }
        arch.tile_types.push(tile);
        for x in 0..width {
            arch.set_tile(x, 0, 0);
        }
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// Flip-flops clocked by `clocks[i]`, each its own instance.
    fn clocked_by(clocks: &[usize]) -> Netlist {
        let mut netlist = Netlist {
            instances: Vec::new(),
            pins: Vec::new(),
            signals: (0..=clocks.iter().copied().max().unwrap_or(0))
                .map(|n| Signal {
                    name: format!("clk{n}"),
                    driver: None,
                    sinks: Vec::new(),
                })
                .collect(),
            off_fabric: Vec::new(),
            sterilises: Vec::new(),
            gate_inverted: Vec::new(),
        };
        for (instance, clock) in clocks.iter().enumerate() {
            let pin = netlist.pins.len();
            netlist.pins.push(NetPin {
                instance,
                port: "C".to_owned(),
                bit: 0,
                role: "clk".to_owned(),
                output: false,
                signal: Some(*clock),
                constant: None,
            });
            netlist.signals[*clock].sinks.push(pin);
            netlist.instances.push(Instance {
                cell: CellId::from_index(instance),
                name: format!("ff{instance}"),
                primitive: "FD".to_owned(),
                kind: "ff".to_owned(),
                pins: vec![pin],
                pin: None,
            });
        }
        netlist
    }

    /// **Flip-flops that share a slice's pins agree on its reset kind and
    /// clock edge.** Two flip-flops on one clock in one two-site slice:
    /// an `FDRE` beside an `FDSE` is allowed, since both are synchronous
    /// and `ZRST` is each one's own; beside an `FDCE`, an `FDPE` or an
    /// `FDRE_1` it is refused, and the refusal says why. A distributed RAM
    /// beside it is allowed on the same edge and refused on the other. Would
    /// catch the mode ignored, which is a bitstream whose asynchronous resets
    /// are synchronous with nothing to say so, and a RAM given a reset kind,
    /// which would keep it from an `FDCE`'s slice for nothing; would not catch
    /// a primitive missing from `slice_mode`, which places as it always did.
    #[test]
    fn flip_flops_sharing_a_slice_agree_on_reset_kind_and_clock_edge() {
        let (_, graph) = clocked(1);
        for (other, allowed) in [
            ("FDSE", true),
            ("FDRE", true),
            ("FDCE", false),
            ("FDPE", false),
            ("FDRE_1", false),
            // A distributed RAM has a clock edge and no reset kind.
            ("RAM64X1D", true),
            ("RAM32M", true),
            ("RAM64X1D_1", false),
            ("RAM32M_1", false),
        ] {
            let mut netlist = clocked_by(&[0, 0]);
            netlist.instances[0].primitive = "FDRE".to_owned();
            netlist.instances[1].primitive = other.to_owned();
            let shared = SiteRules::find(&netlist, &graph);
            let mut placement = Placement::new(2, graph.sites.len());
            placement.place(0, 0);
            assert_eq!(
                shared.allows(&placement, &[(1, 1)]),
                allowed,
                "an FDRE beside an {other}"
            );
            assert_eq!(
                shared.refusal(&placement, 1, 1).is_none(),
                allowed,
                "{other}"
            );
        }
    }

    /// **A latch shares a slice only with a latch of its own polarity**, because
    /// `LATCH` is one bit for the slice and its gate is the slice's `CLKINV`. An
    /// `LDCE` beside an `LDPE` is allowed, as Vivado's `ldce_two` has it, and
    /// beside a flip-flop of any kind or a latch with the other gate it is
    /// refused. Would catch the mode lost for a latch, which no build in
    /// `tests/fpga_xray_slice_cells.rs` does, since its placements never happen
    /// to try it: a slice with `LATCH` set and a flip-flop in it decodes cleanly
    /// and the flip-flop is a latch. Vivado refuses the same pair by name.
    #[test]
    fn a_latch_shares_a_slice_only_with_a_latch_of_its_own_polarity() {
        let (_, graph) = clocked(1);
        for (other, inverted, allowed) in [
            ("LDPE", false, true),
            ("LDCE", false, true),
            ("LDPE", true, false),
            ("LDCE", true, false),
            ("FDRE", false, false),
            ("FDCE", false, false),
            ("FDRE_1", false, false),
            ("FDCE_1", false, false),
        ] {
            let mut netlist = clocked_by(&[0, 0]);
            netlist.instances[0].primitive = "LDCE".to_owned();
            netlist.instances[1].primitive = other.to_owned();
            netlist.gate_inverted = vec![false, inverted];
            let shared = SiteRules::find(&netlist, &graph);
            let mut placement = Placement::new(2, graph.sites.len());
            placement.place(0, 0);
            assert_eq!(
                shared.allows(&placement, &[(1, 1)]),
                allowed,
                "an LDCE beside an {other}, gate inverted {inverted}"
            );
        }
    }

    /// **A shift register's enable tied high reads its wire undriven, so nothing
    /// that drives that wire may share its slice.** As a slice has it: the shift
    /// register's pin is the wire `fan`, and a flip-flop's enable is `en` behind a
    /// mux on that wire, so they are two pins on one wire of a pool, and only the
    /// constant's counting as a signal keeps them apart. A flip-flop with no enable
    /// may sit beside it, and one with an enable beside a shift register on the same
    /// signal, both of which Vivado does. Would catch the constant not counting,
    /// which writes the flip-flop's enable into the shift register with every bit
    /// decoding; would not catch the wire itself being wrong, which `xray::srl`
    /// holds against Vivado.
    #[test]
    fn a_shift_register_with_its_enable_tied_keeps_the_wire_to_itself() {
        let mut arch = Arch::new("t", "test", 1, 1);
        let mut tile = TileType::new("slice", "logic_tile", 8, 8);
        for name in ["fan", "en"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        tile.pips.push(PipDecl {
            from: WireRef::local("fan"),
            to: WireRef::local("en"),
            bits: Vec::new(),
        });
        let mut srl = BelDecl::new("srl", "srl32");
        srl.pins.push(("ce".to_owned(), WireRef::local("fan")));
        tile.bels.push(srl);
        let mut ff = BelDecl::new("ff", "ff");
        ff.pins.push(("en".to_owned(), WireRef::local("en")));
        tile.bels.push(ff);
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();
        let site = |kind: &str| graph.sites.iter().position(|s| s.kind == kind).unwrap();
        let netlist = |enable: Option<usize>, flip_flop: Option<usize>| {
            let pin = |instance: usize, role: &str, signal: Option<usize>| NetPin {
                instance,
                port: role.to_uppercase(),
                bit: 0,
                role: role.to_owned(),
                output: false,
                signal,
                constant: signal.is_none().then_some(crate::logic::Bit::One),
            };
            let instance = |i: usize, kind: &str, primitive: &str| Instance {
                cell: CellId::from_index(i),
                name: format!("c{i}"),
                primitive: primitive.to_owned(),
                kind: kind.to_owned(),
                pins: vec![i],
                pin: None,
            };
            let signals = (0..2)
                .map(|n| Signal {
                    name: format!("s{n}"),
                    driver: None,
                    sinks: [enable, flip_flop]
                        .iter()
                        .enumerate()
                        .filter(|(_, signal)| **signal == Some(n))
                        .map(|(pin, _)| pin)
                        .collect(),
                })
                .collect();
            Netlist {
                instances: vec![instance(0, "srl32", "SRLC32E"), instance(1, "ff", "FDRE")],
                pins: vec![pin(0, "ce", enable), pin(1, "en", flip_flop)],
                signals,
                off_fabric: Vec::new(),
                sterilises: Vec::new(),
                gate_inverted: Vec::new(),
            }
        };
        for (enable, flip_flop, allowed) in [
            (None, None, true),
            (None, Some(0), false),
            (Some(0), None, true),
            (Some(0), Some(0), true),
            (Some(0), Some(1), false),
        ] {
            let netlist = netlist(enable, flip_flop);
            let shared = SiteRules::find(&netlist, &graph);
            let mut placement = Placement::new(2, graph.sites.len());
            placement.place(0, site("srl32"));
            assert_eq!(
                shared.allows(&placement, &[(1, site("ff"))]),
                allowed,
                "a shift register's enable {enable:?} beside a flip-flop's {flip_flop:?}"
            );
        }
    }

    /// **A distributed RAM's data bit held at a constant keeps its wire, so a
    /// flip-flop whose data would come in on that wire may not share its
    /// slice.** As a slice has it: a `RAM32M`'s `DID[1]` is the slice's `DX`,
    /// and `DFF`'s data is behind a mux on that wire. The 7-series backend ties
    /// such a bit after routing (`xray::lutram::wants`), holding the wire, and a
    /// flip-flop the placer put there had no way in: the N64 RDP at seed 1,
    /// `tg_c`'s flip-flop, "no path exists" (2026-12-09). A zero and a one are
    /// two constants, and a signal the RAM writes may be the flip-flop's too.
    /// Would catch the constant not counting as the wire's, which is what failed
    /// that build; would not catch the backend tying a pin this does not count,
    /// or a wire of the slice this model leaves out.
    #[test]
    fn a_distributed_rams_constant_data_bit_keeps_its_wire() {
        let mut arch = Arch::new("t", "test", 1, 1);
        let mut tile = TileType::new("slice", "logic_tile", 8, 8);
        for name in ["dx", "d"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        tile.pips.push(PipDecl {
            from: WireRef::local("dx"),
            to: WireRef::local("d"),
            bits: Vec::new(),
        });
        let mut ram = BelDecl::new("ram", "lutram_m32");
        ram.pins.push(("did1".to_owned(), WireRef::local("dx")));
        tile.bels.push(ram);
        let mut ff = BelDecl::new("ff", "ff");
        ff.pins.push(("d".to_owned(), WireRef::local("d")));
        tile.bels.push(ff);
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();
        let site = |kind: &str| graph.sites.iter().position(|s| s.kind == kind).unwrap();
        use crate::logic::Bit;
        // Each pin a signal, a constant or nothing at all.
        let netlist = |data: (Option<usize>, Option<Bit>), flip_flop: Option<usize>| {
            let pin = |instance: usize, role: &str, (signal, constant)| NetPin {
                instance,
                port: role.to_uppercase(),
                bit: 0,
                role: role.to_owned(),
                output: false,
                signal,
                constant,
            };
            let instance = |i: usize, kind: &str, primitive: &str| Instance {
                cell: CellId::from_index(i),
                name: format!("c{i}"),
                primitive: primitive.to_owned(),
                kind: kind.to_owned(),
                pins: vec![i],
                pin: None,
            };
            let signals = (0..2)
                .map(|n| Signal {
                    name: format!("s{n}"),
                    driver: None,
                    sinks: [data.0, flip_flop]
                        .iter()
                        .enumerate()
                        .filter(|(_, signal)| **signal == Some(n))
                        .map(|(pin, _)| pin)
                        .collect(),
                })
                .collect();
            Netlist {
                instances: vec![
                    instance(0, "lutram_m32", "RAM32M"),
                    instance(1, "ff", "FDRE"),
                ],
                pins: vec![pin(0, "did1", data), pin(1, "d", (flip_flop, None))],
                signals,
                off_fabric: Vec::new(),
                sterilises: Vec::new(),
                gate_inverted: Vec::new(),
            }
        };
        for (data, flip_flop, allowed) in [
            ((None, Some(Bit::Zero)), None, true),
            ((None, Some(Bit::Zero)), Some(0), false),
            ((None, Some(Bit::One)), Some(0), false),
            ((Some(0), None), Some(0), true),
            ((Some(0), None), Some(1), false),
        ] {
            let netlist = netlist(data, flip_flop);
            let shared = SiteRules::find(&netlist, &graph);
            let mut placement = Placement::new(2, graph.sites.len());
            placement.place(0, site("lutram_m32"));
            assert_eq!(
                shared.allows(&placement, &[(1, site("ff"))]),
                allowed,
                "a RAM's data {data:?} beside a flip-flop's {flip_flop:?}"
            );
        }
    }

    /// **A flip-flop whose data is a constant keeps the bypass input it is tied
    /// on.** As a slice has it, two flip-flops of a lane (`<L>FF` and
    /// `<L>5FF`) both reach their data from `<L>X`, and the 7-series backend ties
    /// a constant there after routing (`xray::ffdata`). Given its signal nothing
    /// drives by `tie_flip_flop_data`, the tied flip-flop holds that wire, and a
    /// flip-flop beside it whose data must come in on it may not share the
    /// lane, whether that data is another signal or another tie (one signal
    /// each, so two zeros are kept apart too, which costs a lane and nothing
    /// else). Would catch the tie not counted as the wire's, the defect
    /// b3e3a78e met for a distributed RAM's data bit ("no path exists", the
    /// N64 RDP): the last row is the second without the call, and is allowed.
    /// Would not catch the backend tying a wire this model leaves out.
    #[test]
    fn a_flip_flops_constant_data_keeps_its_bypass_input() {
        let mut arch = Arch::new("t", "test", 2, 1);
        let mut tile = TileType::new("slice", "logic_tile", 8, 8);
        for name in ["in", "byp", "x", "d0", "d1"] {
            tile.wires.push(WireDecl {
                name: name.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        // A wire from the tile to the west, the interconnect's switch to the
        // bypass input (`BYP_ALT` to `BYP`), the input itself with no switch
        // (`BYP` to `<L>X`), and each flip-flop's data mux (`<L>FFMUX.<L>X`,
        // `<L>5FFMUX.IN_B`).
        for (from, to, bit) in [
            (WireRef::at("in", -1, 0), "in", Some(3)),
            (WireRef::local("in"), "byp", Some(0)),
            (WireRef::local("byp"), "x", None),
            (WireRef::local("x"), "d0", Some(1)),
            (WireRef::local("x"), "d1", Some(2)),
        ] {
            tile.pips.push(PipDecl {
                from,
                to: WireRef::local(to),
                bits: bit
                    .map(|b| crate::fpga::arch::ConfigBit::new(0, b))
                    .into_iter()
                    .collect(),
            });
        }
        for (bel, d) in [("ff0", "d0"), ("ff1", "d1")] {
            let mut ff = BelDecl::new(bel, "ff");
            ff.pins.push(("d".to_owned(), WireRef::local(d)));
            tile.bels.push(ff);
        }
        arch.tile_types.push(tile);
        arch.set_tile(0, 0, 0);
        arch.set_tile(1, 0, 0);
        let graph = arch.build_graph();
        let sites: Vec<usize> = (0..graph.sites.len())
            .filter(|s| graph.sites[*s].kind == "ff" && graph.sites[*s].tile == (1, 0))
            .collect();
        use crate::logic::Bit;
        // The second flip-flop's data: a signal, a constant, or nothing at all.
        let netlist = |second: (Option<usize>, Option<Bit>), tie: bool| {
            let pin = |instance: usize, (signal, constant)| NetPin {
                instance,
                port: "D".to_owned(),
                bit: 0,
                role: "d".to_owned(),
                output: false,
                signal,
                constant,
            };
            let instance = |i: usize| Instance {
                cell: CellId::from_index(i),
                name: format!("r{i}"),
                primitive: "FDRE".to_owned(),
                kind: "ff".to_owned(),
                pins: vec![i],
                pin: None,
            };
            let mut n = Netlist {
                instances: vec![instance(0), instance(1)],
                pins: vec![pin(0, (None, Some(Bit::Zero))), pin(1, second)],
                signals: second
                    .0
                    .map(|_| Signal {
                        name: "s".to_owned(),
                        driver: None,
                        sinks: vec![1],
                    })
                    .into_iter()
                    .collect(),
                off_fabric: Vec::new(),
                sterilises: Vec::new(),
                gate_inverted: Vec::new(),
            };
            if tie {
                crate::fpga::xray::tie_flip_flop_data(&mut n);
            }
            n
        };
        for (second, tie, allowed) in [
            ((None, None), true, true),
            ((Some(0), None), true, false),
            ((None, Some(Bit::Zero)), true, false),
            ((Some(0), None), false, true),
        ] {
            let netlist = netlist(second, tie);
            let shared = SiteRules::find(&netlist, &graph);
            let mut placement = Placement::new(2, graph.sites.len());
            placement.place(0, sites[0]);
            assert_eq!(
                shared.allows(&placement, &[(1, sites[1])]),
                allowed,
                "a tied flip-flop (tied: {tie}) beside one whose data is {second:?}: {:?}",
                shared.refusal(&placement, 1, sites[1])
            );
        }
    }

    /// **A shift register shares a slice with a flip-flop on its clock edge, of
    /// either reset kind**, since `FFSYNC` means nothing to it, and with nothing on
    /// the other edge or a latch. Vivado puts one beside an `FDRE`. Would catch a
    /// shift register given a flip-flop's mode, which keeps it from an `FDCE`
    /// for no reason, or given none, which inverts one's clock with every bit
    /// decoding.
    #[test]
    fn a_shift_register_shares_a_slice_by_its_clock_edge() {
        let (_, graph) = clocked(1);
        for (other, inverted, allowed) in [
            ("FDRE", false, true),
            ("FDCE", false, true),
            ("SRL16E", false, true),
            ("FDRE_1", false, false),
            ("FDCE_1", false, false),
            ("SRLC32E", true, false),
            ("LDCE", false, false),
            ("LDCE", true, false),
        ] {
            let mut netlist = clocked_by(&[0, 0]);
            netlist.instances[0].primitive = "SRLC32E".to_owned();
            netlist.instances[1].primitive = other.to_owned();
            netlist.gate_inverted = vec![false, inverted];
            let shared = SiteRules::find(&netlist, &graph);
            let mut placement = Placement::new(2, graph.sites.len());
            placement.place(0, 0);
            assert_eq!(
                shared.allows(&placement, &[(1, 1)]),
                allowed,
                "an SRLC32E beside an {other}, inverted {inverted}"
            );
        }
    }

    /// **The legaliser joins a slice before it opens one.**
    ///
    /// Two slices of two flip-flops, two clocks with two flip-flops each:
    /// exactly full. The second flip-flop of clock 0 wants the right-hand
    /// tile. Taking the nearest legal site, it opened that slice, and the
    /// two flip-flops of clock 1 then had no slice left — the shape of the
    /// ChipWhisperer-Husky's stop, in four cells. Would catch an
    /// [`OPENING`] of zero, or `SiteRules::opens` answering for a slice
    /// that is in use. One would pass by the tie going to the earlier
    /// site. Would not catch a penalty so large it drags
    /// cells across the die, which is a wirelength question and not a
    /// legality one.
    /// **The anneal starts no narrower than legalisation moved a cell.**
    /// Twenty-five sinks of one net on an eight-by-eight grid — under
    /// half its sites, so `dense_kinds` does not count them — : the solve puts
    /// them all on the driver, the legaliser spreads them over several
    /// tiles, and the first temperature's window has to reach that far.
    /// Would catch the floor being dropped, which left the ChipWhisperer-
    /// Husky annealing one tile at a time from a placement legalisation
    /// had scattered; would not catch a floor set too high, which costs
    /// time and not correctness.
    #[test]
    fn the_anneal_starts_as_wide_as_legalisation_moved_a_cell() {
        let (arch, graph) = grid(8, 8);
        let netlist = fan_out(25);
        let (_, report) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .unwrap();
        let mean = report.mean_displacement();
        assert!(mean > 1.0, "the fixture should displace: {mean}");
        assert!(report.spread.is_empty(), "{:?}", report.spread);
        let first = report.schedule.first().expect("an anneal ran");
        assert!(
            f64::from(first.range_limit) >= mean.ceil(),
            "first window {} for a mean displacement of {mean}",
            first.range_limit
        );
        assert!(report.to_text().contains("legalisation moved a cell"));
    }

    /// **Bisection keeps the solve's order and gives each cell a site.**
    /// Four cells piled near the origin in a known left-to-right order,
    /// and four sites in a row: each cell takes its own site, in that
    /// order. Would catch the cut taking sites out of proportion (two
    /// cells on one site) or the sort losing the order; would not catch
    /// a poor choice of axis on a square, which only costs wirelength.
    #[test]
    fn bisection_keeps_the_solves_order_and_gives_each_cell_a_site() {
        let mut cells = vec![
            (2usize, 0.3, 0.0),
            (0, 0.1, 0.0),
            (3, 0.4, 0.0),
            (1, 0.2, 0.0),
        ];
        let mut sites = vec![(3u32, 0u32), (0, 0), (2, 0), (1, 0)];
        let mut out = vec![(0.0, 0.0); 4];
        bisect(&mut cells, &mut sites, &mut out);
        assert_eq!(out, vec![(0.0, 0.0), (1.0, 0.0), (2.0, 0.0), (3.0, 0.0)]);
    }

    /// **A kind that fills most of its sites is spread before it is
    /// legalised.** Three hundred sinks of one net on a twenty-by-twenty
    /// grid, three quarters of its sites: piled on the driver by the solve,
    /// spread, and legalised close to where spreading put them. Would catch the spread
    /// not running above the threshold, or its targets ignored; the
    /// threshold itself is the previous test's.
    #[test]
    fn a_full_kind_is_spread_before_it_is_legalised() {
        let (arch, graph) = grid(20, 20);
        let netlist = fan_out(300);
        let (_, report) = place(
            &netlist,
            &arch,
            &graph,
            &Constraints::new(),
            &PlaceOptions::default(),
        )
        .unwrap();
        assert_eq!(report.spread, vec![("lut".to_owned(), 301)]);
        assert!(
            report.mean_displacement() < 1.0,
            "spread cells moved {} tiles in legalisation",
            report.mean_displacement()
        );
    }

    /// A [`SiteMap`] answers as the hash map it replaced: nothing for a
    /// site never mapped or past the end, the previous value from an
    /// `insert` that replaces one — which is how the relation builders
    /// see a site claimed twice — and, from `first`, what the lowest
    /// mapped site maps to.
    #[test]
    fn a_site_map_answers_as_a_map() {
        let mut map = SiteMap::default();
        assert!(map.is_empty());
        assert_eq!(map.get(3), None);
        assert_eq!(map.insert(7, 2), None);
        assert_eq!(map.insert(4, 9), None);
        assert_eq!(map.get(7), Some(2));
        assert_eq!(map.get(5), None);
        assert_eq!(map.get(1000), None);
        assert_eq!(map.first(), Some(9));
        assert_eq!(map.insert(7, 0), Some(2));
        assert_eq!(map.get(7), Some(0));
        assert!(!map.is_empty());
    }

    /// **The threshold is a fifth of a kind's sites.** The same three
    /// hundred sinks fill 48 per cent of a twenty-five-by-twenty-five grid
    /// and 24.5 per cent of a thirty-five-by-thirty-five one, and both are
    /// spread — the second is the Husky Plus's share, which at a third was
    /// not; on a fifty-by-fifty grid, 12 per cent, they are left to the
    /// legaliser. Would catch the threshold back at a third or a half (the
    /// second spreads nothing) or gone (the third spreads); what spreading
    /// does is the previous test's.
    #[test]
    fn a_kind_a_fifth_full_is_spread_and_a_tenth_full_is_not() {
        for (side, spread) in [(25, true), (35, true), (50, false)] {
            let (arch, graph) = grid(side, side);
            let netlist = fan_out(300);
            let (_, report) = place(
                &netlist,
                &arch,
                &graph,
                &Constraints::new(),
                &PlaceOptions::default(),
            )
            .unwrap();
            let want = if spread {
                vec![("lut".to_owned(), 301)]
            } else {
                Vec::new()
            };
            assert_eq!(report.spread, want, "on a {side}x{side} grid");
        }
    }

    /// A chain of `n` lookup tables whose order along the chain is not the
    /// order of their indices: link `t` joins instance `(t * 7) % n` to
    /// instance `((t + 1) * 7) % n`.
    fn scrambled_chain(n: usize) -> Netlist {
        let mut netlist = chain(n);
        let at = |t: usize| (t * 7) % n;
        for (t, signal) in netlist.signals.iter().enumerate() {
            let (driver, sink) = (signal.driver.unwrap(), signal.sinks[0]);
            netlist.pins[driver].instance = at(t);
            netlist.pins[sink].instance = at(t + 1);
        }
        for instance in &mut netlist.instances {
            instance.pins.clear();
        }
        for (index, pin) in netlist.pins.iter().enumerate() {
            netlist.instances[pin.instance].pins.push(index);
        }
        netlist
    }

    /// **Global placement keeps a chain's neighbours together.** Five
    /// hundred lookup tables in a chain on a twenty-five-by-twenty-five
    /// grid, 80 % full, numbered out of the chain's order: the stages one
    /// link apart end 2.42 tiles apart on average, where one solve and one
    /// spread — `GLOBAL_ROUNDS` or `GLOBAL_PULL` at zero — leave them 6.16
    /// apart. The shape is `esad`'s 256-stage chain of reference samples on
    /// the ChipWhisperer-Husky. Would catch the rounds or the pull gone;
    /// would not catch a slower convergence that still ends under three
    /// and a half tiles, which only the Husky's wirelength shows.
    #[test]
    fn global_placement_keeps_a_chains_neighbours_together() {
        let n = 500;
        let (_, graph) = grid(25, 25);
        let netlist = scrambled_chain(n);
        let info: Vec<Placeable> = (0..n)
            .map(|_| Placeable {
                fixed: None,
                region: None,
                macro_index: None,
                allowed: None,
                soft: false,
            })
            .collect();
        let mut sites_by_kind: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, site) in graph.sites.iter().enumerate() {
            sites_by_kind
                .entry(site.kind.clone())
                .or_default()
                .push(index);
        }
        let (positions, spread) =
            global_place(&netlist, &graph, &info, &[], &sites_by_kind, None, false);
        assert_eq!(spread, vec![("lut".to_owned(), n)]);
        let links: f64 = netlist
            .signals
            .iter()
            .map(|signal| {
                let a = positions[netlist.pins[signal.driver.unwrap()].instance];
                let b = positions[netlist.pins[signal.sinks[0]].instance];
                (a.0 - b.0).abs() + (a.1 - b.1).abs()
            })
            .sum();
        let mean = links / (n - 1) as f64;
        assert!(mean < 3.5, "chain links {mean:.2} tiles long on average");
    }

    /// **A star is the clique it replaces.** A fan-out of 100 from a cell
    /// fixed at one corner, its sinks held between it and the weak pull to
    /// the middle every cell has, solved with the net as a clique and as a
    /// star: the positions agree to well under a tile. Would catch a star weight that is not `k`
    /// times the clique's, or a centre counted among the cells; would not
    /// catch the two agreeing and both being wrong, which
    /// `the_solver_finds_the_obvious_answer` is for.
    #[test]
    fn a_star_net_solves_to_the_clique_it_replaces() {
        let (_, graph) = grid(16, 16);
        let netlist = fan_out(100);
        let mut info: Vec<Placeable> = (0..netlist.instances.len())
            .map(|_| Placeable {
                fixed: None,
                region: None,
                macro_index: None,
                allowed: None,
                soft: false,
            })
            .collect();
        info[0].fixed = Some(0);
        let options = PlaceOptions {
            analytic_iterations: 2000,
            ..PlaceOptions::default()
        };
        let clique = solve_analytic_with(&netlist, &graph, &info, &options, usize::MAX);
        let star = solve_analytic_with(&netlist, &graph, &info, &options, 2);
        assert_eq!(clique.len(), netlist.instances.len());
        assert_eq!(star.len(), clique.len(), "a centre leaked into the answer");
        for (i, (c, s)) in clique.iter().zip(&star).enumerate() {
            assert!(
                (c.0 - s.0).abs() < 0.05 && (c.1 - s.1).abs() < 0.05,
                "cell {i}: clique {c:?}, star {s:?}"
            );
        }
    }

    #[test]
    fn the_legaliser_joins_a_slice_before_it_opens_one() {
        let (_, graph) = clocked(2);
        let netlist = clocked_by(&[0, 0, 1, 1]);
        let mut sites_by_kind: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, site) in graph.sites.iter().enumerate() {
            sites_by_kind
                .entry(site.kind.clone())
                .or_default()
                .push(index);
        }
        let info: Vec<Placeable> = (0..4)
            .map(|_| Placeable {
                fixed: None,
                region: None,
                macro_index: None,
                allowed: None,
                soft: false,
            })
            .collect();
        // The order is by target, then by name: ff0 at the left, then
        // ff1, ff2 and ff3 at the right.
        let positions = [(0.0, 0.0), (1.0, 0.0), (1.0, 0.0), (1.0, 0.0)];
        let shared = SiteRules::find(&netlist, &graph);
        let mut placement = Placement::new(4, graph.sites.len());
        legalise(
            &netlist,
            &graph,
            &info,
            &[],
            &positions,
            &sites_by_kind,
            &shared,
            &mut placement,
            false,
        )
        .expect("two clocks fit two slices");
        let tile = |i: usize| graph.sites[placement.site_of(i).unwrap()].tile;
        assert_eq!(tile(0), tile(1), "clock 0 shares a slice");
        assert_eq!(tile(2), tile(3), "clock 1 shares a slice");
        assert_ne!(tile(0), tile(2));
    }

    /// **A register held near its pad for time is seated farther when
    /// nothing near is legal, and named; one held by a rule is not.** Two
    /// flip-flops on different clocks, both held to the first slice of a
    /// row of two: the first takes it, and the second cannot share it.
    /// Held softly (`confine_to_input_budget`), the second goes to the
    /// other slice and is reported; held as reachability holds a cell, the
    /// legaliser refuses, since anywhere else could not be routed. On the
    /// Husky Plus a probe build stopped at placement because a USB data
    /// register's 32 sites were all in slices with another clock enable.
    /// Would catch the fallback missing (the soft case fails), applied to
    /// a hard confinement (it succeeds), or left unreported.
    #[test]
    fn a_register_held_for_time_is_seated_farther_when_nothing_near_is_legal() {
        let (_, graph) = clocked(2);
        let netlist = clocked_by(&[0, 1]);
        let mut sites_by_kind: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, site) in graph.sites.iter().enumerate() {
            sites_by_kind
                .entry(site.kind.clone())
                .or_default()
                .push(index);
        }
        let first: Vec<usize> = (0..graph.sites.len())
            .filter(|s| graph.sites[*s].tile == (0, 0))
            .collect();
        assert_eq!(first.len(), 2);
        let run = |soft: bool| {
            let info: Vec<Placeable> = (0..2)
                .map(|_| Placeable {
                    fixed: None,
                    region: None,
                    macro_index: None,
                    allowed: Some(first.clone()),
                    soft,
                })
                .collect();
            let positions = [(0.0, 0.0), (0.0, 0.0)];
            let shared = SiteRules::find(&netlist, &graph);
            let mut placement = Placement::new(2, graph.sites.len());
            legalise(
                &netlist,
                &graph,
                &info,
                &[],
                &positions,
                &sites_by_kind,
                &shared,
                &mut placement,
                false,
            )
            .map(|outside| (outside, placement))
        };
        let (outside, placement) = run(true).expect("the second register goes farther");
        assert_eq!(outside, vec![1]);
        assert_eq!(graph.sites[placement.site_of(0).unwrap()].tile, (0, 0));
        assert_eq!(graph.sites[placement.site_of(1).unwrap()].tile, (1, 0));
        assert!(run(false).is_err(), "a hard confinement still refuses");
    }

    #[test]
    fn the_generator_is_uniform_enough_and_never_sticks() {
        let mut rng = Rng::new(0);
        let mut seen = [0usize; 4];
        for _ in 0..4000 {
            seen[rng.below(4)] += 1;
            let u = rng.unit();
            assert!((0.0..1.0).contains(&u));
        }
        assert!(seen.iter().all(|c| *c > 800), "{seen:?}");
        assert_eq!(Rng::new(7).below(0), 0);
    }

    /// A cell put on a site another holds is recorded, the occupant taken
    /// off, and the first clash kept, where it was an assertion that took
    /// the whole build down (`Clash`). This pins the table's behaviour; it
    /// would not catch a placer stage that makes a clash and does not ask
    /// for it, which is what `clashed` after each stage of `place` is for.
    #[test]
    fn a_cell_put_on_a_held_site_is_a_clash_and_not_a_panic() {
        let mut placement = Placement::new(3, 4);
        placement.place(0, 1);
        placement.place(1, 2);
        // On the site it is on already: nothing changes.
        placement.place(0, 1);
        assert_eq!(placement.clash(), None);
        placement.place(2, 1);
        assert_eq!(
            placement.clash(),
            Some(Clash {
                instance: 2,
                site: 1,
                occupant: 0
            })
        );
        // The two tables are still each other's inverse.
        assert_eq!(placement.site_of(0), None);
        assert_eq!(placement.instance_at(1), Some(2));
        assert_eq!(placement.site_of(2), Some(1));
        assert_eq!(placement.placed(), 2);
        // A second clash keeps the first.
        placement.place(1, 1);
        assert_eq!(placement.clash().map(|c| c.instance), Some(2));
        assert_eq!(placement.instance_at(2), None);
    }
}
