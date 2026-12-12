//! Reading a **real** fabric: Project X-Ray's chip database as an
//! [`Arch`].
//!
//! # What this is
//!
//! [`super::arch::synthetic`] builds a fabric that is *shaped* like an
//! iCE40 and programs nothing, because the database that says where the
//! real bits are was not on the machine. This module is the other side of
//! that sentence: [`f4pga/prjxray-db`] is such a database for the Xilinx
//! 7 series, it is CC0-1.0 (public domain), and the loader below turns it
//! into the same [`Arch`] the placer, the router and the bitstream writer
//! already work on.
//!
//! [`f4pga/prjxray-db`]: https://github.com/f4pga/prjxray-db
//!
//! **Reticle does not fetch it.** The library is sans-I/O: every byte
//! comes through a [`FileProvider`] the caller hands in, and the caller
//! says where the database is. `docs/fpga-xray.md` gives the exact
//! command that obtains it. The database is not in this repository and
//! must not be; without it every test here skips and says so.
//!
//! # Two designs from this loader have reached a part
//!
//! On 2026-09-24 a lookup table and three pins, placed and routed through
//! this loader, ran on a Basys 3 and drove an LED from two switches — a
//! person watched it work. The same day a **clocked** design did the rest
//! of the journey: `examples/basys3/blink.v`, a pad clock through a
//! `BUFG` and the global clock column into twenty-six flip-flops, routed
//! completely and configured the same board with `DONE` high and no CRC
//! error, and a person watched its LED blink at the rate it was written
//! for.
//!
//! That is the whole of what has been tried on silicon. Real bit
//! positions are still not the same thing as a working bitstream for any
//! *other* shape of design: what is established beyond those two is
//! structural — the frame layout, the frame count, the packet stream and
//! both CRCs agree with a bitstream Vivado made for an XC7A35T (see
//! [`super::xc7`]) — and the list of what is untried, headed by a carry
//! chain, is in `docs/fpga-xray.md` under "what remains".
//!
//! # The files, and what each one gives
//!
//! | File | What is taken from it |
//! |---|---|
//! | `<family>/mapping/devices.yaml` | which fabric a die uses — `xc7a35t` is the same die as `xc7a50t` |
//! | `<family>/<part>/part.json` | the IDCODE and the frame layout, column by column |
//! | `<family>/<part>/package_pins.csv` | package pin to site, for [`Arch::pinmap`] |
//! | `<family>/<fabric>/tilegrid.json` | every tile: name, type, grid position, sites, where its bits live in the frames, and for a tile type with no `segbits` file of its own the [`TileAlias`] onto one that has |
//! | `<family>/<fabric>/tileconn.json` | which wire of a tile is the same metal as which wire of its neighbour |
//! | `<family>/segbits_<type>.db` | which bits switch on which pip and which bel feature |
//! | `<family>/ppips_<type>.db` | the fixed, unprogrammable wiring inside a tile — which is how a site pin reaches the interconnect |
//!
//! `part.yaml` is ignored: it says the same as `part.json` and would need
//! a YAML parser. `devices.yaml` is read by a deliberately narrow reader
//! ([`fabric_of`]) that accepts only the two-line shape that file has and
//! refuses anything else, rather than by pretending to parse YAML.
//!
//! # The two mismatches with Reticle's model
//!
//! Both are real and neither is papered over.
//!
//! 1. **A 7-series wire is tile-local; a node is wires joined across tile
//!    boundaries.** [`Arch`] describes a wire by a *span*: `sp4e` starts
//!    here and reaches four tiles east, and every tile it crosses sees the
//!    same node. A 7-series long line has a different *name* in each tile
//!    it passes through, and `tileconn.json` says which name equals which.
//!    That cannot be written as a span, so the loader gives every wire
//!    span `0 0` and emits each `tileconn` pair as a pair of pips with no
//!    configuration bits — which the model already means as "a connection
//!    that is always there". It is faithful, and it costs one graph edge
//!    per join per direction; [`XrayStats::joins`] counts them.
//!
//!    A `tileconn` entry names **two tile types**, and the far end of
//!    each pip carries that type — [`WireRef::at_in`] — because the
//!    offset and the wire name alone are not enough: a tall `CMT_TOP` is
//!    cut into four types that all name their wires `CMT_TOP_*`, and the
//!    file pairs two *different* `CMT_FIFO` lanes with the same
//!    `CMT_TOP_EE4A0_0` at the same offset, one per half. Dropping the
//!    type welded those two lanes into one node, so a route could enter
//!    the column on one interconnect row and leave it three rows away,
//!    with every signal routed and every bit decoding. See
//!    `docs/fpga-xray.md` and `tests/fpga_xray_joins.rs`.
//! 2. **A tile's bits live at a frame address, not at a position in a
//!    per-tile bitmap.** [`Arch`] has nowhere to put a frame address, so
//!    the mapping comes out beside the architecture as a
//!    [`FrameMap`] and the two travel together in
//!    [`XrayFabric`]. Nothing is lost — a tile's `ConfigBit { row, col }`
//!    *is* frame `row` of the tile and bit `col` of its words — but an
//!    `.arch` file written out with [`Arch::to_text`] cannot carry it, so
//!    a real 7-series architecture does not round-trip through the text
//!    format the way the synthetic one does.
//!
//! # And what the data does not name
//!
//! `prjxray-db` ships the *bits*; the tile-type wire and pip lists are
//! in its `tile_type_*.json`, which this loader does not read for the
//! fabric. This said, until 2026-10-23, that those files were not in the
//! repository: **they are**, generated from Vivado and committed, and
//! [`XrayDatabase::node_delays`] reads their pip delays. What follows was
//! worked out without them, and is still how the fabric is built:
//!
//! - **A site pin has no name in the database.** The wiring *is* there:
//!   `ppips_<type>.db` records the fixed connection between a site pin's
//!   wire and the interconnect, and that is what
//!   [`PpipKind::Always`] is read for. What is missing is only the pin's
//!   *name* — `A1`, `O6`, `I`, `O` — and which of those wires carries
//!   it. `src/fpga/xray/sites.rs` supplies that from Xilinx's public
//!   user guides and says, entry by entry, where each line came from.
//! - **Whether a three-part feature `TYPE.A.B` is a pip or a bel
//!   feature has to be inferred.** The rule is in [`is_pip_feature`]: it
//!   is a pip unless `A` also heads a longer feature of the same tile
//!   type, which is what a site prefix does (`CLBLL_L.SLICEL_X0.AFF.ZINI`
//!   makes `SLICEL_X0` a site, so `CLBLL_L.SLICEL_X0.CLKINV` is a bel
//!   feature and not a pip). It classifies every `INT_L` feature as a pip
//!   and every `CLBLL_L` one as a bel feature, which is right; the three
//!   `LIOB33.DIFF.*` features are the known place it is wrong, and
//!   because `DIFF` carries no `_X<n>` or `_Y<n>` suffix it at least
//!   never claims to be a site.
//!
//! # Scale
//!
//! The `xc7a50t` fabric is 18 055 tiles and, by the database's own
//! `element_counts.csv`, 7 857 396 nodes. Its `segbits` add up to about
//! 23.5 million features over the die, of which 20.6 million are pips in
//! the 5650 interconnect tiles.
//!
//! Phase one could not expand that into a
//! [`RoutingGraph`](super::arch::RoutingGraph) at all, because every pip
//! owned a `Vec<ConfigBit>` and the same 3636 patterns were copied into
//! each of 5650 interconnect tiles. The patterns are interned now (see
//! [`Pip`](super::arch::Pip)) and the whole die does fit — **measured**,
//! not estimated:
//!
//! | | |
//! |---|---|
//! | graph edges declared | 44 304 488 |
//! | graph edges kept | 30 918 986 (20.6 M programmable, the rest fixed wiring and tile joins) |
//! | nodes | 6 081 818 |
//! | distinct bit patterns | 9774 |
//! | [`RoutingGraph::heap_bytes`](super::arch::RoutingGraph::heap_bytes) | 1386 MiB |
//! | peak resident while building | 2.0 GiB |
//! | time to build | about 8 s in a release build |
//!
//! Two gigabytes is still more than a small design should pay, so
//! [`XrayOptions::region`] still says which rectangle of tiles gets
//! wires, pips and bels, and [`XrayOptions::max_pips`] still stops with
//! the numbers rather than with an allocation failure — the default is
//! now set from the measurement above. The frame map always covers the
//! whole part, so the bitstream is a whole-part bitstream whatever the
//! region.
//!
//! That default, 48 million edges, was a guard on memory sized to this one
//! die, and it refused the whole `xc7a100t` (77 017 453 declared), which a
//! design filling that part has to load. It is [`DEFAULT_MAX_PIPS`] now.
//! What keeps a small design from paying for a die is the region, and the
//! command line's flow grows that to fit the design
//! ([`XrayDatabase::region_to_fit`]) instead of leaving it at the pins.
//!
//! What is left is the nodes: a [`Wire`](super::arch::Wire) owns its
//! name as a `String`, and six million of those are most of what
//! remains. Interning those too is the next thing worth doing, and it
//! was not needed to route the milestone.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::error::Error;
use std::fmt;
use std::sync::{Arc, Mutex};

use super::arch::{Arch, ConfigBit, FastMap, PipDecl, TileType, WireDecl, WireRef};
use super::xc7::{FrameMap, Part, TileBits};
use crate::ir::memfile::FileProvider;
use crate::json::Json;

mod bram;
mod bufg;
mod carry;
mod clock_rules;
mod cmt;
mod config;
mod dcireset;
pub mod delay;
mod dsp;
mod ffdata;
mod fifo;
mod finish;
mod idelay;
mod io;
mod iologic;
mod lutpack;
mod lutram;
pub use lutram::LutRamModel;
mod lutswap;
mod parse;
mod regional;
mod replicate;
mod sites;
mod srl;
mod thru;
mod timing;
mod vivado;
mod xadc;

pub use bram::{
    BlockRamError, BlockRamReport, BlockRamTables, TiePlan, TiePolicy, TieWires, mode_features,
    mode_features_in, ramb36_features, ramb36_input_roles, tie_policy, write_enable_lanes,
};
pub use bufg::GlobalBufferError;
pub use carry::{
    BYPASS_GENERATES, CarryOptions, CarryPacking, ROUTE_THROUGH, bypass_tie, legalise_carries,
    legalise_carries_with, tie_bypass_generates,
};
pub use clock_rules::{ClockColumn, TileBit};
pub use cmt::{
    ClockManagerError, Compensation, Counter, CounterShape, ManagerShapes, MmcmSettings,
    PllSettings, check_manager, counter, mmcm_registers, pll_registers, shaped_counter,
};
pub use dcireset::unread_dci_resets;
pub use delay::{DelayModel, SpeedGrade};
pub use dsp::{DSP_PRIMITIVE, dsp_local_muxes, dsp_pin_wires};
pub use ffdata::{flip_flop_tie, tie_flip_flop_data};
pub use fifo::{
    Shape as FifoShape, check as fifo_check, features as fifo_features,
    input_roles as fifo_input_roles, offset_ranges as fifo_offset_ranges,
    register_bit as fifo_register_bit,
};
pub use finish::{FinishedFrames, LogicLocation};
pub use lutpack::{LutPairing, PairOptions, pack_lut_pairs};
pub use lutswap::{apply_lut_moves, lut_input_classes, lut_movable_inputs};
pub use parse::{Ppip, PpipKind, fabric_of, family_directory, is_pip_feature};

/// Reads one `segbits_<type>.db`: a feature name and its bits per line.
///
/// Project U-Ray writes the same format, which is why this is public:
/// [`super::uray`] reads its files through it.
///
/// # Errors
///
/// [`XrayError::Malformed`] with the line number for a bit that is not
/// `<frame>_<bit>`.
pub fn parse_segbits(text: &str, path: &str) -> Result<FeatureSet, XrayError> {
    parse::segbits(text, path)
}
pub use config::sweep_unread_config;
pub use idelay::{IoDelayError, IoDelayPlan, PlannedController, io_delay_controllers};
pub use io::{IoBankUse, IoError, IoTables, PadFeatures, PadRequest, io_standards, pad_features};
pub use iologic::{IoLogicError, check_serdes_wiring, check_single_pad_registers};
pub use regional::{
    RegionalClocks, RegionalError, check_regional_wiring, is_regional_kind, regional_buffers,
};
pub use replicate::{MOST_READERS, Replication, SHARE, copies, replicate_wide_fanout};
pub use sites::SiteCoverage;
pub use thru::{RouteThroughMode, RouteThroughReport, route_through_room};
pub use timing::{
    FALLING_EDGE, OutputDelayCheck, Unapplied, bel_launch, clock_arrival, clock_arrival_ps,
    clock_margins, clock_of_domain, output_delay_checks, output_delay_clocks, place_timing,
    place_timing_on_sites, unapplied_exceptions, unapplied_output_delays, unnamed_clocks,
};
pub use vivado::{
    VivadoExportError, VivadoImplementation, internal_references, vivado_implementation,
};
pub use xadc::xadc_init_bit;

/// Why a Project X-Ray database could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XrayError {
    /// A file the loader needs is not there.
    Missing {
        /// The path it looked for, relative to the database root.
        path: String,
        /// What it was for.
        what: String,
    },
    /// A file is there but does not hold what it should.
    Malformed {
        /// The path.
        path: String,
        /// What is wrong.
        message: String,
    },
    /// The database describes a different part from the one asked for.
    WrongPart {
        /// The device the flow asked for.
        device: String,
        /// What the loader could say about why.
        message: String,
    },
    /// The IO standard asked for is not one this flow has bits for.
    NoSuchIoStandard {
        /// What was asked for.
        wanted: String,
        /// What there is.
        known: Vec<String>,
    },
    /// The region asked for is bigger than the graph representation can
    /// hold, with the numbers that say so.
    TooLarge {
        /// How many pips the region would need.
        pips: usize,
        /// The limit [`XrayOptions::max_pips`] set.
        limit: usize,
        /// How many tiles the region covers.
        tiles: usize,
    },
}

impl fmt::Display for XrayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            XrayError::Missing { path, what } => write!(
                f,
                "the chip database has no `{path}`, which is where {what} lives"
            ),
            XrayError::Malformed { path, message } => write!(f, "`{path}`: {message}"),
            XrayError::WrongPart { device, message } => {
                write!(f, "no chip database for `{device}`: {message}")
            }
            XrayError::NoSuchIoStandard { wanted, known } => write!(
                f,
                "no bits are known for the io standard `{wanted}`; this flow can configure \
                 only {}, and an io standard is a voltage, so it will not substitute one",
                known.join(", ")
            ),
            XrayError::TooLarge { pips, limit, tiles } => write!(
                f,
                "that region is {tiles} tile(s) and {pips} pip(s), past the limit of {limit}; \
                 narrow it with a region or raise the limit (`--max-pips`) and expect to need \
                 the memory"
            ),
        }
    }
}

impl Error for XrayError {}

/// A rectangle of the tile grid, in `tilegrid.json`'s own `grid_x` /
/// `grid_y` coordinates, both ends included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridRegion {
    /// Leftmost column.
    pub x0: u32,
    /// Topmost row.
    pub y0: u32,
    /// Rightmost column.
    pub x1: u32,
    /// Bottommost row.
    pub y1: u32,
}

impl GridRegion {
    /// A rectangle, in either corner order.
    pub fn new(x0: u32, y0: u32, x1: u32, y1: u32) -> GridRegion {
        GridRegion {
            x0: x0.min(x1),
            y0: y0.min(y1),
            x1: x0.max(x1),
            y1: y0.max(y1),
        }
    }

    /// A rectangle around `(x, y)`, reaching `radius` tiles each way.
    pub fn around(x: u32, y: u32, radius: u32) -> GridRegion {
        GridRegion {
            x0: x.saturating_sub(radius),
            y0: y.saturating_sub(radius),
            x1: x.saturating_add(radius),
            y1: y.saturating_add(radius),
        }
    }

    /// True when the tile at `(x, y)` is inside.
    pub fn contains(&self, x: u32, y: u32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }

    /// How many grid positions it covers.
    pub fn area(&self) -> usize {
        let w = usize::try_from(self.x1 - self.x0 + 1).unwrap_or(0);
        let h = usize::try_from(self.y1 - self.y0 + 1).unwrap_or(0);
        w * h
    }
}

/// The default of [`XrayOptions::max_pips`]: 200 million declared edges.
///
/// The limit is a guard on memory and never was an index's width: a pip and a
/// node are numbered in 32 bits, which is four billion of each. It was
/// 48 million, set from the whole `xc7a50t` (44.3 million declared), and
/// that refused the whole `xc7a100t`, which declares 77 million and is what a
/// design filling that part has to load. 200 million is that with room for
/// a die of twice the size, the `xc7a200t`. That was arithmetic when it was
/// set, the database copy then fetched having no such part; on 9 December
/// 2026 the whole `xc7a200t` was loaded under it: 171 million pips, 9.8 GiB
/// at peak. `docs/fpga-xray.md`, "The whole die, by default when the design
/// needs it", has what the 100T costs, and "The XC7A200T" the 200T.
pub const DEFAULT_MAX_PIPS: usize = 200_000_000;

/// The site kinds of a slice, which are the ones a design is given room in:
/// see [`sites_wanted`].
pub const ROOMY_KINDS: [&str; 3] = ["carry", "ff", "lut"];

/// What a site's kind is made when its tile's interconnect is outside the
/// loaded region ([`XrayDatabase::cut_tiles`], [`close_cut_sites`]): a kind no
/// cell has, so that nothing is placed there.
pub const CUT_SITE: &str = "cut";

/// Takes every logic site of the tiles `cut` out of use, by making its kind
/// [`CUT_SITE`], and returns how many: the slices' sites, the block RAMs' and
/// the DSP blocks', whose every signal comes and goes by the interconnect
/// beside them. Their place in [`RoutingGraph::sites`](super::arch::RoutingGraph)
/// is kept, so that nothing numbered by it moves.
///
/// A pad, a clock buffer or a PLL in such a tile is left as it is: their
/// wires are the clock network's and the IO column's, which the region is
/// grown to on purpose and only in part.
pub fn close_cut_sites(graph: &mut super::arch::RoutingGraph, cut: &HashSet<(u32, u32)>) -> usize {
    let logic = |kind: &str| {
        matches!(
            kind,
            "lut" | "ff" | "latch" | "carry" | "mux7" | "mux8" | "site" | "dsp" | "bram" | "bram36"
        ) || kind.starts_with("lutram")
            || kind.starts_with("fifo")
            || kind.starts_with("srl")
    };
    let mut closed = 0;
    for site in &mut graph.sites {
        if cut.contains(&site.tile) && logic(&site.kind) {
            CUT_SITE.clone_into(&mut site.kind);
            closed += 1;
        }
    }
    closed
}

/// The most of a loaded region's slice sites a design is let fill before the
/// region is grown, as a fraction: three quarters.
pub const REGION_FILL: (usize, usize) = (3, 4);

/// How many sites of each kind the loaded region should have for a design
/// that needs `needed` of them, which is what decides whether the region
/// around the pins is enough ([`XrayDatabase::region_with_room`]).
///
/// The design's own count, and for a slice's kinds ([`ROOMY_KINDS`]) that
/// count over [`REGION_FILL`], rounded up: a region whose lookup tables are
/// all taken has no slack for the anneal to move a cell into and every wire
/// near it is wanted, so a design that only just fits places and then does
/// not route. The other kinds are wanted exactly. A pad, a block RAM or a
/// clock buffer is a site the design names or needs one of, and asking for a
/// third more pads than the design has would load the die for a design that
/// uses every pin of two banks.
///
/// Three quarters is a **policy**, and nothing measured picked it over
/// two thirds or four fifths. It is the figure `xray::pack_lut_pairs`
/// already takes as "the tables are filling up". A design that needs more
/// than three quarters of the whole die gets the whole die, and no more can
/// be had.
///
/// `again` is how many loads have already come up short of what this asked
/// for, and each adds a quarter to every count: the region is sized by an
/// estimate, and asking for the same number of an estimate that was wrong
/// need never end. It is for sizing a region and not for judging one:
/// whether a design fits is asked with `again` at nought.
pub fn sites_wanted(needed: &[(String, usize)], again: usize) -> Vec<(String, usize)> {
    needed
        .iter()
        .map(|(kind, count)| {
            let roomy = if ROOMY_KINDS.contains(&kind.as_str()) {
                (count * REGION_FILL.1).div_ceil(REGION_FILL.0)
            } else {
                *count
            };
            (kind.clone(), roomy + roomy * again / 4)
        })
        .collect()
}

/// The kinds of `wanted` that `have` has too few of, as (kind, wanted, had),
/// in `wanted`'s order. `have` is [`RoutingGraph::site_counts`](super::arch::RoutingGraph::site_counts).
pub fn short_of(
    wanted: &[(String, usize)],
    have: &[(String, usize)],
) -> Vec<(String, usize, usize)> {
    wanted
        .iter()
        .filter_map(|(kind, want)| {
            let has = have
                .iter()
                .find(|(k, _)| k == kind)
                .map_or(0, |(_, count)| *count);
            (has < *want).then(|| (kind.clone(), *want, has))
        })
        .collect()
}

/// What [`XrayDatabase::region_to_fit`] says of a region too small for a
/// design: what to load instead, and the first kind of site it was short of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionFit {
    /// The region to load instead, strictly larger.
    pub region: GridRegion,
    /// The kind of site there were too few of.
    pub kind: String,
    /// How many of them the design is to have: see [`sites_wanted`].
    pub wanted: usize,
    /// How many the loaded region had.
    pub had: usize,
}

/// How much of the fabric to load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XrayOptions {
    /// The part directory inside the family, such as `xc7a35tcpg236-1`.
    /// `None` derives it from the device name and the speed grades the
    /// database is likely to carry.
    pub part: Option<String>,
    /// Which tiles get wires, pips and bels. `None` is the whole die, which
    /// the default [`XrayOptions::max_pips`] allows for the `xc7a50t` and
    /// the `xc7a100t`: about 2 and 5 GiB.
    pub region: Option<GridRegion>,
    /// The largest number of graph edges the loader will build before
    /// refusing with [`XrayError::TooLarge`]. It counts first and
    /// allocates after, so the refusal costs nothing.
    ///
    /// The number counted is the edges the architecture *declares*. Not
    /// all of them survive into the graph: one that references a tile
    /// the grid does not have there is dropped and counted in
    /// [`RoutingGraph::dangling`](super::arch::RoutingGraph::dangling).
    /// For the whole `xc7a50t` that is 44 304 488 declared and
    /// 30 918 986 kept.
    ///
    /// That graph is 1386 MiB resident, 2.0 GiB at peak, built in about
    /// eight seconds (see the module docs), and the default was set just
    /// past it, which refused the next die up. It is [`DEFAULT_MAX_PIPS`]
    /// now, which says why.
    pub max_pips: usize,
    /// The IO standard of a buffer whose constraint names none.
    ///
    /// Each buffer is configured for its own standard by
    /// [`XrayFabric::configure_io`]; this is only the default. A name not
    /// in [`io_standards`] is refused with [`XrayError::NoSuchIoStandard`]:
    /// an IO standard is a voltage, and quietly substituting a different
    /// one is how a board is damaged.
    pub io_standard: String,
    /// Declare a `SLICEM`'s shift registers: their bels and the hops that reach
    /// them (`srl`). Off unless the design has one, because the hops are
    /// wires the router can see, and a design with none routed differently for
    /// nothing with them there: eight of the thirteen in `qor/` did.
    pub shift_registers: bool,
    /// Declare the regional clock buffers' sites, and the wires and bits that
    /// only they use (`regional`). Off unless the design has one, for the
    /// reason [`XrayOptions::shift_registers`] is: the ChipWhisperer-Husky Plus,
    /// which has none of its own, routed differently with them there.
    pub regional_clocks: bool,
    /// Which distributed RAM a `SLICEM` offers: every shape Vivado uses, by
    /// default, or the one `RAM64X1D` on `WE` this flow had before, which a
    /// build measured on a board keeps. See `lutram`.
    pub lutram: LutRamModel,
    /// Declare the configuration primitives' sites, their pins' wires and the
    /// bits only they use (`config`). Off unless the design has one, for the
    /// same reason: a design with none is the fabric it was before them.
    pub config_sites: bool,
    /// Declare the `ILOGIC`'s ways on from an input delay and the delays'
    /// controllers (`idelay`). Off unless the design has a delay or a
    /// controller, for the reason [`XrayOptions::shift_registers`] is.
    pub io_delays: bool,
    /// Declare the configuration tile's `DCIRESET` and its joins
    /// (`dcireset`), for a design with one.
    pub dci_reset: bool,
    /// Which of each slice lane's ways through its lookup table to its
    /// flip-flop to declare, which Vivado calls route-throughs (`thru`). None
    /// by default, so that a fabric loaded without asking is the one before
    /// them; the command line's flow asks for `--route-throughs`'s.
    pub route_throughs: RouteThroughMode,
}

/// What a tile type's features are read with beyond the database's: the
/// regional clock buffers', the configuration primitives' and the input
/// delays', which a design with none of them does not have declared
/// ([`XrayOptions::regional_clocks`], [`XrayOptions::config_sites`],
/// [`XrayOptions::io_delays`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Extras {
    /// `regional::derived_features`.
    regional_clocks: bool,
    /// `config::derived_features`.
    config_sites: bool,
    /// `idelay::derived_features`.
    delays: bool,
}

impl Extras {
    /// Everything, as a decoding wants: a bit is named whatever made it.
    const ALL: Extras = Extras {
        regional_clocks: true,
        config_sites: true,
        delays: true,
    };
}

impl Default for XrayOptions {
    fn default() -> Self {
        XrayOptions {
            part: None,
            region: None,
            // Four million pips is about a gigabyte once each one owns a
            // list of configuration bits, which is as far as a desktop
            // The whole `xc7a50t` declares 44 304 488 edges and keeps
            // 30 918 986 of them, which is about two gigabytes at peak
            // now that a pip is twenty bytes and its bits are shared. A
            // part that wants more than that is refused with the
            // numbers rather than with a dead machine.
            //
            // That was 48 million, set from the `xc7a50t`, and it refused
            // the whole `xc7a100t` (77 million declared) for no reason an
            // index has: `PipId` and `NodeId` are 32 bits. See
            // `DEFAULT_MAX_PIPS`.
            max_pips: DEFAULT_MAX_PIPS,
            io_standard: "LVCMOS33".to_owned(),
            shift_registers: false,
            regional_clocks: false,
            lutram: LutRamModel::default(),
            config_sites: false,
            io_delays: false,
            dci_reset: false,
            route_throughs: RouteThroughMode::Off,
        }
    }
}

impl XrayOptions {
    /// The defaults.
    pub fn new() -> XrayOptions {
        XrayOptions::default()
    }

    /// The same options restricted to a region.
    pub fn with_region(mut self, region: GridRegion) -> XrayOptions {
        self.region = Some(region);
        self
    }

    /// The same options declaring shift registers if `module` of `design` has
    /// one, which is what a design that was mapped wants before it is loaded for.
    #[must_use]
    pub fn for_design(
        mut self,
        design: &crate::ir::Design,
        module: crate::ir::ModuleId,
        device: &crate::fpga::Device,
    ) -> XrayOptions {
        self.regional_clocks = design.modules.get(module).is_some_and(|m| {
            m.cells.iter().any(|(_, cell)| {
                matches!(&cell.kind, crate::ir::CellKind::Blackbox(name) if device.bels.iter().any(|b| {
                    b.name == name.as_str()
                        && matches!(
                            b.role,
                            crate::fpga::BelRole::HorizontalBuffer
                                | crate::fpga::BelRole::RegionalBuffer
                                | crate::fpga::BelRole::IoClockBuffer
                                | crate::fpga::BelRole::MultiRegionBuffer
                        )
                }))
            })
        });
        self.config_sites = design.modules.get(module).is_some_and(|m| {
            m.cells.iter().any(|(_, cell)| {
                matches!(&cell.kind, crate::ir::CellKind::Blackbox(name) if device.bels.iter().any(|b| {
                    use crate::fpga::BelRole::{
                        Bscan, Capture, Dna, Efuse, FrameEcc, Icap, Startup, UsrAccess,
                    };
                    b.name == name.as_str()
                        && matches!(
                            b.role,
                            Bscan | Capture | Dna | Efuse | FrameEcc | Icap | Startup | UsrAccess
                        )
                }))
            })
        });
        self.io_delays = design.modules.get(module).is_some_and(|m| {
            m.cells.iter().any(|(_, cell)| {
                matches!(&cell.kind, crate::ir::CellKind::Blackbox(name) if device.bels.iter().any(|b| {
                    b.name == name.as_str()
                        && matches!(
                            b.role,
                            crate::fpga::BelRole::IoDelay | crate::fpga::BelRole::IoDelayControl
                        )
                }))
            })
        });
        self.dci_reset = design.modules.get(module).is_some_and(|m| {
            m.cells.iter().any(|(_, cell)| {
                matches!(&cell.kind, crate::ir::CellKind::Blackbox(name) if name.as_str() == dcireset::PRIMITIVE)
            })
        });
        // `DCIRESET` is in the configuration tile, whose own bels and joins are
        // declared only with `config_sites`.
        self.config_sites |= self.dci_reset;
        self.shift_registers = design.modules.get(module).is_some_and(|m| {
            m.cells.iter().any(|(_, cell)| {
                matches!(&cell.kind, crate::ir::CellKind::Blackbox(name) if device.bels.iter().any(|b| {
                    b.name == name.as_str()
                        && matches!(
                            b.role,
                            crate::fpga::BelRole::Srl32 | crate::fpga::BelRole::Srl16
                        )
                }))
            })
        });
        self
    }

    /// The same options with a different IO standard.
    pub fn with_io_standard(mut self, standard: impl Into<String>) -> XrayOptions {
        self.io_standard = standard.into();
        self
    }
}

/// What the load cost and covered.
///
/// This is the measurement the module docs quote, produced by the loader
/// itself rather than by a note in a file, so it cannot drift.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XrayStats {
    /// Tiles in the whole fabric.
    pub tiles: usize,
    /// Distinct tile types in the whole fabric.
    pub tile_types: usize,
    /// Tiles that got wires, pips and bels.
    pub tiles_loaded: usize,
    /// Tile types that were read from a `segbits` file.
    pub tile_types_loaded: usize,
    /// Segbit features over the whole die, tile type by tile type. This
    /// is the number that decides how phase two has to be shaped.
    pub features_die: u64,
    /// Pip features over the whole die.
    pub pip_features_die: u64,
    /// Nodes the fabric has, from the database's `element_counts.csv`
    /// when it is there.
    pub nodes_die: Option<u64>,
    /// Wires declared in the loaded region.
    pub wires: usize,
    /// Pips declared in the loaded region, joins included.
    pub pips: usize,
    /// Of those, the zero-bit pips that `tileconn.json` asked for.
    pub joins: usize,
    /// Fixed connections inside a tile, one per tile *type*, taken from
    /// the `always` lines of `ppips_<type>.db`. This is the wiring
    /// between a site pin and the interconnect, and without it a bel
    /// pin reaches nothing.
    pub fixed: usize,
    /// Bels declared in the loaded region.
    pub bels: usize,
    /// What the hand-written site tables covered.
    pub coverage: SiteCoverage,
    /// Frames the part has, pad frames included.
    pub frames: usize,
    /// Tiles with a window in the frame map, which is the whole part.
    pub mapped_tiles: usize,
}

impl XrayStats {
    /// A report, one fact per line.
    pub fn to_text(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let _ = writeln!(out, "chip database:");
        let _ = writeln!(
            out,
            "  fabric: {} tile(s) of {} type(s), {} frame(s)",
            self.tiles, self.tile_types, self.frames
        );
        let _ = writeln!(
            out,
            "  die-wide features: {} ({} pip(s)){}",
            self.features_die,
            self.pip_features_die,
            match self.nodes_die {
                Some(n) => format!(", {n} node(s)"),
                None => String::new(),
            }
        );
        let _ = writeln!(
            out,
            "  loaded: {} tile(s) of {} type(s), {} wire(s), {} pip(s) ({} join(s)), {} bel(s)",
            self.tiles_loaded, self.tile_types_loaded, self.wires, self.pips, self.joins, self.bels
        );
        out.push_str(&self.coverage.to_text());
        let _ = writeln!(out, "  frame map: {} tile(s)", self.mapped_tiles);
        out
    }
}

/// One tile of `tilegrid.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XrayTile {
    /// The tile's name (`CLBLL_L_X2Y0`).
    pub name: String,
    /// Its type (`CLBLL_L`).
    pub tile_type: String,
    /// Its column in the grid.
    pub grid_x: u32,
    /// Its row in the grid.
    pub grid_y: u32,
    /// Its sites, name to site type, in name order.
    pub sites: Vec<(String, String)>,
    /// Where its bits live, one entry per configuration bus it uses, in
    /// frame-address block-type order: `CLB_IO_CLK` first, then
    /// `BLOCK_RAM`. The frame map stacks them in this order, so a block RAM
    /// tile's contents are tile rows after its configuration's.
    pub bits: Vec<(String, TileBits)>,
    /// Which other tile type's `segbits` describe this tile's bits, when
    /// `tilegrid.json` says so. See [`TileAlias`].
    pub bits_alias: Option<TileAlias>,
}

impl XrayTile {
    /// The name of the tile type whose features describe this tile.
    ///
    /// Normally the tile's own type. A tile whose bits are **aliased**
    /// onto another type ([`TileAlias`]) gets a name of its own per
    /// alias offset, because two tiles of one aliased type can need two
    /// different feature sets: see [`TileAlias`] for the whole story.
    pub fn feature_type(&self) -> String {
        match &self.bits_alias {
            Some(alias) => format!("{}_W{}", self.tile_type, alias.start_offset),
            None => self.tile_type.clone(),
        }
    }

    /// How many 32-bit words wide this tile's own bitmap is, over every
    /// configuration bus it uses.
    pub(super) fn words(&self) -> u32 {
        self.bits.iter().map(|(_, b)| b.words).max().unwrap_or(0)
    }
}

/// What [`XrayDatabase::pinmap`] answers: the package pin to site map,
/// and the balls it had to refuse, each with the reason.
type PinMap = (Vec<(String, String)>, Vec<(String, String)>);

/// What `tilegrid.json` says describes a tile's bits, when they are not
/// described by the tile's own type.
///
/// # What this is for, and what it is not
///
/// prjxray ships no `segbits_liob33_sing.db`, `segbits_lioi3_sing.db`
/// or `_r` equivalent: the single-IOB tiles at the two ends of every IO
/// bank have no `segbits` file of their own. What they have instead is
/// an `alias` member on their `bits` entry, which names the tile type
/// that *does* — `LIOB33` for a `LIOB33_SING` — and the word of that
/// type's bitmap where the aliased tile's own words begin:
///
/// ```json
/// "LIOB33_SING_X0Y0": { "bits": { "CLB_IO_CLK": {
///   "baseaddr": "0x00400000", "frames": 42, "offset": 0, "words": 2,
///   "alias": { "type": "LIOB33", "start_offset": 2,
///              "sites": { "IOB33_Y0": "IOB33_Y0" } } } } }
/// ```
///
/// A `LIOB33` is four words wide and a `LIOB33_SING` two, so the
/// hypothesis that a `_SING` tile is simply its neighbour with one half
/// unpopulated is **wrong about the shape**: the shapes differ, and
/// `start_offset` is the correction. With it the rule is uniform —
/// a feature of the aliased type at bit offset `c` is at `c -
/// 32 * start_offset` here, and a feature whose bits fall outside this
/// tile's own `32 * words` is not a feature of this tile at all.
///
/// That filter is what picks the half, and it needs nothing else.
/// **CHECKED** over the whole of `segbits_liob33.db`,
/// `segbits_riob33.db`, `segbits_lioi3.db` and `segbits_rioi3.db`:
/// every `_Y0` feature's bits lie in words 2..3 and every `_Y1`
/// feature's in words 0..1, with no exceptions in 382 features. So a
/// tile with `start_offset` 2 keeps exactly the `_Y0` half and one with
/// `start_offset` 0 exactly the `_Y1` half.
///
/// And **that is what Vivado writes**, read from three of the reference
/// designs under `artix7/harness/`: `basys3/swbut` configures
/// `LIOB33_SING_X0Y0.IOB_Y0.*` (`start_offset` 2),
/// `arty-a7/swbut` configures `RIOB33_SING_X43Y50.IOB_Y0.*`
/// (`start_offset` 2) and `arty-a7/pmod` configures
/// `LIOB33_SING_X0Y99.IOB_Y1.*` (`start_offset` 0). `docs/fpga-xray.md`
/// lists every feature each one sets.
///
/// The `sites` member says the same thing a second way — the top tile's
/// lone site is aliased `IOB33_Y0` → `IOB33_Y1` — but only for the
/// `IOB` tiles; for `LIOI3_SING` it is empty although Vivado still
/// names that tile's features `ILOGIC_Y1`. So it is not read here: the
/// bit window is the rule and the `sites` map agrees with it where it
/// says anything.
///
/// # Why an aliased tile gets its own feature-type name
///
/// Two `LIOB33_SING` tiles with different `start_offset` keep different
/// halves, and the two halves' bits are **not** at the same offsets
/// within the tile (`IOB_Y0.…SLEW.SLOW` lands at bits 41..47 after the
/// shift, `IOB_Y1`'s at 16..22). One [`super::arch::TileType`] cannot
/// describe both, so [`XrayTile::feature_type`] gives each alias offset
/// a name of its own and the two become two tile types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileAlias {
    /// The tile type whose `segbits_<type>.db` describes these bits.
    pub tile_type: String,
    /// How many 32-bit words into that type's bitmap this tile's own
    /// words begin.
    pub start_offset: u32,
}

/// One feature of a `segbits` file: a name and the bits that make it
/// true.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feature {
    /// The feature's name, without the leading tile type.
    pub name: String,
    /// The bits that must be one.
    pub ones: Vec<ConfigBit>,
    /// The bits that must be zero, which a zero-filled bitstream already
    /// satisfies but a differ wants to know about.
    pub zeros: Vec<ConfigBit>,
}

/// Everything one `segbits_<type>.db` says, with the pip / bel-feature
/// split already worked out.
///
/// The split costs a pass over the file's names ([`is_pip_feature`]
/// explains why it has to be inferred at all), so it is done once here
/// rather than per tile: `INT_L` has 3636 features and the die has 5650
/// interconnect tiles.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeatureSet {
    features: Vec<Feature>,
    sites: HashSet<String>,
    pip_count: usize,
}

impl FeatureSet {
    /// Works out the site prefixes and the pip count for a file's
    /// features.
    pub fn new(features: Vec<Feature>) -> FeatureSet {
        let mut sites = HashSet::new();
        for feature in &features {
            let mut parts = feature.name.split('.');
            match (parts.next(), parts.next(), parts.next()) {
                (Some(head), Some(_), Some(_)) => {
                    sites.insert(head.to_owned());
                }
                // A block RAM half's features are all two components
                // (`RAMB18_Y0.IN_USE`, `RAMB18_Y0.INIT_00[000]`), so the
                // length rule never sees the site and would read 37 000
                // of them as pips; see `bram::is_two_part_site`.
                (Some(head), Some(_), None) if bram::is_two_part_site(head) => {
                    sites.insert(head.to_owned());
                }
                _ => {}
            }
        }
        let pip_count = features
            .iter()
            .filter(|f| is_pip_feature(&f.name, &sites))
            .count();
        FeatureSet {
            features,
            sites,
            pip_count,
        }
    }

    /// Every feature, in file order.
    pub fn features(&self) -> &[Feature] {
        &self.features
    }

    /// The features, given back.
    pub fn into_features(self) -> Vec<Feature> {
        self.features
    }

    /// The feature of that name, without its leading tile type.
    pub fn feature(&self, name: &str) -> Option<&Feature> {
        self.features.iter().find(|f| f.name == name)
    }

    /// The first components that head a feature of three parts or more,
    /// which is what makes them sites rather than wires.
    pub fn sites(&self) -> &HashSet<String> {
        &self.sites
    }

    /// How many of the features are pips.
    pub fn pip_count(&self) -> usize {
        self.pip_count
    }

    /// The pips: destination wire, source wire, and the feature that
    /// carries their bits.
    pub fn pips(&self) -> impl Iterator<Item = (&str, &str, &Feature)> {
        self.features.iter().filter_map(|feature| {
            if !is_pip_feature(&feature.name, &self.sites) {
                return None;
            }
            let (to, from) = feature.name.split_once('.')?;
            Some((to, from, feature))
        })
    }
}

/// A located Project X-Ray database.
///
/// Opening one only works out where the files are; nothing is read until
/// [`XrayDatabase::load`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XrayDatabase {
    root: String,
    family: String,
    part_dir: String,
    fabric: String,
    device: String,
    /// The tile grid last parsed: see [`XrayDatabase::tiles_shared`].
    tile_cache: TileCache,
    /// `tileconn.json` parsed, likewise: the loader reads it for every load
    /// and [`XrayDatabase::cut_tiles`] for every region, and it is 12 MB.
    conn_cache: ConnCache,
}

/// The last `tilegrid.json` an [`XrayDatabase`] parsed, with its text.
///
/// Not part of what a database *is*: a clone starts empty and two databases
/// compare equal whatever either has parsed.
#[derive(Default)]
struct TileCache(Mutex<Option<(String, Arc<Vec<XrayTile>>)>>);

impl TileCache {
    /// The tiles parsed from `text`, if `text` is what was parsed last.
    fn get(&self, text: &str) -> Option<Arc<Vec<XrayTile>>> {
        let held = self.0.lock().ok()?;
        held.as_ref()
            .filter(|(parsed, _)| parsed == text)
            .map(|(_, tiles)| Arc::clone(tiles))
    }

    /// Files `tiles` as what `text` parses to.
    fn put(&self, text: String, tiles: Arc<Vec<XrayTile>>) {
        if let Ok(mut held) = self.0.lock() {
            *held = Some((text, tiles));
        }
    }
}

/// [`TileCache`], for `tileconn.json`.
#[derive(Debug, Default)]
struct ConnCache(Mutex<Option<(String, Arc<Vec<parse::TileConn>>)>>);

impl ConnCache {
    /// The joins parsed from `text`, if `text` is what was parsed last.
    fn get(&self, text: &str) -> Option<Arc<Vec<parse::TileConn>>> {
        let held = self.0.lock().ok()?;
        held.as_ref()
            .filter(|(parsed, _)| parsed == text)
            .map(|(_, conn)| Arc::clone(conn))
    }

    /// Files `conn` as what `text` parses to.
    fn put(&self, text: String, conn: Arc<Vec<parse::TileConn>>) {
        if let Ok(mut held) = self.0.lock() {
            *held = Some((text, conn));
        }
    }
}

impl Clone for ConnCache {
    fn clone(&self) -> Self {
        ConnCache::default()
    }
}

impl PartialEq for ConnCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for ConnCache {}

impl Clone for TileCache {
    fn clone(&self) -> Self {
        TileCache::default()
    }
}

impl PartialEq for TileCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for TileCache {}

impl fmt::Debug for TileCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TileCache")
    }
}

impl XrayDatabase {
    /// Finds the database for a Reticle device name.
    ///
    /// `root` is the directory holding the family directories, which is
    /// the top of a `prjxray-db` checkout. `device` is a name from
    /// [`super::device`], such as `xc7a35t-cpg236`; the part directory is
    /// derived from it by trying the speed grades the database carries
    /// unless [`XrayOptions::part`] names one.
    ///
    /// # Errors
    ///
    /// [`XrayError::WrongPart`] when the device is not a 7-series part or
    /// no part directory for it is there, and [`XrayError::Missing`] when
    /// the family's `mapping/devices.yaml` is absent.
    pub fn open(
        files: &dyn FileProvider,
        root: &str,
        device: &str,
        options: &XrayOptions,
    ) -> Result<XrayDatabase, XrayError> {
        let root = root.trim_end_matches('/').to_owned();
        let (die, package) = split_device(device).ok_or_else(|| XrayError::WrongPart {
            device: device.to_owned(),
            message: "a 7-series device name is `<die>-<package>`, as `xc7a35t-cpg236` is"
                .to_owned(),
        })?;
        let family = family_directory(&die).ok_or_else(|| XrayError::WrongPart {
            device: device.to_owned(),
            message: format!("`{die}` is not a die Project X-Ray has a family directory for"),
        })?;

        let candidates: Vec<String> = match &options.part {
            Some(part) => vec![part.clone()],
            None => ["-1", "-2", "-3", "-1L", "-2L"]
                .iter()
                .map(|grade| format!("{die}{package}{grade}"))
                .collect(),
        };
        let part_dir = candidates
            .iter()
            .find(|candidate| {
                files
                    .read_file(&format!("{root}/{family}/{candidate}/part.json"))
                    .is_some()
            })
            .cloned()
            .ok_or_else(|| XrayError::WrongPart {
                device: device.to_owned(),
                message: format!(
                    "none of {} holds a `part.json` under `{root}/{family}`",
                    candidates.join(", ")
                ),
            })?;

        let devices_path = format!("{root}/{family}/mapping/devices.yaml");
        let text = files
            .read_file(&devices_path)
            .ok_or_else(|| XrayError::Missing {
                path: devices_path.clone(),
                what: "the die-to-fabric mapping".to_owned(),
            })?;
        let fabric = fabric_of(&text, &die).ok_or_else(|| XrayError::Malformed {
            path: devices_path,
            message: format!("it names no fabric for `{die}`"),
        })?;

        Ok(XrayDatabase {
            root,
            family: family.to_owned(),
            part_dir,
            fabric,
            device: device.to_owned(),
            tile_cache: TileCache::default(),
            conn_cache: ConnCache::default(),
        })
    }

    /// The database root it was opened at.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// The family directory (`artix7`).
    pub fn family(&self) -> &str {
        &self.family
    }

    /// The part directory (`xc7a35tcpg236-1`).
    pub fn part_directory(&self) -> &str {
        &self.part_dir
    }

    /// The fabric directory (`xc7a50t`), which is not the same as the
    /// part: an `xc7a35t` is an `xc7a50t` die.
    pub fn fabric(&self) -> &str {
        &self.fabric
    }

    /// Reads `part.json`: the IDCODE and the frame layout.
    ///
    /// # Errors
    ///
    /// [`XrayError::Missing`] and [`XrayError::Malformed`].
    pub fn part(&self, files: &dyn FileProvider) -> Result<Part, XrayError> {
        let path = format!("{}/{}/{}/part.json", self.root, self.family, self.part_dir);
        let text = self.read(files, &path, "the part's frame layout")?;
        let json = Json::parse(&text).map_err(|e| XrayError::Malformed {
            path: path.clone(),
            message: e.to_string(),
        })?;
        parse::part_from_json(&json, &path, &self.part_dir)
    }

    /// Each node's delay for a timing-driven route, in picoseconds, by
    /// node id: what [`RouteOptions`](super::route::RouteOptions)'s
    /// [`Timing::node_delay`](super::route::Timing) wants with
    /// [`Timing::paths`](super::route::Timing) set.
    ///
    /// A node costs the delay of the pip that enters it, the largest
    /// where several do, read from prjxray's `tile_type_<type>.json`
    /// (`src_to_dst.delay`, the slow corner's maximum; see
    /// `parse::pip_delays`). A programmable pip the file does not time —
    /// this flow's own derived pips — costs [`UNTIMED_PIP_PS`]; a
    /// bit-less one it does not time costs nothing, because that is the
    /// loader's join between a wire's pieces in neighbouring tiles, the
    /// rest of a wire already paid for.
    ///
    /// **A bit-less pip the file times is charged.** Not every pip without
    /// bits is a join: `BYP_ALT0 ->> BYP_BOUNCE0` is a buffer that is
    /// always on, 0.178 ns, and the pips into `BYP_ALT0` from a bounce are
    /// timed at zero, so that the stage's delay is all in the buffer.
    /// Every bit-less pip used to cost nothing here, which made a chain of
    /// bounces free but for the tile charge: on the ChipWhisperer-Husky
    /// Plus a timing-driven route took USB data lane 5 thirty-five tiles
    /// up the IO column through 105 of them, about 19 ns on the part,
    /// estimated at a fraction of that, and the lane read back as zero on
    /// every byte. Traced through the decoded bitstream; see
    /// `docs/fpga-xray.md`.
    ///
    /// The delays are the pips' own, without the wires' resistance and
    /// capacitance the same files carry, which is what `timing::WIRE` was
    /// fitted to: a connection timed here and one estimated there agree.
    ///
    /// **An untimed pip onto the global clock network costs nothing.**
    /// prjxray times the network's stages, the row's multiplexer (0.44 ns)
    /// and a leaf's driver (0.193 ns), and not the pips that carry a track
    /// from one tile of a row or a spine to the next. Charged at the
    /// median like any other untimed pip, a flip-flop at the far end of a
    /// clock row was clocked 4 to 6 ns after one beside the row's centre
    /// (`clk_usb` 1.64 to 5.49 ns, the logic analyser's clock 1.64 to 8.29,
    /// on the Husky Plus). The row is a balanced, buffered tree, and that
    /// skew was the model's, entering every path estimate between the two
    /// ends, both ways.
    ///
    /// **That is [`DelayModel::Legacy`].** With [`DelayModel::Vivado`] a node
    /// a pip in its own tile enters costs what [`delay::wire_ps`] fitted to
    /// Vivado's timer says of its class at `grade`, and one a join enters
    /// nothing: see [`delay`]. The legacy model has no grade.
    ///
    /// # Errors
    ///
    /// [`XrayError::Malformed`] when a tile type's file is there but is
    /// not what prjxray writes. A tile type with no file has every pip
    /// untimed.
    pub fn node_delays(
        &self,
        files: &dyn FileProvider,
        arch: &Arch,
        graph: &super::arch::RoutingGraph,
        model: DelayModel,
        grade: SpeedGrade,
    ) -> Result<Vec<u32>, XrayError> {
        // Every wire name of the graph as a number, read in node order, so that
        // a pip's lookup below is two numbers and not two strings: hashing the
        // names of the die's pips, each behind a pointer into its own
        // allocation, was most of what this cost (2026-11-09).
        let mut name_ids: FastMap<&str, u32> = FastMap::default();
        let node_name: Vec<u32> = graph
            .nodes
            .iter()
            .map(|wire| {
                let next = u32::try_from(name_ids.len()).unwrap_or(u32::MAX);
                *name_ids.entry(wire.name.as_str()).or_insert(next)
            })
            .collect();
        // Each pip's delay by the names of the wires it joins, from and to. A
        // name no wire of the graph has can match no pip and is left out.
        type Delays = FastMap<(u32, u32), u32>;
        // One table per file, which the tile types split by bit alias share.
        let mut parsed: FastMap<String, usize> = FastMap::default();
        let mut unique: Vec<Delays> = Vec::new();
        let mut tables: Vec<Option<usize>> = Vec::with_capacity(arch.tile_types.len());
        for tile_type in &arch.tile_types {
            // A tile type split by bit alias is `<type>_W<offset>`.
            let name = tile_type.name.as_str();
            let base = name
                .rsplit_once("_W")
                .filter(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .map_or(name, |(head, _)| head);
            let mut table = None;
            for candidate in [name, base] {
                let path = format!("{}/{}/tile_type_{candidate}.json", self.root, self.family);
                if let Some(index) = parsed.get(&path) {
                    table = Some(*index);
                    break;
                }
                let Some(text) = files.read_file(&path) else {
                    continue;
                };
                let json = Json::parse(&text).map_err(|e| XrayError::Malformed {
                    path: path.clone(),
                    message: e.to_string(),
                })?;
                let mut delays = Delays::default();
                for (from, to, ps) in parse::pip_delays(&json, &path)? {
                    if let (Some(from), Some(to)) =
                        (name_ids.get(from.as_str()), name_ids.get(to.as_str()))
                    {
                        delays.insert((*from, *to), ps);
                    }
                }
                parsed.insert(path, unique.len());
                table = Some(unique.len());
                unique.push(delays);
                break;
            }
            tables.push(table);
        }
        let mut out = vec![0u32; graph.nodes.len()];
        // Each wire's class's cost, by tile type and wire name, looked up once.
        let mut classes: FastMap<(usize, u32), Option<u32>> = FastMap::default();
        // Whether a wire name is the clock network's, by its number.
        let mut clock_names: FastMap<u32, bool> = FastMap::default();
        for (index, pip) in graph.pips.iter().enumerate() {
            let index = super::arch::PipId::try_from(index).unwrap_or(u32::MAX);
            let table = arch
                .tile_index_at(pip.tile.0, pip.tile.1)
                .and_then(|t| tables.get(t).copied().flatten())
                .map(|t| &unique[t]);
            let timed = table
                .and_then(|t| t.get(&(node_name[pip.from as usize], node_name[pip.to as usize])))
                .copied();
            // The clock network's untimed pips are its segments, not its
            // stages: see the last paragraph above. Each name asked once.
            let untimed = || {
                let to = node_name[pip.to as usize];
                if graph.pip_bits(index).is_empty()
                    || *clock_names
                        .entry(to)
                        .or_insert_with(|| is_clock_wire(&graph.wire(pip.to).name))
                {
                    0
                } else {
                    UNTIMED_PIP_PS
                }
            };
            let ps = timed.unwrap_or_else(untimed);
            let ps = match model {
                DelayModel::Legacy => ps,
                DelayModel::Vivado => {
                    let (from, to) = (graph.wire(pip.from), graph.wire(pip.to));
                    let tile_type = arch.tile_index_at(pip.tile.0, pip.tile.1);
                    match tile_type {
                        // Charged at the carry's sinks instead: see
                        // `sites::cout_exit`.
                        Some(_) if sites::cout_exit(&from.name, &to.name) => 0,
                        Some(t) if !from.global && !to.global && from.tile == to.tile => {
                            let class = *classes
                                .entry((t, node_name[pip.to as usize]))
                                .or_insert_with(|| {
                                    delay::class_ps(
                                        &delay::wire_class(&arch.tile_types[t].name, &to.name),
                                        grade,
                                    )
                                });
                            class.unwrap_or_else(|| {
                                timed.map_or(0, |ps| {
                                    ps * delay::OTHER_PER_MILLE[grade.index()] / 1000
                                })
                            })
                        }
                        // A join between a wire's pieces, which was paid for
                        // where it was entered.
                        _ => 0,
                    }
                }
            };
            let node = &mut out[pip.to as usize];
            *node = (*node).max(ps);
        }
        Ok(out)
    }

    /// Loads the fabric.
    ///
    /// # Errors
    ///
    /// [`XrayError::Missing`] for an absent file, [`XrayError::Malformed`]
    /// for one that does not hold what it should, and
    /// [`XrayError::TooLarge`] when the region asked for needs more pips
    /// than [`XrayOptions::max_pips`] allows.
    pub fn load(
        &self,
        files: &dyn FileProvider,
        options: &XrayOptions,
    ) -> Result<XrayFabric, XrayError> {
        if !io_standards().contains(&options.io_standard.as_str()) {
            return Err(XrayError::NoSuchIoStandard {
                wanted: options.io_standard.clone(),
                known: io_standards().into_iter().map(str::to_owned).collect(),
            });
        }
        let part = self.part(files)?;
        let shared_tiles = self.tiles_shared(files)?;
        let tiles: &[XrayTile] = &shared_tiles;
        let mut stats = XrayStats {
            tiles: tiles.len(),
            frames: part.layout.frames(),
            nodes_die: self.node_count(files),
            ..XrayStats::default()
        };

        // The frame map is the whole part, always: the bitstream is a
        // whole-part bitstream whatever the region.
        let mut frames = FrameMap::new();
        let mut width = 0u32;
        let mut height = 0u32;
        let mut types: BTreeSet<&str> = BTreeSet::new();
        for tile in tiles {
            width = width.max(tile.grid_x + 1);
            height = height.max(tile.grid_y + 1);
            types.insert(&tile.tile_type);
            for (_, bits) in &tile.bits {
                frames.insert((tile.grid_x, tile.grid_y), *bits);
            }
        }
        stats.tile_types = types.len();
        stats.mapped_tiles = frames.len();

        // Every tile type's features, read once, whether or not the
        // region uses it: the die-wide count is the measurement. Keyed
        // by `XrayTile::feature_type`, which splits an aliased type into
        // one per alias offset; `representative` holds one tile of each
        // so the alias can be applied.
        let block_ram_rows = block_ram_rows(tiles);
        let mut representative: BTreeMap<String, &XrayTile> = BTreeMap::new();
        for tile in tiles {
            representative.entry(tile.feature_type()).or_insert(tile);
        }
        let mut features: HashMap<String, FeatureSet> = HashMap::new();
        for (key, tile) in &representative {
            let row = block_ram_rows.get(tile.tile_type.as_str()).copied();
            // What only a regional clock buffer uses, for a design that has
            // one: see `XrayOptions::regional_clocks`. Not read at all
            // otherwise, rather than taken out after: a set made again is not
            // in the order the file has, and the order is the graph's.
            let extras = Extras {
                regional_clocks: options.regional_clocks,
                config_sites: options.config_sites,
                delays: options.io_delays,
            };
            if let Some(set) = self.features_with(files, tile, row, extras)? {
                features.insert(key.clone(), set);
            }
        }

        // And every tile type's pseudo-pips, which are what say how a
        // site pin reaches the interconnect. They carry no bits, so
        // reading them all costs almost nothing.
        let mut fixed: HashMap<String, Vec<parse::Ppip>> = HashMap::new();
        for name in &types {
            let path = format!(
                "{}/{}/ppips_{}.db",
                self.root,
                self.family,
                name.to_lowercase()
            );
            let Some(text) = files.read_file(&path) else {
                continue;
            };
            fixed.insert((*name).to_owned(), parse::ppips(&text, &path)?);
        }
        for tile in tiles {
            if let Some(set) = features.get(&tile.feature_type()) {
                stats.features_die += u64::try_from(set.features().len()).unwrap_or(0);
                stats.pip_features_die += u64::try_from(set.pip_count()).unwrap_or(0);
            }
        }

        let region = options.region.unwrap_or(GridRegion::new(
            0,
            0,
            width.saturating_sub(1),
            height.saturating_sub(1),
        ));

        let conn = self.tileconn(files)?;

        // Count before allocating, so a region that will not fit is
        // refused with numbers instead of a dead machine. The count is
        // of graph *edges*, which is what costs memory: the pips that
        // have bits, the fixed connections `ppips` adds, and two per
        // wire pair of every join whose other end is a tile type the
        // region also holds. That is exactly what `build_arch` declares;
        // the graph then drops the ones that fall off the grid, so this
        // is a tight upper bound rather than a loose one.
        let in_region_types: HashSet<&str> = tiles
            .iter()
            .filter(|t| region.contains(t.grid_x, t.grid_y))
            .map(|t| t.tile_type.as_str())
            .collect();
        let mut join_edges: HashMap<&str, usize> = HashMap::new();
        for c in conn.iter() {
            if in_region_types.contains(c.types.1.as_str()) {
                *join_edges.entry(c.types.0.as_str()).or_default() += c.pairs.len() * 2;
            }
        }
        let mut wanted = 0usize;
        let mut in_region = 0usize;
        for tile in tiles {
            if !region.contains(tile.grid_x, tile.grid_y) {
                continue;
            }
            in_region += 1;
            let name = tile.tile_type.as_str();
            if let Some(set) = features.get(&tile.feature_type()) {
                wanted += set.pip_count();
            }
            if let Some(ppips) = fixed.get(name) {
                wanted += ppips
                    .iter()
                    .filter(|p| p.kind == parse::PpipKind::Always)
                    .count();
            }
            wanted += join_edges.get(name).copied().unwrap_or(0);
        }
        if wanted > options.max_pips {
            return Err(XrayError::TooLarge {
                pips: wanted,
                limit: options.max_pips,
                tiles: in_region,
            });
        }

        let mut arch = self.build_arch(
            tiles,
            &features,
            &fixed,
            &conn,
            region,
            &part,
            options.shift_registers,
            options.regional_clocks,
            options.lutram,
            options.config_sites,
            options.io_delays,
            options.dci_reset,
            options.route_throughs,
            &mut stats,
        );
        let (pinmap, refused) = self.pinmap(files, tiles, &features, region)?;
        arch.pinmap = pinmap;
        arch.unplaceable_pins = refused;
        stats.tiles_loaded = in_region;

        Ok(XrayFabric {
            part,
            arch,
            frames,
            clocks: ClockColumn::new(
                &features,
                tiles
                    .iter()
                    .map(|t| (t.tile_type.as_str(), t.grid_x, t.grid_y)),
            ),
            regional: options.regional_clocks,
            wire_enables: wire_enable_table(&features),
            block_ram: BlockRamTables {
                model: options.lutram,
                ..BlockRamTables::new(&features, &fixed)
            },
            io: {
                let mut io = IoTables::new(&features, &options.io_standard);
                for tile in tiles
                    .iter()
                    .filter(|t| t.tile_type.starts_with("LIOB") || t.tile_type.starts_with("RIOB"))
                {
                    if let Some(bank) = io::bank_of_name(&tile.name) {
                        io.banks.insert((tile.grid_x, tile.grid_y), bank);
                    }
                }
                io
            },
            stats,
        })
    }

    /// The interconnect arcs `decoded` selects that `routing` did not
    /// choose, and the ones it chose that `decoded` does not select, each
    /// as `tile feature`: the second half of "every bit decodes", which
    /// asks whether the bits mean the connections they were written for.
    ///
    /// An arc is a pip of the tile's type in `arch` whose name, `DST.SRC`,
    /// is also a feature its `segbits` file names: the pips the router can
    /// choose that a decoding can find. A slice's own muxes are not, since
    /// their features are named for the mux, and nor is what `NOT_ARCS`
    /// names. `also` are pips something other than the router switched on
    /// — a block RAM's zero ties (`BlockRamReport::tie_pips`), an IO logic
    /// site's `OCLKM` ([`XrayFabric::drive_output_clock_mirrors`]) — and
    /// count as chosen.
    ///
    /// # Errors
    ///
    /// When the tile grid or a `segbits` file cannot be read.
    pub fn arc_differences(
        &self,
        files: &dyn FileProvider,
        arch: &Arch,
        graph: &super::arch::RoutingGraph,
        routing: &super::Routing,
        also: &[super::arch::PipId],
        decoded: &Decoded,
    ) -> Result<(Vec<String>, Vec<String>), XrayError> {
        let shared_tiles = self.tiles_shared(files)?;
        let tiles: &[XrayTile] = &shared_tiles;
        let block_ram_rows = block_ram_rows(tiles);
        let at: HashMap<(u32, u32), &XrayTile> =
            tiles.iter().map(|t| ((t.grid_x, t.grid_y), t)).collect();
        let by_name: HashMap<&str, &XrayTile> =
            tiles.iter().map(|t| (t.name.as_str(), t)).collect();
        // Per tile type of `arch`, the names of its arcs. Asked whether it
        // holds one name, not handed out: a copy of the set per routed pip
        // was most of what writing the ChipWhisperer-Husky Plus's
        // bitstream cost, three million copies of a set of thousands of
        // strings.
        let mut arcs: HashMap<usize, HashSet<String>> = HashMap::new();
        let mut is_arc = |tile: &XrayTile, name: &str| -> Result<bool, XrayError> {
            let Some(index) = arch.tile_index_at(tile.grid_x, tile.grid_y) else {
                return Ok(false);
            };
            if let Some(known) = arcs.get(&index) {
                return Ok(known.contains(name));
            }
            let row = block_ram_rows.get(tile.tile_type.as_str()).copied();
            let set = self.features_for(files, tile, row)?.unwrap_or_default();
            let named: HashSet<&str> = set
                .features()
                .iter()
                .filter(|f| !f.ones.is_empty())
                .map(|f| f.name.as_str())
                .collect();
            let names: HashSet<String> = arch.tile_types[index]
                .pips
                .iter()
                .filter(|p| !p.bits.is_empty() && !NOT_ARCS.contains(&p.to.name.as_str()))
                .map(|p| format!("{}.{}", p.to.name, p.from.name))
                .filter(|name| named.contains(name.as_str()))
                .collect();
            let found = names.contains(name);
            arcs.insert(index, names);
            Ok(found)
        };
        let mut chosen: BTreeSet<(String, String)> = BTreeSet::new();
        for id in routing.routes().flat_map(|r| r.pips.iter()).chain(also) {
            if graph.pip_bits(*id).is_empty() {
                continue;
            }
            let pip = graph.pip(*id);
            let Some(tile) = at.get(&pip.tile) else {
                continue;
            };
            let name = format!("{}.{}", graph.wire(pip.to).name, graph.wire(pip.from).name);
            if is_arc(tile, &name)? {
                chosen.insert((tile.name.clone(), name));
            }
        }
        let mut selected: BTreeSet<(String, String)> = BTreeSet::new();
        for (tile, feature) in &decoded.features {
            let Some(xtile) = by_name.get(tile.as_str()) else {
                continue;
            };
            if is_arc(xtile, feature)? {
                selected.insert((tile.clone(), feature.clone()));
            }
        }
        // A `ZHOLD` feedback's code selects its arc as the pip's own does.
        for (tile, feature) in &decoded.features {
            if feature != cmt::ZHOLD_MMCM && feature != cmt::ZHOLD_PLL {
                continue;
            }
            if let Some(arc) = by_name
                .get(tile.as_str())
                .and_then(|t| cmt::zhold_arc(&t.tile_type))
            {
                selected.insert((tile.clone(), arc.to_owned()));
            }
        }
        let show = |(tile, feature): &(String, String)| format!("{tile} {feature}");
        Ok((
            selected.difference(&chosen).map(show).collect(),
            chosen.difference(&selected).map(show).collect(),
        ))
    }

    /// Reads a bitstream back into the database's own feature names.
    ///
    /// This is the inverse of everything else here, and it exists so
    /// that a bitstream can be *checked against another bitstream*
    /// rather than against a story about what it should contain: decode
    /// Vivado's file and decode Reticle's, and the difference is a list
    /// of feature names a human can read.
    ///
    /// A feature is reported when every bit its `segbits` line says must
    /// be one is one and every bit it says must be zero is zero. A
    /// feature with no `one` bits at all is never reported, because it
    /// would match an empty bitstream everywhere; `IN_TERM.NONE` is such
    /// a feature and its absence from the output means nothing.
    ///
    /// [`Decoded::features`] is sorted by tile name and then by feature
    /// name, so two decodings can be compared line by line, and the rest
    /// of [`Decoded`] accounts for every set bit: how many a named
    /// feature explains, how many fall in a tile whose bits nothing
    /// names, and how many fall outside every tile the grid has. That
    /// accounting is the honest part. A decoding that names forty
    /// features and leaves two thousand bits unexplained has not
    /// understood the bitstream, and saying so is the point.
    ///
    /// # Errors
    ///
    /// Those of [`XrayDatabase::tiles`] and of reading the `segbits`
    /// files.
    pub fn decode(
        &self,
        files: &dyn FileProvider,
        data: &super::xc7::FrameData,
    ) -> Result<Decoded, XrayError> {
        let shared_tiles = self.tiles_shared(files)?;
        let tiles: &[XrayTile] = &shared_tiles;

        // Where the set bits are, by frame address, so a tile only has
        // to look at frames that hold something.
        let mut set: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
        let mut ecc_bits = 0usize;
        for (position, address) in data.layout().order().iter().enumerate() {
            let Some(address) = address else { continue };
            let Some(frame) = data.frame(position) else {
                continue;
            };
            let mut here = Vec::new();
            for (word, value) in frame.iter().enumerate() {
                let mut value = *value;
                // A frame's ECC is explained by the frame, not by a feature,
                // so whether those bits are right is asked apart from this.
                if word == super::xc7::ECC_WORD {
                    let ecc = value & super::xc7::ECC_MASK;
                    ecc_bits += usize::try_from(ecc.count_ones()).unwrap_or(0);
                    value &= !super::xc7::ECC_MASK;
                }
                if value == 0 {
                    continue;
                }
                for bit in 0..32u32 {
                    if (value >> bit) & 1 == 1 {
                        here.push((u32::try_from(word).unwrap_or(0), bit));
                    }
                }
            }
            if !here.is_empty() {
                set.insert(address.to_u32(), here);
            }
        }

        let total: usize = set.values().map(Vec::len).sum();

        // Every set bit, so that one a feature explains can be struck
        // off and whatever is left can be counted rather than glossed.
        let mut unexplained: HashSet<(u32, u32, u32)> = HashSet::new();
        for (address, here) in &set {
            for (word, bit) in here {
                unexplained.insert((*address, *word, *bit));
            }
        }

        let block_ram_rows = block_ram_rows(tiles);
        let mut features: HashMap<String, FeatureSet> = HashMap::new();
        let mut out = Vec::new();
        let mut tiles_touched = 0usize;
        let mut tiles_unnamed: Vec<String> = Vec::new();
        let mut dynamic = super::xc7::DynamicBits::new();
        // A clock manager's bits, which a frame's code leaves out or not
        // by whether the design writes its registers: see
        // `xc7::ecc_leaves_out_tile`.
        let mut either = super::xc7::DynamicBits::new();
        let mut dynamic_tables: Vec<String> = Vec::new();
        for tile in tiles {
            // The tile's own bits, in the tile-local coordinates a
            // `segbits` line uses, remembering where each came from so
            // a matched feature can strike it off.
            let mut ones: HashMap<ConfigBit, (u32, u32, u32)> = HashMap::new();
            // The windows stack, as `xc7::FrameMap` stacks them.
            let mut first_row = 0u32;
            for (_, window) in &tile.bits {
                let base_row = first_row;
                first_row += window.frames;
                for row in 0..window.frames {
                    let Some(address) = window.baseaddr.checked_add(row) else {
                        continue;
                    };
                    let Some(here) = set.get(&address) else {
                        continue;
                    };
                    for (word, bit) in here {
                        if *word < window.offset || *word >= window.offset + window.words {
                            continue;
                        }
                        ones.insert(
                            ConfigBit::new(base_row + row, (*word - window.offset) * 32 + *bit),
                            (address, *word, *bit),
                        );
                    }
                }
            }
            if ones.is_empty() {
                continue;
            }
            tiles_touched += 1;

            // What `write_bitstream`'s options set in the configuration tiles,
            // which no `segbits` file names.
            for (bit, where_it_is) in &ones {
                if let Some(name) =
                    super::xc7::options::config_tile_bit_name(&tile.tile_type, bit.row, bit.col)
                {
                    out.push((tile.name.clone(), name));
                    unexplained.remove(where_it_is);
                }
            }

            let key = tile.feature_type();
            if !features.contains_key(&key) {
                let row = block_ram_rows.get(tile.tile_type.as_str()).copied();
                let set = self.features_for(files, tile, row)?.unwrap_or_default();
                features.insert(key.clone(), set);
            }
            let Some(known) = features.get(&key) else {
                continue;
            };
            if known.features().is_empty() {
                tiles_unnamed.push(format!("{} ({})", tile.name, tile.tile_type));
                continue;
            }
            for feature in known.features() {
                if feature.ones.is_empty() {
                    continue;
                }
                if feature.ones.iter().all(|b| ones.contains_key(b))
                    && feature.zeros.iter().all(|b| !ones.contains_key(b))
                {
                    out.push((tile.name.clone(), feature.name.clone()));
                    for bit in &feature.ones {
                        if let Some(where_it_is) = ones.get(bit) {
                            unexplained.remove(where_it_is);
                        }
                    }
                    if let Some(table) = feature
                        .name
                        .strip_suffix(".RAM")
                        .or_else(|| feature.name.strip_suffix(".SRL"))
                        .filter(|t| t.ends_with("LUT"))
                    {
                        dynamic_tables.push(format!("{table}.INIT["));
                    }
                }
            }
            // A clock manager's or the XADC's tile, whose frames' ECC leaves
            // its bits out: see `xc7::ecc_leaves_out_tile`. Its windows
            // overlap the tiles beside it, so it is the bits its own features
            // matched, and not every bit seen through them.
            let matched = |name: &str| {
                known.features().iter().any(|f| {
                    f.name == name
                        && !f.ones.is_empty()
                        && f.ones.iter().all(|b| ones.contains_key(b))
                        && !f.zeros.iter().any(|b| ones.contains_key(b))
                })
            };
            // An XADC's, that is, and not its registers' bits an option sets
            // with no XADC in the design (`XADCPOWERDOWN`'s `INIT_42[5:4]`),
            // which Vivado writes in the code (`options_probe`).
            let in_use = tile.tile_type != "MONITOR_BOT" || matched("XADC.IN_USE");
            if let Some(always) = super::xc7::ecc_leaves_out_tile(&tile.tile_type)
                && in_use
            {
                let into = if always { &mut dynamic } else { &mut either };
                for feature in known.features() {
                    // The XADC's registers, and not the bits outside them
                    // (`XADC.IN_USE` and its clocks', frames 25 to 27), which
                    // are in the code.
                    if feature.ones.is_empty()
                        || !feature.ones.iter().all(|b| ones.contains_key(b))
                        || feature.zeros.iter().any(|b| ones.contains_key(b))
                        || (always && !feature.name.starts_with("XADC.INIT_"))
                    {
                        continue;
                    }
                    into.extend(feature.ones.iter().filter_map(|b| ones.get(b).copied()));
                }
            }
            // A distributed RAM's or a shift register's contents, which its
            // frame's ECC leaves out: see `xc7::wanted_ecc_without`.
            for feature in known.features() {
                if !dynamic_tables
                    .iter()
                    .any(|t| feature.name.starts_with(t.as_str()))
                {
                    continue;
                }
                for bit in &feature.ones {
                    if let Some(where_it_is) = ones.get(bit) {
                        dynamic.insert(*where_it_is);
                    }
                }
            }
            dynamic_tables.clear();
        }
        out.sort();
        out.dedup();
        // Where the unexplained bits are, in the coordinates a `segbits` line
        // uses: what a feature the database does not name would be made of.
        let mut leftovers = Vec::new();
        for tile in tiles {
            let mut first_row = 0u32;
            for (_, window) in &tile.bits {
                let base_row = first_row;
                first_row += window.frames;
                for row in 0..window.frames {
                    let Some(address) = window.baseaddr.checked_add(row) else {
                        continue;
                    };
                    let Some(here) = set.get(&address) else {
                        continue;
                    };
                    for (word, bit) in here {
                        if *word >= window.offset
                            && *word < window.offset + window.words
                            && unexplained.contains(&(address, *word, *bit))
                        {
                            leftovers.push((
                                tile.name.clone(),
                                ConfigBit::new(base_row + row, (*word - window.offset) * 32 + *bit),
                            ));
                        }
                    }
                }
            }
        }
        // A multi-region buffer's bits in a row's clock management column, past
        // its tile's window: named on that tile. See `regional::BUFMR_ROW`.
        for tile in tiles
            .iter()
            .filter(|t| matches!(t.tile_type.as_str(), "HCLK_CMT" | "HCLK_CMT_L"))
        {
            let Some((_, window)) = tile.bits.first() else {
                continue;
            };
            for (frame, word, bit, name) in regional::BUFMR_ROW {
                let Some(address) = window.baseaddr.checked_add(frame) else {
                    continue;
                };
                let at = (address, u32::try_from(word).unwrap_or(u32::MAX), bit);
                if unexplained.remove(&at) {
                    out.push((tile.name.clone(), name.to_owned()));
                }
            }
        }
        out.sort();
        out.dedup();
        // And a bit no tile's window holds, which nothing above can name: by its
        // frame's address, as `FRAME_<address>` with the word and the bit for
        // the row and column. Vivado sets three such on the `BUFMR` probe that
        // a decoding counted and never said where.
        let mut in_a_window: HashSet<(u32, u32, u32)> = HashSet::new();
        for tile in tiles {
            for (_, window) in &tile.bits {
                for row in 0..window.frames {
                    let Some(address) = window.baseaddr.checked_add(row) else {
                        continue;
                    };
                    if let Some(here) = set.get(&address) {
                        for (word, bit) in here {
                            if *word >= window.offset && *word < window.offset + window.words {
                                in_a_window.insert((address, *word, *bit));
                            }
                        }
                    }
                }
            }
        }
        for at in &unexplained {
            if !in_a_window.contains(at) {
                leftovers.push((format!("FRAME_{:08X}", at.0), ConfigBit::new(at.1, at.2)));
            }
        }
        leftovers.sort_by(|a, b| (&a.0, a.1.row, a.1.col).cmp(&(&b.0, b.1.row, b.1.col)));
        Ok(Decoded {
            features: out,
            bits: total + ecc_bits,
            ecc_bits,
            ecc_faults: {
                // A frame is wrong when it is wrong both ways.
                let faults = data.ecc_faults_without(&dynamic);
                if either.is_empty() {
                    faults
                } else {
                    let mut both = dynamic.clone();
                    both.extend(either.iter().copied());
                    let other: Vec<_> = data
                        .ecc_faults_without(&both)
                        .into_iter()
                        .map(|f| f.address)
                        .collect();
                    faults
                        .into_iter()
                        .filter(|f| other.contains(&f.address))
                        .collect()
                }
            },
            unexplained: unexplained.len(),
            leftovers,
            tiles: tiles_touched,
            tiles_without_a_segbits_file: tiles_unnamed.len(),
            tiles_with_no_segbits_file: {
                tiles_unnamed.sort();
                tiles_unnamed.dedup();
                tiles_unnamed
            },
        })
    }

    /// Every feature of one tile type: `segbits_<type>.db`, and for a tile
    /// type with a `BLOCK_RAM` window also `segbits_<type>.block_ram.db`,
    /// whose frame numbers count from that window's first frame and are
    /// moved to the tile rows the frame map stacks it at
    /// (`block_ram_row`). `None` when the type has no `segbits` file.
    ///
    /// The contents features (`RAMB18_Y0.INIT_00[000]` and so on) are
    /// ordinary one-bit features with an index, so they become
    /// [`ConfigEntry::Param`](super::arch::ConfigEntry::Param) entries on
    /// the block RAM's bel exactly the way a lookup table's `INIT[63:0]`
    /// does, and a `RAMB18E1` cell's `INIT_00` reaches the frames with no
    /// code that knows what a block RAM is. Which frame bit carries which
    /// `INIT` bit is therefore the database's statement, not this
    /// crate's: prjxray's fuzzer `026-bram-data` measured it by giving
    /// Vivado random 256-bit `INIT_xx` values and solving for the bits.
    fn features_of(
        &self,
        files: &dyn FileProvider,
        tile_type: &str,
        block_ram_row: Option<u32>,
        extras: Extras,
    ) -> Result<Option<FeatureSet>, XrayError> {
        let base = format!(
            "{}/{}/segbits_{}",
            self.root,
            self.family,
            tile_type.to_lowercase()
        );
        let path = format!("{base}.db");
        let Some(text) = files.read_file(&path) else {
            // A tile type the database never fuzzed, whose features this
            // flow derived: the XADC's. See `xadc`.
            return Ok(xadc::derived_features(tile_type).map(FeatureSet::new));
        };
        let mut set = srl::correct_features(tile_type, parse::segbits(&text, &path)?);
        // A bit the database does not name, which this flow measured:
        // see `bufg::cascade_enables`.
        let mut measured = bufg::cascade_enables(tile_type);
        // Likewise a `DSP48E1`'s: see `dsp::derived_features`.
        measured.extend(dsp::derived_features(tile_type));
        // And a FIFO's width: see `fifo::derived_features`.
        measured.extend(fifo::derived_features(tile_type));
        // And those of an IO standard the database never fuzzed: see
        // `io::measured_features`.
        measured.extend(io::measured_features(tile_type));
        // And a serialiser's: see `iologic::measured_features`.
        measured.extend(iologic::measured_features(tile_type));
        // And those of the regional buffers: see `regional::derived_features`.
        if extras.regional_clocks {
            measured.extend(regional::derived_features(tile_type));
        }
        // And an input delay's: see `idelay::derived_features`.
        if extras.delays {
            measured.extend(idelay::derived_features(tile_type));
        }
        // And a `ZHOLD` feedback's code: see `cmt::zhold_features`.
        measured.extend(cmt::zhold_features(tile_type));
        // And a row's bit for a manager whose registers are written: see
        // `cmt::drp_write_features`.
        measured.extend(cmt::drp_write_features(tile_type));
        // And a clock row's input from the interconnect: see
        // `clock_rules::fabric_input_enables`.
        measured.extend(clock_rules::fabric_input_enables(tile_type));
        // And the configuration primitives': see `config::derived_features`.
        if extras.config_sites {
            measured.extend(config::derived_features(tile_type));
        }
        if !measured.is_empty() {
            let mut all = set.into_features();
            all.extend(measured);
            set = FeatureSet::new(all);
        }
        let Some(row) = block_ram_row else {
            return Ok(Some(set));
        };
        let path = format!("{base}.block_ram.db");
        let Some(text) = files.read_file(&path) else {
            return Ok(Some(set));
        };
        let contents = parse::segbits(&text, &path)?;
        let mut all = set.into_features();
        for mut feature in contents.into_features() {
            for bit in feature.ones.iter_mut().chain(feature.zeros.iter_mut()) {
                bit.row += row;
            }
            all.push(feature);
        }
        Ok(Some(FeatureSet::new(all)))
    }

    /// Every feature of the tile type `tile` belongs to, which is
    /// [`XrayTile::feature_type`] and not always the tile's own type.
    ///
    /// A tile whose own type has a `segbits` file is read from it. One
    /// that does not but carries a [`TileAlias`] is read from the
    /// aliased type's file, with every bit moved by the alias offset and
    /// every feature that then falls outside this tile's own bitmap
    /// dropped — which is what leaves exactly the half the tile has.
    /// [`TileAlias`] is the whole account, including what measured it.
    ///
    /// The tile's own file wins where there is one, so a database that
    /// grows a `segbits_liob33_sing.db` is believed over the alias
    /// without a code change.
    ///
    /// # Errors
    ///
    /// Those of [`XrayDatabase::features_of`].
    fn features_for(
        &self,
        files: &dyn FileProvider,
        tile: &XrayTile,
        block_ram_row: Option<u32>,
    ) -> Result<Option<FeatureSet>, XrayError> {
        self.features_with(files, tile, block_ram_row, Extras::ALL)
    }

    /// [`XrayDatabase::features_for`], with the regional clock buffers' features
    /// or without them (`XrayOptions::regional_clocks`), and the configuration
    /// primitives' (`XrayOptions::config_sites`).
    fn features_with(
        &self,
        files: &dyn FileProvider,
        tile: &XrayTile,
        block_ram_row: Option<u32>,
        extras: Extras,
    ) -> Result<Option<FeatureSet>, XrayError> {
        if let Some(set) = self.features_of(files, &tile.tile_type, block_ram_row, extras)? {
            return Ok(Some(set));
        }
        let Some(alias) = &tile.bits_alias else {
            return Ok(None);
        };
        let Some(set) = self.features_of(files, &alias.tile_type, block_ram_row, extras)? else {
            return Ok(None);
        };
        let shift = alias.start_offset * 32;
        let limit = shift + tile.words() * 32;
        let mut kept = Vec::new();
        for mut feature in set.into_features() {
            if feature
                .ones
                .iter()
                .chain(feature.zeros.iter())
                .any(|bit| bit.col < shift || bit.col >= limit)
            {
                continue;
            }
            for bit in feature.ones.iter_mut().chain(feature.zeros.iter_mut()) {
                bit.col -= shift;
            }
            kept.push(feature);
        }
        Ok(Some(FeatureSet::new(kept)))
    }

    /// A region that covers the tiles the given package pins sit in,
    /// with `margin` tiles of fabric around them.
    ///
    /// This is how a flow picks a region without a human choosing
    /// coordinates: the design's constrained pins say where on the die
    /// it has to be, and the logic that serves them has to be near. It
    /// is a convenience over [`XrayDatabase::tiles`], not a placement
    /// decision — the region it gives is where the loader will *look*,
    /// and a design that does not fit in it fails to place rather than
    /// spilling outside it.
    ///
    /// `None` when none of the pins names a site the grid has.
    ///
    /// # Errors
    ///
    /// Those of [`XrayDatabase::tiles`].
    pub fn region_for_pins(
        &self,
        files: &dyn FileProvider,
        pins: &[String],
        margin: u32,
    ) -> Result<Option<GridRegion>, XrayError> {
        let shared_tiles = self.tiles_shared(files)?;
        let tiles: &[XrayTile] = &shared_tiles;
        let path = format!(
            "{}/{}/{}/package_pins.csv",
            self.root, self.family, self.part_dir
        );
        let text = self.read(files, &path, "the package pin map")?;
        let wanted: HashSet<&str> = pins.iter().map(String::as_str).collect();
        let sites: HashSet<String> = parse::package_pins(&text)
            .into_iter()
            .filter(|(pin, _)| wanted.contains(pin.as_str()))
            .map(|(_, site)| site)
            .collect();

        let mut region: Option<GridRegion> = None;
        for tile in tiles {
            if !tile.sites.iter().any(|(name, _)| sites.contains(name)) {
                continue;
            }
            let here = GridRegion::around(tile.grid_x, tile.grid_y, margin);
            region = Some(match region {
                None => here,
                Some(r) => GridRegion {
                    x0: r.x0.min(here.x0),
                    y0: r.y0.min(here.y0),
                    x1: r.x1.max(here.x1),
                    y1: r.y1.max(here.y1),
                },
            });
        }
        Ok(region)
    }

    /// The same region, grown to hold the nearest tile with a site of
    /// type `site_type`.
    ///
    /// A clock is why this exists. [`XrayDatabase::region_for_pins`]
    /// puts the fabric where the design's pins are, which is right for
    /// combinational logic and wrong for anything with a global buffer:
    /// a 7-series `BUFGCTRL` sits in one column in the middle of the
    /// die, far from any pad, and a clock that cannot reach it cannot be
    /// routed. Growing the rectangle to the *nearest* such tile, rather
    /// than to all of them, is what keeps the region a band across the
    /// die instead of the whole die.
    ///
    /// `None` when the part has no site of that type at all.
    ///
    /// # Errors
    ///
    /// Those of [`XrayDatabase::tiles`].
    pub fn region_with_site_type(
        &self,
        files: &dyn FileProvider,
        region: GridRegion,
        site_type: &str,
    ) -> Result<Option<GridRegion>, XrayError> {
        let shared_tiles = self.tiles_shared(files)?;
        let tiles: &[XrayTile] = &shared_tiles;
        let mut best: Option<(u64, u32, u32)> = None;
        for tile in tiles {
            if !tile.sites.iter().any(|(_, kind)| kind == site_type) {
                continue;
            }
            let dx = u64::from(
                region
                    .x0
                    .saturating_sub(tile.grid_x)
                    .max(tile.grid_x.saturating_sub(region.x1)),
            );
            let dy = u64::from(
                region
                    .y0
                    .saturating_sub(tile.grid_y)
                    .max(tile.grid_y.saturating_sub(region.y1)),
            );
            let distance = dx + dy;
            if best.is_none_or(|(b, _, _)| distance < b) {
                best = Some((distance, tile.grid_x, tile.grid_y));
            }
        }
        Ok(best.map(|(_, x, y)| GridRegion {
            x0: region.x0.min(x),
            y0: region.y0.min(y),
            x1: region.x1.max(x),
            y1: region.y1.max(y),
        }))
    }

    /// The same region, grown to hold at least `count` sites of `site_type`, in
    /// one column if one column has them.
    ///
    /// One column because the blocks a cascade joins have to be in a line:
    /// grown by distance alone, thirty blocks came out as a few rows of every
    /// column near the pins, 84 sites and no run of thirty, and the placer said so.
    /// The tiles taken from a column are the nearest to the region, so they run
    /// without a gap.
    ///
    /// # Errors
    ///
    /// When the tile grid cannot be read.
    pub fn region_with_sites(
        &self,
        files: &dyn FileProvider,
        region: GridRegion,
        site_type: &str,
        count: usize,
    ) -> Result<Option<GridRegion>, XrayError> {
        let shared_tiles = self.tiles_shared(files)?;
        let tiles: &[XrayTile] = &shared_tiles;
        let mut columns: std::collections::BTreeMap<u32, Vec<(u64, u32, usize)>> =
            std::collections::BTreeMap::new();
        for tile in tiles {
            let here = tile.sites.iter().filter(|(_, k)| k == site_type).count();
            if here == 0 {
                continue;
            }
            let dx = u64::from(
                region
                    .x0
                    .saturating_sub(tile.grid_x)
                    .max(tile.grid_x.saturating_sub(region.x1)),
            );
            let dy = u64::from(
                region
                    .y0
                    .saturating_sub(tile.grid_y)
                    .max(tile.grid_y.saturating_sub(region.y1)),
            );
            columns
                .entry(tile.grid_x)
                .or_default()
                .push((dx + dy, tile.grid_y, here));
        }
        if columns.is_empty() {
            return Ok(None);
        }
        // Nearest column first, by its nearest tile.
        let mut order: Vec<(u64, u32)> = columns
            .iter()
            .map(|(x, tiles)| (tiles.iter().map(|t| t.0).min().unwrap_or(0), *x))
            .collect();
        order.sort_unstable();
        let mut out = region;
        let mut have = 0;
        for (_, x) in order {
            if have >= count {
                break;
            }
            let mut here = columns[&x].clone();
            here.sort_unstable();
            for (_, y, sites) in here {
                if have >= count {
                    break;
                }
                have += sites;
                out = GridRegion {
                    x0: out.x0.min(x),
                    y0: out.y0.min(y),
                    x1: out.x1.max(x),
                    y1: out.y1.max(y),
                };
            }
        }
        Ok(Some(out))
    }

    /// The same region, grown so that every clock region it overlaps has
    /// its `HCLK` row inside it.
    ///
    /// A flip-flop is clocked from the global network through its own clock
    /// region's horizontal clock row: the `HCLK` tile drives the leaves,
    /// and the leaves drive `GCLK_B` in every interconnect tile of the
    /// region. A region loaded around the design's pins can cover some rows
    /// of a clock region without its `HCLK` row, and then nothing placed in
    /// those rows can reach the network at all. That happened on
    /// `examples/basys3/iso7816_terminal.v`: the host UART's synchroniser
    /// landed at `X14Y51`, the clock region of rows 0-51 had no `HCLK` row
    /// loaded, and the router brought the clock down from the region above
    /// through `GFAN` and a chain of bounce wires — the kind of path that
    /// gave a hold violation on the part.
    ///
    /// The clock regions are read off the grid rather than assumed: each
    /// `HCLK_L`/`HCLK_R` row is one region's centre, and a region's
    /// boundary is midway between two centres — on this part rows 26, 78
    /// and 130, with the `BRKH` break rows at 52 and 104, which is where the
    /// midpoints fall.
    ///
    /// # Errors
    ///
    /// Those of [`XrayDatabase::tiles`].
    pub fn region_with_clock_rows(
        &self,
        files: &dyn FileProvider,
        region: GridRegion,
    ) -> Result<GridRegion, XrayError> {
        let shared_tiles = self.tiles_shared(files)?;
        let tiles: &[XrayTile] = &shared_tiles;
        let rows: BTreeSet<u32> = tiles
            .iter()
            .filter(|tile| matches!(tile.tile_type.as_str(), "HCLK_L" | "HCLK_R"))
            .map(|tile| tile.grid_y)
            .collect();
        let rows: Vec<u32> = rows.into_iter().collect();
        let mut out = region;
        for (index, row) in rows.iter().enumerate() {
            let top = index
                .checked_sub(1)
                .map_or(0, |before| u32::midpoint(rows[before], *row) + 1);
            let bottom = rows
                .get(index + 1)
                .map_or(u32::MAX, |after| u32::midpoint(*row, *after));
            if region.y0 <= bottom && region.y1 >= top {
                out.y0 = out.y0.min(*row);
                out.y1 = out.y1.max(*row);
            }
        }
        Ok(out)
    }

    /// The same region, grown so that every clock region it overlaps is
    /// held whole, from one boundary to the next.
    ///
    /// A clock manager — an `MMCME2_*` or a `PLLE2_*` — sits in the
    /// `CMT_TOP` tiles of one clock region, and its outputs reach the
    /// interconnect across that whole region, not only its `HCLK` centre
    /// row. A region grown just far enough to hold the manager's site can
    /// stop partway up its clock region, and then an output that leaves the
    /// site above the box has no wire to whatever reads it. That is issue
    /// #17: a `PLLE2_BASE`/`MMCME2_BASE` design built with no `--region`
    /// put its `MMCME2_ADV` at grid row 147, in the clock region spanning
    /// rows 105-156, the box ended at row 152, and the manager's `LOCKED`
    /// had no path to the pad that drove an output from it — the maze found
    /// the driver and the sink in disconnected components ("the
    /// architecture has no wire joining them"), on a placement that routes
    /// with the whole die loaded. Loading the clock region whole fixes it
    /// the way [`XrayDatabase::region_with_clock_rows`] fixes a clocked
    /// cell with no `HCLK` row; the difference is that this grows to the
    /// region's boundaries, not to its centre.
    ///
    /// The boundaries are the midpoints between `HCLK` centres, as in that
    /// method; the top region's upper edge is row 0 and the bottom
    /// region's lower edge is the die's last row.
    ///
    /// # Errors
    ///
    /// Those of [`XrayDatabase::tiles`].
    pub fn region_with_full_clock_regions(
        &self,
        files: &dyn FileProvider,
        region: GridRegion,
    ) -> Result<GridRegion, XrayError> {
        let shared_tiles = self.tiles_shared(files)?;
        let tiles: &[XrayTile] = &shared_tiles;
        let die_y = tiles
            .iter()
            .map(|tile| tile.grid_y)
            .max()
            .unwrap_or(region.y1);
        let rows: BTreeSet<u32> = tiles
            .iter()
            .filter(|tile| matches!(tile.tile_type.as_str(), "HCLK_L" | "HCLK_R"))
            .map(|tile| tile.grid_y)
            .collect();
        let rows: Vec<u32> = rows.into_iter().collect();
        let mut out = region;
        for (index, row) in rows.iter().enumerate() {
            let top = index
                .checked_sub(1)
                .map_or(0, |before| u32::midpoint(rows[before], *row) + 1);
            let bottom = rows
                .get(index + 1)
                .map_or(die_y, |after| u32::midpoint(*row, *after));
            if region.y0 <= bottom && region.y1 >= top {
                out.y0 = out.y0.min(top);
                out.y1 = out.y1.max(bottom);
            }
        }
        Ok(out)
    }

    /// The tiles of `region` whose way to the interconnect is not all inside
    /// it: a tile is given every interconnect tile (`INT_L`, `INT_R`) its
    /// wires join, directly or through an interface tile
    /// (`*INT_INTERFACE*`), by `tileconn.json`, and is cut when one of those
    /// that the die has lies outside.
    ///
    /// A region is a rectangle and the fabric is not made of rectangles: a
    /// logic column's interconnect is the column beside it, on one side, and
    /// a block RAM's or a DSP block's is five rows of an interface column and
    /// the interconnect past that. A region whose edge falls between the two
    /// loads the sites and not the wires, and a cell placed on one has no
    /// route at all. The N64 console did that (2026-12-03): the region grown
    /// for it began at column 33, a logic column whose interconnect is
    /// column 32, 1 320 lookup-table sites with no wire to anywhere, and the
    /// build placed for twenty minutes and then routed 0 of 41 760 signals.
    /// The box drawn round a design's pins could always do the same, and by
    /// luck had not.
    ///
    /// # Errors
    ///
    /// Those of [`XrayDatabase::tiles`], and of reading `tileconn.json`.
    pub fn cut_tiles(
        &self,
        files: &dyn FileProvider,
        region: GridRegion,
    ) -> Result<HashSet<(u32, u32)>, XrayError> {
        let shared_tiles = self.tiles_shared(files)?;
        let tiles: &[XrayTile] = &shared_tiles;
        let conn = self.tileconn(files)?;
        let at: HashMap<(u32, u32), &XrayTile> =
            tiles.iter().map(|t| ((t.grid_x, t.grid_y), t)).collect();
        // Each tile type's joins, both ways: where the other tile is, and
        // what it is.
        let mut joins: HashMap<&str, Vec<(i32, i32, &str)>> = HashMap::new();
        for c in conn.iter() {
            let (a, b) = (c.types.0.as_str(), c.types.1.as_str());
            joins.entry(a).or_default().push((c.delta.0, c.delta.1, b));
            joins
                .entry(b)
                .or_default()
                .push((-c.delta.0, -c.delta.1, a));
        }
        for list in joins.values_mut() {
            list.sort_unstable();
            list.dedup();
        }
        let interconnect = |kind: &str| matches!(kind, "INT_L" | "INT_R");
        let interface = |kind: &str| kind.contains("INT_INTERFACE");
        let mut cut = HashSet::new();
        for tile in tiles {
            if tile.sites.is_empty()
                || !region.contains(tile.grid_x, tile.grid_y)
                || interconnect(&tile.tile_type)
                || interface(&tile.tile_type)
            {
                continue;
            }
            let mut seen: HashSet<(u32, u32)> = HashSet::from([(tile.grid_x, tile.grid_y)]);
            let mut walk = vec![*at.get(&(tile.grid_x, tile.grid_y)).unwrap_or(&tile)];
            'tile: while let Some(from) = walk.pop() {
                for (dx, dy, kind) in joins.get(from.tile_type.as_str()).map_or(&[][..], |j| j) {
                    if !interconnect(kind) && !interface(kind) {
                        continue;
                    }
                    let (Some(x), Some(y)) = (
                        from.grid_x.checked_add_signed(*dx),
                        from.grid_y.checked_add_signed(*dy),
                    ) else {
                        continue;
                    };
                    let Some(other) = at.get(&(x, y)).filter(|t| t.tile_type == *kind) else {
                        continue;
                    };
                    if !seen.insert((x, y)) {
                        continue;
                    }
                    if !region.contains(x, y) {
                        cut.insert((tile.grid_x, tile.grid_y));
                        break 'tile;
                    }
                    if interface(kind) {
                        walk.push(other);
                    }
                }
            }
        }
        Ok(cut)
    }

    /// The whole die as a region: every position `tilegrid.json` names.
    ///
    /// # Errors
    ///
    /// Those of [`XrayDatabase::tiles`].
    pub fn whole_die(&self, files: &dyn FileProvider) -> Result<GridRegion, XrayError> {
        let tiles = self.tiles_shared(files)?;
        let x1 = tiles.iter().map(|t| t.grid_x).max().unwrap_or(0);
        let y1 = tiles.iter().map(|t| t.grid_y).max().unwrap_or(0);
        Ok(GridRegion::new(0, 0, x1, y1))
    }

    /// The same region, grown evenly on every side until it holds `wanted`
    /// sites of each kind, or to the whole die when nothing smaller does.
    ///
    /// This is what lets a design larger than its pins' neighbourhood be
    /// built without a hand-chosen `--region`. The region
    /// [`XrayDatabase::region_for_pins`] gives is where the loader *looks*,
    /// and a design that did not fit in it used to stop in placement: "the
    /// design needs 3462 `carry` site(s) and the part has 3000", of a part
    /// with 15 850.
    ///
    /// `graph` is the fabric loaded over `region`, and is how this knows what
    /// a tile holds without loading it: tiles with the same site types
    /// (`tilegrid.json`'s: two `SLICEL`s, or a `SLICEM` and a `SLICEL`)
    /// declare the same sites, so the most sites of a kind any loaded tile
    /// has is what each tile like it outside the region is counted as. That
    /// is an **estimate**, and it errs in both directions: a kind of tile the
    /// region has none of counts for nothing (so the answer is larger than
    /// it need be), and a tile at the die's edge whose sites lost their wires
    /// counts as a whole one (so the answer can be too small). The caller
    /// loads the answer and counts again, with [`short_of`], and asks again
    /// for more if it is short; the whole die ends that.
    ///
    /// Grown evenly because the pins the region was drawn around are where
    /// the design's wires have to arrive, and a rectangle around them is the
    /// shape with the least wire to them. Clamped at the die's edges, so
    /// pins on one edge grow the region inward.
    ///
    /// # Errors
    ///
    /// Those of [`XrayDatabase::tiles`].
    pub fn region_with_room(
        &self,
        files: &dyn FileProvider,
        region: GridRegion,
        graph: &super::arch::RoutingGraph,
        wanted: &[(String, usize)],
    ) -> Result<GridRegion, XrayError> {
        let die = self.whole_die(files)?;
        let kinds: Vec<&str> = wanted.iter().map(|(kind, _)| kind.as_str()).collect();
        let rings = self.site_rings(files, region, graph, &kinds)?;
        let mut have = vec![0usize; kinds.len()];
        for (grow, ring) in rings.iter().enumerate() {
            for (have, ring) in have.iter_mut().zip(ring) {
                *have += ring;
            }
            if have
                .iter()
                .zip(wanted)
                .all(|(have, (_, want))| have >= want)
            {
                let grow = u32::try_from(grow).unwrap_or(u32::MAX);
                return Ok(GridRegion {
                    x0: region.x0.saturating_sub(grow),
                    y0: region.y0.saturating_sub(grow),
                    x1: region.x1.saturating_add(grow).min(die.x1),
                    y1: region.y1.saturating_add(grow).min(die.y1),
                });
            }
        }
        Ok(die)
    }

    /// How many sites of each of `kinds` the die is reckoned to have by how
    /// far outside `region` their tile is: the first entry is the region's
    /// own, the next the ring of tiles around it, and so on to the die's
    /// furthest corner. The estimate [`XrayDatabase::region_with_room`]
    /// describes, from `graph`, the fabric loaded over `region`.
    fn site_rings(
        &self,
        files: &dyn FileProvider,
        region: GridRegion,
        graph: &super::arch::RoutingGraph,
        kinds: &[&str],
    ) -> Result<Vec<Vec<usize>>, XrayError> {
        let shared_tiles = self.tiles_shared(files)?;
        let tiles: &[XrayTile] = &shared_tiles;
        // What each loaded tile holds of each kind wanted, then the most any
        // tile of a type does.
        let mut per_tile: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for site in &graph.sites {
            if let Some(kind) = kinds.iter().position(|k| *k == site.kind) {
                per_tile
                    .entry(site.tile)
                    .or_insert_with(|| vec![0; kinds.len()])[kind] += 1;
            }
        }
        // A tile is told by the site types it holds and not by its own type's
        // name: a `CLBLL_L` and a `CLBLL_R` are each two `SLICEL`s, and a
        // region with only one of them still knows what the other holds. By
        // name, the region around four pins of bank 34 knew some of the CLB
        // types and was grown to twice the tables it was asked for.
        fn holds(tile: &XrayTile) -> Vec<&str> {
            let mut types: Vec<&str> = tile.sites.iter().map(|(_, t)| t.as_str()).collect();
            types.sort_unstable();
            types
        }
        let mut per_type: HashMap<Vec<&str>, Vec<usize>> = HashMap::new();
        for tile in tiles {
            let Some(here) = per_tile.get(&(tile.grid_x, tile.grid_y)) else {
                continue;
            };
            let most = per_type
                .entry(holds(tile))
                .or_insert_with(|| vec![0; kinds.len()]);
            for (most, here) in most.iter_mut().zip(here) {
                *most = (*most).max(*here);
            }
        }
        // Sites by how far outside the region their tile is, so that the
        // region grown by `n` holds the first `n + 1` of these summed.
        let far = |tile: &XrayTile| {
            let tiles = region
                .x0
                .saturating_sub(tile.grid_x)
                .max(tile.grid_x.saturating_sub(region.x1))
                .max(region.y0.saturating_sub(tile.grid_y))
                .max(tile.grid_y.saturating_sub(region.y1));
            usize::try_from(tiles).unwrap_or(usize::MAX)
        };
        let reach = tiles.iter().map(far).max().unwrap_or(0);
        let mut rings: Vec<Vec<usize>> = vec![vec![0; kinds.len()]; reach + 1];
        for tile in tiles {
            if tile.sites.is_empty() {
                continue;
            }
            if let Some(holds) = per_type.get(&holds(tile)) {
                for (ring, holds) in rings[far(tile)].iter_mut().zip(holds) {
                    *ring += holds;
                }
            }
        }
        Ok(rings)
    }

    /// How many sites of `kind` the whole die is reckoned to have, from the
    /// fabric loaded over `region`: the estimate of
    /// [`XrayDatabase::region_with_room`], which is exact for a kind whose
    /// every sort of tile the region has one of, and never less than what
    /// `graph` itself has. It is what a refusal for want of sites is read
    /// beside: 45 `bram36` sites in the region loaded is not the part's 135.
    ///
    /// # Errors
    ///
    /// Those of [`XrayDatabase::tiles`].
    pub fn sites_reckoned(
        &self,
        files: &dyn FileProvider,
        region: GridRegion,
        graph: &super::arch::RoutingGraph,
        kind: &str,
    ) -> Result<usize, XrayError> {
        let rings = self.site_rings(files, region, graph, &[kind])?;
        let reckoned: usize = rings.iter().map(|ring| ring[0]).sum();
        let loaded = graph.sites.iter().filter(|s| s.kind == kind).count();
        Ok(reckoned.max(loaded))
    }

    /// How many rings of tiles out from `region` the nearest tile lies whose
    /// site types no tile inside `region` has, or `None` when the region has
    /// an example of every sort of tile with sites that the die has.
    fn nearest_unknown_sort(
        &self,
        files: &dyn FileProvider,
        region: GridRegion,
    ) -> Result<Option<u32>, XrayError> {
        let shared_tiles = self.tiles_shared(files)?;
        let tiles: &[XrayTile] = &shared_tiles;
        let sort = |tile: &XrayTile| {
            let mut types: Vec<String> = tile.sites.iter().map(|(_, t)| t.clone()).collect();
            types.sort_unstable();
            types
        };
        let known: HashSet<Vec<String>> = tiles
            .iter()
            .filter(|t| !t.sites.is_empty() && region.contains(t.grid_x, t.grid_y))
            .map(sort)
            .collect();
        Ok(tiles
            .iter()
            .filter(|t| !t.sites.is_empty() && !region.contains(t.grid_x, t.grid_y))
            .filter(|t| !known.contains(&sort(t)))
            .map(|t| {
                region
                    .x0
                    .saturating_sub(t.grid_x)
                    .max(t.grid_x.saturating_sub(region.x1))
                    .max(region.y0.saturating_sub(t.grid_y))
                    .max(t.grid_y.saturating_sub(region.y1))
            })
            .min())
    }

    /// Whether the fabric loaded over `region` is too small for a design
    /// that needs `needed` sites of each kind, and if it is, the region to
    /// load instead and the first kind it was short of.
    ///
    /// `None` when the design fits with the room [`sites_wanted`] gives it,
    /// and when `region` is already the whole die, which is all there is:
    /// whether the design fits that is the placer's to say. `None` too when
    /// what it is short of is nowhere else either, as far as the loaded
    /// fabric tells: a design with two `STARTUPE2`s is short of one in the
    /// region that holds the die's only one, and loading the die to have
    /// the placer say so of the same one site would cost 5 GiB for nothing.
    /// So a kind is grown for only when a tile like one that holds it here
    /// lies outside the region. A kind the region has **none** of was not
    /// looked for further out at first, and the placer refused the design
    /// ("needs 4 `lutram` site(s) and the part has 0") whether or not the
    /// rest of the die had them; now the region is grown to the nearest sort
    /// of tile it has no example of, and asked again, until it has the kind
    /// or an example of every sort the die has. Otherwise a
    /// region strictly larger than `region`, so that asking again after each
    /// load ends at the whole die. `graph` is the fabric loaded over `region`
    /// and `needed` is the netlist's own count against it
    /// (`Netlist::kind_counts`); `again` is how many times this has already
    /// said to load more for this design.
    ///
    /// This is the whole decision the command line's flow makes, so that it
    /// can be tested without placing anything.
    ///
    /// # Errors
    ///
    /// Those of [`XrayDatabase::tiles`].
    pub fn region_to_fit(
        &self,
        files: &dyn FileProvider,
        region: GridRegion,
        graph: &super::arch::RoutingGraph,
        needed: &[(String, usize)],
        again: usize,
    ) -> Result<Option<RegionFit>, XrayError> {
        let die = self.whole_die(files)?;
        let region = GridRegion {
            x0: region.x0.min(die.x1),
            y0: region.y0.min(die.y1),
            x1: region.x1.min(die.x1),
            y1: region.y1.min(die.y1),
        };
        if region == die {
            return Ok(None);
        }
        // Whether it fits is asked of what the design wants, and never of
        // more: `again` is for the estimate below. Asked of both, a region
        // with 77 block RAMs for a design of 72 was found short of the 90
        // that a second asking made of it, and the die was loaded for it.
        let short = short_of(&sites_wanted(needed, 0), &graph.site_counts());
        if short.is_empty() {
            return Ok(None);
        }
        // Of the kinds it is short of, the ones more of which are to be had.
        let kinds: Vec<&str> = short.iter().map(|(kind, _, _)| kind.as_str()).collect();
        let rings = self.site_rings(files, region, graph, &kinds)?;
        let to_be_had: Vec<&(String, usize, usize)> = short
            .iter()
            .enumerate()
            .filter(|(index, _)| rings.iter().skip(1).any(|ring| ring[*index] > 0))
            .map(|(_, short)| short)
            .collect();
        let Some(first) = to_be_had.first() else {
            // Nothing it is short of is known to lie outside. For a kind the
            // region has some of that is an answer: there is no more. For a
            // kind it has **none** of it is not, while there is a sort of
            // tile outside that the region has no example of: what such a
            // tile holds is not known until one is loaded. So the nearest is
            // loaded, sixteen rings at the least, and the question asked
            // again of a region that knows more. When every sort of tile the
            // die has is in the region, none of them holds the kind, and the
            // placer's refusal is the right one.
            let Some(absent) = short.iter().find(|(_, _, had)| *had == 0) else {
                return Ok(None);
            };
            let Some(rings) = self.nearest_unknown_sort(files, region)? else {
                return Ok(None);
            };
            let rings = rings.max(16);
            return Ok(Some(RegionFit {
                region: GridRegion {
                    x0: region.x0.saturating_sub(rings),
                    y0: region.y0.saturating_sub(rings),
                    x1: region.x1.saturating_add(rings).min(die.x1),
                    y1: region.y1.saturating_add(rings).min(die.y1),
                },
                kind: absent.0.clone(),
                wanted: absent.1,
                had: 0,
            }));
        };
        let (kind, wanted_of_it, had) = (*first).clone();
        let wanted: Vec<(String, usize)> = to_be_had
            .iter()
            .map(|(kind, want, _)| (kind.clone(), want + want * again / 4))
            .collect();
        let mut grown = self.region_with_room(files, region, graph, &wanted)?;
        // The estimate said what is loaded is enough, and the count says it
        // is not: an estimate is not trusted to make progress on its own.
        if grown == region {
            grown = GridRegion {
                x0: region.x0.saturating_sub(8),
                y0: region.y0.saturating_sub(8),
                x1: region.x1.saturating_add(8).min(die.x1),
                y1: region.y1.saturating_add(8).min(die.y1),
            };
        }
        Ok(Some(RegionFit {
            region: grown,
            kind,
            wanted: wanted_of_it,
            had,
        }))
    }

    /// Every tile of `tilegrid.json`, in name order.
    ///
    /// # Errors
    ///
    /// [`XrayError::Missing`] and [`XrayError::Malformed`].
    pub fn tiles(&self, files: &dyn FileProvider) -> Result<Vec<XrayTile>, XrayError> {
        Ok(self.tiles_shared(files)?.as_ref().clone())
    }

    /// [`XrayDatabase::tiles`], parsed once for as long as the file reads
    /// the same: a build asks for the tile grid a dozen times, from the
    /// loader, the region searches, the decoder and the finishing passes,
    /// and parsing `tilegrid.json` again for each was a quarter of a small
    /// design's whole build (2026-11-09). The text is read every time and
    /// compared with the one parsed, so the answer is the file's as it is
    /// now, whatever provider is asked.
    fn tiles_shared(&self, files: &dyn FileProvider) -> Result<Arc<Vec<XrayTile>>, XrayError> {
        let path = format!("{}/{}/tilegrid.json", self.root, self.fabric_dir());
        let text = self.read(files, &path, "the tile grid")?;
        if let Some(tiles) = self.tile_cache.get(&text) {
            return Ok(tiles);
        }
        let json = Json::parse(&text).map_err(|e| XrayError::Malformed {
            path: path.clone(),
            message: e.to_string(),
        })?;
        let tiles = Arc::new(parse::tilegrid(&json, &path)?);
        self.tile_cache.put(text, Arc::clone(&tiles));
        Ok(tiles)
    }

    /// `tileconn.json`, as (tile type, tile type, delta, wire pairs).
    fn tileconn(&self, files: &dyn FileProvider) -> Result<Arc<Vec<parse::TileConn>>, XrayError> {
        let path = format!("{}/{}/tileconn.json", self.root, self.fabric_dir());
        let text = self.read(files, &path, "the tile-to-tile wire joins")?;
        if let Some(conn) = self.conn_cache.get(&text) {
            return Ok(conn);
        }
        let json = Json::parse(&text).map_err(|e| XrayError::Malformed {
            path: path.clone(),
            message: e.to_string(),
        })?;
        let conn = Arc::new(parse::tileconn(&json, &path)?);
        self.conn_cache.put(text, Arc::clone(&conn));
        Ok(conn)
    }

    /// The package pin to site map, in the architecture's own site
    /// names.
    ///
    /// A package pin names a site (`IOB_X0Y26`) and the architecture
    /// names a bel (`IOB_Y0`), because a bel belongs to a tile type and
    /// a site name does not; [`parse::bel_of_site`] is the translation,
    /// and without it a constrained pin resolves to nothing. Pins whose
    /// site is outside the loaded region are dropped, since there is no
    /// site for them to name.
    ///
    /// The second list is every ball the package has that this flow
    /// cannot place, each with the reason, which becomes the body of the
    /// diagnostic a design constraining such a ball gets
    /// ([`Arch::unplaceable_pins`]). A ball is unplaceable when nothing
    /// in the database describes the bits of the tile it sits in — the
    /// state the `_SING` IO tiles were in until the alias of
    /// [`TileAlias`] was read — or when the tile type has features but
    /// none of them claims this ball's site, which is what a
    /// multi-gigabit transceiver or an analogue-monitor ball looks like.
    /// Saying which is the whole point: "nothing is there" and "this
    /// flow has no table for it" are different problems and one of them
    /// is ours.
    fn pinmap(
        &self,
        files: &dyn FileProvider,
        tiles: &[XrayTile],
        features: &HashMap<String, FeatureSet>,
        region: GridRegion,
    ) -> Result<PinMap, XrayError> {
        let path = format!(
            "{}/{}/{}/package_pins.csv",
            self.root, self.family, self.part_dir
        );
        let text = self.read(files, &path, "the package pin map")?;
        let mut where_is: HashMap<&str, &XrayTile> = HashMap::new();
        for tile in tiles {
            if !region.contains(tile.grid_x, tile.grid_y) {
                continue;
            }
            for (name, _) in &tile.sites {
                where_is.insert(name.as_str(), tile);
            }
        }
        let empty = FeatureSet::default();
        let mut out = Vec::new();
        let mut refused = Vec::new();
        for (pin, site) in parse::package_pins(&text) {
            let Some(tile) = where_is.get(site.as_str()) else {
                continue;
            };
            let set = features.get(&tile.feature_type()).unwrap_or(&empty);
            if set.features().is_empty() {
                refused.push((
                    pin,
                    format!(
                        "it is site `{site}` of tile `{}`, and nothing in this database \
                         describes the bits of a `{}` — there is no `segbits_{}.db` and \
                         `tilegrid.json` gives the tile no alias onto a type that has one",
                        tile.name,
                        tile.tile_type,
                        tile.tile_type.to_lowercase()
                    ),
                ));
                continue;
            }
            let Some(bel) = parse::bel_of_site(tile, &site, set) else {
                continue;
            };
            if !set.sites().contains(&bel) {
                // `bel_of_site` falls back to the site's own name when no
                // feature prefix claims it, which places the pin on a bel
                // `bels_of` never declared. Refuse it here, where the tile
                // is still in hand to say so, instead of leaving placement
                // to report a site that does not exist.
                refused.push((
                    pin,
                    format!(
                        "it is site `{site}` of tile `{}`, a `{}`, and no feature of that \
                         tile type names that site, so this flow has no bel for it",
                        tile.name, tile.tile_type
                    ),
                ));
                continue;
            }
            out.push((pin, format!("X{}Y{}/{bel}", tile.grid_x, tile.grid_y)));
        }
        refused.sort();
        Ok((out, refused))
    }

    /// The node count the database's own `element_counts.csv` states, for
    /// the record; `None` when that file is not there.
    fn node_count(&self, files: &dyn FileProvider) -> Option<u64> {
        let path = format!("{}/{}/element_counts.csv", self.root, self.family);
        let text = files.read_file(&path)?;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("nodes,") {
                return rest.trim().parse().ok();
            }
        }
        None
    }

    fn fabric_dir(&self) -> String {
        format!("{}/{}", self.family, self.fabric)
    }

    fn read(&self, files: &dyn FileProvider, path: &str, what: &str) -> Result<String, XrayError> {
        files.read_file(path).ok_or_else(|| XrayError::Missing {
            path: path.to_owned(),
            what: what.to_owned(),
        })
    }

    /// Turns the parsed files into an [`Arch`].
    #[allow(clippy::too_many_arguments)]
    fn build_arch(
        &self,
        tiles: &[XrayTile],
        features: &HashMap<String, FeatureSet>,
        fixed: &HashMap<String, Vec<parse::Ppip>>,
        conn: &[parse::TileConn],
        region: GridRegion,
        part: &Part,
        shift_registers: bool,
        regional_clocks: bool,
        lutram: LutRamModel,
        config_sites: bool,
        io_delays: bool,
        dci_reset: bool,
        route_throughs: RouteThroughMode,
        stats: &mut XrayStats,
    ) -> Arch {
        let mut width = 0u32;
        let mut height = 0u32;
        for tile in tiles {
            width = width.max(tile.grid_x + 1);
            height = height.max(tile.grid_y + 1);
        }

        // Which tile types the region actually uses, and each one's
        // bitmap shape. `tilegrid.json` keeps `frames` and `words`
        // constant within a type and varies only `offset`, which is the
        // tile's column inside the frame and belongs to the frame map.
        // A tile on two configuration buses — a block RAM, whose
        // contents are on `BLOCK_RAM` — stacks its windows, so its
        // bitmap is their frames added up; see `xc7::FrameMap`.
        // A tile whose bits are aliased gets a tile type per alias
        // offset, so the key here is `XrayTile::feature_type` and the
        // *database's* type is carried alongside: it is what names the
        // `ppips` file, the `sites` tables and the `tileconn` joins,
        // none of which the alias touches. See [`TileAlias`].
        let mut used: BTreeMap<String, (u32, u32, &str)> = BTreeMap::new();
        for tile in tiles {
            if !region.contains(tile.grid_x, tile.grid_y) {
                continue;
            }
            let rows = tile.bits.iter().map(|(_, b)| b.frames).sum();
            let cols = tile
                .bits
                .iter()
                .map(|(_, b)| b.words * 32)
                .max()
                .unwrap_or(0);
            used.entry(tile.feature_type())
                .or_insert((rows, cols, tile.tile_type.as_str()));
        }
        // Which tile types of the region each database type stands for:
        // one of itself, or one per alias offset. A join names the far
        // end's database type, and the tile there may be any of them.
        let mut variants: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (key, (_, _, db_type)) in &used {
            variants.entry(db_type).or_default().push(key.as_str());
        }

        // Which joins each tile type owns. A `tileconn` entry names two
        // types and a delta; the pips go on the first of the two, one
        // each way, because a join is metal and metal has no direction.
        let mut joins: HashMap<&str, Vec<Join<'_>>> = HashMap::new();
        for c in conn {
            joins.entry(c.types.0.as_str()).or_default().push((
                c.types.1.as_str(),
                c.delta.0,
                c.delta.1,
                &c.pairs,
            ));
        }

        let mut arch = Arch::new(
            format!("{}-{}", self.family, self.fabric),
            "xc7",
            width,
            height,
        );
        arch.parts.push(self.device.clone());
        arch.asc_device = part.name.clone();

        let empty = FeatureSet::default();
        let no_ppips: Vec<parse::Ppip> = Vec::new();
        let mut index_of: HashMap<&str, usize> = HashMap::new();
        for (key, (rows, cols, name)) in &used {
            let key = key.as_str();
            let mut tile_type = TileType::new(key, key, *rows, *cols);
            let set = features.get(key).unwrap_or(&empty);
            let ppips = fixed.get(*name).unwrap_or(&no_ppips);

            // A fixed path through a site is declared here rather than
            // taken from `ppips`, because it is not free: see
            // `sites::pass_throughs`. Where the two describe the same
            // pair, this one wins, or the router would find a copy of
            // the hop with no bits on it and turn nothing on.
            let mut passes = sites::pass_throughs_in(name, lutram);
            if !config_sites && config::is_config_tile(name) {
                passes.clear();
            }
            if shift_registers {
                passes.extend(srl::tile_pass_throughs(name));
            }
            if io_delays {
                passes.extend(idelay::pass_throughs(name));
            }
            if dci_reset {
                passes.extend(dcireset::pass_throughs(name));
            }
            passes.extend(thru::pass_throughs(name, route_throughs));
            let overridden: HashSet<(&str, &str)> = passes
                .iter()
                .map(|p| (p.to.as_str(), p.from.as_str()))
                .collect();

            let defaults = if regional_clocks {
                regional::default_pips(name)
            } else {
                Vec::new()
            };
            let mut wires: BTreeSet<&str> = BTreeSet::new();
            for (to, from) in &defaults {
                wires.insert(to.as_str());
                wires.insert(from.as_str());
            }
            for (to, from, _) in set.pips() {
                wires.insert(to);
                wires.insert(from);
            }
            for ppip in ppips.iter().filter(|p| p.kind == parse::PpipKind::Always) {
                wires.insert(ppip.to.as_str());
                wires.insert(ppip.from.as_str());
            }
            for pass in &passes {
                wires.insert(pass.to.as_str());
                wires.insert(pass.from.as_str());
            }
            for (_, _, _, pairs) in joins.get(*name).into_iter().flatten() {
                for (mine, _) in pairs.iter() {
                    wires.insert(mine.as_str());
                }
            }
            // The other end of a join this type does not own still has
            // to exist as a wire of this type.
            for c in conn.iter().filter(|c| c.types.1 == **name) {
                for (_, theirs) in &c.pairs {
                    wires.insert(theirs.as_str());
                }
            }
            for wire in &wires {
                tile_type.wires.push(WireDecl {
                    name: (*wire).to_owned(),
                    dx: 0,
                    dy: 0,
                });
            }

            // A wire of a clock row costs bits merely to be touched: the
            // buffer sitting on it has an enable, and prjxray names it
            // with a one-component feature that is neither a pip nor a
            // bel feature. Worked out once per tile type, since it is a
            // property of the wire and not of the pip.
            // See [`sites::wire_enable_features`].
            let mut enables: HashMap<&str, Vec<ConfigBit>> = HashMap::new();
            // A horizontal clock tile's `ENABLE_BUFFER.<track>`, which is a
            // tap's and not the track's: kept off the joins below.
            let mut taps: HashMap<&str, Vec<ConfigBit>> = HashMap::new();
            for wire in &wires {
                let mut bits = Vec::new();
                for name in sites::wire_enable_features(wire) {
                    if let Some(feature) = set.feature(&name) {
                        bits.extend(feature.ones.iter().copied());
                        if name.starts_with("ENABLE_BUFFER.") {
                            taps.entry(wire)
                                .or_default()
                                .extend(feature.ones.iter().copied());
                        }
                    }
                }
                if !bits.is_empty() {
                    enables.insert(wire, bits);
                }
            }
            let enable_bits = |a: &str, b: &str| -> Vec<ConfigBit> {
                let mut bits = Vec::new();
                for wire in [a, b] {
                    if let Some(extra) = enables.get(wire) {
                        bits.extend(extra.iter().copied());
                    }
                }
                bits
            };

            for (to, from, feature) in set.pips() {
                if bram::is_cascade_input(name, from) {
                    continue;
                }
                let mut bits = feature.ones.clone();
                let mut extra = enable_bits(to, from);
                // A pad's road through the clock management tile is `ACTIVE`,
                // and `USED` only on its way into the clock backbone or the
                // managers, the `HCLK_CMT_CK_IN<n>` and `HCLK_CMT_MUX_CLK_<n>`
                // pips (the Basys 3 harness's `W5`, Vivado's own): into a
                // `BUFMRCE` it is not (see `regional`), and nor is it along the
                // `CCIO` wire's joins, below, which charged it to every `BUFMR`
                // design of `clocks/` under Vivado's routes of this flow's
                // placement (2026-11-19).
                //
                // "The managers" includes their own input muxes,
                // `HCLK_CMT_MUX_PLLE2_*` and `HCLK_CMT_MUX_MMCM_*`, where a pad
                // reaches a `CLKIN1` with no `BUFG` between. Left out, a PLL fed
                // straight from `W5` lost `HCLK_CMT_CCIO0_USED` and, on a Basys
                // 3, never clocked anything (`examples/basys3/iso_display`,
                // `docs/card-bench.md`, 2026-12-11); with the bit it does.
                let backbone = to.starts_with("HCLK_CMT_MUX_CLK")
                    || to.starts_with("HCLK_CMT_CK_IN")
                    || to.starts_with("HCLK_CMT_MUX_PLLE2_")
                    || to.starts_with("HCLK_CMT_MUX_MMCM_");
                if (to.starts_with("HCLK_CMT_BUFMR_INP")
                    || (from.starts_with("HCLK_CMT_CCIO") && !backbone))
                    && let Some(used) = set.feature(&format!("{from}_USED"))
                {
                    extra.retain(|bit| !used.ones.contains(bit));
                }
                if !extra.is_empty() {
                    stats.coverage.wire_enables += 1;
                    bits.extend(extra);
                }
                bits.extend(regional::leaf_enable_bits(set, to, from));
                tile_type.pips.push(PipDecl {
                    from: WireRef::local(from),
                    to: WireRef::local(to),
                    bits,
                });
            }
            // The fixed wiring inside a tile: a site pin reaching its
            // interconnect wires. Only `always` is metal; see
            // [`parse::PpipKind`] for why the other two are not.
            for ppip in ppips.iter().filter(|p| p.kind == parse::PpipKind::Always) {
                if overridden.contains(&(ppip.to.as_str(), ppip.from.as_str()))
                    || is_regional_buffer(&ppip.to, &ppip.from)
                {
                    continue;
                }
                let mut bits = enable_bits(&ppip.to, &ppip.from);
                if !bits.is_empty() {
                    stats.coverage.wire_enables += 1;
                }
                bits.extend(regional::leaf_enable_bits(set, &ppip.to, &ppip.from));
                tile_type.pips.push(PipDecl {
                    from: WireRef::local(ppip.from.clone()),
                    to: WireRef::local(ppip.to.clone()),
                    bits,
                });
                stats.fixed += 1;
            }
            // An input of a `DSP48E1` with a mux of its own reaches the
            // interconnect with no bit set. See `dsp::LOCAL_MUX`.
            for (to, from) in dsp::local_mux_pips(name) {
                tile_type.pips.push(PipDecl {
                    from: WireRef::local(from),
                    to: WireRef::local(to),
                    bits: Vec::new(),
                });
            }
            for (to, from) in &defaults {
                tile_type.pips.push(PipDecl {
                    from: WireRef::local(from.clone()),
                    to: WireRef::local(to.clone()),
                    bits: Vec::new(),
                });
            }
            for pass in &passes {
                let mut bits = Vec::new();
                let mut missing = false;
                for feature in &pass.features {
                    match set.feature(feature) {
                        Some(f) => bits.extend(f.ones.iter().copied()),
                        None => missing = true,
                    }
                }
                if missing {
                    // Better no path than a path that turns on half a
                    // site: the design fails to route and says so.
                    stats.coverage.pass_throughs_unresolved += 1;
                    continue;
                }
                let extra = enable_bits(&pass.to, &pass.from);
                if !extra.is_empty() {
                    stats.coverage.wire_enables += 1;
                    bits.extend(extra);
                }
                tile_type.pips.push(PipDecl {
                    from: WireRef::local(pass.from.clone()),
                    to: WireRef::local(pass.to.clone()),
                    bits,
                });
                stats.coverage.pass_throughs += 1;
            }
            for (other, dx, dy, pairs) in joins.get(*name).into_iter().flatten() {
                // `tileconn.json` names the far end's *database* type,
                // and an aliased type stands for one tile type per alias
                // offset. The join is declared once for each, and at
                // most one of them resolves, because the tile at the
                // offset is of exactly one type: see `WireRef::at_in`.
                let Some(ends) = variants.get(other) else {
                    continue;
                };
                for (mine, theirs) in pairs.iter() {
                    for other in ends {
                        // Only `mine` is a wire of this tile type, so only
                        // its enable can be charged here; the other end's
                        // belongs to the tile at the other end and is
                        // charged by that type's own joins.
                        //
                        // But not a horizontal clock tile's `ENABLE_BUFFER`:
                        // Vivado sets that only in a tile whose leaf takes the
                        // track (`HCLK_LEAF_CLK_*` from `HCLK_CK_BUFHCLK<n>`,
                        // which charges it), and not in the tiles a track
                        // crosses on its way there. Charged on the joins, a
                        // `BUFH`'s track came out enabled in every `HCLK_L` it
                        // crossed (the `BUFH` and `BUFHCE` probes on all three
                        // parts, 2026-11-19), where a global track did not only
                        // because the router found joins without the bits.
                        let mut bits = enables.get(mine.as_str()).cloned().unwrap_or_default();
                        if let Some(tap) = taps.get(mine.as_str()) {
                            bits.retain(|b| !tap.contains(b));
                        }
                        // Nor a pad road's `USED`, which only its pip into the
                        // global network charges (above).
                        if mine.starts_with("HCLK_CMT_CCIO")
                            && let Some(used) = set.feature(&format!("{mine}_USED"))
                        {
                            bits.retain(|b| !used.ones.contains(b));
                        }
                        if !bits.is_empty() {
                            stats.coverage.wire_enables += 2;
                        }
                        // The far end names its tile *type* as well as its
                        // offset. Without that, a join lands on whatever
                        // tile sits at the offset and happens to have a wire
                        // of that name — and `tileconn.json` pairs the same
                        // name at the same offset for two different types
                        // wherever a tall tile is cut into an upper and a
                        // lower half. See `WireRef::tile_type`.
                        tile_type.pips.push(PipDecl {
                            from: WireRef::local(mine.clone()),
                            to: WireRef::at_in(theirs.clone(), *dx, *dy, *other),
                            bits: bits.clone(),
                        });
                        tile_type.pips.push(PipDecl {
                            from: WireRef::at_in(theirs.clone(), *dx, *dy, *other),
                            to: WireRef::local(mine.clone()),
                            bits,
                        });
                    }
                }
            }

            index_of.insert(key, arch.tile_types.len());
            arch.tile_types.push(tile_type);
        }

        // Bels are declared on the tile type, but `tilegrid.json` names
        // sites per tile, so the first tile of each type that has any
        // supplies the site types the type's bels are built from.
        let mut seeded: HashSet<String> = HashSet::new();
        for tile in tiles {
            if !region.contains(tile.grid_x, tile.grid_y) || tile.sites.is_empty() {
                continue;
            }
            let key = tile.feature_type();
            if !seeded.insert(key.clone()) {
                continue;
            }
            let Some(index) = index_of.get(key.as_str()) else {
                continue;
            };
            let set = features.get(&key).unwrap_or(&empty);
            // A pin may only name a wire the tile type really declares,
            // so the wire list is handed in and a pin that misses it is
            // counted rather than left to dangle.
            let declared: HashSet<&str> = arch.tile_types[*index]
                .wires
                .iter()
                .map(|w| w.name.as_str())
                .collect();
            let mut bels = parse::bels_of(
                tile,
                set,
                &declared,
                lutram,
                config_sites,
                &mut stats.coverage,
            );
            if shift_registers {
                bels.extend(srl::bels(&tile.tile_type, "SLICEM_X0", set, &declared));
            }
            if !regional_clocks {
                bels.retain(|bel| !regional::is_regional_kind(&bel.kind));
            }
            if io_delays {
                idelay::register_inputs(&mut bels);
            } else {
                bels.retain(|bel| {
                    bel.kind != idelay::CONTROLLER_KIND && bel.kind != idelay::DELAY_KIND
                });
            }
            if !dci_reset {
                bels.retain(|bel| bel.kind != dcireset::KIND);
            }
            arch.tile_types[*index].bels = bels;
        }

        for tile in tiles {
            if !region.contains(tile.grid_x, tile.grid_y) {
                continue;
            }
            if let Some(index) = index_of.get(tile.feature_type().as_str()) {
                arch.set_tile(tile.grid_x, tile.grid_y, *index);
            }
        }

        stats.tile_types_loaded = arch.tile_types.len();
        let (mut wires, mut pips, mut bels, mut joined) = (0usize, 0usize, 0usize, 0usize);
        for y in 0..arch.height {
            for x in 0..arch.width {
                let Some(index) = arch.tile_index_at(x, y) else {
                    continue;
                };
                let t = &arch.tile_types[index];
                wires += t.wires.len();
                pips += t.pips.len();
                bels += t.bels.len();
                joined += t.pips.iter().filter(|p| p.bits.is_empty()).count();
            }
        }
        stats.wires = wires;
        stats.pips = pips;
        stats.bels = bels;
        stats.joins = joined;
        arch
    }
}

/// The tile row each tile type's `BLOCK_RAM` window starts at, once the
/// windows are stacked in [`XrayTile::bits`] order; only the types that
/// have such a window are present. `tilegrid.json` gives every tile of a
/// type the same window shapes, so the first tile of a type decides.
fn block_ram_rows(tiles: &[XrayTile]) -> HashMap<&str, u32> {
    let mut out = HashMap::new();
    for tile in tiles {
        if out.contains_key(tile.tile_type.as_str()) {
            continue;
        }
        let mut row = 0u32;
        for (bus, window) in &tile.bits {
            if bus == "BLOCK_RAM" {
                out.insert(tile.tile_type.as_str(), row);
                break;
            }
            row += window.frames;
        }
    }
    out
}

/// One `tileconn` entry seen from the tile type that owns it: the type
/// at the other end, the grid delta to it, and the wire pairs.
type Join<'a> = (&'a str, i32, i32, &'a [(String, String)]);

/// What [`XrayDatabase::decode`] made of a bitstream.
///
/// The three counts after [`Decoded::features`] are what keeps the
/// decoding honest: a list of feature names on its own looks like
/// understanding, and the difference between [`Decoded::bits`] and
/// [`Decoded::unexplained`] says how much of it there really is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Decoded {
    /// Tile name and feature name, sorted, one per feature the bits
    /// satisfy.
    pub features: Vec<(String, String)>,
    /// How many bits the image sets in all.
    pub bits: usize,
    /// How many of those are frame ECC, which the rest of the frame explains
    /// and no feature does.
    pub ecc_bits: usize,
    /// The frames whose ECC is not what the frame implies. `FrameData` as the
    /// painter leaves it, before `xc7::write_bit`, has every one of a used
    /// frame's here: it has no ECC yet.
    pub ecc_faults: Vec<super::xc7::EccFault>,
    /// How many of those no named feature accounts for, ECC aside. A bit is
    /// accounted for when it is one of the `one` bits of a feature that
    /// matched.
    pub unexplained: usize,
    /// Those bits, by tile and tile-local position, sorted. One outside
    /// every tile is in [`Decoded::unexplained`] and not here.
    pub leftovers: Vec<(String, ConfigBit)>,
    /// How many tiles hold at least one set bit.
    pub tiles: usize,
    /// Of those, how many have no `segbits` file at all, so nothing
    /// their bits say could have been named.
    pub tiles_without_a_segbits_file: usize,
    /// **Which** ones, `name (type)`, sorted. The count on its own cannot
    /// be judged: "1 tile with no segbits file" could be a harmless
    /// configuration tile or the one holding the bits that matter, and
    /// bits in these tiles are left out of [`Decoded::unexplained`]
    /// rather than counted — so this list is the only thing that says
    /// whether a clean `unexplained` means what it appears to.
    pub tiles_with_no_segbits_file: Vec<String>,
}

impl Decoded {
    /// A report, one fact per line.
    pub fn to_text(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "decoded: {} bit(s) over {} tile(s) into {} feature(s); \
             {} bit(s) of frame ECC, {} frame(s) with a wrong ECC; \
             {} bit(s) unexplained, {} tile(s) with no segbits file",
            self.bits,
            self.tiles,
            self.features.len(),
            self.ecc_bits,
            self.ecc_faults.len(),
            self.unexplained,
            self.tiles_without_a_segbits_file
        );
        // Name them. A count cannot be judged; a name can be looked up.
        for which in &self.tiles_with_no_segbits_file {
            let _ = writeln!(
                out,
                "  no segbits for {which}; its bits are not counted above"
            );
        }
        out
    }

    /// Every feature this decoding found in one tile.
    pub fn at(&self, tile: &str) -> Vec<&str> {
        self.features
            .iter()
            .filter(|(t, _)| t == tile)
            .map(|(_, f)| f.as_str())
            .collect()
    }

    /// Global clocks this image **distributes** with nothing configured
    /// to drive them, one line each.
    ///
    /// # Why a decoding needs this on top of "every bit decodes"
    ///
    /// "Every bit decodes" is a statement about the bits that are
    /// *there*. This defect is a bit that is **absent**: a `GCLK<n>` can
    /// be enabled the whole length of the buffer column, made active in a
    /// clock row, muxed onto the horizontal network and taken by `BUFHCE`s
    /// to leaf tiles — and the `BUFGCTRL` at the head of it left with no
    /// `IN_USE`, no polarity bits and no input mux. A `BUFGCTRL` that is
    /// not in use does not drive, so that clock carries nothing, and every
    /// flip-flop on it never ticks. Nothing about the image is
    /// *unexplained*; what is wrong is what it does not say.
    ///
    /// It is the same shape as a constant on a pin nothing drives, in the
    /// clock network instead of the fabric, and it was found the same way:
    /// by a person with a board and two bitstreams. Two images of one
    /// design differing by twenty-six lines of logic read a smartcard's
    /// ATR cleanly and garbled it; decoded, the whole difference outside
    /// the placement churn was the clock, and the garbling one contained
    ///
    /// ```text
    /// CLK_BUFG_TOP_R_X60Y53   CLK_BUFG_CK_GCLK28.CLK_BUFG_BUFGCTRL12_O
    /// ```
    ///
    /// as the **only** feature in that tile: `GCLK28` driven from the
    /// output of a buffer with nothing configuring it and nothing routed
    /// to its input, then distributed over the die. The working image had
    /// `BUFGCTRL_X0Y12` fully configured — `IN_USE`,
    /// `IS_IGNORE1_INVERTED`, `ZINV_CE0`, `ZINV_S0` and
    /// `CLK_BUFG_BUFGCTRL12_I0.CLK_BUFG_BOT_R_CK_MUXED24` — driving
    /// `GCLK12`.
    ///
    /// # What it reads, and what it does not
    ///
    /// Everything here is the database's own feature spelling, and the
    /// numbering is **tile-local**: `CLK_BUFG_TOP_R`'s `BUFGCTRL12` is
    /// the die's `BUFGCTRL_X0Y28` and drives `GCLK28`, and the pip name
    /// pairs the two, so nothing here has to know which half of the
    /// column it is in.
    ///
    /// - a clock is **distributed** when a `GCLK<n>_ENABLE_*`, a
    ///   `..._CK_GCLK<n>_TOP`/`_BOT` rebuffer pip, a
    ///   `CLK_HROW_R_CK_GCLK<n>_ACTIVE` or a mux output selecting
    ///   `CLK_HROW_R_CK_GCLK<n>` mentions it;
    /// - it is **driven** when some `CLK_BUFG_*` tile has both
    ///   `CLK_BUFG_CK_GCLK<n>.CLK_BUFG_BUFGCTRL<m>_O` and that same
    ///   tile's `BUFGCTRL.BUFGCTRL_X0Y<m>.IN_USE`.
    ///
    /// An empty answer does **not** mean the clock network is right. This
    /// says nothing about a `BUFGCTRL` that is in use but whose input mux
    /// selects nothing, about a `BUFHCE` in use with no clock reaching it,
    /// or about a clock that is distributed correctly and simply goes to
    /// the wrong flip-flops. It catches one mistake, and it catches it
    /// from a file rather than from a story.
    #[must_use]
    pub fn clocks_without_a_driver(&self) -> Vec<String> {
        // Which `GCLK<n>` each tile drives from which tile-local buffer,
        // and which tile-local buffers that tile says are in use.
        let mut driven: BTreeSet<u32> = BTreeSet::new();
        let mut headless: BTreeMap<u32, String> = BTreeMap::new();
        let mut distributed: BTreeMap<u32, String> = BTreeMap::new();
        for (tile, feature) in &self.features {
            if let Some(rest) = feature.strip_prefix("CLK_BUFG_CK_GCLK") {
                let Some((gclk, buffer)) = rest.split_once(".CLK_BUFG_BUFGCTRL") else {
                    continue;
                };
                let Some(buffer) = buffer.strip_suffix("_O") else {
                    continue;
                };
                let (Ok(gclk), Ok(_)) = (gclk.parse::<u32>(), buffer.parse::<u32>()) else {
                    continue;
                };
                let in_use = format!("BUFGCTRL.BUFGCTRL_X0Y{buffer}.IN_USE");
                if self.features.iter().any(|(t, f)| t == tile && *f == in_use) {
                    driven.insert(gclk);
                } else {
                    headless.insert(
                        gclk,
                        format!(
                            "{tile} drives GCLK{gclk} from BUFGCTRL{buffer}'s output and that \
                             tile has no `{in_use}`"
                        ),
                    );
                }
                continue;
            }
            // Where a clock is distributed to, in the four spellings the
            // database uses for it.
            let mentions = feature
                .strip_prefix("GCLK")
                .and_then(|r| r.split_once('_'))
                .filter(|(_, tail)| tail.starts_with("ENABLE_"))
                .map(|(n, _)| n)
                .or_else(|| {
                    feature
                        .rsplit_once("_CK_GCLK")
                        .map(|(_, tail)| tail.split(['_', '.']).next().unwrap_or(tail))
                });
            if let Some(n) = mentions
                && let Ok(n) = n.parse::<u32>()
            {
                distributed.entry(n).or_insert_with(|| tile.clone());
            }
        }
        let mut out = Vec::new();
        for (gclk, tile) in &distributed {
            if driven.contains(gclk) {
                continue;
            }
            match headless.get(gclk) {
                Some(why) => out.push(why.clone()),
                None => out.push(format!(
                    "GCLK{gclk} is distributed (first seen at {tile}) and no `CLK_BUFG_*` tile \
                     drives it from a `BUFGCTRL` at all"
                )),
            }
        }
        // A buffer driving a clock nothing distributes is the harmless
        // way round and is not reported; one with no `IN_USE` is not.
        for (gclk, why) in &headless {
            if !distributed.contains_key(gclk) {
                out.push(why.clone());
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

/// A loaded fabric: the part, the architecture and the frame map, which
/// only mean anything together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XrayFabric {
    /// The part: its IDCODE and its frame layout.
    pub part: Part,
    /// The routing architecture, over the region that was asked for.
    pub arch: Arch,
    /// Where every tile's bits live in the frames, for the whole part.
    pub frames: FrameMap,
    /// The global clock column's rebuffer enables and the clock rows'
    /// `BUFHCLK<n>_USED`, which belong to tiles no pip of theirs is taken
    /// in, over the whole die; see [`XrayFabric::enable_global_clocks`] and
    /// [`XrayFabric::clock_rule_bits`].
    pub clocks: ClockColumn,
    /// The block RAM mode features and the interconnect's `VCC_WIRE`
    /// defaults, for [`XrayFabric::configure_block_rams`].
    pub block_ram: BlockRamTables,
    /// Every IO tile type's pad features by name, for
    /// [`XrayFabric::configure_io`].
    pub io: IoTables,
    /// What the load covered and cost.
    pub stats: XrayStats,
    /// See `wire_enable_table`.
    wire_enables: BTreeMap<(String, String), Vec<ConfigBit>>,
    /// See [`XrayOptions::regional_clocks`].
    regional: bool,
}

/// Each one-component feature of a clock tile a pass sets by name, with its bits,
/// by tile type and name: `regional::XrayFabric::configure_regional_buffers`'s.
fn wire_enable_table(
    features: &HashMap<String, FeatureSet>,
) -> BTreeMap<(String, String), Vec<ConfigBit>> {
    let mut out = BTreeMap::new();
    for tile_type in ["HCLK_CMT", "HCLK_CMT_L", "CLK_HROW_BOT_R", "CLK_HROW_TOP_R"] {
        let Some(set) = features.get(tile_type) else {
            continue;
        };
        for feature in set.features() {
            if !feature.name.contains('.')
                && (feature.name.ends_with("_USED") || feature.name.ends_with("_ACTIVE"))
            {
                out.insert(
                    (tile_type.to_owned(), feature.name.clone()),
                    feature.ones.clone(),
                );
            }
        }
    }
    out
}

impl XrayFabric {
    /// Checks that this database really is the part the flow asked for.
    ///
    /// # Errors
    ///
    /// [`super::xc7::Xc7Error::IdcodeMismatch`] when the IDCODEs differ,
    /// which is the check that stops a bitstream built from one die's
    /// database being labelled with another's.
    pub fn check_idcode(&self, wanted: u32) -> Result<(), super::xc7::Xc7Error> {
        if self.part.idcode != wanted {
            return Err(super::xc7::Xc7Error::IdcodeMismatch {
                wanted,
                found: self.part.idcode,
            });
        }
        Ok(())
    }

    /// The set bits of `bits` that are a distributed RAM's or a shift
    /// register's contents, which a frame's ECC leaves out as Vivado's does:
    /// see [`super::xc7::wanted_ecc_without`]. They are every bit a `lutram`
    /// bel's parameters can set, and every bit of a shift register's `INIT`
    /// (not its clock's inverter, which does not change), of every one placed,
    /// where it is set.
    ///
    /// **The shift registers were left out until 2026-11-06**, and every
    /// frame holding a shift register's contents had the code of the whole
    /// frame where Vivado writes the code without them: four frames of a
    /// `SRLC32E` of `INIT` `32'h8000_0001`, whose ECC Vivado writes as zero
    /// because nothing else is in them (`ecc_srl`, which this was read as "a
    /// `FRAME_ECCE2` zeroes the ECC" from). `--decode` had the rule right.
    ///
    /// **And a DRP block's registers since 2026-11-18**, by the rule
    /// [`super::xc7::ecc_leaves_out_tile`] states and `--decode` reads by: an
    /// XADC's `INIT_*` registers always, and every bit of a clock manager's
    /// tile when its `DWE` is a signal, one that is not a constant's driver.
    /// The rule was measured and the writer left on the whole frame's code,
    /// because the ChipWhisperer-Husky has an XADC and clock managers whose
    /// `DWE` is a signal, until the user decided that day that parity with
    /// Vivado comes first. Whether a part reads the code under a plain load is
    /// not measured.
    pub fn dynamic_table_bits(
        &self,
        graph: &super::arch::RoutingGraph,
        netlist: &super::place::Netlist,
        placement: &super::place::Placement,
        bits: &super::bitstream::Bitstream,
    ) -> super::xc7::DynamicBits {
        let mut out = super::xc7::DynamicBits::new();
        for (index, instance) in netlist.instances.iter().enumerate() {
            let shift = matches!(instance.kind.as_str(), "srl32" | "srl16");
            if !shift && instance.kind != "lutram" && !instance.kind.starts_with("lutram_") {
                continue;
            }
            let Some(site) = placement.site_of(index) else {
                continue;
            };
            let site = &graph.sites[site];
            let Some(bel) = self.arch.tile_types[site.tile_type].bel(&site.bel) else {
                continue;
            };
            for entry in &bel.config {
                let super::arch::ConfigEntry::Param { at, name, .. } = entry else {
                    continue;
                };
                if shift && name != "INIT" {
                    continue;
                }
                if bits.get(site.tile, *at) != Some(true) {
                    continue;
                }
                if let Some((address, word, bit)) = self.frames.locate(site.tile, *at) {
                    let word = u32::try_from(word).unwrap_or(u32::MAX);
                    out.insert((address.to_u32(), word, bit));
                }
            }
        }
        for (index, instance) in netlist.instances.iter().enumerate() {
            let manager = matches!(instance.kind.as_str(), "mmcm" | "pll");
            if !manager && instance.kind != "sysmon" {
                continue;
            }
            if manager && !writes_its_registers(netlist, instance) {
                continue;
            }
            let Some(site) = placement.site_of(index) else {
                continue;
            };
            let tile = graph.sites[site].tile;
            let positions: Vec<ConfigBit> = if manager {
                bits.format
                    .tiles
                    .iter()
                    .find(|t| t.tile == tile)
                    .map(|t| {
                        (0..t.rows)
                            .flat_map(|row| (0..t.cols).map(move |col| ConfigBit::new(row, col)))
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                (0x40..=0x5F_u32)
                    .flat_map(|r| (0..16).map(move |b| xadc::xadc_init_bit(r, b)))
                    .collect()
            };
            for at in positions {
                if bits.get(tile, at) != Some(true) {
                    continue;
                }
                if let Some((address, word, bit)) = self.frames.locate(tile, at) {
                    let word = u32::try_from(word).unwrap_or(u32::MAX);
                    out.insert((address.to_u32(), word, bit));
                }
            }
        }
        out
    }

    /// A [`super::route::RouteOptions::node_base`] vector that makes the
    /// global clock network cheap, so a clock goes on it — the 7-series
    /// counterpart of `TrellisFabric::clock_node_costs`, for the same
    /// reason.
    ///
    /// # What happened without it
    ///
    /// An interconnect tile's `CLK0`/`CLK1` take twelve `GCLK_B` wires
    /// **and** `FAN_BOUNCE`, `ER1END`, `WR1END` and `SR1END`
    /// (`segbits_int_l.db`). A router with no preference reaches a clock pin
    /// whichever way is cheapest, and once part of the clock's tree is
    /// built, a neighbouring tile's ordinary wires are cheaper than going
    /// back to the network. On `examples/basys3/ssd1306_console.v` the
    /// flip-flops of the status shift register were clocked through
    /// **80 to 103** `FAN_BOUNCE`/`BYP_BOUNCE` hops, daisy-chained from
    /// tile to tile, while a flip-flop one row away was on `GCLK_B0`. The
    /// skew between those two kinds of path was larger than a flip-flop's
    /// clock-to-out, so `shifter[127]` captured `shifter[123]`'s **new**
    /// value — a hold violation — and every character of the status line
    /// read some of its bits from the next nibble. Which bits depended on
    /// the placement. It routed, verified and decoded cleanly: only the
    /// part showed it.
    ///
    /// # Why it is not sound on its own here
    ///
    /// On an ECP5 the network is a one-way funnel and a cheap network is
    /// all it takes. **This one is not.** The clock row takes interconnect
    /// inputs (`CLK_HROW_WW2END2`, a buffer tile's `CLK_BUFG_IMUX`) and a
    /// break tile joins general routing onto the vertical tracks
    /// (`BRKH_CLK_R_CK_GCLK26 -> CLK_BUFG_CK_GCLK26`), and `GCLK_B` feeds
    /// `GFAN` and so every `IMUX`. With only this, a flip-flop's output
    /// rode 1322 pips of clock wire and took the two ground fans a block
    /// RAM's write enable needed. So it goes with
    /// [`XrayFabric::clock_network_nodes`] as a barrier: only a signal a
    /// global buffer drives may enter the network at all.
    #[must_use]
    pub fn clock_node_costs(&self, graph: &super::arch::RoutingGraph, preference: f32) -> Vec<f32> {
        // A name is asked once: a tile's wires have the same names in every
        // tile of its type, and asking each node's again was most of a
        // second of every build on the XC7A100T (`node_costs` 0.89 s of
        // `counter64`'s 2.7 s route, 0.21 s asked once).
        let mut asked: super::arch::FastMap<&str, bool> = super::arch::FastMap::default();
        graph
            .nodes
            .iter()
            .map(|wire| {
                let clock = *asked.entry(wire.name.as_str()).or_insert_with(|| {
                    self.on_clock_network(&wire.name) || is_clock_input_wire(&wire.name)
                });
                if clock { preference } else { 1.0 }
            })
            .collect()
    }

    /// [`XrayFabric::clock_node_costs`], and nothing for a node only
    /// bit-less pips enter.
    ///
    /// The loader gives every wire span zero and joins a wire's pieces in
    /// neighbouring tiles with a bit-less pip each way (the module docs'
    /// first mismatch), so a hex line is seven nodes and a long line
    /// nineteen. At one apiece a tile cost the router more than a node: a
    /// ChipWhisperer-Husky path of 118 tiles cost 145. A node only
    /// bit-less pips enter is never a choice — it is the rest of a wire
    /// already taken, or a site pin a fixed connection feeds — so it costs
    /// nothing, and a wire costs one, where its driver's pip reaches it.
    /// The UltraScale+ flow found the same and does the same
    /// (`Board::node_bases`).
    ///
    /// **Except on the roads into a global buffer** (`is_clock_input_wire`),
    /// which keep the preference. The router's distance estimate is scaled
    /// by the cost of the node it stands on, and a node costing nothing is
    /// estimated at a full wire per tile (`route::heuristic_base`), so a
    /// road of free nodes looked as dear from its start as general routing
    /// did. Its first step lost by the three tiles general routing could
    /// gain from the pad and was never taken: on the ChipWhisperer-Husky
    /// Plus the bus clock went from its clock-capable pad to its buffer
    /// over 164 pips of general routing, 4.4 to 7.7 ns depending on the
    /// placement, where the dedicated road is about 1.
    #[must_use]
    pub fn node_costs(&self, graph: &super::arch::RoutingGraph, preference: f32) -> Vec<f32> {
        let mut out = self.clock_node_costs(graph, preference);
        let mut roads: super::arch::FastMap<&str, bool> = super::arch::FastMap::default();
        for (node, cost) in out.iter_mut().enumerate() {
            let into = graph.incoming(super::arch::NodeId::try_from(node).unwrap_or(u32::MAX));
            let name = graph.nodes[node].name.as_str();
            if !into.is_empty()
                && into.iter().all(|pip| graph.pip_bits(*pip).is_empty())
                && !*roads
                    .entry(name)
                    .or_insert_with(|| is_clock_input_wire(name))
            {
                *cost = 0.0;
            }
        }
        out
    }

    /// The clock region of each tile, for
    /// [`PlaceOptions::clock_regions`](super::place::PlaceOptions), indexed
    /// `y * width + x`: a region is the rows nearer one `HCLK_L`/`HCLK_R`
    /// row than any other (`region_with_clock_rows` reads the same rows),
    /// either side of the `CLK_HROW` column, whose own tiles are in none.
    /// Empty when the loaded grid has no clock rows or no spine.
    #[must_use]
    pub fn clock_regions(&self) -> Vec<u16> {
        let (width, height) = (self.arch.width, self.arch.height);
        let type_at = |x: u32, y: u32| {
            self.arch.tiles[(y * width + x) as usize].map(|t| self.arch.tile_types[t].name.as_str())
        };
        let mut rows: Vec<u32> = Vec::new();
        let mut spine = None;
        for y in 0..height {
            for x in 0..width {
                match type_at(x, y) {
                    Some("HCLK_L" | "HCLK_R") if !rows.contains(&y) => rows.push(y),
                    Some(name) if name.starts_with("CLK_HROW") => spine = Some(x),
                    _ => {}
                }
            }
        }
        let Some(spine) = spine.filter(|_| !rows.is_empty()) else {
            return Vec::new();
        };
        rows.sort_unstable();
        let mut out = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            let band = rows
                .iter()
                .enumerate()
                .min_by_key(|(_, row)| row.abs_diff(y))
                .map_or(0, |(index, _)| index);
            for x in 0..width {
                out.push(match x.cmp(&spine) {
                    std::cmp::Ordering::Equal => super::place::NO_CLOCK_REGION,
                    side => u16::try_from(band * 2 + usize::from(side.is_gt()))
                        .unwrap_or(super::place::NO_CLOCK_REGION),
                });
            }
        }
        out
    }

    /// The roads into a global buffer, by node id, for
    /// [`PlaceOptions::clock_roads`](super::place::PlaceOptions): every
    /// wire [`XrayFabric::clock_node_costs`] makes cheap for them
    /// (`is_clock_input_wire`), and the input logic's output a pad's
    /// signal leaves its tile on (`IOI_ILOGIC0_O`), which is where the road
    /// begins and which general routing is entered from too.
    #[must_use]
    pub fn clock_roads(&self, graph: &super::arch::RoutingGraph) -> Vec<bool> {
        // Each name once, as `clock_network_nodes` does: a die repeats its
        // wire names in every tile, and a dozen substring searches a node
        // was a second of every build.
        let mut asked: FastMap<&str, bool> = FastMap::default();
        graph
            .nodes
            .iter()
            .map(|wire| {
                *asked.entry(wire.name.as_str()).or_insert_with(|| {
                    is_clock_input_wire(&wire.name)
                        || (wire.name.contains("ILOGIC") && wire.name.ends_with("_O"))
                        || (self.regional && is_regional_road(&wire.name))
                })
            })
            .collect()
    }

    /// The nodes in front of every clock pin [`XrayFabric::clock_network_use`]
    /// judges, for
    /// [`RouteOptions::network_entry`](super::route::RouteOptions): walking
    /// back from a flip-flop's `clk`, a distributed RAM's `wclk` or a block
    /// RAM's port clocks through bit-less pips, each node some programmable
    /// pip also enters — `CLK_L0` in front of `CLBLL_CLK0` — which is where
    /// the network check looks.
    #[must_use]
    pub fn clock_pin_entries(&self, graph: &super::arch::RoutingGraph) -> Vec<bool> {
        let mut out = vec![false; graph.nodes.len()];
        for site in &graph.sites {
            let roles = clock_pin_roles(&site.kind);
            for role in roles {
                let mut work: Vec<super::arch::NodeId> = site.pin_nodes(role).collect();
                let mut seen = 0;
                while let Some(node) = work.pop() {
                    seen += 1;
                    if seen > 16 {
                        break;
                    }
                    for pip in graph.incoming(node) {
                        if graph.pip_bits(*pip).is_empty() {
                            work.push(graph.pip(*pip).from);
                        } else {
                            out[node as usize] = true;
                        }
                    }
                }
            }
        }
        out
    }

    /// The global clock network's nodes, for
    /// [`super::route::RouteOptions::network`]: what a signal no global
    /// buffer drives may not enter. See [`XrayFabric::clock_node_costs`].
    #[must_use]
    pub fn clock_network_nodes(&self, graph: &super::arch::RoutingGraph) -> Vec<bool> {
        // Each name once, as `clock_node_costs` does.
        let mut asked: super::arch::FastMap<&str, bool> = super::arch::FastMap::default();
        graph
            .nodes
            .iter()
            .map(|wire| {
                *asked
                    .entry(wire.name.as_str())
                    .or_insert_with(|| self.on_clock_network(&wire.name))
            })
            .collect()
    }

    /// Whether each placed clock pin's clock arrived from the global
    /// network, for every clock a global buffer drives.
    ///
    /// [`XrayFabric::clock_node_costs`] is a preference and a preference
    /// can be lost, and a clock off the network fails as skew rather than
    /// as a broken bitstream — nothing else would notice — so
    /// `reticle fpga --bitstream` refuses on what this finds.
    ///
    /// A pin is on the network when **every programmable pip** on its own
    /// path back through the route comes from a clock-network wire or the
    /// source: `CLK1 <- GCLK_B0_EAST`, not `CLK1 <- FAN_BOUNCE5`, and not a
    /// path that left the network for general bounces and came back onto
    /// it through a clock row's interconnect input, which only the first
    /// pip was once asked about and which took the Husky Plus's ADC clock
    /// 16 ns to reach a flip-flop. It is asked of
    /// each pin's own path, because one slice of a tile can be on the
    /// network while its neighbour is not. A clock no global buffer drives
    /// is counted in [`XrayClockUse::unbuffered`] and not judged: there is
    /// no network for it to have been on.
    #[must_use]
    pub fn clock_network_use(
        &self,
        netlist: &super::Netlist,
        placement: &super::place::Placement,
        graph: &super::arch::RoutingGraph,
        routing: &super::Routing,
    ) -> XrayClockUse {
        let mut out = XrayClockUse::default();
        // Each clock route's pips by the node they drive, made once.
        let mut parents: std::collections::HashMap<
            usize,
            std::collections::HashMap<super::arch::NodeId, super::arch::PipId>,
        > = std::collections::HashMap::new();
        for (index, instance) in netlist.instances.iter().enumerate() {
            let roles = clock_pin_roles(&instance.kind);
            if roles.is_empty() {
                continue;
            }
            let Some(site) = placement.site_of(index) else {
                continue;
            };
            let site = &graph.sites[site];
            for role in roles {
                let Some(signal) = instance
                    .pins
                    .iter()
                    .map(|pin| &netlist.pins[*pin])
                    .find(|pin| pin.role == *role)
                    .and_then(|pin| pin.signal)
                else {
                    continue;
                };
                let (Some(pin), Some(route)) = (site.pin(role), routing.route(signal)) else {
                    continue;
                };
                if !self.on_clock_network(&graph.wire(route.source).name) {
                    out.unbuffered += 1;
                    continue;
                }
                // The whole path back to the source: the first programmable
                // pip before the pin must come off the network, and so must
                // every one before it. A path that left the network and came
                // back onto it passed when only the first was asked about.
                let mut node = pin;
                let mut on_network = false;
                let mut entered = None;
                let mut programmable = 0usize;
                let parent = parents.entry(signal).or_insert_with(|| {
                    route
                        .pips
                        .iter()
                        .map(|id| (graph.pip(*id).to, *id))
                        .collect()
                });
                for _ in 0..100_000 {
                    let Some(id) = parent.get(&node) else {
                        break;
                    };
                    let pip = graph.pip(*id);
                    if !graph.pip_bits(*id).is_empty() {
                        let from_network = pip.from == route.source
                            || self.on_clock_network(&graph.wire(pip.from).name);
                        if programmable == 0 {
                            on_network = from_network;
                            entered = Some(pip.from);
                        } else if !from_network {
                            on_network = false;
                            entered = Some(pip.from);
                        }
                        programmable += 1;
                        if !on_network {
                            break;
                        }
                    }
                    node = pip.from;
                }
                if on_network {
                    out.on_network += 1;
                } else {
                    // Which wire it came in on, and that wire's own way in,
                    // which says whether the clock left the network one hop
                    // before the pin or never reached it.
                    let from = |node: super::arch::NodeId| {
                        route
                            .pips
                            .iter()
                            .find(|id| graph.pip(**id).to == node)
                            .map(|id| graph.pip(*id).from)
                    };
                    let path = match entered {
                        Some(wire) => {
                            let before = from(wire).map_or_else(String::new, |w| {
                                format!(" from {}", graph.wire(w).full_name())
                            });
                            format!(", entered from {}{before}", graph.wire(wire).full_name())
                        }
                        None => String::new(),
                    };
                    out.off_network
                        .push(format!("{} ({role}) on {}{path}", instance.name, site.name));
                }
            }
        }
        out
    }
}

/// Whether a clock manager's `DWE` is a signal, which is what makes Vivado
/// leave its tile's bits out of their frames' ECC
/// ([`super::xc7::ecc_leaves_out_tile`]): a signal and not the lookup table of
/// zeros mapping gives a pin tied low, which Vivado sees as a ground.
pub(super) fn writes_its_registers(
    netlist: &super::place::Netlist,
    instance: &super::place::Instance,
) -> bool {
    let constant = |signal: usize| {
        netlist.signals[signal].driver.is_none_or(|d| {
            netlist.instances[netlist.pins[d].instance]
                .pins
                .iter()
                .all(|p| netlist.pins[*p].output || netlist.pins[*p].signal.is_none())
        })
    };
    instance
        .pins
        .iter()
        .map(|p| &netlist.pins[*p])
        .any(|p| p.role == "dwe" && p.signal.is_some_and(|s| !constant(s)))
}

/// Splits `xc7a35t-cpg236` into its die and its package.
fn split_device(device: &str) -> Option<(String, String)> {
    let (die, package) = device.split_once('-')?;
    if die.is_empty() || package.is_empty() {
        return None;
    }
    Some((die.to_owned(), package.to_owned()))
}

/// How the clock pins of a placed 7-series design were reached; see
/// [`XrayFabric::clock_network_use`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XrayClockUse {
    /// Clock pins whose clock came off the global network.
    pub on_network: usize,
    /// Clock pins a global buffer's clock reached through general
    /// interconnect instead, as `<instance> (<role>) on <site>`.
    pub off_network: Vec<String>,
    /// Clock pins whose clock no global buffer drives.
    pub unbuffered: usize,
}

/// The destinations of features that have a pip's `DST.SRC` shape, that
/// the loader makes pips of, and that are not connections the router
/// chooses, for [`XrayDatabase::arc_differences`]:
///
/// - `DIFF`: an IO tile's `DIFF.ZIBUF_LOW_PWR` and its siblings, which
///   describe the differential pair (`parse::is_pip_feature` has why they
///   are read as pips), and which `XrayFabric::configure_io` sets;
/// - `ENABLE_BUFFER`: a clock row's buffer enable for a track, whose bits
///   a routed pip of that track switches on with its own, so that a
///   decoding finds both;
/// - `VREF`: a bank's internal reference voltage, `VREF.V_<n>_MV`, which
///   `XrayFabric::configure_io` sets;
/// - [`regional::LEAF_ENABLE`]: a horizontal clock tile's regional-line
///   enable, charged to the pip its line leaves by;
/// - `RAMB36`: a block RAM tile's seven features of the 36 kbit block as
///   one (`RAMB36.BRAM36_READ_WIDTH_A_1`), which `bram::ramb36_features`
///   sets for a `RAMB36E1`;
/// - `IDELAY_Y0`, `IDELAY_Y1`: an input delay's features, every one of two
///   parts (`IDELAY_Y0.IN_USE`) and so read as pips, which
///   `XrayFabric::configure_io_delays` sets;
/// - `DCIRESET`: its one feature, `DCIRESET.ENABLED`, read as a pip for the
///   same reason, which the bel's own cell entry sets.
const NOT_ARCS: [&str; 14] = [
    "DIFF",
    "ENABLE_BUFFER",
    "VREF",
    regional::LEAF_ENABLE,
    "RAMB36",
    // A configuration site's feature of two components, which the pip rule
    // takes for a pip: see `config`.
    "BSCAN",
    "ICAP",
    "ICAP_X0Y0",
    "ICAP_X0Y1",
    "STARTUP",
    "DNA_PORT",
    "IDELAY_Y0",
    "IDELAY_Y1",
    "DCIRESET",
];

/// The default [`XrayFabric::clock_node_costs`] preference: the same
/// twentieth of an ordinary wire the ECP5 flow uses.
pub const CLOCK_PREFERENCE: f32 = 0.05;

/// What a timing-driven route reckons a tile of distance still to go
/// delays, in picoseconds (`route::Timing::tile_delay`): about half of
/// what a connection of the ChipWhisperer-Husky Plus took a tile on
/// 2026-10-22 (48 ps, `timing::WIRE`), which is about what a long line
/// costs a tile, so that the estimate stays under most journeys.
pub const ROUTE_TILE_DELAY_PS: u32 = 25;

/// [`ROUTE_TILE_DELAY_PS`] under the fitted model at a speed grade: the same
/// share of a tile's delay at each, 25 ps times the median a connection is
/// slower at the grade than at grade 3 on the same routes (1.398 at grade 1,
/// 1.136 at grade 2: `docs/fpga-vivado-parity.md`, "Speed grades"). The
/// router weighs a picosecond of delay against the mean of its timed nodes'
/// (`route::delay_scale`), so with every delay of a grade slower by one factor
/// and this with them, a route sees what it saw at grade 3; held at 25, a
/// grade-1 search's estimate of the rest of its way would be a third further
/// under the truth than grade 3's, and the search wider.
#[must_use]
pub fn route_tile_delay_ps(grade: SpeedGrade) -> u32 {
    [35, 28, ROUTE_TILE_DELAY_PS][grade.index()]
}

/// The most a timing-driven route charges a critical connection for
/// congestion, as a present factor (`route::Timing::present_cap`). On the
/// ChipWhisperer-Husky Plus on 2026-10-25, one placement: uncapped, the
/// latest `clk_usb` path was 17.14 ns, a single connection of 16.7 ns, in
/// 35 passes and 1,629 s; capped at 300 the same, in 1,700 s; at 30,
/// 16.63 ns with that connection off the list (its block's latest 15.0
/// ns), in 70 passes and 1,423 s. A setting tried twice, not a measured
/// optimum.
pub const CRITICAL_PRESENT_CAP: f64 = 30.0;

/// The power a timing-driven route raises each connection's criticality to
/// on this fabric (`route::Timing::exponent`). VPR's default is 8; at 8,
/// against a domain's longest path, a connection on a path two
/// nanoseconds past a 10.4 ns period weighs delay at about a third of its
/// cost and one just making the period at under a tenth, and on the
/// ChipWhisperer-Husky Plus, where hundreds of `clk_usb` paths are past
/// the period, congestion sent such connections the long way: the late
/// paths of one build (K2) held 44 connections routed more than 5 ns over
/// what their distance makes them, one of 29 tiles in 13.7 ns on a build
/// with more of them (LP1, 179). Routed again at 4 from the same two
/// placements: 1 and 0 such connections, `clk_usb`'s late endpoints 202
/// and 225 against 299 and 346, the route 520 and 830 s against 425 and
/// 662, and on the part every test ramp exact and the ADC exact to 220 MHz
/// on both, as before, and 17 and 18 of NewAE's tests against 15 and 17.
/// At 2, on the first placement, the route took 1,230 s and the ADC read
/// wrong samples at 220 MHz in two captures of three. Two placements, not
/// a measured optimum.
pub const CRITICALITY_EXPONENT: i32 = 4;

/// The criticality exponent under the fitted delay model, in place of
/// [`CRITICALITY_EXPONENT`]'s 4, which the legacy model keeps for the
/// ChipWhisperer-Husky.
///
/// At 4 a connection a tenth short of its domain's longest path weighs delay at
/// 0.66 and one a third short at 0.20, and the connections Vivado's timer then
/// found on the latest paths of `testdata/fpga/vivado/qor/` had been routed at
/// 0.12 to 0.7. On seed 1's placements, over the connections between slices on
/// paths within 0.3 ns of each clock's latest of Reticle's routes, Reticle's
/// were 539 ps at the mean and Vivado's routes of the same placements 477, and
/// 124 of the 448 ended on another input of the table than Vivado's; with this,
/// [`FITTED_DELAY_WEIGHT`] and `route::Timing::keep_criticality`, 454 against
/// 442 and 43 of 367. Over ten seeds the corpus's geometric mean under Vivado's
/// timer went from 1.231 to 1.195 of Vivado's own flow. At 1 it was 1.194, and
/// its searches visited up to four times the nodes; at 3, with a weight of 1,
/// 1.216 against 1.202 at 2. Measured on 2026-11-07; `docs/fpga-vivado-parity.md`,
/// "Routing against Vivado's routes".
pub const FITTED_CRITICALITY_EXPONENT: i32 = 2;

/// [`route::Timing::reroute_above`](crate::fpga::route::Timing) under the fitted
/// model: the criticality that 0.9 was at [`CRITICALITY_EXPONENT`], raised to
/// [`FITTED_CRITICALITY_EXPONENT`] instead (0.9 to the power a half), so that
/// the same connections are ripped up whole.
pub const FITTED_REROUTE_ABOVE: f64 = 0.949;

/// [`CLAIM_INPUTS`] under the fitted model, moved the same way: 0.3 to the
/// power a half.
pub const FITTED_CLAIM_INPUTS: f64 = 0.548;

/// What a picosecond costs against a node of congestion under the fitted model,
/// as a multiple of what the fabric's own wires make it
/// ([`route::Timing::delay_weight`](crate::fpga::route::Timing)): a node of
/// base cost one against 85 ps, where the part's timed wires make it 170 (their
/// mean base cost over their mean delay). Over ten seeds of the corpus, with
/// [`FITTED_CRITICALITY_EXPONENT`], 1.195 at 2 against 1.200 at 1.5, 1.202 at 1
/// and 1.198 at 3, the searches visiting more nodes the higher it is. Before,
/// the scale counted the ground fans' base of a million, and one unit of cost
/// was 2.7 ps on `fir8` and 170 on `crc32`.
pub const FITTED_DELAY_WEIGHT: f64 = 2.0;

/// How many rounds of refinement a route under the fitted model ends with
/// (`route::Timing::refine_rounds`): each lookup table near its domain's latest
/// path given its inputs again, the latest on the fastest pin, as Vivado's
/// router gives them.
///
/// Over ten seeds of `testdata/fpga/vivado/qor/`, with [`FITTED_REFINE_ABOVE`],
/// the geometric mean under Vivado's timer went from 1.195 of Vivado's own flow
/// to 1.165 at three rounds; at one, 1.173, and at four from 0.8, 1.167, each
/// round still finding tables to improve where the one before had moved the
/// latest path. The route stage of the seventeen designs took 60 s against 39
/// (medians of the seeds, summed), `widemux` 12.0 s against 3.0. Measured on
/// 2026-11-09; `docs/fpga-vivado-parity.md`, "A table's inputs as Vivado gives
/// them".
pub const FITTED_REFINE_ROUNDS: u32 = 3;

/// The criticality, before the exponent, from which the refinement takes a
/// lookup table or a sink (`route::Timing::refine_above`): from 0.7, 1.165;
/// from 0.8 at four rounds, 1.167, and from 0.85, 1.170, for fewer searches
/// (the route stage 50 and 46 s against 60).
pub const FITTED_REFINE_ABOVE: f64 = 0.7;

/// What the refinement's searches weigh the router's lookahead by
/// (`route::Timing::refine_lookahead`): each search's estimate of the rest of
/// its way is the larger of its flat 25 ps a tile and this times the delay the
/// table reads, in picoseconds.
///
/// One build of each design of the timing corpus and the Apple II and NES on
/// 2026-12-12, every piece of a wire reading the table at its interconnect
/// piece: the refinement's searches visited 205 M nodes at 0.8 against 326 M
/// with no table and 160 M at one, and the critical paths' geometric mean was
/// 3.202 ns against 3.197 and 3.208. Read at each piece's own name, at one,
/// they visited 201 M and the NES's latest path was 1.6 ns later
/// (`docs/fpga-xray.md`, "The refinement's searches, read off the table").
///
/// That one build per design put the critical paths 0.5 % later; over four
/// placements of each, the same binary with the weight at 0 and at 0.8, the
/// geometric mean ratio was 1.0004 with a standard error of 0.06 %, and 49
/// of 64 builds the same to the picosecond: a draw, not a cost
/// (`docs/fpga-xray.md`, "The refinement's lookahead, over four placements").
pub const FITTED_REFINE_LOOKAHEAD: f64 = 0.8;

/// The criticality, after [`CRITICALITY_EXPONENT`], from which a connection's
/// search may end on a lookup table's input another signal holds
/// ([`route::Timing::claim_inputs`](crate::fpga::route::Timing)), as it was
/// measured under the fitted delay model at that exponent; the fitted model
/// takes [`FITTED_CLAIM_INPUTS`] now, the same connections at its own exponent.
///
/// The router lets a sink end on any free input of its table, and the first
/// signal routed takes whichever it reaches first, whatever its slack; under
/// Vivado's timer `A6` costs nothing past its `IMUX` and `A1` 0.39 ns. Given
/// Reticle's placements of `qor/` with the pins free, Vivado's router took
/// 1.5 ns off `regfile_alu`'s 10.4 and 0.3 to 0.7 off five others. With a
/// claim from 0.3, `regfile_alu`'s median over five seeds went from 10.34 ns to
/// 9.16 under Vivado's timer; from 0.1, to 9.36, with `carry_counter` and
/// `widemux` worse at both. Measured on 2026-11-06, with a premium on the fast
/// inputs that was not kept, since it changed nothing measurable.
pub const CLAIM_INPUTS: f64 = 0.3;

/// The distance charge a critical search weighs its estimate by under the
/// fitted model, in place of [`ASTAR_WEIGHT`]
/// ([`route::Timing::critical_astar`](crate::fpga::route::Timing)).
///
/// At [`ASTAR_WEIGHT`]'s 2.0 the estimate is half again what the rest of a
/// critical connection's way costs, since [`ROUTE_TILE_DELAY_PS`] is already
/// near a tile's real figure, and the search takes the first way that heads
/// for the sink: on `qor/widemux.v` a connection of six tiles went east by five
/// and back, 1.75 ns. At 1.0 the median of `widemux`'s achieved period under
/// Vivado's timer went from 4.12 ns to 3.58 and of `sad`'s `adc_sampleclk` from
/// 3.94 to 3.74, and the seventeen designs' geometric mean against Vivado's own
/// flow from 1.532 to 1.496. Measured on 2026-11-06, one figure tried; three
/// seeds before and five after, as `docs/fpga-vivado-parity.md` says.
pub const CRITICAL_ASTAR_WEIGHT: f64 = 1.0;

/// Under the fitted model, `--pair-tables related` leaves alone a lookup table
/// on a chain of tables at least this many percent as long as the longest
/// ([`PairOptions::spare_deep`]).
///
/// On `qor/adders.v`, whose subtractions are ripples of fifteen tables, the
/// median achieved period over five seeds under Vivado's timer went from 7.47
/// ns to 6.45, `crc32` from 5.50 to 4.61 and `analyser_fifo`'s read clock from
/// 7.36 to 6.37; pairing none (`--pair-tables needed` on these small designs)
/// did as well within a seed's spread, and sparing from 50 % no better. The
/// ChipWhisperer-Husky Plus, which pairing was made for, builds with the legacy
/// model and pairs as before. Measured on 2026-11-06.
///
/// Since 2026-11-09 the fitted model also pairs only while the tables would
/// fill more than three quarters of the sites, so on a design with room this
/// leaves alone what pairing would not have touched anyway: two tables whose
/// flip-flops could not share their pair's slice cost `sad`'s ADC clock 0.6 ns
/// (`docs/fpga-vivado-parity.md`, "The ADC clocks, placed"). "Pairing none did as
/// well" above was read at five seeds when `sad`'s and `esad`'s ADC clocks were
/// 3.7 ns and more and something else was their latest path; measured again on
/// 2026-11-09 at ten, pairing none is faster on both and the same elsewhere.
pub const SPARE_DEEP_PERCENT: u32 = 75;

/// What [`XrayDatabase::node_delays`] charges a programmable pip prjxray
/// gives no delay for, in picoseconds: the median of those it does, over
/// every tile type of `artix7/` at 0a0adde (0.175 ns).
pub const UNTIMED_PIP_PS: u32 = 175;

/// The router's distance charge per tile on this fabric
/// ([`RouteOptions::astar_weight`](crate::fpga::route::RouteOptions)).
///
/// The router's default, 0.3, is a quarter of a node per tile, which is
/// what an iCE40's span-4 lines cost. A 7-series tile costs more: a search
/// on the ChipWhisperer-Husky from `(97, 141)` to `(8, 112)`, 118 tiles,
/// found a path of 145 nodes, 1.23 a tile, so any charge at or below one
/// still underestimates and the search floods everything cheaper than
/// the answer — 1.7 million nodes for that one connection. Measured on
/// 2026-10-17, the Husky's first 5,000 nets of a first pass took 553 s at
/// 1.0, 33 s at 1.5 and 16 s at 2.0; blink (`examples/basys3/blink.v`)
/// routed in 2.46 s at 0.3, 0.88 s at 1.0 and 0.66 s at 2.0 with 2,404,
/// 2,423 and 2,516 pips, every bit decoding at each. 2.0 is the UltraScale+
/// flow's figure too. A speed setting, which buys time with longer routes,
/// and not a measured optimum.
pub const ASTAR_WEIGHT: f64 = 2.0;

/// What the router weighs the estimate it reads off its lookahead by on this
/// fabric ([`RouteOptions::lookahead`](crate::fpga::route::RouteOptions)): the
/// least cost of the rest of the way from a wire of that name at that offset
/// to a sink, as the graph has it round a sample of the design's sinks, taken
/// where it is more than [`ASTAR_WEIGHT`]'s flat charge.
///
/// At one the table's figure is a lower bound. Over the timing corpus and the
/// Apple II and NES, one build each on 2026-12-12: the searches visited 324 M
/// nodes against 497 M with no table, the route took 139.5 s against 155.9,
/// in 449 passes against 433, and the critical paths' geometric mean was
/// 3.186 ns against 3.195. On eight of those designs a weight of 1.5 visited
/// 249 M against 176 M at one; the table alone, read in place of the flat
/// charge, visited about as many as no table at one and flooded at two and
/// four (`docs/fpga-xray.md`, "A lookahead built from the graph").
pub const LOOKAHEAD_WEIGHT: f64 = 1.0;

/// What the router's congestion charge is multiplied by each pass on this
/// fabric ([`RouteOptions::present_growth`](crate::fpga::route::RouteOptions)):
/// VPR's `pres_fac_mult`. The router's default, 1.8, reached the
/// ChipWhisperer-Husky's 83,000 overused nodes at the ninth pass and
/// 3,216 s; this at the twelfth and 2,049 s, measured 2026-10-18. blink,
/// pll_blink, bram_rom and lutram route as well either way.
pub const PRESENT_GROWTH: f64 = 1.3;

/// The most an uncritical search pays for a held node on this fabric, as a
/// present factor, until fewer than [`UNCRITICAL_CAP_UNTIL`] nodes are
/// overused ([`RouteOptions::uncritical_present_cap`](crate::fpga::route::RouteOptions)).
///
/// Measured on the ChipWhisperer-Husky Plus, 2026-11-03, seeds 1 to 6 built
/// beside the uncapped router: lifted at once below [`UNCRITICAL_CAP_UNTIL`],
/// node visits fell from 70.8 G to 50.0 G, and grown from there, with
/// [`CRITICAL_CAP_RUN`], to 38.9 G. Seeds 1 to 12 converged on the first
/// placement. `clk_usb`'s and the ADC's routed estimates on seeds 1 to 6
/// were the same as lifted at once, and those were the same or lower than
/// uncapped. The clock-glitch MMCM's, whose period is 100 ns, rose by up to
/// 3.0 ns on some seeds and fell on others. Lifted at once below 100
/// overused nodes, seed 1 ended a hundred passes with two nodes overused
/// and was placed again; never lifted, three seeds of five did. Not yet
/// checked on the board. A setting tried at 10, not a measured optimum.
pub const UNCRITICAL_PRESENT_CAP: f64 = 10.0;

/// The overuse below which [`UNCRITICAL_PRESENT_CAP`] starts to grow.
pub const UNCRITICAL_CAP_UNTIL: usize = 1000;

/// How many passes in a row a node may end overused before a critical
/// connection pays the uncapped charge for it (`route::Timing::present_cap_run`).
/// Growing the uncritical cap left seed 1 of the Husky Plus with three nodes
/// overused after a hundred passes, on two pairs of critical connections;
/// with this, seeds 1 to 6 converged. A setting tried at 20, not a measured
/// optimum, and not yet checked on the board.
pub const CRITICAL_CAP_RUN: u32 = 20;

/// How far past its period a first route's longest path may be and its
/// cells still be given other bels and routed again (`place::refine_bels`),
/// as a ratio of the path to the period: one and a half.
///
/// The second route starts from the first, but the cells that moved unpin
/// every signal they touch and the congestion comes back: the whole H.264
/// decoder's was 985 s after a first of 1 594 s, 29 passes each, and was
/// thrown away for being no faster. From three builds (2026-12-02, one seed
/// each): `h264_dpb` at 0.88 of its period was faster for it (8.83 to
/// 8.57 ns) and the SNES console at 1.12 was kept by a hair; the decoder at
/// 1.84 gained nothing. What the pass buys is tenths of a nanosecond, which
/// matters to a design near its period and cannot bring in one half as long
/// again; 1.5 is about midway between the two that gained and the one that
/// did not. **Three points are not a fit**, and nothing between 1.12 and
/// 1.84 was measured. A design with no period is not counted and is built
/// as it was.
///
/// The path is a domain's own, register to register on one clock or to and
/// from its pads. A path into the domain from a related clock
/// (`place::PlaceTiming::related`) is not what the ratio is read from: it is
/// timed against the time between two clocks' edges, which between two
/// outputs of one manager is often one or two nanoseconds, and half as long
/// again as that is a miss the three builds above say nothing about. Read
/// from those too (10 December 2026, the day they began to be timed), one
/// crossing 2.57 ns late of 2 ns stopped the pass for every domain of a
/// design on the XC7A100T whose own paths were within a tenth of their
/// periods.
pub const SECOND_ROUTE_WITHIN: f64 = 1.5;

/// When this fabric's anneal stops for lack of progress
/// ([`PlaceOptions::flat_steps`](crate::fpga::place::PlaceOptions) and
/// `flat_fraction`): when ten steps have taken less than 0.2 % off the
/// best cost and the last ended within that of it. On the Husky Plus's
/// schedule of 2026-10-30, stopping on the best cost alone ended the
/// wirelength anneal at its 38th step of 120, 0.43 % above where the
/// 120th left it, and none of the timing rounds, each of which was still
/// taking more than that off when it ended. Placement took about 715 s
/// at five seeds against about 950 s, and the bitstreams passed as many
/// of NewAE's tests on the part (a mean of 28.2 against 28.4, the router
/// unchanged; see `docs/fpga-xray.md`).
pub const PLACE_FLAT_STEPS: u32 = 10;

/// How hard this fabric's anneal works when `--place-effort` is not given
/// ([`PlaceOptions::move_effort`](crate::fpga::place::PlaceOptions)): it
/// tries this times cells^(4/3) moves at each temperature, up to a million.
///
/// Measured on 2026-11-03, two seeds each, routed estimates in ns: the
/// Apple II for the Basys 3 (1,663 lookup tables) 18.95 and 18.17 at 3,
/// 19.04 and 17.94 at 4, 18.73 and 18.40 at 10; the NES for the Basys 3
/// 18.63 at 3, 19.76 at 4, 19.56 at 10. Vivado 2026.1 placed and routed
/// the Apple II's netlist to 18.29. Its placement took about a third of
/// the time at 3 that it did at 10. The ChipWhisperer-Husky Plus is past
/// the million at any effort, so its placements are what they were. The
/// default of the other fabrics, 10, is unchanged.
pub const PLACE_EFFORT: usize = 3;

/// What refines this fabric's placements when `--place-refine` does not say
/// ([`PlaceOptions::refine`](crate::fpga::place::PlaceOptions)), every design
/// placed globally first: the anneal's schedule with its choices made in a
/// fixed order (`Refine::Sweep`), then threshold-accepting passes and a
/// descent. Nothing in it reads `--place-seed`.
///
/// Until 2026-12-12 it was the seeded anneal followed by those passes
/// (`Refine::Both`, still `--place-refine both`). Measured over the 13
/// designs of `testdata/fpga/vivado/qor`, `examples/rv32_mcu`, and the Apple
/// II and the NES for the Basys 3 (see `docs/fpga-placement.md`, "A
/// placement no seed chooses"): one walk of the sweep is a draw much as one
/// seed of the anneal is, its routed critical paths over three walks
/// averaging the anneal's over three seeds to the third decimal; two walks,
/// the earlier estimate kept ([`PLACE_WALKS`]), are 0.09 % earlier than the
/// anneal's mean and earlier on each of the three large designs (the NES
/// 22.43 ns against a mean of 22.82, the Apple II 18.45 against 18.64).
/// Since the same day's evening it makes one walk, in which a macro may
/// displace the single cells in its way ([`PLACE_WALKS`], [`PLACE_DISPLACE`]).
pub const PLACE_REFINE: crate::fpga::place::Refine = crate::fpga::place::Refine::Sweep;

/// How many walks this fabric's placement makes when `--place-walks` does not
/// say ([`PlaceOptions::walks`](crate::fpga::place::PlaceOptions)): one. Only
/// with [`PLACE_REFINE`] itself: a refinement named by `--place-refine` makes
/// one walk unless `--place-walks` says otherwise.
///
/// It was two, the one whose last timing estimate was the earlier kept, for
/// most of 2026-12-12: one walk was a draw, and choosing between two by their
/// estimates was where the gain was. With [`PLACE_DISPLACE`] one walk is
/// better than two were and the choice no longer helps: over three walks of
/// each of the sixteen designs of `docs/fpga-placement.md`, "A macro that
/// displaces", one walk routed 0.5 % earlier on average than two walks without
/// displacing, in about half the placement's time, and the better of two
/// displacing walks by their estimates was on average no better than one
/// (from 1.1 % earlier to 0.3 % later than two without, by which two: the
/// estimate kept walk 1 of walks 0 and 1 on the NES and the Apple II, and
/// walk 1 routed later on both).
pub const PLACE_WALKS: u32 = 1;

/// Whether this fabric's default refinement lets a macro displace the single
/// cells in its way in the wirelength stage
/// ([`PlaceOptions::displace`](crate::fpga::place::PlaceOptions)), when
/// `--place-displace` does not say: yes. Only with [`PLACE_REFINE`] itself, as
/// [`PLACE_WALKS`]. See those for what it was measured to be worth; the NES
/// for the Basys 3 is the one large design it routes later, 2.3 % over five
/// walks.
pub const PLACE_DISPLACE: bool = true;

/// The bend of this fabric's placement estimate
/// ([`PlaceOptions::wire_curve`](crate::fpga::place::PlaceOptions)), in
/// multiples of the delay model's line's slope a tile
/// (`place::PlaceTiming::wire`): `near` a tile up to `knee` tiles, `far` a tile
/// past it, and `wide` a tile more on a signal of more than
/// [`WIDE_FANOUT`](crate::fpga::place::WIDE_FANOUT) sinks. The base is the
/// line's.
///
/// **Fitted**, on 2026-12-12, to the routed delay of the connections the
/// route left more than 0.8 critical, in the default build of the sixteen
/// designs of `docs/fpga-placement.md` ("An estimate that bends"), 8,449
/// connections at grades 1 and 3, each grade's in its own line's terms. The
/// line is the mean connection's, and a critical connection more than a few
/// tiles long is routed on the long wires at little more than a short one's
/// delay: on the Apple II for the Basys 3 the line put a critical connection
/// of 13 to 20 tiles at 1.85 ns where it was routed in 0.89. Over the sixteen
/// designs the placement's estimate of the routed critical path was 17 % from
/// it on average by the line (11 % over), and 10 % by the curve (3 % over):
/// the Apple II's 19.85 ns against a route of 18.14 where the line said 31.05,
/// the NES's 27.18 against 23.06 where it said 32.46. The placement is the
/// line's still ([`PlaceOptions::wire_curve`](crate::fpga::place::PlaceOptions)).
pub const PLACE_WIRE_CURVE: (f64, u32, f64, f64) = (1.6, 3, 0.11, 0.23);

/// [`PLACE_WIRE_CURVE`] on the line `wire`, a delay model's
/// `place::PlaceTiming::wire`.
#[must_use]
pub fn place_wire_curve(wire: (f64, f64, f64)) -> crate::fpga::place::WireCurve {
    let (near, knee, far, wide) = PLACE_WIRE_CURVE;
    crate::fpga::place::WireCurve {
        base: wire.0,
        near: wire.1 * near,
        knee,
        far: wire.1 * far,
        wide: wire.1 * wide,
    }
}

/// How many clocks a 7-series clock region's horizontal lines carry
/// (`HCLK_CK_BUFHCLK0` to `11`), for
/// [`PlaceOptions::clock_region_lines`](super::place::PlaceOptions).
///
/// Placed without it, four of five builds of the ChipWhisperer-Husky
/// Plus with its analyser's FIFO in two banks did not route, each left
/// with clocks sharing a line of the region around row 130, left of the
/// spine (`CFG_CENTER_CK_BUFHCLK1` to `4`): the user I/O samples `rearclk`
/// and its PLL's outputs as data there, beside the FIFOs' write clocks
/// (2026-11-01). Before the way through a
/// `BUFR` was taken out of the graph (`is_regional_buffer`) those builds
/// routed, by putting a clock on a regional line nothing drives.
pub const CLOCK_REGION_LINES: u32 = 12;

/// See [`PLACE_FLAT_STEPS`].
pub const PLACE_FLAT_FRACTION: f64 = 0.002;

/// How many passes the router may make on this fabric
/// ([`RouteOptions::max_iterations`](crate::fpga::route::RouteOptions)),
/// against the default forty: with the growth above a congested design
/// converges slowly and steadily. On 2026-10-20 the ChipWhisperer-Husky
/// had 166 nodes overused at the 40th pass and converged at the 87th; with
/// a congested signal's box growing (`route::BOX_GROWTH`), at the 48th.
pub const ROUTE_PASSES: u32 = 100;

/// Whether a wire belongs to the global clock network.
///
/// **Not a tile prefix.** The clock tiles are crossed by ordinary
/// routing: `HCLK_NN6A`, `HCLK_LV`, `CLK_FEED_EE2A`, `CLK_HROW_WW4END0` and
/// a carry chain's `HCLK_CLB_COUT0_L` are general interconnect that happens
/// to pass through an `HCLK` or clock-row tile, and a rule of "starts with
/// `HCLK_`" barred every one of them, so that no signal of
/// `examples/basys3/ssd1306_console.v` could route at all. What marks a
/// clock wire is in the rest of the name:
///
/// - `GCLK`: the 32 vertical tracks (`CLK_BUFG_CK_GCLK`,
///   `CLK_FEED_R_CK_GCLK`, `CLK_BUFG_REBUF_R_CK_GCLK<n>_TOP`), the clock
///   row's view of them (`CLK_HROW_R_CK_GCLK`) and the twelve an
///   interconnect tile takes (`GCLK_B<n>`, `GCLK_L_B<n>`);
/// - `BUFHCLK`: the horizontal buffers' outputs and every feedthrough and
///   column tile that carries them (`HCLK_CK_BUFHCLK`,
///   `HCLK_CLB_CK_BUFHCLK`, `HCLK_FEEDTHRU_1_CK_BUFHCLK`, ...);
/// - `HCLK_LEAF_CLK`: the leaf drivers onto `GCLK_B`;
/// - `CK_MUX_OUT` and `CK_HCLK_OUT`: the clock row's own path;
/// - a `BUFGCTRL`'s output, `CLK_BUFG_BUFGCTRL<n>_O`.
///
/// Three things that match and are left out: the clock row's `*TEST*`
/// wires; a block RAM's `REGCLK<x>` pins, which contain `GCLK` by accident;
/// and `I2GCLK`, the dedicated path from a clock-capable pad to a buffer,
/// whose signal an input buffer drives and not a global buffer — barring it
/// would keep a pad's clock off the only road to its `BUFG`. These are the
/// wires the clock of that design took on the network, read off its route.
/// The pins of a cell of `kind` that a clock reaches the way a flip-flop's
/// does, through the global network: [`XrayFabric::clock_pin_entries`],
/// [`XrayFabric::clock_network_use`] and the router's strict pins ask the
/// same question, and this is its one answer.
///
/// A clock manager's and the XADC's register port `DCLK` (and a clock
/// manager's phase-shift `PSCLK`) were not in it. The router brought
/// `clk_usb` to the Husky Plus's glitch MMCM's `DCLK` over general
/// interconnect (`INT_L.CLK_L0.SR1END1`), so that clock arrived later
/// than the one at the flip-flops writing the port, by an amount the
/// placement chose. On one build the port's strobe was taken an edge
/// before its address: every read answered the one before it (register
/// `0x09` read back `0x08`'s value until read twice), NewAE's driver
/// reported "Failed to update the MMCM secondary divider", and the
/// glitch tests failed. Another build put the same MMCM on the same site,
/// came in on `ER1END1`, and read back right.
#[must_use]
pub fn clock_pin_roles(kind: &str) -> &'static [&'static str] {
    match kind {
        "ff" | "latch" | "srl32" | "srl16" => &["clk"],
        // Every shape of distributed RAM: `lutram`, and `lutram_m32` and the
        // others of `super::lutram`.
        kind if kind == "lutram" || kind.starts_with("lutram_") => &["wclk"],
        // And the output registers' clocks, which only the Vivado model
        // routes: see `XrayFabric::spread_block_ram_pins`.
        "bram" | "bram36" => &["p0_clk", "p1_clk", "p0_regclk", "p1_regclk"],
        // A FIFO has one output register, on its read clock: `fifo::fifo18_pins`.
        "fifo18" | "fifo36" => &["p0_clk", "p1_clk", "p0_regclk"],
        "mmcm" => &["dclk", "psclk"],
        "pll" | "sysmon" => &["dclk"],
        // A configuration primitive's clock is on a `CLK_L` wire of the
        // interconnect, which Vivado reaches from the global network
        // (`testdata/fpga/vivado/config/`, `startup_clk`).
        "icap0" | "icap1" | "capture" | "dna" | "startup" => &["clk"],
        // A DDR register in an IO tile's logic: the Husky Plus's ADC comes
        // in through six `IDDR`s, which the router clocked over general
        // interconnect (`IOI_ILOGIC0_CLK.IOI_IMUX20_1`, where NewAE's
        // bitstream has `IOI_LEAF_GCLK5`). Every capture of the ADC's own
        // data read one constant value, and the suite's ADC ramp tests
        // passed on it, their check never finding a ramp to follow.
        // An `ISERDESE2`'s `CLKDIV` and `OCLK`, and an `OSERDESE2`'s `CLKDIV`, the
        // same: Vivado brings each from the global network (`iserdes_*`).
        "ddr_in" => &["clk", "clkb", "clkdiv", "oclk"],
        "ddr_out" => &["clk", "clkb", "clkdiv"],
        // A `DSP48E1`'s registers, the same way as a block RAM's.
        "dsp" => &["clk"],
        // An input delay's control clock, over the interconnect's `CLK1` as
        // Vivado has it, and a controller's reference clock, over the clock
        // row's leaves (`idelay_sweep`).
        "iodelay" => &["c"],
        "idelayctrl" => &["refclk"],
        _ => &[],
    }
}

/// Whether a fixed connection is the way through a regional clock buffer,
/// `HCLK_IOI_RCLK_BEFORE_DIV<n>` to `HCLK_IOI_RCLK_OUT<n>`, which
/// `ppips_hclk_ioi3.db` lists as `always` but is a `BUFR` site, lit only by
/// its `HCLK_IOI3.BUFR_Y<n>` feature. This flow puts every `BUFR` on a
/// global buffer (`bufg`) and never sets that feature, so the hop carries
/// nothing on the part, and with it in the graph the router had a road
/// onto the regional clock lines (`CK_BUFRCLK<n>`) that only it enters.
///
/// It took it. On a ChipWhisperer-Husky Plus build the `BUFGMUX`
/// `rearclk`, which the analyser samples as data, left the clock network
/// at `X4Y157`, bounced down the column into the I/O tile at `X1Y132`,
/// through this hop at `X1Y130` and along `CK_BUFRCLK0` into row 130's
/// leaves to its tables; the analyser read all ones on both of the
/// `BUFGMUX`'s inputs, where a build that reached them over row 130's own
/// `BUFHCLK1` read the clock (2026-11-01). A cost on the regional lines
/// was tried first and did not hold: a critical connection's search
/// weighs delay over cost, and the hop's delay is small.
fn is_regional_buffer(to: &str, from: &str) -> bool {
    to.starts_with("HCLK_IOI_RCLK_OUT") && from.starts_with("HCLK_IOI_RCLK_BEFORE_DIV")
}

fn is_clock_wire(name: &str) -> bool {
    if ["TEST", "REGCLK", "I2GCLK"]
        .iter()
        .any(|part| name.contains(part))
    {
        return false;
    }
    [
        "GCLK",
        "BUFHCLK",
        "HCLK_LEAF_CLK",
        "CK_MUX_OUT",
        "CK_HCLK_OUT",
        // A clock row's track carried from one half of an `HCLK` tile pair
        // to the other: `HCLK_CK_INOUT_R5` is `HCLK_CK_BUFHCLK5`'s always
        // (`ppips_hclk_r.db`), and the left half sees it as
        // `HCLK_CK_OUTIN_L5`, from which its leaves are driven. Nothing but
        // a clock track drives either. Left out, a clock that crossed there
        // was called off the network: five flip-flop clocks of one Husky
        // Plus build, whose route was then thrown away and placed again.
        "HCLK_CK_INOUT",
        "HCLK_CK_OUTIN",
    ]
    .iter()
    .any(|part| name.contains(part))
        || (name.starts_with("CLK_BUFG_BUFGCTRL") && name.ends_with("_O"))
}

/// The regional clock network's wires, for a fabric with regional buffers
/// (`XrayOptions::regional_clocks`): a `BUFR`'s output and the regional lines
/// from it, which nothing else enters since the way through its site is out of
/// the graph (`is_regional_buffer`), and a `BUFIO`'s, down the bank's IO logic.
fn is_regional_clock_wire(name: &str) -> bool {
    [
        "HCLK_IOI_RCLK_OUT",
        "HCLK_IOI_RCLK2RCLK",
        "BUFRCLK",
        "HCLK_IOI_BUFIO_O",
    ]
    .iter()
    .any(|part| name.contains(part))
        || name
            .rsplit_once("_IOCLK")
            .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

impl XrayFabric {
    /// Whether a wire is on a clock network of this fabric: the global one, and
    /// the regional one when it has one.
    fn on_clock_network(&self, name: &str) -> bool {
        is_clock_wire(name) || (self.regional && is_regional_clock_wire(name))
    }
}

/// Whether a wire is on the road from a clock-capable pad to a regional buffer's
/// input, in a bank's clock tile (`HCLK_IOI_I2IOCLK_TOP0` to
/// `HCLK_IOI_IO_PLL_CLK0_DMUX`, and from there to a `BUFIO`'s input and to
/// `HCLK_IOI_RCLK0` and each `BUFR`'s). Not a road to anything global, so
/// [`XrayFabric::clock_roads`] is told of these and nothing else is.
fn is_regional_road(name: &str) -> bool {
    name.starts_with("HCLK_IOI_IO_PLL_CLK")
        || name.starts_with("HCLK_CMT_BUFMR_INP")
        || name.starts_with("HCLK_IOI_RCLK_BEFORE_DIV")
        || name
            .strip_prefix("HCLK_IOI_RCLK")
            .is_some_and(|n| n.len() == 1)
        || name.starts_with("CLK_HROW_CK_MUX_OUT")
}

/// Whether a wire is on a dedicated road into a global buffer or a clock
/// tile: from a clock-capable pad (`IOI_ILOGIC0_O -> RIOI_I2GCLK_TOP0 ->
/// HCLK_IOI_I2IOCLK_TOP0 -> HCLK_CCIO0 -> HCLK_CMT_CCIO0`), from a clock
/// management tile's outputs (`HCLK_CMT_MUX_CLK_MMCM -> HCLK_CMT_CK_IN`),
/// along the clock row to the centre (`HCLK_CK_IN`, `HCLK_VBRK_MUX_CLK`,
/// `CLK_HROW_CK_IN_R0`) and up or down the buffer cascade
/// (`CLK_HROW_TOP_R_CK_BUFG_CASCO0`, `CLK_FEED_R_CK_BUFG_CASC0`,
/// `CLK_BUFG_TOP_R_CK_MUXED0`) to a `BUFGCTRL`'s input.
///
/// **The left half of the die names its clock tile's outputs the other
/// way round.** In `HCLK_CMT_L`, on the right, a pad's `CCIO0` is taken
/// onto `HCLK_CMT_CK_IN0` and the row goes on from there; in `HCLK_CMT`,
/// on the left, the same pip is `HCLK_CMT_CCIO0 -> HCLK_CMT_MUX_CLK_0`,
/// and its `CK_IN<n>` are inputs. So `HCLK_CMT_MUX_CLK_<n>` is on the
/// road too — the plain numbered ones, not `MUX_CLK_MMCM<n>`,
/// `MUX_CLK_PLL<n>`, `MUX_CLK_LEAF_UP0` or `MUX_CLKINT_<n>`. Without it no
/// left-side pad reached a buffer: on the ChipWhisperer-Husky Plus the
/// board PLL's clock (`D13`) and the ADC's (`E12`) went to their five
/// buffers over 103 to 190 pips of general routing each, where Vivado's,
/// in NewAE's image, take `HCLK_CMT_MUX_CLK_<n>.HCLK_CMT_CCIO<m>`, and
/// with it so do this flow's.
///
/// [`XrayFabric::clock_node_costs`] makes them as cheap as the network.
/// They are not the network, and [`XrayFabric::clock_network_nodes`] does
/// not bar a signal from them: a pad's clock is not driven by a global
/// buffer, and these are how it reaches one.
///
/// Read off the `xc7a100t` graph, every pip into and out of a wire this
/// names: none comes from or goes to general interconnect. They are
/// entered from a pad's input logic, a clock management tile, a regional
/// or horizontal buffer or a transceiver's reference clock, and leave for
/// a buffer's or a clock management tile's input or the clock row's
/// multiplexers, so a data signal has no way through them to anywhere it
/// is going, and nothing cheap to take. Three families that match the
/// names and are left out for that reason: the clock row's `*TEST*`
/// wires; `CLK_HROW_CK_INT_<n>_`, the row's input from general routing;
/// and `HCLK_CK_INOUT_<L|R>`, which the horizontal buffers drive.
fn is_clock_input_wire(name: &str) -> bool {
    if ["TEST", "CK_INT_", "CK_INOUT"]
        .iter()
        .any(|part| name.contains(part))
    {
        return false;
    }
    [
        "I2GCLK",
        "I2IOCLK",
        "CCIO",
        "_CK_IN",
        "VBRK_MUX_CLK",
        "BUFG_CASC",
        "CK_MUXED",
    ]
    .iter()
    .any(|part| name.contains(part))
        || name
            .split_once("HCLK_CMT_MUX_CLK_")
            .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests;
